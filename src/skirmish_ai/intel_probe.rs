//! Phase 206: `farust ai-tune intel` — what an AI army knows of its enemy and how fast it
//! answers what it sees.
//!
//! Plays AI games exactly as `ai-tune air` does (two armies, every faction meets every
//! faction over the seeds) and observes from outside the sim, per army:
//! - scouts built (land / air; a unit whose blueprint has the `SCOUT` category, or an
//!   unarmed aircraft of the air probe's scout class, but not a type that is also the
//!   faction's land line unit: the Seraphim Selen) and scouts standing;
//! - scouting sorties: a scout crossing into the enemy's half of the map (once per trip);
//! - the share of the map ever seen and seen within the last two minutes (16 m cells whose
//!   centre lay inside the vision of one of the army's units);
//! - the share of the enemy's standing structures (walls excluded) the army has ever had in
//!   sight, and the age of its knowledge of the enemy base (seconds since the enemy start's
//!   cell was last in sight);
//! - its own intel structures (radar, omni, sonar) and the share of its own structures
//!   inside the radar / omni range of one of its intel structures;
//! - a timeline per threat class: when the enemy first FINISHED one (aircraft, navy, T2,
//!   artillery structure, tactical missile launcher, experimental, strategic missile
//!   launcher), when this army first had one in sight, and when its first counter stood
//!   (anti-air / torpedo defence / shield / TMD / anti-nuke; none for T2 and experimentals).
//!
//! Read-only: the games play as `ai-tune eval` plays them, nothing here is hashed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::intel::scout_kind;
use crate::ai_tune::Contestant;
use crate::flowfield::NavDomain;
use crate::jobs;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    ArmySetup, Catalog, GameOptions, IntelVisibility, MapContext, Role, Skirmish, Unit, UnitId, UnitType,
};

/// Sample times in minutes.
pub const INTEL_SAMPLE_MIN: [u64; 4] = [5, 10, 20, 30];

/// Map-knowledge cell edge (world metres).
const CELL_M: i64 = 16;
/// "Fresh" map knowledge: seen within this many ticks.
const FRESH: u64 = 120 * TICK_HZ;

/// Threat classes of the timeline, in output order.
pub const THREATS: [&str; 7] = ["air", "navy", "t2", "arty", "tml", "exp", "nuke"];

fn has_cat(t: &UnitType, c: &str) -> bool {
    t.ext.categories.iter().any(|x| x == c)
}

/// Threat classes a (finished) unit type belongs to, as a bit set over [`THREATS`].
pub fn threat_bits(t: &UnitType) -> u8 {
    let mut b = 0u8;
    let combat_air = t.domain == NavDomain::Air
        && matches!(t.role, Role::Mobile | Role::Experimental)
        && !t.weapons.is_empty()
        && t.ext.transport.is_none();
    if combat_air {
        b |= 1;
    }
    if t.domain == NavDomain::Naval && matches!(t.role, Role::Mobile | Role::Experimental) {
        b |= 2;
    }
    if t.tier >= 2 {
        b |= 4;
    }
    if t.role.is_structure() && t.speed_per_tick == 0 && has_cat(t, "ARTILLERY") && t.tier >= 2 {
        b |= 8;
    }
    if t.role == Role::MissileSilo && t.tier < 3 {
        b |= 16;
    }
    if t.role == Role::Experimental || t.tier >= 4 {
        b |= 32;
    }
    if t.role == Role::MissileSilo && t.tier >= 3 {
        b |= 64;
    }
    b
}

/// Counter classes a (finished) own unit type provides, as a bit set over [`THREATS`].
pub fn counter_bits(t: &UnitType) -> u8 {
    let mut b = 0u8;
    let aa_only = t.weapons.iter().any(|w| w.anti_air) && !t.weapons.iter().any(|w| w.anti_surface);
    if t.role == Role::AntiAir || (t.role == Role::Mobile && aa_only) {
        b |= 1;
    }
    if (t.role.is_structure() && has_cat(t, "ANTINAVY")) || (t.role == Role::Mobile && super::navy::has_torpedo(t)) {
        b |= 2;
    }
    if t.role == Role::Shield || (t.role.is_structure() && t.speed_per_tick == 0 && has_cat(t, "ARTILLERY")) {
        b |= 8;
    }
    if t.role.is_structure() && t.ext.intercept_tactical && !t.ext.intercept_strategic {
        b |= 16;
    }
    if t.role.is_structure() && t.ext.intercept_strategic {
        b |= 64;
    }
    b
}

/// One threat class of one army's timeline (ticks).
#[derive(Debug, Clone, Copy, Default)]
struct Timeline {
    /// The enemy finished its first one.
    built: Option<u64>,
    /// This army first had one in sight.
    seen: Option<u64>,
    /// This army's first counter stood.
    counter: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct Log {
    scouts_built: [u32; 2],
    sorties: u32,
    rows: Vec<Sample>,
    threats: [Timeline; 7],
    /// Enemy structures ever in sight.
    seen_structs: BTreeSet<UnitId>,
    /// Last tick each map cell was in sight (0 = never).
    cell_seen: Vec<u64>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Sample {
    minute: u64,
    scouts_built: [u32; 2],
    scouts_alive: [u32; 2],
    sorties: u32,
    map_ever_pct: i64,
    map_fresh_pct: i64,
    enemy_structs: u32,
    enemy_structs_seen: u32,
    base_age_s: i64,
    radars: u32,
    omnis: u32,
    sonars: u32,
    radar_cover_pct: i64,
    own_structs: u32,
    mass_s: i64,
    dead: bool,
}

struct Observer {
    cols: i64,
    rows: i64,
    counted: BTreeSet<UnitId>,
    /// Scouts out on a sortie (in the enemy half).
    out: BTreeSet<UnitId>,
}

/// A scout of `army`'s: [`scout_kind`], except a type that is also its faction's land line
/// unit (the Seraphim Selen): those are counted with the army, not as scouts.
fn probe_scout(w: &Skirmish, army: u8, t: &UnitType) -> Option<bool> {
    scout_kind(t).filter(|_| !w.faction(army).is_some_and(|f| f.land_units.contains(&t.id)))
}

fn d2(a: (i64, i64), b: (i64, i64)) -> i128 {
    let (dx, dy) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
    dx * dx + dy * dy
}

fn upos(u: &Unit) -> (i64, i64) {
    (u.pos.x, u.pos.y)
}

impl Observer {
    fn new(w: &Skirmish) -> Self {
        let (sx, sy) = w.size();
        let c = CELL_M * SCALE;
        Self {
            cols: ((sx + c - 1) / c).max(1),
            rows: ((sy + c - 1) / c).max(1),
            counted: BTreeSet::new(),
            out: BTreeSet::new(),
        }
    }

    fn cell(&self, p: (i64, i64)) -> usize {
        let c = CELL_M * SCALE;
        let (x, y) = ((p.0 / c).clamp(0, self.cols - 1), (p.1 / c).clamp(0, self.rows - 1));
        (y * self.cols + x) as usize
    }

    fn step(&mut self, w: &Skirmish, logs: &mut [Log], starts: &[(i64, i64)], tick: u64) {
        let cat = w.catalog();
        let n = logs.len();
        // Births: scouts built, threat classes finished, counters standing.
        for u in w.units().filter(|u| u.alive && (u.army as usize) < n) {
            if !self.counted.insert(u.id) {
                continue;
            }
            let Some(t) = cat.get(&u.type_id) else { continue };
            let log = &mut logs[u.army as usize];
            if let Some(air) = probe_scout(w, u.army, t) {
                log.scouts_built[usize::from(air)] += 1;
            }
            let cb = counter_bits(t);
            for (k, tl) in log.threats.iter_mut().enumerate() {
                if cb & (1 << k) != 0 {
                    tl.counter.get_or_insert(tick);
                }
            }
            let tb = threat_bits(t);
            if tb != 0 {
                for (a, l) in logs.iter_mut().enumerate() {
                    if a as u8 == u.army || w.are_allies(a as u8, u.army) {
                        continue;
                    }
                    for (k, tl) in l.threats.iter_mut().enumerate() {
                        if tb & (1 << k) != 0 {
                            tl.built.get_or_insert(tick);
                        }
                    }
                }
            }
        }
        // Sorties: a scout crossing into the enemy's half (nearest enemy start).
        for u in w.units().filter(|u| u.alive && (u.army as usize) < n && u.carried_by.is_none()) {
            if !cat.get(&u.type_id).is_some_and(|t| probe_scout(w, u.army, t).is_some()) {
                continue;
            }
            let a = u.army as usize;
            let home = starts[a];
            let p = upos(u);
            let enemy = (0..n).filter(|b| *b != a && !w.are_allies(a as u8, *b as u8)).map(|b| starts[b]);
            let deep = enemy.into_iter().any(|e| d2(p, e) < d2(p, home));
            if deep && self.out.insert(u.id) {
                logs[a].sorties += 1;
            } else if !deep {
                self.out.remove(&u.id);
            }
        }
        if !tick.is_multiple_of(TICK_HZ) {
            return;
        }
        let c = CELL_M * SCALE;
        let cells = (self.cols * self.rows) as usize;
        for (a, log) in logs.iter_mut().enumerate() {
            if log.cell_seen.len() != cells {
                log.cell_seen = vec![0; cells];
            }
            let a = a as u8;
            for u in w.units().filter(|u| u.alive && w.are_allies(a, u.army) && u.carried_by.is_none()) {
                let r = u.vision_radius;
                if r <= 0 {
                    continue;
                }
                let p = upos(u);
                let (x0, y0) = (((p.0 - r) / c).max(0), ((p.1 - r) / c).max(0));
                let (x1, y1) = (((p.0 + r) / c).min(self.cols - 1), ((p.1 + r) / c).min(self.rows - 1));
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        let centre = (x * c + c / 2, y * c + c / 2);
                        if d2(centre, p) <= (r as i128) * (r as i128) {
                            log.cell_seen[(y * self.cols + x) as usize] = tick;
                        }
                    }
                }
            }
            // Enemy units in sight: structures remembered, threat classes seen.
            for e in w.units().filter(|e| e.alive && !w.are_allies(a, e.army)) {
                let Some(t) = cat.get(&e.type_id) else { continue };
                let tb = threat_bits(t);
                let structure = e.role.is_structure() && e.role != Role::Wall;
                if tb == 0 && (!structure || log.seen_structs.contains(&e.id)) {
                    continue;
                }
                if w.intel_visibility(a, e) != IntelVisibility::Visible {
                    continue;
                }
                if structure {
                    log.seen_structs.insert(e.id);
                }
                for (k, tl) in log.threats.iter_mut().enumerate() {
                    if tb & (1 << k) != 0 {
                        tl.seen.get_or_insert(tick);
                    }
                }
            }
        }
    }

    fn sample(&self, w: &Skirmish, a: u8, log: &Log, starts: &[(i64, i64)], tick: u64) -> Sample {
        let cat = w.catalog();
        let mut s = Sample {
            minute: tick / (60 * TICK_HZ),
            scouts_built: log.scouts_built,
            sorties: log.sorties,
            ..Sample::default()
        };
        let cells = log.cell_seen.len().max(1) as i64;
        s.map_ever_pct = log.cell_seen.iter().filter(|t| **t > 0).count() as i64 * 100 / cells;
        s.map_fresh_pct =
            log.cell_seen.iter().filter(|t| **t > 0 && tick.saturating_sub(**t) <= FRESH).count() as i64 * 100 / cells;
        let mut intel: Vec<((i64, i64), i64)> = Vec::new();
        let mut own: Vec<(i64, i64)> = Vec::new();
        for u in w.units().filter(|u| u.alive) {
            let t = cat.get(&u.type_id);
            if u.army == a {
                if let Some(air) = t.and_then(|t| probe_scout(w, a, t)) {
                    s.scouts_alive[usize::from(air)] += 1;
                }
                if u.role.is_structure() && u.role != Role::Wall {
                    own.push(upos(u));
                    let sonar = t.is_some_and(|t| has_cat(t, "SONAR"));
                    if u.omni_radius > 0 {
                        s.omnis += 1;
                    } else if sonar {
                        s.sonars += 1;
                    } else if u.role == Role::Radar && u.radar_radius > 0 {
                        s.radars += 1;
                    }
                    if !sonar && (u.radar_radius > 0 || u.omni_radius > 0) && u.role == Role::Radar {
                        intel.push((upos(u), u.radar_radius.max(u.omni_radius)));
                    }
                }
            } else if !w.are_allies(a, u.army) && u.role.is_structure() && u.role != Role::Wall {
                s.enemy_structs += 1;
                if log.seen_structs.contains(&u.id) {
                    s.enemy_structs_seen += 1;
                }
            }
        }
        s.own_structs = own.len() as u32;
        let covered =
            own.iter().filter(|p| intel.iter().any(|(q, r)| d2(**p, *q) <= (*r as i128) * (*r as i128))).count();
        s.radar_cover_pct = covered as i64 * 100 / own.len().max(1) as i64;
        let enemy_starts: Vec<(i64, i64)> =
            (0..starts.len()).filter(|b| *b != a as usize && !w.are_allies(a, *b as u8)).map(|b| starts[b]).collect();
        s.base_age_s = enemy_starts
            .iter()
            .map(|p| {
                let seen = log.cell_seen.get(self.cell(*p)).copied().unwrap_or(0);
                (tick - seen.min(tick)) as i64 / TICK_HZ as i64
            })
            .max()
            .unwrap_or(0);
        let ar = w.army(a);
        s.mass_s = ar.map(|x| x.income_mass * TICK_HZ as i64 / 1000).unwrap_or(0);
        s.dead = ar.is_none_or(|x| x.defeated);
        s
    }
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
    let mut obs = Observer::new(&w);
    let samples: Vec<u64> = INTEL_SAMPLE_MIN.iter().map(|m| m * 60 * TICK_HZ).filter(|t| *t <= max_ticks).collect();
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
            for a in 0..n {
                let s = obs.sample(&w, a as u8, &logs[a], &starts, tick);
                logs[a].rows.push(s);
            }
        }
    }
    for &t in samples.iter().filter(|t| **t > last) {
        for a in 0..n {
            let mut s = obs.sample(&w, a as u8, &logs[a], &starts, last.max(1));
            s.minute = t / (60 * TICK_HZ);
            s.dead = s.dead
                || w.result().is_some_and(|r| !matches!(r, crate::skirmish::GameResult::Victory(v) if v == a as u8));
            logs[a].rows.push(s);
        }
    }
    let result = match w.result() {
        Some(crate::skirmish::GameResult::Victory(a)) => format!("army {a}"),
        Some(crate::skirmish::GameResult::Draw) => "draw".into(),
        None => "time".into(),
    };
    Ok((logs, format!("{result} at {}", w.tick()), w.commands_rejected()))
}

fn secs(a: Option<u64>, b: Option<u64>) -> String {
    match (a, b) {
        (Some(a), Some(b)) => format!("{}", (b as i64 - a as i64).max(0) / TICK_HZ as i64),
        _ => "-".into(),
    }
}

/// `farust ai-tune intel [GAME_DIR] --maps M1,M2 --seeds 1-2 --factions a,b,..|all
/// [--ai CONTESTANT] [--vs CONTESTANT] [--max-ticks N] [--threads K] [--rows]`.
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps = "SCMP_004,SCMP_013,SCMP_016,SCMP_023".to_string();
    let mut seeds = "1".to_string();
    let mut factions = "uef,cybran,aeon,seraphim".to_string();
    let mut ai = "fortress".to_string();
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
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for ai-tune intel")),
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
    if rows {
        println!(
            "row\tmap\tseed\tarmy\tai\tfaction\tmin\tm_s\tdead\tscouts_land\tscouts_air\talive_land\talive_air\tsorties\tmap_ever\tmap_fresh\tenemy_structs_seen/standing\tbase_age_s\tradar/omni/sonar\tradar_cover"
        );
    }
    // Pooled sums per (ai, faction, minute).
    const COLS: usize = 13;
    let mut pool: BTreeMap<(String, String, u64), (u32, [f64; COLS])> = BTreeMap::new();
    // Threat delays per (ai, class): seen-after-built, counter-after-built, counter-after-seen, and counts.
    type Delays = (u32, u32, Vec<i64>, Vec<i64>, Vec<i64>);
    let mut tpool: BTreeMap<(String, usize), Delays> = BTreeMap::new();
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
                        "row\t{map}\t{s}\t{a}\t{name}\t{key}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}/{}\t{}\t{}/{}/{}\t{}",
                        r.minute,
                        r.mass_s,
                        u8::from(r.dead),
                        r.scouts_built[0],
                        r.scouts_built[1],
                        r.scouts_alive[0],
                        r.scouts_alive[1],
                        r.sorties,
                        r.map_ever_pct,
                        r.map_fresh_pct,
                        r.enemy_structs_seen,
                        r.enemy_structs,
                        r.base_age_s,
                        r.radars,
                        r.omnis,
                        r.sonars,
                        r.radar_cover_pct
                    );
                }
                let structs_pct = if r.enemy_structs > 0 {
                    f64::from(r.enemy_structs_seen) * 100.0 / f64::from(r.enemy_structs)
                } else {
                    0.0
                };
                let v = [
                    f64::from(r.scouts_built[0]),
                    f64::from(r.scouts_built[1]),
                    f64::from(r.scouts_alive[0] + r.scouts_alive[1]),
                    f64::from(r.sorties),
                    r.map_ever_pct as f64,
                    r.map_fresh_pct as f64,
                    structs_pct,
                    r.base_age_s as f64,
                    f64::from(r.radars),
                    f64::from(r.omnis),
                    f64::from(r.sonars),
                    r.radar_cover_pct as f64,
                    f64::from(u8::from(r.dead)),
                ];
                for k in [key.clone(), "*".to_string()] {
                    let e = pool.entry((name.clone(), k, r.minute)).or_insert((0, [0.0; COLS]));
                    e.0 += 1;
                    for (x, y) in e.1.iter_mut().zip(v) {
                        *x += y;
                    }
                }
            }
            let mut line = format!("threat\t{map}\t{s}\t{a}\t{name}\t{key}");
            for (k, tl) in log.threats.iter().enumerate() {
                line.push_str(&format!(
                    "\t{} built {} seen +{} counter +{}",
                    THREATS[k],
                    tl.built.map_or("-".into(), |t| format!("{:.1}", t as f64 / (60 * TICK_HZ) as f64)),
                    secs(tl.built, tl.seen),
                    secs(tl.built, tl.counter)
                ));
                if let Some(b) = tl.built {
                    let e = tpool.entry((name.clone(), k)).or_default();
                    e.0 += 1;
                    if let Some(sn) = tl.seen {
                        e.1 += 1;
                        e.2.push((sn as i64 - b as i64).max(0) / TICK_HZ as i64);
                        if let Some(c) = tl.counter {
                            e.4.push((c as i64 - sn as i64).max(0) / TICK_HZ as i64);
                        }
                    }
                    if let Some(c) = tl.counter {
                        e.3.push((c as i64 - b as i64).max(0) / TICK_HZ as i64);
                    }
                }
            }
            println!("{line}");
        }
    }
    println!(
        "sum\tai\tfaction\tmin\tarmies\tscouts_land\tscouts_air\tscouts_alive\tsorties\tmap_ever%\tmap_fresh%\tenemy_structs_seen%\tbase_age_s\tradars\tomnis\tsonars\tradar_cover%\tdead%"
    );
    for ((name, key, minute), (n, v)) in &pool {
        let n = f64::from(*n).max(1.0);
        let cols: Vec<String> = v
            .iter()
            .enumerate()
            .map(|(k, x)| {
                if matches!(k, 4..=7 | 11 | 12) {
                    format!("{:.0}", x / n * if k == 12 { 100.0 } else { 1.0 })
                } else {
                    format!("{:.1}", x / n)
                }
            })
            .collect();
        println!("sum\t{name}\t{key}\t{minute}\t{n}\t{}", cols.join("\t"));
    }
    println!(
        "tsum\tai\tthreat\tenemy_built\tseen\tmedian_s_to_seen\tcountered\tmedian_s_to_counter\tmedian_s_seen_to_counter"
    );
    let median = |v: &[i64]| -> String {
        if v.is_empty() {
            return "-".into();
        }
        let mut s = v.to_vec();
        s.sort();
        s[s.len() / 2].to_string()
    };
    for ((name, k), (built, seen, to_seen, to_counter, seen_to_counter)) in &tpool {
        println!(
            "tsum\t{name}\t{}\t{built}\t{seen}\t{}\t{}\t{}\t{}",
            THREATS[*k],
            median(to_seen),
            to_counter.len(),
            median(to_counter),
            median(seen_to_counter)
        );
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

    /// FA's land scouts (with or without a gun) and air scouts are scouts; a light assault
    /// bot — the trunk AI's "scout" — is not.
    #[test]
    fn fa_scouts_are_scouts() {
        let Some((cat, _)) = fa() else {
            return crate::test_support::skip::skip_no_fa();
        };
        for id in ["UEL0101", "URL0101", "UAL0101", "XSL0101"] {
            assert_eq!(scout_kind(cat.get(id).expect(id)), Some(false), "{id}: land scout");
        }
        for id in ["UEA0101", "URA0101"] {
            assert_eq!(scout_kind(cat.get(id).expect(id)), Some(true), "{id}: air scout");
        }
        for id in ["UEL0106", "UEL0201", "UEA0102"] {
            assert_eq!(scout_kind(cat.get(id).expect(id)), None, "{id}: not a scout");
        }
    }

    /// The FA shield chains the Fortress upgrades along exist (Cybran's five "T2" steps,
    /// UEF T2 to T3), and the Seraphim land scout is also its line unit (so Seraphim keeps
    /// the rules-42 land scouting).
    #[test]
    fn fa_shield_chains_and_the_seraphim_scout() {
        let Some((cat, _)) = fa() else {
            return crate::test_support::skip::skip_no_fa();
        };
        let mut id = "URB4202".to_string();
        let mut chain = vec![id.clone()];
        while let Some(next) = cat.get(&id).and_then(|t| t.upgrades_to.clone()) {
            chain.push(next.clone());
            id = next;
        }
        assert_eq!(chain, ["URB4202", "URB4204", "URB4205", "URB4206", "URB4207"]);
        assert_eq!(cat.get("UEB4202").and_then(|t| t.upgrades_to.clone()).as_deref(), Some("UEB4301"));
        let sera = cat.faction_index("seraphim").unwrap();
        assert!(cat.factions[sera].land_units.iter().any(|u| u == "XSL0101"));
    }

    /// Phase 206 on a land map (FA install, SCMP_016, UEF against Cybran, 15 minutes): the
    /// Fortress keeps land and air scouts out, knows more of the map at 5 minutes than the
    /// rules-42 Fortress, and sends no order the sim rejects; `pre206:fortress` builds no land
    /// scout.
    #[test]
    fn fortress_scouts_and_knows_more_than_before() {
        let Some((cat, gd)) = fa() else {
            return crate::test_support::skip::skip_no_fa();
        };
        let map = MapContext::load(&gd, "SCMP_016").expect("SCMP_016");
        let f = [cat.faction_index("uef").unwrap(), cat.faction_index("cybran").unwrap()];
        let who = |s: &str| crate::ai_matrix::level_contestant(s).or_else(|_| Contestant::parse(s)).unwrap();
        let ticks = 15 * 60 * TICK_HZ;
        let (new, _, rejected) =
            play(&cat, &map, &f, 1, &[who("fortress"), who("fortress")], ticks, GameOptions::default()).unwrap();
        assert_eq!(rejected, 0, "the Fortress sent orders the sim rejected");
        let (old, ..) =
            play(&cat, &map, &f, 1, &[who("pre206:fortress"), who("pre206:fortress")], ticks, GameOptions::default())
                .unwrap();
        for a in 0..2 {
            let (n, o) = (&new[a], &old[a]);
            assert!(n.scouts_built[0] >= 2, "army {a}: land scouts {:?}", n.scouts_built);
            assert!(n.scouts_built[1] >= 1, "army {a}: air scouts {:?}", n.scouts_built);
            assert_eq!(o.scouts_built[0], 0, "army {a}: pre206 built a land scout");
            // At 5 minutes, before the armies meet (later the army's own sight dominates: the
            // rules-42 Cybran here sees 88 % at 10 minutes from inside the enemy base).
            let at5 = |l: &Log| l.rows.iter().find(|r| r.minute == 5).map(|r| r.map_ever_pct).unwrap();
            assert!(at5(n) > at5(o), "army {a}: map knowledge {} vs {} before", at5(n), at5(o));
        }
    }
}
