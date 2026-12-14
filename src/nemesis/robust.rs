//! Phase 135: robustness of the Nemesis learner against adaptive humans.
//!
//! Phases 132–134 learn a player model from every replay and trust it fully. A human who
//! adapts can use that: change style once Nemesis has learned the old one, or show the
//! opening Nemesis expects and then attack somewhere else. This module is the
//! between-match guard around the model, applied before a match starts (nothing here
//! runs inside the sim, and the in-match AI is unchanged — it simply receives a model it
//! can trust):
//!
//! - **Decay of old data.** The model is built from the newest [`WINDOW_GAMES`] games only
//!   (the menu already keeps the newest 30 replays; the window is the learner's own).
//! - **Style-change detection.** When the newest [`CHANGE_RUN`] games are all off-style
//!   against the games before them (new opening, a different attack target than the
//!   player's clear habit, or a first attack two or more time bins away from the usual
//!   one), the window restarts at the change: the old style is forgotten at once instead
//!   of being averaged away over many games.
//! - **Prediction trust.** The guard replays its own past decisions over the newest
//!   [`TRUST_HORIZON`] games: for each game, the prediction the windowed model of the
//!   games before it made (after scouting that game's opening) is scored against what the
//!   player did — attack target class and attack timing (± one bin) — but only in the
//!   matches where that prediction was actually acted on (not flattened, and for the
//!   target confident enough to move counters). Laplace-smoothed hit rates over the newest
//!   [`TRUST_LOOKBACK`] acted predictions are the trust. Scoring only acted matches matters
//!   against a baiter: one who plays honestly whenever the counters are off would
//!   otherwise earn the trust back with those honest games.
//! - **Mixed strategy.** Trust below [`TRUST_FULL`] makes keeping the prediction a coin
//!   flip per match (probability rising from [`KEEP_FLOOR`] at [`TRUST_NONE`] to 1 at
//!   [`TRUST_FULL`], drawn from the newest game's digest, so it is deterministic): either
//!   the counters from the prediction stay on, or the prediction is flattened — the target
//!   and timing histograms are cleared, so no target is ever predicted at the 400 permille
//!   the AI's pre-positioned counters need. A baiting player cannot know which one comes,
//!   and the floor keeps re-testing a player who has stopped baiting.
//! - The bandit side (decayed posteriors and an exploration floor) is in
//!   [`super::bandit::BanditState::pick_robust`].
//!
//! Everything is integer, ordered and seeded: the same chronological facts give a
//! bit-identical model, and the model snapshot (tempered or not) goes into the replay
//! header like before, so every game still replays from the header alone.

use super::predict::{Predictor, ScoutObservation};
use super::{
    ATTACK_TARGET_BASE, ATTACK_TARGET_FIELD, ATTACK_TARGET_NONE, GameFacts, OPENING_LEN, PRED_BINS, PlayerModel,
    build_model, opening_distance, pred_bin,
};

/// The model is built from at most this many of the newest games.
pub const WINDOW_GAMES: usize = 15;
/// This many off-style games in a row mean the player changed style.
pub const CHANGE_RUN: usize = 3;
/// Older games a style change needs to be measured against.
pub const CHANGE_REFERENCE_MIN: usize = 3;
/// Opening distance (role tokens, Levenshtein) from every earlier opening that counts as new.
pub const NEW_OPENING_DISTANCE: u32 = 2;
/// An attack target is the player's habit at this share (permille) of the earlier games.
pub const HABIT_PERMILLE: i64 = 600;
/// Prediction trust is the hit rate of this many of the newest acted predictions.
pub const TRUST_LOOKBACK: usize = 6;
/// The guard replays its own decisions over at most this many of the newest games.
pub const TRUST_HORIZON: usize = 30;
/// Even without trust, this share (permille) of matches keeps the prediction.
pub const KEEP_FLOOR: i64 = 100;
/// A prediction needs this many earlier games before it is scored (the counter gate).
pub const TRUST_MIN_PRIOR: usize = 3;
/// At or above this trust (permille) the prediction is always kept (one miss in six
/// confident predictions keeps it).
pub const TRUST_FULL: i64 = 750;
/// At or below this trust the prediction is always flattened (a confident target
/// prediction that is right only half the time sends the counters the wrong way as often
/// as the right one).
pub const TRUST_NONE: i64 = 500;
/// The AI's pre-positioned counters need a predicted target at this permille (Phase 134).
pub const COUNTER_CONFIDENCE: i64 = 400;

/// Hit-rate trust in one kind of prediction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trust {
    pub hits: u32,
    pub scored: u32,
}

impl Trust {
    /// Laplace-smoothed hit rate in permille; fewer than two scored predictions are no
    /// evidence of baiting and count as full trust.
    pub fn permille(&self) -> i64 {
        if self.scored < 2 {
            // Too little evidence to accuse the player of baiting.
            return 1000;
        }
        (self.hits as i64 + 1) * 1000 / (self.scored as i64 + 2)
    }

    /// Chance (permille) that a match keeps this prediction.
    pub fn keep_permille(&self) -> i64 {
        ((self.permille() - TRUST_NONE) * 1000 / (TRUST_FULL - TRUST_NONE)).clamp(KEEP_FLOOR, 1000)
    }

    fn from_results(results: impl Iterator<Item = bool>) -> Self {
        let mut t = Trust { hits: 0, scored: 0 };
        for hit in results.take(TRUST_LOOKBACK) {
            t.scored += 1;
            t.hits += u32::from(hit);
        }
        t
    }
}

/// The guarded model and what the guard decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RobustModel {
    /// The model a match uses (already flattened where the coin said so).
    pub model: PlayerModel,
    /// Index (in the chronological input) of the first game in the model.
    pub window_start: usize,
    /// Index of the first game of the newest style, if a style change was detected.
    pub style_change_at: Option<usize>,
    pub target_trust: Trust,
    pub timing_trust: Trust,
    /// Whether the target / timing prediction was flattened for the next match.
    pub target_flattened: bool,
    pub timing_flattened: bool,
}

fn splitmix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

fn opening_of(f: &GameFacts) -> &[String] {
    &f.opening[..f.opening.len().min(OPENING_LEN)]
}

/// Whether `f` is off the style of the `reference` games: an opening at least
/// [`NEW_OPENING_DISTANCE`] from every reference opening, an attack on a different target
/// than a clear habit, or a first attack two or more bins from the reference median.
pub fn off_style(f: &GameFacts, reference: &[&GameFacts]) -> bool {
    if reference.is_empty() {
        return false;
    }
    let new_opening = !f.opening.is_empty()
        && reference.iter().all(|r| opening_distance(opening_of(f), opening_of(r)) >= NEW_OPENING_DISTANCE);
    let mut counts = [0i64; 3];
    for r in reference {
        if (ATTACK_TARGET_BASE..=ATTACK_TARGET_FIELD).contains(&r.first_attack_target) {
            counts[(r.first_attack_target - 1) as usize] += 1;
        }
    }
    let total: i64 = counts.iter().sum();
    let (habit, habit_n) = counts
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(&a.0)))
        .map_or((0, 0), |(i, n)| (i, *n));
    let new_target = total > 0
        && habit_n * 1000 >= total * HABIT_PERMILLE
        && f.first_attack_target != ATTACK_TARGET_NONE
        && (f.first_attack_target - 1) as usize != habit;
    let mut bins: Vec<usize> =
        reference.iter().filter(|r| r.first_attack_tick.is_some()).map(|r| pred_bin(r.first_attack_tick)).collect();
    bins.sort_unstable();
    let new_timing = !bins.is_empty()
        && f.first_attack_tick.is_some()
        && pred_bin(f.first_attack_tick).abs_diff(bins[(bins.len() - 1) / 2]) >= 2;
    new_opening || new_target || new_timing
}

/// The window of `facts` (chronological, oldest first) the model is built from:
/// (start index, style change index if one was detected).
pub fn select_window(facts: &[GameFacts]) -> (usize, Option<usize>) {
    let n = facts.len();
    let start = n.saturating_sub(WINDOW_GAMES);
    if n >= start + CHANGE_REFERENCE_MIN + CHANGE_RUN {
        let split = n - CHANGE_RUN;
        let reference: Vec<&GameFacts> = facts[start..split].iter().collect();
        if facts[split..].iter().all(|f| off_style(f, &reference)) {
            return (split, Some(split));
        }
    }
    (start, None)
}

/// The prediction a match against game `f` would have started from with `model`, after
/// scouting `f`'s opening: (target class, its permille, the attack-time argmax bin).
fn predicted_for(model: &PlayerModel, f: &GameFacts) -> (u8, i64, usize) {
    let mut p = Predictor::new(model.clone());
    p.observe(&ScoutObservation {
        tick: 600,
        opening: opening_of(f).to_vec(),
        seen_t2: false,
        seen_t3: false,
        comp_counts: [0; 4],
    });
    let pred = p.predict(0);
    let mut best = 0usize;
    for (b, v) in pred.attack_time.iter().enumerate() {
        if *v > pred.attack_time[best] {
            best = b;
        }
    }
    (pred.attack_target_class, pred.attack_target_permille, best)
}

/// The per-match coin (permille) for the match after `facts`: drawn from the newest
/// game's digest.
fn coin_after(facts: &[GameFacts]) -> i64 {
    facts.last().map_or(0, |f| (splitmix(fnv(&f.digest) ^ 0x0135_0135) % 1000) as i64)
}

/// The guard's decision for the match after `facts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub target_trust: Trust,
    pub timing_trust: Trust,
    pub target_flattened: bool,
    pub timing_flattened: bool,
}

/// Replays the guard's decisions over the newest [`TRUST_HORIZON`] games (oldest first)
/// and returns the decision for the next match: trust from the acted predictions only,
/// then the per-match coin.
pub fn decide(profile: &str, facts: &[GameFacts]) -> Decision {
    let n = facts.len();
    // Per game: Some(hit) when the target / timing prediction was acted on.
    let mut target_results: Vec<bool> = Vec::new();
    let mut timing_results: Vec<bool> = Vec::new();
    let mut i = n.saturating_sub(TRUST_HORIZON);
    loop {
        let target_trust = Trust::from_results(target_results.iter().rev().copied());
        let timing_trust = Trust::from_results(timing_results.iter().rev().copied());
        let coin = coin_after(&facts[..i]);
        let target_flattened = coin >= target_trust.keep_permille();
        let timing_flattened = coin >= timing_trust.keep_permille();
        if i == n {
            return Decision { target_trust, timing_trust, target_flattened, timing_flattened };
        }
        let prior = &facts[..i];
        let (ws, _) = select_window(prior);
        if prior.len() - ws >= TRUST_MIN_PRIOR {
            let model = build_model(profile, &prior[ws..]);
            let f = &facts[i];
            let (class, permille, time_bin) = predicted_for(&model, f);
            // Only a kept, confident target prediction moved counters.
            if !target_flattened && permille >= COUNTER_CONFIDENCE && f.first_attack_target != ATTACK_TARGET_NONE {
                target_results.push(class == f.first_attack_target);
            }
            if !timing_flattened && f.first_attack_tick.is_some() {
                timing_results.push(time_bin.abs_diff(pred_bin(f.first_attack_tick)) <= 1);
            }
        }
        i += 1;
    }
}

/// Flattens the target prediction of `m` (global and per opening cluster): the counts
/// are cleared, so the predictor's Laplace smoothing gives every class 333 permille —
/// below the [`COUNTER_CONFIDENCE`] the counters need, whatever the game count. (Spreading
/// the counts evenly is not enough: 3/2/2 of seven games still smooths to 400.)
pub fn flatten_targets(m: &mut PlayerModel) {
    m.attack_target_counts = [0; 3];
    for s in &mut m.cluster_stats {
        s.attack_target_counts = [0; 3];
    }
}

/// Flattens the attack-timing prediction of `m` (global and per opening cluster), the
/// same way: every bin smooths to 100 permille, so no attack window is predicted.
pub fn flatten_timing(m: &mut PlayerModel) {
    m.attack_time_hist = [0; PRED_BINS];
    for s in &mut m.cluster_stats {
        s.attack_time_hist = [0; PRED_BINS];
    }
}

/// The guarded model for the next match from `facts` in chronological order (oldest
/// first). Deterministic: the per-match coin is drawn from the newest game's digest.
pub fn robust_model(profile: &str, facts: &[GameFacts]) -> RobustModel {
    let (window_start, style_change_at) = select_window(facts);
    let mut model = build_model(profile, &facts[window_start..]);
    let Decision { target_trust, timing_trust, target_flattened, timing_flattened } = decide(profile, facts);
    if target_flattened {
        flatten_targets(&mut model);
    }
    if timing_flattened {
        flatten_timing(&mut model);
    }
    RobustModel { model, window_start, style_change_at, target_trust, timing_trust, target_flattened, timing_flattened }
}

#[cfg(test)]
#[path = "robust_tests.rs"]
pub(crate) mod tests;
