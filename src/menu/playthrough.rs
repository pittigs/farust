//! Phase 156: `farust playthrough` — the whole game played start to end by a scripted player
//! through the real menu state machine (the same clicks, launches and match sessions the
//! window uses), not through the headless suites.
//!
//! Every flow is a *case*: the first-run wizard to a skirmish, the tutorial, every campaign
//! operation on every difficulty (one campaign chain per difficulty, operations unlocked one
//! by one as a player would), a custom mission from the user missions folder, every challenge
//! (played by its scripted solution), a skirmish on each of the ten ladder maps with the
//! lobby's setup options varied, every game mode and a generated random map. Each case:
//!
//! * builds its match exactly as the menu does (`build_*_from_menu`) and plays it in a
//!   [`PlaySession`] with `step_sim` (recording, score sampling, achievements as in a match);
//! * saves mid-match, round-trips the save through its bytes, loads it the way the in-game
//!   LOAD does, checks the load hash, the resumed AI roster, and that the loaded game plays on
//!   identically to the unloaded one for a while, then finishes the *loaded* game;
//! * watches for stuck stretches (nothing changes on the map or in the mission) and
//!   soft-locks (a mission that never ends);
//! * shows the end screens: campaign debrief and progress, challenge result, the AI coach
//!   Analysis screen (Phase 105) of the match replay — drawn on a CPU canvas.
//!
//! The run uses a throw-away profile: the command re-executes itself with the config, data,
//! campaign, challenge and achievement paths in a temporary folder, so the user's settings,
//! saves and medals are never touched.

use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;
use crate::challenge::Solver;
use crate::mission::{MissionDifficulty, ObjectiveState};
use crate::savegame::SaveGame;
use crate::skirmish::{ArmyId, Command, GameResult, Skirmish};
use crate::skirmish_ai::{Difficulty, Personality, ScriptedAi};

const SIZE: (f32, f32) = (1280.0, 800.0);
/// The ten ladder maps of the Phase 155 report.
const LADDER_MAPS: &str = crate::ai_report::DEFAULT_MAPS;
/// Skirmishes end by the default skirmish limit (60 minutes).
const SKIRMISH_TICKS: u64 = crate::skirmish::DEFAULT_MAX_TICKS;
/// Ticks the loaded game is compared against the unloaded one.
const FORK_TICKS: u64 = 1_200;
/// No change on the map / in the mission for this long counts as a stuck stretch.
const STUCK_TICKS: u64 = 5 * 60 * TICK_HZ;
/// A mission that hits its limit with no mission progress for this long is soft-locked.
const SOFTLOCK_TICKS: u64 = 10 * 60 * TICK_HZ;
const ENV_CHILD: &str = "FARUST_PLAYTHROUGH_PROFILE";

use crate::sim::TICK_HZ;

// ---------------------------------------------------------------------------
// Results
// ---------------------------------------------------------------------------

/// What one case ended as (worst first).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Crash,
    SoftLock,
    SaveLoad,
    Fail,
    ObjectiveFailed,
    Blocked,
    Stuck,
    Timeout,
    Pass,
}

impl Verdict {
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Crash => "CRASH",
            Verdict::SoftLock => "SOFT-LOCK",
            Verdict::SaveLoad => "SAVE/LOAD",
            Verdict::Fail => "FAIL",
            Verdict::ObjectiveFailed => "OBJECTIVE FAILED",
            Verdict::Blocked => "BLOCKED",
            Verdict::Stuck => "STUCK",
            Verdict::Timeout => "TIMEOUT",
            Verdict::Pass => "PASS",
        }
    }

    /// Whether the verdict fails the run (`STUCK` / `TIMEOUT` are warnings).
    pub fn failing(self) -> bool {
        self < Verdict::Stuck
    }
}

#[derive(Debug, Clone)]
pub struct Row {
    pub group: &'static str,
    pub id: String,
    pub verdict: Verdict,
    pub ticks: u64,
    /// One line: the outcome and what was checked.
    pub detail: String,
    /// Problems found on the way (each one lowers the verdict).
    pub problems: Vec<String>,
}

impl Row {
    fn new(group: &'static str, id: impl Into<String>) -> Self {
        Self { group, id: id.into(), verdict: Verdict::Pass, ticks: 0, detail: String::new(), problems: Vec::new() }
    }

    fn problem(&mut self, v: Verdict, what: impl Into<String>) {
        self.verdict = self.verdict.min(v);
        self.problems.push(what.into());
    }
}

fn clock(t: u64) -> String {
    format!("{}:{:02}", t / TICK_HZ / 60, t / TICK_HZ % 60)
}

// ---------------------------------------------------------------------------
// The scripted player
// ---------------------------------------------------------------------------

/// Who plays the human army: an AI profile, or a challenge's scripted solution.
enum Player {
    Ai(ScriptedAi),
    Solver(Box<dyn Solver>),
}

impl Player {
    fn ai(army: ArmyId, d: Difficulty) -> Self {
        Player::Ai(ScriptedAi::with_difficulty(army, d))
    }

    fn decide(&mut self, w: &Skirmish, me: ArmyId) -> Vec<Command> {
        match self {
            Player::Ai(ai) => ai.decide(w),
            Player::Solver(s) => s.think(w, me),
        }
    }

    fn try_clone(&self) -> Option<Player> {
        match self {
            Player::Ai(ai) => Some(Player::Ai(ai.clone())),
            Player::Solver(_) => None,
        }
    }
}

/// One tick of a match as the game plays it: the AI armies think, the player's orders go in
/// (like the human's clicks), then the session steps (recording, score sampling, achievements).
fn play_tick(s: &mut PlaySession, player: &mut Player) {
    let mut ais = std::mem::take(&mut s.ais);
    for ai in &mut ais {
        ai.think(&mut s.world);
    }
    let me = s.human_army;
    for cmd in player.decide(&s.world, me) {
        s.world.issue(me, cmd);
    }
    s.step_sim();
    // Like the window loop: the render side drains the event queues every frame.
    let _ = s.world.drain_events();
    let _ = s.world.drain_audio_events();
    s.ais = ais;
}

/// The same tick on a bare world (the unloaded reference of the save / load check).
fn play_tick_bare(w: &mut Skirmish, ais: &mut [ScriptedAi], player: &mut Player, me: ArmyId) {
    for ai in ais.iter_mut() {
        ai.think(w);
    }
    for cmd in player.decide(w, me) {
        w.issue(me, cmd);
    }
    w.step();
    let _ = w.drain_events();
    let _ = w.drain_audio_events();
}

fn roster(ais: &[ScriptedAi]) -> Vec<(ArmyId, Difficulty, Personality)> {
    let mut r: Vec<_> = ais.iter().map(|a| (a.army, a.difficulty, a.personality())).collect();
    r.sort_by_key(|x| x.0);
    r
}

fn roster_text(r: &[(ArmyId, Difficulty, Personality)]) -> String {
    if r.is_empty() {
        return "none".into();
    }
    r.iter().map(|(a, d, p)| format!("A{a}:{}/{}", d.name(), p.name())).collect::<Vec<_>>().join(" ")
}

// ---------------------------------------------------------------------------
// Driving a match
// ---------------------------------------------------------------------------

struct Limits {
    max_ticks: u64,
    /// Save, load and compare at this tick (`None`: no save / load check).
    save_at: Option<u64>,
    /// A mission: soft-lock and objective checks apply.
    mission: bool,
}

/// Progress signature: anything that changes when the game moves on.
fn signature(w: &Skirmish) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for a in w.armies() {
        let (mobile, structs, _) = w.army_summary(a.id);
        mix(u64::from(mobile));
        mix(u64::from(structs));
        mix(u64::from(a.defeated));
    }
    mix(mission_signature(w));
    h
}

/// Mission progress only: objective states, phase, messages, reinforcements.
fn mission_signature(w: &Skirmish) -> u64 {
    let Some(rt) = w.mission() else { return 0 };
    let mut h: u64 = 0x8422_2325_cbf2_9ce4;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for s in rt.objectives.values() {
        mix(*s as u64);
    }
    mix(rt.phase.map_or(u64::MAX, |p| p as u64));
    mix(rt.log.len() as u64);
    mix(rt.phase_log.len() as u64);
    h
}

struct Drive {
    /// Longest stretch `(from, to)` without any change on the map.
    longest_idle: (u64, u64),
    /// Last tick the mission state changed.
    last_mission_change: u64,
    /// Wall time of the match.
    secs: f64,
}

/// Plays `s` to its end (or `lim.max_ticks`) with `player`, checking save / load on the way.
fn drive(s: &mut PlaySession, map: &MapContext, player: &mut Player, lim: &Limits, row: &mut Row) -> Drive {
    let t0 = Instant::now();
    let mut sig = signature(&s.world);
    let mut msig = mission_signature(&s.world);
    let (mut since, mut last_mission_change) = (s.world.tick(), s.world.tick());
    let mut longest = (0, 0);
    loop {
        let tick = s.world.tick();
        if s.world.result().is_some() || s.end_of_game_due() || tick >= lim.max_ticks {
            break;
        }
        if lim.save_at == Some(tick) {
            save_load_check(s, map, player, row);
            continue;
        }
        play_tick(s, player);
        if s.world.tick().is_multiple_of(50) {
            let now = s.world.tick();
            let n = signature(&s.world);
            if n != sig {
                sig = n;
                since = now;
            } else if now - since > longest.1 - longest.0 {
                longest = (since, now);
            }
            let m = mission_signature(&s.world);
            if m != msig {
                msig = m;
                last_mission_change = now;
            }
        }
    }
    let end = s.world.tick();
    if end - since > longest.1 - longest.0 && s.world.result().is_none() {
        longest = (since, end);
    }
    Drive { longest_idle: longest, last_mission_change, secs: t0.elapsed().as_secs_f64() }
}

/// Saves the running match, loads the save back like the in-game LOAD does and checks the
/// load hash, the resumed AI roster and that the loaded game plays on like the unloaded one.
/// The match continues from the loaded save (as a player who loaded would).
fn save_load_check(s: &mut PlaySession, map: &MapContext, player: &mut Player, row: &mut Row) {
    let tick = s.world.tick();
    let Some(mut loaded_player) = player.try_clone() else { return };
    let res = (|| -> Result<(PlaySession, Vec<String>), String> {
        let save = s.build_save(&map.map_id, &map.map_name)?;
        let bytes = save.to_bytes();
        let back = SaveGame::from_bytes(&bytes)?;
        let origin = crate::savegame::origin_world(s.world.catalog().clone(), map, &back.replay)?;
        let mut ns = back.into_session(origin)?;
        let r = ns.finish_load_blocking().ok_or("the load did not start")?;
        let mut issues = Vec::new();
        if !r.verified() {
            issues.push(format!(
                "save at {} loads to hash {:016x}, expected {:016x}",
                clock(tick),
                r.hash,
                r.expected_hash
            ));
        }
        let (want, got) = (roster(&s.ais), roster(&ns.ais));
        if want != got {
            issues.push(format!(
                "save at {}: AI armies after loading are [{}], the game had [{}]",
                clock(tick),
                roster_text(&got),
                roster_text(&want)
            ));
        }
        Ok((ns, issues))
    })();
    let (mut ns, issues) = match res {
        Ok(x) => x,
        Err(e) => {
            row.problem(Verdict::SaveLoad, format!("save / load at {}: {e}", clock(tick)));
            // Keep playing the original game.
            play_tick(s, player);
            return;
        }
    };
    for i in &issues {
        row.problem(Verdict::SaveLoad, i.clone());
    }
    // The unloaded reference plays on beside the loaded game.
    let me = s.human_army;
    let mut ref_world = s.world.clone();
    let mut ref_ais = s.ais.clone();
    let mut ref_player = player.try_clone().expect("cloneable player");
    let mut diverged = None;
    for _ in 0..FORK_TICKS {
        if ref_world.result().is_some() || ns.world.result().is_some() {
            break;
        }
        play_tick_bare(&mut ref_world, &mut ref_ais, &mut ref_player, me);
        play_tick(&mut ns, &mut loaded_player);
        if ref_world.state_hash() != ns.world.state_hash() {
            diverged = Some(ns.world.tick());
            break;
        }
    }
    if let Some(t) = diverged {
        row.problem(
            Verdict::SaveLoad,
            format!("the game loaded at {} plays differently from the unloaded one from {}", clock(tick), clock(t)),
        );
    }
    *s = ns;
    *player = loaded_player;
}

/// Mission outcome checks shared by every mission case.
fn judge(s: &PlaySession, d: &Drive, lim: &Limits, row: &mut Row) {
    let w = &s.world;
    row.ticks = w.tick();
    let won = w.result() == Some(GameResult::Victory(s.human_army));
    let idle = d.longest_idle.1 - d.longest_idle.0;
    if lim.mission {
        let rt = w.mission();
        let failed: Vec<String> = rt
            .map(|rt| {
                rt.mission
                    .objectives
                    .iter()
                    .filter(|o| o.primary && rt.objectives.get(&o.id) == Some(&ObjectiveState::Failed))
                    .map(|o| o.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let phase = rt.and_then(|rt| rt.current_phase()).map(|p| p.title.clone());
        let (done, total) = rt.map_or((0, 0), |rt| {
            let p: Vec<_> = rt.mission.objectives.iter().filter(|o| o.primary).collect();
            (p.iter().filter(|o| rt.objectives.get(&o.id) == Some(&ObjectiveState::Complete)).count(), p.len())
        });
        row.detail = format!(
            "{} at {}, primaries {done}/{total}{}",
            match w.result() {
                _ if won => "won".to_string(),
                Some(r) => format!("ended {r:?}"),
                None => "no result".to_string(),
            },
            clock(w.tick()),
            phase.map(|p| format!(", phase \"{p}\"")).unwrap_or_default()
        );
        if !failed.is_empty() {
            row.problem(Verdict::ObjectiveFailed, format!("primary objective(s) failed: {}", failed.join(", ")));
        } else if w.result().is_some() && !won {
            row.problem(Verdict::ObjectiveFailed, "the mission was lost".to_string());
        }
        if w.result().is_none() {
            let quiet = w.tick() - d.last_mission_change;
            if quiet >= SOFTLOCK_TICKS {
                row.problem(
                    Verdict::SoftLock,
                    format!("no mission progress for the last {} before the {} limit", clock(quiet), clock(w.tick())),
                );
            } else {
                row.problem(Verdict::Timeout, format!("still running at the {} limit", clock(w.tick())));
            }
        }
    } else if w.result().is_none() && !s.end_of_game_due() {
        row.problem(Verdict::Timeout, format!("no winner at the {} limit", clock(w.tick())));
    }
    if idle >= STUCK_TICKS {
        row.problem(
            Verdict::Stuck,
            format!("nothing changed on the map from {} to {}", clock(d.longest_idle.0), clock(d.longest_idle.1)),
        );
    }
    row.detail.push_str(&format!(" [{:.0}s]", d.secs));
}

// ---------------------------------------------------------------------------
// Menu helpers
// ---------------------------------------------------------------------------

fn new_menu(game_dir: &Path) -> Result<MenuState, String> {
    MenuState::new(game_dir, &MenuOptions::default())
}

/// Draws the current screen on a CPU canvas; fails when nothing was drawn.
fn draw_screen(st: &MenuState, what: &str) -> Result<(), String> {
    let mut c = Canvas::new(SIZE.0, SIZE.1, &st.fonts, &st.images, None);
    st.draw(&mut c);
    if c.batches.is_empty() {
        return Err(format!("the {what} screen ({:?}) drew nothing", st.screen));
    }
    Ok(())
}

/// Clicks the map row of `id` in the skirmish lobby, scrolling the list like the mouse wheel.
fn select_lobby_map(st: &mut MenuState, id: &str) -> Result<(), String> {
    let lob = st.lobby.as_ref().ok_or("the skirmish lobby has no maps")?;
    let idx = lob
        .maps
        .iter()
        .position(|m| m.id.eq_ignore_ascii_case(id))
        .ok_or_else(|| format!("map {id} is not in the skirmish list"))?;
    if let Some(l) = st.lobby.as_mut() {
        l.scroll_by(-(l.maps.len() as i32));
    }
    for _ in 0..=st.lobby.as_ref().map_or(0, |l| l.maps.len()) {
        if st.widgets(SIZE.0, SIZE.1).iter().any(|(_, a)| *a == Action::Skirmish(LobbyAction::SelectMap(idx))) {
            click_where(st, SIZE, "map row", |a| *a == Action::Skirmish(LobbyAction::SelectMap(idx)))?;
            break;
        }
        if let Some(l) = st.lobby.as_mut() {
            l.scroll_by(1);
        }
    }
    match st.lobby.as_ref() {
        Some(l) if l.selected == idx => Ok(()),
        _ => Err(format!("could not click the {id} row in the map list")),
    }
}

/// Clicks `pred`'s control until `done` holds (at most `max` clicks).
fn click_until(
    st: &mut MenuState,
    what: &str,
    pred: impl Fn(&Action) -> bool + Copy,
    done: impl Fn(&MenuState) -> bool,
    max: usize,
) -> Result<(), String> {
    for _ in 0..max {
        if done(st) {
            return Ok(());
        }
        click_where(st, SIZE, what, pred)?;
    }
    if done(st) { Ok(()) } else { Err(format!("{what}: the wanted setting never came up in {max} clicks")) }
}

/// The match's replay on the Analysis screen (Phase 105), as the match menu's ANALYSIS does.
fn analysis_check(st: &mut MenuState, s: &PlaySession, map: &MapContext, row: &mut Row) {
    let res = (|| -> Result<String, String> {
        let rep = s.match_replay(&map.map_id).ok_or("no replay was recorded")?;
        let focus = (!s.spectate).then_some(s.human_army);
        st.analysis.start_async(st.game_dir.clone(), rep, Vec::new(), focus, ScreenId::Main);
        st.navigate(ScreenId::Analysis);
        let t0 = Instant::now();
        let msg = loop {
            if let Some((msg, err)) = st.analysis.poll() {
                if err {
                    return Err(format!("analysis failed: {msg}"));
                }
                break msg;
            }
            if t0.elapsed() > Duration::from_secs(900) {
                return Err("analysis still running after 15 minutes".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let report = st.analysis.report().ok_or_else(|| format!("no analysis report ({msg})"))?;
        if report.players.is_empty() {
            return Err("the analysis lists no players".into());
        }
        let findings: usize = report.players.iter().map(|p| p.findings.len()).sum();
        let players = report.players.len();
        draw_screen(st, "analysis")?;
        for tab in analysis_screen::AnalysisTab::ALL {
            if st.widgets(SIZE.0, SIZE.1).iter().any(|(_, a)| *a == Action::AnalysisTab(tab)) {
                click_where(st, SIZE, "analysis tab", |a| *a == Action::AnalysisTab(tab))?;
                draw_screen(st, "analysis tab")?;
            }
        }
        click_where(st, SIZE, "analysis BACK", |a| *a == Action::AnalysisBack)?;
        Ok(format!("analysis {players} player(s), {findings} finding(s)"))
    })();
    match res {
        Ok(d) => row.detail.push_str(&format!("; {d}")),
        Err(e) => row.problem(Verdict::Fail, e),
    }
}

/// Runs `f` and turns a panic or an error into a `CRASH` / `FAIL` row.
fn guarded(group: &'static str, id: &str, f: impl FnOnce() -> Result<Vec<Row>, String>) -> Vec<Row> {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(rows)) => rows,
        Ok(Err(e)) => {
            let mut r = Row::new(group, id);
            r.problem(Verdict::Fail, e);
            vec![r]
        }
        Err(p) => {
            let msg = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic".into());
            let mut r = Row::new(group, id);
            r.problem(Verdict::Crash, format!("panicked: {msg}"));
            vec![r]
        }
    }
}

// ---------------------------------------------------------------------------
// The cases
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Case {
    FirstRun,
    Tutorial,
    Campaign(MissionDifficulty),
    CustomMission,
    Challenge(usize, String),
    Skirmish { map: String, variant: usize },
    Mode(String),
    RandomMap,
}

impl Case {
    fn group(&self) -> &'static str {
        match self {
            Case::FirstRun => "first-run",
            Case::Tutorial => "tutorial",
            Case::Campaign(_) => "campaign",
            Case::CustomMission => "mission",
            Case::Challenge(..) => "challenge",
            Case::Skirmish { .. } => "skirmish",
            Case::Mode(_) => "mode",
            Case::RandomMap => "random-map",
        }
    }

    fn id(&self) -> String {
        match self {
            Case::FirstRun => "wizard -> skirmish".into(),
            Case::Tutorial => "Tutorial: First Steps".into(),
            Case::Campaign(d) => format!("campaign {}", d.key()),
            Case::CustomMission => "hold_the_line (user missions folder)".into(),
            Case::Challenge(_, id) => id.clone(),
            Case::Skirmish { map, .. } => map.clone(),
            Case::Mode(m) => m.clone(),
            Case::RandomMap => "generated 512 land".into(),
        }
    }
}

struct Ctx {
    game_dir: PathBuf,
    profile: PathBuf,
}

fn run_case(ctx: &Ctx, case: &Case) -> Vec<Row> {
    let (group, id) = (case.group(), case.id());
    guarded(group, &id, || match case {
        Case::FirstRun => first_run_case(ctx).map(|r| vec![r]),
        Case::Tutorial => tutorial_case(ctx).map(|r| vec![r]),
        Case::Campaign(d) => campaign_chain(ctx, *d),
        Case::CustomMission => custom_mission_case(ctx).map(|r| vec![r]),
        Case::Challenge(i, id) => challenge_case(ctx, *i, id).map(|r| vec![r]),
        Case::Skirmish { map, variant } => skirmish_case(ctx, map, *variant).map(|r| vec![r]),
        Case::Mode(m) => mode_case(ctx, m).map(|r| vec![r]),
        Case::RandomMap => random_map_case(ctx).map(|r| vec![r]),
    })
}

/// Plays a lobby launch to its end with a human-like stand-in, then opens the Analysis screen.
fn play_skirmish_launch(
    ctx: &Ctx,
    st: &mut MenuState,
    launch: &crate::lobby::LobbyLaunch,
    mut row: Row,
    max_ticks: u64,
    timeout_ok: bool,
) -> Result<Row, String> {
    let (mut s, map, _meshes) =
        build_skirmish_from_menu(&ctx.game_dir, launch, st.ai_difficulty, st.game_options, &st.game_mode)?;
    let human = s.human_army;
    let mut player = Player::ai(human, Difficulty::StandinStrong);
    let lim = Limits { max_ticks, save_at: Some(6_000.min(max_ticks / 2)), mission: false };
    let d = drive(&mut s, &map, &mut player, &lim, &mut row);
    let w = &s.world;
    row.ticks = w.tick();
    row.detail = format!(
        "{} on {} | you {} vs AI {} ({}), mode {}, cap {}, share {:?}",
        match w.result() {
            Some(GameResult::Victory(a)) if a == human => format!("won at {}", clock(w.tick())),
            Some(GameResult::Victory(a)) => format!("army {a} won at {}", clock(w.tick())),
            Some(GameResult::Draw) => format!("draw at {}", clock(w.tick())),
            None if s.end_of_game_due() => format!("defeated at {}", clock(w.tick())),
            None => format!("running at {}", clock(w.tick())),
        },
        launch.map_id,
        launch.armies.get(usize::from(human)).map_or("?", |a| a.1.as_str()),
        st.ai_difficulty.name(),
        launch
            .armies
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != usize::from(human))
            .map(|(_, a)| a.1.as_str())
            .collect::<Vec<_>>()
            .join("+"),
        st.game_mode.id,
        st.game_options.unit_cap,
        st.game_options.share
    );
    let mut probe = row.clone();
    judge(&s, &d, &lim, &mut probe);
    // `judge` rebuilds the mission detail; keep the skirmish line and take its problems.
    for p in probe.problems {
        if timeout_ok && p.starts_with("no winner") {
            continue;
        }
        let v = if p.starts_with("no winner") { Verdict::Timeout } else { Verdict::Stuck };
        if !row.problems.contains(&p) {
            row.problem(v, p);
        }
    }
    row.detail.push_str(&format!(" [{:.0}s]", d.secs));
    analysis_check(st, &s, &map, &mut row);
    Ok(row)
}

fn first_run_case(ctx: &Ctx) -> Result<Row, String> {
    let mut row = Row::new("first-run", Case::FirstRun.id());
    let mut st = new_menu(&ctx.game_dir)?;
    let profile = ctx.profile.join("first-run").join("settings.ini");
    let _ = std::fs::remove_file(&profile);
    st.settings = Settings::default();
    st.draft = Settings::default();
    st.settings_file = Some(profile.clone());
    let mut screens = 0;
    let (clicks, launch) = first_run_to_skirmish(&mut st, SIZE, |st, _| {
        screens += 1;
        draw_screen(st, "first-run")
    })?;
    if clicks > 5 {
        row.problem(Verdict::Fail, format!("first skirmish took {clicks} clicks (limit 5)"));
    }
    if !Settings::load_from(&profile).0.first_run_done {
        row.problem(Verdict::Fail, "the wizard did not save first_run_done");
    }
    let mut row = play_skirmish_launch(ctx, &mut st, &launch, row, SKIRMISH_TICKS, false)?;
    row.detail = format!("{clicks} clicks, {screens} screens drawn; {}", row.detail);
    Ok(row)
}

/// Builds a mission session like the menu (campaign / tutorial / challenge launches).
fn mission_session(ctx: &Ctx, source: &str) -> Result<(PlaySession, MapContext), String> {
    let (s, map, _meshes) = build_mission_from_source(&ctx.game_dir, source)?;
    Ok((s, map))
}

fn tutorial_case(ctx: &Ctx) -> Result<Row, String> {
    let mut row = Row::new("tutorial", Case::Tutorial.id());
    let mut st = new_menu(&ctx.game_dir)?;
    let ev = click_where(&mut st, SIZE, "TUTORIAL", |a| *a == Action::StartTutorial)?;
    if !matches!(ev, MenuEvent::StartTutorial) {
        return Err("the main menu TUTORIAL button did not start the tutorial".into());
    }
    let (s, map, _meshes) = build_tutorial_from_menu(&ctx.game_dir)?;
    let mut s = s;
    let mut player = Player::ai(s.human_army, Difficulty::Hard);
    let lim = Limits { max_ticks: crate::mission::DEFAULT_MISSION_TICKS, save_at: Some(1_800), mission: true };
    let d = drive(&mut s, &map, &mut player, &lim, &mut row);
    judge(&s, &d, &lim, &mut row);
    Ok(row)
}

/// One campaign played in order on difficulty `d` (an operation unlocks the next one).
fn campaign_chain(ctx: &Ctx, d: MissionDifficulty) -> Result<Vec<Row>, String> {
    let mut st = new_menu(&ctx.game_dir)?;
    let progress = ctx.profile.join(format!("campaign-{}.ini", d.key()));
    let _ = std::fs::remove_file(&progress);
    st.campaign.set_path(Some(progress.clone()));
    click_where(&mut st, SIZE, "CAMPAIGN", |a| *a == Action::Go(ScreenId::Campaign))?;
    let ops: Vec<(usize, String, String)> = st
        .campaign
        .ops
        .iter()
        .enumerate()
        .filter(|(_, o)| o.custom.is_none())
        .map(|(i, o)| (i, o.id.clone(), o.title().to_string()))
        .collect();
    let mut rows = Vec::new();
    for (idx, op_id, title) in ops {
        let id = format!("{op_id} {title} ({})", d.key());
        let mut row = Row::new("campaign", id.clone());
        let r = guarded("campaign", &id, || {
            campaign_op(ctx, &mut st, idx, d, &mut row)?;
            Ok(vec![row.clone()])
        });
        rows.extend(r);
    }
    Ok(rows)
}

fn campaign_op(ctx: &Ctx, st: &mut MenuState, idx: usize, d: MissionDifficulty, row: &mut Row) -> Result<(), String> {
    if st.screen != ScreenId::Campaign {
        return Err(format!("expected the operation select, got {:?}", st.screen));
    }
    if !st.campaign.unlocked(idx) {
        row.problem(Verdict::Blocked, "locked: the previous operation was not completed");
        return Ok(());
    }
    let track = st.campaign.ops[idx].track;
    if st.campaign.ops[idx].custom.is_none() && track != st.campaign_track {
        click_where(st, SIZE, "campaign track tab", |a| *a == Action::CampaignTrack(track))?;
    }
    click_where(st, SIZE, "operation row", |a| *a == Action::CampaignSelect(idx))?;
    if st.campaign.selected != idx {
        return Err(format!("selecting the operation failed: {}", st.status));
    }
    click_until(st, "difficulty", |a| *a == Action::CampaignDifficulty, |st| st.campaign.difficulty() == d, 4)?;
    draw_screen(st, "campaign")?;
    click_where(st, SIZE, "BRIEFING", |a| *a == Action::CampaignBriefing)?;
    if st.screen != ScreenId::Briefing {
        return Err(format!("BRIEFING opened {:?}", st.screen));
    }
    draw_screen(st, "briefing")?;
    let MenuEvent::StartCampaign(launch) = click_where(st, SIZE, "START", |a| *a == Action::CampaignStart)? else {
        return Err(format!("START OPERATION did not launch: {}", st.status));
    };
    if launch.difficulty != d {
        row.problem(Verdict::Fail, format!("launched on {} instead of {}", launch.difficulty.key(), d.key()));
    }
    let (mut s, map) = mission_session(ctx, &launch.source)?;
    let mut player = Player::ai(s.human_army, Difficulty::Hard);
    let lim = Limits { max_ticks: crate::mission::DEFAULT_MISSION_TICKS, save_at: Some(9_000), mission: true };
    let dr = drive(&mut s, &map, &mut player, &lim, row);
    judge(&s, &dr, &lim, row);
    // The shell's end of a campaign match: debrief, progress, CONTINUE.
    let report = crate::campaign::MatchReport::from_world(&s.world, s.human_army, &s.stats.rows(&s.world));
    let won = report.outcome == crate::campaign::Outcome::Victory;
    st.finish_campaign(report);
    if st.screen != ScreenId::Debrief {
        return Err(format!("the match ended on {:?}, not the debrief ({})", st.screen, st.status));
    }
    draw_screen(st, "debrief")?;
    if let Some(db) = &st.campaign.debrief
        && let Err(e) = &db.saved
    {
        row.problem(Verdict::Fail, format!("campaign progress not saved: {e}"));
    }
    click_where(st, SIZE, "CONTINUE", |a| *a == Action::CampaignBack)?;
    if st.screen != ScreenId::Campaign {
        return Err(format!("CONTINUE went to {:?}", st.screen));
    }
    let done = st.campaign.progress.ops.get(&st.campaign.ops[idx].id).and_then(|p| p.completed);
    if won && done.is_none() {
        row.problem(Verdict::Fail, "won, but the progress file does not mark the operation completed");
    }
    row.detail.push_str(&format!("; debrief {}", if won { "victory" } else { "defeat" }));
    Ok(())
}

fn custom_mission_case(ctx: &Ctx) -> Result<Row, String> {
    let mut row = Row::new("mission", Case::CustomMission.id());
    let dir = crate::map_pack::user_missions_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let src = include_str!("../../missions/hold_the_line.farust-mission");
    std::fs::write(dir.join("hold_the_line.farust-mission"), src).map_err(|e| e.to_string())?;
    let mut st = new_menu(&ctx.game_dir)?;
    st.campaign.set_path(Some(ctx.profile.join("campaign-custom.ini")));
    click_where(&mut st, SIZE, "CAMPAIGN", |a| *a == Action::Go(ScreenId::Campaign))?;
    let idx = st
        .campaign
        .ops
        .iter()
        .position(|o| o.custom.is_some() && o.title() == "Hold the Line")
        .ok_or("the user missions folder's mission is not listed on the campaign screen")?;
    campaign_op(ctx, &mut st, idx, MissionDifficulty::Normal, &mut row)?;
    Ok(row)
}

fn challenge_case(ctx: &Ctx, idx: usize, id: &str) -> Result<Row, String> {
    let mut row = Row::new("challenge", id);
    let mut st = new_menu(&ctx.game_dir)?;
    click_where(&mut st, SIZE, "CHALLENGES", |a| *a == Action::Go(ScreenId::Challenges))?;
    if st.challenges.list.get(idx).map(|c| c.id()) != Some(id) {
        return Err(format!("challenge {idx} on the list is not {id}"));
    }
    click_where(&mut st, SIZE, "challenge row", |a| *a == Action::ChallengeSelect(idx))?;
    draw_screen(&st, "challenges")?;
    let MenuEvent::StartChallenge(source) = click_where(&mut st, SIZE, "PLAY", |a| *a == Action::ChallengePlay)? else {
        return Err(format!("PLAY did not start the challenge: {}", st.status));
    };
    let (mut s, map) = mission_session(ctx, &source)?;
    let solver = crate::challenge_solutions::solver(id).ok_or("no scripted solution")?;
    let mut player = Player::Solver(solver);
    let lim = Limits { max_ticks: crate::challenge::MAX_CHALLENGE_TICKS, save_at: None, mission: false };
    let d = drive(&mut s, &map, &mut player, &lim, &mut row);
    row.ticks = s.world.tick();
    s.finish_achievements(&map);
    let unlocked = s.toasts.iter().map(|t| t.name.clone()).collect();
    st.finish_challenge(s.challenge_result.clone(), unlocked);
    if st.screen != ScreenId::ChallengeResult {
        return Err(format!("the challenge ended on {:?}", st.screen));
    }
    draw_screen(&st, "challenge result")?;
    match &st.challenges.result {
        None => row.problem(Verdict::Fail, "no challenge result after the match"),
        Some(r) => {
            row.detail = format!(
                "{} at {}, medal {:?}, {} achievement toast(s) [{:.0}s]",
                if r.won { "won" } else { "lost" },
                clock(s.world.tick()),
                r.medal,
                s.toasts.len(),
                d.secs
            );
            if !r.won || r.medal.is_none() {
                row.problem(Verdict::Fail, "the scripted solution did not win a medal through the menu");
            }
            if let Some(e) = &r.saved {
                row.problem(Verdict::Fail, format!("challenge progress not saved: {e}"));
            }
        }
    }
    click_where(&mut st, SIZE, "CHALLENGES", |a| *a == Action::ChallengeBack)?;
    Ok(row)
}

/// The lobby set up for one ladder map: faction pairing, AI level, unit cap and share
/// condition vary with `variant` so every lobby option is exercised over the ten maps.
fn skirmish_case(ctx: &Ctx, map_id: &str, variant: usize) -> Result<Row, String> {
    let row = Row::new("skirmish", map_id);
    let mut st = new_menu(&ctx.game_dir)?;
    click_where(&mut st, SIZE, "SKIRMISH", |a| *a == Action::Go(ScreenId::Skirmish))?;
    select_lobby_map(&mut st, map_id)?;
    let nf = 4;
    let (mine, theirs) = (variant % nf, (variant + 1 + variant / nf) % nf);
    click_until(
        &mut st,
        "your faction",
        |a| *a == Action::Skirmish(LobbyAction::CycleFaction(0)),
        |st| st.lobby.as_ref().is_some_and(|l| l.slots[0].faction == mine),
        8,
    )?;
    click_until(
        &mut st,
        "AI faction",
        |a| *a == Action::Skirmish(LobbyAction::CycleFaction(1)),
        |st| st.lobby.as_ref().is_some_and(|l| l.slots[1].faction == theirs),
        8,
    )?;
    let ai = [Difficulty::Normal, Difficulty::Easy, Difficulty::Hard, Difficulty::Adaptive][variant % 4];
    click_until(&mut st, "AI LEVEL", |a| *a == Action::CycleAiDiff, |st| st.ai_difficulty == ai, 8)?;
    if variant % 3 == 1 {
        click_where(&mut st, SIZE, "UNIT CAP", |a| *a == Action::CycleUnitCap)?;
    }
    if variant % 3 == 2 {
        click_where(&mut st, SIZE, "SHARE", |a| *a == Action::CycleShare)?;
    }
    if variant == 9 {
        click_where(&mut st, SIZE, "seed +", |a| *a == Action::Skirmish(LobbyAction::SeedUp))?;
    }
    draw_screen(&st, "skirmish lobby")?;
    let MenuEvent::StartSkirmish(launch) =
        click_where(&mut st, SIZE, "START", |a| *a == Action::Skirmish(LobbyAction::Start))?
    else {
        return Err(format!("START did not launch: {}", st.status));
    };
    play_skirmish_launch(ctx, &mut st, &launch, row, SKIRMISH_TICKS, false)
}

fn mode_case(ctx: &Ctx, mode: &str) -> Result<Row, String> {
    let row = Row::new("mode", mode);
    let mut st = new_menu(&ctx.game_dir)?;
    click_where(&mut st, SIZE, "SKIRMISH", |a| *a == Action::Go(ScreenId::Skirmish))?;
    select_lobby_map(&mut st, "SCMP_009")?;
    click_until(&mut st, "MODE", |a| *a == Action::CycleMode, |st| st.game_mode.id == mode, 16)?;
    draw_screen(&st, "skirmish lobby")?;
    let MenuEvent::StartSkirmish(launch) =
        click_where(&mut st, SIZE, "START", |a| *a == Action::Skirmish(LobbyAction::Start))?
    else {
        return Err(format!("START did not launch: {}", st.status));
    };
    // Sandbox has no victory condition: it is played for 10 minutes.
    let sandbox = mode == "sandbox";
    play_skirmish_launch(ctx, &mut st, &launch, row, if sandbox { 6_000 } else { SKIRMISH_TICKS }, sandbox)
}

fn random_map_case(ctx: &Ctx) -> Result<Row, String> {
    let row = Row::new("random-map", Case::RandomMap.id());
    let mut st = new_menu(&ctx.game_dir)?;
    click_where(&mut st, SIZE, "SKIRMISH", |a| *a == Action::Go(ScreenId::Skirmish))?;
    let before = st.lobby.as_ref().map_or(0, |l| l.maps.len());
    click_where(&mut st, SIZE, "GENERATE", |a| *a == Action::Skirmish(LobbyAction::GenerateMap))?;
    let lob = st.lobby.as_ref().ok_or("no lobby")?;
    if lob.maps.len() <= before && !lob.map().id.to_ascii_lowercase().contains("random") {
        return Err(format!("GENERATE did not add a map: {}", lob.status));
    }
    draw_screen(&st, "skirmish lobby")?;
    let MenuEvent::StartSkirmish(launch) =
        click_where(&mut st, SIZE, "START", |a| *a == Action::Skirmish(LobbyAction::Start))?
    else {
        return Err(format!("START did not launch on the generated map: {}", st.status));
    };
    play_skirmish_launch(ctx, &mut st, &launch, row, SKIRMISH_TICKS, false)
}

// ---------------------------------------------------------------------------
// Command
// ---------------------------------------------------------------------------

fn all_cases(only: &[String]) -> Vec<Case> {
    let mut v = vec![Case::FirstRun, Case::Tutorial];
    for d in [MissionDifficulty::Easy, MissionDifficulty::Normal, MissionDifficulty::Hard] {
        v.push(Case::Campaign(d));
    }
    v.push(Case::CustomMission);
    for (i, ch) in crate::challenge::builtin().iter().enumerate() {
        v.push(Case::Challenge(i, ch.id().to_string()));
    }
    for (i, m) in LADDER_MAPS.split(',').enumerate() {
        v.push(Case::Skirmish { map: m.to_string(), variant: i });
    }
    for m in crate::game_mode::builtin_modes().iter().skip(1) {
        v.push(Case::Mode(m.id.clone()));
    }
    v.push(Case::RandomMap);
    if only.is_empty() {
        return v;
    }
    v.into_iter()
        .filter(|c| only.iter().any(|o| o.eq_ignore_ascii_case(c.group()) || c.id().eq_ignore_ascii_case(o)))
        .collect()
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('|', "\\|")
}

/// `farust playthrough [GAME_DIR] [--only GROUP,..] [--threads N] [--json FILE] [--md FILE]`.
pub fn cmd_playthrough(args: &[String]) -> Result<(), String> {
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let game_dir =
        args.get(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    // A throw-away profile: re-run in a child whose config / data paths point at a temp folder.
    let Some(profile) = std::env::var_os(ENV_CHILD).map(PathBuf::from) else {
        let profile = std::env::temp_dir().join(format!("farust-playthrough-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&profile);
        std::fs::create_dir_all(&profile).map_err(|e| format!("{}: {e}", profile.display()))?;
        let mut child_args: Vec<String> = args[1..].to_vec();
        if args.get(2).is_none_or(|a| a.starts_with("--")) {
            child_args.insert(1, game_dir.display().to_string());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let status = std::process::Command::new(exe)
            .args(&child_args)
            .env(ENV_CHILD, &profile)
            .env("XDG_CONFIG_HOME", profile.join("config"))
            .env("XDG_DATA_HOME", profile.join("data"))
            .env("FARUST_DATA_DIR", profile.join("data").join("farust"))
            .env("FARUST_ACHIEVEMENTS", profile.join("achievements.ledger"))
            .env("FARUST_CHALLENGE_PROGRESS", profile.join("challenges.ini"))
            .env("FARUST_CAMPAIGN_PROGRESS", profile.join("campaign.ini"))
            .status()
            .map_err(|e| format!("cannot start the playthrough: {e}"))?;
        if flag("--keep-profile").is_none() && !args.iter().any(|a| a == "--keep-profile") {
            let _ = std::fs::remove_dir_all(&profile);
        } else {
            println!("profile kept: {}", profile.display());
        }
        return if status.success() { Ok(()) } else { Err("playthrough found failing flows".into()) };
    };
    let only: Vec<String> =
        flag("--only").map(|s| s.split(',').map(|x| x.trim().to_string()).collect()).unwrap_or_default();
    let threads = flag("--threads")
        .map(|n| n.parse::<usize>().map_err(|_| "bad --threads"))
        .transpose()?
        .unwrap_or_else(|| crate::jobs::default_thread_count().min(12))
        .max(1);
    let cases = all_cases(&only);
    if cases.is_empty() {
        return Err("--only matches no case (groups: first-run, tutorial, campaign, mission, challenge, skirmish, mode, random-map)".into());
    }
    let ctx = Ctx { game_dir, profile };
    println!(
        "playthrough: {} case(s) on {} thread(s) | game {} | profile {}",
        cases.len(),
        threads,
        ctx.game_dir.display(),
        ctx.profile.display()
    );
    let t0 = Instant::now();
    let out = Mutex::new(());
    let rows: Vec<Row> = crate::jobs::par_map_ordered(&cases, threads, |_, c| {
        let rows = run_case(&ctx, c);
        let _g = out.lock().unwrap_or_else(|e| e.into_inner());
        for r in &rows {
            println!("  [{:>5.0}s] {:<10} {:<44} {}", t0.elapsed().as_secs_f64(), r.group, r.id, r.verdict.label());
        }
        rows
    })
    .into_iter()
    .flatten()
    .collect();
    println!();
    println!("{:<10} {:<44} {:<16} {:>7}  detail", "group", "case", "result", "time");
    for r in &rows {
        println!("{:<10} {:<44} {:<16} {:>7}  {}", r.group, r.id, r.verdict.label(), clock(r.ticks), r.detail);
        for p in &r.problems {
            println!("{:<10}   - {p}", "");
        }
    }
    let failing = rows.iter().filter(|r| r.verdict.failing()).count();
    let warn = rows.iter().filter(|r| !r.verdict.failing() && r.verdict != Verdict::Pass).count();
    println!(
        "playthrough: {} row(s): {} pass, {warn} warn, {failing} fail in {:.0}s",
        rows.len(),
        rows.len() - failing - warn,
        t0.elapsed().as_secs_f64()
    );
    if let Some(p) = flag("--md") {
        let mut md = String::from("| group | case | result | game time | detail |\n|---|---|---|---|---|\n");
        for r in &rows {
            let mut d = esc(&r.detail);
            for p in &r.problems {
                d.push_str(&format!("<br>- {}", esc(p)));
            }
            md.push_str(&format!(
                "| {} | {} | {} | {} | {d} |\n",
                r.group,
                esc(&r.id),
                r.verdict.label(),
                clock(r.ticks)
            ));
        }
        std::fs::write(&p, md).map_err(|e| format!("{p}: {e}"))?;
        println!("playthrough: markdown table written to {p}");
    }
    if let Some(p) = flag("--json") {
        let items: Vec<String> = rows
            .iter()
            .map(|r| {
                let probs: Vec<String> = r.problems.iter().map(|p| format!("\"{}\"", esc(p))).collect();
                format!(
                    "{{\"group\":\"{}\",\"case\":\"{}\",\"result\":\"{}\",\"ticks\":{},\"detail\":\"{}\",\"problems\":[{}]}}",
                    r.group,
                    esc(&r.id),
                    r.verdict.label(),
                    r.ticks,
                    esc(&r.detail),
                    probs.join(",")
                )
            })
            .collect();
        std::fs::write(&p, format!("[{}]\n", items.join(",\n"))).map_err(|e| format!("{p}: {e}"))?;
        println!("playthrough: json written to {p}");
    }
    if failing > 0 { Err(format!("{failing} flow(s) failed")) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cases_cover_every_flow_and_filter_by_group() {
        let all = all_cases(&[]);
        let count = |g: &str| all.iter().filter(|c| c.group() == g).count();
        assert_eq!(count("first-run"), 1);
        assert_eq!(count("tutorial"), 1);
        assert_eq!(count("campaign"), 3, "one campaign chain per difficulty");
        assert_eq!(count("mission"), 1);
        assert_eq!(count("challenge"), crate::challenge::builtin().len());
        assert_eq!(count("skirmish"), 10, "the ten ladder maps");
        assert_eq!(count("mode"), crate::game_mode::builtin_modes().len() - 1);
        assert_eq!(count("random-map"), 1);
        let only = all_cases(&["skirmish".into(), "colossus".into()]);
        assert_eq!(only.len(), 11);
        assert!(only.iter().any(|c| c.id() == "colossus"));
    }

    #[test]
    fn verdicts_rank_worst_first() {
        let mut r = Row::new("x", "y");
        r.problem(Verdict::Stuck, "a");
        assert_eq!(r.verdict, Verdict::Stuck);
        assert!(!r.verdict.failing());
        r.problem(Verdict::SaveLoad, "b");
        r.problem(Verdict::Timeout, "c");
        assert_eq!(r.verdict, Verdict::SaveLoad);
        assert!(r.verdict.failing());
        assert_eq!(r.problems.len(), 3);
        assert!(Verdict::Crash < Verdict::SoftLock && Verdict::Blocked.failing() && !Verdict::Pass.failing());
    }
}
