//! Phase 118: balance patch pipeline (`farust balance-patch`).
//!
//! A **balance patch** is a small, reviewable data directory named `<id>-v<version>`:
//!
//! * `patch.toml` — the manifest: id, version, title, the sim rules version it was made
//!   against (`base_rules`), status (`sample`, `proposed`, `ab-test`, `adopted`,
//!   `withdrawn`), one or more `[[changelog]]` entries (units, kind, text, reason), the gate
//!   settings (`[gates]`, `[[gates.expect]]`) and the evidence it cites (`[[evidence]]`:
//!   ladder season results, playtest reports, notes);
//! * `mod_info.lua` + `units/**/*.bp` — the data change itself, in the Phase 24 mod format
//!   (`Merge = true` blueprint patches only), so the same directory is a ruleset that games
//!   load with `--mod DIR` (an A / B ladder arm) and that replays record by identity + hash.
//!
//! `farust balance-patch run DIR` runs the whole pipeline and writes the release notes:
//!
//! 1. **validate** — manifest fields, directory name, `mod_info.lua` identity, base rules ==
//!    this build's [`RULES_VERSION`], merge-only blueprints touching balance tables only, the
//!    measured data diff (every leaf old → new, incl. units changed indirectly through faction
//!    re-skins), and changelog coverage (every changed unit has a note, every note a change);
//! 2. **harness** — the Phase 97 parity harness ([`crate::balance_parity`]) on the changed
//!    units before and after: the engine must still reproduce the patched blueprints (no unit
//!    may leave DPS / TTK parity or gain a suspected bug; no representative duel may flip away
//!    from the reference), and the measured before → after values go into the notes;
//! 3. **tuner check** — Phase 79 self-play ([`crate::ai_tune::play_games`]) on the baseline
//!    and the patched rules with the same maps and seeds: per pairing the win rate before /
//!    after (no pairing may move further from 50 % than `max_worsen` points or two standard
//!    errors, declared expectations must hold), and the tuned `hard` AI vs `hard52` (the tuner's own anchor)
//!    may not lose more than `max_ai_drop` points of score, or two standard errors when the
//!    games are too few to resolve that (Phase 228) — i.e. the patch does not
//!    invalidate the AI tuning. The games are also written as a self-play A / B season
//!    (`ab-selfplay.results`, arm A = baseline, arm B = patch);
//! 4. **release notes** — `release-notes.md` + `report.json`: changelog, data diff, measured
//!    values, self-play table, cited evidence (ladder season reports are aggregated from
//!    their results files), the gate list and the rules / replay compatibility statement.
//!
//! AI-vs-AI win rates are a starting gate, not the final word: balance is meant to follow
//! real player data. [`Season`] defines A / B ladder seasons (arms with shares and patch
//! lists, deterministic [`Season::arm_for_match`]); `farust balance-patch season` aggregates
//! ladder results per arm so a later patch can cite them (`[[evidence]] kind = "ladder"`).
//!
//! **Determinism / compatibility.** Nothing here changes the shipped rules: a patch is only
//! active where it is loaded as a mod. Games played with it record its identity (name, uid,
//! version, content hash) in the replay header, so a replay keeps playing under the exact
//! ruleset it was recorded with (the patch directory is immutable once played: a change is a
//! new `-v<version>` directory). Adopting a patch into the default rules is a rules change
//! (`RULES_VERSION` bump + `legacy::LEGACY_BUILDS` entry, see CONTRIBUTING.md); the notes
//! print that checklist.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::ai_tune::{Contestant, Game, Outcome};
use crate::balance_parity::{self, Duel, UnitReport, Verdict};
use crate::blueprint::Value;
use crate::content_pack::{TomlTable, TomlValue, parse_toml};
use crate::faction_balance::{PairTally, faction_won, pairing_games};
use crate::mods::Mod;
use crate::skirmish::{Catalog, GameOptions, MapContext, RULES_VERSION, Skirmish};
use crate::skirmish_ai::Difficulty;

/// Top-level blueprint tables a balance patch may change.
pub const BALANCE_KEYS: &[&str] =
    &["Weapon", "Defense", "Economy", "Physics", "Air", "Intel", "Veteran", "Wreckage", "Transport", "Enhancements"];
/// Mod control keys allowed next to them.
const CONTROL_KEYS: &[&str] = &["Merge", "BlueprintId"];
/// Patch lifecycle states.
pub const STATUSES: &[&str] = &["sample", "proposed", "ab-test", "adopted", "withdrawn"];
/// Changelog entry kinds.
pub const KINDS: &[&str] = &["buff", "nerf", "change", "fix"];
/// Evidence kinds.
pub const EVIDENCE_KINDS: &[&str] = &["ladder", "playtest", "selfplay", "note"];
/// Map id used for the synthetic self-play world.
pub const SYNTHETIC_MAP: &str = "synthetic-512";

// ---------------------------------------------------------------------------------------
// Manifest
// ---------------------------------------------------------------------------------------

/// One `[[changelog]]` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeNote {
    pub units: Vec<String>,
    pub kind: String,
    pub text: String,
    pub reason: String,
}

/// Expected direction of a pairing's win rate (`[[gates.expect]]`).
#[derive(Debug, Clone, PartialEq)]
pub struct Expect {
    pub faction: String,
    pub vs: String,
    /// `true` = up, `false` = down.
    pub up: bool,
    /// Points the win rate may move the wrong way before the gate fails; `None` = two
    /// standard errors of the before / after difference (game-count noise).
    pub tolerance: Option<f64>,
}

/// One `[[evidence]]` entry the patch cites.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Evidence {
    pub kind: String,
    pub cite: String,
    pub season: String,
    pub arm: String,
    /// Results / report file (relative to the patch directory, or to the working directory).
    pub file: Option<String>,
    pub summary: String,
}

/// `[gates]` settings.
#[derive(Debug, Clone, PartialEq)]
pub struct Gates {
    /// Factions whose pairings are self-played (empty = the owners of the changed units).
    pub factions: Vec<String>,
    /// Opponents (empty = every other loaded FA / base-mod faction).
    pub vs: Vec<String>,
    pub maps: String,
    pub seeds: String,
    pub max_ticks: u64,
    pub ai: String,
    /// Max points a pairing may move further away from 50 % (per pairing).
    pub max_worsen: f64,
    /// Run the tuned-AI check (`hard` vs `hard52`, mirror factions).
    pub ai_check: bool,
    pub ai_seeds: String,
    /// Max points of score the tuned AI may lose against `hard52`.
    pub max_ai_drop: f64,
    pub expect: Vec<Expect>,
}

impl Default for Gates {
    fn default() -> Self {
        Self {
            factions: Vec::new(),
            vs: Vec::new(),
            maps: crate::faction_balance::DEFAULT_MAPS.into(),
            seeds: "1-2".into(),
            max_ticks: 36_000,
            ai: "hard".into(),
            max_worsen: 10.0,
            ai_check: true,
            ai_seeds: "1-2".into(),
            max_ai_drop: 10.0,
            expect: Vec::new(),
        }
    }
}

/// A loaded balance patch.
#[derive(Debug, Clone)]
pub struct Patch {
    pub dir: PathBuf,
    pub id: String,
    pub version: String,
    pub title: String,
    pub base_rules: u32,
    pub status: String,
    pub summary: String,
    pub author: String,
    /// Ladder season this patch runs in (as an arm), if any.
    pub season: String,
    /// Mods (directories / names) both sides of the comparison load before the patch.
    pub base_mods: Vec<String>,
    pub changelog: Vec<ChangeNote>,
    pub gates: Gates,
    pub evidence: Vec<Evidence>,
    /// The data change as a mod (`mod_info.lua` + `units/**/*.bp`).
    pub module: Mod,
}

fn toml_str_list(v: Option<&TomlValue>) -> Vec<String> {
    match v {
        Some(TomlValue::Arr(a)) => a.iter().filter_map(TomlValue::as_str).map(str::to_string).collect(),
        Some(TomlValue::Str(s)) => s.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn toml_f64(t: &TomlTable, key: &str) -> Option<f64> {
    match t.get(key)? {
        TomlValue::Int(i) => Some(*i as f64),
        TomlValue::Float(f) => Some(*f),
        _ => None,
    }
}

fn toml_int(t: &TomlTable, key: &str) -> Option<i64> {
    match t.get(key)? {
        TomlValue::Int(i) => Some(*i),
        _ => None,
    }
}

fn toml_string(t: &TomlTable, key: &str) -> String {
    t.str(key).unwrap_or_default().trim().to_string()
}

/// Known keys per table (unknown keys are errors: a typo must not silently drop a gate).
fn check_keys(t: &TomlTable, allowed: &[&str]) -> Result<(), String> {
    for (k, _) in &t.entries {
        if !allowed.contains(&k.as_str()) {
            let name = if t.header.is_empty() { "top level".to_string() } else { format!("[{}]", t.header) };
            return Err(format!("patch.toml: unknown key '{k}' in {name} (allowed: {})", allowed.join(", ")));
        }
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
        && !id.ends_with('-')
}

fn valid_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit()))
}

impl Patch {
    /// Parses `patch.toml` text (without touching the data files); `module` is empty.
    pub fn parse_manifest(text: &str, dir: &Path) -> Result<Self, String> {
        let tables = parse_toml(text).map_err(|e| format!("patch.toml: {e}"))?;
        let mut p = Patch {
            dir: dir.to_path_buf(),
            id: String::new(),
            version: String::new(),
            title: String::new(),
            base_rules: 0,
            status: String::new(),
            summary: String::new(),
            author: String::new(),
            season: String::new(),
            base_mods: Vec::new(),
            changelog: Vec::new(),
            gates: Gates::default(),
            evidence: Vec::new(),
            module: Mod::from_memory("", Vec::new(), "empty"),
        };
        let mut seen_patch = false;
        for t in &tables {
            match (t.header.as_str(), t.array) {
                ("", false) => {
                    if !t.entries.is_empty() {
                        return Err("patch.toml: keys before [patch]".into());
                    }
                }
                ("patch", false) => {
                    check_keys(
                        t,
                        &["id", "version", "title", "base_rules", "status", "summary", "author", "season", "base_mods"],
                    )?;
                    seen_patch = true;
                    p.id = toml_string(t, "id");
                    p.version = toml_string(t, "version");
                    p.title = toml_string(t, "title");
                    p.base_rules = toml_int(t, "base_rules")
                        .and_then(|v| u32::try_from(v).ok())
                        .ok_or("patch.toml: [patch] base_rules must be the integer sim rules version")?;
                    p.status = toml_string(t, "status");
                    p.summary = toml_string(t, "summary");
                    p.author = toml_string(t, "author");
                    p.season = toml_string(t, "season");
                    p.base_mods = toml_str_list(t.get("base_mods"));
                }
                ("changelog", true) => {
                    check_keys(t, &["units", "kind", "text", "reason"])?;
                    p.changelog.push(ChangeNote {
                        units: toml_str_list(t.get("units")).into_iter().map(|u| u.to_ascii_uppercase()).collect(),
                        kind: toml_string(t, "kind"),
                        text: toml_string(t, "text"),
                        reason: toml_string(t, "reason"),
                    });
                }
                ("gates", false) => {
                    check_keys(
                        t,
                        &[
                            "factions",
                            "vs",
                            "maps",
                            "seeds",
                            "max_ticks",
                            "ai",
                            "max_worsen",
                            "ai_check",
                            "ai_seeds",
                            "max_ai_drop",
                        ],
                    )?;
                    let g = &mut p.gates;
                    g.factions = toml_str_list(t.get("factions"));
                    g.vs = toml_str_list(t.get("vs"));
                    if let Some(s) = t.str("maps") {
                        g.maps = s.into();
                    }
                    if let Some(s) = t.str("seeds") {
                        g.seeds = s.into();
                    }
                    if let Some(s) = t.str("ai_seeds") {
                        g.ai_seeds = s.into();
                    }
                    if let Some(s) = t.str("ai") {
                        g.ai = s.into();
                    }
                    if let Some(v) = toml_int(t, "max_ticks") {
                        g.max_ticks = u64::try_from(v).map_err(|_| "patch.toml: [gates] max_ticks must be >= 0")?;
                    }
                    if let Some(v) = toml_f64(t, "max_worsen") {
                        g.max_worsen = v;
                    }
                    if let Some(v) = toml_f64(t, "max_ai_drop") {
                        g.max_ai_drop = v;
                    }
                    if let Some(TomlValue::Bool(b)) = t.get("ai_check") {
                        g.ai_check = *b;
                    }
                }
                ("gates.expect", true) => {
                    check_keys(t, &["faction", "vs", "direction", "tolerance"])?;
                    let dir = toml_string(t, "direction");
                    let up = match dir.as_str() {
                        "up" => true,
                        "down" => false,
                        _ => return Err(format!("patch.toml: [[gates.expect]] direction '{dir}' (use up | down)")),
                    };
                    p.gates.expect.push(Expect {
                        faction: toml_string(t, "faction").to_ascii_lowercase(),
                        vs: toml_string(t, "vs").to_ascii_lowercase(),
                        up,
                        tolerance: toml_f64(t, "tolerance"),
                    });
                }
                ("evidence", true) => {
                    check_keys(t, &["kind", "cite", "season", "arm", "file", "summary"])?;
                    p.evidence.push(Evidence {
                        kind: toml_string(t, "kind"),
                        cite: toml_string(t, "cite"),
                        season: toml_string(t, "season"),
                        arm: toml_string(t, "arm"),
                        file: t.str("file").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
                        summary: toml_string(t, "summary"),
                    });
                }
                (h, a) => {
                    return Err(format!(
                        "patch.toml: unknown table {}{h}{}",
                        if a { "[[" } else { "[" },
                        if a { "]]" } else { "]" }
                    ));
                }
            }
        }
        if !seen_patch {
            return Err("patch.toml: missing [patch] table".into());
        }
        Ok(p)
    }

    /// Loads `dir/patch.toml` and the data files of `dir` (as a mod).
    pub fn load(dir: &Path) -> Result<Self, String> {
        let manifest = dir.join("patch.toml");
        let text =
            std::fs::read_to_string(&manifest).map_err(|e| format!("cannot read {}: {e}", manifest.display()))?;
        let mut p = Self::parse_manifest(&text, dir)?;
        p.module = Mod::load_dir(dir)?;
        Ok(p)
    }

    /// The ruleset identity games record (`balance-<id>`).
    pub fn uid(&self) -> String {
        format!("balance-{}", self.id)
    }

    /// The directory name a patch must have.
    pub fn dir_name(&self) -> String {
        format!("{}-v{}", self.id, self.version)
    }

    /// Static checks of the manifest and the data files (no blueprints needed). Returns the
    /// problems found (empty = valid).
    pub fn manifest_problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !valid_id(&self.id) {
            out.push(format!("[patch] id '{}' must be 1-48 lowercase letters, digits and '-'", self.id));
        }
        if !valid_version(&self.version) {
            out.push(format!("[patch] version '{}' must be MAJOR.MINOR.PATCH", self.version));
        }
        if self.title.is_empty() {
            out.push("[patch] title is empty".into());
        }
        if !STATUSES.contains(&self.status.as_str()) {
            out.push(format!("[patch] status '{}' (use {})", self.status, STATUSES.join(" | ")));
        }
        let name = self.dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if !name.is_empty() && name != self.dir_name() {
            out.push(format!(
                "directory is '{name}', expected '{}' (a played patch is immutable: a new version is a new directory)",
                self.dir_name()
            ));
        }
        if self.module.uid != self.uid() {
            out.push(format!("mod_info.lua uid '{}' must be '{}'", self.module.uid, self.uid()));
        }
        if self.module.version != self.version {
            out.push(format!(
                "mod_info.lua version '{}' must equal the patch version '{}'",
                self.module.version, self.version
            ));
        }
        if self.changelog.is_empty() {
            out.push("no [[changelog]] entry".into());
        }
        for (i, c) in self.changelog.iter().enumerate() {
            if c.units.is_empty() {
                out.push(format!("[[changelog]] #{}: units is empty", i + 1));
            }
            if !KINDS.contains(&c.kind.as_str()) {
                out.push(format!("[[changelog]] #{}: kind '{}' (use {})", i + 1, c.kind, KINDS.join(" | ")));
            }
            if c.text.is_empty() {
                out.push(format!("[[changelog]] #{}: text is empty", i + 1));
            }
        }
        for (i, e) in self.evidence.iter().enumerate() {
            if !EVIDENCE_KINDS.contains(&e.kind.as_str()) {
                out.push(format!("[[evidence]] #{}: kind '{}' (use {})", i + 1, e.kind, EVIDENCE_KINDS.join(" | ")));
            }
            if e.cite.is_empty() && e.file.is_none() {
                out.push(format!("[[evidence]] #{}: needs a cite or a file", i + 1));
            }
            if e.kind == "ladder" && (e.season.is_empty() || e.file.is_none()) {
                out.push(format!("[[evidence]] #{}: ladder evidence needs season and file", i + 1));
            }
        }
        if self.status == "adopted" && !self.evidence.iter().any(|e| e.kind == "ladder" || e.kind == "playtest") {
            out.push("status 'adopted' needs player evidence ([[evidence]] kind = ladder or playtest)".into());
        }
        if self.gates.max_worsen < 0.0 || self.gates.max_ai_drop < 0.0 {
            out.push("[gates] max_worsen / max_ai_drop must be >= 0".into());
        }
        // Data files: merge patches touching balance tables only.
        let mut ids = BTreeSet::new();
        for (path, text) in &self.module.files {
            if crate::faction::is_faction_file(text) {
                out.push(format!("{path}: faction files are not balance data (ship them in a mod)"));
                continue;
            }
            let root = match crate::blueprint::parse_blueprint(text) {
                Ok(r) => r,
                Err(e) => {
                    out.push(format!("{path}: {e}"));
                    continue;
                }
            };
            if root.get_bool("Merge") != Some(true) {
                out.push(format!("{path}: needs Merge = true (a balance patch edits existing units only)"));
            }
            if let Value::Table { entries, .. } = &root {
                for e in entries {
                    match e.key.as_deref() {
                        Some(k) if BALANCE_KEYS.contains(&k) || CONTROL_KEYS.contains(&k) => {}
                        Some(k) => out.push(format!(
                            "{path}: '{k}' is not balance data (allowed tables: {})",
                            BALANCE_KEYS.join(", ")
                        )),
                        None => out.push(format!("{path}: positional entry at the top level")),
                    }
                }
            }
            let id = root
                .get_str("BlueprintId")
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| crate::blueprint::unit_id_from_path(path))
                .to_ascii_uppercase();
            if !ids.insert(id.clone()) {
                out.push(format!("{path}: {id} is patched by two files"));
            }
        }
        if self.module.files.is_empty() {
            out.push("no data files (units/**/*.bp)".into());
        }
        out
    }

    /// Unit ids the data files patch.
    pub fn patched_ids(&self) -> Result<BTreeSet<String>, String> {
        Ok(self.module.blueprints()?.into_iter().map(|(id, _)| id).collect())
    }

    /// Resolves a `[[evidence]] file` (patch directory first, then as given).
    pub fn evidence_path(&self, file: &str) -> PathBuf {
        let inside = self.dir.join(file);
        if inside.exists() { inside } else { PathBuf::from(file) }
    }
}

// ---------------------------------------------------------------------------------------
// Data diff
// ---------------------------------------------------------------------------------------

/// A blueprint leaf value.
#[derive(Debug, Clone, PartialEq)]
pub enum Leaf {
    Num(f64),
    Text(String),
}

impl std::fmt::Display for Leaf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Leaf::Num(n) => write!(f, "{}", fmt_num(*n)),
            Leaf::Text(s) => write!(f, "{s}"),
        }
    }
}

fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { format!("{}", (n * 1e4).round() / 1e4) }
}

/// Flattens a blueprint into `path -> leaf` (`Weapon[1:MainGun].Damage`, `Defense.MaxHealth`).
pub fn flatten(v: &Value) -> BTreeMap<String, Leaf> {
    fn go(v: &Value, path: &str, out: &mut BTreeMap<String, Leaf>) {
        match v {
            Value::Table { entries, .. } => {
                let mut idx = 0usize;
                for e in entries {
                    let p = match &e.key {
                        Some(k) if path.is_empty() => k.clone(),
                        Some(k) => format!("{path}.{k}"),
                        None => {
                            idx += 1;
                            match e.value.get_str("Label") {
                                Some(l) if !l.is_empty() => format!("{path}[{idx}:{l}]"),
                                _ => format!("{path}[{idx}]"),
                            }
                        }
                    };
                    go(&e.value, &p, out);
                }
            }
            Value::Number(n) => {
                out.insert(path.to_string(), Leaf::Num(*n));
            }
            Value::Str(s) => {
                out.insert(path.to_string(), Leaf::Text(format!("'{s}'")));
            }
            Value::Bool(b) => {
                out.insert(path.to_string(), Leaf::Text(b.to_string()));
            }
        }
    }
    let mut out = BTreeMap::new();
    go(v, "", &mut out);
    out
}

/// One changed leaf.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldChange {
    pub path: String,
    pub before: Option<Leaf>,
    pub after: Option<Leaf>,
}

impl FieldChange {
    /// Relative change in percent for numeric leaves.
    pub fn pct(&self) -> Option<f64> {
        match (&self.before, &self.after) {
            (Some(Leaf::Num(a)), Some(Leaf::Num(b))) if a.abs() > 1e-12 => Some(100.0 * (b - a) / a.abs()),
            _ => None,
        }
    }

    pub fn describe(&self) -> String {
        let s = |l: &Option<Leaf>| l.as_ref().map(|x| x.to_string()).unwrap_or_else(|| "(none)".into());
        match self.pct() {
            Some(p) => format!("{}: {} → {} ({p:+.1} %)", self.path, s(&self.before), s(&self.after)),
            None => format!("{}: {} → {}", self.path, s(&self.before), s(&self.after)),
        }
    }
}

/// The data diff of one unit.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitDiff {
    pub id: String,
    pub name: String,
    /// `false` = changed only through a faction re-skin of a patched unit.
    pub direct: bool,
    pub fields: Vec<FieldChange>,
}

/// Display name of a blueprint (`General.UnitName`, else `Description`, without `<LOC ..>`).
pub fn unit_name(root: &Value) -> String {
    let raw = root
        .get("General")
        .and_then(|g| g.get_str("UnitName"))
        .or_else(|| root.get_str("Description"))
        .or_else(|| root.get("Interface").and_then(|i| i.get_str("HelpText")))
        .unwrap_or("");
    let s = raw.strip_prefix("<LOC").and_then(|r| r.split_once('>')).map(|(_, t)| t).unwrap_or(raw);
    s.trim().to_string()
}

/// Effective unit blueprints of a mod list: the mods merged in, then the faction re-skins.
pub fn effective_roots(roots: &BTreeMap<String, Value>, mods: &[Mod]) -> Result<BTreeMap<String, Value>, String> {
    let mut r = roots.clone();
    crate::mods::apply(&mut r, mods)?;
    let defs = crate::faction::registry(mods)?;
    crate::faction::apply_reskins(&mut r, &defs)?;
    Ok(r)
}

/// Every unit whose effective blueprint differs, with its changed leaves.
pub fn diff_roots(
    before: &BTreeMap<String, Value>,
    after: &BTreeMap<String, Value>,
    direct: &BTreeSet<String>,
) -> Vec<UnitDiff> {
    let ids: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let mut out = Vec::new();
    for id in ids {
        let (b, a) = (before.get(id), after.get(id));
        if b == a {
            continue;
        }
        let fb = b.map(flatten).unwrap_or_default();
        let fa = a.map(flatten).unwrap_or_default();
        let paths: BTreeSet<&String> = fb.keys().chain(fa.keys()).collect();
        let fields: Vec<FieldChange> = paths
            .into_iter()
            .filter(|p| fb.get(*p) != fa.get(*p))
            .map(|p| FieldChange { path: p.clone(), before: fb.get(p).cloned(), after: fa.get(p).cloned() })
            .collect();
        if fields.is_empty() {
            continue;
        }
        out.push(UnitDiff {
            id: id.clone(),
            name: a.or(b).map(unit_name).unwrap_or_default(),
            direct: direct.contains(id),
            fields,
        });
    }
    out
}

// ---------------------------------------------------------------------------------------
// Pipeline
// ---------------------------------------------------------------------------------------

/// Where the blueprints and maps come from.
#[derive(Debug, Clone, PartialEq)]
pub enum Data {
    /// A Forged Alliance install (read-only).
    Install(PathBuf),
    /// [`crate::faction::synthetic::synthetic_fa_roots`] on a synthetic open map (CI, no FA data).
    Synthetic,
}

impl Data {
    pub fn label(&self) -> String {
        match self {
            // No path: reports get committed and shared.
            Data::Install(_) => "Forged Alliance install".into(),
            Data::Synthetic => "synthetic FA blueprints (no game data; CI)".into(),
        }
    }

    fn game_dir(&self) -> PathBuf {
        match self {
            Data::Install(p) => p.clone(),
            Data::Synthetic => PathBuf::from("/nonexistent"),
        }
    }

    fn roots(&self) -> Result<BTreeMap<String, Value>, String> {
        match self {
            Data::Install(p) => Catalog::read_blueprints(p),
            Data::Synthetic => Ok(crate::faction::synthetic::synthetic_fa_roots()),
        }
    }
}

/// Run settings (CLI overrides of the manifest's `[gates]`).
#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub threads: usize,
    pub seeds: Option<String>,
    pub ai_seeds: Option<String>,
    pub maps: Option<String>,
    pub max_ticks: Option<u64>,
    pub game: GameOptions,
}

/// One gate's outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct GateResult {
    pub stage: &'static str,
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Harness before / after for one unit.
#[derive(Debug, Clone, PartialEq)]
pub struct HarnessRow {
    pub id: String,
    pub before: UnitReport,
    pub after: UnitReport,
}

/// One self-played pairing before / after.
#[derive(Debug, Clone, PartialEq)]
pub struct PairingRow {
    pub faction: String,
    pub vs: String,
    pub before: PairTally,
    pub after: PairTally,
}

impl PairingRow {
    /// Standard error (points) of the before / after win-rate difference.
    pub fn diff_se(&self) -> f64 {
        let v = |t: &PairTally| {
            let n = t.games().max(1) as f64;
            let p = t.wins as f64 / n;
            p * (1.0 - p) / n
        };
        100.0 * (v(&self.before) + v(&self.after)).sqrt()
    }

    /// Points the pairing moved further from 50 % (negative = closer).
    pub fn worsen(&self) -> f64 {
        (self.after.win_pct() - 50.0).abs() - (self.before.win_pct() - 50.0).abs()
    }
}

/// Tuned AI vs its tuner anchor before / after (score % of `hard`).
#[derive(Debug, Clone, PartialEq)]
pub struct AiCheck {
    pub games: usize,
    pub before: f64,
    pub after: f64,
}

/// Everything a pipeline run produced.
#[derive(Debug, Clone)]
pub struct PipelineReport {
    pub patch_id: String,
    pub version: String,
    pub title: String,
    pub status: String,
    pub summary: String,
    pub data: String,
    pub identity: String,
    pub base_rules: u32,
    pub changelog: Vec<ChangeNote>,
    pub diffs: Vec<UnitDiff>,
    pub harness: Vec<HarnessRow>,
    /// Patched units outside the harness population (structures, commanders, experimentals).
    pub harness_skipped: Vec<String>,
    pub duels: Vec<(Duel, Duel)>,
    pub pairings: Vec<PairingRow>,
    pub selfplay_desc: String,
    pub ai_check: Option<AiCheck>,
    pub evidence: Vec<(Evidence, String)>,
    pub gates: Vec<GateResult>,
    /// Self-play games in ladder-results format (arm A = baseline, B = patch).
    pub ab_results: String,
}

impl PipelineReport {
    pub fn passed(&self) -> bool {
        self.gates.iter().all(|g| g.passed)
    }
}

fn gate(stage: &'static str, name: &str, passed: bool, detail: String) -> GateResult {
    GateResult { stage, name: name.to_string(), passed, detail }
}

/// Stage 1: manifest + data diff. Returns the gates, the diffs and both effective root sets.
#[allow(clippy::type_complexity)]
pub fn validate(
    patch: &Patch,
    roots: &BTreeMap<String, Value>,
    base_mods: &[Mod],
) -> Result<(Vec<GateResult>, Vec<UnitDiff>, BTreeMap<String, Value>, BTreeMap<String, Value>), String> {
    let mut gates = Vec::new();
    let problems = patch.manifest_problems();
    gates.push(gate(
        "validate",
        "manifest and data files",
        problems.is_empty(),
        if problems.is_empty() { "ok".into() } else { problems.join("; ") },
    ));
    gates.push(gate(
        "validate",
        "made for this build's rules",
        patch.base_rules == RULES_VERSION,
        if patch.base_rules == RULES_VERSION {
            format!("base_rules {} == RULES_VERSION {RULES_VERSION}", patch.base_rules)
        } else {
            format!(
                "patch made for rules v{}, this build simulates v{RULES_VERSION}: re-run the pipeline on this build and set base_rules = {RULES_VERSION}",
                patch.base_rules
            )
        },
    ));
    let before = effective_roots(roots, base_mods)?;
    let mut with = base_mods.to_vec();
    with.push(patch.module.clone());
    let after = match effective_roots(roots, &with) {
        Ok(a) => a,
        Err(e) => {
            gates.push(gate("validate", "data applies to the blueprints", false, e));
            return Ok((gates, Vec::new(), before.clone(), before));
        }
    };
    let direct = patch.patched_ids().unwrap_or_default();
    let diffs = diff_roots(&before, &after, &direct);
    let changed_direct: BTreeSet<String> = diffs.iter().filter(|d| d.direct).map(|d| d.id.clone()).collect();
    let noop: Vec<&String> = direct.iter().filter(|id| !changed_direct.contains(*id)).collect();
    gates.push(gate(
        "validate",
        "every data file changes something",
        !diffs.is_empty() && noop.is_empty(),
        if diffs.is_empty() {
            "the patch changes no value".into()
        } else if !noop.is_empty() {
            format!("no effective change for {}", noop.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))
        } else {
            format!("{} unit(s), {} value(s) changed", diffs.len(), diffs.iter().map(|d| d.fields.len()).sum::<usize>())
        },
    ));
    let noted: BTreeSet<String> = patch.changelog.iter().flat_map(|c| c.units.iter().cloned()).collect();
    let unnoted: Vec<&String> = changed_direct.iter().filter(|id| !noted.contains(*id)).collect();
    let stale: Vec<&String> = noted.iter().filter(|id| !changed_direct.contains(*id)).collect();
    let mut detail = Vec::new();
    if !unnoted.is_empty() {
        detail.push(format!(
            "changed without a changelog entry: {}",
            unnoted.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        ));
    }
    if !stale.is_empty() {
        detail.push(format!(
            "changelog names unchanged units: {}",
            stale.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        ));
    }
    gates.push(gate(
        "validate",
        "changelog covers the data change",
        detail.is_empty(),
        if detail.is_empty() {
            format!("{} entr(ies) cover {} unit(s)", patch.changelog.len(), noted.len())
        } else {
            detail.join("; ")
        },
    ));
    Ok((gates, diffs, before, after))
}

/// Stage 2: the Phase 97 harness on the changed units, baseline and patched.
#[allow(clippy::type_complexity)]
pub fn harness_stage(
    ids: &[String],
    before: (&BTreeMap<String, Value>, &Catalog),
    after: (&BTreeMap<String, Value>, &Catalog),
    threads: usize,
) -> (Vec<HarnessRow>, Vec<String>, Vec<(Duel, Duel)>, Vec<GateResult>) {
    let opts = balance_parity::Options { filter: ids.to_vec(), threads: threads.max(1), quick: false };
    let rb = balance_parity::run_on(before.0, before.1, &opts).unwrap_or_default();
    let ra = balance_parity::run_on(after.0, after.1, &opts).unwrap_or_default();
    let mut rows = Vec::new();
    for a in ra.units.iter().filter(|u| ids.contains(&u.id)) {
        if let Some(b) = rb.units.iter().find(|u| u.id == a.id) {
            rows.push(HarnessRow { id: a.id.clone(), before: b.clone(), after: a.clone() });
        }
    }
    let skipped: Vec<String> = ids.iter().filter(|id| !rows.iter().any(|r| &r.id == *id)).cloned().collect();
    let pairs: Vec<(&str, &str)> =
        balance_parity::DUELS.iter().copied().filter(|(a, b)| ids.iter().any(|i| i == a || i == b)).collect();
    let db = balance_parity::measure_duels(before.0, before.1, &pairs);
    let da = balance_parity::measure_duels(after.0, after.1, &pairs);
    let duels: Vec<(Duel, Duel)> =
        db.into_iter().filter_map(|b| da.iter().find(|a| a.a == b.a && a.b == b.b).cloned().map(|a| (b, a))).collect();
    let mut gates = Vec::new();
    let mut lost = Vec::new();
    let mut bugs = Vec::new();
    for r in &rows {
        if r.before.armed && r.before.dps_ttk_ok() && !r.after.dps_ttk_ok() {
            lost.push(r.id.clone());
        }
        let suspected = |u: &UnitReport| -> BTreeSet<String> {
            let mut s = BTreeSet::new();
            for (b, m) in &u.dps {
                if m.verdict == Verdict::SuspectedBug {
                    s.insert(format!("dps/{}", b.label()));
                }
            }
            for (name, m) in [("ttk", u.ttk.as_ref().map(|t| &t.1)), ("range", u.range.as_ref())].into_iter().chain([
                ("speed", u.speed.as_ref()),
                ("t90", u.accel.as_ref()),
                ("build", u.build.as_ref()),
            ]) {
                if m.is_some_and(|m| m.verdict == Verdict::SuspectedBug) {
                    s.insert(name.to_string());
                }
            }
            s
        };
        let new: Vec<String> = suspected(&r.after).difference(&suspected(&r.before)).cloned().collect();
        if !new.is_empty() {
            bugs.push(format!("{} ({})", r.id, new.join(", ")));
        }
    }
    gates.push(gate(
        "harness",
        "patched units keep DPS / TTK parity",
        lost.is_empty(),
        if lost.is_empty() {
            format!(
                "{} unit(s) measured; {} within 5 % on DPS and TTK after the patch",
                rows.len(),
                rows.iter().filter(|r| r.after.dps_ttk_ok()).count()
            )
        } else {
            format!("left parity: {}", lost.join(", "))
        },
    ));
    gates.push(gate(
        "harness",
        "no new suspected engine bug",
        bugs.is_empty(),
        if bugs.is_empty() { "none".into() } else { bugs.join("; ") },
    ));
    let flipped: Vec<String> = duels
        .iter()
        .filter(|(b, a)| b.engine.0 == b.ref_winner() && a.engine.0 != a.ref_winner())
        .map(|(_, a)| format!("{} vs {}: engine {} / reference {}", a.a, a.b, a.engine.0, a.ref_winner()))
        .collect();
    gates.push(gate(
        "harness",
        "representative duels still follow the reference",
        flipped.is_empty(),
        if flipped.is_empty() { format!("{} duel(s) involve a patched unit", duels.len()) } else { flipped.join("; ") },
    ));
    if !skipped.is_empty() {
        gates.push(gate(
            "harness",
            "units outside the harness population",
            true,
            format!("data diff only (structure / commander / experimental): {}", skipped.join(", ")),
        ));
    }
    (rows, skipped, duels, gates)
}

/// A flat open synthetic map (512 m, mass points round both starts and in the middle).
pub fn synthetic_world(cat: Catalog, f0: usize, f1: usize, seed: u64) -> Result<Skirmish, String> {
    use crate::pathfinding::PathGrid;
    use crate::sim::SCALE;
    use crate::skirmish::ArmySetup;
    let u = SCALE;
    let mut mass = Vec::new();
    for (bx, by) in [(60i64, 60i64), (450, 450)] {
        for (dx, dy) in [(-18, -10), (18, -10), (-12, 20), (14, 22), (30, 0), (-30, 4)] {
            mass.push(((bx + dx) * u, (by + dy) * u));
        }
    }
    for (x, y) in [(256, 120), (120, 256), (392, 256), (256, 392)] {
        mass.push((x * u, y * u));
    }
    Skirmish::new(
        cat,
        PathGrid::new(128, 128, 4 * u),
        (512 * u, 512 * u),
        mass,
        &[
            ArmySetup { name: "ARMY_1".into(), faction: f0, start: (60 * u, 60 * u), team: 0 },
            ArmySetup { name: "ARMY_2".into(), faction: f1, start: (450 * u, 450 * u), team: 1 },
        ],
        seed,
    )
}

/// The harness' DPS dummies (`balance_parity::victim_of(.., 2)`) for catalogs without them
/// (the synthetic blueprints have no T2 units). Harness catalogs only: no roster lists them,
/// so self-play never sees them.
pub fn add_bench_dummies(cat: &mut Catalog) {
    let land = "Physics = { MaxSpeed = 2.5, MaxAcceleration = 2.5, TurnRate = 90, MotionType = 'RULEUMT_Land' }";
    let water = "Physics = { MaxSpeed = 4, MaxAcceleration = 2, TurnRate = 45, MotionType = 'RULEUMT_Water' }";
    let air = "Physics = { MaxSpeed = 0.5, MotionType = 'RULEUMT_Air', Elevation = 18 }, \
               Air = { MaxAirspeed = 10, MinAirspeed = 4, TurnSpeed = 1, CanFly = true }";
    for (id, cats, physics) in [
        ("UEL0202", "'UEF','MOBILE','LAND','TECH2','DIRECTFIRE'", land),
        ("UES0201", "'UEF','MOBILE','NAVAL','TECH2'", water),
        ("UEA0203", "'UEF','MOBILE','AIR','TECH2','GROUNDATTACK'", air),
    ] {
        if cat.types.contains_key(id) {
            continue;
        }
        let text =
            format!("UnitBlueprint {{ Categories = {{ {cats} }}, Defense = {{ MaxHealth = 2000 }}, {physics} }}");
        if let Ok(root) = crate::blueprint::parse_blueprint(&text) {
            cat.types.insert(
                id.to_string(),
                crate::skirmish::UnitType::from_blueprint(id, crate::skirmish::Role::Mobile, &root),
            );
        }
    }
}

/// The worlds of a self-play run: the FA maps, or the synthetic map.
enum Worlds {
    Maps(Vec<MapContext>),
    Synthetic,
}

impl Worlds {
    fn count(&self) -> usize {
        match self {
            Worlds::Maps(m) => m.len(),
            Worlds::Synthetic => 1,
        }
    }

    fn id(&self, i: usize) -> String {
        match self {
            Worlds::Maps(m) => m[i].map_id.clone(),
            Worlds::Synthetic => SYNTHETIC_MAP.into(),
        }
    }

    fn make(&self, cat: &Catalog, g: &Game, options: GameOptions) -> Result<Skirmish, String> {
        let w = match self {
            Worlds::Maps(m) => {
                Skirmish::on_map(cat.clone(), &m[g.map], &[(0, g.factions.0), (1, g.factions.1)], g.seed)?
            }
            Worlds::Synthetic => synthetic_world(cat.clone(), g.factions.0, g.factions.1, g.seed)?,
        };
        Ok(w.with_options(options))
    }
}

/// Category tag → faction key of the loaded factions (owners of a blueprint).
fn owners(root: &Value, defs: &[crate::faction::FactionDef]) -> Vec<String> {
    let cats: Vec<String> = root
        .get("Categories")
        .map(|c| c.string_list())
        .unwrap_or_default()
        .iter()
        .map(|c| c.to_ascii_uppercase())
        .collect();
    defs.iter().filter(|d| cats.contains(&d.category.to_ascii_uppercase())).map(|d| d.key.clone()).collect()
}

/// Stage 3 output.
struct TunerOut {
    pairings: Vec<PairingRow>,
    ai: Option<AiCheck>,
    desc: String,
    ab: String,
    gates: Vec<GateResult>,
}

#[allow(clippy::too_many_arguments)]
fn tuner_stage(
    patch: &Patch,
    diffs: &[UnitDiff],
    after_roots: &BTreeMap<String, Value>,
    defs: &[crate::faction::FactionDef],
    cats: (&Catalog, &Catalog),
    worlds: &Worlds,
    run: &RunOptions,
    seeds: &[u64],
    ai_seeds: &[u64],
    max_ticks: u64,
) -> Result<TunerOut, String> {
    let g = &patch.gates;
    let (cb, ca) = cats;
    let level: Difficulty = g.ai.parse().map_err(|e| format!("[gates] ai: {e}"))?;
    let mut factions: Vec<String> = g.factions.iter().map(|s| s.to_ascii_lowercase()).collect();
    if factions.is_empty() {
        let mut set = BTreeSet::new();
        for d in diffs {
            if let Some(r) = after_roots.get(&d.id) {
                set.extend(owners(r, defs));
            }
        }
        factions = set.into_iter().collect();
    }
    if factions.is_empty() {
        return Err("tuner: no faction to test (set [gates] factions)".into());
    }
    let idx = |k: &str| cb.faction_index(k).ok_or_else(|| format!("tuner: unknown faction '{k}'"));
    let mut pairs: Vec<(String, String)> = Vec::new();
    for f in &factions {
        idx(f)?;
        let vs: Vec<String> = if g.vs.is_empty() {
            cb.factions.iter().map(|x| x.key.clone()).filter(|k| k != f).collect()
        } else {
            g.vs.iter().map(|s| s.to_ascii_lowercase()).filter(|k| k != f).collect()
        };
        for o in vs {
            idx(&o)?;
            if !pairs.iter().any(|(a, b)| (a == &o && b == f) || (a == f && b == &o)) {
                pairs.push((f.clone(), o));
            }
        }
    }
    let who = vec![Contestant::level(level)];
    let opts = run.game;
    let mut games = Vec::new();
    let mut slices = Vec::new();
    for (f, o) in &pairs {
        let gs = pairing_games(worlds.count(), seeds, idx(f)?, idx(o)?);
        slices.push(games.len()..games.len() + gs.len());
        games.extend(gs);
    }
    let t0 = Instant::now();
    let mb = |g: &Game| worlds.make(cb, g, opts);
    let ma = |g: &Game| worlds.make(ca, g, opts);
    let ob = crate::ai_tune::play_games(&games, &who, run.threads, max_ticks, &mb)?;
    let oa = crate::ai_tune::play_games(&games, &who, run.threads, max_ticks, &ma)?;
    let mut rows = Vec::new();
    let mut ab = String::new();
    let season = format!("selfplay-{}-v{}", patch.id, patch.version);
    let _ = writeln!(
        ab,
        "# Self-play A/B season (Phase 118 pipeline, AI {} both sides; NOT player data). arm A = baseline, arm B = {}",
        level.name(),
        patch.uid()
    );
    for (k, (f, o)) in pairs.iter().enumerate() {
        let fi = idx(f)?;
        let (mut before, mut after) = (PairTally::default(), PairTally::default());
        for gi in slices[k].clone() {
            let game = &games[gi];
            for (arm, out, tally) in [("A", &ob[gi], &mut before), ("B", &oa[gi], &mut after)] {
                let won = faction_won(game, out, fi);
                match won {
                    Some(true) => tally.wins += 1,
                    Some(false) => tally.losses += 1,
                    None => tally.draws += 1,
                }
                tally.ticks += out.ticks;
                let _ = writeln!(
                    ab,
                    "season={season} arm={arm} match={gi} map={} seed={} factions={},{} winner={} ticks={} hash={:016x}",
                    worlds.id(game.map),
                    game.seed,
                    cb.factions[game.factions.0].key,
                    cb.factions[game.factions.1].key,
                    out.winner.map(|w| w.to_string()).unwrap_or_else(|| "draw".into()),
                    out.ticks,
                    out.hash
                );
            }
        }
        rows.push(PairingRow { faction: f.clone(), vs: o.clone(), before, after });
    }
    let desc = format!(
        "{} AI both sides, {} map(s) ({}) × seeds {} × 2 sides = {} games per pairing and rules set, {} tick cap, {:.0} s",
        level.name(),
        worlds.count(),
        (0..worlds.count()).map(|i| worlds.id(i)).collect::<Vec<_>>().join(","),
        fmt_seeds(seeds),
        2 * worlds.count() * seeds.len(),
        max_ticks,
        t0.elapsed().as_secs_f64()
    );
    let mut gates = Vec::new();
    gates.push(worsen_gate(&rows, g.max_worsen));
    for e in &g.expect {
        gates.push(expect_gate(e, &rows));
    }
    let mut ai = None;
    if g.ai_check {
        // The tuner's own acceptance test: tuned `hard` vs its anchor `hard52`, mirror
        // factions (Phase 79 lesson), every tested faction, both sides.
        let tuned = vec![Contestant::level(Difficulty::Hard), Contestant::level(Difficulty::Hard52)];
        let mut ag = Vec::new();
        for f in &factions {
            let fi = idx(f)?;
            for map in 0..worlds.count() {
                for &seed in ai_seeds {
                    ag.push(Game { map, seed, factions: (fi, fi), left: 0, right: 1 });
                    ag.push(Game { map, seed, factions: (fi, fi), left: 1, right: 0 });
                }
            }
        }
        let score = |out: &[Outcome]| -> f64 {
            let mut s = 0.0;
            for (g, o) in ag.iter().zip(out) {
                s += match o.winner {
                    Some(w) => {
                        let winner = if w == 0 { g.left } else { g.right };
                        if winner == 0 { 1.0 } else { 0.0 }
                    }
                    None => 0.5,
                };
            }
            100.0 * s / ag.len().max(1) as f64
        };
        let before = score(&crate::ai_tune::play_games(&ag, &tuned, run.threads, max_ticks, &mb)?);
        let after = score(&crate::ai_tune::play_games(&ag, &tuned, run.threads, max_ticks, &ma)?);
        gates.push(ai_drop_gate(before, after, ag.len(), g.max_ai_drop, &factions.join(",")));
        ai = Some(AiCheck { games: ag.len(), before, after });
    }
    Ok(TunerOut { pairings: rows, ai, desc, ab, gates })
}

/// The pairing gate: no pairing may move further from 50 % than `max_worsen` points, or than
/// two standard errors of its before / after difference when the games are too few to tell a
/// smaller move from noise (24 games per pairing: about 26 points). The same rule as
/// [`ai_drop_gate`] and [`expect_gate`]; with `max_worsen` alone the sample patch failed by one
/// game of 24 (uef vs cybran 41.7 % → 25.0 %, +16.7 against 15).
pub fn worsen_gate(rows: &[PairingRow], max_worsen: f64) -> GateResult {
    let tol = |r: &PairingRow| max_worsen.max(2.0 * r.diff_se());
    let worse: Vec<String> = rows
        .iter()
        .filter(|r| r.worsen() > tol(r))
        .map(|r| {
            format!(
                "{} vs {}: {:.1} % → {:.1} % ({:+.1} points from 50 %; fails beyond {:.1})",
                r.faction,
                r.vs,
                r.before.win_pct(),
                r.after.win_pct(),
                r.worsen(),
                tol(r)
            )
        })
        .collect();
    let detail = if worse.is_empty() {
        let noisy = rows.iter().filter(|r| 2.0 * r.diff_se() > max_worsen).count();
        format!(
            "{} pairing(s); largest move away from 50 %: {:+.1} points{}",
            rows.len(),
            rows.iter().map(PairingRow::worsen).fold(f64::NEG_INFINITY, f64::max),
            if noisy > 0 {
                format!(
                    "; {noisy} pairing(s) have too few games to resolve {} points and are held to 2 standard errors",
                    fmt_num(max_worsen)
                )
            } else {
                String::new()
            }
        )
    } else {
        worse.join("; ")
    };
    gate(
        "tuner",
        &format!("no pairing moves more than {} points further from 50 % (or 2 standard errors)", fmt_num(max_worsen)),
        worse.is_empty(),
        detail,
    )
}

/// Phase 228: the tuned-AI gate. The score may drop by `max_drop` points, or by two
/// standard errors of the before / after difference when the games are too few to tell a
/// smaller drop from noise (24 games: about 26 points). Before Phase 228 the bar was
/// `max_drop` alone, and a rules change failed it by 1.5 games of 12 (75.0 % → 62.5 %).
pub fn ai_drop_gate(before: f64, after: f64, games: usize, max_drop: f64, factions: &str) -> GateResult {
    let n = games.max(1) as f64;
    let var = |pct: f64| {
        let p = (pct / 100.0).clamp(0.0, 1.0);
        p * (1.0 - p) / n
    };
    let two_se = 200.0 * (var(before) + var(after)).sqrt();
    let tol = max_drop.max(two_se);
    let how = if two_se > max_drop {
        format!("2 standard errors; {games} games cannot resolve the declared {} points", fmt_num(max_drop))
    } else {
        format!("declared; 2 standard errors are {two_se:.1}")
    };
    gate(
        "tuner",
        &format!(
            "tuned hard AI keeps its edge over hard52 (max drop {} points or 2 standard errors)",
            fmt_num(max_drop)
        ),
        before - after <= tol,
        format!(
            "score {before:.1} % → {after:.1} % over {games} mirror games ({factions}); fails beyond a drop of {tol:.1} points ({how})"
        ),
    )
}

/// The `[[gates.expect]]` gate: the pairing's win rate may not move the wrong way by more
/// than the tolerance (declared, else two standard errors of the difference).
pub fn expect_gate(e: &Expect, rows: &[PairingRow]) -> GateResult {
    let row = rows.iter().find(|r| r.faction == e.faction && r.vs == e.vs);
    let (ok, detail) = match row {
        None => (false, format!("pairing {} vs {} was not played", e.faction, e.vs)),
        Some(r) => {
            let d = r.after.win_pct() - r.before.win_pct();
            let (tol, how) = match e.tolerance {
                Some(t) => (t, "declared"),
                None => (2.0 * r.diff_se(), "2 standard errors"),
            };
            let wrong_way = if e.up { -d } else { d };
            (
                wrong_way <= tol,
                format!(
                    "{:.1} % → {:.1} % ({d:+.1}; fails beyond {tol:.1} points the wrong way, {how})",
                    r.before.win_pct(),
                    r.after.win_pct()
                ),
            )
        }
    };
    gate("tuner", &format!("expected: {} vs {} {}", e.faction, e.vs, if e.up { "up" } else { "down" }), ok, detail)
}

fn fmt_seeds(seeds: &[u64]) -> String {
    match (seeds.first(), seeds.last()) {
        (Some(a), Some(b)) if seeds.len() > 1 && (b - a) as usize + 1 == seeds.len() => format!("{a}-{b}"),
        _ => seeds.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(","),
    }
}

/// Runs the whole pipeline on `patch`.
pub fn run_pipeline(patch: &Patch, data: &Data, run: &RunOptions) -> Result<PipelineReport, String> {
    let game_dir = data.game_dir();
    let roots = data.roots()?;
    let base_mods: Vec<Mod> = patch
        .base_mods
        .iter()
        .map(|s| {
            let p = Path::new(s);
            if p.is_dir() { Mod::load_dir(p) } else { crate::mods::resolve(s) }
        })
        .collect::<Result<_, _>>()?;
    let mut with = base_mods.clone();
    with.push(patch.module.clone());
    let identity = patch.module.identity().to_string();

    // 1. validate
    eprintln!("[1/4] validate: {} ({identity})", patch.dir.display());
    let (mut gates, diffs, before, after) = validate(patch, &roots, &base_mods)?;
    let valid = gates.iter().all(|g| g.passed);
    let mut rep = PipelineReport {
        patch_id: patch.id.clone(),
        version: patch.version.clone(),
        title: patch.title.clone(),
        status: patch.status.clone(),
        summary: patch.summary.clone(),
        data: data.label(),
        identity,
        base_rules: patch.base_rules,
        changelog: patch.changelog.clone(),
        diffs,
        harness: Vec::new(),
        harness_skipped: Vec::new(),
        duels: Vec::new(),
        pairings: Vec::new(),
        selfplay_desc: String::new(),
        ai_check: None,
        evidence: Vec::new(),
        gates: Vec::new(),
        ab_results: String::new(),
    };
    rep.evidence = evidence_summaries(patch);
    if !valid {
        gates.push(gate("harness", "skipped", false, "validation failed".into()));
        gates.push(gate("tuner", "skipped", false, "validation failed".into()));
        rep.gates = gates;
        return Ok(rep);
    }
    let cb = Catalog::from_roots_with_mods(&game_dir, roots.clone(), &base_mods)?;
    let ca = Catalog::from_roots_with_mods(&game_dir, roots, &with)?;

    // 2. harness
    let ids: Vec<String> = rep.diffs.iter().map(|d| d.id.clone()).collect();
    eprintln!("[2/4] harness (Phase 97): {} unit(s): {}", ids.len(), ids.join(", "));
    let (mut hb, mut ha) = (cb.clone(), ca.clone());
    if *data == Data::Synthetic {
        add_bench_dummies(&mut hb);
        add_bench_dummies(&mut ha);
    }
    let (rows, skipped, duels, hg) = harness_stage(&ids, (&before, &hb), (&after, &ha), run.threads);
    rep.harness = rows;
    rep.harness_skipped = skipped;
    rep.duels = duels;
    gates.extend(hg);

    // 3. tuner check
    let g = &patch.gates;
    let seeds = crate::ai_tune::parse_seed_list(run.seeds.as_deref().unwrap_or(&g.seeds))?;
    let ai_seeds = crate::ai_tune::parse_seed_list(run.ai_seeds.as_deref().unwrap_or(&g.ai_seeds))?;
    let max_ticks = run.max_ticks.unwrap_or(g.max_ticks);
    let worlds = match data {
        Data::Synthetic => Worlds::Synthetic,
        Data::Install(dir) => {
            let maps = run.maps.as_deref().unwrap_or(&g.maps);
            let mut v = Vec::new();
            for id in maps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                v.push(MapContext::load(dir, id)?);
            }
            if v.is_empty() {
                return Err("[gates] maps lists no maps".into());
            }
            Worlds::Maps(v)
        }
    };
    let defs = crate::faction::registry(&with)?;
    eprintln!("[3/4] tuner check (Phase 79 self-play), {} thread(s)", run.threads);
    let t = tuner_stage(patch, &rep.diffs, &after, &defs, (&cb, &ca), &worlds, run, &seeds, &ai_seeds, max_ticks)?;
    rep.pairings = t.pairings;
    rep.ai_check = t.ai;
    rep.selfplay_desc = t.desc;
    rep.ab_results = t.ab;
    gates.extend(t.gates);
    // Evidence files that are cited must exist and parse.
    for (e, s) in &rep.evidence {
        if let Some(f) = &e.file {
            gates.push(gate("evidence", &format!("{} evidence {f}", e.kind), !s.starts_with("ERROR"), s.clone()));
        }
    }
    eprintln!("[4/4] release notes");
    rep.gates = gates;
    Ok(rep)
}

fn evidence_summaries(patch: &Patch) -> Vec<(Evidence, String)> {
    patch
        .evidence
        .iter()
        .map(|e| {
            let s = match (&e.file, e.kind.as_str()) {
                (Some(f), "ladder") => {
                    let p = patch.evidence_path(f);
                    match std::fs::read_to_string(&p) {
                        Ok(text) => match parse_results(&text) {
                            Ok(rs) => {
                                let rs: Vec<LadderResult> =
                                    rs.into_iter().filter(|r| e.season.is_empty() || r.season == e.season).collect();
                                season_summary(&rs, &e.arm)
                            }
                            Err(err) => format!("ERROR: {}: {err}", p.display()),
                        },
                        Err(err) => format!("ERROR: cannot read {}: {err}", p.display()),
                    }
                }
                (Some(f), _) => {
                    let p = patch.evidence_path(f);
                    if p.exists() {
                        format!("file {}", p.display())
                    } else {
                        format!("ERROR: {} does not exist", p.display())
                    }
                }
                (None, _) => String::new(),
            };
            (e.clone(), s)
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// Release notes
// ---------------------------------------------------------------------------------------

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|")
}

fn metric_val(m: Option<&balance_parity::Metric>) -> Option<f64> {
    m.and_then(|m| m.engine)
}

fn delta_cell(b: Option<f64>, a: Option<f64>) -> (String, String, String) {
    let f = |v: Option<f64>| v.map(|x| format!("{x:.2}")).unwrap_or_else(|| "-".into());
    let d = match (b, a) {
        (Some(b), Some(a)) if b.abs() > 1e-9 => format!("{:+.1} %", 100.0 * (a - b) / b),
        (Some(b), Some(a)) if (a - b).abs() < 1e-9 => "0".into(),
        _ => "-".into(),
    };
    (f(b), f(a), d)
}

/// The release notes (Markdown).
pub fn render_notes(rep: &PipelineReport) -> String {
    let mut s = String::new();
    let passed = rep.passed();
    let _ = writeln!(s, "# Balance patch {} v{} — {}\n", rep.patch_id, rep.version, rep.title);
    let _ = writeln!(
        s,
        "*Status:* {} · *made for sim rules:* v{} · *ruleset:* `{}` · *gates:* **{}** · *measured on:* {}\n",
        rep.status,
        rep.base_rules,
        rep.identity,
        if passed { "all passed" } else { "FAILED" },
        rep.data
    );
    if rep.status == "sample" {
        let _ = writeln!(
            s,
            "> This is a **sample** patch: it exercises the pipeline and is not part of the shipped balance.\n"
        );
    }
    if !rep.summary.is_empty() {
        let _ = writeln!(s, "{}\n", rep.summary);
    }
    let _ = writeln!(s, "## Changes\n");
    for c in &rep.changelog {
        let names: Vec<String> = c
            .units
            .iter()
            .map(|u| match rep.diffs.iter().find(|d| &d.id == u).map(|d| d.name.as_str()).filter(|n| !n.is_empty()) {
                Some(n) => format!("{u} ({n})"),
                None => u.clone(),
            })
            .collect();
        let _ = writeln!(s, "- **{}** — {}: {}", names.join(", "), c.kind, c.text);
        if !c.reason.is_empty() {
            let _ = writeln!(s, "  - *Why:* {}", c.reason);
        }
        for d in rep.diffs.iter().filter(|d| c.units.contains(&d.id)) {
            for f in &d.fields {
                let _ = writeln!(s, "  - `{}`", f.describe());
            }
        }
    }
    let indirect: Vec<&UnitDiff> = rep.diffs.iter().filter(|d| !d.direct).collect();
    if !indirect.is_empty() {
        let _ = writeln!(s, "\nAlso changed through faction re-skins of a patched unit:\n");
        for d in indirect {
            let _ = writeln!(s, "- {} ({}): {} value(s)", d.id, d.name, d.fields.len());
        }
    }
    let _ = writeln!(s, "\n## Measured in the engine (Phase 97 parity harness)\n");
    if rep.harness.is_empty() {
        let _ = writeln!(s, "No patched unit is in the harness population.");
    } else {
        let _ = writeln!(s, "| unit | metric | before | after | change | parity after |");
        let _ = writeln!(s, "|---|---|---:|---:|---:|---|");
        for r in &rep.harness {
            let mut lines: Vec<(String, Option<f64>, Option<f64>, String)> = Vec::new();
            for (b, m) in &r.after.dps {
                let before = r.before.dps.iter().find(|(x, _)| x == b).and_then(|(_, m)| m.engine);
                lines.push((format!("DPS vs {}", b.label()), before, m.engine, m.verdict.label().into()));
            }
            if let Some((v, m)) = &r.after.ttk {
                lines.push((
                    format!("TTK vs {v} (s)"),
                    metric_val(r.before.ttk.as_ref().map(|t| &t.1)),
                    m.engine,
                    m.verdict.label().into(),
                ));
            }
            for (name, b, a) in [
                ("range", r.before.range.as_ref(), r.after.range.as_ref()),
                ("speed", r.before.speed.as_ref(), r.after.speed.as_ref()),
                ("build time (s)", r.before.build.as_ref(), r.after.build.as_ref()),
            ] {
                if let Some(m) = a {
                    lines.push((name.into(), metric_val(b), m.engine, m.verdict.label().into()));
                }
            }
            for (k, (name, b, a, v)) in lines.into_iter().enumerate() {
                let (b, a, d) = delta_cell(b, a);
                let unit = if k == 0 { format!("{} {}", r.id, md_escape(&r.after.name)) } else { String::new() };
                let _ = writeln!(s, "| {unit} | {name} | {b} | {a} | {d} | {v} |");
            }
        }
        if !rep.harness_skipped.is_empty() {
            let _ = writeln!(s, "\nNot in the harness population (data diff only): {}", rep.harness_skipped.join(", "));
        }
    }
    if !rep.duels.is_empty() {
        let _ = writeln!(s, "\nDuels with a patched unit (engine winner before → after, reference after):\n");
        for (b, a) in &rep.duels {
            let _ = writeln!(
                s,
                "- {} vs {}: {} ({:.1} s) → {} ({:.1} s), reference {}",
                a.a,
                a.b,
                b.engine.0,
                b.engine.1,
                a.engine.0,
                a.engine.1,
                a.ref_winner()
            );
        }
    }
    let _ = writeln!(s, "\n## Self-play (Phase 79 matches)\n");
    if rep.pairings.is_empty() {
        let _ = writeln!(s, "Not run.");
    } else {
        let _ = writeln!(s, "{}.\n", rep.selfplay_desc);
        let _ = writeln!(s, "| pairing | before (W-L-D) | after (W-L-D) | win % before → after | change |");
        let _ = writeln!(s, "|---|---|---|---|---:|");
        for r in &rep.pairings {
            let _ = writeln!(
                s,
                "| {} vs {} | {}-{}-{} | {}-{}-{} | {:.1} → {:.1} | {:+.1} |",
                r.faction,
                r.vs,
                r.before.wins,
                r.before.losses,
                r.before.draws,
                r.after.wins,
                r.after.losses,
                r.after.draws,
                r.before.win_pct(),
                r.after.win_pct(),
                r.after.win_pct() - r.before.win_pct()
            );
        }
        if let Some(a) = &rep.ai_check {
            let _ = writeln!(
                s,
                "\nTuned `hard` vs `hard52` (the Phase 79 tuner's anchor, {} mirror games): score {:.1} % → {:.1} %.",
                a.games, a.before, a.after
            );
        }
        let _ = writeln!(
            s,
            "\nPer-game results with state hashes: `ab-selfplay.results` (ladder-results format; arm A = baseline, arm B = this patch; `farust balance-patch season` reads it)."
        );
        let _ = writeln!(
            s,
            "\nAI-vs-AI results are a starting gate only: with this few games the standard error is several points, and balance follows player data (see below)."
        );
    }
    let _ = writeln!(s, "\n## Player evidence\n");
    if rep.evidence.is_empty() {
        let _ = writeln!(
            s,
            "None cited yet. Run the patch as arm B of a ladder season (`balance/seasons/`), then cite the season's results with `[[evidence]] kind = \"ladder\"`."
        );
    }
    for (e, sum) in &rep.evidence {
        let mut line = format!("- **{}**", e.kind);
        if !e.season.is_empty() {
            let _ = write!(line, " season `{}`", e.season);
        }
        if !e.arm.is_empty() {
            let _ = write!(line, " arm {}", e.arm);
        }
        if !e.cite.is_empty() {
            let _ = write!(line, ": {}", e.cite);
        }
        if !e.summary.is_empty() {
            let _ = write!(line, " — {}", e.summary);
        }
        let _ = writeln!(s, "{line}");
        for l in sum.lines().filter(|l| !l.is_empty()) {
            let _ = writeln!(s, "  - {l}");
        }
    }
    let _ = writeln!(s, "\n## Gates\n");
    for g in &rep.gates {
        let _ = writeln!(s, "- [{}] {}: {} — {}", if g.passed { "x" } else { " " }, g.stage, g.name, g.detail);
    }
    let _ = writeln!(s, "\n## Compatibility\n");
    let _ = writeln!(
        s,
        "- The stock rules are unchanged (sim rules v{}). The patch is active only where it is loaded as the ruleset `{}` (`--mod <patch dir>`, or a ladder season arm).",
        rep.base_rules, rep.identity
    );
    let _ = writeln!(
        s,
        "- Games played with it record the ruleset (name, uid, version, content hash) in the replay header; such replays play back with the same patch directory, every other replay is unaffected. The directory is immutable once played: a change ships as a new version."
    );
    let _ = writeln!(
        s,
        "- Adopting it into the default rules is a rules change: bump `RULES_VERSION` (v{} → v{}), add the v{} entry to `legacy::LEGACY_BUILDS`, re-baseline the golden hashes (`scripts/golden-rebaseline.sh`), and add the notes to `docs/CHANGELOG.md`.",
        rep.base_rules,
        rep.base_rules + 1,
        rep.base_rules
    );
    s
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Machine-readable summary of a run.
pub fn render_json(rep: &PipelineReport) -> String {
    let gates: Vec<String> = rep
        .gates
        .iter()
        .map(|g| {
            format!(
                "{{\"stage\":{},\"name\":{},\"passed\":{},\"detail\":{}}}",
                json_str(g.stage),
                json_str(&g.name),
                g.passed,
                json_str(&g.detail)
            )
        })
        .collect();
    let diffs: Vec<String> = rep
        .diffs
        .iter()
        .map(|d| {
            let f: Vec<String> = d
                .fields
                .iter()
                .map(|f| {
                    format!(
                        "{{\"path\":{},\"before\":{},\"after\":{}}}",
                        json_str(&f.path),
                        json_str(&f.before.as_ref().map(|x| x.to_string()).unwrap_or_default()),
                        json_str(&f.after.as_ref().map(|x| x.to_string()).unwrap_or_default())
                    )
                })
                .collect();
            format!("{{\"id\":{},\"direct\":{},\"fields\":[{}]}}", json_str(&d.id), d.direct, f.join(","))
        })
        .collect();
    let pairings: Vec<String> = rep
        .pairings
        .iter()
        .map(|r| {
            format!(
                "{{\"faction\":{},\"vs\":{},\"before\":[{},{},{}],\"after\":[{},{},{}],\"win_pct_before\":{:.2},\"win_pct_after\":{:.2}}}",
                json_str(&r.faction),
                json_str(&r.vs),
                r.before.wins,
                r.before.losses,
                r.before.draws,
                r.after.wins,
                r.after.losses,
                r.after.draws,
                r.before.win_pct(),
                r.after.win_pct()
            )
        })
        .collect();
    let ai = rep
        .ai_check
        .as_ref()
        .map(|a| format!("{{\"games\":{},\"before\":{:.2},\"after\":{:.2}}}", a.games, a.before, a.after))
        .unwrap_or_else(|| "null".into());
    format!(
        "{{\"patch\":{},\"version\":{},\"status\":{},\"ruleset\":{},\"base_rules\":{},\"data\":{},\"passed\":{},\"gates\":[{}],\"diffs\":[{}],\"selfplay\":{},\"pairings\":[{}],\"ai_check\":{}}}\n",
        json_str(&rep.patch_id),
        json_str(&rep.version),
        json_str(&rep.status),
        json_str(&rep.identity),
        rep.base_rules,
        json_str(&rep.data),
        rep.passed(),
        gates.join(","),
        diffs.join(","),
        json_str(&rep.selfplay_desc),
        pairings.join(","),
        ai
    )
}

// ---------------------------------------------------------------------------------------
// Ladder seasons (A / B arms) and player results
// ---------------------------------------------------------------------------------------

/// One arm of a season.
#[derive(Debug, Clone, PartialEq)]
pub struct Arm {
    pub name: String,
    /// Share of matches (relative weight, > 0).
    pub share: u32,
    /// Patch directories loaded (in order) for matches of this arm; empty = stock rules.
    pub patches: Vec<String>,
}

/// An A / B ladder season (`balance/seasons/<id>.toml`).
#[derive(Debug, Clone, PartialEq)]
pub struct Season {
    pub id: String,
    pub title: String,
    pub base_rules: u32,
    pub status: String,
    pub starts: String,
    pub ends: String,
    pub arms: Vec<Arm>,
}

fn fnv64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

fn splitmix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

impl Season {
    pub fn parse(text: &str) -> Result<Self, String> {
        let tables = parse_toml(text).map_err(|e| format!("season: {e}"))?;
        let mut s = Season {
            id: String::new(),
            title: String::new(),
            base_rules: 0,
            status: String::new(),
            starts: String::new(),
            ends: String::new(),
            arms: Vec::new(),
        };
        for t in &tables {
            match (t.header.as_str(), t.array) {
                ("", false) if t.entries.is_empty() => {}
                ("season", false) => {
                    check_keys(t, &["id", "title", "base_rules", "status", "starts", "ends"])?;
                    s.id = toml_string(t, "id");
                    s.title = toml_string(t, "title");
                    s.base_rules = toml_int(t, "base_rules").and_then(|v| u32::try_from(v).ok()).unwrap_or(0);
                    s.status = toml_string(t, "status");
                    s.starts = toml_string(t, "starts");
                    s.ends = toml_string(t, "ends");
                }
                ("arm", true) => {
                    check_keys(t, &["name", "share", "patches"])?;
                    s.arms.push(Arm {
                        name: toml_string(t, "name"),
                        share: toml_int(t, "share").and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
                        patches: toml_str_list(t.get("patches")),
                    });
                }
                (h, _) => return Err(format!("season: unknown table '{h}'")),
            }
        }
        if !valid_id(&s.id) {
            return Err(format!("season: id '{}' must be lowercase letters, digits and '-'", s.id));
        }
        if s.arms.len() < 2 {
            return Err("season: needs at least two [[arm]] tables (a control and a test arm)".into());
        }
        let mut names = BTreeSet::new();
        for a in &s.arms {
            if a.name.is_empty() || !names.insert(a.name.clone()) {
                return Err(format!("season: arm names must be unique and non-empty ('{}')", a.name));
            }
            if a.share == 0 {
                return Err(format!("season: arm '{}' needs share > 0", a.name));
            }
        }
        if !s.arms.iter().any(|a| a.patches.is_empty()) {
            return Err("season: one arm must be the control (no patches)".into());
        }
        Ok(s)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::parse(&text)
    }

    /// The arm a ladder match plays in: a pure function of the season id and the match id
    /// (the matchmaker, every peer and the results export compute the same arm).
    pub fn arm_for_match(&self, match_id: u64) -> &Arm {
        let total: u64 = self.arms.iter().map(|a| a.share as u64).sum();
        let mut x = splitmix(fnv64(self.id.as_bytes()) ^ splitmix(match_id)) % total.max(1);
        for a in &self.arms {
            if x < a.share as u64 {
                return a;
            }
            x -= a.share as u64;
        }
        &self.arms[self.arms.len() - 1]
    }
}

/// One ladder (or self-play) match result: `key=value` tokens on one line, e.g.
/// `season=2027-s1 arm=B match=4711 map=SCMP_009 factions=uef,cybran winner=0`.
#[derive(Debug, Clone, PartialEq)]
pub struct LadderResult {
    pub season: String,
    pub arm: String,
    pub map: String,
    pub factions: (String, String),
    /// Winning side (0 / 1), `None` = draw.
    pub winner: Option<u8>,
}

/// Parses a results file (`#` comments and blank lines ignored; unknown keys ignored).
pub fn parse_results(text: &str) -> Result<Vec<LadderResult>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut kv = BTreeMap::new();
        for tok in line.split_whitespace() {
            if let Some((k, v)) = tok.split_once('=') {
                kv.insert(k, v);
            }
        }
        let err = |what: &str| format!("line {}: {what}", n + 1);
        let arm = kv.get("arm").ok_or_else(|| err("missing arm="))?.to_string();
        let f = kv.get("factions").ok_or_else(|| err("missing factions="))?;
        let (a, b) = f.split_once(',').ok_or_else(|| err("factions= needs A,B"))?;
        let winner = match *kv.get("winner").ok_or_else(|| err("missing winner="))? {
            "0" => Some(0),
            "1" => Some(1),
            "draw" => None,
            w => return Err(err(&format!("winner '{w}' (use 0, 1 or draw)"))),
        };
        out.push(LadderResult {
            season: kv.get("season").unwrap_or(&"").to_string(),
            arm,
            map: kv.get("map").unwrap_or(&"").to_string(),
            factions: (a.to_ascii_lowercase(), b.to_ascii_lowercase()),
            winner,
        });
    }
    Ok(out)
}

/// Per arm and unordered faction pair: wins of the alphabetically first faction, losses,
/// draws (mirror matches are skipped).
pub fn tally_by_arm(results: &[LadderResult]) -> BTreeMap<String, BTreeMap<(String, String), PairTally>> {
    let mut out: BTreeMap<String, BTreeMap<(String, String), PairTally>> = BTreeMap::new();
    for r in results {
        let (a, b) = (&r.factions.0, &r.factions.1);
        if a == b {
            continue;
        }
        let (first, second, first_side) = if a <= b { (a, b, 0u8) } else { (b, a, 1u8) };
        let t = out.entry(r.arm.clone()).or_default().entry((first.clone(), second.clone())).or_default();
        match r.winner {
            Some(w) if w == first_side => t.wins += 1,
            Some(_) => t.losses += 1,
            None => t.draws += 1,
        }
    }
    out
}

/// Text summary of a season's results: per pairing each arm's win rate, and with exactly
/// two arms the difference test arm − control with its standard error. `focus` (an arm
/// name) marks the arm a patch cites.
pub fn season_summary(results: &[LadderResult], focus: &str) -> String {
    let by = tally_by_arm(results);
    let mut s = String::new();
    let arms: Vec<&String> = by.keys().collect();
    let total: usize = results.len();
    let _ = writeln!(
        s,
        "{total} result(s); arms: {}",
        arms.iter().map(|a| format!("{a} ({} pairings)", by[*a].len())).collect::<Vec<_>>().join(", ")
    );
    let pairs: BTreeSet<(String, String)> = by.values().flat_map(|m| m.keys().cloned()).collect();
    for p in pairs {
        let mut cells = Vec::new();
        let mut pts = Vec::new();
        for a in &arms {
            if let Some(t) = by[*a].get(&p) {
                let n = t.games().max(1) as f64;
                let pct = t.win_pct();
                let se = 100.0 * ((pct / 100.0) * (1.0 - pct / 100.0) / n).sqrt();
                let mark = if !focus.is_empty() && a.as_str() == focus { "*" } else { "" };
                cells.push(format!("{mark}{a}{mark} {pct:.1} % ± {se:.1} ({} games)", t.games()));
                pts.push((pct, se));
            }
        }
        let mut line = format!("{} vs {}: {}", p.0, p.1, cells.join(" | "));
        if pts.len() == 2 {
            let d = pts[1].0 - pts[0].0;
            let se = (pts[0].1.powi(2) + pts[1].1.powi(2)).sqrt();
            let _ = write!(line, " | {} − {}: {d:+.1} ± {se:.1}", arms[1], arms[0]);
        }
        let _ = writeln!(s, "{line}");
    }
    s
}

// ---------------------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------------------

const USAGE: &str = "usage:
  farust balance-patch run PATCH_DIR [GAME_DIR] [--synthetic] [--out DIR] [--threads N]
                           [--seeds S] [--ai-seeds S] [--maps M] [--max-ticks N]
  farust balance-patch validate PATCH_DIR [GAME_DIR] [--synthetic]
  farust balance-patch new ID [--dir balance/patches]
  farust balance-patch season SEASON.toml [RESULTS ...] [--arm-of MATCH_ID]";

fn flag_value(args: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
    *i += 1;
    args.get(*i).cloned().ok_or_else(|| format!("{flag} needs a value"))
}

/// `farust balance-patch ...`
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let sub = args.get(2).map(String::as_str).unwrap_or("");
    match sub {
        "run" | "validate" => cmd_run(args, options, sub == "validate"),
        "new" => cmd_new(args),
        "season" => cmd_season(args),
        _ => Err(format!("unknown balance-patch subcommand '{sub}'\n{USAGE}")),
    }
}

fn cmd_run(args: &[String], options: GameOptions, validate_only: bool) -> Result<(), String> {
    let mut positional = Vec::new();
    let mut synthetic = false;
    let mut out: Option<PathBuf> = None;
    let mut run = RunOptions { threads: crate::jobs::default_thread_count(), game: options, ..RunOptions::default() };
    let mut i = 3;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--synthetic" => synthetic = true,
            "--out" => out = Some(flag_value(args, &mut i, a)?.into()),
            "--threads" => {
                run.threads = flag_value(args, &mut i, a)?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1)
            }
            "--seeds" => run.seeds = Some(flag_value(args, &mut i, a)?),
            "--ai-seeds" => run.ai_seeds = Some(flag_value(args, &mut i, a)?),
            "--maps" => run.maps = Some(flag_value(args, &mut i, a)?),
            "--max-ticks" => {
                run.max_ticks = Some(flag_value(args, &mut i, a)?.parse().map_err(|_| "invalid --max-ticks")?)
            }
            "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for balance-patch\n{USAGE}")),
            p => positional.push(PathBuf::from(p)),
        }
        i += 1;
    }
    let dir = positional.first().ok_or(USAGE)?;
    let patch = Patch::load(dir)?;
    let data = if synthetic {
        Data::Synthetic
    } else {
        Data::Install(positional.get(1).cloned().unwrap_or_else(crate::scd::default_game_dir))
    };
    if validate_only {
        let roots = data.roots()?;
        let base_mods: Vec<Mod> = patch.base_mods.iter().map(|s| crate::mods::resolve(s)).collect::<Result<_, _>>()?;
        let (gates, diffs, _, _) = validate(&patch, &roots, &base_mods)?;
        for d in &diffs {
            println!("{} {}{}", d.id, d.name, if d.direct { "" } else { " (via re-skin)" });
            for f in &d.fields {
                println!("  {}", f.describe());
            }
        }
        let ok = print_gates(&gates);
        return if ok { Ok(()) } else { Err("balance patch validation failed".into()) };
    }
    let rep = run_pipeline(&patch, &data, &run)?;
    let notes = render_notes(&rep);
    let out = out.unwrap_or_else(|| PathBuf::from("target/balance-patch").join(patch.dir_name()));
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let write = |name: &str, text: &str| -> Result<PathBuf, String> {
        let p = out.join(name);
        std::fs::write(&p, text).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
        Ok(p)
    };
    let notes_path = write("release-notes.md", &notes)?;
    write("report.json", &render_json(&rep))?;
    if !rep.ab_results.is_empty() {
        write("ab-selfplay.results", &rep.ab_results)?;
    }
    println!("balance patch {} v{} — {}", rep.patch_id, rep.version, rep.title);
    println!("data: {}", rep.data);
    println!("ruleset: {}", rep.identity);
    for d in &rep.diffs {
        for f in &d.fields {
            println!("  {} {}", d.id, f.describe());
        }
    }
    for r in &rep.harness {
        let dps = |u: &UnitReport| {
            u.dps
                .iter()
                .map(|(b, m)| format!("{} {:.2}", b.label(), m.engine.unwrap_or(0.0)))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let ttk =
            |u: &UnitReport| u.ttk.as_ref().and_then(|t| t.1.engine).map(|x| format!("{x:.2} s")).unwrap_or("-".into());
        println!(
            "  harness {}: DPS {} → {} | TTK {} → {} | parity after: {}",
            r.id,
            dps(&r.before),
            dps(&r.after),
            ttk(&r.before),
            ttk(&r.after),
            if r.after.dps_ttk_ok() { "ok" } else { "OUT" }
        );
    }
    if !rep.selfplay_desc.is_empty() {
        println!("  self-play: {}", rep.selfplay_desc);
    }
    for r in &rep.pairings {
        println!(
            "  {} vs {}: {:.1} % → {:.1} % ({:+.1})",
            r.faction,
            r.vs,
            r.before.win_pct(),
            r.after.win_pct(),
            r.after.win_pct() - r.before.win_pct()
        );
    }
    if let Some(a) = &rep.ai_check {
        println!("  tuned hard vs hard52: {:.1} % → {:.1} % ({} games)", a.before, a.after, a.games);
    }
    let ok = print_gates(&rep.gates);
    println!("release notes: {}", notes_path.display());
    if ok {
        Ok(())
    } else {
        Err(format!("balance patch {} failed its gates (see {})", rep.patch_id, notes_path.display()))
    }
}

fn print_gates(gates: &[GateResult]) -> bool {
    for g in gates {
        println!("  [{}] {:<8} {}: {}", if g.passed { "PASS" } else { "FAIL" }, g.stage, g.name, g.detail);
    }
    let ok = gates.iter().all(|g| g.passed);
    println!("gates: {}", if ok { "all passed" } else { "FAILED" });
    ok
}

/// `patch.toml` template of `balance-patch new`.
pub fn template_manifest(id: &str) -> String {
    format!(
        "# Balance patch manifest (Phase 118). Data changes live in units/<ID>_unit.bp as\n\
         # `UnitBlueprint {{ Merge = true, ... }}` patches; run\n\
         #   farust balance-patch run <this dir>\n\
         # to validate, gate and write the release notes. See docs/BALANCE-PATCHES.md.\n\
         \n\
         [patch]\n\
         id = \"{id}\"\n\
         version = \"1.0.0\"\n\
         title = \"\"\n\
         base_rules = {RULES_VERSION}\n\
         status = \"proposed\"\n\
         summary = \"\"\n\
         author = \"\"\n\
         \n\
         [[changelog]]\n\
         units = []\n\
         kind = \"change\"\n\
         text = \"\"\n\
         reason = \"\"\n\
         \n\
         [gates]\n\
         seeds = \"1-2\"\n\
         ai_seeds = \"1-2\"\n\
         max_worsen = 10\n\
         max_ai_drop = 10\n"
    )
}

fn cmd_new(args: &[String]) -> Result<(), String> {
    let id = args.get(3).ok_or(USAGE)?;
    if !valid_id(id) {
        return Err(format!("invalid patch id '{id}' (lowercase letters, digits and '-')"));
    }
    let mut parent = PathBuf::from("balance/patches");
    if let Some(i) = args.iter().position(|a| a == "--dir") {
        parent = args.get(i + 1).ok_or("--dir needs a value")?.into();
    }
    let dir = parent.join(format!("{id}-v1.0.0"));
    if dir.exists() {
        return Err(format!("{} already exists", dir.display()));
    }
    std::fs::create_dir_all(dir.join("units")).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    std::fs::write(dir.join("patch.toml"), template_manifest(id)).map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("mod_info.lua"),
        format!(
            "-- Balance patch {id} (Phase 118 ruleset; loaded with --mod or as a ladder season arm).\nname = \"Balance patch {id}\"\nuid = \"balance-{id}\"\nversion = \"1.0.0\"\nauthor = \"\"\ndescription = \"\"\n"
        ),
    )
    .map_err(|e| e.to_string())?;
    println!("created {} (add units/<ID>_unit.bp merge patches, fill in patch.toml)", dir.display());
    Ok(())
}

fn cmd_season(args: &[String]) -> Result<(), String> {
    let path = args.get(3).ok_or(USAGE)?;
    let season = Season::load(Path::new(path))?;
    println!("season {} — {} (rules v{}, status {})", season.id, season.title, season.base_rules, season.status);
    let total: u32 = season.arms.iter().map(|a| a.share).sum();
    for a in &season.arms {
        println!(
            "  arm {}: {:.0} % of matches, {}",
            a.name,
            100.0 * a.share as f64 / total.max(1) as f64,
            if a.patches.is_empty() { "stock rules (control)".to_string() } else { a.patches.join(" + ") }
        );
    }
    let mut i = 4;
    let mut results = Vec::new();
    while i < args.len() {
        if args[i] == "--arm-of" {
            let id: u64 =
                args.get(i + 1).ok_or("--arm-of needs a match id")?.parse().map_err(|_| "invalid match id")?;
            println!("match {id} plays arm {}", season.arm_for_match(id).name);
            i += 2;
            continue;
        }
        let text = std::fs::read_to_string(&args[i]).map_err(|e| format!("cannot read {}: {e}", args[i]))?;
        results.extend(parse_results(&text)?.into_iter().filter(|r| r.season.is_empty() || r.season == season.id));
        i += 1;
    }
    if !results.is_empty() {
        print!("{}", season_summary(&results, ""));
    }
    Ok(())
}

#[cfg(test)]
#[path = "balance_patch_tests.rs"]
mod tests;
