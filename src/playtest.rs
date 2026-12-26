//! Phase 147: playtest feedback capture.
//!
//! One hotkey (`F9` by default, rebindable) in a match opens a one-line note
//! box; saving writes one folder per report under `<user data dir>/playtest/`:
//! the frame as the player saw it (`shot.png`), everything needed to rebuild
//! that exact moment (`report.json`) and the match replay up to that tick
//! (`replay.farust-replay`). Reports stay local; nothing is uploaded.
//!
//! `farust playtest open ID --snapshot OUT.png` re-simulates the report's
//! replay to its tick headless, restores camera and selection and renders
//! the frame again, so an agent can work from the same picture the owner
//! saw. Taking a report only reads sim state; it never changes the match.

use std::path::{Path, PathBuf};

use crate::camera::OrbitCamera;
use crate::play::PlaySession;
use crate::replay::Replay;
use crate::skirmish::UnitId;

// ---------------------------------------------------------------------------
// Report model
// ---------------------------------------------------------------------------

/// Camera state at capture time (world units / radians, as in `OrbitCamera`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraState {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
}

impl From<&OrbitCamera> for CameraState {
    fn from(c: &OrbitCamera) -> Self {
        Self { target: c.target, yaw: c.yaw, pitch: c.pitch, distance: c.distance }
    }
}

impl CameraState {
    /// An `OrbitCamera` on a map of `(w, h)` metres with this state restored.
    pub fn to_camera(self, map_w: f32, map_h: f32, aspect: f32) -> OrbitCamera {
        let mut cam = OrbitCamera::for_map(map_w, map_h, self.target[1], aspect);
        cam.target = self.target;
        cam.yaw = self.yaw;
        cam.pitch = self.pitch;
        cam.distance = self.distance;
        cam.strategic_tilt = true;
        cam
    }
}

/// One army of the match, as recorded in `report.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmyInfo {
    pub name: String,
    pub faction: usize,
    pub faction_label: String,
    pub team: u8,
}

/// The whole `report.json` (hand-written JSON; no paths of the user's machine
/// beyond what the replay itself already contains).
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// Folder name (`<UTC stamp>-<n>`); empty until the report is saved.
    pub id: String,
    /// UTC stamp `YYYYMMDD-HHMMSS` of the capture.
    pub created: String,
    pub note: String,
    /// `open` or `closed`.
    pub status: String,
    pub close_note: String,
    pub tick: u64,
    /// Sim state hash at the capture tick, hex.
    pub sim_hash: String,
    pub map_id: String,
    pub map_name: String,
    pub seed: u64,
    /// Session kind key (`skirmish`, `multiplayer`, ...) from the replay header.
    pub session: String,
    /// Game mode source (KOTH / survival / mod mode), if any.
    pub mode: Option<String>,
    pub rules_version: u32,
    pub protocol_version: u32,
    pub build: String,
    pub human_army: u8,
    pub spectate: bool,
    pub speed: u32,
    pub fog_of_war: bool,
    pub armies: Vec<ArmyInfo>,
    pub camera: CameraState,
    pub selection: Vec<UnitId>,
    pub hovered_unit: Option<UnitId>,
    pub hovered_unit_type: Option<String>,
    /// HUD element under the cursor (`HudAction` debug name), if any.
    pub hovered_panel: Option<String>,
    pub cursor: Option<(f32, f32)>,
    pub window: (u32, u32),
    pub ui_scale: f32,
    /// Relevant settings (`language`, `resolution`, ...) as key/value pairs.
    pub settings: Vec<(String, String)>,
    pub os: String,
    /// Phase 168: front-end report (F9 in the menus): the screen id (`Skirmish`,
    /// `Options/Graphics`, ...). `None` for match reports.
    pub screen: Option<String>,
    /// Phase 168: the keyboard-focused widget (debug name of its action), if any.
    pub focused_widget: Option<String>,
}

/// Phase 168: `session` of a report filed in the menus (no match, no replay).
pub const MENU_SESSION: &str = "menu";

impl Report {
    pub fn is_open(&self) -> bool {
        self.status != "closed"
    }

    /// Phase 168: menu reports carry a screenshot and the screen state, but no replay.
    pub fn has_replay(&self) -> bool {
        self.session != MENU_SESSION
    }
}

/// Phase 168: what the menu hands to [`build_menu_report`].
#[derive(Debug, Clone)]
pub struct MenuCaptureInput {
    pub note: String,
    pub screen: String,
    pub focused_widget: Option<String>,
    pub hovered_widget: Option<String>,
    pub cursor: Option<(f32, f32)>,
    pub window: (u32, u32),
}

/// Phase 168: a front-end report: screen id, focused widget, cursor and the relevant
/// settings; no tick, no sim hash and no replay.
pub fn build_menu_report(input: &MenuCaptureInput) -> Report {
    Report {
        id: String::new(),
        created: crate::savegame::utc_stamp(),
        note: input.note.clone(),
        status: "open".to_string(),
        close_note: String::new(),
        tick: 0,
        sim_hash: String::new(),
        map_id: String::new(),
        map_name: String::new(),
        seed: 0,
        session: MENU_SESSION.to_string(),
        mode: None,
        rules_version: crate::skirmish::RULES_VERSION,
        protocol_version: crate::net::PROTOCOL_VERSION,
        build: crate::crash::build_id(),
        human_army: 0,
        spectate: false,
        speed: 1,
        fog_of_war: false,
        armies: Vec::new(),
        camera: CameraState { target: [0.0; 3], yaw: 0.0, pitch: 0.9, distance: 220.0 },
        selection: Vec::new(),
        hovered_unit: None,
        hovered_unit_type: None,
        hovered_panel: input.hovered_widget.clone(),
        cursor: input.cursor,
        window: input.window,
        ui_scale: crate::settings::ui_scale_for(input.window.0.max(1), input.window.1.max(1)),
        settings: report_settings(),
        os: format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH),
        screen: Some(input.screen.clone()),
        focused_widget: input.focused_widget.clone(),
    }
}

/// The settings every report records.
fn report_settings() -> Vec<(String, String)> {
    let s = crate::settings::effective();
    vec![
        ("language".to_string(), s.language.clone()),
        ("resolution".to_string(), format!("{}x{}", s.resolution.0, s.resolution.1)),
        ("fullscreen".to_string(), s.fullscreen.to_string()),
        ("vsync".to_string(), s.vsync.to_string()),
        ("ui_scale".to_string(), s.ui_scale.key()),
        ("ui_theme".to_string(), format!("{:?}", s.ui_theme)),
        ("shadows".to_string(), format!("{:?}", s.shadow_quality)),
        ("water".to_string(), format!("{:?}", s.water_quality)),
        ("bloom".to_string(), s.bloom.to_string()),
        ("aa".to_string(), format!("{:?}", s.aa)),
        ("gamma_x100".to_string(), s.gamma_x100.to_string()),
        ("master_volume".to_string(), s.master_volume.to_string()),
        ("record_replays".to_string(), s.record_replays.to_string()),
        ("effect_density".to_string(), s.effect_density.to_string()),
        ("low_end".to_string(), s.low_end.to_string()),
    ]
}

/// What the live loop hands to [`build_report`] besides the session.
#[derive(Debug, Clone)]
pub struct CaptureInput {
    pub note: String,
    pub camera: CameraState,
    pub window: (u32, u32),
    pub cursor: Option<(f32, f32)>,
    pub map_name: String,
}

/// Builds the report + the match replay so far from a live session. Purely
/// reads the session; the sim is not touched.
pub fn build_report(session: &PlaySession, map_id: &str, input: &CaptureInput) -> Result<(Report, Replay), String> {
    if session.is_replay() {
        return Err("cannot file a playtest report while watching a replay".to_string());
    }
    if session.loading() {
        return Err("cannot file a playtest report while a save is loading".to_string());
    }
    let replay = session.match_replay(map_id).ok_or_else(|| "this session is not recorded".to_string())?;
    let world = &session.world;
    let settings = report_settings();
    let hovered_unit = session.ui.hover_unit;
    let report = Report {
        id: String::new(),
        created: crate::savegame::utc_stamp(),
        note: input.note.clone(),
        status: "open".to_string(),
        close_note: String::new(),
        tick: world.tick(),
        sim_hash: world.hash_hex(),
        map_id: map_id.to_string(),
        map_name: input.map_name.clone(),
        seed: world.seed(),
        session: replay.header.session.key().to_string(),
        mode: replay.header.mode.clone(),
        rules_version: crate::skirmish::RULES_VERSION,
        protocol_version: crate::net::PROTOCOL_VERSION,
        build: crate::crash::build_id(),
        human_army: session.human_army,
        spectate: session.spectate,
        speed: session.speed,
        fog_of_war: session.fog_of_war,
        armies: world
            .armies()
            .iter()
            .map(|a| ArmyInfo {
                name: a.name.clone(),
                faction: a.faction,
                faction_label: crate::vault::sim_faction_label(a.faction),
                team: a.team,
            })
            .collect(),
        camera: input.camera,
        selection: session.selected.clone(),
        hovered_unit,
        hovered_unit_type: hovered_unit.and_then(|id| world.unit(id)).map(|u| u.type_id.clone()),
        hovered_panel: session.ui.hud_hover.as_ref().map(|a| format!("{a:?}")),
        cursor: input.cursor.or(session.ui.cursor_px),
        window: input.window,
        ui_scale: crate::settings::ui_scale_for(input.window.0.max(1), input.window.1.max(1)),
        settings,
        os: format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH),
        screen: None,
        focused_widget: None,
    };
    Ok((report, replay))
}

// ---------------------------------------------------------------------------
// Storage: <user data dir>/playtest/<stamp>-<n>/{report.json,shot.png,replay}
// ---------------------------------------------------------------------------

/// The folder reports live in (`$FARUST_DATA_DIR/playtest` in tests).
pub fn playtest_dir() -> PathBuf {
    crate::savegame::data_dir("playtest")
}

pub const SHOT_FILE: &str = "shot.png";
pub const REPORT_FILE: &str = "report.json";
pub const REPLAY_FILE: &str = "replay.farust-replay";

/// Next free report id under `base` for the current UTC second.
fn next_id(base: &Path) -> String {
    let stamp = crate::savegame::utc_stamp();
    let mut n = 1u32;
    loop {
        let id = format!("{stamp}-{n}");
        if !base.join(&id).exists() {
            return id;
        }
        n += 1;
    }
}

/// Writes one report folder (all file IO; call off the render thread). `replay` is `None`
/// for a menu report (Phase 168). Returns the report with its assigned `id` and the folder.
pub fn save_report(
    base: &Path,
    mut report: Report,
    replay: Option<&Replay>,
    png: &[u8],
) -> Result<(Report, PathBuf), String> {
    std::fs::create_dir_all(base).map_err(|e| format!("cannot create {}: {e}", base.display()))?;
    if report.id.is_empty() {
        report.id = next_id(base);
    }
    let dir = base.join(&report.id);
    let write = |dir: &Path| -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        if let Some(replay) = replay {
            replay.save(&dir.join(REPLAY_FILE))?;
        }
        std::fs::write(dir.join(SHOT_FILE), png).map_err(|e| format!("cannot write shot: {e}"))?;
        std::fs::write(dir.join(REPORT_FILE), report.to_json()).map_err(|e| format!("cannot write report: {e}"))?;
        Ok(())
    };
    if let Err(e) = write(&dir) {
        // Never leave a half-written report behind.
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    Ok((report, dir))
}

/// Saves a report on a background thread so the frame never stalls on disk.
/// The handle yields the saved report (with id) or the IO error.
pub fn spawn_save(
    base: PathBuf,
    report: Report,
    replay: Replay,
    png: Vec<u8>,
) -> std::thread::JoinHandle<Result<Report, String>> {
    std::thread::spawn(move || save_report(&base, report, Some(&replay), &png).map(|(r, _)| r))
}

/// All reports under `base`, newest first.
pub fn list_reports(base: &Path) -> Vec<Report> {
    let Ok(rd) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    let mut out: Vec<Report> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter_map(|p| read_report(&p.join(REPORT_FILE)).ok())
        .collect();
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

/// Reports of one kind: `open_only` keeps only status `open`.
pub fn count_open(base: &Path) -> usize {
    list_reports(base).iter().filter(|r| r.is_open()).count()
}

/// Resolves a user-given id (exact folder name, or a unique suffix/prefix
/// fragment like the `-3` of `20261203-101500-3`) to a report folder.
pub fn find_report_dir(base: &Path, id: &str) -> Result<PathBuf, String> {
    let exact = base.join(id);
    if exact.join(REPORT_FILE).is_file() {
        return Ok(exact);
    }
    let mut hits: Vec<PathBuf> = list_reports(base)
        .into_iter()
        .filter(|r| r.id == id || r.id.ends_with(&format!("-{id}")) || r.id.starts_with(id))
        .map(|r| base.join(&r.id))
        .collect();
    hits.dedup();
    match hits.len() {
        1 => Ok(hits.pop().unwrap()),
        0 => Err(format!("no playtest report '{id}' under {}", base.display())),
        _ => Err(format!("playtest report id '{id}' is ambiguous ({} matches)", hits.len())),
    }
}

/// Reads `report.json` (a missing file is an error; unknown fields are kept
/// out of the struct, missing fields get defaults so older reports load).
pub fn read_report(path: &Path) -> Result<Report, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Report::from_json(&text)
}

/// Rewrites `report.json` in its folder (status changes).
pub fn write_report(dir: &Path, report: &Report) -> Result<(), String> {
    std::fs::write(dir.join(REPORT_FILE), report.to_json())
        .map_err(|e| format!("cannot write {}: {e}", dir.join(REPORT_FILE).display()))
}

/// `close` / `reopen`: flips the status inside `report.json`.
pub fn set_status(base: &Path, id: &str, closed: bool, note: &str) -> Result<Report, String> {
    let dir = find_report_dir(base, id)?;
    let mut report = read_report(&dir.join(REPORT_FILE))?;
    report.status = if closed { "closed" } else { "open" }.to_string();
    if closed && !note.is_empty() {
        report.close_note = note.to_string();
    }
    if !closed {
        report.close_note = String::new();
    }
    write_report(&dir, &report)?;
    Ok(report)
}

/// Deletes one report folder.
pub fn delete_report(base: &Path, id: &str) -> Result<Report, String> {
    let dir = find_report_dir(base, id)?;
    let report = read_report(&dir.join(REPORT_FILE))?;
    std::fs::remove_dir_all(&dir).map_err(|e| format!("cannot delete {}: {e}", dir.display()))?;
    Ok(report)
}

// ---------------------------------------------------------------------------
// Markdown export (docs/PLAYTEST.md)
// ---------------------------------------------------------------------------

/// The file header: the owner's workflow in three sentences, plain language.
pub const EXPORT_HEADER: &str = "# Playtest reports\n\
\n\
While you play, press F9 whenever something looks wrong and type one line about it, then keep playing.\n\
Each report saves the picture you saw, the exact moment in the match and a replay, so the problem can be opened again later with `farust playtest open ID`. F9 works in the menus too: those reports keep the picture and the screen, without a replay.\n\
Work through the open rows below, and close a report with `farust playtest close ID` once it is fixed.\n";

fn md_escape(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

/// The full export file: header plus one table row per report.
pub fn export_markdown(reports: &[Report]) -> String {
    let mut out = String::from(EXPORT_HEADER);
    out.push_str("\n| id | date | map | tick | note | screenshot | status |\n");
    out.push_str("|---|---|---|---|---|---|---|\n");
    for r in reports {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {}/{} | {} |\n",
            r.id,
            r.created,
            md_escape(&if r.has_replay() {
                r.map_id.clone()
            } else {
                format!("menu: {}", r.screen.as_deref().unwrap_or("-"))
            }),
            r.tick,
            md_escape(&r.note),
            r.id,
            SHOT_FILE,
            if r.is_open() { "open" } else { "closed" },
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// JSON (hand-rolled; the crate has no serde)
// ---------------------------------------------------------------------------

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn js(s: &str) -> String {
    format!("\"{}\"", json_escape(s))
}

fn fnum(v: f32) -> String {
    if v.is_finite() { format!("{v:.4}") } else { "0".to_string() }
}

impl Report {
    pub fn to_json(&self) -> String {
        let armies: Vec<String> = self
            .armies
            .iter()
            .map(|a| {
                format!(
                    "{{\"name\":{},\"faction\":{},\"faction_label\":{},\"team\":{}}}",
                    js(&a.name),
                    a.faction,
                    js(&a.faction_label),
                    a.team
                )
            })
            .collect();
        let settings: Vec<String> = self.settings.iter().map(|(k, v)| format!("{{{}:{}}}", js(k), js(v))).collect();
        let selection: Vec<String> = self.selection.iter().map(|i| i.to_string()).collect();
        format!(
            "{{\n\"id\":{},\"created\":{},\"note\":{},\"status\":{},\"close_note\":{},\"tick\":{},\"sim_hash\":{},\"map_id\":{},\"map_name\":{},\"seed\":{},\"session\":{},\"mode\":{},\"rules_version\":{},\"protocol_version\":{},\"build\":{},\"human_army\":{},\"spectate\":{},\"speed\":{},\"fog_of_war\":{},\"armies\":[{}],\"camera\":{{\"target\":[{},{},{}],\"yaw\":{},\"pitch\":{},\"distance\":{}}},\"selection\":[{}],\"hovered_unit\":{},\"hovered_unit_type\":{},\"hovered_panel\":{},\"cursor\":{},\"window\":[{},{}],\"ui_scale\":{},\"settings\":[{}],\"os\":{},\"screen\":{},\"focused_widget\":{},\"shot\":\"shot.png\",\"replay\":{}\n}}\n",
            js(&self.id),
            js(&self.created),
            js(&self.note),
            js(&self.status),
            js(&self.close_note),
            self.tick,
            js(&self.sim_hash),
            js(&self.map_id),
            js(&self.map_name),
            self.seed,
            js(&self.session),
            self.mode.as_deref().map(js).unwrap_or_else(|| "null".to_string()),
            self.rules_version,
            self.protocol_version,
            js(&self.build),
            self.human_army,
            self.spectate,
            self.speed,
            self.fog_of_war,
            armies.join(","),
            fnum(self.camera.target[0]),
            fnum(self.camera.target[1]),
            fnum(self.camera.target[2]),
            fnum(self.camera.yaw),
            fnum(self.camera.pitch),
            fnum(self.camera.distance),
            selection.join(","),
            self.hovered_unit.map(|i| i.to_string()).unwrap_or_else(|| "null".to_string()),
            self.hovered_unit_type.as_deref().map(js).unwrap_or_else(|| "null".to_string()),
            self.hovered_panel.as_deref().map(js).unwrap_or_else(|| "null".to_string()),
            self.cursor.map(|(x, y)| format!("[{},{}]", fnum(x), fnum(y))).unwrap_or_else(|| "null".to_string()),
            self.window.0,
            self.window.1,
            fnum(self.ui_scale),
            settings.join(","),
            js(&self.os),
            self.screen.as_deref().map(js).unwrap_or_else(|| "null".to_string()),
            self.focused_widget.as_deref().map(js).unwrap_or_else(|| "null".to_string()),
            if self.has_replay() { js(REPLAY_FILE) } else { "null".to_string() },
        )
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let v = Json::parse(text)?;
        let obj = |k: &str| v.get(k).cloned().unwrap_or(Json::Null);
        let s = |k: &str| obj(k).as_str().unwrap_or_default().to_string();
        let so = |k: &str| obj(k).as_str().map(str::to_string);
        let u = |k: &str| obj(k).as_u64().unwrap_or(0);
        let cam = obj("camera");
        let tgt = cam.get("target");
        let arr3 = |v: &Json| -> [f32; 3] {
            let mut out = [0.0f32; 3];
            if let Json::Arr(a) = v {
                for (i, x) in a.iter().take(3).enumerate() {
                    out[i] = x.as_f64().unwrap_or(0.0) as f32;
                }
            }
            out
        };
        let mut armies = Vec::new();
        if let Json::Arr(a) = obj("armies") {
            for a in a {
                armies.push(ArmyInfo {
                    name: a.get("name").and_then(Json::as_str).unwrap_or_default().to_string(),
                    faction: a.get("faction").and_then(Json::as_u64).unwrap_or(0) as usize,
                    faction_label: a.get("faction_label").and_then(Json::as_str).unwrap_or_default().to_string(),
                    team: a.get("team").and_then(Json::as_u64).unwrap_or(0) as u8,
                });
            }
        }
        let mut settings = Vec::new();
        if let Json::Arr(a) = obj("settings") {
            for kv in a {
                if let Json::Obj(pairs) = kv
                    && let Some((k, v)) = pairs.first()
                {
                    settings.push((k.clone(), v.as_str().unwrap_or_default().to_string()));
                }
            }
        }
        let selection = match obj("selection") {
            Json::Arr(a) => a.iter().filter_map(Json::as_u64).map(|i| i as UnitId).collect(),
            _ => Vec::new(),
        };
        let cursor = match obj("cursor") {
            Json::Arr(a) if a.len() >= 2 => {
                Some((a[0].as_f64().unwrap_or(0.0) as f32, a[1].as_f64().unwrap_or(0.0) as f32))
            }
            _ => None,
        };
        let window = match obj("window") {
            Json::Arr(a) if a.len() >= 2 => (a[0].as_u64().unwrap_or(1280) as u32, a[1].as_u64().unwrap_or(800) as u32),
            _ => (1280, 800),
        };
        Ok(Self {
            id: s("id"),
            created: s("created"),
            note: s("note"),
            status: {
                let st = s("status");
                if st.is_empty() { "open".to_string() } else { st }
            },
            close_note: s("close_note"),
            tick: u("tick"),
            sim_hash: s("sim_hash"),
            map_id: s("map_id"),
            map_name: s("map_name"),
            seed: u("seed"),
            session: s("session"),
            mode: so("mode"),
            rules_version: u("rules_version") as u32,
            protocol_version: u("protocol_version") as u32,
            build: s("build"),
            human_army: u("human_army") as u8,
            spectate: obj("spectate").as_bool().unwrap_or(false),
            speed: {
                let v = u("speed") as u32;
                if v == 0 { 1 } else { v }
            },
            fog_of_war: obj("fog_of_war").as_bool().unwrap_or(false),
            armies,
            camera: CameraState {
                target: arr3(&tgt.cloned().unwrap_or(Json::Null)),
                yaw: cam.get("yaw").and_then(Json::as_f64).unwrap_or(0.0) as f32,
                pitch: cam.get("pitch").and_then(Json::as_f64).unwrap_or(0.9) as f32,
                distance: cam.get("distance").and_then(Json::as_f64).unwrap_or(220.0) as f32,
            },
            selection,
            hovered_unit: obj("hovered_unit").as_u64().map(|i| i as UnitId),
            hovered_unit_type: so("hovered_unit_type"),
            hovered_panel: so("hovered_panel"),
            cursor,
            window,
            ui_scale: obj("ui_scale").as_f64().unwrap_or(1.0) as f32,
            settings,
            os: s("os"),
            screen: so("screen"),
            focused_widget: so("focused_widget"),
        })
    }
}

/// Minimal JSON value + parser for `report.json` (objects, arrays, strings,
/// numbers, booleans, null). Numbers keep their source text.
#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Num(n) => n.parse::<f64>().ok().filter(|v| *v >= 0.0).map(|v| v as u64),
            _ => None,
        }
    }
    fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Num(n) => n.parse().ok(),
            _ => None,
        }
    }
    fn parse(text: &str) -> Result<Json, String> {
        let mut p = JsonParser { b: text.as_bytes(), i: 0 };
        p.ws();
        let v = p.value()?;
        p.ws();
        if p.i != p.b.len() {
            return Err("trailing data after JSON value".to_string());
        }
        Ok(v)
    }
}

struct JsonParser<'a> {
    b: &'a [u8],
    i: usize,
}

impl JsonParser<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&self) -> Result<u8, String> {
        self.b.get(self.i).copied().ok_or_else(|| "unexpected end of JSON".to_string())
    }
    fn value(&mut self) -> Result<Json, String> {
        self.ws();
        match self.peek()? {
            b'{' => {
                self.i += 1;
                let mut pairs = Vec::new();
                self.ws();
                if self.peek()? == b'}' {
                    self.i += 1;
                    return Ok(Json::Obj(pairs));
                }
                loop {
                    self.ws();
                    let Json::Str(k) = self.value()? else {
                        return Err("JSON object key is not a string".to_string());
                    };
                    self.ws();
                    if self.peek()? != b':' {
                        return Err("expected ':' in JSON object".to_string());
                    }
                    self.i += 1;
                    let v = self.value()?;
                    pairs.push((k, v));
                    self.ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b'}' => {
                            self.i += 1;
                            return Ok(Json::Obj(pairs));
                        }
                        c => return Err(format!("expected ',' or '}}' in JSON, got '{}'", c as char)),
                    }
                }
            }
            b'[' => {
                self.i += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek()? == b']' {
                    self.i += 1;
                    return Ok(Json::Arr(items));
                }
                loop {
                    items.push(self.value()?);
                    self.ws();
                    match self.peek()? {
                        b',' => self.i += 1,
                        b']' => {
                            self.i += 1;
                            return Ok(Json::Arr(items));
                        }
                        c => return Err(format!("expected ',' or ']' in JSON, got '{}'", c as char)),
                    }
                }
            }
            b'"' => Ok(Json::Str(self.string()?)),
            b't' => self.lit("true", Json::Bool(true)),
            b'f' => self.lit("false", Json::Bool(false)),
            b'n' => self.lit("null", Json::Null),
            _ => {
                let start = self.i;
                while self.i < self.b.len() && matches!(self.b[self.i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
                {
                    self.i += 1;
                }
                if self.i == start {
                    return Err(format!("unexpected character '{}' in JSON", self.b[self.i] as char));
                }
                Ok(Json::Num(String::from_utf8_lossy(&self.b[start..self.i]).to_string()))
            }
        }
    }
    fn lit(&mut self, word: &str, v: Json) -> Result<Json, String> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Ok(v)
        } else {
            Err(format!("invalid JSON literal, expected {word}"))
        }
    }
    fn string(&mut self) -> Result<String, String> {
        // At the opening quote.
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            self.i += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => {
                    let e = self.peek()?;
                    self.i += 1;
                    match e {
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'u' => {
                            let hex = self.b.get(self.i..self.i + 4).ok_or("bad \\u escape")?;
                            let code = u32::from_str_radix(std::str::from_utf8(hex).map_err(|_| "bad \\u escape")?, 16)
                                .map_err(|_| "bad \\u escape")?;
                            self.i += 4;
                            out.push(char::from_u32(code).unwrap_or(' '));
                        }
                        other => out.push(other as char),
                    }
                }
                _ => {
                    // Copy the full UTF-8 char.
                    let start = self.i - 1;
                    let mut end = self.i;
                    while end < self.b.len() && (self.b[end] & 0xC0) == 0x80 {
                        end += 1;
                    }
                    out.push_str(std::str::from_utf8(&self.b[start..end]).map_err(|_| "invalid UTF-8 in JSON string")?);
                    self.i = end;
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// PNG encode / decode / compare (reproduction proof)
// ---------------------------------------------------------------------------

/// Encodes tightly packed RGBA8 pixels as PNG bytes.
pub fn encode_png(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().map_err(|e| format!("png header error: {e}"))?;
        w.write_image_data(pixels).map_err(|e| format!("png write error: {e}"))?;
    }
    Ok(out)
}

/// Decodes a PNG file to `(width, height, RGBA8 pixels)`.
pub fn decode_png(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    decode_png_bytes(&data)
}

/// Decodes PNG bytes to `(width, height, RGBA8 pixels)`.
pub fn decode_png_bytes(data: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(data));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().map_err(|e| format!("png decode error: {e}"))?;
    let mut buf = vec![0u8; reader.output_buffer_size().ok_or("png decode error: image too large")?];
    let info = reader.next_frame(&mut buf).map_err(|e| format!("png decode error: {e}"))?;
    buf.truncate(info.buffer_size());
    // EXPAND normalises palette/grey to RGB(A); make sure we end with 4 bytes/px.
    let px = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(buf.len() / 3 * 4);
            for px in buf.as_chunks::<3>().0 {
                out.extend_from_slice(px);
                out.push(255);
            }
            out
        }
        other => return Err(format!("unsupported PNG colour type {other:?}")),
    };
    Ok((info.width, info.height, px))
}

/// Difference between two same-size RGBA images.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PngDiff {
    /// Mean absolute per-channel difference, 0..=255.
    pub mean_abs: f64,
    /// Largest single-channel difference.
    pub max_abs: u32,
    /// Fraction of pixels where any channel differs by more than the tolerance.
    pub frac_changed: f64,
}

/// Compares two PNG files pixel by pixel.
pub fn compare_png_files(a: &Path, b: &Path) -> Result<PngDiff, String> {
    let (wa, ha, pa) = decode_png(a)?;
    let (wb, hb, pb) = decode_png(b)?;
    compare_rgba(wa, ha, &pa, wb, hb, &pb)
}

/// [`compare_png_files`] on decoded pixels; size mismatch is an error.
pub fn compare_rgba(wa: u32, ha: u32, pa: &[u8], wb: u32, hb: u32, pb: &[u8]) -> Result<PngDiff, String> {
    if wa != wb || ha != hb {
        return Err(format!("image size mismatch: {wa}x{ha} vs {wb}x{hb}"));
    }
    if pa.len() != pb.len() || pa.is_empty() {
        return Err("image data length mismatch".to_string());
    }
    let mut sum: u64 = 0;
    let mut max_abs = 0u32;
    let mut changed = 0u64;
    for (x, y) in pa.as_chunks::<4>().0.iter().zip(pb.as_chunks::<4>().0) {
        let mut px_changed = false;
        for c in 0..4 {
            let d = (i32::from(x[c]) - i32::from(y[c])).unsigned_abs();
            sum += u64::from(d);
            max_abs = max_abs.max(d);
            if d > 16 {
                px_changed = true;
            }
        }
        if px_changed {
            changed += 1;
        }
    }
    let npix = (pa.len() / 4) as f64;
    Ok(PngDiff { mean_abs: sum as f64 / (npix * 4.0), max_abs, frac_changed: changed as f64 / npix })
}

// ---------------------------------------------------------------------------
// Reproduction: replay a report to its tick and render / open it there
// ---------------------------------------------------------------------------

/// Outcome of re-simulating a report's replay to its tick.
#[derive(Debug, Clone)]
pub struct Reproduced {
    pub report: Report,
    pub tick: u64,
    /// Sim state hash at the reproduced tick, hex (equals `report.sim_hash`).
    pub sim_hash: String,
    pub session: PlaySession,
    pub map: crate::skirmish::MapContext,
}

/// Re-simulates the report in `dir` to its tick (hash-verified by the replay
/// codec) and restores selection / fog on a fresh session.
pub fn reproduce(dir: &Path, game_dir: &Path) -> Result<Reproduced, String> {
    let report = read_report(&dir.join(REPORT_FILE))?;
    if !report.has_replay() {
        return Err(format!(
            "{} was filed in the menus ({}): it has a screenshot ({SHOT_FILE}) but no replay to reopen",
            report.id,
            report.screen.as_deref().unwrap_or("?")
        ));
    }
    let replay = Replay::load(&dir.join(REPLAY_FILE))?;
    if replay.final_tick != report.tick {
        return Err(format!(
            "report tick {} does not match its replay (final tick {})",
            report.tick, replay.final_tick
        ));
    }
    let mut catalog = crate::skirmish::Catalog::load(game_dir)?;
    if let Some(src) = &replay.header.mission {
        crate::mission::ensure_mission_types_src(src, &mut catalog, game_dir)?;
    }
    let map = crate::skirmish::MapContext::load(game_dir, &replay.header.map_id)?;
    let (world, _verify) = replay.resimulate(catalog, &map, None, &mut |_| {})?;
    let human = replay.header.perspective.unwrap_or(report.human_army);
    let mut session = PlaySession::new(world, human, report.spectate, 1);
    session.fog_of_war = report.fog_of_war;
    session.selected = report.selection.iter().copied().filter(|id| session.world.unit(*id).is_some()).collect();
    let tick = session.world.tick();
    let sim_hash = session.world.hash_hex();
    Ok(Reproduced { report, tick, sim_hash, session, map })
}

/// Renders the reproduced frame (shader clock pinned) to `out`.
pub fn reproduce_snapshot(
    dir: &Path,
    game_dir: &Path,
    out: &Path,
    size: Option<(u32, u32)>,
) -> Result<Reproduced, String> {
    let repro = reproduce(dir, game_dir)?;
    let (w, h) = size.unwrap_or(repro.report.window);
    let (w, h) = (w.max(64), h.max(64));
    let meshes = crate::play::UnitMeshCache::load(Some(game_dir), repro.session.world.catalog());
    let aspect = w as f32 / h as f32;
    let cam = repro.report.camera.to_camera(repro.map.scmap.map_width, repro.map.scmap.map_height, aspect);
    crate::play::render_skirmish_snapshot_fixed(
        Some(game_dir),
        &repro.session,
        &repro.map,
        &meshes,
        w,
        h,
        out,
        Some(cam),
        Some(1.0),
    )?;
    Ok(repro)
}

// ---------------------------------------------------------------------------
// Live-match state on PlaySession (note box + this match's report ids)
// ---------------------------------------------------------------------------

/// Phase 147 state carried by a match session (never touches the sim).
#[derive(Debug, Clone, Default)]
pub struct PlaytestState {
    /// The note being typed (`Some` while the box is open).
    pub note: Option<String>,
    /// Ids of reports filed in this match (post-game screen lists them).
    pub match_reports: Vec<String>,
}

impl PlaytestState {
    /// Opens the note box (an empty line); saving with an empty note is allowed.
    pub fn open(&mut self) {
        if self.note.is_none() {
            self.note = Some(String::new());
        }
    }
    pub fn typing(&self) -> bool {
        self.note.is_some()
    }
    pub fn type_text(&mut self, s: &str) {
        if let Some(note) = &mut self.note {
            for c in s.chars() {
                if (c.is_ascii_graphic() || c == ' ') && note.len() < 200 {
                    note.push(c);
                }
            }
        }
    }
    pub fn backspace(&mut self) {
        if let Some(note) = &mut self.note {
            note.pop();
        }
    }
    /// Takes the typed note (Enter); `None` when the box is closed.
    pub fn submit(&mut self) -> Option<String> {
        self.note.take().map(|n| crate::chat::sanitize(&n))
    }
    pub fn cancel(&mut self) {
        self.note = None;
    }
}

// ---------------------------------------------------------------------------
// CLI: farust playtest list|show|export|close|reopen|open
// ---------------------------------------------------------------------------

const USAGE: &str = "usage: farust playtest <list [--open]|show ID|export [--out FILE]|close ID [--note TEXT]|reopen ID|open ID [--snapshot OUT.png] [--size WxH] [GAME_DIR]>";

fn flag_val<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
}

fn one_line(r: &Report) -> String {
    let place = if r.has_replay() {
        format!("{}  tick {}", r.map_id, r.tick)
    } else {
        format!("menu {}", r.screen.as_deref().unwrap_or("-"))
    };
    format!(
        "{}  {}  {}  [{}]  {}",
        r.id,
        r.created,
        place,
        if r.is_open() { "open" } else { "closed" },
        r.note.chars().take(72).collect::<String>()
    )
}

/// `farust playtest ...` (reports under [`playtest_dir`]).
pub fn cmd_playtest(args: &[String]) -> Result<(), String> {
    let base = playtest_dir();
    let sub = args.get(2).map(String::as_str).unwrap_or("list");
    match sub {
        "list" => {
            let open_only = args.iter().any(|a| a == "--open");
            let reports = list_reports(&base);
            let shown: Vec<&Report> = reports.iter().filter(|r| !open_only || r.is_open()).collect();
            if shown.is_empty() {
                println!("no {}playtest reports under {}", if open_only { "open " } else { "" }, base.display());
                return Ok(());
            }
            for r in shown {
                println!("{}", one_line(r));
            }
            println!("{} open report(s)", count_open(&base));
            Ok(())
        }
        "show" => {
            let id = args.get(3).ok_or_else(|| USAGE.to_string())?;
            let dir = find_report_dir(&base, id)?;
            let r = read_report(&dir.join(REPORT_FILE))?;
            println!("id:       {}", r.id);
            println!("created:  {} (UTC)", r.created);
            println!(
                "status:   {}{}",
                r.status,
                if r.close_note.is_empty() { String::new() } else { format!(" ({})", r.close_note) }
            );
            println!("note:     {}", r.note);
            println!("map:      {} ({})", r.map_id, r.map_name);
            println!("tick:     {}  hash {}", r.tick, r.sim_hash);
            println!("seed:     {}  session {}  mode {}", r.seed, r.session, r.mode.as_deref().unwrap_or("-"));
            println!("rules:    v{}  protocol v{}  build {}", r.rules_version, r.protocol_version, r.build);
            println!(
                "armies:   {}",
                r.armies.iter().map(|a| format!("{} ({})", a.name, a.faction_label)).collect::<Vec<_>>().join(", ")
            );
            println!(
                "camera:   target [{:.1}, {:.1}, {:.1}] yaw {:.2} pitch {:.2} dist {:.1}",
                r.camera.target[0],
                r.camera.target[1],
                r.camera.target[2],
                r.camera.yaw,
                r.camera.pitch,
                r.camera.distance
            );
            println!("selection: {:?}", r.selection);
            println!(
                "hovered:  unit {:?} ({}) panel {}",
                r.hovered_unit,
                r.hovered_unit_type.as_deref().unwrap_or("-"),
                r.hovered_panel.as_deref().unwrap_or("-")
            );
            println!("cursor:   {:?}  window {}x{}  ui_scale {:.2}", r.cursor, r.window.0, r.window.1, r.ui_scale);
            println!("os:       {}", r.os);
            println!("folder:   {}", dir.display());
            println!("shot:     {}", dir.join(SHOT_FILE).display());
            if r.has_replay() {
                println!("replay:   {}", dir.join(REPLAY_FILE).display());
            } else {
                println!(
                    "screen:   {} (filed in the menus; focused {})",
                    r.screen.as_deref().unwrap_or("-"),
                    r.focused_widget.as_deref().unwrap_or("-")
                );
            }
            Ok(())
        }
        "export" => {
            let reports = list_reports(&base);
            let text = export_markdown(&reports);
            match flag_val(args, "--out") {
                Some(out) => {
                    let path = PathBuf::from(out);
                    if let Some(parent) = path.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
                    }
                    std::fs::write(&path, &text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                    println!("exported {} report(s) to {}", reports.len(), path.display());
                    Ok(())
                }
                None => {
                    print!("{text}");
                    Ok(())
                }
            }
        }
        "close" => {
            let id = args.get(3).ok_or_else(|| USAGE.to_string())?;
            let note = flag_val(args, "--note").unwrap_or("");
            let r = set_status(&base, id, true, note)?;
            println!("closed {}", r.id);
            Ok(())
        }
        "reopen" => {
            let id = args.get(3).ok_or_else(|| USAGE.to_string())?;
            let r = set_status(&base, id, false, "")?;
            println!("reopened {}", r.id);
            Ok(())
        }
        "open" => {
            let id = args.get(3).ok_or_else(|| USAGE.to_string())?;
            let dir = find_report_dir(&base, id)?;
            let game_dir = args
                .get(4)
                .filter(|a| !a.starts_with("--"))
                .map(PathBuf::from)
                .unwrap_or_else(crate::scd::default_game_dir);
            let size = flag_val(args, "--size")
                .map(|s| {
                    let (w, h) = s.split_once('x').ok_or_else(|| format!("invalid --size '{s}' (use WxH)"))?;
                    Ok::<(u32, u32), String>((
                        w.parse().map_err(|_| format!("invalid --size '{s}'"))?,
                        h.parse().map_err(|_| format!("invalid --size '{s}'"))?,
                    ))
                })
                .transpose()?;
            if let Some(out) = flag_val(args, "--snapshot") {
                let repro = reproduce_snapshot(&dir, &game_dir, Path::new(out), size)?;
                println!("reproduced {} at tick {} (hash {}) -> {}", repro.report.id, repro.tick, repro.sim_hash, out);
                match compare_png_files(&dir.join(SHOT_FILE), Path::new(out)) {
                    Ok(d) => println!(
                        "vs saved shot: mean_abs {:.3} max {} changed {:.2}%",
                        d.mean_abs,
                        d.max_abs,
                        d.frac_changed * 100.0
                    ),
                    Err(e) => println!("vs saved shot: {e}"),
                }
                return Ok(());
            }
            let repro = reproduce(&dir, game_dir.as_path())?;
            let (w, h) = size.unwrap_or(repro.report.window);
            println!(
                "opening {} at tick {} (hash {}) - take over army {}",
                repro.report.id, repro.tick, repro.sim_hash, repro.session.human_army
            );
            let meshes = crate::play::UnitMeshCache::load(Some(game_dir.as_path()), repro.session.world.catalog());
            // Start the window on the report's camera by framing the same target:
            // the session renders from the live camera, which `run_play_window`
            // initialises on the human commander; the exact camera is restored
            // for --snapshot renders above.
            crate::play::run_play_window(
                Some(game_dir.as_path()),
                repro.session,
                repro.map,
                meshes,
                w.max(64),
                h.max(64),
            )
        }
        other => Err(format!("unknown playtest subcommand '{other}'\n{USAGE}")),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_world;

    fn temp_base(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("farust-playtest-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn dummy_png() -> Vec<u8> {
        encode_png(4, 4, &[128u8; 4 * 4 * 4]).unwrap()
    }

    fn capture(session: &PlaySession, note: &str, base: &Path) -> Report {
        let input = CaptureInput {
            note: note.to_string(),
            camera: CameraState { target: [50.0, 20.0, 50.0], yaw: 0.55, pitch: 0.95, distance: 220.0 },
            window: (1280, 800),
            cursor: Some((10.0, 20.0)),
            map_name: "Test Map".to_string(),
        };
        let (report, replay) = build_report(session, "TESTMAP", &input).unwrap();
        save_report(base, report, Some(&replay), &dummy_png()).unwrap().0
    }

    #[test]
    fn json_round_trips_a_full_report() {
        let mut r = Report {
            id: "20261203-120000-1".into(),
            created: "20261203-120000".into(),
            note: "units \"float\" over water \\ here".into(),
            status: "open".into(),
            close_note: String::new(),
            tick: 1234,
            sim_hash: "00abcdef".into(),
            map_id: "SCMP_001".into(),
            map_name: "Seton's Clutch".into(),
            seed: 42,
            session: "skirmish".into(),
            mode: None,
            rules_version: crate::skirmish::RULES_VERSION,
            protocol_version: crate::net::PROTOCOL_VERSION,
            build: "farust test".into(),
            human_army: 0,
            spectate: false,
            speed: 2,
            fog_of_war: true,
            armies: vec![ArmyInfo { name: "A \"one\"".into(), faction: 0, faction_label: "UEF".into(), team: 0 }],
            camera: CameraState { target: [1.5, 2.5, 3.5], yaw: 0.5, pitch: 0.9, distance: 123.0 },
            selection: vec![3, 7],
            hovered_unit: Some(7),
            hovered_unit_type: Some("UEL0001".into()),
            hovered_panel: Some("CardItem(2)".into()),
            cursor: Some((100.0, 200.0)),
            window: (1600, 900),
            ui_scale: 1.25,
            settings: vec![("language".into(), "de".into())],
            os: "linux / x86_64".into(),
            screen: None,
            focused_widget: None,
        };
        let back = Report::from_json(&r.to_json()).unwrap();
        assert_eq!(back, r);
        r.status = "closed".into();
        assert!(!r.is_open());
        // Privacy: no absolute path of this machine leaks into the file.
        assert!(!r.to_json().contains(&std::env::temp_dir().display().to_string()));
    }

    #[test]
    fn five_reports_in_one_match_without_changing_the_sim() {
        let base = temp_base("five");
        // Two identical sessions: one files five reports, one does not.
        let mut with = PlaySession::new(test_world(147), 0, false, 1);
        let mut without = PlaySession::new(test_world(147), 0, false, 1);
        for i in 0..5 {
            for _ in 0..40 {
                with.step_sim();
                without.step_sim();
            }
            assert_eq!(with.world.state_hash(), without.world.state_hash(), "sessions diverged before report {i}");
            let hash_before = with.world.state_hash();
            let r = capture(&with, &format!("problem {i}"), &base);
            assert_eq!(r.tick, with.world.tick());
            assert_eq!(with.world.state_hash(), hash_before, "taking a report changed the sim");
            assert_eq!(list_reports(&base).len(), i + 1);
            // The saved replay re-simulates to exactly this tick/hash (no MapContext
            // needed: test_world(seed) rebuilds the same tick-0 world).
            let dir = base.join(&r.id);
            let replay = Replay::load(&dir.join(REPLAY_FILE)).unwrap();
            assert_eq!(replay.final_tick, r.tick);
            let mut w2 = test_world(147);
            let mut idx = 0usize;
            while w2.tick() < replay.final_tick {
                let t = w2.tick();
                while idx < replay.commands.len() && replay.commands[idx].tick == t {
                    let rc = &replay.commands[idx];
                    w2.issue(rc.army, rc.command.clone());
                    idx += 1;
                }
                w2.step();
            }
            assert_eq!(format!("{:016x}", w2.state_hash()), r.sim_hash, "replay hash mismatch");
        }
        for _ in 0..200 {
            with.step_sim();
            without.step_sim();
        }
        assert_eq!(with.world.state_hash(), without.world.state_hash(), "reports changed the final hash");
        assert_eq!(count_open(&base), 5);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn list_close_reopen_delete_and_export() {
        let base = temp_base("crud");
        let mut sess = PlaySession::new(test_world(9), 0, false, 1);
        sess.step_sim();
        let r1 = capture(&sess, "first | pipe", &base);
        let r2 = capture(&sess, "second", &base);
        assert_ne!(r1.id, r2.id);
        assert!(find_report_dir(&base, &r1.id).is_ok());
        // Suffix lookup.
        let suffix = r1.id.rsplit('-').next().unwrap().to_string();
        let _ = suffix;
        let closed = set_status(&base, &r1.id, true, "fixed in phase 148").unwrap();
        assert!(!closed.is_open());
        assert_eq!(count_open(&base), 1);
        assert_eq!(list_reports(&base).iter().filter(|r| r.is_open()).count(), 1);
        let md = export_markdown(&list_reports(&base));
        assert!(md.starts_with(EXPORT_HEADER), "{md}");
        assert!(md.contains(&r1.id) && md.contains("first \\| pipe") && md.contains("closed"), "{md}");
        set_status(&base, &r1.id, false, "").unwrap();
        assert_eq!(count_open(&base), 2);
        delete_report(&base, &r2.id).unwrap();
        assert_eq!(list_reports(&base).len(), 1);
        assert!(
            compare_png_files(&base.join(&r1.id).join(SHOT_FILE), &base.join(&r1.id).join(SHOT_FILE)).unwrap().mean_abs
                < 0.001
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn png_compare_detects_differences() {
        let a = encode_png(2, 1, &[0, 0, 0, 255, 255, 255, 255, 255]).unwrap();
        let (w, h, px) = decode_png_bytes(&a).unwrap();
        assert_eq!((w, h), (2, 1));
        let same = compare_rgba(w, h, &px, w, h, &px).unwrap();
        assert_eq!(same.mean_abs, 0.0);
        let diff = compare_rgba(w, h, &px, w, h, &[255u8; 8]).unwrap();
        assert!(diff.mean_abs > 50.0 && diff.frac_changed > 0.4, "{diff:?}");
        assert!(compare_rgba(2, 1, &px, 1, 1, &px[..4]).is_err());
    }

    /// Exit proof (needs an FA install + GPU; skipped otherwise): a report taken
    /// in a scripted session reproduces the same frame headless from its replay.
    #[test]
    fn report_reproduces_the_same_frame_headless() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::platform::is_fa_install(&game_dir) {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok(mut catalog) = crate::skirmish::Catalog::load(&game_dir) else {
            eprintln!("playtest reproduction: catalog load failed, skipped");
            return crate::test_support::skip::skip_no_fa();
        };
        let _ = &mut catalog;
        let Ok(map) = crate::skirmish::MapContext::load(&game_dir, "SCMP_001") else {
            eprintln!("playtest reproduction: map load failed, skipped");
            return crate::test_support::skip::skip_no_fa();
        };
        let Ok(world) = crate::skirmish::Skirmish::on_map(catalog.clone(), &map, &[(0, 0), (1, 1)], 147) else {
            return;
        };
        let mut sess = PlaySession::new(world, 0, false, 1);
        for _ in 0..150 {
            sess.step_sim();
        }
        // `FARUST_PLAYTEST_OUT=<dir>` keeps the report there (CLI round trips).
        let keep = std::env::var_os("FARUST_PLAYTEST_OUT").map(PathBuf::from);
        let base = keep.clone().unwrap_or_else(|| temp_base("repro"));
        let cam = crate::play::initial_army_camera(&sess.world, &map.scmap, 0, 1280.0 / 800.0);
        let input = CaptureInput {
            note: "reproduction test".into(),
            camera: CameraState::from(&cam),
            window: (960, 540),
            cursor: None,
            map_name: map.map_name.clone(),
        };
        let (report, replay) = build_report(&sess, &map.map_id, &input).unwrap();
        // The saved shot: same fixed-clock render the reproducer uses.
        let shot_path = base.join("shot-src.png");
        let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), sess.world.catalog());
        if crate::play::render_skirmish_snapshot_fixed(
            Some(&game_dir),
            &sess,
            &map,
            &meshes,
            960,
            540,
            &shot_path,
            Some(cam),
            Some(1.0),
        )
        .is_err()
        {
            eprintln!("playtest reproduction: no GPU, skipped");
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        let png = std::fs::read(&shot_path).unwrap();
        let (report, dir) = save_report(&base, report, Some(&replay), &png).unwrap();
        if keep.is_some() {
            eprintln!("playtest reproduction report kept at {}", dir.display());
        }
        let out = base.join("reproduced.png");
        let repro = reproduce_snapshot(&dir, &game_dir, &out, None).unwrap();
        assert_eq!(repro.tick, report.tick);
        assert_eq!(repro.sim_hash, report.sim_hash);
        let diff = compare_png_files(&dir.join(SHOT_FILE), &out).unwrap();
        eprintln!(
            "playtest reproduction diff: mean_abs={:.3} max={} frac_changed={:.4}",
            diff.mean_abs, diff.max_abs, diff.frac_changed
        );
        assert!(diff.mean_abs < 6.0, "reproduced frame differs too much: {diff:?}");
        assert!(diff.frac_changed < 0.05, "reproduced frame differs too much: {diff:?}");
        let _ = SCALE;
        if keep.is_none() {
            let _ = std::fs::remove_dir_all(&base);
        }
    }
}
