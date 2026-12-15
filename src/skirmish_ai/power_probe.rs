//! Phase 196: `farust ai-tune power` — how an AI army's energy economy tiers up.
//!
//! Plays N-army AI games (every army the same contestant; two teams split across the
//! map's longer axis, so an 8-spot map is a 4v4) and samples per army over time:
//! energy and mass income, the T1 / T2 / T3 generators and hydrocarbon plants standing,
//! the share of energy income that comes from T1 generators, energy-stall seconds, the
//! first T2 / T3 engineer and generator, and how many T1 generators were started after
//! the army already had a T2 builder. Read-only observation: the games play exactly as
//! `ai-tune eval` plays them (same world construction).
//!
//! Output is one tab-separated `row` line per army and sample time, one `first` line per
//! army, and a `power` table of the generator blueprints per faction (mass, energy, build
//! work and output from the loaded catalog — the install's numbers, not remembered ones).

use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::ai_tune::Contestant;
use crate::jobs;
use crate::sim::TICK_HZ;
use crate::skirmish::{ArmySetup, Catalog, EFF_FULL, GameOptions, MapContext, Role, Skirmish};

/// Sample times in minutes.
pub const SAMPLE_MIN: [u64; 7] = [5, 10, 15, 20, 30, 40, 50];

/// One army's observations over one game.
#[derive(Debug, Clone, Default)]
struct ArmyLog {
    first_t2_eng: Option<u64>,
    first_t3_eng: Option<u64>,
    first_t2_gen: Option<u64>,
    first_t3_gen: Option<u64>,
    stall_ticks: u64,
    /// T1 generators completed after the army first had a T2 builder (and in total).
    t1_after_t2: u32,
    t1_total: u32,
    seen: BTreeSet<u32>,
    rows: Vec<String>,
    /// Phase 203: `Command::Build` orders the sim refused by the builder rule.
    build_refused: u64,
    /// Phase 204 (`--layout`): the army's structure boxes per sample.
    layout: Vec<String>,
    /// Phase 250: wall time of this army's `think` calls (ns) and the ticks they ran.
    think_ns: u128,
    ticks: u64,
    /// Phase 255: the stall record ([`Stall`]).
    st: Stall,
}

/// Phase 255: drain classes of a stall (what the mass is spent on while it runs short).
pub const DRAIN_KINDS: [&str; 8] =
    ["mex_upg", "fac_upg", "other_upg", "eco_build", "fac_build", "struct_build", "eng_prod", "unit_prod"];

/// Phase 255: an army's stalls over one game. Ticks alive, ticks with the sim's mass /
/// energy efficiency below full (every consumer paid only part of its request), mass lost
/// at a full store (income above the drain), and in mass-stall samples (every tenth tick)
/// the drain by class and how many projects ran or stood paused at once.
#[derive(Debug, Clone, Default)]
struct Stall {
    alive: u64,
    mass: u64,
    energy: u64,
    /// Milli-mass.
    waste: i64,
    samples: u64,
    /// Milli-mass per tick requested, summed over the samples.
    drain: [i64; 8],
    upgrades: u64,
    builds: u64,
    prods: u64,
    paused: u64,
}

fn teams_by_axis(map: &MapContext, n: usize) -> Vec<u8> {
    let starts: Vec<(i64, i64)> = map.starts.iter().take(n).map(|s| s.1).collect();
    let span = |f: fn(&(i64, i64)) -> i64| {
        let lo = starts.iter().map(f).min().unwrap_or(0);
        let hi = starts.iter().map(f).max().unwrap_or(0);
        hi - lo
    };
    let use_x = span(|p| p.0) >= span(|p| p.1);
    let mut idx: Vec<usize> = (0..starts.len()).collect();
    idx.sort_by_key(|&i| (if use_x { starts[i].0 } else { starts[i].1 }, i));
    let mut team = vec![0u8; starts.len()];
    for (k, &i) in idx.iter().enumerate() {
        team[i] = u8::from(k * 2 >= starts.len());
    }
    team
}

#[allow(clippy::too_many_arguments)]
fn play(
    catalog: &Catalog,
    map: &MapContext,
    factions: &[usize],
    seed: u64,
    who: &[Contestant],
    max_ticks: u64,
    options: GameOptions,
    layout: bool,
) -> Result<(Vec<ArmyLog>, String), String> {
    let n = factions.len();
    let teams = teams_by_axis(map, n);
    let setups: Vec<ArmySetup> = (0..n)
        .map(|i| {
            let (name, start) = map.starts[i].clone();
            ArmySetup { name, faction: factions[i], start, team: teams[i] }
        })
        .collect();
    let mut w = crate::game_mode::build_world(catalog.clone(), map, setups, seed, options, None)?;
    let mut ais: Vec<_> = (0..n).map(|i| who[i % who.len()].ai(i as u8)).collect();
    let mut logs = vec![ArmyLog::default(); n];
    let samples: Vec<u64> = SAMPLE_MIN.iter().map(|m| m * 60 * TICK_HZ).filter(|t| *t <= max_ticks).collect();
    while w.tick() < max_ticks && w.result().is_none() {
        for (ai, log) in ais.iter_mut().zip(logs.iter_mut()) {
            let t0 = std::time::Instant::now();
            ai.think(&mut w);
            log.think_ns += t0.elapsed().as_nanos();
            log.ticks += 1;
        }
        w.step();
        let tick = w.tick();
        for (a, log) in logs.iter_mut().enumerate() {
            if let Some(ar) = w.army(a as u8)
                && !ar.defeated
            {
                if ar.eff_energy_ppm < EFF_FULL {
                    log.stall_ticks += 1;
                    log.st.energy += 1;
                }
                log.st.alive += 1;
                if ar.eff_mass_ppm < EFF_FULL {
                    log.st.mass += 1;
                }
                if ar.mass >= ar.mass_cap {
                    log.st.waste += (ar.income_mass - ar.req_mass).max(0);
                }
            }
        }
        if tick.is_multiple_of(10) {
            observe(&w, &mut logs, tick);
            stall_sample(&w, &mut logs);
        }
        if samples.contains(&tick) {
            for (a, log) in logs.iter_mut().enumerate() {
                let row = sample(&w, a as u8, log, tick);
                log.rows.push(row);
                if layout {
                    log.layout.extend(layout_lines(&w, a as u8, tick));
                }
            }
        }
    }
    for (a, log) in logs.iter_mut().enumerate() {
        log.build_refused = w.build_rule_refusals(a as u8);
    }
    let result = match w.result() {
        Some(crate::skirmish::GameResult::Victory(a)) => format!("team of army {a}"),
        Some(crate::skirmish::GameResult::Draw) => "draw".into(),
        None => "time".into(),
    };
    Ok((logs, format!("{result} at {}", w.tick())))
}

fn observe(w: &Skirmish, logs: &mut [ArmyLog], tick: u64) {
    for u in w.units() {
        if !u.alive || (u.army as usize) >= logs.len() {
            continue;
        }
        let log = &mut logs[u.army as usize];
        match u.role {
            Role::Engineer if u.tier >= 3 => {
                log.first_t3_eng.get_or_insert(tick);
                log.first_t2_eng.get_or_insert(tick);
            }
            Role::Engineer if u.tier == 2 => {
                log.first_t2_eng.get_or_insert(tick);
            }
            Role::Generator => {
                if u.tier >= 3 {
                    log.first_t3_gen.get_or_insert(tick);
                } else if u.tier == 2 {
                    log.first_t2_gen.get_or_insert(tick);
                } else if log.seen.insert(u.id) {
                    log.t1_total += 1;
                    if log.first_t2_eng.is_some() {
                        log.t1_after_t2 += 1;
                    }
                }
            }
            _ => {}
        }
    }
}

/// Phase 255: in a mass stall, the drain by class and the projects running or paused.
fn stall_sample(w: &Skirmish, logs: &mut [ArmyLog]) {
    let stalled: Vec<bool> =
        (0..logs.len()).map(|a| w.army(a as u8).is_some_and(|ar| !ar.defeated && ar.eff_mass_ppm < EFF_FULL)).collect();
    if !stalled.contains(&true) {
        return;
    }
    for (a, log) in logs.iter_mut().enumerate() {
        if stalled[a] {
            log.st.samples += 1;
        }
    }
    let cat = w.catalog();
    for u in w.units() {
        let a = u.army as usize;
        if !u.alive || a >= logs.len() || !stalled[a] {
            continue;
        }
        let Some(j) = &u.build else { continue };
        let st = &mut logs[a].st;
        if u.build_paused {
            st.paused += 1;
            continue;
        }
        let upgrade = !u.role.is_builder() && matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Upgrade(_)));
        let target = cat.get(&j.unit_type).map(|t| t.role);
        let k = if upgrade {
            st.upgrades += 1;
            match u.role {
                Role::Extractor => 0,
                r if r.is_factory() => 1,
                _ => 2,
            }
        } else if u.role.is_builder() {
            st.builds += 1;
            match target {
                Some(Role::Extractor | Role::Generator | Role::Hydro | Role::MassStorage | Role::EnergyStorage) => 3,
                Some(r) if r.is_factory() => 4,
                _ => 5,
            }
        } else {
            st.prods += 1;
            if target == Some(Role::Engineer) { 6 } else { 7 }
        };
        st.drain[k] += j.project.cost_per_step().0;
    }
}

fn sample(w: &Skirmish, a: u8, log: &ArmyLog, tick: u64) -> String {
    let cat = w.catalog();
    let (mut g, mut hydro, mut units, mut t1_out) = ([0u32; 3], 0u32, 0u32, 0i64);
    for u in w.units().filter(|u| u.alive && u.army == a) {
        units += 1;
        match u.role {
            Role::Generator => {
                g[(u.tier.clamp(1, 3) - 1) as usize] += 1;
                if u.tier <= 1 {
                    t1_out += cat.get(&u.type_id).map(|t| t.energy_per_tick).unwrap_or(0);
                }
            }
            Role::Hydro => hydro += 1,
            _ => {}
        }
    }
    let (adj, touch, fac, gens) = siting(w, a);
    let (sealed, lands) = sealed_exits(w, a);
    let pct = |n: u32| (n * 100).checked_div(gens).unwrap_or(0);
    let ar = w.army(a);
    let (ei, mi, defeated) = ar.map(|x| (x.income_energy, x.income_mass, x.defeated)).unwrap_or((0, 0, true));
    let share = if ei > 0 { (t1_out * 100 / ei).min(100) } else { 0 };
    // milli per tick -> per second: * TICK_HZ / 1000.
    format!(
        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
        tick / (60 * TICK_HZ),
        ei * TICK_HZ as i64 / 1000,
        mi * TICK_HZ as i64 / 1000,
        g[0],
        g[1],
        g[2],
        hydro,
        share,
        log.stall_ticks / TICK_HZ,
        units,
        u8::from(defeated),
        pct(adj),
        pct(touch),
        pct(fac),
        sealed,
        lands
    )
}

/// Phase 204 (`--layout`): one line per own structure at a sample: minute, role, tier,
/// box (metres, `x0 z0 x1 z1`), and for land factories whether the exit is sealed.
fn layout_lines(w: &Skirmish, a: u8, tick: u64) -> Vec<String> {
    let m = tick / (60 * TICK_HZ);
    let k = crate::sim::SCALE as f64;
    let mut out = Vec::new();
    if let Some(s) = w.army(a).map(|x| x.start) {
        out.push(format!(
            "{m}\tstart\t0\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t0",
            s.0 as f64 / k,
            s.1 as f64 / k,
            s.0 as f64 / k,
            s.1 as f64 / k
        ));
    }
    for u in w.units().filter(|u| u.alive && u.army == a && u.role.is_structure() && u.carried_by.is_none()) {
        let b = u.footprint_box();
        let sealed = u.role == Role::Factory && sealed_exits_of(w, u);
        out.push(format!(
            "{m}\t{:?}\t{}\t{:.1}\t{:.1}\t{:.1}\t{:.1}\t{}",
            u.role,
            u.tier,
            b.x0 as f64 / k,
            b.z0 as f64 / k,
            b.x1 as f64 / k,
            b.z1 as f64 / k,
            u8::from(sealed)
        ));
    }
    out
}

fn sealed_exits_of(w: &Skirmish, f: &crate::skirmish::Unit) -> bool {
    let grid = w.layer_grid(crate::flowfield::NavLayer::Land);
    let hier = crate::hpath::NavHierarchy::build(grid);
    exit_sealed(w, grid, &hier, f)
}

fn main_component(hier: &crate::hpath::NavHierarchy) -> Option<u32> {
    let mut size: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
    for r in &hier.regions {
        *size.entry(r.component).or_default() += u64::from(r.cells);
    }
    size.iter().max_by_key(|&(c, n)| (*n, std::cmp::Reverse(*c))).map(|(c, _)| *c)
}

fn exit_sealed(
    w: &Skirmish,
    grid: &crate::pathfinding::PathGrid,
    hier: &crate::hpath::NavHierarchy,
    f: &crate::skirmish::Unit,
) -> bool {
    let Some(main) = main_component(hier) else { return false };
    let exit_z = f.pos.y + f.half_extents.1 + 2 * crate::sim::SCALE;
    let (cx, cz) = grid.world_to_cell(f.pos.x, exit_z.min(w.size().1));
    let open = (-1i64..=1).any(|dz| {
        (-1i64..=1).any(|dx| {
            let (nx, nz) = (cx as i64 + dx, cz as i64 + dz);
            nx >= 0
                && nz >= 0
                && nx < grid.width as i64
                && nz < grid.height as i64
                && !grid.is_blocked(nx as u32, nz as u32)
                && hier.component_at((nx as u32, nz as u32)) == main
        })
    });
    !open
}

/// Phase 204: army `a`'s land factories whose roll-off point (the sim's exit, 2 m past the
/// box's south edge) has no open land cell within one cell that belongs to the largest
/// connected part of the land grid — a unit built there could not leave the base (the sim
/// would move it, `Skirmish::unpocketed`). `(sealed, land factories)`.
pub fn sealed_exits(w: &Skirmish, a: u8) -> (u32, u32) {
    let grid = w.layer_grid(crate::flowfield::NavLayer::Land);
    let hier = crate::hpath::NavHierarchy::build(grid);
    let (mut sealed, mut lands) = (0u32, 0u32);
    for f in w.units().filter(|u| u.alive && u.army == a && u.role == Role::Factory) {
        lands += 1;
        sealed += u32::from(exit_sealed(w, grid, &hier, f));
    }
    (sealed, lands)
}

/// Phase 204: how army `a`'s power generators (T1 / T2 / T3, not mass fabricators) stand,
/// by the sim's own contact rule (same-army structure boxes sharing an edge of positive
/// length, `RectBox::touches_edge`): `(adjacent, touching, at a factory, generators)`.
/// *Adjacent*: touches a structure that FA's adjacency table pairs with it in either
/// direction (the generator gives it a bonus, e.g. a factory's build cost or an
/// extractor's upkeep, or receives one, e.g. from an energy storage). *Touching*: touches
/// any own structure (a compact row of generators touches, but gives nothing).
pub fn siting(w: &Skirmish, a: u8) -> (u32, u32, u32, u32) {
    let cat = w.catalog();
    let table = &cat.adjacency;
    let structs: Vec<_> =
        w.units().filter(|u| u.alive && u.army == a && u.role.is_structure() && u.carried_by.is_none()).collect();
    let (mut adj, mut touch, mut fac, mut gens) = (0u32, 0u32, 0u32, 0u32);
    for g in structs.iter().filter(|u| u.role == Role::Generator) {
        let Some(gt) = cat.get(&g.type_id).filter(|t| !t.is_fabricator()) else { continue };
        gens += 1;
        let gb = g.footprint_box();
        let (mut is_adj, mut is_touch, mut is_fac) = (false, false, false);
        for o in structs.iter().filter(|o| o.id != g.id && o.footprint_box().touches_edge(&gb)) {
            is_touch = true;
            is_fac |= o.role.is_factory();
            if let Some(ot) = cat.get(&o.type_id)
                && (!table.pair_effects(gt, ot).is_empty() || !table.pair_effects(ot, gt).is_empty())
            {
                is_adj = true;
            }
        }
        adj += u32::from(is_adj);
        touch += u32::from(is_touch);
        fac += u32::from(is_fac);
    }
    (adj, touch, fac, gens)
}

fn minutes(t: Option<u64>) -> String {
    t.map_or("-".into(), |t| format!("{:.1}", t as f64 / (60 * TICK_HZ) as f64))
}

/// Prints the generator blueprints of every faction in the catalog.
fn power_table(cat: &Catalog) {
    println!("power\tfaction\tslot\tid\tmass\tenergy\tbuild_s_at_5\toutput_e_s\tmass_per_100e");
    for f in &cat.factions {
        for (slot, id) in [("t1", &f.generator), ("hydro", &f.hydro), ("t2", &f.t2_pgen), ("t3", &f.t3_pgen)] {
            let Some(t) = cat.get(id) else { continue };
            let out = t.energy_per_tick * TICK_HZ as i64; // milli-energy per second
            println!(
                "power\t{}\t{slot}\t{id}\t{}\t{}\t{}\t{}\t{}",
                f.key,
                t.cost_mass / 1000,
                t.cost_energy / 1000,
                // seconds for one 5-buildrate builder (T1 engineer): work / (5 * TICK_HZ).
                t.build_work / (5 * TICK_HZ as i64).max(1),
                out / 1000,
                if out > 0 { t.cost_mass * 100 / out } else { 0 }
            );
        }
    }
}

/// `farust ai-tune power [GAME_DIR] --maps M1,M2 --seeds 1-2 --factions a,b,..|all
/// [--armies N] [--ai hard|FILE|A,B,..] [--max-ticks N] [--threads K]`.
pub fn cmd(args: &[String], options: GameOptions) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps = "SCMP_009".to_string();
    let mut seeds = "1".to_string();
    let mut factions = "all".to_string();
    let mut armies: Option<usize> = None;
    let mut ai = "hard".to_string();
    let mut max_ticks = 24_000u64;
    let mut threads = jobs::default_thread_count();
    let mut layout = false;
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
            "--armies" => armies = Some(val()?.parse().map_err(|_| "invalid --armies")?),
            "--ai" => ai = val()?,
            "--max-ticks" => max_ticks = val()?.parse().map_err(|_| "invalid --max-ticks")?,
            "--threads" => threads = val()?.parse::<usize>().map_err(|_| "invalid --threads")?.max(1),
            "--layout" => layout = true,
            "--victory" | "--unit-cap" | "--share" | "--mode" => i += 1,
            f if f.starts_with("--") => return Err(format!("unknown flag '{f}' for ai-tune power")),
            p => game_dir = Some(PathBuf::from(p)),
        }
        i += 1;
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let catalog = Catalog::load(&game_dir)?;
    // Phase 204: a menu level name plays as the matrix plays it (`nemesis` = hard + `auto` plan).
    // Phase 255: a comma list seats the contestants in turn (army i plays entry i mod n).
    let who: Vec<Contestant> = ai
        .split(',')
        .map(|a| crate::ai_matrix::level_contestant(a.trim()).or_else(|_| Contestant::parse(a.trim())))
        .collect::<Result<_, _>>()?;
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
    power_table(&catalog);
    println!("stallkinds\t{}", DRAIN_KINDS.join(","));
    // Games: per map and seed; armies get the faction list rotated by the seed so every
    // faction plays every slot over the seeds.
    let mut games: Vec<(usize, u64, Vec<usize>)> = Vec::new();
    for (m, map) in loaded.iter().enumerate() {
        let n = armies.unwrap_or(map.starts.len()).min(map.starts.len()).max(2);
        for (k, &s) in seeds.iter().enumerate() {
            let f: Vec<usize> = (0..n).map(|a| fac[(a + k) % fac.len()]).collect();
            games.push((m, s, f));
        }
    }
    println!(
        "row\tmap\tseed\tarmy\tfaction\tmin\te_s\tm_s\tt1\tt2\tt3\thydro\tt1_share\tstall_s\tunits\tdead\tadj_pct\ttouch_pct\tfac_pct\tsealed_exits\tland_facs"
    );
    let out = jobs::par_map_ordered(&games, threads, |_, (m, s, f)| {
        play(&catalog, &loaded[*m], f, *s, &who, max_ticks, options, layout).map(|r| (*m, *s, f.clone(), r))
    });
    for r in out {
        let (m, s, f, (logs, result)) = r?;
        let map = &loaded[m].map_id;
        println!("game\t{map}\t{s}\t{result}");
        for (a, log) in logs.iter().enumerate() {
            let key = &catalog.factions[f[a]].key;
            for row in &log.rows {
                println!("row\t{map}\t{s}\t{a}\t{key}\t{row}");
            }
            println!(
                "first\t{map}\t{s}\t{a}\t{key}\tt2eng {}\tt3eng {}\tt2gen {}\tt3gen {}\tt1_total {}\tt1_after_t2eng {}",
                minutes(log.first_t2_eng),
                minutes(log.first_t3_eng),
                minutes(log.first_t2_gen),
                minutes(log.first_t3_gen),
                log.t1_total,
                log.t1_after_t2
            );
            println!("refused\t{map}\t{s}\t{a}\t{key}\t{}", log.build_refused);
            // Phase 255: stalls (seconds), mass wasted at a full store, and in mass-stall
            // samples the drain by class (mass/s, mean) and the projects at once (mean).
            let st = &log.st;
            let n = st.samples.max(1) as f64;
            let drain: Vec<String> =
                st.drain.iter().map(|d| format!("{:.2}", *d as f64 * TICK_HZ as f64 / 1000.0 / n)).collect();
            println!(
                "stall\t{map}\t{s}\t{a}\t{key}\talive_s {}\tmass_s {}\tenergy_s {}\twaste {}\tupg {:.2}\tbuild {:.2}\tprod {:.2}\tpaused {:.2}\tdrain {}",
                st.alive / TICK_HZ,
                st.mass / TICK_HZ,
                st.energy / TICK_HZ,
                st.waste / 1000,
                st.upgrades as f64 / n,
                st.builds as f64 / n,
                st.prods as f64 / n,
                st.paused as f64 / n,
                drain.join(",")
            );
            // Phase 250: AI cost (wall clock; pin the process to one core to compare).
            println!(
                "think\t{map}\t{s}\t{a}\t{key}\ttotal_ms {}\tus_per_tick {:.1}",
                log.think_ns / 1_000_000,
                log.think_ns as f64 / 1_000.0 / log.ticks.max(1) as f64
            );
            for l in &log.layout {
                println!("box\t{map}\t{s}\t{a}\t{key}\t{l}");
            }
        }
    }
    Ok(())
}
