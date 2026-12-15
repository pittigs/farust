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
}

/// The arm the opponent's plan threatens with, and the subject's arm that answers it.
fn threat_answer(sc: Script, level: u8) -> Option<(usize, usize)> {
    match sc {
        Script::Air => Some((AIR, AA)),
        Script::Aa if level > 0 => Some((AA, AIR)),
        Script::Turtle if level > 0 => Some((DEF, SIEGE)),
        Script::Land => Some((LAND, DEF)),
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
        while k < samples.len() && tick >= samples[k] {
            g.built[k] = built;
            g.bombers[k] = bombers;
            g.air_dmg[k] = logs[me].dealt();
            k += 1;
        }
    }
    for s in k..samples.len() {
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
        "\nair\topponent\tgames\tair_dmg_ground hp 10/20/30\tair_dmg_air hp 10/20/30\tclass: built/lost/mass_built/mass_killed per game (killed per mass)\tland_reach\tend_min\tkilled per mass land/air/aa"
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
            "air\t{}:{}\t{}\t{:.0}/{:.0}/{:.0}\t{:.0}/{:.0}/{:.0}\t{}; {}; {}\tno land route {reach}/{}\t{end:.1}\t{:.2}/{:.2}/{:.2}",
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
            ret(AA)
        );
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
