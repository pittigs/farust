//! Phase 217: `farust death-fx` — how farust draws a death against FA's data.
//!
//! - `death-fx parity [GAME_DIR] [--faction F] [--units A,B] [--out FILE] [--check]`: one row
//!   per FA unit. The FA side is read on its own from the install: the unit script's base
//!   class (`Class(TStructureUnit)` …), `SizeX`, `Display.AnimationDeath`, `Wreckage`. The
//!   farust side is what the real renderer plays when the unit dies in a bench world (the
//!   death audit and the decal tracker).
//! - `death-fx budget [GAME_DIR]`: peak particles and evictions of 1 / 10 / 100 deaths at once.
//! - `death-fx snapshot [GAME_DIR] [--units A,B] [--out DIR] [--tag T] [--water]`: frames of a
//!   unit dying (the real renderer), side by side. `FARUST_DEATH_FX=0` renders the Phase 144
//!   look.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{AnimChoice, DeathClass, Fired, SizeClass, xyz_radius, xz_radius};
use crate::blueprint::Value;
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Catalog, FireState, Skirmish};

/// FA's side of one unit (from the install, not from [`super::parse_death_bp`]).
#[derive(Clone, Debug, PartialEq)]
pub struct FaDeath {
    pub unit: String,
    /// The unit script's base class (`TStructureUnit`, `CWalkingLandUnit`, …).
    pub base: String,
    pub class: DeathClass,
    pub size_x: f32,
    pub size: [f32; 3],
    pub anims: Vec<AnimChoice>,
    pub script: super::Script,
}

/// What farust played.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawn {
    pub class: Option<DeathClass>,
    /// Size-class templates of the scalable explosions, in order.
    pub explosions: Vec<String>,
    pub hits: usize,
    pub clip: Option<(usize, f32)>,
    pub wreck_at: Option<f32>,
    pub layer: u8,
    /// Scorch full width (m), if stamped.
    pub scorch: Option<f32>,
    /// FA emitters named by the events that the library does not hold.
    pub missing: Vec<String>,
    pub falls: bool,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub fa: FaDeath,
    pub drawn: Drawn,
    pub verdict: Option<String>,
}

/// FA's class from a script base class name.
pub fn class_of_base(base: &str, commander: bool) -> DeathClass {
    if commander {
        return DeathClass::Commander;
    }
    let mut ch = base.chars();
    let b = match (ch.next(), ch.next()) {
        (Some('A' | 'C' | 'T' | 'S'), Some(c)) if c.is_ascii_uppercase() => &base[1..],
        _ => base,
    };
    let structure = [
        "Structure",
        "FactoryUnit",
        "QuantumGate",
        "EnergyCreation",
        "EnergyStorage",
        "MassCollection",
        "MassFabrication",
        "MassStorage",
        "Radar",
        "Sonar",
        "Jammer",
        "PodTower",
        "ConstructionEgg",
        "TransportBeacon",
        "Wall",
        "AirStaging",
        "Concrete",
    ];
    if b.contains("MobileFactory") {
        DeathClass::Mobile
    } else if structure.iter().any(|k| b.contains(k)) {
        DeathClass::Structure
    } else if b.ends_with("AirUnit") {
        DeathClass::Air
    } else if b.ends_with("SubUnit") {
        DeathClass::Sub
    } else if b.ends_with("SeaUnit") {
        DeathClass::Sea
    } else {
        DeathClass::Mobile
    }
}

/// The base class a unit script declares for its unit (`UEL0201 = Class(TLandUnit) {`).
pub fn script_base(unit: &str, script: &str) -> Option<String> {
    let up = unit.to_ascii_uppercase();
    let mut fallback = None;
    for line in script.lines() {
        let l = line.trim_start();
        let Some(i) = l.find("Class(") else { continue };
        let lhs = l[..i].trim_end().trim_end_matches('=').trim();
        let mut rest = l[i + 6..].trim_start();
        // `Class(import('/lua/seraphimunits.lua').SEnergyCreationUnit)`
        if rest.starts_with("import(")
            && let Some(j) = rest.find(").")
        {
            rest = &rest[j + 2..];
        }
        let name: String = rest.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if name.is_empty() {
            continue;
        }
        if lhs.eq_ignore_ascii_case(&up) {
            return Some(name);
        }
        if !lhs.starts_with("local") && fallback.is_none() {
            fallback = Some(name);
        }
    }
    fallback
}

/// FA's side of `unit` from its blueprint and script.
///
/// `exists` says whether a death clip path (lower case, no leading `/`) is in the install: an
/// entry naming a clip that is not there plays nothing (URL0103).
pub fn fa_death(unit: &str, bp: &Value, script: &str, exists: &dyn Fn(&str) -> bool) -> FaDeath {
    let f = |k: &str| bp.get_f64(k).unwrap_or(0.0) as f32;
    let cats: Vec<String> = bp.get("Categories").map(|c| c.string_list()).unwrap_or_default();
    let base = script_base(unit, script).unwrap_or_default();
    let commander = cats.iter().any(|c| c == "COMMAND");
    let anims = bp
        .get("Display")
        .and_then(|d| d.get("AnimationDeath"))
        .map(|l| {
            l.table_list()
                .into_iter()
                .filter(|e| {
                    e.get_str("Animation").is_some_and(|a| exists(&a.trim_start_matches('/').to_ascii_lowercase()))
                })
                .map(|e| {
                    let (lo, hi) = (e.get_f64("AnimationRateMin"), e.get_f64("AnimationRateMax"));
                    let (rate_min, rate_max) = match (lo, hi) {
                        (Some(a), Some(b)) => (a as f32, b as f32),
                        _ => (1.0, 1.0),
                    };
                    AnimChoice { weight: e.get_f64("Weight").unwrap_or(0.0) as f32, rate_min, rate_max }
                })
                .collect()
        })
        .unwrap_or_default();
    FaDeath {
        unit: unit.to_string(),
        class: class_of_base(&base, commander),
        base,
        size_x: f("SizeX"),
        size: [f("SizeX"), f("SizeY"), f("SizeZ")],
        anims,
        script: super::Script::of(unit),
    }
}

/// FA's expected scalable explosions (count, template) for a ground death of `fa`.
fn expected_explosions(fa: &FaDeath, layer: u8) -> (usize, &'static str) {
    let class = SizeClass::of(xz_radius(fa.size)).template();
    let scripted = matches!(
        fa.script,
        super::Script::Monkeylord | super::Script::Megalith | super::Script::Colossus | super::Script::Ythotha
    );
    if scripted {
        return (0, class);
    }
    let water = layer & (super::layer::WATER | super::layer::SEABED | super::layer::SUB) != 0;
    let anim = !fa.anims.is_empty();
    let n = match fa.class {
        DeathClass::Sea if water => 1,
        DeathClass::Sea => 1 + usize::from(anim),
        _ => 1 + usize::from(anim),
    };
    (n, class)
}

/// FA's window `[lo, hi]` (s) for the wreck moment, given the loaded clip length at rate 1.
fn expected_wreck_window(fa: &FaDeath, clip_len: Option<f32>) -> (f32, f32) {
    let (xz, xyz) = (xz_radius(fa.size), xyz_radius(fa.size));
    let (mut lo, mut hi) = match fa.script {
        super::Script::Monkeylord | super::Script::Megalith => return (4.7, 4.7),
        super::Script::Colossus => (6.0, 6.0),
        super::Script::Ythotha => (2.0 + 4.0 * 0.1 + 3.5, 2.0 + 6.0 * 0.3 + 3.5),
        _ if fa.class == DeathClass::Structure && xz >= 1.0 => {
            ((xyz * 2.0).floor().max(0.0) * 0.2 + 0.2 + 0.5, 0.5 + ((xyz * 5.0).floor() + 1.0) * 0.7 + 0.5)
        }
        _ if fa.class == DeathClass::Air => (0.0, 0.0),
        _ => (0.0, 0.5),
    };
    if let Some(len) = clip_len {
        let rmax = fa.anims.iter().map(|a| a.rate_max).fold(0.01f32, f32::max);
        let rmin = fa.anims.iter().map(|a| a.rate_min).fold(f32::INFINITY, f32::min).max(0.01);
        lo = lo.max(len / rmax);
        hi = hi.max(len / rmin);
    }
    (lo, hi)
}

/// The red reason of a row, if any.
pub fn verdict(fa: &FaDeath, d: &Drawn, clip_len: Option<f32>) -> Option<String> {
    let mut bad = Vec::new();
    if d.class != Some(fa.class) {
        bad.push(format!("class {:?} (FA {:?} from {})", d.class, fa.class, fa.base));
    }
    if !d.missing.is_empty() {
        bad.push(format!("emitters not loaded {:?}", d.missing));
    }
    if d.falls {
        return (!bad.is_empty()).then(|| bad.join("; "));
    }
    let (n, tpl) = expected_explosions(fa, d.layer);
    if d.explosions.len() != n {
        bad.push(format!("explosions {} (FA {n})", d.explosions.len()));
    }
    if d.explosions.iter().any(|e| !e.starts_with(tpl)) {
        bad.push(format!("explosion set {:?} (FA {tpl})", d.explosions));
    }
    if fa.anims.is_empty() != d.clip.is_none() && fa.class != DeathClass::Air {
        bad.push(format!("clip {:?} (FA entries {})", d.clip, fa.anims.len()));
    }
    if let Some((i, rate)) = d.clip
        && let Some(a) = fa.anims.get(i)
        && !(a.rate_min - 1e-3..=a.rate_max + 1e-3).contains(&rate)
    {
        bad.push(format!("clip rate {rate} outside FA {}..{}", a.rate_min, a.rate_max));
    }
    let (lo, hi) = expected_wreck_window(fa, clip_len.filter(|_| d.clip.is_some()));
    match d.wreck_at {
        Some(w) if w + 0.05 >= lo && w <= hi + 0.05 => {}
        w => bad.push(format!("wreck at {w:?} (FA {lo:.2}..{hi:.2} s)")),
    }
    let land = d.layer == super::layer::LAND;
    if land && fa.class != DeathClass::Commander && fa.size_x > 0.0 {
        let xz = xz_radius(fa.size);
        let want = if xz > 1.2 { xz * 3.0 } else { xz * 4.0 };
        match d.scorch {
            Some(s) if (s - want).abs() < 0.05 => {}
            s => bad.push(format!("scorch {s:?} (FA {want:.2} m)")),
        }
    }
    (!bad.is_empty()).then(|| bad.join("; "))
}

fn bench_world(cat: &Catalog, unit: &str) -> Option<(Skirmish, u32)> {
    let mut w = Skirmish::new(
        cat.clone(),
        crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        vec![],
        &[
            ArmySetup { name: "ARMY_1".into(), faction: 0, start: (40 * SCALE, 40 * SCALE), team: 0 },
            ArmySetup { name: "ARMY_2".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
        ],
        21_700,
    )
    .ok()?;
    // Sandbox: a dying commander does not end the game (the world stops stepping at a defeat).
    w.set_victory_condition(crate::skirmish::VictoryCondition::Sandbox);
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    let me = w.spawn_unit(0, unit, (128 * SCALE, 128 * SCALE))?;
    if let Some(u) = w.bench_unit_mut(me) {
        u.fire_state = FireState::HoldFire;
    }
    w.rebuild_spatial();
    Some((w, me))
}

/// Kills `id` at the next cleanup (regeneration off, so a regenerating unit stays dead).
fn kill(w: &mut Skirmish, id: u32) {
    if let Some(u) = w.bench_unit_mut(id) {
        u.enh.regen_per_tick = 0;
    }
    w.script_kill_unit(id, None, None);
}

/// Kills `unit` in a bench world and records what the renderer plays.
pub fn measure(
    cat: &Catalog,
    living: &crate::render_prep::LivingBattlefield,
    scmap: &crate::scmap::ScMap,
    unit: &str,
) -> Option<Drawn> {
    let (mut w, me) = bench_world(cat, unit)?;
    let mut interp = crate::interp::RenderInterp::default();
    let mut decals = crate::decals::DecalTracker::default();
    let frame = |w: &Skirmish, interp: &mut crate::interp::RenderInterp| {
        interp.sync_world(w);
        interp.set_alpha(1.0);
        let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
        living.begin_frame(w, &alive, interp, scmap, None, 1.0);
    };
    for _ in 0..4 {
        interp.capture_before_step(&w);
        w.step();
        decals.observe(&w);
        frame(&w, &mut interp);
    }
    // Only `unit` dies: units it spawned (XEB0204's pod) leave silently.
    let others: Vec<u32> = w.units().map(|u| u.id).filter(|&id| id != me).collect();
    for id in others {
        w.script_destroy_unit(id);
    }
    super::set_audit(true);
    kill(&mut w, me);
    let mut fired: Vec<Fired> = Vec::new();
    for k in 0..900 {
        interp.capture_before_step(&w);
        w.step();
        decals.observe(&w);
        frame(&w, &mut interp);
        fired.extend(super::take_audit());
        let plan_done = fired.iter().find(|f| f.tag == "plan").and_then(|f| plan_hold(&f.detail));
        if plan_done.is_some_and(|h| k as f32 / 10.0 > h + 1.0) || (k > 20 && fired.is_empty()) {
            break;
        }
    }
    super::set_audit(false);
    let mut d = Drawn::default();
    for f in fired.iter().filter(|f| f.unit == me) {
        match f.tag {
            "plan" => {
                let kv = parse_kv(&f.detail);
                d.class = kv.get("class").and_then(|c| class_from_str(c));
                d.layer = kv.get("layer").and_then(|v| v.parse().ok()).unwrap_or(0);
                d.wreck_at = kv.get("wreck").and_then(|v| v.parse().ok());
                d.falls |= kv.get("falls").is_some_and(|v| v == "true");
                d.clip = kv.get("clip").and_then(|v| {
                    let (i, r) = v.split_once('@')?;
                    Some((i.parse().ok()?, r.parse().ok()?))
                });
            }
            "explosion" => d.explosions.push(f.detail.split(' ').next().unwrap_or("").to_string()),
            "hit" | "hit-offset" => d.hits += 1,
            "missing" => d.missing.push(f.detail.clone()),
            _ => {}
        }
    }
    let marks: Vec<f32> = (crate::decals::DEATH_SCORCH_BASE..crate::decals::KINDS)
        .flat_map(|k| decals.marks[k].iter().map(|m| m.radius * 2.0))
        .collect();
    d.scorch = marks.first().copied();
    Some(d)
}

fn plan_hold(detail: &str) -> Option<f32> {
    parse_kv(detail).get("hold").and_then(|v| v.parse().ok())
}

fn parse_kv(s: &str) -> BTreeMap<String, String> {
    s.split_whitespace().filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn class_from_str(s: &str) -> Option<DeathClass> {
    Some(match s {
        "Mobile" => DeathClass::Mobile,
        "Structure" => DeathClass::Structure,
        "Air" => DeathClass::Air,
        "Sea" => DeathClass::Sea,
        "Sub" => DeathClass::Sub,
        "Commander" => DeathClass::Commander,
        _ => return None,
    })
}

/// A synthetic flat map; `water` puts the sea 6 m over the ground everywhere.
pub fn bench_map(water: bool) -> crate::scmap::ScMap {
    let mut m = crate::ground_audit::synthetic_scmap(0.0);
    if water {
        let floor = crate::scene::sample_scmap_height(&m, 128.0, 128.0);
        m.water.has_water = true;
        m.water.elevation = floor + 6.0;
        m.water.elevation_deep = floor + 3.0;
        m.water.elevation_abyss = floor;
    }
    m
}

/// The parity rows for the FA units of `factions` (or `units`).
pub fn parity(game_dir: &Path, factions: &[&str], units: Option<&[String]>) -> Result<Vec<Row>, String> {
    let cat = Catalog::load(game_dir)?;
    let mut ids: Vec<String> = match units {
        Some(u) => u.to_vec(),
        None => cat
            .types
            .values()
            .filter(|t| {
                let b = t.id.as_bytes();
                b.len() == 7
                    && factions.iter().any(|f| {
                        let p = match *f {
                            "uef" => b'E',
                            "aeon" => b'A',
                            "cybran" => b'R',
                            _ => b'S',
                        };
                        b[1].to_ascii_uppercase() == p
                    })
            })
            .map(|t| t.id.clone())
            .collect(),
    };
    ids.sort();
    let units_scd = crate::scd::gamedata_dir(game_dir).join("units.scd");
    let lc: std::collections::BTreeSet<String> = ids.iter().map(|i| i.to_ascii_lowercase()).collect();
    let raw = crate::scd::read_scd_matching(&units_scd, |n| {
        let n = crate::effects::norm_asset_path(n);
        let mut parts = n.split('/');
        parts.next() == Some("units")
            && parts.next().is_some_and(|d| lc.contains(d))
            && (n.ends_with("_unit.bp") || n.ends_with("_script.lua"))
    })
    .map_err(|e| format!("{}: {e}", units_scd.display()))?;
    let names: std::collections::BTreeSet<String> = crate::scd::list_scd(&units_scd)
        .map_err(|e| format!("{}: {e}", units_scd.display()))?
        .into_iter()
        .map(|e| crate::effects::norm_asset_path(&e.name))
        .collect();
    let exists = |p: &str| names.contains(p);
    let mut bps: BTreeMap<String, Value> = BTreeMap::new();
    let mut scripts: BTreeMap<String, String> = BTreeMap::new();
    for (path, bytes) in raw {
        let n = crate::effects::norm_asset_path(&path);
        let uid = n.split('/').nth(1).unwrap_or("").to_ascii_uppercase();
        let text = String::from_utf8_lossy(&bytes).to_string();
        if n.ends_with("_unit.bp") {
            if let Ok(v) = crate::blueprint::parse_blueprint(&text) {
                bps.insert(uid, v);
            }
        } else {
            scripts.insert(uid, text);
        }
    }
    let living = crate::render_prep::LivingBattlefield::load(Some(game_dir), &cat);
    let (land, sea) = (bench_map(false), bench_map(true));
    let mut rows = Vec::new();
    for id in &ids {
        let Some(bp) = bps.get(id) else { continue };
        let fa = fa_death(id, bp, scripts.get(id).map_or("", String::as_str), &exists);
        // A construction egg hatches the moment it is complete (sim and FA): it never dies as
        // itself in a bench world.
        if fa.base.contains("ConstructionEgg") {
            continue;
        }
        let naval = matches!(fa.class, DeathClass::Sea | DeathClass::Sub);
        let Some(drawn) = measure(&cat, &living, if naval { &sea } else { &land }, id) else { continue };
        let clip_len = drawn.clip.and_then(|(i, _)| living.death_clip_lens(id).get(i).copied());
        let verdict = verdict(&fa, &drawn, clip_len);
        rows.push(Row { fa, drawn, verdict });
    }
    Ok(rows)
}

pub fn format_rows(rows: &[Row]) -> String {
    let mut o = String::new();
    o.push_str("unit    | FA base class          | class      | SizeX | FA set | clips | drawn: explosions | hits | clip@rate | wreck s | scorch m | verdict\n");
    for r in rows {
        let d = &r.drawn;
        o.push_str(&format!(
            "{:<7} | {:<22} | {:<10} | {:>5.2} | {:<6} | {:>5} | {:<17} | {:>4} | {:<9} | {:>7} | {:>8} | {}\n",
            r.fa.unit,
            r.fa.base,
            format!("{:?}", r.fa.class),
            r.fa.size_x,
            match SizeClass::of(xz_radius(r.fa.size)) {
                SizeClass::Small => "Sml01",
                SizeClass::Medium => "Med01",
                SizeClass::Large => "Lrg01",
            },
            r.fa.anims.len(),
            if d.falls { "falls".to_string() } else { d.explosions.len().to_string() },
            d.hits,
            d.clip.map_or("-".into(), |(i, rt)| format!("{i}@{rt:.2}")),
            d.wreck_at.map_or("-".into(), |w| format!("{w:.2}")),
            d.scorch.map_or("-".into(), |s| format!("{s:.2}")),
            r.verdict.as_deref().unwrap_or("within"),
        ));
    }
    let red = rows.iter().filter(|r| r.verdict.is_some()).count();
    o.push_str(&format!("{} of {} rows within\n", rows.len() - red, rows.len()));
    o
}

fn flag(args: &[String], k: &str) -> Option<String> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned()
}

fn game_dir_arg(args: &[String]) -> PathBuf {
    (3..args.len())
        .find(|&i| !args[i].starts_with("--") && !args[i - 1].starts_with("--"))
        .map(|i| PathBuf::from(&args[i]))
        .unwrap_or_else(crate::scd::default_game_dir)
}

fn cmd_parity(args: &[String]) -> Result<(), String> {
    let game_dir = game_dir_arg(args);
    let fac = flag(args, "--faction").unwrap_or_else(|| "uef,aeon,cybran,seraphim".into()).to_ascii_lowercase();
    let factions: Vec<&str> = fac.split(',').map(str::trim).collect();
    let units: Option<Vec<String>> = flag(args, "--units")
        .map(|s| s.split(',').map(|t| t.trim().to_ascii_uppercase()).filter(|t| !t.is_empty()).collect());
    let rows = parity(&game_dir, &factions, units.as_deref())?;
    let text = format_rows(&rows);
    print!("{text}");
    if let Some(out) = flag(args, "--out") {
        std::fs::write(&out, &text).map_err(|e| format!("{out}: {e}"))?;
    }
    if args.iter().any(|a| a == "--check") && rows.iter().any(|r| r.verdict.is_some()) {
        return Err("death-fx parity: red rows".into());
    }
    Ok(())
}

/// Peak live particles and evictions of `n` deaths of `units` (cycled) at once, 12 m apart, on
/// `budgets` (CPU pool), over `secs`.
pub fn peak_particles(
    living: &crate::render_prep::LivingBattlefield,
    units: &[String],
    n: usize,
    secs: f32,
    budgets: crate::vfx::PoolBudgets,
) -> (usize, u64, usize) {
    let lib = living.effect_library();
    let mut vfx = crate::vfx::VfxSystem::with_backend(false, budgets);
    let mut runs = Vec::new();
    for k in 0..n {
        let id = &units[k % units.len()];
        let Some(spec) = living.death_spec(id) else { continue };
        let ctx = super::DeathCtx {
            unit_id: 1000 + k as u32,
            pos: [(k % 10) as f32 * 12.0, 0.0, (k / 10) as f32 * 12.0],
            yaw: 0.0,
            layer: super::layer::LAND,
            radius: 1.0,
            clip_secs: living.death_clip_lens(id),
            bones: Vec::new(),
            scale: 1.0,
        };
        let plan = super::plan(&spec, &ctx);
        runs.push(super::DeathRun::new(&plan, &spec, &ctx));
    }
    let ground = |_: f32, _: f32| 0.0;
    let (mut peak, mut t) = (0usize, 0.0);
    while t < secs {
        for r in &mut runs {
            r.advance(0.1, &ground, &mut vfx, lib);
        }
        vfx.step(0.1);
        peak = peak.max(vfx.active_count());
        t += 0.1;
    }
    (peak, vfx.stats().evicted, runs.len())
}

fn cmd_budget(args: &[String]) -> Result<(), String> {
    let game_dir = game_dir_arg(args);
    let cat = Catalog::load(&game_dir)?;
    let living = crate::render_prep::LivingBattlefield::load(Some(&game_dir), &cat);
    let lib = living.effect_library();
    let missing: Vec<&str> = super::FA_EMITTERS.iter().copied().filter(|n| lib.nuke_emitter(n).is_none()).collect();
    let untextured: Vec<&str> = super::FA_EMITTERS
        .iter()
        .copied()
        .filter(|n| lib.nuke_emitter(n).is_some_and(|e| !e.has_texture || e.tex_layer == 0))
        .collect();
    println!(
        "FA death emitters: {} listed, {} not loaded {missing:?}, {} without a texture layer {untextured:?}",
        super::FA_EMITTERS.len(),
        missing.len(),
        untextured.len()
    );
    let mix: Vec<String> = ["UEL0201", "URL0303", "UAL0201", "XSL0303", "UEB1101", "URL0107", "UAL0303", "XSL0201"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    use crate::vfx::PoolBudgets;
    println!(
        "deaths | units         | GPU pool: peak live | evicted | CPU fallback: peak live | evicted   (burst budgets {} / {})",
        PoolBudgets::GPU.0[0],
        PoolBudgets::CPU.0[0]
    );
    for (n, set) in [
        (1usize, vec!["UEL0201".to_string()]),
        (10, mix.clone()),
        (100, mix.clone()),
        (100, vec!["UEL0201".to_string()]),
        (1, vec!["URL0402".to_string()]),
        (1, vec!["UEB1301".to_string()]),
    ] {
        let (peak, ev, ran) = peak_particles(&living, &set, n, 30.0, PoolBudgets::GPU);
        let (cpeak, cev, _) = peak_particles(&living, &set, n, 30.0, PoolBudgets::CPU);
        println!(
            "{ran:>6} | {:<13} | {peak:>19} | {ev:>7} | {cpeak:>23} | {cev:>7}",
            if set.len() > 1 { "mixed 8" } else { set[0].as_str() }
        );
    }
    Ok(())
}

/// Frames of `units` dying side by side (the real renderer; FA art, keep them out of git).
fn cmd_snapshot(args: &[String]) -> Result<(), String> {
    // A fresh GPU pool per snapshot would only hold the spawns since the last one; the CPU pool
    // lives in the shared renderer (see `nuke-fx snapshot`).
    // SAFETY: set before any thread of this command starts; the CLI reads it on this thread.
    unsafe {
        std::env::set_var("FARUST_PARTICLES", "cpu");
        std::env::set_var("FARUST_CPU_PARTICLES", "131072");
    }
    let game_dir = game_dir_arg(args);
    let units: Vec<String> = flag(args, "--units")
        .unwrap_or_else(|| "UEL0201".into())
        .split(',')
        .map(|t| t.trim().to_ascii_uppercase())
        .filter(|t| !t.is_empty())
        .collect();
    let out = PathBuf::from(flag(args, "--out").unwrap_or_else(|| "death-fx".into()));
    let tag = flag(args, "--tag").unwrap_or_else(|| if super::enabled() { "after".into() } else { "before".into() });
    let size = flag(args, "--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((640, 400));
    let distance = flag(args, "--distance").and_then(|d| d.parse::<f32>().ok());
    let pitch = flag(args, "--pitch").and_then(|d| d.parse::<f32>().ok()).unwrap_or(1.0);
    let times: Vec<f32> = flag(args, "--times")
        .unwrap_or_else(|| "0.3,1,2,4,8".into())
        .split(',')
        .filter_map(|t| t.trim().parse().ok())
        .collect();
    let map_id = flag(args, "--map").unwrap_or_else(|| "SCMP_001".into());
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let cat = Catalog::load(&game_dir)?;
    let map = crate::skirmish::MapContext::load(&game_dir, &map_id)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), &cat);
    for unit in &units {
        let t = cat.get(unit).ok_or_else(|| format!("unknown unit {unit}"))?;
        let naval = t.domain == crate::flowfield::NavDomain::Naval;
        let centre = if naval || args.iter().any(|a| a == "--water") {
            water_point(&map).ok_or_else(|| format!("{map_id}: no open water"))?
        } else {
            (map.size.0 / 2, map.size.1 / 2)
        };
        let fe = cat.faction_index("uef").unwrap_or(0);
        let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, fe), (1, fe)], 7)?;
        w.set_victory_condition(crate::skirmish::VictoryCondition::Sandbox);
        w.remove_initial_commander(0);
        w.remove_initial_commander(1);
        let me = w.spawn_unit(0, unit, centre).ok_or_else(|| format!("cannot place {unit}"))?;
        if let Some(u) = w.bench_unit_mut(me) {
            u.fire_state = FireState::HoldFire;
        }
        w.rebuild_spatial();
        let dist = distance.unwrap_or_else(|| (t.radius as f32 / SCALE as f32 * 14.0).clamp(22.0, 90.0));
        let interp = crate::interp::RenderInterp::default();
        let decals = std::cell::RefCell::new(crate::decals::DecalTracker::default());
        // The camera follows the unit (aircraft circle), then stays where it died.
        let focus = std::cell::Cell::new(centre);
        let follow = |w: &Skirmish| {
            if let Some(u) = w.unit(me).filter(|u| u.alive) {
                focus.set((u.pos.x, u.pos.y));
            }
        };
        let snap = |w: &Skirmish, path: &Path| -> Result<(), String> {
            let mut s = crate::play::PlaySession::new(w.clone(), 0, false, 1);
            *s.decals.borrow_mut() = decals.borrow().clone();
            s.ais.clear();
            s.selected.clear();
            s.fog_of_war = false;
            let aspect = size.0 as f32 / size.1 as f32;
            let mut cam = crate::play::initial_army_camera(&s.world, &map.scmap, 0, aspect);
            let at = focus.get();
            let (cx, cz) = (at.0 as f32 / SCALE as f32, at.1 as f32 / SCALE as f32);
            cam.target = [cx, crate::play::sample_terrain_y(&map.scmap, cx, cz), cz];
            cam.distance = dist;
            cam.pitch = pitch;
            cam.yaw = 0.6;
            cam.min_distance = cam.min_distance.min(dist);
            cam.max_distance = cam.max_distance.max(dist);
            crate::play::render_skirmish_snapshot_fixed(
                Some(&game_dir),
                &s,
                &map,
                &meshes,
                size.0,
                size.1,
                path,
                Some(cam),
                Some(1.0),
            )
            .map(|_| ())
        };
        let tick_living = |w: &Skirmish| {
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            meshes.living.begin_frame(w, &alive, &interp, &map.scmap, None, 1.0);
        };
        for _ in 0..30 {
            w.step();
            if let Some(u) = w.bench_unit_mut(me) {
                u.fire_state = FireState::HoldFire;
            }
            tick_living(&w);
            follow(&w);
            decals.borrow_mut().observe(&w);
        }
        let mut frames = Vec::new();
        let p0 = out.join(format!("{unit}_{tag}_alive.png"));
        snap(&w, &p0)?;
        frames.push(p0);
        kill(&mut w, me);
        let mut k = 0u32;
        for &ts in &times {
            let until = (ts * 10.0).round() as u32;
            while k < until {
                w.step();
                tick_living(&w);
                follow(&w);
                decals.borrow_mut().observe(&w);
                k += 1;
            }
            let p = out.join(format!("{unit}_{tag}_t{:03}.png", (ts * 10.0) as u32));
            snap(&w, &p)?;
            frames.push(p);
        }
        let strip = out.join(format!("{unit}_{tag}.png"));
        crate::weapon_fire::compose(&frames, &strip)?;
        for p in &frames {
            let _ = std::fs::remove_file(p);
        }
        println!("{} ({unit}: alive, then {times:?} s after the kill)", strip.display());
    }
    Ok(())
}

/// Open water nearest the map centre (at least 6 m deep around it).
fn water_point(map: &crate::skirmish::MapContext) -> Option<(i64, i64)> {
    let w = &map.scmap.water;
    if !w.has_water {
        return None;
    }
    let (sx, sz) = (map.size.0 as f32 / SCALE as f32, map.size.1 as f32 / SCALE as f32);
    let deep = |x: f32, z: f32| crate::scene::sample_terrain_mesh_height(&map.scmap, x, z) < w.elevation - 6.0;
    let mut best: Option<(f32, (f32, f32))> = None;
    let mut z = 20.0;
    while z < sz - 20.0 {
        let mut x = 20.0;
        while x < sx - 20.0 {
            let ok = [-12.0, 0.0, 12.0].iter().all(|&d| deep(x + d, z) && deep(x, z + d));
            let dd = (x - sx / 2.0).powi(2) + (z - sz / 2.0).powi(2);
            if ok && best.is_none_or(|b| dd < b.0) {
                best = Some((dd, (x, z)));
            }
            x += 8.0;
        }
        z += 8.0;
    }
    best.map(|(_, (x, z))| ((x * SCALE as f32) as i64, (z * SCALE as f32) as i64))
}

/// `farust death-fx parity|budget|snapshot ...` (see the module docs).
pub fn cmd(args: &[String]) -> Result<(), String> {
    match args.get(2).map(String::as_str) {
        Some("parity") => cmd_parity(args),
        Some("budget") => cmd_budget(args),
        Some("snapshot") => cmd_snapshot(args),
        _ => Err("usage: farust death-fx parity [GAME_DIR] [--faction F,..] [--units A,B] [--out FILE] [--check] \
                  | death-fx budget [GAME_DIR] | death-fx snapshot [GAME_DIR] [--units A,B] [--times 0.3,1,2,4,8] \
                  [--out DIR] [--tag T] [--size WxH] [--distance M] [--water]"
            .into()),
    }
}
