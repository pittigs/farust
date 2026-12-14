//! Phase 133: in-match prediction for the Nemesis AI.
//!
//! A [`Predictor`] starts from the between-match [`PlayerModel`] snapshot
//! (its prior) and is updated in-match only from fog-honest scouting
//! observations ([`ScoutObservation`]: what the AI army's own vision/radar
//! actually saw, in first-seen order). It predicts the opponent's next tech
//! timings (T2/T3), first/next attack time and target, and the composition
//! of the next 2-minute bucket. All maths is integer permille: no floats,
//! no `HashMap` iteration, so two predictors fed the same observations stay
//! bit-identical on every lockstep peer.
//!
//! The predictor never reads hidden sim state. Callers build observations
//! from their intel layer (in `skirmish_ai`, from `VIS_SIGHT` contacts).

use super::{BUCKET_TICKS, PRED_BIN_EDGES, PRED_BINS, PlayerModel};

/// One permille unit set (100 %).
pub const PERMILLE: i64 = 1000;
/// Floor probability (permille) used when scoring a prediction, so a
/// smoothed-zero outcome never scores as infinitely bad.
pub const LOGLOSS_FLOOR_PERMILLE: i64 = 5;

/// A fog-honest snapshot of what the AI has scouted of one opponent so far.
/// Built only from seen units; positions are not needed by the predictor
/// itself (the AI maps the predicted target class back to the map).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScoutObservation {
    pub tick: u64,
    /// Role tokens of enemy structures in the order they were first seen.
    pub opening: Vec<String>,
    /// A scouted enemy unit/structure of tier >= 2 / >= 3 exists.
    pub seen_t2: bool,
    pub seen_t3: bool,
    /// Seen mobile/defence counts by class [land, air, naval, defence].
    pub comp_counts: [i64; 4],
}

/// One prediction snapshot at a tick. All distributions are permille and
/// sum to ~1000 (exactly 1000 after normalisation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prediction {
    pub tick: u64,
    /// Posterior weight (permille) per opening cluster of the prior model.
    pub cluster_weights: Vec<i64>,
    /// When T2 lands, over [`super::PRED_BINS`] (last bin = never).
    pub t2: [i64; PRED_BINS],
    pub t3: [i64; PRED_BINS],
    /// When the (first/next) attack lands, over [`super::PRED_BINS`].
    pub attack_time: [i64; PRED_BINS],
    /// Attack target over [base, expansion, field].
    pub attack_target: [i64; 3],
    /// Predicted composition [land, air, naval, defence] of the next bucket.
    pub next_comp: [i64; 4],
    /// `next_comp` minus the current bucket's composition (permille).
    pub comp_shift: [i64; 4],
    /// Median predicted T2 tick (`None` = predicted never / past half mass).
    pub t2_median_tick: Option<u64>,
    pub t3_median_tick: Option<u64>,
    pub attack_median_tick: Option<u64>,
    /// Most likely attack target class (an `ATTACK_TARGET_*` value).
    pub attack_target_class: u8,
    pub attack_target_permille: i64,
    /// Permille of predicted attacks landing within the next 600 ticks,
    /// raised near the predicted T2 window: the scouting urgency signal.
    pub scout_urgency: i64,
    /// Phase 138: the new-faction mechanics the player is predicted to use this match
    /// (`faction::AiReact` bits from the model: used in at least half of its games).
    pub mechanics: u8,
}

fn normalize(weights: &mut [i64]) {
    if weights.is_empty() {
        return;
    }
    let floor = if weights.len() > 1 { 10 } else { 0 };
    let sum: i64 = weights.iter().sum();
    if sum <= 0 {
        let each = PERMILLE / weights.len() as i64;
        weights.fill(each);
    } else {
        for w in weights.iter_mut() {
            *w = (*w * PERMILLE / sum).max(floor);
        }
    }
    // Fix rounding on the largest weight (first on ties) so the sum is 1000.
    let sum: i64 = weights.iter().sum();
    let mut diff = PERMILLE - sum;
    if diff != 0 {
        let mut best = 0usize;
        for i in 1..weights.len() {
            if weights[i] > weights[best] {
                best = i;
            }
        }
        weights[best] += diff;
        diff = PERMILLE - weights.iter().sum::<i64>();
        if diff != 0 {
            weights[best] += diff;
        }
    }
}

/// Smoothed permille histogram of one count histogram (Laplace +1 per bin).
fn smoothed_permille(counts: &[u32], games: u32, bins: usize) -> Vec<i64> {
    let denom = games as i64 + bins as i64;
    let mut out: Vec<i64> = counts.iter().take(bins).map(|c| (*c as i64 + 1) * PERMILLE / denom.max(1)).collect();
    while out.len() < bins {
        out.push(PERMILLE / denom.max(1));
    }
    let mut v = out;
    normalize(&mut v);
    v
}

fn bin_rep_tick(bin: usize) -> Option<u64> {
    if bin >= PRED_BINS - 1 {
        return None;
    }
    let lo = if bin == 0 { 0 } else { PRED_BIN_EDGES[bin - 1] };
    let hi = PRED_BIN_EDGES.get(bin).copied().unwrap_or(PRED_BIN_EDGES[PRED_BIN_EDGES.len() - 1] + 1800);
    Some((lo + hi) / 2)
}

fn median_tick(probs: &[i64; PRED_BINS]) -> Option<u64> {
    let mut cum = 0i64;
    for (b, p) in probs.iter().enumerate() {
        cum += p;
        if cum >= 500 {
            return bin_rep_tick(b);
        }
    }
    None
}

/// In-match predictor for one opponent, fed by a player-model prior.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Predictor {
    model: PlayerModel,
    weights: Vec<i64>,
    seen_opening: Vec<String>,
    seen_t2: bool,
    seen_t3: bool,
    comp_counts: [i64; 4],
}

impl Predictor {
    /// Prior-only predictor from a model snapshot (part of the match setup).
    pub fn new(model: PlayerModel) -> Self {
        let mut weights: Vec<i64> = model.clusters.iter().map(|c| c.games as i64).collect();
        normalize(&mut weights);
        Self { model, weights, seen_opening: Vec::new(), seen_t2: false, seen_t3: false, comp_counts: [0; 4] }
    }

    pub fn model(&self) -> &PlayerModel {
        &self.model
    }

    /// Posterior opening-cluster weights (permille, model cluster order).
    #[allow(dead_code)]
    pub fn cluster_weights(&self) -> &[i64] {
        &self.weights
    }

    /// Most likely opening cluster index under the current posterior.
    #[allow(dead_code)]
    pub fn best_cluster(&self) -> Option<usize> {
        self.weights.iter().enumerate().max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(&a.0))).map(|(i, _)| i)
    }

    /// Bayesian update from one fog-honest observation. Only *new* evidence
    /// (newly seen opening steps, the first sighting of T2/T3) moves the
    /// posterior, so re-observing the same snapshot every think is a no-op.
    pub fn observe(&mut self, obs: &ScoutObservation) {
        // New opening steps: tokens matching a cluster's medoid at the same
        // position are 4x as likely under that cluster as a mismatch.
        if obs.opening.len() > self.seen_opening.len() && !self.model.clusters.is_empty() {
            for i in self.seen_opening.len()..obs.opening.len() {
                let token = &obs.opening[i];
                for (ci, cluster) in self.model.clusters.iter().enumerate() {
                    let factor = match cluster.medoid.get(i) {
                        Some(m) if m == token => 4,
                        Some(_) => 1,
                        None => 2,
                    };
                    self.weights[ci] *= factor;
                }
                normalize(&mut self.weights);
            }
        }
        if obs.opening.len() > self.seen_opening.len() {
            self.seen_opening = obs.opening.clone();
        }
        if obs.seen_t2 && !self.seen_t2 {
            self.seen_t2 = true;
            self.apply_tech_evidence(obs.tick, true);
        }
        if obs.seen_t3 && !self.seen_t3 {
            self.seen_t3 = true;
            self.apply_tech_evidence(obs.tick, false);
        }
        self.comp_counts = obs.comp_counts;
    }

    fn apply_tech_evidence(&mut self, tick: u64, is_t2: bool) {
        if self.model.clusters.is_empty() {
            return;
        }
        let bin = super::pred_bin(Some(tick));
        for (ci, stats) in self.model.cluster_stats.iter().enumerate() {
            if ci >= self.weights.len() {
                break;
            }
            let hist = if is_t2 { &stats.t2_hist } else { &stats.t3_hist };
            let games = stats.games.max(1) as i64;
            let cum: i64 = hist.iter().take(bin + 1).map(|c| *c as i64).sum::<i64>() * PERMILLE / games;
            // Clusters that usually tech by now are up-weighted 1.2x..2.2x.
            self.weights[ci] *= 200 + cum;
        }
        normalize(&mut self.weights);
    }

    fn mix_hist(
        &self,
        pick: impl Fn(&PlayerModel, usize) -> ([u32; PRED_BINS], u32),
        global: &[u32; PRED_BINS],
    ) -> [i64; PRED_BINS] {
        let global_p = smoothed_permille(global, self.model.games, PRED_BINS);
        if self.model.clusters.is_empty() || self.weights.is_empty() {
            let mut out = [0i64; PRED_BINS];
            out.copy_from_slice(&global_p);
            return out;
        }
        let mut mixed = [0i64; PRED_BINS];
        for ci in 0..self.model.clusters.len() {
            let (counts, games) = pick(&self.model, ci);
            let p = smoothed_permille(&counts, games, PRED_BINS);
            for b in 0..PRED_BINS {
                mixed[b] += self.weights[ci] * p[b] / PERMILLE;
            }
        }
        // Shrink 10 % toward the global (population-of-this-player) shape.
        for b in 0..PRED_BINS {
            mixed[b] = (mixed[b] * 900 + global_p[b] * 100) / PERMILLE;
        }
        normalize(&mut mixed);
        mixed
    }

    /// The prediction at `tick`, from the prior plus everything scouted.
    pub fn predict(&self, tick: u64) -> Prediction {
        let t2 = self.mix_hist(
            |m, ci| m.cluster_stats.get(ci).map_or(([0; PRED_BINS], 0), |s| (s.t2_hist, s.games)),
            &self.model.t2_hist,
        );
        let t3 = self.mix_hist(
            |m, ci| m.cluster_stats.get(ci).map_or(([0; PRED_BINS], 0), |s| (s.t3_hist, s.games)),
            &self.model.t3_hist,
        );
        let attack_time = self.mix_hist(
            |m, ci| m.cluster_stats.get(ci).map_or(([0; PRED_BINS], 0), |s| (s.attack_time_hist, s.games)),
            &self.model.attack_time_hist,
        );
        // Attack target: cluster mixture shrunk toward the global counts.
        let global_t = smoothed_permille(&self.model.attack_target_counts, self.model.games, 3);
        let mut attack_target = [0i64; 3];
        if self.model.clusters.is_empty() || self.weights.is_empty() {
            attack_target.copy_from_slice(&global_t);
        } else {
            for ci in 0..self.model.clusters.len() {
                let s = self.model.cluster_stats.get(ci);
                let p = smoothed_permille(&s.map_or([0; 3], |s| s.attack_target_counts), s.map_or(0, |s| s.games), 3);
                for b in 0..3 {
                    attack_target[b] += self.weights[ci] * p[b] / PERMILLE;
                }
            }
            for b in 0..3 {
                attack_target[b] = (attack_target[b] * 900 + global_t[b] * 100) / PERMILLE;
            }
            normalize(&mut attack_target);
        }
        // Composition: prior curve for this and the next bucket, blended with
        // the scouted composition (30 %) when anything has been seen.
        let bucket = ((tick / BUCKET_TICKS) as usize).min(super::MAX_BUCKETS - 1);
        let comp_at = |b: usize| -> [i64; 4] {
            self.model.composition.iter().find(|c| c.bucket == b).map_or([250, 250, 250, 250], |c| c.share_permille)
        };
        let current = comp_at(bucket);
        let next_prior = comp_at((bucket + 1).min(super::MAX_BUCKETS - 1));
        let seen_total: i64 = self.comp_counts.iter().sum();
        let mut next_comp = next_prior;
        if seen_total > 0 {
            for c in 0..4 {
                let seen = self.comp_counts[c] * PERMILLE / seen_total;
                next_comp[c] = (next_prior[c] * 700 + seen * 300) / PERMILLE;
            }
            normalize(&mut next_comp);
        }
        let comp_shift = [
            next_comp[0] - current[0],
            next_comp[1] - current[1],
            next_comp[2] - current[2],
            next_comp[3] - current[3],
        ];
        let (mut best_t, mut best_p) = (0usize, -1i64);
        for (i, p) in attack_target.iter().enumerate() {
            if *p > best_p {
                best_p = *p;
                best_t = i;
            }
        }
        // Scouting urgency: attack mass landing in the next 600 ticks, plus
        // half the T2 mass landing in that window.
        let urgency_of = |probs: &[i64; PRED_BINS]| -> i64 {
            let mut u = 0i64;
            for (b, p) in probs.iter().enumerate() {
                if let Some(rep) = bin_rep_tick(b)
                    && rep >= tick
                    && rep <= tick + 600
                {
                    u += p;
                }
            }
            u
        };
        let scout_urgency = (urgency_of(&attack_time) + urgency_of(&t2) / 2).min(PERMILLE);
        Prediction {
            tick,
            cluster_weights: self.weights.clone(),
            t2,
            t3,
            attack_time,
            attack_target,
            next_comp,
            comp_shift,
            t2_median_tick: median_tick(&t2),
            t3_median_tick: median_tick(&t3),
            attack_median_tick: median_tick(&attack_time),
            attack_target_class: (best_t + 1) as u8,
            attack_target_permille: best_p.max(0),
            scout_urgency,
            mechanics: self.model.mechanics_used(),
        }
    }
}

/// Permille probability assigned to `outcome`, floored for log-loss scoring.
#[allow(dead_code)]
pub fn scored_permille(probs: &[i64], outcome: usize) -> i64 {
    probs.get(outcome).copied().unwrap_or(0).clamp(LOGLOSS_FLOOR_PERMILLE, PERMILLE)
}
