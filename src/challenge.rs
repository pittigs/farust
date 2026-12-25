//! Phase 104: hand-made challenge scenarios with bronze / silver / gold medals.
//!
//! A challenge is an ordinary mission (`missions/challenges/*.farust-mission`, the Phase 48 DSL)
//! with three extra lines the sim never reads:
//!
//! ```text
//! challenge hold_the_ridge defence     # id + category
//! score lost                           # time | lost | kills | health | structures | mass
//! medal bronze 12                      # thresholds (m:ss for `score time`)
//! medal silver 6
//! medal gold 2
//! ```
//!
//! A medal needs a victory of the human army (the script's `win 0`); the score is a pure
//! function of the final world ([`score`]), so a recorded replay re-simulates to the same
//! medal ([`verify_replay`]). Every built-in challenge has a scripted solution player
//! ([`crate::challenge_solutions`]) whose run is recorded and must reach gold
//! (`farust challenge suite`, test `phase104_exit_every_solution_reaches_gold`).
//! Best medals are kept per profile in `<data>/challenges/<profile>.ini`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::mission::{ChallengeDecl, MedalTier, Mission, ScoreMetric};
use crate::replay::{Replay, ReplayRecorder, SessionKind};
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Catalog, Command, GameResult, MapContext, Role, Skirmish};

/// Challenge categories (`challenge ID CATEGORY`).
pub const CATEGORIES: &[&str] =
    &["defence", "eco", "build", "micro", "air", "reclaim", "naval", "experimental", "tutorial"];

/// Headless tick limit of a challenge run (every built-in challenge ends on its own earlier).
pub const MAX_CHALLENGE_TICKS: u64 = 30 * 60 * TICK_HZ;

/// The built-in challenges, in menu order (file stem, source).
const BUILTIN: &[(&str, &str)] = &[
    ("hold_the_ridge", include_str!("../missions/challenges/hold_the_ridge.farust-mission")),
    ("last_light", include_str!("../missions/challenges/last_light.farust-mission")),
    ("mass_rush", include_str!("../missions/challenges/mass_rush.farust-mission")),
    ("power_surge", include_str!("../missions/challenges/power_surge.farust-mission")),
    ("tech_up", include_str!("../missions/challenges/tech_up.farust-mission")),
    ("first_wave", include_str!("../missions/challenges/first_wave.farust-mission")),
    ("hit_and_run", include_str!("../missions/challenges/hit_and_run.farust-mission")),
    ("priority_targets", include_str!("../missions/challenges/priority_targets.farust-mission")),
    ("overcharge", include_str!("../missions/challenges/overcharge.farust-mission")),
    ("clear_skies", include_str!("../missions/challenges/clear_skies.farust-mission")),
    ("strike_package", include_str!("../missions/challenges/strike_package.farust-mission")),
    ("scrapyard", include_str!("../missions/challenges/scrapyard.farust-mission")),
    ("broadside", include_str!("../missions/challenges/broadside.farust-mission")),
    ("spider_walk", include_str!("../missions/challenges/spider_walk.farust-mission")),
    ("colossus", include_str!("../missions/challenges/colossus.farust-mission")),
    ("bloom_roots", include_str!("../missions/challenges/bloom_roots.farust-mission")),
    ("rustborn_salvage", include_str!("../missions/challenges/rustborn_salvage.farust-mission")),
    ("lattice_network", include_str!("../missions/challenges/lattice_network.farust-mission")),
];

/// One challenge: its parsed mission (with a [`ChallengeDecl`]).
#[derive(Debug, Clone)]
pub struct Challenge {
    pub mission: Mission,
}

impl Challenge {
    pub fn from_source(source: &str) -> Result<Self, String> {
        let mission = Mission::parse(source)?;
        if mission.challenge.is_none() {
            return Err("not a challenge (no 'challenge ID CATEGORY' line)".into());
        }
        if mission.human_army().is_none() {
            return Err("a challenge needs a 'human' army".into());
        }
        Ok(Self { mission })
    }

    pub fn decl(&self) -> &ChallengeDecl {
        self.mission.challenge.as_ref().expect("challenge mission")
    }

    pub fn id(&self) -> &str {
        &self.decl().id
    }

    pub fn title(&self) -> &str {
        &self.mission.name
    }

    pub fn category(&self) -> &str {
        &self.decl().category
    }

    pub fn metric(&self) -> ScoreMetric {
        self.decl().metric
    }

    pub fn human(&self) -> ArmyId {
        self.mission.human_army().unwrap_or(0) as ArmyId
    }

    /// The human army's faction key.
    pub fn faction(&self) -> &str {
        self.mission.armies.iter().find(|a| a.index == usize::from(self.human())).map_or("", |a| a.faction.as_str())
    }

    /// True when any army in this challenge uses a non-FA faction (e.g. `bloom`, `rustborn`,
    /// `lattice`) and therefore needs the bundled original content pack loaded.
    pub fn needs_content_pack(&self) -> bool {
        self.mission.armies.iter().any(|a| !matches!(a.faction.as_str(), "uef" | "aeon" | "cybran" | "seraphim"))
    }

    /// The challenge's task (its briefing lines).
    pub fn summary(&self) -> String {
        self.mission.briefing.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    pub fn threshold(&self, tier: MedalTier) -> i64 {
        self.decl().medals[tier as usize - 1]
    }

    /// The medal a run earns (`None` without a victory or below bronze).
    pub fn medal_for(&self, won: bool, score: i64) -> Option<MedalTier> {
        if !won {
            return None;
        }
        MedalTier::ALL.into_iter().rev().find(|t| self.metric().meets(score, self.threshold(*t)))
    }

    /// `"<= 2:30"`, `">= 40 kills"` — the requirement of `tier` for menus and the HUD.
    pub fn threshold_text(&self, tier: MedalTier) -> String {
        let n = self.threshold(tier);
        let op = if self.metric().lower_is_better() { "<=" } else { ">=" };
        format!("{op} {}", format_score(self.metric(), n))
    }
}

/// Medal colours (bronze, silver, gold) shared by the HUD and the menu.
pub fn medal_color(t: MedalTier) -> [f32; 4] {
    match t {
        MedalTier::Bronze => [0.80, 0.52, 0.30, 1.0],
        MedalTier::Silver => [0.78, 0.80, 0.84, 1.0],
        MedalTier::Gold => [1.0, 0.80, 0.28, 1.0],
    }
}

/// A score's bare value (`2:30`, `3`, `85%`) for places that already name the metric.
pub fn format_value(metric: ScoreMetric, n: i64) -> String {
    match metric {
        ScoreMetric::Time => format!("{}:{:02}", n / 60, n % 60),
        ScoreMetric::Health => format!("{n}%"),
        _ => n.to_string(),
    }
}

/// A score in the metric's unit (`2:30`, `3 lost`, `85%`).
pub fn format_score(metric: ScoreMetric, n: i64) -> String {
    match metric {
        ScoreMetric::Time => format!("{}:{:02}", n / 60, n % 60),
        ScoreMetric::Lost => format!("{n} lost"),
        ScoreMetric::Kills => format!("{n} kills"),
        ScoreMetric::Health => format!("{n}%"),
        ScoreMetric::Structures => format!("{n} standing"),
        ScoreMetric::Mass => format!("{n} mass"),
    }
}

/// Every built-in challenge (they all parse; checked by a test).
pub fn builtin() -> Vec<Challenge> {
    BUILTIN
        .iter()
        .map(|(stem, src)| {
            let c = Challenge::from_source(src).unwrap_or_else(|e| panic!("built-in challenge {stem}: {e}"));
            debug_assert_eq!(c.id(), *stem);
            c
        })
        .collect()
}

/// A challenge by id: built in first, then the active mods' `missions/` folders (Phase 130).
pub fn find(id: &str) -> Option<Challenge> {
    BUILTIN
        .iter()
        .find(|(stem, _)| *stem == id)
        .and_then(|(_, src)| Challenge::from_source(src).ok())
        .or_else(|| mod_challenges().into_iter().find(|c| c.id() == id))
}

/// Phase 130: challenges shipped by `mods` — every `missions/*.farust-mission` of a mod folder
/// that parses as a challenge (`challenge ID CATEGORY` line), in mod order, then file name order.
/// Ids that clash with a built-in challenge are skipped.
pub fn mod_challenges_in(mods: &[crate::mods::Mod]) -> Vec<Challenge> {
    let mut out: Vec<Challenge> = Vec::new();
    for m in mods {
        let Some(dir) = &m.dir else { continue };
        let Ok(rd) = std::fs::read_dir(dir.join("missions")) else { continue };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("farust-mission")))
            .collect();
        files.sort();
        for f in files {
            let Ok(src) = std::fs::read_to_string(&f) else { continue };
            let Ok(c) = Challenge::from_source(&src) else { continue };
            if BUILTIN.iter().any(|(stem, _)| *stem == c.id()) || out.iter().any(|o| o.id() == c.id()) {
                continue;
            }
            out.push(c);
        }
    }
    out
}

/// [`mod_challenges_in`] of the active mods.
pub fn mod_challenges() -> Vec<Challenge> {
    mod_challenges_in(&crate::mods::active().unwrap_or_default())
}

/// Phase 130: the tutorial challenge of a mod faction in `mods` (category `tutorial`, human
/// army of faction `key`).
pub fn mod_tutorial_for(key: &str, mods: &[crate::mods::Mod]) -> Option<Challenge> {
    mod_challenges_in(mods).into_iter().find(|c| c.category() == "tutorial" && c.faction().eq_ignore_ascii_case(key))
}

/// Whether `world`'s result is a win for `human` (or an ally).
pub fn won(w: &Skirmish, human: ArmyId) -> bool {
    matches!(w.result(), Some(GameResult::Victory(a)) if a == human || w.are_allies(a, human))
}

/// The human army's score in `metric` (also the live HUD value while the challenge runs).
pub fn score(w: &Skirmish, metric: ScoreMetric, human: ArmyId) -> i64 {
    let Some(a) = w.army(human) else {
        return 0;
    };
    match metric {
        ScoreMetric::Time => (w.tick() / TICK_HZ) as i64,
        ScoreMetric::Lost => i64::from(a.units_lost),
        ScoreMetric::Kills => i64::from(a.kills),
        ScoreMetric::Health => w.commander_of(human).map_or(0, |c| c.hp * 100 / c.max_hp.max(1)),
        ScoreMetric::Structures => {
            w.units().filter(|u| u.alive && u.army == human && u.role.is_structure() && u.role != Role::Wall).count()
                as i64
        }
        ScoreMetric::Mass => a.mass / SCALE,
    }
}

/// Live medal tracker state (HUD, result screen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracker {
    pub score: i64,
    /// Best medal still reachable (lower-is-better metrics) or already secured
    /// (higher-is-better metrics, pending victory).
    pub on_track: Option<MedalTier>,
    pub finished: bool,
    pub won: bool,
    pub medal: Option<MedalTier>,
}

impl Challenge {
    pub fn tracker(&self, w: &Skirmish) -> Tracker {
        let h = self.human();
        let s = score(w, self.metric(), h);
        let finished = w.result().is_some();
        let won = won(w, h);
        let on_track = MedalTier::ALL.into_iter().rev().find(|t| self.metric().meets(s, self.threshold(*t)));
        Tracker { score: s, on_track, finished, won, medal: self.medal_for(won, s) }
    }
}

// ---------------------------------------------------------------------------
// Runs
// ---------------------------------------------------------------------------

/// Who plays the human army in a headless run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Player {
    /// The challenge's scripted solution ([`crate::challenge_solutions`]).
    Solution,
    /// A skirmish AI difficulty.
    Ai(String),
    Idle,
}

/// A finished headless challenge run.
pub struct Run {
    pub world: Skirmish,
    pub replay: Replay,
    pub score: i64,
    pub won: bool,
    pub medal: Option<MedalTier>,
}

/// Loads the FA catalog (plus the bundled original content pack when a challenge uses a
/// non-FA faction, and the mission's extra blueprints) and the challenge's map.
pub fn load_data(ch: &Challenge, game_dir: &Path) -> Result<(Catalog, MapContext), String> {
    let mut catalog = if ch.needs_content_pack() {
        let mods = crate::faction::mods_with_content(None);
        Catalog::load_with_mods(game_dir, &mods)?
    } else {
        Catalog::load(game_dir)?
    };
    ch.mission.ensure_catalog_types(&mut catalog, game_dir)?;
    let map = MapContext::load(game_dir, &ch.mission.map)?;
    Ok((catalog, map))
}

/// Plays `ch` headless until the script ends it (or `max_ticks`), recording a replay.
/// `observe` sees the world at tick 0 and after every step (achievement tracking).
pub fn run(
    ch: &Challenge,
    catalog: Catalog,
    map: &MapContext,
    player: &Player,
    threads: usize,
    max_ticks: u64,
    observe: &mut dyn FnMut(&Skirmish),
) -> Result<Run, String> {
    let m = &ch.mission;
    let human = ch.human();
    let mut w = crate::mission::build_world(m, catalog, map, crate::sim::DEFAULT_SEED)?;
    if threads > 1 {
        w.set_worker_pool(Some(Arc::new(crate::jobs::WorkerPool::new(threads))));
    }
    let human_ai = match player {
        Player::Ai(d) => Some(d.as_str()),
        _ => None,
    };
    let mut ais = crate::mission::ai_armies(m, human_ai)?;
    let mut solver = match player {
        Player::Solution => Some(
            crate::challenge_solutions::solver(ch.id())
                .ok_or_else(|| format!("challenge '{}' has no scripted solution", ch.id()))?,
        ),
        _ => None,
    };
    let mut rec = ReplayRecorder::for_world(&map.map_id, &w);
    rec.set_session(SessionKind::Challenge, Some(human));
    observe(&w);
    // Authoring aid: `FARUST_CHALLENGE_TRACE=N` prints every unit every N ticks (read-only).
    let trace: Option<u64> =
        std::env::var("FARUST_CHALLENGE_TRACE").ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0);
    while w.result().is_none() && w.tick() < max_ticks {
        let tick = w.tick();
        if let Some(n) = trace
            && tick.is_multiple_of(n)
        {
            let mut line = format!("[{tick:>5}]");
            for a in w.armies() {
                line.push_str(&format!(
                    " | A{} m{} e{} +{}/{}",
                    a.id,
                    a.mass / SCALE,
                    a.energy / SCALE,
                    a.income_mass * TICK_HZ as i64 / SCALE,
                    a.income_energy * TICK_HZ as i64 / SCALE
                ));
            }
            eprintln!("{line}");
            for u in w.units().filter(|u| u.alive && u.carried_by.is_none()) {
                if u.role.is_structure() && std::env::var("FARUST_CHALLENGE_TRACE_ALL").is_err() {
                    continue;
                }
                let o = u.orders.front().map(|o| format!("{o:?}")).unwrap_or_default();
                let o: String = o.chars().take(60).collect();
                eprintln!(
                    "    A{} #{} {} @{},{} hp{}/{} {}",
                    u.army,
                    u.id,
                    u.type_id,
                    u.pos.x / SCALE,
                    u.pos.y / SCALE,
                    u.hp / SCALE,
                    u.max_hp / SCALE,
                    o
                );
            }
        }
        for ai in &mut ais {
            for cmd in ai.decide(&w) {
                rec.record(tick, ai.army, &cmd);
                w.issue(ai.army, cmd);
            }
        }
        if let Some(s) = solver.as_mut() {
            for cmd in s.think(&w, human) {
                rec.record(tick, human, &cmd);
                w.issue(human, cmd);
            }
        }
        w.step();
        rec.maybe_checkpoint(w.tick(), w.state_hash());
        observe(&w);
    }
    let replay = rec.finish(w.tick(), w.state_hash());
    let won = won(&w, human);
    let score = score(&w, ch.metric(), human);
    Ok(Run { medal: ch.medal_for(won, score), world: w, replay, score, won })
}

/// The challenge a replay played (by its mission's `challenge` line), if any.
pub fn of_replay(rep: &Replay) -> Option<Challenge> {
    rep.header.mission.as_deref().and_then(|src| Challenge::from_source(src).ok())
}

/// A replay's verified challenge result: `(challenge, won, score, medal)` after re-simulating
/// it (tampered or other-rules replays are refused by the verification).
pub fn verify_replay(
    rep: &Replay,
    catalog: Catalog,
    map: &MapContext,
) -> Result<(Challenge, bool, i64, Option<MedalTier>), String> {
    let ch = of_replay(rep).ok_or("this replay is not a challenge")?;
    let (w, _) = rep.resimulate(catalog, map, None, &mut |_| {})?;
    let h = rep.header.perspective.unwrap_or_else(|| ch.human());
    let won = won(&w, h);
    let s = score(&w, ch.metric(), h);
    Ok((ch.clone(), won, s, ch.medal_for(won, s)))
}

/// Result of an interactive challenge match (the menu's result screen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchResult {
    pub id: String,
    /// The script ended the match (false = left early).
    pub finished: bool,
    pub won: bool,
    pub score: i64,
    pub medal: Option<MedalTier>,
    /// Best result before this attempt.
    pub previous: Best,
    pub improved: bool,
    /// Why the progress file could not be written.
    pub saved: Option<String>,
}

// ---------------------------------------------------------------------------
// Per-profile progress
// ---------------------------------------------------------------------------

/// Best result on one challenge.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Best {
    pub medal: Option<MedalTier>,
    /// Best score of a won run.
    pub score: Option<i64>,
    pub attempts: u32,
    pub wins: u32,
}

/// Best results of one profile, by challenge id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub entries: BTreeMap<String, Best>,
}

/// `<data>/challenges/<profile>.ini` (`FARUST_CHALLENGE_PROGRESS` overrides the file).
pub fn progress_path(profile: &str) -> PathBuf {
    if let Some(p) = std::env::var_os("FARUST_CHALLENGE_PROGRESS").filter(|v| !v.is_empty()) {
        return PathBuf::from(p);
    }
    crate::settings::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("challenges")
        .join(format!("{}.ini", profile_file_stem(profile)))
}

/// A file-name-safe form of a profile name (`[A-Za-z0-9_-]`, others become `_`).
pub fn profile_file_stem(profile: &str) -> String {
    let s: String = profile
        .trim()
        .chars()
        .take(32)
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    if s.is_empty() { "player".into() } else { s }
}

impl Progress {
    /// Tolerant INI parse (unknown keys and bad values are ignored).
    pub fn parse(text: &str) -> Self {
        let mut p = Progress::default();
        let mut cur: Option<String> = None;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            if let Some(id) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                cur = Some(id.trim().to_string());
                p.entries.entry(id.trim().to_string()).or_default();
                continue;
            }
            let (Some(id), Some((k, v))) = (cur.as_ref(), line.split_once('=')) else {
                continue;
            };
            let e = p.entries.entry(id.clone()).or_default();
            let v = v.trim();
            match k.trim() {
                "medal" => e.medal = MedalTier::parse(v),
                "score" => e.score = v.parse().ok(),
                "attempts" => e.attempts = v.parse().unwrap_or(0),
                "wins" => e.wins = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        p
    }

    pub fn to_text(&self) -> String {
        let mut s = String::from("# farust challenge progress (Phase 104)\n");
        for (id, e) in &self.entries {
            s.push_str(&format!("\n[{id}]\n"));
            if let Some(m) = e.medal {
                s.push_str(&format!("medal = {}\n", m.key()));
            }
            if let Some(v) = e.score {
                s.push_str(&format!("score = {v}\n"));
            }
            s.push_str(&format!("attempts = {}\nwins = {}\n", e.attempts, e.wins));
        }
        s
    }

    pub fn load(path: &Path) -> Self {
        Self::parse(&crate::safe_file::read_text(path))
    }

    /// For code that saves the result again: fails instead of returning an empty record when
    /// the file exists but cannot be read (#57).
    pub fn load_for_update(path: &Path) -> Result<Self, String> {
        crate::safe_file::read_text_for_update(path).map(|t| Self::parse(&t))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        crate::safe_file::write(path, self.to_text().as_bytes())
    }

    pub fn best(&self, id: &str) -> Option<&Best> {
        self.entries.get(id)
    }

    /// Records one finished attempt; returns true when the medal or best score improved.
    pub fn record(&mut self, ch: &Challenge, won: bool, score: i64) -> bool {
        let e = self.entries.entry(ch.id().to_string()).or_default();
        e.attempts += 1;
        if !won {
            return false;
        }
        e.wins += 1;
        let medal = ch.medal_for(true, score);
        let mut improved = false;
        if medal > e.medal {
            e.medal = medal;
            improved = true;
        }
        let better = match e.score {
            None => true,
            Some(old) => {
                if ch.metric().lower_is_better() {
                    score < old
                } else {
                    score > old
                }
            }
        };
        if better {
            e.score = Some(score);
            improved = true;
        }
        improved
    }

    /// Challenges with at least `tier`.
    pub fn count_at_least(&self, tier: MedalTier) -> usize {
        self.entries.values().filter(|e| e.medal >= Some(tier)).count()
    }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

fn medal_label(m: Option<MedalTier>) -> &'static str {
    match m {
        Some(MedalTier::Gold) => "GOLD",
        Some(MedalTier::Silver) => "SILVER",
        Some(MedalTier::Bronze) => "BRONZE",
        None => "-",
    }
}

/// One line of the solution suite.
#[derive(Debug, Clone)]
pub struct SuiteLine {
    pub id: String,
    pub won: bool,
    pub score: i64,
    pub medal: Option<MedalTier>,
    pub ticks: u64,
    pub hash: u64,
    pub verified: bool,
}

/// Runs every built-in challenge's solution, verifies its replay (and, with `threads > 1`, that a
/// multi-threaded run gives the same game), writing replays to `record_dir` when given.
pub fn run_suite(
    game_dir: &Path,
    threads: usize,
    record_dir: Option<&Path>,
    out: &mut dyn FnMut(String),
) -> Result<Vec<SuiteLine>, String> {
    let mut lines = Vec::new();
    for ch in builtin() {
        let (catalog, map) = load_data(&ch, game_dir)?;
        let r = run(&ch, catalog.clone(), &map, &Player::Solution, 1, MAX_CHALLENGE_TICKS, &mut |_| {})?;
        let verified = match verify_replay(&r.replay, catalog.clone(), &map) {
            Ok((_, won, s, m)) => won == r.won && s == r.score && m == r.medal,
            Err(e) => {
                out(format!("  {}: replay verification failed: {e}", ch.id()));
                false
            }
        };
        let mut ok = verified;
        if threads > 1 {
            let rn = run(&ch, catalog, &map, &Player::Solution, threads, MAX_CHALLENGE_TICKS, &mut |_| {})?;
            if rn.world.state_hash() != r.world.state_hash() || rn.world.tick() != r.world.tick() {
                out(format!("  {}: {threads}-thread run differs from the 1-thread run", ch.id()));
                ok = false;
            }
        }
        if let Some(dir) = record_dir {
            let p = dir.join(format!("challenge-{}.farust-replay", ch.id()));
            r.replay.save(&p)?;
        }
        let line = SuiteLine {
            id: ch.id().to_string(),
            won: r.won,
            score: r.score,
            medal: r.medal,
            ticks: r.world.tick(),
            hash: r.world.state_hash(),
            verified: ok,
        };
        out(format!(
            "{:<18} {:<12} {:<9} {:>6} {:<14} {:<7} {:016x} {}",
            line.id,
            ch.category(),
            ch.faction(),
            line.ticks,
            format_score(ch.metric(), line.score),
            medal_label(line.medal),
            line.hash,
            if line.verified { "verified" } else { "NOT VERIFIED" }
        ));
        lines.push(line);
    }
    Ok(lines)
}

fn game_dir_arg(args: &[String], idx: usize) -> PathBuf {
    args.get(idx).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir)
}

/// `farust challenge list|show ID|run ID|solve ID|suite|verify REPLAY` (see the usage text).
pub fn cmd_challenge(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust challenge list [--profile NAME]\n\
         \x20      farust challenge show ID\n\
         \x20      farust challenge run ID [GAME_DIR] [--human-ai DIFF] [--record OUT] [--profile NAME]\n\
         \x20      farust challenge solve ID [GAME_DIR] [--threads N] [--record OUT]\n\
         \x20      farust challenge suite [GAME_DIR] [--threads N] [--record-dir DIR]\n\
         \x20      farust challenge verify REPLAY [GAME_DIR]";
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let profile = flag("--profile").unwrap_or_else(current_profile);
    let threads: usize = flag("--threads").map(|t| t.parse().map_err(|_| "bad --threads")).transpose()?.unwrap_or(1);
    let sub = args.get(2).map(String::as_str).ok_or(USAGE)?;
    let get = |id: Option<&String>| -> Result<Challenge, String> {
        let id = id.ok_or(USAGE)?;
        find(id).ok_or_else(|| {
            let ids: Vec<String> = builtin().iter().map(|c| c.id().to_string()).collect();
            format!("unknown challenge '{id}' (known: {})", ids.join(", "))
        })
    };
    match sub {
        "list" => {
            let prog = Progress::load(&progress_path(&profile));
            let mods = mod_challenges();
            println!("challenges ({} built in, {} from mods; profile '{profile}'):", BUILTIN.len(), mods.len());
            for ch in builtin().into_iter().chain(mods) {
                let best = prog.best(ch.id()).cloned().unwrap_or_default();
                println!(
                    "  {:<18} {:<12} {:<9} {:<6} bronze {:<12} silver {:<12} gold {:<12} best {:<6} {}",
                    ch.id(),
                    ch.category(),
                    ch.faction(),
                    ch.metric().key(),
                    ch.threshold_text(MedalTier::Bronze),
                    ch.threshold_text(MedalTier::Silver),
                    ch.threshold_text(MedalTier::Gold),
                    medal_label(best.medal),
                    ch.title()
                );
            }
            Ok(())
        }
        "show" => {
            let ch = get(args.get(3))?;
            println!("{} ({}) — {} / {}", ch.title(), ch.id(), ch.category(), ch.faction());
            println!("map:      {}", ch.mission.map);
            println!("task:     {}", ch.summary());
            println!("score:    {}", ch.metric().key());
            for t in MedalTier::ALL {
                println!("{:<9} {}", format!("{}:", t.key()), ch.threshold_text(t));
            }
            Ok(())
        }
        "run" | "solve" => {
            let ch = get(args.get(3))?;
            let game_dir = game_dir_arg(args, 4);
            let player = if sub == "solve" {
                Player::Solution
            } else {
                flag("--human-ai").map(Player::Ai).unwrap_or(Player::Idle)
            };
            let (catalog, map) = load_data(&ch, &game_dir)?;
            let r = run(&ch, catalog, &map, &player, threads, MAX_CHALLENGE_TICKS, &mut |_| {})?;
            println!("challenge: {} ({})", ch.title(), ch.id());
            println!("result:    {:?} after {} ticks", r.world.result(), r.world.tick());
            println!("score:     {}", format_score(ch.metric(), r.score));
            println!("medal:     {}", medal_label(r.medal));
            println!("hash:      {:016x}", r.world.state_hash());
            // The replay and the progress are saved independently: neither is lost to a problem
            // with the other.
            let mut errors = Vec::new();
            if let Some(out) = flag("--record") {
                match r.replay.save(Path::new(&out)) {
                    Ok(()) => println!("replay:    {out}"),
                    Err(e) => errors.push(e),
                }
            }
            if sub == "run" {
                let path = progress_path(&profile);
                let saved = Progress::load_for_update(&path).and_then(|mut prog| {
                    prog.record(&ch, r.won, r.score);
                    prog.save(&path)
                });
                errors.extend(saved.err());
            }
            if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
        }
        "suite" => {
            let game_dir = game_dir_arg(args, 3);
            let dir = flag("--record-dir").map(PathBuf::from);
            println!(
                "{:<18} {:<12} {:<9} {:>6} {:<14} {:<7} {:<16}",
                "id", "category", "faction", "ticks", "score", "medal", "hash"
            );
            let lines = run_suite(&game_dir, threads, dir.as_deref(), &mut |l| println!("{l}"))?;
            let gold = lines.iter().filter(|l| l.won && l.medal == Some(MedalTier::Gold) && l.verified).count();
            println!("{gold} of {} solutions reach gold (verified replays)", lines.len());
            if gold == lines.len() { Ok(()) } else { Err(format!("{} solution(s) short of gold", lines.len() - gold)) }
        }
        // Authoring help: what is around a map position (mass, hydro, reclaim, start spots).
        "probe" => {
            let usage = "usage: farust challenge probe MAP X,Z RADIUS [GAME_DIR]";
            let map_id = args.get(3).ok_or(usage)?;
            let (x, z) = args
                .get(4)
                .and_then(|p| p.split_once(','))
                .and_then(|(a, b)| Some((a.parse::<i64>().ok()?, b.parse::<i64>().ok()?)))
                .ok_or(usage)?;
            let r: i64 = args.get(5).and_then(|r| r.parse().ok()).ok_or(usage)?;
            let map = MapContext::load(&game_dir_arg(args, 6), map_id)?;
            let c = (x * SCALE, z * SCALE);
            let near = |p: &(i64, i64)| crate::challenge_solutions::d2(*p, c) <= ((r * SCALE) as i128).pow(2);
            println!(
                "{} ({}), size {}x{}, water {}",
                map.map_id,
                map.map_name,
                map.size.0 / SCALE,
                map.size.1 / SCALE,
                map.has_water
            );
            for (n, p) in &map.starts {
                println!("start {n} {},{}", p.0 / SCALE, p.1 / SCALE);
            }
            let fmt = |v: &[(i64, i64)]| {
                v.iter().map(|p| format!("{},{}", p.0 / SCALE, p.1 / SCALE)).collect::<Vec<_>>().join(" ")
            };
            let mass: Vec<(i64, i64)> = map.mass_points.iter().copied().filter(near).collect();
            let hydro: Vec<(i64, i64)> = map.hydro_points.iter().copied().filter(near).collect();
            println!("mass ({}): {}", mass.len(), fmt(&mass));
            println!("hydro ({}): {}", hydro.len(), fmt(&hydro));
            let props: Vec<&crate::skirmish::MapProp> = map.props.iter().filter(|p| near(&p.pos)).collect();
            println!(
                "props: {} with {} mass / {} energy",
                props.len(),
                props.iter().map(|p| p.mass).sum::<i64>() / SCALE,
                props.iter().map(|p| p.energy).sum::<i64>() / SCALE
            );
            let (gx, gz) = map.grid.world_to_cell(c.0, c.1);
            println!(
                "land blocked at centre: {}, naval blocked: {}",
                map.grid.is_blocked(gx, gz),
                map.naval_grid.is_blocked(gx, gz)
            );
            Ok(())
        }
        "verify" => {
            let path = args.get(3).ok_or(USAGE)?;
            let rep = Replay::load(Path::new(path))?;
            if let Some(msg) = crate::legacy::refusal(Path::new(path), rep.header.rules) {
                return Err(msg);
            }
            let ch = of_replay(&rep).ok_or("this replay is not a challenge")?;
            let game_dir = game_dir_arg(args, 4);
            let (catalog, map) = load_data(&ch, &game_dir)?;
            let (ch, won, s, m) = verify_replay(&rep, catalog, &map)?;
            println!("challenge: {} ({})", ch.title(), ch.id());
            println!("verified:  won {won}, score {}, medal {}", format_score(ch.metric(), s), medal_label(m));
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

/// A scripted solution player: called once per tick before the step, returns the commands the
/// human army issues this tick (deterministic: a pure function of the world and its own state).
pub trait Solver {
    fn think(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command>;
}

/// The local profile name (`player_name` in `settings.ini`; "player" without one).
pub fn current_profile() -> String {
    crate::settings::settings_path()
        .map(|p| crate::settings::Settings::load_from(&p).0.player_name)
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "player".into())
}

#[cfg(test)]
#[path = "challenge_tests.rs"]
mod tests;
