//! Phase 250: `farust ai-tune respond` — what an AI ends up building against fixed opponents.
//!
//! The subject AI (`--ai`, default `hard`) plays against Phase 206b's scripted opponents
//! (`hard` committed to one plan, without the need model) at several strengths:
//! - `aa:0..3`: no anti-air at all, then more and more (static, mobile, interceptors);
//! - `air:1..3`: air factories early and many, fewer land factories;
//! - `land:1..3`: land spam (rush), more land factories by level;
//! - `turtle:0..3`: point defence: none at all, then the turtle style with more by level;
//! - `arty:1..3`, `navy:0..3` (on `--water-maps`; level 0 builds no ships), `tml`.
//!
//! Per opponent and level it prints the subject's army mass built by 10 / 20 / 30 minutes
//! split by arm (land, air, anti-air, static defence, siege, navy; the need model's arms),
//! bombers built, the time from the opponent's first threat to the subject's first answer,
//! the need model's own split at the end (when the subject has one) and the result. With
//! `--rows` one line per game (the seed spread). It ends with the response tests
//! ([`RESPONSES`]: per arm, the opponent that should raise it against one that should not;
//! `--check` fails when one goes the wrong way). Read-only: games play as `ai-tune eval`
//! plays them.

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::needs::{self, AA, AIR, ARM_NAMES, ARMS, ARMY, DEF, LAND, NAVY, SIEGE};
use super::{Script, ScriptedAi};
use crate::ai_tune::Contestant;
use crate::jobs;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmySetup, Catalog, GameOptions, MapContext, Role, UnitId};

/// Sample times in minutes.
pub const SAMPLE_MIN: [u64; 3] = [10, 20, 30];

/// Default opponents.
const DEFAULT_VS: &str = "aa:0,aa:1,aa:2,aa:3,air:1,air:2,air:3,land:1,land:2,land:3,turtle:0,turtle:1,turtle:2,turtle:3,arty:1,arty:2,arty:3,navy:0,navy:1,navy:2,navy:3";

/// One game's numbers for the subject.
#[derive(Debug, Clone, Default)]
pub struct Game {
    /// Army mass built by arm at each sample (cumulative).
    pub built: [[i64; ARMS]; 3],
    pub bombers: [u32; 3],
    /// Seconds from the opponent's first threat to the subject's first answer (`None`: no
    /// threat, or no answer).
    pub answer_s: Option<i64>,
    /// The need model's split at the end (permille of income), if the subject has one.
    pub share: Option<[i64; ARMS]>,
    pub won: Option<bool>,
    /// Phase 251: hit points the subject's aircraft dealt to surface / air targets by each
    /// sample.
    pub air_dmg: [(i64, i64); 3],
    /// Phase 251: per aircraft class (`air_probe::CLASSES`) at the end: built, lost, mass
    /// built, enemy mass killed.
    pub class_built: [u32; 7],
    pub class_lost: [u32; 7],
    pub class_mass: [i64; 7],
    pub class_killed: [i64; 7],
    /// Phase 251: whether the subject's need model found the enemy reachable by land.
    pub land_reach: Option<bool>,
    /// Phase 251: the game's last tick, and the need model's ledger (mass spent and killed
    /// per arm) at the end.
    pub end_tick: u64,
    pub ledger: Option<needs::Ledger>,
    /// Phase 258: mass built by each sample in point defence, static anti-air, shield
    /// structures and missile defence ([`DEF_KINDS`]).
    pub def_kinds: [[i64; 4]; 3],
    /// Phase 258: the tick the subject lost (`None`: it did not), and how far (m) from its
    /// start its commander was last seen alive.
    pub lost_tick: Option<u64>,
    pub acu_dist: Option<i64>,
    /// Phase 258: mass of extractors and engineers the subject lost by the end.
    pub raid_lost: (i64, i64),
    /// Phase 258: per point defence the subject built, the distance (m) to the nearest place
    /// an enemy ground unit hit one of the subject's structures (not its defences, which draw
    /// fire by standing there) or engineers from (`None`: no such hit).
    pub pd_dist: Vec<Option<i64>>,
    /// Phase 258: the subject's need model's defence share at its first think after minute
    /// 5, 10 and 20 (permille of income).
    pub def_share: [Option<i64>; 3],
    /// Phase 252 (`prong` opponents): mass of the subject's structures each prong destroyed
    /// by minute 15 (0 the main road at the base, 1 the flank), and the mass of each prong's
    /// units the subject killed by then.
    pub prong_lost: [i64; 2],
    pub prong_killed: [i64; 2],
}

/// Phase 258: the kinds of static defence the defence table splits.
pub const DEF_KINDS: [&str; 4] = ["pd", "static_aa", "shield", "tmd"];

/// Phase 258: the defence kind of a structure (index into [`DEF_KINDS`]).
fn def_kind(role: Role) -> Option<usize> {
    match role {
        Role::PointDefense => Some(0),
        Role::AntiAir => Some(1),
        Role::Shield => Some(2),
        Role::MissileDefense => Some(3),
        _ => None,
    }
}

/// The arm the opponent's plan threatens with, and the subject's arm that answers it.
fn threat_answer(sc: Script, level: u8) -> Option<(usize, usize)> {
    match sc {
        Script::Air => Some((AIR, AA)),
        Script::Aa if level > 0 => Some((AA, AIR)),
        Script::Turtle if level > 0 => Some((DEF, SIEGE)),
        Script::Land | Script::Rush | Script::Prong => Some((LAND, DEF)),
        Script::Navy if level > 0 => Some((NAVY, NAVY)),
        Script::Arty => Some((SIEGE, LAND)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn play(
    catalog: &Catalog,
    map: &MapContext,
    factions: [usize; 2],
    seed: u64,
    subject: &Contestant,
    opp: (Script, u8),
    max_ticks: u64,
    options: GameOptions,
) -> Result<Game, String> {
    // The subject plays army 0 on odd seeds and army 1 on even ones (both starts).
    let me = (seed % 2) as usize;
    let setups: Vec<ArmySetup> = (0..2)
        .map(|i| {
            let (name, start) = map.starts[i].clone();
            ArmySetup { name, faction: factions[i], start, team: i as u8 }
        })
        .collect();
    let mut w = crate::game_mode::build_world(catalog.clone(), map, setups, seed, options, None)?;
    let mut ais: Vec<ScriptedAi> = (0..2)
        .map(|i| if i == me { subject.ai(i as u8) } else { ScriptedAi::with_script_level(i as u8, opp.0, opp.1) })
        .collect();
    let mut g = Game::default();
    let mut obs = super::air_probe::Observer::new();
    let mut logs = vec![super::air_probe::Log::default(); 2];
    let starts: Vec<(i64, i64)> = (0..2).map(|i| map.starts[i].1).collect();
    let mut seen: BTreeMap<UnitId, String> = BTreeMap::new();
    let mut built = [0i64; ARMS];
    let mut bombers = 0u32;
    let mut first_mine = [0u64; ARMS];
    let mut first_opp = [0u64; ARMS];
    let mut k = 0;
    let samples: Vec<u64> = SAMPLE_MIN.iter().map(|m| m * 60 * TICK_HZ).collect();
    // Phase 258: defence by kind, raids, and where the enemy arrived against where the
    // point defence stands.
    let mut kinds = [0i64; 4];
    let mut watched: BTreeMap<UnitId, (Role, i64)> = BTreeMap::new();
    let mut raid_lost = (0i64, 0i64);
    let mut hps: BTreeMap<UnitId, i64> = BTreeMap::new();
    let mut acu_at = starts[me];
    let mut arrivals: Vec<(i64, i64)> = Vec::new();
    let mut pds: Vec<(i64, i64)> = Vec::new();
    let share_at: [u64; 3] = [5, 10, 20].map(|m| m * 60 * TICK_HZ);
    // Phase 252: the prong of every opponent unit seen in a wave, the subject's structures
    // (mass, last hitter) and the prong units alive (prong, mass).
    let prong = opp.0 == Script::Prong;
    let cut = 15 * 60 * TICK_HZ;
    let mut prong_seen: BTreeMap<UnitId, u8> = BTreeMap::new();
    let mut structs: BTreeMap<UnitId, (i64, Option<UnitId>)> = BTreeMap::new();
    let mut prong_alive: BTreeMap<UnitId, (u8, i64)> = BTreeMap::new();
    let mut ks = 0;
    while w.tick() < max_ticks && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        let tick = w.tick();
        obs.step(&w, &mut logs, &starts, tick);
        if tick % 5 == 0 {
            let cat = w.catalog();
            for u in w.units() {
                if seen.get(&u.id).is_some_and(|t| *t == u.type_id) || u.role == Role::Commander {
                    continue;
                }
                let old = seen.insert(u.id, u.type_id.clone());
                let Some(t) = cat.get(&u.type_id) else { continue };
                let Some(arm) = needs::arm_of(t) else { continue };
                let army = !matches!(u.role, Role::Factory | Role::AirFactory | Role::NavalFactory | Role::Engineer)
                    && (!t.weapons.is_empty() || t.shield_max_hp > 0);
                if !army {
                    continue;
                }
                let before = old.and_then(|o| cat.get(&o).map(|o| o.cost_mass)).unwrap_or(0);
                if u.army as usize == me && u.role.is_structure() {
                    if let Some(d) = def_kind(u.role) {
                        kinds[d] += (t.cost_mass - before).max(0) / SCALE;
                    }
                    if u.role == Role::PointDefense && before == 0 {
                        pds.push((u.pos.x, u.pos.y));
                    }
                }
                if u.army as usize == me {
                    built[arm] += (t.cost_mass - before).max(0) / SCALE;
                    if first_mine[arm] == 0 {
                        first_mine[arm] = tick;
                    }
                    if t.motion.bomber && u.domain == crate::flowfield::NavDomain::Air {
                        bombers += 1;
                    }
                } else if first_opp[arm] == 0 {
                    // The opponent's point defence is the turtle's threat (not its anti-air).
                    if arm != DEF || u.role == Role::PointDefense {
                        first_opp[arm] = tick;
                    }
                }
            }
        }
        if tick % 10 == 0 {
            let cat = w.catalog();
            let mut now: BTreeMap<UnitId, (Role, i64)> = BTreeMap::new();
            for u in w.units().filter(|u| u.army as usize == me && u.alive) {
                if matches!(u.role, Role::Extractor | Role::Engineer) {
                    let m = cat.get(&u.type_id).map_or(0, |t| t.cost_mass / SCALE);
                    now.insert(u.id, (u.role, m));
                }
            }
            for (id, (role, m)) in &watched {
                if !now.contains_key(id) {
                    if *role == Role::Extractor {
                        raid_lost.0 += m;
                    } else {
                        raid_lost.1 += m;
                    }
                }
            }
            watched = now;
            if prong && tick <= cut {
                let mut alive: BTreeMap<UnitId, (u8, i64)> = BTreeMap::new();
                for u in w.units().filter(|u| u.army as usize != me && u.alive) {
                    if let Some(k) = ais[1 - me].prong_of(u.id) {
                        prong_seen.insert(u.id, k);
                        alive.insert(u.id, (k, cat.get(&u.type_id).map_or(0, |t| t.cost_mass / SCALE)));
                    }
                }
                for (id, (k, m)) in &prong_alive {
                    if !alive.contains_key(id) {
                        g.prong_killed[*k as usize] += m;
                    }
                }
                prong_alive = alive;
                let mut now: BTreeMap<UnitId, (i64, Option<UnitId>)> = BTreeMap::new();
                for u in w.units().filter(|u| u.army as usize == me && u.alive && u.role.is_structure()) {
                    let m = cat.get(&u.type_id).map_or(0, |t| t.cost_mass / SCALE);
                    now.insert(u.id, (m, u.last_hit_by_unit()));
                }
                for (id, (m, by)) in &structs {
                    if !now.contains_key(id)
                        && let Some(k) = by.and_then(|b| prong_seen.get(&b))
                    {
                        g.prong_lost[*k as usize] += m;
                    }
                }
                structs = now;
            }
            if let Some(c) = w.units().find(|u| u.army as usize == me && u.alive && u.role == Role::Commander) {
                acu_at = (c.pos.x, c.pos.y);
            }
            // An arrival: an own structure or engineer lost hit points to an enemy ground
            // unit; the place is the attacker's (the target's when the attacker is gone).
            for u in w.units().filter(|u| u.army as usize == me && u.alive) {
                if !(u.role.is_structure() || u.role == Role::Engineer) || def_kind(u.role).is_some() {
                    continue;
                }
                let before = hps.insert(u.id, u.hp);
                if before.is_none_or(|h| u.hp >= h) {
                    continue;
                }
                let by = u.last_hit_by_unit().and_then(|h| w.unit(h));
                if by.is_some_and(|b| b.army as usize == me || b.domain == crate::flowfield::NavDomain::Air) {
                    continue;
                }
                let p = by.map_or((u.pos.x, u.pos.y), |b| (b.pos.x, b.pos.y));
                if arrivals.iter().all(|a: &(i64, i64)| {
                    let (dx, dy) = ((a.0 - p.0) as i128, (a.1 - p.1) as i128);
                    dx * dx + dy * dy > (5 * SCALE as i128) * (5 * SCALE as i128)
                }) {
                    arrivals.push(p);
                }
            }
        }
        while ks < share_at.len() && tick >= share_at[ks] {
            g.def_share[ks] = ais[me].need_report().map(|r| r.share[DEF]);
            ks += 1;
        }
        while k < samples.len() && tick >= samples[k] {
            g.def_kinds[k] = kinds;
            g.built[k] = built;
            g.bombers[k] = bombers;
            g.air_dmg[k] = logs[me].dealt();
            k += 1;
        }
    }
    g.raid_lost = raid_lost;
    g.pd_dist = pds
        .iter()
        .map(|p| {
            arrivals
                .iter()
                .map(|a| {
                    let (dx, dy) = ((p.0 - a.0) as f64, (p.1 - a.1) as f64);
                    ((dx * dx + dy * dy).sqrt() / SCALE as f64) as i64
                })
                .min()
        })
        .collect();
    for s in k..samples.len() {
        g.def_kinds[s] = kinds;
        g.built[s] = built;
        g.bombers[s] = bombers;
        g.air_dmg[s] = logs[me].dealt();
    }
    g.class_built = logs[me].built;
    g.class_lost = logs[me].class_lost;
    g.class_mass = logs[me].class_mass;
    g.class_killed = logs[me].class_killed;
    if let Some((threat, answer)) = threat_answer(opp.0, opp.1) {
        let t = first_opp[threat];
        if t > 0 {
            // An answer that stood before the threat counts as immediate.
            let a = first_mine[answer];
            if a > 0 {
                g.answer_s = Some((a as i64 - t as i64).max(0) / TICK_HZ as i64);
            }
        }
    }
    g.share = ais[me].need_report().map(|r| r.share);
    g.land_reach = ais[me].need_report().map(|r| r.land_reach);
    g.ledger = ais[me].need_report().map(|r| r.ledger);
    g.end_tick = w.tick();
    g.won = match w.result() {
        Some(crate::skirmish::GameResult::Victory(a)) => Some(a as usize == me),
        _ => None,
    };
    if g.won == Some(false) {
        g.lost_tick = Some(w.tick());
        let (dx, dy) = ((acu_at.0 - starts[me].0) as f64, (acu_at.1 - starts[me].1) as f64);
        g.acu_dist = Some(((dx * dx + dy * dy).sqrt() / SCALE as f64) as i64);
    }
    Ok(g)
}

fn parse_opp(s: &str) -> Result<(Script, u8), String> {
    let (k, l) = s.split_once(':').unwrap_or((s, "2"));
    let sc = Script::parse(k)?;
    let l: u8 = l.parse().map_err(|_| format!("'{s}': level 0-3"))?;
    if l > 3 {
        return Err(format!("'{s}': level 0-3"));
    }
    Ok((sc, l))
}

fn pct(part: i64, total: i64) -> f64 {
    if total <= 0 { 0.0 } else { part as f64 * 100.0 / total as f64 }
}

/// `farust ai-tune respond [GAME_DIR] [--ai X] [--vs aa:0,air:2,...] [--maps ...]
/// [--water-maps ...] [--seeds 1-4] [--factions uef,cybran,aeon,seraphim] [--max-ticks N]
/// [--threads N] [--rows] [--by-seed] [--check]` (`--check`: fail when a response test of
/// [`RESPONSES`] goes the wrong way).
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps = "SCMP_016,SCMP_004".to_string();
    let mut water = "SCMP_008".to_string();
    let mut seeds = "1-2".to_string();
    let mut factions = "uef,cybran,aeon,seraphim".to_string();
    let mut ai = "hard".to_string();
    let mut vs = DEFAULT_VS.to_string();
    let mut max_ticks = 18_000u64;
    let mut threads = jobs::default_thread_count();
    let mut rows = false;
    let mut by_seed = false;
    let mut check = false;
    let mut i = 3;
    while i < args.len() {
        let a = args[i].as_str();
        let mut val = || -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| format!("{a} needs a value"))
        };
        match a {
            "--maps" => maps = val()?,
            "--water-maps" => water = val()?,
            "--seeds" => seeds = val()?,
            "--factions" => factions = val()?,
            "--ai" => ai = val()?,
            "--vs" => vs = val()?,
            "--max-ticks" => max_ticks = val()?.parse().map_err(|_| "invalid --max-ticks")?,
            "--threads" => threads = val()?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1),
            "--rows" => rows = true,
            "--by-seed" => by_seed = true,
            "--check" => check = true,
            "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for ai-tune respond")),
            p => game_dir = Some(PathBuf::from(p)),
        }
        i += 1;
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let catalog = Catalog::load(&game_dir)?;
    let subject = crate::ai_matrix::level_contestant(&ai).or_else(|_| Contestant::parse(&ai))?;
    let opps: Vec<(Script, u8)> =
        vs.split(',').map(str::trim).filter(|s| !s.is_empty()).map(parse_opp).collect::<Result<_, _>>()?;
    let fac: Vec<usize> = factions
        .split(',')
        .map(|k| catalog.faction_index(k.trim()).ok_or_else(|| format!("unknown faction '{k}'")))
        .collect::<Result<_, _>>()?;
    let seeds = crate::ai_tune::parse_seed_list(&seeds)?;
    let load = |list: &str| -> Result<Vec<MapContext>, String> {
        list.split(',').map(str::trim).filter(|s| !s.is_empty()).map(|id| MapContext::load(&game_dir, id)).collect()
    };
    let land_maps = load(&maps)?;
    let water_maps = load(&water)?;
    // (opponent, map, seed, factions): mirror factions, every faction over the seeds.
    let mut games: Vec<(usize, bool, usize, u64, [usize; 2])> = Vec::new();
    for (o, (sc, _)) in opps.iter().enumerate() {
        let (wet, list) = if *sc == Script::Navy { (true, &water_maps) } else { (false, &land_maps) };
        for m in 0..list.len() {
            for &s in &seeds {
                for &fa in &fac {
                    games.push((o, wet, m, s, [fa, fa]));
                }
            }
        }
    }
    let out = jobs::par_map_ordered(&games, threads, |_, (o, wet, m, s, f)| {
        let map = if *wet { &water_maps[*m] } else { &land_maps[*m] };
        play(&catalog, map, *f, *s, &subject, opps[*o], max_ticks, options)
    });
    println!("# farust ai-tune respond (Phase 250): subject {} against scripted opponents", subject.name);
    println!("# maps {maps} (navy: {water}), seeds {}, factions {factions}, {} ticks", seeds.len(), max_ticks);
    println!(
        "# shares are % of the army mass built by then (arms: {}); bmb = bombers built; answer = s from the \
         opponent's first threat to the subject's first answer (air -> anti-air, aa -> air, turtle -> siege, \
         land -> defence, navy -> navy, arty -> land; median); split = the need model's own split at the end \
         (% of income)",
        ARMY.iter().map(|&a| ARM_NAMES[a]).collect::<Vec<_>>().join(", ")
    );
    // Pooled per opponent (and per seed with `--by-seed`: the seed sets the subject's leaning).
    let mut pooled: BTreeMap<(Option<u64>, usize), Vec<Game>> = BTreeMap::new();
    if rows {
        println!("row\topp\tmap\tseed\tfaction\tmin30: land/air/aa/def/siege/navy %\tbmb30\tanswer_s\tsplit\tresult");
    }
    for (gi, r) in out.into_iter().enumerate() {
        let g = r?;
        let (o, wet, m, s, f) = games[gi];
        if rows {
            let b = &g.built[2];
            let tot: i64 = ARMY.iter().map(|&a| b[a]).sum();
            let map = if wet { &water_maps[m].map_id } else { &land_maps[m].map_id };
            println!(
                "row\t{}:{}\t{map}\t{s}\t{}\t{}\t{}\t{}\t{}\t{}",
                opps[o].0.name(),
                opps[o].1,
                catalog.factions[f[0]].key,
                ARMY.iter().map(|&a| format!("{:.0}", pct(b[a], tot))).collect::<Vec<_>>().join("/"),
                g.bombers[2],
                g.answer_s.map_or("-".into(), |x| x.to_string()),
                g.share.map_or("-".into(), |sh| ARMY
                    .iter()
                    .map(|&a| format!("{}", sh[a] / 10))
                    .collect::<Vec<_>>()
                    .join("/")),
                match g.won {
                    Some(true) => "win",
                    Some(false) => "loss",
                    None => "time",
                }
            );
        }
        pooled.entry((by_seed.then_some(s), o)).or_default().push(g);
    }
    println!(
        "\n{}opponent\tgames\tW-L-T\tmin\tland%\tair%\taa%\tdef%\tsiege%\tnavy%\tarmy_mass\tbmb\tanswer_s\tsplit land/air/aa/def/siege/navy/eco/tech",
        if by_seed { "seed\t" } else { "" }
    );
    // Mean army share (%) per arm at 30 minutes, per opponent (all seeds pooled).
    let mut at30: BTreeMap<(Script, u8), ([f64; ARMS], usize)> = BTreeMap::new();
    for ((_, o), gs) in &pooled {
        let e = at30.entry(opps[*o]).or_insert(([0.0; ARMS], 0));
        for g in gs {
            let t: i64 = ARMY.iter().map(|&a| g.built[2][a]).sum();
            for &a in &ARMY {
                e.0[a] += pct(g.built[2][a], t);
            }
            e.1 += 1;
        }
    }
    for ((seed, o), gs) in &pooled {
        let n = gs.len() as f64;
        let (wn, ls) =
            (gs.iter().filter(|g| g.won == Some(true)).count(), gs.iter().filter(|g| g.won == Some(false)).count());
        let mut ans: Vec<i64> = gs.iter().filter_map(|g| g.answer_s).collect();
        ans.sort_unstable();
        let answer = if ans.is_empty() {
            "-".to_string()
        } else {
            format!("{} ({}/{})", ans[ans.len() / 2], ans.len(), gs.len())
        };
        let shares: Vec<&[i64; ARMS]> = gs.iter().filter_map(|g| g.share.as_ref()).collect();
        let split = if shares.is_empty() {
            "-".to_string()
        } else {
            (0..ARMS)
                .map(|a| format!("{:.0}", shares.iter().map(|s| s[a] as f64).sum::<f64>() / shares.len() as f64 / 10.0))
                .collect::<Vec<_>>()
                .join("/")
        };
        for (k, min) in SAMPLE_MIN.iter().enumerate() {
            let mut sum = [0f64; ARMS];
            let mut tot = 0f64;
            for g in gs {
                let t: i64 = ARMY.iter().map(|&a| g.built[k][a]).sum();
                tot += t as f64;
                for &a in &ARMY {
                    sum[a] += pct(g.built[k][a], t);
                }
            }
            let bmb = gs.iter().map(|g| g.bombers[k] as f64).sum::<f64>() / n;
            println!(
                "{}{}:{}\t{}\t{}-{}-{}\t{min}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{:.0}\t{:.1}\t{}\t{}",
                seed.map_or(String::new(), |s| format!("{s}\t")),
                opps[*o].0.name(),
                opps[*o].1,
                gs.len(),
                wn,
                ls,
                gs.len() - wn - ls,
                sum[LAND] / n,
                sum[AIR] / n,
                sum[AA] / n,
                sum[DEF] / n,
                sum[SIEGE] / n,
                sum[NAVY] / n,
                tot / n,
                bmb,
                if k == 2 { answer.as_str() } else { "" },
                if k == 2 { split.as_str() } else { "" },
            );
        }
    }
    // Phase 251: what the subject's aircraft did, per opponent (all seeds pooled).
    println!(
        "\nair\topponent\tgames\tair_dmg_ground hp 10/20/30\tair_dmg_air hp 10/20/30\tclass: built/lost/mass_built/mass_killed per game (killed per mass)\tland_reach\tend_min\tkilled per mass land/air/aa/def"
    );
    let mut by_opp: BTreeMap<usize, Vec<&Game>> = BTreeMap::new();
    for ((_, o), gs) in &pooled {
        by_opp.entry(*o).or_default().extend(gs.iter());
    }
    for (o, gs) in &by_opp {
        let n = gs.len().max(1) as f64;
        let dmg = |k: usize, air: bool| {
            gs.iter().map(|g| if air { g.air_dmg[k].1 } else { g.air_dmg[k].0 }).sum::<i64>() as f64 / n / 1_000.0
        };
        let class = |c: usize| {
            let b = gs.iter().map(|g| g.class_built[c] as f64).sum::<f64>() / n;
            let l = gs.iter().map(|g| g.class_lost[c] as f64).sum::<f64>() / n;
            let m: i64 = gs.iter().map(|g| g.class_mass[c]).sum();
            let kd: i64 = gs.iter().map(|g| g.class_killed[c]).sum();
            format!(
                "{} {b:.1}/{l:.1}/{:.0}/{:.0} ({:.2})",
                super::air_probe::CLASSES[c],
                m as f64 / n,
                kd as f64 / n,
                if m > 0 { kd as f64 / m as f64 } else { 0.0 }
            )
        };
        let reach = gs.iter().filter(|g| g.land_reach == Some(false)).count();
        let end = gs.iter().map(|g| g.end_tick as f64).sum::<f64>() / n / (60 * TICK_HZ) as f64;
        let ret = |a: usize| {
            let (k, sp) =
                gs.iter().filter_map(|g| g.ledger).fold((0i64, 0i64), |x, l| (x.0 + l.killed[a], x.1 + l.spent[a]));
            if sp > 0 { k as f64 / sp as f64 } else { 0.0 }
        };
        println!(
            "air\t{}:{}\t{}\t{:.0}/{:.0}/{:.0}\t{:.0}/{:.0}/{:.0}\t{}; {}; {}\tno land route {reach}/{}\t{end:.1}\t{:.2}/{:.2}/{:.2}/{:.2}",
            opps[*o].0.name(),
            opps[*o].1,
            gs.len(),
            dmg(0, false),
            dmg(1, false),
            dmg(2, false),
            dmg(0, true),
            dmg(1, true),
            dmg(2, true),
            class(2),
            class(3),
            class(1),
            gs.len(),
            ret(LAND),
            ret(AIR),
            ret(AA),
            ret(DEF)
        );
    }
    // Phase 258: static defence by kind, survival, raids and where the point defence stands.
    println!(
        "\ndefence\topponent\tgames\t{} % of army mass 10 min | 20 | 30\tdef split % at 5/10/20 min\tsurvived 15 min\tmean min of losses (commander's last place from the start)\tlost per game: extractor / engineer mass\tpoint defence: built per game, median m to nearest arrival, share within 25 m",
        DEF_KINDS.join("/")
    );
    for (o, gs) in &by_opp {
        let n = gs.len().max(1) as f64;
        let kinds = |k: usize| {
            let mut sum = [0f64; 4];
            for g in gs {
                let t: i64 = ARMY.iter().map(|&a| g.built[k][a]).sum();
                for (d, x) in sum.iter_mut().enumerate() {
                    *x += pct(g.def_kinds[k][d], t);
                }
            }
            sum.iter().map(|x| format!("{:.1}", x / n)).collect::<Vec<_>>().join("/")
        };
        let split = (0..3)
            .map(|i| {
                let v: Vec<i64> = gs.iter().filter_map(|g| g.def_share[i]).collect();
                if v.is_empty() {
                    "-".to_string()
                } else {
                    format!("{:.1}", v.iter().sum::<i64>() as f64 / v.len() as f64 / 10.0)
                }
            })
            .collect::<Vec<_>>()
            .join("/");
        let cut = 15 * 60 * TICK_HZ;
        let survived = gs.iter().filter(|g| g.lost_tick.is_none_or(|t| t >= cut)).count();
        let losses: Vec<f64> =
            gs.iter().filter_map(|g| g.lost_tick).map(|t| t as f64 / (60 * TICK_HZ) as f64).collect();
        let loss_min = if losses.is_empty() {
            "-".to_string()
        } else {
            let d: Vec<i64> = gs.iter().filter_map(|g| g.acu_dist).collect();
            format!(
                "{:.1} (commander at {} m)",
                losses.iter().sum::<f64>() / losses.len() as f64,
                d.iter().sum::<i64>() / d.len().max(1) as i64
            )
        };
        let mex = gs.iter().map(|g| g.raid_lost.0).sum::<i64>() as f64 / n;
        let eng = gs.iter().map(|g| g.raid_lost.1).sum::<i64>() as f64 / n;
        let mut dists: Vec<i64> = gs.iter().flat_map(|g| g.pd_dist.iter().flatten().copied()).collect();
        dists.sort_unstable();
        let pd_n = gs.iter().map(|g| g.pd_dist.len()).sum::<usize>() as f64 / n;
        let (med, within) = if dists.is_empty() {
            ("-".to_string(), "-".to_string())
        } else {
            (
                dists[dists.len() / 2].to_string(),
                format!("{:.0} %", dists.iter().filter(|&&d| d <= 25).count() as f64 * 100.0 / dists.len() as f64),
            )
        };
        println!(
            "defence\t{}:{}\t{}\t{} | {} | {}\t{split}\t{survived}/{}\t{loss_min}\t{mex:.0} / {eng:.0}\t{pd_n:.1}, {med}, {within}",
            opps[*o].0.name(),
            opps[*o].1,
            gs.len(),
            kinds(0),
            kinds(1),
            kinds(2),
            gs.len(),
        );
    }
    // Phase 252: the two-prong attack, front by front.
    if opps.iter().any(|o| o.0 == Script::Prong) {
        println!(
            "\nprong\topponent\tgames\tsurvived 15 min\tfront held (no structure lost to it by 15 min) base / flank / both\tstructure mass lost per game base / flank\tprong mass killed per game base / flank"
        );
        for (o, gs) in by_opp.iter().filter(|(o, _)| opps[**o].0 == Script::Prong) {
            let n = gs.len().max(1) as f64;
            let cut = 15 * 60 * TICK_HZ;
            let survived = gs.iter().filter(|g| g.lost_tick.is_none_or(|t| t >= cut)).count();
            let held = |k: usize| gs.iter().filter(|g| g.prong_lost[k] == 0).count();
            let lost = |k: usize| gs.iter().map(|g| g.prong_lost[k]).sum::<i64>() as f64 / n;
            let killed = |k: usize| gs.iter().map(|g| g.prong_killed[k]).sum::<i64>() as f64 / n;
            println!(
                "prong\t{}:{}\t{}\t{survived}/{}\t{} / {} / {}\t{:.0} / {:.0}\t{:.0} / {:.0}",
                opps[*o].0.name(),
                opps[*o].1,
                gs.len(),
                gs.len(),
                held(0),
                held(1),
                gs.iter().filter(|g| g.prong_lost == [0, 0]).count(),
                lost(0),
                lost(1),
                killed(0),
                killed(1)
            );
        }
    }
    let failed = response_checks(&at30);
    if check && failed > 0 {
        return Err(format!("{failed} response test(s) failed"));
    }
    Ok(())
}

/// A scripted opponent at a strength.
pub type Opp = (Script, u8);

/// The response tests: for each arm, the opponent that should raise it against the one that
/// should not (both must have been played). `(arm, raises it, baseline)`.
pub const RESPONSES: [(usize, Opp, Opp); 7] = [
    // More enemy anti-air seen: less air.
    (AIR, (Script::Aa, 0), (Script::Aa, 3)),
    // More enemy aircraft: more anti-air.
    (AA, (Script::Air, 3), (Script::Turtle, 0)),
    (AA, (Script::Air, 3), (Script::Air, 1)),
    // More enemy point defence: more siege.
    (SIEGE, (Script::Turtle, 3), (Script::Turtle, 0)),
    // A land rush that hits the base: more static defence.
    (DEF, (Script::Land, 3), (Script::Turtle, 0)),
    // Enemy artillery: more land army to catch it.
    (LAND, (Script::Arty, 3), (Script::Turtle, 3)),
    // An enemy fleet: more navy than against an enemy without ships on the same maps.
    (NAVY, (Script::Navy, 3), (Script::Navy, 0)),
];

/// Prints every response test whose opponents were played; returns how many failed.
fn response_checks(at30: &BTreeMap<(Script, u8), ([f64; ARMS], usize)>) -> usize {
    let mean = |o: &(Script, u8), a: usize| at30.get(o).filter(|x| x.1 > 0).map(|x| x.0[a] / x.1 as f64);
    let mut failed = 0;
    println!("\nresponse tests (army share at 30 min, %):");
    for (arm, hi, lo) in RESPONSES {
        let (Some(h), Some(l)) = (mean(&hi, arm), mean(&lo, arm)) else { continue };
        let ok = h > l;
        failed += usize::from(!ok);
        println!(
            "{}\t{}: vs {}:{} {h:.1} > vs {}:{} {l:.1}",
            if ok { "pass" } else { "FAIL" },
            ARM_NAMES[arm],
            hi.0.name(),
            hi.1,
            lo.0.name(),
            lo.1
        );
    }
    failed
}
