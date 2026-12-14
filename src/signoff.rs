//! Phase 248: the owner's sign-off, made easy.
//!
//! One hand-editable checklist (`docs/signoff/checklist.toml`) lists every open owner row of
//! `docs/PLAN.md`: look checks, decisions, listening reviews, play checks and owner-only tasks,
//! grouped by faction and area. `farust signoff list|status|next|show|set|report|check|merge`
//! works on it; `farust signoff play` walks the rows with a scene in the real game window, one
//! row at a time, with a small panel (what to look at, how, the options of a decision, the
//! reference image) and one key per verdict.
//!
//! Verdicts never rewrite the repo file during play: they are appended to a results file in the
//! user data directory (`<data dir>/signoff/results.tsv`, one line per verdict, the last line
//! of a row wins), so a session can be stopped and resumed and the checklist stays clean in git.
//! `farust signoff merge` copies the results into the checklist when the owner asks for it.
//!
//! Nothing here touches the sim rules: scenes are built from the same bench helpers the
//! snapshot tools use (`Skirmish::on_map`, `spawn_unit`, `bench_spawn_nuke`, ...), in a sandbox
//! match that no replay, protocol or golden pin sees.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::sim::SCALE;

/// The checklist in the repo, relative to the checkout.
pub const CHECKLIST: &str = "docs/signoff/checklist.toml";

pub const FACTIONS: [&str; 8] = ["uef", "cybran", "aeon", "seraphim", "bloom", "lattice", "rustborn", "all"];
pub const AREAS: [&str; 19] = [
    "build", "combat", "deaths", "nukes", "motion", "units", "terrain", "water", "hud", "menus", "controls", "sound",
    "ai", "campaign", "feedback", "network", "release", "server", "modding",
];

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Kind {
    #[default]
    Look,
    Decision,
    Listening,
    Play,
    Task,
}

impl Kind {
    pub const ALL: [Kind; 5] = [Kind::Look, Kind::Decision, Kind::Listening, Kind::Play, Kind::Task];

    pub fn key(self) -> &'static str {
        match self {
            Kind::Look => "look",
            Kind::Decision => "decision",
            Kind::Listening => "listening",
            Kind::Play => "play",
            Kind::Task => "task",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == s.trim().to_ascii_lowercase())
    }

    /// The panel's name for the kind (localised).
    pub fn label(self) -> String {
        match self {
            Kind::Look => crate::loc::tr("signoff.kind.look", "LOOK CHECK"),
            Kind::Decision => crate::loc::tr("signoff.kind.decision", "DECISION"),
            Kind::Listening => crate::loc::tr("signoff.kind.listening", "LISTENING"),
            Kind::Play => crate::loc::tr("signoff.kind.play", "PLAY CHECK"),
            Kind::Task => crate::loc::tr("signoff.kind.task", "TASK"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum State {
    #[default]
    Open,
    Pass,
    Fail,
    Waived,
}

impl State {
    pub const ALL: [State; 4] = [State::Open, State::Pass, State::Fail, State::Waived];

    pub fn key(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Pass => "pass",
            State::Fail => "fail",
            State::Waived => "waived",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "open" => Some(State::Open),
            "pass" | "passed" => Some(State::Pass),
            "fail" | "failed" => Some(State::Fail),
            "waive" | "waived" => Some(State::Waived),
            _ => None,
        }
    }

    pub fn label(self) -> String {
        match self {
            State::Open => crate::loc::tr("signoff.state.open", "OPEN"),
            State::Pass => crate::loc::tr("signoff.state.pass", "PASS"),
            State::Fail => crate::loc::tr("signoff.state.fail", "FAIL"),
            State::Waived => crate::loc::tr("signoff.state.waived", "WAIVED"),
        }
    }
}

/// One owner row of the checklist.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub id: String,
    pub phase: u32,
    pub faction: String,
    pub area: String,
    pub kind: Kind,
    pub look: String,
    pub how: String,
    pub scene: String,
    pub tool: String,
    pub options: Vec<String>,
    pub reference: String,
    pub scratch: String,
    pub source: String,
    pub state: State,
    pub note: String,
}

impl Item {
    /// `--group` filter: every comma-separated term must match the faction, the area, the kind,
    /// the state, the phase number or the id.
    pub fn matches(&self, group: &str) -> bool {
        group.split(',').map(|t| t.trim().to_ascii_lowercase()).filter(|t| !t.is_empty()).all(|t| {
            t == self.faction
                || t == self.area
                || t == self.kind.key()
                || t == self.state.key()
                || t == self.phase.to_string()
                || t == self.id
                || (t == "scene" && !self.scene.is_empty())
        })
    }

    pub fn group(&self) -> String {
        format!("{} / {}", self.faction, self.area)
    }
}

/// A phase whose heading reads as awaiting the owner but that has no owner row on purpose.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Exempt {
    pub phase: u32,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checklist {
    pub items: Vec<Item>,
    pub exempt: Vec<Exempt>,
}

impl Checklist {
    pub fn get(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.id == id)
    }
}

fn str_of(t: &crate::content_pack::TomlTable, key: &str) -> Result<String, String> {
    match t.get(key) {
        None => Ok(String::new()),
        Some(v) => v.as_str().map(str::to_string).ok_or_else(|| format!("'{key}' must be a string")),
    }
}

/// Parses and validates the checklist text.
pub fn parse_checklist(text: &str) -> Result<Checklist, String> {
    use crate::content_pack::TomlValue;
    let tables = crate::content_pack::parse_toml(text)?;
    let mut out = Checklist::default();
    for t in &tables {
        match (t.header.as_str(), t.array) {
            ("", false) if t.entries.is_empty() => {}
            ("item", true) => {
                let id = str_of(t, "id")?;
                let ctx = |e: String| format!("item '{id}': {e}");
                let phase = match t.get("phase") {
                    Some(TomlValue::Int(n)) if *n > 0 => *n as u32,
                    _ => return Err(ctx("'phase' must be a positive integer".into())),
                };
                let kind_s = str_of(t, "kind").map_err(ctx)?;
                let kind = Kind::parse(&kind_s).ok_or_else(|| ctx(format!("unknown kind '{kind_s}'")))?;
                let state_s = str_of(t, "state").map_err(ctx)?;
                let state = if state_s.is_empty() {
                    State::Open
                } else {
                    State::parse(&state_s).ok_or_else(|| ctx(format!("unknown state '{state_s}'")))?
                };
                let options = match t.get("options") {
                    None => Vec::new(),
                    Some(TomlValue::Arr(v)) => v
                        .iter()
                        .map(|o| o.as_str().map(str::to_string).ok_or("options must be strings".to_string()))
                        .collect::<Result<_, _>>()
                        .map_err(ctx)?,
                    Some(_) => return Err(ctx("'options' must be an array".into())),
                };
                let item = Item {
                    id: id.clone(),
                    phase,
                    faction: str_of(t, "faction").map_err(ctx)?,
                    area: str_of(t, "area").map_err(ctx)?,
                    kind,
                    look: str_of(t, "look").map_err(ctx)?,
                    how: str_of(t, "how").map_err(ctx)?,
                    scene: str_of(t, "scene").map_err(ctx)?,
                    tool: str_of(t, "tool").map_err(ctx)?,
                    options,
                    reference: str_of(t, "reference").map_err(ctx)?,
                    scratch: str_of(t, "scratch").map_err(ctx)?,
                    source: str_of(t, "source").map_err(ctx)?,
                    state,
                    note: str_of(t, "note").map_err(ctx)?,
                };
                validate_item(&item).map_err(ctx)?;
                if out.items.iter().any(|o| o.id == item.id) {
                    return Err(ctx("duplicate id".into()));
                }
                out.items.push(item);
            }
            ("exempt", true) => {
                let phase = match t.get("phase") {
                    Some(TomlValue::Int(n)) if *n > 0 => *n as u32,
                    _ => return Err("exempt: 'phase' must be a positive integer".into()),
                };
                let reason = str_of(t, "reason")?;
                if reason.trim().is_empty() {
                    return Err(format!("exempt phase {phase}: a reason is required"));
                }
                out.exempt.push(Exempt { phase, reason });
            }
            (h, _) => return Err(format!("unexpected table [{h}] (only [[item]] and [[exempt]])")),
        }
    }
    Ok(out)
}

fn validate_item(i: &Item) -> Result<(), String> {
    if i.id.is_empty() || !i.id.starts_with(&format!("p{}-", i.phase)) {
        return Err(format!("id must start with 'p{}-'", i.phase));
    }
    if !i.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        return Err("id: lower-case letters, digits and '-' only".into());
    }
    if !FACTIONS.contains(&i.faction.as_str()) {
        return Err(format!("unknown faction '{}' ({})", i.faction, FACTIONS.join(", ")));
    }
    if !AREAS.contains(&i.area.as_str()) {
        return Err(format!("unknown area '{}' ({})", i.area, AREAS.join(", ")));
    }
    if i.look.trim().is_empty() || i.source.trim().is_empty() {
        return Err("'look' and 'source' are required".into());
    }
    match i.kind {
        Kind::Decision if i.options.len() < 2 => return Err("a decision lists at least two options".into()),
        Kind::Decision => {}
        _ if !i.options.is_empty() => return Err("only decisions have options".into()),
        _ => {}
    }
    if matches!(i.state, State::Fail | State::Waived) && i.note.trim().is_empty() {
        return Err("a fail or waived row needs a note".into());
    }
    if !i.scene.is_empty() {
        Scene::parse(&i.scene).map_err(|e| format!("scene: {e}"))?;
    }
    if !i.reference.is_empty() && (i.reference.starts_with('/') || i.reference.contains("..")) {
        return Err("reference must be a repo-relative path".into());
    }
    Ok(())
}

pub fn load_checklist(path: &Path) -> Result<Checklist, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_checklist(&text).map_err(|e| format!("{}: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// Results (user data dir, append-only)
// ---------------------------------------------------------------------------

/// `<user data dir>/signoff/results.tsv` (`$FARUST_DATA_DIR/signoff` in tests).
pub fn results_path() -> PathBuf {
    crate::savegame::data_dir("signoff").join("results.tsv")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub at: String,
    pub state: State,
    pub note: String,
}

fn one_line(s: &str) -> String {
    s.chars().map(|c| if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c }).collect::<String>().trim().to_string()
}

/// Reads the results file: `stamp<TAB>id<TAB>state<TAB>note`; the last line of an id wins.
pub fn parse_results(text: &str) -> BTreeMap<String, Verdict> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let mut f = line.splitn(4, '\t');
        let (Some(at), Some(id), Some(state)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        let Some(state) = State::parse(state) else {
            continue;
        };
        out.insert(id.to_string(), Verdict { at: at.to_string(), state, note: f.next().unwrap_or("").to_string() });
    }
    out
}

pub fn load_results(path: &Path) -> BTreeMap<String, Verdict> {
    std::fs::read_to_string(path).map(|t| parse_results(&t)).unwrap_or_default()
}

pub fn append_result(path: &Path, id: &str, state: State, note: &str) -> Result<(), String> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let fresh = !path.exists();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if fresh {
        writeln!(f, "# farust sign-off results (Phase 248): stamp, id, state, note; the last line of an id wins")
            .map_err(|e| e.to_string())?;
    }
    writeln!(f, "{}\t{id}\t{}\t{}", crate::savegame::utc_stamp(), state.key(), one_line(note))
        .map_err(|e| e.to_string())
}

/// Applies the results over the checklist's own states.
pub fn apply_results(list: &mut Checklist, results: &BTreeMap<String, Verdict>) {
    for i in &mut list.items {
        if let Some(v) = results.get(&i.id) {
            i.state = v.state;
            i.note = v.note.clone();
        }
    }
}

/// Rewrites the `state` / `note` lines of the rows that have a result (the rest of the file,
/// comments included, stays byte for byte). Returns the new text and how many rows changed.
pub fn merge_into_text(text: &str, results: &BTreeMap<String, Verdict>) -> (String, usize) {
    let quote = |s: &str| {
        let mut o = String::from("\"");
        for ch in s.chars() {
            match ch {
                '"' => o.push_str("\\\""),
                '\\' => o.push_str("\\\\"),
                c => o.push(c),
            }
        }
        o.push('"');
        o
    };
    let mut out = String::with_capacity(text.len());
    let mut current: Option<&Verdict> = None;
    let mut changed = 0;
    for line in text.split_inclusive('\n') {
        let t = line.trim_start();
        if t.starts_with("[[") {
            current = None;
        }
        if let Some(rest) = t.strip_prefix("id = ") {
            let id = rest.trim().trim_matches('"');
            current = results.get(id);
            if current.is_some() {
                changed += 1;
            }
        }
        let nl = if line.ends_with('\n') { "\n" } else { "" };
        match current {
            Some(v) if t.starts_with("state = ") => out.push_str(&format!("state = {}{nl}", quote(v.state.key()))),
            Some(v) if t.starts_with("note = ") => out.push_str(&format!("note = {}{nl}", quote(&one_line(&v.note)))),
            _ => out.push_str(line),
        }
    }
    (out, changed)
}

// ---------------------------------------------------------------------------
// PLAN coverage
// ---------------------------------------------------------------------------

/// A phase heading's status says it waits for the owner (and it is not merely planned).
pub fn heading_awaits_owner(heading: &str) -> bool {
    let h = heading.to_ascii_lowercase();
    let status = h.split_once('(').map_or("", |(_, s)| s);
    if status.trim_start().starts_with("planned") {
        return false;
    }
    ["owner", "look check", "awaiting", "listening review", "strips await"].iter().any(|k| status.contains(k))
}

/// Phases whose heading awaits the owner but that have neither a row nor an exemption.
pub fn uncovered(plan: &str, list: &Checklist) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    for line in plan.lines() {
        let Some(rest) = line.strip_prefix("### Phase ") else {
            continue;
        };
        let num: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let Ok(phase) = num.parse::<u32>() else {
            continue;
        };
        if !heading_awaits_owner(line) {
            continue;
        }
        if list.items.iter().any(|i| i.phase == phase) || list.exempt.iter().any(|e| e.phase == phase) {
            continue;
        }
        if !out.iter().any(|(p, _)| *p == phase) {
            out.push((phase, line.chars().take(140).collect()));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Scenes
// ---------------------------------------------------------------------------

/// What `farust signoff play` loads for a row (see the checklist header for the commands).
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub map: String,
    pub armies: [String; 2],
    pub skirmish: bool,
    pub ai: Option<String>,
    pub line: Vec<String>,
    pub water: bool,
    pub spawns: Vec<(u8, String, u32)>,
    pub build: Vec<String>,
    pub nukes: u32,
    pub kill: Vec<String>,
    pub select: Option<String>,
    pub at: Option<(f32, f32)>,
    pub camera: Option<(f32, f32)>,
    pub fog: bool,
}

impl Default for Scene {
    fn default() -> Self {
        Scene {
            map: "SCMP_001".into(),
            armies: ["uef".into(), "uef".into()],
            skirmish: false,
            ai: None,
            line: Vec::new(),
            water: false,
            spawns: Vec::new(),
            build: Vec::new(),
            nukes: 0,
            kill: Vec::new(),
            select: None,
            at: None,
            camera: None,
            fog: false,
        }
    }
}

impl Scene {
    pub fn parse(s: &str) -> Result<Scene, String> {
        let mut sc = Scene::default();
        for cmd in s.split(';').map(str::trim).filter(|c| !c.is_empty()) {
            let mut w = cmd.split_whitespace();
            let verb = w.next().unwrap_or_default().to_ascii_lowercase();
            let args: Vec<&str> = w.collect();
            let num = |k: usize| -> Result<f32, String> {
                args.get(k)
                    .and_then(|a| a.parse::<f32>().ok())
                    .filter(|v| v.is_finite())
                    .ok_or_else(|| format!("'{cmd}': number expected"))
            };
            let need = |n: usize| -> Result<(), String> {
                if args.len() < n { Err(format!("'{cmd}': {n} argument(s) expected")) } else { Ok(()) }
            };
            let units = || args.iter().map(|a| a.to_ascii_uppercase()).collect::<Vec<_>>();
            match verb.as_str() {
                "map" => {
                    need(1)?;
                    sc.map = args[0].to_string();
                }
                "armies" => {
                    need(2)?;
                    sc.armies = [args[0].to_ascii_lowercase(), args[1].to_ascii_lowercase()];
                }
                "skirmish" => sc.skirmish = true,
                "ai" => {
                    need(1)?;
                    args[0].parse::<crate::skirmish_ai::Difficulty>()?;
                    sc.ai = Some(args[0].to_ascii_lowercase());
                }
                "line" => {
                    need(1)?;
                    sc.line = units();
                }
                "water" => sc.water = true,
                "spawn" => {
                    need(3)?;
                    let army = args[0].parse::<u8>().ok().filter(|a| *a < 2).ok_or(format!("'{cmd}': army 0 or 1"))?;
                    let n = args[2]
                        .parse::<u32>()
                        .ok()
                        .filter(|n| (1..=16).contains(n))
                        .ok_or(format!("'{cmd}': count 1-16"))?;
                    sc.spawns.push((army, args[1].to_ascii_uppercase(), n));
                }
                "build" => {
                    need(1)?;
                    sc.build = units();
                }
                "nuke" => sc.nukes = args.first().and_then(|a| a.parse::<u32>().ok()).unwrap_or(1).clamp(1, 2),
                "kill" => {
                    need(1)?;
                    sc.kill = units();
                }
                "select" => {
                    need(1)?;
                    sc.select = Some(args[0].to_ascii_uppercase());
                }
                "at" => sc.at = Some((num(0)?, num(1)?)),
                "camera" => sc.camera = Some((num(0)?.clamp(10.0, 2000.0), num(1)?.clamp(0.2, 1.5))),
                "fog" => sc.fog = true,
                other => return Err(format!("unknown scene command '{other}'")),
            }
        }
        if sc.skirmish
            && (!sc.line.is_empty() || !sc.build.is_empty() || sc.nukes > 0 || !sc.kill.is_empty() || sc.water)
        {
            return Err("'skirmish' is a plain match start: no line / build / nuke / kill / water".into());
        }
        Ok(sc)
    }
}

/// Where a row's camera looks: world metres, distance (m) and pitch (rad).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub x: f32,
    pub z: f32,
    pub distance: f32,
    pub pitch: f32,
}

/// Points `cam` at the row's view (used by the live window and the headless walk).
pub fn apply_camera(cam: &mut crate::camera::OrbitCamera, scmap: &crate::scmap::ScMap, v: View) {
    let x = v.x.clamp(0.0, scmap.map_width);
    let z = v.z.clamp(0.0, scmap.map_height);
    cam.target = [x, crate::play::sample_terrain_y(scmap, x, z), z];
    cam.distance = v.distance;
    cam.pitch = v.pitch;
    cam.yaw = 0.0;
    cam.min_distance = cam.min_distance.min(v.distance);
    cam.max_distance = cam.max_distance.max(v.distance);
}

/// A timed scene action the host runs while the row plays (sandbox only).
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Kill(u32),
    Nuke { from: (i64, i64), to: (i64, i64) },
}

/// The game data a session reuses between rows (loaded once).
pub struct Assets {
    pub game_dir: PathBuf,
    pub catalog: crate::skirmish::Catalog,
    pub meshes: crate::play::UnitMeshCache,
    maps: BTreeMap<String, crate::skirmish::MapContext>,
}

impl Assets {
    /// FA data plus the bundled content factions (a scene may use any of the seven).
    pub fn load(game_dir: &Path) -> Result<Assets, String> {
        let mods = crate::faction::mods_with_content(None);
        let catalog = crate::skirmish::Catalog::load_with_mods(game_dir, &mods)?;
        let meshes = crate::play::UnitMeshCache::load(Some(game_dir), &catalog);
        Ok(Assets { game_dir: game_dir.to_path_buf(), catalog, meshes, maps: BTreeMap::new() })
    }

    fn map(&mut self, id: &str) -> Result<crate::skirmish::MapContext, String> {
        if let Some(m) = self.maps.get(id) {
            return Ok(m.clone());
        }
        let m = crate::skirmish::MapContext::load(&self.game_dir, id)?;
        self.maps.insert(id.to_string(), m.clone());
        Ok(m)
    }
}

/// A loaded row: the session to play, its map, and what the host does while it runs.
pub struct Built {
    pub session: crate::play::PlaySession,
    pub map: crate::skirmish::MapContext,
    pub view: Option<View>,
    pub script: Vec<(u64, Action)>,
    pub refill: bool,
}

/// Builds `scene` into a playable session. Errors name what is missing (unknown map, faction,
/// unit, no water, a unit that cannot be placed); the caller reports them and skips the row.
pub fn build_scene(scene: &Scene, assets: &mut Assets) -> Result<Built, String> {
    use crate::skirmish::{Command, Skirmish, VictoryCondition};
    let cat = &assets.catalog;
    let f0 = cat.faction_index(&scene.armies[0]).ok_or_else(|| format!("faction '{}' not loaded", scene.armies[0]))?;
    let f1 = cat.faction_index(&scene.armies[1]).ok_or_else(|| format!("faction '{}' not loaded", scene.armies[1]))?;
    for ty in scene.line.iter().chain(&scene.build).chain(&scene.kill).chain(scene.spawns.iter().map(|s| &s.1)) {
        if cat.get(ty).is_none() {
            return Err(format!("unknown unit {ty}"));
        }
    }
    let map = assets.map(&scene.map)?;
    let cat = assets.catalog.clone();
    let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, f0), (1, f1)], 7)?;
    let mut script = Vec::new();
    let mut refill = false;
    let mut centre = scene
        .at
        .map(|(x, z)| ((x * SCALE as f32) as i64, (z * SCALE as f32) as i64))
        .unwrap_or((map.size.0 / 2, map.size.1 / 2));
    if scene.water {
        centre = crate::weapon_fire::water_centre(&map, scene.line.len().max(3))
            .ok_or_else(|| format!("{}: no open water", scene.map))?;
    }
    if scene.skirmish {
        // A plain match start: both commanders, the AI on army 1, the owner on army 0.
        if let Some(acu) = w.commander_of(0) {
            centre = (acu.pos.x, acu.pos.y);
        }
    } else {
        w.set_victory_condition(VictoryCondition::Sandbox);
        // A build row keeps army 0's commander far away at its start: its storage lets the
        // builders work at full rate (the stores are refilled every tick, like build-looks).
        if scene.build.is_empty() {
            w.remove_initial_commander(0);
        }
        w.remove_initial_commander(1);
        if !scene.line.is_empty() {
            let (lw, _hold, c) =
                crate::weapon_fire::fire_line(&cat, &map, &scene.armies[0], &scene.line, Some(centre))?;
            w = lw;
            w.set_victory_condition(VictoryCondition::Sandbox);
            centre = c;
        }
        let place = |w: &mut Skirmish, army: u8, ty: &str, x: i64, z: i64| -> Option<u32> {
            [(0, 0), (6, 0), (-6, 0), (0, 6), (0, -6), (12, 6)]
                .iter()
                .find_map(|&(dx, dz)| w.spawn_unit(army as _, ty, (x + dx * SCALE, z + dz * SCALE)))
        };
        for (row, (army, ty, n)) in scene.spawns.iter().enumerate() {
            let n = *n as i64;
            let z = centre.1 + (row as i64 - scene.spawns.len() as i64 / 2) * 16 * SCALE;
            for k in 0..n {
                let x = centre.0 + (k - n / 2) * 12 * SCALE;
                place(&mut w, *army, ty, x, z).ok_or_else(|| format!("cannot place {ty}"))?;
            }
        }
        if !scene.build.is_empty() {
            let f = w.faction(0).cloned().ok_or("no faction for army 0")?;
            let n = scene.build.len() as i64;
            for (k, ty) in scene.build.iter().enumerate() {
                let x = centre.0 + (k as i64 - n / 2) * 22 * SCALE;
                let site = w.snap_build_pos(ty, x, centre.1);
                let eng = place(&mut w, 0, &f.engineer, site.0 - 6 * SCALE, site.1 + 8 * SCALE)
                    .ok_or_else(|| format!("cannot place engineer {}", f.engineer))?;
                w.issue(0, Command::Build { builder: eng, unit_type: ty.clone(), x: site.0, y: site.1, queue: false });
            }
            refill = true;
        }
        if scene.nukes > 0 {
            for (k, (dx, dz)) in [(-14, -10), (12, -12), (-10, 14), (16, 10), (0, -24), (26, 0)].into_iter().enumerate()
            {
                let ty = if k % 2 == 0 { "UEB1101" } else { "UEB1102" };
                let _ = w.spawn_unit(1, ty, (centre.0 + dx * SCALE, centre.1 + dz * SCALE));
            }
            let from = (centre.0 - 160 * SCALE, centre.1 - 40 * SCALE);
            script.push((20, Action::Nuke { from, to: centre }));
            if scene.nukes > 1 {
                script.push((20, Action::Nuke { from, to: (centre.0 + 60 * SCALE, centre.1) }));
            }
        }
        if !scene.kill.is_empty() {
            let n = scene.kill.len() as i64;
            for (k, ty) in scene.kill.iter().enumerate() {
                let x = centre.0 + (k as i64 - n / 2) * 16 * SCALE;
                let id = place(&mut w, 0, ty, x, centre.1).ok_or_else(|| format!("cannot place {ty}"))?;
                if let Some(u) = w.bench_unit_mut(id) {
                    u.fire_state = crate::skirmish::FireState::HoldFire;
                }
                script.push((30 + 25 * k as u64, Action::Kill(id)));
            }
        }
        w.rebuild_spatial();
    }
    let mut s = crate::play::PlaySession::new(w, 0, false, 1);
    if scene.skirmish {
        if let Some(d) = &scene.ai {
            let d = d.parse::<crate::skirmish_ai::Difficulty>()?;
            s.ais = vec![crate::skirmish_ai::ScriptedAi::with_difficulty(1, d)];
        }
    } else {
        s.ais.clear();
        s.fog_of_war = scene.fog;
        s.auto_record = false;
    }
    if let Some(sel) = &scene.select {
        s.selected = s
            .world
            .units()
            .filter(|u| u.alive && u.army == 0 && (sel == "ALL" || u.type_id.eq_ignore_ascii_case(sel)))
            .map(|u| u.id)
            .collect();
    }
    let view = (!scene.skirmish || scene.camera.is_some()).then(|| {
        let (distance, pitch) = scene.camera.unwrap_or((95.0, 1.15));
        View { x: centre.0 as f32 / SCALE as f32, z: centre.1 as f32 / SCALE as f32, distance, pitch }
    });
    Ok(Built { session: s, map, view, script, refill })
}

/// Runs the scene actions that are due at the world's current tick (and keeps the builders'
/// stores full on a build row).
pub fn run_script(s: &mut crate::play::PlaySession, script: &mut Vec<(u64, Action)>, refill: bool) {
    let tick = s.world.tick();
    let due: Vec<Action> = script.iter().filter(|(t, _)| *t <= tick).map(|(_, a)| a.clone()).collect();
    script.retain(|(t, _)| *t > tick);
    for a in due {
        match a {
            Action::Kill(id) => {
                if let Some(u) = s.world.bench_unit_mut(id) {
                    u.enh.regen_per_tick = 0;
                }
                s.world.script_kill_unit(id, None, None);
            }
            Action::Nuke { from, to } => {
                s.world.bench_spawn_nuke(0, from, to);
            }
        }
    }
    if refill && let Some((m, e)) = s.world.army(0).map(|a| (a.mass_cap, a.energy_cap)) {
        s.world.bench_set_resources(0, m, e);
    }
}

// ---------------------------------------------------------------------------
// The in-game panel
// ---------------------------------------------------------------------------

/// What the panel asks the host to do next.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Verdict(State, String),
    Next,
    Prev,
    Restart,
    OpenReference,
}

/// The sign-off panel carried by the session in `farust signoff play` (render / input only).
#[derive(Debug, Clone, Default)]
pub struct Overlay {
    pub id: String,
    pub index: usize,
    pub total: usize,
    pub phase: u32,
    pub faction: String,
    pub area: String,
    pub kind: Kind,
    pub look: String,
    pub how: String,
    pub options: Vec<String>,
    /// A committed original image or an existing scratch file, if the row names one (as the
    /// row writes it: repo-relative, so no machine path shows in the panel).
    pub reference: Option<String>,
    pub reference_path: Option<PathBuf>,
    pub state: State,
    pub note: String,
    pub camera: Option<View>,
    /// A verdict waiting for its note (the F9 note box is open for it).
    pub pending: Option<State>,
    pub outcome: Option<Outcome>,
    pub message: String,
}

impl Overlay {
    pub fn for_item(item: &Item, index: usize, total: usize, repo: &Path) -> Overlay {
        let found = [item.reference.as_str(), item.scratch.as_str()]
            .into_iter()
            .filter(|r| !r.is_empty())
            .map(|r| (r.to_string(), if Path::new(r).is_absolute() { PathBuf::from(r) } else { repo.join(r) }))
            .find(|(_, p)| p.is_file());
        let (reference, reference_path) = match found {
            Some((shown, path)) => (Some(shown), Some(path)),
            None => (None, None),
        };
        Overlay {
            id: item.id.clone(),
            index,
            total,
            phase: item.phase,
            faction: item.faction.clone(),
            area: item.area.clone(),
            kind: item.kind,
            look: item.look.clone(),
            how: item.how.clone(),
            options: item.options.clone(),
            reference,
            reference_path,
            state: item.state,
            note: item.note.clone(),
            ..Default::default()
        }
    }

    /// A panel key in sign-off mode; `false` lets the key play the match as usual.
    pub fn key(&mut self, code: winit::keyboard::KeyCode, note: &mut crate::playtest::PlaytestState) -> bool {
        use winit::keyboard::KeyCode as K;
        match code {
            K::F5 if self.kind == Kind::Decision => self.ask_note(State::Pass, note),
            K::F5 => self.outcome = Some(Outcome::Verdict(State::Pass, String::new())),
            K::F6 => self.ask_note(State::Fail, note),
            K::F7 => self.ask_note(State::Waived, note),
            K::F8 => self.outcome = Some(Outcome::Restart),
            K::PageDown => self.outcome = Some(Outcome::Next),
            K::PageUp => self.outcome = Some(Outcome::Prev),
            K::Home => self.outcome = Some(Outcome::OpenReference),
            _ => return false,
        }
        true
    }

    fn ask_note(&mut self, v: State, note: &mut crate::playtest::PlaytestState) {
        self.pending = Some(v);
        note.open();
    }

    /// The F9 note was filed: completes a pending verdict and returns the report's note with
    /// the row in front of it (unchanged when no verdict was pending).
    pub fn note_filed(&mut self, note: String) -> String {
        match self.pending.take() {
            Some(v) if note.trim().is_empty() => {
                // A fail / waive / pick without words is not taken; ask again.
                self.message =
                    crate::loc::tr("signoff.need_note", "A note is needed: press the key again and type it.");
                let _ = v;
                note
            }
            Some(v) => {
                self.outcome = Some(Outcome::Verdict(v, note.clone()));
                format!("[signoff {} {}] {note}", self.id, v.key())
            }
            None => note,
        }
    }

    pub fn note_cancelled(&mut self) {
        self.pending = None;
    }
}

/// Phase 248: the panel the UI audit and the snapshot suite draw (`HUD/*/Signoff`): a decision
/// row whose data text names fixture data only, so the audit reads it as data, not as
/// untranslated UI text.
pub fn audit_fixture() -> Overlay {
    Overlay {
        id: "p248-fixture".into(),
        index: 0,
        total: 3,
        phase: 248,
        faction: "uef".into(),
        area: "hud".into(),
        kind: Kind::Decision,
        look: "SYN_VALLEY: RENG at Alpha".into(),
        how: "SYN_VALLEY, Beta".into(),
        options: vec!["Alpha".into(), "Beta".into()],
        ..Default::default()
    }
}

/// Colour of a panel line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Header,
    Body,
    Dim,
    Keys,
    Alert,
}

/// Greedy word wrap by a measured width.
fn wrap(text: &str, width: &dyn Fn(&str) -> f32, max: f32) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if !cur.is_empty() && width(&cand) > max {
            out.push(std::mem::take(&mut cur));
            cur = word.to_string();
        } else {
            cur = cand;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The panel's lines, wrapped to `max` (measured with `width`).
pub fn panel_lines(o: &Overlay, width: impl Fn(&str) -> f32, max: f32) -> Vec<(String, Tone)> {
    let mut out = Vec::new();
    let head = format!(
        "{} {}/{}  {}  P{}  {} / {}  {}  [{}]",
        crate::loc::tr("signoff.title", "SIGN-OFF"),
        o.index + 1,
        o.total,
        o.id,
        o.phase,
        o.faction.to_ascii_uppercase(),
        o.area,
        o.kind.label(),
        o.state.label()
    );
    for l in wrap(&head, &width, max) {
        out.push((l, Tone::Header));
    }
    for l in wrap(&o.look, &width, max) {
        out.push((l, Tone::Body));
    }
    if !o.how.is_empty() {
        for l in wrap(&format!("{} {}", crate::loc::tr("signoff.how", "How:"), o.how), &width, max) {
            out.push((l, Tone::Dim));
        }
    }
    if !o.options.is_empty() {
        let opts: Vec<String> = o.options.iter().enumerate().map(|(k, t)| format!("{}) {t}", k + 1)).collect();
        let text = format!("{} {}", crate::loc::tr("signoff.options", "Options:"), opts.join("  "));
        for l in wrap(&text, &width, max) {
            out.push((l, Tone::Body));
        }
    }
    let refl = match &o.reference {
        Some(r) => format!("{} {r}", crate::loc::tr("signoff.reference", "Reference (Home opens it):")),
        None => crate::loc::tr("signoff.no_reference", "No reference image: compare with the original game."),
    };
    for l in wrap(&refl, &width, max) {
        out.push((l, Tone::Dim));
    }
    if !o.note.is_empty() && o.state != State::Open {
        for l in wrap(&format!("{} {}", crate::loc::tr("signoff.note", "Note:"), o.note), &width, max) {
            out.push((l, Tone::Dim));
        }
    }
    let prompt = match o.pending {
        Some(State::Fail) => {
            Some(crate::loc::tr("signoff.ask_fail", "Type what is wrong in the note box, Enter saves."))
        }
        Some(State::Waived) => {
            Some(crate::loc::tr("signoff.ask_waive", "Type the reason in the note box, Enter saves."))
        }
        Some(State::Pass) => Some(crate::loc::tr("signoff.ask_pick", "Type your pick in the note box, Enter saves.")),
        _ => None,
    };
    if let Some(p) = prompt {
        out.push((p, Tone::Alert));
    } else if !o.message.is_empty() {
        for l in wrap(&o.message, &width, max) {
            out.push((l, Tone::Alert));
        }
    }
    let keys = crate::loc::tr(
        "signoff.keys",
        "F5 pass  F6 fail + note  F7 waive + reason  F8 restart  PgUp / PgDn previous / next",
    );
    for l in wrap(&keys, &width, max) {
        out.push((l, Tone::Keys));
    }
    out
}

// ---------------------------------------------------------------------------
// The live session (one window per row on one event loop)
// ---------------------------------------------------------------------------

/// Opens a local image (png / jpg / wav) with the system viewer.
fn open_file(p: &Path) -> Result<(), String> {
    let path = p.display().to_string();
    let ok = p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| ["png", "jpg", "jpeg", "wav", "ogg"].contains(&e.to_ascii_lowercase().as_str()));
    if !ok {
        return Err(format!("not an image or sound file: {path}"));
    }
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("explorer");
        c.arg(p);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(p);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(p);
        c
    };
    cmd.spawn().map(|_| ()).map_err(|e| format!("cannot open {path}: {e}"))
}

struct Host {
    rows: Vec<Item>,
    idx: usize,
    repo: PathBuf,
    results: PathBuf,
    assets: Assets,
    size: (u32, u32),
    play: Option<Box<crate::play::PlayApp>>,
    script: Vec<(u64, Action)>,
    refill: bool,
    /// Direction of the last move (a failed scene keeps going the same way).
    forward: bool,
    skipped: Vec<(String, String)>,
    saved: usize,
    init_err: Option<String>,
}

impl Host {
    /// Loads row `self.idx` (skipping rows whose scene fails, in the current direction).
    fn open_row(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
        self.play = None;
        loop {
            if self.idx >= self.rows.len() {
                event_loop.exit();
                return;
            }
            let item = self.rows[self.idx].clone();
            let built = Scene::parse(&item.scene).and_then(|sc| build_scene(&sc, &mut self.assets));
            match built {
                Ok(b) => {
                    let mut s = b.session;
                    let mut o = Overlay::for_item(&item, self.idx, self.rows.len(), &self.repo);
                    o.camera = b.view;
                    s.signoff = Some(o);
                    let mut app = Box::new(crate::play::PlayApp::new(
                        Some(&self.assets.game_dir),
                        s,
                        b.map,
                        self.assets.meshes.clone(),
                        self.size.0,
                        self.size.1,
                    ));
                    app.embedded = true;
                    winit::application::ApplicationHandler::resumed(app.as_mut(), event_loop);
                    if let Some(e) = app.take_init_err() {
                        self.init_err = Some(e);
                        event_loop.exit();
                        return;
                    }
                    self.script = b.script;
                    self.refill = b.refill;
                    self.play = Some(app);
                    println!("[{}/{}] {}  {}", self.idx + 1, self.rows.len(), item.id, item.look);
                    return;
                }
                Err(e) => {
                    eprintln!("[{}/{}] {}: scene not loaded, skipped: {e}", self.idx + 1, self.rows.len(), item.id);
                    self.skipped.push((item.id.clone(), e));
                    if self.forward || self.idx == 0 {
                        self.idx += 1;
                    } else {
                        self.idx -= 1;
                    }
                }
            }
        }
    }

    /// Handles the panel's outcome and the match's exit after each forwarded event.
    fn after_event(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
        let Some(play) = self.play.as_mut() else {
            return;
        };
        if play.take_exit().is_some() {
            self.play = None;
            event_loop.exit();
            return;
        }
        let s = play.session_mut();
        run_script(s, &mut self.script, self.refill);
        let Some(so) = s.signoff.as_mut() else {
            return;
        };
        let Some(out) = so.outcome.take() else {
            return;
        };
        match out {
            Outcome::Verdict(state, note) => {
                let id = so.id.clone();
                match append_result(&self.results, &id, state, &note) {
                    Ok(()) => {
                        self.saved += 1;
                        self.rows[self.idx].state = state;
                        self.rows[self.idx].note = note;
                        println!("  {id}: {} saved to {}", state.key(), self.results.display());
                        self.forward = true;
                        self.idx += 1;
                        self.open_row(event_loop);
                    }
                    Err(e) => so.message = format!("not saved: {e}"),
                }
            }
            Outcome::Next => {
                self.forward = true;
                self.idx += 1;
                self.open_row(event_loop);
            }
            Outcome::Prev => {
                self.forward = false;
                self.idx = self.idx.saturating_sub(1);
                self.open_row(event_loop);
            }
            Outcome::Restart => self.open_row(event_loop),
            Outcome::OpenReference => {
                so.message = match (so.reference.clone(), so.reference_path.clone()) {
                    (Some(r), Some(p)) => match open_file(&p) {
                        Ok(()) => format!("{} {r}", crate::loc::tr("signoff.opened", "Opened")),
                        Err(e) => e,
                    },
                    _ => crate::loc::tr("signoff.no_reference", "No reference image: compare with the original game."),
                };
            }
        }
    }
}

impl winit::application::ApplicationHandler for Host {
    fn resumed(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
        if self.play.is_none() {
            self.open_row(event_loop);
        }
    }

    fn exiting(&mut self, _event_loop: &winit::event_loop::ActiveEventLoop) {
        self.play = None;
    }

    fn about_to_wait(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
        if let Some(play) = self.play.as_mut() {
            play.about_to_wait(event_loop);
        }
        self.after_event(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &winit::event_loop::ActiveEventLoop,
        window_id: winit::window::WindowId,
        event: winit::event::WindowEvent,
    ) {
        if let Some(play) = self.play.as_mut() {
            play.window_event(event_loop, window_id, event);
        }
        self.after_event(event_loop);
    }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

const USAGE: &str = "usage: farust signoff <list|status|next|show ID|set ID pass|fail|waive [--note TEXT]|report [--out FILE]|check [--plan FILE]|merge|play [GAME_DIR] [--snapshot DIR] [--size WxH] [--limit N] [--from ID]> \
[--group G[,G..]] [--file CHECKLIST] [--results FILE]";

fn flag_val<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
}

fn positional(args: &[String], from: usize) -> Option<&str> {
    let takes_value =
        ["--note", "--out", "--plan", "--group", "--file", "--results", "--snapshot", "--size", "--limit", "--from"];
    let mut k = from;
    while k < args.len() {
        if takes_value.contains(&args[k].as_str()) {
            k += 2;
            continue;
        }
        if !args[k].starts_with("--") {
            return Some(&args[k]);
        }
        k += 1;
    }
    None
}

/// Checklist with the results applied.
fn effective(args: &[String]) -> Result<(Checklist, PathBuf, PathBuf), String> {
    let file = PathBuf::from(flag_val(args, "--file").unwrap_or(CHECKLIST));
    let results = flag_val(args, "--results").map(PathBuf::from).unwrap_or_else(results_path);
    let mut list = load_checklist(&file)?;
    apply_results(&mut list, &load_results(&results));
    Ok((list, file, results))
}

fn filtered<'a>(list: &'a Checklist, args: &[String]) -> Vec<&'a Item> {
    let g = flag_val(args, "--group").unwrap_or("");
    list.items.iter().filter(|i| g.is_empty() || i.matches(g)).collect()
}

fn print_item(i: &Item) {
    println!("{}  (phase {}, {}, {})  [{}]", i.id, i.phase, i.group(), i.kind.key(), i.state.key());
    println!("  look:   {}", i.look);
    if !i.how.is_empty() {
        println!("  how:    {}", i.how);
    }
    for (k, o) in i.options.iter().enumerate() {
        println!("  option {}: {o}", k + 1);
    }
    if !i.scene.is_empty() {
        println!("  scene:  {}", i.scene);
    }
    if !i.tool.is_empty() {
        println!("  tool:   {}", i.tool);
    }
    if !i.reference.is_empty() {
        println!("  ref:    {}", i.reference);
    }
    if !i.scratch.is_empty() {
        let here = if Path::new(&i.scratch).exists() { "present" } else { "missing" };
        println!("  file:   {} ({here})", i.scratch);
    }
    println!("  source: {}", i.source);
    if !i.note.is_empty() {
        println!("  note:   {}", i.note);
    }
}

/// Counts per group: (open, pass, fail, waived).
pub fn counts<'a>(items: impl Iterator<Item = &'a Item>, key: impl Fn(&Item) -> String) -> Vec<(String, [usize; 4])> {
    let mut m: BTreeMap<String, [usize; 4]> = BTreeMap::new();
    for i in items {
        let e = m.entry(key(i)).or_default();
        e[State::ALL.iter().position(|s| *s == i.state).unwrap_or(0)] += 1;
    }
    m.into_iter().collect()
}

pub fn status_text(items: &[&Item]) -> String {
    let mut out = String::new();
    let table = |out: &mut String, title: &str, rows: Vec<(String, [usize; 4])>| {
        out.push_str(&format!("{title:<10} {:>5} {:>5} {:>5} {:>6} {:>5}\n", "open", "pass", "fail", "waived", "all"));
        for (k, c) in rows {
            out.push_str(&format!(
                "{k:<10} {:>5} {:>5} {:>5} {:>6} {:>5}\n",
                c[0],
                c[1],
                c[2],
                c[3],
                c.iter().sum::<usize>()
            ));
        }
        out.push('\n');
    };
    table(&mut out, "faction", counts(items.iter().copied(), |i| i.faction.clone()));
    table(&mut out, "area", counts(items.iter().copied(), |i| i.area.clone()));
    table(&mut out, "kind", counts(items.iter().copied(), |i| i.kind.key().to_string()));
    let t = counts(items.iter().copied(), |_| "total".into());
    if let Some((_, c)) = t.first() {
        out.push_str(&format!(
            "total {} rows: {} open, {} pass, {} fail, {} waived; {} with an in-game scene\n",
            c.iter().sum::<usize>(),
            c[0],
            c[1],
            c[2],
            c[3],
            items.iter().filter(|i| !i.scene.is_empty()).count()
        ));
    }
    out
}

/// The follow-up report: fails, decisions, waivers and what is still open.
pub fn report_markdown(list: &Checklist) -> String {
    let esc = |s: &str| s.replace('|', "\\|");
    let mut out = String::from("# Sign-off report (Phase 248)\n\n");
    let all: Vec<&Item> = list.items.iter().collect();
    let t = counts(all.iter().copied(), |_| String::new());
    if let Some((_, c)) = t.first() {
        out.push_str(&format!(
            "Made {} from `docs/signoff/checklist.toml` and the owner's results: {} rows, {} pass, {} fail, {} waived, {} open.\n\n",
            crate::savegame::utc_stamp(),
            c.iter().sum::<usize>(),
            c[1],
            c[2],
            c[3],
            c[0]
        ));
    }
    out.push_str(
        "## Fails (the follow-up phase)\n\n| id | phase | group | what | owner's note |\n|---|---|---|---|---|\n",
    );
    for i in all.iter().filter(|i| i.state == State::Fail) {
        out.push_str(&format!("| {} | {} | {} | {} | {} |\n", i.id, i.phase, i.group(), esc(&i.look), esc(&i.note)));
    }
    out.push_str("\n## Decisions\n\n| id | phase | question | state | owner's pick |\n|---|---|---|---|---|\n");
    for i in all.iter().filter(|i| i.kind == Kind::Decision) {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            i.id,
            i.phase,
            esc(&i.look),
            i.state.key(),
            if i.note.is_empty() { "-".to_string() } else { esc(&i.note) }
        ));
    }
    out.push_str("\n## Waived\n\n| id | phase | what | reason |\n|---|---|---|---|\n");
    for i in all.iter().filter(|i| i.state == State::Waived) {
        out.push_str(&format!("| {} | {} | {} | {} |\n", i.id, i.phase, esc(&i.look), esc(&i.note)));
    }
    out.push_str("\n## Still open\n\n");
    for (g, c) in counts(all.iter().copied().filter(|i| i.state == State::Open), |i| i.group()) {
        out.push_str(&format!("- {g}: {}\n", c[0]));
    }
    out
}

/// `farust signoff play --snapshot DIR`: renders each row's scene a few seconds in, with the
/// panel, headless (the evidence walk; also a preview for the owner).
fn snapshot_walk(rows: &[Item], assets: &mut Assets, repo: &Path, out: &Path, size: (u32, u32)) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let (mut ok, mut skipped) = (0, 0);
    for (k, item) in rows.iter().enumerate() {
        let built = Scene::parse(&item.scene).and_then(|sc| {
            let b = build_scene(&sc, assets)?;
            Ok((sc, b))
        });
        let (sc, mut b) = match built {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{}: scene not loaded, skipped: {e}", item.id);
                skipped += 1;
                continue;
            }
        };
        let ticks = if sc.nukes > 0 {
            260
        } else if !sc.kill.is_empty() {
            34
        } else if !sc.build.is_empty() {
            120
        } else {
            40
        };
        for _ in 0..ticks {
            run_script(&mut b.session, &mut b.script, b.refill);
            b.session.step_sim();
        }
        let mut o = Overlay::for_item(item, k, rows.len(), repo);
        o.camera = b.view;
        b.session.signoff = Some(o);
        let aspect = size.0 as f32 / size.1 as f32;
        let mut cam = crate::play::initial_army_camera(&b.session.world, &b.map.scmap, 0, aspect);
        if let Some(v) = b.view {
            apply_camera(&mut cam, &b.map.scmap, v);
        }
        let path = out.join(format!("{:02}_{}.png", k + 1, item.id));
        match crate::play::render_skirmish_snapshot_fixed(
            Some(&assets.game_dir),
            &b.session,
            &b.map,
            &assets.meshes,
            size.0,
            size.1,
            &path,
            Some(cam),
            Some(1.0),
        ) {
            Ok(_) => {
                ok += 1;
                println!("{}", path.display());
            }
            Err(e) => {
                eprintln!("{}: render failed, skipped: {e}", item.id);
                skipped += 1;
            }
        }
    }
    println!("{ok} rows rendered, {skipped} skipped");
    Ok(())
}

fn cmd_play(args: &[String], list: &Checklist, results: &Path) -> Result<(), String> {
    let mut rows: Vec<Item> = filtered(list, args).into_iter().filter(|i| !i.scene.is_empty()).cloned().collect();
    if !args.iter().any(|a| a == "--all") && flag_val(args, "--from").is_none() {
        rows.retain(|i| i.state == State::Open);
    }
    if let Some(from) = flag_val(args, "--from") {
        let k = rows.iter().position(|i| i.id == from).ok_or_else(|| format!("no row '{from}' with a scene"))?;
        rows.drain(..k);
    }
    if let Some(n) = flag_val(args, "--limit").and_then(|n| n.parse::<usize>().ok()) {
        rows.truncate(n);
    }
    if rows.is_empty() {
        println!("no open rows with a scene (use --all to revisit decided rows)");
        return Ok(());
    }
    let game_dir = positional(args, 3).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let size = flag_val(args, "--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((1600, 900));
    let repo = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut assets = Assets::load(&game_dir)?;
    if let Some(dir) = flag_val(args, "--snapshot") {
        return snapshot_walk(&rows, &mut assets, &repo, Path::new(dir), size);
    }
    println!(
        "{} rows; verdicts go to {} (F5 pass, F6 fail + note, F7 waive + reason, F8 restart, PgUp / PgDn, Home: reference, Esc: menu / quit)",
        rows.len(),
        results.display()
    );
    let event_loop = winit::event_loop::EventLoop::new().map_err(|e| format!("event loop: {e}"))?;
    let mut host = Host {
        rows,
        idx: 0,
        repo,
        results: results.to_path_buf(),
        assets,
        size,
        play: None,
        script: Vec::new(),
        refill: false,
        forward: true,
        skipped: Vec::new(),
        saved: 0,
        init_err: None,
    };
    event_loop.run_app(&mut host).map_err(|e| format!("event loop error: {e}"))?;
    println!("{} verdicts saved; {} rows skipped (scene not loaded)", host.saved, host.skipped.len());
    for (id, e) in &host.skipped {
        println!("  skipped {id}: {e}");
    }
    match host.init_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// `farust signoff ...` (see [`USAGE`]).
pub fn cmd_signoff(args: &[String]) -> Result<(), String> {
    let sub = args.get(2).map(String::as_str).unwrap_or("status");
    let (list, file, results) = effective(args)?;
    match sub {
        "list" => {
            for i in filtered(&list, args) {
                println!(
                    "{:<28} P{:<4} {:<9} {:<9} {:<9} {:<7} {}",
                    i.id,
                    i.phase,
                    i.faction,
                    i.area,
                    i.kind.key(),
                    i.state.key(),
                    i.look.chars().take(70).collect::<String>()
                );
            }
            Ok(())
        }
        "status" => {
            print!("{}", status_text(&filtered(&list, args)));
            println!("results: {}", results.display());
            Ok(())
        }
        "next" => {
            match filtered(&list, args).into_iter().find(|i| i.state == State::Open) {
                Some(i) => print_item(i),
                None => println!("nothing open"),
            }
            Ok(())
        }
        "show" => {
            let id = positional(args, 3).ok_or(USAGE)?;
            print_item(list.get(id).ok_or_else(|| format!("no row '{id}'"))?);
            Ok(())
        }
        "set" => {
            let id = positional(args, 3).ok_or(USAGE)?;
            let item = list.get(id).ok_or_else(|| format!("no row '{id}'"))?;
            let verdict = args
                .iter()
                .skip(4)
                .find(|a| !a.starts_with("--") && State::parse(a).is_some())
                .and_then(|a| State::parse(a))
                .ok_or(USAGE)?;
            let note = flag_val(args, "--note").unwrap_or("").to_string();
            let needs_note = matches!(verdict, State::Fail | State::Waived)
                || (verdict == State::Pass && item.kind == Kind::Decision);
            if needs_note && note.trim().is_empty() {
                return Err(format!(
                    "{id}: a {} needs --note TEXT",
                    if item.kind == Kind::Decision && verdict == State::Pass { "decision" } else { verdict.key() }
                ));
            }
            append_result(&results, id, verdict, &note)?;
            println!("{id}: {} (saved to {})", verdict.key(), results.display());
            Ok(())
        }
        "report" => {
            let md = report_markdown(&list);
            match flag_val(args, "--out") {
                Some(out) => {
                    std::fs::write(out, &md).map_err(|e| format!("{out}: {e}"))?;
                    println!("{out}");
                }
                None => print!("{md}"),
            }
            Ok(())
        }
        "check" => {
            let plan_path = flag_val(args, "--plan").unwrap_or("docs/PLAN.md");
            let plan = std::fs::read_to_string(plan_path).map_err(|e| format!("{plan_path}: {e}"))?;
            let missing = uncovered(&plan, &list);
            for (p, h) in &missing {
                println!("no row for phase {p}: {h}");
            }
            if missing.is_empty() {
                println!(
                    "{}: {} rows; every phase heading that awaits the owner has a row",
                    file.display(),
                    list.items.len()
                );
                Ok(())
            } else {
                Err(format!("{} phase(s) await the owner without a row in {}", missing.len(), file.display()))
            }
        }
        "merge" => {
            let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let res = load_results(&results);
            let (new, n) = merge_into_text(&text, &res);
            parse_checklist(&new)?;
            std::fs::write(&file, new).map_err(|e| format!("{}: {e}", file.display()))?;
            println!("{}: {n} rows updated from {}", file.display(), results.display());
            Ok(())
        }
        "play" => cmd_play(args, &list, &results),
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_file(rel: &str) -> String {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel)).unwrap()
    }

    /// The `--check` gate as a test: every PLAN phase heading that awaits the owner has a row.
    #[test]
    fn checklist_covers_the_plan() {
        let list = parse_checklist(&repo_file(CHECKLIST)).unwrap();
        let missing = uncovered(&repo_file("docs/PLAN.md"), &list);
        assert!(missing.is_empty(), "phases await the owner without a sign-off row: {missing:?}");
    }

    #[test]
    fn checklist_rows_are_valid_open_and_point_at_real_files() {
        let list = parse_checklist(&repo_file(CHECKLIST)).unwrap();
        assert!(list.items.len() >= 50, "{} rows", list.items.len());
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for i in &list.items {
            // Only the owner passes items: the repo file ships every row open.
            assert_eq!(i.state, State::Open, "{}", i.id);
            if !i.reference.is_empty() {
                assert!(root.join(&i.reference).is_file(), "{}: missing reference {}", i.id, i.reference);
            }
        }
        for k in Kind::ALL {
            assert!(list.items.iter().any(|i| i.kind == k), "no {} row", k.key());
        }
    }

    #[test]
    fn heading_rule_reads_the_status() {
        assert!(heading_awaits_owner("### Phase 207 — Nuke (done in code; owner look check open; presentation only)"));
        assert!(heading_awaits_owner("### Phase 153 — Water (implemented; awaiting owner)"));
        assert!(heading_awaits_owner("### Phase 218 — Clips (done; strips await the owner's eye)"));
        assert!(!heading_awaits_owner("### Phase 240 — First CI run (planned; needs the owner's go for the push)"));
        assert!(!heading_awaits_owner("### Phase 192 — Cybran structure render bug (done; presentation only)"));
        let plan = "### Phase 900 — X (done; awaiting the owner's look check)\n### Phase 901 — Y (done)\n";
        let mut list = Checklist::default();
        assert_eq!(uncovered(plan, &list).iter().map(|(p, _)| *p).collect::<Vec<_>>(), vec![900]);
        list.exempt.push(Exempt { phase: 900, reason: "nothing for the owner".into() });
        assert!(uncovered(plan, &list).is_empty());
    }

    #[test]
    fn parse_rejects_bad_rows() {
        let row = |extra: &str| {
            format!(
                "[[item]]\nid = \"p1-a\"\nphase = 1\nfaction = \"uef\"\narea = \"combat\"\nkind = \"look\"\nlook = \"x\"\nsource = \"s\"\n{extra}"
            )
        };
        assert!(parse_checklist(&row("")).is_ok());
        assert!(parse_checklist(&row("options = [\"a\", \"b\"]\n")).is_err());
        assert!(parse_checklist(&row("state = \"fail\"\n")).is_err());
        assert!(parse_checklist(&row("state = \"fail\"\nnote = \"why\"\n")).is_ok());
        assert!(parse_checklist(&row("scene = \"teleport 3\"\n")).is_err());
        assert!(parse_checklist(&row("scene = \"map SCMP_009; armies uef cybran; skirmish; ai hard\"\n")).is_ok());
        assert!(parse_checklist(&row("scene = \"skirmish; nuke\"\n")).is_err());
        assert!(parse_checklist(&format!("{}{}", row(""), row(""))).is_err(), "duplicate id");
        assert!(parse_checklist(&row("").replace("\"uef\"", "\"klingon\"")).is_err());
        let dec = row("options = [\"a\", \"b\"]\n").replace("\"look\"\nlook", "\"decision\"\nlook");
        assert!(parse_checklist(&dec).is_ok());
    }

    #[test]
    fn results_last_line_wins_and_merge_rewrites_only_state_and_note() {
        let dir = std::env::temp_dir().join(format!("farust-signoff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("results.tsv");
        append_result(&path, "p1-a", State::Fail, "too\tpale\nring").unwrap();
        append_result(&path, "p1-b", State::Pass, "").unwrap();
        append_result(&path, "p1-a", State::Waived, "FA does the same").unwrap();
        let r = load_results(&path);
        assert_eq!(r["p1-a"].state, State::Waived);
        assert_eq!(r["p1-a"].note, "FA does the same");
        assert_eq!(r["p1-b"].state, State::Pass);
        let text = "# keep me\n[[item]]\nid = \"p1-a\"\nstate = \"open\"\nnote = \"\"\n\n[[item]]\nid = \"p1-c\"\nstate = \"open\"\nnote = \"\"\n";
        let (new, n) = merge_into_text(text, &r);
        assert_eq!(n, 1);
        assert!(new.starts_with("# keep me\n"));
        assert!(new.contains("state = \"waived\"\nnote = \"FA does the same\"\n"));
        assert!(new.ends_with("id = \"p1-c\"\nstate = \"open\"\nnote = \"\"\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn panel_keys_take_notes_through_the_f9_box() {
        use winit::keyboard::KeyCode as K;
        let item = Item { id: "p1-a".into(), kind: Kind::Look, look: "x".into(), ..Default::default() };
        let mut o = Overlay::for_item(&item, 0, 3, Path::new("."));
        let mut note = crate::playtest::PlaytestState::default();
        assert!(o.key(K::F5, &mut note));
        assert_eq!(o.outcome.take(), Some(Outcome::Verdict(State::Pass, String::new())));
        assert!(!note.typing());
        assert!(o.key(K::F6, &mut note));
        assert!(note.typing() && o.pending == Some(State::Fail));
        note.type_text("ring too pale");
        let filed = o.note_filed(note.submit().unwrap());
        assert_eq!(filed, "[signoff p1-a fail] ring too pale");
        assert_eq!(o.outcome.take(), Some(Outcome::Verdict(State::Fail, "ring too pale".into())));
        // An empty note does not count as a verdict; Esc drops the pending one.
        assert!(o.key(K::F7, &mut note));
        let _ = o.note_filed(String::new());
        assert!(o.outcome.is_none() && o.pending.is_none());
        assert!(o.key(K::F7, &mut note));
        o.note_cancelled();
        assert!(o.pending.is_none());
        // Keys outside the panel's set play the match.
        assert!(!o.key(K::KeyA, &mut note));
        assert!(o.key(K::PageDown, &mut note) && o.outcome.take() == Some(Outcome::Next));
        // A decision's pass asks for the pick.
        let mut d = Overlay { kind: Kind::Decision, ..o.clone() };
        let mut note = crate::playtest::PlaytestState::default();
        assert!(d.key(K::F5, &mut note));
        assert!(note.typing() && d.pending == Some(State::Pass));
    }

    #[test]
    fn panel_lines_wrap_inside_the_panel() {
        let item = Item {
            id: "p207-nuke-uef".into(),
            phase: 207,
            faction: "uef".into(),
            area: "nukes".into(),
            kind: Kind::Decision,
            look: "word ".repeat(60),
            how: "how ".repeat(20),
            options: vec!["one".into(), "two".into()],
            ..Default::default()
        };
        let o = Overlay::for_item(&item, 2, 9, Path::new("."));
        let w = |s: &str| s.chars().count() as f32 * 6.0;
        let lines = panel_lines(&o, w, 600.0);
        assert!(lines.iter().all(|(l, _)| w(l) <= 600.0 || !l.contains(' ')));
        assert!(lines[0].0.contains("3/9") && lines[0].0.contains("p207-nuke-uef"));
        assert!(lines.iter().any(|(l, _)| l.contains("1) one")));
        assert_eq!(lines.last().unwrap().1, Tone::Keys);
    }

    /// Every scene in the checklist builds on FA data (skipped without an FA install).
    #[test]
    #[ignore = "needs the FA install; run with --ignored"]
    fn every_checklist_scene_builds_on_fa_data() {
        let game_dir = crate::scd::default_game_dir();
        let mut assets = Assets::load(&game_dir).unwrap();
        let list = parse_checklist(&repo_file(CHECKLIST)).unwrap();
        let mut bad = Vec::new();
        for i in list.items.iter().filter(|i| !i.scene.is_empty()) {
            if let Err(e) = Scene::parse(&i.scene).and_then(|s| build_scene(&s, &mut assets).map(|_| ())) {
                bad.push(format!("{}: {e}", i.id));
            }
        }
        assert!(bad.is_empty(), "{bad:#?}");
    }
}
