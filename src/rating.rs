//! Phase 83: deterministic TrueSkill-like ratings for ranked matchmaking.
//!
//! Every player has a skill estimate `mu` and an uncertainty `sigma` (Gaussian belief), both
//! in milli-points (`1_500_000` = 1500.000). A two-team match (1v1 or 2v2) is rated with the
//! classic TrueSkill two-team update (Herbrich, Minka & Graepel 2006): the team performance is
//! the sum of its players' skills plus per-player noise `beta`, the result is a truncated
//! Gaussian on the performance difference, and each player moves by its share of the team's
//! variance:
//!
//! ```text
//! sigma'^2 = sigma^2 + tau^2                       (skill drift since the last game)
//! c^2      = sum(sigma'^2) + n * beta^2            (n = players in the match)
//! t        = (mu_winner - mu_loser) / c,  eps = z_draw * sqrt(n) * beta / c
//! win:  v = phi(t - eps) / Phi(t - eps),           w = v * (v + t - eps)
//! draw: v = (phi(-eps-t) - phi(eps-t)) / (Phi(eps-t) - Phi(-eps-t)),
//!       w = v^2 + ((eps-t) phi(eps-t) + (eps+t) phi(eps+t)) / (Phi(eps-t) - Phi(-eps-t))
//! mu_i    += +/- sigma_i'^2 / c * v            (+ winners, - losers)
//! sigma_i  = sigma_i' * sqrt(1 - sigma_i'^2 / c^2 * w)
//! ```
//!
//! Constants follow the common Elo-scaled TrueSkill setup: `mu = 1500`, `sigma = 500`,
//! `beta = 250`, `tau = 5`, 10 % draw probability. The displayed ("conservative") rating is
//! `mu - 3 sigma`, so a new player shows 0 and climbs as the system gets sure of them.
//!
//! Everything is integer fixed point (`F = 10^9`, `i128` intermediates): `exp` by range
//! reduction + Taylor series, the normal tail by Abramowitz & Stegun 26.2.17 below 2 and the
//! Laplace continued fraction above, square roots by Newton on integers. A rating update is
//! therefore bit-identical on every platform, and each team's `mu` shift is computed once per
//! distinct `sigma` and applied with opposite signs, so a match between teams with the same
//! `sigma` multiset (e.g. any two new players) is exactly zero-sum.

/// Fixed-point scale of the internal math (`F` = 1.0).
const F: i128 = 1_000_000_000;
/// ln 2 at scale `F`.
const LN2: i128 = 693_147_181;
/// 1 / sqrt(2 pi) at scale `F`.
const INV_SQRT_2PI: i128 = 398_942_280;
/// `Phi^-1((DRAW_PROBABILITY + 1) / 2)` for a 10 % draw probability (`Phi^-1(0.55)`).
const DRAW_Z: i128 = 125_661_347;

/// Default skill of a new player (milli-points).
pub const DEFAULT_MU: i64 = 1_500_000;
/// Default uncertainty of a new player (milli-points).
pub const DEFAULT_SIGMA: i64 = 500_000;
/// Per-player performance noise (milli-points).
pub const BETA: i64 = 250_000;
/// Skill drift added before every game (milli-points).
pub const TAU: i64 = 5_000;
/// `sigma` never shrinks below this (keeps a long-time player movable).
pub const MIN_SIGMA: i64 = 25_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rating {
    /// Skill estimate in milli-points.
    pub mu: i64,
    /// Uncertainty (standard deviation) in milli-points.
    pub sigma: i64,
}

impl Default for Rating {
    fn default() -> Self {
        Self { mu: DEFAULT_MU, sigma: DEFAULT_SIGMA }
    }
}

impl Rating {
    /// Conservative rating `mu - 3 sigma` in whole points (what ladders show).
    pub fn display(self) -> i64 {
        (self.mu - 3 * self.sigma).div_euclid(1000)
    }

    /// `mu` in whole points (what the matchmaker compares).
    pub fn mu_points(self) -> i64 {
        self.mu.div_euclid(1000)
    }
}

/// Result of a two-team match from team A's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamOutcome {
    AWins,
    BWins,
    Draw,
}

fn isqrt(n: i128) -> i128 {
    if n <= 0 {
        return 0;
    }
    let n = n as u128;
    let mut x = 1u128 << (n.ilog2() / 2 + 1);
    loop {
        let y = (x + n / x) / 2;
        if y >= x {
            return x as i128;
        }
        x = y;
    }
}

/// `exp(-y)` for `y >= 0`, both at scale `F`.
fn exp_neg(y: i128) -> i128 {
    let y = y.max(0);
    let k = y / LN2;
    if k >= 80 {
        return 0;
    }
    let r = y - k * LN2; // 0 <= r < ln 2
    let (mut sum, mut term) = (F, F);
    for n in 1..=24 {
        term = -term * r / (n * F);
        if term == 0 {
            break;
        }
        sum += term;
    }
    sum >> k
}

/// Standard normal density at scale `F`.
fn pdf(x: i128) -> i128 {
    INV_SQRT_2PI * exp_neg(x * x / (2 * F)) / F
}

/// `1 / R(x)` for `x >= 0`, where `R(x) = Phi(-x) / phi(x)` is the Mills ratio (scale `F`).
fn inv_mills(x: i128) -> i128 {
    let x = x.max(0);
    if x < 2 * F {
        // Abramowitz & Stegun 26.2.17: R(x) = b1 k + ... + b5 k^5, k = 1 / (1 + p x).
        const P: i128 = 231_641_900;
        const B: [i128; 5] = [319_381_530, -356_563_782, 1_781_477_937, -1_821_255_978, 1_330_274_429];
        let k = F * F / (F + P * x / F);
        let (mut r, mut kp) = (0i128, F);
        for b in B {
            kp = kp * k / F;
            r += b * kp / F;
        }
        F * F / r.max(1)
    } else {
        // Laplace continued fraction: 1 / R(x) = x + 1 / (x + 2 / (x + 3 / (x + ...))).
        let mut f = x;
        for k in (1..=32i128).rev() {
            f = x + k * F * F / f;
        }
        f
    }
}

/// Standard normal CDF at scale `F`.
fn cdf(x: i128) -> i128 {
    let tail = |a: i128| pdf(a) * F / inv_mills(a); // Phi(-a) for a >= 0
    if x >= 0 { F - tail(x) } else { tail(-x) }
}

/// TrueSkill `v` and `w` for a win with performance gap `t` and draw margin `eps`.
fn v_w_win(t: i128, eps: i128) -> (i128, i128) {
    let d = (t - eps).clamp(-12 * F, 12 * F);
    let v = if d >= 0 { pdf(d) * F / cdf(d).max(1) } else { inv_mills(-d) };
    let w = (v * (v + d) / F).clamp(0, F);
    (v, w)
}

/// TrueSkill `v` and `w` for a draw with gap `t` (clamped to keep `Phi` differences exact
/// enough) and draw margin `eps`.
fn v_w_draw(t: i128, eps: i128) -> (i128, i128) {
    let t = t.clamp(-4 * F, 4 * F);
    let (a, b) = (eps - t, -eps - t);
    let denom = (cdf(a) - cdf(b)).max(1);
    let v = (pdf(b) - pdf(a)) * F / denom;
    let w = (v * v / F + (a * pdf(a) - b * pdf(b)) / denom).clamp(0, F);
    (v, w)
}

/// Rates one two-team match; returns the new ratings in input order.
pub fn rate(a: &[Rating], b: &[Rating], outcome: TeamOutcome) -> (Vec<Rating>, Vec<Rating>) {
    if outcome == TeamOutcome::BWins {
        let (nb, na) = rate(b, a, TeamOutcome::AWins);
        return (na, nb);
    }
    let var = |r: &Rating| (r.sigma as i128).pow(2) + (TAU as i128).pow(2);
    let n = (a.len() + b.len()) as i128;
    let beta2 = (BETA as i128).pow(2);
    let c2 = a.iter().chain(b).map(var).sum::<i128>() + n * beta2;
    let c = isqrt(c2).max(1);
    let mu = |t: &[Rating]| t.iter().map(|r| r.mu as i128).sum::<i128>();
    let t = (mu(a) - mu(b)) * F / c;
    let eps = DRAW_Z * isqrt(n * beta2) / c;
    let (v, w) = match outcome {
        TeamOutcome::Draw => v_w_draw(t, eps),
        _ => v_w_win(t, eps),
    };
    let update = |r: &Rating, sign: i128| {
        let s2 = var(r);
        let shift = s2 * v / (c * F); // same magnitude for the same sigma on either side
        let factor = (F - s2 * w / c2).max(F / 1000);
        let sigma = (isqrt(s2 * factor / F) as i64).max(MIN_SIGMA);
        Rating { mu: r.mu + (sign * shift) as i64, sigma }
    };
    (a.iter().map(|r| update(r, 1)).collect(), b.iter().map(|r| update(r, -1)).collect())
}

/// Chance (per mille) that team A beats team B: `Phi((mu_A - mu_B) / sqrt(n beta^2 + sum sigma^2))`.
pub fn win_chance_permille(a: &[Rating], b: &[Rating]) -> u32 {
    let n = (a.len() + b.len()) as i128;
    let c2 = a.iter().chain(b).map(|r| (r.sigma as i128).pow(2)).sum::<i128>() + n * (BETA as i128).pow(2);
    let c = isqrt(c2).max(1);
    let d = a.iter().map(|r| r.mu as i128).sum::<i128>() - b.iter().map(|r| r.mu as i128).sum::<i128>();
    (cdf(d * F / c) * 1000 / F).clamp(0, 1000) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(x: f64) -> i128 {
        (x * F as f64) as i128
    }

    fn close(got: i128, want: f64, tol: f64) {
        let g = got as f64 / F as f64;
        assert!((g - want).abs() <= tol, "got {g}, want {want}");
    }

    #[test]
    fn fixed_point_normal_functions_match_reference_values() {
        close(exp_neg(f(1.0)), (-1.0f64).exp(), 1e-8);
        close(exp_neg(f(18.0)), (-18.0f64).exp(), 1e-9);
        close(pdf(0), 0.398_942_280, 1e-8);
        close(cdf(0), 0.5, 1e-7);
        close(cdf(f(1.0)), 0.841_344_746, 1e-7);
        close(cdf(f(-2.5)), 0.006_209_665, 1e-7);
        // v(t) = phi(t) / Phi(t) on both sides of the A&S / continued-fraction seam.
        for (t, want) in [(-1.0, 1.525_135_276), (-2.0, 2.373_215_533), (-5.0, 5.186_503_967), (1.0, 0.287_599_971)]
        {
            close(v_w_win(f(t), 0).0, want, 2e-5);
        }
        assert_eq!(isqrt(1_000_000), 1000);
        assert_eq!(isqrt(999_999), 999);
    }

    #[test]
    fn new_players_1v1_is_zero_sum_and_shrinks_sigma() {
        let p = Rating::default();
        let (a, b) = rate(&[p], &[p], TeamOutcome::AWins);
        assert!(a[0].mu > p.mu && b[0].mu < p.mu);
        assert_eq!(a[0].mu - p.mu, p.mu - b[0].mu, "zero-sum");
        assert_eq!(a[0].sigma, b[0].sigma);
        assert!(a[0].sigma < p.sigma);
        // Reference (float TrueSkill, mu 1500 / sigma 500 / beta 250 / tau 5 / 10 % draws):
        // the winner gains 263.750 and sigma drops to 430.289.
        assert!((263_740..263_760).contains(&(a[0].mu - p.mu)), "{a:?}");
        assert!((430_280..430_300).contains(&a[0].sigma), "{a:?}");
        // B winning mirrors A winning.
        let (a2, b2) = rate(&[p], &[p], TeamOutcome::BWins);
        assert_eq!((a2[0], b2[0]), (b[0], a[0]));
    }

    #[test]
    fn upsets_move_more_than_expected_results_and_draws_pull_together() {
        let strong = Rating { mu: 2_000_000, sigma: 150_000 };
        let weak = Rating { mu: 1_400_000, sigma: 150_000 };
        let (s_win, _) = rate(&[strong], &[weak], TeamOutcome::AWins);
        let (s_lose, _) = rate(&[strong], &[weak], TeamOutcome::BWins);
        assert!(strong.mu - s_lose[0].mu > 4 * (s_win[0].mu - strong.mu), "upset {s_lose:?} vs {s_win:?}");
        let (sd, wd) = rate(&[strong], &[weak], TeamOutcome::Draw);
        assert!(sd[0].mu < strong.mu && wd[0].mu > weak.mu, "a draw favours the weaker side");
        assert_eq!(strong.mu - sd[0].mu, wd[0].mu - weak.mu, "equal sigma: zero-sum");
        let (ed, _) = rate(&[weak], &[weak], TeamOutcome::Draw);
        assert_eq!(ed[0].mu, weak.mu, "a draw between equals keeps mu");
        assert!(win_chance_permille(&[strong], &[weak]) > 800);
        assert_eq!(win_chance_permille(&[weak], &[weak]), 500);
    }

    #[test]
    fn team_update_splits_by_variance() {
        let vet = Rating { mu: 1_600_000, sigma: 100_000 };
        let new = Rating::default();
        let (n2a, n2b) = rate(&[new, new], &[new, new], TeamOutcome::AWins);
        // Float reference for four new players: +186.499 each, sigma 466.462.
        assert!((186_490..186_510).contains(&(n2a[0].mu - new.mu)), "{n2a:?}");
        assert!((466_450..466_475).contains(&n2b[1].sigma), "{n2b:?}");
        let (a, b) = rate(&[vet, new], &[new, vet], TeamOutcome::AWins);
        assert!(a[1].mu - new.mu > a[0].mu - vet.mu, "the uncertain player moves more");
        // Same sigma multiset on both sides -> exactly zero-sum.
        let gain: i64 = a.iter().zip([vet, new]).map(|(n, o)| n.mu - o.mu).sum();
        let loss: i64 = b.iter().zip([new, vet]).map(|(n, o)| o.mu - n.mu).sum();
        assert_eq!(gain, loss);
        // Deterministic: the same inputs give the same bits.
        assert_eq!(rate(&[vet, new], &[new, vet], TeamOutcome::AWins), (a, b));
    }
}
