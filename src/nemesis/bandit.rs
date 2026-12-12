//! Phase 134: contextual bandit that picks the Phase 131 strategy template
//! against one human before the match.
//!
//! Thompson sampling over the portfolio's plan names, with the Phase 132
//! player model as context. Posteriors are Beta distributions with integer
//! parameters (`1 + wins`, `1 + losses`; draws add half a count to each), and
//! sampling is integer-only fixed-point: a Beta(a, b) draw with integer a, b
//! is the a-th order statistic of a+b-1 uniform permille draws from a seeded
//! SplitMix64 RNG, so a pick is a pure function of (state, context, seed) on
//! every peer. State lives next to the player model in
//! `<data>/nemesis/<profile>.bandit.txt`, is updated only between matches
//! ([`BanditState::record`]), and the pick's seed is recorded in the replay
//! header (Phase 134) so the choice replays without the local files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{PlayerModel, pred_bin};

/// Bandit file format magic / version.
pub const BANDIT_MAGIC: &str = "FARNEMB1";

/// Game outcome from the Nemesis army's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Win,
    Loss,
    Draw,
}

/// Deterministic SplitMix64 stream (same mixer as `skirmish_ai::splitmix`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BanditRng {
    state: u64,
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

impl BanditRng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        splitmix(self.state)
    }

    /// Uniform permille in `0..1000`.
    pub fn next_permille(&mut self) -> i64 {
        (self.next_u64() % 1000) as i64
    }

    /// One Thompson draw (permille) from Beta(alpha, beta) with integer
    /// parameters >= 1: the alpha-th smallest of alpha+beta-1 uniform
    /// permille draws. Large posteriors are scaled down proportionally so
    /// the draw count stays bounded (still deterministic).
    pub fn beta_permille(&mut self, mut alpha: u32, mut beta: u32) -> i64 {
        alpha = alpha.max(1);
        beta = beta.max(1);
        while alpha + beta > 129 {
            alpha = (alpha / 2).max(1);
            beta = (beta / 2).max(1);
        }
        let n = (alpha + beta - 1) as usize;
        let mut draws: Vec<i64> = (0..n).map(|_| self.next_permille()).collect();
        draws.sort_unstable();
        draws[(alpha - 1) as usize]
    }
}

/// Phase 134: the counter-plan for a (possibly re-planned) prediction — the
/// deterministic table the AI re-plans with when scouting contradicts its
/// prior. Air/naval-heavy predictions are met on their own domain, a base
/// attack with the defence/artillery template, an expansion attack with
/// raids, and an open-field attack with a rush.
pub fn counter_plan_for(pred: &crate::nemesis::predict::Prediction) -> &'static str {
    if pred.next_comp[1] >= 300 {
        "air-first"
    } else if pred.next_comp[2] >= 300 {
        "naval"
    } else if pred.attack_target_class == super::ATTACK_TARGET_EXPANSION {
        "raid-heavy"
    } else if pred.attack_target_class == super::ATTACK_TARGET_BASE {
        "turtle-breaker"
    } else {
        "rush"
    }
}

/// The bandit context key for a player model: dominant opening cluster,
/// dominant first-attack target, and the first-attack timing bin (plus, from Phase 138,
/// the new-faction mechanics the player uses). Coarse on purpose — a profile sees few
/// games, so contexts must repeat.
pub fn context_key(model: &PlayerModel) -> String {
    let cluster = model
        .clusters
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.games.cmp(&b.1.games).then_with(|| b.0.cmp(&a.0)))
        .map_or("x".to_string(), |(i, _)| i.to_string());
    let target = model
        .attack_target_counts
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(&a.0)))
        .filter(|(_, c)| **c > 0)
        .map_or(0usize, |(i, _)| i + 1);
    let key = format!("c{cluster}:t{target}:a{}", pred_bin(model.first_attack_median_tick));
    // Phase 138: a player who uses new-faction mechanics (roots / haulers / fields) gets
    // their own contexts — what beats a root network need not beat a salvage fleet. An
    // FA-only player keeps the Phase 134 key, so stored bandit records stay valid.
    match model.mechanics_used() {
        0 => key,
        m => format!("{key}:m{m}"),
    }
}

/// Per-(context, plan) results.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArmStats {
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
}

impl ArmStats {
    pub fn games(&self) -> u32 {
        self.wins + self.losses + self.draws
    }

    /// Beta posterior parameters (draws count half to each side).
    pub fn posterior(&self) -> (u32, u32) {
        (1 + self.wins + self.draws / 2, 1 + self.losses + self.draws / 2)
    }
}

/// Phase 135: per-game discount of old bandit results (permille kept per newer game in
/// the same context): a result five games back weighs 0.59, ten back 0.35, so a context
/// never holds more than about ten games' worth of evidence.
pub const DECAY_PERMILLE: i64 = 900;
/// Phase 135: exploration floor — this share (permille) of picks is uniform over the
/// portfolio whatever the posteriors say, so a plan written off early is retried.
pub const EXPLORE_PERMILLE: i64 = 100;
/// Phase 135: results kept in the chronological history (oldest dropped first).
pub const HISTORY_CAP: usize = 256;

/// All bandit state for one profile. Canonical text, sorted, so identical
/// histories give bit-identical files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BanditState {
    pub profile: String,
    /// context key -> plan name -> stats
    pub arms: BTreeMap<String, BTreeMap<String, ArmStats>>,
    /// Phase 135: every recorded result in order (context, plan, outcome), newest last,
    /// at most [`HISTORY_CAP`]; the decayed posteriors of [`Self::pick_robust`] read it.
    pub history: Vec<(String, String, Outcome)>,
}

impl BanditState {
    pub fn new(profile: &str) -> Self {
        Self { profile: profile.to_string(), arms: BTreeMap::new(), history: Vec::new() }
    }

    pub fn stats(&self, context: &str, plan: &str) -> ArmStats {
        self.arms.get(context).and_then(|m| m.get(plan)).copied().unwrap_or_default()
    }

    pub fn context_games(&self, context: &str) -> u32 {
        self.arms.get(context).map_or(0, |m| m.values().map(ArmStats::games).sum())
    }

    /// Between-match update only. Never called inside the sim.
    pub fn record(&mut self, context: &str, plan: &str, outcome: Outcome) {
        let s = self.arms.entry(context.to_string()).or_default().entry(plan.to_string()).or_default();
        match outcome {
            Outcome::Win => s.wins += 1,
            Outcome::Loss => s.losses += 1,
            Outcome::Draw => s.draws += 1,
        }
        self.history.push((context.to_string(), plan.to_string(), outcome));
        if self.history.len() > HISTORY_CAP {
            let extra = self.history.len() - HISTORY_CAP;
            self.history.drain(..extra);
        }
    }

    /// Phase 135: the Beta posterior of `plan` under `context` from discounted results —
    /// each newer result in the context multiplies the weight of the older ones by
    /// [`DECAY_PERMILLE`]. A context with no history (a pre-Phase 135 file) falls back
    /// to its stored counts, scaled down to at most ten games.
    pub fn decayed_posterior(&self, context: &str, plan: &str) -> (u32, u32) {
        let mut in_ctx = self.history.iter().rev().filter(|(c, _, _)| c == context).peekable();
        if in_ctx.peek().is_none() {
            let s = self.stats(context, plan);
            let g = s.games();
            if g <= 10 {
                return s.posterior();
            }
            let (a, b) = s.posterior();
            return ((a - 1) * 10 / g + 1, (b - 1) * 10 / g + 1);
        }
        let (mut win_w, mut loss_w, mut w) = (0i64, 0i64, 1000i64);
        for (_, p, o) in in_ctx {
            if p == plan {
                match o {
                    Outcome::Win => win_w += w,
                    Outcome::Loss => loss_w += w,
                    Outcome::Draw => {
                        win_w += w / 2;
                        loss_w += w / 2;
                    }
                }
            }
            w = w * DECAY_PERMILLE / 1000;
        }
        (1 + ((win_w + 500) / 1000) as u32, 1 + ((loss_w + 500) / 1000) as u32)
    }

    /// Phase 135: the robust pick — Thompson sampling over the decayed posteriors, with
    /// an [`EXPLORE_PERMILLE`] floor of uniform picks. Same (state, context, seed) always
    /// picks the same plan; returns the plan and the stream state like [`Self::pick`].
    pub fn pick_robust(&self, context: &str, plans: &[String], seed: u64) -> Option<(String, u64)> {
        if plans.is_empty() {
            return None;
        }
        let mut rng = BanditRng::new(splitmix(seed ^ fnv(context) ^ 0x0013_5B4E_4417_u64));
        if rng.next_permille() < EXPLORE_PERMILLE {
            let i = (rng.next_u64() % plans.len() as u64) as usize;
            return Some((plans[i].clone(), rng.state));
        }
        let mut best: Option<(i64, String)> = None;
        for plan in plans {
            let (a, b) = self.decayed_posterior(context, plan);
            let theta = rng.beta_permille(a, b);
            if best.as_ref().is_none_or(|(bt, bp)| theta > *bt || (theta == *bt && plan < bp)) {
                best = Some((theta, plan.clone()));
            }
        }
        best.map(|(_, p)| (p, rng.state))
    }

    /// Thompson-samples every plan in `plans` under `context` and returns the
    /// winning plan plus the exact seed stream state used, so the caller can
    /// record the seed. Same (state, context, seed) always picks the same.
    /// Phase 135: match setup uses [`Self::pick_robust`]; this plain pick stays as the
    /// Phase 134 procedure its exit test measures.
    #[allow(dead_code)]
    pub fn pick(&self, context: &str, plans: &[String], seed: u64) -> Option<(String, u64)> {
        if plans.is_empty() {
            return None;
        }
        let mut rng = BanditRng::new(splitmix(seed ^ fnv(context) ^ 0x0013_4B4E_4417_u64));
        let mut best: Option<(i64, String)> = None;
        for plan in plans {
            let (a, b) = self.stats(context, plan).posterior();
            let theta = rng.beta_permille(a, b);
            if best.as_ref().is_none_or(|(bt, bp)| theta > *bt || (theta == *bt && plan < bp)) {
                best = Some((theta, plan.clone()));
            }
        }
        best.map(|(_, p)| (p, rng.state))
    }

    /// The seed a match should use for its pick: match seed mixed with the
    /// profile, context and how much the bandit has already seen, so repeated
    /// matches against the same human do not re-draw the same exploration.
    pub fn pick_seed(&self, context: &str, match_seed: u64) -> u64 {
        splitmix(
            match_seed ^ fnv(&self.profile) ^ fnv(context) ^ (self.context_games(context) as u64).wrapping_mul(0x9E37),
        )
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut o = String::new();
        o.push_str(BANDIT_MAGIC);
        o.push('\n');
        o.push_str(&format!("profile {}\n", self.profile));
        for (ctx, plans) in &self.arms {
            for (plan, s) in plans {
                o.push_str(&format!("arm {} {} w={} l={} d={}\n", ctx, plan, s.wins, s.losses, s.draws));
            }
        }
        for (ctx, plan, outcome) in &self.history {
            let o_key = match outcome {
                Outcome::Win => "w",
                Outcome::Loss => "l",
                Outcome::Draw => "d",
            };
            o.push_str(&format!("hist {ctx} {plan} {o_key}\n"));
        }
        o.push_str("end\n");
        o.into_bytes()
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(data).map_err(|_| "nemesis bandit state is not UTF-8".to_string())?;
        let mut lines = text.lines();
        if lines.next() != Some(BANDIT_MAGIC) {
            return Err("not a nemesis bandit state (bad magic)".to_string());
        }
        let mut st = BanditState::default();
        for line in lines {
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("profile") => st.profile = parts.next().unwrap_or("").to_string(),
                Some("arm") => {
                    let (Some(ctx), Some(plan)) = (parts.next(), parts.next()) else { continue };
                    let get = |k: &str| {
                        line.split_whitespace()
                            .find_map(|p| p.strip_prefix(&format!("{k}=")))
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0)
                    };
                    st.arms
                        .entry(ctx.to_string())
                        .or_default()
                        .insert(plan.to_string(), ArmStats { wins: get("w"), losses: get("l"), draws: get("d") });
                }
                Some("hist") => {
                    let (Some(ctx), Some(plan), Some(o)) = (parts.next(), parts.next(), parts.next()) else { continue };
                    let outcome = match o {
                        "w" => Outcome::Win,
                        "l" => Outcome::Loss,
                        "d" => Outcome::Draw,
                        _ => continue,
                    };
                    st.history.push((ctx.to_string(), plan.to_string(), outcome));
                }
                Some("end") => break,
                _ => {}
            }
        }
        if st.history.len() > HISTORY_CAP {
            let extra = st.history.len() - HISTORY_CAP;
            st.history.drain(..extra);
        }
        if st.profile.is_empty() {
            return Err("nemesis bandit state has no profile".to_string());
        }
        Ok(st)
    }

    /// One-line-per-context summary for `farust nemesis show`.
    pub fn format_text(&self) -> String {
        let mut o = String::new();
        for (ctx, plans) in &self.arms {
            let mut rows: Vec<(&String, &ArmStats)> = plans.iter().collect();
            rows.sort_by(|a, b| b.1.wins.cmp(&a.1.wins).then_with(|| a.0.cmp(b.0)));
            let parts: Vec<String> =
                rows.iter().map(|(p, s)| format!("{p} {}W/{}L/{}D", s.wins, s.losses, s.draws)).collect();
            o.push_str(&format!("Bandit [{ctx}]: {}\n", parts.join(", ")));
        }
        o
    }
}

// ---------------------------------------------------------------------------
// Storage: <data>/nemesis/<profile>.bandit.txt (next to the player model)
// ---------------------------------------------------------------------------

pub fn bandit_path_in(dir: &Path, profile: &str) -> PathBuf {
    dir.join(format!("{}.bandit.txt", profile.to_ascii_lowercase()))
}

pub fn save_bandit_in(dir: &Path, state: &BanditState) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = bandit_path_in(dir, &state.profile);
    std::fs::write(&path, state.to_bytes()).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

pub fn load_bandit_in(dir: &Path, profile: &str) -> Result<BanditState, String> {
    let path = bandit_path_in(dir, profile);
    if !path.is_file() {
        return Ok(BanditState::new(profile));
    }
    let data = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    BanditState::from_bytes(&data)
}

/// Deletes the bandit state for `profile`. Returns true if a file existed.
pub fn forget_bandit_in(dir: &Path, profile: &str) -> bool {
    let p = bandit_path_in(dir, profile);
    if p.is_file() {
        let _ = std::fs::remove_file(p);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod bandit_tests {
    use super::*;

    fn plans() -> Vec<String> {
        crate::skirmish_ai::strategy_names().iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn thompson_draw_is_deterministic_and_in_range() {
        let mut a = BanditRng::new(42);
        let mut b = BanditRng::new(42);
        for (al, be) in [(1, 1), (9, 2), (2, 9), (40, 40)] {
            let (x, y) = (a.beta_permille(al, be), b.beta_permille(al, be));
            assert_eq!(x, y);
            assert!((0..1000).contains(&x), "{x}");
        }
        // A strong posterior draws higher on average than a weak one.
        let mean = |al: u32, be: u32| -> i64 {
            let mut r = BanditRng::new(7);
            (0..200).map(|_| r.beta_permille(al, be)).sum::<i64>() / 200
        };
        assert!(mean(19, 2) > mean(2, 19) + 300, "{} vs {}", mean(19, 2), mean(2, 19));
    }

    #[test]
    fn pick_is_deterministic_and_exploits_the_winner() {
        let mut st = BanditState::new("Tester");
        let ctx = "c0:t1:a2";
        for _ in 0..9 {
            st.record(ctx, "raid-heavy", Outcome::Win);
            st.record(ctx, "rush", Outcome::Loss);
        }
        st.record(ctx, "raid-heavy", Outcome::Loss);
        st.record(ctx, "rush", Outcome::Win);
        let p1 = st.pick(ctx, &plans(), 1234);
        let p2 = st.pick(ctx, &plans(), 1234);
        assert_eq!(p1, p2, "same state+seed, same pick");
        let mut wins = 0;
        for seed in 0..400u64 {
            if st.pick(ctx, &plans(), seed).unwrap().0 == "raid-heavy" {
                wins += 1;
            }
        }
        // Six untouched arms still draw uniform thetas, so the 9-1 arm cannot
        // win nearly every draw yet (theory ~38%) — but it must beat its 1/8
        // prior share (~50/400) by a wide margin.
        assert!(wins >= 100, "exploits the 9-1 arm in {wins}/400 picks (prior would be ~50)");
        // An untouched context keeps the prior: every plan gets picked.
        let seen: std::collections::BTreeSet<String> =
            (0..200u64).map(|s| st.pick("c9:t0:a9", &plans(), s).unwrap().0).collect();
        assert_eq!(seen.len(), plans().len(), "prior explores every plan: {seen:?}");
    }

    #[test]
    fn counter_plan_table_answers_the_predicted_shape() {
        let pred = |comp: [i64; 4], class: u8| crate::nemesis::predict::Prediction {
            tick: 0,
            cluster_weights: vec![],
            t2: [0; 10],
            t3: [0; 10],
            attack_time: [0; 10],
            attack_target: [0; 3],
            next_comp: comp,
            comp_shift: [0; 4],
            t2_median_tick: None,
            t3_median_tick: None,
            attack_median_tick: None,
            attack_target_class: class,
            attack_target_permille: 900,
            scout_urgency: 0,
            mechanics: 0,
        };
        assert_eq!(counter_plan_for(&pred([100, 700, 100, 100], 1)), "air-first");
        assert_eq!(counter_plan_for(&pred([100, 100, 700, 100], 1)), "naval");
        assert_eq!(counter_plan_for(&pred([700, 100, 100, 100], 2)), "raid-heavy");
        assert_eq!(counter_plan_for(&pred([700, 100, 100, 100], 1)), "turtle-breaker");
        assert_eq!(counter_plan_for(&pred([700, 100, 100, 100], 3)), "rush");
    }

    #[test]
    fn state_roundtrips_and_records_between_matches_only() {
        let mut st = BanditState::new("Tester");
        st.record("c0:t1:a2", "eco", Outcome::Win);
        st.record("c0:t1:a2", "eco", Outcome::Draw);
        st.record("c1:t2:a0", "rush", Outcome::Loss);
        let back = BanditState::from_bytes(&st.to_bytes()).unwrap();
        assert_eq!(back, st);
        assert_eq!(back.stats("c0:t1:a2", "eco"), ArmStats { wins: 1, losses: 0, draws: 1 });
        assert_eq!(back.stats("c0:t1:a2", "eco").posterior(), (2, 1));
        let dir = std::env::temp_dir().join(format!("farust-bandit-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save_bandit_in(&dir, &st).unwrap();
        assert_eq!(load_bandit_in(&dir, "Tester").unwrap(), st);
        assert!(forget_bandit_in(&dir, "Tester"));
        assert!(!forget_bandit_in(&dir, "Tester"));
        assert_eq!(load_bandit_in(&dir, "Tester").unwrap(), BanditState::new("Tester"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
