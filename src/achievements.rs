//! Phase 104: local achievements, tracked from replays.
//!
//! Three layers, all pure and deterministic:
//! - [`Tracker`] watches one game from one army's perspective (the world at tick 0 and after
//!   every step, plus every applied command) and produces that game's [`GameFacts`] — wins,
//!   kills, peak income, experimentals fielded, enemy Commanders destroyed, challenge medal,
//!   campaign difficulty, ... Live play feeds it from the running match; [`facts_from_replay`]
//!   feeds it from a replay re-simulation, so a recorded game always recomputes to the same facts
//!   (the replay's checkpoints and final hash must verify, so tampered files are refused; other
//!   sim rules are refused with the Phase 96 legacy explanation).
//! - [`Ledger`] — the per-profile list of counted games (`<data>/achievements/<profile>.ledger`,
//!   one line per game, keyed by the replay digest so a game never counts twice).
//! - [`Def`] — the data-driven achievement list (`data/achievements/achievements.farust-ach`,
//!   37 entries): a per-game filter plus an aggregate (`sum`, `best`, `games`, `distinct`) and a
//!   target. [`progress`] evaluates every definition over the ledger.
//!
//! Achievement ids are stable and map 1:1 to Steam achievement API names (`ACH_<ID>`, see
//! [`Def::steam_name`]). The optional `steam` feature has no stats/achievements interface yet
//! (Phase 86 covers lobbies, invites, presence and SDR), so nothing is sent to Steam.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::replay::{Replay, SessionKind};
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Catalog, Command, GameResult, MapContext, Role, Skirmish, UnitId};

/// The built-in definitions.
pub const DEFINITIONS: &str = include_str!("../data/achievements/achievements.farust-ach");

/// Per-game statistics, in ledger order.
pub const STATS: &[&str] = &[
    "finished",
    "won",
    "defeat",
    "draw",
    "seconds",
    "built",
    "lost",
    "kills",
    "damage",
    "experimentals",
    "tech3",
    "peak_mass",
    "peak_energy",
    "peak_units",
    "enemy_acus",
    "acu_alive",
    "commands",
    "overcharges",
    "medal",
    "difficulty",
    "enemies",
    "allies",
];

// ---------------------------------------------------------------------------
// Per-game facts
// ---------------------------------------------------------------------------

/// What one game counts for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameFacts {
    pub kind: SessionKind,
    /// Challenge id, operation title or map id.
    pub key: String,
    pub map: String,
    /// Faction key of the perspective army.
    pub faction: String,
    pub stats: BTreeMap<String, i64>,
}

impl GameFacts {
    pub fn stat(&self, name: &str) -> i64 {
        self.stats.get(name).copied().unwrap_or(0)
    }

    fn field(&self, f: DistinctField) -> &str {
        match f {
            DistinctField::Key => &self.key,
            DistinctField::Map => &self.map,
            DistinctField::Faction => &self.faction,
        }
    }
}

/// Watches one game from army `me` (read-only on the world).
#[derive(Debug, Clone)]
pub struct Tracker {
    pub me: ArmyId,
    pub kind: SessionKind,
    peak_mass: i64,
    peak_energy: i64,
    peak_units: i64,
    experimentals: BTreeSet<UnitId>,
    tech3: BTreeSet<UnitId>,
    /// Enemy armies whose Commander was alive at the last observation.
    enemy_acus_alive: BTreeSet<ArmyId>,
    enemy_acus: i64,
    commands: i64,
    overcharges: i64,
}

impl Tracker {
    pub fn new(me: ArmyId, kind: SessionKind) -> Self {
        Self {
            me,
            kind,
            peak_mass: 0,
            peak_energy: 0,
            peak_units: 0,
            experimentals: BTreeSet::new(),
            tech3: BTreeSet::new(),
            enemy_acus_alive: BTreeSet::new(),
            enemy_acus: 0,
            commands: 0,
            overcharges: 0,
        }
    }

    /// The world at tick 0 and after every step.
    pub fn observe(&mut self, w: &Skirmish) {
        let me = self.me;
        if let Some(a) = w.army(me) {
            self.peak_mass = self.peak_mass.max(a.income_mass * TICK_HZ as i64 / SCALE);
            self.peak_energy = self.peak_energy.max(a.income_energy * TICK_HZ as i64 / SCALE);
        }
        let mut units = 0i64;
        for u in w.units().filter(|u| u.alive && u.army == me) {
            units += 1;
            if u.role == Role::Experimental {
                self.experimentals.insert(u.id);
            } else if u.tier >= 3 && !u.role.is_structure() && u.role != Role::Commander {
                self.tech3.insert(u.id);
            }
        }
        self.peak_units = self.peak_units.max(units);
        let now: BTreeSet<ArmyId> = w
            .armies()
            .iter()
            .filter(|a| w.are_enemies(me, a.id) && w.commander_of(a.id).is_some())
            .map(|a| a.id)
            .collect();
        self.enemy_acus += self.enemy_acus_alive.difference(&now).count() as i64;
        self.enemy_acus_alive = now;
    }

    /// A command applied for `army` (only the perspective army's count).
    pub fn command(&mut self, army: ArmyId, cmd: &Command) {
        if army != self.me {
            return;
        }
        self.commands += 1;
        if matches!(cmd, Command::Overcharge { .. }) {
            self.overcharges += 1;
        }
    }

    /// The game's facts at the current state of `w`.
    pub fn finish(&self, w: &Skirmish, map_id: &str) -> GameFacts {
        let me = self.me;
        let mission = w.mission_source().and_then(|s| crate::mission::Mission::parse(&s).ok());
        let result = w.result();
        let won = matches!(result, Some(GameResult::Victory(a)) if a == me || w.are_allies(a, me));
        let draw = result == Some(GameResult::Draw);
        let defeat = !won && !draw && (result.is_some() || w.army(me).is_some_and(|a| a.defeated));
        let a = w.army(me);
        let faction = a.and_then(|a| w.catalog().factions.get(a.faction)).map(|f| f.key.clone()).unwrap_or_default();
        let (mut medal, mut difficulty) = (0, 0);
        let key = match (&mission, self.kind) {
            (Some(m), SessionKind::Challenge) if m.challenge.is_some() => {
                let ch = crate::challenge::Challenge { mission: m.clone() };
                let s = crate::challenge::score(w, ch.metric(), me);
                medal = ch.medal_for(won, s).map_or(0, |t| t as i64);
                ch.id().to_string()
            }
            (Some(m), _) => {
                difficulty = m.difficulty as i64 + 1;
                m.name.clone()
            }
            (None, _) => map_id.to_string(),
        };
        let enemies = w.armies().iter().filter(|o| w.are_enemies(me, o.id)).count() as i64;
        let allies = w.armies().iter().filter(|o| o.id != me && w.are_allies(me, o.id)).count() as i64;
        let v = |x: bool| i64::from(x);
        let pairs: [(&str, i64); 22] = [
            ("finished", v(result.is_some() || defeat)),
            ("won", v(won)),
            ("defeat", v(defeat)),
            ("draw", v(draw)),
            ("seconds", (w.tick() / TICK_HZ) as i64),
            ("built", a.map_or(0, |a| i64::from(a.units_built))),
            ("lost", a.map_or(0, |a| i64::from(a.units_lost))),
            ("kills", a.map_or(0, |a| i64::from(a.kills))),
            ("damage", a.map_or(0, |a| a.damage_dealt / SCALE)),
            ("experimentals", self.experimentals.len() as i64),
            ("tech3", self.tech3.len() as i64),
            ("peak_mass", self.peak_mass),
            ("peak_energy", self.peak_energy),
            ("peak_units", self.peak_units),
            ("enemy_acus", self.enemy_acus),
            ("acu_alive", v(w.commander_of(me).is_some())),
            ("commands", self.commands),
            ("overcharges", self.overcharges),
            ("medal", medal),
            ("difficulty", difficulty),
            ("enemies", enemies),
            ("allies", allies),
        ];
        debug_assert_eq!(pairs.len(), STATS.len());
        // Canonical text fields (as the ledger file stores them), so a game read back from
        // the ledger compares equal to the same game recomputed from its replay.
        GameFacts {
            kind: self.kind,
            key: clean(&key),
            map: clean(map_id),
            faction: clean(&faction),
            stats: pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        }
    }
}

/// A short, stable id of a replay (first 16 hex digits of its SHA-256).
pub fn replay_digest(rep: &Replay) -> String {
    crate::sha256::hex(&crate::sha256::digest(&rep.to_bytes()))[..16].to_string()
}

/// The army a replay's achievements belong to: its recorded perspective, else the mission's
/// human army.
pub fn perspective_of(rep: &Replay) -> Option<ArmyId> {
    rep.header.perspective.or_else(|| {
        rep.header
            .mission
            .as_deref()
            .and_then(|s| crate::mission::Mission::parse(s).ok())
            .and_then(|m| m.human_army())
            .map(|a| a as ArmyId)
    })
}

/// Re-simulates `rep` (verifying every checkpoint and the final hash) and returns the facts of
/// army `me` (default [`perspective_of`]). `pool` runs the sim on several threads.
pub fn facts_from_replay(
    rep: &Replay,
    catalog: Catalog,
    map: &MapContext,
    me: Option<ArmyId>,
    pool: Option<Arc<crate::jobs::WorkerPool>>,
) -> Result<GameFacts, String> {
    if rep.header.rules != crate::skirmish::RULES_VERSION {
        return Err(crate::legacy::refusal(Path::new("this replay"), rep.header.rules)
            .unwrap_or_else(|| "this replay was recorded under other sim rules".into()));
    }
    let me = me.or_else(|| perspective_of(rep)).ok_or("this replay has no player perspective (pass --army N)")?;
    if usize::from(me) >= rep.header.setups.len() {
        return Err(format!("army {me} is not in this replay"));
    }
    let mut kind = rep.header.session;
    if kind == SessionKind::Unknown {
        // Pre-v9 replays: missions are recognisable; everything else stays unknown.
        if rep.header.mission.is_some() {
            kind = SessionKind::for_mission(rep.header.mission.as_deref());
        }
    }
    let mut t = Tracker::new(me, kind);
    for c in rep.commands.iter().filter(|c| c.tick < rep.final_tick) {
        t.command(c.army, &c.command);
    }
    let (w, _) = rep.resimulate(catalog, map, pool, &mut |w| t.observe(w))?;
    Ok(t.finish(&w, &rep.header.map_id))
}

// ---------------------------------------------------------------------------
// Definitions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DistinctField {
    Key,
    Map,
    Faction,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Aggregate {
    Sum(String),
    Best(String),
    Games,
    Distinct(DistinctField),
}

/// One achievement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Def {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Kinds of game that count (empty = all).
    pub kinds: Vec<SessionKind>,
    /// Per-game conditions `(stat, op, n)`.
    pub when: Vec<(String, crate::mission::Cmp, i64)>,
    pub aggregate: Aggregate,
    pub target: i64,
}

impl Def {
    /// The Steam achievement API name this id maps to (1:1, for a later Steamworks hook).
    pub fn steam_name(&self) -> String {
        format!("ACH_{}", self.id.to_ascii_uppercase())
    }

    fn counts(&self, g: &GameFacts) -> bool {
        (self.kinds.is_empty() || self.kinds.contains(&g.kind))
            && self.when.iter().all(|(s, op, n)| op.test(g.stat(s), *n))
    }

    /// Current value of the aggregate over `games`.
    pub fn value(&self, games: &[GameFacts]) -> i64 {
        let it = games.iter().filter(|g| self.counts(g));
        match &self.aggregate {
            Aggregate::Sum(s) => it.map(|g| g.stat(s)).sum(),
            Aggregate::Best(s) => it.map(|g| g.stat(s)).max().unwrap_or(0),
            Aggregate::Games => it.count() as i64,
            Aggregate::Distinct(f) => it.map(|g| g.field(*f)).collect::<BTreeSet<_>>().len() as i64,
        }
    }
}

fn parse_kind(s: &str) -> Result<SessionKind, String> {
    match s {
        "skirmish" | "multiplayer" | "campaign" | "challenge" => Ok(SessionKind::parse(s).expect("known kind")),
        o => Err(format!("unknown kind '{o}' (skirmish, multiplayer, campaign, challenge)")),
    }
}

fn parse_stat(s: &str) -> Result<String, String> {
    if STATS.contains(&s) { Ok(s.to_string()) } else { Err(format!("unknown statistic '{s}'")) }
}

/// Parses a definitions file (errors carry line numbers; ids must be unique).
pub fn parse_defs(text: &str) -> Result<Vec<Def>, String> {
    let mut out: Vec<Def> = Vec::new();
    for (ln, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let err = |e: String| format!("line {}: {e}", ln + 1);
        let t = crate::mission::tokens(line).map_err(err)?;
        let w = |i: usize| t.get(i).map(String::as_str).ok_or_else(|| err("incomplete achievement".into()));
        if w(0)? != "achievement" {
            return Err(err(format!("unknown statement '{}'", w(0)?)));
        }
        let id = w(1)?.to_string();
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
            return Err(err(format!("bad id '{id}' (lower-case letters, digits, '_')")));
        }
        if out.iter().any(|d| d.id == id) {
            return Err(err(format!("duplicate id '{id}'")));
        }
        let (name, description) = (w(2)?.to_string(), w(3)?.to_string());
        let mut i = 4;
        let mut kinds = Vec::new();
        if w(i)? == "kind" {
            for k in w(i + 1)?.split(',') {
                kinds.push(parse_kind(k).map_err(err)?);
            }
            i += 2;
        }
        let mut when = Vec::new();
        if w(i)? == "if" {
            i += 1;
            loop {
                let stat = parse_stat(w(i)?).map_err(err)?;
                let op = crate::mission::parse_cmp(w(i + 1)?).map_err(err)?;
                let n: i64 = w(i + 2)?.parse().map_err(|_| err(format!("bad number '{}'", w(i + 2).unwrap_or(""))))?;
                when.push((stat, op, n));
                i += 3;
                if w(i)? == "and" {
                    i += 1;
                } else {
                    break;
                }
            }
        }
        let aggregate = match w(i)? {
            "sum" => {
                i += 1;
                Aggregate::Sum(parse_stat(w(i)?).map_err(err)?)
            }
            "best" => {
                i += 1;
                Aggregate::Best(parse_stat(w(i)?).map_err(err)?)
            }
            "games" => Aggregate::Games,
            "distinct" => {
                i += 1;
                Aggregate::Distinct(match w(i)? {
                    "key" => DistinctField::Key,
                    "map" => DistinctField::Map,
                    "faction" => DistinctField::Faction,
                    o => return Err(err(format!("distinct: unknown field '{o}' (key, map, faction)"))),
                })
            }
            o => return Err(err(format!("expected sum, best, games or distinct, got '{o}'"))),
        };
        if w(i + 1)? != ">=" {
            return Err(err("the target must be '>= N'".into()));
        }
        let target: i64 =
            w(i + 2)?.parse().ok().filter(|n| *n >= 1).ok_or_else(|| err("target must be >= 1".into()))?;
        if t.len() != i + 3 {
            return Err(err("trailing tokens".into()));
        }
        out.push(Def { id, name, description, kinds, when, aggregate, target });
    }
    Ok(out)
}

/// The built-in achievement list.
pub fn definitions() -> Vec<Def> {
    parse_defs(DEFINITIONS).expect("built-in achievements parse")
}

/// One achievement's progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub id: String,
    pub value: i64,
    pub target: i64,
}

impl Progress {
    pub fn unlocked(&self) -> bool {
        self.value >= self.target
    }

    /// 0..=1000.
    pub fn permille(&self) -> i64 {
        (self.value.min(self.target) * 1000) / self.target.max(1)
    }
}

/// Every definition evaluated over `games`.
pub fn progress(defs: &[Def], games: &[GameFacts]) -> Vec<Progress> {
    defs.iter().map(|d| Progress { id: d.id.clone(), value: d.value(games), target: d.target }).collect()
}

// ---------------------------------------------------------------------------
// Ledger
// ---------------------------------------------------------------------------

/// The counted games of one profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ledger {
    /// `(replay digest, facts)` in the order they were counted.
    pub games: Vec<(String, GameFacts)>,
}

/// `<data>/achievements/<profile>.ledger` (`FARUST_ACHIEVEMENTS` overrides the file).
pub fn ledger_path(profile: &str) -> PathBuf {
    if let Some(p) = std::env::var_os("FARUST_ACHIEVEMENTS").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    crate::settings::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("achievements")
        .join(format!("{}.ledger", crate::challenge::profile_file_stem(profile)))
}

fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_whitespace() || c == '=' { '_' } else { c }).collect()
}

impl Ledger {
    pub fn facts(&self) -> Vec<GameFacts> {
        self.games.iter().map(|(_, f)| f.clone()).collect()
    }

    pub fn contains(&self, digest: &str) -> bool {
        self.games.iter().any(|(d, _)| d == digest)
    }

    /// Counts a game once; returns the ids of achievements it unlocked (empty when the replay
    /// was already counted).
    pub fn record(&mut self, digest: &str, facts: GameFacts, defs: &[Def]) -> Vec<String> {
        if self.contains(digest) {
            return Vec::new();
        }
        let before = progress(defs, &self.facts());
        self.games.push((digest.to_string(), facts));
        let after = progress(defs, &self.facts());
        before.iter().zip(&after).filter(|(b, a)| !b.unlocked() && a.unlocked()).map(|(_, a)| a.id.clone()).collect()
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from("# farust achievement ledger v1 (Phase 104): one line per counted game\n");
        for (d, f) in &self.games {
            s.push_str(&format!(
                "game {d} kind={} key={} map={} faction={}",
                f.kind.key(),
                clean(&f.key),
                clean(&f.map),
                clean(&f.faction)
            ));
            for (k, v) in &f.stats {
                s.push_str(&format!(" {k}={v}"));
            }
            s.push('\n');
        }
        s
    }

    /// Tolerant parse: malformed lines are skipped.
    pub fn parse(text: &str) -> Self {
        let mut l = Ledger::default();
        for line in text.lines() {
            let mut it = line.split_whitespace();
            if it.next() != Some("game") {
                continue;
            }
            let Some(d) = it.next() else { continue };
            let mut f = GameFacts {
                kind: SessionKind::Unknown,
                key: String::new(),
                map: String::new(),
                faction: String::new(),
                stats: BTreeMap::new(),
            };
            for kv in it {
                let Some((k, v)) = kv.split_once('=') else { continue };
                match k {
                    "kind" => f.kind = SessionKind::parse(v).unwrap_or_default(),
                    "key" => f.key = v.to_string(),
                    "map" => f.map = v.to_string(),
                    "faction" => f.faction = v.to_string(),
                    k if STATS.contains(&k) => {
                        if let Ok(n) = v.parse() {
                            f.stats.insert(k.to_string(), n);
                        }
                    }
                    _ => {}
                }
            }
            if !l.contains(d) {
                l.games.push((d.to_string(), f));
            }
        }
        l
    }

    pub fn load(path: &Path) -> Self {
        Self::parse(&crate::safe_file::read_text(path))
    }

    /// For code that saves the result again: fails instead of returning an empty ledger when
    /// the file exists but cannot be read (#57).
    pub fn load_for_update(path: &Path) -> Result<Self, String> {
        crate::safe_file::read_text_for_update(path).map(|t| Self::parse(&t))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        crate::safe_file::write(path, self.to_text().as_bytes())
    }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

/// Loads the catalog (with the replay's mission blueprints) and map a replay needs.
pub fn load_for_replay(rep: &Replay, game_dir: &Path) -> Result<(Catalog, MapContext), String> {
    let mut catalog = Catalog::load(game_dir)?;
    if let Some(src) = &rep.header.mission {
        crate::mission::ensure_mission_types_src(src, &mut catalog, game_dir)?;
    }
    let map = MapContext::load(game_dir, &rep.header.map_id)?;
    Ok((catalog, map))
}

/// `farust achievements list|recompute|record|ids` (see the usage text).
pub fn cmd_achievements(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust achievements list [--profile NAME]\n\
         \x20      farust achievements recompute REPLAY... [--army N] [--game-dir DIR] [--threads N] [--compare]\n\
         \x20      farust achievements record REPLAY... [--army N] [--game-dir DIR] [--profile NAME]\n\
         \x20      farust achievements ids";
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let profile = flag("--profile").unwrap_or_else(crate::challenge::current_profile);
    let defs = definitions();
    let sub = args.get(2).map(String::as_str).ok_or(USAGE)?;
    // Positional replay paths (flags and their values skipped).
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut i = 3;
    while i < args.len() {
        if args[i].starts_with("--") {
            i += if args[i] == "--compare" { 1 } else { 2 };
            continue;
        }
        paths.push(PathBuf::from(&args[i]));
        i += 1;
    }
    match sub {
        "ids" => {
            for d in &defs {
                println!("{:<22} {}", d.id, d.steam_name());
            }
            Ok(())
        }
        "list" => {
            let path = ledger_path(&profile);
            let ledger = Ledger::load(&path);
            let games = ledger.facts();
            let prog = progress(&defs, &games);
            let n = prog.iter().filter(|p| p.unlocked()).count();
            println!(
                "achievements: {n} of {} unlocked ({} counted games, profile '{profile}', {})",
                defs.len(),
                games.len(),
                path.display()
            );
            for (d, p) in defs.iter().zip(&prog) {
                println!(
                    "  [{}] {:<22} {:<26} {:>6}/{:<6} {}",
                    if p.unlocked() { "x" } else { " " },
                    d.id,
                    d.name,
                    p.value.min(p.target),
                    p.target,
                    d.description
                );
            }
            Ok(())
        }
        "recompute" | "record" => {
            if paths.is_empty() {
                return Err(USAGE.into());
            }
            let game_dir = flag("--game-dir").map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
            let army = flag("--army").map(|a| a.parse::<ArmyId>().map_err(|_| "bad --army")).transpose()?;
            let threads: usize =
                flag("--threads").map(|t| t.parse().map_err(|_| "bad --threads")).transpose()?.unwrap_or(1);
            let pool = (threads > 1).then(|| Arc::new(crate::jobs::WorkerPool::new(threads)));
            let mut recomputed = Ledger::default();
            let mut failed = 0;
            for p in &paths {
                let rep = Replay::load(p)?;
                if let Some(msg) = crate::legacy::refusal(p, rep.header.rules) {
                    println!("{}: refused: {msg}", p.display());
                    failed += 1;
                    continue;
                }
                let facts = load_for_replay(&rep, &game_dir)
                    .and_then(|(c, m)| facts_from_replay(&rep, c, &m, army, pool.clone()));
                match facts {
                    Ok(f) => {
                        let line: Vec<String> =
                            f.stats.iter().filter(|(_, v)| **v != 0).map(|(k, v)| format!("{k}={v}")).collect();
                        println!("{}: {} {} [{}] {}", p.display(), f.kind.key(), f.key, f.faction, line.join(" "));
                        recomputed.record(&replay_digest(&rep), f, &defs);
                    }
                    Err(e) => {
                        println!("{}: rejected: {e}", p.display());
                        failed += 1;
                    }
                }
            }
            let prog = progress(&defs, &recomputed.facts());
            let unlocked: Vec<&str> = prog.iter().filter(|p| p.unlocked()).map(|p| p.id.as_str()).collect();
            println!(
                "recomputed: {} game(s), {} unlocked: {}",
                recomputed.games.len(),
                unlocked.len(),
                unlocked.join(" ")
            );
            if args.iter().any(|a| a == "--compare") {
                // Compare with the live ledger's entries for the same replays.
                let live = Ledger::load(&ledger_path(&profile));
                let mut mismatches = 0;
                for (d, f) in &recomputed.games {
                    match live.games.iter().find(|(ld, _)| ld == d) {
                        Some((_, lf)) if lf == f => {}
                        Some(_) => {
                            mismatches += 1;
                            println!("  {d}: live counters differ from the replay");
                        }
                        None => println!("  {d}: not in the live ledger"),
                    }
                }
                println!("compare: {mismatches} mismatch(es)");
                if mismatches > 0 {
                    return Err("live counters do not match the replays".into());
                }
            }
            if sub == "record" {
                let path = ledger_path(&profile);
                let mut ledger = Ledger::load_for_update(&path)?;
                let mut new = Vec::new();
                for (d, f) in recomputed.games {
                    new.extend(ledger.record(&d, f, &defs));
                }
                ledger.save(&path)?;
                println!(
                    "recorded into {} (new: {})",
                    path.display(),
                    if new.is_empty() { "-".into() } else { new.join(" ") }
                );
            }
            if failed > 0 { Err(format!("{failed} replay(s) refused or rejected")) } else { Ok(()) }
        }
        _ => Err(USAGE.into()),
    }
}

/// Phase 104: an "achievement unlocked" notice on the HUD / menu.
#[derive(Debug, Clone)]
pub struct Toast {
    pub name: String,
    pub description: String,
    pub born: std::time::Instant,
}

/// How long a toast stays on screen.
pub const TOAST_SECS: f32 = 8.0;

impl Toast {
    pub fn new(d: &Def) -> Self {
        Self { name: name_of(d), description: description_of(d), born: std::time::Instant::now() }
    }

    /// 0..1 visibility (fades out over the last second).
    pub fn alpha(&self) -> f32 {
        let age = self.born.elapsed().as_secs_f32();
        (TOAST_SECS - age).clamp(0.0, 1.0)
    }
}

/// Localized achievement name (`ach.<id>.name`, falling back to the definition).
pub fn name_of(d: &Def) -> String {
    crate::loc::tr(&format!("ach.{}.name", d.id), &d.name)
}

/// Localized achievement description (`ach.<id>.desc`).
pub fn description_of(d: &Def) -> String {
    crate::loc::tr(&format!("ach.{}.desc", d.id), &d.description)
}
