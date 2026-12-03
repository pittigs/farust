//! Phase 91: per-system sim profiler and the CI ticks/s regression gate.
//!
//! * `farust sim-profile` runs a fixed headless battle on the synthetic map (no Forged
//!   Alliance data: [`crate::perf_cmds::synthetic_probe_map_and_catalog`]) — two armies of
//!   tanks attack-moving into each other while a [`ScriptedAi`] plays each side — and reports
//!   ticks/s plus the per-system cost from the [`crate::profiler`] spans that wrap every sim
//!   system (`sim.movement`, `sim.weapons`, `sim.economy`, `astar.find_path`,
//!   `ai.decide`, …) as JSON (`farust-sim-profile-1`). Single-threaded on purpose (no worker
//!   pool): less scheduler noise on shared CI machines. The final state hash is part of the
//!   output, so a profile run doubles as a determinism check.
//! * `farust perf-gate --base A.json.. --head B.json.. [--max-regression 10]` compares the
//!   median ticks/s of the two sides and fails when the head is more than the threshold
//!   slower. CI machines differ wildly in speed, so the gate is **relative**: CI builds the
//!   base commit and the head commit in the same job and runs both binaries interleaved on
//!   the same machine (`scripts/perf-gate.sh`); there is no checked-in absolute number.
//! * `--inject-slowdown SPAN=PCT` (see [`crate::profiler::set_thread_slowdown`]) makes one
//!   span artificially slower without touching the sim, to prove the gate trips.

use std::path::Path;
use std::time::Instant;

use crate::perf_cmds;
use crate::profiler;
use crate::replay::{Replay, ReplayRecorder};
use crate::sim::{self, SCALE};
use crate::skirmish::{ArmyId, ArmySetup, Catalog, Command, MapContext, Skirmish};
use crate::skirmish_ai::ScriptedAi;

/// Map id of the synthetic map (replays recorded on it re-simulate without game data).
pub const SYNTH_MAP_ID: &str = "SYNTH_PROBE";
pub const PROFILE_FORMAT: &str = "farust-sim-profile-1";
/// Default gate threshold: fail on a > 10 % ticks/s regression.
pub const DEFAULT_MAX_REGRESSION_PCT: f64 = 10.0;

pub fn synthetic_map_and_catalog() -> (MapContext, Catalog) {
    perf_cmds::synthetic_probe_map_and_catalog()
}

fn synthetic_setups(map: &MapContext) -> Vec<ArmySetup> {
    vec![
        ArmySetup { name: "Player".into(), faction: 0, start: map.starts[0].1, team: 0 },
        ArmySetup { name: "Enemy".into(), faction: 1, start: map.starts[1].1, team: 1 },
    ]
}

/// Records an AI-vs-AI match on the synthetic map as a replay (every command applied, 300-tick
/// checkpoints, final hash). `inject(world, tick)` may add extra commands at any tick (issued
/// after the AIs'), which is how `desync-bisect --demo` builds two logs that differ by one
/// command.
pub fn record_ai_match(
    ticks: u64,
    mut inject: impl FnMut(&Skirmish, u64) -> Result<Vec<(ArmyId, Command)>, String>,
) -> Result<Replay, String> {
    let (map, catalog) = synthetic_map_and_catalog();
    let mut rec = ReplayRecorder::new(SYNTH_MAP_ID, sim::DEFAULT_SEED, synthetic_setups(&map));
    let mut world = rec.header().build_world(catalog, &map, "synthetic match")?;
    let mut ais = [ScriptedAi::new(0), ScriptedAi::new(1)];
    while world.tick() < ticks && world.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut world);
        }
        let t = world.tick();
        for (a, c) in inject(&world, t)? {
            world.issue(a, c);
        }
        for (a, c) in world.pending_view() {
            rec.record(t, *a, c);
        }
        world.step();
        rec.maybe_checkpoint(world.tick(), world.state_hash());
    }
    Ok(rec.finish(world.tick(), world.state_hash()))
}

/// Profile scenario parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileConfig {
    pub units_per_army: usize,
    pub ticks: u64,
    pub seed: u64,
}

impl Default for ProfileConfig {
    fn default() -> Self {
        Self { units_per_army: 400, ticks: 1200, seed: sim::DEFAULT_SEED }
    }
}

/// The fixed profile battle at tick 0: both commanders plus `units_per_army` tanks per side
/// in a block ~50 units from the map centre, attack-moving at the enemy base in 8 squads.
pub fn build_profile_world(cfg: &ProfileConfig) -> Result<Skirmish, String> {
    let (map, catalog) = synthetic_map_and_catalog();
    let mut w =
        Skirmish::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &synthetic_setups(&map), cfg.seed)?;
    w.attach_map(&map);
    let centre = (map.size.0 / 2, map.size.1 / 2);
    let cols = (cfg.units_per_army as f64).sqrt().ceil().max(1.0) as i64;
    for army in 0..2u8 {
        let sign = if army == 0 { -1 } else { 1 };
        let anchor = (centre.0 + sign * 50 * SCALE, centre.1 + sign * 50 * SCALE);
        let tank = if army == 0 { "S0TNK" } else { "S1TNK" };
        let mut ids = Vec::with_capacity(cfg.units_per_army);
        for i in 0..cfg.units_per_army as i64 {
            let ox = ((i % cols) - cols / 2) * 3 * SCALE;
            let oy = ((i / cols) - cols / 2) * 3 * SCALE;
            if let Some(id) = w.spawn_unit(army, tank, (anchor.0 + sign * ox, anchor.1 + sign * oy)) {
                ids.push(id);
            }
        }
        let goal = map.starts[1 - army as usize].1;
        for squad in ids.chunks(ids.len().div_ceil(8).max(1)) {
            w.issue(army, Command::AttackMove { units: squad.to_vec(), x: goal.0, y: goal.1, queue: false });
        }
    }
    w.rebuild_spatial();
    Ok(w)
}

/// One timed run.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileRun {
    pub ticks: u64,
    pub wall_ms: f64,
    pub ticks_per_sec: f64,
    pub hash: u64,
    /// Workload sanity: units alive, shots fired and kills at the end.
    pub units_alive: usize,
    pub shots_fired: u64,
    pub kills: u64,
    /// `(span, total ms, calls)` over the run.
    pub systems: Vec<(String, f64, u64)>,
}

/// Runs the profile battle once on this thread with the profiler recording (and the
/// optional injected slowdown). Resets the global profiler totals.
pub fn run_profile_once(cfg: &ProfileConfig, slowdown: Option<(&str, u32)>) -> Result<ProfileRun, String> {
    let mut world = build_profile_world(cfg)?;
    let mut ais = [ScriptedAi::new(0), ScriptedAi::new(1)];
    let was = profiler::enabled();
    profiler::set_enabled(true);
    profiler::reset();
    profiler::set_thread_slowdown(slowdown);
    let t0 = Instant::now();
    while world.tick() < cfg.ticks && world.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut world);
        }
        world.step();
    }
    let wall = t0.elapsed().as_secs_f64();
    profiler::set_thread_slowdown(None);
    profiler::end_frame(None);
    let (spans, _) = profiler::totals();
    profiler::set_enabled(was);
    let ticks = world.tick();
    Ok(ProfileRun {
        ticks,
        wall_ms: wall * 1000.0,
        ticks_per_sec: ticks as f64 / wall.max(1e-9),
        hash: world.state_hash(),
        units_alive: world.units().count(),
        shots_fired: world.shots_fired(),
        kills: world.kills(),
        systems: spans.into_iter().map(|(n, s)| (n.to_string(), s.total_ms, s.calls)).collect(),
    })
}

pub fn median(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 }
}

/// A profile result as written to / read from JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileSummary {
    pub units_per_army: usize,
    pub ticks: u64,
    pub hash: String,
    /// `units_alive / shots_fired / kills` at the end (workload sanity).
    pub workload: String,
    pub run_ticks_per_sec: Vec<f64>,
    pub ticks_per_sec: f64,
    /// `(span, median ms per tick, median calls per tick)`, heaviest first.
    pub systems: Vec<(String, f64, f64)>,
    pub inject: Option<String>,
}

pub fn summarize(cfg: &ProfileConfig, runs: &[ProfileRun], inject: Option<String>) -> Result<ProfileSummary, String> {
    let first = runs.first().ok_or("no profile runs")?;
    if let Some(r) = runs.iter().find(|r| r.hash != first.hash || r.ticks != first.ticks) {
        return Err(format!(
            "sim-profile determinism failure: run hashes {:016x}@{} vs {:016x}@{}",
            first.hash, first.ticks, r.hash, r.ticks
        ));
    }
    let mut names: Vec<String> = Vec::new();
    for r in runs {
        for (n, _, _) in &r.systems {
            if !names.contains(n) {
                names.push(n.clone());
            }
        }
    }
    let per = first.ticks.max(1) as f64;
    let mut systems: Vec<(String, f64, f64)> = names
        .into_iter()
        .map(|n| {
            let ms: Vec<f64> =
                runs.iter().map(|r| r.systems.iter().find(|s| s.0 == n).map_or(0.0, |s| s.1) / per).collect();
            let calls: Vec<f64> =
                runs.iter().map(|r| r.systems.iter().find(|s| s.0 == n).map_or(0.0, |s| s.2 as f64) / per).collect();
            (n, median(&ms), median(&calls))
        })
        .collect();
    systems.sort_by(|a, b| b.1.total_cmp(&a.1));
    let tps: Vec<f64> = runs.iter().map(|r| r.ticks_per_sec).collect();
    Ok(ProfileSummary {
        units_per_army: cfg.units_per_army,
        ticks: first.ticks,
        hash: format!("{:016x}", first.hash),
        workload: format!("units_alive={} shots_fired={} kills={}", first.units_alive, first.shots_fired, first.kills),
        ticks_per_sec: median(&tps),
        run_ticks_per_sec: tps,
        systems,
        inject,
    })
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn summary_to_json(s: &ProfileSummary) -> String {
    let tick_ms = s.systems.iter().find(|x| x.0 == "sim.tick").map_or(0.0, |x| x.1);
    let systems: Vec<String> = s
        .systems
        .iter()
        .map(|(n, ms, calls)| {
            let share = if tick_ms > 0.0 { ms / tick_ms * 100.0 } else { 0.0 };
            format!(
                "{{\"name\":{},\"ms_per_tick\":{ms:.6},\"calls_per_tick\":{calls:.3},\"pct_of_tick\":{share:.2}}}",
                json_str(n)
            )
        })
        .collect();
    let runs: Vec<String> = s.run_ticks_per_sec.iter().map(|v| format!("{v:.3}")).collect();
    format!(
        "{{\"format\":\"{PROFILE_FORMAT}\",\"scenario\":\"synthetic-battle\",\"map\":\"{SYNTH_MAP_ID}\",\
         \"units_per_army\":{},\"ticks\":{},\"threads\":1,\"hash\":\"{}\",\"workload\":{},\"ticks_per_sec\":{:.3},\
         \"run_ticks_per_sec\":[{}],\"inject_slowdown\":{},\"systems\":[{}]}}",
        s.units_per_army,
        s.ticks,
        s.hash,
        json_str(&s.workload),
        s.ticks_per_sec,
        runs.join(","),
        s.inject.as_deref().map(json_str).unwrap_or_else(|| "null".into()),
        systems.join(",")
    )
}

// ---------------------------------------------------------------------------
// Minimal JSON reader (only what the profile format needs)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(kv) => kv.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => &[],
        }
    }

    pub fn parse(text: &str) -> Result<Json, String> {
        let b = text.as_bytes();
        let mut i = 0;
        let v = parse_value(b, &mut i, 0)?;
        skip_ws(b, &mut i);
        if i != b.len() {
            return Err(format!("trailing data at byte {i}"));
        }
        Ok(v)
    }
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && b[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

fn parse_value(b: &[u8], i: &mut usize, depth: usize) -> Result<Json, String> {
    if depth > 64 {
        return Err("JSON nested too deeply".into());
    }
    skip_ws(b, i);
    let c = *b.get(*i).ok_or("unexpected end of JSON")?;
    match c {
        b'{' => {
            *i += 1;
            let mut kv = Vec::new();
            skip_ws(b, i);
            if b.get(*i) == Some(&b'}') {
                *i += 1;
                return Ok(Json::Obj(kv));
            }
            loop {
                skip_ws(b, i);
                let Json::Str(k) = parse_value(b, i, depth + 1)? else {
                    return Err(format!("expected object key at byte {i}"));
                };
                skip_ws(b, i);
                if b.get(*i) != Some(&b':') {
                    return Err(format!("expected ':' at byte {i}"));
                }
                *i += 1;
                kv.push((k, parse_value(b, i, depth + 1)?));
                skip_ws(b, i);
                match b.get(*i) {
                    Some(b',') => *i += 1,
                    Some(b'}') => {
                        *i += 1;
                        return Ok(Json::Obj(kv));
                    }
                    _ => return Err(format!("expected ',' or '}}' at byte {i}")),
                }
            }
        }
        b'[' => {
            *i += 1;
            let mut a = Vec::new();
            skip_ws(b, i);
            if b.get(*i) == Some(&b']') {
                *i += 1;
                return Ok(Json::Arr(a));
            }
            loop {
                a.push(parse_value(b, i, depth + 1)?);
                skip_ws(b, i);
                match b.get(*i) {
                    Some(b',') => *i += 1,
                    Some(b']') => {
                        *i += 1;
                        return Ok(Json::Arr(a));
                    }
                    _ => return Err(format!("expected ',' or ']' at byte {i}")),
                }
            }
        }
        b'"' => {
            *i += 1;
            let mut s = String::new();
            loop {
                let c = *b.get(*i).ok_or("unterminated JSON string")?;
                *i += 1;
                match c {
                    b'"' => return Ok(Json::Str(s)),
                    b'\\' => {
                        let e = *b.get(*i).ok_or("unterminated JSON escape")?;
                        *i += 1;
                        match e {
                            b'n' => s.push('\n'),
                            b't' => s.push('\t'),
                            b'r' => s.push('\r'),
                            b'u' => {
                                let hex = b.get(*i..*i + 4).ok_or("short \\u escape")?;
                                let cp = u32::from_str_radix(std::str::from_utf8(hex).map_err(|e| e.to_string())?, 16)
                                    .map_err(|e| e.to_string())?;
                                s.push(char::from_u32(cp).unwrap_or('?'));
                                *i += 4;
                            }
                            other => s.push(other as char),
                        }
                    }
                    _ => {
                        // Copy the whole UTF-8 sequence.
                        let start = *i - 1;
                        let mut end = *i;
                        while end < b.len() && (b[end] & 0xC0) == 0x80 {
                            end += 1;
                        }
                        s.push_str(std::str::from_utf8(&b[start..end]).map_err(|e| e.to_string())?);
                        *i = end;
                    }
                }
            }
        }
        b't' if b[*i..].starts_with(b"true") => {
            *i += 4;
            Ok(Json::Bool(true))
        }
        b'f' if b[*i..].starts_with(b"false") => {
            *i += 5;
            Ok(Json::Bool(false))
        }
        b'n' if b[*i..].starts_with(b"null") => {
            *i += 4;
            Ok(Json::Null)
        }
        _ => {
            let start = *i;
            while *i < b.len() && matches!(b[*i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                *i += 1;
            }
            let t = std::str::from_utf8(&b[start..*i]).map_err(|e| e.to_string())?;
            t.parse::<f64>().map(Json::Num).map_err(|_| format!("bad JSON value at byte {start}"))
        }
    }
}

pub fn summary_from_json(text: &str) -> Result<ProfileSummary, String> {
    let j = Json::parse(text.trim())?;
    if j.get("format").and_then(Json::str) != Some(PROFILE_FORMAT) {
        return Err(format!("not a {PROFILE_FORMAT} file"));
    }
    let num = |k: &str| j.get(k).and_then(Json::num).ok_or_else(|| format!("profile JSON: missing '{k}'"));
    Ok(ProfileSummary {
        units_per_army: num("units_per_army")? as usize,
        ticks: num("ticks")? as u64,
        hash: j.get("hash").and_then(Json::str).unwrap_or_default().to_string(),
        workload: j.get("workload").and_then(Json::str).unwrap_or_default().to_string(),
        run_ticks_per_sec: j
            .get("run_ticks_per_sec")
            .map(|a| a.arr().iter().filter_map(Json::num).collect())
            .unwrap_or_default(),
        ticks_per_sec: num("ticks_per_sec")?,
        systems: j
            .get("systems")
            .map(|a| {
                a.arr()
                    .iter()
                    .filter_map(|s| {
                        Some((
                            s.get("name")?.str()?.to_string(),
                            s.get("ms_per_tick")?.num()?,
                            s.get("calls_per_tick").and_then(Json::num).unwrap_or(0.0),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default(),
        inject: j.get("inject_slowdown").and_then(Json::str).map(str::to_string),
    })
}

// ---------------------------------------------------------------------------
// Gate
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct GateResult {
    pub base_tps: f64,
    pub head_tps: f64,
    /// `(head / base − 1) × 100`: negative = slower.
    pub change_pct: f64,
    pub max_regression_pct: f64,
    pub pass: bool,
    pub base_samples: usize,
    pub head_samples: usize,
    pub same_workload: bool,
    /// `(span, base ms/tick, head ms/tick)` for spans of either side, heaviest head first.
    pub systems: Vec<(String, Option<f64>, Option<f64>)>,
}

/// Compares pooled per-run ticks/s medians of `base` and `head`.
pub fn gate(base: &[ProfileSummary], head: &[ProfileSummary], max_regression_pct: f64) -> Result<GateResult, String> {
    let pool = |v: &[ProfileSummary]| -> Vec<f64> {
        v.iter()
            .flat_map(
                |s| if s.run_ticks_per_sec.is_empty() { vec![s.ticks_per_sec] } else { s.run_ticks_per_sec.clone() },
            )
            .collect()
    };
    let (bs, hs) = (pool(base), pool(head));
    if bs.is_empty() || hs.is_empty() {
        return Err("perf-gate needs at least one base and one head profile".into());
    }
    let (base_tps, head_tps) = (median(&bs), median(&hs));
    if base_tps <= 0.0 {
        return Err("base profile has no ticks/s".into());
    }
    let change_pct = (head_tps / base_tps - 1.0) * 100.0;
    let same_workload = base.iter().chain(head).all(|s| {
        (s.units_per_army, s.ticks, s.hash.as_str()) == (base[0].units_per_army, base[0].ticks, base[0].hash.as_str())
    });
    let sys_median = |v: &[ProfileSummary], name: &str| -> Option<f64> {
        let ms: Vec<f64> = v.iter().filter_map(|s| s.systems.iter().find(|x| x.0 == name).map(|x| x.1)).collect();
        (!ms.is_empty()).then(|| median(&ms))
    };
    let mut names: Vec<String> = Vec::new();
    for s in head.iter().chain(base) {
        for (n, _, _) in &s.systems {
            if !names.contains(n) {
                names.push(n.clone());
            }
        }
    }
    let mut systems: Vec<(String, Option<f64>, Option<f64>)> =
        names.into_iter().map(|n| (n.clone(), sys_median(base, &n), sys_median(head, &n))).collect();
    systems.sort_by(|a, b| b.2.unwrap_or(0.0).total_cmp(&a.2.unwrap_or(0.0)));
    Ok(GateResult {
        base_tps,
        head_tps,
        change_pct,
        max_regression_pct,
        pass: change_pct >= -max_regression_pct,
        base_samples: bs.len(),
        head_samples: hs.len(),
        same_workload,
        systems,
    })
}

pub fn format_gate(g: &GateResult) -> String {
    let mut s = format!(
        "perf gate: base {:.1} ticks/s ({} runs) -> head {:.1} ticks/s ({} runs): {:+.1}% (limit -{:.0}%) => {}\n",
        g.base_tps,
        g.base_samples,
        g.head_tps,
        g.head_samples,
        g.change_pct,
        g.max_regression_pct,
        if g.pass { "PASS" } else { "FAIL: ticks/s regression" }
    );
    if !g.same_workload {
        s.push_str("note: base and head simulate a different workload (scenario, tick count or final hash differ): the sim rules changed\n");
    }
    s.push_str(&format!("{:<22} {:>12} {:>12} {:>9}\n", "span (ms/tick)", "base", "head", "change"));
    for (n, b, h) in &g.systems {
        let f = |v: &Option<f64>| v.map(|x| format!("{x:.4}")).unwrap_or_else(|| "-".into());
        let ch = match (b, h) {
            (Some(b), Some(h)) if *b > 0.0 => format!("{:+.1}%", (h / b - 1.0) * 100.0),
            _ => "-".into(),
        };
        s.push_str(&format!("{n:<22} {:>12} {:>12} {ch:>9}\n", f(b), f(h)));
    }
    s
}

fn gate_json(g: &GateResult) -> String {
    format!(
        "{{\"format\":\"farust-perf-gate-1\",\"base_ticks_per_sec\":{:.3},\"head_ticks_per_sec\":{:.3},\"change_pct\":{:.3},\
         \"max_regression_pct\":{},\"pass\":{},\"base_runs\":{},\"head_runs\":{},\"same_workload\":{}}}",
        g.base_tps,
        g.head_tps,
        g.change_pct,
        g.max_regression_pct,
        g.pass,
        g.base_samples,
        g.head_samples,
        g.same_workload
    )
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

fn flag<'a>(args: &'a [String], f: &str) -> Option<&'a str> {
    args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn parse_slowdown(spec: &str) -> Result<(String, u32), String> {
    let (name, pct) =
        spec.split_once('=').ok_or_else(|| format!("--inject-slowdown expects SPAN=PCT, got '{spec}'"))?;
    let pct =
        pct.trim_end_matches('%').parse::<u32>().map_err(|_| format!("--inject-slowdown: bad percent '{pct}'"))?;
    Ok((name.to_string(), pct))
}

const PROFILE_USAGE: &str = "usage: farust sim-profile [--units N] [--ticks T] [--runs R] [--seed S] [--json] [--out FILE] [--inject-slowdown SPAN=PCT]";

pub fn cmd_sim_profile(args: &[String]) -> Result<(), String> {
    let num = |f: &str| -> Result<Option<u64>, String> {
        flag(args, f)
            .map(|v| v.parse::<u64>().map_err(|_| format!("{f}: invalid number '{v}'\n{PROFILE_USAGE}")))
            .transpose()
    };
    let d = ProfileConfig::default();
    let cfg = ProfileConfig {
        units_per_army: num("--units")?.map_or(d.units_per_army, |v| v as usize).clamp(1, 8192),
        ticks: num("--ticks")?.unwrap_or(d.ticks).clamp(1, sim::MAX_TICKS),
        seed: num("--seed")?.unwrap_or(d.seed),
    };
    let runs = num("--runs")?.unwrap_or(3).clamp(1, 50) as usize;
    let slowdown = flag(args, "--inject-slowdown").map(parse_slowdown).transpose()?;
    // Warm-up (caches, CPU clocks): a short unmeasured run.
    run_profile_once(&ProfileConfig { ticks: cfg.ticks.min(100), ..cfg }, None)?;
    let mut all = Vec::with_capacity(runs);
    for _ in 0..runs {
        all.push(run_profile_once(&cfg, slowdown.as_ref().map(|(n, p)| (n.as_str(), *p)))?);
    }
    let summary = summarize(&cfg, &all, slowdown.as_ref().map(|(n, p)| format!("{n}={p}")))?;
    let text = if args.iter().any(|a| a == "--json") || flag(args, "--out").is_some() {
        summary_to_json(&summary)
    } else {
        let mut s = format!(
            "sim-profile: synthetic battle, {} tanks/army + 2 AIs, {} ticks, {} run(s), 1 thread\n\
             ticks/s: {:.1} (median of {:?})\nfinal hash: {} ({})\n",
            cfg.units_per_army,
            summary.ticks,
            runs,
            summary.ticks_per_sec,
            summary.run_ticks_per_sec.iter().map(|v| (v * 10.0).round() / 10.0).collect::<Vec<_>>(),
            summary.hash,
            summary.workload
        );
        if let Some(i) = &summary.inject {
            s.push_str(&format!("INJECTED SLOWDOWN: {i}\n"));
        }
        s.push_str(&format!("{:<22} {:>12} {:>10}\n", "span", "ms/tick", "calls/tick"));
        for (n, ms, calls) in &summary.systems {
            s.push_str(&format!("{n:<22} {ms:>12.4} {calls:>10.2}\n"));
        }
        s
    };
    match flag(args, "--out") {
        Some(p) => {
            std::fs::write(p, format!("{text}\n")).map_err(|e| format!("failed to write {p}: {e}"))?;
            eprintln!("sim-profile: {:.1} ticks/s, hash {} -> {p}", summary.ticks_per_sec, summary.hash);
        }
        None => println!("{text}"),
    }
    Ok(())
}

const GATE_USAGE: &str =
    "usage: farust perf-gate --base A.json [A2.json ..] --head B.json [B2.json ..] [--max-regression PCT] [--json]";

pub fn cmd_perf_gate(args: &[String]) -> Result<(), String> {
    let mut base = Vec::new();
    let mut head = Vec::new();
    let mut side = 0;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--base" => side = 1,
            "--head" => side = 2,
            "--max-regression" => i += 1,
            "--json" => {}
            p if side == 0 || p.starts_with("--") => return Err(format!("unexpected argument '{p}'\n{GATE_USAGE}")),
            p => {
                let text = std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
                let s = summary_from_json(&text).map_err(|e| format!("{p}: {e}"))?;
                if side == 1 { base.push(s) } else { head.push(s) }
            }
        }
        i += 1;
    }
    let max = flag(args, "--max-regression")
        .map(|v| v.trim_end_matches('%').parse::<f64>().map_err(|_| format!("--max-regression: bad value '{v}'")))
        .transpose()?
        .unwrap_or(DEFAULT_MAX_REGRESSION_PCT);
    let g = gate(&base, &head, max).map_err(|e| format!("{e}\n{GATE_USAGE}"))?;
    if args.iter().any(|a| a == "--json") {
        println!("{}", gate_json(&g));
    } else {
        print!("{}", format_gate(&g));
    }
    if !g.pass {
        // A verdict, not a usage error: no usage dump, just the failure and exit code 1.
        eprintln!(
            "error: perf gate failed: head is {:.1}% slower than base (limit {:.0}%)",
            -g.change_pct, g.max_regression_pct
        );
        std::process::exit(1);
    }
    Ok(())
}

/// Loads a profile summary file (used by tests and scripts).
#[allow(dead_code)]
pub fn load_summary(path: &Path) -> Result<ProfileSummary, String> {
    summary_from_json(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(tps: &[f64], hash: &str) -> ProfileSummary {
        ProfileSummary {
            units_per_army: 10,
            ticks: 100,
            hash: hash.into(),
            workload: String::new(),
            run_ticks_per_sec: tps.to_vec(),
            ticks_per_sec: median(tps),
            systems: vec![("sim.tick".into(), 1.0, 1.0), ("sim.weapons".into(), 0.25, 1.0)],
            inject: None,
        }
    }

    #[test]
    fn gate_passes_noise_and_fails_a_regression_over_ten_percent() {
        let base = [summary(&[100.0, 104.0, 98.0], "aa"), summary(&[101.0, 99.0], "aa")];
        // Noise within ±5 %: pass.
        let g = gate(&base, &[summary(&[96.0, 97.0, 103.0], "aa")], 10.0).unwrap();
        assert!(g.pass && g.same_workload, "{}", format_gate(&g));
        assert!((g.base_tps - 100.0).abs() < 1e-9);
        // 9 % slower: still within the limit; 12 % slower: fail.
        assert!(gate(&base, &[summary(&[91.0, 91.0, 91.0], "aa")], 10.0).unwrap().pass);
        let g = gate(&base, &[summary(&[88.0, 87.0, 89.0], "aa")], 10.0).unwrap();
        assert!(!g.pass, "{}", format_gate(&g));
        assert!((g.change_pct + 12.0).abs() < 1e-9);
        assert!(format_gate(&g).contains("FAIL"));
        // Faster is always fine; a different final hash is flagged, not failed.
        let g = gate(&base, &[summary(&[150.0], "bb")], 10.0).unwrap();
        assert!(g.pass && !g.same_workload);
        assert!(gate(&[], &base, 10.0).is_err());
    }

    #[test]
    fn profile_summary_json_round_trips() {
        let s = summary(&[120.5, 118.25], "0123456789abcdef");
        let back = summary_from_json(&summary_to_json(&s)).unwrap();
        assert_eq!(back.hash, s.hash);
        assert_eq!(back.run_ticks_per_sec, s.run_ticks_per_sec);
        assert_eq!(back.systems.len(), 2);
        assert!((back.ticks_per_sec - s.ticks_per_sec).abs() < 1e-3);
        assert!(summary_from_json("{\"format\":\"x\"}").is_err());
        assert!(Json::parse("{\"a\":[1,2,{\"b\":\"\\u0041é\"}],\"c\":null,\"d\":true}").is_ok());
        assert!(Json::parse("{\"a\":}").is_err());
    }

    /// Exit (gate flavour): an artificial 150 % slowdown of every sim tick drops ticks/s far
    /// below the 10 % limit and the gate fails; the same binary without it passes against
    /// itself. Runs are interleaved and the sim result is unchanged by the injection.
    #[test]
    fn injected_slowdown_trips_the_gate_and_does_not_change_the_sim() {
        let _g = profiler::TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let cfg = ProfileConfig { units_per_army: 40, ticks: 120, seed: 7 };
        let (mut base, mut head, mut slow) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..3 {
            base.push(run_profile_once(&cfg, None).unwrap());
            head.push(run_profile_once(&cfg, None).unwrap());
            slow.push(run_profile_once(&cfg, Some(("sim.tick", 150))).unwrap());
        }
        let b = summarize(&cfg, &base, None).unwrap();
        let s = summarize(&cfg, &slow, Some("sim.tick=150".into())).unwrap();
        assert_eq!(b.hash, s.hash, "the injected slowdown must not change the sim");
        assert!(b.systems.iter().any(|x| x.0 == "sim.movement") && b.systems.iter().any(|x| x.0 == "ai.decide"));
        let g = gate(std::slice::from_ref(&b), std::slice::from_ref(&s), DEFAULT_MAX_REGRESSION_PCT).unwrap();
        assert!(!g.pass, "{}", format_gate(&g));
        // The same build against itself: the gate passes (generous noise margin for a loaded
        // test machine is the limit itself; the medians of interleaved runs are close).
        // Other jobs on a shared machine can stall one side for a whole run, so a noisy
        // self-comparison is retried with fresh interleaved runs before it counts as a failure.
        let h = summarize(&cfg, &head, None).unwrap();
        let mut g = gate(std::slice::from_ref(&b), std::slice::from_ref(&h), 50.0).unwrap();
        for _ in 0..4 {
            if g.pass {
                break;
            }
            let (mut base2, mut head2) = (Vec::new(), Vec::new());
            for _ in 0..3 {
                base2.push(run_profile_once(&cfg, None).unwrap());
                head2.push(run_profile_once(&cfg, None).unwrap());
            }
            let b2 = summarize(&cfg, &base2, None).unwrap();
            let h2 = summarize(&cfg, &head2, None).unwrap();
            g = gate(std::slice::from_ref(&b2), std::slice::from_ref(&h2), 50.0).unwrap();
        }
        assert!(g.pass, "{}", format_gate(&g));
    }
}
