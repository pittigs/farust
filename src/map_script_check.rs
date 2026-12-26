//! Phase 99: CLI commands (`farust mapscript fetch|check|report|suite`) and pinned
//! community script map corpus runner / verifier.
//!
//! Third-party community maps are never committed to the repository; `fetch` downloads the
//! 10 pinned maps from the FAF Map Vault into a git-ignored directory (`fa-unpack/community-maps/`
//! by default), verifies every zip against its pinned SHA-256 checksum, and extracts it.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::http_fetch;
use crate::jobs::WorkerPool;
use crate::map_script::{self, MapScriptRuntime, ScriptReport};
use crate::scd;
use crate::scenario::{self, MapSource};
use crate::sha256;
use crate::sim::{DEFAULT_SEED, TICK_HZ};
use crate::skirmish::{ArmyId, ArmySetup, Catalog, GameOptions, GameResult, MapContext, Skirmish};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

/// Default git-ignored directory where `farust mapscript fetch` stores community maps.
pub const DEFAULT_MAPS_DIR: &str = "fa-unpack/community-maps";

/// How player teams are configured for a community map in headless evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapTeamLayout {
    /// All player slots allied on team 0 (survival / co-op vs scripted waves/AI).
    CoopAllied,
    /// Player slots split across opposing teams (team 0 vs team 1; e.g. Survival Versus / Adaptive Skirmish).
    TwoTeams,
}

/// One pinned community script map in the Phase 99 compatibility corpus.
#[derive(Debug, Clone, Copy)]
pub struct PinnedMap {
    pub id: &'static str,
    pub zip_name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub category: &'static str,
    pub layout: MapTeamLayout,
    pub players: usize,
    pub max_ticks: u64,
}

/// The 10 pinned real-world Forged Alliance community script maps (diverse authors/genres).
///
/// Covers classic survival, EntropyLib survival, Horde lane survival, coastal/naval survival,
/// PvP Survival Versus, Adaptive Skirmish, and a FAF Co-op Scenario.
pub const COMMUNITY_MAPS: &[PinnedMap] = &[
    PinnedMap {
        id: "survival_5thdimension.v0001",
        zip_name: "survival_5thdimension.v0001.zip",
        url: "https://content.faforever.com/maps/survival_5thdimension.v0001.zip",
        sha256: "d2bdaf7a655dff47372b1789c8f3279527391382b2c49551487bd696f7efb0f3",
        category: "survival-classic",
        layout: MapTeamLayout::CoopAllied,
        players: 4,
        max_ticks: 42_000,
    },
    PinnedMap {
        id: "survival_5th_dimension_center_ee.v0007",
        zip_name: "survival_5th_dimension_center_ee.v0007.zip",
        url: "https://content.faforever.com/maps/survival_5th_dimension_center_ee.v0007.zip",
        sha256: "a3dbb7414d6e34dbffa590b2127b250ba15f242a39cdffbe0233f188949d01a0",
        category: "survival-ee",
        layout: MapTeamLayout::CoopAllied,
        players: 4,
        max_ticks: 42_000,
    },
    PinnedMap {
        id: "survival_extreme.v0002",
        zip_name: "survival_extreme.v0002.zip",
        url: "https://content.faforever.com/maps/survival_extreme.v0002.zip",
        sha256: "da75be5dd66cdfd9270ffbe09bf4fb1006d67e8020fa73a7644d88d6d54bf561",
        category: "survival-extreme",
        layout: MapTeamLayout::CoopAllied,
        players: 4,
        max_ticks: 18_000,
    },
    PinnedMap {
        id: "survival_horde.v0005",
        zip_name: "survival_horde.v0005.zip",
        url: "https://content.faforever.com/maps/survival_horde.v0005.zip",
        sha256: "8f5ef4a9b0a0d07b196eedee2114c32805602b9fe981f194be075bc43f1db142",
        category: "survival-horde",
        layout: MapTeamLayout::CoopAllied,
        players: 4,
        max_ticks: 42_000,
    },
    PinnedMap {
        id: "survival_horde_ee.v0021",
        zip_name: "survival_horde_ee.v0021.zip",
        url: "https://content.faforever.com/maps/survival_horde_ee.v0021.zip",
        sha256: "f4970afdf84dd040478a40737ebb1949db1adb5ead963e6e94d433774ee13da6",
        category: "survival-horde-ee",
        layout: MapTeamLayout::CoopAllied,
        players: 4,
        max_ticks: 42_000,
    },
    PinnedMap {
        id: "aeon_illuminate_survival.v0011",
        zip_name: "aeon_illuminate_survival.v0011.zip",
        url: "https://content.faforever.com/maps/aeon_illuminate_survival.v0011.zip",
        sha256: "ee5e79ada3640174e3e0ef58f6c5002a6b25d74b522e5fffd1eb4b53a633d602",
        category: "survival-adaptive",
        layout: MapTeamLayout::CoopAllied,
        players: 4,
        max_ticks: 42_000,
    },
    PinnedMap {
        id: "beach_survival_ee.v0005",
        zip_name: "beach_survival_ee.v0005.zip",
        url: "https://content.faforever.com/maps/beach_survival_ee.v0005.zip",
        sha256: "e8b7dae9c884218a4225659e562aed938f5f901f17d41fddb1368eafff2a2dcb",
        category: "survival-coastal",
        layout: MapTeamLayout::CoopAllied,
        players: 4,
        max_ticks: 42_000,
    },
    PinnedMap {
        id: "survival_versus.v0028",
        zip_name: "survival_versus.v0028.zip",
        url: "https://content.faforever.com/maps/survival_versus.v0028.zip",
        sha256: "6054adc8049ac20e9d0b9fc0ff6a8a0d6bd0493dd2664fdaf2035b021201ad2a",
        category: "survival-versus",
        layout: MapTeamLayout::TwoTeams,
        players: 4,
        max_ticks: 42_000,
    },
    PinnedMap {
        id: "adaptive_canis_river.v0001",
        zip_name: "adaptive_canis_river.v0001.zip",
        url: "https://content.faforever.com/maps/adaptive_canis_river.v0001.zip",
        sha256: "75398bdda45fa6603218d2948085fd8342453f177c53de7c84dad47b68a506cc",
        category: "adaptive-skirmish",
        layout: MapTeamLayout::TwoTeams,
        players: 2,
        max_ticks: 36_000,
    },
    PinnedMap {
        id: "faf_coop_theban_colony.v0001",
        zip_name: "faf_coop_theban_colony.v0001.zip",
        url: "https://content.faforever.com/maps/faf_coop_theban_colony.v0001.zip",
        sha256: "394885e08e860054f750fde29b9790ce1b88d949cefb1cddd19b14bb838175ad",
        category: "coop-scenario",
        layout: MapTeamLayout::CoopAllied,
        players: 1,
        max_ticks: 36_000,
    },
];

/// Configuration for running one headless map-script match.
#[derive(Debug, Clone)]
pub struct RunConfig {
    pub seed: u64,
    pub max_ticks: u64,
    pub players: usize,
    pub layout: MapTeamLayout,
    pub difficulty: Difficulty,
    pub threads: usize,
    pub category: &'static str,
    pub trace: bool,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            seed: DEFAULT_SEED,
            max_ticks: 36_000,
            players: 2,
            layout: MapTeamLayout::CoopAllied,
            difficulty: Difficulty::Normal,
            threads: 1,
            category: "custom",
            trace: false,
        }
    }
}

/// Summary of one headless run of a scripted map.
#[derive(Debug, Clone)]
pub struct RunSummary {
    pub map_id: String,
    pub map_name: String,
    pub category: String,
    pub has_custom_script: bool,
    pub armies: Vec<String>,
    pub scripted_mask: u16,
    pub ticks: u64,
    pub result: Option<GameResult>,
    pub result_label: String,
    pub sim_hash: String,
    pub script_digest: u64,
    pub report: ScriptReport,
    pub units_alive: usize,
    pub player_units_built: u32,
    pub total_kills: u32,
    pub elapsed_ms: f64,
    /// Periodic per-minute army snapshots + final snapshot (populated when `cfg.trace` is true).
    pub snapshots: Vec<(u64, String)>,
}

impl RunSummary {
    /// Simulation time reached, in seconds.
    pub fn game_time_s(&self) -> f64 {
        self.ticks as f64 / TICK_HZ as f64
    }

    /// Compact human-readable wave/stage summary for CLI tables and reports.
    pub fn stage_summary(&self) -> String {
        if self.category.starts_with("survival") {
            let first_s = self.report.first_enemy_spawn_tick.map(|t| t / TICK_HZ).unwrap_or(0);
            if self.report.enemy_units_spawned == 0 {
                "0 waves".to_string()
            } else {
                format!("{}w/{}u @{first_s}s", self.report.wave_bursts, self.report.enemy_units_spawned)
            }
        } else if self.category == "coop-scenario" {
            let stages = self
                .report
                .announcements
                .iter()
                .filter(|(_, m)| {
                    m.to_ascii_lowercase().contains("prologue") || m.to_ascii_lowercase().contains("mission")
                })
                .count()
                .max(usize::from(!self.report.objectives.is_empty()));
            format!("M{stages}/{}w/{}u", self.report.wave_bursts, self.report.enemy_units_spawned)
        } else {
            format!("skirmish({}b/{}k)", self.player_units_built, self.total_kills)
        }
    }

    /// Compact objectives summary (`done/total`, or `-` when map defines no `SimObjectives`).
    pub fn objectives_summary(&self) -> String {
        if self.report.objectives.is_empty() {
            "-".to_string()
        } else {
            let done = self.report.objectives_completed();
            let fail = self.report.objectives_failed();
            let total = self.report.objectives.len();
            if fail > 0 { format!("{done}/{total}({fail}F)") } else { format!("{done}/{total}") }
        }
    }

    /// True ONLY when the match reached an outcome through its intended play path — rejecting
    /// timeouts, disabled scripts, and trivially early / pre-wave collapses.
    pub fn completed(&self) -> bool {
        self.completion_failure_reason().is_none()
    }

    /// Returns `None` when the run satisfies the tightened completion bar, or a concise reason why
    /// it was rejected.
    pub fn completion_failure_reason(&self) -> Option<String> {
        if self.report.disabled_reason.is_some() {
            return Some("script disabled".into());
        }
        if self.result.is_none() {
            return Some("timeout".into());
        }
        let player_won = matches!(self.result, Some(GameResult::Victory(a)) if ((self.scripted_mask >> a) & 1) == 0);
        if self.category.starts_with("survival") {
            let Some(first_spawn) = self.report.first_enemy_spawn_tick else {
                return Some("ended with 0 enemy wave spawns".into());
            };
            if self.report.wave_bursts < 3 && !player_won {
                return Some(format!("ended after only {} wave burst(s)", self.report.wave_bursts));
            }
            if self.ticks < first_spawn.saturating_add(600) && !player_won {
                return Some(format!(
                    "ended {:.1}s after first wave (need >=60s combat)",
                    self.ticks.saturating_sub(first_spawn) as f64 / TICK_HZ as f64
                ));
            }
            if self.player_units_built == 0 {
                return Some("players built 0 units".into());
            }
            if self.total_kills < 20 {
                return Some(format!("too little combat ({} kills < 20)", self.total_kills));
            }
            return None;
        }
        if self.category == "coop-scenario" {
            if self.ticks < 600 {
                return Some(format!("ended too early ({:.1}s < 60s)", self.game_time_s()));
            }
            if self.report.objectives.is_empty() {
                return Some("no objectives assigned".into());
            }
            if self.report.objectives_completed() == 0 && self.report.objectives_failed() == 0 {
                return Some("ended without resolving any scenario objective".into());
            }
            if self.total_kills < 20 {
                return Some(format!("too little combat ({} kills < 20)", self.total_kills));
            }
            return None;
        }
        if self.category == "adaptive-skirmish" {
            if self.ticks < 1200 {
                return Some(format!("ended too early ({:.1}s < 120s)", self.game_time_s()));
            }
            if self.player_units_built < 10 || self.total_kills < 10 {
                return Some(format!(
                    "insufficient skirmish combat (built={}, kills={})",
                    self.player_units_built, self.total_kills
                ));
            }
            return None;
        }
        // Generic unpinned scripted map.
        if self.ticks < 600 && self.total_kills < 10 {
            return Some(format!("ended trivially early ({:.1}s, {} kills)", self.game_time_s(), self.total_kills));
        }
        None
    }
}

/// Fetches and SHA-256-verifies all 10 pinned community maps into `out_dir`, extracting each
/// into `out_dir/<id>`.
pub fn fetch_community_maps(out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let zips_dir = out_dir.join("zips");
    fs::create_dir_all(&zips_dir).map_err(|e| format!("create {}: {e}", zips_dir.display()))?;
    let mut dirs = Vec::with_capacity(COMMUNITY_MAPS.len());

    for pinned in COMMUNITY_MAPS {
        let zip_path = zips_dir.join(pinned.zip_name);
        let extract_dir = out_dir.join(pinned.id);

        // Reuse an already-cached verified zip in `out_dir/zips` or legacy `fa-unpack/phase99-maps`.
        let mut have_valid_zip = verify_file_sha256(&zip_path, pinned.sha256).unwrap_or(false);
        if !have_valid_zip {
            let alt = Path::new("fa-unpack/phase99-maps").join(pinned.zip_name);
            if verify_file_sha256(&alt, pinned.sha256).unwrap_or(false) {
                fs::copy(&alt, &zip_path)
                    .map_err(|e| format!("copy {} -> {}: {e}", alt.display(), zip_path.display()))?;
                have_valid_zip = true;
            }
        }
        if !have_valid_zip {
            eprintln!("fetching {} ...", pinned.url);
            http_fetch::download(pinned.url, &zip_path, Duration::from_secs(120))?;
            if !verify_file_sha256(&zip_path, pinned.sha256)? {
                let actual = file_sha256_hex(&zip_path).unwrap_or_default();
                let _ = fs::remove_file(&zip_path);
                return Err(format!(
                    "SHA-256 mismatch for {}: expected {}, got {}",
                    pinned.zip_name, pinned.sha256, actual
                ));
            }
        }

        if !has_scenario_lua(&extract_dir) {
            extract_zip_safely(&zip_path, &extract_dir)?;
        }
        if !has_scenario_lua(&extract_dir) {
            return Err(format!("extracted {} contains no *_scenario.lua", extract_dir.display()));
        }
        dirs.push(extract_dir);
    }
    Ok(dirs)
}

fn file_sha256_hex(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(sha256::hex(&sha256::digest(&bytes)))
}

fn verify_file_sha256(path: &Path, expected: &str) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    Ok(file_sha256_hex(path)?.eq_ignore_ascii_case(expected))
}

fn has_scenario_lua(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for e in rd.flatten() {
        if let Some(name) = e.file_name().to_str()
            && name.to_ascii_lowercase().ends_with("_scenario.lua")
        {
            return true;
        }
    }
    false
}

/// Safely extracts a community map zip archive into `dest`, flattening a single top-level
/// directory wrapper when present and rejecting any path-traversal entries.
/// Falls back to system `unzip` for BZip2/Deflate64 archives not supported by the pure-deflate `zip` crate.
fn extract_zip_safely(zip_path: &Path, dest: &Path) -> Result<(), String> {
    match extract_zip_rust(zip_path, dest) {
        Ok(()) => Ok(()),
        Err(e) if e.contains("Compression method not supported") => extract_zip_cli(zip_path, dest),
        Err(e) => Err(e),
    }
}

fn extract_zip_cli(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let tmp = dest.with_extension("extract-tmp");
    if tmp.exists() {
        let _ = fs::remove_dir_all(&tmp);
    }
    fs::create_dir_all(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
    let out = std::process::Command::new("unzip")
        .args(["-q", "-o"])
        .arg(zip_path)
        .arg("-d")
        .arg(&tmp)
        .output()
        .map_err(|e| format!("unzip not available ({e})"))?;
    if !out.status.success() {
        let _ = fs::remove_dir_all(&tmp);
        return Err(format!("unzip {} failed: {}", zip_path.display(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    if dest.exists() {
        fs::remove_dir_all(dest).map_err(|e| format!("clear {}: {e}", dest.display()))?;
    }
    let entries: Vec<PathBuf> =
        fs::read_dir(&tmp).map_err(|e| format!("read {}: {e}", tmp.display()))?.flatten().map(|e| e.path()).collect();
    if entries.len() == 1 && entries[0].is_dir() {
        fs::rename(&entries[0], dest).map_err(|e| format!("move {}: {e}", dest.display()))?;
        let _ = fs::remove_dir_all(&tmp);
    } else {
        fs::rename(&tmp, dest).map_err(|e| format!("move {}: {e}", dest.display()))?;
    }
    Ok(())
}

fn extract_zip_rust(zip_path: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("open {}: {e}", zip_path.display()))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("zip {}: {e}", zip_path.display()))?;

    // Check whether every non-empty entry shares one common top-level directory prefix.
    let mut common_top: Option<String> = None;
    let mut all_share_top = true;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| format!("zip entry {i}: {e}"))?;
        let norm = scd::entry_name(&entry).replace('\\', "/");
        let trimmed = norm.trim_start_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split('/');
        let first = parts.next().unwrap_or("");
        let has_rest = parts.next().is_some();
        if !has_rest && !trimmed.ends_with('/') {
            all_share_top = false;
            break;
        }
        match &common_top {
            None => common_top = Some(first.to_string()),
            Some(prev) if prev == first => {}
            Some(_) => {
                all_share_top = false;
                break;
            }
        }
    }

    if dest.exists() {
        fs::remove_dir_all(dest).map_err(|e| format!("clear {}: {e}", dest.display()))?;
    }
    fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;

    let strip_prefix = if all_share_top { common_top } else { None };
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("zip entry {i}: {e}"))?;
        let raw_name = scd::entry_name(&entry).replace('\\', "/");
        let mut rel = raw_name.trim_start_matches('/');
        if let Some(ref top) = strip_prefix
            && let Some(rest) = rel.strip_prefix(top.as_str())
        {
            rel = rest.trim_start_matches('/');
        }
        if rel.is_empty() || entry.is_dir() {
            continue;
        }
        let rel_path = Path::new(rel);
        for comp in rel_path.components() {
            if !matches!(comp, Component::Normal(_)) {
                return Err(format!("unsafe zip entry path: {}", scd::entry_name(&entry)));
            }
        }
        let out_path = dest.join(rel_path);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
        }
        let (size, compressed, name) = (entry.size(), entry.compressed_size(), scd::entry_name(&entry));
        let data =
            scd::read_entry_bounded(&mut entry, size, compressed, &name).map_err(|e| format!("extract {name}: {e}"))?;
        fs::write(&out_path, &data).map_err(|e| format!("write {}: {e}", out_path.display()))?;
    }
    Ok(())
}

/// Resolves a map argument (directory path, community-maps id, or game map id) into a [`MapContext`].
pub fn resolve_and_load_map(map_arg: &str, maps_dir: &Path, game_dir: &Path) -> Result<MapContext, String> {
    let candidate = Path::new(map_arg);
    if candidate.is_dir() {
        let dir = find_map_subdir(candidate)?;
        let id = dir.file_name().and_then(|s| s.to_str()).unwrap_or(map_arg).to_string();
        let files = scenario::map_files_from_dir(&id, &dir, game_dir, MapSource::Env)?
            .ok_or_else(|| format!("{} has no *_scenario.lua", dir.display()))?;
        return MapContext::load_files(game_dir, &files);
    }
    let in_maps = maps_dir.join(map_arg);
    if in_maps.is_dir() {
        let dir = find_map_subdir(&in_maps)?;
        let files = scenario::map_files_from_dir(map_arg, &dir, game_dir, MapSource::Env)?
            .ok_or_else(|| format!("{} has no *_scenario.lua", dir.display()))?;
        return MapContext::load_files(game_dir, &files);
    }
    let in_legacy = Path::new("fa-unpack/phase99-maps/extracted").join(map_arg);
    if in_legacy.is_dir() {
        let dir = find_map_subdir(&in_legacy)?;
        let files = scenario::map_files_from_dir(map_arg, &dir, game_dir, MapSource::Env)?
            .ok_or_else(|| format!("{} has no *_scenario.lua", dir.display()))?;
        return MapContext::load_files(game_dir, &files);
    }
    MapContext::load(game_dir, map_arg)
}

fn find_map_subdir(dir: &Path) -> Result<PathBuf, String> {
    if has_scenario_lua(dir) {
        return Ok(dir.to_path_buf());
    }
    let rd = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() && has_scenario_lua(&p) {
            return Ok(p);
        }
    }
    Err(format!("no *_scenario.lua found in {}", dir.display()))
}

/// Builds base player setups for a map and layout.
pub fn default_player_setups(map: &MapContext, players: usize, layout: MapTeamLayout) -> Vec<ArmySetup> {
    let count = players.max(1).min(map.starts.len().max(1)).min(8);
    // Order starts naturally (`ARMY_1`, `ARMY_2`, ..., `ARMY_10`) rather than lexicographically.
    let mut ordered = map.starts.clone();
    ordered.sort_by_key(|(a, _)| natural_key(a));

    let mut chosen: Vec<(String, (i64, i64), u8)> = Vec::with_capacity(count);
    if layout == MapTeamLayout::TwoTeams {
        let bottoms: Vec<_> =
            ordered.iter().filter(|(n, _)| n.to_ascii_uppercase().contains("BOTTOM")).cloned().collect();
        let tops: Vec<_> = ordered.iter().filter(|(n, _)| n.to_ascii_uppercase().contains("TOP")).cloned().collect();
        if !bottoms.is_empty() && !tops.is_empty() {
            for i in 0..count {
                let side = i % 2;
                let k = i / 2;
                let pick = if side == 0 {
                    bottoms.get(k).or_else(|| tops.get(k))
                } else {
                    tops.get(k).or_else(|| bottoms.get(k))
                };
                if let Some((n, p)) = pick {
                    chosen.push((n.clone(), *p, side as u8));
                }
            }
        }
    }
    if chosen.is_empty() {
        for i in 0..count {
            let (name, start) = ordered
                .get(i)
                .cloned()
                .unwrap_or_else(|| (format!("ARMY_{}", i + 1), (map.size.0 / 2, map.size.1 / 2)));
            let team = match layout {
                MapTeamLayout::CoopAllied => 0,
                MapTeamLayout::TwoTeams => (i % 2) as u8,
            };
            chosen.push((name, start, team));
        }
    }
    chosen
        .into_iter()
        .enumerate()
        .map(|(i, (name, start, team))| ArmySetup { name, faction: i % 4, start, team })
        .collect()
}

fn natural_key(s: &str) -> (String, u32, String) {
    let split = s.rfind(|c: char| !c.is_ascii_digit()).map(|i| i + 1).unwrap_or(0);
    let prefix = s[..split].to_ascii_uppercase();
    let num = s[split..].parse::<u32>().unwrap_or(0);
    (prefix, num, s.to_string())
}

/// Runs a single map headlessly for up to `cfg.max_ticks` using `cfg.threads` pathfinder threads.
pub fn run_headless_match(base_catalog: &Catalog, map: &MapContext, cfg: &RunConfig) -> Result<RunSummary, String> {
    let t0 = Instant::now();
    let mut catalog = base_catalog.clone();
    let base_setups = default_player_setups(map, cfg.players, cfg.layout);
    let prepared = map_script::prepare_for_map(map, &base_setups, &mut catalog);

    let mut world =
        Skirmish::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &prepared.setups, cfg.seed)?;
    world.attach_map(map);
    world.set_options(GameOptions::default());
    if cfg.threads > 1 {
        world.set_worker_pool(Some(Arc::new(WorkerPool::new(cfg.threads))));
    }
    if prepared.has_script {
        MapScriptRuntime::install(&mut world, map, &prepared, &BTreeMap::new())?;
    }

    let mut ais: Vec<ScriptedAi> = (0..world.armies().len())
        .filter(|&i| !world.is_scripted_army(i as ArmyId))
        .map(|i| ScriptedAi::with_difficulty(i as ArmyId, cfg.difficulty))
        .collect();

    let single_player_team = cfg.layout == MapTeamLayout::CoopAllied;
    let mut snapshots: Vec<(u64, String)> = Vec::new();
    let format_snapshot = |w: &Skirmish| -> String {
        let mut counts = vec![0usize; w.armies().len()];
        let mut acus = vec![false; w.armies().len()];
        for u in w.units().filter(|u| u.alive) {
            counts[u.army as usize] += 1;
            if u.role == crate::skirmish::Role::Commander {
                acus[u.army as usize] = true;
            }
        }
        let parts: Vec<String> = w
            .armies()
            .iter()
            .enumerate()
            .filter(|(i, a)| counts[*i] > 0 || a.kills > 0 || a.units_built > 0 || a.defeated)
            .map(|(i, a)| {
                let flag = if a.defeated {
                    "DEF"
                } else if acus[i] {
                    "ACU"
                } else {
                    "-"
                };
                format!("{}:{}u/{}b/{}k({})", a.name, counts[i], a.units_built, a.kills, flag)
            })
            .collect();
        format!("snapshot: {}", parts.join(" | "))
    };
    if cfg.trace {
        snapshots.push((world.tick(), format_snapshot(&world)));
    }
    while world.tick() < cfg.max_ticks && world.result().is_none() {
        // On a single-team co-op/survival map, a disabled script can never spawn waves or end the match.
        if single_player_team && world.map_script().is_some_and(MapScriptRuntime::is_disabled) {
            break;
        }
        for ai in &mut ais {
            for cmd in ai.decide(&world) {
                world.issue(ai.army, cmd);
            }
        }
        world.step();
        if cfg.trace && world.tick().is_multiple_of(600) {
            snapshots.push((world.tick(), format_snapshot(&world)));
        }
    }
    if cfg.trace && snapshots.last().is_none_or(|(t, _)| *t != world.tick()) {
        snapshots.push((world.tick(), format_snapshot(&world)));
    }

    let report = world.map_script().map(MapScriptRuntime::report).unwrap_or_default();
    let script_digest = world.map_script().map(MapScriptRuntime::digest).unwrap_or(0);
    let result = world.result();
    let result_label = match result {
        Some(GameResult::Victory(a)) => {
            let name = world.armies().get(a as usize).map(|x| x.name.as_str()).unwrap_or("?");
            format!("victory:{name}")
        }
        Some(GameResult::Draw) => "draw".to_string(),
        None if report.disabled_reason.is_some() => "script-disabled".to_string(),
        None => "timeout".to_string(),
    };
    let units_alive = world.units().filter(|u| u.alive).count();
    let player_units_built: u32 = world
        .armies()
        .iter()
        .enumerate()
        .filter(|(i, _)| ((prepared.scripted_mask >> i) & 1) == 0)
        .map(|(_, a)| a.units_built)
        .sum();
    let total_kills: u32 = world.armies().iter().map(|a| a.kills).sum();

    Ok(RunSummary {
        map_id: map.map_id.clone(),
        map_name: map.map_name.clone(),
        category: cfg.category.to_string(),
        has_custom_script: prepared.has_script,
        armies: world.armies().iter().map(|a| a.name.clone()).collect(),
        scripted_mask: prepared.scripted_mask,
        ticks: world.tick(),
        result,
        result_label,
        sim_hash: format!("{:016x}", world.state_hash()),
        script_digest,
        report,
        units_alive,
        player_units_built,
        total_kills,
        elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
        snapshots,
    })
}

/// Pairwise 1-thread vs N-thread suite result for one community map.
#[derive(Debug, Clone)]
pub struct SuiteMapResult {
    pub pinned: PinnedMap,
    pub load_error: Option<String>,
    pub run_1t: Option<RunSummary>,
    pub run_nt: Option<RunSummary>,
    pub deterministic: bool,
    pub passed: bool,
}

/// Runs the 10-map community suite (or a filtered subset) on 1 thread and `threads` threads.
pub fn run_suite(
    maps_dir: &Path,
    game_dir: &Path,
    threads: usize,
    seed: u64,
    difficulty: Difficulty,
    max_ticks_override: Option<u64>,
    filter: Option<&str>,
) -> Result<Vec<SuiteMapResult>, String> {
    let base_catalog = Catalog::load(game_dir)?;
    let mut results = Vec::new();

    for &pinned in COMMUNITY_MAPS {
        if let Some(f) = filter
            && !pinned.id.to_ascii_lowercase().contains(&f.to_ascii_lowercase())
        {
            continue;
        }
        let map = match resolve_and_load_map(pinned.id, maps_dir, game_dir) {
            Ok(m) => m,
            Err(e) => {
                results.push(SuiteMapResult {
                    pinned,
                    load_error: Some(e),
                    run_1t: None,
                    run_nt: None,
                    deterministic: false,
                    passed: false,
                });
                continue;
            }
        };
        let max_ticks = max_ticks_override.unwrap_or(pinned.max_ticks);
        let cfg_1t = RunConfig {
            seed,
            max_ticks,
            players: pinned.players,
            layout: pinned.layout,
            difficulty,
            threads: 1,
            category: pinned.category,
            trace: false,
        };
        let cfg_nt = RunConfig { threads: threads.max(2), ..cfg_1t.clone() };

        let run_1t = match run_headless_match(&base_catalog, &map, &cfg_1t) {
            Ok(r) => r,
            Err(e) => {
                results.push(SuiteMapResult {
                    pinned,
                    load_error: Some(format!("1t run error: {e}")),
                    run_1t: None,
                    run_nt: None,
                    deterministic: false,
                    passed: false,
                });
                continue;
            }
        };
        let run_nt = match run_headless_match(&base_catalog, &map, &cfg_nt) {
            Ok(r) => r,
            Err(e) => {
                results.push(SuiteMapResult {
                    pinned,
                    load_error: Some(format!("{threads}t run error: {e}")),
                    run_1t: Some(run_1t),
                    run_nt: None,
                    deterministic: false,
                    passed: false,
                });
                continue;
            }
        };

        let deterministic = run_1t.result == run_nt.result
            && run_1t.ticks == run_nt.ticks
            && run_1t.sim_hash == run_nt.sim_hash
            && run_1t.script_digest == run_nt.script_digest;
        let passed = run_1t.completed() && deterministic;

        results.push(SuiteMapResult {
            pinned,
            load_error: None,
            run_1t: Some(run_1t),
            run_nt: Some(run_nt),
            deterministic,
            passed,
        });
    }

    Ok(results)
}

// ---------------------------------------------------------------------------
// CLI entry point
// ---------------------------------------------------------------------------

pub fn cmd_mapscript(args: &[String]) -> Result<(), String> {
    let usage = "usage:\n  \
        farust mapscript fetch [OUT_DIR]\n  \
        farust mapscript check|report <MAP> [GAME_DIR] [--ticks N] [--seed S] [--players N] [--layout coop|teams] [--ai easy|normal|hard|adaptive|legacy] [--threads T] [--maps-dir DIR] [--trace] [--json]\n  \
        farust mapscript suite [MAPS_DIR] [GAME_DIR] [--threads N] [--max-ticks N] [--seed S] [--ai D] [--map FILTER] [--json]";
    let sub = args.get(2).map(String::as_str).ok_or_else(|| usage.to_string())?;
    match sub {
        "fetch" => {
            let out_dir = args
                .get(3)
                .filter(|a| !a.starts_with("--"))
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(DEFAULT_MAPS_DIR));
            let dirs = fetch_community_maps(&out_dir)?;
            println!("fetched and verified {} community script maps in {}:", dirs.len(), out_dir.display());
            for (p, d) in COMMUNITY_MAPS.iter().zip(&dirs) {
                println!("  {:42}  sha256={}..  -> {}", p.id, &p.sha256[..12], d.display());
            }
            Ok(())
        }
        "check" | "report" => cmd_check(args, usage),
        "suite" => cmd_suite(args),
        _ => Err(format!("unknown mapscript subcommand '{sub}'\n{usage}")),
    }
}

fn flag_str<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn parse_difficulty(s: Option<&str>) -> Result<Difficulty, String> {
    match s.unwrap_or("normal").to_ascii_lowercase().as_str() {
        "easy" => Ok(Difficulty::Easy),
        "normal" => Ok(Difficulty::Normal),
        "hard" => Ok(Difficulty::Hard),
        "adaptive" => Ok(Difficulty::Adaptive),
        "legacy" => Ok(Difficulty::Legacy),
        other => Err(format!("unknown --ai difficulty '{other}' (expected easy|normal|hard|adaptive|legacy)")),
    }
}

fn cmd_check(args: &[String], usage: &str) -> Result<(), String> {
    let mut pos: Vec<&str> = Vec::new();
    let mut i = 3usize;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "--ticks" | "--seed" | "--players" | "--layout" | "--ai" | "--threads" | "--maps-dir") {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        pos.push(a);
        i += 1;
    }
    let map_arg = pos.first().copied().ok_or_else(|| usage.to_string())?;
    let game_dir = pos.get(1).map(PathBuf::from).unwrap_or_else(scd::default_game_dir);
    let maps_dir = flag_str(args, "--maps-dir").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_MAPS_DIR));

    let pinned = COMMUNITY_MAPS.iter().find(|p| map_arg.contains(p.id));
    let ticks = flag_str(args, "--ticks")
        .map(|s| s.parse::<u64>().map_err(|_| format!("bad --ticks '{s}'")))
        .transpose()?
        .unwrap_or(600);
    let seed = flag_str(args, "--seed")
        .map(|s| s.parse::<u64>().map_err(|_| format!("bad --seed '{s}'")))
        .transpose()?
        .unwrap_or(DEFAULT_SEED);
    let players = flag_str(args, "--players")
        .map(|s| s.parse::<usize>().map_err(|_| format!("bad --players '{s}'")))
        .transpose()?
        .unwrap_or_else(|| pinned.map(|p| p.players).unwrap_or(2));
    let layout = match flag_str(args, "--layout") {
        Some("coop") => MapTeamLayout::CoopAllied,
        Some("teams") => MapTeamLayout::TwoTeams,
        Some(other) => return Err(format!("bad --layout '{other}' (expected coop|teams)")),
        None => pinned.map(|p| p.layout).unwrap_or(MapTeamLayout::CoopAllied),
    };
    let threads = flag_str(args, "--threads")
        .map(|s| s.parse::<usize>().map_err(|_| format!("bad --threads '{s}'")))
        .transpose()?
        .unwrap_or(1);
    let difficulty = parse_difficulty(flag_str(args, "--ai"))?;

    let trace = has_flag(args, "--trace");
    let catalog = Catalog::load(&game_dir)?;
    let map = resolve_and_load_map(map_arg, &maps_dir, &game_dir)?;
    let cfg = RunConfig {
        seed,
        max_ticks: ticks,
        players,
        layout,
        difficulty,
        threads,
        category: pinned.map(|p| p.category).unwrap_or("custom"),
        trace,
    };
    let s = run_headless_match(&catalog, &map, &cfg)?;

    if has_flag(args, "--json") {
        println!("{}", summary_json(&s));
        return Ok(());
    }

    println!("map:          {} ({})", s.map_name, s.map_id);
    let adaptive = map.script_info.as_ref().is_some_and(|i| i.adaptive_map);
    println!(
        "custom:       {} (report_id={}, has_script={}, adaptive={}, category={})",
        s.has_custom_script, s.report.map_id, s.report.has_custom_script, adaptive, s.category
    );
    println!("armies:       {} (scripted_mask=0x{:x})", s.armies.join(", "), s.scripted_mask);
    let comp = match s.completion_failure_reason() {
        None => "PASS".to_string(),
        Some(why) => format!("FAIL ({why})"),
    };
    println!(
        "outcome:      {} at tick {} ({:.1}s sim, {:.0}ms wall) | bar: {comp}",
        s.result_label,
        s.ticks,
        s.game_time_s(),
        s.elapsed_ms
    );
    println!(
        "progress:     stage={} | objectives={} | built={} | kills={} | alive={} | spawned={}+{} (last={}s)",
        s.stage_summary(),
        s.objectives_summary(),
        s.player_units_built,
        s.total_kills,
        s.units_alive,
        s.report.enemy_units_spawned,
        s.report.ally_units_spawned,
        s.report.last_enemy_spawn_tick.map(|t| t / TICK_HZ).unwrap_or(0)
    );
    if !s.report.acu_deaths.is_empty() || !s.report.def_unit_deaths.is_empty() {
        let acus: Vec<String> =
            s.report.acu_deaths.iter().map(|(t, a)| format!("{a}@{:.1}s", *t as f64 / TICK_HZ as f64)).collect();
        let defs: Vec<String> =
            s.report.def_unit_deaths.iter().map(|(t, u)| format!("{u}@{:.1}s", *t as f64 / TICK_HZ as f64)).collect();
        println!("key deaths:   ACUs=[{}] | watched=[{}]", acus.join(", "), defs.join(", "));
    }
    println!("sim_hash:     {} (script_digest=0x{:016x})", s.sim_hash, s.script_digest);
    println!(
        "calls:        {} supported, {} unsupported ({} distinct)",
        s.report.supported_calls,
        s.report.unsupported_total(),
        s.report.unsupported_calls.len()
    );
    if !s.report.loaded_modules.is_empty() {
        println!("modules ({}): {}", s.report.loaded_modules.len(), s.report.loaded_modules.join(", "));
    }
    if let Some(ref reason) = s.report.disabled_reason {
        println!("DISABLED:     {reason}");
    }
    if !s.report.thread_errors.is_empty() {
        println!("errors ({}):", s.report.thread_errors.len());
        for err in s.report.thread_errors.iter().take(20) {
            println!("  - {err}");
        }
    }
    if !s.report.announcements.is_empty() {
        println!("announcements ({}):", s.report.announcements.len());
        for (t, msg) in s.report.announcements.iter().take(15) {
            println!("  [{t:>6}] {msg}");
        }
    }
    if !s.report.objectives.is_empty() {
        println!("objectives ({}):", s.report.objectives.len());
        for obj in &s.report.objectives {
            let kind = if obj.primary { "primary" } else { "secondary" };
            println!("  [{}] ({kind}) {:?}: {}", obj.id, obj.status, obj.title);
        }
    }
    if !s.report.unsupported_calls.is_empty() {
        println!("unsupported calls ({} distinct):", s.report.unsupported_calls.len());
        for (name, count) in &s.report.unsupported_calls {
            println!("  {count:>6}x  {name}");
        }
    }
    if trace {
        let mut merged: Vec<(u64, u8, &str)> = Vec::with_capacity(s.snapshots.len() + s.report.trace.len());
        for (t, line) in &s.snapshots {
            merged.push((*t, 0, line.as_str()));
        }
        for (t, line) in &s.report.trace {
            merged.push((*t, 1, line.as_str()));
        }
        merged.sort_by_key(|&(t, k, _)| (t, k));
        println!("trace ({} entries):", merged.len());
        for (t, _, line) in merged {
            println!("  [{:>6} / {:>6.1}s] {line}", t, t as f64 / TICK_HZ as f64);
        }
    }
    Ok(())
}

fn cmd_suite(args: &[String]) -> Result<(), String> {
    let mut pos: Vec<&str> = Vec::new();
    let mut i = 3usize;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "--threads" | "--max-ticks" | "--seed" | "--ai" | "--map") {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        pos.push(a);
        i += 1;
    }
    let maps_dir = pos.first().map(PathBuf::from).unwrap_or_else(|| PathBuf::from(DEFAULT_MAPS_DIR));
    let game_dir = pos.get(1).map(PathBuf::from).unwrap_or_else(scd::default_game_dir);
    let threads = flag_str(args, "--threads")
        .map(|s| s.parse::<usize>().map_err(|_| format!("bad --threads '{s}'")))
        .transpose()?
        .unwrap_or(4);
    let max_ticks = flag_str(args, "--max-ticks")
        .map(|s| s.parse::<u64>().map_err(|_| format!("bad --max-ticks '{s}'")))
        .transpose()?;
    let seed = flag_str(args, "--seed")
        .map(|s| s.parse::<u64>().map_err(|_| format!("bad --seed '{s}'")))
        .transpose()?
        .unwrap_or(DEFAULT_SEED);
    let difficulty = parse_difficulty(flag_str(args, "--ai"))?;
    let filter = flag_str(args, "--map");

    let results = run_suite(&maps_dir, &game_dir, threads, seed, difficulty, max_ticks, filter)?;

    if has_flag(args, "--json") {
        let items: Vec<String> = results.iter().map(suite_item_json).collect();
        println!("[{}]", items.join(","));
        return Ok(());
    }

    let loaded = results.iter().filter(|r| r.load_error.is_none()).count();
    let completed = results.iter().filter(|r| r.run_1t.as_ref().is_some_and(RunSummary::completed)).count();
    let passed = results.iter().filter(|r| r.passed).count();

    println!(
        "{:<40} {:<17} {:<28} {:>7} {:>19} {:>7} {:>5} {:>5} {:>4} {:<16} {:>5} {:>4}",
        "MAP", "CATEGORY", "OUTCOME", "TIME_S", "STAGE/WAVES", "OBJ", "KILLS", "1t=Nt", "PASS", "HASH", "UNSUP", "ERRS"
    );
    println!("{}", "-".repeat(168));
    for r in &results {
        if let Some(ref err) = r.load_error {
            println!("{:<40} {:<17} LOAD_ERR: {}", r.pinned.id, r.pinned.category, err);
            continue;
        }
        let s1 = r.run_1t.as_ref().unwrap();
        let s2 = r.run_nt.as_ref().unwrap();
        let det = if r.deterministic { "OK" } else { "DIFF!" };
        let pass = if r.passed { "YES" } else { "NO" };
        println!(
            "{:<40} {:<17} {:<28} {:>7.1} {:>19} {:>7} {:>5} {:>5} {:>4} {:<16} {:>5} {:>4}",
            r.pinned.id,
            r.pinned.category,
            s1.result_label,
            s1.game_time_s(),
            s1.stage_summary(),
            s1.objectives_summary(),
            s1.total_kills,
            det,
            pass,
            s1.sim_hash,
            s1.report.unsupported_calls.len(),
            s1.report.thread_errors.len()
        );
        if let Some(why) = s1.completion_failure_reason() {
            println!("    not-completed: {why}");
        }
        if !r.deterministic {
            println!(
                "    MISMATCH: 1t=({}, tick {}, hash {}) vs {}t=({}, tick {}, hash {})",
                s1.result_label, s1.ticks, s1.sim_hash, threads, s2.result_label, s2.ticks, s2.sim_hash
            );
        }
        if !s1.report.thread_errors.is_empty() {
            println!("    errors: {}", s1.report.thread_errors.iter().take(3).cloned().collect::<Vec<_>>().join(" | "));
        }
        if !s1.report.unsupported_calls.is_empty() {
            let top: Vec<String> =
                s1.report.unsupported_calls.iter().take(8).map(|(k, v)| format!("{k}({v})")).collect();
            let extra = s1.report.unsupported_calls.len().saturating_sub(8);
            let suffix = if extra > 0 { format!(" (+{extra} more)") } else { String::new() };
            println!("    unsupported: {}{}", top.join(", "), suffix);
        }
    }
    println!("{}", "-".repeat(168));
    println!(
        "summary: loaded={}/{} completed={}/{} passed(completed + 1t=={}t)={}/{}",
        loaded,
        results.len(),
        completed,
        results.len(),
        threads,
        passed,
        results.len()
    );
    Ok(())
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn map_to_json(m: &BTreeMap<String, u32>) -> String {
    let parts: Vec<String> = m.iter().map(|(k, v)| format!("{}:{v}", json_escape(k))).collect();
    format!("{{{}}}", parts.join(","))
}

fn summary_json(s: &RunSummary) -> String {
    format!(
        "{{\"map_id\":{},\"map_name\":{},\"category\":{},\"custom_script\":{},\"ticks\":{},\"game_time_s\":{:.1},\"stage\":{},\"objectives\":{},\"wave_bursts\":{},\"enemy_units_spawned\":{},\"player_units_built\":{},\"total_kills\":{},\"completed\":{},\"outcome\":{},\"sim_hash\":{},\"script_digest\":\"{:016x}\",\"disabled\":{},\"errors\":{},\"supported_calls\":{},\"unsupported_calls\":{}}}",
        json_escape(&s.map_id),
        json_escape(&s.map_name),
        json_escape(&s.category),
        s.has_custom_script,
        s.ticks,
        s.game_time_s(),
        json_escape(&s.stage_summary()),
        json_escape(&s.objectives_summary()),
        s.report.wave_bursts,
        s.report.enemy_units_spawned,
        s.player_units_built,
        s.total_kills,
        s.completed(),
        json_escape(&s.result_label),
        json_escape(&s.sim_hash),
        s.script_digest,
        s.report.disabled_reason.is_some(),
        s.report.thread_errors.len(),
        s.report.supported_calls,
        map_to_json(&s.report.unsupported_calls)
    )
}

fn suite_item_json(r: &SuiteMapResult) -> String {
    let s1 = r.run_1t.as_ref().map(summary_json).unwrap_or_else(|| "null".into());
    let s2 = r.run_nt.as_ref().map(summary_json).unwrap_or_else(|| "null".into());
    let err = r.load_error.as_deref().map(json_escape).unwrap_or_else(|| "null".into());
    format!(
        "{{\"id\":{},\"category\":{},\"load_error\":{},\"deterministic\":{},\"passed\":{},\"run_1t\":{},\"run_nt\":{}}}",
        json_escape(r.pinned.id),
        json_escape(r.pinned.category),
        err,
        r.deterministic,
        r.passed,
        s1,
        s2
    )
}

#[cfg(test)]
#[path = "map_script_tests.rs"]
mod tests;
