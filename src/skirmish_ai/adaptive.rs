//! Phase 82: adaptive difficulty — an AI that measures how the opposing (human) side plays
//! and turns its own strength up or down so the match stays close.
//!
//! - **Tracking** ([`Sample`]): every [`EVAL_TICKS`] the AI samples both sides — mass income,
//!   army value (mass cost of mobile non-commander units), damage dealt, kills / losses,
//!   extractors held (territory), tech tier and actions per minute from the command stream
//!   (`Skirmish::apm`, accepted commands only). Sides are averaged per army, so allied AIs
//!   and team games compare like with like. All integer, all lockstep state (the samples
//!   come from the shared sim, the AI state is cloned / compared with the rest of the brain).
//! - **Lead** ([`Adapt::lead`], −1000..1000, positive = the opponent is ahead): a weighted mean
//!   of bounded per-metric differences `1000 (h − a) / (h + a + k)` over sliding windows
//!   (income / army / territory over the last [`AVG_SAMPLES`] samples, damage trade over the
//!   last [`TRADE_SAMPLES`]). Income dominates (weights 10 : 2 : 1 : 2 : 0 : 1 for income,
//!   army, trade, territory, tech, APM): the economy decides long games, while army value and
//!   trade swing with every engagement.
//! - **Controller** ([`Cfg`]): a velocity-form PI on the lead with a dead-band (±60) and hard
//!   bounds `0..=1000`. Rate limits per 30 s evaluation: rising 50 (100 per minute), falling
//!   25 (50 per minute); in the first 6 minutes, while the lead is clear (≥ 150), the gains
//!   double and falling may go 150 (300 per minute) — the calibration phase. Below level 500
//!   the target lead shifts in the player's favour (`mercy`, up to +350 at level 0). It starts
//!   at 800 (between `normal` and `hard`); nothing moves before the 1-minute warm-up.
//! - **Mapping** ([`Cfg::profile_at`]): the level picks a point on a piecewise-linear path of
//!   profiles — 0 the soft `data/ai/adaptive-floor.profile`, 500 `normal`, 1000 the tuned
//!   `hard` — interpolating every knob (switches flip half-way), so eco build rate, decision
//!   cadence / APM, attack timing and size, retreat thresholds, tech pace and the strategic
//!   modules all follow one scalar. Nobody gets extra resources: a "harder" AI just plays
//!   better.

use std::collections::VecDeque;

use super::*;

/// Ticks between two samples / controller updates (30 s).
pub const EVAL_TICKS: u64 = 300;
/// Level bounds.
pub const LEVEL_MAX: i64 = 1_000;
/// Samples averaged for income / army / territory (2 min) and for the damage trade (3 min).
pub const AVG_SAMPLES: usize = 4;
pub const TRADE_SAMPLES: usize = 6;
/// Trajectory points kept (one per evaluation: 2 h of game time).
const HISTORY: usize = 240;

/// The soft end of the adaptive range (`level` 0), embedded like `hard.profile`.
pub const FLOOR_PROFILE: &str = include_str!("../../data/ai/adaptive-floor.profile");

pub(super) fn floor() -> &'static Profile {
    static P: std::sync::OnceLock<Profile> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        Profile::parse_text(FLOOR_PROFILE).unwrap_or_else(|e| panic!("data/ai/adaptive-floor.profile: {e}"))
    })
}

/// Controller settings. [`Cfg::default`] is what `adaptive` plays; `ai-tune eval` accepts
/// `adaptive:key=value,...` overrides ([`Cfg::parse`]) for experiments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cfg {
    /// Starting level (500 = `normal`, 1000 = `hard`) and the tick before which it does not move.
    pub start: i64,
    pub warmup: u64,
    /// Leads within ±`dead_band` count as even.
    pub dead_band: i64,
    /// PI gains, per mille of the lead per evaluation.
    pub kp: i64,
    pub ki: i64,
    /// Largest rise / fall per evaluation (rate limit).
    pub up: i64,
    pub down: i64,
    /// Calibration phase: until tick `fast_until`, while the lead is at least `fast_lead` either
    /// way (a clear mismatch), the gains are doubled and the rate limit is `fast` per
    /// evaluation in both directions — find the opponent's level before either side has a lead
    /// it cannot lose, without overreacting to an even opening.
    pub fast_until: u64,
    pub fast: i64,
    pub fast_lead: i64,
    /// Fast-phase limit when rising (`fast` when falling).
    pub fast_up: i64,
    /// Lead the opponent may keep before the level rises, at level 0 (falling linearly to 0
    /// at level 500): at equal income a weaker player still loses the fights, so the soft end
    /// lets them be ahead on the economy.
    pub mercy: i64,
    /// Metric weights: income, army value, damage trade, territory, tech, APM (all six are
    /// measured and shown; a weight of 0 leaves a metric out of the lead).
    pub weights: [i64; 6],
    /// The profiles at level 0, 500 and 1000.
    pub floor: Profile,
    pub mid: Profile,
    pub top: Profile,
}

impl Default for Cfg {
    fn default() -> Self {
        // Phase 82 dev-set sweeps (`ai-tune eval adaptive:... standin-weak|standin-strong`,
        // docs/PLAN.md): an income-heavy lead (army value and damage trade mislead — a big idle
        // army is no progress while the other side out-ecos it 2:1; who techs first says
        // little); a start near hard, because a good player's economy only pulls away after
        // 5–8 minutes and a late climb never catches up, while a beginner's is obvious after
        // one minute (warm-up) and the fast fall gets there within ~3 minutes; the fast fall
        // only in the first 6 minutes and only while the lead is clear, and a slow fall later
        // (a mid-game army lead over a booming player is temporary — cutting the economy then
        // loses the late game); rising at 100 / min at most (an economy answers late, so a fast
        // climb overshoots); and mercy, because at equal income a weaker player still loses the
        // fights.
        Self {
            start: 800,
            warmup: 600,
            dead_band: 60,
            kp: 600,
            ki: 300,
            up: 50,
            down: 25,
            fast_until: 3_600,
            fast: 150,
            fast_lead: 150,
            fast_up: 50,
            mercy: 350,
            weights: [10, 2, 1, 2, 0, 1],
            floor: *floor(),
            mid: Profile::of(Difficulty::Normal),
            top: Profile::of(Difficulty::Hard),
        }
    }
}

impl Cfg {
    /// Applies `key=value` overrides separated by `,` (`start`, `warmup`, `dead_band`, `kp`,
    /// `ki`, `up`, `down`, `rate` (= up and down), `w` (six weights `a:b:c:d:e:f`), `floor` /
    /// `mid` / `top` (a difficulty or profile file), `fast_until`, `fast`, `fast_lead`, `fast_up`, `mercy`).
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut c = Self::default();
        for kv in spec.split(',').map(str::trim).filter(|x| !x.is_empty()) {
            let (k, v) = kv.split_once('=').ok_or_else(|| format!("adaptive option '{kv}' needs key=value"))?;
            let num = || v.parse::<i64>().map_err(|_| format!("adaptive option '{k}' needs an integer"));
            let prof = || -> Result<Profile, String> {
                if let Ok(d) = v.parse::<Difficulty>() {
                    return Ok(Profile::of(d));
                }
                let src = std::fs::read_to_string(v).map_err(|e| format!("{v}: {e}"))?;
                Profile::parse_text(&src).map_err(|e| format!("{v}: {e}"))
            };
            match k {
                "start" => c.start = num()?.clamp(0, LEVEL_MAX),
                "warmup" => c.warmup = num()?.max(0) as u64,
                "dead_band" => c.dead_band = num()?,
                "kp" => c.kp = num()?,
                "ki" => c.ki = num()?,
                "up" => c.up = num()?,
                "down" => c.down = num()?,
                "rate" => (c.up, c.down) = (num()?, num()?),
                "fast_until" => c.fast_until = num()?.max(0) as u64,
                "fast" => c.fast = num()?,
                "fast_lead" => c.fast_lead = num()?,
                "fast_up" => c.fast_up = num()?,
                "mercy" => c.mercy = num()?,
                "w" => {
                    let w: Vec<i64> =
                        v.split(':').map(|x| x.parse().map_err(|_| "bad weight")).collect::<Result<_, _>>()?;
                    c.weights = w.try_into().map_err(|_| "w needs six weights a:b:c:d:e:f")?;
                }
                "floor" => c.floor = prof()?,
                "mid" => c.mid = prof()?,
                "top" => c.top = prof()?,
                _ => return Err(format!("unknown adaptive option '{k}'")),
            }
        }
        Ok(c)
    }

    /// The profile played at `level` (0..=1000): floor → mid over 0..500, mid → top above.
    pub fn profile_at(&self, level: i64) -> Profile {
        let level = level.clamp(0, LEVEL_MAX);
        if level <= LEVEL_MAX / 2 {
            lerp(&self.floor, &self.mid, level * 1_000 / (LEVEL_MAX / 2))
        } else {
            lerp(&self.mid, &self.top, (level - LEVEL_MAX / 2) * 1_000 / (LEVEL_MAX / 2))
        }
    }
}

/// Knobs where 0 means "no cap", with the count they interpolate as (results at or above it
/// uncap): extractors held, factories producing.
const UNCAPPED: [(&str, i128); 2] = [("mex_cap", 40), ("busy_fac", 8)];

/// Profile `t` per mille of the way from `a` to `b` (rounded; switches flip at 500). Derived
/// zeros (`exp_income`, `pd_income`) are resolved first ([`Profile::explicit`]).
pub fn lerp(a: &Profile, b: &Profile, t: i64) -> Profile {
    let (a, b) = (a.explicit(), b.explicit());
    let t = t.clamp(0, 1_000) as i128;
    let mut out = a;
    for k in Profile::KNOBS {
        let (mut x, mut y) = (a.knob(k).unwrap_or(0) as i128, b.knob(k).unwrap_or(0) as i128);
        let uncap = UNCAPPED.iter().find(|u| u.0 == *k).map(|u| u.1);
        if let Some(n) = uncap {
            (x, y) = (if x == 0 { n } else { x }, if y == 0 { n } else { y });
        }
        let mut v = x + ((y - x) * t * 2 + if y >= x { 1_000 } else { -1_000 }) / 2_000;
        if uncap.is_some_and(|n| v >= n) {
            v = 0;
        }
        // Phase 250: `need` names a weight set (1 hard, 2 normal, 3 fortress), not an amount:
        // it switches half way like the boolean knobs instead of passing through another set.
        if *k == "need" {
            v = if t < 500 { x } else { y };
        }
        let _ = out.set_knob(k, v.clamp(i64::MIN as i128, i64::MAX as i128) as i64);
    }
    out
}

/// The default controller's profile at `level`.
#[cfg(test)]
pub fn profile_at(level: i64) -> Profile {
    Cfg::default().profile_at(level)
}

/// One side's numbers at a sample (per army averages).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Side {
    /// Mass income, milli per tick.
    pub inc: i64,
    /// Mass cost of mobile non-commander units (whole mass).
    pub army: i64,
    /// Cumulative damage dealt (milli hp).
    pub dmg: i64,
    pub kills: i64,
    pub lost: i64,
    /// Extractors held.
    pub mex: i64,
    /// Highest tech tier (4 = an experimental is out).
    pub tier: i64,
    /// Accepted commands per minute.
    pub apm: i64,
}

/// Both sides at one evaluation: `[opponents, own team]`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sample {
    pub tick: u64,
    pub s: [Side; 2],
}

/// Phase 82 status shown in traces / the debug overlay.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Status {
    pub level: i64,
    pub lead: i64,
    /// Per-metric differences (income, army, trade, territory, tech, APM), −1000..1000.
    pub parts: [i64; 6],
}

/// Adaptive controller state (part of the AI brain, so lockstep peers agree).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapt {
    pub cfg: Cfg,
    pub level: i64,
    pub lead: i64,
    pub parts: [i64; 6],
    err_prev: i64,
    next_eval: u64,
    samples: VecDeque<Sample>,
    /// `(tick, level, lead)` per evaluation.
    pub history: Vec<(u64, i16, i16)>,
    /// The profile played at `level` (recomputed when it changes).
    pub profile: Profile,
}

impl Default for Adapt {
    fn default() -> Self {
        Self::new(Cfg::default())
    }
}

/// Bounded relative difference of `h` over `a` (−1000..1000), `k` damps small numbers.
fn diff(h: i64, a: i64, k: i64) -> i64 {
    let (h, a) = (h.max(0) as i128, a.max(0) as i128);
    (1_000 * (h - a) / (h + a + k.max(1) as i128)) as i64
}

/// Samples both sides of `me`'s match: opponents (alive enemies) and own team, averaged per
/// army. SEB-39: armies the map script or game mode drives (a map's `ARMY_9` /
/// `NEUTRAL_CIVILIAN`, a co-op scenario's scripted allies) are not players: they earn nothing
/// and would halve the opponents' average in a 2v2 on most FA maps, so they are left out —
/// unless every opponent is scripted (survival waves), then those are the opponents.
pub fn sample(w: &Skirmish, me: ArmyId) -> Sample {
    let mut s = [Side::default(); 2];
    let mut n = [0i64; 2];
    let mut side_of: [Option<usize>; 256] = [None; 256];
    let foes_scripted = !w.armies().iter().any(|a| !a.defeated && !w.are_allies(me, a.id) && !w.is_scripted_army(a.id));
    for a in w.armies() {
        if a.defeated || (a.id != me && w.is_scripted_army(a.id) && (w.are_allies(me, a.id) || !foes_scripted)) {
            continue;
        }
        let k = if a.id == me || w.are_allies(me, a.id) { 1 } else { 0 };
        side_of[a.id as usize] = Some(k);
        n[k] += 1;
        let x = &mut s[k];
        x.inc += a.income_mass;
        x.dmg += a.damage_dealt;
        x.kills += a.kills as i64;
        x.lost += a.units_lost as i64;
        x.apm += w.apm(a.id) as i64;
    }
    let mut tier = [0i64; 2];
    for u in w.units() {
        let Some(k) = side_of[u.army as usize] else { continue };
        if !u.alive || u.drone_of.is_some() {
            continue;
        }
        match u.role {
            Role::Extractor => s[k].mex += 1,
            Role::Factory | Role::AirFactory | Role::NavalFactory | Role::Engineer => {
                tier[k] = tier[k].max(u.tier as i64)
            }
            Role::Experimental => tier[k] = 4,
            Role::Commander => {}
            _ => {}
        }
        if !u.role.is_structure() && u.role != Role::Commander {
            s[k].army += w.catalog().get(&u.type_id).map_or(0, |t| t.cost_mass) / SCALE;
        }
    }
    for ((x, t), n) in s.iter_mut().zip(tier).zip(n) {
        x.tier = t;
        if n > 1 {
            for v in [&mut x.inc, &mut x.army, &mut x.dmg, &mut x.kills, &mut x.lost, &mut x.mex, &mut x.apm] {
                *v /= n;
            }
        }
    }
    Sample { tick: w.tick(), s }
}

impl Adapt {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            cfg,
            level: cfg.start,
            lead: 0,
            parts: [0; 6],
            err_prev: 0,
            next_eval: EVAL_TICKS,
            samples: VecDeque::new(),
            history: Vec::new(),
            profile: cfg.profile_at(cfg.start),
        }
    }

    pub fn status(&self) -> Status {
        Status { level: self.level, lead: self.lead, parts: self.parts }
    }

    /// Per-metric differences and their weighted mean over the sample window.
    fn measure(&self) -> ([i64; 6], i64) {
        let n = self.samples.len().clamp(1, AVG_SAMPLES);
        let recent = self.samples.iter().rev().take(n);
        let mut avg = [Side::default(); 2];
        for smp in recent {
            for (a, x) in avg.iter_mut().zip(smp.s) {
                a.inc += x.inc;
                a.army += x.army;
                a.mex += x.mex;
            }
        }
        let n = n as i64;
        let last = self.samples.back().copied().unwrap_or_default();
        let old = self.samples.iter().rev().nth(TRADE_SAMPLES.min(self.samples.len().saturating_sub(1))).copied();
        let trade = old.map_or((0, 0), |o| (last.s[0].dmg - o.s[0].dmg, last.s[1].dmg - o.s[1].dmg));
        let parts = [
            diff(avg[0].inc / n, avg[1].inc / n, 100),
            diff(avg[0].army / n, avg[1].army / n, 300),
            diff(trade.0, trade.1, 2_000 * SCALE),
            diff(avg[0].mex / n, avg[1].mex / n, 3),
            ((last.s[0].tier - last.s[1].tier) * 350).clamp(-1_000, 1_000),
            diff(last.s[0].apm, last.s[1].apm, 30),
        ];
        let w = self.cfg.weights;
        let lead = parts.iter().zip(w).map(|(p, w)| p * w).sum::<i64>() / w.iter().sum::<i64>().max(1);
        (parts, lead)
    }

    /// Samples and, past the warm-up, moves the level. Returns true when the profile changed.
    pub fn update(&mut self, w: &Skirmish, me: ArmyId) -> bool {
        let tick = w.tick();
        if tick < self.next_eval {
            return false;
        }
        self.next_eval = tick - tick % EVAL_TICKS + EVAL_TICKS;
        self.samples.push_back(sample(w, me));
        while self.samples.len() > TRADE_SAMPLES + 1 {
            self.samples.pop_front();
        }
        let (parts, lead) = self.measure();
        self.parts = parts;
        self.lead = lead;
        let before = self.level;
        let c = self.cfg;
        if tick >= c.warmup {
            let x = lead - c.mercy * (LEVEL_MAX / 2 - self.level).max(0) / (LEVEL_MAX / 2);
            let e = if x.abs() <= c.dead_band { 0 } else { x - c.dead_band * x.signum() };
            let fast = tick < c.fast_until && lead.abs() >= c.fast_lead;
            let (gain, down, up) = if fast { (2, c.fast, c.fast_up) } else { (1, c.down, c.up) };
            let step = (gain * (c.kp * (e - self.err_prev) + c.ki * e) / 1_000).clamp(-down, up);
            self.err_prev = e;
            self.level = (self.level + step).clamp(0, LEVEL_MAX);
        }
        if self.history.len() < HISTORY {
            self.history.push((tick, self.level as i16, lead as i16));
        }
        if self.level != before {
            self.profile = c.profile_at(self.level);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lerp_hits_the_anchors_and_flips_switches_half_way() {
        let (f, n, h) = (*floor(), Profile::of(Difficulty::Normal), Profile::of(Difficulty::Hard));
        assert_eq!(profile_at(0), f.explicit());
        assert_eq!(profile_at(500), n.explicit());
        assert_eq!(profile_at(LEVEL_MAX), h.explicit());
        assert_eq!(profile_at(-5), f.explicit());
        assert_eq!(profile_at(5_000), h.explicit());
        let mid = profile_at(750);
        assert_eq!(mid.think, (n.think + h.think).div_ceil(2));
        assert!(!profile_at(740).micro && profile_at(760).micro, "switches flip half-way");
        // Phase 250: the need model's weight set is one of the anchors', never one between.
        for l in (0..=LEVEL_MAX).step_by(25) {
            assert!([f.need, n.need, h.need].contains(&profile_at(l).need), "level {l}");
        }
        for l in (0..=LEVEL_MAX).step_by(50) {
            let p = profile_at(l);
            assert!(p.think >= 1 && p.max_cmds >= 1 && p.eng_max >= p.eng_base, "level {l}: {p:?}");
        }
        // Monotone in the main strength knobs.
        for l in (0..LEVEL_MAX).step_by(25) {
            let (a, b) = (profile_at(l), profile_at(l + 25));
            assert!(b.think <= a.think && b.max_cmds >= a.max_cmds && b.eng_max >= a.eng_max, "level {l}");
            assert!(b.idle_delay <= a.idle_delay, "level {l}");
            let cap = |n: usize| if n == 0 { usize::MAX } else { n };
            assert!(cap(b.mex_cap) >= cap(a.mex_cap) && cap(b.busy_fac) >= cap(a.busy_fac), "level {l}");
        }
    }

    #[test]
    fn floor_is_softer_than_normal() {
        let (f, n) = (*floor(), Profile::of(Difficulty::Normal));
        assert!(f.think > n.think && f.max_cmds < n.max_cmds && f.eng_max < n.eng_max);
        assert!(f.idle_delay > 0 && f.mex_cap > 0 && f.max_land_fac < n.max_land_fac);
    }

    #[test]
    fn diff_is_bounded_and_signed() {
        assert_eq!(diff(0, 0, 10), 0);
        assert!(diff(100, 0, 1) > 980);
        assert!(diff(0, 100, 1) < -980);
        assert_eq!(diff(50, 50, 7), 0);
        assert_eq!(diff(i64::MAX, 0, 1), 999);
    }

    fn adapt_with(samples: &[[Side; 2]]) -> Adapt {
        let mut a = Adapt::default();
        for (i, s) in samples.iter().enumerate() {
            a.samples.push_back(Sample { tick: i as u64 * EVAL_TICKS, s: *s });
        }
        a
    }

    #[test]
    fn lead_follows_the_stronger_side() {
        let strong = Side { inc: 2_000, army: 3_000, dmg: 0, mex: 12, tier: 2, apm: 120, ..Side::default() };
        let weak = Side { inc: 600, army: 500, dmg: 0, mex: 4, tier: 1, apm: 30, ..Side::default() };
        let (_, lead) = adapt_with(&[[strong, weak]; 3]).measure();
        assert!(lead > 400, "{lead}");
        let (_, lead) = adapt_with(&[[weak, strong]; 3]).measure();
        assert!(lead < -400, "{lead}");
        let (parts, lead) = adapt_with(&[[weak, weak]; 3]).measure();
        assert_eq!((parts, lead), ([0; 6], 0));
    }
}
