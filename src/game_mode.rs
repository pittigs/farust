//! Phase 103: game modes as data (`*.farust-mode`).
//!
//! A game mode is a small line-based text file (`#` comments) the sim runs next to (and
//! independently of) a mission script. Built-in modes live in `data/modes/` and are compiled
//! in; mods ship more in `modes/*.farust-mode` (Phase 88 packs) and users drop them into
//! `<data>/farust/modes/`.
//!
//! ```text
//! mode koth "King of the Hill"          # id (a-z 0-9 _ -) and display name
//! describe "Hold the hill ..."          # lobby tooltip
//! victory assassination                 # base defeat rule (assassination|supremacy|annihilation|sandbox)
//! hill center radius 40                 # hill: `center`, `X,Z` or a map marker; radius in units (repeatable)
//! hill_rotate 2:00                      # with several hills, only one scores at a time, round-robin (else all score)
//! hill_points 1                         # points per second while one team alone holds it
//! hill_target 300                       # first team to this many points wins (0 = none)
//! time_limit 25:00                      # most points then wins (tie = draw)
//!
//! players allied                        # survival: every player army on one team
//! wave_army "Wave Forces" faction cybran# the scripted attacker (no Commander, no AI)
//! spawn edges                           # map-edge spawns away from the players (or `spawn X,Z|MARKER`, repeatable)
//! per_player                            # wave counts × number of players
//! wave 2:00 tank x3 scout x2            # tokens: tank scout artillery t2 t3 interceptor bomber gunship experimental | blueprint id
//! survive waves                         # win: every wave spawned and destroyed
//! survive 25:00                         # win: still standing at this time
//! ```
//!
//! A mode with only `victory` (assassination / supremacy / annihilation / sandbox) is just the
//! Phase 18 [`GameOptions::victory`]; nothing else is stored. A mode with rules (hill or waves)
//! travels as its source text in the lockstep handshake and the replay header, and every peer
//! installs the same [`ModeRuntime`] into its tick-0 world. Its state is part of the state hash.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::flowfield::NavDomain;
use crate::pathfinding::PathGrid;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    ArmyId, ArmySetup, Catalog, Command, GameOptions, GameResult, MAX_ARMIES, MapContext, Role, Skirmish, UnitId,
    VictoryCondition,
};

/// File extension of a mode file.
pub const MODE_EXT: &str = "farust-mode";

/// Built-in modes in lobby order (the first is the default).
pub const BUILTIN: [&str; 6] = [
    include_str!("../data/modes/assassination.farust-mode"),
    include_str!("../data/modes/supremacy.farust-mode"),
    include_str!("../data/modes/annihilation.farust-mode"),
    include_str!("../data/modes/koth.farust-mode"),
    include_str!("../data/modes/survival.farust-mode"),
    include_str!("../data/modes/sandbox.farust-mode"),
];

/// Wave units without orders are sent at the nearest player unit this often.
const RETARGET_TICKS: u64 = 5 * TICK_HZ;
/// Hill scoring period (once per second).
const HILL_PERIOD: u64 = TICK_HZ;

/// Where a hill or a wave spawn lies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModePlace {
    /// Centre of the playable area (the map without one).
    Center,
    Pos((i64, i64)),
    Marker(String),
}

/// SEB-60: one hill's geometry (`hill PLACE radius R`, repeatable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HillSpot {
    pub at: ModePlace,
    /// Radius in milli-units.
    pub radius: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HillRule {
    pub spots: Vec<HillSpot>,
    /// Points per second for the sole holder.
    pub points: u32,
    /// First team to this score wins (0 = only the time limit decides).
    pub target: u32,
    /// Ticks; at this tick the best score wins (0 = no limit).
    pub time_limit: u64,
    /// SEB-60: rotation period in ticks (0 = every hill scores at once). With rotation
    /// only hill `(tick / period) % spots.len()` is active and scores.
    pub rotate_ticks: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnRule {
    /// Points along the map edges far from every player start.
    Edges,
    Places(Vec<ModePlace>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wave {
    /// Spawn tick.
    pub at: u64,
    /// `(token, count)` groups.
    pub groups: Vec<(String, u32)>,
    /// Source line (lint).
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurvivalRule {
    pub army_name: String,
    pub faction: String,
    pub allied: bool,
    pub spawns: SpawnRule,
    pub per_player: bool,
    pub waves: Vec<Wave>,
    pub survive_waves: bool,
    /// Ticks (0 = none).
    pub survive_ticks: u64,
}

/// A parsed mode file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameMode {
    pub id: String,
    pub name: String,
    pub describe: String,
    pub victory: VictoryCondition,
    pub hill: Option<HillRule>,
    pub survival: Option<SurvivalRule>,
    /// The full source (what the handshake and the replay carry).
    pub source: String,
}

fn parse_time(s: &str) -> Result<u64, String> {
    let (m, sec) = s.split_once(':').ok_or_else(|| format!("bad time '{s}' (m:ss)"))?;
    let m: u64 = m.parse().map_err(|_| format!("bad time '{s}'"))?;
    let sec: u64 = sec.parse().map_err(|_| format!("bad time '{s}'"))?;
    if sec >= 60 || sec_len(s) != 2 {
        return Err(format!("bad time '{s}' (m:ss)"));
    }
    Ok((m * 60 + sec) * TICK_HZ)
}

fn sec_len(s: &str) -> usize {
    s.split_once(':').map(|(_, b)| b.len()).unwrap_or(0)
}

/// `m:ss` of a tick count.
pub fn fmt_time(ticks: u64) -> String {
    let s = ticks / TICK_HZ;
    format!("{}:{:02}", s / 60, s % 60)
}

fn parse_place(s: &str) -> Result<ModePlace, String> {
    if s.eq_ignore_ascii_case("center") || s.eq_ignore_ascii_case("centre") {
        return Ok(ModePlace::Center);
    }
    if let Some((x, z)) = s.split_once(',') {
        let f = |v: &str| v.trim().parse::<f64>().map_err(|_| format!("bad position '{s}'"));
        let (x, z) = (f(x)?, f(z)?);
        if !(0.0..=100_000.0).contains(&x) || !(0.0..=100_000.0).contains(&z) {
            return Err(format!("position '{s}' out of range"));
        }
        return Ok(ModePlace::Pos(((x * SCALE as f64).round() as i64, (z * SCALE as f64).round() as i64)));
    }
    if s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == ' ') && !s.is_empty() {
        return Ok(ModePlace::Marker(s.to_string()));
    }
    Err(format!("bad place '{s}' (center, X,Z or a marker name)"))
}

/// Splits a line into tokens; `"quoted text"` is one token (quotes removed).
fn tokens(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut had_quote = false;
    for ch in line.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                had_quote = true;
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() || had_quote {
                    out.push(std::mem::take(&mut cur));
                    had_quote = false;
                }
            }
            c => cur.push(c),
        }
    }
    if quoted {
        return Err("unterminated string".into());
    }
    if !cur.is_empty() || had_quote {
        out.push(cur);
    }
    Ok(out)
}

fn strip_comment(line: &str) -> &str {
    let mut quoted = false;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            '#' if !quoted => return &line[..i],
            _ => {}
        }
    }
    line
}

/// Unit-group token `TOKEN xN`.
fn parse_count(s: &str) -> Result<u32, String> {
    let n = s.strip_prefix('x').or_else(|| s.strip_prefix('X')).ok_or_else(|| format!("expected xN, got '{s}'"))?;
    let n: u32 = n.parse().map_err(|_| format!("bad count '{s}'"))?;
    if !(1..=200).contains(&n) {
        return Err(format!("count '{s}' out of range (1..=200)"));
    }
    Ok(n)
}

impl GameMode {
    /// Parses a mode file. Errors carry `line N:`; [`GameMode::parse_all_errors`] reports
    /// every bad line.
    pub fn parse(source: &str) -> Result<Self, String> {
        let (m, errors) = Self::parse_collect(source);
        match errors.into_iter().next() {
            Some(e) => Err(e),
            None => m,
        }
    }

    /// Every syntax error (each with its line), then the parsed mode if the file is usable.
    pub fn parse_all_errors(source: &str) -> (Result<Self, String>, Vec<String>) {
        Self::parse_collect(source)
    }

    fn parse_collect(source: &str) -> (Result<Self, String>, Vec<String>) {
        let mut errors = Vec::new();
        let mut id = None;
        let mut name = String::new();
        let mut describe = String::new();
        let mut victory = None;
        let mut spots: Vec<HillSpot> = Vec::new();
        let (mut points, mut target, mut limit, mut rotate) = (None, None, None, None);
        let mut allied = false;
        let mut wave_army: Option<(String, String)> = None;
        let mut spawns: Option<SpawnRule> = None;
        let mut per_player = false;
        let mut waves: Vec<Wave> = Vec::new();
        let mut survive_waves = false;
        let mut survive_ticks = 0u64;
        for (i, raw) in source.lines().enumerate() {
            let ln = i + 1;
            let line = strip_comment(raw).trim();
            if line.is_empty() {
                continue;
            }
            let t = match tokens(line) {
                Ok(t) => t,
                Err(e) => {
                    errors.push(format!("line {ln}: {e}"));
                    continue;
                }
            };
            let res: Result<(), String> = (|| {
                let arg =
                    |k: usize| t.get(k).map(String::as_str).ok_or_else(|| format!("'{}' needs more arguments", t[0]));
                match t[0].as_str() {
                    "mode" => {
                        let mid = arg(1)?;
                        if mid.is_empty()
                            || mid.len() > 32
                            || !mid
                                .chars()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
                        {
                            return Err(format!("bad mode id '{mid}' (a-z 0-9 _ -, ≤ 32)"));
                        }
                        id = Some(mid.to_string());
                        name = t.get(2).cloned().unwrap_or_else(|| mid.to_string());
                    }
                    "describe" => describe = arg(1)?.to_string(),
                    "victory" => {
                        victory = Some(
                            VictoryCondition::parse(arg(1)?)
                                .ok_or_else(|| format!("unknown victory condition '{}'", t[1]))?,
                        )
                    }
                    "hill" => {
                        let at = parse_place(arg(1)?)?;
                        if arg(2)? != "radius" {
                            return Err("expected `hill PLACE radius R`".into());
                        }
                        let r: i64 = arg(3)?.parse().map_err(|_| format!("bad radius '{}'", t[3]))?;
                        if !(5..=500).contains(&r) {
                            return Err(format!("hill radius {r} out of range (5..=500)"));
                        }
                        spots.push(HillSpot { at, radius: r * SCALE });
                    }
                    // SEB-60: with rotation only one hill scores at a time, advancing
                    // round-robin every period.
                    "hill_rotate" => {
                        let ticks = parse_time(arg(1)?)?;
                        if ticks == 0 {
                            return Err("hill_rotate needs a positive period".into());
                        }
                        rotate = Some(ticks);
                    }
                    "hill_points" => {
                        let p: u32 = arg(1)?.parse().map_err(|_| format!("bad points '{}'", t[1]))?;
                        if !(1..=1000).contains(&p) {
                            return Err("hill_points out of range (1..=1000)".into());
                        }
                        points = Some(p);
                    }
                    "hill_target" => {
                        target = Some(arg(1)?.parse::<u32>().map_err(|_| format!("bad target '{}'", t[1]))?)
                    }
                    "time_limit" => limit = Some(parse_time(arg(1)?)?),
                    "players" => {
                        if arg(1)? != "allied" {
                            return Err("expected `players allied`".into());
                        }
                        allied = true;
                    }
                    "wave_army" => {
                        let n = arg(1)?.to_string();
                        if arg(2)? != "faction" {
                            return Err("expected `wave_army \"NAME\" faction KEY`".into());
                        }
                        if n.is_empty() || n.len() > 32 {
                            return Err("wave army name must be 1..=32 characters".into());
                        }
                        wave_army = Some((n, arg(3)?.to_ascii_lowercase()));
                    }
                    "spawn" => {
                        let rest = t[1..].join(" ");
                        if rest.is_empty() {
                            return Err("`spawn` needs `edges`, X,Z or a marker".into());
                        }
                        if rest == "edges" {
                            if matches!(spawns, Some(SpawnRule::Places(_))) {
                                return Err("`spawn edges` cannot be mixed with spawn places".into());
                            }
                            spawns = Some(SpawnRule::Edges);
                        } else {
                            let p = parse_place(&rest)?;
                            match &mut spawns {
                                Some(SpawnRule::Places(v)) => v.push(p),
                                Some(SpawnRule::Edges) => {
                                    return Err("`spawn edges` cannot be mixed with spawn places".into());
                                }
                                None => spawns = Some(SpawnRule::Places(vec![p])),
                            }
                        }
                    }
                    "per_player" => per_player = true,
                    "wave" => {
                        let at = parse_time(arg(1)?)?;
                        let rest = &t[2..];
                        if rest.is_empty() || rest.len() % 2 != 0 {
                            return Err("expected `wave m:ss TOKEN xN [TOKEN xN ...]`".into());
                        }
                        let mut groups = Vec::new();
                        for pair in rest.chunks(2) {
                            groups.push((pair[0].clone(), parse_count(&pair[1])?));
                        }
                        if waves.last().is_some_and(|w| w.at > at) {
                            return Err("waves must be listed in time order".into());
                        }
                        if waves.len() >= 200 {
                            return Err("at most 200 waves".into());
                        }
                        waves.push(Wave { at, groups, line: ln });
                    }
                    "survive" => {
                        let a = arg(1)?;
                        if a == "waves" {
                            survive_waves = true;
                        } else {
                            survive_ticks = parse_time(a)?;
                        }
                    }
                    other => return Err(format!("unknown statement '{other}'")),
                }
                Ok(())
            })();
            if let Err(e) = res {
                errors.push(format!("line {ln}: {e}"));
            }
        }
        let Some(id) = id else {
            let e = "missing `mode ID \"NAME\"` line".to_string();
            errors.push(e.clone());
            return (Err(e), errors);
        };
        let mut whole = |e: String| {
            errors.push(e.clone());
            Err(e)
        };
        let mut hill: Option<HillRule> = None;
        if !spots.is_empty() {
            let h = HillRule {
                spots,
                points: points.unwrap_or(1),
                target: target.unwrap_or(0),
                time_limit: limit.unwrap_or(0),
                rotate_ticks: rotate.unwrap_or(0),
            };
            if h.target == 0 && h.time_limit == 0 {
                return (whole("a hill needs `hill_target` or `time_limit` (else it never ends)".into()), errors);
            }
            hill = Some(h);
        } else if points.is_some() || target.is_some() || limit.is_some() || rotate.is_some() {
            return (
                whole("`hill_points` / `hill_target` / `time_limit` / `hill_rotate` need a `hill` line".into()),
                errors,
            );
        }
        let survival = match wave_army {
            Some((army_name, faction)) => {
                if waves.is_empty() {
                    return (whole("a wave army needs at least one `wave` line".into()), errors);
                }
                if !survive_waves && survive_ticks == 0 {
                    return (whole("survival needs `survive waves` and/or `survive m:ss`".into()), errors);
                }
                Some(SurvivalRule {
                    army_name,
                    faction,
                    allied,
                    spawns: spawns.unwrap_or(SpawnRule::Edges),
                    per_player,
                    waves,
                    survive_waves,
                    survive_ticks,
                })
            }
            None => {
                if !waves.is_empty() || spawns.is_some() || survive_waves || survive_ticks > 0 || allied || per_player {
                    return (
                        whole("wave / spawn / survive / players / per_player lines need a `wave_army`".into()),
                        errors,
                    );
                }
                None
            }
        };
        if hill.is_some() && survival.is_some() {
            return (whole("a mode has either a hill or waves, not both".into()), errors);
        }
        let mode = GameMode {
            victory: victory.unwrap_or_default(),
            id,
            name,
            describe,
            hill,
            survival,
            source: source.to_string(),
        };
        (Ok(mode), errors)
    }

    /// Whether the mode has rules beyond the victory condition (then it is installed into the
    /// world and its source travels in handshakes and replays).
    pub fn has_rules(&self) -> bool {
        self.hill.is_some() || self.survival.is_some()
    }

    /// The source to store in a handshake / replay (`None` for victory-only modes).
    pub fn rules_source(&self) -> Option<String> {
        self.has_rules().then(|| self.source.clone())
    }

    /// Display name, localized for built-in modes (`mode.<id>.name`).
    pub fn label(&self) -> String {
        crate::loc::tr(&format!("mode.{}.name", self.id), &self.name)
    }

    /// Tooltip text, localized for built-in modes (`mode.<id>.desc`).
    pub fn tooltip(&self) -> String {
        crate::loc::tr(&format!("mode.{}.desc", self.id), &self.describe)
    }

    /// Applies the mode's defaults to lobby options (victory condition).
    pub fn apply_options(&self, o: &mut GameOptions) {
        o.victory = self.victory;
    }

    /// Phase 103: the army setups of a match in this mode. Survival allies every player (when
    /// `players allied`) and appends the scripted wave army (start = its first spawn point,
    /// its own team). Call once when the match is created; handshakes and replays store the
    /// result, so it is never applied twice.
    pub fn prepare_setups(
        &self,
        setups: &mut Vec<ArmySetup>,
        catalog: &Catalog,
        map: &MapContext,
    ) -> Result<(), String> {
        let Some(s) = &self.survival else {
            return Ok(());
        };
        if setups.is_empty() {
            return Err("survival needs at least one player army".into());
        }
        if setups.len() >= MAX_ARMIES {
            return Err(format!("survival adds a wave army: at most {} players", MAX_ARMIES - 1));
        }
        if s.allied {
            for st in setups.iter_mut() {
                st.team = 0;
            }
        }
        let faction = catalog
            .faction_index(&s.faction)
            .ok_or_else(|| format!("mode {}: unknown wave army faction '{}'", self.id, s.faction))?;
        let starts: Vec<(i64, i64)> = setups.iter().map(|x| x.start).collect();
        let points = spawn_points(s, map.size, &starts, &map.grid, None, Some(map))?;
        let team = setups.iter().map(|x| x.team).max().unwrap_or(0).saturating_add(1);
        setups.push(ArmySetup { name: s.army_name.clone(), faction, start: points[0], team });
        Ok(())
    }
}

/// Built-in modes, then the enabled mods' and the user's (`modes/*.farust-mode`); ids already
/// taken are skipped with a warning. Returns `(modes, warnings)`.
pub fn all_modes() -> (Vec<GameMode>, Vec<String>) {
    let mods = crate::mods::active().unwrap_or_default();
    let user = (!cfg!(test)).then(user_modes_dir);
    modes_from(&mods, user.as_deref())
}

pub fn builtin_modes() -> Vec<GameMode> {
    BUILTIN.iter().map(|s| GameMode::parse(s).expect("built-in mode parses")).collect()
}

/// `<data>/farust/modes` (user modes).
pub fn user_modes_dir() -> PathBuf {
    crate::scenario::xdg_data_home().join("farust").join("modes")
}

fn modes_in(dir: &Path, origin: &str, out: &mut Vec<GameMode>, warnings: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.to_string_lossy().to_ascii_lowercase().ends_with(&format!(".{MODE_EXT}")))
        .collect();
    paths.sort();
    for p in paths {
        let text = match std::fs::read(&p) {
            Ok(b) if b.len() <= 64 * 1024 => String::from_utf8_lossy(&b).into_owned(),
            Ok(_) => {
                warnings.push(format!("{}: larger than 64 KiB", p.display()));
                continue;
            }
            Err(e) => {
                warnings.push(format!("{}: {e}", p.display()));
                continue;
            }
        };
        match GameMode::parse(&text) {
            Ok(m) if out.iter().any(|o| o.id == m.id) => {
                warnings.push(format!("{} ({origin}): mode id '{}' already exists", p.display(), m.id))
            }
            Ok(m) => out.push(m),
            Err(e) => warnings.push(format!("{} ({origin}): {e}", p.display())),
        }
    }
}

/// Built-ins, then `mods` (`modes/` folder, load order), then `user_dir`.
pub fn modes_from(mods: &[crate::mods::Mod], user_dir: Option<&Path>) -> (Vec<GameMode>, Vec<String>) {
    let mut out = builtin_modes();
    let mut warnings = Vec::new();
    for m in mods {
        if let Some(d) = m.dir.as_deref().and_then(|d| crate::map_pack::find_ci(d, "modes")) {
            modes_in(&d, &m.name, &mut out, &mut warnings);
        }
    }
    if let Some(u) = user_dir {
        modes_in(u, "user", &mut out, &mut warnings);
    }
    (out, warnings)
}

/// Finds a mode by id (built-in / mod / user) or reads a mode file path.
pub fn find_mode(name: &str) -> Result<GameMode, String> {
    let p = Path::new(name);
    if name.ends_with(MODE_EXT) || p.is_file() {
        let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        return GameMode::parse(&text).map_err(|e| format!("{}: {e}", p.display()));
    }
    let key = name.trim().to_ascii_lowercase();
    let key = match key.as_str() {
        "demoralization" => "assassination",
        "king-of-the-hill" | "kingofthehill" | "hill" => "koth",
        "waves" => "survival",
        k => k,
    };
    let (modes, _) = all_modes();
    let ids: Vec<String> = modes.iter().map(|m| m.id.clone()).collect();
    modes.into_iter().find(|m| m.id == key).ok_or_else(|| format!("unknown game mode '{name}' ({})", ids.join(", ")))
}

// ---------------------------------------------------------------------------
// Spawn points & unit tokens
// ---------------------------------------------------------------------------

/// Land cells reachable from `from` (4-neighbour flood over unblocked cells).
fn flood(grid: &PathGrid, from: (i64, i64)) -> Vec<bool> {
    let (w, h) = (grid.width as usize, grid.height as usize);
    let mut seen = vec![false; w * h];
    let (sx, sz) = grid.world_to_cell(from.0, from.1);
    let start = snap_cell(grid, (sx, sz), |cx, cz| !grid.is_blocked(cx, cz));
    let Some((sx, sz)) = start else { return seen };
    let mut q = VecDeque::new();
    seen[sz as usize * w + sx as usize] = true;
    q.push_back((sx, sz));
    while let Some((x, z)) = q.pop_front() {
        let n = [(x.wrapping_sub(1), z), (x + 1, z), (x, z.wrapping_sub(1)), (x, z + 1)];
        for (nx, nz) in n {
            if (nx as usize) < w
                && (nz as usize) < h
                && !seen[nz as usize * w + nx as usize]
                && !grid.is_blocked(nx, nz)
            {
                seen[nz as usize * w + nx as usize] = true;
                q.push_back((nx, nz));
            }
        }
    }
    seen
}

/// Nearest cell (ring search, ≤ 64 cells) around `c` satisfying `ok`.
fn snap_cell(grid: &PathGrid, c: (u32, u32), ok: impl Fn(u32, u32) -> bool) -> Option<(u32, u32)> {
    let (w, h) = (grid.width as i64, grid.height as i64);
    for r in 0..=64i64 {
        let mut best: Option<(i64, (u32, u32))> = None;
        for dz in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dz.abs()) != r {
                    continue;
                }
                let (x, z) = (c.0 as i64 + dx, c.1 as i64 + dz);
                if x < 0 || z < 0 || x >= w || z >= h || !ok(x as u32, z as u32) {
                    continue;
                }
                let d = dx * dx + dz * dz;
                let cand = (d, (x as u32, z as u32));
                if best.is_none_or(|b| (cand.0, cand.1.1, cand.1.0) < (b.0, b.1.1, b.1.0)) {
                    best = Some(cand);
                }
            }
        }
        if let Some((_, cell)) = best {
            return Some(cell);
        }
    }
    None
}

fn resolve_place(
    p: &ModePlace,
    size: (i64, i64),
    playable: Option<(i64, i64, i64, i64)>,
    map: Option<&MapContext>,
) -> Result<(i64, i64), String> {
    match p {
        ModePlace::Center => Ok(match playable {
            Some((x0, z0, x1, z1)) => ((x0 + x1) / 2, (z0 + z1) / 2),
            None => (size.0 / 2, size.1 / 2),
        }),
        ModePlace::Pos(p) => Ok(*p),
        ModePlace::Marker(n) => match map {
            Some(m) => m.marker(n).ok_or_else(|| format!("map '{}' has no marker '{n}'", m.map_id)),
            None => Err(format!("marker '{n}' needs the map")),
        },
    }
}

/// The wave spawn points: `spawn edges` = up to eight points around the map border (corners
/// and edge midpoints, inset) at least 35 % of the map's short side from every player start
/// (the farthest one when none qualifies), snapped to land reachable from the first player.
pub fn spawn_points(
    s: &SurvivalRule,
    size: (i64, i64),
    player_starts: &[(i64, i64)],
    grid: &PathGrid,
    playable: Option<(i64, i64, i64, i64)>,
    map: Option<&MapContext>,
) -> Result<Vec<(i64, i64)>, String> {
    let raw: Vec<(i64, i64)> = match &s.spawns {
        SpawnRule::Places(v) => v.iter().map(|p| resolve_place(p, size, playable, map)).collect::<Result<_, _>>()?,
        SpawnRule::Edges => {
            let (x0, z0, x1, z1) = playable.unwrap_or((0, 0, size.0, size.1));
            let (w, h) = (x1 - x0, z1 - z0);
            let (ix, iz) = (w / 14, h / 14);
            let (cx, cz) = ((x0 + x1) / 2, (z0 + z1) / 2);
            let cands = [
                (x0 + ix, z0 + iz),
                (cx, z0 + iz),
                (x1 - ix, z0 + iz),
                (x1 - ix, cz),
                (x1 - ix, z1 - iz),
                (cx, z1 - iz),
                (x0 + ix, z1 - iz),
                (x0 + ix, cz),
            ];
            let min_d = w.min(h) * 35 / 100;
            let far = |p: (i64, i64)| {
                player_starts.iter().map(|s| crate::skirmish::isqrt(d2(p, *s))).min().unwrap_or(i64::MAX)
            };
            let mut v: Vec<(i64, i64)> = cands.iter().copied().filter(|p| far(*p) >= min_d).collect();
            if v.is_empty() {
                v.push(*cands.iter().max_by_key(|p| (far(**p), std::cmp::Reverse(**p))).unwrap());
            }
            v
        }
    };
    if raw.is_empty() {
        return Err("no spawn points".into());
    }
    let reach = player_starts.first().map(|p| flood(grid, *p));
    let width = grid.width as usize;
    let out = raw
        .into_iter()
        .map(|p| {
            let c = grid.world_to_cell(p.0.clamp(0, size.0), p.1.clamp(0, size.1));
            let ok = |x: u32, z: u32| match &reach {
                Some(r) if r.iter().any(|b| *b) => r[z as usize * width + x as usize],
                _ => !grid.is_blocked(x, z),
            };
            match snap_cell(grid, c, ok) {
                Some((x, z)) => grid.cell_to_world(x, z),
                None => p,
            }
        })
        .collect();
    Ok(out)
}

fn d2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let (dx, dz) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
    dx * dx + dz * dz
}

/// Wave tokens a mode may use besides literal blueprint ids.
pub const UNIT_TOKENS: [&str; 9] =
    ["tank", "scout", "artillery", "t2", "t3", "interceptor", "bomber", "gunship", "experimental"];

/// Resolves a wave token to a blueprint id of `faction` in `catalog` (falling back to a lower
/// tier when the faction has no such unit); `None` when nothing fits.
pub fn resolve_token(catalog: &Catalog, faction: usize, token: &str) -> Option<String> {
    resolve_token_ex(catalog, faction, token).map(|(id, _)| id)
}

/// The token's own unit for the faction (`None` when the faction has none; no fallback).
fn primary_token_unit(catalog: &Catalog, faction: usize, token: &str) -> Option<String> {
    let f = catalog.factions.get(faction)?;
    let has = |id: &&String| !id.is_empty() && catalog.get(id).is_some();
    let pick = |v: &[String], k: usize| v.get(k).filter(has).cloned();
    match token.to_ascii_lowercase().as_str() {
        "tank" => pick(&f.land_units, 0),
        "scout" => pick(&f.land_units, 1),
        "artillery" => pick(&f.land_units, 2),
        "t2" => pick(&f.t2_land_units, 0),
        "t3" => pick(&f.t3_land_units, 0),
        "interceptor" => pick(&f.air_units, 0),
        "bomber" => pick(&f.air_units, 1),
        "gunship" => pick(&f.air_units, 2),
        "experimental" => Some(f.experimental.clone()).filter(|id| has(&id)),
        _ => Some(token.to_string()).filter(|id| has(&id)),
    }
}

/// `(blueprint, fell back to another unit)`.
fn resolve_token_ex(catalog: &Catalog, faction: usize, token: &str) -> Option<(String, bool)> {
    if let Some(id) = primary_token_unit(catalog, faction, token) {
        return Some((id, false));
    }
    let f = catalog.factions.get(faction)?;
    let has = |id: &str| !id.is_empty() && catalog.get(id).is_some();
    let first = |v: &[String], k: usize| v.get(k).filter(|id| has(id)).cloned();
    let tank = || first(&f.land_units, 0);
    let t2 = || first(&f.t2_land_units, 0).or_else(tank);
    let t3 = || first(&f.t3_land_units, 0).or_else(t2);
    let lower = token.to_ascii_lowercase();
    match lower.as_str() {
        "tank" => tank(),
        "scout" => first(&f.land_units, 1).or_else(tank),
        "artillery" => first(&f.land_units, 2).or_else(tank),
        "t2" => t2(),
        "t3" => t3(),
        "interceptor" => first(&f.air_units, 0).or_else(tank),
        "bomber" => first(&f.air_units, 1).or_else(tank),
        "gunship" => first(&f.air_units, 2).or_else(t2),
        "experimental" => Some(f.experimental.clone()).filter(|id| has(id)).or_else(t3),
        _ => has(token).then(|| token.to_string()),
    }
    .map(|id| (id, true))
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// The mode's per-match state, stepped by the sim after the mission script each tick.
#[derive(Debug, Clone)]
pub struct ModeRuntime {
    pub mode: GameMode,
    /// SEB-60: resolved hills `(x, z, radius)`, in mode-file order.
    pub hills: Vec<(i64, i64, i64)>,
    /// Hill score per team.
    pub scores: BTreeMap<u8, u32>,
    /// SEB-60: `(holder, contested)` per hill at the last scoring second. One hill
    /// mixes into the digest exactly as the old `holder` / `contested` did.
    pub hill_states: Vec<(Option<u8>, bool)>,
    pub wave_army: Option<ArmyId>,
    pub spawns: Vec<(i64, i64)>,
    /// Resolved waves `(tick, [(blueprint, count)])`.
    pub waves: Vec<(u64, Vec<(String, u32)>)>,
    pub next_wave: usize,
    pub spawned: u32,
    pub outcome: Option<GameResult>,
}

impl ModeRuntime {
    /// Builds the runtime for `w` (tick 0, setups already prepared): resolves the hill, finds
    /// the wave army (the last army with the wave army's name), removes its Commander and
    /// resolves the wave tokens against its faction.
    pub fn install(mode: &GameMode, w: &mut Skirmish, map: Option<&MapContext>) -> Result<(), String> {
        let mut rt = ModeRuntime {
            mode: mode.clone(),
            hills: Vec::new(),
            scores: BTreeMap::new(),
            hill_states: Vec::new(),
            wave_army: None,
            spawns: Vec::new(),
            waves: Vec::new(),
            next_wave: 0,
            spawned: 0,
            outcome: None,
        };
        if let Some(h) = &mode.hill {
            for spot in &h.spots {
                let p = resolve_place(&spot.at, w.size(), w.playable_area(), map)?;
                rt.hills.push((p.0, p.1, spot.radius));
                rt.hill_states.push((None, false));
            }
        }
        if let Some(s) = &mode.survival {
            let wa = w
                .armies()
                .iter()
                .rev()
                .find(|a| a.name == s.army_name)
                .map(|a| a.id)
                .ok_or_else(|| format!("mode {}: the match has no wave army '{}'", mode.id, s.army_name))?;
            if wa == 0 {
                return Err(format!("mode {}: the wave army cannot be army 0", mode.id));
            }
            let starts: Vec<(i64, i64)> = w.armies().iter().filter(|a| a.id != wa).map(|a| a.start).collect();
            rt.spawns = spawn_points(s, w.size(), &starts, w.grid(), w.playable_area(), map)?;
            let faction = w.armies()[wa as usize].faction;
            let players = if s.per_player { starts.len() as u32 } else { 1 };
            for wave in &s.waves {
                let mut groups = Vec::new();
                for (tok, n) in &wave.groups {
                    let id = resolve_token(w.catalog(), faction, tok).ok_or_else(|| {
                        format!("mode {} line {}: unknown unit '{tok}' for the wave army's faction", mode.id, wave.line)
                    })?;
                    groups.push((id, n * players));
                }
                rt.waves.push((wave.at, groups));
            }
            w.remove_initial_commander(wa);
            rt.wave_army = Some(wa);
        }
        w.set_mode(rt);
        Ok(())
    }

    /// SEB-60: index of the scoring hill at `tick` (round-robin under rotation).
    pub fn active_hill(&self, tick: u64) -> Option<usize> {
        if self.hills.is_empty() {
            return None;
        }
        match self.mode.hill.as_ref().map(|h| h.rotate_ticks).unwrap_or(0) {
            0 => Some(0),
            period => Some(((tick / period) as usize) % self.hills.len()),
        }
    }

    /// The hill centre and radius (KOTH) at `tick`, for the AI and the HUD: the
    /// active hill under rotation, else the first.
    pub fn hill(&self, tick: u64) -> Option<(i64, i64, i64)> {
        self.active_hill(tick).and_then(|i| self.hills.get(i).copied())
    }

    /// `(holder, contested)` of the hill [`Self::hill`] returns at `tick`.
    pub fn hill_state(&self, tick: u64) -> (Option<u8>, bool) {
        self.active_hill(tick).and_then(|i| self.hill_states.get(i).copied()).unwrap_or((None, false))
    }

    /// Whether `army` is driven by the mode (the survival wave army: no AI, no defeat check).
    pub fn is_scripted(&self, army: ArmyId) -> bool {
        self.wave_army == Some(army)
    }

    /// Hash of the mode state (mixed into the world state hash).
    pub fn digest(&self) -> u64 {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        let mut mix = |b: &[u8]| {
            for x in b {
                h ^= *x as u64;
                h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        };
        mix(self.mode.id.as_bytes());
        for (t, s) in &self.scores {
            mix(&[*t]);
            mix(&s.to_le_bytes());
        }
        // SEB-60: every hill's state, in order — one hill mixes exactly the old bytes.
        for (holder, contested) in &self.hill_states {
            mix(&[holder.unwrap_or(255), u8::from(*contested)]);
        }
        mix(&(self.next_wave as u32).to_le_bytes());
        mix(&self.spawned.to_le_bytes());
        match self.outcome {
            None => mix(&[0]),
            Some(GameResult::Draw) => mix(&[1]),
            Some(GameResult::Victory(a)) => mix(&[2, a]),
        }
        h
    }

    /// One sim tick (called by [`Skirmish::step`] with script orders unrestricted).
    pub fn step(&mut self, w: &mut Skirmish) {
        if self.outcome.is_some() {
            return;
        }
        if !self.hills.is_empty() {
            self.step_hill(w);
        }
        if self.wave_army.is_some() {
            self.step_waves(w);
        }
    }

    fn team_winner(w: &Skirmish, team: u8) -> Option<ArmyId> {
        let a = w.armies().iter().filter(|a| a.team == team);
        a.clone().find(|a| !a.defeated).or_else(|| a.clone().next()).map(|a| a.id)
    }

    fn step_hill(&mut self, w: &Skirmish) {
        let Some(rule) = self.mode.hill.clone() else { return };
        if self.hills.is_empty() {
            return;
        }
        let tick = w.tick();
        if tick.is_multiple_of(HILL_PERIOD) {
            // SEB-60: every hill scores at once, or only the active one under rotation.
            let scoring: Vec<usize> = if rule.rotate_ticks == 0 {
                (0..self.hills.len()).collect()
            } else {
                self.active_hill(tick).into_iter().collect()
            };
            for i in scoring {
                let (hx, hz, r) = self.hills[i];
                let r2 = (r as i128) * (r as i128);
                let mut present: BTreeSet<u8> = BTreeSet::new();
                for u in w.units() {
                    if !u.alive
                        || u.domain == NavDomain::Air
                        || u.role.is_structure()
                        || u.carried_by.is_some()
                        || self.is_scripted(u.army)
                        || d2((u.pos.x, u.pos.y), (hx, hz)) > r2
                    {
                        continue;
                    }
                    if let Some(a) = w.army(u.army).filter(|a| !a.defeated) {
                        present.insert(a.team);
                    }
                }
                self.hill_states[i] =
                    (if present.len() == 1 { present.first().copied() } else { None }, present.len() > 1);
                if let Some(t) = self.hill_states[i].0 {
                    let s = self.scores.entry(t).or_insert(0);
                    *s = s.saturating_add(rule.points);
                    if rule.target > 0 && *s >= rule.target {
                        self.outcome = Self::team_winner(w, t).map(GameResult::Victory);
                        return;
                    }
                }
            }
        }
        if rule.time_limit > 0 && tick >= rule.time_limit {
            let best = self.scores.values().copied().max().unwrap_or(0);
            let leaders: Vec<u8> = self.scores.iter().filter(|(_, s)| **s == best).map(|(t, _)| *t).collect();
            self.outcome = match leaders.as_slice() {
                [t] if best > 0 => Self::team_winner(w, *t).map(GameResult::Victory),
                _ => Some(GameResult::Draw),
            };
        }
    }

    /// Positions of every live player unit the waves may hunt (not air, not carried).
    fn player_targets(&self, w: &Skirmish, wa: ArmyId) -> Vec<(i64, i64)> {
        w.units()
            .filter(|u| {
                u.alive
                    && u.army != wa
                    && u.domain != NavDomain::Air
                    && u.carried_by.is_none()
                    && u.role != Role::Wall
                    && w.army(u.army).is_some_and(|a| !a.defeated)
            })
            .map(|u| (u.pos.x, u.pos.y))
            .collect()
    }

    fn nearest(targets: &[(i64, i64)], p: (i64, i64)) -> Option<(i64, i64)> {
        targets.iter().copied().min_by_key(|t| (d2(*t, p), *t))
    }

    fn step_waves(&mut self, w: &mut Skirmish) {
        let Some(wa) = self.wave_army else { return };
        let Some(rule) = self.mode.survival.clone() else { return };
        let tick = w.tick();
        if self.next_wave < self.waves.len() && self.waves[self.next_wave].0 <= tick {
            let targets = self.player_targets(w, wa);
            while self.next_wave < self.waves.len() && self.waves[self.next_wave].0 <= tick {
                let wi = self.next_wave;
                let groups = self.waves[wi].1.clone();
                for (gi, (ty, n)) in groups.iter().enumerate() {
                    let at = self.spawns[(wi + gi) % self.spawns.len()];
                    let mut ids: Vec<UnitId> = Vec::new();
                    for k in 0..*n {
                        let slot = Skirmish::formation_slot(k as usize, *n as usize, at.0, at.1);
                        let slot = (slot.0.clamp(SCALE, w.size().0 - SCALE), slot.1.clamp(SCALE, w.size().1 - SCALE));
                        if let Some(id) = w.spawn_unit(wa, ty, slot) {
                            ids.push(id);
                            self.spawned += 1;
                        }
                    }
                    if let Some(t) = Self::nearest(&targets, at)
                        && !ids.is_empty()
                    {
                        w.apply_command_direct(wa, Command::AttackMove { units: ids, x: t.0, y: t.1, queue: false });
                    }
                }
                self.next_wave += 1;
            }
            w.rebuild_spatial();
        }
        if tick.is_multiple_of(RETARGET_TICKS) {
            let idle: Vec<(UnitId, (i64, i64))> = w
                .units()
                .filter(|u| u.army == wa && u.alive && u.orders.is_empty() && u.carried_by.is_none())
                .map(|u| (u.id, (u.pos.x, u.pos.y)))
                .collect();
            if !idle.is_empty() {
                let targets = self.player_targets(w, wa);
                let mut by_target: BTreeMap<(i64, i64), Vec<UnitId>> = BTreeMap::new();
                for (id, p) in idle {
                    if let Some(t) = Self::nearest(&targets, p) {
                        by_target.entry(t).or_default().push(id);
                    }
                }
                for (t, ids) in by_target {
                    w.apply_command_direct(wa, Command::AttackMove { units: ids, x: t.0, y: t.1, queue: false });
                }
            }
        }
        let players_left = w.armies().iter().any(|a| a.id != wa && !a.defeated);
        if !players_left {
            return;
        }
        let winner = || {
            let a = w.armies().iter().filter(|a| a.id != wa && !a.defeated).map(|a| a.id).min();
            a.map(GameResult::Victory)
        };
        let all_spawned = self.next_wave >= self.waves.len();
        let cleared = rule.survive_waves && all_spawned && !w.units().any(|u| u.army == wa && u.alive);
        let held = rule.survive_ticks > 0 && tick >= rule.survive_ticks;
        if cleared || held {
            self.outcome = winner();
        }
    }

    /// One-line HUD status (`HILL ...` / `WAVE ...`).
    pub fn status_line(&self, w: &Skirmish) -> String {
        let tick = w.tick();
        if let (Some(rule), Some(_)) = (&self.mode.hill, self.hill(tick)) {
            let mut teams: Vec<u8> = w.armies().iter().filter(|a| !self.is_scripted(a.id)).map(|a| a.team).collect();
            teams.sort_unstable();
            teams.dedup();
            let parts: Vec<String> =
                teams.iter().map(|t| format!("T{} {}", t + 1, self.scores.get(t).copied().unwrap_or(0))).collect();
            let state = match self.hill_state(tick) {
                (_, true) => crate::loc::tr("mode.hud.contested", "CONTESTED"),
                (Some(t), _) => crate::loc::tr("mode.hud.held", "HELD BY T{t}").replace("{t}", &(t + 1).to_string()),
                _ => crate::loc::tr("mode.hud.free", "FREE"),
            };
            let mut s = format!("{} {} · {}", crate::loc::tr("mode.hud.hill", "HILL"), parts.join(" / "), state);
            if rule.target > 0 {
                s.push_str(&format!(" · {} {}", crate::loc::tr("mode.hud.to", "TO"), rule.target));
            }
            if rule.time_limit > 0 {
                s.push_str(&format!(" · {}", fmt_time(rule.time_limit.saturating_sub(tick))));
            }
            return s;
        }
        if let Some(wa) = self.wave_army {
            let hostiles = w.units().filter(|u| u.army == wa && u.alive).count();
            let mut s = format!(
                "{} {}/{} · {} {}",
                crate::loc::tr("mode.hud.wave", "WAVE"),
                self.next_wave,
                self.waves.len(),
                crate::loc::tr("mode.hud.hostiles", "HOSTILES"),
                hostiles
            );
            if let Some((at, _)) = self.waves.get(self.next_wave) {
                s.push_str(&format!(
                    " · {} {}",
                    crate::loc::tr("mode.hud.next", "NEXT"),
                    fmt_time(at.saturating_sub(tick))
                ));
            }
            if let Some(r) = &self.mode.survival
                && r.survive_ticks > 0
            {
                s.push_str(&format!(
                    " · {} {}",
                    crate::loc::tr("mode.hud.hold", "HOLD"),
                    fmt_time(r.survive_ticks.saturating_sub(tick))
                ));
            }
            return s;
        }
        self.mode.label()
    }
}

/// Phase 103: builds a skirmish world in `mode` — `setups` are the lobby armies (the mode
/// may ally them and append its wave army), options as chosen, the mode installed.
/// Phase 99: when no custom game mode is active and the map carries a non-trivial custom
/// `_script.lua`, prepares extra/co-op armies, preloads referenced blueprints, and installs
/// the sandboxed map-script runtime.
pub fn build_world(
    mut catalog: Catalog,
    map: &MapContext,
    mut setups: Vec<ArmySetup>,
    seed: u64,
    options: GameOptions,
    mode: Option<&GameMode>,
) -> Result<Skirmish, String> {
    // Phase 156: a victory-only mode (the lobby always has one selected) changes nothing but
    // the victory option, so the map's own script runs as without a mode — like the replay /
    // save header, which stores no mode for it and rebuilds the map-script world. Before, a
    // menu skirmish on a scripted map (SCMP_013 / 016 / 019 / 023) ran without its script and
    // its replay, save and Analysis desynced at the first checkpoint.
    let mode = mode.filter(|m| m.has_rules());
    if let Some(m) = mode {
        m.prepare_setups(&mut setups, &catalog, map)?;
    } else if crate::map_script::map_has_custom_script(map) {
        let prepared = crate::map_script::prepare_for_map(map, &setups, &mut catalog);
        let mut w =
            Skirmish::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &prepared.setups, seed)?;
        w.attach_map(map);
        w.set_options(options);
        crate::map_script::MapScriptRuntime::install(&mut w, map, &prepared, &BTreeMap::new())?;
        return Ok(w);
    }
    let mut w = Skirmish::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &setups, seed)?;
    w.attach_map(map);
    w.set_options(options);
    if let Some(m) = mode.filter(|m| m.has_rules()) {
        ModeRuntime::install(m, &mut w, Some(map))?;
    }
    Ok(w)
}

/// Phase 103: applies the handshake's game mode to its armies (once, on the host, before the
/// handshake is sent): survival allies the players and appends the wave army; the peer list
/// is unchanged (the wave army comes after every player and AI slot).
/// Phase 99: when no game mode or mission overrides the map and the map has a custom
/// `_script.lua`, appends its `ExtraArmies` / co-op armies to `hs.setups` so every peer
/// builds the exact same army table.
pub fn prepare_handshake(hs: &mut crate::net::Handshake, catalog: &Catalog, map: &MapContext) -> Result<(), String> {
    if let Some(src) = &hs.game_mode {
        let m = GameMode::parse(src).map_err(|e| format!("game mode: {e}"))?;
        m.prepare_setups(&mut hs.setups, catalog, map)?;
        hs.factions = crate::faction::catalog_wire_entries(catalog, hs.setups.iter().map(|s| s.faction));
    } else if hs.mission.is_none() && crate::map_script::map_has_custom_script(map) {
        let mut scratch = catalog.clone();
        let prepared = crate::map_script::prepare_for_map(map, &hs.setups, &mut scratch);
        hs.setups = prepared.setups;
        hs.factions = crate::faction::catalog_wire_entries(catalog, hs.setups.iter().map(|s| s.faction));
    }
    Ok(())
}

/// Installs a recorded / handshake mode source into a fresh tick-0 world.
pub fn install_source(src: Option<&str>, w: &mut Skirmish, map: Option<&MapContext>) -> Result<(), String> {
    if let Some(src) = src {
        let m = GameMode::parse(src).map_err(|e| format!("game mode: {e}"))?;
        ModeRuntime::install(&m, w, map)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Lint
// ---------------------------------------------------------------------------

/// `farust mode-lint FILE [GAME_DIR] [--map ID]`: syntax errors by line, then (with the
/// catalog) the wave army's faction and every wave token, (with a map) markers and the hill /
/// spawns on the map.
pub fn lint(source: &str, catalog: Option<&Catalog>, map: Option<&MapContext>) -> (Vec<String>, Vec<String>) {
    let (m, mut errors) = GameMode::parse_all_errors(source);
    let mut warnings = Vec::new();
    let Ok(m) = m else {
        return (errors, warnings);
    };
    if m.describe.is_empty() {
        warnings.push("no `describe` line (the lobby tooltip is empty)".into());
    }
    if let Some(s) = &m.survival {
        if let Some(cat) = catalog {
            match cat.faction_index(&s.faction) {
                None => errors.push(format!("unknown wave army faction '{}'", s.faction)),
                Some(fi) => {
                    for wave in &s.waves {
                        for (tok, _) in &wave.groups {
                            match resolve_token_ex(cat, fi, tok) {
                                None => errors.push(format!(
                                    "line {}: unknown unit '{tok}' (a blueprint id or one of {})",
                                    wave.line,
                                    UNIT_TOKENS.join(" ")
                                )),
                                Some((id, true)) => warnings.push(format!(
                                    "line {}: '{tok}' falls back to {id} (the faction has no such unit)",
                                    wave.line
                                )),
                                Some(_) => {}
                            }
                        }
                    }
                }
            }
        }
        if let Some(map) = map {
            let starts: Vec<(i64, i64)> = map.starts.iter().map(|s| s.1).collect();
            match spawn_points(s, map.size, &starts, &map.grid, None, Some(map)) {
                Ok(p) => {
                    for q in p {
                        if q.0 < 0 || q.1 < 0 || q.0 > map.size.0 || q.1 > map.size.1 {
                            errors.push(format!("spawn point {},{} is off the map", q.0 / SCALE, q.1 / SCALE));
                        }
                    }
                }
                Err(e) => errors.push(e),
            }
        }
        if s.waves.last().is_some_and(|w| s.survive_ticks > 0 && w.at >= s.survive_ticks) {
            warnings.push("the last wave spawns after the survive time".into());
        }
    }
    if let Some(h) = &m.hill {
        if h.rotate_ticks > 0 && h.spots.len() < 2 {
            warnings.push("hill_rotate with one hill never rotates".into());
        }
        if let Some(map) = map {
            for (i, spot) in h.spots.iter().enumerate() {
                let tag = if h.spots.len() > 1 { format!("hill {} ", i + 1) } else { String::new() };
                match resolve_place(&spot.at, map.size, None, Some(map)) {
                    Ok(p) if p.0 < 0 || p.1 < 0 || p.0 > map.size.0 || p.1 > map.size.1 => {
                        errors.push(format!("the {tag}hill is off the map"))
                    }
                    Ok(_) => {}
                    Err(e) => errors.push(e),
                }
            }
        }
    }
    (errors, warnings)
}

pub fn cmd_mode_lint(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust mode-lint <FILE.farust-mode|ID> [GAME_DIR] [--map ID]";
    let target = args.get(2).filter(|a| !a.starts_with("--")).ok_or(usage)?;
    let source = if Path::new(target).is_file() {
        std::fs::read_to_string(target).map_err(|e| format!("{target}: {e}"))?
    } else {
        find_mode(target)?.source
    };
    let game_dir =
        args.get(3).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let catalog = Catalog::load(&game_dir).ok();
    let map_id = args.iter().position(|a| a == "--map").and_then(|i| args.get(i + 1));
    let map = match map_id {
        Some(id) => Some(MapContext::load(&game_dir, id)?),
        None => None,
    };
    let (errors, warnings) = lint(&source, catalog.as_ref(), map.as_ref());
    if catalog.is_none() {
        println!("note: no game data at {} — unit tokens not checked", game_dir.display());
    }
    for w in &warnings {
        println!("warning: {w}");
    }
    for e in &errors {
        println!("error: {e}");
    }
    println!("{}: {} error(s), {} warning(s)", target, errors.len(), warnings.len());
    if errors.is_empty() { Ok(()) } else { Err(format!("{} error(s)", errors.len())) }
}

/// `farust modes`: every mode the lobby offers.
pub fn cmd_modes(_args: &[String]) -> Result<(), String> {
    let (modes, warnings) = all_modes();
    for m in &modes {
        let kind = if m.hill.is_some() {
            "hill"
        } else if m.survival.is_some() {
            "waves"
        } else {
            "victory"
        };
        println!("{:<16} {:<7} {:<13} {}", m.id, kind, m.victory.label(), m.label());
    }
    for w in warnings {
        eprintln!("warning: {w}");
    }
    Ok(())
}

#[cfg(test)]
#[path = "game_mode_tests.rs"]
mod tests;
