//! Phase 250: the need model.
//!
//! At every think each arm (land, air, anti-air, static defence, siege, navy, economy,
//! tech) gets a **need**, computed from four inputs:
//! - **what the army has seen of the enemy**, fading with age: a registry of enemy units seen
//!   in sight (the same contacts the threat map gets), with their mass and arm; mobile units
//!   fade faster than structures. Nothing is read of enemy units the army cannot see.
//! - **what its own spending returned**: a returns ledger of mass spent, mass lost and enemy
//!   mass killed per arm. A kill is credited through the shooter: the own unit that hit the
//!   victim last, or, for splash, the own shell that landed where the victim died (the
//!   Phase 205 probe's and `fortress-report --mix`'s rule, here only with the army's own
//!   shells and deaths it saw).
//! - **the map**: whether land reaches the enemy, whether a sea lane does, how far the enemy
//!   is, and how many mass points lie between the two.
//! - **what the economy carries**: mass income is the only scale; every budget is a share of
//!   it.
//!
//! The mass is split across the arms in proportion to need. Factories follow the budget of
//! the arms they serve (one more factory once the budget fills a part of one), land and air
//! factories pick the arm furthest below its share of the army (close calls by weighted
//! chance), and static defence, anti-air and shields are wanted while their arm is short.
//! The formula's weights are data (`data/ai/needs.weights`, one section per weight set:
//! `hard`, `normal`, `fortress`), not code; the profile knob `need` picks the set (0 = off,
//! the rules-45 behaviour).
//!
//! Phase 258, approaches: the places where enemy units met the base or an extractor are
//! remembered as fronts (fog-honest: contacts only; faded like mobile units seen), each with
//! the enemy mass met there against the own mass standing there. Outgunned on an approach,
//! the push waits for more strength, the anti-air and economy needs rise (weights), the
//! defence need follows the enemy mass that keeps coming through it past the static defence
//! standing there (weight), and an outweighed commander falls back instead of charging.
//!
//! Variation: each army draws a leaning per arm at its first think, and close choices are
//! drawn by weighted chance, both from an RNG seeded by the match seed and the army (not the
//! AI's main RNG, so the profiles with `need = 0` play bit-identically).

use super::*;
use crate::fortress_mix;

/// Arms of the split.
pub const ARMS: usize = 8;
pub const LAND: usize = 0;
pub const AIR: usize = 1;
pub const AA: usize = 2;
pub const DEF: usize = 3;
pub const SIEGE: usize = 4;
pub const NAVY: usize = 5;
pub const ECO: usize = 6;
pub const TECH: usize = 7;
pub const ARM_NAMES: [&str; ARMS] = ["land", "air", "anti-air", "defence", "siege", "navy", "eco", "tech"];
/// The arms that hold an army (the rest is economy and tech).
pub const ARMY: [usize; 6] = [LAND, AIR, AA, DEF, SIEGE, NAVY];

/// The weight file, embedded so every lockstep peer of a build plays the same AI.
pub const NEEDS_WEIGHTS: &str = include_str!("../../data/ai/needs.weights");
/// Weight-set names in the order of the profile knob `need` (1, 2, 3).
pub const SETS: [&str; 3] = ["hard", "normal", "fortress"];

macro_rules! need_weights {
    ($($f:ident = $d:expr),* $(,)?) => {
        /// The need formula's weights (`data/ai/needs.weights`). Needs and shares are permille;
        /// times are seconds.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Weights {
            $(pub $f: i64,)*
        }

        impl Default for Weights {
            fn default() -> Self {
                Self { $($f: $d,)* }
            }
        }

        impl Weights {
            /// Every weight name, in declaration order.
            pub const KNOBS: &'static [&'static str] = &[$(stringify!($f)),*];

            pub fn knob(&self, k: &str) -> Option<i64> {
                match k {
                    $(stringify!($f) => Some(self.$f),)*
                    _ => None,
                }
            }

            pub fn set_knob(&mut self, k: &str, v: i64) -> Result<(), String> {
                match k {
                    $(stringify!($f) => {
                        self.$f = v;
                        Ok(())
                    })*
                    _ => Err(format!("unknown need weight '{k}'")),
                }
            }
        }
    };
}

// Defaults are only the fallback for a weight the file does not list; the shipped values are
// in `data/ai/needs.weights`.
need_weights!(
    base_land = 0,
    base_air = 0,
    base_aa = 0,
    base_def = 0,
    base_siege = 0,
    base_navy = 0,
    base_eco = 0,
    base_tech = 0,
    land_vs_land = 0,
    land_vs_siege = 0,
    land_contested = 0,
    land_unreachable = 0,
    def_vs_land = 0,
    def_hit = 0,
    hit_fade_s = 60,
    aa_vs_air = 0,
    aa_vs_fighter = 0,
    siege_vs_def = 0,
    siege_vs_siege = 0,
    navy_vs_navy = 0,
    air_vs_navy = 0,
    air_unreachable = 0,
    air_far = 0,
    air_aa_gain = 0,
    prior_aa = 0,
    prior_mass = 1,
    eco_free = 0,
    fade_mobile_s = 60,
    fade_struct_s = 60,
    returns_gain = 0,
    returns_prior = 1,
    returns_min = 1_000,
    returns_max = 1_000,
    lean = 0,
    close = 0,
    fac_fill = 1_000,
    fac_slack = 1_000,
    army_pad_s = 1,
    aa_static = 0,
    aa_fighter = 0,
    shield_vs_siege = 0,
    shield_vs_air = 0,
    mobile_shield = 0,
    air_first = 0,
    flow_half_s = 120,
    fac_payback_s = 60,
    eco_payback_s = 600,
    land_vs_ratio = 0,
    def_vs_ratio = 0,
    air_aa_ratio = 0,
    ratio_prior = 1,
    fac_press = 0,
    air_lead = 0,
    strike_deny_s = 0,
    strike_hit_moving = 1_000,
    strike_prior = 1,
    def_front = 0,
    aa_front = 0,
    eco_front = 0,
    push_hold = 0,
    front_prior = 1,
    group_cover = 0,
    group_spare = 0,
);

impl Weights {
    /// FNV-1a over every weight (joins the net handshake's AI digest).
    pub fn digest(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for k in Self::KNOBS {
            for b in self.knob(k).unwrap_or(0).to_le_bytes() {
                h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    }
}

/// Parses a weight file: `#` comments, `[set]` sections in the order of [`SETS`] (every set
/// starts from the first section's values), `key = integer` lines.
pub fn parse(src: &str) -> Result<Vec<(String, Weights)>, String> {
    let mut sets: Vec<(String, Weights)> = Vec::new();
    for (n, raw) in src.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let base = sets.first().map(|s| s.1).unwrap_or_default();
            sets.push((name.trim().to_string(), base));
            continue;
        }
        let (k, v) = line.split_once('=').ok_or_else(|| format!("line {}: expected 'key = value'", n + 1))?;
        let (k, v) = (k.trim(), v.trim());
        let val = v.replace('_', "").parse::<i64>().map_err(|_| format!("line {}: '{k}' needs an integer", n + 1))?;
        let Some(last) = sets.last_mut() else {
            return Err(format!("line {}: a weight before the first [set]", n + 1));
        };
        last.1.set_knob(k, val).map_err(|e| format!("line {}: {e}", n + 1))?;
    }
    for name in SETS {
        if !sets.iter().any(|s| s.0 == name) {
            return Err(format!("weight set [{name}] missing"));
        }
    }
    Ok(sets)
}

fn shipped() -> &'static [(String, Weights)] {
    static P: std::sync::OnceLock<Vec<(String, Weights)>> = std::sync::OnceLock::new();
    P.get_or_init(|| parse(NEEDS_WEIGHTS).unwrap_or_else(|e| panic!("data/ai/needs.weights: {e}")))
}

/// The shipped weights for the profile knob `need` (1-based; `None` for 0 or out of range).
pub fn weights(set: i64) -> Option<Weights> {
    let name = SETS.get(usize::try_from(set).ok()?.checked_sub(1)?)?;
    shipped().iter().find(|s| s.0 == *name).map(|s| s.1)
}

/// The weights of `set` from another weight file (`ai-tune` experiments).
pub fn weights_from(src: &str, set: i64) -> Result<Weights, String> {
    let sets = parse(src)?;
    let name = usize::try_from(set)
        .ok()
        .and_then(|s| s.checked_sub(1))
        .and_then(|s| SETS.get(s))
        .ok_or_else(|| format!("weight set {set} (1 hard, 2 normal, 3 fortress)"))?;
    Ok(sets.into_iter().find(|s| s.0 == *name).map(|s| s.1).expect("checked by parse"))
}

/// Digest of every shipped weight set (net handshake).
pub fn digest() -> u64 {
    shipped().iter().fold(0x4e45_4544u64, |h, (n, w)| splitmix(h ^ w.digest() ^ fnv_str(n)))
}

/// The arm a unit type belongs to (`None`: the commander and what fits no arm). One
/// taxonomy with `fortress-report --mix` (its build classes).
pub fn arm_of(t: &UnitType) -> Option<usize> {
    use fortress_mix as m;
    Some(match m::build_class(t, t.role == Role::Engineer) {
        m::B_ECO | m::B_ENG => ECO,
        m::B_FAC => match t.role {
            Role::AirFactory => AIR,
            Role::NavalFactory => NAVY,
            _ => LAND,
        },
        m::B_INTEL => TECH,
        m::B_DEF if m::only_aa(t) => AA,
        m::B_DEF => DEF,
        m::B_SIEGE | m::B_LARTY => SIEGE,
        m::B_LAND | m::B_LSUPP => LAND,
        m::B_LAA => AA,
        m::B_AIR if m::only_aa(t) => AA,
        m::B_AIR => AIR,
        m::B_NAVY => NAVY,
        m::B_EXP => match t.domain {
            NavDomain::Air => AIR,
            NavDomain::Naval => NAVY,
            _ => LAND,
        },
        _ => return None,
    })
}

/// Whether a type counts toward its arm's army (units with weapons or shields, defensive
/// structures), not capital (factories, economy, intel).
fn army_unit(t: &UnitType) -> bool {
    !matches!(t.role, Role::Factory | Role::AirFactory | Role::NavalFactory | Role::Commander | Role::Engineer)
        && (!t.weapons.is_empty() || t.shield_max_hp > 0 || t.ext.intercept_tactical || t.ext.intercept_strategic)
}

/// One enemy unit the army saw.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    arm: usize,
    /// An aircraft that only shoots aircraft (its anti-air counts against the army's air).
    fighter: bool,
    structure: bool,
    mass: i64,
    last: u64,
    pos: (i64, i64),
    /// The own unit that hit it last (read while it was in sight).
    hitter: Option<UnitId>,
    /// Phase 251: its anti-air power when last seen (fighters: they meet any raid).
    aa_power: i64,
    /// Phase 251: mass it makes per second (a producer's kill denies that output).
    made: i64,
}

/// Phase 258: a place where enemy units met the army's base or one of its extractors (an
/// approach that attacks actually came through), with the enemy mass met there (faded like
/// mobile units seen) against the own mass standing there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Front {
    /// Where the enemy stood (mass-weighted, latest sighting).
    pub pos: (i64, i64),
    /// What it threatened: the base start or the extractor.
    pub guard: (i64, i64),
    /// Enemy ground army and aircraft mass met there (faded), and the peak.
    pub ground: i64,
    pub air: i64,
    pub peak: i64,
    /// Own ground army and point defence mass, and own anti-air mass, standing there.
    pub own: i64,
    pub own_aa: i64,
    pub last: u64,
    /// Enemy ground mass that came through here over time (each unit once; faded like
    /// structures seen), the own static defence standing here, and the units counted lately.
    pub traffic: i64,
    pub own_def: i64,
    pub counted: Vec<UnitId>,
    /// Phase 252: enemy ground mass in sight here at the latest think (0: none), and the
    /// ground mass of the latest sighting (what a defender group is sized against while it
    /// walks there through the fog).
    pub now: i64,
    pub met: i64,
}

impl Front {
    /// How far the enemy outguns the army here (permille), on the ground and in the air,
    /// against `prior` mass of evidence.
    pub fn outgunned(&self, prior: i64) -> (i64, i64) {
        let p = prior.max(1);
        (self.ground * 1_000 / (self.ground + self.own + p), self.air * 1_000 / (self.air + self.own_aa + p))
    }

    /// How far the enemy that keeps coming through here outweighs the static defence
    /// standing here (permille), against `prior` mass of evidence.
    pub fn traffic_press(&self, prior: i64) -> i64 {
        self.traffic * 1_000 / (self.traffic + self.own_def + prior.max(1))
    }
}

/// Phase 258: geometry of the fronts (not decisions): sightings this close merge into one
/// front, an extractor this close is what a sighting threatens, own units this far past the
/// line between the guard and the front stand there.
pub(super) const FRONT_MERGE: i64 = 30 * SCALE;
/// Units remembered per front so each counts once toward its traffic (bookkeeping).
const FRONT_COUNTED: usize = 256;
const FRONT_MEX: i64 = 25 * SCALE;
pub(super) const FRONT_OWN: i64 = 20 * SCALE;

/// Mass by arm (whole mass).
pub type ArmMass = [i64; ARMS];

/// Phase 251: strike classes of the per-class returns.
pub const BOMBER: usize = 0;
pub const GUNSHIP: usize = 1;
pub const FIGHTER: usize = 2;

/// Phase 251: what one class of aircraft cost and killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Strike {
    pub spent: i64,
    pub killed: i64,
    pub lost: i64,
    /// Recent spending, kills and losses (milli-mass, decaying with `flow_half_s`).
    pub flow: i64,
    pub kflow: i64,
    pub lflow: i64,
}

/// Phase 251: the strike class of an aircraft type (`None` for anything else).
pub(super) fn strike_class(t: &UnitType) -> Option<usize> {
    if t.domain != NavDomain::Air || t.role != Role::Mobile {
        return None;
    }
    match super::air::air_class(t) {
        super::air::AirClass::Bomber => Some(BOMBER),
        super::air::AirClass::Gunship => Some(GUNSHIP),
        super::air::AirClass::Fighter => Some(FIGHTER),
        _ => None,
    }
}

/// The returns ledger: mass spent (units completed, upgrades by their difference), mass lost
/// and enemy mass killed, per arm, over the whole game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Ledger {
    pub spent: ArmMass,
    pub lost: ArmMass,
    pub killed: ArmMass,
}

/// What the model decided at the last think (for reports and the tools).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Report {
    pub need: ArmMass,
    /// Permille of the mass income per arm.
    pub share: ArmMass,
    /// Enemy mass seen, faded, per arm.
    pub seen: ArmMass,
    /// Own army mass alive per arm.
    pub alive: ArmMass,
    pub ledger: Ledger,
    /// Returns multiplier per arm (permille).
    pub returns: ArmMass,
    pub lean: ArmMass,
    /// Phase 251: an enemy start is reachable by land.
    pub land_reach: bool,
}

/// Phase 250 need-model state of one army.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Needs {
    pub on: bool,
    pub w: Weights,
    rng: u64,
    pub lean: ArmMass,
    seen: BTreeMap<UnitId, Seen>,
    /// Own units at the last think: arm (None: no arm), type, mass, whether it is army.
    own: BTreeMap<UnitId, (Option<usize>, String, i64)>,
    /// Own splash shells in flight `(shooter, aim, reach)` and recent impacts.
    shells: BTreeMap<u32, (UnitId, (i64, i64), i64)>,
    impacts: Vec<(u64, UnitId, (i64, i64), i64)>,
    pub ledger: Ledger,
    /// Recent spending per arm (milli-mass, decaying).
    flow: ArmMass,
    /// Phase 251: recent enemy mass killed per arm (milli-mass, decaying like `flow`).
    kflow: ArmMass,
    /// Phase 251: per strike class (bomber, gunship, fighter): mass spent and enemy mass
    /// killed over the game, and lately (milli-mass, decaying like `flow`).
    pub strike: [Strike; 3],
    /// Arms a producer stands for (a factory of the kind; builders for static defence).
    servable: [bool; ARMS],
    pub need: ArmMass,
    pub share: ArmMass,
    pub seen_mass: ArmMass,
    pub alive: ArmMass,
    pub returns: ArmMass,
    /// Mass of mobile shields alive (part of `alive[DEF]`).
    pub mobile_shield: i64,
    /// Static anti-air / shield mass alive.
    pub static_aa: i64,
    pub static_shield: i64,
    /// Share (permille) of the defence arm that shields should hold.
    pub shield_part: i64,
    /// How far the enemy land army seen outweighs the own ground army (permille).
    pub outnumbered: i64,
    /// Phase 251: an enemy start is reachable by land (read at every think).
    pub land_reach: bool,
    /// Phase 251: anti-air power of the enemy fighters seen, faded like their mass.
    pub fighter_aa: i64,
    last_tick: u64,
    /// Measured output of each factory type the army has or can build (`fac_rate`; the
    /// catalog is fixed, so it is computed once per type).
    rates: BTreeMap<String, i64>,
    /// Phase 258: the approaches attacks came through.
    pub fronts: Vec<Front>,
    /// Phase 258: how far the enemy outguns the army on its worst approach (permille), on
    /// the ground and in the air.
    pub front_press: i64,
    pub front_air: i64,
    /// Phase 258: how far the enemy that keeps coming through an approach outweighs the
    /// static defence there, on the worst approach (permille).
    pub front_def: i64,
}

impl Needs {
    /// The army's leaning: each arm's need times 1000 ± `lean` (permille), drawn once from
    /// the model's own generator.
    fn draw_lean(&mut self) {
        let lean = self.w.lean.max(0);
        for a in 0..ARMS {
            let r = (self.rand() % (2 * lean as u64 + 1)) as i64;
            self.lean[a] = 1_000 + r - lean;
        }
    }

    fn rand(&mut self) -> u64 {
        self.rng = splitmix(self.rng);
        self.rng
    }

    /// Picks an index from `(index, weight)` items: the best, unless others are within the
    /// `close` margin of it, in which case among those by weighted chance.
    pub fn pick(&mut self, items: &[(usize, i64)]) -> Option<usize> {
        let best = items.iter().map(|x| x.1).max()?;
        if best <= 0 {
            return None;
        }
        let floor = best - best * self.w.close / 1_000;
        let near: Vec<(usize, i64)> = items.iter().copied().filter(|x| x.1 > 0 && x.1 >= floor).collect();
        if near.len() == 1 {
            return Some(near[0].0);
        }
        let total: i64 = near.iter().map(|x| x.1).sum();
        let mut r = (self.rand() % total.max(1) as u64) as i64;
        for (i, wgt) in near {
            if r < wgt {
                return Some(i);
            }
            r -= wgt;
        }
        None
    }

    /// Mass the arm's recent spending is short of its share of the recent spending of the
    /// arms that can spend now (a producer stands for them); whole mass, negative: over.
    /// `army_pad_s` seconds of income are added to the total, so some arm is always short.
    /// An arm nobody can build for yet hands its share to the others until one stands.
    pub fn deficit(&self, arm: usize, inc_m_s: i64) -> i64 {
        let open: Vec<usize> = ARMY.iter().copied().filter(|&a| self.servable[a] || a == arm).collect();
        let tot_share: i64 = open.iter().map(|&a| self.share[a]).sum::<i64>().max(1);
        let total: i64 = open.iter().map(|&a| self.flow[a]).sum::<i64>() / 1_000;
        let pad = inc_m_s.max(1) * self.w.army_pad_s;
        self.share[arm] * (total + pad) / tot_share - self.flow[arm] / 1_000
    }

    /// Phase 255: how an arm's recent spending stands against its share of all recent
    /// spending (permille: 1000 at its share, more below it, less above), over every arm that
    /// can spend now; `army_pad_s` seconds of income at the shares are the evidence it starts
    /// from, so an army that has spent nothing stands at 1000 everywhere.
    pub fn arm_ratio(&self, arm: usize, inc_m_s: i64) -> i64 {
        let open = (0..ARMS).filter(|&a| !ARMY.contains(&a) || self.servable[a] || a == arm);
        let (tot_share, total) =
            open.fold((0i64, 0i64), |acc, a| (acc.0 + self.share[a], acc.1 + self.flow[a] / 1_000));
        let tot_share = tot_share.max(1);
        let pad = inc_m_s.max(1) * self.w.army_pad_s.max(1);
        let want = self.share[arm] as i128 * (total + pad) as i128 / tot_share as i128;
        let have = (self.flow[arm] / 1_000) as i128 + self.share[arm] as i128 * pad as i128 / tot_share as i128;
        if want <= 0 {
            return 1;
        }
        ((want * 1_000 / have.max(1)) as i64).max(1)
    }

    /// Phase 255: whether a producer for the arm stands (an arm nobody can build for yet).
    pub fn can_serve(&self, arm: usize) -> bool {
        self.servable[arm]
    }

    pub fn report(&self) -> Report {
        Report {
            need: self.need,
            share: self.share,
            seen: self.seen_mass,
            alive: self.alive,
            ledger: self.ledger,
            returns: self.returns,
            lean: self.lean,
            land_reach: self.land_reach,
        }
    }
}

/// Milli-mass per tick a factory of type `fac` spends building the average of `units` it can
/// build (its build rate against each unit's mass per unit of work). Where the roster names
/// none of them (hand-made factions), the faction's list for that factory kind stands in: a
/// rate of 0 would read as "a factory adds nothing" and the want would run away.
pub(super) fn fac_rate(w: &Skirmish, fac: &str, units: &[String]) -> i64 {
    let cat = w.catalog();
    let Some(ft) = cat.get(fac) else { return 0 };
    let avg = |roster: bool| {
        let (mut sum, mut n) = (0i64, 0i64);
        for id in units {
            if let Some(t) = cat.get(id)
                && t.tier <= ft.tier.max(1)
                && t.build_work > 0
                && t.role == Role::Mobile
                && (!roster || cat.builder_can_produce(fac, id))
            {
                sum += ft.build_rate.max(1) * t.cost_mass / t.build_work;
                n += 1;
            }
        }
        if n == 0 { 0 } else { sum / n }
    };
    match avg(true) {
        0 => avg(false),
        r => r,
    }
}

impl Smart {
    /// Phase 250: the need model's think (no-op with `need` off).
    pub(super) fn need_update(&mut self, v: &View) {
        let set = v.p.need;
        if set <= 0 {
            self.needs.on = false;
            return;
        }
        let w = v.w;
        let tick = v.tick;
        let me = self.army;
        let cat = w.catalog();
        if !self.needs.on {
            self.needs.on = true;
            self.needs.w = self.need_weights.unwrap_or_else(|| weights(set).unwrap_or_default());
            self.needs.rng = splitmix(w.seed() ^ ((me as u64 + 1) << 32) ^ 0x4E45_4544_5345_4544);
            self.needs.draw_lean();
        }
        let n = &mut self.needs;
        let dt = tick.saturating_sub(n.last_tick);
        n.last_tick = tick;
        let wt = n.w;

        // --- own units: spent, lost, alive; recent spending fades ---
        let hl = wt.flow_half_s.max(1) as u64 * TICK_HZ;
        for f in n.flow.iter_mut() {
            *f = decay_i64(*f, dt, hl);
        }
        for f in n.kflow.iter_mut() {
            *f = decay_i64(*f, dt, hl);
        }
        for c in n.strike.iter_mut() {
            c.flow = decay_i64(c.flow, dt, hl);
            c.kflow = decay_i64(c.kflow, dt, hl);
            c.lflow = decay_i64(c.lflow, dt, hl);
        }
        let spent_before = n.ledger.spent;
        let mut own: BTreeMap<UnitId, (Option<usize>, String, i64)> = BTreeMap::new();
        let mut alive = [0i64; ARMS];
        let (mut mshield, mut saa, mut sshield) = (0i64, 0i64, 0i64);
        for u in w.units().filter(|u| u.army == me && u.drone_of.is_none()) {
            let Some(t) = cat.get(&u.type_id) else { continue };
            let arm = arm_of(t);
            let mass = t.cost_mass / SCALE;
            match n.own.get(&u.id) {
                Some((_, ty, _)) if *ty == u.type_id => {}
                Some((_, _, old)) => {
                    if let Some(a) = arm {
                        n.ledger.spent[a] += (mass - old).max(0);
                    }
                }
                None if tick > 1 || u.role != Role::Commander => {
                    if let Some(a) = arm {
                        n.ledger.spent[a] += mass;
                    }
                    if let Some(c) = strike_class(t) {
                        n.strike[c].spent += mass;
                        n.strike[c].flow += mass * 1_000;
                    }
                }
                None => {}
            }
            if let Some(a) = arm
                && army_unit(t)
            {
                alive[a] += mass;
                if a == DEF && t.shield_max_hp > 0 {
                    if t.role.is_structure() {
                        sshield += mass;
                    } else {
                        mshield += mass;
                    }
                }
                if a == AA && t.role.is_structure() {
                    saa += mass;
                }
            }
            own.insert(u.id, (arm, u.type_id.clone(), mass));
        }
        for a in 0..ARMS {
            n.flow[a] += (n.ledger.spent[a] - spent_before[a]) * 1_000;
        }
        for (id, (arm, ty, mass)) in &n.own {
            if !own.contains_key(id)
                && let Some(a) = arm
            {
                n.ledger.lost[*a] += mass;
                if let Some(c) = cat.get(ty).and_then(strike_class) {
                    n.strike[c].lost += mass;
                    n.strike[c].lflow += mass * 1_000;
                }
            }
        }

        // --- own splash shells ---
        let mut live = std::collections::BTreeSet::new();
        for p in w.projectiles().filter(|p| p.army == me && p.splash_radius > 0 && !p.target_air) {
            live.insert(p.id);
            n.shells.entry(p.id).or_insert((p.shooter, (p.target.x, p.target.y), p.splash_radius + 2 * SCALE));
        }
        let gone: Vec<u32> = n.shells.keys().filter(|id| !live.contains(id)).copied().collect();
        for id in gone {
            if let Some((sh, at, r)) = n.shells.remove(&id) {
                n.impacts.push((tick, sh, at, r));
            }
        }
        let window = v.p.think.max(1) * 2 + 3;
        n.impacts.retain(|(t, ..)| tick <= t + window);

        // --- enemy units: seen registry and kills ---
        let tm = self.threat.as_ref().expect("threat map");
        let mut visible = std::collections::BTreeSet::new();
        for c in &v.contacts {
            visible.insert(c.id);
            let Some(u) = w.unit(c.id) else { continue };
            let Some(t) = cat.get(&u.type_id) else { continue };
            let Some(arm) = arm_of(t) else { continue };
            // Unarmed aircraft (scouts, transports) are no air force.
            if c.air && t.weapons.is_empty() {
                continue;
            }
            let hitter = u.last_hit_by_unit().filter(|h| own.contains_key(h) || n.own.contains_key(h));
            let e = n.seen.entry(c.id).or_insert(Seen {
                arm,
                fighter: c.air && fortress_mix::only_aa(t),
                structure: c.structure,
                mass: t.cost_mass / SCALE,
                last: tick,
                pos: c.pos,
                hitter: None,
                aa_power: 0,
                made: 0,
            });
            e.made = (t.mass_per_tick - t.ext.maint_mass_per_tick).max(0) * TICK_HZ as i64 / SCALE;
            e.last = tick;
            e.pos = c.pos;
            e.aa_power = c.power.aa as i64;
            e.arm = arm;
            e.mass = t.cost_mass / SCALE;
            if hitter.is_some() {
                e.hitter = hitter;
            }
        }
        let mut dead: Vec<UnitId> = Vec::new();
        for (id, s) in &n.seen {
            if visible.contains(id) {
                continue;
            }
            // A death the army saw: the place is in sight and the unit is no longer there.
            if s.last + dt >= tick && tm.visibility(s.pos) == ai_threat::VIS_SIGHT && w.unit(*id).is_none() {
                dead.push(*id);
            }
        }
        for id in dead {
            let Some(s) = n.seen.remove(&id) else { continue };
            let shell =
                n.impacts.iter().rev().find(|(_, _, at, r)| d2(s.pos, *at) <= (*r as i128) * (*r as i128)).map(|x| x.1);
            let Some(h) = shell.or(s.hitter) else { continue };
            let by = own.get(&h).or_else(|| n.own.get(&h));
            if let Some(a) = by.and_then(|x| x.0) {
                n.ledger.killed[a] += s.mass;
                n.kflow[a] += s.mass * 1_000;
            }
            // Phase 251: a strike kill is worth what the target model gives it: the mass and
            // what a producer makes over `strike_deny_s`.
            if let Some(c) = by.and_then(|x| cat.get(&x.1)).and_then(strike_class) {
                let val = s.mass + s.made * wt.strike_deny_s;
                n.strike[c].killed += val;
                n.strike[c].kflow += val * 1_000;
            }
        }
        n.own = own;
        // Faded mass seen per arm; forget what faded out.
        let mut seen = [0i64; ARMS];
        let mut fighters = 0i64;
        let mut fighter_aa = 0i64;
        n.seen.retain(|_, s| {
            let hl = if s.structure { wt.fade_struct_s } else { wt.fade_mobile_s }.max(1) as u64 * TICK_HZ;
            let m = ai_threat::decay(s.mass.min(i32::MAX as i64) as i32, tick.saturating_sub(s.last), hl) as i64;
            if m * 20 < s.mass {
                return false;
            }
            seen[s.arm] += m;
            if s.fighter {
                fighters += m;
                fighter_aa += s.aa_power * m / s.mass.max(1);
            }
            true
        });
        n.fighter_aa = fighter_aa;
        // Factory output rates: once per factory type (the catalog does not change).
        let f = v.f;
        let kinds: [(&String, &Vec<String>); 3] =
            [(&f.factory, &f.land_units), (&f.air_factory, &f.air_units), (&f.naval_factory, &f.naval_units)];
        for x in &v.factories {
            let units = match x.role {
                Role::AirFactory => &f.air_units,
                Role::NavalFactory => &f.naval_units,
                _ => &f.land_units,
            };
            if !n.rates.contains_key(&x.type_id) {
                n.rates.insert(x.type_id.clone(), fac_rate(w, &x.type_id, units));
            }
        }
        for (ty, units) in kinds {
            if !n.rates.contains_key(ty) {
                n.rates.insert(ty.clone(), fac_rate(w, ty, units));
            }
        }
        let has_role = |r: Role| v.factories.iter().any(|f| f.role == r);
        let land_fac = has_role(Role::Factory);
        n.servable = [false; ARMS];
        n.servable[LAND] = land_fac;
        n.servable[SIEGE] = land_fac;
        n.servable[AIR] = has_role(Role::AirFactory);
        n.servable[AA] = land_fac || n.servable[AIR];
        n.servable[NAVY] = has_role(Role::NavalFactory);
        n.servable[DEF] = !v.engineers.is_empty() || v.acu.is_some();
        n.alive = alive;
        n.mobile_shield = mshield;
        n.static_aa = saa;
        n.static_shield = sshield;
        n.seen_mass = seen;

        // --- returns ---
        let mut ret = [1_000i64; ARMS];
        for a in 0..ARMS {
            let k = n.ledger.killed[a] + wt.returns_prior;
            let s = n.ledger.spent[a] + wt.returns_prior;
            let r = k * 1_000 / s.max(1);
            ret[a] = (1_000 + wt.returns_gain * (r - 1_000) / 1_000).clamp(wt.returns_min, wt.returns_max);
        }
        n.returns = ret;

        // --- map ---
        let land_reach = !self.land_locked_any(v);
        let sea = self.naval_reach(v);
        let (far, contested) = self.map_terms(v);

        // --- Phase 258: approaches ---
        let (press, air_press) = if self.fronts_on() { self.front_update(v, dt) } else { (0, 0) };

        // --- needs ---
        let e_tot: i64 = ARMY.iter().map(|&a| seen[a]).sum::<i64>() + wt.prior_mass.max(1);
        let frac = |m: i64| m * 1_000 / e_tot;
        let strike = (seen[AIR]).max(0);
        let enemy_aa = seen[AA];
        let mut need = [0i64; ARMS];
        // Outnumbered on the ground: the enemy's land army seen against the own one (0..1000).
        let own_ground = alive[LAND] + alive[SIEGE] + alive[DEF];
        let outnumbered = seen[LAND] * 1_000 / (seen[LAND] + own_ground + wt.ratio_prior.max(1));
        // Land: what it fights, more where mass points are contested; little without a road.
        need[LAND] = wt.base_land
            + wt.land_vs_ratio * outnumbered / 1_000
            + wt.land_vs_land * frac(seen[LAND]) / 1_000
            + wt.land_vs_siege * frac(seen[SIEGE]) / 1_000
            + wt.land_contested * contested / 1_000;
        if !land_reach {
            need[LAND] = need[LAND] * wt.land_unreachable / 1_000;
        }
        // Air: cut by the anti-air seen against a prior while little is known; more on far
        // and water maps and where land does not reach.
        let aa_frac = (enemy_aa * 1_000 + wt.prior_aa * wt.prior_mass) / e_tot;
        // ... and against the own air force: anti-air seen per own aircraft mass.
        let own_air_mass = alive[AIR] + self.needs.flow[AIR] / 1_000;
        let aa_ratio = enemy_aa * 1_000 / (enemy_aa + own_air_mass + wt.prior_mass.max(1));
        let air_mult =
            (1_000 + wt.air_aa_gain * (wt.prior_aa - aa_frac) / 1_000 - wt.air_aa_ratio * aa_ratio / 1_000).max(0);
        need[AIR] = (wt.base_air * air_mult / 1_000) * (1_000 + wt.air_far * (far - 500) / 1_000).max(0) / 1_000
            + wt.air_vs_navy * frac(seen[NAVY]) / 1_000
            + if land_reach { 0 } else { wt.air_unreachable };
        // Anti-air: the enemy's strike aircraft, its fighters while the army flies.
        let own_air = alive[AIR] > 0;
        need[AA] = wt.base_aa
            + wt.aa_vs_air * frac(strike) / 1_000
            + if own_air { wt.aa_vs_fighter * frac(fighters) / 1_000 } else { 0 };
        // Static defence: the enemy's land army, and recent hits on the base.
        let hit = if self.base_hit_tick > 0 {
            let hl = wt.hit_fade_s.max(1) as u64 * TICK_HZ;
            ai_threat::decay(1_000, tick.saturating_sub(self.base_hit_tick), hl) as i64
        } else {
            0
        };
        need[DEF] = wt.base_def
            + wt.def_vs_land * frac(seen[LAND]) / 1_000
            + wt.def_vs_ratio * outnumbered / 1_000
            + wt.def_hit * hit / 1_000;
        // Siege: the enemy's static defence, and its artillery (counter-battery).
        need[SIEGE] =
            wt.base_siege + wt.siege_vs_def * frac(seen[DEF]) / 1_000 + wt.siege_vs_siege * frac(seen[SIEGE]) / 1_000;
        // Navy: only with a sea lane.
        need[NAVY] = if sea { wt.base_navy + wt.navy_vs_navy * frac(seen[NAVY]) / 1_000 } else { 0 };
        need[ECO] = wt.base_eco + wt.eco_free * self.free_mex_frac(v) / 1_000;
        // Phase 258: static defence where the enemy keeps coming through an approach past
        // the defence standing there (it pays back over the attacks that repeat), anti-air
        // against the aircraft met there, the economy while outgunned at home; nothing while
        // no attack came.
        need[DEF] += wt.def_front * self.needs.front_def / 1_000;
        need[AA] += wt.aa_front * air_press / 1_000;
        need[ECO] += wt.eco_front * press / 1_000;
        need[TECH] = wt.base_tech;
        for a in 0..ARMS {
            need[a] = need[a].max(0) * n_lean(&self.needs, a) / 1_000;
            if ARMY.contains(&a) {
                need[a] = need[a] * ret[a] / 1_000;
            }
        }
        // Phase 251: air leads while it pays. The strike aircraft's recent return (enemy
        // mass killed per mass spent lately, not bounded) against the land army's: the part
        // by which air returns more claims the land need times `air_lead`. No band and no
        // cap: when raids stop paying the term falls back to nothing.
        if !self.pre251 && !self.pre255 {
            let lead = self.air_lead(need[LAND]);
            need[AIR] += lead;
            // ... and shrinks below break-even in proportion (no floor).
            let r = self.strike_return();
            if r < 1_000 {
                need[AIR] = need[AIR] * r / 1_000;
            }
        }
        let n = &mut self.needs;
        n.need = need;
        n.front_press = press;
        n.front_air = air_press;
        n.outnumbered = outnumbered;
        n.land_reach = land_reach;
        let tot: i64 = need.iter().sum::<i64>().max(1);
        for a in 0..ARMS {
            n.share[a] = need[a] * 1_000 / tot;
        }
        // Shields: the part of the defence arm that answers artillery and aircraft.
        n.shield_part =
            ((wt.shield_vs_siege * frac(seen[SIEGE]) + wt.shield_vs_air * frac(strike)) / 1_000).clamp(0, 1_000);
    }

    /// Phase 258: the approach model is on (need model on, not a pre-258 contestant).
    pub(super) fn fronts_on(&self) -> bool {
        self.needs.on && !self.pre251 && !self.pre255 && !self.pre258
    }

    /// Phase 258: updates the fronts from the enemy units in sight at the base (within
    /// `DEFEND_RADIUS` of the start) or at an own extractor, fades them like mobile units
    /// seen, measures the own mass standing at each, and returns how far the enemy outguns
    /// the army on its worst approach (ground, air; permille). Fog-honest: only contacts.
    fn front_update(&mut self, v: &View, dt: u64) -> (i64, i64) {
        let w = v.w;
        let cat = w.catalog();
        let me = self.army;
        let wt = self.needs.w;
        let tick = v.tick;
        let hl = wt.fade_mobile_s.max(1) as u64 * TICK_HZ;
        let mexes: Vec<(i64, i64)> = w
            .units()
            .filter(|u| u.army == me && u.alive && u.role == Role::Extractor)
            .map(|u| (u.pos.x, u.pos.y))
            .collect();
        let pd_tier = cat.get(&v.f.point_defense).map_or(1, |t| i64::from(t.tier));
        let fronts = &mut self.needs.fronts;
        let hl_s = wt.fade_struct_s.max(1) as u64 * TICK_HZ;
        for f in fronts.iter_mut() {
            f.ground = decay_i64(f.ground, dt, hl);
            f.air = decay_i64(f.air, dt, hl);
            f.traffic = decay_i64(f.traffic, dt, hl_s);
        }
        // This think's sightings per front: (ground, air, x * mass, y * mass).
        let mut acc: Vec<(i64, i64, i128, i128)> = vec![(0, 0, 0, 0); fronts.len()];
        for c in &v.contacts {
            if c.structure || matches!(c.role, Role::Engineer) {
                continue;
            }
            let armed = if c.air { c.power.surface > 0 } else { c.power.surface > 0 || c.role == Role::Commander };
            if !armed {
                continue;
            }
            let Some(t) = w.unit(c.id).and_then(|u| cat.get(&u.type_id)) else { continue };
            let mass = t.cost_mass / SCALE;
            let guard = if d2(c.pos, v.start) <= sq(DEFEND_RADIUS) {
                v.start
            } else if let Some(m) =
                mexes.iter().copied().filter(|m| d2(c.pos, *m) <= sq(FRONT_MEX)).min_by_key(|m| d2(c.pos, *m))
            {
                m
            } else {
                continue;
            };
            let i = match fronts.iter().position(|f| f.guard == guard && d2(f.pos, c.pos) <= sq(FRONT_MERGE)) {
                Some(i) => i,
                None => {
                    fronts.push(Front {
                        pos: c.pos,
                        guard,
                        ground: 0,
                        air: 0,
                        peak: 0,
                        own: 0,
                        own_aa: 0,
                        last: tick,
                        traffic: 0,
                        own_def: 0,
                        counted: Vec::new(),
                        now: 0,
                        met: 0,
                    });
                    acc.push((0, 0, 0, 0));
                    fronts.len() - 1
                }
            };
            let a = &mut acc[i];
            if c.air {
                a.1 += mass;
            } else {
                a.0 += mass;
                let f = &mut fronts[i];
                if !f.counted.contains(&c.id) {
                    // Counted by how well the point defence the army builds matches it: in
                    // full up to its tier, by the square of the tier ratio above (a tier-1
                    // tower does not stop tier-3 tanks; it does stop a tier-1 rush).
                    let (pt, ut) = (pd_tier.max(1), i64::from(c.tier.max(1)));
                    f.traffic += if ut <= pt { mass } else { mass * pt * pt / (ut * ut) };
                    f.counted.push(c.id);
                    if f.counted.len() > FRONT_COUNTED {
                        f.counted.remove(0);
                    }
                }
            }
            a.2 += c.pos.0 as i128 * mass as i128;
            a.3 += c.pos.1 as i128 * mass as i128;
        }
        for (f, a) in fronts.iter_mut().zip(&acc) {
            let m = (a.0 + a.1) as i128;
            if m > 0 {
                f.pos = ((a.2 / m) as i64, (a.3 / m) as i64);
                f.last = tick;
            }
            f.ground = f.ground.max(a.0);
            f.air = f.air.max(a.1);
            f.now = a.0;
            if a.0 > 0 {
                f.met = a.0;
            }
            f.peak = f.peak.max(f.ground + f.air);
        }
        // Forgotten once faded to a twentieth of the most met there (and of the traffic).
        fronts.retain(|f| f.peak > 0 && ((f.ground + f.air) * 20 >= f.peak || f.traffic * 20 >= f.peak));
        // Own mass standing at each front: ground army and defences (ground), anti-air.
        for f in fronts.iter_mut() {
            f.own = 0;
            f.own_aa = 0;
            f.own_def = 0;
        }
        if !fronts.is_empty() {
            for u in w.units().filter(|u| u.army == me && u.alive && u.drone_of.is_none()) {
                if matches!(u.role, Role::Engineer | Role::Commander) {
                    continue;
                }
                let Some(t) = cat.get(&u.type_id) else { continue };
                if !army_unit(t) {
                    continue;
                }
                let aa_only = fortress_mix::only_aa(t);
                if u.domain == NavDomain::Air && !aa_only {
                    continue;
                }
                let mass = t.cost_mass / SCALE;
                let p = (u.pos.x, u.pos.y);
                for f in fronts.iter_mut() {
                    let mid = ((f.guard.0 + f.pos.0) / 2, (f.guard.1 + f.pos.1) / 2);
                    let r = dist(f.guard, f.pos) / 2 + FRONT_OWN;
                    if d2(p, mid) <= sq(r) {
                        if aa_only {
                            f.own_aa += mass;
                        } else {
                            f.own += mass;
                            if u.role.is_structure() {
                                f.own_def += mass;
                            }
                        }
                    }
                }
            }
        }
        let prior = wt.front_prior;
        self.needs.front_def = fronts.iter().map(|f| f.traffic_press(prior)).max().unwrap_or(0);
        fronts.iter().map(|f| f.outgunned(prior)).fold((0, 0), |a, o| (a.0.max(o.0), a.1.max(o.1)))
    }

    /// Phase 258: where an overmatched commander at `ap` falls back to from the intruder at
    /// `ip`: of the army's centre (`army`), the rally point, the start, the own point
    /// defences and the point straight away from the intruder, the one where the own
    /// strength most outweighs the enemy's (the threat map), not on the intruder.
    pub(super) fn acu_refuge(&self, v: &View, ap: (i64, i64), ip: (i64, i64), army: (i64, i64)) -> (i64, i64) {
        let tm = self.tm();
        let away = clamp_map(v.w, toward(ap, (2 * ap.0 - ip.0, 2 * ap.1 - ip.1), 40 * SCALE));
        let mut cands = vec![army, v.gather, v.start, away];
        cands.extend(
            v.w.units()
                .filter(|u| u.army == self.army && u.alive && u.role == Role::PointDefense)
                .map(|u| (u.pos.x, u.pos.y)),
        );
        let r = FRONT_OWN;
        cands
            .into_iter()
            .filter(|c| d2(*c, ip) > sq(FRONT_MERGE))
            .map(|c| (tm.sum(&tm.ally, c, r) - tm.surface_threat(c, r), std::cmp::Reverse(d2(c, ap)), c))
            .max()
            .map_or(army, |x| x.2)
    }

    /// Phase 258: the enemy around the intruder at `ip` outweighs the own strength there
    /// with the commander `acu` added (threat map; `FRONT_MERGE` around it).
    pub(super) fn acu_outweighed(&self, ip: (i64, i64), acu: &Unit) -> bool {
        let tm = self.tm();
        let own = tm.sum(&tm.ally, ip, FRONT_MERGE) + i64::from(ai_threat::unit_power(acu).surface);
        tm.surface_threat(ip, FRONT_MERGE) > own
    }

    /// Phase 258: the push's strength need against its target, times this (permille): more
    /// while an approach at home is outgunned.
    pub(super) fn push_hold(&self) -> i64 {
        if !self.fronts_on() {
            return 1_000;
        }
        1_000 + self.needs.w.push_hold * self.needs.front_press / 1_000
    }

    /// Phase 251: recent return of the strike aircraft (permille): enemy mass they killed
    /// lately per mass of them lost lately (faded with `flow_half_s`), against
    /// `strike_prior` of evidence at break-even. Aircraft still flying are not a cost yet:
    /// measured per mass spent, a wing that lost nothing read below break-even while its
    /// first runs were under way.
    pub(super) fn strike_return(&self) -> i64 {
        let n = &self.needs;
        let prior = n.w.strike_prior.max(1);
        let (mut k, mut l) = (0i64, 0i64);
        for c in [BOMBER, GUNSHIP] {
            k += n.strike[c].kflow;
            l += n.strike[c].lflow;
        }
        (k / 1_000 + prior) * 1_000 / (l / 1_000 + prior)
    }

    /// Phase 251: recent return (permille, as [`Self::strike_return`]) of one strike class.
    pub(super) fn class_return(&self, c: usize) -> i64 {
        let n = &self.needs;
        let prior = n.w.strike_prior.max(1);
        (n.strike[c].kflow / 1_000 + prior) * 1_000 / (n.strike[c].lflow / 1_000 + prior)
    }

    /// Phase 251: the air need claimed from land while the strike aircraft pay back (their
    /// recent return above break-even): `land_need` (after its leaning and returns) times
    /// the part they return above their losses, times `air_lead`. (Measured against the land
    /// army's own return instead, air led against heavy anti-air too: the land ledger counts
    /// factories and the standing army as spent, so it reads 0.1-0.3 even in won games.)
    fn air_lead(&self, land_need: i64) -> i64 {
        let r = self.strike_return();
        if r <= 1_000 {
            return 0;
        }
        land_need * (r - 1_000) / 1_000 * self.needs.w.air_lead / 1_000
    }

    /// Phase 250: no enemy start is reachable by land (`land_locked` needs a charted sea).
    fn land_locked_any(&self, v: &View) -> bool {
        !v.enemy_starts.is_empty()
            && self.land.as_ref().is_some_and(|r| v.enemy_starts.iter().all(|(_, s)| !r.near_world(*s, ISLAND_REACH)))
    }

    /// Phase 250: a sea lane reaches an enemy (charted lanes, or the naval reach found at the
    /// first think).
    pub(super) fn naval_reach(&self, v: &View) -> bool {
        self.naval_home.is_some()
            && (self.sea_lane(v).is_some() || (self.sea.is_none() && !self.naval_enemy.is_empty()))
    }

    /// Phase 250 map terms (permille): how far the focus enemy is against the map's
    /// diagonal, and the share of mass points about as close to an enemy as to us.
    fn map_terms(&self, v: &View) -> (i64, i64) {
        let (mw, mh) = v.w.size();
        let diag = isqrt((mw as i128) * (mw as i128) + (mh as i128) * (mh as i128)).max(1);
        let far = v.focus.map(|f| dist(v.start, f.1) * 1_000 / diag).unwrap_or(500);
        let pts = v.w.mass_points();
        if pts.is_empty() || v.enemy_starts.is_empty() {
            return (far, 0);
        }
        let contested = pts
            .iter()
            .filter(|m| {
                let mine = dist(**m, v.start);
                let theirs = v.enemy_starts.iter().map(|e| dist(**m, e.1)).min().unwrap_or(i64::MAX);
                (mine - theirs).abs() * 4 <= mine.max(theirs)
            })
            .count() as i64;
        (far, contested * 1_000 / pts.len() as i64)
    }

    /// Phase 250: share (permille) of the reachable mass points not yet taken by the army.
    fn free_mex_frac(&self, v: &View) -> i64 {
        let pts = v.w.mass_points().len() as i64;
        if pts == 0 {
            return 0;
        }
        self.free_mex_count(v) as i64 * 1_000 / pts
    }

    /// Phase 250: factories of `role` the arms they serve ask for: one more once the arms'
    /// budget (their share of the mass income, with slack) is above what the standing
    /// factories spend by a part (`fac_fill`) of a new one. Never fewer than stand.
    fn need_factories(&self, v: &View, role: Role, arms_share: i64) -> u32 {
        let (w, f) = (v.w, v.f);
        let wt = self.needs.w;
        let (fac_type, units): (&str, &Vec<String>) = match role {
            Role::AirFactory => (&f.air_factory, &f.air_units),
            Role::NavalFactory => (&f.naval_factory, &f.naval_units),
            _ => (&f.factory, &f.land_units),
        };
        let rate = |ty: &str| self.needs.rates.get(ty).copied().unwrap_or_else(|| fac_rate(w, ty, units));
        let rate_new = rate(fac_type).max(1);
        let cap: i64 = v
            .factories
            .iter()
            .filter(|x| x.role == role)
            .map(|x| {
                let r = rate(&x.type_id);
                if r > 0 { r } else { rate_new }
            })
            .sum::<i64>()
            + (v.planned[role.code() as usize] as i64) * rate_new;
        let count = v.count(role);
        // Outnumbered on the ground, the factories claim more of the stalled mass.
        let slack = wt.fac_slack + wt.fac_press * self.needs.outnumbered / 1_000;
        let budget = v.inc_m.max(0) * arms_share / 1_000 * slack / 1_000;
        if budget <= cap {
            return count;
        }
        // A new factory pays for itself: its arms' spare budget must cover its own mass within
        // `fac_payback_s` (the sunk cost keeps a factory from being wanted on a whim).
        let fac_cost = w.catalog().get(fac_type).map(|t| t.cost_mass).unwrap_or(0);
        let spare = budget - cap;
        if spare * (wt.fac_payback_s.max(1) * TICK_HZ as i64) < fac_cost {
            return count;
        }
        let extra = spare * 1_000 / rate_new;
        let more = extra / 1_000 + i64::from(extra % 1_000 >= wt.fac_fill);
        count + more as u32
    }

    /// Phase 250 wants from the split: land / air / naval factories, point defence, static
    /// anti-air and shields.
    pub(super) fn need_wants(&self, v: &View, want: &mut Wants) {
        let (w, f, p) = (v.w, v.f, v.p);
        let n = &self.needs;
        let wt = n.w;
        let inc = v.inc_m_s();
        let lands = v.count(Role::Factory);
        let air_ok = p.air && has(w, &f.air_factory) && lands >= 1;
        let aa_mobile = n.share[AA] * (1_000 - wt.aa_static) / 1_000;
        let fighters = if air_ok { wt.aa_fighter } else { 0 };
        // Factories serve the army arms: their budgets are shares of the army's part of the
        // split (the engineers spend on economy and tech on their own).
        let army: i64 = ARMY.iter().map(|&a| n.share[a]).sum::<i64>().max(1);
        let rel = |x: i64| x * 1_000 / army;
        let land_share = rel(n.share[LAND] + n.share[SIEGE] + aa_mobile * (1_000 - fighters) / 1_000);
        let air_share = rel(n.share[AIR] + aa_mobile * fighters / 1_000);
        // A land factory always stands: it makes the engineers.
        want.land = self.need_factories(v, Role::Factory, land_share).max(1);
        want.air = if air_ok { self.need_factories(v, Role::AirFactory, air_share) } else { 0 };
        want.naval = if p.naval && has(w, &f.naval_factory) && lands >= 1 && self.naval_reach(v) {
            self.need_factories(v, Role::NavalFactory, rel(n.share[NAVY]))
        } else {
            0
        };
        // Floating mass: one more factory for the group of arms furthest below its share. Not
        // while the mass floats because power is short: a factory would only stall too.
        if v.mass_float() && !v.energy_emergency() {
            let short = |arms: &[usize]| arms.iter().map(|&a| n.deficit(a, inc).max(0)).sum::<i64>();
            let mut groups: Vec<(i64, u8)> = vec![(short(&[LAND, SIEGE]), 0)];
            if air_ok {
                groups.push((short(&[AIR]), 1));
            }
            if want.naval > 0 || v.count(Role::NavalFactory) > 0 {
                groups.push((short(&[NAVY]), 2));
            }
            if let Some((_, g)) = groups.into_iter().max_by_key(|x| (x.0, std::cmp::Reverse(x.1))) {
                match g {
                    0 if v.count(Role::Factory) >= want.land => want.land += 1,
                    1 if v.count(Role::AirFactory) >= want.air => want.air += 1,
                    2 if v.count(Role::NavalFactory) >= want.naval => want.naval += 1,
                    _ => {}
                }
            }
        }
        // Static answers: as many more as the arm's recent spending is short of its share
        // (a part `fac_fill` of one counts as one); shields hold their part of the defence
        // arm, static anti-air its part of the anti-air arm, by what stands.
        let cost = |ty: &str| w.catalog().get(ty).map(|t| t.cost_mass / SCALE).unwrap_or(i64::MAX / 4).max(1);
        let more = |short: i64, ty: &str| -> u32 {
            if short <= 0 {
                return 0;
            }
            let c = cost(ty);
            (short / c + i64::from(short % c >= c * wt.fac_fill / 1_000)) as u32
        };
        let def_short = n.deficit(DEF, inc);
        let aa_short = n.deficit(AA, inc);
        let def_alive = n.alive[DEF].max(1);
        let shields_low = n.static_shield * 1_000 < def_alive * n.shield_part;
        if has(w, &f.point_defense) {
            let pd_part = if shields_low { 1_000 - n.shield_part } else { 1_000 };
            want.pd = v.count(Role::PointDefense) + more(def_short * pd_part / 1_000, &f.point_defense);
        }
        if has(w, &f.anti_air) {
            let static_low = n.static_aa * 1_000 < n.alive[AA].max(1) * wt.aa_static || n.alive[AA] == 0;
            want.aa = v.count(Role::AntiAir) + if static_low { more(aa_short, &f.anti_air) } else { 0 };
        }
        if has(w, &f.shield) {
            let sh = if shields_low { more(def_short * n.shield_part / 1_000, &f.shield).min(1) } else { 0 };
            want.shield = v.count(Role::Shield) + sh;
        }
    }

    /// Phase 251: whether the air factory `fac` should go up a tier: the air arms (strike
    /// aircraft and the fighter part of anti-air) are given more mass than the standing air
    /// factories could spend even with `fac` at the next tier, whose units take more mass per
    /// tick of build (the same budget [`Self::need_wants`] gives the air factories).
    pub(super) fn need_air_tier_up(&self, v: &View, fac: &Unit) -> bool {
        let n = &self.needs;
        let wt = n.w;
        let (w, f) = (v.w, v.f);
        let Some(next) = upgrade_target(w, fac) else { return false };
        let army: i64 = ARMY.iter().map(|&a| n.share[a]).sum::<i64>().max(1);
        let aa_mobile = n.share[AA] * (1_000 - wt.aa_static) / 1_000;
        let air_share = (n.share[AIR] + aa_mobile * wt.aa_fighter / 1_000) * 1_000 / army;
        let rate = |ty: &str| n.rates.get(ty).copied().unwrap_or_else(|| fac_rate(w, ty, &f.air_units));
        let cap: i64 = v.factories.iter().filter(|x| x.role == Role::AirFactory).map(|x| rate(&x.type_id)).sum();
        let after = cap - rate(&fac.type_id) + fac_rate(w, &next, &f.air_units);
        let slack = wt.fac_slack + wt.fac_press * n.outnumbered / 1_000;
        let budget = v.inc_m.max(0) * air_share / 1_000 * slack / 1_000;
        cap > 0 && budget >= after
    }

    /// Phase 250: the air war is open once the split asks for an air factory.
    pub(super) fn need_note(&mut self, v: &View) {
        if !self.needs.on {
            return;
        }
        // The air war is open once the split asks for an air factory (Phase 205's gate).
        if v.want.air > 0 && self.air.open.is_none() {
            self.air.open = Some(v.tick);
        }
    }

    /// Phase 250: whether a naval factory should start another ship (the navy arm is short
    /// of its share, or the mass floats).
    pub(super) fn need_navy_short(&self, v: &View) -> bool {
        v.mass_float() || self.needs.deficit(NAVY, v.inc_m_s()) > 0
    }

    /// Phase 250: the arms a land (or air) factory serves now, with how far each is below
    /// its share (whole mass; only those short).
    pub(super) fn need_arms_short(&self, v: &View, arms: &[usize]) -> Vec<(usize, i64)> {
        let inc = v.inc_m_s();
        arms.iter().map(|&a| (a, self.needs.deficit(a, inc))).filter(|x| x.1 > 0).collect()
    }
}

/// `ai_threat::decay` on 64-bit values.
pub(super) fn decay_i64(v: i64, dt: u64, half_life: u64) -> i64 {
    if v <= 0 || dt == 0 {
        return v.max(0);
    }
    let halvings = dt / half_life.max(1);
    if halvings >= 63 {
        return 0;
    }
    let x = v >> halvings;
    x - x * (dt % half_life.max(1)) as i64 / (2 * half_life.max(1) as i64)
}

fn n_lean(n: &Needs, a: usize) -> i64 {
    if n.lean[a] == 0 { 1_000 } else { n.lean[a] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn front(ground: i64, own: i64, traffic: i64, own_def: i64) -> Front {
        Front {
            pos: (60 * SCALE, 0),
            guard: (0, 0),
            ground,
            air: 0,
            peak: ground,
            own,
            own_aa: 0,
            last: 0,
            traffic,
            own_def,
            counted: Vec::new(),
            now: 0,
            met: 0,
        }
    }

    /// Phase 258: an approach is outgunned by the enemy mass met there against the own mass
    /// standing there (with a prior), keeps asking for static defence while the enemy keeps
    /// coming past the defence standing there.
    #[test]
    fn fronts_weigh_the_enemy_met_against_what_stands_there() {
        let prior = 300;
        assert_eq!(front(0, 500, 0, 0).outgunned(prior).0, 0, "nothing met: not outgunned");
        let weak = front(1_000, 200, 0, 0).outgunned(prior).0;
        let held = front(1_000, 2_000, 0, 0).outgunned(prior).0;
        assert!(weak > 500 && held < 400, "{weak} {held}");
        let open = front(0, 0, 2_000, 0).traffic_press(prior);
        let walled = front(0, 0, 2_000, 4_000).traffic_press(prior);
        assert!(open > 800 && walled < 400, "{open} {walled}");
    }

    #[test]
    fn shipped_weights_parse_and_sets_differ() {
        let h = weights(1).expect("hard");
        let n = weights(2).expect("normal");
        let f = weights(3).expect("fortress");
        assert!(weights(0).is_none() && weights(4).is_none());
        assert_ne!(h, n);
        assert_ne!(h, f);
        assert!(h.base_land > 0 && h.base_air > 0, "{h:?}");
        assert!(f.base_def > h.base_def, "the fortress set leans on static defence");
        // Phase 252: the army groups are data; 0 would turn them off (the rules-49 switch).
        assert!(Weights::KNOBS.contains(&"group_cover"));
        assert_eq!(Weights::default().group_cover, 0, "groups off unless a set asks for them");
        assert!(parse("base_land = 1\n").is_err(), "a weight before the first set");
        assert!(parse("[hard]\nnope = 1\n[normal]\n[fortress]\n").is_err());
    }

    #[test]
    fn leaning_is_seeded_and_bounded() {
        let draw = |seed: u64| {
            let mut n = Needs { w: weights(1).unwrap(), rng: splitmix(seed), ..Default::default() };
            n.draw_lean();
            n.lean
        };
        let w = weights(1).unwrap();
        assert_eq!(draw(5), draw(5), "same seed, same leaning (lockstep, replays)");
        assert_ne!(draw(5), draw(6), "another seed leans another way");
        for l in draw(9) {
            assert!((1_000 - w.lean..=1_000 + w.lean).contains(&l), "{l}");
        }
    }

    /// Phase 255: an arm stands at 1000 with nothing spent, above it while it spends less
    /// than its share, below while it spends more.
    #[test]
    fn arm_ratio_follows_spending_against_share() {
        let mut n = Needs { w: weights(1).unwrap(), ..Default::default() };
        n.servable = [true; ARMS];
        n.share = [400, 100, 50, 50, 50, 50, 250, 50];
        for a in 0..ARMS {
            assert_eq!(n.arm_ratio(a, 20), 1_000, "arm {a}");
        }
        n.flow[ECO] = 2_000_000;
        n.flow[LAND] = 500_000;
        assert!(n.arm_ratio(ECO, 20) < 1_000, "economy over its share");
        assert!(n.arm_ratio(LAND, 20) > 1_000 && n.arm_ratio(AIR, 20) > 1_000, "the army short of its share");
        n.share[TECH] = 0;
        assert_eq!(n.arm_ratio(TECH, 20), 1, "an arm without a share returns least");
    }

    #[test]
    fn close_choices_are_drawn_and_clear_ones_are_not() {
        let mut n = Needs { w: Weights { close: 200, ..Weights::default() }, rng: 7, ..Default::default() };
        let mut got = [0u32; 3];
        for _ in 0..300 {
            got[n.pick(&[(0, 1_000), (1, 900), (2, 100)]).unwrap()] += 1;
        }
        assert!(got[0] > 0 && got[1] > 0, "{got:?}");
        assert_eq!(got[2], 0, "{got:?}");
        assert_eq!(n.pick(&[(0, 0), (1, -5)]), None);
    }
}
