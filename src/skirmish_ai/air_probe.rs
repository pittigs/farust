//! Phase 205: `farust ai-tune air` — how an AI army fights in the air.
//!
//! Plays AI games (by default every army the same contestant; `--vs` gives the odd armies
//! another one) and observes from outside the sim, per army: air factories standing and
//! the first one, aircraft built by class (scout, interceptor / air superiority fighter,
//! bomber, gunship, torpedo bomber, transport, air experimental), sorties flown, hit
//! points dealt by aircraft (to surface and to air targets) and taken by aircraft, enemy
//! aircraft shot down and own aircraft lost, anti-air built (mobile and static) and when
//! the first enemy aircraft was seen. Read-only observation: the games play exactly as
//! `ai-tune eval` plays them (same world construction), nothing here is hashed.
//!
//! Damage attribution reads each unit's last attacker (`Unit::last_hit_by_unit`) whenever
//! its hit points drop between two ticks; a unit that disappears is credited with its last
//! hit points to its last attacker. Several hits on one unit in one tick all go to the last
//! attacker (1v1 games: always the same army).
//!
//! Output: one `row` line per army and sample minute, one `first` line per army, and a
//! pooled `sum` table per contestant, faction and minute (means over armies).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::air::{AirClass, air_class};
use crate::ai_tune::Contestant;
use crate::flowfield::NavDomain;
use crate::jobs;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmySetup, Catalog, GameOptions, MapContext, Role, Skirmish, UnitId, UnitType};

/// Sample times in minutes.
pub const AIR_SAMPLE_MIN: [u64; 3] = [10, 20, 30];

/// Aircraft classes, in output order.
pub const CLASSES: [&str; 7] = ["scout", "asf", "bomber", "gunship", "torpedo", "transport", "exp"];

/// A sortie starts when a combat aircraft passes this far from its army's start
/// (after being home, i.e. within [`HOME_M`]); world metres.
const SORTIE_M: i64 = 70;
const HOME_M: i64 = 45;

/// Class index of an aircraft type (`None` for anything that is not a mobile aircraft).
pub fn class_of(t: &UnitType) -> Option<usize> {
    if t.domain != NavDomain::Air || !matches!(t.role, Role::Mobile | Role::Experimental) {
        return None;
    }
    if t.tier >= 4 || t.role == Role::Experimental {
        return Some(6);
    }
    Some(match air_class(t) {
        AirClass::Transport => 5,
        _ if super::navy::has_torpedo(t) => 4,
        AirClass::Fighter => 1,
        AirClass::Bomber => 2,
        AirClass::Gunship => 3,
        AirClass::Other => 0,
    })
}

/// Mobile anti-air (a surface unit whose weapons fire only at aircraft).
fn mobile_aa(t: &UnitType) -> bool {
    t.domain != NavDomain::Air
        && t.role == Role::Mobile
        && t.weapons.iter().any(|w| w.anti_air)
        && !t.weapons.iter().any(|w| w.anti_surface)
}

/// One army's observations (cumulative counters; sampled at [`AIR_SAMPLE_MIN`]).
#[derive(Debug, Clone, Default)]
pub(super) struct Log {
    first_air_fac: Option<u64>,
    first_aircraft: Option<u64>,
    first_enemy_air_seen: Option<u64>,
    first_aa_after_seen: Option<u64>,
    /// Phase 205 AIs: the tick their air war opened.
    air_open: Option<u64>,
    first_interceptor: Option<u64>,
    pub built: [u32; 7],
    sorties: u32,
    /// Hit points dealt by own aircraft to enemy surface / air targets.
    dealt_surface: i64,
    dealt_air: i64,
    /// Hit points own aircraft took.
    taken: i64,
    /// Hit points own surface units and structures dealt to enemy aircraft.
    aa_dealt: i64,
    air_kills: u32,
    air_lost: u32,
    aa_mobile_built: u32,
    aa_static_built: u32,
    /// Phase 251: per aircraft class ([`CLASSES`]), hit points dealt to surface targets,
    /// enemy mass killed (last hit), aircraft lost and mass built.
    pub class_dealt: [i64; 7],
    pub class_killed: [i64; 7],
    pub class_lost: [u32; 7],
    pub class_mass: [i64; 7],
    rows: Vec<Sample>,
}

impl Log {
    /// Phase 251: hit points own aircraft dealt to enemy surface / air targets.
    pub fn dealt(&self) -> (i64, i64) {
        (self.dealt_surface, self.dealt_air)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Sample {
    minute: u64,
    air_facs: [u32; 3],
    aircraft: u32,
    idle_home: u32,
    built: [u32; 7],
    sorties: u32,
    dealt_surface: i64,
    dealt_air: i64,
    taken: i64,
    aa_dealt: i64,
    air_kills: u32,
    air_lost: u32,
    aa_mobile_built: u32,
    aa_static_built: u32,
    aa_static_standing: u32,
    mass_s: i64,
    dead: bool,
}

/// What the observer remembers of a unit between ticks.
#[derive(Debug, Clone, Copy)]
struct Seen {
    army: u8,
    hp: i64,
    /// Whole mass (Phase 251: mass killed per aircraft class).
    mass: i64,
    air: bool,
    last_by: Option<UnitId>,
    pos: (i64, i64),
    /// Combat aircraft: `true` while out on a sortie.
    out: bool,
}

/// A splash shell in flight: army, firing unit, aim point, splash radius.
type Shell = (u8, UnitId, (i64, i64), i64);

pub(super) struct Observer {
    seen: BTreeMap<UnitId, Seen>,
    /// Every unit ever seen: army and whether it is an aircraft (attackers that died).
    owner: BTreeMap<UnitId, (u8, bool)>,
    /// Phase 251: the aircraft class of every own aircraft ever seen.
    class: BTreeMap<UnitId, usize>,
    counted: BTreeSet<UnitId>,
    /// Splash shells in flight at the last tick. The sim applies a splash shell's damage
    /// without naming the firing unit (bombs, artillery), so a hit without an attacker is
    /// credited to an aircraft whose shell landed within its splash this tick.
    shells: BTreeMap<u32, Shell>,
}

impl Observer {
    pub fn new() -> Self {
        Self {
            seen: BTreeMap::new(),
            owner: BTreeMap::new(),
            class: BTreeMap::new(),
            counted: BTreeSet::new(),
            shells: BTreeMap::new(),
        }
    }

    /// Credits `dmg` (and, when `kill`, the victim's mass) to its attacker; returns the
    /// attacker found.
    #[allow(clippy::too_many_arguments)]
    fn credit(
        logs: &mut [Log],
        owner: &BTreeMap<UnitId, (u8, bool)>,
        class: &BTreeMap<UnitId, usize>,
        impacts: &[Shell],
        victim: &Seen,
        by: Option<UnitId>,
        dmg: i64,
        kill: bool,
    ) {
        if dmg <= 0 && !kill {
            return;
        }
        let n = logs.len();
        if victim.air && (victim.army as usize) < n {
            logs[victim.army as usize].taken += dmg;
        }
        let by = by.or_else(|| {
            impacts
                .iter()
                .find(|(a, _, at, r)| {
                    *a != victim.army && {
                        let (dx, dy) = ((victim.pos.0 - at.0) as i128, (victim.pos.1 - at.1) as i128);
                        dx * dx + dy * dy <= ((*r + 6 * SCALE) as i128).pow(2)
                    }
                })
                .map(|s| s.1)
        });
        let Some((a, air)) = by.and_then(|b| owner.get(&b)).copied() else { return };
        if a == victim.army || (a as usize) >= n {
            return;
        }
        let l = &mut logs[a as usize];
        if let Some(&c) = by.and_then(|b| class.get(&b)) {
            if !victim.air {
                l.class_dealt[c] += dmg.max(0);
            }
            if kill {
                l.class_killed[c] += victim.mass;
            }
        }
        match (air, victim.air) {
            (true, true) => l.dealt_air += dmg,
            (true, false) => l.dealt_surface += dmg,
            (false, true) => l.aa_dealt += dmg,
            (false, false) => {}
        }
    }

    pub fn step(&mut self, w: &Skirmish, logs: &mut [Log], starts: &[(i64, i64)], tick: u64) {
        let cat = w.catalog();
        let n = logs.len();
        let shells: BTreeMap<u32, Shell> = w
            .projectiles()
            .filter(|p| !p.direct && p.shooter != 0)
            .map(|p| (p.id, (p.army, p.shooter, (p.target.x, p.target.y), p.splash_radius)))
            .collect();
        let impacts: Vec<Shell> = self
            .shells
            .iter()
            .filter(|(id, s)| !shells.contains_key(id) && self.owner.get(&s.1).is_some_and(|o| o.1))
            .map(|(_, s)| *s)
            .collect();
        self.shells = shells;
        let mut now: BTreeMap<UnitId, Seen> = BTreeMap::new();
        for u in w.units().filter(|u| u.alive && (u.army as usize) < n) {
            let t = cat.get(&u.type_id);
            let class = t.and_then(class_of);
            let air = u.domain == NavDomain::Air && u.speed > 0;
            self.owner.entry(u.id).or_insert((u.army, air));
            let log = &mut logs[u.army as usize];
            if self.counted.insert(u.id) {
                if let Some(c) = class {
                    self.class.insert(u.id, c);
                    log.class_mass[c] += t.map_or(0, |t| t.cost_mass / SCALE);
                    log.built[c] += 1;
                    log.first_aircraft.get_or_insert(tick);
                    if c == 1 {
                        log.first_interceptor.get_or_insert(tick);
                    }
                } else if u.role == Role::AirFactory {
                    log.first_air_fac.get_or_insert(tick);
                } else if u.role == Role::AntiAir || t.is_some_and(mobile_aa) {
                    if u.role == Role::AntiAir {
                        log.aa_static_built += 1;
                    } else {
                        log.aa_mobile_built += 1;
                    }
                    if log.first_enemy_air_seen.is_some() {
                        log.first_aa_after_seen.get_or_insert(tick);
                    }
                }
            }
            let prev = self.seen.get(&u.id).copied();
            let mut out = prev.is_some_and(|p| p.out);
            if class.is_some_and(|c| c != 0 && c != 5) && u.carried_by.is_none() {
                let s = starts[u.army as usize];
                let d2 = |m: i64| {
                    let (dx, dy) = ((u.pos.x - s.0) as i128, (u.pos.y - s.1) as i128);
                    dx * dx + dy * dy > ((m * SCALE) as i128).pow(2)
                };
                if !out && d2(SORTIE_M) {
                    out = true;
                    log.sorties += 1;
                } else if out && !d2(HOME_M) {
                    out = false;
                }
            }
            let mass = t.map_or(0, |t| t.cost_mass / SCALE);
            let cur =
                Seen { army: u.army, hp: u.hp, mass, air, last_by: u.last_hit_by_unit(), pos: (u.pos.x, u.pos.y), out };
            if let Some(p) = prev
                && p.hp > u.hp
            {
                Self::credit(logs, &self.owner, &self.class, &impacts, &cur, cur.last_by, p.hp - u.hp, false);
            }
            now.insert(u.id, cur);
        }
        for (id, p) in &self.seen {
            if now.contains_key(id) {
                continue;
            }
            Self::credit(logs, &self.owner, &self.class, &impacts, p, p.last_by, p.hp, true);
            if let Some(&c) = self.class.get(id) {
                logs[p.army as usize].class_lost[c] += 1;
            }
            if p.air {
                logs[p.army as usize].air_lost += 1;
                if let Some((a, _)) = p.last_by.and_then(|b| self.owner.get(&b)).copied()
                    && a != p.army
                    && (a as usize) < n
                {
                    logs[a as usize].air_kills += 1;
                }
            }
        }
        self.seen = now;
        // First enemy aircraft seen (vision or radar), checked every second. Phase 252: or an
        // enemy air factory seen (Phase 250's need model counts one as air and answers it with
        // fighters; the army groups changed which the scouts see first on SCMP_016).
        if tick.is_multiple_of(TICK_HZ) {
            for (a, log) in logs.iter_mut().enumerate() {
                if log.first_enemy_air_seen.is_some() {
                    continue;
                }
                let a = a as u8;
                let seen = w.units().any(|e| {
                    e.alive
                        && ((e.domain == NavDomain::Air && e.speed > 0)
                            || (e.role == crate::skirmish::Role::AirFactory
                                && w.intel_visibility(a, e) == crate::skirmish::IntelVisibility::Visible))
                        && !w.are_allies(a, e.army)
                        && w.intel_visibility(a, e) != crate::skirmish::IntelVisibility::Hidden
                });
                if seen {
                    log.first_enemy_air_seen = Some(tick);
                }
            }
        }
    }
}

fn sample(w: &Skirmish, a: u8, log: &Log, start: (i64, i64), tick: u64) -> Sample {
    let cat = w.catalog();
    let mut s = Sample {
        minute: tick / (60 * TICK_HZ),
        built: log.built,
        sorties: log.sorties,
        dealt_surface: log.dealt_surface,
        dealt_air: log.dealt_air,
        taken: log.taken,
        aa_dealt: log.aa_dealt,
        air_kills: log.air_kills,
        air_lost: log.air_lost,
        aa_mobile_built: log.aa_mobile_built,
        aa_static_built: log.aa_static_built,
        ..Sample::default()
    };
    for u in w.units().filter(|u| u.alive && u.army == a) {
        match u.role {
            Role::AirFactory => s.air_facs[(u.tier.clamp(1, 3) - 1) as usize] += 1,
            Role::AntiAir => s.aa_static_standing += 1,
            _ => {}
        }
        if cat.get(&u.type_id).and_then(class_of).is_some_and(|c| c != 5) {
            s.aircraft += 1;
            let (dx, dy) = ((u.pos.x - start.0) as i128, (u.pos.y - start.1) as i128);
            if u.orders.is_empty() && dx * dx + dy * dy <= ((HOME_M * SCALE) as i128).pow(2) {
                s.idle_home += 1;
            }
        }
    }
    let ar = w.army(a);
    s.mass_s = ar.map(|x| x.income_mass * TICK_HZ as i64 / 1000).unwrap_or(0);
    s.dead = ar.is_none_or(|x| x.defeated);
    s
}

#[allow(clippy::too_many_arguments)]
fn play(
    catalog: &Catalog,
    map: &MapContext,
    factions: &[usize],
    seed: u64,
    who: &[Contestant; 2],
    max_ticks: u64,
    options: GameOptions,
) -> Result<(Vec<Log>, String, u64), String> {
    let n = factions.len();
    let setups: Vec<ArmySetup> = (0..n)
        .map(|i| {
            let (name, start) = map.starts[i].clone();
            ArmySetup { name, faction: factions[i], start, team: (i % 2) as u8 }
        })
        .collect();
    let starts: Vec<(i64, i64)> = (0..n).map(|i| map.starts[i].1).collect();
    let mut w = crate::game_mode::build_world(catalog.clone(), map, setups, seed, options, None)?;
    let mut ais: Vec<_> = (0..n).map(|i| who[i % 2].ai(i as u8)).collect();
    let mut logs = vec![Log::default(); n];
    let mut obs = Observer::new();
    let samples: Vec<u64> = AIR_SAMPLE_MIN.iter().map(|m| m * 60 * TICK_HZ).filter(|t| *t <= max_ticks).collect();
    let mut last = 0;
    while w.tick() < max_ticks && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        let tick = w.tick();
        last = tick;
        obs.step(&w, &mut logs, &starts, tick);
        if samples.contains(&tick) {
            for (a, log) in logs.iter_mut().enumerate() {
                let s = sample(&w, a as u8, log, starts[a], tick);
                log.rows.push(s);
            }
        }
    }
    // A game that ended before a sample time repeats its final state there (the loser as dead).
    for &t in samples.iter().filter(|t| **t > last) {
        for (a, log) in logs.iter_mut().enumerate() {
            let mut s = sample(&w, a as u8, log, starts[a], t);
            s.minute = t / (60 * TICK_HZ);
            log.rows.push(s);
        }
    }
    for (log, ai) in logs.iter_mut().zip(&ais) {
        log.air_open = ai.air_war_open();
    }
    let result = match w.result() {
        Some(crate::skirmish::GameResult::Victory(a)) => format!("army {a}"),
        Some(crate::skirmish::GameResult::Draw) => "draw".into(),
        None => "time".into(),
    };
    Ok((logs, format!("{result} at {}", w.tick()), w.commands_rejected()))
}

fn minutes(t: Option<u64>) -> String {
    t.map_or("-".into(), |t| format!("{:.1}", t as f64 / (60 * TICK_HZ) as f64))
}

fn hp(v: i64) -> i64 {
    v / SCALE
}

/// `farust ai-tune air [GAME_DIR] --maps M1,M2 --seeds 1-2 --factions a,b,..|all
/// [--ai LEVEL|FILE|pre205:LEVEL] [--vs CONTESTANT] [--max-ticks N] [--threads K] [--rows]`.
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps = "SCMP_004,SCMP_013,SCMP_016,SCMP_023".to_string();
    let mut seeds = "1".to_string();
    let mut factions = "uef,cybran,aeon,seraphim".to_string();
    let mut ai = "hard".to_string();
    let mut vs: Option<String> = None;
    let mut max_ticks = 18_000u64;
    let mut threads = jobs::default_thread_count();
    let mut rows = false;
    let mut i = 3;
    while i < args.len() {
        let a = args[i].as_str();
        let mut val = || -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{a} needs a value"))
        };
        match a {
            "--maps" => maps = val()?,
            "--seeds" => seeds = val()?,
            "--factions" => factions = val()?,
            "--ai" => ai = val()?,
            "--vs" => vs = Some(val()?),
            "--max-ticks" => max_ticks = val()?.parse().map_err(|_| "invalid --max-ticks")?,
            "--threads" => threads = val()?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1),
            "--rows" => rows = true,
            "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for ai-tune air")),
            p => game_dir = Some(PathBuf::from(p)),
        }
        i += 1;
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let catalog = Catalog::load(&game_dir)?;
    let parse = |s: &str| crate::ai_matrix::level_contestant(s).or_else(|_| Contestant::parse(s));
    let who = [parse(&ai)?, parse(vs.as_deref().unwrap_or(&ai))?];
    let fac: Vec<usize> = if factions == "all" {
        (0..catalog.factions.len()).collect()
    } else {
        factions
            .split(',')
            .map(|k| catalog.faction_index(k.trim()).ok_or_else(|| format!("unknown faction '{k}'")))
            .collect::<Result<_, _>>()?
    };
    let seeds = crate::ai_tune::parse_seed_list(&seeds)?;
    let mut loaded = Vec::new();
    for id in maps.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        loaded.push(MapContext::load(&game_dir, id)?);
    }
    // Two armies per game; every faction meets every faction over the seeds (both slots).
    let mut games: Vec<(usize, u64, Vec<usize>)> = Vec::new();
    for (m, _) in loaded.iter().enumerate() {
        for &s in &seeds {
            for (x, &fa) in fac.iter().enumerate() {
                let fb = fac[(x + s as usize) % fac.len()];
                games.push((m, s, vec![fa, fb]));
            }
        }
    }
    let out = jobs::par_map_ordered(&games, threads, |_, (m, s, f)| {
        play(&catalog, &loaded[*m], f, *s, &who, max_ticks, options).map(|r| (*m, *s, f.clone(), r))
    });
    println!(
        "row\tmap\tseed\tarmy\tai\tfaction\tmin\tm_s\tdead\tair_facs(t1/t2/t3)\taircraft\tidle_home\t{}\tsorties\tdealt_surface\tdealt_air\ttaken\taa_dealt\tair_kills\tair_lost\taa_mobile\taa_static\taa_static_standing",
        CLASSES.join("\t")
    );
    // Pooled sums per (ai, faction, minute): armies, then every numeric column.
    let mut pool: BTreeMap<(String, String, u64), (u32, [f64; 20])> = BTreeMap::new();
    for r in out {
        let (m, s, f, (logs, result, rejected)) = r?;
        let map = &loaded[m].map_id;
        println!("game\t{map}\t{s}\t{result}\trejected_commands {rejected}");
        for (a, log) in logs.iter().enumerate() {
            let key = &catalog.factions[f[a]].key;
            let name = &who[a % 2].name;
            for r in &log.rows {
                if rows {
                    println!(
                        "row\t{map}\t{s}\t{a}\t{name}\t{key}\t{}\t{}\t{}\t{}/{}/{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                        r.minute,
                        r.mass_s,
                        u8::from(r.dead),
                        r.air_facs[0],
                        r.air_facs[1],
                        r.air_facs[2],
                        r.aircraft,
                        r.idle_home,
                        r.built.map(|b| b.to_string()).join("\t"),
                        r.sorties,
                        hp(r.dealt_surface),
                        hp(r.dealt_air),
                        hp(r.taken),
                        hp(r.aa_dealt),
                        r.air_kills,
                        r.air_lost,
                        r.aa_mobile_built,
                        r.aa_static_built,
                        r.aa_static_standing
                    );
                }
                let v = [
                    f64::from(r.air_facs.iter().sum::<u32>()),
                    f64::from(r.aircraft),
                    f64::from(r.idle_home),
                    f64::from(r.built[0]),
                    f64::from(r.built[1]),
                    f64::from(r.built[2]),
                    f64::from(r.built[3]),
                    f64::from(r.built[4]),
                    f64::from(r.built[5]),
                    f64::from(r.built[6]),
                    f64::from(r.sorties),
                    hp(r.dealt_surface) as f64,
                    hp(r.dealt_air) as f64,
                    hp(r.taken) as f64,
                    hp(r.aa_dealt) as f64,
                    f64::from(r.air_kills),
                    f64::from(r.air_lost),
                    f64::from(r.aa_mobile_built),
                    f64::from(r.aa_static_built),
                    f64::from(u8::from(r.air_facs.iter().sum::<u32>() > 0 || r.built.iter().sum::<u32>() > 0)),
                ];
                for k in [key.clone(), "*".to_string()] {
                    let e = pool.entry((name.clone(), k, r.minute)).or_insert((0, [0.0; 20]));
                    e.0 += 1;
                    for (x, y) in e.1.iter_mut().zip(v) {
                        *x += y;
                    }
                }
            }
            println!(
                "first\t{map}\t{s}\t{a}\t{name}\t{key}\tair_fac {}\taircraft {}\tenemy_air_seen {}\taa_after_seen {}\tair_war_open {}",
                minutes(log.first_air_fac),
                minutes(log.first_aircraft),
                minutes(log.first_enemy_air_seen),
                minutes(log.first_aa_after_seen),
                minutes(log.air_open)
            );
        }
    }
    println!(
        "sum\tai\tfaction\tmin\tarmies\tair_facs\taircraft\tidle_home\t{}\tsorties\tdealt_surface\tdealt_air\ttaken\taa_dealt\tair_kills\tair_lost\taa_mobile\taa_static\tflies_pct",
        CLASSES.join("\t")
    );
    for ((name, key, minute), (n, v)) in &pool {
        let n = f64::from(*n).max(1.0);
        let cols: Vec<String> = v[..19]
            .iter()
            .enumerate()
            .map(|(k, x)| if (11..15).contains(&k) { format!("{:.0}", x / n) } else { format!("{:.1}", x / n) })
            .collect();
        println!("sum\t{name}\t{key}\t{minute}\t{n}\t{}\t{:.0}", cols.join("\t"), v[19] * 100.0 / n);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fa() -> Option<(Catalog, PathBuf)> {
        let gd = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&gd).join("units.scd").is_file() {
            eprintln!("skipped: no Forged Alliance install");
            return None;
        }
        Some((Catalog::load(&gd).expect("FA catalog"), gd))
    }

    /// Every FA faction's roster has the aircraft classes the air war builds.
    #[test]
    fn fa_aircraft_fall_into_the_probe_classes() {
        let Some((cat, _)) = fa() else { return };
        for key in ["uef", "cybran", "aeon", "seraphim"] {
            let fi = cat.faction_index(key).expect("faction");
            let mut seen = [0u32; 7];
            for t in cat.faction_roster(fi) {
                if let Some(c) = class_of(t) {
                    seen[c] += 1;
                }
            }
            // Torpedo bombers are not checked: FA's Cybran has none, and the Aeon one's weapon
            // label is not one `navy::has_torpedo` knows (it counts as a bomber).
            for c in [0, 1, 2, 3, 5] {
                assert!(seen[c] > 0, "{key} has no {}: {seen:?}", CLASSES[c]);
            }
        }
    }

    /// Phase 205 on a land map (FA install, SCMP_016, UEF against Aeon: neither opens with
    /// an air factory). The air war opens before any air factory stands, each army fields an
    /// air scout and strike aircraft and trades with them by 20 minutes, interceptors come only
    /// after enemy aircraft (or, since Phase 250, an enemy air factory) were seen; the pre-change AI (`pre205:hard`) builds no scout.
    #[test]
    fn hard_fights_in_the_air_on_a_land_map_after_its_land_opening() {
        let Some((cat, gd)) = fa() else { return };
        let map = MapContext::load(&gd, "SCMP_016").expect("SCMP_016");
        let f = [cat.faction_index("uef").unwrap(), cat.faction_index("aeon").unwrap()];
        let who = |s: &str| crate::ai_matrix::level_contestant(s).or_else(|_| Contestant::parse(s)).unwrap();
        let (logs, ..) =
            play(&cat, &map, &f, 1, &[who("hard"), who("hard")], 12_000, GameOptions::default()).expect("game");
        for (a, l) in logs.iter().enumerate() {
            let open = l.air_open.unwrap_or_else(|| panic!("army {a}: the air war never opened"));
            assert!(
                l.first_air_fac.is_some_and(|t| t >= open),
                "army {a}: air factory {:?} before the gate {open}",
                l.first_air_fac
            );
            assert!(l.built[0] >= 1, "army {a}: no air scout ({:?})", l.built);
            // Combat aircraft: strike planes, or interceptors when the enemy flies first.
            assert!(l.built[1] + l.built[2] + l.built[3] >= 3, "army {a}: no combat aircraft ({:?})", l.built);
            assert!(l.sorties > 0 && l.dealt_surface + l.dealt_air > 0, "army {a}: never trades in the air: {l:?}");
            if let Some(i) = l.first_interceptor {
                assert!(
                    l.first_enemy_air_seen.is_some_and(|s| s <= i),
                    "army {a}: interceptor at {i} before enemy air"
                );
            }
        }
        let (old, ..) =
            play(&cat, &map, &f, 1, &[who("pre205:hard"), who("pre205:hard")], 6_000, GameOptions::default()).unwrap();
        assert!(old.iter().all(|l| l.built[0] == 0 && l.air_open.is_none()), "pre205:hard plays the rules-41 air");
    }

    #[test]
    fn docked_aircraft_get_no_orders() {
        // Aircraft docked in air staging are carried, and the sim rejects every order for a
        // carried unit. The air planner re-sent "go home" / strike orders to docked planes
        // (Cybran hard vs Fortress, SCMP_016 seed 4: 3 rejected commands by tick 12 900).
        let Some((cat, gd)) = fa() else { return };
        let map = MapContext::load(&gd, "SCMP_016").expect("SCMP_016");
        let c = cat.faction_index("cybran").unwrap();
        let who = |s: &str| crate::ai_matrix::level_contestant(s).unwrap();
        let (_, result, rejected) =
            play(&cat, &map, &[c, c], 4, &[who("hard"), who("fortress")], 13_000, GameOptions::default()).unwrap();
        assert_eq!(rejected, 0, "the AIs sent orders the sim rejected ({result})");
    }
}
