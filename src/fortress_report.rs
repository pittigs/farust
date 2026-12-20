//! Phase 199: does the Fortress AI play like a fortress that attacks well?
//!
//! `farust fortress-report [GAME_DIR] [--maps ..] [--seeds 1-2] [--subjects fortress,hard]
//! [--opponents hard,normal,nemesis] [--factions uef,cybran,aeon,seraphim] [--max-ticks N]
//! [--threads N] [--team] [--synthetic] [--base-report] [--json FILE]`
//!
//! Plays the subject AI (left, army 0) against each opponent (right) in faction mirrors and
//! watches both from outside the sim: result and length, defence structures standing at
//! 10 / 20 / 30 minutes, the share of mass that went into defence, value killed and lost
//! around its own base, attack waves (count, size, first push), kills by siege structures
//! (artillery and missile launchers) and by static defence, tech timing. Running the same
//! seeds with `hard` as a subject gives the comparison the Fortress is judged against.
//! `--team` plays 2v2 instead (subject + hard vs hard + hard) on maps with four starts;
//! `--synthetic` runs the content factions' arena without FA data; `--base-report` prints
//! the Fortress's own plan and log (ring by ring) for the first game.
//!
//! Nothing here is hashed or saved; the watcher only reads the sim.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use crate::ai_tune::parse_seed_list;
use crate::fortress_mix::{Mix, MixTrack};
use crate::jobs;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, Catalog, GameOptions, GameResult, MapContext, Role, Skirmish, UnitId};
use crate::skirmish_ai::{Difficulty, Script, ScriptedAi};

const MIN: u64 = 600;
/// "At the base": within this many world units of the start.
const BASE_R: i64 = 80;

fn is_def(role: Role) -> bool {
    matches!(role, Role::PointDefense | Role::AntiAir | Role::Shield | Role::MissileDefense | Role::Wall)
}

fn is_siege(w: &Skirmish, type_id: &str) -> bool {
    w.catalog().get(type_id).is_some_and(|t| {
        t.role.is_structure()
            && (t.role == Role::MissileSilo || t.ext.categories.iter().any(|c| c == "ARTILLERY" || c == "INDIRECTFIRE"))
            && (t.can_fire_surface() || t.role == Role::MissileSilo)
    })
}

/// What one side did in one game.
#[derive(Debug, Clone, Default)]
pub struct Side {
    pub defs_at: [Option<u32>; 3],
    pub def_mass: i64,
    pub mass_total: i64,
    pub base_killed: i64,
    pub base_lost: i64,
    pub killed: i64,
    pub lost: i64,
    /// `(tick, mobile combat units)` per launched attack.
    pub waves: Vec<(u64, u32)>,
    /// Deaths inside the blast of a shell / missile from an artillery or missile structure
    /// within a second of its impact, and their mass value.
    pub siege_kills: u32,
    pub siege_value: i64,
    pub static_kills: u32,
    pub kills: u32,
    pub first_t2: u64,
    pub first_t3: u64,
    /// Fortress only: defences built / lost / rebuilt, firebases, commander upgrades.
    /// Phase 206: then firebases whose first gun stood and firebases given up before one did.
    pub fort: Option<[u32; 7]>,
    /// Phase 280, `m28` only: zone answers sent, units sent, zones lost, most zones held.
    pub zones: Option<[u32; 4]>,
    /// Wall-clock time in `ScriptedAi::think` and the number of AI updates (one per
    /// `think` ticks) — reported only, never fed back into a game.
    pub ai_ns: u128,
    pub ai_updates: u64,
}

/// One game.
#[derive(Debug, Clone)]
pub struct Game {
    pub map: String,
    pub seed: u64,
    pub faction: String,
    pub subject: String,
    pub opponent: String,
    /// Subject's result: `Some(true)` win, `Some(false)` loss, `None` time limit / draw.
    pub won: Option<bool>,
    pub ticks: u64,
    pub hash: String,
    pub side: [Side; 2],
    pub base_report: Option<String>,
    /// Phase 206b `--mix`: what each side built and what its kills came from.
    pub mix: Option<[Mix; 2]>,
}

/// Last sample of a live unit: army, position, mass value, defence, siege, kills.
type Seen = (ArmyId, (i64, i64), i64, bool, bool, u32);

#[derive(Default)]
struct Track {
    alive: BTreeMap<UnitId, Seen>,
    seen_def: std::collections::BTreeSet<UnitId>,
    kills_by: BTreeMap<UnitId, (ArmyId, bool, bool, u32)>,
    /// Shells / missiles in flight from artillery and missile structures: side, aim point,
    /// reach (the sim credits no unit for area damage, so impacts are matched to deaths).
    shots: BTreeMap<u32, (usize, (i64, i64), i64)>,
    impacts: Vec<(u64, usize, (i64, i64), i64)>,
    siege_unit: BTreeMap<UnitId, bool>,
}

/// Phase 206 `--pre206`: every AI plays its rules-42 self (no scouting / intel layer).
static PRE206: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Phase 206b `--mix`: track what each side builds and what its kills come from.
static MIX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Phase 206b: who plays a side — a level, optionally its pre-change self
/// (`pre206:LEVEL`, `pre206b:fortress`) or a scripted opponent (`script:air`, …: `hard`
/// committed to one plan).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Who {
    pub level: Difficulty,
    pub pre206: bool,
    pub pre206b: bool,
    pub script: Option<Script>,
}

impl Who {
    pub fn level(level: Difficulty) -> Self {
        Self { level, pre206: false, pre206b: false, script: None }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if let Some(k) = s.strip_prefix("script:") {
            return Ok(Self { script: Some(Script::parse(k)?), ..Self::level(Difficulty::Hard) });
        }
        if let Some(l) = s.strip_prefix("pre206b:") {
            return Ok(Self { pre206b: true, ..Self::level(l.parse()?) });
        }
        if let Some(l) = s.strip_prefix("pre206:") {
            return Ok(Self { pre206: true, ..Self::level(l.parse()?) });
        }
        Ok(Self::level(s.parse()?))
    }

    pub fn name(&self) -> String {
        match (self.script, self.pre206, self.pre206b) {
            (Some(sc), ..) => format!("s:{}", sc.name()),
            (None, true, _) => format!("p206:{}", self.level.name()),
            (None, _, true) => format!("p206b:{}", self.level.name()),
            _ => self.level.name().to_string(),
        }
    }
}

fn new_ai(d: Who, army: ArmyId) -> ScriptedAi {
    let ai = match d.script {
        Some(sc) => ScriptedAi::with_script(army, sc),
        None => new_ai_at(d.level, army),
    };
    let ai = if d.pre206b { ai.before_phase206b() } else { ai };
    if d.pre206 || PRE206.load(std::sync::atomic::Ordering::Relaxed) { ai.before_phase206() } else { ai }
}

fn new_ai_at(d: Difficulty, army: ArmyId) -> ScriptedAi {
    match d {
        // The Nemesis a player without a model meets: the base portfolio.
        Difficulty::Nemesis => crate::nemesis::session::equip(army, None, 100),
        d => ScriptedAi::with_difficulty(army, d),
    }
}

/// Plays one game: `ais[i]` drives army `i`; `subject` armies are reported as side 0, the
/// rest as side 1 (2v2: armies 0 and 2 are one team).
/// `--trace`: per-minute economy / army lines on stderr (diagnostics only).
static TRACE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub fn play(w: Skirmish, levels: &[Difficulty], max_ticks: u64, team: bool, base_report: bool) -> Game {
    let who: Vec<Who> = levels.iter().map(|d| Who::level(*d)).collect();
    play_who(w, &who, max_ticks, team, base_report)
}

/// [`play`] with [`Who`] per army.
pub fn play_who(mut w: Skirmish, levels: &[Who], max_ticks: u64, team: bool, base_report: bool) -> Game {
    let mut ais: Vec<ScriptedAi> = levels.iter().enumerate().map(|(i, d)| new_ai(*d, i as ArmyId)).collect();
    let mut mix = MIX.load(std::sync::atomic::Ordering::Relaxed).then(MixTrack::default);
    let side_of = |a: ArmyId| if team { usize::from(a % 2 == 1) } else { usize::from(a != 0) };
    let starts: Vec<(i64, i64)> = w.armies().iter().map(|a| a.start).collect();
    let mut sides: [Side; 2] = Default::default();
    let mut tr = Track::default();
    let mut attacks = vec![0u32; ais.len()];
    let cat_cost = |w: &Skirmish, ty: &str| w.catalog().get(ty).map(|t| t.cost_mass / SCALE).unwrap_or(0);
    while w.tick() < max_ticks && w.result().is_none() {
        for (i, ai) in ais.iter_mut().enumerate() {
            let t0 = Instant::now();
            ai.think(&mut w);
            sides[side_of(i as ArmyId)].ai_ns += t0.elapsed().as_nanos();
        }
        w.step();
        let tick = w.tick();
        if let Some(m) = mix.as_mut() {
            m.tick(&w, &side_of, &starts, BASE_R);
        }
        for (i, ai) in ais.iter().enumerate() {
            let b = ai.behaviour();
            if b.attacks > attacks[i] {
                attacks[i] = b.attacks;
                let n = w
                    .units()
                    .filter(|u| {
                        u.army == i as ArmyId
                            && u.alive
                            && u.role == Role::Mobile
                            && !u.weapons.is_empty()
                            && u.speed > 0
                    })
                    .count() as u32;
                // The subject (army 0) and its first opponent (army 1).
                if i <= 1 {
                    sides[side_of(i as ArmyId)].waves.push((tick, n));
                }
            }
        }
        if TRACE.load(std::sync::atomic::Ordering::Relaxed) && tick.is_multiple_of(MIN) {
            for (i, ai) in ais.iter().enumerate() {
                let Some(a) = w.army(i as ArmyId) else { continue };
                let mine = || w.units().filter(move |u| u.alive && u.army == i as ArmyId);
                let mobile = mine().filter(|u| u.role == Role::Mobile && !u.weapons.is_empty() && u.speed > 0).count();
                let power: i64 = mine()
                    .filter(|u| u.role == Role::Mobile && u.speed > 0)
                    .map(|u| i64::from(crate::ai_threat::unit_power(u).surface))
                    .sum();
                let mexes = mine().filter(|u| u.role == Role::Extractor).count();
                let engs = mine().filter(|u| u.role == Role::Engineer).count();
                let defs = mine().filter(|u| u.role.is_structure() && is_def(u.role)).count();
                let fort =
                    ai.fortress().map(|f| format!(" defspent {} pushes {}", f.stats.def_spent, f.stats.pushes.len()));
                eprintln!(
                    "trace {:>2}m a{i} {:<8} inc {:>4} mass {:>5} mobile {:>3} power {:>6} mexes {:>2} engs {:>2} defs {:>3} kills {:>4}{}",
                    tick / MIN,
                    levels[i].name(),
                    a.income_mass / 100,
                    a.mass / SCALE,
                    mobile,
                    power,
                    mexes,
                    engs,
                    defs,
                    a.kills,
                    fort.unwrap_or_default()
                );
            }
        }
        // Siege shots: new projectiles from artillery / missile structures, and their impacts.
        let mut live = std::collections::BTreeSet::new();
        for p in w.projectiles() {
            live.insert(p.id);
            if tr.shots.contains_key(&p.id) {
                continue;
            }
            let siege = *tr.siege_unit.entry(p.shooter).or_insert_with(|| {
                w.unit(p.shooter).is_some_and(|u| u.role.is_structure() && is_siege(&w, &u.type_id))
            });
            if siege {
                tr.shots
                    .insert(p.id, (side_of(p.army), (p.target.x, p.target.y), p.splash_radius.max(SCALE) + 6 * SCALE));
            }
        }
        let gone: Vec<u32> = tr.shots.keys().filter(|id| !live.contains(id)).copied().collect();
        for id in gone {
            if let Some((sd, at, r)) = tr.shots.remove(&id) {
                tr.impacts.push((tick, sd, at, r));
            }
        }
        if !tick.is_multiple_of(10) {
            continue;
        }
        // Deaths since the last sample (last seen position and value).
        let mut now: BTreeMap<UnitId, Seen> = BTreeMap::new();
        for u in w.units().filter(|u| u.alive) {
            let p = (u.pos.x, u.pos.y);
            let def = u.role.is_structure() && is_def(u.role);
            let siege = u.role.is_structure() && is_siege(&w, &u.type_id);
            now.insert(u.id, (u.army, p, cat_cost(&w, &u.type_id), def, siege, u.vet_kills));
            if (def || siege) && tr.seen_def.insert(u.id) {
                sides[side_of(u.army)].def_mass += cat_cost(&w, &u.type_id);
            }
            if u.role.is_structure() && (def || siege) && u.vet_kills > 0 {
                tr.kills_by.insert(u.id, (u.army, def && !siege, siege, u.vet_kills));
            }
            if u.role.is_factory() && u.tier >= 2 {
                let s = &mut sides[side_of(u.army)];
                if s.first_t2 == 0 {
                    s.first_t2 = tick;
                }
                if u.tier >= 3 && s.first_t3 == 0 {
                    s.first_t3 = tick;
                }
            }
        }
        for (id, (army, p, cost, _, _, _)) in &tr.alive {
            if now.contains_key(id) {
                continue;
            }
            let mine = side_of(*army);
            let other = 1 - mine;
            sides[mine].lost += cost;
            sides[other].killed += cost;
            let shelled = tr.impacts.iter().any(|(t, sd, at, r)| {
                *sd == other && tick <= t + 12 && {
                    let (dx, dz) = ((p.0 - at.0) as i128, (p.1 - at.1) as i128);
                    dx * dx + dz * dz <= (*r as i128) * (*r as i128)
                }
            });
            if shelled {
                sides[other].siege_kills += 1;
                sides[other].siege_value += cost;
            }
            // Inside the base of an army of the other side: a kill "at their walls".
            let near = |s: usize| {
                starts.iter().enumerate().any(|(a, st)| {
                    side_of(a as ArmyId) == s && {
                        let dx = (p.0 - st.0) / SCALE;
                        let dz = (p.1 - st.1) / SCALE;
                        dx * dx + dz * dz <= BASE_R * BASE_R
                    }
                })
            };
            if near(other) {
                sides[other].base_killed += cost;
            }
            if near(mine) {
                sides[mine].base_lost += cost;
            }
        }
        tr.alive = now;
        tr.impacts.retain(|(t, ..)| tick < t + 12);
        for (k, at) in [10 * MIN, 20 * MIN, 30 * MIN].into_iter().enumerate() {
            if tick == at {
                for s in 0..2 {
                    let n = w
                        .units()
                        .filter(|u| u.alive && side_of(u.army) == s && u.role.is_structure() && is_def(u.role))
                        .count() as u32;
                    sides[s].defs_at[k] = Some(n);
                }
            }
        }
    }
    for (_, (army, def, _, k)) in tr.kills_by {
        let s = &mut sides[side_of(army)];
        if def {
            s.static_kills += k;
        }
    }
    for a in w.armies() {
        let s = &mut sides[side_of(a.id)];
        s.kills += a.kills;
        s.mass_total += (a.mass_from_income + a.mass_from_reclaim) / SCALE;
    }
    for (i, d) in levels.iter().enumerate() {
        sides[side_of(i as ArmyId)].ai_updates += w.tick() / crate::skirmish_ai::Profile::of(d.level).think.max(1);
    }
    for (i, ai) in ais.iter().enumerate() {
        if let Some(f) = ai.fortress() {
            let st = &f.stats;
            let e = sides[side_of(i as ArmyId)].fort.get_or_insert([0; 7]);
            e[0] += st.def_built;
            e[1] += st.def_lost;
            e[2] += st.rebuilt;
            e[3] += st.firebases;
            e[4] += st.acu_upgrades;
            e[5] += st.fb_guns_up;
            e[6] += st.fb_lost_before_guns;
        }
    }
    for (i, ai) in ais.iter().enumerate() {
        if let Some(z) = ai.zone_state() {
            let e = sides[side_of(i as ArmyId)].zones.get_or_insert([0; 4]);
            e[0] += z.responses;
            e[1] += z.response_units;
            e[2] += z.zones_lost;
            e[3] += z.zones_peak;
        }
    }
    let report = base_report
        .then(|| {
            ais.iter().find_map(|a| {
                a.fortress().map(|f| {
                    // Phase 206: the scouting timeline next to the base report.
                    let (notes, [lost, visits, pois]) = a.intel_report();
                    let mut r = f.report(&w);
                    r.push_str(&format!("intel: scouts lost {lost}, places visited {visits}, interest list {pois}\n"));
                    for (t, n) in notes {
                        r.push_str(&format!("  {:>3}:{:02} {n}\n", t / 600, t / 10 % 60));
                    }
                    r
                })
            })
        })
        .flatten();
    let won = match w.result() {
        Some(GameResult::Victory(a)) => Some(side_of(a) == 0),
        _ => None,
    };
    Game {
        map: String::new(),
        seed: w.seed(),
        faction: String::new(),
        subject: levels[0].name(),
        opponent: levels[1].name(),
        won,
        ticks: w.tick(),
        hash: w.hash_hex(),
        side: sides,
        base_report: report,
        mix: mix.map(|m| m.sides),
    }
}

/// A win in which artillery and missile structures (firebases, heavy artillery, launchers)
/// killed at least a tenth of the mass value the subject killed.
fn siege_win(g: &Game) -> bool {
    let s = &g.side[0];
    g.won == Some(true) && s.killed > 0 && s.siege_value * 10 >= s.killed
}

fn us_per_update(s: &Side) -> Option<f64> {
    (s.ai_updates > 0).then(|| s.ai_ns as f64 / 1000.0 / s.ai_updates as f64)
}

fn mmss(t: u64) -> String {
    if t == 0 { "  -  ".into() } else { format!("{:>2}:{:02}", t / 600, t / 10 % 60) }
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}

/// Aggregated table: one row per `(subject, opponent, faction)` plus the per-game rows.
pub fn render(games: &[Game]) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let mut keys: Vec<(String, String, String)> =
        games.iter().map(|g| (g.subject.clone(), g.opponent.clone(), g.faction.clone())).collect();
    keys.sort();
    keys.dedup();
    let _ = writeln!(
        s,
        "{:<9} {:<9} {:<9} {:>3} {:>5} {:>5} {:>5} {:>6} | {:>4} {:>4} {:>4} {:>5} {:>7} {:>7} {:>5} {:>6} {:>6} {:>6} {:>6} {:>5} {:>5} {:>6} {:>6} {:>6}",
        "subject",
        "vs",
        "faction",
        "n",
        "win%",
        "loss%",
        "limit",
        "len",
        "d10",
        "d20",
        "d30",
        "def%",
        "baseK",
        "baseL",
        "waves",
        "wSize",
        "1stBig",
        "siegeK",
        "statK",
        "t2",
        "t3",
        "siegeW",
        "aiUs",
        "oppUs"
    );
    let add_row = |s: &mut String, label: (&str, &str, &str), gs: &[&Game]| {
        let n = gs.len();
        let pct = |f: &dyn Fn(&Game) -> bool| 100.0 * gs.iter().filter(|g| f(g)).count() as f64 / n.max(1) as f64;
        let avg = |f: &dyn Fn(&Game) -> Option<f64>| mean(&gs.iter().filter_map(|g| f(g)).collect::<Vec<_>>());
        let big = |g: &Game| g.side[0].waves.iter().find(|w| w.1 >= 20).map(|w| w.0 as f64 / 600.0);
        let _ = writeln!(
            s,
            "{:<9} {:<9} {:<9} {:>3} {:>5.0} {:>5.0} {:>5.0} {:>5.1}m | {:>4.0} {:>4.0} {:>4.0} {:>5.1} {:>7.0} {:>7.0} {:>5.1} {:>6.1} {:>5.1}m {:>6.1} {:>6.1} {:>4.1}m {:>4.1}m {:>6.0} {:>6.0} {:>6.0}",
            label.0,
            label.1,
            label.2,
            n,
            pct(&|g| g.won == Some(true)),
            pct(&|g| g.won == Some(false)),
            pct(&|g| g.won.is_none()),
            avg(&|g| Some(g.ticks as f64 / 600.0)),
            avg(&|g| g.side[0].defs_at[0].map(f64::from)),
            avg(&|g| g.side[0].defs_at[1].map(f64::from)),
            avg(&|g| g.side[0].defs_at[2].map(f64::from)),
            avg(&|g| (g.side[0].mass_total > 0)
                .then(|| 100.0 * g.side[0].def_mass as f64 / g.side[0].mass_total as f64)),
            avg(&|g| Some(g.side[0].base_killed as f64)),
            avg(&|g| Some(g.side[0].base_lost as f64)),
            avg(&|g| Some(g.side[0].waves.len() as f64)),
            avg(&|g| (!g.side[0].waves.is_empty())
                .then(|| mean(&g.side[0].waves.iter().map(|w| f64::from(w.1)).collect::<Vec<_>>()))),
            avg(&|g| big(g)),
            avg(&|g| Some(f64::from(g.side[0].siege_kills))),
            avg(&|g| Some(f64::from(g.side[0].static_kills))),
            avg(&|g| (g.side[0].first_t2 > 0).then(|| g.side[0].first_t2 as f64 / 600.0)),
            avg(&|g| (g.side[0].first_t3 > 0).then(|| g.side[0].first_t3 as f64 / 600.0)),
            pct(&|g| siege_win(g)),
            avg(&|g| us_per_update(&g.side[0])),
            avg(&|g| us_per_update(&g.side[1])),
        );
    };
    for k in &keys {
        let gs: Vec<&Game> =
            games.iter().filter(|g| (&g.subject, &g.opponent, &g.faction) == (&k.0, &k.1, &k.2)).collect();
        add_row(&mut s, (&k.0, &k.1, &k.2), &gs);
    }
    let mut subj: Vec<(String, String)> = games.iter().map(|g| (g.subject.clone(), g.opponent.clone())).collect();
    subj.sort();
    subj.dedup();
    let _ = writeln!(s, "-- all factions --");
    for (a, b) in &subj {
        let gs: Vec<&Game> = games.iter().filter(|g| (&g.subject, &g.opponent) == (a, b)).collect();
        add_row(&mut s, (a, b, "all"), &gs);
    }
    // Phase 206: firebases planned, with their first gun standing, given up before one stood.
    for (a, b) in &subj {
        let f: [u32; 7] = games
            .iter()
            .filter(|g| (&g.subject, &g.opponent) == (a, b))
            .filter_map(|g| g.side[0].fort)
            .fold([0; 7], |mut acc, x| {
                for (k, v) in acc.iter_mut().zip(x) {
                    *k += v;
                }
                acc
            });
        if f[3] > 0 || f[0] > 0 {
            let _ = writeln!(
                s,
                "firebases {a} vs {b}: planned {}, first gun standing {}, given up before a gun stood {}; defences built {} lost {}",
                f[3], f[5], f[6], f[0], f[1]
            );
        }
    }
    let _ = writeln!(
        s,
        "columns: win/loss/limit % of games (limit = time limit or draw); len = mean game length; d10/d20/d30 = \
         defence structures standing at 10/20/30 min (games that lasted); def% = mass of completed defence and \
         siege structures / mass income+reclaim; baseK / baseL = mass value killed / lost within {BASE_R} m of own \
         start; waves = attacks launched, wSize = mean mobile combat units at launch, 1stBig = first launch with >= 20 \
         units; siegeK = deaths in the blast of a shell / missile from an artillery or missile \
         structure within a second of impact (the sim credits no unit for area damage); statK = kills by other defences; t2 / t3 = first T2 / T3 factory; \
         siegeW = % of games won with >= 10 % of the mass value killed by artillery / missile structures; aiUs / oppUs = \
         mean wall-clock microseconds per AI update (subject / opponents; busy-machine numbers)."
    );
    let _ = writeln!(s, "\ngames:");
    for g in games {
        let fort = g.side[0]
            .fort
            .map(|f| {
                format!(
                    " fort built {} lost {} rebuilt {} firebases {} (guns up {}, given up before guns {}) acu-upg {}",
                    f[0], f[1], f[2], f[3], f[5], f[6], f[4]
                )
            })
            .unwrap_or_default();
        let fort = match g.side[0].zones {
            Some(z) => format!("{fort} zones: answers {} ({} units) lost {} peak {}", z[0], z[1], z[2], z[3]),
            None => fort,
        };
        let _ = writeln!(
            s,
            "  {:<9} s{:<3} {:<9} {:<8} vs {:<8} {:<5} {} waves {:?}{fort} hash {}",
            g.map,
            g.seed,
            g.faction,
            g.subject,
            g.opponent,
            match g.won {
                Some(true) => "WIN",
                Some(false) => "LOSS",
                None => "LIMIT",
            },
            mmss(g.ticks),
            g.side[0].waves.iter().map(|w| (w.0 / 600, w.1)).collect::<Vec<_>>(),
            g.hash
        );
    }
    s
}

fn value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i).map(String::as_str).ok_or_else(|| format!("{flag} needs a value"))
}

/// `farust fortress-report ...`
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps = "SCMP_023,SCMP_007,SCMP_013".to_string();
    let mut seeds = "1".to_string();
    let mut subjects = "fortress".to_string();
    let mut opponents = "hard".to_string();
    let mut factions = "uef,cybran,aeon,seraphim".to_string();
    let mut max_ticks = 36_000u64;
    let mut threads = jobs::default_thread_count().min(4);
    let mut team = false;
    let mut synthetic = false;
    let mut base_report = false;
    let mut json: Option<PathBuf> = None;
    let mut i = 2;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--maps" => maps = value(args, &mut i, a)?.into(),
            "--seeds" => seeds = value(args, &mut i, a)?.into(),
            "--subjects" => subjects = value(args, &mut i, a)?.into(),
            "--opponents" => opponents = value(args, &mut i, a)?.into(),
            "--factions" => factions = value(args, &mut i, a)?.into(),
            "--max-ticks" => max_ticks = value(args, &mut i, a)?.parse().map_err(|_| "invalid --max-ticks")?,
            "--threads" => threads = value(args, &mut i, a)?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1),
            "--team" => team = true,
            "--synthetic" => synthetic = true,
            "--base-report" => base_report = true,
            "--trace" => TRACE.store(true, std::sync::atomic::Ordering::Relaxed),
            "--pre206" => PRE206.store(true, std::sync::atomic::Ordering::Relaxed),
            "--mix" => MIX.store(true, std::sync::atomic::Ordering::Relaxed),
            "--json" => json = Some(value(args, &mut i, a)?.into()),
            "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for fortress-report")),
            p => {
                if game_dir.is_some() {
                    return Err(format!("unexpected argument '{p}'"));
                }
                game_dir = Some(PathBuf::from(p));
            }
        }
        i += 1;
    }
    let parse_levels = |s: &str| -> Result<Vec<Who>, String> {
        s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(Who::parse).collect()
    };
    let subjects = parse_levels(&subjects)?;
    let opponents = parse_levels(&opponents)?;
    let seed_list = parse_seed_list(&seeds)?;
    // (map context, catalog, faction keys to mirror)
    let (catalog, map_ctx): (Catalog, Vec<MapContext>) = if synthetic {
        let (map, catalog, _) = crate::platform_proof::build_content_three_factions_map_and_catalog()?;
        if factions == "uef,cybran,aeon,seraphim" {
            factions = "bloom,rustborn,lattice".into();
        }
        (catalog, vec![map])
    } else {
        let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
        let catalog = Catalog::load(&game_dir)?;
        let mut ms = Vec::new();
        for id in maps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            ms.push(MapContext::load(&game_dir, id)?);
        }
        (catalog, ms)
    };
    let fkeys: Vec<String> =
        factions.split(',').map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty()).collect();
    for f in &fkeys {
        catalog.faction_index(f).ok_or_else(|| format!("unknown faction '{f}'"))?;
    }
    struct Job {
        idx: usize,
        map: usize,
        seed: u64,
        faction: String,
        levels: Vec<Who>,
        report: bool,
    }
    let mut jobs_v = Vec::new();
    for (mi, m) in map_ctx.iter().enumerate() {
        if team && m.starts.len() < 4 {
            eprintln!("fortress-report: {} has {} starts, skipped for --team", m.map_id, m.starts.len());
            continue;
        }
        for &seed in &seed_list {
            for f in &fkeys {
                for s in &subjects {
                    for o in &opponents {
                        let levels = if team { vec![*s, *o, Who::level(Difficulty::Hard), *o] } else { vec![*s, *o] };
                        let report = base_report && jobs_v.is_empty();
                        jobs_v.push(Job { idx: jobs_v.len(), map: mi, seed, faction: f.clone(), levels, report });
                    }
                }
            }
        }
    }
    let t0 = Instant::now();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<(usize, Result<Game, String>)>> = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..threads.min(jobs_v.len()).max(1) {
            scope.spawn(|| {
                loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(j) = jobs_v.get(k) else { break };
                    let m = &map_ctx[j.map];
                    let fi = catalog.faction_index(&j.faction).unwrap_or(0);
                    let res = (|| {
                        let n = j.levels.len();
                        let armies: Vec<(usize, usize)> = (0..n).map(|a| (a, fi)).collect();
                        let mut setups = Skirmish::on_map_setups(m, &armies)?;
                        if team {
                            for (a, s) in setups.iter_mut().enumerate() {
                                s.team = (a % 2) as u8;
                            }
                        }
                        let mut w = Skirmish::new(
                            catalog.clone(),
                            m.grid.clone(),
                            m.size,
                            m.mass_points.clone(),
                            &setups,
                            j.seed,
                        )?;
                        w.attach_map(m);
                        let w = w.with_options(options);
                        let mut g = play_who(w, &j.levels, max_ticks, team, j.report);
                        g.map = m.map_id.clone();
                        g.faction = j.faction.clone();
                        Ok(g)
                    })();
                    eprintln!(
                        "  [{}/{}] {} s{} {} {}",
                        k + 1,
                        jobs_v.len(),
                        m.map_id,
                        j.seed,
                        j.faction,
                        j.levels.iter().map(|d| d.name()).collect::<Vec<_>>().join(":")
                    );
                    results.lock().unwrap().push((j.idx, res));
                }
            });
        }
    });
    let mut res = results.into_inner().unwrap();
    res.sort_by_key(|r| r.0);
    let games: Vec<Game> = res.into_iter().map(|r| r.1).collect::<Result<_, _>>()?;
    println!(
        "fortress-report: {} games, {} map(s), seeds {:?}, max {} ticks{}, {:.0} s",
        games.len(),
        map_ctx.len(),
        seed_list,
        max_ticks,
        if team { ", 2v2 (subject + hard vs opponent x2)" } else { "" },
        t0.elapsed().as_secs_f64()
    );
    print!("{}", render(&games));
    if games.iter().any(|g| g.mix.is_some()) {
        // Per (subject vs opponent) and per (subject vs opponent, faction).
        let mut rows = Vec::new();
        for g in &games {
            if let Some(m) = &g.mix {
                rows.push((format!("{} v {}", g.subject, g.opponent), m[0].clone(), m[1].clone(), g.ticks));
                rows.push((
                    format!("{} v {} {}", g.subject, g.opponent, &g.faction[..g.faction.len().min(4)]),
                    m[0].clone(),
                    m[1].clone(),
                    g.ticks,
                ));
                rows.push((format!("[opp] {} v {}", g.opponent, g.subject), m[1].clone(), m[0].clone(), g.ticks));
            }
        }
        print!("{}", crate::fortress_mix::render(&rows));
    }
    if let Some(r) = games.iter().find_map(|g| g.base_report.clone()) {
        println!("\nbase report ({} seed {} {}):\n{r}", games[0].map, games[0].seed, games[0].faction);
    }
    if let Some(p) = json {
        let mut out = String::from("[\n");
        for (k, g) in games.iter().enumerate() {
            let side = |s: &Side| {
                format!(
                    "{{\"defs_at\":[{}],\"def_mass\":{},\"mass_total\":{},\"base_killed\":{},\"base_lost\":{},\"killed\":{},\"lost\":{},\"waves\":[{}],\"siege_kills\":{},\"siege_value\":{},\"static_kills\":{},\"kills\":{},\"first_t2\":{},\"first_t3\":{}}}",
                    s.defs_at.iter().map(|d| d.map_or("null".into(), |v| v.to_string())).collect::<Vec<_>>().join(","),
                    s.def_mass,
                    s.mass_total,
                    s.base_killed,
                    s.base_lost,
                    s.killed,
                    s.lost,
                    s.waves.iter().map(|w| format!("[{},{}]", w.0, w.1)).collect::<Vec<_>>().join(","),
                    s.siege_kills,
                    s.siege_value,
                    s.static_kills,
                    s.kills,
                    s.first_t2,
                    s.first_t3
                )
            };
            out.push_str(&format!(
                "  {{\"map\":\"{}\",\"seed\":{},\"faction\":\"{}\",\"subject\":\"{}\",\"opponent\":\"{}\",\"won\":{},\"ticks\":{},\"hash\":\"{}\",\"sides\":[{},{}]}}{}\n",
                g.map,
                g.seed,
                g.faction,
                g.subject,
                g.opponent,
                g.won.map_or("null".into(), |b| b.to_string()),
                g.ticks,
                g.hash,
                side(&g.side[0]),
                side(&g.side[1]),
                if k + 1 < games.len() { "," } else { "" }
            ));
        }
        out.push_str("]\n");
        std::fs::write(&p, out).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contestants_parse() {
        assert_eq!(Who::parse("fortress").unwrap(), Who::level(Difficulty::Fortress));
        let b = Who::parse("pre206b:fortress").unwrap();
        assert!(b.pre206b && !b.pre206 && b.level == Difficulty::Fortress);
        assert!(Who::parse("pre206:hard").unwrap().pre206);
        let s = Who::parse("script:air").unwrap();
        assert_eq!((s.script, s.level), (Some(Script::Air), Difficulty::Hard));
        assert_eq!(s.name(), "s:air");
        assert!(Who::parse("script:nothing").is_err());
    }

    /// Phase 199 content smoke (CI has no FA data): a Fortress plays each original content
    /// faction against hard on the synthetic three-faction arena, plans its rings, builds
    /// defences and stays deterministic.
    #[test]
    fn fortress_plays_the_content_factions() {
        let (map, catalog, _) = crate::platform_proof::build_content_three_factions_map_and_catalog().unwrap();
        let mut total = 0;
        for faction in ["bloom", "lattice", "rustborn"] {
            let fi = catalog.faction_index(faction).unwrap();
            let run = || {
                let setups = Skirmish::on_map_setups(&map, &[(0, fi), (1, fi)]).unwrap();
                let mut w =
                    Skirmish::new(catalog.clone(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, 5)
                        .unwrap();
                w.attach_map(&map);
                play(w, &[Difficulty::Fortress, Difficulty::Hard], 9_000, false, true)
            };
            let g = run();
            let [built, ..] = g.side[0].fort.expect("fortress stats");
            assert!(built >= 1, "{faction}: built {built}\n{}", g.base_report.unwrap_or_default());
            total += built;
            assert!(g.side[1].fort.is_none(), "hard carries no fortress state");
            assert_eq!(run().hash, g.hash, "{faction}: deterministic");
        }
        assert!(total >= 4, "{total} defences over the three factions");
    }
}
