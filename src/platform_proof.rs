//! Phase 114: Cross-platform determinism & lockstep replay-equivalence proof
//! (`farust platform-proof`).
//!
//! Runs zero-FA-data (`FA_PATH=/nonexistent`) deterministic simulation scenarios and
//! loopback-recorded lockstep replay-equivalence checks so CI can verify that Linux
//! (x86_64, ARM64), Windows (x86_64, ARM64), and macOS (ARM64, x86_64) produce
//! bit-identical state hashes at fixed tick checkpoints and stay in sync on every single
//! turn of the same recorded networked match.
//!
//! Note: CI runners cannot open live TCP/UDP sockets between jobs on different OSes. The
//! `record-match` -> `verify-match` pipeline therefore proves **replay-equivalence** (every
//! platform re-executes the exact recorded lockstep command stream and matches every
//! per-turn hash of the live loopback match, proving it would stay in sync as a client in
//! that match). Live cross-machine network play (Phase 157) remains an owner check.

use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcCommand, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::choke_bench::{self, ChokeConfig};
use crate::desync_bisect;
use crate::display::{DISPLAY_PROBE_FORMAT, DisplayProbeReport, meets_min_logical_canvas};
use crate::jobs::WorkerPool;
use crate::net::{
    DEFAULT_INPUT_DELAY, Handshake, LockstepClient, LockstepCore, LockstepHost, PROTOCOL_VERSION, TURN_TICKS,
    TickOutcome, TurnPacket, TurnTransport,
};
use crate::perf_budget::COLD_START_SAMPLE_FORMAT;
use crate::perf_cmds;
use crate::replay::{CHECKPOINT_INTERVAL, HashCheckpoint, Replay, ReplayCommand, ReplayRecorder};
use crate::sha256;
use crate::sim::{self, Order, SCALE, SimWeapon, TICK_HZ, UnitParams, UnitSpawn, World};
use crate::sim_profile::{Json, SYNTH_MAP_ID};
use crate::skirmish::{ArmySetup, Catalog, MapContext, RULES_VERSION, Skirmish};
use crate::skirmish_ai::{Difficulty, ScriptedAi};

pub const PROOF_FORMAT: &str = "farust-platform-proof-1";
pub const RECORDING_MANIFEST_FORMAT: &str = "farust-lockstep-recording-1";
pub const MATCH_VERIFY_FORMAT: &str = "farust-lockstep-verify-1";

/// Map id used for the 3-faction original-content (`content/farust-content`) synthetic map.
pub const SYNTH_CONTENT_MAP_ID: &str = "SYNTH_CONTENT_3P";

const USAGE: &str = "\
usage:
  farust platform-proof run [--threads 1,4] [--golden tests/golden-hashes.txt] [--out FILE] [--json]
  farust platform-proof record-match --out DIR [--ticks 9000] [--content-ticks 9000]
  farust platform-proof verify-match --dir DIR [--threads 1,4] [--out FILE] [--json]
  farust platform-proof compare [--golden FILE] [--proof A.json ...] [--matches M.json ...] [--summary-md FILE]
  farust platform-proof display-probe [--expect-backend wayland|x11|windows|macos|any] [--size WxH] [--timeout-secs 30] [--out FILE]
  farust platform-proof lua-maths [--out FILE]   (hash of the Lua maths probe; --out writes every result)";

// ---------------------------------------------------------------------------
// Data models
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickHash {
    pub tick: u64,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioResult {
    pub name: String,
    pub golden_key: Option<String>,
    pub ticks: u64,
    pub units_alive: usize,
    pub shots_fired: u64,
    pub kills: u64,
    pub checkpoints: Vec<TickHash>,
    pub final_hash: String,
    pub thread_hashes_match: bool,
    pub wall_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProofReport {
    pub label: String,
    pub os: String,
    pub arch: String,
    pub target_env: String,
    pub rules_version: u32,
    pub protocol_version: u32,
    pub threads_checked: Vec<usize>,
    pub scenarios: Vec<ScenarioResult>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedMatchMeta {
    pub name: String,
    pub world_kind: String,
    pub players: usize,
    pub observers: usize,
    pub ticks: u64,
    pub turns: usize,
    pub commands: usize,
    pub final_hash: String,
    pub replay_file: String,
    pub turns_file: String,
    pub replay_sha256: String,
    pub turns_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingManifest {
    pub recorder_label: String,
    pub recorder_os: String,
    pub recorder_arch: String,
    pub recorder_env: String,
    pub rules_version: u32,
    pub protocol_version: u32,
    pub matches: Vec<RecordedMatchMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchVerifyEntry {
    pub name: String,
    pub ticks: u64,
    pub turns_verified: usize,
    pub commands_replayed: usize,
    pub final_hash: String,
    pub matched_recording: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchVerifyReport {
    pub label: String,
    pub os: String,
    pub arch: String,
    pub target_env: String,
    pub rules_version: u32,
    pub protocol_version: u32,
    pub recorder_label: String,
    pub threads_checked: Vec<usize>,
    pub matches: Vec<MatchVerifyEntry>,
}

// ---------------------------------------------------------------------------
// Platform identity & formatting helpers
// ---------------------------------------------------------------------------

pub fn target_env_name() -> &'static str {
    #[cfg(target_env = "musl")]
    {
        "musl"
    }
    #[cfg(target_env = "gnu")]
    {
        "gnu"
    }
    #[cfg(target_env = "msvc")]
    {
        "msvc"
    }
    #[cfg(not(any(target_env = "musl", target_env = "gnu", target_env = "msvc")))]
    {
        "default"
    }
}

pub fn default_platform_label() -> String {
    format!("{}-{}-{}", std::env::consts::OS, std::env::consts::ARCH, target_env_name())
}

fn hex_u64(v: u64) -> String {
    format!("{v:016x}")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let d = sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in d {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn parse_threads_list(spec: Option<&str>) -> Result<Vec<usize>, String> {
    let Some(spec) = spec else {
        return Ok(vec![1, 4]);
    };
    let mut out = Vec::new();
    for tok in spec.split(',').filter(|t| !t.trim().is_empty()) {
        let n = tok.trim().parse::<usize>().map_err(|_| format!("--threads: invalid count '{tok}'"))?.clamp(1, 32);
        if !out.contains(&n) {
            out.push(n);
        }
    }
    if out.is_empty() {
        return Err("--threads list is empty".into());
    }
    Ok(out)
}

fn parse_golden_file(path: &Path) -> Result<(u32, BTreeMap<String, String>), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    parse_golden_text(&text)
}

pub fn parse_golden_text(text: &str) -> Result<(u32, BTreeMap<String, String>), String> {
    let mut rules: Option<u32> = None;
    let mut pins = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        if k == "rules" {
            rules = Some(v.parse::<u32>().map_err(|_| format!("bad rules value '{v}' in golden file"))?);
        } else {
            pins.insert(k.to_string(), v.to_string());
        }
    }
    let rules = rules.ok_or_else(|| "golden file missing `rules = N`".to_string())?;
    Ok((rules, pins))
}

fn content_package_dir() -> Result<PathBuf, String> {
    if let Some(d) = crate::faction::default_content_dir() {
        return Ok(d);
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
    if fallback.is_dir() {
        return Ok(fallback);
    }
    Err("cannot locate content/farust-content directory".into())
}

// ---------------------------------------------------------------------------
// Synthetic zero-FA-data worlds (shared between run, record-match, verify-match)
// ---------------------------------------------------------------------------

/// Builds the 3-faction original-content synthetic map & catalog (`bloom`, `lattice`,
/// `rustborn` from `content/farust-content` on top of `synthetic_fa_roots`, zero FA data).
pub fn build_content_three_factions_map_and_catalog() -> Result<(MapContext, Catalog, Vec<ArmySetup>), String> {
    let content_dir = content_package_dir()?;
    let content_mod =
        crate::mods::Mod::load_dir(&content_dir).map_err(|e| format!("load {}: {e}", content_dir.display()))?;
    let catalog = Catalog::from_roots_with_mods(
        Path::new("/nonexistent"),
        crate::faction::synthetic_fa_roots(),
        std::slice::from_ref(&content_mod),
    )?;
    let (mut map, _) = perf_cmds::synthetic_probe_map_and_catalog();
    map.map_id = SYNTH_CONTENT_MAP_ID.into();
    map.map_name = "Synthetic 3-Faction Content Arena".into();
    map.starts = vec![
        ("ARMY_1".into(), (96 * SCALE, 96 * SCALE)),
        ("ARMY_2".into(), (416 * SCALE, 96 * SCALE)),
        ("ARMY_3".into(), (256 * SCALE, 416 * SCALE)),
    ];
    map.mass_points = vec![
        (76 * SCALE, 96 * SCALE),
        (116 * SCALE, 76 * SCALE),
        (140 * SCALE, 140 * SCALE),
        (396 * SCALE, 96 * SCALE),
        (436 * SCALE, 76 * SCALE),
        (372 * SCALE, 140 * SCALE),
        (236 * SCALE, 416 * SCALE),
        (276 * SCALE, 416 * SCALE),
        (256 * SCALE, 360 * SCALE),
        (256 * SCALE, 224 * SCALE),
        (200 * SCALE, 256 * SCALE),
        (312 * SCALE, 256 * SCALE),
    ];

    let f_bloom = catalog.faction_index("bloom").ok_or("farust-content missing bloom faction")?;
    let f_lattice = catalog.faction_index("lattice").ok_or("farust-content missing lattice faction")?;
    let f_rustborn = catalog.faction_index("rustborn").ok_or("farust-content missing rustborn faction")?;
    let setups = vec![
        ArmySetup { name: "Bloom".into(), faction: f_bloom, start: map.starts[0].1, team: 0 },
        ArmySetup { name: "Lattice".into(), faction: f_lattice, start: map.starts[1].1, team: 1 },
        ArmySetup { name: "Rustborn".into(), faction: f_rustborn, start: map.starts[2].1, team: 2 },
    ];
    Ok((map, catalog, setups))
}

fn synth_probe_setups(map: &MapContext) -> Vec<ArmySetup> {
    vec![
        ArmySetup { name: "Player".into(), faction: 0, start: map.starts[0].1, team: 0 },
        ArmySetup { name: "Enemy".into(), faction: 1, start: map.starts[1].1, team: 1 },
    ]
}

// ---------------------------------------------------------------------------
// Deterministic scenario runners
// ---------------------------------------------------------------------------

/// Runs Phase 4 `sim::World` selftest for `ticks` with checkpoints (identical state to
/// `sim::run_selftest`).
fn run_phase4_selftest(ticks: u64, checkpoint_ticks: &[u64]) -> ScenarioResult {
    let t0 = Instant::now();
    let mut world = World::new(sim::DEFAULT_SEED);
    let shooter = UnitParams {
        max_hp: 11_000 * SCALE,
        speed_per_tick: 5 * SCALE / TICK_HZ as i64,
        weapons: vec![SimWeapon {
            damage: 100 * SCALE,
            range_sq: (22 * SCALE) as i128 * (22 * SCALE) as i128,
            cooldown: 0,
            reset: crate::combat::cooldown_reset_ticks(TICK_HZ, SCALE),
        }],
        cost_mass: 1,
        cost_energy: 1,
        build_ticks: 1,
    };
    let target = UnitParams {
        max_hp: 1100 * SCALE,
        speed_per_tick: 0,
        weapons: vec![],
        cost_mass: 1,
        cost_energy: 1,
        build_ticks: 1,
    };
    let a = world.spawn(&UnitSpawn::new("SELFTEST_A", 0, 0), &shooter);
    let b = world.spawn(&UnitSpawn::new("SELFTEST_B", 30 * SCALE, 0), &target);
    world.order(a, Order::Attack(b));

    let mut checkpoints = Vec::new();
    let mut done = 0u64;
    for &cp in checkpoint_ticks {
        if cp > done && cp <= ticks {
            world.run(cp - done);
            done = cp;
            checkpoints.push(TickHash { tick: done, hash: hex_u64(world.state_hash()) });
        }
    }
    if ticks > done {
        world.run(ticks - done);
    }
    let final_hash = hex_u64(world.state_hash());
    if checkpoints.last().is_none_or(|c| c.tick != ticks) {
        checkpoints.push(TickHash { tick: ticks, hash: final_hash.clone() });
    }
    ScenarioResult {
        name: "sim.selftest_10k".into(),
        golden_key: Some("sim.selftest_10k".into()),
        ticks,
        units_alive: world.units_alive(),
        shots_fired: world.shots_fired(),
        kills: world.kills(),
        checkpoints,
        final_hash,
        thread_hashes_match: true,
        wall_ms: t0.elapsed().as_millis() as u64,
    }
}

fn step_ai_match_with_checkpoints(
    mut world: Skirmish,
    diffs: &[Difficulty],
    max_ticks: u64,
    checkpoint_step: u64,
    threads: usize,
) -> (u64, usize, u64, u64, Vec<TickHash>, String) {
    if threads > 1 {
        world.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
    }
    let mut ais: Vec<ScriptedAi> =
        diffs.iter().enumerate().map(|(i, &d)| ScriptedAi::with_difficulty(i as u8, d)).collect();
    let mut checkpoints = Vec::new();
    while world.tick() < max_ticks && world.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut world);
        }
        world.step();
        let t = world.tick();
        if checkpoint_step > 0 && t.is_multiple_of(checkpoint_step) {
            checkpoints.push(TickHash { tick: t, hash: hex_u64(world.state_hash()) });
        }
    }
    let final_tick = world.tick();
    let final_hash = hex_u64(world.state_hash());
    if checkpoints.last().is_none_or(|c| c.tick != final_tick) {
        checkpoints.push(TickHash { tick: final_tick, hash: final_hash.clone() });
    }
    (final_tick, world.units().count(), world.shots_fired(), world.kills(), checkpoints, final_hash)
}

fn run_multi_thread_checked<F>(
    name: &str,
    golden_key: Option<&str>,
    threads_list: &[usize],
    mut run_once: F,
) -> Result<ScenarioResult, String>
where
    F: FnMut(usize) -> Result<(u64, usize, u64, u64, Vec<TickHash>, String), String>,
{
    let t0 = Instant::now();
    let first_t = threads_list[0];
    let (ticks, units_alive, shots_fired, kills, checkpoints, final_hash) = run_once(first_t)?;
    for &t in &threads_list[1..] {
        let (t_ticks, _, _, _, t_cps, t_hash) = run_once(t)?;
        if t_ticks != ticks || t_hash != final_hash || t_cps != checkpoints {
            return Err(format!(
                "scenario '{name}' thread-count divergence: {first_t}t ({final_hash} @ {ticks}) != {t}t ({t_hash} @ {t_ticks})"
            ));
        }
    }
    Ok(ScenarioResult {
        name: name.to_string(),
        golden_key: golden_key.map(str::to_string),
        ticks,
        units_alive,
        shots_fired,
        kills,
        checkpoints,
        final_hash,
        thread_hashes_match: true,
        wall_ms: t0.elapsed().as_millis() as u64,
    })
}

fn run_golden_ai_scenario(
    name: &str,
    diffs: [Difficulty; 2],
    threads_list: &[usize],
) -> Result<ScenarioResult, String> {
    run_multi_thread_checked(name, Some(name), threads_list, |threads| {
        let w = crate::skirmish::synthetic::test_world(4242);
        Ok(step_ai_match_with_checkpoints(w, &diffs, 3_000, 500, threads))
    })
}

fn run_synth_probe_ai_scenario(ticks: u64, threads_list: &[usize]) -> Result<ScenarioResult, String> {
    run_multi_thread_checked("skirmish.synth_probe_ai_to_result", None, threads_list, |threads| {
        let (map, catalog) = perf_cmds::synthetic_probe_map_and_catalog();
        let setups = synth_probe_setups(&map);
        let mut w = Skirmish::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &setups, 2_026_114)?;
        w.attach_map(&map);
        Ok(step_ai_match_with_checkpoints(w, &[Difficulty::Hard, Difficulty::Hard], ticks, 500, threads))
    })
}

fn run_content_factions_ai_scenario(ticks: u64, threads_list: &[usize]) -> Result<ScenarioResult, String> {
    let (map, catalog, setups) = build_content_three_factions_map_and_catalog()?;
    run_multi_thread_checked("content.three_factions_ai_18000", None, threads_list, |threads| {
        let mut w =
            Skirmish::new(catalog.clone(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, 2_026_114)?;
        w.attach_map(&map);
        Ok(step_ai_match_with_checkpoints(
            w,
            &[Difficulty::Hard, Difficulty::Hard, Difficulty::Hard],
            ticks,
            400,
            threads,
        ))
    })
}

fn run_choke_crowd_scenario(threads_list: &[usize]) -> Result<ScenarioResult, String> {
    let cfg =
        ChokeConfig { units: 200, gap_cells: 3, seed: 98, max_ticks: 1_200, threads: 1, ..ChokeConfig::default() };
    run_multi_thread_checked("pathing.choke_crowd", None, threads_list, |threads| {
        let (mut w, ids) = choke_bench::build_choke_world(&cfg)?;
        if threads > 1 {
            w.set_worker_pool(Some(Arc::new(WorkerPool::new(threads))));
        }
        w.issue(0, crate::skirmish::Command::Move { units: ids, x: 300 * SCALE, y: 128 * SCALE, queue: false });
        let mut checkpoints = Vec::new();
        while w.tick() < cfg.max_ticks {
            w.step();
            let t = w.tick();
            if t.is_multiple_of(200) {
                checkpoints.push(TickHash { tick: t, hash: hex_u64(w.state_hash()) });
            }
        }
        let final_tick = w.tick();
        let final_hash = hex_u64(w.state_hash());
        if checkpoints.last().is_none_or(|c| c.tick != final_tick) {
            checkpoints.push(TickHash { tick: final_tick, hash: final_hash.clone() });
        }
        Ok((final_tick, w.units().count(), w.shots_fired(), w.kills(), checkpoints, final_hash))
    })
}

fn run_math_and_mapgen_scenario(threads_list: &[usize]) -> Result<ScenarioResult, String> {
    run_multi_thread_checked("math.primitives_and_mapgen", None, threads_list, |threads| {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        let mix = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        };
        mix(&mut h, b"P114MATH");
        for &(y, x) in &[(1, 0), (0, 1), (-7, 3), (12345, -6789), (-1, -1), (0, -999), (500_000, 500_000)] {
            mix(&mut h, &crate::combat::atan2_mrad(y, x).to_le_bytes());
        }
        for &v in &[0i128, 1, 2, 99, 10_000_000_000_007, (1i128 << 62) + 12345] {
            mix(&mut h, &crate::skirmish::isqrt(v).to_le_bytes());
        }
        for &v in &[0.1f64, 2.675, -1.0005, 1e9 / 3.0, 0.3 * 3.0] {
            mix(&mut h, &sim::quantize(v).to_le_bytes());
        }
        let spec = crate::mapgen::Spec::new(114, 5, 2)?;
        let generated = crate::mapgen::generate(&spec, threads)?;
        mix(&mut h, &generated.hash.to_le_bytes());
        for (rel, bytes) in &generated.files {
            mix(&mut h, rel.as_bytes());
            mix(&mut h, &(bytes.len() as u64).to_le_bytes());
            mix(&mut h, &sha256::digest(bytes));
        }
        let hash = hex_u64(h);
        Ok((1, generated.files.len(), 0, 0, vec![TickHash { tick: 1, hash: hash.clone() }], hash))
    })
}

/// Scenarios whose cross-platform differences are reported as warnings, not failures: they
/// probe a known, documented hazard rather than the sim's own contract.
pub const ADVISORY_PREFIX: &str = "advisory.";

/// The maths a map script can reach (`math.sin` ... and `^`; map scripts run inside the sim via
/// `map_script`). Phase 114 found these called the host libm, whose results differ between
/// glibc, musl, MSVC and Apple; since Phase 182 they go through `det_math` and must give the
/// same bits everywhere, so a difference here fails like any sim scenario. One checkpoint per
/// function (tick 1 = sin, 2 = cos, 3 = tan, 4 = atan, 5 = atan2, 6 = ln, 7 = exp, 8 = pow) so
/// a diff names the function; tick 9 runs `lua_vm::MATHS_PROBE_SCRIPT` through the VM itself
/// (`farust platform-proof lua-maths --out FILE` lists its results for a diff).
fn run_lua_maths_scenario() -> Result<ScenarioResult, String> {
    let t0 = Instant::now();
    // Exact f64 inputs: an integer LCG scaled by powers of two, plus hand-picked hard cases.
    let mut inputs: Vec<f64> = vec![
        0.0,
        -0.0,
        0.5,
        1.0,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
        1e-300,
        1e22,
        710.0,
        -745.0,
        1e6 + 0.125,
    ];
    let mut x: u64 = 0x2026_1211_0114_0001;
    for _ in 0..4096 {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        let mant = (x >> 11) as i64 - (1i64 << 52); // signed 53-bit integer, exact in f64
        let exp = ((x >> 3) % 24) as i32 - 16; // scale 2^-16 .. 2^7
        inputs.push(mant as f64 * 2f64.powi(exp) / (1u64 << 52) as f64);
    }
    // In checkpoint order: sin, cos, tan, atan, atan2, ln, exp, pow: exactly what the VM calls.
    use crate::det_math as dm;
    let fns: [fn(f64, f64) -> f64; 8] = [
        |a, _| dm::sin(a),
        |a, _| dm::cos(a),
        |a, _| dm::tan(a),
        |a, _| dm::atan(a),
        dm::atan2,
        |a, _| dm::ln(a.abs()),
        |a, _| dm::exp(a.clamp(-700.0, 700.0)),
        |a, b| dm::pow(a.abs(), b.clamp(-8.0, 8.0)),
    ];
    let mut checkpoints = Vec::new();
    let mut all: u64 = 0xCBF2_9CE4_8422_2325;
    for (i, f) in fns.iter().enumerate() {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        for w in inputs.windows(2) {
            for b in f(w[0], w[1]).to_bits().to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        }
        all = (all ^ h).wrapping_mul(0x0000_0100_0000_01B3);
        checkpoints.push(TickHash { tick: i as u64 + 1, hash: hex_u64(h) });
    }
    // Checkpoint 9: the same functions as a map script sees them, through the Lua VM.
    let (lua, _, _) = crate::lua_vm::run_maths_probe().map_err(|e| format!("lua maths probe: {e}"))?;
    all = (all ^ lua).wrapping_mul(0x0000_0100_0000_01B3);
    checkpoints.push(TickHash { tick: fns.len() as u64 + 1, hash: hex_u64(lua) });
    Ok(ScenarioResult {
        name: "math.lua_maths".to_string(),
        golden_key: None,
        ticks: fns.len() as u64 + 1,
        units_alive: inputs.len(),
        shots_fired: 0,
        kills: 0,
        checkpoints,
        final_hash: hex_u64(all),
        thread_hashes_match: true,
        wall_ms: t0.elapsed().as_millis() as u64,
    })
}

/// Runs the full cross-platform determinism scenario suite (zero FA data).
pub fn run_proof_suite(threads_list: &[usize], label: Option<String>) -> Result<ProofReport, String> {
    let scenarios = vec![
        run_phase4_selftest(10_000, &[1000, 2500, 5000, 7500, 10_000]),
        run_golden_ai_scenario("ai.hard52_vs_normal_4242", [Difficulty::Hard52, Difficulty::Normal], threads_list)?,
        run_golden_ai_scenario("ai.hard_vs_normal_4242", [Difficulty::Hard, Difficulty::Normal], threads_list)?,
        run_synth_probe_ai_scenario(18_000, threads_list)?,
        run_content_factions_ai_scenario(18_000, threads_list)?,
        run_choke_crowd_scenario(threads_list)?,
        run_math_and_mapgen_scenario(threads_list)?,
        run_lua_maths_scenario()?,
    ];
    Ok(ProofReport {
        label: label.unwrap_or_else(default_platform_label),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        target_env: target_env_name().to_string(),
        rules_version: RULES_VERSION,
        protocol_version: PROTOCOL_VERSION,
        threads_checked: threads_list.to_vec(),
        scenarios,
    })
}

// ---------------------------------------------------------------------------
// Recorded loopback lockstep match & cross-platform replay-equivalence
// ---------------------------------------------------------------------------

fn drive_lockstep_peer(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &mut Skirmish,
    ticks: u64,
    mut ai: Option<ScriptedAi>,
    mut turn_hashes: Option<&mut Vec<(u64, u64)>>,
) -> Result<u64, String> {
    let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
    let mut primed: VecDeque<TurnPacket> = core.prime(world).into();
    while let Some(pkt) = primed.pop_front() {
        let bundle = transport.exchange(pkt)?;
        core.receive(bundle).map_err(|d| d.to_string())?;
    }
    let mut ai_tick = None;
    let mut last_recorded_turn_tick = 0u64;
    while world.tick() < limit && world.result().is_none() {
        if ai_tick != Some(world.tick())
            && let Some(ref mut a) = ai
        {
            ai_tick = Some(world.tick());
            core.queue_local(a.decide(world));
        }
        match core.tick(world) {
            TickOutcome::Stalled => {
                return Err(format!("lockstep stalled at tick {}", world.tick()));
            }
            TickOutcome::Stepped(pkts) | TickOutcome::Paused(pkts) => {
                let t = world.tick();
                if t > last_recorded_turn_tick && t.is_multiple_of(TURN_TICKS) {
                    last_recorded_turn_tick = t;
                    if let Some(ref mut trail) = turn_hashes {
                        trail.push((t, world.state_hash()));
                    }
                }
                if !pkts.is_empty() {
                    if world.tick() >= limit || world.result().is_some() {
                        break;
                    }
                    let mut pending: VecDeque<TurnPacket> = pkts.into();
                    while let Some(pkt) = pending.pop_front() {
                        let bundle = transport.exchange(pkt)?;
                        core.receive(bundle).map_err(|d| d.to_string())?;
                    }
                }
            }
        }
    }
    let final_tick = world.tick();
    let final_hash = world.state_hash();
    if let Some(trail) = turn_hashes
        && trail.last().is_none_or(|&(t, _)| t != final_tick)
    {
        trail.push((final_tick, final_hash));
    }
    Ok(final_hash)
}

fn make_synthetic_handshake(
    map_id: &str,
    seed: u64,
    setups: Vec<ArmySetup>,
    players: usize,
    observers: usize,
    ticks: u64,
    catalog: &Catalog,
) -> Handshake {
    Handshake {
        map_id: map_id.to_string(),
        seed,
        setups,
        player_count: players,
        turn_ticks: TURN_TICKS,
        input_delay: DEFAULT_INPUT_DELAY,
        tick_limit: ticks,
        assigned_army: 0,
        observers,
        join_turn: 0,
        mods: catalog.mods.clone(),
        mission: None,
        map_hash: 0,
        factions: Vec::new(),
        map_dir: None,
        options: Default::default(),
        game_mode: None,
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
    }
    .with_factions(catalog)
}

/// Runs a real multi-peer TCP loopback lockstep match (host + clients + optional observer,
/// with `ScriptedAi` driving each player over the wire), confirms all peers agree on the
/// final hash live, and returns `(Replay, per_turn_hashes)`.
fn record_loopback_lockstep_match(
    map: &MapContext,
    catalog: &Catalog,
    setups: &[ArmySetup],
    player_diffs: &[Difficulty],
    observers: usize,
    seed: u64,
    ticks: u64,
) -> Result<(Replay, Vec<(u64, u64)>), String> {
    let players = player_diffs.len();
    let hs = make_synthetic_handshake(&map.map_id, seed, setups.to_vec(), players, observers, ticks, catalog);
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind loopback: {e}"))?;
    let addr = listener.local_addr().map_err(|e| format!("local_addr: {e}"))?.to_string();

    let hs_host = hs.clone();
    let map_host = map.clone();
    let cat_host = catalog.clone();
    let host_diff = player_diffs[0];
    type HostRecorded = (Replay, Vec<(u64, u64)>, u64);
    let host_handle = std::thread::spawn(move || -> Result<HostRecorded, String> {
        let mut transport = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {})?;
        let mut world = Skirmish::new(
            cat_host.clone(),
            map_host.grid.clone(),
            map_host.size,
            map_host.mass_points.clone(),
            &hs_host.setups,
            hs_host.seed,
        )?;
        world.attach_map(&map_host);
        let mut core = LockstepCore::from_handshake(&world, &hs_host);
        let mut turn_hashes = Vec::new();
        let ai = ScriptedAi::with_difficulty(0, host_diff);
        let final_hash = drive_lockstep_peer(
            &mut transport,
            &mut core,
            &mut world,
            hs_host.tick_limit,
            Some(ai),
            Some(&mut turn_hashes),
        )?;
        let final_tick = world.tick();

        let mut header = ReplayRecorder::new(&map_host.map_id, hs_host.seed, hs_host.setups.clone()).header().clone();
        header.mods = cat_host.mods.clone();
        header.options = world.options();
        header.session = crate::replay::SessionKind::Multiplayer;
        let commands: Vec<ReplayCommand> = core
            .recorded_commands()
            .iter()
            .map(|(tick, army, command)| ReplayCommand { tick: *tick, army: *army, command: command.clone() })
            .collect();
        let checkpoints: Vec<HashCheckpoint> = turn_hashes
            .iter()
            .filter(|&&(t, _)| t > 0 && t.is_multiple_of(CHECKPOINT_INTERVAL))
            .map(|&(tick, hash)| HashCheckpoint { tick, hash })
            .collect();
        let replay = Replay { header, commands, checkpoints, final_tick, final_hash };
        Ok((replay, turn_hashes, final_hash))
    });

    let mut peer_handles = Vec::new();
    for slot in 1..(players + observers) {
        let addr_c = addr.clone();
        let map_c = map.clone();
        let cat_c = catalog.clone();
        let diff_opt = player_diffs.get(slot).copied();
        peer_handles.push(std::thread::spawn(move || -> Result<(u8, u64, u64), String> {
            let (mut client, peer_hs) = LockstepClient::connect_retry(&addr_c, Duration::from_secs(15))?;
            let mut world = Skirmish::new(
                cat_c,
                map_c.grid.clone(),
                map_c.size,
                map_c.mass_points.clone(),
                &peer_hs.setups,
                peer_hs.seed,
            )?;
            world.attach_map(&map_c);
            let mut core = LockstepCore::from_handshake(&world, &peer_hs);
            let ai = if crate::net::is_observer(peer_hs.assigned_army) {
                None
            } else {
                Some(ScriptedAi::with_difficulty(peer_hs.assigned_army, diff_opt.unwrap_or(Difficulty::Normal)))
            };
            let h = drive_lockstep_peer(&mut client, &mut core, &mut world, peer_hs.tick_limit, ai, None)?;
            Ok((peer_hs.assigned_army, h, world.tick()))
        }));
    }

    let (replay, turn_hashes, host_hash) = host_handle.join().map_err(|_| "host thread panicked".to_string())??;
    for handle in peer_handles {
        let (army, peer_hash, peer_tick) = handle.join().map_err(|_| "client thread panicked".to_string())??;
        if peer_hash != host_hash || peer_tick != replay.final_tick {
            return Err(format!(
                "live loopback peer army={army} diverged from host: peer={peer_hash:016x}@{peer_tick} host={host_hash:016x}@{}",
                replay.final_tick
            ));
        }
    }
    Ok((replay, turn_hashes))
}

/// Records both zero-FA-data loopback lockstep matches (2p+observer synthetic probe + 3p
/// original content factions) into `out_dir` with `manifest.json`.
pub fn record_matches(out_dir: &Path, synth_ticks: u64, content_ticks: u64) -> Result<RecordingManifest, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;
    let mut matches = Vec::new();

    // 1. 2-player + 1 live observer on SYNTH_PROBE.
    {
        let (map, catalog) = perf_cmds::synthetic_probe_map_and_catalog();
        let setups = synth_probe_setups(&map);
        let (replay, turns) = record_loopback_lockstep_match(
            &map,
            &catalog,
            &setups,
            &[Difficulty::Hard, Difficulty::Normal],
            1,
            2_026_114,
            synth_ticks,
        )?;
        matches.push(write_recorded_match(out_dir, "synth_lockstep_2p_obs", SYNTH_MAP_ID, 2, 1, &replay, &turns)?);
    }

    // 2. 3-player original content factions (Bloom vs Lattice vs Rustborn).
    {
        let (map, catalog, setups) = build_content_three_factions_map_and_catalog()?;
        let (replay, turns) = record_loopback_lockstep_match(
            &map,
            &catalog,
            &setups,
            &[Difficulty::Hard, Difficulty::Hard, Difficulty::Hard],
            0,
            2_026_114,
            content_ticks,
        )?;
        matches.push(write_recorded_match(
            out_dir,
            "content_lockstep_3p",
            SYNTH_CONTENT_MAP_ID,
            3,
            0,
            &replay,
            &turns,
        )?);
    }

    let manifest = RecordingManifest {
        recorder_label: default_platform_label(),
        recorder_os: std::env::consts::OS.to_string(),
        recorder_arch: std::env::consts::ARCH.to_string(),
        recorder_env: target_env_name().to_string(),
        rules_version: RULES_VERSION,
        protocol_version: PROTOCOL_VERSION,
        matches,
    };
    let manifest_path = out_dir.join("manifest.json");
    std::fs::write(&manifest_path, format!("{}\n", manifest_to_json(&manifest)))
        .map_err(|e| format!("write {}: {e}", manifest_path.display()))?;
    Ok(manifest)
}

fn write_recorded_match(
    out_dir: &Path,
    name: &str,
    world_kind: &str,
    players: usize,
    observers: usize,
    replay: &Replay,
    turns: &[(u64, u64)],
) -> Result<RecordedMatchMeta, String> {
    let replay_file = format!("{name}.farust-replay");
    let turns_file = format!("{name}.turns.txt");
    let replay_bytes = replay.to_bytes();
    let turns_text = desync_bisect::trail_to_text(turns);
    std::fs::write(out_dir.join(&replay_file), &replay_bytes).map_err(|e| format!("write {replay_file}: {e}"))?;
    std::fs::write(out_dir.join(&turns_file), turns_text.as_bytes()).map_err(|e| format!("write {turns_file}: {e}"))?;
    Ok(RecordedMatchMeta {
        name: name.to_string(),
        world_kind: world_kind.to_string(),
        players,
        observers,
        ticks: replay.final_tick,
        turns: turns.len(),
        commands: replay.commands.len(),
        final_hash: hex_u64(replay.final_hash),
        replay_file,
        turns_file,
        replay_sha256: sha256_hex(&replay_bytes),
        turns_sha256: sha256_hex(turns_text.as_bytes()),
    })
}

fn world_for_kind(kind: &str) -> Result<(MapContext, Catalog), String> {
    match kind {
        SYNTH_MAP_ID => Ok(perf_cmds::synthetic_probe_map_and_catalog()),
        SYNTH_CONTENT_MAP_ID => {
            let (map, cat, _) = build_content_three_factions_map_and_catalog()?;
            Ok((map, cat))
        }
        other => Err(format!("unknown synthetic world kind '{other}'")),
    }
}

/// Replays every match recorded in `dir` on this platform for every thread count in
/// `threads_list`, verifying EVERY recorded per-turn hash and the final state hash.
pub fn verify_recorded_matches(
    dir: &Path,
    threads_list: &[usize],
    label: Option<String>,
) -> Result<MatchVerifyReport, String> {
    let manifest_text = std::fs::read_to_string(dir.join("manifest.json"))
        .map_err(|e| format!("read {}/manifest.json: {e}", dir.display()))?;
    let manifest = manifest_from_json(&manifest_text)?;
    if manifest.rules_version != RULES_VERSION {
        return Err(format!(
            "recording rules_version {} != local RULES_VERSION {RULES_VERSION}",
            manifest.rules_version
        ));
    }

    let mut verified = Vec::new();
    for m in &manifest.matches {
        let replay_bytes = std::fs::read(dir.join(&m.replay_file))
            .map_err(|e| format!("read {}: {e}", dir.join(&m.replay_file).display()))?;
        let got_rsha = sha256_hex(&replay_bytes);
        if got_rsha != m.replay_sha256 {
            return Err(format!("{}: replay SHA-256 mismatch ({got_rsha} != {})", m.name, m.replay_sha256));
        }
        let turns_bytes = std::fs::read(dir.join(&m.turns_file))
            .map_err(|e| format!("read {}: {e}", dir.join(&m.turns_file).display()))?;
        let got_tsha = sha256_hex(&turns_bytes);
        if got_tsha != m.turns_sha256 {
            return Err(format!("{}: turns SHA-256 mismatch ({got_tsha} != {})", m.name, m.turns_sha256));
        }
        let replay = Replay::from_bytes(&replay_bytes)?;
        let turns_text =
            std::str::from_utf8(&turns_bytes).map_err(|e| format!("{}: invalid UTF-8 in turns file: {e}", m.name))?;
        let expected_turns = desync_bisect::parse_trail(turns_text)?;
        let (map, catalog) = world_for_kind(&m.world_kind)?;

        for &threads in threads_list {
            let pool = (threads > 1).then(|| Arc::new(WorkerPool::new(threads)));
            let mut turn_idx = 0usize;
            let mut mismatch: Option<String> = None;
            let (_, rep) = replay.resimulate(catalog.clone(), &map, pool, &mut |w| {
                if mismatch.is_some() {
                    return;
                }
                while turn_idx < expected_turns.len() && expected_turns[turn_idx].0 < w.tick() {
                    turn_idx += 1;
                }
                if turn_idx < expected_turns.len() && expected_turns[turn_idx].0 == w.tick() {
                    let want = expected_turns[turn_idx].1;
                    let got = w.state_hash();
                    if got != want {
                        mismatch = Some(format!(
                            "{} ({threads}t): per-turn desync at tick {} (turn {}): recorded {:016x}, local {:016x}",
                            m.name,
                            w.tick(),
                            w.tick() / TURN_TICKS,
                            want,
                            got
                        ));
                    }
                    turn_idx += 1;
                }
            })?;
            if let Some(err) = mismatch {
                return Err(err);
            }
            if turn_idx != expected_turns.len() {
                return Err(format!(
                    "{} ({threads}t): verified only {turn_idx} of {} recorded turns",
                    m.name,
                    expected_turns.len()
                ));
            }
            let got_final = hex_u64(rep.final_hash);
            if got_final != m.final_hash {
                return Err(format!(
                    "{} ({threads}t): final hash mismatch: recorded {}, local {got_final}",
                    m.name, m.final_hash
                ));
            }
        }

        verified.push(MatchVerifyEntry {
            name: m.name.clone(),
            ticks: replay.final_tick,
            turns_verified: expected_turns.len(),
            commands_replayed: replay.commands.len(),
            final_hash: m.final_hash.clone(),
            matched_recording: true,
        });
    }

    Ok(MatchVerifyReport {
        label: label.unwrap_or_else(default_platform_label),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        target_env: target_env_name().to_string(),
        rules_version: RULES_VERSION,
        protocol_version: PROTOCOL_VERSION,
        recorder_label: manifest.recorder_label,
        threads_checked: threads_list.to_vec(),
        matches: verified,
    })
}

// ---------------------------------------------------------------------------
// Cross-platform comparison & golden-hash gate
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareVerdict {
    pub pass: bool,
    pub errors: Vec<String>,
    /// Differences in `advisory.*` scenarios: reported, never failing.
    pub warnings: Vec<String>,
    pub summary_text: String,
    pub summary_md: String,
}

pub fn compare_artifacts(
    proofs: &[ProofReport],
    match_verifies: &[MatchVerifyReport],
    golden: Option<(u32, &BTreeMap<String, String>)>,
) -> CompareVerdict {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let mut text = String::new();
    let mut md = String::new();

    if proofs.is_empty() && match_verifies.is_empty() {
        errors.push("no proof or match-verification reports supplied".to_string());
    }

    // 1. Compare determinism proof reports across platforms.
    if let Some(base) = proofs.first() {
        text.push_str(&format!(
            "Platform proof comparison: {} platform(s), rules v{}, protocol v{}\n",
            proofs.len(),
            base.rules_version,
            base.protocol_version
        ));
        md.push_str(&format!(
            "## Phase 114 — Cross-Platform Determinism Proof\n\n- **Platforms verified:** {}\n- **Rules / Protocol:** v{} / v{}\n\n",
            proofs.iter().map(|p| format!("`{}`", p.label)).collect::<Vec<_>>().join(", "),
            base.rules_version,
            base.protocol_version
        ));

        if let Some((g_rules, g_pins)) = golden {
            if g_rules != base.rules_version {
                errors.push(format!("golden file rules={g_rules} != report rules_version={}", base.rules_version));
            }
            for sc in &base.scenarios {
                if let Some(ref gkey) = sc.golden_key {
                    match g_pins.get(gkey) {
                        Some(want) if want == &sc.final_hash => {}
                        Some(want) => errors.push(format!(
                            "golden mismatch on {} for `{gkey}`: got {}, pinned {want}",
                            base.label, sc.final_hash
                        )),
                        None => errors.push(format!("golden file missing key `{gkey}`")),
                    }
                }
            }
        }

        for p in proofs {
            if p.rules_version != base.rules_version {
                errors.push(format!(
                    "{}: rules_version {} != {} ({})",
                    p.label, p.rules_version, base.rules_version, base.label
                ));
            }
            if p.protocol_version != base.protocol_version {
                errors.push(format!(
                    "{}: protocol_version {} != {} ({})",
                    p.label, p.protocol_version, base.protocol_version, base.label
                ));
            }
            if p.scenarios.len() != base.scenarios.len() {
                errors.push(format!(
                    "{}: {} scenarios != {} on {}",
                    p.label,
                    p.scenarios.len(),
                    base.scenarios.len(),
                    base.label
                ));
                continue;
            }
            for (bs, ps) in base.scenarios.iter().zip(&p.scenarios) {
                if bs.name != ps.name {
                    errors.push(format!("{}: scenario order mismatch '{}' vs '{}'", p.label, ps.name, bs.name));
                    continue;
                }
                if bs.name.starts_with(ADVISORY_PREFIX) {
                    if ps.checkpoints != bs.checkpoints || ps.final_hash != bs.final_hash {
                        let which: Vec<String> = bs
                            .checkpoints
                            .iter()
                            .zip(&ps.checkpoints)
                            .filter(|(a, b)| a != b)
                            .map(|(a, _)| a.tick.to_string())
                            .collect();
                        warnings.push(format!(
                            "{}: '{}' differs from {} (checkpoints {})",
                            p.label,
                            ps.name,
                            base.label,
                            which.join(",")
                        ));
                    }
                    continue;
                }
                if !ps.thread_hashes_match {
                    errors.push(format!("{}: '{}' failed thread-count invariance", p.label, ps.name));
                }
                if ps.ticks != bs.ticks {
                    errors.push(format!(
                        "{}: '{}' ran {} ticks != {} on {}",
                        p.label, ps.name, ps.ticks, bs.ticks, base.label
                    ));
                }
                if ps.final_hash != bs.final_hash {
                    errors.push(format!(
                        "{}: '{}' final hash {} != {} on {}",
                        p.label, ps.name, ps.final_hash, bs.final_hash, base.label
                    ));
                }
                if ps.checkpoints != bs.checkpoints {
                    let first_diff = bs
                        .checkpoints
                        .iter()
                        .zip(&ps.checkpoints)
                        .find(|(a, b)| a != b)
                        .map(|(a, b)| format!("tick {}: {} vs {}", a.tick, b.hash, a.hash))
                        .unwrap_or_else(|| {
                            format!("checkpoint count {} vs {}", ps.checkpoints.len(), bs.checkpoints.len())
                        });
                    errors.push(format!("{}: '{}' checkpoint divergence ({first_diff})", p.label, ps.name));
                }
            }
        }

        text.push_str(&format!("{:<32} {:>7} {:>6} {:>18}  {}\n", "scenario", "ticks", "cps", "hash", "golden"));
        md.push_str("### Deterministic Scenarios\n\n| Scenario | Ticks | Checkpoints | State Hash | Golden Pin | Platforms |\n|---|---:|---:|---|---|---|\n");
        for bs in &base.scenarios {
            let g_status = match (&bs.golden_key, golden) {
                (Some(k), Some((_, pins))) => match pins.get(k) {
                    Some(v) if v == &bs.final_hash => "MATCH",
                    _ => "MISMATCH",
                },
                (Some(_), None) => "pin-unchecked",
                (None, _) if bs.name.starts_with(ADVISORY_PREFIX) => "advisory",
                (None, _) => "-",
            };
            let all_same = proofs.iter().all(|p| {
                p.scenarios.iter().find(|s| s.name == bs.name).is_some_and(|s| {
                    s.final_hash == bs.final_hash && s.checkpoints == bs.checkpoints && s.thread_hashes_match
                })
            });
            text.push_str(&format!(
                "{:<32} {:>7} {:>6} {:>18}  {} ({})\n",
                bs.name,
                bs.ticks,
                bs.checkpoints.len(),
                bs.final_hash,
                g_status,
                if all_same { "ALL MATCH" } else { "DIFF" }
            ));
            md.push_str(&format!(
                "| `{}` | {} | {} | `{}` | {} | {} |\n",
                bs.name,
                bs.ticks,
                bs.checkpoints.len(),
                bs.final_hash,
                g_status,
                if all_same { "ALL MATCH" } else { "**DIFF**" }
            ));
        }
    }

    // 2. Compare lockstep replay-equivalence verifications across platforms.
    if let Some(base_m) = match_verifies.first() {
        text.push_str(&format!(
            "\nLockstep replay-equivalence (recorded on {}): {} platform(s)\n",
            base_m.recorder_label,
            match_verifies.len()
        ));
        md.push_str(&format!(
            "\n### Lockstep Replay-Equivalence (recorded on `{}`)\n\n| Match | Ticks | Turns Verified | Commands | Final Hash | Platforms |\n|---|---:|---:|---:|---|---|\n",
            base_m.recorder_label
        ));
        for mv in match_verifies {
            if mv.rules_version != base_m.rules_version {
                errors.push(format!(
                    "match-verify {}: rules_version {} != {}",
                    mv.label, mv.rules_version, base_m.rules_version
                ));
            }
            if mv.matches.len() != base_m.matches.len() {
                errors.push(format!(
                    "match-verify {}: {} matches != {}",
                    mv.label,
                    mv.matches.len(),
                    base_m.matches.len()
                ));
                continue;
            }
            for (bm, pm) in base_m.matches.iter().zip(&mv.matches) {
                if pm.name != bm.name {
                    errors.push(format!("match-verify {}: match '{}' != '{}'", mv.label, pm.name, bm.name));
                }
                if !pm.matched_recording {
                    errors.push(format!("match-verify {}: '{}' did not match recording", mv.label, pm.name));
                }
                if pm.final_hash != bm.final_hash || pm.turns_verified != bm.turns_verified {
                    errors.push(format!(
                        "match-verify {}: '{}' {} ({} turns) != {} ({} turns) on {}",
                        mv.label,
                        pm.name,
                        pm.final_hash,
                        pm.turns_verified,
                        bm.final_hash,
                        bm.turns_verified,
                        base_m.label
                    ));
                }
            }
        }
        for bm in &base_m.matches {
            let all_ok = match_verifies.iter().all(|mv| {
                mv.matches.iter().find(|m| m.name == bm.name).is_some_and(|m| {
                    m.matched_recording && m.final_hash == bm.final_hash && m.turns_verified == bm.turns_verified
                })
            });
            text.push_str(&format!(
                "  {:<28} ticks={:<5} turns={:<4} cmds={:<5} hash={} ({})\n",
                bm.name,
                bm.ticks,
                bm.turns_verified,
                bm.commands_replayed,
                bm.final_hash,
                if all_ok { "ALL IN SYNC" } else { "DESYNC" }
            ));
            md.push_str(&format!(
                "| `{}` | {} | {} | {} | `{}` | {} |\n",
                bm.name,
                bm.ticks,
                bm.turns_verified,
                bm.commands_replayed,
                bm.final_hash,
                if all_ok { "ALL IN SYNC" } else { "**DESYNC**" }
            ));
        }
    }

    let pass = errors.is_empty();
    for w in &warnings {
        text.push_str(&format!("  WARNING (advisory, not failing): {w}\n"));
        md.push_str(&format!("\n- Advisory (not failing): {w}"));
    }
    text.push_str(&format!("\nVERDICT: {}\n", if pass { "PASS" } else { "FAIL" }));
    if !pass {
        for e in &errors {
            text.push_str(&format!("  ERROR: {e}\n"));
        }
    }
    md.push_str(&format!("\n**Verdict:** {}\n", if pass { "PASS" } else { "FAIL" }));
    CompareVerdict { pass, errors, warnings, summary_text: text, summary_md: md }
}

// ---------------------------------------------------------------------------
// Headless / live display startup probe wrapper (Wayland / X11 / OS)
// ---------------------------------------------------------------------------

fn run_display_probe(
    expect_backend: &str,
    size: Option<&str>,
    timeout_secs: u64,
    out_file: Option<&Path>,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let mut cmd = ProcCommand::new(&exe);
    cmd.arg("menu").arg("--probe-startup");
    if let Some(sz) = size {
        cmd.arg("--size").arg(sz);
    }
    cmd.env("FA_PATH", "/nonexistent").stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("spawn display probe: {e}"))?;
    // Drain both pipes on their own threads: polling `try_wait` while the child blocks on a
    // full pipe would turn a chatty probe into a false timeout.
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out_thread = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>));
    let err_thread = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>));
    let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(5));
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let stderr = err_thread.join().unwrap_or_default();
                    return Err(format!("display-probe timed out after {timeout_secs}s (stderr: {})", stderr.trim()));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("wait display probe: {e}")),
        }
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    if !status.success() {
        return Err(format!(
            "display-probe child exited {status}:\nstdout: {}\nstderr: {}",
            stdout.trim(),
            stderr.trim()
        ));
    }
    let probe_line = stdout.lines().rev().find(|l| l.contains(DISPLAY_PROBE_FORMAT)).ok_or_else(|| {
        format!("display-probe child emitted no {DISPLAY_PROBE_FORMAT} JSON (stdout: {})", stdout.trim())
    })?;
    let cold_present = stdout.lines().any(|l| l.contains(COLD_START_SAMPLE_FORMAT));
    if !cold_present {
        return Err(format!("display-probe child emitted no {COLD_START_SAMPLE_FORMAT} JSON"));
    }
    let report = DisplayProbeReport::from_json(probe_line)?;

    if !expect_backend.eq_ignore_ascii_case("any") && !report.display_backend.eq_ignore_ascii_case(expect_backend) {
        return Err(format!(
            "display-probe backend mismatch: expected '{expect_backend}', got '{}'",
            report.display_backend
        ));
    }
    if report.physical_width == 0 || report.physical_height == 0 {
        return Err(format!(
            "display-probe reported zero physical size {}x{}",
            report.physical_width, report.physical_height
        ));
    }
    if !report.scale_factor.is_finite() || report.scale_factor <= 0.0 {
        return Err(format!("display-probe reported invalid scale_factor {}", report.scale_factor));
    }
    if !(0.5..=2.0).contains(&report.ui_scale) {
        return Err(format!("display-probe reported out-of-range ui_scale {}", report.ui_scale));
    }
    if !meets_min_logical_canvas(
        report.physical_width,
        report.physical_height,
        report.logical_width,
        report.logical_height,
    ) {
        return Err(format!(
            "display-probe logical canvas {:.1}x{:.1} below minimum for physical {}x{}",
            report.logical_width, report.logical_height, report.physical_width, report.physical_height
        ));
    }
    if report.adapter.trim().is_empty() {
        return Err("display-probe reported empty GPU adapter".into());
    }

    if let Some(p) = out_file {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        std::fs::write(p, format!("{}\n", report.to_json())).map_err(|e| format!("write {}: {e}", p.display()))?;
    }
    println!(
        "display-probe OK: backend={} os={}/{} phys={}x{} scale={:.2} ui_scale={:.2} logical={:.0}x{:.0} monitors={} adapter={}",
        report.display_backend,
        report.os,
        report.arch,
        report.physical_width,
        report.physical_height,
        report.scale_factor,
        report.ui_scale,
        report.logical_width,
        report.logical_height,
        report.monitors.len(),
        report.adapter
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// JSON serialization / parsing (dependency-free via sim_profile::Json)
// ---------------------------------------------------------------------------

pub fn proof_to_json(r: &ProofReport) -> String {
    let threads: Vec<String> = r.threads_checked.iter().map(usize::to_string).collect();
    let scenarios: Vec<String> = r
        .scenarios
        .iter()
        .map(|s| {
            let cps: Vec<String> = s
                .checkpoints
                .iter()
                .map(|c| format!("{{\"tick\":{},\"hash\":{}}}", c.tick, json_str(&c.hash)))
                .collect();
            let gkey = s.golden_key.as_deref().map(json_str).unwrap_or_else(|| "null".into());
            format!(
                "{{\"name\":{},\"golden_key\":{gkey},\"ticks\":{},\"units_alive\":{},\"shots_fired\":{},\"kills\":{},\"final_hash\":{},\"thread_hashes_match\":{},\"wall_ms\":{},\"checkpoints\":[{}]}}",
                json_str(&s.name),
                s.ticks,
                s.units_alive,
                s.shots_fired,
                s.kills,
                json_str(&s.final_hash),
                s.thread_hashes_match,
                s.wall_ms,
                cps.join(",")
            )
        })
        .collect();
    format!(
        "{{\"format\":\"{PROOF_FORMAT}\",\"label\":{},\"os\":{},\"arch\":{},\"target_env\":{},\"rules_version\":{},\"protocol_version\":{},\"threads_checked\":[{}],\"scenarios\":[{}]}}",
        json_str(&r.label),
        json_str(&r.os),
        json_str(&r.arch),
        json_str(&r.target_env),
        r.rules_version,
        r.protocol_version,
        threads.join(","),
        scenarios.join(",")
    )
}

pub fn proof_from_json(text: &str) -> Result<ProofReport, String> {
    let j = Json::parse(text.trim())?;
    if j.get("format").and_then(Json::str) != Some(PROOF_FORMAT) {
        return Err(format!("not a {PROOF_FORMAT} JSON file"));
    }
    let s = |o: &Json, k: &str| o.get(k).and_then(Json::str).unwrap_or_default().to_string();
    let n = |o: &Json, k: &str| o.get(k).and_then(Json::num).unwrap_or(0.0);
    let threads_checked = j
        .get("threads_checked")
        .map(|a| a.arr().iter().filter_map(Json::num).map(|v| v as usize).collect())
        .unwrap_or_default();
    let mut scenarios = Vec::new();
    for item in j.get("scenarios").map(Json::arr).unwrap_or(&[]) {
        let checkpoints = item
            .get("checkpoints")
            .map(|a| a.arr().iter().map(|c| TickHash { tick: n(c, "tick") as u64, hash: s(c, "hash") }).collect())
            .unwrap_or_default();
        scenarios.push(ScenarioResult {
            name: s(item, "name"),
            golden_key: item.get("golden_key").and_then(Json::str).map(str::to_string),
            ticks: n(item, "ticks") as u64,
            units_alive: n(item, "units_alive") as usize,
            shots_fired: n(item, "shots_fired") as u64,
            kills: n(item, "kills") as u64,
            checkpoints,
            final_hash: s(item, "final_hash"),
            thread_hashes_match: matches!(item.get("thread_hashes_match"), Some(Json::Bool(true))),
            wall_ms: n(item, "wall_ms") as u64,
        });
    }
    Ok(ProofReport {
        label: s(&j, "label"),
        os: s(&j, "os"),
        arch: s(&j, "arch"),
        target_env: s(&j, "target_env"),
        rules_version: n(&j, "rules_version") as u32,
        protocol_version: n(&j, "protocol_version") as u32,
        threads_checked,
        scenarios,
    })
}

pub fn manifest_to_json(m: &RecordingManifest) -> String {
    let rows: Vec<String> = m
        .matches
        .iter()
        .map(|x| {
            format!(
                "{{\"name\":{},\"world_kind\":{},\"players\":{},\"observers\":{},\"ticks\":{},\"turns\":{},\"commands\":{},\"final_hash\":{},\"replay_file\":{},\"turns_file\":{},\"replay_sha256\":{},\"turns_sha256\":{}}}",
                json_str(&x.name),
                json_str(&x.world_kind),
                x.players,
                x.observers,
                x.ticks,
                x.turns,
                x.commands,
                json_str(&x.final_hash),
                json_str(&x.replay_file),
                json_str(&x.turns_file),
                json_str(&x.replay_sha256),
                json_str(&x.turns_sha256)
            )
        })
        .collect();
    format!(
        "{{\"format\":\"{RECORDING_MANIFEST_FORMAT}\",\"recorder_label\":{},\"recorder_os\":{},\"recorder_arch\":{},\"recorder_env\":{},\"rules_version\":{},\"protocol_version\":{},\"matches\":[{}]}}",
        json_str(&m.recorder_label),
        json_str(&m.recorder_os),
        json_str(&m.recorder_arch),
        json_str(&m.recorder_env),
        m.rules_version,
        m.protocol_version,
        rows.join(",")
    )
}

pub fn manifest_from_json(text: &str) -> Result<RecordingManifest, String> {
    let j = Json::parse(text.trim())?;
    if j.get("format").and_then(Json::str) != Some(RECORDING_MANIFEST_FORMAT) {
        return Err(format!("not a {RECORDING_MANIFEST_FORMAT} manifest"));
    }
    let s = |o: &Json, k: &str| o.get(k).and_then(Json::str).unwrap_or_default().to_string();
    let n = |o: &Json, k: &str| o.get(k).and_then(Json::num).unwrap_or(0.0);
    let matches = j
        .get("matches")
        .map(Json::arr)
        .unwrap_or(&[])
        .iter()
        .map(|x| RecordedMatchMeta {
            name: s(x, "name"),
            world_kind: s(x, "world_kind"),
            players: n(x, "players") as usize,
            observers: n(x, "observers") as usize,
            ticks: n(x, "ticks") as u64,
            turns: n(x, "turns") as usize,
            commands: n(x, "commands") as usize,
            final_hash: s(x, "final_hash"),
            replay_file: s(x, "replay_file"),
            turns_file: s(x, "turns_file"),
            replay_sha256: s(x, "replay_sha256"),
            turns_sha256: s(x, "turns_sha256"),
        })
        .collect();
    Ok(RecordingManifest {
        recorder_label: s(&j, "recorder_label"),
        recorder_os: s(&j, "recorder_os"),
        recorder_arch: s(&j, "recorder_arch"),
        recorder_env: s(&j, "recorder_env"),
        rules_version: n(&j, "rules_version") as u32,
        protocol_version: n(&j, "protocol_version") as u32,
        matches,
    })
}

pub fn match_verify_to_json(r: &MatchVerifyReport) -> String {
    let threads: Vec<String> = r.threads_checked.iter().map(usize::to_string).collect();
    let rows: Vec<String> = r
        .matches
        .iter()
        .map(|m| {
            format!(
                "{{\"name\":{},\"ticks\":{},\"turns_verified\":{},\"commands_replayed\":{},\"final_hash\":{},\"matched_recording\":{}}}",
                json_str(&m.name),
                m.ticks,
                m.turns_verified,
                m.commands_replayed,
                json_str(&m.final_hash),
                m.matched_recording
            )
        })
        .collect();
    format!(
        "{{\"format\":\"{MATCH_VERIFY_FORMAT}\",\"label\":{},\"os\":{},\"arch\":{},\"target_env\":{},\"rules_version\":{},\"protocol_version\":{},\"recorder_label\":{},\"threads_checked\":[{}],\"matches\":[{}]}}",
        json_str(&r.label),
        json_str(&r.os),
        json_str(&r.arch),
        json_str(&r.target_env),
        r.rules_version,
        r.protocol_version,
        json_str(&r.recorder_label),
        threads.join(","),
        rows.join(",")
    )
}

pub fn match_verify_from_json(text: &str) -> Result<MatchVerifyReport, String> {
    let j = Json::parse(text.trim())?;
    if j.get("format").and_then(Json::str) != Some(MATCH_VERIFY_FORMAT) {
        return Err(format!("not a {MATCH_VERIFY_FORMAT} JSON file"));
    }
    let s = |o: &Json, k: &str| o.get(k).and_then(Json::str).unwrap_or_default().to_string();
    let n = |o: &Json, k: &str| o.get(k).and_then(Json::num).unwrap_or(0.0);
    let threads_checked = j
        .get("threads_checked")
        .map(|a| a.arr().iter().filter_map(Json::num).map(|v| v as usize).collect())
        .unwrap_or_default();
    let matches = j
        .get("matches")
        .map(Json::arr)
        .unwrap_or(&[])
        .iter()
        .map(|m| MatchVerifyEntry {
            name: s(m, "name"),
            ticks: n(m, "ticks") as u64,
            turns_verified: n(m, "turns_verified") as usize,
            commands_replayed: n(m, "commands_replayed") as usize,
            final_hash: s(m, "final_hash"),
            matched_recording: matches!(m.get("matched_recording"), Some(Json::Bool(true))),
        })
        .collect();
    Ok(MatchVerifyReport {
        label: s(&j, "label"),
        os: s(&j, "os"),
        arch: s(&j, "arch"),
        target_env: s(&j, "target_env"),
        rules_version: n(&j, "rules_version") as u32,
        protocol_version: n(&j, "protocol_version") as u32,
        recorder_label: s(&j, "recorder_label"),
        threads_checked,
        matches,
    })
}

fn format_proof_table(r: &ProofReport) -> String {
    let mut out = format!(
        "platform-proof: {} (rules v{}, protocol v{}, threads {:?})\n",
        r.label, r.rules_version, r.protocol_version, r.threads_checked
    );
    out.push_str(&format!(
        "{:<32} {:>6} {:>6} {:>6} {:>6} {:>18} {:>7}\n",
        "scenario", "ticks", "units", "shots", "kills", "final hash", "ms"
    ));
    for s in &r.scenarios {
        out.push_str(&format!(
            "{:<32} {:>6} {:>6} {:>6} {:>6} {:>18} {:>7}\n",
            s.name, s.ticks, s.units_alive, s.shots_fired, s.kills, s.final_hash, s.wall_ms
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// CLI entrypoint
// ---------------------------------------------------------------------------

pub fn cmd_platform_proof(args: &[String]) -> Result<(), String> {
    if args.len() < 3 || args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return Ok(());
    }
    match args[2].as_str() {
        "run" => {
            let threads = parse_threads_list(crate::flag_str(args, "--threads"))?;
            let label = crate::flag_str(args, "--label").map(str::to_string);
            let out_file = crate::flag_str(args, "--out").map(PathBuf::from);
            let json = crate::has_flag(args, "--json");
            let report = run_proof_suite(&threads, label)?;
            let json_text = proof_to_json(&report);
            if let Some(p) = out_file {
                if let Some(parent) = p.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                }
                std::fs::write(&p, format!("{json_text}\n")).map_err(|e| format!("write {}: {e}", p.display()))?;
            }
            if json {
                println!("{json_text}");
            } else {
                print!("{}", format_proof_table(&report));
            }
            // Checked after the report is written, so CI still uploads the hashes of a
            // platform that fails its golden pins and the compare job can show the diff.
            if let Some(gpath) = crate::flag_str(args, "--golden") {
                let (g_rules, g_pins) = parse_golden_file(Path::new(gpath))?;
                let v = compare_artifacts(std::slice::from_ref(&report), &[], Some((g_rules, &g_pins)));
                if !v.pass {
                    return Err(format!("golden verification failed:\n{}", v.errors.join("\n")));
                }
            }
            Ok(())
        }
        "record-match" => {
            let out_dir = PathBuf::from(
                crate::flag_str(args, "--out").ok_or_else(|| "record-match requires --out DIR".to_string())?,
            );
            let synth_ticks = crate::flag_usize(args, "--ticks").unwrap_or(9_000) as u64;
            let content_ticks = crate::flag_usize(args, "--content-ticks").unwrap_or(9_000) as u64;
            let manifest = record_matches(&out_dir, synth_ticks, content_ticks)?;
            println!(
                "recorded {} lockstep match(es) on {} (rules v{}, protocol v{}) -> {}",
                manifest.matches.len(),
                manifest.recorder_label,
                manifest.rules_version,
                manifest.protocol_version,
                out_dir.display()
            );
            for m in &manifest.matches {
                println!(
                    "  {:<24} players={} obs={} ticks={} turns={} cmds={} hash={}",
                    m.name, m.players, m.observers, m.ticks, m.turns, m.commands, m.final_hash
                );
            }
            Ok(())
        }
        "verify-match" => {
            let dir = PathBuf::from(
                crate::flag_str(args, "--dir").ok_or_else(|| "verify-match requires --dir DIR".to_string())?,
            );
            let threads = parse_threads_list(crate::flag_str(args, "--threads"))?;
            let label = crate::flag_str(args, "--label").map(str::to_string);
            let out_file = crate::flag_str(args, "--out").map(PathBuf::from);
            let json = crate::has_flag(args, "--json");
            let report = verify_recorded_matches(&dir, &threads, label)?;
            let json_text = match_verify_to_json(&report);
            if let Some(p) = out_file {
                if let Some(parent) = p.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                }
                std::fs::write(&p, format!("{json_text}\n")).map_err(|e| format!("write {}: {e}", p.display()))?;
            }
            if json {
                println!("{json_text}");
            } else {
                println!(
                    "verify-match OK on {} (recorded on {}, threads {:?}):",
                    report.label, report.recorder_label, report.threads_checked
                );
                for m in &report.matches {
                    println!(
                        "  {:<24} ticks={} turns_verified={} cmds={} hash={}",
                        m.name, m.ticks, m.turns_verified, m.commands_replayed, m.final_hash
                    );
                }
            }
            Ok(())
        }
        "compare" => {
            let mut proof_paths = Vec::new();
            let mut match_paths = Vec::new();
            let mut golden_path: Option<PathBuf> = None;
            let mut summary_md: Option<PathBuf> = None;
            let mut mode = 0u8; // 1 = --proof, 2 = --matches
            let mut i = 3;
            while i < args.len() {
                match args[i].as_str() {
                    "--proof" => mode = 1,
                    "--matches" => mode = 2,
                    "--golden" => {
                        i += 1;
                        golden_path = Some(PathBuf::from(args.get(i).ok_or("--golden needs a path")?));
                        mode = 0;
                    }
                    "--summary-md" => {
                        i += 1;
                        summary_md = Some(PathBuf::from(args.get(i).ok_or("--summary-md needs a path")?));
                        mode = 0;
                    }
                    a if a.starts_with("--") => return Err(format!("unknown compare flag '{a}'\n{USAGE}")),
                    p => match mode {
                        1 => proof_paths.push(PathBuf::from(p)),
                        2 => match_paths.push(PathBuf::from(p)),
                        _ => return Err(format!("unexpected path '{p}' before --proof or --matches")),
                    },
                }
                i += 1;
            }
            let mut proofs = Vec::with_capacity(proof_paths.len());
            for p in &proof_paths {
                let text = std::fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()))?;
                proofs.push(proof_from_json(&text).map_err(|e| format!("{}: {e}", p.display()))?);
            }
            let mut match_verifies = Vec::with_capacity(match_paths.len());
            for p in &match_paths {
                let text = std::fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()))?;
                match_verifies.push(match_verify_from_json(&text).map_err(|e| format!("{}: {e}", p.display()))?);
            }
            let golden = match golden_path {
                Some(ref gp) => Some(parse_golden_file(gp)?),
                None => None,
            };
            let golden_ref = golden.as_ref().map(|(r, m)| (*r, m));
            let verdict = compare_artifacts(&proofs, &match_verifies, golden_ref);
            print!("{}", verdict.summary_text);
            if let Some(md_path) = summary_md {
                if let Some(parent) = md_path.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
                }
                std::fs::write(&md_path, &verdict.summary_md)
                    .map_err(|e| format!("write {}: {e}", md_path.display()))?;
            }
            if !verdict.pass {
                return Err(format!("cross-platform comparison failed ({} error(s))", verdict.errors.len()));
            }
            Ok(())
        }
        "display-probe" => {
            let expect = crate::flag_str(args, "--expect-backend").unwrap_or("any");
            let size = crate::flag_str(args, "--size");
            let timeout = crate::flag_usize(args, "--timeout-secs").unwrap_or(30) as u64;
            let out = crate::flag_str(args, "--out").map(PathBuf::from);
            run_display_probe(expect, size, timeout, out.as_deref())
        }
        "lua-maths" => {
            let (hash, count, text) = crate::lua_vm::run_maths_probe().map_err(|e| format!("lua maths probe: {e}"))?;
            if let Some(p) = crate::flag_str(args, "--out") {
                let lines = text.replace(',', "\n");
                std::fs::write(p, format!("{lines}\n")).map_err(|e| format!("write {p}: {e}"))?;
            }
            println!("lua maths probe: {count} results, hash {}", hex_u64(hash));
            Ok(())
        }
        other => Err(format!("unknown platform-proof subcommand '{other}'\n{USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase4_selftest_checkpoints_match_golden_pin() {
        let sc = run_phase4_selftest(10_000, &[1000, 5000, 10_000]);
        assert_eq!(sc.ticks, 10_000);
        assert_eq!(sc.checkpoints.len(), 3);
        let want = format!("{:016x}", crate::golden::pinned("sim.selftest_10k"));
        assert_eq!(sc.final_hash, want);
        assert_eq!(sc.checkpoints.last().unwrap().hash, want);
    }

    #[test]
    fn golden_file_parser_reads_committed_pins() {
        let (rules, pins) = parse_golden_text(crate::golden::FILE).unwrap();
        assert_eq!(rules, RULES_VERSION);
        assert!(pins.contains_key("sim.selftest_10k"));
        assert!(pins.contains_key("ai.hard52_vs_normal_4242"));
        assert!(pins.contains_key("ai.hard_vs_normal_4242"));
    }

    #[test]
    fn loopback_lockstep_record_and_replay_equivalence_matches_every_turn_and_catches_tamper() {
        let dir = std::env::temp_dir().join(format!("farust-p114-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let manifest = record_matches(&dir, 300, 240).unwrap();
        assert_eq!(manifest.matches.len(), 2);
        assert_eq!(manifest.matches[0].turns, 100);
        assert_eq!(manifest.matches[1].turns, 80);

        // Verify with 1 thread and 2 threads against the recording.
        let v1 = verify_recorded_matches(&dir, &[1, 2], Some("sim-linux".into())).unwrap();
        let v2 = verify_recorded_matches(&dir, &[1, 2], Some("sim-arm64".into())).unwrap();
        assert_eq!(v1.matches.len(), 2);
        assert!(v1.matches.iter().all(|m| m.matched_recording));
        let cmp = compare_artifacts(&[], &[v1.clone(), v2], None);
        assert!(cmp.pass, "{}", cmp.summary_text);

        // JSON round-trip for manifest and match-verify report.
        let m_back = manifest_from_json(&manifest_to_json(&manifest)).unwrap();
        assert_eq!(m_back, manifest);
        let v_back = match_verify_from_json(&match_verify_to_json(&v1)).unwrap();
        assert_eq!(v_back, v1);

        // Tampering a single turn hash in the recording MUST fail verification cleanly.
        let turns_path = dir.join(&manifest.matches[0].turns_file);
        let orig = std::fs::read_to_string(&turns_path).unwrap();
        let mut lines: Vec<String> = orig.lines().map(str::to_string).collect();
        let last = lines.len() - 1;
        let (tick_s, hash_s) = lines[last].split_once(' ').unwrap();
        let flipped = u64::from_str_radix(hash_s, 16).unwrap() ^ 1;
        lines[last] = format!("{tick_s} {flipped:016x}");
        let tampered_text = format!("{}\n", lines.join("\n"));
        std::fs::write(&turns_path, &tampered_text).unwrap();
        // Update manifest SHA-256 so the per-turn desync check (not just SHA check) fires.
        let mut m_tampered = manifest.clone();
        m_tampered.matches[0].turns_sha256 = sha256_hex(tampered_text.as_bytes());
        std::fs::write(dir.join("manifest.json"), manifest_to_json(&m_tampered)).unwrap();
        let err = verify_recorded_matches(&dir, &[1], None).unwrap_err();
        assert!(err.contains("per-turn desync"), "expected per-turn desync error, got: {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compare_artifacts_passes_equal_platforms_and_rejects_divergence() {
        let base = ProofReport {
            label: "linux-x86_64".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            target_env: "gnu".into(),
            rules_version: RULES_VERSION,
            protocol_version: PROTOCOL_VERSION,
            threads_checked: vec![1, 4],
            scenarios: vec![ScenarioResult {
                name: "sim.selftest_10k".into(),
                golden_key: Some("sim.selftest_10k".into()),
                ticks: 10_000,
                units_alive: 1,
                shots_fired: 11,
                kills: 1,
                checkpoints: vec![
                    TickHash { tick: 5_000, hash: "000000000000aaaa".into() },
                    TickHash { tick: 10_000, hash: format!("{:016x}", crate::golden::pinned("sim.selftest_10k")) },
                ],
                final_hash: format!("{:016x}", crate::golden::pinned("sim.selftest_10k")),
                thread_hashes_match: true,
                wall_ms: 12,
            }],
        };
        let mut peer = base.clone();
        peer.label = "linux-aarch64".into();
        peer.arch = "aarch64".into();

        // JSON round-trip.
        let back = proof_from_json(&proof_to_json(&base)).unwrap();
        assert_eq!(back, base);

        let (g_rules, g_pins) = parse_golden_text(crate::golden::FILE).unwrap();
        let ok = compare_artifacts(&[base.clone(), peer.clone()], &[], Some((g_rules, &g_pins)));
        assert!(ok.pass, "{}", ok.summary_text);

        // Divergent intermediate checkpoint fails even if final hash matches.
        let mut bad_cp = peer.clone();
        bad_cp.scenarios[0].checkpoints[0].hash = "000000000000bbbb".into();
        let bad = compare_artifacts(&[base.clone(), bad_cp], &[], Some((g_rules, &g_pins)));
        assert!(!bad.pass);
        assert!(bad.errors.iter().any(|e| e.contains("checkpoint divergence")), "{:?}", bad.errors);

        // Phase 182: the Lua maths scenario is a real check; one function differing fails.
        let mut lua_base = base.clone();
        lua_base.scenarios.push(run_lua_maths_scenario().unwrap());
        let mut lua_peer = lua_base.clone();
        lua_peer.label = "windows-x86_64".into();
        lua_peer.scenarios[1].checkpoints[0].hash = "0000000000000001".into();
        let lua = compare_artifacts(&[lua_base.clone(), lua_peer], &[], Some((g_rules, &g_pins)));
        assert!(!lua.pass, "{}", lua.summary_text);
        assert!(lua.errors.iter().any(|e| e.contains("math.lua_maths")), "{:?}", lua.errors);
        assert!(lua.warnings.is_empty(), "{:?}", lua.warnings);
        let mut lua_peer = lua_base.clone();
        lua_peer.label = "windows-x86_64".into();
        lua_peer.scenarios[1].checkpoints[8].hash = "0000000000000001".into();
        assert!(!compare_artifacts(&[lua_base, lua_peer], &[], Some((g_rules, &g_pins))).pass, "the Lua VM checkpoint");

        // An advisory scenario (none in the stock suite since Phase 182) that differs warns but
        // does not fail.
        let mut adv_base = base.clone();
        let mut adv = run_lua_maths_scenario().unwrap();
        adv.name = format!("{ADVISORY_PREFIX}example");
        adv_base.scenarios.push(adv);
        let mut adv_peer = adv_base.clone();
        adv_peer.label = "windows-x86_64".into();
        adv_peer.scenarios[1].checkpoints[0].hash = "0000000000000001".into();
        let adv = compare_artifacts(&[adv_base, adv_peer], &[], Some((g_rules, &g_pins)));
        assert!(adv.pass, "{}", adv.summary_text);
        assert_eq!(adv.warnings.len(), 1, "{:?}", adv.warnings);
        assert!(adv.warnings[0].contains("checkpoints 1"), "{:?}", adv.warnings);

        // Divergent golden pin fails.
        let mut bad_pins = g_pins.clone();
        bad_pins.insert("sim.selftest_10k".into(), "deadbeefdeadbeef".into());
        let bad_g = compare_artifacts(&[base], &[], Some((g_rules, &bad_pins)));
        assert!(!bad_g.pass);
        assert!(bad_g.errors.iter().any(|e| e.contains("golden mismatch")), "{:?}", bad_g.errors);
    }
}
