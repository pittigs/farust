//! Phase 137: Nemesis as a menu difficulty.
//!
//! The menu's `Nemesis` level ([`crate::skirmish_ai::Difficulty::Nemesis`]) is set up here:
//!
//! - **Before the match** ([`menu_setups`], [`equip`]): with the player's opt-in consent and a
//!   stored model, each Nemesis army gets the model snapshot as its prediction prior and the
//!   bandit's plan (committed only on a model of [`COUNTER_GAMES`] games or more), exactly as
//!   `--nemesis PROFILE` does on the command line. Without consent or without a model it
//!   plays the **base portfolio**: the neutral plan chooser on the `hard` profile, with no
//!   model attached. The strength slider scales either one toward `normal`.
//! - **After the match** ([`learn_from_game`]): the bandit records the result of the plan it
//!   played, the model is rebuilt from the player's replays, and a [`LearnedReport`] says
//!   what Nemesis predicted, what the player did, and which weak spot it used.
//!
//! Nothing here runs inside the sim, and nothing leaves the machine: the model, the bandit
//! file and the consent marker live in `<data>/nemesis/`, and a shared (multiplayer / co-op)
//! lobby does not offer the level at all.

use std::path::{Path, PathBuf};

use super::bandit::{self, ArmStats, BanditState, Outcome};
use super::predict::Predictor;
use super::{
    ATTACK_TARGET_NONE, GameFacts, PRED_BINS, PlayerModel, assign_opening, consent_path_in, forget_in, load_model_in,
    pred_bin, save_model_in,
};
use crate::replay::{NemesisEntry, Replay};
use crate::skirmish::ArmyId;
use crate::skirmish_ai::{Difficulty, ScriptedAi};

/// Games a model needs before Nemesis commits to a counter-plan (the Phase 134 gate).
pub const COUNTER_GAMES: u32 = 3;
/// The menu rebuilds the model from at most this many of the newest replays, so the
/// background rebuild after a match stays short as the replay vault grows.
pub const REBUILD_REPLAY_CAP: usize = 30;

/// Whether `profile` has opted in to Nemesis learning.
pub fn has_consent(dir: &Path, profile: &str) -> bool {
    consent_path_in(dir, profile).is_file()
}

/// Turns learning on or off. Off removes only the consent marker: the stored model stays
/// until the player deletes it, but no match uses it and nothing is learned.
pub fn set_consent(dir: &Path, profile: &str, on: bool) -> Result<(), String> {
    let path = consent_path_in(dir, profile);
    if on {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        std::fs::write(&path, "opt-in\n").map_err(|e| format!("cannot write {}: {e}", path.display()))
    } else if path.is_file() {
        std::fs::remove_file(&path).map_err(|e| format!("cannot remove {}: {e}", path.display()))
    } else {
        Ok(())
    }
}

/// One army's Nemesis setup: the model snapshot, the bandit's plan (empty = no plan
/// committed, the model has fewer than [`COUNTER_GAMES`] games), the pick seed and context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    pub army: ArmyId,
    pub model: PlayerModel,
    pub plan: String,
    pub seed: u64,
    pub context: String,
}

/// The bandit's pick for each of `armies` against `model` (read-only: the bandit only
/// learns between matches). Deterministic in `world_seed`.
pub fn pick_setups(
    model: &PlayerModel,
    state: &BanditState,
    armies: &[ArmyId],
    world_seed: u64,
) -> Result<Vec<Setup>, String> {
    let context = bandit::context_key(model);
    let plans: Vec<String> = crate::skirmish_ai::strategy_names().iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    for &army in armies {
        let seed = state.pick_seed(&context, world_seed ^ (army as u64).wrapping_mul(0x9E37_79B9));
        // Phase 135: decayed posteriors plus an exploration floor (see `pick_robust`).
        let (plan, _) = state
            .pick_robust(&context, &plans, seed)
            .ok_or_else(|| "nemesis bandit has no plans to pick from".to_string())?;
        // No counter-plan commitment on thin evidence: an empty plan means the AI plays
        // its difficulty profile with the predictor attached.
        let plan = if model.games >= COUNTER_GAMES { plan } else { String::new() };
        out.push(Setup { army, model: model.clone(), plan, seed, context: context.clone() });
    }
    Ok(out)
}

/// Replay-header entries for `setups`.
pub fn entries(setups: &[Setup]) -> Vec<NemesisEntry> {
    setups
        .iter()
        .map(|s| NemesisEntry {
            army: s.army,
            plan: s.plan.clone(),
            seed: s.seed,
            context: s.context.clone(),
            model: s.model.to_bytes(),
        })
        .collect()
}

/// Setups for a menu match: empty unless `profile` has opted in and has a stored model.
/// A damaged model or bandit file also gives no setups (Nemesis then plays the base
/// portfolio) instead of blocking the match.
pub fn menu_setups(dir: &Path, profile: &str, armies: &[ArmyId], world_seed: u64) -> Vec<Setup> {
    if armies.is_empty() || !has_consent(dir, profile) {
        return Vec::new();
    }
    let Ok(Some(model)) = load_model_in(dir, profile) else { return Vec::new() };
    let state = bandit::load_bandit_in(dir, profile).unwrap_or_else(|_| BanditState::new(profile));
    pick_setups(&model, &state, armies, world_seed).unwrap_or_default()
}

/// The AI for a Nemesis army: with `setup` the learned Nemesis, without it the base
/// portfolio. `strength` is the slider in percent (100 = full).
pub fn equip(army: ArmyId, setup: Option<&Setup>, strength: u8) -> ScriptedAi {
    let base = || ScriptedAi::with_difficulty(army, Difficulty::Nemesis);
    let portfolio = || base().with_plan("auto").unwrap_or_else(|_| base());
    let ai = match setup {
        Some(s) => base()
            .with_nemesis(s.model.clone(), (!s.plan.is_empty()).then(|| s.plan.clone()), s.seed)
            .unwrap_or_else(|_| portfolio()),
        None => portfolio(),
    };
    ai.with_strength(i64::from(strength.min(100)) * 10)
}

// ---------------------------------------------------------------------------
// After the match
// ---------------------------------------------------------------------------

/// What a prediction row is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Opening,
    T2Time,
    AttackTime,
    AttackTarget,
}

/// A predicted or observed value of a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowValue {
    /// Role tokens of an opening.
    Opening(Vec<String>),
    /// A [`super::PRED_BIN_EDGES`] bin (the last bin is "never").
    TimeBin(usize),
    /// An `ATTACK_TARGET_*` class.
    Target(u8),
}

/// One prediction against what the player did in this game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedRow {
    pub kind: RowKind,
    pub predicted: RowValue,
    pub actual: RowValue,
    /// `None` when the game gave nothing to compare (e.g. the player never attacked).
    pub hit: Option<bool>,
    /// Where in the replay it happened.
    pub tick: Option<u64>,
}

/// The weak spot Nemesis played against (from the model the match started with).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeakSpot {
    /// Extractors lost with no defence nearby: Nemesis raids at half the usual delay.
    UndefendedExtractors { lost: u32, games: u32 },
    /// Many extractors lost overall: same early raids.
    ExtractorLosses { lost: u32, games: u32 },
}

/// "What Nemesis learned about you" for one finished game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearnedReport {
    pub profile: String,
    /// Games in the model the match started with (0 = base portfolio, nothing known).
    pub games_before: u32,
    pub games_after: u32,
    /// The plan Nemesis committed to (`None` = no counter-plan yet).
    pub plan: Option<String>,
    /// That plan's record against this player in its context, after this game.
    pub plan_record: Option<ArmStats>,
    /// The result from Nemesis's side (`None` = the match was left unfinished).
    pub outcome: Option<Outcome>,
    pub rows: Vec<LearnedRow>,
    pub weak_spot: Option<WeakSpot>,
    /// This game: extractors the player lost with no defence nearby, and the start of the
    /// 15 s window in which they lost the most.
    pub undefended_lost_now: u32,
    pub worst_window: Option<(u64, i64)>,
    /// Whether learning was on (off: the report only describes the game, nothing was stored).
    pub learning: bool,
}

impl LearnedReport {
    pub fn hits(&self) -> (usize, usize) {
        let scored: Vec<bool> = self.rows.iter().filter_map(|r| r.hit).collect();
        (scored.iter().filter(|h| **h).count(), scored.len())
    }

    /// Games still missing before Nemesis commits to counter-plans.
    pub fn games_until_counters(&self) -> u32 {
        COUNTER_GAMES.saturating_sub(self.games_after)
    }
}

fn argmax(probs: &[i64]) -> usize {
    let mut best = 0;
    for (i, p) in probs.iter().enumerate() {
        if *p > probs[best] {
            best = i;
        }
    }
    best
}

/// The weak spot a model of `m` makes Nemesis play against (mirrors the AI's raid rule).
pub fn weak_spot(m: &PlayerModel) -> Option<WeakSpot> {
    if m.games < COUNTER_GAMES {
        None
    } else if m.undefended_extractor_lost > 0 {
        Some(WeakSpot::UndefendedExtractors { lost: m.undefended_extractor_lost, games: m.games })
    } else if m.extractor_lost_count >= 4 {
        Some(WeakSpot::ExtractorLosses { lost: m.extractor_lost_count, games: m.games })
    } else {
        None
    }
}

/// Prediction rows: the pre-match prediction of `prior` against the game's `facts`.
pub fn prediction_rows(prior: &PlayerModel, facts: &GameFacts) -> Vec<LearnedRow> {
    if prior.games == 0 {
        return Vec::new();
    }
    let predictor = Predictor::new(prior.clone());
    let pred = predictor.predict(0);
    let mut rows = Vec::new();
    if let Some(best) = predictor.best_cluster()
        && let Some(cluster) = prior.clusters.get(best)
    {
        rows.push(LearnedRow {
            kind: RowKind::Opening,
            predicted: RowValue::Opening(cluster.medoid.clone()),
            actual: RowValue::Opening(facts.opening.clone()),
            hit: (!facts.opening.is_empty()).then(|| assign_opening(&facts.opening, &prior.clusters) == Some(best)),
            tick: None,
        });
    }
    let never = PRED_BINS - 1;
    let t2 = (argmax(&pred.t2), pred_bin(facts.first_t2_tick));
    rows.push(LearnedRow {
        kind: RowKind::T2Time,
        predicted: RowValue::TimeBin(t2.0),
        actual: RowValue::TimeBin(t2.1),
        // "Never" in a short game is no evidence either way.
        hit: (t2.1 != never || t2.0 == never).then_some(t2.0 == t2.1),
        tick: facts.first_t2_tick,
    });
    let at = (argmax(&pred.attack_time), pred_bin(facts.first_attack_tick));
    rows.push(LearnedRow {
        kind: RowKind::AttackTime,
        predicted: RowValue::TimeBin(at.0),
        actual: RowValue::TimeBin(at.1),
        hit: (at.1 != never || at.0 == never).then_some(at.0 == at.1),
        tick: facts.first_attack_tick,
    });
    rows.push(LearnedRow {
        kind: RowKind::AttackTarget,
        predicted: RowValue::Target(pred.attack_target_class),
        actual: RowValue::Target(facts.first_attack_target),
        hit: (facts.first_attack_target != ATTACK_TARGET_NONE)
            .then_some(pred.attack_target_class == facts.first_attack_target),
        tick: facts.first_attack_cmd_tick.or(facts.first_attack_tick),
    });
    rows
}

/// The between-match step after a game against Nemesis: records the bandit result of the
/// plan each Nemesis army played, rebuilds the model from this game's `facts` plus the
/// facts of the player's `other` replays, and reports what Nemesis had predicted.
///
/// `outcome` is the result from Nemesis's side (`None` = unfinished: the bandit records
/// nothing, the model still learns). Without consent nothing is read or written and the
/// report only says so.
pub fn learn_from_game(
    dir: &Path,
    profile: &str,
    rep: &Replay,
    outcome: Option<Outcome>,
    facts: &GameFacts,
    other: &[GameFacts],
) -> Result<LearnedReport, String> {
    let entry = rep.header.nemesis.first();
    let prior = entry.and_then(|e| PlayerModel::from_bytes(&e.model).ok());
    let plan = entry.map(|e| e.plan.clone()).filter(|p| !p.is_empty());
    let mut report = LearnedReport {
        profile: profile.to_string(),
        games_before: prior.as_ref().map_or(0, |m| m.games),
        games_after: prior.as_ref().map_or(0, |m| m.games),
        plan,
        plan_record: None,
        outcome,
        rows: prior.as_ref().map(|m| prediction_rows(m, facts)).unwrap_or_default(),
        weak_spot: prior.as_ref().and_then(weak_spot),
        undefended_lost_now: facts.undefended_extractor_lost,
        worst_window: (facts.worst_window_mass > 0).then_some((facts.worst_window_tick, facts.worst_window_mass)),
        learning: has_consent(dir, profile),
    };
    if !report.learning {
        return Ok(report);
    }
    // Bandit: one result per Nemesis army that committed to a plan.
    if let Some(outcome) = outcome {
        let mut state = bandit::load_bandit_in(dir, profile)?;
        let mut changed = false;
        for e in rep.header.nemesis.iter().filter(|e| !e.plan.is_empty()) {
            state.record(&e.context, &e.plan, outcome);
            changed = true;
        }
        if changed {
            bandit::save_bandit_in(dir, &state)?;
        }
        if let (Some(e), Some(p)) = (entry, &report.plan) {
            report.plan_record = Some(state.stats(&e.context, p));
        }
    }
    // Model: the other replays (oldest first, as `recent_replays` lists them) and this
    // game last, one fact set per replay digest. Phase 135: the robust guard picks the
    // window (decay, style change) and flattens predictions the player keeps baiting.
    let mut all: Vec<GameFacts> = Vec::new();
    for f in other {
        if f.digest != facts.digest && !all.iter().any(|a| a.digest == f.digest) {
            all.push(f.clone());
        }
    }
    all.push(facts.clone());
    let model = super::robust::robust_model(profile, &all).model;
    save_model_in(dir, &model)?;
    report.games_after = model.games;
    Ok(report)
}

/// The newest [`REBUILD_REPLAY_CAP`] replay files in `replays_dir`, oldest first (by
/// modification time, ties by name, so the list is deterministic for a given directory
/// state). Phase 135: the order matters — the robust guard decays old games and looks
/// for style changes in it.
pub fn recent_replays(replays_dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(replays_dir) else { return Vec::new() };
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("farust-replay")))
        .map(|p| (p.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH), p))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    found.truncate(REBUILD_REPLAY_CAP);
    found.reverse();
    found.into_iter().map(|f| f.1).collect()
}

// ---------------------------------------------------------------------------
// Privacy controls: view / export / delete
// ---------------------------------------------------------------------------

/// What is stored about `profile`, for the privacy panel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stored {
    pub consent: bool,
    pub model: Option<PlayerModel>,
    /// Bandit games recorded over all contexts.
    pub bandit_games: u32,
}

pub fn stored(dir: &Path, profile: &str) -> Stored {
    let state = bandit::load_bandit_in(dir, profile).unwrap_or_default();
    Stored {
        consent: has_consent(dir, profile),
        model: load_model_in(dir, profile).ok().flatten(),
        bandit_games: state.arms.values().flat_map(|m| m.values()).map(ArmStats::games).sum(),
    }
}

/// The stored data as readable text (the model, then the bandit record): what VIEW shows
/// and EXPORT writes.
pub fn stored_text(dir: &Path, profile: &str) -> Option<String> {
    let model = load_model_in(dir, profile).ok().flatten()?;
    let mut text = model.format_text();
    if let Ok(state) = bandit::load_bandit_in(dir, profile) {
        text.push_str(&state.format_text());
    }
    if let Ok(Some(m)) = super::micro::load_micro_in(dir, profile) {
        text.push_str(&m.format_text()); // Phase 136
    }
    Some(text)
}

/// Writes [`stored_text`] to `<out_dir>/nemesis-<profile>.txt` and returns the path.
pub fn export(dir: &Path, profile: &str, out_dir: &Path) -> Result<PathBuf, String> {
    let text = stored_text(dir, profile).ok_or_else(|| format!("nothing stored for {profile}"))?;
    std::fs::create_dir_all(out_dir).map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
    let path = out_dir.join(format!("nemesis-{}.txt", profile.to_ascii_lowercase()));
    std::fs::write(&path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// Deletes everything stored about `profile` (model, bandit record, consent). Nemesis is
/// back on the base portfolio from the next match. Returns whether anything existed.
pub fn delete(dir: &Path, profile: &str) -> bool {
    forget_in(dir, profile)
}

// ---------------------------------------------------------------------------
// Menu preferences: <data>/nemesis/prefs.txt
// ---------------------------------------------------------------------------

/// The Nemesis menu preferences. They live next to the model (not in `settings.ini`), so
/// everything Nemesis keeps on disk is in one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prefs {
    /// Strength slider in percent: 100 plays the full plan, 0 plays it at `normal` level.
    pub strength: u8,
    /// The profile whose model Nemesis uses (empty = the player name).
    pub profile: String,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { strength: 100, profile: String::new() }
    }
}

impl Prefs {
    pub fn load(dir: &Path) -> Self {
        let mut p = Self::default();
        let Ok(text) = std::fs::read_to_string(dir.join("prefs.txt")) else { return p };
        for line in text.lines() {
            match line.split_once('=') {
                Some(("strength", v)) => p.strength = v.trim().parse::<u8>().map_or(p.strength, |s| s.min(100)),
                Some(("profile", v)) if v.trim().is_empty() || crate::rendezvous::valid_name(v.trim()) => {
                    p.profile = v.trim().to_string()
                }
                _ => {}
            }
        }
        p
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let path = dir.join("prefs.txt");
        std::fs::write(&path, format!("strength={}\nprofile={}\n", self.strength.min(100), self.profile))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    /// The profile in effect for a player called `player_name`.
    pub fn profile_for(&self, player_name: &str) -> String {
        if self.profile.is_empty() { profile_key(player_name) } else { self.profile.clone() }
    }
}

/// A player name as a Nemesis profile name: characters a profile cannot hold become `_`.
pub fn profile_key(player_name: &str) -> String {
    let key: String = player_name
        .trim()
        .chars()
        .take(24)
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' })
        .collect();
    if key.is_empty() { "Commander".to_string() } else { key }
}

/// Profiles with a stored model (file stems, sorted), for the profile picker.
pub fn stored_profiles(dir: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<String> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "txt"))
        .filter_map(|p| p.file_stem().and_then(|s| s.to_str()).map(str::to_string))
        .filter(|s| s != "prefs" && !s.ends_with(".bandit") && crate::rendezvous::valid_name(s))
        .collect();
    out.sort();
    out
}
