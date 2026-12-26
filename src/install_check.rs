//! Phase 92: install diagnostics — classifies a candidate game folder as a usable Forged
//! Alliance install or names the specific problem (wrong folder, Steam library root, the
//! original Supreme Commander without FA, a partial install, a damaged archive, missing unit
//! data, ...) with a localized, actionable message. Pure apart from reading the folder: never
//! panics on any file system content (tests build tiny synthetic fixtures).

use std::path::{Path, PathBuf};

use crate::loc::tr_lang;
use crate::platform;

/// Archives farust reads from `gamedata/`; a missing one breaks skirmish / campaign.
pub const REQUIRED_ARCHIVES: [&str; 8] =
    ["units.scd", "lua.scd", "textures.scd", "env.scd", "effects.scd", "projectiles.scd", "meshes.scd", "props.scd"];

/// Phase 157: what a game folder is checked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profile {
    /// Everything skirmish, campaign and tutorial read ([`REQUIRED_ARCHIVES`] + maps).
    #[default]
    Full,
    /// A headless server (`farust host` / `join --headless-ticks`): only the archives the
    /// simulation reads ([`crate::sim_data::SIM_ARCHIVES`]) + maps — about 3.5 GB instead of
    /// 7.9 GB.
    Server,
}

impl Profile {
    fn archives(self) -> &'static [&'static str] {
        match self {
            Profile::Full => &REQUIRED_ARCHIVES,
            Profile::Server => &crate::sim_data::SIM_ARCHIVES,
        }
    }
}

/// Phase 157: parts of a full install a headless server does not read.
pub const NOT_NEEDED_FOR_SERVER: [&str; 9] = [
    "gamedata/textures.scd",
    "gamedata/effects.scd",
    "gamedata/meshes.scd",
    "gamedata/props.scd",
    "gamedata/editor.scd",
    "sounds/",
    "movies/",
    "fonts/",
    "bin/",
];

/// Sub-folders of an install: picking one of them means "one level too deep".
const INSTALL_SUBDIRS: [&str; 7] = ["gamedata", "bin", "maps", "fonts", "sounds", "movies", "directx"];

/// Why a folder is not a usable Forged Alliance install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// No path was given at all.
    Empty,
    NotFound,
    NotADirectory,
    Unreadable(String),
    /// A Steam library (or its `steamapps` / `steamapps/common` folder), not the game folder.
    SteamLibraryRoot,
    /// `gamedata`, `bin`, `maps`, ... of an install: one level too deep.
    InsideInstall,
    /// Nothing that looks like the game.
    WrongFolder,
    /// The original Supreme Commander (no Seraphim units): FA is a separate game.
    VanillaSupCom,
    /// Some required archives or the stock maps are missing.
    PartialInstall(Vec<String>),
    /// A required archive is not a readable `.scd` (zip): truncated, zero bytes, still downloading.
    CorruptArchive {
        file: String,
        detail: String,
    },
    /// `units.scd` opens but holds no unit blueprints.
    UnitDataMissing,
}

/// Non-fatal gaps: the game runs, with a stated limitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Warning {
    /// No `loc_*.scd`: FA's own text (unit names etc.) falls back to blueprint English.
    NoGameText,
    /// No `fonts/ARIAL.TTF`: the menus use farust's built-in glyph font.
    FallbackFont,
    /// No `sounds/` folder: no music, voices or effects.
    Silent,
}

/// Result of [`diagnose`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnosis {
    pub path: PathBuf,
    /// Phase 157: the profile the folder was checked against.
    pub profile: Profile,
    pub problem: Option<Problem>,
    pub warnings: Vec<Warning>,
    /// A nearby folder that *is* an install (parent, Steam library entry, child folder).
    pub suggestion: Option<PathBuf>,
}

impl Diagnosis {
    pub fn ok(&self) -> bool {
        self.problem.is_none()
    }

    /// Stable short id of the outcome (tests, `farust install-check --json`).
    pub fn code(&self) -> &'static str {
        match &self.problem {
            None => "ok",
            Some(Problem::Empty) => "empty",
            Some(Problem::NotFound) => "not_found",
            Some(Problem::NotADirectory) => "not_a_directory",
            Some(Problem::Unreadable(_)) => "unreadable",
            Some(Problem::SteamLibraryRoot) => "steam_library_root",
            Some(Problem::InsideInstall) => "inside_install",
            Some(Problem::WrongFolder) => "wrong_folder",
            Some(Problem::VanillaSupCom) => "supcom_without_fa",
            Some(Problem::PartialInstall(_)) => "partial_install",
            Some(Problem::CorruptArchive { .. }) => "corrupt_archive",
            Some(Problem::UnitDataMissing) => "unit_data_missing",
        }
    }

    /// One-line verdict in `lang`.
    pub fn headline(&self, lang: &str) -> String {
        let t = |k: &str, fb: &str| tr_lang(lang, k, fb);
        match &self.problem {
            None if self.profile == Profile::Server => t("ui.install.server_ok", "Server data set found"),
            None => t("ui.install.ok", "Forged Alliance found"),
            Some(Problem::Empty) => t("ui.install.empty", "No folder selected"),
            Some(Problem::NotFound) => t("ui.install.not_found", "Folder does not exist"),
            Some(Problem::NotADirectory) => t("ui.install.not_dir", "This is a file, not a folder"),
            Some(Problem::Unreadable(_)) => t("ui.install.unreadable", "Folder cannot be read"),
            Some(Problem::SteamLibraryRoot) => {
                t("ui.install.steam_library", "This is a Steam library, not the game folder")
            }
            Some(Problem::InsideInstall) => t("ui.install.inside", "This is a folder inside the game"),
            Some(Problem::WrongFolder) => t("ui.install.wrong", "No Forged Alliance data in this folder"),
            Some(Problem::VanillaSupCom) => t("ui.install.vanilla", "Supreme Commander without Forged Alliance"),
            Some(Problem::PartialInstall(_)) => t("ui.install.partial", "Incomplete installation"),
            Some(Problem::CorruptArchive { .. }) => t("ui.install.corrupt", "Damaged game archive"),
            Some(Problem::UnitDataMissing) => {
                t("ui.install.no_units", "Forged Alliance found, but its unit data is missing")
            }
        }
    }

    /// What is wrong and what to do about it, in `lang` (one sentence or two).
    pub fn detail(&self, lang: &str) -> String {
        let t = |k: &str, fb: &str| tr_lang(lang, k, fb);
        match &self.problem {
            None if self.profile == Profile::Server => t(
                "ui.install.server_ok_detail",
                "Everything a headless server reads is present (simulation archives and maps).",
            ),
            None => t("ui.install.ok_detail", "All game data for skirmish, campaign and tutorial is present."),
            Some(Problem::Empty | Problem::NotFound) => t(
                "ui.install.not_found_detail",
                "Pick the folder Forged Alliance is installed in (it contains bin, gamedata and maps).",
            ),
            Some(Problem::NotADirectory) => {
                t("ui.install.not_dir_detail", "Pick the Forged Alliance folder itself, not a file inside it.")
            }
            Some(Problem::Unreadable(e)) => t(
                "ui.install.unreadable_detail",
                "farust may not read this folder ({e}). Check its permissions or pick another copy.",
            )
            .replace("{e}", e),
            Some(Problem::SteamLibraryRoot) => t(
                "ui.install.steam_library_detail",
                "Inside a Steam library the game is in steamapps/common/Supreme Commander Forged Alliance.",
            ),
            Some(Problem::InsideInstall) => {
                t("ui.install.inside_detail", "Pick the folder one level up that contains bin, gamedata and maps.")
            }
            Some(Problem::WrongFolder) => t(
                "ui.install.wrong_detail",
                "It has no gamedata folder. Pick the folder Forged Alliance is installed in.",
            ),
            Some(Problem::VanillaSupCom) => t(
                "ui.install.vanilla_detail",
                "This is the original Supreme Commander. farust needs Forged Alliance (Steam app 9420 or GOG), the standalone expansion.",
            ),
            Some(Problem::PartialInstall(missing)) => t(
                "ui.install.partial_detail",
                "Missing: {m}. Verify the game files in Steam or GOG, or reinstall Forged Alliance.",
            )
            .replace("{m}", &missing.join(", ")),
            Some(Problem::CorruptArchive { file, detail }) => t(
                "ui.install.corrupt_detail",
                "{m} cannot be opened ({e}). Verify the game files in Steam or GOG to repair it.",
            )
            .replace("{m}", file)
            .replace("{e}", detail),
            Some(Problem::UnitDataMissing) => t(
                "ui.install.no_units_detail",
                "gamedata/units.scd holds no unit blueprints. Verify the game files in Steam or GOG.",
            ),
        }
    }

    /// The warnings as localized sentences.
    pub fn warning_lines(&self, lang: &str) -> Vec<String> {
        self.warnings
            .iter()
            .map(|w| match w {
                Warning::NoGameText => {
                    tr_lang(lang, "ui.install.warn_loc", "No game text (loc_*.scd): unit names fall back to English.")
                }
                Warning::FallbackFont => {
                    tr_lang(lang, "ui.install.warn_fonts", "No fonts folder: the menus use farust's built-in font.")
                }
                Warning::Silent => {
                    tr_lang(lang, "ui.install.warn_sounds", "No sounds folder: the game will be silent.")
                }
            })
            .collect()
    }

    /// Phase 157: the [`NOT_NEEDED_FOR_SERVER`] parts this folder lacks (server profile only).
    pub fn not_needed(&self) -> Vec<String> {
        if self.profile != Profile::Server {
            return Vec::new();
        }
        NOT_NEEDED_FOR_SERVER
            .iter()
            .filter(|rel| {
                let mut p = self.path.clone();
                for part in rel.trim_end_matches('/').split('/') {
                    match child_ci(&p, part) {
                        Some(c) => p = c,
                        None => return true,
                    }
                }
                false
            })
            .map(|s| s.to_string())
            .collect()
    }

    /// `Not needed for a server: ...` (server profile with absent parts only).
    pub fn not_needed_line(&self, lang: &str) -> Option<String> {
        let parts = self.not_needed();
        (!parts.is_empty()).then(|| {
            tr_lang(lang, "ui.install.server_not_needed", "Not needed for a server (absent): {m}")
                .replace("{m}", &parts.join(", "))
        })
    }

    /// Phase 177: the language archives in this folder's `gamedata/` (`loc_DE.scd`, ...).
    pub fn game_text(&self) -> Vec<String> {
        let Some(rd) = child_ci(&self.path, "gamedata").and_then(|g| std::fs::read_dir(g).ok()) else {
            return Vec::new();
        };
        let mut v: Vec<String> = rd
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| crate::sim_data::is_language_archive(n))
            .collect();
        v.sort_by_key(|n| n.to_ascii_lowercase());
        v
    }

    /// `Game text: loc_DE.scd (any language works, also in multiplayer)` when there is one.
    pub fn game_text_line(&self, lang: &str) -> Option<String> {
        let found = self.game_text();
        (!found.is_empty()).then(|| {
            tr_lang(lang, "ui.install.game_text", "Game text: {m} (any language works, also in multiplayer)")
                .replace("{m}", &found.join(", "))
        })
    }

    /// `Found it here: <path>` for [`Diagnosis::suggestion`].
    pub fn suggestion_line(&self, lang: &str) -> Option<String> {
        let p = self.suggestion.as_ref()?;
        Some(
            tr_lang(lang, "ui.install.suggest", "Forged Alliance is here: {p}")
                .replace("{p}", &p.display().to_string()),
        )
    }
}

/// Case-insensitive child lookup (`GameData`, `UNITS.SCD`, ...).
fn child_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.exists() {
        return Some(direct);
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|e| e.path())
}

/// Classifies `path` (see [`Problem`]). Reads directory listings and the zip central
/// directories of the required archives (not their contents).
pub fn diagnose(path: &Path) -> Diagnosis {
    diagnose_for(path, Profile::Full)
}

/// Phase 157: [`diagnose`] against `profile` (a server needs no textures, meshes, effects,
/// sounds, movies or fonts, so it gets no warnings about them either).
pub fn diagnose_for(path: &Path, profile: Profile) -> Diagnosis {
    let mut d = Diagnosis { path: path.to_path_buf(), profile, problem: None, warnings: Vec::new(), suggestion: None };
    d.problem = classify(path, &mut Some(&mut d.suggestion), profile);
    if d.problem.is_none() && profile == Profile::Full {
        d.warnings = warnings(path);
    }
    d
}

/// A folder that passes every check (used for suggestions; does not search further).
fn working_install(p: &Path) -> bool {
    platform::is_fa_install(p) && classify(p, &mut None, Profile::Full).is_none()
}

/// `suggestion`: where to put a nearby working install (`None` = do not search, which keeps
/// the suggestion search from recursing).
fn classify(path: &Path, suggestion: &mut Option<&mut Option<PathBuf>>, profile: Profile) -> Option<Problem> {
    if path.as_os_str().is_empty() {
        return Some(Problem::Empty);
    }
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(s) = suggestion {
                **s = nearby_install(path);
            }
            return Some(Problem::NotFound);
        }
        Err(e) => return Some(Problem::Unreadable(e.kind().to_string())),
    };
    if !meta.is_dir() {
        if let Some(s) = suggestion {
            **s = path.parent().filter(|p| working_install(p)).map(Path::to_path_buf);
        }
        return Some(Problem::NotADirectory);
    }
    if let Err(e) = std::fs::read_dir(path) {
        return Some(Problem::Unreadable(e.kind().to_string()));
    }
    let Some(gamedata) = child_ci(path, "gamedata").filter(|p| p.is_dir()) else {
        return Some(classify_without_gamedata(path, suggestion));
    };

    // Archives present? (case-insensitive names)
    let mut missing: Vec<String> = Vec::new();
    let mut archives: Vec<(String, PathBuf)> = Vec::new();
    for &name in profile.archives() {
        match child_ci(&gamedata, name).filter(|p| p.is_file()) {
            Some(p) => archives.push((name.to_string(), p)),
            None => missing.push(format!("gamedata/{name}")),
        }
    }

    // Unit data decides between FA, the original game and a broken install.
    if let Some((_, units)) = archives.iter().find(|(n, _)| n == "units.scd") {
        match archive_names(units) {
            Err(e) => return Some(Problem::CorruptArchive { file: "gamedata/units.scd".into(), detail: e }),
            Ok(names) => {
                let blueprints: Vec<&String> =
                    names.iter().filter(|n| n.to_ascii_lowercase().ends_with("_unit.bp")).collect();
                if blueprints.is_empty() {
                    return Some(Problem::UnitDataMissing);
                }
                if !blueprints.iter().any(|n| is_seraphim_unit(n)) {
                    if let Some(s) = suggestion {
                        **s = sibling_fa_install(path);
                    }
                    return Some(Problem::VanillaSupCom);
                }
            }
        }
    }
    if !has_stock_maps(path) {
        missing.push("maps/".to_string());
    }
    if !missing.is_empty() {
        return Some(Problem::PartialInstall(missing));
    }
    for (name, p) in archives.iter().filter(|(n, _)| n != "units.scd") {
        if let Err(e) = archive_names(p) {
            return Some(Problem::CorruptArchive { file: format!("gamedata/{name}"), detail: e });
        }
    }
    None
}

fn classify_without_gamedata(path: &Path, suggestion: &mut Option<&mut Option<PathBuf>>) -> Problem {
    let mut found: Option<PathBuf> = None;
    let problem = classify_without_gamedata_inner(path, &mut found, suggestion.is_some());
    if let Some(s) = suggestion {
        **s = found;
    }
    problem
}

fn classify_without_gamedata_inner(path: &Path, suggestion: &mut Option<PathBuf>, search: bool) -> Problem {
    let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    // One level too deep (gamedata/, bin/, maps/ of an install).
    if INSTALL_SUBDIRS.contains(&name.as_str())
        && let Some(parent) = path.parent()
        && child_ci(parent, "gamedata").is_some_and(|g| g.is_dir())
    {
        if search && working_install(parent) {
            *suggestion = Some(parent.to_path_buf());
        }
        return Problem::InsideInstall;
    }
    // A Steam library root, its steamapps folder or steamapps/common.
    let steam_root = if child_ci(path, "steamapps").is_some_and(|p| p.is_dir()) {
        Some(path.join("steamapps"))
    } else if name == "steamapps" {
        Some(path.to_path_buf())
    } else if name == "common"
        && path.parent().and_then(Path::file_name).is_some_and(|n| n.eq_ignore_ascii_case("steamapps"))
    {
        path.parent().map(Path::to_path_buf)
    } else {
        None
    };
    if let Some(apps) = steam_root {
        let common = child_ci(&apps, "common").unwrap_or_else(|| apps.join("common"));
        let mut dirs = vec![common.join(platform::FA_STEAM_DIR)];
        if let Ok(acf) = std::fs::read_to_string(apps.join(format!("appmanifest_{}.acf", platform::FA_STEAM_APP)))
            && let Some(d) = platform::steam_app_installdir(&acf)
        {
            dirs.insert(0, common.join(d));
        }
        if search {
            *suggestion = dirs.into_iter().find(|p| working_install(p));
        }
        return Problem::SteamLibraryRoot;
    }
    // The install may be one level down (picked "GOG Games" or a drive root).
    if search {
        *suggestion = std::fs::read_dir(path).ok().and_then(|rd| {
            rd.flatten().map(|e| e.path()).find(|p| {
                // Pure gate first: on macOS `/home` is never even stat'ed.
                platform::install_scan_probes(p) && p.is_dir() && working_install(p)
            })
        });
    }
    Problem::WrongFolder
}

/// Entry names of a `.scd` (zip central directory only); the error is short and readable.
fn archive_names(p: &Path) -> Result<Vec<String>, String> {
    let file = std::fs::File::open(p).map_err(|e| e.kind().to_string())?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        return Err("0 bytes".to_string());
    }
    let archive = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| {
        let s = e.to_string();
        let s = s.split(':').next().unwrap_or(&s).trim().to_string();
        if s.is_empty() { "not a zip archive".to_string() } else { s }
    })?;
    // A name that cannot be decoded is no file the game asks for.
    Ok(archive.file_names().filter_map(|n| n.ok().map(std::borrow::Cow::into_owned)).collect())
}

/// Seraphim unit blueprints (`units/XSL0001/XSL0001_unit.bp`) exist only in Forged Alliance.
fn is_seraphim_unit(name: &str) -> bool {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name).to_ascii_lowercase();
    file.starts_with("xs") && file.len() > 3 && file.as_bytes()[2].is_ascii_alphabetic()
}

/// `maps/<id>/<id>_scenario.lua` for at least one map.
fn has_stock_maps(path: &Path) -> bool {
    let Some(maps) = child_ci(path, "maps").filter(|p| p.is_dir()) else {
        return false;
    };
    let Ok(rd) = std::fs::read_dir(maps) else {
        return false;
    };
    rd.flatten().filter(|e| e.path().is_dir()).any(|e| {
        std::fs::read_dir(e.path()).is_ok_and(|files| {
            files.flatten().any(|f| f.file_name().to_string_lossy().to_ascii_lowercase().ends_with("_scenario.lua"))
        })
    })
}

fn warnings(path: &Path) -> Vec<Warning> {
    let mut w = Vec::new();
    let has_loc = child_ci(path, "gamedata").and_then(|g| std::fs::read_dir(g).ok()).is_some_and(|rd| {
        rd.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("loc_") && n.ends_with(".scd")
        })
    });
    if !has_loc {
        w.push(Warning::NoGameText);
    }
    if child_ci(path, "fonts").and_then(|f| child_ci(&f, "ARIAL.TTF")).is_none() {
        w.push(Warning::FallbackFont);
    }
    if !child_ci(path, "sounds").is_some_and(|p| p.is_dir()) {
        w.push(Warning::Silent);
    }
    w
}

/// For a missing path: its nearest existing ancestor may hold the install one level down.
fn nearby_install(path: &Path) -> Option<PathBuf> {
    let parent = path.ancestors().skip(1).find(|p| p.is_dir())?;
    let rd = std::fs::read_dir(parent).ok()?;
    // The gate is pure and comes first: on macOS `/home` is never even stat'ed.
    rd.flatten().map(|e| e.path()).find(|p| platform::install_scan_probes(p) && p.is_dir() && working_install(p))
}

/// Next to an original Supreme Commander folder: a working Forged Alliance one (same library).
fn sibling_fa_install(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let rd = std::fs::read_dir(parent).ok()?;
    rd.flatten()
        .map(|e| e.path())
        .filter(|p| p.as_path() != path)
        .find(|p| platform::install_scan_probes(p) && p.is_dir() && working_install(p))
}

/// One install candidate found on this machine.
#[derive(Debug, Clone)]
pub struct Found {
    /// `Steam`, `GOG`, `Proton`, ... (display only).
    pub source: &'static str,
    pub diagnosis: Diagnosis,
}

/// Every existing install folder in the usual places (Steam libraries incl. app manifests,
/// GOG / Heroic / Lutris, Wine and Proton prefixes, the Windows registry), plus the original
/// Supreme Commander when Steam has it (so "SupCom without FA" is explained), each diagnosed.
pub fn scan_installs() -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut add = |source: &'static str, p: PathBuf| {
        if !p.is_dir() {
            return;
        }
        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if seen.contains(&key) {
            return;
        }
        seen.push(key);
        out.push(Found { source, diagnosis: diagnose(&p) });
    };
    for p in platform::fa_install_candidates() {
        let s = p.to_string_lossy().to_ascii_lowercase();
        let source = if s.contains("compatdata") {
            "Proton"
        } else if s.contains("steamapps") {
            "Steam"
        } else if s.contains("gog") || s.contains("heroic") {
            "GOG"
        } else if s.contains("drive_c") {
            "Wine"
        } else {
            "Retail"
        };
        add(source, p);
    }
    for p in platform::steam_app_dirs(platform::SUPCOM_STEAM_APP) {
        add("Steam", p);
    }
    for lib in platform::steam_library_roots() {
        add("Steam", lib.join("steamapps").join("common").join(platform::SUPCOM_STEAM_DIR));
    }
    out
}

/// `farust install-check [DIR...] [--json]`: diagnoses the given folders, or every install
/// found on this machine plus the folder the game would use.
pub fn cmd_install_check(args: &[String]) -> Result<(), String> {
    let json = args.iter().any(|a| a == "--json");
    // Phase 157: `--headless` checks the server data set only.
    let profile =
        if args.iter().any(|a| a == "--headless" || a == "--server") { Profile::Server } else { Profile::Full };
    let diagnose = |p: &Path| diagnose_for(p, profile);
    let dirs: Vec<PathBuf> = args.iter().skip(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).collect();
    let lang = crate::settings::language();
    let list: Vec<(String, Diagnosis)> = if dirs.is_empty() {
        let mut v: Vec<(String, Diagnosis)> = scan_installs()
            .into_iter()
            .map(|f| {
                let d = if profile == Profile::Full { f.diagnosis } else { diagnose(&f.diagnosis.path) };
                (f.source.to_string(), d)
            })
            .collect();
        let game_dir = crate::scd::default_game_dir();
        if !v.iter().any(|(_, d)| d.path == game_dir) {
            v.insert(0, ("default".to_string(), diagnose(&game_dir)));
        }
        v
    } else {
        dirs.iter().map(|d| ("arg".to_string(), diagnose(d))).collect()
    };
    if json {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let rows: Vec<String> = list
            .iter()
            .map(|(src, d)| {
                format!(
                    "{{\"source\":\"{}\",\"profile\":\"{}\",\"path\":\"{}\",\"status\":\"{}\",\"message\":\"{}\",\"detail\":\"{}\",\"not_needed\":[{}],\"game_text\":[{}],\"suggestion\":{}}}",
                    esc(src),
                    if d.profile == Profile::Server { "server" } else { "full" },
                    esc(&d.path.display().to_string()),
                    d.code(),
                    esc(&d.headline(&lang)),
                    esc(&d.detail(&lang)),
                    d.not_needed().iter().map(|p| format!("\"{}\"", esc(p))).collect::<Vec<_>>().join(","),
                    d.game_text().iter().map(|p| format!("\"{}\"", esc(p))).collect::<Vec<_>>().join(","),
                    d.suggestion.as_ref().map_or("null".to_string(), |p| format!("\"{}\"", esc(&p.display().to_string())))
                )
            })
            .collect();
        println!("[{}]", rows.join(","));
        return Ok(());
    }
    if list.is_empty() {
        println!("no install candidates found; pass a folder: farust install-check DIR");
    }
    for (src, d) in &list {
        println!("[{}] {} ({src})", if d.ok() { "ok" } else { d.code() }, d.path.display());
        println!("    {}", d.headline(&lang));
        println!("    {}", d.detail(&lang));
        for w in d.warning_lines(&lang) {
            println!("    warning: {w}");
        }
        if d.ok()
            && let Some(l) = d.game_text_line(&lang)
        {
            println!("    {l}");
        }
        if let Some(l) = d.not_needed_line(&lang) {
            println!("    {l}");
        }
        if let Some(s) = d.suggestion_line(&lang) {
            println!("    {s}");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Test fixtures (also used by the first-run menu tests)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use std::io::Write;

    pub fn zip_with(path: &Path, entries: &[&str]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for e in entries {
            z.start_file(*e, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"-- fixture\n").unwrap();
        }
        z.finish().unwrap();
    }

    /// A complete (tiny) Forged Alliance install: every required archive, FA (Seraphim) units,
    /// a loadable skirmish map, `loc_US.scd`, fonts and sounds folders.
    pub fn fa_install(root: &Path) -> PathBuf {
        let dir = root.join("Supreme Commander Forged Alliance");
        let gd = dir.join("gamedata");
        for name in REQUIRED_ARCHIVES {
            let entries: &[&str] = match name {
                "units.scd" => &["units/UEL0001/UEL0001_unit.bp", "units/XSL0001/XSL0001_unit.bp"],
                _ => &["lua/fixture.lua"],
            };
            zip_with(&gd.join(name), entries);
        }
        zip_with(&gd.join("loc_US.scd"), &["loc/us/strings_db.lua"]);
        // Phase 157: the rest of the sim data set (server profile).
        for name in ["mohodata.scd", "moholua.scd", "schook.scd", "mods.scd"] {
            zip_with(&gd.join(name), &["lua/fixture.lua"]);
        }
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::write(dir.join("fonts").join("ARIAL.TTF"), b"not really a font").unwrap();
        std::fs::create_dir_all(dir.join("sounds")).unwrap();
        crate::map_pack::write_test_map(&dir.join("maps"), "SCMP_001", 0);
        dir
    }

    /// The six broken installs of the Phase 92 exit under `root`: (folder, diagnosis code,
    /// English headline). Random folder, Steam library root, the original Supreme Commander,
    /// a partial install, a damaged archive, FA without unit data.
    pub fn broken_fixtures(root: &Path) -> Vec<(PathBuf, &'static str, &'static str)> {
        // 1. A random folder.
        let random = root.join("Documents");
        std::fs::create_dir_all(random.join("Photos")).unwrap();
        std::fs::write(random.join("notes.txt"), b"hi").unwrap();
        // 2. A Steam library root (FA installed inside it).
        let lib = root.join("SteamLibrary");
        fa_install(&lib.join("steamapps").join("common"));
        // 3. The original Supreme Commander (no Seraphim units).
        let vanilla = root.join("Supreme Commander");
        for name in REQUIRED_ARCHIVES {
            zip_with(&vanilla.join("gamedata").join(name), &["units/UEL0001/UEL0001_unit.bp"]);
        }
        crate::map_pack::write_test_map(&vanilla.join("maps"), "SCMP_001", 0);
        // 4. Partial install: two archives and the maps never finished downloading.
        let partial = fa_install(&root.join("partial"));
        std::fs::remove_file(partial.join("gamedata").join("env.scd")).unwrap();
        std::fs::remove_file(partial.join("gamedata").join("textures.scd")).unwrap();
        std::fs::remove_dir_all(partial.join("maps")).unwrap();
        // 5. A damaged archive (truncated units.scd).
        let corrupt = fa_install(&root.join("corrupt"));
        let units = corrupt.join("gamedata").join("units.scd");
        let bytes = std::fs::read(&units).unwrap();
        std::fs::write(&units, &bytes[..bytes.len() / 2]).unwrap();
        // 6. FA, but units.scd without unit blueprints (and no loc).
        let no_units = fa_install(&root.join("nounits"));
        zip_with(&no_units.join("gamedata").join("units.scd"), &["units/readme.txt"]);
        std::fs::remove_file(no_units.join("gamedata").join("loc_US.scd")).unwrap();
        vec![
            (random, "wrong_folder", "No Forged Alliance data in this folder"),
            (lib, "steam_library_root", "This is a Steam library, not the game folder"),
            (vanilla, "supcom_without_fa", "Supreme Commander without Forged Alliance"),
            (partial, "partial_install", "Incomplete installation"),
            (corrupt, "corrupt_archive", "Damaged game archive"),
            (no_units, "unit_data_missing", "Forged Alliance found, but its unit data is missing"),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use crate::map_pack::TempDir;

    fn tmp(tag: &str) -> TempDir {
        let p = std::env::temp_dir().join(format!("farust-install-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }

    /// The six broken-install fixtures of the Phase 92 exit (plus a few more), each with its
    /// own specific message; a complete synthetic install is OK.
    #[test]
    fn broken_install_fixtures_each_get_their_specific_message() {
        let t = tmp("fixtures");
        let root = &t.0;
        let fa = fa_install(&root.join("good"));

        let six = broken_fixtures(root);
        let random = six[0].0.clone();
        let lib = six[1].0.clone();
        let lib_fa = lib.join("steamapps").join("common").join("Supreme Commander Forged Alliance");
        let partial = six[3].0.clone();
        let corrupt = six[4].0.clone();
        // Extra: picked gamedata/, a file, a missing path, an empty lua.scd.
        let empty_lua = fa_install(&root.join("emptylua"));
        std::fs::write(empty_lua.join("gamedata").join("lua.scd"), b"").unwrap();

        let mut cases: Vec<(PathBuf, &str, &str)> = six.clone();
        cases.extend([
            (fa.join("gamedata"), "inside_install", "This is a folder inside the game"),
            (random.join("notes.txt"), "not_a_directory", "This is a file, not a folder"),
            (root.join("nowhere"), "not_found", "Folder does not exist"),
            (empty_lua.clone(), "corrupt_archive", "Damaged game archive"),
        ]);
        let mut headlines = std::collections::BTreeSet::new();
        for (p, code, headline) in &cases {
            let d = diagnose(p);
            assert_eq!(d.code(), *code, "{}: {d:?}", p.display());
            assert_eq!(d.headline("us"), *headline);
            assert!(!d.detail("us").is_empty());
            headlines.insert(d.headline("us"));
            // Every language has its own wording (no English fallback for these messages).
            for lang in ["de", "fr", "ru", "pl"] {
                assert_ne!(d.headline(lang), d.headline("us"), "{lang} {code}");
            }
        }
        assert_eq!(headlines.len(), 9, "the specific messages are distinct");

        // Details name what is missing / damaged and suggest the right folder.
        let d = diagnose(&partial);
        assert_eq!(
            d.problem,
            Some(Problem::PartialInstall(vec![
                "gamedata/textures.scd".into(),
                "gamedata/env.scd".into(),
                "maps/".into()
            ]))
        );
        assert!(d.detail("us").contains("gamedata/env.scd") && d.detail("us").contains("maps/"), "{}", d.detail("us"));
        let d = diagnose(&corrupt);
        assert!(d.detail("us").starts_with("gamedata/units.scd cannot be opened"), "{}", d.detail("us"));
        assert_eq!(diagnose(&lib).suggestion.as_deref(), Some(lib_fa.as_path()));
        assert_eq!(diagnose(&six[2].0).suggestion, None, "broken siblings are never suggested");
        let partial_lib = root.join("PartialLib");
        let pl = fa_install(&partial_lib.join("steamapps").join("common"));
        std::fs::remove_file(pl.join("gamedata").join("lua.scd")).unwrap();
        assert_eq!(diagnose(&partial_lib).suggestion, None);
        assert_eq!(diagnose(&lib.join("steamapps")).code(), "steam_library_root");
        assert_eq!(diagnose(&lib.join("steamapps").join("common")).code(), "steam_library_root");
        assert_eq!(diagnose(&fa.join("gamedata")).suggestion.as_deref(), Some(fa.as_path()));
        assert_eq!(diagnose(&root.join("good")).suggestion.as_deref(), Some(fa.as_path()), "install one level down");
        assert_eq!(diagnose(Path::new("")).code(), "empty");

        // The complete fixture is fine, with no warnings; the no-loc one warns.
        let ok = diagnose(&fa);
        assert!(ok.ok(), "{ok:?}");
        assert!(ok.warnings.is_empty(), "{:?}", ok.warnings);
        assert_eq!(ok.headline("us"), "Forged Alliance found");
        std::fs::remove_dir_all(fa.join("sounds")).unwrap();
        std::fs::remove_file(fa.join("gamedata").join("loc_US.scd")).unwrap();
        let w = diagnose(&fa);
        assert!(w.ok());
        assert_eq!(w.warnings, vec![Warning::NoGameText, Warning::Silent]);
        assert_eq!(w.warning_lines("us").len(), 2);
    }

    /// Phase 157: an install without textures / meshes / effects / props / sounds / movies /
    /// fonts passes the server check (naming what it lacks as not needed) and fails the
    /// normal check with exactly those archives.
    #[test]
    fn headless_server_data_set_passes_server_profile_only() {
        let t = tmp("server");
        let fa = fa_install(&t.0.join("server"));
        for a in ["textures.scd", "meshes.scd", "effects.scd", "props.scd"] {
            std::fs::remove_file(fa.join("gamedata").join(a)).unwrap();
        }
        for d in ["sounds", "fonts", "bin"] {
            std::fs::remove_dir_all(fa.join(d)).unwrap();
        }
        let server = diagnose_for(&fa, Profile::Server);
        assert!(server.ok(), "{:?}", server.problem);
        assert_eq!(server.headline("us"), "Server data set found");
        assert!(server.warnings.is_empty(), "{:?}", server.warnings);
        let nn = server.not_needed();
        for p in
            ["gamedata/textures.scd", "gamedata/meshes.scd", "gamedata/effects.scd", "sounds/", "movies/", "fonts/"]
        {
            assert!(nn.iter().any(|x| x == p), "{p} not reported as not needed: {nn:?}");
        }
        assert!(server.not_needed_line("us").unwrap().starts_with("Not needed for a server"));
        let full = diagnose(&fa);
        assert_eq!(full.code(), "partial_install");
        assert_eq!(
            full.problem,
            Some(Problem::PartialInstall(vec![
                "gamedata/textures.scd".into(),
                "gamedata/effects.scd".into(),
                "gamedata/meshes.scd".into(),
                "gamedata/props.scd".into(),
            ]))
        );
        assert!(full.not_needed().is_empty());
        // The server profile still needs every sim archive: env.scd (map props) is named.
        std::fs::remove_file(fa.join("gamedata").join("env.scd")).unwrap();
        let d = diagnose_for(&fa, Profile::Server);
        assert_eq!(d.problem, Some(Problem::PartialInstall(vec!["gamedata/env.scd".into()])));
        // A complete install passes both profiles.
        let good = fa_install(&t.0.join("good"));
        assert!(diagnose_for(&good, Profile::Server).ok() && diagnose(&good).ok());
    }

    /// Phase 177: a German install (`loc_DE.scd`, no `loc_US.scd`) passes both profiles
    /// without a warning; a server copy without any game text passes the server profile.
    #[test]
    fn non_english_install_passes_both_profiles() {
        let t = tmp("german");
        let fa = fa_install(&t.0.join("de"));
        let gd = fa.join("gamedata");
        std::fs::remove_file(gd.join("loc_US.scd")).unwrap();
        zip_with(&gd.join("loc_DE.scd"), &["loc/de/strings_db.lua"]);
        let full = diagnose(&fa);
        assert!(full.ok(), "{:?}", full.problem);
        assert!(full.warnings.is_empty(), "{:?}", full.warnings);
        let server = diagnose_for(&fa, Profile::Server);
        assert!(server.ok(), "{:?}", server.problem);
        assert_eq!(server.game_text(), vec!["loc_DE.scd".to_string()]);
        assert_eq!(
            full.game_text_line("de").unwrap(),
            "Spieltexte: loc_DE.scd (jede Sprache geht, auch im Mehrspieler)"
        );
        std::fs::remove_file(gd.join("loc_DE.scd")).unwrap();
        let bare = diagnose_for(&fa, Profile::Server);
        assert!(bare.ok(), "{:?}", bare.problem);
        assert!(!bare.detail("us").contains("loc_"), "{}", bare.detail("us"));
        assert!(bare.game_text_line("us").is_none());
    }

    #[test]
    fn garbage_folders_never_panic() {
        let t = tmp("garbage");
        let root = &t.0;
        // gamedata is a file, archives are directories, maps holds files only.
        std::fs::write(root.join("gamedata"), b"x").unwrap();
        assert_eq!(diagnose(root).code(), "wrong_folder");
        let b = root.join("b");
        for name in REQUIRED_ARCHIVES {
            std::fs::create_dir_all(b.join("gamedata").join(name)).unwrap();
        }
        std::fs::create_dir_all(b.join("maps")).unwrap();
        std::fs::write(b.join("maps").join("x_scenario.lua"), b"").unwrap();
        assert_eq!(diagnose(&b).code(), "partial_install");
        // Random bytes named like archives.
        let c = root.join("c");
        for (i, name) in REQUIRED_ARCHIVES.iter().enumerate() {
            std::fs::create_dir_all(c.join("gamedata")).unwrap();
            std::fs::write(c.join("gamedata").join(name), vec![i as u8; 64 + i]).unwrap();
        }
        assert_eq!(diagnose(&c).code(), "corrupt_archive");
    }

    /// Startup-path audit: the menu fonts load from damaged TrueType files (random bytes,
    /// truncations and byte flips of FA's own Arial when installed) without panicking.
    #[test]
    fn damaged_fonts_fall_back_without_panicking() {
        let t = tmp("fonts");
        let fonts = t.0.join("fonts");
        std::fs::create_dir_all(&fonts).unwrap();
        let real = std::fs::read(crate::scd::default_game_dir().join("fonts").join("ARIAL.TTF")).ok();
        let mut samples: Vec<Vec<u8>> =
            vec![Vec::new(), vec![0; 12], (0..4096u32).map(|i| (i.wrapping_mul(2654435761u32) >> 13) as u8).collect()];
        if let Some(r) = &real {
            for k in 1..24 {
                samples.push(r[..r.len() * k / 24].to_vec());
            }
            let mut x = 0x9e37_79b9_7f4a_7c15u64;
            for _ in 0..24 {
                let mut m = r.clone();
                for _ in 0..64 {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    let i = (x as usize) % m.len();
                    m[i] = (x >> 32) as u8;
                }
                samples.push(m);
            }
        }
        for s in &samples {
            std::fs::write(fonts.join("ARIAL.TTF"), s).unwrap();
            let f = crate::ui_kit::Fonts::load(&t.0);
            let _ = f.measure(crate::ui_kit::body(15.0), "Forged Alliance");
        }
    }

    /// Suggestion scans never offer a path the scan may not probe (on macOS:
    /// nothing under `/home`, so the `/` fallback of a missing path cannot
    /// stall on the automount).
    #[test]
    fn suggestions_are_always_probeable_paths() {
        let t = tmp("probeable");
        let missing = t.0.join("nowhere");
        let d = diagnose(&missing);
        assert_eq!(d.code(), "not_found");
        assert!(d.suggestion.as_ref().is_none_or(|s| platform::install_scan_probes(s)));
        let d = diagnose(Path::new("/nonexistent-farust-probe"));
        assert_eq!(d.code(), "not_found");
        assert!(d.suggestion.as_ref().is_none_or(|s| platform::install_scan_probes(s)));
    }

    /// The real install on this machine (skipped when there is none).
    #[test]
    fn real_install_is_ok_when_present() {
        let dir = crate::scd::default_game_dir();
        if !platform::is_fa_install(&dir) {
            return crate::test_support::skip::skip_no_fa();
        }
        let t0 = std::time::Instant::now();
        let d = diagnose(&dir);
        assert!(d.ok(), "{d:?}");
        eprintln!("diagnose({}) = {} in {:?}", dir.display(), d.code(), t0.elapsed());
    }
}
