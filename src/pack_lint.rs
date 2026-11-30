//! Phase 88: map & mission validation — `farust map-lint` and `farust mission-lint`.
//!
//! Map lint (a map folder or an installed map id): scenario / save / script files present and
//! referenced paths resolvable, Lua bracket / string balance with line numbers, the `.scmap`
//! parses and matches the scenario size, every army has a start marker, markers inside the map,
//! resources not under water or stacked, start spots connected by land, the folder fits the
//! lobby map sync cap.
//!
//! Mission lint (a `.farust-mission` file): every syntax error with its line (the parser stops
//! at the first one, so the offending line is blanked and parsing resumes), the map installed,
//! every referenced marker / area present on it, unit ids known to the catalog, objectives that
//! no trigger completes, and an **unreachable objectives** detector:
//! * static — each objective's target (its marker / area, and the regions of the `count`
//!   conditions of the triggers that complete it) must lie on the map, inside some phase's
//!   playable area, and in the land / amphibious pathing domain of the player's start;
//! * dynamic (`--run TICKS`) — the mission runs headless (the player army optionally played by
//!   `--human-ai`, `--trace MIN` prints the Phase 49 trace) and every objective that never
//!   completed is reported with whether its completing triggers ever fired.

use std::collections::{BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::mission::{Action, Cond, Mission, ObjectiveMarker, ObjectiveState, Place, PlayArea, Region, UnitGoal};
use crate::pathfinding::PathGrid;
use crate::scenario::{self, MapFiles};
use crate::sim::SCALE;
use crate::skirmish::{Catalog, MapContext};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub level: Level,
    /// File the issue is in (empty = the pack as a whole).
    pub file: String,
    pub line: Option<usize>,
    pub msg: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lvl = match self.level {
            Level::Error => "error",
            Level::Warning => "warning",
        };
        match (self.file.is_empty(), self.line) {
            (true, _) => write!(f, "{lvl}: {}", self.msg),
            (false, Some(l)) => write!(f, "{lvl}: {}:{l}: {}", self.file, self.msg),
            (false, None) => write!(f, "{lvl}: {}: {}", self.file, self.msg),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub issues: Vec<Issue>,
    /// Informational lines (map identity, run summary, trace).
    pub notes: Vec<String>,
    /// Objective ids found never completable (static or dynamic).
    pub unreachable: BTreeSet<String>,
}

impl Report {
    fn push(&mut self, level: Level, file: &str, line: Option<usize>, msg: impl Into<String>) {
        self.issues.push(Issue { level, file: file.to_string(), line, msg: msg.into() });
    }

    pub fn errors(&self) -> usize {
        self.issues.iter().filter(|i| i.level == Level::Error).count()
    }

    pub fn warnings(&self) -> usize {
        self.issues.iter().filter(|i| i.level == Level::Warning).count()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn has(&self, needle: &str) -> bool {
        self.issues.iter().any(|i| i.msg.contains(needle))
    }
}

// ---------------------------------------------------------------------------
// Lua structure check
// ---------------------------------------------------------------------------

/// Bracket / string balance of Lua source: `(line, message)` per problem (strings, `--`
/// comments and `[[long]]` strings / comments understood).
pub fn lua_syntax_check(text: &str) -> Vec<(usize, String)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut stack: Vec<(u8, usize)> = Vec::new();
    let (mut i, mut line) = (0usize, 1usize);
    while i < b.len() {
        let c = b[i];
        match c {
            b'\n' => {
                line += 1;
                i += 1;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                if b.get(i + 2) == Some(&b'[') && b.get(i + 3) == Some(&b'[') {
                    let start = line;
                    i += 4;
                    loop {
                        if i + 1 >= b.len() {
                            out.push((start, "unterminated --[[ comment".to_string()));
                            return out;
                        }
                        if b[i] == b'\n' {
                            line += 1;
                        }
                        if b[i] == b']' && b[i + 1] == b']' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                } else {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                }
            }
            b'[' if b.get(i + 1) == Some(&b'[') => {
                let start = line;
                i += 2;
                loop {
                    if i + 1 >= b.len() {
                        out.push((start, "unterminated [[ string".to_string()));
                        return out;
                    }
                    if b[i] == b'\n' {
                        line += 1;
                    }
                    if b[i] == b']' && b[i + 1] == b']' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            b'"' | b'\'' => {
                let start = line;
                i += 1;
                loop {
                    match b.get(i) {
                        None | Some(b'\n') => {
                            out.push((start, "unterminated string".to_string()));
                            break;
                        }
                        Some(b'\\') => i += 2,
                        Some(&q) if q == c => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            b'{' | b'(' | b'[' => {
                stack.push((c, line));
                i += 1;
            }
            b'}' | b')' | b']' => {
                let want = match c {
                    b'}' => b'{',
                    b')' => b'(',
                    _ => b'[',
                };
                match stack.pop() {
                    Some((o, _)) if o == want => {}
                    Some((o, l)) => {
                        out.push((line, format!("'{}' closes '{}' opened on line {l}", c as char, o as char)));
                    }
                    None => out.push((line, format!("unmatched '{}'", c as char))),
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    for (o, l) in stack {
        out.push((l, format!("'{}' is never closed", o as char)));
    }
    out
}

/// 1-based line of the first line of `text` containing `needle` (case-insensitive).
fn line_of(text: &str, needle: &str) -> Option<usize> {
    let n = needle.to_ascii_lowercase();
    text.lines().position(|l| l.to_ascii_lowercase().contains(&n)).map(|i| i + 1)
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string())
}

// ---------------------------------------------------------------------------
// Pathing domains
// ---------------------------------------------------------------------------

/// Connected passable region of `grid` around `start` (4-neighbour flood fill; a blocked start
/// cell uses its nearest passable cell within 3 cells).
pub fn reachable_cells(grid: &PathGrid, start: (i64, i64)) -> Vec<bool> {
    let (w, h) = (grid.width, grid.height);
    let mut seen = vec![false; (w * h) as usize];
    let (sx, sz) = grid.world_to_cell(start.0, start.1);
    let mut first = None;
    'find: for r in 0..=3i64 {
        for dz in -r..=r {
            for dx in -r..=r {
                let (x, z) = (sx as i64 + dx, sz as i64 + dz);
                if x >= 0 && z >= 0 && x < w as i64 && z < h as i64 && !grid.is_blocked(x as u32, z as u32) {
                    first = Some((x as u32, z as u32));
                    break 'find;
                }
            }
        }
    }
    let Some(first) = first else {
        return seen;
    };
    let mut q = VecDeque::from([first]);
    seen[(first.1 * w + first.0) as usize] = true;
    while let Some((x, z)) = q.pop_front() {
        let n = [(x.wrapping_sub(1), z), (x + 1, z), (x, z.wrapping_sub(1)), (x, z + 1)];
        for (nx, nz) in n {
            if nx < w && nz < h && !seen[(nz * w + nx) as usize] && !grid.is_blocked(nx, nz) {
                seen[(nz * w + nx) as usize] = true;
                q.push_back((nx, nz));
            }
        }
    }
    seen
}

/// Whether any cell of the rectangle `(x0, z0, x1, z1)` (milli) is in `region` of `grid`.
fn rect_reached(grid: &PathGrid, region: &[bool], r: (i64, i64, i64, i64)) -> bool {
    let (ax, az) = grid.world_to_cell(r.0.min(r.2), r.1.min(r.3));
    let (bx, bz) = grid.world_to_cell(r.0.max(r.2), r.1.max(r.3));
    (az..=bz).any(|z| (ax..=bx).any(|x| region.get((z * grid.width + x) as usize).copied().unwrap_or(false)))
}

// ---------------------------------------------------------------------------
// Map lint
// ---------------------------------------------------------------------------

/// Resolves `target` (a map folder or an installed map id) to its files.
pub fn resolve_map(target: &str, game_dir: &Path) -> Result<MapFiles, String> {
    let p = Path::new(target);
    if p.is_dir() {
        let id = file_name(p);
        return scenario::map_files_from_dir(&id, p, game_dir, scenario::MapSource::Env)?
            .ok_or_else(|| format!("{} has no *_scenario.lua", p.display()));
    }
    scenario::find_map(game_dir, target)
}

/// Lints the map folder `dir` (listed as `id`).
pub fn lint_map(dir: &Path, game_dir: &Path) -> Report {
    let mut r = Report::default();
    let id = file_name(dir);
    let files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect())
        .unwrap_or_default();
    let scen: Vec<&PathBuf> =
        files.iter().filter(|p| file_name(p).to_ascii_lowercase().ends_with("_scenario.lua")).collect();
    let Some(scen_path) = scen.first().copied() else {
        r.push(Level::Error, &id, None, "no *_scenario.lua in the map folder");
        return r;
    };
    if scen.len() > 1 {
        r.push(Level::Warning, &id, None, format!("{} *_scenario.lua files; the first is used", scen.len()));
    }
    let scen_name = file_name(scen_path);
    let scen_text = std::fs::read(scen_path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    for (l, m) in lua_syntax_check(&scen_text) {
        r.push(Level::Error, &scen_name, Some(l), m);
    }
    let meta = match scenario::parse_scenario(&scen_text, &id) {
        Ok(m) => m,
        Err(e) => {
            r.push(Level::Error, &scen_name, None, e);
            return r;
        }
    };
    let mf = match scenario::map_files_from_dir(&id, dir, game_dir, scenario::MapSource::Env) {
        Ok(Some(m)) => m,
        Ok(None) => return r,
        Err(e) => {
            r.push(Level::Error, &scen_name, None, e);
            return r;
        }
    };
    // Referenced files: map / save / script.
    let local = |vfs: &str| {
        let base = vfs.replace('\\', "/").rsplit('/').next().unwrap_or("").to_ascii_lowercase();
        files.iter().find(|p| !base.is_empty() && file_name(p).to_ascii_lowercase() == base).cloned()
    };
    let script_vfs = line_of(&scen_text, "script")
        .and_then(|l| scen_text.lines().nth(l - 1))
        .and_then(|l| l.split(['\'', '"']).nth(1))
        .map(str::to_string);
    for (what, vfs) in
        [("map", Some(meta.map_vfs_path.clone())), ("save", Some(meta.save_vfs_path.clone())), ("script", script_vfs)]
    {
        let Some(vfs) = vfs.filter(|v| !v.is_empty()) else {
            let lvl = if what == "script" { Level::Warning } else { Level::Error };
            r.push(lvl, &scen_name, None, format!("no {what} path"));
            continue;
        };
        let line = line_of(&scen_text, &vfs);
        let found = local(&vfs).or_else(|| scenario::resolve_vfs_path(game_dir, &vfs).filter(|p| p.is_file()));
        if found.is_none() {
            let lvl = if what == "script" { Level::Warning } else { Level::Error };
            r.push(lvl, &scen_name, line, format!("{what} = '{vfs}' not found (folder or game data)"));
        } else if !vfs.to_ascii_lowercase().contains(&format!("/maps/{}/", id.to_ascii_lowercase()))
            && local(&vfs).is_some()
        {
            r.push(Level::Warning, &scen_name, line, format!("{what} path '{vfs}' names another folder than '{id}'"));
        }
    }
    // The .scmap.
    let scmap = match mf.scmap_path.as_deref().map(crate::scmap::ScMap::parse_file) {
        Some(Ok(s)) => Some(s),
        Some(Err(e)) => {
            r.push(Level::Error, &mf.scmap_path.as_deref().map(file_name).unwrap_or_default(), None, e);
            None
        }
        None => None,
    };
    if let Some(s) = &scmap
        && (meta.size.0 as f32 - s.map_width).abs() > 0.5
    {
        r.push(
            Level::Warning,
            &scen_name,
            line_of(&scen_text, "size"),
            format!("size {{{}, {}}} but the .scmap is {}x{}", meta.size.0, meta.size.1, s.map_width, s.map_height),
        );
    }
    // The save file: syntax, armies, markers.
    let Some(save_path) = mf.save_path.as_deref() else {
        return r;
    };
    let save_name = file_name(save_path);
    let save_text = std::fs::read(save_path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    for (l, m) in lua_syntax_check(&save_text) {
        r.push(Level::Error, &save_name, Some(l), m);
    }
    let markers = match scenario::parse_save_markers(&save_text, &meta.armies) {
        Ok(m) => m,
        Err(e) => {
            r.push(Level::Error, &save_name, None, e);
            return r;
        }
    };
    let data = scenario::parse_save_mission_data(&save_text).unwrap_or_default();
    for a in &meta.armies {
        if !data.markers.keys().any(|k| k.eq_ignore_ascii_case(a)) {
            r.push(Level::Error, &save_name, None, format!("army {a} has no start marker"));
        }
    }
    let skirmish = meta.scenario_type.eq_ignore_ascii_case("skirmish");
    if skirmish && meta.armies.len() < 2 {
        r.push(Level::Error, &scen_name, None, format!("skirmish map with {} army(ies)", meta.armies.len()));
    }
    if let Some(s) = &scmap {
        let (w, h) = (s.map_width, s.map_height);
        for (name, p) in &data.markers {
            if p[0] < 0.0 || p[2] < 0.0 || p[0] > w || p[2] > h {
                r.push(
                    Level::Warning,
                    &save_name,
                    line_of(&save_text, &format!("['{name}']")),
                    format!("marker '{name}' at {:.0},{:.0} is outside the {w}x{h} map", p[0], p[2]),
                );
            }
        }
        for (name, a) in &data.areas {
            if a[0] < 0.0 || a[1] < 0.0 || a[2] > w || a[3] > h || a[2] <= a[0] || a[3] <= a[1] {
                r.push(
                    Level::Warning,
                    &save_name,
                    line_of(&save_text, name),
                    format!("area '{name}' is degenerate or off the map"),
                );
            }
        }
        let water = s.water.has_water.then_some(s.water.elevation);
        for (kind, list) in [("mass", &markers.mass_points), ("hydrocarbon", &markers.hydro_points)] {
            for (i, m) in list.iter().enumerate() {
                if water.is_some_and(|wl| m.position[1] <= wl) {
                    r.push(
                        Level::Warning,
                        &save_name,
                        line_of(&save_text, &m.name),
                        format!("{kind} '{}' is under water", m.name),
                    );
                }
                if let Some(o) = list[..i].iter().find(|o| {
                    (o.position[0] - m.position[0]).abs() < 1.0 && (o.position[2] - m.position[2]).abs() < 1.0
                }) {
                    r.push(
                        Level::Warning,
                        &save_name,
                        line_of(&save_text, &m.name),
                        format!("{kind} '{}' sits on '{}'", m.name, o.name),
                    );
                }
            }
        }
        // Start spots in one land (or amphibious) domain.
        let (land, _naval, amphib) =
            crate::flowfield::build_domain_grids(s, crate::skirmish::GRID_STEP, crate::skirmish::GRID_MAX_SLOPE_MILLI);
        let q = |v: f32| (v as f64 * SCALE as f64).round() as i64;
        if let Some(first) = markers.start_spots.first() {
            let from = (q(first.position[0]), q(first.position[2]));
            let lr = reachable_cells(&land, from);
            let ar = reachable_cells(&amphib, from);
            for sp in markers.start_spots.iter().skip(1) {
                let (x, z) = (q(sp.position[0]), q(sp.position[2]));
                let rect = (x - 2 * SCALE, z - 2 * SCALE, x + 2 * SCALE, z + 2 * SCALE);
                if !rect_reached(&land, &lr, rect) {
                    let how =
                        if rect_reached(&amphib, &ar, rect) { "amphibious units only" } else { "air / naval only" };
                    r.push(
                        Level::Warning,
                        &save_name,
                        line_of(&save_text, &format!("['{}']", sp.name)),
                        format!("start {} cannot reach {} by land ({how})", first.name, sp.name),
                    );
                }
            }
        }
    }
    // Lobby map sync limits.
    match crate::map_pack::hash_map_dir(dir) {
        Ok(d) => {
            r.notes.push(format!(
                "identity: {} #{:016x} ({} file(s), {:.1} MiB)",
                id,
                d.hash,
                d.files,
                d.bytes as f64 / (1024.0 * 1024.0)
            ));
            if d.bytes as usize > crate::map_pack::MAX_MAP_BUNDLE_BYTES {
                r.push(Level::Warning, &id, None, "larger than the lobby map sync cap: peers without it cannot join");
            }
            if d.files > crate::map_pack::MAX_MAP_BUNDLE_FILES {
                r.push(Level::Warning, &id, None, "more files than the lobby map sync allows");
            }
        }
        Err(e) => r.push(Level::Error, &id, None, e),
    }
    if let Err(e) = crate::map_pack::valid_map_id(&id) {
        r.push(Level::Warning, &id, None, format!("{e}: lobby map sync refuses this folder name"));
    }
    r
}

// ---------------------------------------------------------------------------
// Mission lint
// ---------------------------------------------------------------------------

/// Options of [`lint_mission`].
#[derive(Default)]
pub struct MissionLintOpts<'a> {
    /// Ticks to run the mission headless (0 = static checks only).
    pub run_ticks: u64,
    pub human_ai: Option<&'a str>,
    /// Trace every N ticks during the run (printed to the notes).
    pub trace: Option<u64>,
    pub seed: u64,
}

/// Every syntax error of `source` (`(line, message)`), resuming after each.
fn syntax_errors(source: &str) -> (Option<Mission>, Vec<(usize, String)>) {
    let mut lines: Vec<String> = source.lines().map(str::to_string).collect();
    let mut errs = Vec::new();
    for _ in 0..64 {
        match Mission::parse(&lines.join("\n")) {
            Ok(m) => return (errs.is_empty().then_some(m), errs),
            Err(e) => {
                let line = e
                    .strip_prefix("line ")
                    .and_then(|rest| rest.split_once(':'))
                    .and_then(|(n, _)| n.trim().parse::<usize>().ok());
                match line {
                    Some(n) if n >= 1 && n <= lines.len() && !lines[n - 1].trim().is_empty() => {
                        let msg = e.split_once(": ").map_or(e.clone(), |(_, m)| m.to_string());
                        errs.push((n, msg));
                        lines[n - 1] = String::new();
                    }
                    _ => {
                        // A whole-script check (undeclared objective / army / phase).
                        errs.push((0, e));
                        return (None, errs);
                    }
                }
            }
        }
    }
    (None, errs)
}

fn places_of(m: &Mission) -> Vec<(String, Place)> {
    let mut out = Vec::new();
    let goal = |g: &UnitGoal| match g {
        UnitGoal::Attack(p) | UnitGoal::Move(p) | UnitGoal::Patrol(p) => p.clone(),
    };
    for a in &m.armies {
        if let Some(p) = &a.at {
            out.push((format!("army {}", a.index), p.clone()));
        }
    }
    for s in &m.starts {
        out.push(("start".into(), s.at.clone()));
        if let Some(g) = &s.goal {
            out.push(("start goal".into(), goal(g)));
        }
    }
    for p in &m.coop_starts {
        out.push(("coop_start".into(), p.clone()));
    }
    for t in &m.triggers {
        fn conds(c: &Cond, out: &mut Vec<(String, Place)>) {
            match c {
                Cond::Count { region: Region::Circle { at, .. }, .. } => out.push(("count".into(), at.clone())),
                Cond::All(parts) => parts.iter().for_each(|p| conds(p, out)),
                _ => {}
            }
        }
        conds(&t.cond, &mut out);
        for a in &t.actions {
            match a {
                Action::Spawn { at, goal: g, .. } | Action::Reinforce { at, goal: g, .. } => {
                    out.push(("spawn".into(), at.clone()));
                    if let Some(g) = g {
                        out.push(("spawn goal".into(), goal(g)));
                    }
                }
                Action::Camera { at, .. } => out.push(("camera".into(), at.clone())),
                Action::Order { goal: g, .. } => out.push(("order".into(), goal(g))),
                _ => {}
            }
        }
    }
    for b in &m.bases {
        for sc in &b.schedules {
            if let crate::base_manager::WaveTarget::Place(p) = &sc.target {
                out.push((format!("base {}", b.id), p.clone()));
            }
        }
    }
    for o in &m.objectives {
        if let Some(ObjectiveMarker::At(p)) = &o.marker {
            out.push((format!("objective {}", o.id), p.clone()));
        }
    }
    out
}

fn areas_of(m: &Mission) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let play = |what: String, a: &PlayArea, out: &mut Vec<(String, String)>| {
        if let PlayArea::Area(n) = a {
            out.push((what, n.clone()));
        }
    };
    for p in &m.phases {
        if let Some(a) = &p.area {
            play(format!("phase {}", p.id), a, &mut out);
        }
    }
    for b in &m.bases {
        play(format!("base {}", b.id), &b.area, &mut out);
    }
    for o in &m.objectives {
        if let Some(ObjectiveMarker::Area(a)) = &o.marker {
            play(format!("objective {}", o.id), a, &mut out);
        }
    }
    fn conds(c: &Cond, out: &mut Vec<(String, String)>) {
        match c {
            Cond::Count { region: Region::Area(n), .. } => out.push(("count".into(), n.clone())),
            Cond::All(parts) => parts.iter().for_each(|p| conds(p, out)),
            _ => {}
        }
    }
    for t in &m.triggers {
        conds(&t.cond, &mut out);
        for a in &t.actions {
            if let Action::Area(a) = a {
                play("area action".into(), a, &mut out);
            }
        }
    }
    out
}

/// Indices of the triggers that complete objective `id`.
fn completing_triggers(m: &Mission, id: &str) -> Vec<usize> {
    m.triggers
        .iter()
        .enumerate()
        .filter(|(_, t)| t.actions.iter().any(|a| matches!(a, Action::Objective { id: x, failed: false } if x == id)))
        .map(|(i, _)| i)
        .collect()
}

/// 1-based line of trigger `i` (the `i`-th `when` statement).
fn trigger_line(source: &str, i: usize) -> Option<usize> {
    source.lines().enumerate().filter(|(_, l)| l.split_whitespace().next() == Some("when")).nth(i).map(|(n, _)| n + 1)
}

/// Target rectangles of objective `o` in a resolved mission: its marker (±16 units) or area,
/// and the regions of `count` conditions of its completing triggers.
fn objective_targets(m: &Mission, id: &str, size: (i64, i64)) -> Vec<(i64, i64, i64, i64)> {
    let mut out = Vec::new();
    let pad = 16 * SCALE;
    if let Some(o) = m.objectives.iter().find(|o| o.id == id) {
        match &o.marker {
            Some(ObjectiveMarker::At(Place::Pos(p))) => out.push((p.0 - pad, p.1 - pad, p.0 + pad, p.1 + pad)),
            Some(ObjectiveMarker::Area(PlayArea::Rect(r))) => out.push(*r),
            _ => {}
        }
    }
    fn conds(c: &Cond, size: (i64, i64), out: &mut Vec<(i64, i64, i64, i64)>) {
        match c {
            Cond::Count { region, cmp, n, .. } => {
                // Only "at least N units there" conditions point at a place to reach.
                let wants_units = matches!(cmp, crate::mission::Cmp::Gt | crate::mission::Cmp::Ge)
                    || (matches!(cmp, crate::mission::Cmp::Eq) && *n > 0);
                if !wants_units {
                    return;
                }
                match region {
                    Region::Rect(r) => out.push(*r),
                    Region::Circle { at: Place::Pos(p), radius } => {
                        out.push((p.0 - radius, p.1 - radius, p.0 + radius, p.1 + radius))
                    }
                    Region::Map => out.push((0, 0, size.0, size.1)),
                    _ => {}
                }
            }
            Cond::All(parts) => parts.iter().for_each(|p| conds(p, size, out)),
            _ => {}
        }
    }
    for i in completing_triggers(m, id) {
        conds(&m.triggers[i].cond, size, &mut out);
    }
    out
}

/// Lints the mission script `source` (shown as `file`) against `map` (`None` = not found) and
/// `catalog` (`None` = unit ids are not checked). Runs it headless with `opts.run_ticks`.
pub fn lint_mission_with(
    file: &str,
    source: &str,
    map: Option<&MapContext>,
    catalog: Option<&Catalog>,
    opts: &MissionLintOpts,
) -> Report {
    let mut r = Report::default();
    let (parsed, errs) = syntax_errors(source);
    for (l, e) in &errs {
        let line = (*l > 0).then_some(*l).or_else(|| {
            // Whole-script errors name the culprit in quotes: find its line.
            e.split('\'').nth(1).and_then(|name| line_of(source, name))
        });
        r.push(Level::Error, file, line, e.clone());
    }
    let Some(m) = parsed else {
        return r;
    };
    if m.map.is_empty() {
        r.push(Level::Error, file, None, "no `map` line");
        return r;
    }
    // Objectives nothing completes.
    for o in &m.objectives {
        if completing_triggers(&m, &o.id).is_empty() {
            r.push(
                Level::Error,
                file,
                line_of(source, &format!("objective {}", o.id)),
                format!("objective '{}' can never be completed: no trigger completes it", o.id),
            );
            r.unreachable.insert(o.id.clone());
        }
    }
    if !m.objectives.iter().any(|o| o.primary) && m.victory == crate::skirmish::VictoryCondition::Sandbox {
        r.push(
            Level::Warning,
            file,
            None,
            "no primary objective and `victory sandbox`: the mission never ends by itself",
        );
    }
    // Unit ids.
    if let Some(cat) = catalog {
        for ty in m.referenced_types() {
            if !cat.types.contains_key(&ty.to_ascii_uppercase()) {
                r.push(Level::Error, file, line_of(source, &ty), format!("unknown unit id '{ty}'"));
            }
        }
    }
    let Some(map) = map else {
        r.push(Level::Error, file, line_of(source, "map"), format!("map '{}' is not installed", m.map));
        return r;
    };
    if !crate::map_pack::base_id(&map.map_id).eq_ignore_ascii_case(&m.map) {
        r.push(
            Level::Warning,
            file,
            line_of(source, "map"),
            format!("mission is for '{}' but runs on '{}'", m.map, map.map_id),
        );
    }
    // Markers and areas.
    let mut bad_refs = false;
    for (what, p) in places_of(&m) {
        if let Place::Marker(name) = &p
            && map.marker(name).is_none()
        {
            bad_refs = true;
            r.push(
                Level::Error,
                file,
                line_of(source, name),
                format!("{what}: map '{}' has no marker '{name}'", map.map_id),
            );
        }
        if let Ok((x, z)) = p.resolve(map)
            && (x < 0 || z < 0 || x > map.size.0 || z > map.size.1)
        {
            r.push(Level::Error, file, None, format!("{what}: {},{} is outside the map", x / SCALE, z / SCALE));
        }
    }
    for (what, name) in areas_of(&m) {
        if map.area(&name).is_none() {
            bad_refs = true;
            r.push(
                Level::Error,
                file,
                line_of(source, &name),
                format!("{what}: map '{}' has no area '{name}'", map.map_id),
            );
        }
    }
    if bad_refs {
        return r;
    }
    let resolved = match m.resolve(map) {
        Ok(x) => x,
        Err(e) => {
            r.push(Level::Error, file, None, e);
            return r;
        }
    };
    // Static reachability from the player's start.
    let human = m.human_army().unwrap_or(0);
    let start = m
        .armies
        .iter()
        .find(|a| a.index == human)
        .and_then(|a| match &a.at {
            Some(p) => p.resolve(map).ok(),
            None => map.starts.get(a.spot).map(|s| s.1),
        })
        .or_else(|| map.starts.first().map(|s| s.1));
    let playable: Vec<(i64, i64, i64, i64)> =
        resolved.phases.iter().filter_map(|p| p.area.as_ref().and_then(PlayArea::rect)).collect();
    let full_map = resolved.phases.is_empty()
        || resolved.phases.iter().any(|p| p.area.is_none() || p.area == Some(PlayArea::Full));
    if let Some(start) = start {
        let land = reachable_cells(&map.grid, start);
        let amphib = reachable_cells(&map.amphib_grid, start);
        for o in &resolved.objectives {
            if r.unreachable.contains(&o.id) {
                continue;
            }
            let targets = objective_targets(&resolved, &o.id, map.size);
            if targets.is_empty() {
                continue;
            }
            let line = line_of(source, &format!("objective {}", o.id));
            let on_map = |t: &(i64, i64, i64, i64)| t.2 >= 0 && t.3 >= 0 && t.0 <= map.size.0 && t.1 <= map.size.1;
            if !targets.iter().any(on_map) {
                r.push(Level::Error, file, line, format!("objective '{}' targets lie outside the map", o.id));
                r.unreachable.insert(o.id.clone());
                continue;
            }
            let overlaps = |a: &(i64, i64, i64, i64), b: &(i64, i64, i64, i64)| {
                a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3
            };
            if !full_map && !targets.iter().any(|t| playable.iter().any(|p| overlaps(t, p))) {
                r.push(
                    Level::Error,
                    file,
                    line,
                    format!("objective '{}' lies outside every phase's playable area", o.id),
                );
                r.unreachable.insert(o.id.clone());
                continue;
            }
            if !targets.iter().any(|t| rect_reached(&map.grid, &land, *t)) {
                let amph = targets.iter().any(|t| rect_reached(&map.amphib_grid, &amphib, *t));
                let how = if amph { "amphibious units only" } else { "no land or amphibious path: air / naval only" };
                r.push(
                    Level::Warning,
                    file,
                    line,
                    format!("objective '{}' is not reachable by land from army {human}'s start ({how})", o.id),
                );
                if !amph {
                    r.unreachable.insert(o.id.clone());
                }
            }
        }
    }
    // Dynamic: run it.
    if opts.run_ticks > 0
        && let Some(cat) = catalog
    {
        let ho = crate::mission::HeadlessOpts {
            seed: opts.seed,
            max_ticks: opts.run_ticks,
            human_ai: opts.human_ai,
            record: false,
            trace: opts.trace,
        };
        let mut notes = Vec::new();
        match crate::mission::run_headless_on(m.clone(), cat.clone(), map, &ho, &mut |l| notes.push(l)) {
            Ok(run) => {
                let w = &run.world;
                r.notes.extend(notes);
                r.notes.push(format!("run: {:?} after {} ticks, hash {:016x}", w.result(), w.tick(), w.state_hash()));
                if let Some(rt) = w.mission() {
                    for o in &m.objectives {
                        let st = rt.objectives.get(&o.id).copied().unwrap_or(ObjectiveState::Active);
                        let trig = completing_triggers(&m, &o.id);
                        // Objectives without a completing trigger were reported statically.
                        if st == ObjectiveState::Complete || trig.is_empty() {
                            continue;
                        }
                        let fired: Vec<usize> = trig.iter().copied().filter(|&i| rt.trigger_fired(i)).collect();
                        let lines: Vec<String> =
                            trig.iter().filter_map(|&i| trigger_line(source, i)).map(|l| l.to_string()).collect();
                        let why = match (st, fired.is_empty()) {
                            (ObjectiveState::Failed, _) => "it failed".to_string(),
                            (_, true) => format!(
                                "its completing trigger(s) (line {}) never fired",
                                if lines.is_empty() { "?".into() } else { lines.join(", ") }
                            ),
                            (_, false) => "a completing trigger fired but the objective stayed open".into(),
                        };
                        let lvl = if o.primary { Level::Error } else { Level::Warning };
                        r.push(
                            lvl,
                            file,
                            line_of(source, &format!("objective {}", o.id)),
                            format!(
                                "objective '{}' never became complete in {} ticks ({}): {why}",
                                o.id,
                                w.tick(),
                                if o.primary { "primary" } else { "secondary" }
                            ),
                        );
                        if st != ObjectiveState::Failed {
                            r.unreachable.insert(o.id.clone());
                        }
                    }
                }
            }
            Err(e) => r.push(Level::Error, file, None, format!("headless run failed: {e}")),
        }
    }
    r
}

fn print_report(what: &str, r: &Report) {
    for n in &r.notes {
        println!("{n}");
    }
    for i in &r.issues {
        println!("{i}");
    }
    if !r.unreachable.is_empty() {
        println!("unreachable objectives: {}", r.unreachable.iter().cloned().collect::<Vec<_>>().join(", "));
    }
    println!("{what}: {} error(s), {} warning(s)", r.errors(), r.warnings());
}

fn flag<'a>(args: &'a [String], k: &str) -> Option<&'a str> {
    args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// `farust map-lint PATH|MAP_ID [GAME_DIR]`.
pub fn cmd_map_lint(args: &[String]) -> Result<(), String> {
    let target =
        args.get(2).filter(|a| !a.starts_with("--")).ok_or("usage: farust map-lint <MAP_DIR | MAP_ID> [GAME_DIR]")?;
    let game_dir =
        args.get(3).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let files = resolve_map(target, &game_dir)?;
    println!("map-lint {} ({})", files.id, files.dir.display());
    let r = lint_map(&files.dir, &game_dir);
    print_report("map-lint", &r);
    if r.errors() > 0 { Err(format!("{} error(s)", r.errors())) } else { Ok(()) }
}

/// `farust mission-lint FILE [GAME_DIR] [--map DIR|ID] [--run TICKS] [--human-ai D] [--trace MIN]
/// [--seed S]`.
pub fn cmd_mission_lint(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust mission-lint <FILE.farust-mission> [GAME_DIR] [--map DIR|ID] [--run TICKS] [--human-ai DIFF] [--trace MIN] [--seed S]";
    let file = args.get(2).filter(|a| !a.starts_with("--")).ok_or(usage)?;
    let game_dir =
        args.get(3).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let source = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    let run_ticks = flag(args, "--run").map(|v| v.parse::<u64>().map_err(|_| "bad --run")).transpose()?.unwrap_or(0);
    let trace = flag(args, "--trace")
        .and_then(|s| s.parse::<f64>().ok())
        .map(|m| (m * 60.0 * crate::sim::TICK_HZ as f64).round() as u64)
        .filter(|t| *t > 0);
    let seed = flag(args, "--seed")
        .map(|v| v.parse::<u64>().map_err(|_| "bad --seed"))
        .transpose()?
        .unwrap_or(crate::sim::DEFAULT_SEED);
    let opts = MissionLintOpts { run_ticks, human_ai: flag(args, "--human-ai"), trace, seed };
    let parsed = Mission::parse(&source).ok();
    let map_id = flag(args, "--map").map(str::to_string).or_else(|| parsed.as_ref().map(|m| m.map.clone()));
    let map = map_id.as_deref().and_then(|id| match resolve_map(id, &game_dir) {
        Ok(f) => MapContext::load_files(&game_dir, &f).map_err(|e| eprintln!("map {id}: {e}")).ok(),
        Err(_) => None,
    });
    let catalog = match Catalog::load(&game_dir) {
        Ok(mut c) => {
            if let Some(m) = &parsed {
                for ty in m.referenced_types() {
                    let _ = c.ensure_mission_types(&game_dir, &[ty]);
                }
            }
            Some(c)
        }
        Err(e) => {
            println!("note: unit ids not checked ({e})");
            None
        }
    };
    let name = Path::new(file).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| file.clone());
    println!(
        "mission-lint {name}{}",
        map.as_ref().map(|m| format!(" on {} ({})", m.map_id, m.map_name)).unwrap_or_default()
    );
    let r = lint_mission_with(&name, &source, map.as_ref(), catalog.as_ref(), &opts);
    print_report("mission-lint", &r);
    if r.errors() > 0 { Err(format!("{} error(s)", r.errors())) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_pack::{TempDir, write_test_map, write_test_map_with};

    #[test]
    fn lua_check_reports_lines() {
        let ok = "ScenarioInfo = {\n  name = 'a{b',  -- } in a comment\n  x = [[ { ]],\n}\n";
        assert!(lua_syntax_check(ok).is_empty(), "{:?}", lua_syntax_check(ok));
        let bad = "A = {\n  b = (1,\n  c = 'open\n}\n";
        let errs = lua_syntax_check(bad);
        assert!(errs.contains(&(3, "unterminated string".to_string())), "{errs:?}");
        assert!(errs.iter().any(|(l, m)| *l == 4 && m.contains("'}' closes '('")), "{errs:?}");
        assert!(errs.iter().any(|(l, m)| *l == 1 && m.contains("never closed")), "{errs:?}");
    }

    #[test]
    fn map_lint_passes_a_good_map_and_flags_a_broken_one() {
        let game = TempDir::new("lint_game");
        let good = write_test_map(&game.0.join("maps"), "LINT_OK", 0);
        let r = lint_map(&good, &game.0);
        assert_eq!(r.errors(), 0, "{:?}", r.issues);
        assert_eq!(r.warnings(), 0, "{:?}", r.issues);
        assert!(r.notes[0].starts_with("identity: LINT_OK #"));

        let bad = write_test_map(&game.0.join("maps"), "LINT_BAD", 0);
        std::fs::remove_file(bad.join("LINT_BAD.scmap")).unwrap();
        let save = std::fs::read_to_string(bad.join("LINT_BAD_save.lua")).unwrap();
        let save = save
            .replace("['ARMY_4']", "['ARMY_9']")
            .replace("VECTOR3( 128.0, 20.0, 128.0 )", "VECTOR3( 900.0, 20.0, 128.0 )")
            .replacen("},\n", "\n", 1);
        std::fs::write(bad.join("LINT_BAD_save.lua"), save).unwrap();
        let r = lint_map(&bad, &game.0);
        let text: Vec<String> = r.issues.iter().map(ToString::to_string).collect();
        assert!(r.has("map = '/maps/LINT_BAD/LINT_BAD.scmap' not found"), "{text:#?}");
        assert!(r.has("army ARMY_4 has no start marker"), "{text:#?}");
        assert!(
            r.issues
                .iter()
                .any(|i| i.file == "LINT_BAD_save.lua" && i.line.is_some() && i.msg.contains("never closed")),
            "{text:#?}"
        );
        assert!(r.errors() >= 3);
    }

    /// A map with a cliff-ringed plateau in the middle (unreachable by land) for mission lint.
    fn plateau_map(root: &Path) -> MapContext {
        let dir = write_test_map_with(root, "LINT_PLATEAU", 256, |x, z| {
            if (92..=164).contains(&x) && (92..=164).contains(&z) { 2000 } else { 80 }
        });
        let files =
            scenario::map_files_from_dir("LINT_PLATEAU", &dir, root, scenario::MapSource::Env).unwrap().unwrap();
        MapContext::load_files(root, &files).unwrap()
    }

    const BROKEN: &str = "mission \"Broken Pack\"
map LINT_PLATEAU
victory sandbox
army 0 faction red human
army 1 faction blue ai none
objective hold primary \"Hold for a minute\"
objective plateau primary \"Bring a unit to the plateau\" area AREA_CENTER
objective cache secondary \"Find the cache\" at Nowhere
objective orphan secondary \"Nothing completes this\"
when at 0:05 do objective hold complete
when count 0 any in area AREA_CENTER >= 1 do objective plateau complete
when count 0 XYZ0001 in Outpost r20 >= 1 do objective cache complete
when at 0:02 do spawn 1 BT x1 at Outpost
";

    #[test]
    fn mission_lint_finds_syntax_errors_bad_refs_and_unreachable_objectives() {
        // Syntax errors: every bad line is reported with its number.
        let src = "mission \"S\"\nmap X\nbogus statement\narmy 0 faction uef human\narmy 1 faction uef ai none\nwhen soon do win 0\n";
        let r = lint_mission_with("s.farust-mission", src, None, None, &MissionLintOpts::default());
        let lines: Vec<Option<usize>> = r.issues.iter().map(|i| i.line).collect();
        assert_eq!(lines, vec![Some(3), Some(6)], "{:?}", r.issues);

        let root = TempDir::new("lint_mission");
        let map = plateau_map(&root.0);
        assert!(map.area("AREA_CENTER").is_some() && map.marker("Outpost").is_some());
        let cat = crate::skirmish::tests::test_catalog();
        // Static: the marker 'Nowhere' does not exist.
        let r = lint_mission_with("broken.farust-mission", BROKEN, Some(&map), Some(&cat), &MissionLintOpts::default());
        let text: Vec<String> = r.issues.iter().map(ToString::to_string).collect();
        assert!(r.has("has no marker 'Nowhere'"), "{text:#?}");
        assert!(r.issues.iter().any(|i| i.msg.contains("Nowhere") && i.line == Some(8)), "{text:#?}");
        assert!(r.has("unknown unit id 'XYZ0001'"), "{text:#?}");
        assert!(r.has("objective 'orphan' can never be completed"), "{text:#?}");

        // Fix the marker: the plateau objective is unreachable by land, the run confirms it.
        let fixed = BROKEN.replace("at Nowhere", "at Outpost");
        let opts = MissionLintOpts { run_ticks: 900, human_ai: None, trace: Some(300), seed: 1 };
        let r = lint_mission_with("broken.farust-mission", &fixed, Some(&map), Some(&cat), &opts);
        let text: Vec<String> = r.issues.iter().map(ToString::to_string).collect();
        assert!(
            r.issues
                .iter()
                .any(|i| i.msg.contains("objective 'plateau' is not reachable by land") && i.line == Some(7)),
            "{text:#?}"
        );
        assert!(r.has("objective 'plateau' never became complete in 900 ticks (primary): its completing trigger(s) (line 11) never fired"), "{text:#?}");
        assert!(r.has("objective 'cache' never became complete"), "{text:#?}");
        assert!(!r.has("objective 'hold'"), "the timed objective completes: {text:#?}");
        assert_eq!(r.unreachable.iter().cloned().collect::<Vec<_>>(), vec!["cache", "orphan", "plateau"]);
        assert!(r.notes.iter().any(|n| n.contains("trace")), "--trace lines are kept: {:?}", r.notes);
        assert!(r.notes.iter().any(|n| n.starts_with("run: ")), "{:?}", r.notes);

        // A clean mission passes.
        let clean = "mission \"Clean\"\nmap LINT_PLATEAU\nvictory sandbox\narmy 0 faction red human\narmy 1 faction blue ai none\nobjective hold primary \"Hold\"\nwhen at 0:05 do objective hold complete; win 0\n";
        let opts = MissionLintOpts { run_ticks: 300, ..MissionLintOpts::default() };
        let r = lint_mission_with("clean.farust-mission", clean, Some(&map), Some(&cat), &opts);
        assert_eq!(r.issues, vec![], "{:?}", r.issues);
    }
}
