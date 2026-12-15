//! Phase 79: offline self-play tuner for the skirmish AI profiles.
//!
//! `farust ai-tune` hill-climbs the integer knobs of a [`Profile`] with a seeded (1+1)
//! evolution strategy: every iteration mutates one to three knobs of the incumbent, plays
//! the candidate against a fixed ladder pool (default `hard52,hard19`) on the tuning
//! maps × seeds × both sides (parallel over `--threads`), rates everyone with the batch
//! Elo ladder ([`elo_ratings`]) and keeps the candidate when its rating over the first
//! pool member beats the incumbent's. Matches are deterministic, so a run is reproducible
//! from its flags. The result is data (`data/ai/hard.profile`), not code.
//!
//! `farust ai-tune eval A B` plays a held-out head-to-head (maps / seeds not used while
//! tuning) between two difficulties or profile files.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::jobs;
use crate::skirmish::{ArmyId, Catalog, GameOptions, GameResult, MapContext, Skirmish};
use crate::skirmish_ai::{Difficulty, Profile, ScriptedAi, elo_ratings};

/// A player in a tuning or evaluation match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contestant {
    pub name: String,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Level(Difficulty),
    Custom(Box<Profile>),
    /// Phase 82: `adaptive:key=value,...` with explicit controller settings.
    Adaptive(Box<crate::skirmish_ai::adaptive::Cfg>),
    /// Phase 131: `plan/<name>` — the portfolio template for whichever faction the
    /// side plays in a given game.
    Plan(String),
    /// Phase 204: `pre204:<contestant>` — that contestant without Phase 204's power
    /// changes (its pre-change self; menu level names play as in the matrix).
    Pre204(Box<Contestant>),
    /// Phase 205: `pre205:<contestant>` — that contestant without Phase 205's air war.
    Pre205(Box<Contestant>),
    /// Phase 260: `pre260:<contestant>` — that contestant with Phase 195's team sharing rule
    /// instead of sharing by need.
    Pre260(Box<Contestant>),
    /// Phase 206: `pre206:<contestant>` — that contestant without Phase 206's scouting,
    /// intel and reactions (its rules-44 self).
    Pre206(Box<Contestant>),
    /// Phase 206b: `pre206b:<contestant>` — the Fortress as the first Phase 206 pass left it
    /// (before the turtle and adaptation rework); every other level plays unchanged.
    Pre206b(Box<Contestant>),
    /// Phase 250: `pre250:<contestant>` — that contestant without the need model (its
    /// rules-45 self).
    Pre250(Box<Contestant>),
    /// Phase 255: `pre255:<contestant>` — that contestant without the stall layer (its
    /// rules-46 self).
    Pre255(Box<Contestant>),
    /// Phase 251: `pre251:<contestant>` — that contestant without Phase 251's air and land
    /// rules (its rules-47 self).
    Pre251(Box<Contestant>),
    /// Phase 258: `pre258:<contestant>` — that contestant without Phase 258's approaches
    /// (its rules-48 self).
    Pre258(Box<Contestant>),
    /// Phase 252: `pre252:<contestant>` — that contestant without Phase 252's army groups
    /// (its rules-49 self).
    Pre252(Box<Contestant>),
    /// Phase 250: `needs:<file>:<contestant>` — that contestant's need model with the weights
    /// of another weight file (the set its profile picks).
    Needs(Box<Contestant>, Box<crate::skirmish_ai::needs::Weights>),
}

impl Contestant {
    pub fn level(d: Difficulty) -> Self {
        Self { name: d.name().to_string(), kind: Kind::Level(d) }
    }

    pub fn custom(name: &str, p: Profile) -> Self {
        Self { name: name.to_string(), kind: Kind::Custom(Box::new(p)) }
    }

    /// A difficulty name (`hard`, `hard52`, …), a Phase 131 portfolio plan
    /// (`plan/<name>`, or `plan/<faction>/<name>` for that faction's exact template —
    /// the form `ai-tune --start` optimises), or the path of a profile file.
    pub fn parse(spec: &str) -> Result<Self, String> {
        if let Some(rest) = spec.strip_prefix("pre260:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre260(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("pre252:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre252(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("pre258:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre258(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("pre251:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre251(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("pre255:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre255(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("pre250:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre250(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("needs:") {
            let (file, rest) = rest.split_once(':').ok_or("needs:<weight file>:<contestant>")?;
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            let src = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let set = inner.profile().need.max(1);
            let w = crate::skirmish_ai::needs::weights_from(&src, set).map_err(|e| format!("{file}: {e}"))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Needs(Box::new(inner), Box::new(w)) });
        }
        if let Some(rest) = spec.strip_prefix("pre206b:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre206b(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("pre206:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre206(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("pre205:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre205(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("pre204:") {
            let inner = crate::ai_matrix::level_contestant(rest).or_else(|_| Self::parse(rest))?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Pre204(Box::new(inner)) });
        }
        if let Some(rest) = spec.strip_prefix("plan/") {
            if let Some((faction, name)) = rest.split_once('/') {
                let t = crate::skirmish_ai::strategy_template(faction, name)
                    .ok_or_else(|| format!("unknown AI plan '{spec}'"))?;
                return Ok(Self::custom(spec, t.profile));
            }
            let name = crate::skirmish_ai::parse_plan(rest)?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Plan(name) });
        }
        if let Some(opts) = spec.strip_prefix("adaptive:") {
            let cfg = crate::skirmish_ai::adaptive::Cfg::parse(opts)?;
            return Ok(Self { name: spec.to_string(), kind: Kind::Adaptive(Box::new(cfg)) });
        }
        if let Ok(d) = spec.parse::<Difficulty>() {
            return Ok(Self::level(d));
        }
        let src =
            std::fs::read_to_string(spec).map_err(|e| format!("'{spec}' is no difficulty or profile file: {e}"))?;
        let p = Profile::parse_text(&src).map_err(|e| format!("{spec}: {e}"))?;
        let name = Path::new(spec).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or(spec.into());
        Ok(Self::custom(&name, p))
    }

    /// The profile this contestant plays.
    pub fn profile(&self) -> Profile {
        match &self.kind {
            Kind::Level(d) => Profile::of(*d),
            Kind::Custom(p) => **p,
            Kind::Adaptive(c) => c.profile_at(c.start),
            // The tuner's starting point for a faction-free plan: its UEF template
            // (tune `plan/<faction>/<name>` for a specific faction's template).
            Kind::Plan(name) => crate::skirmish_ai::strategy_template("uef", name)
                .map_or_else(|| Profile::of(Difficulty::Hard), |t| t.profile),
            Kind::Pre204(c) => c.profile().before_phase204().before_phase250(),
            Kind::Pre205(c) => c.profile().before_phase205().before_phase250(),
            Kind::Pre260(c) => c.profile().before_phase260().before_phase250(),
            Kind::Pre206(c) => c.profile().before_phase206().before_phase250(),
            Kind::Pre206b(c) => c.profile().before_phase250(),
            Kind::Pre250(c) => c.profile().before_phase250(),
            Kind::Pre255(c) => c.profile(),
            Kind::Pre251(c) => c.profile(),
            Kind::Pre258(c) => c.profile(),
            Kind::Pre252(c) => c.profile(),
            Kind::Needs(c, _) => c.profile(),
        }
    }

    pub(crate) fn ai(&self, army: u8) -> ScriptedAi {
        match &self.kind {
            Kind::Level(d) => ScriptedAi::with_difficulty(army, *d),
            Kind::Custom(p) => ScriptedAi::with_profile(army, **p),
            Kind::Adaptive(c) => ScriptedAi::with_adaptive(army, **c),
            Kind::Plan(name) => ScriptedAi::with_difficulty(army, Difficulty::Hard)
                .with_plan(name)
                .unwrap_or_else(|_| ScriptedAi::with_difficulty(army, Difficulty::Hard)),
            Kind::Pre204(c) => c.ai(army).before_phase204(),
            Kind::Pre205(c) => c.ai(army).before_phase205(),
            Kind::Pre260(c) => c.ai(army).before_phase260(),
            Kind::Pre206(c) => c.ai(army).before_phase206(),
            Kind::Pre206b(c) => c.ai(army).before_phase206b(),
            Kind::Pre250(c) => c.ai(army).before_phase250(),
            Kind::Pre255(c) => c.ai(army).before_phase255(),
            Kind::Pre251(c) => c.ai(army).before_phase251(),
            Kind::Pre258(c) => c.ai(army).before_phase258(),
            Kind::Pre252(c) => c.ai(army).before_phase252(),
            Kind::Needs(c, w) => c.ai(army).with_need_weights(**w),
        }
    }
}

/// One match: contestant `left` plays army 0, `right` army 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Game {
    pub map: usize,
    pub seed: u64,
    pub factions: (usize, usize),
    pub left: usize,
    pub right: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// Winning side (0 = left, 1 = right); `None` for a draw or the tick limit.
    pub winner: Option<u8>,
    pub ticks: u64,
    pub hash: u64,
    /// Phase 80: ship-vs-ship kills and naval units lost (both sides).
    pub naval: (u64, u64),
    /// Phase 80: per side `[fleet sorties, bomber runs, gunship raids, drops]`.
    pub ops: [[u32; 4]; 2],
    /// Phase 81: per side experimental / strategic-weapon counters.
    pub strat: [Strat; 2],
    /// Phase 82: per side adaptive-difficulty summary (`None` unless `adaptive`).
    pub adapt: [Option<AdaptSum>; 2],
    /// Phase 228: commands the sim rejected in this game, both sides together.
    pub rejected: u64,
    /// Phase 203: per side, `Command::Build` orders the sim refused because the builder may
    /// not start that structure ([`Skirmish::build_rule_refusals`]).
    pub build_refused: [u64; 2],
}

/// Phase 82: how an adaptive AI's level moved over one game (0..=1000).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AdaptSum {
    /// Time-weighted mean, minimum, maximum and final level.
    pub mean: i64,
    pub min: i64,
    pub max: i64,
    pub end: i64,
}

impl AdaptSum {
    fn of(ai: &ScriptedAi) -> Option<Self> {
        let st = ai.adaptive_status()?;
        let h = ai.adaptive_history();
        if h.is_empty() {
            return Some(Self { mean: st.level, min: st.level, max: st.level, end: st.level });
        }
        let levels = h.iter().map(|x| x.1 as i64);
        Some(Self {
            mean: levels.clone().sum::<i64>() / h.len() as i64,
            min: levels.clone().min().unwrap_or(0),
            max: levels.max().unwrap_or(0),
            end: st.level,
        })
    }
}

/// Phase 81 per-side counters, observed from outside the sim (not hashed, not saved).
/// "Experimentals" are tier-4 units and structures; nukes are strategic missiles in flight.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Strat {
    /// Experimentals completed / destroyed, and the tick the first one was fielded (0 = never).
    pub exp_built: u32,
    pub exp_lost: u32,
    pub first_exp: u64,
    /// Enemy experimentals this side destroyed (= the other side's `exp_lost`).
    pub exp_killed: u32,
    /// Strategic launchers, anti-nukes (SMD) and T3+ artillery completed.
    pub silos: u32,
    pub smds: u32,
    pub first_smd: u64,
    pub arty: u32,
    /// Nukes launched; of those intercepted / exploding; launched while the defender had a
    /// loaded SMD; first launch tick.
    pub nukes: u32,
    pub intercepted: u32,
    pub nuke_hits: u32,
    pub nukes_vs_smd: u32,
    pub first_nuke: u64,
    /// Phase 252: mass of mobile army units (not engineers or the commander) this side lost.
    pub army_lost: i64,
}

/// Phase 81: watches one game for [`Strat`] counters.
#[derive(Debug, Default)]
struct StratWatch {
    s: [Strat; 2],
    /// Alive experimentals and every strategic structure already counted.
    exps: std::collections::BTreeMap<u32, u8>,
    seen: BTreeSet<u32>,
    /// Nukes in flight by projectile id.
    nukes: std::collections::BTreeMap<u32, InFlight>,
    /// Phase 252: alive mobile army units: side and mass.
    mobiles: std::collections::BTreeMap<u32, (u8, i64)>,
}

/// A nuke in flight: (side, last pos, target, speed, ticks lived, total ticks).
type InFlight = (u8, (i64, i64), (i64, i64), i64, u32, u32);

impl StratWatch {
    fn observe(&mut self, w: &Skirmish) {
        use crate::skirmish::Role;
        let tick = w.tick();
        let mut live = BTreeSet::new();
        for p in w.projectiles().filter(|p| p.is_nuke && p.army < 2) {
            live.insert(p.id);
            if !self.nukes.contains_key(&p.id) {
                let side = p.army as usize;
                let def = 1 - p.army;
                let s = &mut self.s[side];
                s.nukes += 1;
                if s.first_nuke == 0 {
                    s.first_nuke = tick;
                }
                let loaded = w.units().any(|u| {
                    u.alive
                        && u.army == def
                        && u.role == Role::MissileDefense
                        && u.silo_missiles > 0
                        && w.catalog().get(&u.type_id).is_some_and(|t| t.ext.intercept_strategic)
                });
                if loaded {
                    s.nukes_vs_smd += 1;
                }
            }
            self.nukes.insert(
                p.id,
                (p.army, (p.pos.x, p.pos.y), (p.target.x, p.target.y), p.speed, p.ticks_lived, p.total_ticks),
            );
        }
        let gone: Vec<u32> = self.nukes.keys().copied().filter(|id| !live.contains(id)).collect();
        for id in gone {
            let (side, pos, target, speed, lived, total) = self.nukes.remove(&id).unwrap();
            let (dx, dy) = ((pos.0 - target.0) as i128, (pos.1 - target.1) as i128);
            let near = dx * dx + dy * dy <= (3 * speed.max(1) as i128).pow(2);
            if near || lived + 2 >= total {
                self.s[side as usize].nuke_hits += 1;
            } else {
                self.s[side as usize].intercepted += 1;
            }
        }
        if !tick.is_multiple_of(10) {
            return;
        }
        let mut alive_exps = BTreeSet::new();
        for u in w.units().filter(|u| u.alive && u.army < 2 && u.drone_of.is_none()) {
            let Some(t) = w.catalog().get(&u.type_id) else { continue };
            let side = u.army as usize;
            if t.tier >= 4 {
                alive_exps.insert(u.id);
                if self.exps.insert(u.id, u.army).is_none() {
                    let s = &mut self.s[side];
                    s.exp_built += 1;
                    if s.first_exp == 0 {
                        s.first_exp = tick;
                    }
                }
            }
            let strat_kind = match u.role {
                Role::MissileSilo if t.tier >= 3 => 1,
                Role::MissileDefense if t.ext.intercept_strategic => 2,
                Role::PointDefense if t.tier >= 3 && t.max_range() >= 300 * crate::sim::SCALE => 3,
                _ => 0,
            };
            if strat_kind > 0 && self.seen.insert(u.id) {
                let s = &mut self.s[side];
                match strat_kind {
                    1 => s.silos += 1,
                    2 => {
                        s.smds += 1;
                        if s.first_smd == 0 {
                            s.first_smd = tick;
                        }
                    }
                    _ => s.arty += 1,
                }
            }
        }
        // Phase 252: mobile army mass lost per side.
        let mut now = std::collections::BTreeMap::new();
        for u in w.units().filter(|u| u.alive && u.army < 2 && u.drone_of.is_none()) {
            if u.role.is_structure() || matches!(u.role, Role::Engineer | Role::Commander) || u.weapons.is_empty() {
                continue;
            }
            let m = w.catalog().get(&u.type_id).map_or(0, |t| t.cost_mass / crate::sim::SCALE);
            now.insert(u.id, (u.army, m));
        }
        for (id, (army, m)) in &self.mobiles {
            if !now.contains_key(id) {
                self.s[*army as usize].army_lost += m;
            }
        }
        self.mobiles = now;
        let dead: Vec<(u32, u8)> =
            self.exps.iter().filter(|(id, _)| !alive_exps.contains(id)).map(|(a, b)| (*a, *b)).collect();
        for (id, army) in dead {
            self.exps.remove(&id);
            self.s[army as usize].exp_lost += 1;
            self.s[1 - army as usize].exp_killed += 1;
        }
    }
}

/// Phase 80: a game counts as having a naval battle with at least this many ship-vs-ship kills.
pub const NAVAL_BATTLE_KILLS: u64 = 3;

/// Builds the world of a game (real maps in the CLI, the test catalog in tests).
pub type WorldFn<'a> = dyn Fn(&Game) -> Result<Skirmish, String> + Sync + 'a;

/// Plays `games` across `threads` workers; results in game order.
pub fn play_games(
    games: &[Game],
    who: &[Contestant],
    threads: usize,
    max_ticks: u64,
    make: &WorldFn<'_>,
) -> Result<Vec<Outcome>, String> {
    Ok(play_traced(games, who, threads, max_ticks, 0, make)?.into_iter().map(|(o, _)| o).collect())
}

/// [`play_games`] with an optional trace every `trace` ticks (0 = none): per side the
/// mobile land / naval / air units, naval factories, transports and Phase 80 ops.
pub fn play_traced(
    games: &[Game],
    who: &[Contestant],
    threads: usize,
    max_ticks: u64,
    trace: u64,
    make: &WorldFn<'_>,
) -> Result<Vec<(Outcome, String)>, String> {
    jobs::par_map_ordered(games, threads, |_, g| {
        let mut w = make(g)?;
        let mut a0 = who[g.left].ai(0);
        let mut a1 = who[g.right].ai(1);
        let mut log = String::new();
        let mut watch = StratWatch::default();
        while w.tick() < max_ticks && w.result().is_none() {
            a0.think(&mut w);
            a1.think(&mut w);
            w.step();
            watch.observe(&w);
            if trace > 0 && w.tick().is_multiple_of(trace) {
                log.push_str(&trace_line(&w, [&a0, &a1], &watch.s));
            }
        }
        let winner = match w.result() {
            Some(GameResult::Victory(a)) => Some(a),
            _ => None,
        };
        let o = Outcome {
            winner,
            ticks: w.tick(),
            hash: w.state_hash(),
            naval: w.naval_stats(),
            ops: [a0.ops(), a1.ops()],
            strat: watch.s,
            adapt: [AdaptSum::of(&a0), AdaptSum::of(&a1)],
            rejected: w.commands_rejected(),
            build_refused: [w.build_rule_refusals(0), w.build_rule_refusals(1)],
        };
        Ok((o, log))
    })
    .into_iter()
    .collect()
}

fn trace_line(w: &Skirmish, ais: [&ScriptedAi; 2], strat: &[Strat; 2]) -> String {
    let ops = [ais[0].ops(), ais[1].ops()];
    use crate::flowfield::NavDomain;
    use crate::skirmish::Role;
    let mut s = format!("    t{:>6}", w.tick());
    for (a, ops) in ops.iter().enumerate() {
        let (mut land, mut sea, mut air, mut nfac, mut tr, mut mex) = (0, 0, 0, 0, 0, 0);
        for u in w.units().filter(|u| u.alive && u.army == a as u8) {
            if u.role == Role::Extractor {
                mex += 1;
            }
            if u.role == Role::NavalFactory {
                nfac += 1;
            }
            if w.catalog().get(&u.type_id).is_some_and(|t| t.ext.transport.is_some()) {
                tr += 1;
            } else if matches!(u.role, Role::Mobile | Role::Experimental) && !u.weapons.is_empty() {
                match u.domain {
                    NavDomain::Naval => sea += 1,
                    NavDomain::Air => air += 1,
                    _ => land += 1,
                }
            }
        }
        let inc = w.army(a as u8).map(|x| x.income_mass / 100).unwrap_or(0);
        let acu = w.commander_of(a as u8).map(|u| u.hp * 100 / u.max_hp.max(1)).unwrap_or(0);
        let (ei, ecap) = w.army(a as u8).map(|x| (x.income_energy / 100, x.energy_cap / 1000)).unwrap_or((0, 0));
        // Phase 152: the army's stall efficiency (mass / energy, %).
        let (effm, effe) =
            w.army(a as u8).map(|x| (x.eff_mass_ppm / 10_000, x.eff_energy_ppm / 10_000)).unwrap_or((0, 0));
        s.push_str(&format!(" eff {effm:>3}/{effe:>3}%"));
        let st = &strat[a];
        s.push_str(&format!(
            " | a{a} acu {acu:>3} inc {inc:>3} mex {mex:>2} e {ei:>5}/{ecap:>5} land {land:>3} sea {sea:>2} air {air:>2} nfac {nfac} tr {tr} ops {ops:?} \
             exp {}/{} silo {} smd {} arty {} nukes {}/{}",
            st.exp_built, st.exp_lost, st.silos, st.smds, st.arty, st.nukes, st.intercepted
        ));
        if let Some(ad) = ais[a].adaptive_status() {
            // Phase 82: the adaptive level and the measured lead (+ = opponent ahead) with its
            // parts: income, army, damage trade, territory, tech, APM.
            s.push_str(&format!(
                " adaptive lvl {:>4} lead {:>+5} {:?} apm {}",
                ad.level,
                ad.lead,
                ad.parts,
                w.apm(a as u8)
            ));
        } else {
            s.push_str(&format!(" apm {}", w.apm(a as u8)));
        }
    }
    let (k, l) = w.naval_stats();
    s.push_str(&format!(" | ship kills {k} naval lost {l}\n"));
    s
}

/// Every (map, seed, factions) slot played from both sides between `a` and `b`.
pub fn mirrored(slots: &[(usize, u64, (usize, usize))], a: usize, b: usize) -> Vec<Game> {
    let mut out = Vec::with_capacity(slots.len() * 2);
    for &(map, seed, factions) in slots {
        out.push(Game { map, seed, factions, left: a, right: b });
        out.push(Game { map, seed, factions, left: b, right: a });
    }
    out
}

/// Head-to-head tally from `who`'s point of view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
}

impl Tally {
    pub fn of(games: &[Game], out: &[Outcome], who: usize) -> Self {
        let mut t = Tally::default();
        for (g, o) in games.iter().zip(out) {
            let side = if g.left == who {
                0
            } else if g.right == who {
                1
            } else {
                continue;
            };
            match o.winner {
                Some(s) if s == side => t.wins += 1,
                Some(_) => t.losses += 1,
                None => t.draws += 1,
            }
        }
        t
    }

    pub fn games(&self) -> u32 {
        self.wins + self.losses + self.draws
    }

    /// Wins as a percentage of all games.
    pub fn win_pct(&self) -> f64 {
        100.0 * self.wins as f64 / self.games().max(1) as f64
    }

    /// Score (wins + ½ draws) as a percentage.
    pub fn score_pct(&self) -> f64 {
        100.0 * (self.wins as f64 + 0.5 * self.draws as f64) / self.games().max(1) as f64
    }
}

impl std::fmt::Display for Tally {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}-{}", self.wins, self.losses, self.draws)
    }
}

// ---------------------------------------------------------------------------
// Search space & mutation
// ---------------------------------------------------------------------------

/// A tunable knob: integer range and mutation step (booleans are `0..=1`, step 1).
#[derive(Debug, Clone, Copy)]
pub struct Range {
    pub name: &'static str,
    pub lo: i64,
    pub hi: i64,
    pub step: i64,
}

const fn r(name: &'static str, lo: i64, hi: i64, step: i64) -> Range {
    Range { name, lo, hi, step }
}

/// The knobs the tuner searches. Cadence / APM (`think`, `max_cmds`, `reorder`) stay
/// fixed: they are a difficulty's fairness budget, not strategy.
pub const SEARCH: &[Range] = &[
    r("eng_base", 2, 8, 1),
    r("eng_max", 6, 24, 2),
    r("eng_parallel", 1, 5, 1),
    r("max_land_fac", 3, 14, 1),
    r("fac_per_income", 2, 9, 1),
    r("queue_opening", 1, 5, 1),
    r("energy_margin", 70, 160, 10),
    r("energy_ratio", 3, 10, 1),
    r("max_pgen_batch", 1, 6, 1),
    r("attack_ratio", 60, 220, 10),
    r("retreat_ratio", 0, 320, 20),
    r("min_attack_power", 300, 3000, 150),
    r("raids", 0, 6, 1),
    r("guards", 0, 8, 1),
    r("mex_danger", 0, 600, 30),
    r("mex_upgrade_income", 6, 40, 2),
    r("mex_parallel", 1, 5, 1),
    r("exp_income", 30, 160, 10),
    r("fac_t2_income", 6, 40, 3),
    r("fac_t3_income", 20, 80, 5),
    r("air_income", 6, 60, 4),
    r("mex_t3_income", 20, 80, 5),
    r("raid_start", 600, 6000, 600),
    r("hurt_pct", 0, 60, 5),
    r("defend_urgent", 30, 200, 10),
    r("pd_income", 3, 30, 2),
    r("tech_push", 0, 1, 1),
    r("scouting", 0, 1, 1),
    r("fac_upgrade", 0, 1, 1),
    r("air", 0, 1, 1),
    r("naval", 0, 1, 1),
    r("energy_by_mass", 0, 1, 1),
    // Phase 80 naval / air depth.
    r("navy", 0, 1, 1),
    r("naval_income", 4, 30, 2),
    r("naval_fac_income", 6, 45, 3),
    r("max_naval_fac", 1, 6, 1),
    r("fleet_power", 200, 3000, 200),
    r("air_ctl", 0, 2, 1),
    r("drops", 0, 3, 1),
    r("drop_size", 2, 12, 2),
    // Phase 81 experimentals and strategic weapons.
    r("exps", 0, 1, 1),
    r("exp_max", 1, 5, 1),
    r("exp_escort", 0, 16, 2),
    r("exp_retreat", 15, 60, 5),
    r("strat_eng", 0, 20, 2),
    r("nukes", 0, 1, 1),
    r("nuke_income", 80, 400, 20),
    r("smd", 0, 1, 1),
    r("smd_tick", 0, 36_000, 3_000),
    r("arty", 0, 1, 1),
    r("arty_income", 150, 500, 25),
    // Phase 183: Phase 155's teching-when-affordable switch (its threshold is `fac_t3_income`).
    r("tech_afford", 0, 1, 1),
];

/// The search space limited to `names` (`None` = every [`SEARCH`] knob).
pub fn search_space(names: Option<&str>) -> Result<Vec<Range>, String> {
    let Some(names) = names else { return Ok(SEARCH.to_vec()) };
    names
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| SEARCH.iter().copied().find(|r| r.name == n).ok_or_else(|| format!("'{n}' is no tunable knob")))
        .collect()
}

fn splitmix(x: &mut u64) -> u64 {
    *x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn below(rng: &mut u64, n: u64) -> u64 {
    splitmix(rng) % n.max(1)
}

/// Replaces "derived" zero values by what they derive to, so the search starts from the
/// profile's actual behaviour (`exp_income` / `pd_income` 0 = difficulty default).
pub fn explicit(p: Profile) -> Profile {
    p.explicit()
}

/// Keeps related knobs consistent after a mutation.
fn repair(p: &mut Profile) {
    p.eng_max = p.eng_max.max(p.eng_base);
    p.fac_t3_income = p.fac_t3_income.max(p.fac_t2_income);
}

/// One to three knobs of `p` moved by 1..=`scale` steps (booleans flipped). Returns the
/// candidate and a description such as `attack_ratio 110->130`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn mutate(p: &Profile, rng: &mut u64, scale: i64) -> (Profile, String) {
    mutate_in(SEARCH, p, rng, scale)
}

/// [`mutate`] over the knobs of `space`.
pub fn mutate_in(space: &[Range], p: &Profile, rng: &mut u64, scale: i64) -> (Profile, String) {
    loop {
        let (q, desc) = mutate_once(space, p, rng, scale);
        if q != *p {
            return (q, desc);
        }
    }
}

fn mutate_once(space: &[Range], p: &Profile, rng: &mut u64, scale: i64) -> (Profile, String) {
    let n = (1 + below(rng, 3) as usize).min(space.len());
    let mut q = *p;
    let mut picked: Vec<usize> = Vec::new();
    while picked.len() < n {
        let k = below(rng, space.len() as u64) as usize;
        if !picked.contains(&k) {
            picked.push(k);
        }
    }
    for &k in &picked {
        let r = space[k];
        let cur = q.knob(r.name).unwrap_or(r.lo);
        let mag = r.step * (1 + below(rng, scale.max(1) as u64) as i64);
        let up = below(rng, 2) == 0;
        let mut v = if up { cur + mag } else { cur - mag };
        if v > r.hi || v < r.lo {
            v = if up { cur - mag } else { cur + mag };
        }
        let mut v = v.clamp(r.lo, r.hi);
        if v == cur {
            v = if cur + r.step <= r.hi { cur + r.step } else { cur - r.step };
        }
        q.set_knob(r.name, v).expect("search knob exists");
    }
    repair(&mut q);
    let desc: Vec<String> = Profile::KNOBS
        .iter()
        .filter_map(|k| {
            let (a, b) = (p.knob(k)?, q.knob(k)?);
            (a != b).then(|| format!("{k} {a}->{b}"))
        })
        .collect();
    (q, desc.join(", "))
}

// ---------------------------------------------------------------------------
// Tuner
// ---------------------------------------------------------------------------

/// Tuning set-up shared by every iteration.
pub struct TuneSetup<'a> {
    /// `(map, seed, factions)` slots; each is played from both sides against every pool member.
    pub slots: Vec<(usize, u64, (usize, usize))>,
    /// Fixed ladder opponents; the first is the anchor fitness is measured over.
    pub pool: Vec<Contestant>,
    pub threads: usize,
    pub max_ticks: u64,
    pub make: &'a WorldFn<'a>,
    /// Racing: a candidate whose score against the anchor trails the incumbent's by more
    /// than this many points (wins + ½ draws) is rejected without its other pool games.
    pub race: Option<f64>,
    /// Phase 80: knobs mutated (`ai-tune --knobs`; default every [`SEARCH`] knob).
    pub space: Vec<Range>,
}

/// Fitness of one profile against the pool.
#[derive(Debug, Clone)]
pub struct Rating {
    /// Ladder Elo of the profile minus the anchor's.
    pub elo: f64,
    pub vs: Vec<Tally>,
    /// Mean game length in ticks.
    pub ticks: u64,
    /// Rejected early by racing (only `vs[0]` was played; `elo` is −∞).
    pub raced: bool,
}

fn points(t: &Tally) -> f64 {
    t.wins as f64 + 0.5 * t.draws as f64
}

/// Pool-internal games, played once so the ladder has fixed anchors.
pub struct Ladder {
    games: Vec<Game>,
    outcomes: Vec<Outcome>,
}

impl TuneSetup<'_> {
    pub fn ladder(&self) -> Result<Ladder, String> {
        let mut games = Vec::new();
        for i in 0..self.pool.len() {
            for j in i + 1..self.pool.len() {
                games.extend(mirrored(&self.slots, i, j));
            }
        }
        let outcomes = play_games(&games, &self.pool, self.threads, self.max_ticks, self.make)?;
        Ok(Ladder { games, outcomes })
    }

    /// Rates `p` (contestant index `pool.len()`) against the pool.
    /// With `bar`, the anchor games are played first and the candidate is dropped when its
    /// points against the anchor fall below `bar`.
    pub fn rate(&self, p: &Profile, ladder: &Ladder, bar: Option<f64>) -> Result<Rating, String> {
        let me = self.pool.len();
        let mut who = self.pool.clone();
        who.push(Contestant::custom("candidate", *p));
        let mut games = mirrored(&self.slots, me, 0);
        let mut outcomes = play_games(&games, &who, self.threads, self.max_ticks, self.make)?;
        if let Some(bar) = bar {
            let t = Tally::of(&games, &outcomes, me);
            if points(&t) < bar {
                let ticks = outcomes.iter().map(|o| o.ticks).sum::<u64>() / outcomes.len().max(1) as u64;
                return Ok(Rating { elo: f64::NEG_INFINITY, vs: vec![t], ticks, raced: true });
            }
        }
        let mut rest = Vec::new();
        for i in 1..self.pool.len() {
            rest.extend(mirrored(&self.slots, me, i));
        }
        outcomes.extend(play_games(&rest, &who, self.threads, self.max_ticks, self.make)?);
        games.extend(rest);
        let vs: Vec<Tally> = (0..self.pool.len())
            .map(|i| {
                let idx: Vec<usize> = (0..games.len()).filter(|&k| games[k].left == i || games[k].right == i).collect();
                let g: Vec<Game> = idx.iter().map(|&k| games[k]).collect();
                let o: Vec<Outcome> = idx.iter().map(|&k| outcomes[k]).collect();
                Tally::of(&g, &o, me)
            })
            .collect();
        let mut rows: Vec<(usize, usize, Option<u8>)> = Vec::new();
        for (g, o) in ladder.games.iter().zip(&ladder.outcomes).chain(games.iter().zip(&outcomes)) {
            rows.push((g.left, g.right, o.winner));
        }
        let elo = elo_ratings(&rows);
        let ticks = outcomes.iter().map(|o| o.ticks).sum::<u64>() / outcomes.len().max(1) as u64;
        Ok(Rating { elo: elo[&me] - elo[&0], vs, ticks, raced: false })
    }
}

/// Result of [`tune`].
pub struct Tuned {
    pub best: Profile,
    pub rating: Rating,
    pub start_rating: Rating,
    pub accepted: Vec<(usize, String, f64)>,
    pub iterations: usize,
}

/// Per-iteration callback of [`tune`]: `(iteration, candidate, its rating, mutation,
/// accepted, incumbent rating before this iteration)`.
pub type OnIter<'a> = dyn FnMut(usize, &Profile, &Rating, &str, bool, &Rating) + 'a;

/// Seeded (1+1)-ES: `iters` mutations of `start`, kept when the ladder rating improves.
/// `on_iter` sees every iteration (for logging / checkpointing the incumbent).
pub fn tune(
    setup: &TuneSetup<'_>,
    start: Profile,
    iters: usize,
    rng_seed: u64,
    deadline: Option<Instant>,
    on_iter: &mut OnIter<'_>,
) -> Result<Tuned, String> {
    let ladder = setup.ladder()?;
    let mut best = explicit(start);
    let mut best_r = setup.rate(&best, &ladder, None)?;
    let start_rating = best_r.clone();
    let mut rng = rng_seed ^ 0x7E57_AB1E_0000_0079;
    let mut scale = 2i64;
    let mut fails = 0;
    let mut tried: BTreeSet<u64> = BTreeSet::new();
    tried.insert(best.digest());
    let mut accepted = Vec::new();
    let mut done = 0;
    for it in 1..=iters {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }
        let (mut cand, mut desc) = mutate_in(&setup.space, &best, &mut rng, scale);
        for _ in 0..32 {
            if !tried.contains(&cand.digest()) {
                break;
            }
            (cand, desc) = mutate_in(&setup.space, &best, &mut rng, scale);
        }
        tried.insert(cand.digest());
        let bar = setup.race.map(|m| points(&best_r.vs[0]) - m);
        let r = setup.rate(&cand, &ladder, bar)?;
        let keep = r.elo > best_r.elo;
        on_iter(it, &cand, &r, &desc, keep, &best_r);
        if keep {
            best = cand;
            best_r = r;
            accepted.push((it, desc, best_r.elo));
            scale = (scale + 1).min(3);
            fails = 0;
        } else {
            fails += 1;
            if fails >= 6 {
                scale = (scale - 1).max(1);
                fails = 0;
            }
        }
        done = it;
    }
    Ok(Tuned { best, rating: best_r, start_rating, accepted, iterations: done })
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

struct Common {
    game_dir: Option<PathBuf>,
    maps: String,
    seeds: String,
    factions: String,
    max_ticks: u64,
    threads: usize,
    spread: bool,
}

/// Phase 124: `1-4,7` seed lists for other harnesses.
pub fn parse_seed_list(s: &str) -> Result<Vec<u64>, String> {
    parse_seeds(s)
}

fn parse_seeds(s: &str) -> Result<Vec<u64>, String> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|x| !x.is_empty()) {
        if let Some((a, b)) = part.split_once('-') {
            let a: u64 = a.trim().parse().map_err(|_| format!("invalid seed range '{part}'"))?;
            let b: u64 = b.trim().parse().map_err(|_| format!("invalid seed range '{part}'"))?;
            out.extend(a..=b);
        } else {
            out.push(part.parse().map_err(|_| format!("invalid seed '{part}'"))?);
        }
    }
    if out.is_empty() {
        return Err("--seeds lists no seeds".into());
    }
    Ok(out)
}

/// `uef:cybran,aeon:seraphim`, the arena's `uef,cybran`, or `mirrors` (every faction the
/// catalog offers as a mirror pair), cycled over the seeds.
fn parse_factions(cat: &Catalog, s: &str) -> Result<Vec<(usize, usize)>, String> {
    if s.trim().eq_ignore_ascii_case("mirrors") {
        if cat.factions.is_empty() {
            return Err("catalog has no factions".into());
        }
        return Ok((0..cat.factions.len()).map(|i| (i, i)).collect());
    }
    let idx = |k: &str| cat.faction_index(k.trim()).ok_or_else(|| format!("unknown faction '{}'", k.trim()));
    if !s.contains(':') {
        let parts: Vec<&str> = s.split(',').collect();
        if parts.len() != 2 {
            return Err(format!("--factions expects A:B pairs, A,B, or 'mirrors' (got '{s}')"));
        }
        return Ok(vec![(idx(parts[0])?, idx(parts[1])?)]);
    }
    s.split(',')
        .filter(|x| !x.trim().is_empty())
        .map(|pair| {
            let (a, b) = pair.split_once(':').ok_or_else(|| format!("faction pair '{pair}' must be A:B"))?;
            Ok((idx(a)?, idx(b)?))
        })
        .collect()
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i).map(String::as_str).ok_or_else(|| format!("{flag} needs a value"))
}

struct Loaded {
    catalog: Catalog,
    maps: Vec<MapContext>,
    slots: Vec<(usize, u64, (usize, usize))>,
}

fn make_slots(maps: usize, seeds: &[u64], pairs: &[(usize, usize)], spread: bool) -> Vec<(usize, u64, (usize, usize))> {
    let mut slots = Vec::with_capacity(maps * seeds.len());
    for m in 0..maps {
        for (k, &s) in seeds.iter().enumerate() {
            let p = if spread { pairs[(m * seeds.len() + k) % pairs.len()] } else { pairs[k % pairs.len()] };
            slots.push((m, s, p));
        }
    }
    slots
}

fn load(c: &Common) -> Result<Loaded, String> {
    let game_dir = c.game_dir.clone().unwrap_or_else(crate::scd::default_game_dir);
    let catalog = Catalog::load(&game_dir)?;
    let pairs = parse_factions(&catalog, &c.factions)?;
    let seeds = parse_seeds(&c.seeds)?;
    let mut maps = Vec::new();
    for id in c.maps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        maps.push(MapContext::load(&game_dir, id)?);
    }
    if maps.is_empty() {
        return Err("--maps lists no maps".into());
    }
    let slots = make_slots(maps.len(), &seeds, &pairs, c.spread);
    Ok(Loaded { catalog, maps, slots })
}

fn world_fn<'a>(l: &'a Loaded, options: GameOptions) -> impl Fn(&Game) -> Result<Skirmish, String> + Sync + 'a {
    move |g: &Game| {
        Ok(Skirmish::on_map(l.catalog.clone(), &l.maps[g.map], &[(0, g.factions.0), (1, g.factions.1)], g.seed)?
            .with_options(options))
    }
}

/// `farust ai-tune ...` / `farust ai-tune eval A B ...`.
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let eval = args.get(2).is_some_and(|a| a == "eval");
    let water = args.get(2).is_some_and(|a| a == "water");
    if args.get(2).is_some_and(|a| a == "matrix") {
        // Phase 228: every AI level against every other, keyed by RULES_VERSION.
        return crate::ai_matrix::cmd(args, options);
    }
    if args.get(2).is_some_and(|a| a == "intel") {
        // Phase 206: the scouting / intel / reaction probe.
        return crate::skirmish_ai::intel_probe::cmd(args, options);
    }
    if args.get(2).is_some_and(|a| a == "respond") {
        // Phase 250: the need model's answers to scripted opponents.
        return crate::skirmish_ai::respond::cmd(args, options);
    }
    if args.get(2).is_some_and(|a| a == "air") {
        // Phase 205: the air war probe.
        return crate::skirmish_ai::air_probe::cmd(args, options);
    }
    if args.get(2).is_some_and(|a| a == "power") {
        // Phase 196: the energy tech-up probe.
        return crate::skirmish_ai::power_probe::cmd(args, options);
    }
    let mut c = Common {
        game_dir: None,
        maps: "SCMP_001,SCMP_002,SCMP_005,SCMP_009,SCMP_014".into(),
        seeds: "1-4".into(),
        factions: "uef:cybran,aeon:seraphim,cybran:aeon,seraphim:uef".into(),
        max_ticks: 36_000,
        threads: jobs::default_thread_count(),
        spread: false,
    };
    let mut iters = 60usize;
    let mut pool = "hard52,hard19".to_string();
    let mut start = "hard52".to_string();
    let mut out: Option<PathBuf> = None;
    let mut log: Option<PathBuf> = None;
    let mut rng = 79u64;
    let mut minutes: Option<f64> = None;
    let mut json: Option<PathBuf> = None;
    let mut race: Option<f64> = None;
    let mut trace = 0u64;
    let mut teams = 1usize;
    let mut knobs: Option<String> = None;
    let mut names: Vec<String> = Vec::new();
    let mut i = if eval || water { 3 } else { 2 };
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--maps" => c.maps = value(args, &mut i, a)?.into(),
            "--seeds" => c.seeds = value(args, &mut i, a)?.into(),
            "--factions" => c.factions = value(args, &mut i, a)?.into(),
            "--max-ticks" => c.max_ticks = value(args, &mut i, a)?.parse().map_err(|_| "invalid --max-ticks")?,
            "--threads" => {
                c.threads = value(args, &mut i, a)?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1)
            }
            "--iters" => iters = value(args, &mut i, a)?.parse().map_err(|_| "invalid --iters")?,
            "--pool" => pool = value(args, &mut i, a)?.into(),
            "--start" => start = value(args, &mut i, a)?.into(),
            "--out" => out = Some(value(args, &mut i, a)?.into()),
            "--log" => log = Some(value(args, &mut i, a)?.into()),
            "--rng" => rng = value(args, &mut i, a)?.parse().map_err(|_| "invalid --rng")?,
            "--minutes" => minutes = Some(value(args, &mut i, a)?.parse().map_err(|_| "invalid --minutes")?),
            "--json" => json = Some(value(args, &mut i, a)?.into()),
            "--knobs" => knobs = Some(value(args, &mut i, a)?.into()),
            "--trace" => trace = value(args, &mut i, a)?.parse().map_err(|_| "invalid --trace")?,
            "--teams" => {
                teams = value(args, &mut i, a)?.parse::<usize>().map_err(|_| "invalid --teams")?;
                if !(1..=4).contains(&teams) {
                    return Err("--teams must be 1..=4 (armies per side)".into());
                }
            }
            "--race" => race = Some(value(args, &mut i, a)?.parse().map_err(|_| "invalid --race")?),
            "--spread" => c.spread = true,
            "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for ai-tune")),
            p => {
                if eval && names.len() < 2 {
                    names.push(p.to_string());
                } else if c.game_dir.is_none() {
                    c.game_dir = Some(PathBuf::from(p));
                } else {
                    return Err(format!("unexpected argument '{p}'"));
                }
            }
        }
        i += 1;
    }
    if water {
        // Phase 80: which maps have sea lanes between the starts (navy-worthy water)?
        let l = load(&c)?;
        for (m, map) in l.maps.iter().enumerate() {
            let w = world_fn(&l, options)(&Game { map: m, seed: 1, factions: (0, 0), left: 0, right: 1 })?;
            println!("{} ({})", map.map_id, map.map_name);
            for line in crate::skirmish_ai::sea_report(&w) {
                println!("  {line}");
            }
        }
        return Ok(());
    }
    if eval {
        if names.len() != 2 {
            return Err(
                "usage: farust ai-tune eval A B [--maps ..] [--seeds ..] (A/B: difficulty or profile file)".into()
            );
        }
        return cmd_eval(&c, &names[0], &names[1], json.as_deref(), trace, teams, options);
    }
    let pool: Vec<Contestant> =
        pool.split(',').map(str::trim).filter(|s| !s.is_empty()).map(Contestant::parse).collect::<Result<_, _>>()?;
    if pool.is_empty() {
        return Err("--pool lists no opponents".into());
    }
    let start = Contestant::parse(&start)?;
    let l = load(&c)?;
    let make = world_fn(&l, options);
    let setup = TuneSetup {
        slots: l.slots.clone(),
        pool,
        threads: c.threads,
        max_ticks: c.max_ticks,
        make: &make,
        race,
        space: search_space(knobs.as_deref())?,
    };
    let per_iter = setup.slots.len() * 2 * setup.pool.len();
    let flags = format!(
        "--maps {} --seeds {} --factions {}{} --pool {} --start {} --iters {iters} --rng {rng} --max-ticks {}{}",
        c.maps,
        c.seeds,
        c.factions,
        if c.spread { " --spread" } else { "" },
        setup.pool.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(","),
        start.name,
        c.max_ticks,
        race.map(|m| format!(" --race {m}")).unwrap_or_default()
    ) + &knobs.as_ref().map(|k| format!(" --knobs {k}")).unwrap_or_default();
    println!("ai-tune: {per_iter} games per candidate, {} threads; {flags}", c.threads);
    let mut log_file = match &log {
        Some(p) => Some(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .map_err(|e| format!("open {}: {e}", p.display()))?,
        ),
        None => None,
    };
    let mut emit = |line: &str| {
        println!("{line}");
        if let Some(f) = log_file.as_mut() {
            let _ = writeln!(f, "{line}");
        }
    };
    emit(&format!("# ai-tune {flags}"));
    let t0 = Instant::now();
    let deadline = minutes.map(|m| t0 + std::time::Duration::from_secs_f64(m * 60.0));
    let pool_names: Vec<String> = setup.pool.iter().map(|p| p.name.clone()).collect();
    let fmt_vs =
        |r: &Rating| r.vs.iter().zip(&pool_names).map(|(t, n)| format!("vs {n} {t}")).collect::<Vec<_>>().join(" ");
    let out_path = out.clone();
    let write_profile = |p: &Profile, r: &Rating, it: usize| -> Result<(), String> {
        let Some(path) = &out_path else { return Ok(()) };
        let header = format!(
            "farust AI profile — Phase 79 self-play tuned `hard` (checked-in data, not code).\n\
             Generated by `farust ai-tune {flags}` (iteration {it}).\n\
             Tuning ladder: Elo {:+.1} over {}; {}.\n\
             Keys marked with a trailing comment differ from the base profile.",
            r.elo,
            pool_names[0],
            fmt_vs(r)
        );
        std::fs::write(path, p.to_text(Difficulty::Hard52, &header))
            .map_err(|e| format!("write {}: {e}", path.display()))
    };
    let mut ckpt_err: Option<String> = None;
    let res = tune(&setup, start.profile(), iters, rng, deadline, &mut |it, cand, r, desc, keep, best_r| {
        if it == 1 {
            emit(&format!("start  elo {:+7.1}  {}  avg {}t", best_r.elo, fmt_vs(best_r), best_r.ticks));
        }
        emit(&format!(
            "iter {it:>3}  elo {:+7.1} (best {:+7.1})  {}  avg {}t  [{desc}]{}  {:.0}s",
            r.elo,
            best_r.elo,
            fmt_vs(r),
            r.ticks,
            if keep {
                "  ACCEPT"
            } else if r.raced {
                "  (raced out)"
            } else {
                ""
            },
            t0.elapsed().as_secs_f64()
        ));
        if keep && let Err(e) = write_profile(cand, r, it) {
            ckpt_err = Some(e);
        }
    })?;
    if let Some(e) = ckpt_err {
        return Err(e);
    }
    write_profile(&res.best, &res.rating, res.iterations)?;
    emit(&format!(
        "done: {} iterations, {} accepted, elo {:+.1} -> {:+.1} over {} in {:.0}s",
        res.iterations,
        res.accepted.len(),
        res.start_rating.elo,
        res.rating.elo,
        pool_names[0],
        t0.elapsed().as_secs_f64()
    ));
    for k in Profile::KNOBS {
        let (a, b) = (explicit(start.profile()).knob(k), res.best.knob(k));
        if a != b {
            emit(&format!("  {k}: {} -> {}", a.unwrap_or(0), b.unwrap_or(0)));
        }
    }
    if let Some(p) = &out {
        println!("profile: {}", p.display());
    }
    Ok(())
}

fn adapt_json(a: Option<AdaptSum>) -> String {
    a.map_or("null".into(), |a| {
        format!("{{\"mean\":{},\"min\":{},\"max\":{},\"end\":{}}}", a.mean, a.min, a.max, a.end)
    })
}

fn strat_json(s: &Strat) -> String {
    format!(
        "{{\"exp_built\":{},\"exp_lost\":{},\"first_exp\":{},\"silos\":{},\"smds\":{},\"first_smd\":{},\"arty\":{},\"nukes\":{},\"intercepted\":{},\"nuke_hits\":{},\"nukes_vs_smd\":{},\"first_nuke\":{}}}",
        s.exp_built,
        s.exp_lost,
        s.first_exp,
        s.silos,
        s.smds,
        s.first_smd,
        s.arty,
        s.nukes,
        s.intercepted,
        s.nuke_hits,
        s.nukes_vs_smd,
        s.first_nuke
    )
}

/// Phase 81: experimental / nuke / anti-nuke summary of contestant `who` over `games`
/// (`None` when it never fielded or faced any of them).
pub fn strat_summary(games: &[Game], out: &[Outcome], who: usize) -> Option<String> {
    let (mut n, mut with_exp, mut with_smd, mut with_nuke, mut faced_nuke, mut def_smd_in_time) = (0, 0, 0, 0, 0, 0);
    let mut sum = Strat::default();
    let mut enemy = Strat::default();
    let mut first_exp = Vec::new();
    for (g, o) in games.iter().zip(out) {
        let side = if g.left == who {
            0
        } else if g.right == who {
            1
        } else {
            continue;
        };
        n += 1;
        let (s, e) = (o.strat[side], o.strat[1 - side]);
        with_exp += u32::from(s.exp_built > 0);
        with_smd += u32::from(s.smds > 0);
        with_nuke += u32::from(s.nukes > 0);
        if e.nukes > 0 {
            faced_nuke += 1;
            def_smd_in_time += u32::from(s.first_smd > 0 && s.first_smd <= e.first_nuke);
        }
        if s.first_exp > 0 {
            first_exp.push(s.first_exp);
        }
        for (a, b) in [(&mut sum, s), (&mut enemy, e)] {
            a.exp_built += b.exp_built;
            a.exp_lost += b.exp_lost;
            a.exp_killed += b.exp_killed;
            a.silos += b.silos;
            a.smds += b.smds;
            a.arty += b.arty;
            a.nukes += b.nukes;
            a.intercepted += b.intercepted;
            a.nuke_hits += b.nuke_hits;
            a.nukes_vs_smd += b.nukes_vs_smd;
        }
    }
    if sum == Strat::default() && enemy.nukes == 0 {
        return None;
    }
    first_exp.sort_unstable();
    let med = first_exp.get(first_exp.len() / 2).map(|t| format!(", median first at {:.1} min", *t as f64 / 600.0));
    Some(format!(
        "strategic: experimentals in {with_exp}/{n} games ({} built, {} lost, {} enemy killed{}); \
         T3+ artillery {}; launchers {} in {with_nuke} games, nukes {} ({} intercepted, {} hit, {} into a loaded SMD); \
         SMDs {} in {with_smd} games; faced nukes in {faced_nuke} games, SMD up before the first in {def_smd_in_time}, \
         intercepted {} of {} incoming",
        sum.exp_built,
        sum.exp_lost,
        sum.exp_killed,
        med.unwrap_or_default(),
        sum.arty,
        sum.silos,
        sum.nukes,
        sum.intercepted,
        sum.nuke_hits,
        sum.nukes_vs_smd,
        sum.smds,
        enemy.intercepted,
        enemy.nukes
    ))
}

/// Phase 82: adaptive-level summary of contestant `who` over `games` (`None` unless adaptive).
pub fn adapt_summary(games: &[Game], out: &[Outcome], who: usize) -> Option<String> {
    let mut sums = Vec::new();
    for (g, o) in games.iter().zip(out) {
        let side = if g.left == who { 0 } else { 1 };
        if let Some(a) = o.adapt[side] {
            sums.push((a, o.winner.map(|w| w == side as u8)));
        }
    }
    if sums.is_empty() {
        return None;
    }
    let n = sums.len() as i64;
    let mean = sums.iter().map(|(a, _)| a.mean).sum::<i64>() / n;
    let end = sums.iter().map(|(a, _)| a.end).sum::<i64>() / n;
    let mut means: Vec<i64> = sums.iter().map(|(a, _)| a.mean).collect();
    means.sort_unstable();
    let pct = |q: usize| means[(means.len() - 1) * q / 100];
    let by = |r: Option<bool>| {
        let v: Vec<i64> = sums.iter().filter(|(_, w)| *w == r).map(|(a, _)| a.mean).collect();
        if v.is_empty() { "-".to_string() } else { (v.iter().sum::<i64>() / v.len() as i64).to_string() }
    };
    Some(format!(
        "adaptive level (0..1000, 500 = normal): game mean {mean} (p10 {} / median {} / p90 {}), final {end}; \
         range min {} max {}; mean when it won {} / lost {} / drew {}",
        pct(10),
        pct(50),
        pct(90),
        sums.iter().map(|(a, _)| a.min).min().unwrap_or(0),
        sums.iter().map(|(a, _)| a.max).max().unwrap_or(0),
        by(Some(true)),
        by(Some(false)),
        by(None)
    ))
}

/// Phase 260: `--teams N`: each side fields `N` armies of its contestant (both of the game's
/// faction for that side), teams split along the map's wider axis as in `team-share-bench`
/// (left plays the first half of the spots); the winner is the side whose team won. Strategy
/// and adaptive columns come from each side's first army.
fn play_teams(
    l: &Loaded,
    games: &[Game],
    who: &[Contestant],
    per_team: usize,
    c: &Common,
    options: GameOptions,
) -> Result<Vec<(Outcome, String)>, String> {
    jobs::par_map_ordered(games, c.threads, |_, g| {
        let map = &l.maps[g.map];
        let starts: Vec<(i64, i64)> = map.starts.iter().map(|s| s.1).collect();
        let teams = crate::team_share_bench::split_teams(&starts, per_team);
        if teams.len() < 2 * per_team {
            return Err(format!(
                "{} has {} start spots, {per_team} per side needs {}",
                map.map_id,
                starts.len(),
                2 * per_team
            ));
        }
        let setup: Vec<(usize, usize)> =
            teams.iter().map(|&(spot, t)| (spot, if t == 0 { g.factions.0 } else { g.factions.1 })).collect();
        let mut setups = Skirmish::on_map_setups(map, &setup)?;
        for (s, &(_, t)) in setups.iter_mut().zip(&teams) {
            s.team = t;
        }
        let mut w = crate::game_mode::build_world(l.catalog.clone(), map, setups, g.seed, options, None)?;
        let mut ais: Vec<ScriptedAi> = teams
            .iter()
            .enumerate()
            .map(|(i, &(_, t))| who[if t == 0 { g.left } else { g.right }].ai(i as ArmyId))
            .collect();
        while w.tick() < c.max_ticks && w.result().is_none() {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
        }
        let winner = match w.result() {
            Some(GameResult::Victory(a)) => w.army(a).map(|x| x.team.min(1)),
            _ => None,
        };
        let first1 = teams.iter().position(|&(_, t)| t == 1).unwrap_or(1);
        let o = Outcome {
            winner,
            ticks: w.tick(),
            hash: w.state_hash(),
            naval: w.naval_stats(),
            ops: [ais[0].ops(), ais[first1].ops()],
            strat: Default::default(),
            adapt: [AdaptSum::of(&ais[0]), AdaptSum::of(&ais[first1])],
            rejected: w.commands_rejected(),
            build_refused: [w.build_rule_refusals(0), w.build_rule_refusals(first1 as ArmyId)],
        };
        Ok((o, String::new()))
    })
    .into_iter()
    .collect()
}

fn cmd_eval(
    c: &Common,
    a: &str,
    b: &str,
    json: Option<&Path>,
    trace: u64,
    teams: usize,
    options: GameOptions,
) -> Result<(), String> {
    let who = vec![Contestant::parse(a)?, Contestant::parse(b)?];
    let l = load(c)?;
    let make = world_fn(&l, options);
    let games = mirrored(&l.slots, 0, 1);
    let t0 = Instant::now();
    let traced = if teams > 1 {
        play_teams(&l, &games, &who, teams, c, options)?
    } else {
        play_traced(&games, &who, c.threads, c.max_ticks, trace, &make)?
    };
    if trace > 0 {
        for (g, (o, log)) in games.iter().zip(&traced) {
            println!(
                "{} seed {} {} vs {}: winner {:?} at {}",
                l.maps[g.map].map_id, g.seed, who[g.left].name, who[g.right].name, o.winner, o.ticks
            );
            print!("{log}");
        }
    }
    let out: Vec<Outcome> = traced.into_iter().map(|(o, _)| o).collect();
    let secs = t0.elapsed().as_secs_f64();
    let t = Tally::of(&games, &out, 0);
    println!(
        "ai-tune eval: {} vs {} — {} games ({} map(s) x seeds {} x 2 sides, max {} ticks, {} threads, {secs:.0}s)",
        who[0].name,
        who[1].name,
        games.len(),
        l.maps.len(),
        c.seeds,
        c.max_ticks,
        c.threads
    );
    for (m, map) in l.maps.iter().enumerate() {
        let idx: Vec<usize> = (0..games.len()).filter(|&k| games[k].map == m).collect();
        let g: Vec<Game> = idx.iter().map(|&k| games[k]).collect();
        let o: Vec<Outcome> = idx.iter().map(|&k| out[k]).collect();
        let t = Tally::of(&g, &o, 0);
        let battles = o.iter().filter(|x| x.naval.0 >= NAVAL_BATTLE_KILLS).count();
        let ship_kills: u64 = o.iter().map(|x| x.naval.0).sum();
        let naval = if o.iter().any(|x| x.naval.1 > 0) {
            format!("  naval battles {battles}/{} ({ship_kills} ship-vs-ship kills)", o.len())
        } else {
            String::new()
        };
        println!(
            "  {:<9} {} {t}  ({:.1} % score, {:.0} % wins){naval}",
            map.map_id,
            who[0].name,
            t.score_pct(),
            t.win_pct()
        );
    }
    let mut fpairs: Vec<(usize, usize)> = games.iter().map(|g| g.factions).collect();
    fpairs.sort_unstable();
    fpairs.dedup();
    if fpairs.len() > 1 {
        for &(fa, fb) in &fpairs {
            let idx: Vec<usize> = (0..games.len()).filter(|&k| games[k].factions == (fa, fb)).collect();
            let g: Vec<Game> = idx.iter().map(|&k| games[k]).collect();
            let o: Vec<Outcome> = idx.iter().map(|&k| out[k]).collect();
            let t = Tally::of(&g, &o, 0);
            let label = format!("{}:{}", l.catalog.factions[fa].key, l.catalog.factions[fb].key);
            println!("  {:<20} {} {t}  ({:.1} % score, {:.0} % wins)", label, who[0].name, t.score_pct(), t.win_pct());
        }
    }
    for (k, c) in who.iter().enumerate() {
        let mut ops = [0u32; 4];
        for (g, o) in games.iter().zip(&out) {
            let side = if g.left == k { 0 } else { 1 };
            for (a, b) in ops.iter_mut().zip(o.ops[side]) {
                *a += b;
            }
        }
        if ops.iter().any(|x| *x > 0) {
            println!(
                "  {} ops: {} fleet sorties, {} bomber runs, {} gunship raids, {} drops",
                c.name, ops[0], ops[1], ops[2], ops[3]
            );
        }
    }
    // Phase 252: mobile army mass lost per mass killed (the other side's losses).
    for (k, c) in who.iter().enumerate() {
        let (mut lost, mut killed) = (0i64, 0i64);
        for (g, o) in games.iter().zip(&out) {
            let side = if g.left == k { 0 } else { 1 };
            lost += o.strat[side].army_lost;
            killed += o.strat[1 - side].army_lost;
        }
        println!(
            "  {} army mass lost per mass killed: {:.3} (lost {lost}, killed {killed})",
            c.name,
            lost as f64 / killed.max(1) as f64
        );
    }
    for (k, c) in who.iter().enumerate() {
        if let Some(line) = adapt_summary(&games, &out, k) {
            println!("  {} {line}", c.name);
        }
    }
    for (k, c) in who.iter().enumerate() {
        if let Some(line) = strat_summary(&games, &out, k) {
            println!("  {} {line}", c.name);
        }
    }
    let battles = out.iter().filter(|x| x.naval.0 >= NAVAL_BATTLE_KILLS).count();
    if battles > 0 {
        println!(
            "naval: {battles} of {} games had a naval battle (>= {NAVAL_BATTLE_KILLS} ship-vs-ship kills); {} kills total",
            out.len(),
            out.iter().map(|x| x.naval.0).sum::<u64>()
        );
    }
    let elo = elo_ratings(&games.iter().zip(&out).map(|(g, o)| (g.left, g.right, o.winner)).collect::<Vec<_>>());
    println!(
        "result: {} {t} vs {} — {:.1} % wins, {:.1} % score, {:.1} % of decisive; elo {:+.0}",
        who[0].name,
        who[1].name,
        t.win_pct(),
        t.score_pct(),
        100.0 * t.wins as f64 / (t.wins + t.losses).max(1) as f64,
        elo[&0] - elo[&1]
    );
    if let Some(path) = json {
        let rows: Vec<String> = games
            .iter()
            .zip(&out)
            .map(|(g, o)| {
                format!(
                    "{{\"map\":\"{}\",\"seed\":{},\"factions\":[\"{}\",\"{}\"],\"left\":\"{}\",\"right\":\"{}\",\"winner\":{},\"ticks\":{},\"ship_kills\":{},\"naval_lost\":{},\"strat\":[{},{}],\"adapt\":[{},{}],\"hash\":\"{:016x}\"}}",
                    l.maps[g.map].map_id,
                    g.seed,
                    l.catalog.factions[g.factions.0].key,
                    l.catalog.factions[g.factions.1].key,
                    who[g.left].name,
                    who[g.right].name,
                    o.winner.map(|w| w.to_string()).unwrap_or("null".into()),
                    o.ticks,
                    o.naval.0,
                    o.naval.1,
                    strat_json(&o.strat[0]),
                    strat_json(&o.strat[1]),
                    adapt_json(o.adapt[0]),
                    adapt_json(o.adapt[1]),
                    o.hash
                )
            })
            .collect();
        let body = format!(
            "{{\"a\":\"{}\",\"b\":\"{}\",\"wins\":{},\"losses\":{},\"draws\":{},\"results\":[{}]}}\n",
            who[0].name,
            who[1].name,
            t.wins,
            t.losses,
            t.draws,
            rows.join(",")
        );
        std::fs::write(path, body).map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::tests::test_world;

    fn test_make(g: &Game) -> Result<Skirmish, String> {
        Ok(test_world(g.seed))
    }

    #[test]
    fn plan_contestants_parse_and_carry_the_template_profile() {
        // Phase 131: `plan/<name>` resolves per faction in game; `plan/<faction>/<name>`
        // is that faction's exact template (the tuner's starting point).
        let any = Contestant::parse("plan/rush").unwrap();
        assert_eq!(any.name, "plan/rush");
        assert_eq!(any.ai(0).plan_name(), Some("rush"));
        let exact = Contestant::parse("plan/cybran/raid-heavy").unwrap();
        let t = crate::skirmish_ai::strategy_template("cybran", "raid-heavy").unwrap();
        assert_eq!(exact.profile(), t.profile);
        assert!(Contestant::parse("plan/nope").is_err());
        assert!(Contestant::parse("plan/uef/nope").is_err());
    }

    #[test]
    fn mutations_are_seeded_bounded_and_change_the_profile() {
        let base = explicit(Profile::of(Difficulty::Hard52));
        let (mut r1, mut r2) = (7u64, 7u64);
        for _ in 0..200 {
            let (a, da) = mutate(&base, &mut r1, 3);
            let (b, db) = mutate(&base, &mut r2, 3);
            assert_eq!((a, &da), (b, &db), "same rng, same mutation");
            assert_ne!(a, base, "{da}");
            assert!(!da.is_empty());
            for r in SEARCH {
                let v = a.knob(r.name).unwrap();
                assert!(v >= r.lo && v <= r.hi, "{} = {v}", r.name);
            }
            assert!(a.eng_max >= a.eng_base && a.fac_t3_income >= a.fac_t2_income);
        }
        for r in SEARCH {
            assert!(base.knob(r.name).is_some(), "{} is a profile key", r.name);
        }
    }

    #[test]
    fn explicit_defaults_play_identically() {
        // exp_income / pd_income 0 derive to what `explicit` writes, so the tuner's start
        // point plays exactly like the profile it came from.
        let who =
            [Contestant::level(Difficulty::Hard52), Contestant::custom("x", explicit(Profile::of(Difficulty::Hard52)))];
        let games = [
            Game { map: 0, seed: 5, factions: (0, 0), left: 0, right: 0 },
            Game { map: 0, seed: 5, factions: (0, 0), left: 1, right: 1 },
        ];
        let out = play_games(&games, &who, 2, 1_500, &test_make).unwrap();
        assert_eq!(out[0], out[1]);
    }

    #[test]
    fn games_are_deterministic_across_thread_counts() {
        let who = [Contestant::level(Difficulty::Hard), Contestant::level(Difficulty::Normal)];
        let games = mirrored(&[(0, 3, (0, 0)), (0, 4, (0, 0))], 0, 1);
        let a = play_games(&games, &who, 1, 1_200, &test_make).unwrap();
        let b = play_games(&games, &who, 4, 1_200, &test_make).unwrap();
        assert_eq!(a, b);
        let t = Tally::of(&games, &a, 0);
        assert_eq!(t.games(), 4);
    }

    #[test]
    fn tuner_runs_and_only_accepts_improvements() {
        let setup = TuneSetup {
            slots: vec![(0, 1, (0, 0))],
            pool: vec![Contestant::level(Difficulty::Hard52), Contestant::level(Difficulty::Easy)],
            threads: 4,
            max_ticks: 600,
            make: &test_make,
            race: Some(0.5),
            space: SEARCH.to_vec(),
        };
        let mut seen = Vec::new();
        let res = tune(&setup, Profile::of(Difficulty::Hard52), 3, 1, None, &mut |it, _, r, _, keep, best| {
            seen.push((it, r.elo, keep, best.elo));
        })
        .unwrap();
        assert_eq!(res.iterations, 3);
        assert_eq!(seen.len(), 3);
        for (_, elo, keep, best) in &seen {
            assert_eq!(*keep, elo > best);
        }
        assert!(res.rating.elo >= res.start_rating.elo);
        assert_eq!(res.rating.vs.len(), 2);
    }

    #[test]
    fn seeds_and_factions_parse() {
        assert_eq!(parse_seeds("1-3,7").unwrap(), vec![1, 2, 3, 7]);
        assert!(parse_seeds("x").is_err());
        let cat = crate::skirmish::tests::test_world(1).catalog().clone();
        let mirrors = parse_factions(&cat, "mirrors").unwrap();
        assert_eq!(mirrors.len(), cat.factions.len());
        for (i, &p) in mirrors.iter().enumerate() {
            assert_eq!(p, (i, i));
        }
        // `--spread` cycles faction pairs across all (map, seed) slots so small seed counts
        // still touch every faction; without it, each map restarts from pair 0.
        let pairs = [(0, 0), (1, 1), (2, 2)];
        let plain = make_slots(3, &[1, 2], &pairs, false);
        assert!(plain.iter().all(|(_, _, f)| *f != (2, 2)));
        let spread = make_slots(3, &[1, 2], &pairs, true);
        let seen: BTreeSet<(usize, usize)> = spread.iter().map(|(_, _, f)| *f).collect();
        assert_eq!(seen.len(), 3);
    }

    /// Phase 206b: `pre206b:fortress` names the first-pass Fortress, which plays the
    /// unchanged Fortress profile (only the brain flag differs).
    #[test]
    fn pre206b_contestant_parses() {
        let c = Contestant::parse("pre206b:fortress").unwrap();
        assert_eq!(c.name, "pre206b:fortress");
        assert!(matches!(c.kind, Kind::Pre206b(_)));
        // The Fortress before Phase 206b's follow-up and before the need model (Phase 250).
        assert_eq!(c.profile(), Contestant::parse("fortress").unwrap().profile().before_phase250());
    }

    /// Phase 255: `pre255:LEVEL` plays the level's own profile; only the brain flag (no
    /// stall layer) differs.
    #[test]
    fn pre255_contestant_parses() {
        for lvl in ["hard", "normal", "fortress", "nemesis"] {
            let c = Contestant::parse(&format!("pre255:{lvl}")).unwrap();
            assert!(matches!(c.kind, Kind::Pre255(_)));
            let inner = crate::ai_matrix::level_contestant(lvl).unwrap();
            assert_eq!(c.profile(), inner.profile(), "{lvl}");
        }
    }

    /// Phase 251: `pre251:LEVEL` plays the level's own profile; only the brain flag (no
    /// Phase 251 air and land rules) differs.
    #[test]
    fn pre251_contestant_parses() {
        for lvl in ["hard", "normal", "fortress", "nemesis"] {
            let c = Contestant::parse(&format!("pre251:{lvl}")).unwrap();
            assert!(matches!(c.kind, Kind::Pre251(_)));
            let inner = crate::ai_matrix::level_contestant(lvl).unwrap();
            assert_eq!(c.profile(), inner.profile(), "{lvl}");
        }
    }

    /// Phase 258: `pre258:LEVEL` plays the level's own profile; only the brain flag (no
    /// approaches) differs.
    #[test]
    fn pre258_contestant_parses() {
        for lvl in ["hard", "normal", "fortress", "nemesis"] {
            let c = Contestant::parse(&format!("pre258:{lvl}")).unwrap();
            assert!(matches!(c.kind, Kind::Pre258(_)));
            let inner = crate::ai_matrix::level_contestant(lvl).unwrap();
            assert_eq!(c.profile(), inner.profile(), "{lvl}");
        }
    }

    /// Phase 252: `pre252:LEVEL` plays the level's own profile; only the brain flag (no army
    /// groups) differs.
    #[test]
    fn pre252_contestant_parses() {
        for lvl in ["hard", "normal", "fortress", "nemesis"] {
            let c = Contestant::parse(&format!("pre252:{lvl}")).unwrap();
            assert!(matches!(c.kind, Kind::Pre252(_)));
            let inner = crate::ai_matrix::level_contestant(lvl).unwrap();
            assert_eq!(c.profile(), inner.profile(), "{lvl}");
        }
    }

    /// Phase 183: the re-tuned candidate (not shipped) stays a loadable profile file, so
    /// `ai-tune eval data/ai/hard-phase183-candidate.profile ...` keeps working.
    #[test]
    fn phase183_candidate_profile_parses() {
        let p = Profile::parse_text(include_str!("../data/ai/hard-phase183-candidate.profile")).unwrap();
        assert!(p.stall_expand && p.react && !p.tech_afford);
        assert_ne!(p, Profile::of(Difficulty::Hard), "the shipped hard is not the candidate");
    }
}
