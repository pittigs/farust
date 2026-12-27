//! Phase 199: the Fortress AI — a fortress builder ("turtle") that is dangerous on the attack.
//!
//! Runs only for [`Difficulty::Fortress`] (the `fort` layer of the brain is `None` for every
//! other level, so their games are bit-identical). It plays the tuned `hard` economy and
//! tech (its profile is `data/ai/fortress.profile`, knobs over `hard`) and adds:
//!
//! - **Planned rings.** On the first think it walks the shortest land path from every enemy
//!   start to its own start (A* on the land grid) and puts an *outer firebase* where that
//!   path crosses the outer radius (the choke the enemy actually comes through) and an
//!   *inner gate* where it crosses the inner radius; a *core* group covers the high-value
//!   structures. Directions it is really attacked from that no approach covers become new
//!   approaches, and every hit re-weights the approach it came through.
//! - **Composition by tech.** Each group has a template (T1 point defence + anti-air + walls
//!   in front; T2 point defence, flak, tactical missile defence, artillery, shields, a
//!   launcher on the main approach; T3 anti-air, point defence, heavy shields; torpedo
//!   defence and sonar on a water approach; an engineering station and a stealth field in
//!   the core). Slots open as the tech and the income arrive; types are found in the
//!   faction's roster by role, tier and FA categories, so content factions work too.
//! - **Outposts.** Extractor clusters away from the base get a small defended outpost.
//! - **A crew.** From 4:00 (earlier only when attacked) a few engineers (more with income,
//!   the best tier first) take their orders from here: rebuild lost defences first, repair
//!   damaged ones, build the next open slot, assist each other, reclaim the wrecks in front
//!   of the walls. A site under enemy threat waits; an order whose builder died or fled
//!   waits 90 s before it is tried again.
//! - **Budget.** Defence spending follows [`share_pct`]: a share of the mass income
//!   (`fortress.share_*` knobs) that rises when attacked and falls in calm. How many new
//!   defences may be under construction at once grows with income, halves in a mass stall
//!   and drops to one while a factory upgrade needs the mass.
//! - **Siege creep.** From T2 the crew builds forward firebases (shield, artillery, point
//!   defence, flak, launcher, radar) on the approach path within artillery range of known
//!   enemy structures; the army's rally moves to the newest firebase (a standing escort).
//! - **Pushes.** The army gathers behind the walls. It attacks when the brain's own
//!   power-vs-defence check passes (stricter than `hard`: `attack_ratio`,
//!   `min_attack_power`) or when a fortress trigger fires ([`push_trigger`]: counter-attack
//!   after beating off an attack, tech or an experimental ready, a clear power advantage, a
//!   full bank, or a long quiet). Mobile shields, anti-air and artillery are mixed in;
//!   pushes that go wrong fall back behind the walls (the profile retreats sooner than
//!   `hard`).
//! - **Commander upgrades.** An idle commander at home installs engineering (then shield)
//!   enhancements once the income affords it.
//!
//! Fair play: everything reads the same intel as `hard` (threat map, remembered structures).
//! Determinism: integer maths, `Vec` / `BTree*` in id or index order, no clocks.

use super::*;
use crate::pathfinding::{PathRequest, find_path};

/// The fortress profile: `hard` knobs and `fortress.*` knobs (embedded like `hard`).
pub const FORTRESS_PROFILE: &str = include_str!("../../data/ai/fortress.profile");

/// Direction vectors are scaled to this length.
const DIR: i64 = 1_000;
/// Most groups of each dynamic kind.
const MAX_OUTPOSTS: usize = 8;
/// A build order its builder is no longer working on is dropped after this many ticks.
const ISSUE_TIMEOUT: u64 = 4 * JOB_GRACE;
/// A slot whose order was abandoned waits this long (90 s) before it is tried again.
const RETRY_AFTER: u64 = 900;
/// Log lines kept for the base report.
const LOG_MAX: usize = 400;

macro_rules! fortress_knobs {
    ($($f:ident = $d:expr),* $(,)?) => {
        /// Fortress knobs (`fortress.<name> = integer` lines of the profile). Distances are
        /// world units, shares percent, times ticks, power the threat-map power scale.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct Cfg {
            $(pub $f: i64,)*
        }

        impl Default for Cfg {
            fn default() -> Self {
                Self { $($f: $d,)* }
            }
        }

        impl Cfg {
            /// Every knob name, in declaration order.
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
                        self.$f = v.max(0);
                        Ok(())
                    })*
                    _ => Err(format!("unknown fortress knob '{k}'")),
                }
            }
        }
    };
}

fortress_knobs!(
    inner_radius = 20,
    outer_radius = 48,
    max_approaches = 4,
    approach_merge = 28,
    share_early = 12,
    share_mid = 35,
    share_attacked = 15,
    share_calm = 10,
    early_tick = 3_000,
    mid_tick = 9_000,
    attack_window = 1_800,
    calm_ticks = 3_600,
    allowance = 120,
    crew_base = 1,
    crew_tick = 2_400,
    crew_per_income = 15,
    crew_max = 6,
    repair_pct = 75,
    outpost_dist = 60,
    outpost_income = 12,
    push_power = 3_000,
    push_ratio = 150,
    counter_window = 900,
    counter_peak = 300,
    counter_power = 1_500,
    push_cooldown = 1_200,
    bank_units = 70,
    max_quiet = 7_200,
    firebase_max = 4,
    firebase_income = 30,
    firebase_threat = 400,
    support_shield = 8,
    support_aa = 10,
    support_arty = 15,
    acu_upgrade_income = 20,
    t_firebase_income = 24,
);

impl Cfg {
    /// FNV-1a over every knob (joins the net handshake's AI digest).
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

/// Parses a fortress profile: `#` comments, optional `base = hard`, then `key = integer`
/// lines — `fortress.<knob>` keys set [`Cfg`], every other key is a [`Profile`] knob over the
/// tuned `hard` profile (booleans `true` / `false` or 0 / 1).
pub fn parse(src: &str) -> Result<(Profile, Cfg), String> {
    let mut p = Profile::of(Difficulty::Hard);
    let mut c = Cfg::default();
    for (n, raw) in src.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (k, v) = line.split_once('=').ok_or_else(|| format!("line {}: expected 'key = value'", n + 1))?;
        let (k, v) = (k.trim(), v.trim());
        if k == "base" {
            if v != "hard" {
                return Err(format!("line {}: a fortress profile is based on 'hard', not '{v}'", n + 1));
            }
            continue;
        }
        let val = match v {
            "true" => 1,
            "false" => 0,
            _ => v.parse::<i64>().map_err(|_| format!("line {}: '{k}' needs an integer, got '{v}'", n + 1))?,
        };
        match k.strip_prefix("fortress.") {
            Some(fk) => c.set_knob(fk, val).map_err(|e| format!("line {}: {e}", n + 1))?,
            None => p.set_knob(k, val).map_err(|e| format!("line {}: {e}", n + 1))?,
        }
    }
    Ok((p, c))
}

fn parsed() -> &'static (Profile, Cfg) {
    static P: std::sync::OnceLock<(Profile, Cfg)> = std::sync::OnceLock::new();
    P.get_or_init(|| parse(FORTRESS_PROFILE).unwrap_or_else(|e| panic!("data/ai/fortress.profile: {e}")))
}

/// The shipped fortress profile (tuned `hard` plus the file's knobs).
pub fn profile() -> Profile {
    parsed().0
}

/// The shipped fortress knobs.
pub fn cfg() -> Cfg {
    parsed().1
}

// ---------------------------------------------------------------------------
// Plan data
// ---------------------------------------------------------------------------

/// Where a group of defences stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ring {
    /// Around the start: shields over the high-value structures, intel, repair station.
    Core,
    /// Inner gate on each approach path.
    Inner,
    /// Outer firebase where an approach path crosses the outer radius.
    Outer,
    /// A defended extractor cluster away from the base.
    Outpost,
    /// Forward siege firebase.
    Firebase,
}

impl Ring {
    pub fn name(self) -> &'static str {
        match self {
            Ring::Core => "core",
            Ring::Inner => "inner",
            Ring::Outer => "outer",
            Ring::Outpost => "outpost",
            Ring::Firebase => "firebase",
        }
    }
}

/// One kind of defensive structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Def {
    Pd1,
    Aa1,
    Wall,
    Radar,
    Pd2,
    Aa2,
    Tmd,
    Arty2,
    Shield2,
    Tml,
    Stealth,
    EngStation,
    Aa3,
    Pd3,
    Shield3,
    Torpedo,
    Sonar,
}

impl Def {
    pub const ALL: [Def; 17] = [
        Def::Pd1,
        Def::Aa1,
        Def::Wall,
        Def::Radar,
        Def::Pd2,
        Def::Aa2,
        Def::Tmd,
        Def::Arty2,
        Def::Shield2,
        Def::Tml,
        Def::Stealth,
        Def::EngStation,
        Def::Aa3,
        Def::Pd3,
        Def::Shield3,
        Def::Torpedo,
        Def::Sonar,
    ];

    /// Tech tier the slot needs.
    pub fn tier(self) -> u8 {
        match self {
            Def::Pd1 | Def::Aa1 | Def::Wall | Def::Radar | Def::Torpedo | Def::Sonar => 1,
            Def::Pd2 | Def::Aa2 | Def::Tmd | Def::Arty2 | Def::Shield2 | Def::Tml | Def::Stealth | Def::EngStation => 2,
            Def::Aa3 | Def::Pd3 | Def::Shield3 => 3,
        }
    }

    /// Mass income per second the slot waits for.
    fn min_income(self) -> i64 {
        match self.tier() {
            1 => 0,
            2 => 12,
            _ => 40,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Def::Pd1 => "T1 point defence",
            Def::Aa1 => "T1 anti-air",
            Def::Wall => "wall",
            Def::Radar => "radar",
            Def::Pd2 => "T2 point defence",
            Def::Aa2 => "T2 flak",
            Def::Tmd => "tactical missile defence",
            Def::Arty2 => "T2 artillery",
            Def::Shield2 => "shield",
            Def::Tml => "tactical missile launcher",
            Def::Stealth => "stealth field",
            Def::EngStation => "engineering station",
            Def::Aa3 => "T3 anti-air",
            Def::Pd3 => "T3 point defence",
            Def::Shield3 => "heavy shield",
            Def::Torpedo => "torpedo defence",
            Def::Sonar => "sonar",
        }
    }
}

/// The template of a group: `(kind, count)`; `main` groups (the most-attacked approach)
/// get the full outer template.
pub fn template(ring: Ring, main: bool, wet: bool, mexes: u32) -> Vec<(Def, u8)> {
    let mut t: Vec<(Def, u8)> = match ring {
        Ring::Core => vec![(Def::Shield2, 2), (Def::EngStation, 1), (Def::Stealth, 1), (Def::Shield3, 1)],
        Ring::Inner => vec![(Def::Aa1, 1), (Def::Pd1, 1), (Def::Aa2, 1), (Def::Aa3, 1)],
        Ring::Outer if main => vec![
            (Def::Pd1, 2),
            (Def::Aa1, 1),
            (Def::Wall, 6),
            (Def::Pd2, 2),
            (Def::Aa2, 1),
            (Def::Shield2, 1),
            (Def::Tmd, 1),
            (Def::Arty2, 1),
            (Def::Tml, 1),
            (Def::Aa3, 1),
            (Def::Pd3, 1),
            (Def::Shield3, 1),
        ],
        Ring::Outer => vec![
            (Def::Pd1, 1),
            (Def::Aa1, 1),
            (Def::Wall, 3),
            (Def::Pd2, 1),
            (Def::Aa2, 1),
            (Def::Shield2, 1),
            (Def::Tmd, 1),
            (Def::Aa3, 1),
        ],
        Ring::Outpost => {
            let mut v = vec![(Def::Pd1, 1), (Def::Aa1, 1), (Def::Pd2, 1)];
            if mexes >= 3 {
                v.push((Def::Shield2, 1));
            }
            v
        }
        Ring::Firebase => {
            vec![(Def::Shield2, 1), (Def::Arty2, 2), (Def::Radar, 1), (Def::Pd2, 1), (Def::Aa2, 1), (Def::Tml, 1)]
        }
    };
    if wet && matches!(ring, Ring::Outer | Ring::Outpost) {
        t.push((Def::Torpedo, 1));
        if ring == Ring::Outer {
            t.push((Def::Sonar, 1));
        }
    }
    t
}

/// Build order of open slots: smaller first. A lost defence is rebuilt before anything new.
pub fn priority(ring: Ring, def: Def, main: bool, rebuild: bool, attacked: bool) -> u32 {
    if rebuild {
        return 0;
    }
    let base: u32 = match (ring, def) {
        (Ring::Outer, Def::Pd1 | Def::Aa1) if main => 10,
        (Ring::Inner, Def::Aa1) => 12,
        (Ring::Inner, Def::Pd1) => 14,
        (Ring::Outer, Def::Pd1 | Def::Aa1) => 15,
        (Ring::Outpost, Def::Pd1) => 20,
        (Ring::Outer, Def::Pd2 | Def::Aa2) => 22,
        (Ring::Firebase, Def::Shield2) => 24,
        (Ring::Firebase, Def::Arty2) => 25,
        (Ring::Firebase, Def::Radar | Def::Pd2) => 26,
        (Ring::Outer, Def::Shield2) => 27,
        (Ring::Core, Def::Shield2) => 28,
        (Ring::Outer, Def::Wall) => 29,
        (Ring::Firebase, _) => 30,
        (Ring::Outer, Def::Tmd) => 31,
        (Ring::Outer, Def::Arty2) => 32,
        (Ring::Outpost, Def::Aa1) => 33,
        (Ring::Inner, Def::Aa2) => 35,
        (Ring::Core, Def::EngStation) => 38,
        (Ring::Outpost, Def::Pd2) => 40,
        (Ring::Outpost, Def::Shield2) => 42,
        (_, Def::Torpedo | Def::Sonar) => 44,
        (_, Def::Tml) => 45,
        (_, Def::Aa3 | Def::Shield3) => 50,
        (_, Def::Pd3) => 52,
        (Ring::Core, Def::Stealth) => 60,
        _ => 55,
    };
    let front = matches!(ring, Ring::Outer | Ring::Inner) && matches!(def, Def::Pd1 | Def::Aa1 | Def::Pd2 | Def::Aa2);
    if attacked && front { base.saturating_sub(8) } else { base }
}

/// Phase 206b: the turtle's template — FA's turtle base (`TurtleMain`: base defences T1 / T2
/// / T3 with point defence, anti-air and TMD together, shields near the energy and the
/// factories, perimeter defences, defensive points on the approaches) reimplemented on the
/// rings: a perimeter of point defence and anti-air around the core from the first minutes,
/// shields and a TMD over the core as soon as T2 stands, heavier gates on every approach.
pub fn template_turtle(ring: Ring, main: bool, wet: bool, mexes: u32) -> Vec<(Def, u8)> {
    let mut t = template(ring, main, wet, mexes);
    let extra: &[(Def, u8)] = match ring {
        Ring::Core => &[(Def::Pd1, 2), (Def::Aa1, 1), (Def::Tmd, 1), (Def::Aa2, 1), (Def::Pd2, 1), (Def::Shield3, 1)],
        Ring::Inner => &[(Def::Pd1, 1), (Def::Pd2, 1), (Def::Wall, 3)],
        Ring::Outer => &[(Def::Pd2, 1)],
        Ring::Outpost => &[(Def::Aa2, 1)],
        Ring::Firebase => &[(Def::Aa2, 1), (Def::Pd2, 1)],
    };
    for &(d, n) in extra {
        match t.iter_mut().find(|x| x.0 == d) {
            Some(x) => x.1 += n,
            None => t.push((d, n)),
        }
    }
    t
}

/// Phase 206b: the turtle's build order — the perimeter first (T1 point defence and
/// anti-air at the gates and around the core), then the core's shield and TMD as the first
/// T2 builds, the T2 gate guns, walls; artillery and launchers last.
pub fn priority_turtle(ring: Ring, def: Def, main: bool, rebuild: bool, attacked: bool) -> u32 {
    if rebuild {
        return 0;
    }
    let base = match (ring, def) {
        (Ring::Outer, Def::Pd1 | Def::Aa1) if main => 10,
        (Ring::Inner, Def::Pd1) => 11,
        (Ring::Inner, Def::Aa1) => 12,
        (Ring::Core, Def::Pd1) => 13,
        (Ring::Core, Def::Aa1) => 14,
        (Ring::Outer, Def::Pd1 | Def::Aa1) => 15,
        (Ring::Core, Def::Shield2) => 18,
        (Ring::Outer, Def::Pd2) if main => 19,
        (Ring::Core, Def::Tmd) => 20,
        (Ring::Inner, Def::Pd2) => 21,
        (Ring::Outer, Def::Wall) | (Ring::Inner, Def::Wall) => 23,
        (Ring::Firebase, Def::Pd2 | Def::Shield2) => 24,
        (Ring::Core, Def::Pd2 | Def::Aa2) => 26,
        (Ring::Outer, Def::Arty2) | (Ring::Firebase, Def::Arty2) => 36,
        (Ring::Firebase, Def::Tml) | (Ring::Outer, Def::Tml) => 48,
        _ => priority(ring, def, main, false, false),
    };
    let front = matches!(ring, Ring::Outer | Ring::Inner) && matches!(def, Def::Pd1 | Def::Aa1 | Def::Pd2 | Def::Aa2);
    if attacked && front { base.saturating_sub(8) } else { base }
}

/// Defence share of the mass income (percent) at `tick`, `last_hit` = tick the base was last
/// attacked (0 = never): `share_early` until `early_tick`, rising linearly to `share_mid` at
/// `mid_tick`; `+share_attacked` within `attack_window` of a hit; `-share_calm` from
/// `mid_tick` when no hit for `calm_ticks`.
pub fn share_pct(c: &Cfg, tick: u64, last_hit: u64) -> i64 {
    let t = tick as i64;
    let mut s = if t <= c.early_tick {
        c.share_early
    } else if t >= c.mid_tick || c.mid_tick <= c.early_tick {
        c.share_mid
    } else {
        c.share_early + (c.share_mid - c.share_early) * (t - c.early_tick) / (c.mid_tick - c.early_tick)
    };
    let since = if last_hit == 0 { i64::MAX } else { t - last_hit as i64 };
    if since <= c.attack_window {
        s += c.share_attacked;
    } else if t >= c.mid_tick && since > c.calm_ticks {
        s -= c.share_calm;
    }
    s.clamp(0, 90)
}

/// Phase 206b: the game-ending plan, chosen from what the scouts saw once T3 stands (FA's
/// turtle keeps several endgame builders — T3 artillery, experimental artillery, nukes,
/// satellites, experimentals — and the conditions decide; farust scores the same options
/// against the enemy it has seen and picks one by weight, so the endgame varies).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Finisher {
    /// Experimentals as the spearhead of the pushes.
    Experimental,
    /// Strategic missiles (not while an enemy anti-nuke is known).
    Nuke,
    /// Heavy artillery in range of the enemy base.
    Artillery,
    /// A T3 land army and frequent pushes.
    T3Land,
}

impl Finisher {
    pub const ALL: [Finisher; 4] = [Finisher::Experimental, Finisher::Nuke, Finisher::Artillery, Finisher::T3Land];

    pub fn name(self) -> &'static str {
        match self {
            Finisher::Experimental => "experimentals",
            Finisher::Nuke => "strategic missiles",
            Finisher::Artillery => "heavy artillery",
            Finisher::T3Land => "T3 land army",
        }
    }

    /// The profile `p` playing this endgame: the chosen tool comes early, the others late
    /// or not at all. Before a choice the turtle builds no heavy artillery.
    pub fn apply(f: Option<Finisher>, p: Profile) -> Profile {
        match f {
            None => Profile { arty: false, ..p },
            Some(Finisher::Experimental) => {
                Profile { exp_income: 60, exp_max: p.exp_max.max(3), arty: false, nuke_income: 320, ..p }
            }
            Some(Finisher::Nuke) => Profile { nukes: true, nuke_income: 110, arty: false, exp_income: 160, ..p },
            Some(Finisher::Artillery) => {
                Profile { arty: true, arty_income: 90, nuke_income: 320, exp_income: 160, ..p }
            }
            Some(Finisher::T3Land) => Profile { arty: false, nuke_income: 320, exp_income: 200, ..p },
        }
    }
}

/// Phase 206b: what the turtle's endgame choice sees (all from its own intel).
#[derive(Debug, Clone, Copy, Default)]
pub struct EndIn {
    /// Enemy anti-nukes and shields remembered.
    pub smd: u32,
    pub shields: u32,
    /// Enemy anti-air and surface defence power seen.
    pub aa: i64,
    pub def: i64,
    /// Heavy artillery could stand near home with the enemy base in range.
    pub arty_site: bool,
    /// The faction has a strategic launcher / an experimental it can field.
    pub nuke: bool,
    pub exp: bool,
}

/// Weights of each endgame option (0 = not possible now).
pub fn finisher_weights(i: &EndIn) -> [u32; 4] {
    let exp = if i.exp { 4 + u32::from(i.def >= 1_500) } else { 0 };
    let nuke = if i.nuke && i.smd == 0 { 3 + 2 * u32::from(i.shields >= 2) + u32::from(i.def >= 1_500) } else { 0 };
    let arty = if i.arty_site { 3 + u32::from(i.def >= 1_500) } else { 0 };
    let land = 3 + 2 * u32::from(i.def < 600) + u32::from(i.aa >= 800);
    [exp, nuke, arty, land]
}

/// Why a push was launched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Trigger {
    /// The base just beat off an attack: hit back while the enemy army is dead.
    Counter,
    /// An experimental of ours is attacking: the army goes with it as the spearhead's escort.
    Spearhead,
    /// T3 or a new experimental arrived.
    Tech,
    /// The banked army clearly outguns the target's defence.
    Advantage,
    /// The bank is full (unit count or unit cap).
    Bank,
    /// No push for a long time: go anyway (no stalemates).
    Quiet,
}

impl Trigger {
    pub fn name(self) -> &'static str {
        match self {
            Trigger::Counter => "counter-attack",
            Trigger::Spearhead => "experimental spearhead",
            Trigger::Tech => "tech",
            Trigger::Advantage => "advantage",
            Trigger::Bank => "full bank",
            Trigger::Quiet => "quiet",
        }
    }
}

/// Inputs of the push decision (all from the AI's own intel).
#[derive(Debug, Clone, Copy, Default)]
pub struct PushIn {
    pub tick: u64,
    /// Banked army surface power and unit count.
    pub power: i64,
    pub units: usize,
    /// Threat-map defence estimate at the chosen target (`None` = no target known).
    pub risk: Option<i64>,
    /// Tick the previous push ended (0 = none yet).
    pub last_end: u64,
    /// Tick the base was last cleared of attackers, and the attack's peak power.
    pub cleared_at: u64,
    pub hit_peak: i64,
    pub tech_event: bool,
    pub exp_attacking: bool,
    pub capped: bool,
}

/// The push decision: `None` = keep banking.
pub fn push_trigger(c: &Cfg, i: &PushIn) -> Option<Trigger> {
    if i.units == 0 || i.risk.is_none() {
        return None;
    }
    if i.last_end > 0 && i.tick < i.last_end + c.push_cooldown as u64 {
        return None;
    }
    if i.exp_attacking && i.power >= c.counter_power {
        return Some(Trigger::Spearhead);
    }
    if i.cleared_at > 0
        && i.tick <= i.cleared_at + c.counter_window as u64
        && i.hit_peak >= c.counter_peak
        && i.power >= c.counter_power
    {
        return Some(Trigger::Counter);
    }
    if i.tech_event && i.power * 3 >= c.push_power * 2 {
        return Some(Trigger::Tech);
    }
    let risk = i.risk.unwrap_or(0);
    if i.power >= c.push_power && i.power * 100 >= risk * c.push_ratio {
        return Some(Trigger::Advantage);
    }
    if (i.units as i64 >= c.bank_units || i.capped) && i.power * 2 >= c.push_power {
        return Some(Trigger::Bank);
    }
    if i.tick >= i.last_end.max(3_000) + c.max_quiet as u64 && i.power * 3 >= c.push_power * 2 {
        return Some(Trigger::Quiet);
    }
    None
}

/// The point where `path` (starting at `home`) first reaches distance `r` from `home`.
pub fn point_at_radius(path: &[(i64, i64)], home: (i64, i64), r: i64) -> Option<(i64, i64)> {
    let mut prev = *path.first()?;
    for &p in path {
        if d2(p, home) >= sq(r) {
            // Step from `prev` toward `p` in 1 m steps until the radius is crossed.
            let len = dist(prev, p).max(1);
            let mut best = p;
            let mut s = 0;
            while s <= len {
                let q = (prev.0 + (p.0 - prev.0) * s / len, prev.1 + (p.1 - prev.1) * s / len);
                if d2(q, home) >= sq(r) {
                    best = q;
                    break;
                }
                s += U;
            }
            return Some(best);
        }
        prev = p;
    }
    None
}

/// Unit direction (length [`DIR`]) from `a` to `b` (`(DIR, 0)` when they coincide).
pub fn dir(a: (i64, i64), b: (i64, i64)) -> (i64, i64) {
    let l = dist(a, b);
    if l == 0 { (DIR, 0) } else { ((b.0 - a.0) * DIR / l, (b.1 - a.1) * DIR / l) }
}

/// The shortest land route from `enemy` to `home` (A* on `grid`), from `home` outward.
pub fn approach_path(grid: &PathGrid, home: (i64, i64), enemy: (i64, i64)) -> Option<Vec<(i64, i64)>> {
    let res = find_path(grid, &PathRequest { id: 0, start: enemy, goal: home });
    if !res.found || res.waypoints.is_empty() {
        return None;
    }
    let mut pts = res.waypoints;
    pts.reverse();
    pts.insert(0, home);
    // A search that gave up next to the base (blocked start cell, partial result) is no
    // approach: the caller falls back to the straight line.
    let reach = pts.iter().map(|p| d2(*p, home)).max().unwrap_or(0);
    if reach * 4 < d2(enemy, home) {
        return None;
    }
    Some(pts)
}

/// One planned group of defences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub ring: Ring,
    pub center: (i64, i64),
    /// Toward the threat, length [`DIR`].
    pub dir: (i64, i64),
    /// Attacks seen through this approach (outer / inner groups) plus one.
    pub weight: i64,
    /// Nearest water site within reach (torpedo defence / sonar), if the group is wet.
    pub wet: Option<(i64, i64)>,
    /// Extractors in an outpost's cluster.
    pub mexes: u32,
    /// Firebase given up (all defences lost after a rebuild).
    pub dead: bool,
    /// Tick the group was planned and how it came about (for the base report).
    pub tick: u64,
    pub why: &'static str,
    /// Phase 206 (write-only): tick its first gun (point defence or artillery) stood, and
    /// defences it lost before that.
    pub guns_at: u64,
    pub lost_early: u32,
}

/// One planned defence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub group: usize,
    pub def: Def,
    pub k: u8,
    pub ty: String,
    pub site: Option<(i64, i64)>,
    pub unit: Option<UnitId>,
    pub issued: u64,
    pub builder: Option<UnitId>,
    /// Mass committed at issue (whole units).
    pub cost: i64,
    pub built: u32,
    pub lost: u32,
    pub rebuild: bool,
    /// Not retried before this tick (its last order was abandoned: builder killed or fled).
    pub retry: u64,
    /// Phase 206: added in answer to a sighting (built ahead of the template's order).
    pub react: bool,
    /// Phase 206b: tick the turtle first saved up for this slot (0 = not waiting).
    pub saving_since: u64,
}

/// One launched push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Push {
    pub tick: u64,
    pub trigger: Trigger,
    pub units: usize,
    pub power: i64,
    pub target: (i64, i64),
    /// Tick the army was back in its bank (0 = still out) and the power it came back with.
    pub end: u64,
    pub end_power: i64,
}

/// What the fortress did (write-only: never read by a decision).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stats {
    pub pushes: Vec<Push>,
    pub def_built: u32,
    pub def_lost: u32,
    pub rebuilt: u32,
    pub repairs: u32,
    pub reclaims: u32,
    pub firebases: u32,
    pub acu_upgrades: u32,
    /// Mass committed to defence (whole units).
    pub def_spent: i64,
    pub approaches_learned: u32,
    /// Phase 206: firebases whose first gun stood, firebases given up before any gun stood,
    /// defences answering sightings planned.
    pub fb_guns_up: u32,
    pub fb_lost_before_guns: u32,
    pub react_slots: u32,
}

/// Fortress state of one army.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Fortress {
    pub planned: bool,
    pub groups: Vec<Group>,
    pub slots: Vec<Slot>,
    /// Main approach path from home outward (siege creep follows it).
    pub path_out: Vec<(i64, i64)>,
    /// Resolved structure type per [`Def`] (`None` = the faction has none).
    pub types: BTreeMap<Def, Option<String>>,
    pub crew: BTreeSet<UnitId>,
    /// Mass income integrated since the start (milli).
    pub income_acc: i64,
    pub last_tick: u64,
    pub last_hit: u64,
    pub hit_peak: i64,
    pub hit_open: bool,
    pub cleared_at: u64,
    pub rally: Option<(i64, i64)>,
    pub pushing: bool,
    pub last_end: u64,
    pub t3_facs: u32,
    pub exps: u32,
    pub tech_event: bool,
    pub last_firebase: u64,
    pub repairing: BTreeMap<UnitId, UnitId>,
    /// Phase 206: sightings already answered (bits over `intel::SEEN_*`, bit 7 = heavy air).
    pub reacted: u8,
    /// Phase 206b: plays the turtle rework (off for `pre206b:fortress` and `pre206:`).
    pub turtle: bool,
    /// Phase 206b: answers added per kind as the seen threat grew (air, navy, land
    /// attacks, artillery), and the tick of the last scaling step.
    pub scaled: [u8; 4],
    pub last_scale: u64,
    /// Phase 206b: the game-ending plan chosen from scouting, and when.
    pub finisher: Option<Finisher>,
    pub finisher_tick: u64,
    /// Phase 250: the need model's static share (defence plus the static part of anti-air,
    /// permille of the income) replacing [`share_pct`]; `None` with `need` off.
    pub need_share: Option<i64>,
    pub stats: Stats,
    pub log: Vec<String>,
}

impl Fortress {
    fn note(&mut self, tick: u64, s: String) {
        if self.log.len() < LOG_MAX {
            self.log.push(format!("{:>3}:{:02} {s}", tick / 600, tick / 10 % 60));
        }
    }

    /// Budget (whole mass) the defence may have committed at this point.
    fn budget(&self, c: &Cfg, tick: u64) -> i64 {
        match self.need_share {
            Some(s) => c.allowance + self.income_acc / SCALE * s / 1_000,
            None => c.allowance + self.income_acc / SCALE * share_pct(c, tick, self.last_hit) / 100,
        }
    }

    fn main_group(&self) -> Option<usize> {
        self.groups
            .iter()
            .enumerate()
            .filter(|(_, g)| g.ring == Ring::Outer)
            .max_by_key(|(i, g)| (g.weight, std::cmp::Reverse(*i)))
            .map(|(i, _)| i)
    }

    /// The newest firebase still standing.
    fn frontline(&self) -> Option<usize> {
        self.groups.iter().enumerate().rev().find(|(_, g)| g.ring == Ring::Firebase && !g.dead).map(|(i, _)| i)
    }

    fn add_group(&mut self, g: Group) -> usize {
        let i = self.groups.len();
        let main = g.ring == Ring::Outer && self.groups.iter().all(|x| x.ring != Ring::Outer);
        let tpl = if self.turtle { template_turtle } else { template };
        for (def, n) in tpl(g.ring, main, g.wet.is_some(), g.mexes) {
            for k in 0..n {
                self.slots.push(Slot {
                    group: i,
                    def,
                    k,
                    ty: String::new(),
                    site: None,
                    unit: None,
                    issued: 0,
                    builder: None,
                    cost: 0,
                    built: 0,
                    lost: 0,
                    rebuild: false,
                    retry: 0,
                    react: false,
                    saving_since: 0,
                });
            }
        }
        self.groups.push(g);
        i
    }

    /// Phase 206: `n` more slots of `def` in group `gi`, answering a sighting.
    fn add_react_slots(&mut self, gi: usize, def: Def, n: u8) {
        let k0 = self.slots.iter().filter(|s| s.group == gi && s.def == def).count() as u8;
        for k in 0..n {
            self.slots.push(Slot {
                group: gi,
                def,
                k: k0 + k,
                ty: String::new(),
                site: None,
                unit: None,
                issued: 0,
                builder: None,
                cost: 0,
                built: 0,
                lost: 0,
                rebuild: false,
                retry: 0,
                react: true,
                saving_since: 0,
            });
            self.stats.react_slots += 1;
        }
    }

    /// Readable plan and state: ring by ring, what stands where.
    pub fn report(&self, w: &Skirmish) -> String {
        use std::fmt::Write as _;
        let mut s = String::new();
        let m = |p: (i64, i64)| format!("({:>4},{:>4})", p.0 / U, p.1 / U);
        let _ = writeln!(
            s,
            "groups {}  slots {}  defences built {}  lost {}  rebuilt {}  repairs {}  reclaims {}  firebases {}  \
             commander upgrades {}  mass on defence {}",
            self.groups.len(),
            self.slots.len(),
            self.stats.def_built,
            self.stats.def_lost,
            self.stats.rebuilt,
            self.stats.repairs,
            self.stats.reclaims,
            self.stats.firebases,
            self.stats.acu_upgrades,
            self.stats.def_spent,
        );
        for (gi, g) in self.groups.iter().enumerate() {
            let _ = writeln!(
                s,
                "[{gi}] {:<8} at {} facing {:>4}° weight {} {}{}{} — {} at {}:{:02}",
                g.ring.name(),
                m(g.center),
                (crate::combat::atan2_mrad(g.dir.1, g.dir.0) * 180 / 3_142 + 360) % 360,
                g.weight,
                if g.wet.is_some() { "wet " } else { "" },
                if g.mexes > 0 { format!("{} extractors ", g.mexes) } else { String::new() },
                if g.dead { "GIVEN UP " } else { "" },
                g.why,
                g.tick / 600,
                g.tick / 10 % 60,
            );
            for sl in self.slots.iter().filter(|x| x.group == gi) {
                let state = match (sl.unit, sl.site) {
                    (Some(id), _) if w.unit(id).is_some_and(|u| u.alive) => "standing",
                    (Some(_), _) => "destroyed",
                    (None, Some(_)) if sl.issued > 0 => "building",
                    (None, _) if sl.lost > 0 => "lost",
                    _ => "planned",
                };
                if state == "planned" {
                    continue;
                }
                let _ = writeln!(
                    s,
                    "      {:<26} {:<9} {:<10} {}  built {} lost {}",
                    sl.def.name(),
                    sl.ty,
                    state,
                    sl.site.map(m).unwrap_or_default(),
                    sl.built,
                    sl.lost
                );
            }
        }
        let _ = writeln!(s, "pushes:");
        for p in &self.stats.pushes {
            let _ = writeln!(
                s,
                "  {:>3}:{:02} {:<22} {:>3} units power {:>6} at {} -> back {} with power {}",
                p.tick / 600,
                p.tick / 10 % 60,
                p.trigger.name(),
                p.units,
                p.power,
                m(p.target),
                if p.end > 0 { format!("{}:{:02}", p.end / 600, p.end / 10 % 60) } else { "never".into() },
                p.end_power
            );
        }
        let _ = writeln!(s, "log:");
        for l in &self.log {
            let _ = writeln!(s, "  {l}");
        }
        s
    }
}

/// Structure type for `d` in faction `f`'s roster (role, tier and FA categories; the best
/// surface or anti-air power per mass, then the lowest id).
pub fn resolve(w: &Skirmish, f: &Faction, d: Def) -> Option<String> {
    let cat = w.catalog();
    let fi = cat.factions.iter().position(|x| x.key == f.key)?;
    let has_cat = |t: &UnitType, c: &str| t.ext.categories.iter().any(|x| x == c);
    // Phase 203: only types a builder places directly (Cybran's T3 shield slot names ED2,
    // an upgrade of the ED1 generator that no engineer may start).
    let named =
        |id: &String| (!id.is_empty() && cat.get(id).is_some() && cat.directly_buildable(fi, id)).then(|| id.clone());
    let heavy = |t: &UnitType| t.max_range() >= 300 * U;
    let arty = |t: &UnitType| has_cat(t, "ARTILLERY") || has_cat(t, "INDIRECTFIRE");
    let pred: Box<dyn Fn(&UnitType) -> bool> = match d {
        Def::Pd1 => {
            if let Some(id) = named(&f.point_defense) {
                return Some(id);
            }
            Box::new(|t| t.role == Role::PointDefense && t.tier <= 1 && !arty(t))
        }
        Def::Pd2 | Def::Pd3 => {
            let n = d.tier();
            Box::new(move |t| {
                t.role == Role::PointDefense && t.tier == n && !arty(t) && !heavy(t) && t.can_fire_surface()
            })
        }
        Def::Aa1 => {
            if let Some(id) = named(&f.anti_air) {
                return Some(id);
            }
            Box::new(|t| t.role == Role::AntiAir && t.tier <= 1)
        }
        Def::Aa2 | Def::Aa3 => {
            let n = d.tier();
            Box::new(move |t| t.role == Role::AntiAir && t.tier == n)
        }
        Def::Wall => Box::new(|t| t.role == Role::Wall),
        Def::Radar => return named(&f.radar),
        Def::Tmd => {
            if let Some(id) = named(&f.tac_defense) {
                return Some(id);
            }
            Box::new(|t| t.role.is_structure() && t.ext.intercept_tactical && !t.ext.intercept_strategic)
        }
        Def::Arty2 => Box::new(move |t| {
            t.role.is_structure()
                && t.tier == 2
                && arty(t)
                && t.can_fire_surface()
                && !heavy(t)
                && t.speed_per_tick == 0
        }),
        Def::Shield2 => return named(&f.shield),
        Def::Shield3 => {
            if let Some(id) = named(&f.t3_shield) {
                return Some(id);
            }
            Box::new(|t| t.role == Role::Shield && t.tier >= 3)
        }
        Def::Tml => return named(&f.tac_missile),
        Def::Stealth => Box::new(move |t| {
            t.role.is_structure() && t.role != Role::Wall && t.tier == 2 && has_cat(t, "COUNTERINTELLIGENCE")
        }),
        Def::EngStation => Box::new(|t| t.role == Role::EngStation && t.tier <= 2),
        Def::Torpedo => Box::new(move |t| t.role.is_structure() && t.tier <= 2 && has_cat(t, "ANTINAVY")),
        Def::Sonar => {
            Box::new(move |t| t.role.is_structure() && t.tier <= 2 && has_cat(t, "SONAR") && !has_cat(t, "MOBILE"))
        }
    };
    let wet_kind = matches!(d, Def::Torpedo | Def::Sonar);
    cat.faction_roster(fi)
        .into_iter()
        .filter(|t| {
            t.role.is_structure()
                && pred(t)
                && (wet_kind || !t.ext.water_only)
                && t.cost_mass > 0
                && cat.directly_buildable(fi, &t.id)
        })
        .map(|t| {
            let dps: i64 =
                t.weapons.iter().map(|wp| ai_threat::weapon_dps(wp.damage, wp.reset) * wp.burst.shots().max(1)).sum();
            let value = (dps + t.max_hp / SCALE + t.shield_max_hp / SCALE) * 1_000 / (t.cost_mass / SCALE).max(1);
            (value, t.id.clone())
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)))
        .map(|x| x.1)
}

// ---------------------------------------------------------------------------
// The fortress layer of the brain
// ---------------------------------------------------------------------------

impl Smart {
    /// Plans the rings on the first think, then keeps the plan, the slots, the budget and the
    /// crew up to date; sets the rally point and turns the generic defence wants off.
    pub(super) fn fort_update(&mut self, v: &mut View, bt: &BaseThreat) {
        let Some(mut f) = self.fort.take() else { return };
        let c = cfg();
        let tick = v.tick;
        if !f.planned {
            self.fort_plan(v, &mut f, &c);
        }
        // Budget: mass income integrated over the game.
        let dt = tick.saturating_sub(f.last_tick);
        f.last_tick = tick;
        f.income_acc += v.inc_m.max(0) * dt as i64;
        // Phase 250: the defence budget follows the need model's split.
        f.need_share = self.needs.on.then(|| {
            let n = &self.needs;
            n.share[needs::DEF] + n.share[needs::AA] * n.w.aa_static / 1_000
        });
        // Attacks: re-weight the approach they came through, learn uncovered directions.
        if bt.power > 0
            && let Some(hp) = bt.pos
        {
            let fresh = !f.hit_open;
            if fresh {
                f.hit_peak = 0;
            }
            f.last_hit = tick;
            f.hit_peak = f.hit_peak.max(bt.power);
            f.hit_open = true;
            if fresh {
                self.fort_learn_approach(v, &mut f, &c, hp);
            }
        } else if f.hit_open && tick > f.last_hit + 100 {
            f.hit_open = false;
            f.cleared_at = tick;
            f.note(tick, format!("base cleared after an attack of peak power {}", f.hit_peak));
        }
        self.fort_outposts(v, &mut f, &c);
        self.fort_firebase(v, &mut f, &c);
        self.fort_track(v, &mut f);
        if v.p.intel > 0 {
            self.fort_react(v, &mut f);
        }
        if f.turtle {
            self.fort_turtle(v, &mut f, bt);
        }
        // Tech events: a new T3 factory or a new experimental.
        let t3 = v.factories.iter().filter(|x| x.tier >= 3).count() as u32;
        let exps = v.have[Role::Experimental.code() as usize];
        if t3 > f.t3_facs || exps > f.exps {
            f.tech_event = true;
        }
        f.t3_facs = t3;
        f.exps = exps;
        // Crew: grows with income, at most half the engineers. None in the opening (the
        // expansion engineers come first) unless the base is already under attack.
        let inc = v.inc_m_s();
        let want = if tick < c.crew_tick as u64 {
            usize::from(bt.power > 0)
        } else {
            ((c.crew_base + inc / c.crew_per_income.max(1)) as usize).min(c.crew_max as usize)
        };
        let engs: Vec<&Unit> = v.engineers.iter().copied().filter(|e| !self.lent.contains_key(&e.id)).collect();
        let cap = if engs.len() >= 2 { engs.len() / 2 } else { 0 };
        let want = want.min(cap.max(usize::from(engs.len() >= 2)));
        f.crew.retain(|id| engs.iter().any(|e| e.id == *id));
        // Keep at most one T3 engineer (the rest do the strategic builds).
        let t3_in: Vec<UnitId> =
            f.crew.iter().copied().filter(|id| engs.iter().any(|e| e.id == *id && e.tier >= 3)).collect();
        for id in t3_in.iter().skip(1) {
            f.crew.remove(id);
        }
        while f.crew.len() > want {
            let last = *f.crew.iter().next_back().expect("non-empty");
            f.crew.remove(&last);
        }
        let crew_tier =
            |f: &Fortress| engs.iter().filter(|e| f.crew.contains(&e.id)).map(|e| e.tier).max().unwrap_or(0);
        let allowed = |e: &Unit| e.tier < 3 || t3_in.is_empty();
        let best_tier = engs.iter().filter(|e| allowed(e)).map(|e| e.tier).max().unwrap_or(0);
        // Tiered slots need a tiered engineer: the best one available joins first.
        if want > 0 && crew_tier(&f) < best_tier {
            let up = engs
                .iter()
                .filter(|e| allowed(e) && e.tier == best_tier && !f.crew.contains(&e.id))
                .min_by_key(|e| (!is_idle(e), e.id))
                .map(|e| e.id);
            if let Some(up) = up {
                if f.crew.len() >= want {
                    let low = engs
                        .iter()
                        .filter(|e| f.crew.contains(&e.id))
                        .min_by_key(|e| (e.tier, std::cmp::Reverse(e.id)))
                        .map(|e| e.id);
                    if let Some(l) = low {
                        f.crew.remove(&l);
                    }
                }
                f.crew.insert(up);
            }
        }
        // Then idle engineers (lowest ids) fill the crew.
        let mut cands: Vec<(std::cmp::Reverse<u8>, bool, UnitId)> = engs
            .iter()
            .filter(|e| allowed(e) && !f.crew.contains(&e.id))
            .map(|e| (std::cmp::Reverse(e.tier.min(2)), !is_idle(e), e.id))
            .collect();
        cands.sort();
        for (_, _, id) in cands {
            if f.crew.len() >= want {
                break;
            }
            f.crew.insert(id);
        }
        v.want.eng += want;
        // The rings replace the generic point defence / anti-air / shield / launcher wants.
        v.want.pd = 0;
        v.want.aa = 0;
        v.want.shield = 0;
        v.want.tml = 0;
        v.want.tmd = 0;
        // Rally behind the walls, or at the newest firebase (its standing escort).
        let rally = match f.frontline() {
            Some(fi) => {
                let g = &f.groups[fi];
                Some(clamp_map(v.w, (g.center.0 - g.dir.0 * 8 * U / DIR, g.center.1 - g.dir.1 * 8 * U / DIR)))
            }
            None => f.main_group().map(|mi| {
                let g = &f.groups[mi];
                let back = (c.outer_radius - c.inner_radius).max(8) * U / 2;
                clamp_map(v.w, (g.center.0 - g.dir.0 * back / DIR, g.center.1 - g.dir.1 * back / DIR))
            }),
        };
        f.rally = rally.filter(|r| self.land.as_ref().is_none_or(|l| l.near(*r, 2)));
        if let Some(r) = f.rally {
            v.gather = r;
        }
        self.fort = Some(f);
    }

    /// First think: approaches from every enemy start, inner gates, the core, types.
    fn fort_plan(&mut self, v: &View, f: &mut Fortress, c: &Cfg) {
        f.planned = true;
        f.turtle = !self.pre206b && v.p.intel > 0;
        let w = v.w;
        for d in Def::ALL {
            f.types.insert(d, resolve(w, v.f, d));
        }
        let home = v.start;
        f.add_group(Group {
            ring: Ring::Core,
            center: home,
            dir: v.focus.map_or((DIR, 0), |(_, fs)| dir(home, fs)),
            weight: 1,
            wet: None,
            mexes: 0,
            dead: false,
            tick: v.tick,
            why: "core",
            guns_at: 0,
            lost_early: 0,
        });
        let grid = w.domain_grid(NavDomain::Land);
        let mut enemies = v.enemy_starts.clone();
        // The focus enemy's approach first (it becomes the main approach).
        enemies.sort_by_key(|(a, s)| (v.focus.map(|x| x.0) != Some(*a), d2(*s, home), *a));
        for (_, es) in enemies {
            let span = dist(home, es);
            let outer = (c.outer_radius * U).min(span * 2 / 5).max(12 * U);
            let inner = (c.inner_radius * U).min(outer / 2).max(8 * U);
            let path = approach_path(grid, home, es)
                .or_else(|| approach_path(w.domain_grid(NavDomain::Amphibious), home, es))
                .unwrap_or_else(|| vec![home, es]);
            let (Some(op), Some(ip)) = (point_at_radius(&path, home, outer), point_at_radius(&path, home, inner))
            else {
                continue;
            };
            if f.path_out.is_empty() {
                f.path_out = path.clone();
            }
            self.fort_add_approach(v, f, c, ip, op, "approach path from an enemy start");
        }
    }

    /// Adds (or merges into) an approach: an outer firebase and an inner gate.
    fn fort_add_approach(
        &self,
        v: &View,
        f: &mut Fortress,
        c: &Cfg,
        ip: (i64, i64),
        op: (i64, i64),
        why: &'static str,
    ) -> bool {
        if let Some(g) =
            f.groups.iter_mut().find(|g| g.ring == Ring::Outer && d2(g.center, op) <= sq(c.approach_merge * U))
        {
            g.weight += 1;
            return false;
        }
        if f.groups.iter().filter(|g| g.ring == Ring::Outer).count() >= c.max_approaches as usize {
            return false;
        }
        let d = dir(v.start, op);
        let wet = self.wet_site(v, op);
        f.add_group(Group {
            ring: Ring::Outer,
            center: op,
            dir: d,
            weight: 1,
            wet,
            mexes: 0,
            dead: false,
            tick: v.tick,
            why,
            guns_at: 0,
            lost_early: 0,
        });
        if !f.groups.iter().any(|g| g.ring == Ring::Inner && d2(g.center, ip) <= sq(c.approach_merge * U / 2)) {
            f.add_group(Group {
                ring: Ring::Inner,
                center: ip,
                dir: d,
                weight: 1,
                wet: None,
                mexes: 0,
                dead: false,
                tick: v.tick,
                why,
                guns_at: 0,
                lost_early: 0,
            });
        }
        f.note(v.tick, format!("{why}: outer at ({}, {}), inner at ({}, {})", op.0 / U, op.1 / U, ip.0 / U, ip.1 / U));
        true
    }

    /// A water cell within 30 m of `p` on the naval grid (sea-lane maps only).
    fn wet_site(&self, v: &View, p: (i64, i64)) -> Option<(i64, i64)> {
        if self.naval_enemy.is_empty() {
            return None;
        }
        let ng = v.w.domain_grid(NavDomain::Naval);
        nearest_open_cell(ng, p, 30 * U, None)
    }

    /// An attack at `hp`: its approach gains weight; a direction no approach covers becomes
    /// a new one.
    fn fort_learn_approach(&self, v: &View, f: &mut Fortress, c: &Cfg, hp: (i64, i64)) {
        let home = v.start;
        let r = dist(home, hp);
        if r < c.inner_radius * U / 2 {
            return;
        }
        let d = dir(home, hp);
        let at = |len: i64| clamp_map(v.w, (home.0 + d.0 * len / DIR, home.1 + d.1 * len / DIR));
        let op = at(c.outer_radius * U);
        let near = f
            .groups
            .iter_mut()
            .filter(|g| g.ring == Ring::Outer)
            .min_by_key(|g| d2(g.center, op))
            .filter(|g| d2(g.center, op) <= sq(c.approach_merge * U * 3 / 2));
        if let Some(g) = near {
            g.weight += 1;
            return;
        }
        let land = |p: (i64, i64)| self.land.as_ref().is_none_or(|l| l.near(p, 2));
        let grid = v.w.domain_grid(NavDomain::Land);
        let (Some(op), Some(ip)) = (
            nearest_open_cell(grid, op, 12 * U, self.land.as_ref()).filter(|p| land(*p)),
            nearest_open_cell(grid, at(c.inner_radius * U), 12 * U, self.land.as_ref()).filter(|p| land(*p)),
        ) else {
            return;
        };
        if self.fort_add_approach(v, f, c, ip, op, "learned from an attack") {
            f.stats.approaches_learned += 1;
        }
    }

    /// Phase 206: the rings answer what the scouts saw, once per kind of sighting (the
    /// answers are slots that go ahead of the template's later slots):
    /// - aircraft: anti-air in the core (T1, two T2, T3) and T2 flak at every inner gate; a
    ///   big air force (power 600) adds T3 anti-air to the core and the main approach;
    /// - navy (on a map with a sea lane): a shore group at the naval home with torpedo
    ///   defence, sonar and point defence;
    /// - artillery structures: shields over the core and on the main approach, and a
    ///   second artillery piece there for counter-battery;
    /// - tactical missile launchers: two TMD in the core, one more on every approach,
    ///   firebase and big outpost;
    /// - experimentals: T3 point defence on the main approach and two T2 in the core.
    ///
    /// Strategic launchers are answered by the anti-nuke of the strategic layer, which
    /// already builds one on sight.
    fn fort_react(&self, v: &View, f: &mut Fortress) {
        use super::intel::{SEEN_AIR, SEEN_ARTY, SEEN_EXP, SEEN_NAVY, SEEN_TML};
        let tick = v.tick;
        let core = f.groups.iter().position(|g| g.ring == Ring::Core);
        let main = f.main_group();
        let fresh = |f: &Fortress, k: usize| self.intel.seen(k) && f.reacted & (1 << k) == 0;
        if fresh(f, SEEN_AIR) {
            f.reacted |= 1 << SEEN_AIR;
            if let Some(ci) = core {
                f.add_react_slots(ci, Def::Aa1, 1);
                f.add_react_slots(ci, Def::Aa2, 2);
                f.add_react_slots(ci, Def::Aa3, 1);
            }
            let inners: Vec<usize> =
                f.groups.iter().enumerate().filter(|(_, g)| g.ring == Ring::Inner && !g.dead).map(|(i, _)| i).collect();
            for gi in inners {
                f.add_react_slots(gi, Def::Aa2, 1);
            }
            f.note(tick, "enemy aircraft seen: anti-air added to the core and the inner gates".into());
        }
        if self.enemy_air_seen >= 600 && f.reacted & 0x80 == 0 && self.intel.seen(SEEN_AIR) {
            f.reacted |= 0x80;
            if let Some(ci) = core {
                f.add_react_slots(ci, Def::Aa3, 1);
            }
            if let Some(mi) = main {
                f.add_react_slots(mi, Def::Aa3, 1);
            }
            f.note(tick, format!("enemy air force of power {} seen: more T3 anti-air", self.enemy_air_seen));
        }
        if fresh(f, SEEN_NAVY) {
            f.reacted |= 1 << SEEN_NAVY;
            if let Some(home) = self.naval_home {
                let gi = f.add_group(Group {
                    ring: Ring::Outpost,
                    center: home,
                    dir: dir(home, self.intel.at[SEEN_NAVY]),
                    weight: 1,
                    wet: Some(home),
                    mexes: 0,
                    dead: false,
                    tick,
                    why: "shore defence (navy seen)",
                    guns_at: 0,
                    lost_early: 0,
                });
                f.add_react_slots(gi, Def::Torpedo, 1);
                f.add_react_slots(gi, Def::Sonar, 1);
                for s in f.slots.iter_mut().filter(|s| s.group == gi) {
                    s.react = true;
                }
                f.note(tick, format!("enemy navy seen: shore defence at ({}, {})", home.0 / U, home.1 / U));
            }
        }
        if fresh(f, SEEN_ARTY) {
            f.reacted |= 1 << SEEN_ARTY;
            if let Some(ci) = core {
                f.add_react_slots(ci, Def::Shield2, 1);
            }
            if let Some(mi) = main {
                f.add_react_slots(mi, Def::Shield2, 1);
                f.add_react_slots(mi, Def::Arty2, 1);
            }
            let at = self.intel.at[SEEN_ARTY];
            f.note(tick, format!("enemy artillery seen at ({}, {}): shields and counter-battery", at.0 / U, at.1 / U));
        }
        if fresh(f, SEEN_TML) {
            f.reacted |= 1 << SEEN_TML;
            if let Some(ci) = core {
                f.add_react_slots(ci, Def::Tmd, 2);
            }
            let others: Vec<usize> = f
                .groups
                .iter()
                .enumerate()
                .filter(|(_, g)| !g.dead && (matches!(g.ring, Ring::Outer | Ring::Firebase) || g.mexes >= 3))
                .map(|(i, _)| i)
                .collect();
            for gi in others {
                f.add_react_slots(gi, Def::Tmd, 1);
            }
            f.note(tick, "enemy tactical missile launcher seen: TMD in the core and on every front".into());
        }
        if fresh(f, SEEN_EXP) {
            f.reacted |= 1 << SEEN_EXP;
            if let Some(mi) = main {
                f.add_react_slots(mi, Def::Pd3, 1);
            }
            if let Some(ci) = core {
                f.add_react_slots(ci, Def::Pd2, 2);
            }
            f.note(tick, "enemy experimental seen: heavier point defence".into());
        }
        // A firebase planned after a launcher was seen gets its TMD too.
        if f.reacted & (1 << SEEN_TML) != 0 {
            let bare: Vec<usize> = f
                .groups
                .iter()
                .enumerate()
                .filter(|(i, g)| {
                    g.ring == Ring::Firebase && !g.dead && !f.slots.iter().any(|s| s.group == *i && s.def == Def::Tmd)
                })
                .map(|(i, _)| i)
                .collect();
            for gi in bare {
                f.add_react_slots(gi, Def::Tmd, 1);
            }
        }
    }

    /// Phase 206b: the turtle's answers grow with what was seen (one more answer per step of
    /// the threat, checked once a minute), and its endgame is chosen from scouting once T3
    /// stands (re-chosen when the plan is blocked: an anti-nuke seen, no artillery site).
    fn fort_turtle(&mut self, v: &View, f: &mut Fortress, bt: &BaseThreat) {
        let tick = v.tick;
        let tier = v.engineers.iter().map(|e| e.tier).max().unwrap_or(1);
        let core = f.groups.iter().position(|g| g.ring == Ring::Core);
        let main = f.main_group();
        if tick >= f.last_scale + 600 {
            f.last_scale = tick;
            // Air: one more anti-air per 300 power of enemy aircraft seen, up to 8.
            let air_want = (self.enemy_air_seen / 300).clamp(0, 8) as u8;
            if f.scaled[0] < air_want {
                f.scaled[0] += 1;
                let def = if tier >= 3 {
                    Def::Aa3
                } else if tier >= 2 {
                    Def::Aa2
                } else {
                    Def::Aa1
                };
                let gi = if f.scaled[0] % 2 == 1 { core } else { main.or(core) };
                if let Some(gi) = gi {
                    f.add_react_slots(gi, def, 1);
                    f.note(tick, format!("enemy air power {}: {} more", self.enemy_air_seen, def.name()));
                }
            }
            // Navy: torpedo defence at the shore by the enemy fleet's power (one per 500).
            let fleet = self.fleet.enemy.filter(|(.., t)| tick < *t + 3_000).map_or(0, |(_, p, _)| p);
            let navy_want = (fleet / 500).clamp(0, 4) as u8;
            if f.scaled[1] < navy_want
                && let Some(gi) = f.groups.iter().position(|g| g.why == "shore defence (navy seen)")
            {
                f.scaled[1] += 1;
                f.add_react_slots(gi, Def::Torpedo, 1);
                if tier >= 2 {
                    f.add_react_slots(gi, Def::Pd2, 1);
                }
                f.note(tick, format!("enemy fleet power {fleet}: more shore defence"));
            }
            // Land attacks: point defence on the approach that was hit, by the attack's size.
            let land_want = (f.hit_peak / 400).clamp(0, 6) as u8;
            if f.scaled[2] < land_want {
                f.scaled[2] += 1;
                let hp = bt.pos.unwrap_or(v.start);
                let gi = f
                    .groups
                    .iter()
                    .enumerate()
                    .filter(|(_, g)| matches!(g.ring, Ring::Outer | Ring::Inner) && !g.dead)
                    .min_by_key(|(i, g)| (d2(g.center, hp), *i))
                    .map(|(i, _)| i)
                    .or(core);
                if let Some(gi) = gi {
                    let def = if tier >= 3 {
                        Def::Pd3
                    } else if tier >= 2 {
                        Def::Pd2
                    } else {
                        Def::Pd1
                    };
                    f.add_react_slots(gi, def, 1);
                    f.note(tick, format!("attack of power {}: {} more", f.hit_peak, def.name()));
                }
            }
            // Artillery: shields over the core and the main approach as the enemy's guns grow.
            let arty_want = (self.enemy_arty_dps / 60).clamp(0, 3) as u8;
            if f.scaled[3] < arty_want && tier >= 2 {
                f.scaled[3] += 1;
                let gi = if f.scaled[3] % 2 == 1 { core } else { main.or(core) };
                if let Some(gi) = gi {
                    f.add_react_slots(gi, Def::Shield2, 1);
                    f.note(tick, format!("enemy artillery dps {}: one more shield", self.enemy_arty_dps));
                }
            }
        }
        // Endgame: chosen once T3 stands, re-checked every three minutes.
        let t3 = v.factories.iter().any(|x| x.tier >= 3) || tier >= 3;
        if !t3 || (f.finisher.is_some() && tick < f.finisher_tick + 1_800) {
            return;
        }
        let smd = self.strat.structs.values().filter(|x| x.smd_radius > 0).count() as u32;
        let shields = self.strat.structs.values().filter(|x| x.shield_radius > 0).count() as u32;
        let aa = v.focus.map_or(0, |(_, fs)| {
            let tm = self.tm();
            tm.sum(&tm.anti_air, fs, 80 * U)
        });
        let input = EndIn {
            smd,
            shields,
            aa,
            def: i64::from(self.enemy_def_seen),
            arty_site: self.arty_site(v).is_some(),
            nuke: has(v.w, &v.f.strat_missile),
            exp: self.choose_experimental(v, None).is_some(),
        };
        let wts = finisher_weights(&input);
        let blocked = f.finisher.is_some_and(|x| wts[Finisher::ALL.iter().position(|y| *y == x).unwrap_or(0)] == 0);
        f.finisher_tick = tick;
        if f.finisher.is_some() && !blocked {
            return;
        }
        let total: u32 = wts.iter().sum();
        if total == 0 {
            return;
        }
        let mut r = (self.rand() % u64::from(total)) as u32;
        let mut pick = Finisher::T3Land;
        for (i, w) in wts.iter().enumerate() {
            if r < *w {
                pick = Finisher::ALL[i];
                break;
            }
            r -= *w;
        }
        f.note(
            tick,
            format!(
                "endgame: {} (weights exp {} nuke {} arty {} T3 land {}; enemy anti-nukes {smd}, shields {shields}, \
                 anti-air {aa}, defence {})",
                pick.name(),
                wts[0],
                wts[1],
                wts[2],
                wts[3],
                input.def
            ),
        );
        f.finisher = Some(pick);
    }

    /// Outposts for extractor clusters away from the base.
    fn fort_outposts(&self, v: &View, f: &mut Fortress, c: &Cfg) {
        if v.inc_m_s() < c.outpost_income {
            return;
        }
        let far = sq((c.outpost_dist * U).max((c.outer_radius + 10) * U));
        let mut mexes: Vec<(i64, i64)> = v.mexes.iter().map(|m| pos(m)).filter(|p| d2(*p, v.start) > far).collect();
        mexes.sort();
        for m in mexes {
            if f.groups.iter().filter(|g| g.ring == Ring::Outpost).count() >= MAX_OUTPOSTS {
                break;
            }
            if f.groups.iter().any(|g| matches!(g.ring, Ring::Outpost | Ring::Outer) && d2(g.center, m) <= sq(22 * U)) {
                continue;
            }
            let n = v.mexes.iter().filter(|x| d2(pos(x), m) <= sq(20 * U)).count() as u32;
            // Phase 206b: the turtle fortifies clusters, not every lone extractor (its crew
            // walked to single extractors 300 m away and lost the guns there).
            if f.turtle && (n < 2 || v.focus.is_some_and(|(_, fs)| d2(m, v.start) * 100 > d2(fs, v.start) * 20)) {
                continue;
            }
            let wet = self.wet_site(v, m);
            let d = v.focus.map_or_else(|| dir(v.start, m), |(_, fs)| dir(m, fs));
            f.add_group(Group {
                ring: Ring::Outpost,
                center: m,
                dir: d,
                weight: 1,
                wet,
                mexes: n,
                dead: false,
                tick: v.tick,
                why: "extractor outpost",
                guns_at: 0,
                lost_early: 0,
            });
            f.note(v.tick, format!("outpost for {n} extractor(s) at ({}, {})", m.0 / U, m.1 / U));
        }
    }

    /// Siege creep: a forward firebase within artillery range of known enemy structures.
    fn fort_firebase(&self, v: &View, f: &mut Fortress, c: &Cfg) {
        let tick = v.tick;
        // A firebase whose defences are all gone after losses is given up.
        for gi in 0..f.groups.len() {
            if f.groups[gi].ring != Ring::Firebase || f.groups[gi].dead {
                continue;
            }
            let slots: Vec<&Slot> = f.slots.iter().filter(|s| s.group == gi).collect();
            let lost: u32 = slots.iter().map(|s| s.lost).sum();
            let standing = slots.iter().any(|s| s.unit.is_some());
            if lost >= 3 && !standing {
                f.groups[gi].dead = true;
                if f.groups[gi].guns_at == 0 {
                    f.stats.fb_lost_before_guns += 1;
                }
                f.note(tick, format!("firebase {gi} given up after {lost} losses"));
            }
        }
        let fb_income = if f.turtle { c.t_firebase_income } else { c.firebase_income };
        if (f.stats.firebases as i64) >= c.firebase_max || v.inc_m_s() < fb_income {
            return;
        }
        if tick < f.last_firebase + 1_800 || f.path_out.len() < 2 {
            return;
        }
        let Some(Some(arty)) = f.types.get(&Def::Arty2) else { return };
        let Some(t) = v.w.catalog().get(arty) else { return };
        if !v.engineers.iter().any(|e| f.crew.contains(&e.id) && e.tier >= 2) {
            return;
        }
        let range = t.max_range();
        if range <= 20 * U {
            return;
        }
        // The frontline must be built (its artillery standing) before the line moves on.
        if let Some(fi) = f.frontline() {
            let ready = f.slots.iter().filter(|s| s.group == fi && s.def == Def::Arty2).all(|s| s.unit.is_some());
            if !ready {
                return;
            }
        }
        // Target: the closest remembered enemy structure, else the focus start.
        let home = v.start;
        let target =
            self.strat.structs.values().map(|s| s.pos).min_by_key(|p| (d2(*p, home), *p)).or(v.focus.map(|x| x.1));
        let Some(target) = target else { return };
        // Three quarters of the range: the guns stand a few metres off the centre and the
        // remembered structures are not the only targets near it.
        let reach = range * 3 / 4;
        let p = f.path_out.windows(2).find_map(|w2| {
            let (a, b) = (w2[0], w2[1]);
            let len = dist(a, b).max(1);
            let mut s = 0;
            while s <= len {
                let q = (a.0 + (b.0 - a.0) * s / len, a.1 + (b.1 - a.1) * s / len);
                if d2(q, target) <= sq(reach) {
                    return Some(q);
                }
                s += 2 * U;
            }
            None
        });
        let Some(p) = p else { return };
        if d2(p, home) <= sq((c.outer_radius + 12) * U) {
            return;
        }
        if f.groups.iter().any(|g| g.ring == Ring::Firebase && !g.dead && d2(g.center, p) <= sq(20 * U)) {
            return;
        }
        let tm = self.tm();
        let threat = tm.surface_threat(p, 24 * U);
        let own: i64 = self.task_units(v, Task::Army).iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
        if threat > c.firebase_threat && own < threat * 2 {
            return;
        }
        f.last_firebase = tick;
        f.stats.firebases += 1;
        f.add_group(Group {
            ring: Ring::Firebase,
            center: p,
            dir: dir(p, target),
            weight: 1,
            wet: None,
            mexes: 0,
            dead: false,
            tick,
            why: "siege firebase",
            guns_at: 0,
            lost_early: 0,
        });
        f.note(
            tick,
            format!(
                "siege firebase at ({}, {}) on ({}, {}), {} m away",
                p.0 / U,
                p.1 / U,
                target.0 / U,
                target.1 / U,
                dist(p, target) / U
            ),
        );
    }

    /// Binds finished defences to their slots, notices losses, drops stale orders.
    fn fort_track(&self, v: &View, f: &mut Fortress) {
        let w = v.w;
        let tick = v.tick;
        let me = self.army;
        let mut lost_now: Vec<(usize, String)> = Vec::new();
        let mut built_now: Vec<(usize, bool)> = Vec::new();
        for (i, s) in f.slots.iter_mut().enumerate() {
            if let Some(id) = s.unit {
                if !w.unit(id).is_some_and(|u| u.alive && u.army == me) {
                    s.unit = None;
                    s.issued = 0;
                    s.builder = None;
                    s.lost += 1;
                    s.rebuild = true;
                    lost_now.push((i, s.ty.clone()));
                }
                continue;
            }
            let Some(site) = s.site else { continue };
            if s.ty.is_empty() {
                continue;
            }
            let found = w
                .units()
                .filter(|u| u.army == me && u.alive && u.type_id == s.ty && d2(pos(u), site) <= sq(3 * U))
                .map(|u| u.id)
                .min();
            if let Some(id) = found {
                s.unit = Some(id);
                s.built += 1;
                s.issued = 0;
                s.builder = None;
                built_now.push((i, s.rebuild));
                s.rebuild = false;
                continue;
            }
            if s.issued == 0 {
                continue;
            }
            // Still being built by its builder?
            let busy = s.builder.and_then(|b| w.unit(b)).is_some_and(|b| {
                b.alive
                    && (b.build.as_ref().is_some_and(|j| j.unit_type == s.ty && d2((j.x, j.y), site) <= sq(3 * U))
                        || b.orders.iter().any(|o| {
                            matches!(o, UnitOrder::Build { unit_type, x, y } if *unit_type == s.ty && d2((*x, *y), site) <= sq(3 * U))
                        }))
            });
            if !busy && tick > s.issued + ISSUE_TIMEOUT {
                // The order went nowhere: refund and plan again (a rebuild keeps its site).
                f.stats.def_spent -= s.cost;
                s.cost = 0;
                s.issued = 0;
                s.builder = None;
                s.retry = tick + RETRY_AFTER;
                if !s.rebuild {
                    s.site = None;
                }
            }
        }
        for (i, ty) in lost_now {
            f.stats.def_lost += 1;
            let g = f.slots[i].group;
            if f.groups[g].ring == Ring::Firebase && f.groups[g].guns_at == 0 {
                f.groups[g].lost_early += 1;
            }
            f.note(tick, format!("lost {} ({ty}) of {} group {g}", f.slots[i].def.name(), f.groups[g].ring.name()));
        }
        for (i, rebuilt) in built_now {
            f.stats.def_built += 1;
            if rebuilt {
                f.stats.rebuilt += 1;
            }
            let s = &f.slots[i];
            let g = s.group;
            if f.groups[g].ring == Ring::Firebase
                && f.groups[g].guns_at == 0
                && matches!(s.def, Def::Pd2 | Def::Arty2 | Def::Pd3)
            {
                f.groups[g].guns_at = tick;
                f.stats.fb_guns_up += 1;
            }
            let s = &f.slots[i];
            if f.log.len() < LOG_MAX / 2 || rebuilt {
                let site = s.site.unwrap_or_default();
                let line = format!(
                    "{} {} ({}) at ({}, {}) in {} group {g}",
                    if rebuilt { "rebuilt" } else { "built" },
                    s.def.name(),
                    s.ty,
                    site.0 / U,
                    site.1 / U,
                    f.groups[g].ring.name()
                );
                f.note(tick, line);
            }
        }
        f.repairing.retain(|e, t| {
            w.unit(*t).is_some_and(|u| u.alive && u.hp < u.max_hp)
                && w.unit(*e).is_some_and(|u| matches!(u.orders.front(), Some(UnitOrder::Repair(x)) if x == t))
        });
    }

    /// Whether slot `s` may be started now (tech, income, conditions).
    fn fort_slot_open(&self, v: &View, f: &Fortress, s: &Slot) -> bool {
        let g = &f.groups[s.group];
        if g.dead || s.unit.is_some() || s.issued > 0 || v.tick < s.retry {
            return false;
        }
        if !matches!(f.types.get(&s.def), Some(Some(_))) {
            return false;
        }
        if v.inc_m_s() < s.def.min_income() && !s.rebuild {
            return false;
        }
        match s.def {
            Def::Torpedo | Def::Sonar => g.wet.is_some(),
            Def::Aa3 => self.enemy_air_seen > 0 || v.tick >= 9_000,
            // Phase 206b: the turtle's core TMD comes with its first T2 defences (FA's turtle
            // builds T2 point defence, anti-air and TMD as one group).
            Def::Tmd if f.turtle && g.ring == Ring::Core => v.tick >= 4_800 || self.intel.seen(super::intel::SEEN_TML),
            Def::Tmd => {
                v.tick >= 7_200
                    || self.strat.structs.values().any(|x| x.role == Role::MissileSilo && x.tier <= 2)
                    || (v.p.intel > 0 && self.intel.seen(super::intel::SEEN_TML))
            }
            Def::Wall => {
                // Walls go in front of standing point defences only.
                f.slots.iter().any(|x| x.group == s.group && x.def == Def::Pd1 && x.unit.is_some())
            }
            Def::Stealth => v.inc_m_s() >= 30,
            _ => true,
        }
    }

    /// Where slot `s` wants to stand (before the free-site search).
    fn fort_desired(&self, v: &View, f: &Fortress, s: &Slot) -> (i64, i64) {
        let g = &f.groups[s.group];
        if let Some(site) = s.site {
            return site;
        }
        let (c, d) = (g.center, g.dir);
        let lat = (-d.1, d.0);
        let off = |fwd: i64, side: i64| {
            clamp_map(v.w, (c.0 + (d.0 * fwd + lat.0 * side) / DIR, c.1 + (d.1 * fwd + lat.1 * side) / DIR))
        };
        let k = i64::from(s.k);
        let pd_side = |j: i64| [0, -7, 7, -14][(j as usize) % 4] * U;
        // Phase 206b: the turtle's core perimeter stands around the factories, facing the
        // threat and both flanks (not on the start point, where the factories are).
        if f.turtle && g.ring == Ring::Core {
            let ring = |j: i64, r: i64| {
                let (fw, sd) = [(1, 0), (0, 1), (0, -1), (-1, 0), (1, 1), (1, -1)][(j as usize) % 6];
                off(fw * r, sd * r)
            };
            match s.def {
                Def::Pd1 => return ring(k, 16 * U),
                Def::Pd2 => return ring(k + 4, 15 * U),
                Def::Aa1 | Def::Aa2 | Def::Aa3 => return ring(k + 1 + i64::from(s.def == Def::Aa2), 11 * U),
                Def::Tmd => return ring(k + 3, 9 * U),
                _ => {}
            }
        }
        match s.def {
            Def::Pd1 => off(4 * U, pd_side(k)),
            Def::Pd2 => off(5 * U, pd_side(k + 1)),
            Def::Pd3 => off(5 * U, 10 * U),
            Def::Wall => {
                let j = k / 3;
                off(8 * U, pd_side(j) + (k % 3 - 1) * 2 * U)
            }
            Def::Aa1 | Def::Aa2 | Def::Aa3 => {
                let side = match s.def {
                    Def::Aa1 => 0,
                    Def::Aa2 => 8,
                    _ => -8,
                };
                off(-4 * U, side * U)
            }
            Def::Tmd => off(-2 * U, 5 * U),
            Def::Arty2 => off(-9 * U, k * 6 * U),
            Def::Shield2 | Def::Shield3 if g.ring == Ring::Core => self.fort_valuable_site(v, f),
            Def::Shield2 | Def::Shield3 => off(-U, 0),
            Def::Tml => off(-12 * U, -4 * U),
            Def::Radar => off(-6 * U, -6 * U),
            Def::Torpedo | Def::Sonar => g.wet.unwrap_or(c),
            Def::Stealth | Def::EngStation => off(0, 0),
        }
    }

    /// The most valuable own structure not yet under a shield (core shields go there).
    fn fort_valuable_site(&self, v: &View, f: &Fortress) -> (i64, i64) {
        let w = v.w;
        let cat = w.catalog();
        let me = self.army;
        let shields: Vec<((i64, i64), i64)> = w
            .units()
            .filter(|u| u.army == me && u.role == Role::Shield)
            .map(|u| (pos(u), u.shield_radius.max(10 * U)))
            .chain(
                f.slots
                    .iter()
                    .filter(|s| matches!(s.def, Def::Shield2 | Def::Shield3) && s.issued > 0)
                    .filter_map(|s| s.site.map(|p| (p, 12 * U))),
            )
            .collect();
        w.units()
            .filter(|u| {
                u.army == me
                    && u.role.is_structure()
                    && !matches!(u.role, Role::Wall | Role::Shield | Role::Extractor)
                    && d2(pos(u), v.start) <= sq(60 * U)
            })
            .filter(|u| !shields.iter().any(|(p, r)| d2(*p, pos(u)) <= sq(*r * 3 / 5)))
            .map(|u| (cat.get(&u.type_id).map(|t| t.cost_mass / SCALE).unwrap_or(0), u.id, pos(u)))
            .max_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)))
            .map(|x| x.2)
            .unwrap_or(v.start)
    }

    /// Crew orders: rebuild, repair, build the next slot, reclaim the kill zone, assist.
    pub(super) fn fort_crew(&mut self, v: &mut View, bt: &BaseThreat, out: &mut Out) {
        let Some(mut f) = self.fort.take() else { return };
        let c = cfg();
        let tick = v.tick;
        let p = v.p;
        let attacked = f.last_hit > 0 && tick < f.last_hit + c.attack_window as u64;
        let crew: Vec<&Unit> = v.engineers.iter().copied().filter(|e| f.crew.contains(&e.id)).collect();
        // Tech and economy first: at most `cap` new defences under construction at once —
        // one per 15 mass/s, halved in a mass stall, one while a T1 factory upgrade needs
        // the mass, none while a factory goes to T3 (unless attacked). Rebuilds are not
        // capped.
        let upgrading_fac = v.factories.iter().any(|x| upgrading(x));
        let to_t3 = v.factories.iter().any(|x| x.tier >= 2 && upgrading(x));
        let tech_hold = !attacked && upgrading_fac && v.mass < 100 * U && v.inc_m_s() < 40;
        // Phase 206b: the turtle builds two defences at once from the start, one more per
        // 10 mass/s, and keeps one going through its T3 upgrade (one at a time held it at a
        // defence a minute for the first twelve minutes).
        let mut cap =
            if f.turtle { 2 + (v.inc_m_s() / 10).max(0) as usize } else { 1 + (v.inc_m_s() / 15).max(0) as usize };
        if v.mass_stall() {
            cap = cap.div_ceil(2);
        }
        if tech_hold {
            cap = 1 + usize::from(f.turtle);
        }
        if to_t3 && !attacked {
            cap = usize::from(f.turtle);
        }
        let mut pending = f.slots.iter().filter(|s| s.issued > 0 && s.unit.is_none() && !s.rebuild).count();
        // Phase 206: a firebase without a gun yet has its own lane — one of its slots under
        // construction at a time, outside the cap (which a T3 upgrade holds at zero for
        // minutes) — so its guns stand before the enemy finds it.
        let fb_open = |f: &Fortress, s: &Slot| {
            p.intel > 0 && f.groups[s.group].ring == Ring::Firebase && f.groups[s.group].guns_at == 0 && !s.rebuild
        };
        // ... and its crew walks out only once the escort stands there: own power around the
        // firebase twice the enemy's remembered there, and at least a small army (a lone
        // engineer walking 100 m to the front died on the way and the guns never stood).
        let escorted: BTreeSet<usize> = {
            let tm = self.tm();
            f.groups
                .iter()
                .enumerate()
                .filter(|(_, g)| g.ring == Ring::Firebase && !g.dead && g.guns_at == 0)
                .filter(|(_, g)| {
                    let own = tm.sum(&tm.ally, g.center, 30 * U);
                    own >= 200 && own >= 2 * tm.surface_threat(g.center, 30 * U)
                })
                .map(|(i, _)| i)
                .collect()
        };
        let mut fb_pending = f.slots.iter().any(|s| fb_open(&f, s) && s.issued > 0 && s.unit.is_none());

        let mut order: Vec<(u32, std::cmp::Reverse<i64>, usize)> = f
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| self.fort_slot_open(v, &f, s))
            .map(|(i, s)| {
                let g = &f.groups[s.group];
                let main = Some(s.group) == f.main_group() || g.ring != Ring::Outer;
                let mut pr = if f.turtle {
                    priority_turtle(g.ring, s.def, main, s.rebuild, attacked)
                } else {
                    priority(g.ring, s.def, main, s.rebuild, attacked)
                };
                if p.intel > 0 && !s.rebuild {
                    // Phase 206: answers to sightings come before the template's later slots,
                    // and a firebase raises its guns before its shield and artillery.
                    if s.react {
                        pr = pr.min(16);
                    }
                    if g.ring == Ring::Firebase {
                        pr = match s.def {
                            Def::Pd2 => 17,
                            Def::Shield2 => 24,
                            Def::Arty2 => 25,
                            _ => pr,
                        };
                    }
                }
                (pr, std::cmp::Reverse(g.weight), i)
            })
            .collect();
        order.sort();
        // Slots handed out (or found unplaceable) this think.
        let mut taken: BTreeSet<usize> = BTreeSet::new();
        let mut assists: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
        for e in crew {
            if !out.room() {
                break;
            }
            let idle = is_idle(e);
            let assisting = matches!(e.orders.front(), Some(UnitOrder::Assist(_)));
            if !(idle || assisting) || self.recent(e.id, tick, if idle { p.reorder } else { 150 }) {
                continue;
            }
            let ep = pos(e);
            // 1. + 3. Rebuilds come first in `order`, then new slots by priority.
            let mut issued = false;
            // Phase 206b: the turtle saves for its next slot instead of letting cheaper,
            // later slots spend the budget first (its core shields never stood before).
            let mut saving = false;
            for &(prio, _, si) in &order {
                if taken.contains(&si) {
                    continue;
                }
                if saving && prio > 0 {
                    break;
                }
                let s = &f.slots[si];
                if fb_open(&f, s) && !escorted.contains(&s.group) {
                    continue;
                }
                let Some(Some(ty)) = f.types.get(&s.def).cloned() else { continue };
                let Some(t) = v.w.catalog().get(&ty) else { continue };
                if !builder_may_build(v.w, v.f, e, &ty) || e.tier < t.tier.min(3) {
                    continue;
                }
                let cost = (t.cost_mass / SCALE).max(1);
                let rebuild = prio == 0;
                // Phase 206: one answer to a sighting may start even while the tech hold
                // keeps the cap at zero.
                let react_ok = p.intel > 0 && s.react && pending < cap.max(1);
                let fb_lane = fb_open(&f, s) && !fb_pending;
                if !rebuild && pending >= cap && !react_ok && !fb_lane {
                    continue;
                }
                let credit = if rebuild || (p.intel > 0 && s.react) || fb_lane { c.allowance } else { 0 };
                if f.stats.def_spent + cost > f.budget(&c, tick) + credit {
                    // A slot that has waited three minutes for its budget no longer blocks
                    // the cheaper ones behind it.
                    if f.turtle && !rebuild {
                        let sl = &mut f.slots[si];
                        if sl.saving_since == 0 {
                            sl.saving_since = tick;
                        }
                        if tick < sl.saving_since + 1_800 {
                            saving = true;
                        }
                    }
                    continue;
                }
                let want = self.fort_desired(v, &f, s);
                let site = if s.rebuild && s.site.is_some() && v.w.site_is_free(&ty, want.0, want.1) {
                    Some(want)
                } else {
                    // Phase 206b: the turtle widens the search in its packed core (its core
                    // shields found no free site next to the factories and never stood).
                    let wide = if f.turtle { 12 } else { 5 };
                    self.find_site(v, &ty, want, 5)
                        .or_else(|| (wide > 5).then(|| self.find_site(v, &ty, want, wide)).flatten())
                };
                taken.insert(si);
                let Some(site) = site else { continue };
                // No crew walks into a fight: a contested site waits (the threat map is
                // the AI's own scouting, as for every other build).
                let contested = {
                    let tm = self.tm();
                    tm.surface_threat(site, 20 * U) > tm.sum(&tm.ally, site, 20 * U) * 2 + 60
                };
                if contested {
                    continue;
                }
                let items = vec![(ty.clone(), site)];
                self.issue_builds(v, e.id, items, out);
                let s = &mut f.slots[si];
                s.ty = ty;
                s.site = Some(site);
                s.issued = tick;
                s.builder = Some(e.id);
                s.cost = cost;
                f.stats.def_spent += cost;
                if fb_lane {
                    fb_pending = true;
                } else if !rebuild {
                    pending += 1;
                }
                issued = true;
                break;
            }
            if issued {
                continue;
            }
            // 2. Repair the most damaged defence in reach of the rings.
            let tm = self.tm();
            let target =
                v.w.units()
                    .filter(|u| {
                        u.army == self.army
                            && u.alive
                            && u.role.is_structure()
                            && u.hp * 100 < u.max_hp * c.repair_pct
                            && !f.repairing.values().any(|t| *t == u.id)
                            && d2(pos(u), ep) <= sq(80 * U)
                            && tm.surface_threat(pos(u), 12 * U) <= tm.sum(&tm.ally, pos(u), 16 * U) * 2 + 60
                    })
                    .min_by_key(|u| (u.hp * 100 / u.max_hp.max(1), u.id))
                    .map(|u| u.id);
            if let Some(t) = target {
                if out.push(Command::Repair { units: vec![e.id], target: t, queue: false }) {
                    self.mark(&[e.id], tick);
                    f.repairing.insert(e.id, t);
                    f.stats.repairs += 1;
                }
                continue;
            }
            // 4. Help a crew build nearby (tiered builds go faster), else reclaim what
            // died at the walls.
            let crew_build = v
                .engineers
                .iter()
                .filter(|b| {
                    b.id != e.id && f.crew.contains(&b.id) && b.build.is_some() && d2(pos(b), ep) <= sq(150 * U)
                })
                .min_by_key(|b| (d2(pos(b), ep), b.id))
                .map(|b| b.id);
            if idle && let Some(t) = crew_build {
                assists.entry(t).or_default().push(e.id);
                continue;
            }
            let tm = self.tm();
            if v.mass * 10 < v.mass_cap * 8 {
                let zone = f
                    .groups
                    .iter()
                    .filter(|g| matches!(g.ring, Ring::Outer | Ring::Inner | Ring::Firebase) && !g.dead)
                    .filter_map(|g| v.w.reclaimable_mass_near(g.center, 30 * U))
                    .filter(|wp| {
                        tm.surface_threat(*wp, U) <= p.mex_danger && bt.pos.is_none_or(|b| d2(b, *wp) > sq(25 * U))
                    })
                    .min_by_key(|wp| (d2(*wp, ep), *wp));
                if let Some(wp) = zone {
                    if out.push(Command::Reclaim { units: vec![e.id], x: wp.0, y: wp.1, queue: false }) {
                        self.mark(&[e.id], tick);
                        f.stats.reclaims += 1;
                    }
                    continue;
                }
            }
            // 5. Help: a crew build in progress, else the usual assist targets.
            if !idle {
                continue;
            }
            let crew_build = v
                .engineers
                .iter()
                .filter(|b| b.id != e.id && f.crew.contains(&b.id) && b.build.is_some())
                .min_by_key(|b| (d2(pos(b), ep), b.id))
                .map(|b| b.id);
            if let Some(t) = crew_build.or_else(|| self.assist_target(v, ep, None)) {
                assists.entry(t).or_default().push(e.id);
            }
        }
        for (t, ids) in assists {
            if out.push(Command::Assist { units: ids.clone(), target: t, queue: false }) {
                self.mark(&ids, tick);
            }
        }
        self.fort = Some(f);
    }

    /// Doom pushes: the army banks behind the walls; a trigger launches it all at once.
    pub(super) fn fort_push(&mut self, v: &View, bt: &BaseThreat, out: &mut Out) {
        let Some(mut f) = self.fort.take() else { return };
        let c = cfg();
        let tick = v.tick;
        let army = self.task_units(v, Task::Army);
        let power: i64 = army.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
        // A push ends when the army is back in its bank.
        if f.pushing && self.phase == Phase::Gather {
            f.pushing = false;
            f.last_end = tick;
            if let Some(p) = f.stats.pushes.last_mut() {
                p.end = tick;
                p.end_power = power;
            }
        }
        if self.phase == Phase::Attack && !f.pushing {
            // The brain's own launch (its power-vs-defence check, with the fortress's
            // stricter `attack_ratio` / `min_attack_power`) or an allied joint push.
            f.pushing = true;
            f.stats.pushes.push(Push {
                tick,
                trigger: Trigger::Advantage,
                units: army.len(),
                power,
                target: self.target.unwrap_or(v.gather),
                end: 0,
                end_power: 0,
            });
        }
        self.fort_acu_upgrade(v, &mut f, &c, out);
        self.fort_engineers(v, out);
        self.fort_shields(v, out);
        if self.phase == Phase::Gather && bt.power == 0 && !army.is_empty() {
            let exp_target =
                self.strat.exps.values().filter(|o| o.mode == strategic::ExpMode::Attack).find_map(|o| o.target);
            let target = self.choose_target(v, v.gather, power, None);
            let cap = v.w.options().unit_cap;
            let input = PushIn {
                tick,
                power,
                units: army.len(),
                risk: target.map(|t| t.1).or(exp_target.map(|_| 0)),
                last_end: f.last_end,
                cleared_at: f.cleared_at,
                hit_peak: f.hit_peak,
                tech_event: f.tech_event,
                exp_attacking: exp_target.is_some(),
                capped: cap > 0 && v.w.army_unit_count(self.army) * 100 >= cap * 85,
            };
            if let Some(trig) = push_trigger(&c, &input) {
                let goal = if trig == Trigger::Spearhead { exp_target } else { target.map(|t| t.0) };
                if let Some(t) = goal {
                    self.set_phase(Phase::Attack, tick);
                    self.target = Some(t);
                    self.attack_power = power.max(1);
                    self.waves += 1;
                    let ids: Vec<UnitId> = army.iter().map(|u| u.id).collect();
                    self.push_group(out, ids, t, 0, tick);
                    f.pushing = true;
                    f.tech_event = false;
                    if trig == Trigger::Counter {
                        f.hit_peak = 0;
                        f.cleared_at = 0;
                    }
                    f.stats.pushes.push(Push {
                        tick,
                        trigger: trig,
                        units: army.len(),
                        power,
                        target: t,
                        end: 0,
                        end_power: 0,
                    });
                    f.note(
                        tick,
                        format!(
                            "push ({}) with {} units, power {power}, at ({}, {})",
                            trig.name(),
                            army.len(),
                            t.0 / U,
                            t.1 / U
                        ),
                    );
                }
            }
        }
        self.fort = Some(f);
    }

    /// Tiered engineers for the crew: the economy keeps T1 engineers until T3, but T2
    /// defences need a T2 builder. An idle T2+ land factory (before the usual factory plan
    /// gives it work) makes one when the army has too few.
    fn fort_engineers(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let inc = v.inc_m_s();
        let want = 1 + usize::from(inc >= 40) + usize::from(inc >= 80);
        let have = v.engineers.iter().filter(|e| e.tier == 2).count()
            + v.engineers.iter().filter(|e| e.tier >= 3).count().min(1);
        let tiered = |t: &str| {
            (!v.f.t2_engineer.is_empty() && t == v.f.t2_engineer)
                || (!v.f.t3_engineer.is_empty() && t == v.f.t3_engineer)
        };
        let queued: usize = v
            .factories
            .iter()
            .map(|x| {
                x.production.iter().filter(|t| tiered(t)).count()
                    + usize::from(x.build.as_ref().is_some_and(|j| tiered(&j.unit_type)))
            })
            .sum();
        if have + queued >= want || !out.room() || v.w.at_unit_cap(self.army) {
            return;
        }
        // Never the factory the tech-up is about to upgrade (it must stay idle for it).
        let teching = self.pick_factory_upgrade(v).map(|(id, _)| id);
        let fac = v
            .factories
            .iter()
            .filter(|x| {
                x.role == Role::Factory
                    && Some(x.id) != teching
                    && x.tier >= 2
                    && !upgrading(x)
                    && x.production.is_empty()
                    && x.build.is_none()
                    && x.orders.is_empty()
                    && !self.recent(x.id, tick, v.p.reorder)
            })
            .min_by_key(|x| (x.tier, x.id));
        let Some(fac) = fac else { return };
        let Some(ty) = Self::engineer_for(v, fac.tier.min(2)) else { return };
        if out.push(Command::Produce { factory: fac.id, unit_type: ty, count: 1 }) {
            self.mark(&[fac.id], tick);
        }
    }

    /// Mobile shield generators (no weapons, so no army task) follow the army: at home they
    /// wait at the rally, on a push they guard a unit at the front.
    fn fort_shields(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let me = self.army;
        let gens: Vec<&Unit> =
            v.w.units()
                .filter(|u| {
                    u.army == me
                        && u.alive
                        && u.role == Role::Mobile
                        && u.weapons.is_empty()
                        && u.shield_max_hp > 0
                        && u.domain != NavDomain::Air
                        && u.drone_of.is_none()
                })
                .collect();
        if gens.is_empty() {
            return;
        }
        let army = self.task_units(v, Task::Army);
        let pushing = self.phase == Phase::Attack;
        let mut front: Vec<&Unit> = army.iter().copied().filter(|u| d2(pos(u), v.gather) > sq(30 * U)).collect();
        front.sort_by_key(|u| (std::cmp::Reverse(d2(pos(u), v.gather)), u.id));
        for (k, g) in gens.iter().enumerate() {
            if !out.room() || self.recent(g.id, tick, 150) {
                continue;
            }
            if pushing && !front.is_empty() {
                let t = front[k % front.len()].id;
                if !matches!(g.orders.front(), Some(UnitOrder::Guard(x)) if *x == t)
                    && out.push(Command::Guard { units: vec![g.id], target: t, queue: false })
                {
                    self.mark(&[g.id], tick);
                }
            } else if !pushing
                && ((d2(pos(g), v.gather) > sq(25 * U) && g.orders.is_empty())
                    || matches!(g.orders.front(), Some(UnitOrder::Guard(_))))
            {
                // Back to the rally: idle and away from it, or still guarding a pushed unit.
                self.push_group(out, vec![g.id], v.gather, 1, tick);
            }
        }
    }

    /// An idle (or assisting) commander at home installs an engineering suite, then a shield.
    fn fort_acu_upgrade(&mut self, v: &View, f: &mut Fortress, c: &Cfg, out: &mut Out) {
        let Some(acu) = v.acu else { return };
        let tick = v.tick;
        let free = is_idle(acu) || matches!(acu.orders.front(), Some(UnitOrder::Assist(_)));
        if !free
            || self.recent(acu.id, tick, v.p.reorder)
            || v.inc_m_s() < c.acu_upgrade_income
            || v.mass_stall()
            || d2(pos(acu), v.start) > sq(30 * U)
            || (f.last_hit > 0 && tick < f.last_hit + 600)
        {
            return;
        }
        let Some(t) = v.w.catalog().get(&acu.type_id) else { return };
        let installed = &acu.enh.installed;
        let allowed = |e: &crate::skirmish::EnhancementSpec| {
            if !e.removes.is_empty() {
                return false;
            }
            let cur = installed.iter().find(|(s, _)| *s == e.slot).map(|(_, n)| n.as_str());
            match (cur, e.prerequisite.as_deref()) {
                (Some(x), _) if x == e.name => false,
                (None, None) => true,
                (Some(x), Some(p)) => x == p,
                _ => false,
            }
        };
        let affordable = |e: &crate::skirmish::EnhancementSpec| {
            e.cost_mass <= v.inc_m.max(0) * 600 && e.cost_energy <= v.inc_e.max(0) * 900
        };
        let pick = t
            .ext
            .enhancements
            .iter()
            .filter(|e| allowed(e) && affordable(e))
            .min_by_key(|e| {
                let rank = if e.engineering_tier >= 2 {
                    i64::from(e.engineering_tier)
                } else if e.shield.is_some() {
                    10
                } else {
                    i64::MAX
                };
                (rank, e.cost_mass, e.name.clone())
            })
            .filter(|e| e.engineering_tier >= 2 || e.shield.is_some())
            .map(|e| e.name.clone());
        if let Some(name) = pick
            && out.push(Command::Enhance { unit: acu.id, name: name.clone() })
        {
            self.mark(&[acu.id], tick);
            f.stats.acu_upgrades += 1;
            f.note(tick, format!("commander upgrade {name}"));
        }
    }

    /// Support units mixed into the army: mobile shields, anti-air and artillery up to their
    /// share of the land army (`support_*` knobs); `None` = the usual choice.
    pub(super) fn fort_support_pick(&mut self, v: &View, fac: &Unit) -> Option<String> {
        let c = cfg();
        let w = v.w;
        let cat = w.catalog();
        let me = self.army;
        let land: Vec<&Unit> = w
            .units()
            .filter(|u| {
                u.army == me
                    && u.alive
                    && u.role == Role::Mobile
                    && !matches!(u.domain, NavDomain::Air | NavDomain::Naval)
                    && u.drone_of.is_none()
                    && !is_engineer_type(v.f, &u.type_id)
            })
            .collect();
        let n = land.len() as i64;
        if n < 8 {
            return None;
        }
        let ty = |u: &Unit| cat.get(&u.type_id);
        let is_shield = |t: &UnitType| t.weapons.is_empty() && t.shield_max_hp > 0;
        let is_aa = |t: &UnitType| matches!(kind_of(t), Kind::AntiAir);
        let shields = land.iter().filter(|u| ty(u).is_some_and(is_shield)).count() as i64;
        let aa = land.iter().filter(|u| ty(u).is_some_and(is_aa)).count() as i64;
        let arty = land.iter().filter(|u| ty(u).is_some_and(is_artillery)).count() as i64;
        let options = producible(w, v.f, fac, &[]);
        let best = |pred: &dyn Fn(&UnitType) -> bool| {
            options
                .iter()
                .filter(|t| {
                    t.role == Role::Mobile
                        && !matches!(t.domain, NavDomain::Air | NavDomain::Naval)
                        && t.tier <= fac.tier
                        && pred(t)
                })
                .max_by(|a, b| {
                    a.tier.cmp(&b.tier).then_with(|| b.cost_mass.cmp(&a.cost_mass)).then_with(|| b.id.cmp(&a.id))
                })
                .map(|t| t.id.clone())
        };
        let turtle = self.fort.as_ref().is_some_and(|f| f.turtle);
        let (aa_pct, shield_pct, arty_pct) = if self.needs.on {
            // Phase 250: anti-air and artillery come from the need model's land arms; mobile
            // shields hold their part of the shield share.
            (0, self.needs.shield_part * self.needs.w.mobile_shield / 10_000, 0)
        } else if turtle {
            // Phase 206b: the support shares follow what the scouts saw — anti-air with the
            // enemy air force (10 % at first sight, up to 30 %), mobile shields against
            // enemy artillery, artillery only as a siege tool against seen defences (none
            // against an army in the open, where it was a third of the army before).
            let air = i64::from(self.enemy_air_seen);
            let aa = if air > 0 { (10 + air / 60).min(30) } else { 4 };
            let sh = c.support_shield + if self.enemy_arty_dps >= 25 { 8 } else { 0 };
            let def = i64::from(self.enemy_def_seen);
            let ar = if def >= 1_200 {
                25
            } else if def >= 500 {
                15
            } else if def >= 200 {
                6
            } else {
                0
            };
            (aa, sh, ar)
        } else {
            (c.support_aa + if self.enemy_air_seen > 0 { 10 } else { 0 }, c.support_shield, c.support_arty)
        };
        if aa * 100 < n * aa_pct
            && let Some(id) = best(&is_aa)
        {
            return Some(id);
        }
        if shields * 100 < n * shield_pct
            && let Some(id) = best(&is_shield)
        {
            return Some(id);
        }
        if arty * 100 < n * arty_pct
            && let Some(id) = best(&|t: &UnitType| is_artillery(t))
        {
            return Some(id);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_profile_parses_over_hard() {
        let (p, c) = parse(FORTRESS_PROFILE).unwrap();
        let hard = Profile::of(Difficulty::Hard);
        assert_ne!(p, hard);
        assert!(p.arty && p.nukes && p.exps && p.smd, "{p:?}");
        assert!(p.min_attack_power > hard.min_attack_power, "bigger waves than hard");
        assert!(p.retreat_ratio < hard.retreat_ratio, "falls back sooner than hard");
        assert_eq!(Profile::of(Difficulty::Fortress), p);
        assert!(c.share_mid >= 30 && c.share_mid <= 40, "{c:?}");
        assert!(parse("base = normal\n").is_err());
        assert!(parse("fortress.nope = 1\n").is_err());
        assert_eq!(parse("fortress.share_mid = 33\n").unwrap().1.share_mid, 33);
    }

    #[test]
    fn budget_curve_rises_under_attack_and_falls_in_calm() {
        let c = cfg();
        let early = share_pct(&c, 600, 0);
        let ramp = share_pct(&c, ((c.early_tick + c.mid_tick) / 2) as u64, 0);
        let mid_calm = share_pct(&c, c.mid_tick as u64, 0);
        let mid_hit = share_pct(&c, c.mid_tick as u64 + 100, c.mid_tick as u64);
        let late_quiet = share_pct(&c, (c.mid_tick + c.calm_ticks) as u64 + 10, c.mid_tick as u64);
        assert_eq!(early, c.share_early);
        assert!(early < ramp && ramp < c.share_mid, "{early} {ramp}");
        assert_eq!(mid_calm, c.share_mid - c.share_calm, "never attacked: calm share");
        assert_eq!(mid_hit, c.share_mid + c.share_attacked);
        assert_eq!(late_quiet, c.share_mid - c.share_calm);
        // The mid-game band the design asks for.
        assert!((30..=40).contains(&c.share_mid));
        assert!(mid_hit > c.share_mid && mid_hit <= 60);
    }

    #[test]
    fn rebuilds_come_before_everything_and_attacks_pull_the_front_forward() {
        let all = [Ring::Core, Ring::Inner, Ring::Outer, Ring::Outpost, Ring::Firebase];
        for r in all {
            for d in Def::ALL {
                assert!(priority(r, d, true, true, false) < priority(r, d, true, false, true).max(1));
                assert_eq!(priority(r, d, false, true, false), 0);
            }
        }
        let calm = priority(Ring::Outer, Def::Pd2, true, false, false);
        let hot = priority(Ring::Outer, Def::Pd2, true, false, true);
        assert!(hot < calm);
        // The main approach's T1 defence comes before outposts and T2.
        assert!(
            priority(Ring::Outer, Def::Pd1, true, false, false) < priority(Ring::Outpost, Def::Pd1, true, false, false)
        );
        assert!(
            priority(Ring::Outer, Def::Pd1, true, false, false) < priority(Ring::Outer, Def::Pd2, true, false, false)
        );
    }

    #[test]
    fn push_triggers_bank_counter_and_quiet() {
        let c = cfg();
        let base = PushIn { tick: 6_000, power: 500, units: 10, risk: Some(800), ..Default::default() };
        assert_eq!(push_trigger(&c, &base), None, "a small army keeps banking");
        let strong = PushIn { power: c.push_power * 2, risk: Some(c.push_power / 2), ..base };
        assert_eq!(push_trigger(&c, &strong), Some(Trigger::Advantage));
        let outgunned = PushIn { power: c.push_power, risk: Some(c.push_power * 2), tick: 4_000, ..base };
        assert_eq!(push_trigger(&c, &outgunned), None, "no push into a stronger defence");
        let counter = PushIn { power: c.counter_power, cleared_at: 5_900, hit_peak: c.counter_peak, ..base };
        assert_eq!(push_trigger(&c, &counter), Some(Trigger::Counter));
        let late_counter = PushIn { tick: 5_900 + c.counter_window as u64 + 1, ..counter };
        assert_ne!(push_trigger(&c, &late_counter), Some(Trigger::Counter));
        let cooldown = PushIn { last_end: 5_900, ..strong };
        assert_eq!(push_trigger(&c, &cooldown), None, "cooldown after a push");
        let bank = PushIn { units: c.bank_units as usize, power: c.push_power / 2, risk: Some(i64::MAX / 200), ..base };
        assert_eq!(push_trigger(&c, &bank), Some(Trigger::Bank));
        let quiet = PushIn {
            tick: 3_000 + c.max_quiet as u64,
            power: c.push_power * 2 / 3 + 1,
            risk: Some(i64::MAX / 200),
            ..base
        };
        assert_eq!(push_trigger(&c, &quiet), Some(Trigger::Quiet));
        let spear = PushIn { exp_attacking: true, power: c.counter_power, ..base };
        assert_eq!(push_trigger(&c, &spear), Some(Trigger::Spearhead));
        let tech = PushIn { tech_event: true, power: c.push_power * 2 / 3 + 1, risk: Some(i64::MAX / 200), ..base };
        assert_eq!(push_trigger(&c, &tech), Some(Trigger::Tech));
        assert_eq!(push_trigger(&c, &PushIn { risk: None, ..strong }), None, "no target, no push");
    }

    #[test]
    fn rings_sit_on_the_choke_the_enemy_path_uses() {
        // 128 x 128 m map, 2 m cells: a wall across the middle with one gap far off the
        // straight line between the starts. The outer group must sit on the gap side.
        let mut g = PathGrid::new(64, 64, 2 * U);
        for cz in 0..64 {
            if !(50..56).contains(&cz) {
                g.set_blocked(32, cz, true);
                g.set_blocked(33, cz, true);
            }
        }
        let home = (20 * U, 20 * U);
        let enemy = (108 * U, 20 * U);
        let path = approach_path(&g, home, enemy).expect("path through the gap");
        let outer = point_at_radius(&path, home, 48 * U).unwrap();
        let inner = point_at_radius(&path, home, 20 * U).unwrap();
        assert!((dist(home, outer) - 48 * U).abs() <= 2 * U, "{outer:?}");
        assert!((dist(home, inner) - 20 * U).abs() <= 2 * U, "{inner:?}");
        // The straight line would put it at (68, 20); the path bends to the gap (z 100..112).
        assert!(outer.1 > 45 * U, "outer anchor follows the path toward the gap: {outer:?}");
        let d = dir(home, outer);
        assert!(d.1 > 300, "facing the gap: {d:?}");
        assert!((d.0 * d.0 + d.1 * d.1 - DIR * DIR).abs() < DIR * 10);
    }

    #[test]
    fn templates_grow_with_tech_and_cover_water() {
        let main = template(Ring::Outer, true, false, 0);
        let side = template(Ring::Outer, false, false, 0);
        assert!(main.len() > side.len());
        for d in [Def::Pd1, Def::Aa1, Def::Wall, Def::Pd2, Def::Aa2, Def::Tmd, Def::Arty2, Def::Shield2, Def::Aa3] {
            assert!(main.iter().any(|x| x.0 == d), "{d:?}");
        }
        assert!(template(Ring::Outer, false, true, 0).iter().any(|x| x.0 == Def::Torpedo));
        assert!(!template(Ring::Outpost, false, false, 1).iter().any(|x| x.0 == Def::Shield2));
        assert!(template(Ring::Outpost, false, false, 3).iter().any(|x| x.0 == Def::Shield2));
        assert!(
            template(Ring::Firebase, false, false, 0).iter().filter(|x| x.0 == Def::Arty2).map(|x| x.1).sum::<u8>()
                >= 2
        );
    }

    /// Phase 206b: the turtle's template fortifies the core from T1 (point defence and
    /// anti-air around the factories) and puts its shield and TMD first among the T2 builds;
    /// artillery and launchers come after the walls.
    #[test]
    fn turtle_template_fortifies_the_core_first() {
        let core = template_turtle(Ring::Core, false, false, 0);
        for d in [Def::Pd1, Def::Aa1, Def::Shield2, Def::Tmd, Def::Pd2] {
            assert!(core.iter().any(|x| x.0 == d), "core lacks {d:?}");
        }
        assert!(!template(Ring::Core, false, false, 0).iter().any(|x| x.0 == Def::Pd1), "first pass had no core guns");
        let count = |t: &[(Def, u8)]| t.iter().map(|x| u32::from(x.1)).sum::<u32>();
        for r in [Ring::Core, Ring::Inner, Ring::Outer, Ring::Outpost, Ring::Firebase] {
            assert!(count(&template_turtle(r, true, false, 3)) > count(&template(r, true, false, 3)), "{r:?}");
        }
        let pr = |r, d| priority_turtle(r, d, true, false, false);
        assert!(pr(Ring::Core, Def::Pd1) < pr(Ring::Core, Def::Shield2));
        assert!(pr(Ring::Core, Def::Shield2) < pr(Ring::Outer, Def::Pd2));
        assert!(pr(Ring::Core, Def::Tmd) < pr(Ring::Outer, Def::Arty2));
        assert!(pr(Ring::Outer, Def::Wall) < pr(Ring::Firebase, Def::Arty2));
        assert_eq!(priority_turtle(Ring::Core, Def::Shield2, true, true, false), 0, "rebuilds first");
        assert!(priority_turtle(Ring::Inner, Def::Pd2, false, false, true) < pr(Ring::Inner, Def::Pd2));
    }

    /// Phase 206b: the endgame options follow what was seen.
    #[test]
    fn endgame_weights_follow_the_scouting() {
        let open = EndIn { arty_site: true, nuke: true, exp: true, ..EndIn::default() };
        assert!(finisher_weights(&open).iter().all(|w| *w > 0));
        let smd = EndIn { smd: 1, ..open };
        assert_eq!(finisher_weights(&smd)[1], 0, "no nuke into a known anti-nuke");
        let far = EndIn { arty_site: false, ..open };
        assert_eq!(finisher_weights(&far)[2], 0, "no artillery without a site in range");
        let shielded = EndIn { shields: 3, ..open };
        assert!(finisher_weights(&shielded)[1] > finisher_weights(&open)[1], "nukes against shields");
        let weak = EndIn { def: 100, ..open };
        let strong = EndIn { def: 2_000, ..open };
        assert!(finisher_weights(&weak)[3] > finisher_weights(&strong)[3], "T3 land against a weak defence");
        assert!(finisher_weights(&EndIn::default())[3] > 0, "a land push is always possible");
        let p = Profile::of(Difficulty::Hard);
        assert!(!Finisher::apply(None, Profile { arty: true, ..p }).arty);
        assert!(Finisher::apply(Some(Finisher::Artillery), p).arty);
        assert!(Finisher::apply(Some(Finisher::Nuke), p).nuke_income < p.nuke_income);
        assert!(Finisher::apply(Some(Finisher::Experimental), p).exp_income < p.exp_income);
    }

    fn play_small(seed: u64, ticks: u64) -> (crate::skirmish::Skirmish, ScriptedAi) {
        let mut w = crate::skirmish::tests::test_world(seed);
        let mut ais =
            [ScriptedAi::with_difficulty(0, Difficulty::Fortress), ScriptedAi::with_difficulty(1, Difficulty::Normal)];
        for _ in 0..ticks {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
            if w.result().is_some() {
                break;
            }
        }
        let [f, _] = ais;
        (w, f)
    }

    /// End to end on the small CI map (no FA data, two mass points at home, no start
    /// markers, so the rings come from the first attack): the fortress builds defences on
    /// them and has sent its banked army out by the twenty-minute mark. Phase 206: against
    /// the scouting `normal` the Fortress's push of 8:26 wins the game at about ten minutes
    /// (so does the rules-42 Fortress), with two defences standing; against the rules-42
    /// `normal` the game runs on and the third stands at 11:40.
    #[test]
    fn fortress_builds_defences_and_pushes_on_a_small_map() {
        let (w, ai) = play_small(7, 12_000);
        let f = ai.fortress().expect("fortress state");
        assert!(f.planned && f.groups.len() >= 2, "{:?}", f.groups);
        let standing = f.slots.iter().filter(|s| s.unit.is_some_and(|u| w.unit(u).is_some_and(|u| u.alive))).count();
        let won = matches!(w.result(), Some(crate::skirmish::GameResult::Victory(0)));
        let need = if won { 2 } else { 3 };
        assert!(
            f.stats.def_built >= need && standing >= need as usize,
            "built {} (standing {standing}, result {:?})\n{}",
            f.stats.def_built,
            w.result(),
            f.report(&w)
        );
        assert!(f.stats.def_spent > 0);
        assert!(!f.stats.pushes.is_empty(), "no push by 20:00\n{}", f.report(&w));
        // Other levels carry no fortress state.
        assert!(ScriptedAi::with_difficulty(0, Difficulty::Hard).fortress().is_none());
    }

    /// Same seed, same game: the fortress state is a pure function of the sim.
    #[test]
    fn fortress_games_are_deterministic() {
        let (a, fa) = play_small(11, 3_000);
        let (b, fb) = play_small(11, 3_000);
        assert_eq!(a.state_hash(), b.state_hash());
        assert_eq!(fa.fortress(), fb.fortress());
    }
}
