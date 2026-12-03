//! Phase 91: desync bisector (`farust desync-bisect A B`).
//!
//! Inputs are two desync dumps (`desyncs/<stamp>-army<N>/` directories written by
//! [`crate::net::write_desync_dump`]) or plain `.farust-replay` files. A dump carries the
//! peer's executed command stream with 300-tick hash checkpoints and the final hash
//! (`commands.farust-replay`), and since Phase 91 also its per-tick live hash trail
//! (`hashes.txt`) and a full field dump of its live world at the dump tick (`state.txt`).
//!
//! The bisector re-simulates both command streams from their recorded start (seed, setups,
//! options, mission) side by side, one tick at a time, and cross-checks four sources:
//!
//! 1. **Command streams** — the first `(tick, army, command)` where the logs differ.
//! 2. **Re-simulation A vs B** — the first tick where the two re-simulated worlds hash
//!    differently (a reproducible divergence: different start or different commands). The
//!    field-level diff of both worlds at exactly that tick comes from
//!    [`Skirmish::state_dump`](crate::skirmish::Skirmish::state_dump).
//! 3. **Live vs re-simulation, per peer** — the first tick where a peer's recorded live hash
//!    (trail, checkpoint or final) differs from the deterministic re-simulation of its own
//!    commands: that peer's live sim did something the command stream does not explain
//!    (non-determinism, memory corruption, a different build). The fields come from the
//!    peer's live `state.txt` diffed against the re-simulation at the dump tick.
//! 4. **Live trails A vs B** — the first tick both peers recorded different hashes.
//!
//! The first divergent tick is the earliest of these. "Tick T" always means the state right
//! after the sim step that produced tick T; a command recorded at tick `t` is applied by the
//! step to `t + 1`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::replay::{Replay, ReplayHeader};
use crate::skirmish::{ArmyId, Command, FieldDiff, Skirmish, StateDump};

/// Desync-dump file names (see [`crate::net::write_desync_dump`]).
pub const REPLAY_FILE: &str = "commands.farust-replay";
pub const HASH_TRAIL_FILE: &str = "hashes.txt";
pub const STATE_FILE: &str = "state.txt";
pub(crate) const TRAIL_MAGIC: &str = "# farust-hash-trail 1";

/// `hashes.txt`: magic line, then `tick hash` (hex) per line.
pub fn trail_to_text<'a>(trail: impl IntoIterator<Item = &'a (u64, u64)>) -> String {
    let mut s = format!("{TRAIL_MAGIC}\n");
    for (t, h) in trail {
        s.push_str(&format!("{t} {h:016x}\n"));
    }
    s
}

pub fn parse_trail(text: &str) -> Result<Vec<(u64, u64)>, String> {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some(TRAIL_MAGIC) {
        return Err("not a farust hash trail (missing header)".into());
    }
    let mut out = Vec::new();
    for line in lines.filter(|l| !l.trim().is_empty()) {
        let (t, h) = line.trim().split_once(' ').ok_or_else(|| format!("bad hash trail line '{line}'"))?;
        let t = t.parse::<u64>().map_err(|_| format!("bad tick in hash trail line '{line}'"))?;
        let h = u64::from_str_radix(h.trim(), 16).map_err(|_| format!("bad hash in hash trail line '{line}'"))?;
        out.push((t, h));
    }
    Ok(out)
}

/// One side of the comparison.
#[derive(Debug, Clone)]
pub struct DumpInput {
    pub label: String,
    pub replay: Replay,
    /// Per-tick live hashes (empty for plain replays / pre-Phase-91 dumps).
    pub trail: Vec<(u64, u64)>,
    /// Live world at the dump tick (`state.txt`), if present.
    pub live_state: Option<StateDump>,
}

impl DumpInput {
    /// Loads a dump directory (or the directory holding a `commands.farust-replay`), or a
    /// plain replay file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let (dir, replay_path): (Option<PathBuf>, PathBuf) =
            if path.is_dir() { (Some(path.to_path_buf()), path.join(REPLAY_FILE)) } else { (None, path.to_path_buf()) };
        let replay = Replay::load(&replay_path)?;
        let mut trail = Vec::new();
        let mut live_state = None;
        if let Some(dir) = &dir {
            let tp = dir.join(HASH_TRAIL_FILE);
            if tp.is_file() {
                let text = std::fs::read_to_string(&tp).map_err(|e| format!("{}: {e}", tp.display()))?;
                trail = parse_trail(&text).map_err(|e| format!("{}: {e}", tp.display()))?;
            }
            let sp = dir.join(STATE_FILE);
            if sp.is_file() {
                let text = std::fs::read_to_string(&sp).map_err(|e| format!("{}: {e}", sp.display()))?;
                live_state = Some(StateDump::parse(&text).map_err(|e| format!("{}: {e}", sp.display()))?);
            }
        }
        let label =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
        Ok(Self { label, replay, trail, live_state })
    }

    /// Every live hash this input recorded: trail, checkpoints and the final hash.
    fn live_hashes(&self) -> BTreeMap<u64, u64> {
        let mut m: BTreeMap<u64, u64> = self.replay.checkpoints.iter().map(|c| (c.tick, c.hash)).collect();
        m.extend(self.trail.iter().copied());
        m.insert(self.replay.final_tick, self.replay.final_hash);
        m
    }
}

/// First differing entry of the two command streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandDiff {
    pub tick: u64,
    pub army: ArmyId,
    pub a: Option<String>,
    pub b: Option<String>,
}

/// Live-vs-re-simulation check of one input.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveCheck {
    /// Recorded live hashes compared against the re-simulation.
    pub hashes_checked: usize,
    /// First tick whose live hash differs from the re-simulation.
    pub first_bad_tick: Option<u64>,
    /// Last tick before it whose live hash matched (the divergence lies in `(good, bad]`).
    pub last_good_tick: Option<u64>,
    /// Tick of `fields` (the dump tick).
    pub fields_tick: Option<u64>,
    /// Live `state.txt` (a) vs re-simulation (b) at `fields_tick`.
    pub fields: Vec<FieldDiff>,
    /// The re-simulation ended early (game result) or could not reach the dump tick.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BisectReport {
    pub labels: [String; 2],
    pub final_ticks: [u64; 2],
    pub header_diffs: Vec<String>,
    pub command_diff: Option<CommandDiff>,
    /// Ticks both re-simulations ran through.
    pub compared_ticks: u64,
    pub resim_divergence: Option<u64>,
    pub resim_fields: Vec<FieldDiff>,
    pub live: [LiveCheck; 2],
    pub trail_divergence: Option<u64>,
    /// Ticks both inputs recorded a live hash for.
    pub trail_common: usize,
    /// Live `state.txt` A vs B, when both were dumped at the same tick.
    pub live_pair_fields: Vec<FieldDiff>,
    pub first_divergent_tick: Option<u64>,
    pub verdict: String,
}

impl BisectReport {
    /// The most specific field list: re-simulation at the exact tick, else live-vs-resim of
    /// the deviating peer(s), else live A vs B.
    pub fn fields(&self) -> &[FieldDiff] {
        if !self.resim_fields.is_empty() {
            return &self.resim_fields;
        }
        for l in &self.live {
            if l.first_bad_tick.is_some() && !l.fields.is_empty() {
                return &l.fields;
            }
        }
        &self.live_pair_fields
    }
}

fn header_diffs(a: &ReplayHeader, b: &ReplayHeader) -> Vec<String> {
    let mut d = Vec::new();
    if !a.map_id.eq_ignore_ascii_case(&b.map_id) {
        d.push(format!("map: {} != {}", a.map_id, b.map_id));
    }
    if a.seed != b.seed {
        d.push(format!("seed: {} != {}", a.seed, b.seed));
    }
    if a.setups != b.setups {
        d.push(format!("setups: {:?} != {:?}", a.setups, b.setups));
    }
    if a.options != b.options {
        d.push(format!("options: {:?} != {:?}", a.options, b.options));
    }
    if a.mods != b.mods {
        let show = |m: &[crate::mods::ModIdentity]| m.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ");
        d.push(format!("mods: [{}] != [{}]", show(&a.mods), show(&b.mods)));
    }
    if a.rules != b.rules {
        d.push(format!("rules: v{} != v{}", a.rules, b.rules));
    }
    if a.mission != b.mission {
        d.push("mission script differs".to_string());
    }
    d
}

fn command_diff(a: &Replay, b: &Replay) -> Option<CommandDiff> {
    let limit = a.final_tick.min(b.final_tick);
    let ca: Vec<_> = a.commands.iter().filter(|c| c.tick < limit).collect();
    let cb: Vec<_> = b.commands.iter().filter(|c| c.tick < limit).collect();
    let show = |c: &Command| format!("{c:?}");
    for i in 0..ca.len().max(cb.len()) {
        match (ca.get(i), cb.get(i)) {
            (Some(x), Some(y)) if x == y => {}
            (x, y) => {
                let (tick, army) = match (x, y) {
                    (Some(x), Some(y)) => (x.tick, x.army).min((y.tick, y.army)),
                    (Some(x), None) => (x.tick, x.army),
                    (None, Some(y)) => (y.tick, y.army),
                    (None, None) => unreachable!(),
                };
                // Report what each side issued at that (tick, army) slot.
                let at = |c: Option<&&crate::replay::ReplayCommand>| {
                    c.filter(|c| (c.tick, c.army) == (tick, army)).map(|c| show(&c.command))
                };
                return Some(CommandDiff { tick, army, a: at(x), b: at(y) });
            }
        }
    }
    None
}

/// Applies the commands recorded at the current tick, then steps once.
fn advance(world: &mut Skirmish, replay: &Replay, idx: &mut usize) {
    let t = world.tick();
    while *idx < replay.commands.len() && replay.commands[*idx].tick < t {
        *idx += 1; // stale (recorded for a tick already passed): never applied live either
    }
    while *idx < replay.commands.len() && replay.commands[*idx].tick == t {
        let c = &replay.commands[*idx];
        world.issue(c.army, c.command.clone());
        *idx += 1;
    }
    world.step();
}

/// Runs the bisection. `make_world` builds the tick-0 world of a replay header (map,
/// catalog, options, mission) — FA data in the CLI, synthetic worlds in tests.
pub fn bisect(
    a: &DumpInput,
    b: &DumpInput,
    make_world: &mut dyn FnMut(&ReplayHeader) -> Result<Skirmish, String>,
) -> Result<BisectReport, String> {
    let mut rep = BisectReport {
        labels: [a.label.clone(), b.label.clone()],
        final_ticks: [a.replay.final_tick, b.replay.final_tick],
        header_diffs: header_diffs(&a.replay.header, &b.replay.header),
        command_diff: command_diff(&a.replay, &b.replay),
        ..BisectReport::default()
    };
    let inputs = [a, b];
    let mut worlds = [make_world(&a.replay.header)?, make_world(&b.replay.header)?];
    let live: [BTreeMap<u64, u64>; 2] = [a.live_hashes(), b.live_hashes()];
    let mut idx = [0usize; 2];

    // Live trails A vs B on the ticks both recorded.
    rep.trail_divergence = live[0].iter().find(|(t, h)| live[1].get(t).is_some_and(|hb| hb != *h)).map(|(t, _)| *t);
    rep.trail_common = live[0].keys().filter(|t| live[1].contains_key(t)).count();

    let check = |side: usize, w: &Skirmish, rep: &mut BisectReport| {
        let t = w.tick();
        let lc = &mut rep.live[side];
        if let Some(&h) = live[side].get(&t) {
            lc.hashes_checked += 1;
            if h != w.state_hash() {
                if lc.first_bad_tick.is_none() {
                    lc.first_bad_tick = Some(t);
                }
            } else if lc.first_bad_tick.is_none() {
                lc.last_good_tick = Some(t);
            }
        }
        if t == inputs[side].replay.final_tick
            && let Some(ls) = &inputs[side].live_state
            && ls.tick == t
            && ls.hash != w.state_hash()
        {
            lc.fields_tick = Some(t);
            lc.fields = ls.diff(&w.state_dump());
        }
    };
    check(0, &worlds[0], &mut rep);
    check(1, &worlds[1], &mut rep);
    if worlds[0].state_hash() != worlds[1].state_hash() {
        rep.resim_divergence = Some(0);
        rep.resim_fields = worlds[0].state_dump().diff(&worlds[1].state_dump());
    }
    loop {
        let mut progressed = false;
        for side in 0..2 {
            let w = &mut worlds[side];
            if w.tick() < inputs[side].replay.final_tick && w.result().is_none() {
                advance(w, &inputs[side].replay, &mut idx[side]);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
        for side in 0..2 {
            let (w0, w1) = (&worlds[0], &worlds[1]);
            let w = if side == 0 { w0 } else { w1 };
            check(side, w, &mut rep);
        }
        let (w0, w1) = (&worlds[0], &worlds[1]);
        if w0.tick() == w1.tick() {
            rep.compared_ticks = w0.tick();
            if rep.resim_divergence.is_none() && w0.state_hash() != w1.state_hash() {
                rep.resim_divergence = Some(w0.tick());
                rep.resim_fields = w0.state_dump().diff(&w1.state_dump());
            }
        }
    }
    for side in 0..2 {
        let w = &worlds[side];
        if w.tick() < inputs[side].replay.final_tick {
            rep.live[side].note = Some(format!(
                "re-simulation stopped at tick {} (game ended) before the dump tick {}",
                w.tick(),
                inputs[side].replay.final_tick
            ));
        }
    }
    if let (Some(sa), Some(sb)) = (&a.live_state, &b.live_state)
        && sa.tick == sb.tick
        && sa.hash != sb.hash
    {
        rep.live_pair_fields = sa.diff(sb);
    }
    rep.first_divergent_tick =
        [rep.resim_divergence, rep.trail_divergence, rep.live[0].first_bad_tick, rep.live[1].first_bad_tick]
            .into_iter()
            .flatten()
            .min();
    rep.verdict = verdict(&rep);
    Ok(rep)
}

fn verdict(r: &BisectReport) -> String {
    let [la, lb] = &r.labels;
    let live_bad: Vec<String> = (0..2)
        .filter_map(|i| r.live[i].first_bad_tick.map(|t| (i, t)))
        .map(|(i, t)| format!("{} left its deterministic re-simulation at tick {t}", r.labels[i]))
        .collect();
    match (r.resim_divergence, live_bad.is_empty()) {
        (Some(t), _) => {
            let cause = if !r.header_diffs.is_empty() {
                format!("different start ({})", r.header_diffs.join("; "))
            } else if let Some(c) = &r.command_diff {
                format!("different command streams from tick {} (army {})", c.tick, c.army)
            } else {
                "identical inputs re-simulated differently (non-deterministic sim on this machine)".to_string()
            };
            format!("REPRODUCIBLE divergence at tick {t}: {cause}")
        }
        (None, false) => format!(
            "NON-REPRODUCIBLE divergence: both command streams re-simulate identically, but {}; the live game state \
             changed outside the command stream (non-determinism, memory corruption or a different build)",
            live_bad.join(" and ")
        ),
        (None, true) => match r.trail_divergence {
            Some(t) => format!(
                "live hashes of {la} and {lb} differ from tick {t}, but neither differs from its own re-simulation \
                 (dumps from different matches or builds?)"
            ),
            None => format!("no divergence found: {la} and {lb} agree on all {} compared ticks", r.compared_ticks),
        },
    }
}

fn opt_str(v: &Option<String>) -> String {
    v.clone().unwrap_or_else(|| "<absent>".into())
}

/// Human-readable report (at most `max_fields` field lines per list).
pub fn format_text(r: &BisectReport, max_fields: usize) -> String {
    let mut s = String::new();
    let [la, lb] = &r.labels;
    s.push_str(&format!(
        "desync bisect: A = {la} (dump tick {}), B = {lb} (dump tick {})\n",
        r.final_ticks[0], r.final_ticks[1]
    ));
    match r.first_divergent_tick {
        Some(t) => s.push_str(&format!("FIRST DIVERGENT TICK: {t}\n")),
        None => s.push_str("FIRST DIVERGENT TICK: none\n"),
    }
    s.push_str(&format!("verdict: {}\n", r.verdict));
    for d in &r.header_diffs {
        s.push_str(&format!("start differs: {d}\n"));
    }
    if let Some(c) = &r.command_diff {
        s.push_str(&format!(
            "first command difference: tick {} army {} (applied by the step to tick {})\n  A: {}\n  B: {}\n",
            c.tick,
            c.army,
            c.tick + 1,
            opt_str(&c.a),
            opt_str(&c.b)
        ));
    }
    let list = |s: &mut String, title: String, f: &[FieldDiff]| {
        s.push_str(&format!("{title} ({} field{}):\n", f.len(), if f.len() == 1 { "" } else { "s" }));
        for d in f.iter().take(max_fields) {
            s.push_str(&format!("  {}\n", d.describe()));
        }
        if f.len() > max_fields {
            s.push_str(&format!("  ... {} more (--max-fields)\n", f.len() - max_fields));
        }
    };
    match r.resim_divergence {
        Some(t) => list(&mut s, format!("re-simulation A vs B differs at tick {t}"), &r.resim_fields),
        None => s.push_str(&format!("re-simulation A vs B: identical for {} ticks\n", r.compared_ticks)),
    }
    match r.trail_divergence {
        Some(t) => s.push_str(&format!(
            "recorded live hashes A vs B first differ at tick {t} ({} ticks recorded by both)\n",
            r.trail_common
        )),
        None => s.push_str(&format!("recorded live hashes A vs B agree ({} ticks recorded by both)\n", r.trail_common)),
    }
    for (i, l) in r.live.iter().enumerate() {
        let name = &r.labels[i];
        match l.first_bad_tick {
            Some(t) => {
                let good = l.last_good_tick.map(|g| format!(" (last matching tick {g})")).unwrap_or_default();
                s.push_str(&format!("{name}: live state left the re-simulation at tick {t}{good}\n"));
                if let Some(ft) = l.fields_tick {
                    list(&mut s, format!("{name}: live state.txt vs re-simulation at tick {ft}"), &l.fields);
                }
            }
            None => {
                s.push_str(&format!("{name}: live hashes match the re-simulation ({} checked)\n", l.hashes_checked))
            }
        }
        if let Some(n) = &l.note {
            s.push_str(&format!("{name}: {n}\n"));
        }
    }
    if !r.live_pair_fields.is_empty() {
        list(&mut s, "live state.txt A vs B".to_string(), &r.live_pair_fields);
    }
    s
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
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

fn json_opt_u64(v: Option<u64>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "null".into())
}

fn json_opt_str(v: &Option<String>) -> String {
    v.as_deref().map(json_str).unwrap_or_else(|| "null".into())
}

fn json_fields(f: &[FieldDiff]) -> String {
    let items: Vec<String> = f
        .iter()
        .map(|d| {
            format!("{{\"path\":{},\"a\":{},\"b\":{}}}", json_str(&d.path), json_opt_str(&d.a), json_opt_str(&d.b))
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// Machine-readable report (`farust-desync-bisect-1`).
pub fn format_json(r: &BisectReport) -> String {
    let cmd = match &r.command_diff {
        Some(c) => format!(
            "{{\"tick\":{},\"army\":{},\"a\":{},\"b\":{}}}",
            c.tick,
            c.army,
            json_opt_str(&c.a),
            json_opt_str(&c.b)
        ),
        None => "null".into(),
    };
    let live: Vec<String> = r
        .live
        .iter()
        .map(|l| {
            format!(
                "{{\"hashes_checked\":{},\"first_bad_tick\":{},\"last_good_tick\":{},\"fields_tick\":{},\"fields\":{},\"note\":{}}}",
                l.hashes_checked,
                json_opt_u64(l.first_bad_tick),
                json_opt_u64(l.last_good_tick),
                json_opt_u64(l.fields_tick),
                json_fields(&l.fields),
                json_opt_str(&l.note)
            )
        })
        .collect();
    format!(
        "{{\"format\":\"farust-desync-bisect-1\",\"a\":{},\"b\":{},\"final_ticks\":[{},{}],\"first_divergent_tick\":{},\
         \"verdict\":{},\"header_diffs\":[{}],\"command_diff\":{cmd},\"compared_ticks\":{},\"resim_divergence\":{},\
         \"resim_fields\":{},\"trail_divergence\":{},\"trail_common\":{},\"live\":[{}],\"live_pair_fields\":{},\"fields\":{}}}",
        json_str(&r.labels[0]),
        json_str(&r.labels[1]),
        r.final_ticks[0],
        r.final_ticks[1],
        json_opt_u64(r.first_divergent_tick),
        json_str(&r.verdict),
        r.header_diffs.iter().map(|d| json_str(d)).collect::<Vec<_>>().join(","),
        r.compared_ticks,
        json_opt_u64(r.resim_divergence),
        json_fields(&r.resim_fields),
        json_opt_u64(r.trail_divergence),
        r.trail_common,
        live.join(","),
        json_fields(&r.live_pair_fields),
        json_fields(r.fields()),
    )
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

const USAGE: &str = "usage: farust desync-bisect <A> <B> [GAME_DIR] [--json] [--out FILE] [--max-fields N]\n       \
                     farust desync-bisect --demo [--json]   (synthetic map, no game data)\n  \
                     A / B: desync dump directories (desyncs/<stamp>-army<N>/) or .farust-replay files";

/// Builds the tick-0 world of `header`: the synthetic profile map when the header names it
/// (no game data needed), otherwise FA data from `game_dir`.
fn cli_world(header: &ReplayHeader, game_dir: &Path) -> Result<Skirmish, String> {
    if header.map_id.eq_ignore_ascii_case(crate::sim_profile::SYNTH_MAP_ID) {
        let (map, catalog) = crate::sim_profile::synthetic_map_and_catalog();
        return header.build_world(catalog, &map, "desync-bisect input");
    }
    let mut catalog = crate::skirmish::Catalog::load(game_dir)?;
    if let Some(src) = &header.mission {
        crate::mission::ensure_mission_types_src(src, &mut catalog, game_dir)?;
    }
    let map = crate::skirmish::MapContext::load(game_dir, &header.map_id)?;
    header.build_world(catalog, &map, "desync-bisect input")
}

pub fn cmd_desync_bisect(args: &[String]) -> Result<(), String> {
    let flag = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
    let json = args.iter().any(|a| a == "--json");
    let max_fields = flag("--max-fields").and_then(|v| v.parse::<usize>().ok()).unwrap_or(40);
    let report = if args.iter().any(|a| a == "--demo") {
        let dir = std::env::temp_dir().join(format!("farust-desync-bisect-demo-{}", std::process::id()));
        let r = demo(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        r?
    } else {
        let mut pos = Vec::new();
        let mut i = 2;
        while i < args.len() {
            if matches!(args[i].as_str(), "--out" | "--max-fields") {
                i += 2;
                continue;
            }
            if !args[i].starts_with("--") {
                pos.push(PathBuf::from(&args[i]));
            }
            i += 1;
        }
        if pos.len() < 2 {
            return Err(USAGE.to_string());
        }
        let game_dir = pos.get(2).cloned().unwrap_or_else(crate::scd::default_game_dir);
        let a = DumpInput::load(&pos[0])?;
        let b = DumpInput::load(&pos[1])?;
        bisect(&a, &b, &mut |h| cli_world(h, &game_dir))?
    };
    let out = if json { format_json(&report) } else { format_text(&report, max_fields) };
    match flag("--out") {
        Some(p) => {
            std::fs::write(&p, format!("{out}\n")).map_err(|e| format!("failed to write {p}: {e}"))?;
            eprintln!("desync bisect report written to {p}");
        }
        None => println!("{out}"),
    }
    Ok(())
}

/// Tick at which the demo's second log gets its extra command.
pub const DEMO_INJECT_TICK: u64 = 120;

/// `--demo`: two AI-vs-AI command logs on the synthetic map that differ by one extra `Stop`
/// command for army 0's commander at [`DEMO_INJECT_TICK`]; both are saved as replays under
/// `dir`, loaded back and bisected. Needs no game data.
pub fn demo(dir: &Path) -> Result<BisectReport, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let ticks = 300;
    let mut paths = Vec::new();
    for (name, inject) in [("A.farust-replay", false), ("B.farust-replay", true)] {
        let replay = crate::sim_profile::record_ai_match(ticks, |w, t| {
            if inject && t == DEMO_INJECT_TICK {
                let acu = w.commander_of(0).map(|u| u.id).ok_or("demo: army 0 has no commander")?;
                return Ok(vec![(0, Command::Stop { units: vec![acu] })]);
            }
            Ok(Vec::new())
        })?;
        let p = dir.join(name);
        replay.save(&p)?;
        paths.push(p);
    }
    let a = DumpInput::load(&paths[0])?;
    let b = DumpInput::load(&paths[1])?;
    bisect(&a, &b, &mut |h| cli_world(h, Path::new("/nonexistent")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_trail_round_trips() {
        let t = vec![(1, 0xdead_beef), (2, 7), (3, u64::MAX)];
        assert_eq!(parse_trail(&trail_to_text(&t)).unwrap(), t);
        assert!(parse_trail("nope\n1 2\n").is_err());
    }

    /// Exit (command flavour): two logs that differ by one command are pinpointed to the
    /// step that applies it, with the field-level diff at exactly that tick.
    #[test]
    fn demo_pinpoints_an_extra_command_to_its_tick_and_fields() {
        let dir = std::env::temp_dir().join(format!("farust-bisect-demo-test-{}", std::process::id()));
        let r = demo(&dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let c = r.command_diff.clone().expect("command difference");
        assert_eq!((c.tick, c.army), (DEMO_INJECT_TICK, 0), "{c:?}");
        assert!(c.a.is_none() && c.b.as_deref().is_some_and(|s| s.starts_with("Stop")), "{c:?}");
        assert_eq!(r.resim_divergence, Some(DEMO_INJECT_TICK + 1), "{}", format_text(&r, 20));
        assert_eq!(r.first_divergent_tick, Some(DEMO_INJECT_TICK + 1));
        assert!(r.header_diffs.is_empty());
        // The stopped commander's orders / motion are among the differing fields.
        let acu = r.fields().iter().find(|f| f.path.starts_with("units[") && f.path.contains("].orders"));
        assert!(acu.is_some(), "{}", format_text(&r, 50));
        assert!(r.fields().iter().any(|f| f.path == "commands_applied"), "{}", format_text(&r, 50));
        assert!(r.verdict.starts_with("REPRODUCIBLE divergence at tick 121"), "{}", r.verdict);
        // Each side's live hashes are its own re-simulation.
        assert!(r.live.iter().all(|l| l.first_bad_tick.is_none() && l.hashes_checked > 0));
        let j = format_json(&r);
        assert!(j.contains("\"first_divergent_tick\":121") && j.contains("\"resim_divergence\":121"), "{j}");
    }
}
