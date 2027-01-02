//! Phase 20 front-end shell: Main Menu, Skirmish, Multiplayer (Host/Join/Lobby), Replays,
//! and Options on a single `winit` event loop that hands over cleanly to `play::PlayApp`.
//!
//! Structure: `MenuState` holds every screen's state and is pure data + layout, so tests
//! drive it headless (layout fits every resolution and UI scale, click paths, snapshots via
//! `farust menu --screen NAME --snapshot OUT.png`). Screens are `ScreenId`s; the bigger ones
//! live in `menu/` (campaign, challenges, first-run wizard, lobby II, mod browser, options,
//! profile, analysis, faction select, patch notes, Steam, playtest) and draw with the shared
//! widgets of [`crate::ui_kit`]. Starting a match builds the session (skirmish, campaign
//! operation, challenge, replay, network lobby) and hands the window to [`crate::play`];
//! leaving the match returns here. `menu/playthrough.rs` is the scripted player behind
//! `farust playthrough`.

mod analysis_screen;
mod backdrop;
mod campaign_screens;
mod challenge_screens;
mod faction_select_screen;
mod first_run_screens;
mod focus_audit;
mod friends_screen;
mod keys_screen;
mod lobby_ii_screens;
mod mod_browser_screen;
mod nemesis_screen;
mod options_screen;
mod pad_menu;
mod patch_notes_screen;
mod playtest_screen;
mod playthrough;
mod profile_screen;
mod servers_screen;
mod shell;
mod steam_screen;
mod tooltips;
mod tournament_screen;
mod watch_live_screen;
mod widget_glue;

pub use playthrough::cmd_playthrough;
use widget_glue::ai_level_label;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::WindowId;

use crate::lobby::{self, FACTIONS, LobbyAction, LobbyMap, LobbyState, faction_label};
use crate::net::{NetHandle, world_from_handshake};
use crate::net_lobby::{
    ClientPoll, HOST_ID, HostPoll, NetLobbyClient, NetLobbyHost, NetLobbyState, NetSlotKind, split_lobby_transport,
};
use crate::play::{PlayApp, PlayExit, PlaySession, UnitMeshCache};
use crate::replay::Replay;
use crate::savegame;
use crate::settings::{self, FACTION_KEYS, Settings, UiTheme, validate_host_addr, validate_name};
use crate::skirmish::{Catalog, GameOptions, MapContext};
use crate::skirmish_ai::{Difficulty, ScriptedAi};
use crate::ui_kit::{
    Align, Canvas, ClassicPalette, EditInput, Fonts, Frame, ImageStore, ListKey, Rect, WState, WindowGpu, body, bold,
    render_png, theme, title,
};
use crate::vault::{self, Bookmark, VaultEntry, VaultIndex, VaultQuery};
pub use first_run_screens::FirstRunStep;
#[cfg(test)]
pub use focus_audit::FocusWalk;
pub use focus_audit::{
    AuditState, MenuLatencyRow, audit_states, bench_menu_shell, pad_states_wanted, run_menu_latency_probe,
    run_menu_profile,
};

const UNIT_CAPS: [u32; 6] = [250, 500, 1000, 1500, 2000, 0];

/// Phase 166: side of the main-menu emblem (logical px; 192 px source covers UI scale 200 %).
const MENU_EMBLEM_SIZE: f32 = 96.0;

/// Phase 103: display name of a unit cap (`0` = unlimited).
pub(crate) fn unit_cap_label(cap: u32) -> String {
    if cap == 0 { crate::loc::tr("ui.unlimited", "Unlimited") } else { cap.to_string() }
}

/// Phase 103: display name of a share condition.
pub(crate) fn share_label(s: crate::skirmish::ShareCondition) -> String {
    use crate::skirmish::ShareCondition as S;
    match s {
        S::Destroy => crate::loc::tr("share.destroy", "Destroy"),
        S::FullShare => crate::loc::tr("share.full", "Full Share"),
        S::UntilDeath => crate::loc::tr("share.until_death", "Until Death"),
        S::ToKiller => crate::loc::tr("share.killer", "To Victor"),
    }
}

/// Phase 103: tooltip of a share condition.
pub(crate) fn share_tooltip(s: crate::skirmish::ShareCondition) -> String {
    use crate::skirmish::ShareCondition as S;
    match s {
        S::Destroy => crate::loc::tr("tt.share.destroy", "A defeated player's units are destroyed."),
        S::FullShare => crate::loc::tr(
            "tt.share.full",
            "A defeated player's units are transferred to the strongest surviving ally.",
        ),
        S::UntilDeath => crate::loc::tr(
            "tt.share.until_death",
            "A defeated player's units are destroyed, including every unit they gave to allies.",
        ),
        S::ToKiller => {
            crate::loc::tr("tt.share.killer", "A defeated player's units are given to the player who defeated them.")
        }
    }
}

/// Phase 197: display name of the economy-rank option.
pub(crate) fn eco_ranks_label(on: bool) -> String {
    if on { crate::loc::tr("ui.on", "ON") } else { crate::loc::tr("ui.off", "OFF") }
}

/// Phase 277: display of an income multiplier ("x2").
pub(crate) fn income_mult_label(m: u8) -> String {
    format!("x{m}")
}

/// Phase 277: next multiplier in the cycle 1 -> 2 -> 3 -> 4 -> 1.
pub(crate) fn next_income_mult(m: u8) -> u8 {
    use crate::skirmish::{INCOME_MULT_MAX, INCOME_MULT_MIN};
    if (INCOME_MULT_MIN..INCOME_MULT_MAX).contains(&m) { m + 1 } else { INCOME_MULT_MIN }
}

/// Phase 277: tooltip of an income multiplier option.
pub(crate) fn income_mult_tooltip(energy: bool) -> String {
    if energy {
        crate::loc::tr(
            "tt.energy_income",
            "Multiplies every army's energy production (generators, commander, upgrades). x1 = original rules.",
        )
    } else {
        crate::loc::tr(
            "tt.mass_income",
            "Multiplies every army's mass production (extractors, fabricators, upgrades). x1 = original rules.",
        )
    }
}

/// Phase 197: tooltip of the economy-rank option.
pub(crate) fn eco_ranks_tooltip() -> String {
    crate::loc::tr(
        "tt.eco_ranks",
        "Economy buildings (power, hydrocarbon, extractors, fabricators) gain up to 5 ranks by producing: +5% output per rank. Off = original rules.",
    )
}

/// Phase 103: the multiplayer lobby's option row (mode, unit cap, share) right of the
/// `SLOTS & PLAYERS` label. Phase 197: the economy-rank toggle sits beside NEW SEED
/// on the map row (a fourth cell here would clip at narrow sizes, per ui-audit).
fn mp_option_rects(c: Rect, left_w: f32) -> [(Rect, Action); 3] {
    let x0 = c.x + 160.0;
    let total = (left_w - 172.0).max(150.0);
    let w = (total - 12.0) / 3.0;
    let y = c.y + 82.0;
    [
        (Rect::new(x0, y, w, 24.0), Action::MpHostCycleMode),
        (Rect::new(x0 + w + 6.0, y, w, 24.0), Action::MpHostCycleUnitCap),
        (Rect::new(x0 + 2.0 * (w + 6.0), y, w, 24.0), Action::MpHostCycleShare),
    ]
}

/// Phase 176: lobby system chat lines (sent as English text by the host) in the menu language.
fn localize_system_chat(text: &str) -> String {
    if let Some(a) = text.strip_prefix("Lobby open on ") {
        return crate::loc::tr("ui.mp.chat_open", "Lobby open on {a}").replace("{a}", a);
    }
    if let Some(c) = text.strip_prefix("Invite code: ") {
        return crate::loc::tr("ui.mp.chat_code", "Invite code: {c}").replace("{c}", c);
    }
    if let Some(n) = text.strip_suffix(" joined") {
        return crate::loc::tr("ui.mp.chat_joined", "{n} joined").replace("{n}", n);
    }
    if let Some(n) = text.strip_suffix(" left") {
        return crate::loc::tr("ui.mp.chat_left", "{n} left").replace("{n}", n);
    }
    text.to_string()
}

/// Phase 176: [`crate::net_lobby::NetLobbyState::start_check`] reasons in the menu language.
fn localize_start_error(why: &str) -> String {
    match why {
        "waiting for players to join" => return crate::loc::tr("ui.mp.err_waiting", "waiting for players to join"),
        "need at least 2 armies" => return crate::loc::tr("ui.mp.err_two_armies", "need at least 2 armies"),
        "all armies are on one team" => return crate::loc::tr("ui.mp.err_one_team", "all armies are on one team"),
        _ => {}
    }
    if let Some(n) = why.strip_suffix(" is not ready") {
        return crate::loc::tr("ui.mp.err_not_ready", "{n} is not ready").replace("{n}", n);
    }
    if let Some(n) = why.strip_suffix(" has no slot") {
        return crate::loc::tr("ui.mp.err_no_slot", "{n} has no slot").replace("{n}", n);
    }
    if let Some((n, files)) = why.split_once("'s Forged Alliance data differs from the host's: ") {
        return crate::loc::tr("ui.mp.err_data", "{n}'s Forged Alliance data differs from the host's: {f}")
            .replace("{n}", n)
            .replace("{f}", files);
    }
    why.to_string()
}

/// Phase 103: a lobby mode's display name (localized for built-in ids).
fn mode_label(id: &str, name: &str) -> String {
    crate::loc::tr(&format!("mode.{id}.name"), name)
}

/// Phase 103: a mode's tooltip by id (`modes` = what this peer knows).
fn mode_tooltip(modes: &[crate::game_mode::GameMode], id: &str) -> String {
    match modes.iter().find(|m| m.id == id) {
        Some(m) => m.tooltip(),
        None => crate::loc::tr(&format!("mode.{id}.desc"), ""),
    }
}

/// Phase 103: a word-wrapped tooltip panel under (or above) `anchor`.
pub(crate) fn draw_tooltip_box(c: &mut Canvas, anchor: Rect, text: &str) {
    let st = body(13.0);
    let w = (anchor.w + 106.0).clamp(220.0, 380.0).min(c.w - 16.0);
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match lines.last_mut() {
            Some(l) if c.measure(st, &format!("{l} {word}")) <= w - 16.0 => {
                l.push(' ');
                l.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    let h = lines.len() as f32 * 17.0 + 12.0;
    let x = (anchor.right() - w).clamp(8.0, (c.w - w - 8.0).max(8.0));
    let y = if anchor.bottom() + 4.0 + h <= c.h - 8.0 { anchor.bottom() + 4.0 } else { (anchor.y - 4.0 - h).max(8.0) };
    let r = Rect::new(x, y, w, h);
    c.rect(r, [0.02, 0.04, 0.06, 0.96]);
    c.panel(r);
    for (i, l) in lines.iter().enumerate() {
        c.text(r.x + 8.0, r.y + 6.0 + i as f32 * 17.0, st, l, theme::TEXT);
    }
}

// ---------------------------------------------------------------------------
// Public entry types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScreenId {
    #[default]
    Main,
    Skirmish,
    Multiplayer,
    MpLobby,
    Replays,
    /// Phase 51: In-game mod manager (enable/disable, conflicts).
    Mods,
    Options,
    /// Phase 23: Options -> Keys (key remapping).
    Keys,
    /// Phase 67: campaign operation select.
    Campaign,
    /// Phase 67: operation briefing (map preview, objectives, captions).
    Briefing,
    /// Phase 67: operation debrief (result, objectives, statistics).
    Debrief,
    /// Phase 84: opt-in ranked profile (ratings, history, faction stats).
    Profile,
    /// Phase 85: public lobby browser (rendezvous listings with filters).
    LobbyBrowser,
    /// Phase 87: MODS -> BROWSE ONLINE (the rendezvous mod index).
    ModBrowser,
    /// Phase 92: first-run wizard page.
    FirstRun(FirstRunStep),
    /// Phase 96: bundled changelog and the latest release's notes.
    PatchNotes,
    /// Phase 86: Steam lobbies, friends and invites (feature `steam`, Steam running).
    Steam,
    /// Phase 104: challenge scenarios (medals, thresholds, best results).
    Challenges,
    /// Phase 104: result of the last challenge match.
    ChallengeResult,
    /// Phase 104: local achievements and their progress.
    Achievements,
    /// Phase 105: post-game AI coach analysis (eco curves vs reference, leaks, timings, trades).
    Analysis,
    /// Phase 147: playtest reports filed in matches (F9).
    Playtest,
    /// Phase 128: faction select screen with lore blurbs, UI themes and per-faction tutorials.
    Factions,
    /// Phase 106: friends, presence, party and game invites (rendezvous social session).
    Friends,
    /// Phase 107: live broadcasts on the rendezvous (MULTIPLAYER -> WATCH LIVE).
    WatchLive,
    /// Phase 108: tournaments and brackets on the rendezvous.
    Tournaments,
    /// Phase 113: community rendezvous servers (ONLINE -> COMMUNITY SERVERS).
    CommunityServers,
    /// Phase 137: the learning AI's settings, privacy controls and post-game report.
    Nemesis,
}

impl FromStr for ScreenId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "main" | "menu" => Ok(ScreenId::Main),
            "skirmish" | "lobby" => Ok(ScreenId::Skirmish),
            "multiplayer" | "mp" => Ok(ScreenId::Multiplayer),
            "mp-host" | "mp-lobby" | "mplobby" | "host" => Ok(ScreenId::MpLobby),
            "replays" | "replay" => Ok(ScreenId::Replays),
            "mods" | "mod" | "mod-manager" => Ok(ScreenId::Mods),
            "options" | "settings" => Ok(ScreenId::Options),
            "keys" | "keybinds" | "keybindings" | "controls" => Ok(ScreenId::Keys),
            "campaign" | "operations" => Ok(ScreenId::Campaign),
            "briefing" => Ok(ScreenId::Briefing),
            "debrief" => Ok(ScreenId::Debrief),
            "profile" | "stats" => Ok(ScreenId::Profile),
            "lobbies" | "browser" | "lobby-browser" => Ok(ScreenId::LobbyBrowser),
            "mod-browser" | "modbrowser" | "browse-mods" | "mod-index" => Ok(ScreenId::ModBrowser),
            "first-run" | "setup" | "welcome" | "first-run-install" => Ok(ScreenId::FirstRun(FirstRunStep::Install)),
            "first-run-browse" => Ok(ScreenId::FirstRun(FirstRunStep::Browse)),
            "first-run-hardware" | "first-run-graphics" => Ok(ScreenId::FirstRun(FirstRunStep::Hardware)),
            "first-run-language" => Ok(ScreenId::FirstRun(FirstRunStep::Language)),
            "first-run-start" => Ok(ScreenId::FirstRun(FirstRunStep::Start)),
            "patch-notes" | "changelog" | "whats-new" => Ok(ScreenId::PatchNotes),
            "steam" => Ok(ScreenId::Steam),
            "challenges" | "challenge" => Ok(ScreenId::Challenges),
            "challenge-result" => Ok(ScreenId::ChallengeResult),
            "achievements" => Ok(ScreenId::Achievements),
            "analysis" | "coach" => Ok(ScreenId::Analysis),
            "playtest" | "reports" => Ok(ScreenId::Playtest),
            "factions" | "faction" | "faction-select" => Ok(ScreenId::Factions),
            "friends" | "party" => Ok(ScreenId::Friends),
            "watch-live" | "watch" | "live" | "broadcasts" => Ok(ScreenId::WatchLive),
            "tournaments" | "tournament" => Ok(ScreenId::Tournaments),
            "servers" | "community-servers" | "community" => Ok(ScreenId::CommunityServers),
            "nemesis" => Ok(ScreenId::Nemesis),
            other => Err(format!(
                "unknown menu screen '{other}' (main, skirmish, factions, multiplayer, mp-lobby, replays, mods, options, keys, campaign, briefing, debrief, profile, lobbies, mod-browser, first-run, first-run-browse, first-run-hardware, first-run-language, first-run-start, patch-notes, steam, challenges, challenge-result, achievements, analysis, playtest, friends, tournaments, watch-live, servers, nemesis)"
            )),
        }
    }
}

/// Phase 107: the hub's WATCH LIVE footer button, left of FRIENDS and TOURNAMENTS.
fn watch_live_button(f: &Frame) -> Rect {
    let t = f.footer_button(1, true, 220.0);
    Rect::new(t.x - 12.0 - 170.0, t.y, 170.0, t.h)
}

/// Phase 107: minimum broadcast delays a hub host can pick (seconds; 0 = server default).
const BROADCAST_MIN_DELAYS: [u64; 6] = [0, 30, 60, 120, 300, 600];

/// Phase 120: cold-start measurement mode for `farust cold-start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupProbe {
    /// Open the real interactive menu window, present the first frame, print timings and exit.
    Window,
    /// Run full menu init + first Canvas draw + CPU software rasterise without a window/GPU.
    Headless,
}

#[derive(Debug, Clone, Default)]
struct StartupTimings {
    settings_loc_ms: f64,
    fonts_ms: f64,
    images_ms: f64,
    scan_maps_ms: f64,
    state_other_ms: f64,
    replays_mods_ms: f64,
    window_gpu_ms: f64,
}

#[derive(Debug, Clone, Default)]
pub struct MenuOptions {
    pub screen: ScreenId,
    pub size: Option<(u32, u32)>,
    pub snapshot: Option<PathBuf>,
    pub initial_map: Option<String>,
    pub seed: Option<u64>,
    pub autostart: bool,
    /// Optional Steam-compatible `+connect_lobby <CODE|HOST:PORT>` auto-join target.
    pub connect_lobby: Option<String>,
    /// Phase 93: Options tab to open (`--tab graphics|audio|...`).
    pub options_tab: Option<options_screen::OptTab>,
    /// Phase 105: optional replay file to analyze immediately (`--screen analysis --replay FILE`).
    pub replay: Option<PathBuf>,
    /// Phase 170: snapshot with text typed into the screen's first text field (`--type`)
    /// and an IME composition after it (`--preedit`).
    pub type_text: Option<String>,
    pub preedit: Option<String>,
    /// Phase 169: main-menu hub to open (`--hub play|online|library|commander`).
    pub hub: Option<shell::Hub>,
    /// Phase 120: measure cold start to interactive menu and exit after the first frame.
    pub startup_probe: Option<StartupProbe>,
    /// Phase 228: ignore the user's `settings.ini` (defaults, nothing read or migrated), so a
    /// measurement does not depend on whose machine it runs on. Used by the `menu_shell`
    /// perf scene and `menu-profile`: an owner's settings that enable the content package
    /// made the scene's cold init 72 ms instead of 28 ms.
    pub hermetic: bool,
}

/// Phase 169: parses a main-menu hub name (`--hub`).
pub fn parse_hub(s: &str) -> Result<shell::Hub, String> {
    shell::Hub::parse(s).ok_or_else(|| format!("unknown hub '{s}' (use play, online, library or commander)"))
}

/// Phase 93: parses an Options tab name (`--tab`).
pub fn parse_options_tab(s: &str) -> Result<options_screen::OptTab, String> {
    options_screen::OptTab::parse(s).ok_or_else(|| {
        let names: Vec<&str> = options_screen::OptTab::ALL.iter().map(|t| t.key()).collect();
        format!("unknown options tab '{s}' (use {})", names.join(", "))
    })
}

/// Phase 93: `settings.ini` keys some Options row edits.
#[cfg(test)]
pub fn options_rows_by_setting_key() -> Vec<&'static str> {
    crate::options_rows::rows_by_setting_key()
}

pub fn run(game_dir: &Path, opts: MenuOptions) -> Result<(), String> {
    // Phase 88: lobby map sync looks for the host's map in this install.
    crate::map_pack::set_game_dir(game_dir);
    // Phase 170: the game window may also draw CJK text with an installed system font.
    if opts.snapshot.is_none() {
        crate::ui_kit::glyphs::enable_system_fallback();
    }
    let mut state = MenuState::new(game_dir, &opts)?;
    // Phase 92: clean profile -> first-run wizard; unusable game folder -> folder check.
    if opts.snapshot.is_none() && opts.screen == ScreenId::Main && opts.connect_lobby.is_none() {
        state.maybe_start_first_run();
    }

    if let Some(ref out_path) = opts.snapshot {
        let (w, h) = opts.size.unwrap_or(state.settings.resolution);
        if let Ok(spec) = std::env::var("FARUST_SNAPSHOT_PAD") {
            state.snapshot_pad(&spec);
        }
        if opts.type_text.is_some() || opts.preedit.is_some() {
            state.snapshot_type(
                w as f32,
                h as f32,
                opts.type_text.as_deref().unwrap_or(""),
                opts.preedit.as_deref(),
            )?;
        }
        let adapter = render_png(w, h, out_path, &state.fonts, &state.images, |c| state.draw(c))?;
        println!("menu snapshot ({:?}) {}x{} on {} -> {}", state.screen, w, h, adapter, out_path.display());
        return Ok(());
    }

    if opts.autostart
        && state.screen == ScreenId::Skirmish
        && let Some(ref mut lob) = state.lobby
        && let Ok(launch) = lob.launch()
    {
        let (mut session, map, meshes) =
            build_skirmish_from_menu(game_dir, &launch, state.ai_difficulty, state.game_options, &state.game_mode)?;
        let (w, h) = opts.size.unwrap_or(state.settings.resolution);
        session.muted = state.settings.master_volume == 0;
        return crate::play::run_play_window(Some(game_dir), session, map, meshes, w, h);
    }

    if opts.startup_probe == Some(StartupProbe::Headless) {
        let (w, h) = opts.size.unwrap_or(state.settings.resolution);
        let t_frame = Instant::now();
        let ui_scale = settings::ui_scale_for(w, h);
        let mut canvas = Canvas::new_scaled(w as f32, h as f32, ui_scale, &state.fonts, &state.images, None);
        state.draw(&mut canvas);
        let img = crate::ui_audit::rasterize(&canvas.batches, &state.fonts, &state.images, w, h);
        std::hint::black_box(img.pixels.first());
        let first_frame_ms = t_frame.elapsed().as_secs_f64() * 1000.0;
        let t = &state.startup_timings;
        let sample = crate::perf_budget::ColdStartSample {
            mode: "headless".into(),
            external_wall_ms: 0.0,
            process_total_ms: crate::process_start().elapsed().as_secs_f64() * 1000.0,
            settings_loc_ms: t.settings_loc_ms,
            fonts_ms: t.fonts_ms,
            images_ms: t.images_ms,
            scan_maps_ms: t.scan_maps_ms,
            state_other_ms: t.state_other_ms,
            replays_mods_ms: t.replays_mods_ms,
            window_gpu_ms: 0.0,
            first_frame_ms,
            peak_rss_kib: crate::perf_budget::peak_rss_kib(),
            screen: format!("{:?}", state.screen),
            adapter: "cpu-raster".into(),
            maps_found: state.map_count,
        };
        println!("{}", sample.to_json());
        return Ok(());
    }

    let size = opts.size.unwrap_or(state.settings.resolution);
    let t_ev = Instant::now();
    let event_loop = EventLoop::new().map_err(|e| format!("failed to create event loop: {e}"))?;
    let mut app = ShellApp {
        state,
        active: ActiveMode::Menu(None),
        size,
        init_err: None,
        hover: None,
        modifiers: ModifiersState::empty(),
        lmb_down: false,
        campaign_match: false,
        challenge_match: false,
        audio: MenuAudioSlot::Uninit,
        hover_widget: None,
        match_presence: crate::rendezvous::Presence::Playing,
        ime_on: false,
        last_typed: None,
        tip_wait: false,
        pad: MenuPad::default(),
        startup_probe_window: opts.startup_probe == Some(StartupProbe::Window),
        ev_loop_create_ms: t_ev.elapsed().as_secs_f64() * 1000.0,
    };
    event_loop.run_app(&mut app).map_err(|e| format!("menu event loop error: {e}"))?;
    if let Some(err) = app.init_err {
        return Err(err);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// State model (all 5 screens + network lobby)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ReplayItem {
    path: PathBuf,
    thumb_key: String,
    entry: VaultEntry,
}

#[derive(Debug, Clone)]
struct ModListItem {
    spec: String,
    loaded: Option<crate::mods::Mod>,
    error: Option<String>,
    dir: Option<PathBuf>,
    blueprint_ids: Vec<String>,
    enabled: bool,
}

enum MpSession {
    None,
    Host(Box<NetLobbyHost>),
    Client(Box<NetLobbyClient>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusField {
    None,
    MpHostAddr,
    MpRendezvous,
    MpJoinAddr,
    MpChat,
    OptPlayerName,
    OptLastHost,
    /// Phase 93: Options -> Network / Interface text rows.
    OptRendezvous,
    OptTelemetryUrl,
    OptMapsDir,
    OptModsDir,
    ReplaySearch,
    /// Phase 171: skirmish map-browser search.
    LobbySearch,
    ReplayDownloadCode,
    ProfileName,
    /// Phase 85: lobby password (hub: host sets / join presents; browser: join).
    MpPassword,
    /// Phase 85: lobby browser map filter.
    BrowserMap,
    /// Phase 87: mod browser search text.
    ModSearch,
    /// Phase 106: name typed into ADD FRIEND.
    FriendName,
    /// Phase 107: broadcast code typed on WATCH LIVE.
    WatchCode,
    /// Phase 174: Keys screen search.
    KeySearch,
    /// Phase 113: address typed on COMMUNITY SERVERS.
    ServerAddr,
    /// Phase 265: search typed in the Options sidebar.
    OptSearch,
    /// SEB-65: tournament create form (name, maps) and the forfeit/caster name.
    TournCreateName,
    TournCreateMaps,
    TournPlayerName,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    // Main menu
    Go(ScreenId),
    Quit,
    /// Phase 39: launch the built-in tutorial mission.
    StartTutorial,
    /// Phase 67/129 campaign shell: track tab, operation row, difficulty, briefing, start, back.
    CampaignTrack(crate::campaign::CampaignTrack),
    CampaignSelect(usize),
    CampaignDifficulty,
    CampaignBriefing,
    CampaignStart,
    CampaignBack,
    /// SEB-45: scroll the operation list (rows beyond the visible ones are reachable now).
    CampaignScroll(i32),
    /// Phase 70: host the briefed operation as a 2-player co-op lobby.
    CampaignHostCoop,
    /// Phase 104: challenge list row, play, watch the scripted solution, retry, back.
    ChallengeSelect(usize),
    ChallengePlay,
    ChallengeWatch,
    ChallengeRetry,
    ChallengeBack,
    /// Phase 128: faction select screen (open from Main/Skirmish, row select, pick, tutorial, back).
    OpenFactions(ScreenId),
    /// #111: open the selected map in the map editor.
    EditMap,
    FactionSelect(usize),
    FactionChooseForSkirmish,
    FactionPlayTutorial,
    FactionBack,
    // Skirmish extras
    Skirmish(LobbyAction),
    CycleAiDiff,
    /// Phase 103: game mode (victory variants, king of the hill, survival, mod modes).
    CycleMode,
    CycleUnitCap,
    /// Phase 103: share condition.
    CycleShare,
    /// Phase 197: economy-rank option.
    CycleEcoRanks,
    /// Phase 277: income multiplier cyclers (x1..x4) of the skirmish setup.
    CycleMassIncome,
    CycleEnergyIncome,
    // Multiplayer Hub
    Focus(FocusField),
    ToggleMpUseCode,
    HostLobby,
    JoinLobby,
    BackToMain,
    // Active MP lobby
    LeaveMpLobby,
    MpCopyInviteCode,
    MpHostNextMap,
    MpHostPrevMap,
    MpHostSeedRandom,
    /// Phase 103: host game options (mode, unit cap, share condition).
    MpHostCycleMode,
    MpHostCycleUnitCap,
    MpHostCycleShare,
    /// Phase 197: economy-rank option.
    MpHostCycleEcoRanks,
    MpHostMoveSlot(usize),
    MpHostCycleKind(usize),
    MpHostCycleAi(usize),
    MpHostTeamPreset,
    MpHostCycleColor(usize),
    MpHostCycleFaction(usize),
    MpHostCycleTeam(usize),
    MpHostKick(u8),
    MpClientToggleReady,
    MpClientCycleFaction,
    /// SEB-64: a joining client broadcasts its match (same fixed settings as the host toggle).
    ToggleMpClientBroadcast,
    MpSendChat,
    MpStartMatch,
    // Phase 85 lobby II (room)
    MpHostBan(u8),
    MpHostSilence(u8),
    MpMutePeer(u8),
    /// Phase 110: open the report line for this peer.
    MpReportPeer(u8),
    MpVoteMap,
    MpVoteMod(usize),
    MpBalance,
    MpAutoBalance,
    MpApplyVotes,
    MpTogglePublic,
    // Phase 85 lobby browser
    BrowserRefresh,
    BrowserMode,
    BrowserFree,
    BrowserRating,
    BrowserMods,
    BrowserPassword,
    BrowserSelect(usize),
    BrowserJoin,
    // Phase 87 mod browser
    ModBrowserRefresh,
    ModBrowserSort,
    ModBrowserPage(i8),
    ModBrowserSelect(usize),
    ModBrowserInstall,
    // Phase 86 Steam
    SteamTogglePublic,
    SteamHost,
    SteamRefresh,
    SteamSelect(usize),
    SteamJoin,
    SteamInviteDialog,
    SteamInvite(usize),
    /// Phase 137: the NEMESIS screen's widgets.
    Nemesis(nemesis_screen::NemAct),
    // Phase 96 patch notes / update notice
    PatchNotesScroll(i32),
    OpenReleasePage,
    /// Main-menu update notice: download the newer build (asked for, never automatic) / not now.
    UpdateInstall,
    UpdateDismiss,
    // Replays
    SelectReplay(usize),
    VerifyReplay,
    /// Phase 105: open the AI coach Analysis screen for the selected replay.
    AnalyzeReplay,
    WatchReplay,
    WatchReplayBookmark(usize),
    RefreshReplays,
    ClearReplaySearch,
    ShareReplay,
    /// Phase 109: create & save a shareable `farust://clip/...` link in the replay vault.
    CreateClipLink,
    DownloadReplay,
    // Phase 147 playtest reports
    PlaytestSelect(usize),
    PlaytestOpen(usize),
    PlaytestToggleClosed(usize),
    PlaytestDelete(usize),
    // Phase 105 Analysis screen
    AnalysisPlayer(usize),
    AnalysisSeries(crate::coach::CoachSeries),
    AnalysisTab(analysis_screen::AnalysisTab),
    AnalysisFinding(usize),
    AnalysisDetailRow(usize),
    AnalysisScroll(i32),
    AnalysisWatch,
    AnalysisBack,
    // Phase 51 Mod Manager
    SelectMod(usize),
    ToggleMod(usize),
    ToggleSelectedMod,
    DisableAllMods,
    RefreshMods,
    // Options (Phase 93: one action per row / tab)
    Opt(options_screen::OptRow),
    OptTab(options_screen::OptTab),
    SaveOptions,
    ResetOptions,
    // Phase 23 key bindings
    /// Start capturing a key for row `i` of [`crate::keymap::actions`].
    KeyRow(usize),
    /// Phase 174: reset the shown section (all sections on the "All" tab).
    KeysReset,
    KeysBack,
    /// Phase 174 Keys screen II: context tab (`0` = all, else `KeyGroup::ALL[i - 1]`),
    /// "conflicts only" filter, preset dropdown.
    KeysGroup(u8),
    KeysConflicts,
    KeysPreset,
    /// Phase 106: FRIENDS page clicks.
    Friends(friends_screen::FriendAct),
    /// Phase 107: WATCH LIVE page clicks.
    Watch(watch_live_screen::WatchAct),
    /// Phase 107: hub host panel: broadcast the hosted match / its minimum broadcast delay.
    ToggleMpBroadcast,
    CycleMpBroadcastMinDelay,
    /// Phase 108: TOURNAMENTS page clicks.
    Tournaments(tournament_screen::TournAct),
    /// Phase 113: COMMUNITY SERVERS page clicks.
    Servers(servers_screen::ServersAct),
    // Phase 84 profile page
    ProfileRefresh,
    ProfileMode,
    ProfileOpt,
    ProfileExport,
    ProfileStats,
    ProfileQueue,
    // Phase 92 first-run wizard
    RunFirstRun,
    FrNext,
    FrBack,
    FrSkip,
    FrBrowse,
    FrNative,
    FrRecheck,
    FrUseSuggested,
    FrPickFound(usize),
    FrBrowser(crate::ui_kit::DirBrowserAction),
    FrBrowserUse,
    FrPreset(usize),
    FrLanguage(usize),
    /// Phase 96: first-run "check for new versions" toggle.
    FrUpdateCheck,
    FrTutorial,
    FrSkirmish,
    FrCampaign,
    FrMainMenu,
    /// Phase 170: row `i` of the open dropdown, button `i` of the open dialog, a Replays
    /// table header column.
    DropItem(usize),
    DialogButton(usize),
    ReplaySort(usize),
    /// Phase 111: key `i` of the on-screen keyboard; pad button `i` on the Key bindings
    /// screen's Gamepad tab.
    OskKey(u16),
    PadRow(u8),
    /// Phase 169: main-menu hubs, Continue, side panel.
    Shell(shell::ShellAct),
}

struct MenuState {
    game_dir: PathBuf,
    screen: ScreenId,
    settings: Settings,
    draft: Settings,
    fonts: Fonts,
    images: ImageStore,
    lobby: Option<LobbyState>,
    ai_difficulty: Difficulty,
    mp_preset_idx: usize,
    game_options: GameOptions,
    /// Phase 103: the skirmish game mode and every mode offered (built-in, mods, user).
    game_mode: crate::game_mode::GameMode,
    modes: Vec<crate::game_mode::GameMode>,
    vault_dir: PathBuf,
    vault_index: VaultIndex,
    vault_clips: crate::clip::link::ClipStore,
    replays: Vec<ReplayItem>,
    replay_search: String,
    replay_download_code: String,
    replay_selected: usize,
    replay_scroll: usize,
    /// Phase 51 Mod Manager screen state.
    mods_items: Vec<ModListItem>,
    mods_conflicts: Vec<crate::mods::ModConflict>,
    mods_selected: usize,
    mods_scroll: usize,
    /// Phase 23 Keys screen: action being rebound (`add` = keep existing chords).
    keys_capture: Option<(crate::keymap::Action, bool)>,
    keys_scroll: usize,
    /// Phase 174 Keys screen II: search text, context tab (`0` = all), conflicts filter.
    keys_search: String,
    keys_group: u8,
    keys_conflicts_only: bool,
    /// Shift held at the last click (Shift+click adds an alternative binding).
    shift_held: bool,
    mp_session: MpSession,
    /// SEB-45: the host's START handshake + map/mod sync runs on this worker (the room stays
    /// responsive and shows per-peer progress) instead of blocking the UI thread.
    host_launch: Option<HostLaunchWork>,
    /// SEB-45: first visible operation row on the Campaign screen.
    campaign_scroll: usize,
    mp_host_addr: String,
    mp_rendezvous: String,
    mp_use_code: bool,
    mp_join_addr: String,
    mp_chat_input: String,
    mp_map_idx: usize,
    snapshot_mode: bool,
    focus: FocusField,
    status: String,
    status_err: bool,
    map_count: usize,
    /// Phase 67: campaign shell state machine + progress file.
    campaign: crate::campaign::CampaignFlow,
    /// Phase 129: active campaign track tab on the Campaign screen.
    campaign_track: crate::campaign::CampaignTrack,
    /// Phase 67: briefing map markers for `(operation id, view)`.
    campaign_view: Option<(String, crate::campaign::BriefingView)>,
    /// Phase 84: profile page (fetched from the rendezvous on a worker thread).
    profile: profile_screen::ProfilePage,
    /// Phase 106: friends / party session (stays signed in across screens).
    friends: friends_screen::FriendsPage,
    /// Phase 107: WATCH LIVE list and the feed being opened.
    watch: watch_live_screen::WatchLivePage,
    /// Phase 107: hosting from the hub broadcasts the match (listed, handoff on migration).
    mp_broadcast: bool,
    /// Phase 107: index into [`BROADCAST_MIN_DELAYS`] (the hosted match's minimum delay).
    mp_broadcast_min: usize,
    /// SEB-64: joining from the lobby broadcasts the match (listed, handoff on migration).
    mp_client_broadcast: bool,
    /// Phase 108: tournaments listing (fetched from the rendezvous on a worker thread).
    tournaments: tournament_screen::TournamentsPage,
    /// Phase 113: community rendezvous servers and their probe results.
    servers: servers_screen::ServersPage,
    /// Phase 85: lobby password typed on the hub / browser.
    mp_password: String,
    /// Phase 85: client-side chat mute list (persisted).
    mutes: crate::lobby_ii::MuteList,
    /// Phase 85: public lobby browser.
    browser: lobby_ii_screens::BrowserPage,
    /// Phase 87: mod index browser.
    mod_browser: mod_browser_screen::ModBrowserPage,
    /// Phase 92: first-run wizard.
    first_run: first_run_screens::FirstRunState,
    /// Phase 93: Options tabs, live preview and the "Detect best settings" benchmark.
    options: options_screen::OptionsState,
    /// Where Options / the wizard save `settings.ini` (`None` in unit tests).
    settings_file: Option<PathBuf>,
    /// #111: the running map editor.
    map_editor: Option<std::process::Child>,
    /// Phase 96: update check, patch notes scroll and the legacy replay worker.
    update: patch_notes_screen::UpdatePage,
    /// Phase 86: Steam lobbies / friends / presence (feature `steam`).
    steam: steam_screen::SteamUi,
    /// Phase 104: challenge / achievement screens.
    challenges: challenge_screens::ChallengePage,
    /// Phase 105: post-game AI coach analysis screen.
    analysis: analysis_screen::AnalysisPage,
    /// Phase 137: NEMESIS screen (learning settings, privacy, post-game report).
    nemesis: nemesis_screen::NemesisPage,
    /// Phase 147: cached playtest reports (refreshed on navigation).
    playtest_reports: Vec<crate::playtest::Report>,
    playtest_selected: usize,
    /// Phase 128: faction select screen state.
    factions: faction_select_screen::FactionSelectPage,
    /// Phase 168: keyboard focus ring over [`MenuState::widgets`] (Tab / arrows / Enter).
    kb_focus: crate::ui_kit::Focus<Action>,
    /// Phase 168: F9 playtest note box in the menus (`Some` while it is open).
    menu_report: crate::playtest::PlaytestState,
    /// Phase 170: dropdown, dialog, text editing, tooltip and table sort state.
    kit: widget_glue::KitState,
    /// Phase 169: screen stack, open hub, transitions, Continue sources, backdrop render.
    nav: shell::Nav,
    /// Phase 175b: menu motion state (press / hub / overlay / scroll easing).
    motion: std::cell::RefCell<crate::menu_motion::MenuMotion>,
    /// Phase 169: menu sound queued by the last input (the window plays it).
    cue: Option<&'static str>,
    /// Phase 120: stage-by-stage cold-start timings recorded during `MenuState::new`.
    startup_timings: StartupTimings,
}

impl MenuState {
    /// Reloads the interface fonts when the active settings ask for another typeface
    /// (`ui_font`, or the theme: Classic always asks for the FA fonts). `true` when they
    /// were reloaded (the window then rebuilds its glyph atlas).
    pub(crate) fn sync_fonts(&mut self) -> bool {
        let want = settings::ui_font();
        if self.fonts.requested() == want {
            return false;
        }
        self.fonts = Fonts::load_with(&self.game_dir, want);
        true
    }

    fn new(game_dir: &Path, opts: &MenuOptions) -> Result<Self, String> {
        let mut timings = StartupTimings::default();
        let t_stage = Instant::now();
        #[cfg(not(test))]
        let settings = if opts.hermetic {
            // Active too: `mods::enabled_specs` and other readers fall back to the file
            // when no settings are active.
            settings::set_active(Some(Settings::default()));
            Settings::default()
        } else {
            let s = settings::settings_path().map(|p| settings::load_upgrading(&p)).unwrap_or_default();
            settings::set_active(Some(s.clone()));
            s
        };
        // Tests never read the user's settings, hermetic or not.
        #[cfg(test)]
        let settings = {
            let _ = opts.hermetic;
            Settings::default()
        };

        #[cfg(not(test))]
        crate::loc::init(game_dir);
        timings.settings_loc_ms = t_stage.elapsed().as_secs_f64() * 1000.0;

        let t_stage = Instant::now();
        let fonts = Fonts::load(game_dir);
        timings.fonts_ms = t_stage.elapsed().as_secs_f64() * 1000.0;

        let t_stage = Instant::now();
        let images = first_run_screens::load_menu_images(game_dir);
        timings.images_ms = t_stage.elapsed().as_secs_f64() * 1000.0;

        let t_stage = Instant::now();
        let seed = opts.seed.unwrap_or(crate::sim::DEFAULT_SEED);
        let initial_map = opts.initial_map.as_deref().unwrap_or("SCMP_001");
        let lobby = lobby::scan_maps(game_dir).ok().map(|maps| {
            let mut l = LobbyState::with_maps(
                game_dir,
                maps,
                initial_map,
                seed,
                &settings.player_name,
                settings.default_faction,
            );
            // Phase 171: restore last setup, favourites and recents on open.
            l.favourites = settings.favourite_maps.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
            for part in settings.recent_maps.split(',').filter(|s| !s.contains('=')) {
                let _ = part;
            }
            for part in settings.recent_maps.split(',') {
                if let Some((id, ts)) = part.rsplit_once('=')
                    && let (Some(m), Ok(ts)) =
                        (l.maps.iter_mut().find(|m| m.id.eq_ignore_ascii_case(id)), ts.parse::<u64>())
                {
                    m.meta.last_played = ts;
                }
            }
            if let Some(saved) = crate::lobby::SavedSetup::decode(&settings.last_skirmish) {
                l.apply_saved(&saved);
            }
            l
        });
        timings.scan_maps_ms = t_stage.elapsed().as_secs_f64() * 1000.0;
        let t_other = Instant::now();
        let map_count = lobby.as_ref().map(|l| l.maps.len()).unwrap_or(0);
        let vault_dir = vault::default_vault_dir();
        let rendezvous = settings::effective_rendezvous(Some(&settings));

        let mut st = Self {
            game_dir: game_dir.to_path_buf(),
            screen: opts.screen,
            settings: settings.clone(),
            draft: settings.clone(),
            fonts,
            images,
            lobby,
            ai_difficulty: Difficulty::Normal,
            mp_preset_idx: 0,
            // Phase 197: the skirmish lobby defaults economy ranks on.
            game_options: GameOptions { eco_ranks: true, ..Default::default() },
            game_mode: crate::game_mode::builtin_modes().remove(0),
            modes: crate::game_mode::all_modes().0,
            vault_dir,
            vault_index: VaultIndex::default(),
            vault_clips: crate::clip::link::ClipStore::default(),
            replays: Vec::new(),
            replay_search: String::new(),
            replay_download_code: String::new(),
            replay_selected: 0,
            replay_scroll: 0,
            mods_items: Vec::new(),
            mods_conflicts: Vec::new(),
            mods_selected: 0,
            mods_scroll: 0,
            keys_capture: None,
            keys_scroll: 0,
            keys_search: String::new(),
            keys_group: 0,
            keys_conflicts_only: false,
            shift_held: false,
            mp_session: MpSession::None,
            host_launch: None,
            campaign_scroll: 0,
            mp_host_addr: "0.0.0.0:15000".to_string(),
            mp_rendezvous: rendezvous,
            mp_use_code: true,
            mp_join_addr: settings.last_host.clone(),
            mp_chat_input: String::new(),
            mp_map_idx: 0,
            snapshot_mode: opts.snapshot.is_some(),
            focus: FocusField::None,
            status: "Ready".to_string(),
            status_err: false,
            map_count,
            campaign: crate::campaign::CampaignFlow::new(
                // Phase 88/129: Forged Alliance + Convergence campaigns (+ custom missions outside tests).
                if cfg!(test) { crate::campaign::all_builtin_operations() } else { crate::campaign::all_operations() },
                if cfg!(test) { None } else { Some(crate::campaign::default_progress_path()) },
            ),
            campaign_track: crate::campaign::CampaignTrack::ForgedAlliance,
            campaign_view: None,
            profile: profile_screen::ProfilePage::new(&settings.player_name),
            friends: friends_screen::FriendsPage::new(),
            watch: watch_live_screen::WatchLivePage::new(),
            mp_broadcast: false,
            mp_broadcast_min: 2,
            mp_client_broadcast: false,
            tournaments: tournament_screen::TournamentsPage::new(),
            servers: servers_screen::ServersPage::new(),
            mp_password: String::new(),
            mutes: if cfg!(test) {
                crate::lobby_ii::MuteList::in_memory()
            } else {
                crate::lobby_ii::MuteList::load_default()
            },
            browser: lobby_ii_screens::BrowserPage::new(),
            mod_browser: mod_browser_screen::ModBrowserPage::new(if cfg!(test) {
                std::env::temp_dir().join("farust-menu-test-no-mods")
            } else {
                crate::mods::mods_dir()
            }),
            first_run: first_run_screens::FirstRunState::new(game_dir),
            options: options_screen::OptionsState::default(),
            settings_file: if cfg!(test) { None } else { settings::settings_path() },
            map_editor: None,
            update: patch_notes_screen::UpdatePage::default(),
            steam: steam_screen::SteamUi::default(),
            challenges: challenge_screens::ChallengePage::new(&settings.player_name, !cfg!(test)),
            analysis: analysis_screen::AnalysisPage::default(),
            nemesis: nemesis_screen::NemesisPage::default(),
            playtest_reports: crate::playtest::list_reports(&crate::playtest::playtest_dir()),
            playtest_selected: 0,
            factions: faction_select_screen::FactionSelectPage::new(),
            kb_focus: Default::default(),
            menu_report: Default::default(),
            kit: Default::default(),
            nav: Default::default(),
            motion: Default::default(),
            cue: None,
            startup_timings: timings,
        };
        st.startup_timings.state_other_ms = t_other.elapsed().as_secs_f64() * 1000.0;
        // Phase 96: opt-in update check on a background thread (never blocks startup).
        if opts.snapshot.is_none() {
            // An update the player confirmed last session is applied before anything else.
            if !cfg!(test)
                && let Some(r) = crate::launcher::apply_staged_update()
            {
                match r {
                    Ok(m) => st.set_status(m, false),
                    Err(e) => st.set_status(e, true),
                }
            }
            st.update.start(settings::update_check());
            crate::telemetry::spawn_flush_if_enabled();
        }
        match st.screen {
            ScreenId::Playtest | ScreenId::Nemesis => st.navigate(st.screen),
            ScreenId::Factions => st.navigate(st.screen),
            ScreenId::Challenges | ScreenId::Achievements | ScreenId::ChallengeResult => st.navigate(st.screen),
            ScreenId::Analysis => {
                if let Some(ref rp) = opts.replay {
                    if opts.snapshot.is_some() {
                        match analysis_screen::analyze_replay_sync(game_dir, rp) {
                            Ok((rep, report)) => st.analysis.set_ready(Some(rep), Vec::new(), report, None),
                            Err(e) => {
                                st.analysis.view = analysis_screen::AnalysisView::Error(e.clone());
                                st.set_status(e, true);
                            }
                        }
                    } else {
                        match Replay::load(rp) {
                            Ok(rep) => {
                                st.analysis.start_async(game_dir.to_path_buf(), rep, Vec::new(), None, ScreenId::Main)
                            }
                            Err(e) => {
                                st.analysis.view = analysis_screen::AnalysisView::Error(e.clone());
                                st.set_status(e, true);
                            }
                        }
                    }
                }
            }
            ScreenId::Briefing => st.navigate(ScreenId::Briefing),
            ScreenId::Campaign => st.navigate(ScreenId::Campaign),
            ScreenId::Profile => {
                st.navigate(ScreenId::Profile);
                // A snapshot has no event loop: wait for the fetch (bounded by its timeouts).
                let t0 = Instant::now();
                while st.snapshot_mode && st.profile.busy() && t0.elapsed() < Duration::from_secs(15) {
                    st.poll_profile();
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            ScreenId::FirstRun(step) => {
                // `--screen first-run-*`: open the wizard and walk to that page.
                st.start_first_run(true);
                let path: &[FirstRunStep] = match step {
                    FirstRunStep::Install => &[],
                    FirstRunStep::Browse => &[FirstRunStep::Browse],
                    FirstRunStep::Hardware => &[FirstRunStep::Hardware],
                    FirstRunStep::Language => &[FirstRunStep::Hardware, FirstRunStep::Language],
                    FirstRunStep::Start => &[FirstRunStep::Hardware, FirstRunStep::Language, FirstRunStep::Start],
                };
                for s in path {
                    st.first_run_go(*s);
                }
            }
            ScreenId::Options => {
                st.navigate(ScreenId::Options);
                if let Some(t) = opts.options_tab {
                    st.options.tab = t;
                }
            }
            ScreenId::WatchLive => {
                st.navigate(ScreenId::WatchLive);
                // A snapshot has no event loop: wait for the list (bounded by its timeouts).
                let t0 = Instant::now();
                while st.snapshot_mode && st.watch.busy() && t0.elapsed() < Duration::from_secs(15) {
                    st.poll_watch();
                    std::thread::sleep(Duration::from_millis(20));
                }
                if st.snapshot_mode && !st.watch.rows.is_empty() {
                    st.watch_click(watch_live_screen::WatchAct::Row(0));
                }
            }
            ScreenId::ModBrowser => {
                st.navigate(ScreenId::ModBrowser);
                let t0 = Instant::now();
                while st.snapshot_mode && st.mod_browser.busy() && t0.elapsed() < Duration::from_secs(15) {
                    st.poll_mod_browser();
                    std::thread::sleep(Duration::from_millis(20));
                }
                if st.snapshot_mode && !st.mod_browser.page.entries.is_empty() {
                    st.mod_browser_click(Action::ModBrowserSelect(0));
                }
            }
            _ => {}
        }
        let t_rm = Instant::now();
        #[cfg(not(test))]
        {
            st.refresh_replays(opts.screen == ScreenId::Replays);
            st.refresh_mods();
        }
        // Phase 169: what Continue offers, the battle backdrop (cached render or a worker).
        st.refresh_continue();
        if st.screen == ScreenId::Main {
            st.nav.hub = opts.hub;
        }
        st.seed_nav_stack();
        st.ensure_battle_backdrop();
        st.ensure_lobby_preview_image();
        st.startup_timings.replays_mods_ms = t_rm.elapsed().as_secs_f64() * 1000.0;
        if let Some(lobby) = opts.connect_lobby.as_deref().and_then(crate::steam_net::parse_connect_string) {
            // Phase 86: `+connect_lobby <Steam lobby id>` (Steam launch / invite).
            st.join_steam_lobby(lobby);
            if crate::steam_net::global().is_none() {
                st.screen = ScreenId::Multiplayer;
            }
        } else if let Some(ref target) = opts.connect_lobby {
            st.mp_join_addr = target.clone();
            if let Err(e) = st.start_join_lobby() {
                st.screen = ScreenId::Multiplayer;
                st.set_status(e, true);
            }
        } else if st.screen == ScreenId::MpLobby {
            let bind_addr = if opts.snapshot.is_some() { "127.0.0.1:0" } else { &st.mp_host_addr.clone() };
            if let Err(e) = st.start_host_lobby(bind_addr) {
                st.status = e;
                st.status_err = true;
            }
        }
        Ok(st)
    }

    fn set_status(&mut self, msg: impl Into<String>, err: bool) {
        self.status = msg.into();
        self.status_err = err;
    }

    fn ensure_lobby_preview_image(&mut self) {
        if let Some(ref lob) = self.lobby {
            let id = lob.map().id.clone();
            let key = lobby::preview_image_name(&id);
            if !self.images.contains(&key)
                && let Some(pv) = lob.preview()
                && let Some(ref img) = pv.image
            {
                self.images.insert(&key, img.clone());
            }
        }
        let mp_id = match &self.mp_session {
            MpSession::Host(h) => Some(h.state.map_id.clone()),
            MpSession::Client(c) => c.state.as_ref().map(|s| s.map_id.clone()),
            MpSession::None => None,
        };
        if let Some(id) = mp_id {
            let key = lobby::preview_image_name(&id);
            if !self.images.contains(&key) {
                let pv = lobby::load_preview(&self.game_dir, &id);
                if let Some(img) = pv.image {
                    self.images.insert(&key, img);
                }
            }
        }
    }

    fn available_maps(&self) -> Vec<LobbyMap> {
        self.lobby.as_ref().map(|l| l.maps.clone()).unwrap_or_else(|| {
            vec![LobbyMap {
                id: "SCMP_001".into(),
                name: "Burial Mounds".into(),
                size: (256, 256),
                armies: 2,
                meta: Default::default(),
            }]
        })
    }

    fn start_host_lobby(&mut self, addr: &str) -> Result<(), String> {
        let maps = self.available_maps();
        let idx = self.mp_map_idx % maps.len();
        let m = &maps[idx];
        let seed = self.lobby.as_ref().map(|l| l.seed).unwrap_or(crate::sim::DEFAULT_SEED);
        let st = NetLobbyState::new(
            &m.id,
            &m.name,
            m.armies,
            seed,
            m.armies.clamp(2, 8) as u8,
            &self.settings.player_name,
            self.settings.default_faction as u8,
        );
        self.open_host_lobby(addr, st)
    }

    /// Phase 70: CAMPAIGN → BRIEFING → HOST CO-OP: a 2-seat lobby for the briefed operation
    /// at its difficulty (partner joins with the invite code or address like any lobby).
    pub(crate) fn start_coop_lobby(&mut self) -> Result<(), String> {
        let op = self.campaign.op().ok_or("no operation selected")?;
        if self.campaign.stage != crate::campaign::Stage::Briefing {
            return Err("open the operation's briefing first".into());
        }
        let coop = crate::net_lobby::CoopLobby {
            op_id: op.id.clone(),
            title: op.title().to_string(),
            difficulty: self.campaign.difficulty(),
        };
        let map_id = op.mission.map.clone();
        let seed = self.lobby.as_ref().map(|l| l.seed).unwrap_or(crate::sim::DEFAULT_SEED);
        let st = NetLobbyState::new_coop(coop, &map_id, 2, seed, &self.settings.player_name, 0);
        let addr = self.mp_host_addr.clone();
        self.open_host_lobby(&addr, st)
    }

    /// Phase 88: identifies the host lobby's current map (content hash, size, folder) so peers
    /// without it receive it at START (no-op when the map cannot be found / hashed).
    pub(crate) fn identify_host_map(&mut self) {
        let MpSession::Host(host) = &mut self.mp_session else {
            return;
        };
        match crate::map_pack::local_identity(&self.game_dir, &host.state.map_id) {
            Ok((_, dir, d)) => host.edit(|s| {
                s.set_map_identity(d.hash, d.bytes, Some(dir));
                Vec::new()
            }),
            Err(e) => {
                if !cfg!(test) {
                    eprintln!("lobby: map {} not identified for map sync: {e}", host.state.map_id);
                }
                host.edit(|s| {
                    s.set_map_identity(0, 0, None);
                    Vec::new()
                });
            }
        }
    }

    fn open_host_lobby(&mut self, addr: &str, mut st: NetLobbyState) -> Result<(), String> {
        // Phase 88: maps beyond the stock set are offered for the vote (peers may lack them).
        if st.coop.is_none() {
            st.map_pool = crate::lobby::pool_maps(&self.game_dir)
                .into_iter()
                .take(crate::net_lobby::MAX_MAP_POOL)
                .map(|m| crate::net_lobby::PoolMap { id: m.id, name: m.name, armies: m.armies.min(255) as u8 })
                .collect();
        }
        // Phase 157: peers whose FA data differs from this install are named before START.
        #[cfg(not(test))]
        {
            st.sim_data = crate::sim_data::fingerprint(&self.game_dir);
        }
        // SEB-15: a `udp://` prefix on the bind address selects the UDP pre-game handshake.
        let (udp, bind_addr) = split_lobby_transport(addr);
        let mut host = if udp { NetLobbyHost::bind_udp(&bind_addr, st)? } else { NetLobbyHost::bind(addr, st)? };
        self.mp_host_addr = host.local_addr.to_string();
        // Phase 85: password, persistent ban list, installed mods offered for the vote.
        if !self.mp_password.trim().is_empty() {
            host.set_password(Some(self.mp_password.trim()));
        }
        #[cfg(not(test))]
        {
            host.set_ban_list(crate::lobby_ii::BanList::load_default());
            let pool: Vec<crate::mods::Mod> = crate::mods::discover().into_iter().filter_map(|(_, m)| m.ok()).collect();
            if !pool.is_empty() {
                host.set_mod_pool(pool);
            }
        }
        let mut status_msg =
            crate::loc::tr("ui.mp.hosting_lobby", "Hosting lobby on {a}").replace("{a}", &self.mp_host_addr);
        if self.mp_use_code && (!self.snapshot_mode || std::env::var_os("FARUST_RENDEZVOUS").is_some()) {
            match host.register_invite(&self.mp_rendezvous, Duration::from_millis(250)) {
                Ok(code) => {
                    status_msg =
                        crate::loc::tr("ui.mp.hosting_code", "Hosting on {a} - Invite Code: {c} (listed in LOBBIES)")
                            .replace("{a}", &self.mp_host_addr)
                            .replace("{c}", &code);
                    // Phase 85: list publicly and rate the players (both via the rendezvous).
                    let _ = host.set_public(true);
                    host.fetch_ratings(&self.mp_rendezvous);
                }
                Err(_) => {
                    status_msg =
                        crate::loc::tr("ui.mp.hosting_direct", "Hosting on {a} (direct IP; rendezvous offline)")
                            .replace("{a}", &self.mp_host_addr)
                }
            }
        }
        self.mp_session = MpSession::Host(Box::new(host));
        self.identify_host_map();
        self.screen = ScreenId::MpLobby;
        self.focus = FocusField::MpChat;
        self.ensure_lobby_preview_image();
        self.set_status(status_msg, false);
        Ok(())
    }

    fn start_join_lobby(&mut self) -> Result<(), String> {
        let raw = self.mp_join_addr.trim().to_string();
        if crate::rendezvous::looks_like_code(&raw) {
            let code = crate::rendezvous::normalize_code(&raw).ok_or_else(|| format!("invalid invite code '{raw}'"))?;
            let rv = if !self.mp_rendezvous.trim().is_empty() {
                self.mp_rendezvous.trim().to_string()
            } else {
                settings::effective_rendezvous(Some(&self.settings))
            };
            let client =
                NetLobbyClient::connect_code_with(&rv, &code, false, &self.settings.player_name, self.join_options());
            self.mp_session = MpSession::Client(Box::new(client));
            self.screen = ScreenId::MpLobby;
            self.focus = FocusField::MpChat;
            self.set_status(format!("Resolving invite code {code} via {rv}..."), false);
            return Ok(());
        }
        // SEB-15: a `udp://` prefix selects the UDP pre-game handshake.
        let (udp, bare) = split_lobby_transport(&raw);
        let addr = validate_host_addr(&bare)?;
        self.settings.last_host = addr.clone();
        self.draft.last_host = addr.clone();
        if let Some(path) = settings::settings_path() {
            let _ = self.settings.save_to(&path);
        }
        let client = if udp {
            NetLobbyClient::connect_udp_with(&addr, &self.settings.player_name, self.join_options())
        } else {
            NetLobbyClient::connect_with(&addr, &self.settings.player_name, self.join_options())
        };
        self.mp_session = MpSession::Client(Box::new(client));
        self.screen = ScreenId::MpLobby;
        self.focus = FocusField::MpChat;
        self.set_status(format!("Connecting to {addr}..."), false);
        Ok(())
    }

    fn close_mp_session(&mut self) {
        self.mp_session = MpSession::None;
        // SEB-45: abandoning a running launch drops its receiver; the worker serves its
        // peers to the end in the background and its result send fails silently.
        self.host_launch = None;
        self.mp_chat_input.clear();
        self.focus = FocusField::None;
    }

    fn refresh_replays(&mut self, full_index: bool) {
        let game_opt = self.game_dir.is_dir().then_some(self.game_dir.as_path());
        self.vault_index = VaultIndex::load_or_empty(&self.vault_dir);
        self.vault_clips = crate::clip::link::ClipStore::load_or_empty(&self.vault_dir);
        let _ = self.vault_index.sync(
            &self.vault_dir,
            game_opt,
            vault::SyncOptions { run_sim: full_index, generate_thumbs: full_index, force_rebuild: false },
        );
        self.kit.replay_sort = crate::ui_kit::SortSpec::load(&self.settings.table_sort, "replays")
            .filter(|s| s.column < widget_glue::REPLAY_COLUMNS)
            .unwrap_or(self.kit.replay_sort);
        self.apply_replay_filter();
        if full_index {
            self.ensure_replay_thumbnails();
        }
    }

    fn apply_replay_filter(&mut self) {
        let q = VaultQuery::parse(&self.replay_search);
        let selected_name = self.replays.get(self.replay_selected).map(|r| r.entry.file_name.clone());
        self.replays = self
            .vault_index
            .search(&q)
            .into_iter()
            .map(|e| ReplayItem {
                path: e.path_in(&self.vault_dir),
                thumb_key: format!("rthumb:{:016x}", e.content_hash),
                entry: e.clone(),
            })
            .collect();
        if let Some(name) = selected_name
            && let Some(pos) = self.replays.iter().position(|r| r.entry.file_name == name)
        {
            self.replay_selected = pos;
        } else if self.replay_selected >= self.replays.len() {
            self.replay_selected = 0;
        }
        let max_scroll = self.replays.len().saturating_sub(1);
        self.replay_scroll = self.replay_scroll.min(max_scroll);
        // Phase 170: in the order of the table's sort column.
        self.sort_replays();
    }

    fn ensure_replay_thumbnails(&mut self) {
        let game_opt = self.game_dir.is_dir().then_some(self.game_dir.as_path());
        for it in &self.replays {
            if self.images.contains(&it.thumb_key) {
                continue;
            }
            let loaded = it.entry.thumb_path_in(&self.vault_dir).and_then(|p| vault::load_rgba_png(&p).ok());
            let img = loaded.unwrap_or_else(|| {
                vault::render_thumbnail(
                    game_opt,
                    &it.entry.map_id,
                    &it.entry.setups(),
                    it.entry.winner.as_ref().and_then(|w| w.army_id()),
                    None,
                )
            });
            self.images.insert(&it.thumb_key, img);
        }
    }

    fn refresh_mods(&mut self) {
        let enabled_specs: Vec<String> = self.settings.mods.clone();
        let mut items: Vec<ModListItem> = Vec::new();
        let mut matched_specs: Vec<bool> = vec![false; enabled_specs.len()];

        for (dir, res) in crate::mods::discover() {
            let folder =
                dir.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| dir.display().to_string());
            match res {
                Ok(m) => {
                    let mut is_enabled = false;
                    for (si, sp) in enabled_specs.iter().enumerate() {
                        if sp.eq_ignore_ascii_case(&m.uid)
                            || sp.eq_ignore_ascii_case(&m.name)
                            || sp.eq_ignore_ascii_case(&folder)
                            || Path::new(sp) == dir.as_path()
                        {
                            is_enabled = true;
                            matched_specs[si] = true;
                        }
                    }
                    let (bp_ids, bp_err) = match m.blueprints() {
                        Ok(bps) => (bps.into_iter().map(|(id, _)| id).collect(), None),
                        Err(e) => (Vec::new(), Some(e)),
                    };
                    let spec = crate::mods::canonical_spec_for(&m, &m.uid);
                    items.push(ModListItem {
                        spec,
                        loaded: Some(m),
                        error: bp_err,
                        dir: Some(dir),
                        blueprint_ids: bp_ids,
                        enabled: is_enabled,
                    });
                }
                Err(e) => {
                    let mut is_enabled = false;
                    for (si, sp) in enabled_specs.iter().enumerate() {
                        if sp.eq_ignore_ascii_case(&folder) || Path::new(sp) == dir.as_path() {
                            is_enabled = true;
                            matched_specs[si] = true;
                        }
                    }
                    items.push(ModListItem {
                        spec: folder,
                        loaded: None,
                        error: Some(e),
                        dir: Some(dir),
                        blueprint_ids: Vec::new(),
                        enabled: is_enabled,
                    });
                }
            }
        }

        // Also include any enabled specs outside mods_dir (external dirs or missing mods).
        for (si, sp) in enabled_specs.iter().enumerate() {
            if matched_specs[si] {
                continue;
            }
            match crate::mods::resolve(sp) {
                Ok(m) => {
                    let (bp_ids, bp_err) = match m.blueprints() {
                        Ok(bps) => (bps.into_iter().map(|(id, _)| id).collect(), None),
                        Err(e) => (Vec::new(), Some(e)),
                    };
                    let dir = m.dir.clone();
                    // Phase 191: the bundled package is stored by uid from now on (a path
                    // into one checkout breaks once that folder is gone).
                    let spec = if crate::mods::is_bundled(&m) { m.uid.clone() } else { sp.clone() };
                    items.push(ModListItem {
                        spec,
                        loaded: Some(m),
                        error: bp_err,
                        dir,
                        blueprint_ids: bp_ids,
                        enabled: true,
                    });
                }
                Err(e) => {
                    items.push(ModListItem {
                        spec: sp.clone(),
                        loaded: None,
                        error: Some(e),
                        dir: None,
                        blueprint_ids: Vec::new(),
                        enabled: true,
                    });
                }
            }
        }

        self.mods_items = items;
        if self.mods_selected >= self.mods_items.len() {
            self.mods_selected = 0;
        }
        self.mods_scroll = self.mods_scroll.min(self.mods_items.len().saturating_sub(1));
        self.recompute_mod_conflicts();
    }

    fn recompute_mod_conflicts(&mut self) {
        let mut conflicts = Vec::new();
        let mut enabled_loaded = Vec::new();
        for it in &self.mods_items {
            if !it.enabled {
                continue;
            }
            if let Some(ref e) = it.error {
                let label = it.loaded.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| it.spec.clone());
                conflicts.push(crate::mods::ModConflict::LoadError { spec: label, error: e.clone() });
            } else if let Some(ref m) = it.loaded {
                enabled_loaded.push(m.clone());
            }
        }
        conflicts.extend(crate::mods::detect_conflicts(&enabled_loaded));
        self.mods_conflicts = conflicts;
    }

    fn persist_mods_selection(&mut self) {
        let specs: Vec<String> = self.mods_items.iter().filter(|it| it.enabled).map(|it| it.spec.clone()).collect();
        self.settings.mods = specs.clone();
        self.draft.mods = specs.clone();
        #[cfg(not(test))]
        {
            if let Some(p) = settings::settings_path()
                && let Err(e) = self.settings.save_to(&p)
            {
                self.set_status(format!("Failed to save settings.ini: {e}"), true);
                return;
            }
            settings::set_active(Some(self.settings.clone()));
            crate::mods::set_runtime_enabled(specs);
        }
        self.recompute_mod_conflicts();
        let enabled_n = self.settings.mods.len();
        if self.mods_conflicts.is_empty() {
            self.set_status(format!("{enabled_n} mod(s) enabled (saved to settings.ini)"), false);
        } else {
            self.set_status(
                format!("{enabled_n} mod(s) enabled - {} CONFLICT(S) DETECTED", self.mods_conflicts.len()),
                true,
            );
        }
    }

    fn navigate(&mut self, to: ScreenId) {
        self.focus = FocusField::None;
        let from = self.screen;
        // Phase 169: screen stack, breadcrumb trail, transition.
        self.nav_on_navigate(from, to);
        self.screen = to;
        self.keys_capture = None;
        // Phase 93: leaving Options / Keys without SAVE & APPLY drops the live preview.
        if matches!(from, ScreenId::Options | ScreenId::Keys) && !matches!(to, ScreenId::Options | ScreenId::Keys) {
            self.revert_preview();
        }
        match to {
            // Options <-> Keys share one draft (unsaved key edits survive the round trip).
            ScreenId::Options if from == ScreenId::Keys => {
                self.set_status("Key bindings kept in the draft - click SAVE & APPLY", false);
            }
            ScreenId::Options => {
                self.draft = self.settings.clone();
                self.set_status("Edit settings and click SAVE & APPLY", false);
            }
            ScreenId::Keys => {
                if from != ScreenId::Options {
                    self.draft = self.settings.clone();
                }
                self.set_status("Click a binding and press a key (Shift+click adds an alternative)", false);
            }
            ScreenId::Nemesis => self.open_nemesis(),
            ScreenId::Replays => {
                #[cfg(not(test))]
                self.refresh_replays(true);
                #[cfg(test)]
                self.apply_replay_filter();
                self.set_status(
                    format!("{} replay(s) in vault ({})", self.replays.len(), self.vault_dir.display()),
                    false,
                );
            }
            ScreenId::Mods => {
                #[cfg(not(test))]
                self.refresh_mods();
                #[cfg(test)]
                self.recompute_mod_conflicts();
                let en = self.mods_items.iter().filter(|m| m.enabled).count();
                let cf = self.mods_conflicts.len();
                if cf > 0 {
                    self.set_status(format!("{en} enabled mod(s) - {cf} conflict(s) detected"), true);
                } else {
                    self.set_status(
                        format!(
                            "{} mod(s) discovered ({en} enabled) in {}",
                            self.mods_items.len(),
                            crate::mods::mods_dir().display()
                        ),
                        false,
                    );
                }
            }
            ScreenId::Skirmish => {
                if let Some(ref mut lob) = self.lobby {
                    lob.player_name = self.settings.player_name.clone();
                }
                self.ensure_lobby_preview_image();
                self.set_status("Configure map, teams, AI & rules", false);
            }
            ScreenId::Campaign => {
                self.campaign.back();
                self.campaign.back();
                self.set_status("Select an operation and difficulty", false);
            }
            ScreenId::Briefing => {
                if self.campaign.stage == crate::campaign::Stage::Debrief {
                    self.campaign.back();
                }
                if self.campaign.stage == crate::campaign::Stage::Select
                    && let Err(e) = self.campaign.open_briefing()
                {
                    self.screen = ScreenId::Campaign;
                    self.set_status(e, true);
                    return;
                }
                self.ensure_briefing_view();
                self.set_status(
                    crate::loc::tr("ui.camp.briefing_status", "Difficulty {d} - START OPERATION when ready")
                        .replace("{d}", &campaign_screens::diff_label(self.campaign.difficulty())),
                    false,
                );
            }
            ScreenId::Friends => self.friends_entered(),
            ScreenId::WatchLive => self.watch_entered(),
            ScreenId::CommunityServers => self.servers_entered(),
            ScreenId::Tournaments => {
                self.set_status(crate::loc::tr("ui.tournaments.loading", "Loading tournaments..."), false);
                #[cfg(not(test))]
                if !self.tournaments.busy() {
                    let rv = settings::effective_rendezvous(Some(&self.settings));
                    let name = self.settings.player_name.clone();
                    let key = self.tournaments.key_override.or_else(|| crate::ranked::client_key().ok());
                    self.tournaments.start_fetch(&rv, &name, key);
                }
            }
            ScreenId::Profile => {
                if self.profile.name.trim().is_empty() {
                    self.profile.name = self.settings.player_name.clone();
                }
                self.set_status("Ranked profile: opt in to record rated games (name only, exportable)", false);
                #[cfg(not(test))]
                if !self.profile.busy()
                    && matches!(self.profile.view, profile_screen::ProfileView::Empty(_))
                    && crate::rendezvous::valid_name(&self.profile.name)
                {
                    let rv = settings::effective_rendezvous(Some(&self.settings));
                    self.profile.start_fetch(&rv);
                }
            }
            ScreenId::ModBrowser => {
                self.mod_browser.refresh_local();
                self.set_status("Mods on the rendezvous - search, select one and INSTALL", false);
                #[cfg(not(test))]
                if self.mod_browser.page.entries.is_empty() && !self.mod_browser.busy() {
                    let rv = settings::effective_rendezvous(Some(&self.settings));
                    self.mod_browser.start_search(&rv);
                }
            }
            ScreenId::LobbyBrowser => {
                self.set_status("Public lobbies - pick filters, select a lobby and JOIN", false);
                #[cfg(not(test))]
                if !self.browser.busy() {
                    let rv = settings::effective_rendezvous(Some(&self.settings));
                    self.browser.start_fetch(&rv);
                }
            }
            ScreenId::Steam => {
                if let Some(api) = crate::steam_net::global() {
                    api.request_lobby_list();
                    api.request_friends();
                    self.set_status("Steam: friends' lobbies, public farust lobbies and invites", false);
                }
            }
            ScreenId::Challenges | ScreenId::Achievements => {
                self.challenges.profile = self.settings.player_name.clone();
                self.challenges.reload();
                self.set_status(
                    if self.screen == ScreenId::Challenges {
                        "Pick a challenge: PLAY it, or WATCH the scripted gold solution"
                    } else {
                        "Achievements are recomputed from your replays (farust achievements recompute)"
                    },
                    false,
                );
            }
            ScreenId::Playtest => {
                self.playtest_reports = crate::playtest::list_reports(&crate::playtest::playtest_dir());
                self.ensure_playtest_thumbnails();
                self.playtest_selected = self.playtest_selected.min(self.playtest_reports.len().saturating_sub(1));
                let open = self.playtest_reports.iter().filter(|r| r.is_open()).count();
                self.set_status(
                    format!(
                        "{} playtest report(s), {open} open (F9 in a match files one)",
                        self.playtest_reports.len()
                    ),
                    false,
                );
            }
            ScreenId::Main => {
                self.playtest_reports = crate::playtest::list_reports(&crate::playtest::playtest_dir());
            }
            ScreenId::Factions => {
                self.factions.reload();
                if let Some(def) = self.factions.current() {
                    let msg = if def.tagline.is_empty() {
                        def.name.clone()
                    } else {
                        format!("{} — {}", def.name, def.tagline)
                    };
                    self.set_status(msg, false);
                }
            }
            ScreenId::ChallengeResult => self.challenges.reload(),
            ScreenId::Multiplayer => {
                self.mp_join_addr = self.settings.last_host.clone();
                self.mp_rendezvous = settings::effective_rendezvous(Some(&self.settings));
                self.set_status("Host with invite code / IP or enter friend's code / IP:port", false);
            }
            _ => {}
        }
    }

    fn preview_lang(&self) -> String {
        if let Some(code) = crate::loc::thread_language() {
            return code;
        }
        if let Ok(v) = std::env::var("FARUST_LANG")
            && let Ok(code) = settings::validate_language(&v)
        {
            return code;
        }
        if matches!(self.screen, ScreenId::Options | ScreenId::Keys) {
            self.draft.language.clone()
        } else {
            self.settings.language.clone()
        }
    }

    fn preview_classic_palette(&self) -> Option<ClassicPalette> {
        let env_theme = std::env::var("FARUST_UI_THEME").ok().and_then(|v| UiTheme::parse(&v));
        let (theme_mode, faction_idx) = if matches!(self.screen, ScreenId::Options | ScreenId::Keys) {
            (env_theme.unwrap_or(self.draft.ui_theme), self.draft.default_faction)
        } else {
            (env_theme.unwrap_or(self.settings.ui_theme), self.settings.default_faction)
        };
        if self.screen == ScreenId::Factions
            && let Some(def) = self.factions.current()
        {
            if !def.is_builtin() && def.theme.is_some() {
                return Some(ClassicPalette::for_faction_def(def));
            }
            return (theme_mode == UiTheme::Classic).then(|| ClassicPalette::for_faction_def(def));
        }
        if theme_mode == UiTheme::Classic {
            Some(ClassicPalette::for_faction_key(FACTION_KEYS[faction_idx % FACTION_KEYS.len()]))
        } else {
            None
        }
    }

    fn draw(&self, c: &mut Canvas) {
        let _p = crate::profiler::scope("menu.draw");
        // Phase 175b: press animation state for this frame (settled in audits).
        {
            let animate = crate::menu_motion::enabled() && !self.snapshot_mode;
            let now = crate::menu_motion::now();
            c.press = self.motion.borrow().press_state(now, animate);
        }
        c.set_classic(self.preview_classic_palette());
        // Phase 169: the breadcrumb trail in front of the header title.
        c.crumb = self.crumb(&self.preview_lang());
        match self.screen {
            ScreenId::Main => self.draw_main(c),
            ScreenId::Skirmish => self.draw_skirmish(c),
            ScreenId::Multiplayer => self.draw_mp_hub(c),
            ScreenId::MpLobby => self.draw_mp_lobby(c),
            ScreenId::Replays => self.draw_replays(c),
            ScreenId::Mods => self.draw_mods(c),
            ScreenId::Options => self.draw_options(c),
            ScreenId::Keys => self.draw_keys(c),
            ScreenId::Campaign => self.draw_campaign(c),
            ScreenId::Briefing => self.draw_briefing(c),
            ScreenId::Debrief => self.draw_debrief(c),
            ScreenId::Profile => self.draw_profile(c),
            ScreenId::Friends => self.draw_friends(c),
            ScreenId::WatchLive => self.draw_watch(c),
            ScreenId::Tournaments => self.draw_tournaments(c),
            ScreenId::CommunityServers => self.draw_servers(c),
            ScreenId::LobbyBrowser => self.draw_browser(c),
            ScreenId::ModBrowser => self.draw_mod_browser(c),
            ScreenId::FirstRun(_) => self.draw_first_run(c),
            ScreenId::PatchNotes => self.draw_patch_notes(c),
            ScreenId::Nemesis => self.draw_nemesis(c),
            ScreenId::Steam => self.draw_steam(c),
            ScreenId::Challenges => self.draw_challenges(c),
            ScreenId::ChallengeResult => self.draw_challenge_result(c),
            ScreenId::Achievements => self.draw_achievements(c),
            ScreenId::Analysis => self.draw_analysis(c),
            ScreenId::Playtest => self.draw_playtest(c),
            ScreenId::Factions => self.draw_factions(c),
        }
        // Phase 169: the screen fades in after a change.
        let fade = self.transition_now();
        if fade > 0.0 {
            c.rect(Rect::new(0.0, 0.0, c.w, c.h), [0.0, 0.0, 0.0, fade]);
        }
        // Phase 168: keyboard focus ring and the F9 note box on top of every screen.
        if self.kit.dropdown.is_none()
            && self.kit.dialog.is_none()
            && let Some((r, _)) = self.kb_focus.get(&self.widgets(c.w, c.h))
        {
            c.focus_ring(r);
        }
        // Phase 170: dropdown list, dialog, tooltip, toasts.
        // Phase 175b: overlays slide/fade in (<=150 ms); a closing overlay replays its
        // last open frame. Hit tests use the final layout; audits stay settled.
        let overlay_mark = c.batch_mark();
        self.draw_kit_overlays(c);
        {
            let animate = crate::menu_motion::enabled() && !self.snapshot_mode;
            let now = crate::menu_motion::now();
            let open = self.kit.dropdown.is_some() || self.kit.dialog.is_some();
            let mut m = self.motion.borrow_mut();
            let vis = m.overlay_vis(open, now, animate);
            if open {
                crate::menu_motion::capture_since(&c.batches, &overlay_mark, (c.w, c.h), m.overlay_ghost());
                // List scroll easing: the popup lags the final offset, then settles.
                let scroll_dy = if let Some((_, _, dd)) = &self.kit.dropdown {
                    let eased = m.scroll_rows(dd.list.offset as f32, now, animate);
                    (eased - dd.list.offset as f32) * crate::ui_kit::DROPDOWN_ROW_H
                } else {
                    0.0
                };
                let dy = crate::menu_motion::MenuMotion::slide_offset(vis) + scroll_dy;
                crate::menu_motion::transform_since(&mut c.batches, &overlay_mark, c.h, dy, vis);
            } else if vis > 0.0 && !m.overlay_ghost().is_empty() {
                let dy = crate::menu_motion::MenuMotion::slide_offset(vis);
                let ghost = std::mem::take(m.overlay_ghost());
                crate::menu_motion::replay_into(&mut c.batches, &ghost, c.w, c.h, dy, vis);
                *m.overlay_ghost() = ghost;
            }
        }
        // Phase 111: on-screen keyboard and the pad's glyph hints.
        self.draw_pad_layer(c);
        self.draw_menu_report(c);
    }

    /// Interactive widgets: the open dialog's buttons or dropdown's rows (focus trap), else
    /// the screen's widgets.
    fn widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        // Phase 111: the on-screen keyboard is a focus trap like a dialog.
        if let Some(keys) = self.osk_widgets(w, h) {
            return keys;
        }
        if let Some((d, _)) = &self.kit.dialog {
            let (_, btns) = d.layout(&self.fonts, w, h);
            return btns.into_iter().enumerate().map(|(i, r)| (r, Action::DialogButton(i))).collect();
        }
        if let Some((act, rect, dd)) = &self.kit.dropdown {
            let anchor = self.screen_widgets(w, h).into_iter().find(|(_, a)| a == act).map_or(*rect, |(r, _)| r);
            return dd.rows(anchor, h).into_iter().map(|(r, i)| (r, Action::DropItem(i))).collect();
        }
        self.screen_widgets(w, h)
    }

    /// The current screen's own widgets.
    fn screen_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        match self.screen {
            ScreenId::Main => self.main_widgets(w, h),
            ScreenId::Skirmish => self.skirmish_widgets(w, h),
            ScreenId::Multiplayer => self.mp_hub_widgets(w, h),
            ScreenId::MpLobby => self.mp_lobby_widgets(w, h),
            ScreenId::Replays => self.replay_widgets(w, h),
            ScreenId::Mods => self.mods_widgets(w, h),
            ScreenId::Options => self.options_widgets(w, h),
            ScreenId::Keys => self.keys_widgets(w, h),
            ScreenId::Campaign => self.campaign_widgets(w, h),
            ScreenId::Briefing => self.briefing_widgets(w, h),
            ScreenId::Debrief => self.debrief_widgets(w, h),
            ScreenId::Profile => self.profile_widgets(w, h),
            ScreenId::Friends => self.friends_widgets(w, h),
            ScreenId::WatchLive => self.watch_widgets(w, h),
            ScreenId::Tournaments => self.tournaments_widgets(w, h),
            ScreenId::CommunityServers => self.servers_widgets(w, h),
            ScreenId::LobbyBrowser => self.browser_widgets(w, h),
            ScreenId::ModBrowser => self.mod_browser_widgets(w, h),
            ScreenId::FirstRun(_) => self.first_run_widgets(w, h),
            ScreenId::PatchNotes => self.patch_notes_widgets(w, h),
            ScreenId::Nemesis => self.nemesis_widgets(w, h),
            ScreenId::Steam => self.steam_widgets(w, h),
            ScreenId::Challenges => self.challenge_widgets(w, h),
            ScreenId::ChallengeResult => self.challenge_result_widgets(w, h),
            ScreenId::Achievements => self.achievement_widgets(w, h),
            ScreenId::Analysis => self.analysis_widgets(w, h),
            ScreenId::Playtest => self.playtest_widgets(w, h),
            ScreenId::Factions => self.faction_widgets(w, h),
        }
    }

    // ---- Main Menu: see `shell.rs` (Phase 169) ------------------------------

    // ---- Skirmish (Lobby + AI Difficulty / Victory / Unit Cap) ---------------

    fn skirmish_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let Some(ref lob) = self.lobby else {
            return vec![
                (f.footer_button(0, false, 160.0), Action::BackToMain),
                (f.footer_button(1, false, 160.0), Action::OpenFactions(ScreenId::Skirmish)),
            ];
        };
        let mut out: Vec<(Rect, Action)> = lobby::widgets(lob, w, h)
            .into_iter()
            .map(|(r, a)| {
                if a == LobbyAction::FocusSearch {
                    (r, Action::Focus(FocusField::LobbySearch))
                } else if a == LobbyAction::GenerateCard {
                    (r, Action::Skirmish(LobbyAction::GenerateMap))
                } else {
                    (r, Action::Skirmish(a))
                }
            })
            .collect();
        out.push((f.footer_button(1, false, 160.0), Action::OpenFactions(ScreenId::Skirmish)));
        out.push((f.footer_button(2, false, 160.0), Action::EditMap));
        // Extra cyclers placed neatly in the info block above the seed bar
        let c = Frame::new(w, h).content;
        let list_w = (c.w * 0.32).clamp(300.0, 430.0);
        let rx = c.x + list_w + 20.0;
        let rw = c.right() - rx;
        let slots_h = 70.0 + lob.slots.len() as f32 * 30.0;
        let size = (c.h - slots_h - 20.0 - 24.0).min(rw * 0.5).clamp(120.0, 360.0);
        let preview_right = rx + 12.0 + size;
        let info_x = preview_right + 20.0;
        let info_w = (c.right() - preview_right - 32.0).max(100.0);
        let info_y = c.y + 12.0;
        let seed_y = info_y + size - 34.0;
        let mut cy = lobby::info_options_top(info_y, size);
        let cw = (info_w - 110.0).max(90.0);
        let cw2 = (info_w - 130.0).max(80.0);
        if info_w >= 210.0 && cy + 90.0 <= seed_y - 4.0 {
            // Phase 103: AI / mode / unit cap always; the share condition when it fits, else
            // beside the unit cap.
            for act in [Action::CycleAiDiff, Action::CycleMode, Action::CycleUnitCap] {
                out.push((Rect::new(info_x + 126.0, cy, cw2, 26.0), act));
                cy += 30.0;
            }
            if cy + 26.0 <= seed_y - 4.0 {
                // Phase 197: share and economy ranks share this row.
                let half = (cw2 - 6.0) * 0.5;
                out.push((Rect::new(info_x + 126.0, cy, half, 26.0), Action::CycleShare));
                out.push((Rect::new(info_x + 126.0 + half + 6.0, cy, half, 26.0), Action::CycleEcoRanks));
                cy += 30.0;
                // Phase 277: mass and energy income multipliers on the next row, when it fits.
                // `seed_y` above is an estimate; the lobby's real seed bar is the bound.
                let real_seed_y = out
                    .iter()
                    .find(|(_, a)| matches!(a, Action::Skirmish(LobbyAction::SeedDown)))
                    .map_or(seed_y, |(r, _)| r.y.min(seed_y));
                if cy + 26.0 <= real_seed_y - 4.0 {
                    out.push((Rect::new(info_x + 126.0, cy, half, 26.0), Action::CycleMassIncome));
                    out.push((Rect::new(info_x + 126.0 + half + 6.0, cy, half, 26.0), Action::CycleEnergyIncome));
                }
            } else if cw >= 200.0 {
                let half = (cw - 6.0) * 0.5;
                if let Some((r, _)) = out.iter_mut().find(|(_, a)| matches!(a, Action::CycleUnitCap)) {
                    r.w = half;
                }
                out.push((Rect::new(info_x + 126.0 + half + 6.0, cy - 30.0, half, 26.0), Action::CycleShare));
            }
        }
        out
    }

    /// Phase 103: tooltip of a skirmish option cycler.
    fn skirmish_tooltip(&self, act: &Action) -> Option<String> {
        match act {
            Action::CycleMode => Some(self.game_mode.tooltip()),
            Action::CycleUnitCap => Some(crate::loc::tr(
                "tt.unit_cap",
                "Most units (and started constructions) each army may have at once.",
            )),
            Action::CycleShare => Some(share_tooltip(self.game_options.share)),
            Action::CycleEcoRanks => Some(eco_ranks_tooltip()),
            Action::CycleMassIncome => Some(income_mult_tooltip(false)),
            Action::CycleEnergyIncome => Some(income_mult_tooltip(true)),
            _ => None,
        }
    }

    fn draw_skirmish(&self, c: &mut Canvas) {
        let Some(ref lob) = self.lobby else {
            let f = Frame::new(c.w, c.h);
            c.chrome(
                &f,
                &crate::loc::tr("ui.skirmish", "SKIRMISH"),
                &crate::loc::tr("ui.menu.no_maps", "No maps found"),
            );
            c.text_in(
                f.content,
                bold(18.0),
                &crate::loc::tr("ui.menu.install_maps", "Install Forged Alliance maps or set FA_PATH"),
                theme::bad(),
                Align::Center,
            );
            c.button(
                f.footer_button(0, false, 160.0),
                &crate::loc::tr("ui.back", "BACK"),
                WState { hover: c.is_hover(f.footer_button(0, false, 160.0)), ..Default::default() },
            );
            let fb = f.footer_button(1, false, 160.0);
            c.button(
                fb,
                &crate::loc::tr("ui.factions", "FACTIONS"),
                WState { hover: c.is_hover(fb), ..Default::default() },
            );
            return;
        };
        lobby::draw(c, lob);
        for (r, act) in self.skirmish_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::OpenFactions(_) => {
                    let lbl = crate::loc::tr("ui.factions", "FACTIONS");
                    c.button(r, &lbl, st);
                }
                Action::EditMap => c.button(r, &crate::loc::tr("ui.lobby.edit_map", "EDIT MAP"), st),
                Action::Focus(FocusField::LobbySearch) => {
                    let f = FocusField::LobbySearch;
                    let edit = (self.focus == f && self.kit.edit_field == f).then_some(&self.kit.edit);
                    let ph = crate::loc::tr("ui.lobby.search_maps", "Search maps...");
                    if let Some(ref lob) = self.lobby {
                        c.search_field(r, &lob.search, edit, &ph, st);
                    }
                }
                Action::CycleAiDiff => {
                    c.text_in(
                        Rect::new(r.x - 126.0, r.y, 120.0, r.h),
                        bold(11.0),
                        &crate::loc::tr("ui.menu.ai_level", "AI LEVEL"),
                        theme::DIM,
                        Align::Left,
                    );
                    c.dropdown(r, &ai_level_label(self.ai_difficulty), self.dropdown_open(act), st);
                }
                Action::CycleMode => {
                    let lbl = crate::loc::tr("ui.mode", "MODE");
                    c.text_in(Rect::new(r.x - 126.0, r.y, 120.0, r.h), bold(11.0), &lbl, theme::DIM, Align::Left);
                    c.dropdown(r, &self.game_mode.label(), self.dropdown_open(act), st);
                }
                Action::CycleUnitCap => {
                    let lbl = crate::loc::tr("ui.unit_cap", "UNIT CAP");
                    // Phase 171 (U-09): shrink the label to its box instead of running into the field.
                    let (lsty, lbl) = c.fonts.fit_shrink(bold(10.0), &lbl, 118.0, 7.0);
                    c.text_in(Rect::new(r.x - 126.0, r.y, 120.0, r.h), lsty, &lbl, theme::DIM, Align::Left);
                    c.dropdown(r, &unit_cap_label(self.game_options.unit_cap), self.dropdown_open(act), st);
                }
                Action::CycleEcoRanks => {
                    let lbl = crate::loc::tr("ui.eco_ranks", "ECO RANKS");
                    let value = eco_ranks_label(self.game_options.eco_ranks);
                    if r.x > self.skirmish_label_x(c.w, c.h) + 120.0 {
                        let full = format!("{lbl}: {value}");
                        let px = (r.h * 0.55).clamp(11.0, 17.0);
                        let (_, fitted) = c.fonts.fit_shrink(body(px), &full, r.w - 40.0, 10.0);
                        let shown = if fitted == full { full } else { value };
                        c.dropdown(r, &shown, self.dropdown_open(act), st);
                    } else {
                        c.text_in(Rect::new(r.x - 126.0, r.y, 120.0, r.h), bold(11.0), &lbl, theme::DIM, Align::Left);
                        c.dropdown(r, &value, self.dropdown_open(act), st);
                    }
                }
                Action::CycleMassIncome | Action::CycleEnergyIncome => {
                    // Phase 277: always in a half cell: "MASS: x2" (the value alone when it does not fit).
                    let (lbl, m) = if matches!(act, Action::CycleMassIncome) {
                        (crate::loc::tr("ui.mass_income", "MASS"), self.game_options.mass_income_mult)
                    } else {
                        (crate::loc::tr("ui.energy_income", "ENERGY"), self.game_options.energy_income_mult)
                    };
                    let value = income_mult_label(m);
                    let full = format!("{lbl}: {value}");
                    let px = (r.h * 0.55).clamp(11.0, 17.0);
                    let (_, fitted) = c.fonts.fit_shrink(body(px), &full, r.w - 40.0, 10.0);
                    let shown = if fitted == full { full } else { value };
                    c.dropdown(r, &shown, self.dropdown_open(act), st);
                }
                Action::CycleShare => {
                    let lbl = crate::loc::tr("ui.share", "SHARE");
                    if r.x > self.skirmish_label_x(c.w, c.h) + 120.0 {
                        // Beside the unit cap: the label goes into the cycler (Phase 176: only
                        // the value when both do not fit; the tooltip names the option).
                        let value = share_label(self.game_options.share);
                        let full = format!("{lbl}: {value}");
                        let px = (r.h * 0.55).clamp(11.0, 17.0);
                        let (_, fitted) = c.fonts.fit_shrink(body(px), &full, r.w - 40.0, 10.0);
                        let shown = if fitted == full { full } else { value };
                        c.dropdown(r, &shown, self.dropdown_open(act), st);
                    } else {
                        c.text_in(Rect::new(r.x - 126.0, r.y, 120.0, r.h), bold(11.0), &lbl, theme::DIM, Align::Left);
                        c.dropdown(r, &share_label(self.game_options.share), self.dropdown_open(act), st);
                    }
                }
                _ => {}
            }
        }
        // Phase 103: hover tooltips for the option cyclers.
        for (r, act) in self.skirmish_widgets(c.w, c.h) {
            if c.is_hover(r)
                && let Some(tip) = self.skirmish_tooltip(&act)
            {
                draw_tooltip_box(c, r, &tip);
            }
        }
    }

    /// Phase 103: a client's tooltip for the lobby's game options.
    fn mp_options_tooltip(&self, ls: &crate::net_lobby::NetLobbyState) -> String {
        let mode = mode_tooltip(&self.modes, &ls.mode_id);
        format!("{} {} {}", mode, share_tooltip(ls.options.share), eco_ranks_tooltip()).trim().to_string()
    }

    /// Left edge of the option cyclers' labels on the skirmish screen.
    fn skirmish_label_x(&self, w: f32, h: f32) -> f32 {
        self.skirmish_widgets(w, h)
            .iter()
            .find(|(_, a)| matches!(a, Action::CycleAiDiff))
            .map(|(r, _)| r.x - 106.0)
            .unwrap_or(0.0)
    }

    // ---- Multiplayer Hub -----------------------------------------------------

    fn mp_hub_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let c = f.content;
        let col_w = ((c.w - 28.0) * 0.5).min(540.0);
        let left_x = c.x + (c.w - (col_w * 2.0 + 28.0)) * 0.5;
        let right_x = left_x + col_w + 28.0;
        let py = c.y + 28.0;
        let ph = (c.h - 56.0).clamp(360.0, 420.0);
        let top = py + 42.0;
        vec![
            (Rect::new(left_x + 24.0, top + 56.0, col_w - 48.0, 32.0), Action::Focus(FocusField::MpHostAddr)),
            (Rect::new(left_x + 204.0, top + 98.0, (col_w - 228.0).max(96.0), 26.0), Action::ToggleMpUseCode),
            (Rect::new(left_x + 24.0, top + 154.0, col_w - 48.0, 32.0), Action::Focus(FocusField::MpRendezvous)),
            // Phase 107: broadcast the hosted match; its minimum broadcast delay (anti-ghosting).
            (Rect::new(left_x + 150.0, top + 204.0, 80.0, 26.0), Action::ToggleMpBroadcast),
            (Rect::new(left_x + 236.0, top + 204.0, col_w - 260.0, 26.0), Action::CycleMpBroadcastMinDelay),
            (Rect::new(left_x + 24.0, py + ph - 58.0, col_w - 48.0, 40.0), Action::HostLobby),
            (Rect::new(right_x + 24.0, top + 56.0, col_w - 48.0, 34.0), Action::Focus(FocusField::MpJoinAddr)),
            // Phase 85: lobby password (host sets / join presents) and the lobby browser.
            (Rect::new(right_x + 24.0, top + 176.0, col_w - 48.0, 30.0), Action::Focus(FocusField::MpPassword)),
            (Rect::new(right_x + 24.0, py + ph - 104.0, col_w - 48.0, 38.0), Action::Go(ScreenId::LobbyBrowser)),
            (Rect::new(right_x + 24.0, py + ph - 58.0, col_w - 48.0, 40.0), Action::JoinLobby),
            (f.footer_button(0, false, 160.0), Action::BackToMain),
            // Phase 106: friends, party and code-less game invites.
            (f.footer_button(0, true, 220.0), Action::Go(ScreenId::Friends)),
            // Phase 108: tournaments and brackets.
            (f.footer_button(1, true, 220.0), Action::Go(ScreenId::Tournaments)),
            // Phase 107: live broadcasts (left of TOURNAMENTS).
            (watch_live_button(&f), Action::Go(ScreenId::WatchLive)),
        ]
        .into_iter()
        // Phase 86: STEAM only in steam builds with Steam running.
        .chain(crate::steam_net::global().map(|_| (f.footer_button(1, false, 160.0), Action::Go(ScreenId::Steam))))
        .collect()
    }

    fn draw_mp_hub(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        c.chrome(
            &f,
            &crate::loc::tr("ui.multiplayer", "MULTIPLAYER"),
            &crate::loc::tr("ui.menu.mp_sub", "Host a game or join one - mods are synced automatically"),
        );
        let cnt = f.content;
        let col_w = ((cnt.w - 28.0) * 0.5).min(540.0);
        let left_x = cnt.x + (cnt.w - (col_w * 2.0 + 28.0)) * 0.5;
        let right_x = left_x + col_w + 28.0;
        let py = cnt.y + 28.0;
        let ph = (cnt.h - 56.0).clamp(360.0, 420.0);

        let left_r = Rect::new(left_x, py, col_w, ph);
        let lin = c.titled_panel(left_r, &crate::loc::tr("ui.menu.host_lobby", "HOST LOBBY"));
        c.text(
            lin.x + 12.0,
            lin.y + 4.0,
            body(15.0),
            &crate::loc::tr("ui.menu.host_player", "Host player: {n}").replace("{n}", &self.settings.player_name),
            theme::TEXT,
        );
        c.text(
            lin.x + 12.0,
            lin.y + 34.0,
            bold(13.0),
            &crate::loc::tr("ui.menu.bind", "BIND ADDRESS (IP:PORT)"),
            theme::DIM,
        );
        c.text(
            lin.x + 12.0,
            lin.y + 102.0,
            bold(13.0),
            &crate::loc::tr("ui.menu.invite_relay", "INVITE CODE RELAY"),
            theme::DIM,
        );
        c.text(
            lin.x + 12.0,
            lin.y + 132.0,
            bold(13.0),
            &crate::loc::tr("ui.menu.rendezvous", "RENDEZVOUS SERVER (HOST:PORT)"),
            theme::DIM,
        );
        c.text(lin.x + 12.0, lin.y + 208.0, bold(13.0), &crate::loc::tr("ui.mp.broadcast", "BROADCAST"), theme::DIM);

        let right_r = Rect::new(right_x, py, col_w, ph);
        let rin = c.titled_panel(right_r, &crate::loc::tr("ui.menu.join_game", "JOIN GAME"));
        c.text(
            rin.x + 12.0,
            rin.y + 4.0,
            body(15.0),
            &crate::loc::tr("ui.menu.join_hint", "Join by invite code (XXXX-XXXX) or direct IP:port."),
            theme::TEXT,
        );
        c.text(
            rin.x + 12.0,
            rin.y + 34.0,
            bold(13.0),
            &crate::loc::tr("ui.menu.host_addr", "HOST ADDRESS OR INVITE CODE"),
            theme::DIM,
        );
        // Phase 176: fitted to the panel (two lines when long).
        c.text_in_2lines(
            Rect::new(rin.x + 12.0, rin.y + 101.0, rin.w - 24.0, 24.0),
            body(13.0),
            &crate::loc::tr("ui.menu.join_hint2", "Direct TCP tried first; relays through rendezvous if NAT blocks."),
            theme::DIM,
            Align::Left,
        );
        c.text(
            rin.x + 12.0,
            rin.y + 128.0,
            body(13.0),
            &crate::loc::tr("ui.menu.self_host", "Run your own relay: farust rendezvous 0.0.0.0:15050"),
            theme::ACCENT,
        );
        c.text(
            rin.x + 12.0,
            rin.y + 154.0,
            bold(13.0),
            &crate::loc::tr("ui.menu.lobby_pw", "LOBBY PASSWORD (OPTIONAL: HOST SETS / JOIN ENTERS)"),
            theme::DIM,
        );

        for (r, act) in self.mp_hub_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::Focus(FocusField::MpHostAddr) => {
                    self.field(c, r, &self.mp_host_addr, FocusField::MpHostAddr, "[udp://]0.0.0.0:15000", st);
                }
                Action::ToggleMpUseCode => c.checkbox(r, self.mp_use_code, st),
                Action::ToggleMpBroadcast => c.checkbox(r, self.mp_broadcast, st),
                Action::CycleMpBroadcastMinDelay => {
                    let secs = BROADCAST_MIN_DELAYS[self.mp_broadcast_min];
                    let label = if secs == 0 {
                        crate::loc::tr("ui.mp.min_delay_off", "MIN DELAY: SERVER DEFAULT")
                    } else {
                        crate::loc::tr("ui.mp.min_delay", "MIN DELAY: {secs} S").replace("{secs}", &secs.to_string())
                    };
                    c.dropdown(r, &label, self.dropdown_open(act), st)
                }
                Action::Focus(FocusField::MpRendezvous) => {
                    self.field(
                        c,
                        r,
                        &self.mp_rendezvous,
                        FocusField::MpRendezvous,
                        crate::rendezvous::PUBLIC_DEFAULT_ADDR,
                        st,
                    );
                }
                Action::HostLobby => c.button(
                    r,
                    &crate::loc::tr("ui.menu.open_lobby", "OPEN MULTIPLAYER LOBBY"),
                    WState { primary: true, ..st },
                ),
                Action::Focus(FocusField::MpJoinAddr) => {
                    self.field(
                        c,
                        r,
                        &self.mp_join_addr,
                        FocusField::MpJoinAddr,
                        "XXXX-XXXX or [udp://]127.0.0.1:15000",
                        st,
                    );
                }
                Action::JoinLobby => {
                    c.button(r, &crate::loc::tr("ui.menu.connect", "CONNECT TO HOST"), WState { primary: true, ..st })
                }
                Action::Focus(FocusField::MpPassword) => {
                    let shown = "*".repeat(self.mp_password.chars().count());
                    self.field(
                        c,
                        r,
                        &shown,
                        FocusField::MpPassword,
                        &crate::loc::tr("ui.menu.no_password", "no password"),
                        st,
                    );
                }
                Action::Go(ScreenId::LobbyBrowser) => {
                    c.button(r, &crate::loc::tr("ui.menu.browse", "BROWSE PUBLIC LOBBIES"), st)
                }
                Action::Go(ScreenId::Tournaments) => c.button(r, &crate::loc::tr("ui.tournaments", "TOURNAMENTS"), st),
                Action::Go(ScreenId::Steam) => {
                    c.button(r, &crate::loc::tr("ui.steam.title", "STEAM"), WState { primary: true, ..st })
                }
                Action::Go(ScreenId::Friends) => {
                    let n = self
                        .friends
                        .shown
                        .as_ref()
                        .map_or(0, |s| s.incoming.len() + s.party_invites.len() + s.game_invites.len());
                    let base = crate::loc::tr("ui.menu.friends_party", "FRIENDS & PARTY");
                    let label = if n > 0 { format!("{base} ({n})") } else { base };
                    c.button(r, &label, st)
                }
                Action::BackToMain => c.button(r, &crate::loc::tr("ui.back", "BACK"), st),
                Action::Go(ScreenId::WatchLive) => c.button(r, &crate::loc::tr("ui.mp.watch_live", "WATCH LIVE"), st),
                _ => {}
            }
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::DIM });
    }

    // ---- Multiplayer Lobby Room ----------------------------------------------

    fn mp_lobby_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let c = f.content;
        let mut out = vec![(f.footer_button(0, false, 160.0), Action::LeaveMpLobby)];
        let left_w = (c.w * 0.56).max(380.0);
        let right_x = c.x + left_w + 18.0;
        let right_w = (c.right() - right_x).max(240.0);

        match &self.mp_session {
            MpSession::Host(host) => {
                let st = &host.state;
                let mw = left_w - 24.0;
                if host.invite_code.is_some() {
                    out.push((Rect::new(c.x + left_w - 134.0, c.y + 8.0, 122.0, 24.0), Action::MpCopyInviteCode));
                } else if self.steam.lobby.is_some() {
                    out.push((Rect::new(c.x + left_w - 134.0, c.y + 8.0, 122.0, 24.0), Action::Go(ScreenId::Steam)));
                }
                // Phase 70: a co-op lobby plays the host's briefed operation (no map choice).
                if st.coop.is_none() {
                    out.push((Rect::new(c.x + 12.0, c.y + 44.0, mw - 278.0, 28.0), Action::MpHostNextMap));
                }
                // Phase 197: economy-rank toggle beside the seed button.
                out.push((Rect::new(c.x + 12.0 + mw - 270.0, c.y + 44.0, 150.0, 28.0), Action::MpHostCycleEcoRanks));
                out.push((Rect::new(c.x + 12.0 + mw - 112.0, c.y + 44.0, 112.0, 28.0), Action::MpHostSeedRandom));
                out.push((f.footer_button(1, false, 190.0), Action::MpHostTeamPreset));
                if st.coop.is_none() {
                    out.extend(mp_option_rects(c, left_w));
                }
                let _ = Action::MpHostPrevMap;
                for i in 0..st.slots.len() {
                    let y = c.y + 116.0 + i as f32 * 32.0;
                    let sx = c.x + 48.0;
                    let sw = mw - 36.0;
                    out.push((Rect::new(sx, y, sw * 0.28, 26.0), Action::MpHostCycleKind(i)));
                    out.push((Rect::new(sx + sw * 0.30, y, sw * 0.20, 26.0), Action::MpHostCycleFaction(i)));
                    out.push((Rect::new(sx + sw * 0.52, y, sw * 0.08, 26.0), Action::MpHostCycleTeam(i)));
                    out.push((Rect::new(sx + sw * 0.62, y, sw * 0.16, 26.0), Action::MpHostCycleAi(i)));
                    out.push((Rect::new(sx + sw * 0.80, y, sw * 0.05, 26.0), Action::MpHostCycleColor(i)));
                    if let NetSlotKind::Peer(pid) = st.slots[i].kind {
                        if pid == HOST_ID {
                            out.push((Rect::new(sx + sw * 0.85, y, sw * 0.15, 26.0), Action::MpHostMoveSlot(i)));
                        } else {
                            out.push((Rect::new(sx + sw * 0.85, y, sw * 0.07 - 2.0, 26.0), Action::MpHostKick(pid)));
                            out.push((Rect::new(sx + sw * 0.93, y, sw * 0.07, 26.0), Action::MpHostBan(pid)));
                        }
                    }
                }
                let can_start = st.start_check().is_ok();
                if can_start || true {
                    out.push((f.footer_button(0, true, 220.0), Action::MpStartMatch));
                }
            }
            MpSession::Client(client) => {
                out.push((Rect::new(c.x + 12.0, c.bottom() - 48.0, 160.0, 32.0), Action::MpClientCycleFaction));
                // SEB-64: broadcast the joined match (label drawn in `draw_mp_lobby`).
                out.push((Rect::new(c.x + 292.0, c.bottom() - 48.0, 80.0, 32.0), Action::ToggleMpClientBroadcast));
                let ready_rect = f.footer_button(0, true, 220.0);
                out.push((ready_rect, Action::MpClientToggleReady));
                let _ = client;
            }
            MpSession::None => {}
        }

        // Chat box input & send button on the lower-right panel
        let chat_y = c.y + 210.0;
        let chat_h = (c.bottom() - chat_y).max(160.0);
        let inp_y = chat_y + chat_h - 42.0;
        out.push((Rect::new(right_x + 12.0, inp_y, right_w - 104.0, 30.0), Action::Focus(FocusField::MpChat)));
        out.push((Rect::new(right_x + right_w - 84.0, inp_y, 72.0, 30.0), Action::MpSendChat));
        // Phase 85: votes, balance, listing, mute / hush.
        out.extend(self.room_widgets(w, h));
        out
    }

    fn draw_mp_lobby(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let subtitle = match &self.mp_session {
            MpSession::Host(h) => {
                let hosting =
                    crate::loc::tr("ui.mp.hosting_on", "Hosting on {a}").replace("{a}", &h.local_addr.to_string());
                match &h.invite_code {
                    Some(code) => {
                        let label = if h.invite_offline() {
                            crate::loc::tr("ui.mp.code_label_offline", "CODE: {c} (offline)")
                        } else {
                            crate::loc::tr("ui.mp.code_label", "CODE: {c}")
                        };
                        format!("{}  |  {hosting}", label.replace("{c}", code))
                    }
                    None => hosting,
                }
            }
            MpSession::Client(cl) => match cl.via_relay {
                Some(true) => crate::loc::tr("ui.mp.relayed", "Relayed ({a})").replace("{a}", &cl.addr),
                Some(false) => crate::loc::tr("ui.mp.direct", "Direct ({a})").replace("{a}", &cl.addr),
                None => crate::loc::tr("ui.mp.connecting_to", "Connecting to {a}").replace("{a}", &cl.addr),
            },
            MpSession::None => crate::loc::tr("ui.mp.disconnected", "Disconnected"),
        };
        let subtitle = match self.steam_lobby_suffix() {
            Some(s) => format!("{s}  |  {subtitle}"),
            None => subtitle,
        };
        c.chrome(&f, &crate::loc::tr("ui.menu.mp_lobby", "MULTIPLAYER LOBBY"), &subtitle);

        let cnt = f.content;
        let left_w = (cnt.w * 0.56).max(380.0);
        let right_x = cnt.x + left_w + 18.0;
        let right_w = (cnt.right() - right_x).max(240.0);
        c.panel(Rect::new(cnt.x, cnt.y, left_w, cnt.h));
        // SEB-64: a joining client can broadcast its match (checkbox widget below).
        if matches!(self.mp_session, MpSession::Client(_)) {
            let label = c.fonts.fit(bold(13.0), &crate::loc::tr("ui.mp.broadcast", "BROADCAST"), 100.0);
            c.text(cnt.x + 184.0, cnt.bottom() - 40.0, bold(13.0), &label, theme::DIM);
        }

        let (lobby_state, chat_log, is_host, my_id) = match &self.mp_session {
            MpSession::Host(h) => (Some(&h.state), &h.chat[..], true, Some(HOST_ID)),
            MpSession::Client(cl) => (cl.state.as_ref(), &cl.chat[..], false, cl.peer_id),
            MpSession::None => (None, &[][..], false, None),
        };

        if let Some(st) = lobby_state {
            let max_map_w = if is_host { left_w - 156.0 } else { left_w - 28.0 };
            let hdr = match &st.coop {
                Some(op) => crate::loc::tr("ui.mp.coop_header", "CO-OP: {t} ({o}) · {d}   SEED: {s}")
                    .replace("{t}", &op.title)
                    .replace("{o}", &op.op_id)
                    .replace("{d}", &campaign_screens::diff_label(op.difficulty))
                    .replace("{s}", &st.seed.to_string()),
                None => crate::loc::tr("ui.mp.map_header", "MAP: {m} ({i})   SEED: {s}")
                    .replace("{m}", &st.map_name)
                    .replace("{i}", &st.map_id)
                    .replace("{s}", &st.seed.to_string()),
            };
            let hdr_txt = c.fonts.fit(bold(16.0), &hdr, max_map_w);
            c.text(cnt.x + 14.0, cnt.y + 12.0, bold(16.0), &hdr_txt, theme::GOLD);
            let mods_line = if st.mods.is_empty() {
                crate::loc::tr("ui.menu.mods_stock", "MODS: none")
            } else {
                let names: Vec<String> = st.mods.iter().map(|m| format!("{} v{}", m.name, m.version)).collect();
                crate::loc::tr("ui.menu.mods_sync", "MODS (auto-sync): {n}").replace("{n}", &names.join(", "))
            };
            let mods_fit = c.fonts.fit(body(12.5), &mods_line, left_w - 28.0);
            c.text(
                cnt.x + 14.0,
                cnt.bottom() - 24.0,
                body(12.5),
                &mods_fit,
                if st.mods.is_empty() { theme::DIM } else { theme::ACCENT },
            );
            // The invite code of a hosted lobby, large and readable (the COPY CODE button is in
            // the corner above); the subtitle repeats it in small type.
            if let MpSession::Host(h) = &self.mp_session
                && let Some(code) = &h.invite_code
            {
                let band = Rect::new(cnt.x + 14.0, cnt.bottom() - 124.0, left_w - 28.0, 62.0);
                c.rect(band, [0.06, 0.08, 0.09, 1.0]);
                let offline = h.invite_offline();
                let title = if offline {
                    crate::loc::tr("ui.mp.invite_code_offline", "INVITE CODE OFFLINE: RECONNECTING TO THE SERVER...")
                } else {
                    crate::loc::tr("ui.mp.invite_code_title", "INVITE CODE")
                };
                let (title_style, title) = c.fonts.fit_shrink(bold(12.0), &title, band.w - 20.0, 9.0);
                c.text_in(
                    Rect::new(band.x + 10.0, band.y + 4.0, band.w - 20.0, 16.0),
                    title_style,
                    &title,
                    if offline { crate::clean_tokens::as_text(crate::clean_tokens::WARN) } else { theme::DIM },
                    Align::Left,
                );
                let (big, shown) = c.fonts.fit_shrink(bold(34.0), code, band.w - 20.0, 16.0);
                c.text_in(
                    Rect::new(band.x + 10.0, band.y + 20.0, band.w - 20.0, 38.0),
                    big,
                    &shown,
                    if offline { theme::DIM } else { theme::GOLD },
                    Align::Center,
                );
            }
            // Phase 176: fitted to the room left of the host's option row.
            let (ss, slots_lbl) =
                c.fonts.fit_shrink(bold(13.0), &crate::loc::tr("ui.menu.slots", "SLOTS & PLAYERS"), 138.0, 10.0);
            c.text(cnt.x + 14.0, cnt.y + 88.0 + (13.0 - ss.px) * 0.5, ss, &slots_lbl, theme::DIM);

            let mw = left_w - 24.0;
            for (i, slot) in st.slots.iter().enumerate() {
                let y = cnt.y + 116.0 + i as f32 * 32.0;
                c.rect(Rect::new(cnt.x + 14.0, y + 4.0, 18.0, 18.0), theme::slot_color(i));
                c.text_in(
                    Rect::new(cnt.x + 14.0, y, 18.0, 26.0),
                    bold(12.0),
                    &format!("{}", i + 1),
                    [0.0, 0.0, 0.0, 1.0],
                    Align::Center,
                );

                if !is_host {
                    let sx = cnt.x + 48.0;
                    let sw = mw - 36.0;
                    let who = match slot.kind {
                        NetSlotKind::Open => crate::loc::tr("ui.mp.open_slot", "Open"),
                        NetSlotKind::Closed => crate::loc::tr("ui.mp.closed_slot", "Closed"),
                        NetSlotKind::Ai => crate::loc::tr("ui.mp.ai_scripted", "AI: Scripted"),
                        NetSlotKind::Peer(pid) => {
                            let p = st.peer(pid);
                            let tag = if p.is_some_and(|p| p.ready) {
                                format!("[{}]", crate::loc::tr("ui.mp.ready", "READY"))
                            } else {
                                "[...]".to_string()
                            };
                            format!("{} {tag}", p.map(|p| p.name.as_str()).unwrap_or("Peer"))
                        }
                    };
                    c.text_in(Rect::new(sx, y, sw * 0.36, 26.0), body(14.0), &who, theme::TEXT, Align::Left);
                    c.text_in(
                        Rect::new(sx + sw * 0.38, y, sw * 0.24, 26.0),
                        body(14.0),
                        &faction_label(slot.faction as usize),
                        theme::TEXT,
                        Align::Center,
                    );
                    c.text_in(
                        Rect::new(sx + sw * 0.64, y, sw * 0.16, 26.0),
                        body(14.0),
                        &format!("T{}", slot.team + 1),
                        theme::DIM,
                        Align::Center,
                    );
                    let _ = my_id;
                }
            }

            // Right top: Map preview + peer list
            let prev_panel = Rect::new(right_x, cnt.y, right_w, 196.0);
            c.titled_panel(prev_panel, &st.map_id);
            let img_r = Rect::new(right_x + 12.0, cnt.y + 40.0, 144.0, 144.0);
            let key = lobby::preview_image_name(&st.map_id);
            if !c.image(&key, img_r, [1.0; 4]) {
                c.rect(img_r, [0.06, 0.08, 0.09, 1.0]);
            }
            let mut py = cnt.y + 42.0;
            for p in &st.peers {
                let tag =
                    if p.ready { crate::loc::tr("ui.mp.ready", "READY") } else { crate::loc::tr("ui.mp.wait", "WAIT") };
                let col = if p.ready { theme::good() } else { theme::GOLD };
                let relay_tag = match &self.mp_session {
                    MpSession::Host(h) if p.id != HOST_ID => {
                        if h.peer_is_relayed(p.id) == Some(true) {
                            " [R]"
                        } else {
                            " [D]"
                        }
                    }
                    _ => "",
                };
                // Phase 85: rating, host mute and local mute markers.
                let rating = p.rating.map(|r| format!(" {r}")).unwrap_or_default();
                let marks = match (p.silenced, self.mutes.is_muted(&p.name)) {
                    (true, _) => format!(" ({})", crate::loc::tr("ui.mp.hushed", "hushed")),
                    (false, true) => format!(" ({})", crate::loc::tr("ui.mp.muted", "muted")),
                    _ => String::new(),
                };
                let shown = format!("{}{}{rating}{marks}", p.name, relay_tag);
                let name_w = if Some(p.id) == my_id { right_w - 235.0 } else { right_w - 408.0 };
                c.text(
                    right_x + 168.0,
                    py,
                    body(14.0),
                    &c.fonts.fit(body(14.0), &shown, name_w.max(40.0)),
                    theme::TEXT,
                );
                c.text_in(
                    Rect::new(right_x + right_w - 92.0, py - 2.0, 80.0, 20.0),
                    bold(12.0),
                    &tag,
                    col,
                    Align::Right,
                );
                py += 22.0;
            }
        } else {
            c.text_in(
                Rect::new(cnt.x, cnt.y + 120.0, left_w, 40.0),
                bold(16.0),
                &crate::loc::tr("ui.mp.connecting_lobby", "Connecting to host lobby..."),
                theme::ACCENT,
                Align::Center,
            );
        }

        // Right bottom: Chat panel
        let chat_y = cnt.y + 210.0;
        let chat_h = (cnt.bottom() - chat_y).max(160.0);
        let cin = c.titled_panel(
            Rect::new(right_x, chat_y, right_w, chat_h),
            &crate::loc::tr("ui.menu.lobby_chat", "LOBBY CHAT"),
        );
        // Phase 85: lines from locally muted players are hidden.
        let visible = self.mutes.visible(chat_log);
        let lines = visible.into_iter().rev().take(7).collect::<Vec<_>>();
        for (idx, line) in lines.into_iter().rev().enumerate() {
            let y = cin.y + idx as f32 * 20.0;
            // Phase 110: the opt-in word filter (blocked players are hidden by `visible`).
            let shown = crate::chat_filter::filter_text(&line.text);
            let text = if line.from.is_empty() {
                format!("* {}", localize_system_chat(&shown))
            } else {
                format!("{}: {shown}", line.from)
            };
            let col = if line.from.is_empty() { theme::GOLD } else { theme::TEXT };
            let fit = c.fonts.fit(body(13.0), &text, cin.w);
            c.text(cin.x, y, body(13.0), &fit, col);
        }

        // Widgets
        for (r, act) in self.mp_lobby_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::LeaveMpLobby => c.button(r, &crate::loc::tr("ui.menu.leave", "LEAVE"), st),
                Action::MpCopyInviteCode => {
                    c.button(r, &crate::loc::tr("ui.menu.copy_code", "COPY CODE"), WState { primary: true, ..st })
                }
                Action::Go(ScreenId::Steam) => {
                    c.button(r, &crate::loc::tr("ui.menu.steam_invite", "STEAM INVITE"), WState { primary: true, ..st })
                }
                Action::MpHostNextMap => {
                    let lbl = lobby_state
                        .map(|s| crate::loc::tr("ui.menu.map_colon", "Map: {m}").replace("{m}", &s.map_name))
                        .unwrap_or_default();
                    c.dropdown(r, &lbl, self.dropdown_open(act), st);
                }
                Action::MpHostSeedRandom => c.button(r, &crate::loc::tr("ui.menu.new_seed", "NEW SEED"), st),
                Action::MpHostCycleMode => {
                    if let Some(ls) = lobby_state {
                        c.dropdown(r, &mode_label(&ls.mode_id, &ls.mode_name), self.dropdown_open(act), st);
                    }
                }
                Action::MpHostCycleUnitCap => {
                    if let Some(ls) = lobby_state {
                        c.dropdown(
                            r,
                            &crate::loc::tr("ui.mp.cap", "CAP {n}")
                                .replace("{n}", &unit_cap_label(ls.options.unit_cap)),
                            self.dropdown_open(act),
                            st,
                        );
                    }
                }
                Action::MpHostCycleShare => {
                    if let Some(ls) = lobby_state {
                        c.dropdown(r, &share_label(ls.options.share), self.dropdown_open(act), st);
                    }
                }
                Action::MpHostCycleEcoRanks => {
                    if let Some(ls) = lobby_state {
                        let lbl = crate::loc::tr("ui.eco_ranks", "ECO RANKS");
                        c.button(r, &format!("{lbl}: {}", eco_ranks_label(ls.options.eco_ranks)), st);
                    }
                }
                Action::MpHostCycleKind(i) => {
                    if let Some(ls) = lobby_state {
                        let lbl = match ls.slots[i].kind {
                            NetSlotKind::Open => crate::loc::tr("ui.mp.open_slot", "Open"),
                            NetSlotKind::Closed => crate::loc::tr("ui.mp.closed_slot", "Closed"),
                            NetSlotKind::Ai => crate::loc::tr("ui.mp.ai_scripted", "AI: Scripted"),
                            NetSlotKind::Peer(pid) => {
                                let p = ls.peer(pid);
                                let ready = if p.is_some_and(|x| x.ready) { " [R]" } else { "" };
                                format!("{}{}", p.map(|x| x.name.as_str()).unwrap_or("Peer"), ready)
                            }
                        };
                        c.cycler(r, &lbl, 3, st);
                    }
                }
                Action::MpHostTeamPreset => {
                    let p = crate::lobby::TeamPreset::ALL[self.mp_preset_idx % crate::lobby::TeamPreset::ALL.len()];
                    c.button(r, &crate::loc::tr("ui.lobby.team_preset", "TEAM: {p}").replace("{p}", p.key()), st);
                }
                Action::MpHostCycleAi(i) => {
                    if let Some(ls) = lobby_state {
                        let d = Difficulty::ALL[(ls.slots[i].ai as usize) % Difficulty::ALL.len()];
                        c.dropdown(r, &ai_level_label(d), false, st);
                    }
                }
                Action::MpHostCycleColor(i) => {
                    if let Some(ls) = lobby_state {
                        c.button(r, &format!("C{}", ls.slots[i].color + 1), st);
                    }
                }
                Action::MpHostCycleFaction(i) => {
                    if let Some(ls) = lobby_state {
                        c.dropdown(r, &faction_label(ls.slots[i].faction as usize), self.dropdown_open(act), st);
                    }
                }
                Action::MpHostCycleTeam(i) => {
                    if let Some(ls) = lobby_state {
                        let n = ls.slots.len().max(2);
                        let t = format!("T{}", ls.slots[i].team + 1);
                        let _ = n;
                        c.dropdown(r, &t, self.dropdown_open(act), st);
                    }
                }
                Action::MpHostMoveSlot(_) => c.button(r, &crate::loc::tr("ui.menu.move", "MOVE"), st),
                Action::MpHostKick(_) => c.button(r, &crate::loc::tr("ui.menu.kick", "KICK"), st),
                Action::MpStartMatch => {
                    let ok = lobby_state.is_some_and(|s| s.start_check().is_ok());
                    c.button(
                        r,
                        &crate::loc::tr("ui.menu.start_match", "START MATCH"),
                        WState { primary: ok, disabled: !ok, ..st },
                    );
                }
                Action::MpClientCycleFaction => {
                    let fidx = match &self.mp_session {
                        MpSession::Client(cl) => cl
                            .peer_id
                            .and_then(|id| cl.state.as_ref().and_then(|s| s.slot_of(id).map(|si| s.slots[si].faction)))
                            .unwrap_or(self.settings.default_faction as u8),
                        _ => 0,
                    };
                    c.dropdown(r, &faction_label(fidx as usize), self.dropdown_open(act), st);
                }
                Action::ToggleMpClientBroadcast => c.checkbox(r, self.mp_client_broadcast, st),
                Action::MpClientToggleReady => {
                    let rdy = match &self.mp_session {
                        MpSession::Client(cl) => cl.ready,
                        _ => false,
                    };
                    c.button(
                        r,
                        &if rdy {
                            crate::loc::tr("ui.menu.unready", "UNREADY")
                        } else {
                            crate::loc::tr("ui.menu.ready", "READY")
                        },
                        WState { primary: !rdy, active: rdy, ..st },
                    );
                }
                Action::Focus(FocusField::MpChat) => {
                    self.field(
                        c,
                        r,
                        &self.mp_chat_input,
                        FocusField::MpChat,
                        &crate::loc::tr("ui.menu.chat_hint", "Type chat & Enter..."),
                        st,
                    );
                }
                Action::MpSendChat => c.button(r, &crate::loc::tr("ui.menu.send", "SEND"), st),
                other => {
                    self.draw_room_widget(c, r, other, st);
                }
            }
        }
        self.draw_room_extras(c);
        // Phase 103: game options — the host's cyclers (above), every client sees them as text.
        if let Some(ls) = lobby_state.filter(|ls| ls.coop.is_none()) {
            let rects = mp_option_rects(cnt, left_w);
            if !is_host {
                let line = format!(
                    "{} | {} {} | {}",
                    mode_label(&ls.mode_id, &ls.mode_name),
                    crate::loc::tr("ui.unit_cap", "UNIT CAP"),
                    unit_cap_label(ls.options.unit_cap),
                    share_label(ls.options.share)
                );
                let span = Rect::new(rects[0].0.x, rects[0].0.y, rects[2].0.right() - rects[0].0.x, rects[0].0.h);
                let fit = c.fonts.fit(body(13.0), &line, span.w);
                c.text_in(span, body(13.0), &fit, theme::ACCENT, Align::Left);
                if c.is_hover(span) {
                    draw_tooltip_box(c, span, &self.mp_options_tooltip(ls));
                }
            } else {
                for (r, act) in rects {
                    if c.is_hover(r) {
                        let tip = match act {
                            Action::MpHostCycleMode => mode_tooltip(&self.modes, &ls.mode_id),
                            Action::MpHostCycleUnitCap => crate::loc::tr(
                                "tt.unit_cap",
                                "Most units (and started constructions) each army may have at once.",
                            ),
                            _ => share_tooltip(ls.options.share),
                        };
                        draw_tooltip_box(c, r, &tip);
                    }
                }
            }
        }

        let bar_msg = match lobby_state {
            Some(ls) if is_host => match ls.start_check() {
                Ok(()) => crate::loc::tr("ui.mp.all_ready", "All players ready - click START MATCH"),
                Err(why) => {
                    crate::loc::tr("ui.mp.lobby_status", "Lobby: {e}").replace("{e}", &localize_start_error(&why))
                }
            },
            _ => self.status.clone(),
        };
        c.footer_status(&f, &bar_msg, if self.status_err { theme::bad() } else { theme::DIM });
    }

    // ---- Replay Vault Browser (Phase 20 / 47) --------------------------------

    fn replay_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let c = f.content;
        let list_w = (c.w * 0.45).clamp(350.0, 560.0);
        let mut out = Vec::new();

        // Search input + optional Clear button at top of left list panel.
        let search_y = c.y + 42.0;
        let has_search = !self.replay_search.is_empty();
        let clear_w = if has_search { 56.0 } else { 0.0 };
        let search_w = (list_w - 24.0 - if has_search { clear_w + 6.0 } else { 0.0 }).max(120.0);
        out.push((Rect::new(c.x + 12.0, search_y, search_w, 28.0), Action::Focus(FocusField::ReplaySearch)));
        if has_search {
            out.push((Rect::new(c.x + 12.0 + search_w + 6.0, search_y, clear_w, 28.0), Action::ClearReplaySearch));
        }

        // Phase 170: sortable table header (map / date / length).
        if !self.replays.is_empty() {
            for (i, r) in replay_header_cells(c.x, search_y, list_w).into_iter().enumerate() {
                out.push((r, Action::ReplaySort(i)));
            }
        }

        // Scrollable replay rows (each 56px tall with 48x48 thumbnail; scrollbar at the right).
        let row_y0 = search_y + 64.0;
        let row_step = 60.0;
        let max_rows = ((c.bottom() - 10.0 - row_y0) / row_step).floor().max(1.0) as usize;
        for r in 0..max_rows {
            let idx = self.replay_scroll + r;
            if idx >= self.replays.len() {
                break;
            }
            let ry = row_y0 + r as f32 * row_step;
            if ry + 56.0 > c.bottom() - 6.0 {
                break;
            }
            out.push((Rect::new(c.x + 12.0, ry, list_w - 38.0, 56.0), Action::SelectReplay(idx)));
        }

        // Right panel: bookmark buttons + bottom Share / Download bar.
        let rx = cnt_right_x(c.x, list_w);
        let rw = (c.right() - rx).max(260.0);
        let det_x = rx + 14.0;
        let det_w = (rw - 28.0).max(220.0);

        let share_bar_y = c.bottom() - 42.0;
        let has_sel = self.replays.get(self.replay_selected).is_some();

        // Clickable event bookmarks inside the details panel (between armies and share bar).
        if let Some(it) = self.replays.get(self.replay_selected) {
            let bm_y0 = replay_bookmarks_top(c.y, &it.entry);
            let max_bm_y = share_bar_y - 16.0;
            let mut by = bm_y0 + 22.0;
            for (bi, _) in it.entry.bookmarks.iter().enumerate() {
                if by + 22.0 > max_bm_y {
                    break;
                }
                out.push((Rect::new(det_x, by, det_w, 21.0), Action::WatchReplayBookmark(bi)));
                by += 24.0;
            }
        }

        // Share / Clip / Download-by-code controls along bottom of right details panel.
        let share_btn_w = if has_sel { 86.0 } else { 0.0 };
        let clip_btn_w = if has_sel { 72.0 } else { 0.0 };
        let dl_btn_w = 104.0;
        let gap = 6.0;
        let mut sx = det_x;
        if has_sel {
            out.push((Rect::new(sx, share_bar_y, share_btn_w, 30.0), Action::ShareReplay));
            sx += share_btn_w + gap;
            out.push((Rect::new(sx, share_bar_y, clip_btn_w, 30.0), Action::CreateClipLink));
            sx += clip_btn_w + gap;
        }
        let code_w = (det_x + det_w - sx - dl_btn_w - gap).max(90.0);
        out.push((Rect::new(sx, share_bar_y, code_w, 30.0), Action::Focus(FocusField::ReplayDownloadCode)));
        out.push((Rect::new(sx + code_w + gap, share_bar_y, dl_btn_w, 30.0), Action::DownloadReplay));

        // Footer buttons.
        out.push((f.footer_button(0, false, 150.0), Action::BackToMain));
        out.push((f.footer_button(1, false, 150.0), Action::RefreshReplays));
        if has_sel {
            out.push((f.footer_button(2, true, 190.0), Action::VerifyReplay));
            out.push((f.footer_button(1, true, 190.0), Action::AnalyzeReplay));
            out.push((f.footer_button(0, true, 190.0), Action::WatchReplay));
        }
        out
    }

    fn draw_replays(&self, c: &mut Canvas) {
        self.draw_replays_inner(c);
        if let Some((l, area)) = self.screen_list(c.w, c.h) {
            let l = match &self.kit.list_drag {
                Some((d, _)) => *d,
                None => l,
            };
            c.scrollbar(&l, area);
        }
    }

    fn draw_replays_inner(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let total = self.vault_index.entries.len().max(self.replays.len());
        let subtitle = if self.replay_search.is_empty() {
            crate::loc::tr("ui.menu.vault_count", "{n} replays in vault")
                .replace("{n}", &self.replays.len().to_string())
        } else {
            crate::loc::tr("ui.menu.vault_filter", "{a} of {b} replays matching filter")
                .replace("{a}", &self.replays.len().to_string())
                .replace("{b}", &total.to_string())
        };
        c.chrome(&f, &crate::loc::tr("ui.menu.replay_vault", "REPLAY VAULT"), &subtitle);
        let cnt = f.content;
        let list_w = (cnt.w * 0.45).clamp(350.0, 560.0);
        let list_r = Rect::new(cnt.x, cnt.y, list_w, cnt.h);
        c.titled_panel(list_r, &crate::loc::tr("ui.menu.recorded", "RECORDED MATCHES"));

        let rx = cnt_right_x(cnt.x, list_w);
        let rw = (cnt.right() - rx).max(260.0);
        let det_in = c
            .titled_panel(Rect::new(rx, cnt.y, rw, cnt.h), &crate::loc::tr("ui.menu.replay_details", "REPLAY DETAILS"));

        if self.replays.is_empty() {
            let msg = if self.replay_search.is_empty() {
                crate::loc::tr("ui.menu.no_replays", "No .farust-replay files in vault.")
            } else {
                crate::loc::tr("ui.menu.no_match", "No replays match the search filter.")
            };
            c.text(cnt.x + 16.0, cnt.y + 92.0, body(15.0), &msg, theme::DIM);
            c.text(
                cnt.x + 16.0,
                cnt.y + 118.0,
                body(13.0),
                &crate::loc::tr(
                    "ui.menu.filter_tips",
                    "Filter tips: map:SCMP_009  faction:uef  winner:cybran  from:2026-01-01",
                ),
                theme::FAINT,
            );
        }

        // Details panel metadata, big thumbnail, armies, bookmarks header.
        if let Some(it) = self.replays.get(self.replay_selected) {
            let e = &it.entry;
            let thumb_sz = 148.0f32.min((det_in.w * 0.34).max(110.0));
            let thumb_r = Rect::new(det_in.x, det_in.y + 4.0, thumb_sz, thumb_sz);
            c.rect(thumb_r, theme::FIELD);
            if !c.image(&it.thumb_key, thumb_r.inset(1.0), [1.0; 4]) {
                c.text_in(thumb_r, body(12.0), &e.map_id, theme::DIM, Align::Center);
            }
            c.outline(thumb_r, 1.5, theme::BORDER);

            let mx = thumb_r.right() + 14.0;
            let mw = (det_in.right() - mx).max(120.0);
            let mut my = det_in.y + 4.0;
            let map_line = if e.map_name.eq_ignore_ascii_case(&e.map_id) {
                e.map_id.clone()
            } else {
                format!("{} ({})", e.map_name, e.map_id)
            };
            c.text(mx, my, bold(16.0), &c.fonts.fit(bold(16.0), &map_line, mw), theme::GOLD);
            my += 23.0;

            let rules_col = if e.needs_older_build() { theme::bad() } else { theme::good() };
            let win_col = if e.winner.is_some() { theme::good() } else { theme::DIM };
            let tr = crate::loc::tr;
            let victory = tr(&format!("mode.{}.name", e.victory.label()), e.victory.label());
            let winner = match &e.winner {
                Some(vault::VaultWinner::Draw) => tr("ui.menu.winner_draw", "Draw"),
                Some(w) => w.label(),
                None if e.needs_older_build() => tr("ui.menu.winner_old", "Unknown (older rules)"),
                None if !e.sim_indexed => tr("ui.menu.winner_unindexed", "Unindexed"),
                None => tr("ui.menu.winner_unfinished", "Unfinished"),
            };
            let rules = if e.needs_older_build() {
                tr("ui.menu.rules_old", "v{v} (needs older build; current v{c})")
                    .replace("{v}", &e.rules.to_string())
                    .replace("{c}", &crate::skirmish::RULES_VERSION.to_string())
            } else {
                tr("ui.menu.rules_ok", "v{v} (compatible)").replace("{v}", &e.rules.to_string())
            };
            let rows: Vec<(String, String, [f32; 4])> = vec![
                (tr("ui.menu.date", "Date"), vault::format_utc_datetime(e.mtime_secs), theme::TEXT),
                (
                    tr("ui.menu.duration", "Duration"),
                    tr("ui.menu.duration_val", "{d} ({t} ticks)")
                        .replace("{d}", &e.duration_mmss())
                        .replace("{t}", &e.duration_ticks.to_string()),
                    theme::ACCENT,
                ),
                (tr("ui.menu.winner", "Winner"), winner, win_col),
                (tr("ui.menu.rules", "Rules"), rules, rules_col),
                (
                    tr("ui.mod.size", "Size"),
                    tr("ui.menu.size_val", "{s} KiB · {n} cmds")
                        .replace("{s}", &format!("{:.1}", e.file_size as f64 / 1024.0))
                        .replace("{n}", &e.commands.to_string()),
                    theme::TEXT,
                ),
                (
                    tr("ui.menu.mode_label", "Mode"),
                    match &e.mission_name {
                        Some(m) => tr("ui.menu.mission", "Mission: {m}").replace("{m}", m),
                        None if !e.mods.is_empty() => tr("ui.menu.mods_count", "{v} · {n} mod(s)")
                            .replace("{v}", &victory)
                            .replace("{n}", &e.mods.len().to_string()),
                        None => tr("ui.menu.cap_line", "{v} · Cap {c}").replace("{v}", &victory).replace(
                            "{c}",
                            &if e.unit_cap == 0 { tr("ui.menu.unlim", "Unlim") } else { e.unit_cap.to_string() },
                        ),
                    },
                    theme::TEXT,
                ),
            ];
            // Label column as wide as the longest translated label.
            let lab_w = rows.iter().map(|(k, _, _)| c.fonts.measure(bold(13.0), k)).fold(64.0f32, f32::max) + 10.0;
            for (k, v, col) in rows {
                c.text(mx, my, bold(13.0), &k, theme::DIM);
                let val_r = Rect::new(mx + lab_w, my - 1.0, (mw - lab_w).max(40.0), 19.0);
                let fit = c.fonts.fit(body(13.0), &v, val_r.w);
                c.text_in(val_r, body(13.0), &fit, col, Align::Left);
                my += 20.0;
            }
            let saved_clips = self.vault_clips.for_entry(e).len();
            // Phase 176: its own key (`ui.share` is the unit-share rule, "transfer" in pl/ru)
            // and the value after the label column, not at a fixed 74 px.
            if let Some(ref code) = e.share_code {
                let k = crate::loc::tr("ui.menu.share_code", "Share");
                c.text(mx, my, bold(13.0), &k, theme::DIM);
                let label = if saved_clips > 0 {
                    format!("{code} · {saved_clips} {}", crate::loc::tr("ui.menu.clips_suffix", "clip(s)"))
                } else {
                    code.clone()
                };
                let vx = lab_w.max(c.fonts.measure(bold(13.0), &k) + 10.0);
                c.text(mx + vx, my, bold(13.0), &label, theme::GOLD);
            } else if saved_clips > 0 {
                let k = crate::loc::tr("ui.menu.clips", "Clips");
                c.text(mx, my, bold(13.0), &k, theme::DIM);
                let saved = format!("{saved_clips} {}", crate::loc::tr("ui.menu.clips_saved", "saved"));
                let vx = lab_w.max(c.fonts.measure(bold(13.0), &k) + 10.0);
                c.text(mx + vx, my, bold(13.0), &saved, theme::GOLD);
            }

            // Armies section below thumbnail.
            let mut ay = det_in.y + 162.0;
            c.text(det_in.x, ay, bold(13.0), &crate::loc::tr("ui.menu.armies", "ARMIES"), theme::GOLD);
            ay += 20.0;
            let cols = if e.armies.len() > 2 { 2 } else { 1 };
            let col_w = det_in.w / cols as f32;
            let win_id = e.winner.as_ref().and_then(|w| w.army_id());
            for (i, a) in e.armies.iter().enumerate() {
                let col = i % cols;
                let row = i / cols;
                let ax = det_in.x + col as f32 * col_w;
                let ry = ay + row as f32 * 20.0;
                c.rect(Rect::new(ax, ry + 3.0, 11.0, 11.0), theme::slot_color(i));
                let tag = if win_id == Some(i as u8) { " [WIN]" } else { "" };
                let line = format!("{} ({}, T{}){tag}", a.name, vault::sim_faction_label(a.faction), a.team + 1);
                let fit = c.fonts.fit(body(13.0), &line, col_w - 22.0);
                c.text(ax + 17.0, ry, body(13.0), &fit, if !tag.is_empty() { theme::good() } else { theme::TEXT });
            }

            // Event bookmarks header (rows are painted in the widget pass below).
            let bm_y = replay_bookmarks_top(cnt.y, e);
            c.text(
                det_in.x,
                bm_y,
                bold(13.0),
                &crate::loc::tr("ui.menu.bookmarks", "EVENT BOOKMARKS ({n}) — click to jump")
                    .replace("{n}", &e.bookmarks.len().to_string()),
                theme::GOLD,
            );
            if e.bookmarks.is_empty() {
                let hint = if e.needs_older_build() {
                    crate::loc::tr("ui.menu.bm_old", "Re-sim unavailable: recorded under older sim rules.")
                } else if !e.sim_indexed {
                    crate::loc::tr("ui.menu.bm_refresh", "Click REFRESH to analyze match events.")
                } else {
                    crate::loc::tr("ui.menu.bm_none", "No major bookmark events recorded in this replay.")
                };
                let hint = c.fonts.fit(body(13.0), &hint, det_in.w);
                c.text(det_in.x, bm_y + 22.0, body(13.0), &hint, theme::DIM);
            }
        } else {
            c.text(
                det_in.x,
                det_in.y + 12.0,
                body(15.0),
                &crate::loc::tr(
                    "ui.menu.select_replay",
                    "Select a replay on the left, or download by share code below.",
                ),
                theme::DIM,
            );
        }

        // Paint interactive widgets (search box, list rows with thumbnails, bookmarks, share/download, footer).
        let legacy_sel = self.replays.get(self.replay_selected).is_some_and(|it| it.entry.needs_older_build());
        for (r, act) in self.replay_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::Focus(FocusField::ReplaySearch) => {
                    let ph =
                        crate::loc::tr("ui.replays.search", "Search map, player, faction, winner, from:YYYY-MM-DD");
                    let f = FocusField::ReplaySearch;
                    let edit = (self.focus == f && self.kit.edit_field == f).then_some(&self.kit.edit);
                    c.search_field(r, &self.replay_search, edit, &ph, st);
                }
                Action::ReplaySort(0) => {
                    let cells = replay_header_cells(r.x - 12.0, r.y - 34.0, list_w);
                    let hdr = Rect::new(cells[0].x, r.y, cells[2].right() - cells[0].x, r.h);
                    let labels = Self::replay_column_labels();
                    let cols: Vec<(String, f32, f32)> =
                        labels.into_iter().zip(cells).map(|(l, cr)| (l, cr.x, cr.w)).collect();
                    c.table_header(hdr, &cols, self.kit.replay_sort);
                }
                Action::ClearReplaySearch => c.button(r, &crate::loc::tr("ui.menu.clr", "CLR"), st),
                Action::SelectReplay(idx) => {
                    let it = &self.replays[idx];
                    let e = &it.entry;
                    let sel = idx == self.replay_selected;
                    c.list_row(r, sel, st.hover);
                    let tr = Rect::new(r.x + 4.0, r.y + 4.0, 48.0, 48.0);
                    c.rect(tr, theme::FIELD);
                    if !c.image(&it.thumb_key, tr.inset(1.0), [1.0; 4]) {
                        c.text_in(tr, body(10.0), &crate::loc::tr("ui.prof.map", "MAP"), theme::FAINT, Align::Center);
                    }
                    c.outline(tr, 1.0, if sel { theme::ACCENT } else { theme::BORDER });

                    let tx = tr.right() + 8.0;
                    let tw = (r.right() - tx - 8.0).max(60.0);
                    let dur_text = e.duration_mmss();
                    let top_title = if e.map_name.eq_ignore_ascii_case(&e.map_id) {
                        e.map_id.clone()
                    } else {
                        format!("{} ({})", e.map_name, e.map_id)
                    };
                    let fit_top = c.fonts.fit(bold(13.5), &top_title, (tw - 58.0).max(40.0));
                    c.text(tx, r.y + 4.0, bold(13.5), &fit_top, if sel { theme::TEXT } else { theme::DIM });
                    c.text_in(
                        Rect::new(r.right() - 60.0, r.y + 4.0, 52.0, 18.0),
                        body(12.5),
                        &dur_text,
                        theme::ACCENT,
                        Align::Right,
                    );

                    let mid = c.fonts.fit(body(12.0), &e.armies_summary(), tw);
                    c.text(tx, r.y + 22.0, body(12.0), &mid, theme::DIM);

                    let mut meta_parts = vec![e.date_ymd.clone()];
                    if let Some(ref w) = e.winner {
                        meta_parts.push(format!("Win:{}", w.short_label()));
                    }
                    if !e.bookmarks.is_empty() {
                        meta_parts.push(format!("{} BM", e.bookmarks.len()));
                    }
                    if let Some(ref sc) = e.share_code {
                        meta_parts.push(sc.clone());
                    }
                    if e.needs_older_build() {
                        meta_parts.push(format!("OLD v{}", e.rules));
                    }
                    let bot = c.fonts.fit(body(11.5), &meta_parts.join(" · "), tw);
                    let bot_col = if e.needs_older_build() { theme::bad() } else { theme::GOLD };
                    c.text(tx, r.y + 39.0, body(11.5), &bot, bot_col);
                }
                Action::WatchReplayBookmark(bi) => {
                    if let Some(it) = self.replays.get(self.replay_selected)
                        && let Some(bm) = it.entry.bookmarks.get(bi)
                    {
                        c.list_row(r, false, st.hover);
                        let pill = Rect::new(r.x + 3.0, r.y + 3.0, 44.0, r.h - 6.0);
                        c.rect(pill, bm.kind.color());
                        c.text_in(pill, bold(10.5), bm.kind.tag(), [0.05, 0.06, 0.08, 1.0], Align::Center);
                        let ts = crate::controls::fmt_ticks(bm.tick);
                        c.text(pill.right() + 6.0, r.y + 3.0, bold(12.0), &ts, theme::ACCENT);
                        let lx = pill.right() + 56.0;
                        let fit = c.fonts.fit(body(12.5), &bm.label, (r.right() - lx - 6.0).max(40.0));
                        c.text(lx, r.y + 3.0, body(12.5), &fit, theme::TEXT);
                    }
                }
                Action::ShareReplay => c.button(r, &crate::loc::tr("ui.menu.share_btn", "SHARE"), st),
                Action::CreateClipLink => c.button(r, &crate::loc::tr("ui.menu.clip_btn", "CLIP"), st),
                Action::Focus(FocusField::ReplayDownloadCode) => {
                    let ph = crate::loc::tr("ui.replays.code", "Code (XXXX-XXXX) or farust://clip/...");
                    self.field(c, r, &self.replay_download_code, FocusField::ReplayDownloadCode, &ph, st);
                }
                Action::DownloadReplay => c.button(r, &crate::loc::tr("ui.menu.download", "DOWNLOAD"), st),
                Action::BackToMain => c.button(r, &crate::loc::tr("ui.back", "BACK"), st),
                Action::RefreshReplays => c.button(r, &crate::loc::tr("ui.lobby2.refresh", "REFRESH"), st),
                // Phase 96: replays of other sim rules run in their archived build.
                Action::VerifyReplay if legacy_sel => {
                    c.button(r, &crate::loc::tr("ui.menu.verify_legacy", "VERIFY (LEGACY)"), st)
                }
                Action::AnalyzeReplay if legacy_sel => {
                    c.button(r, &crate::loc::tr("coach.btn", "ANALYSIS"), WState { disabled: true, ..st })
                }
                Action::WatchReplay if legacy_sel => c.button(
                    r,
                    &crate::loc::tr("ui.menu.watch_legacy", "WATCH (LEGACY)"),
                    WState { primary: true, ..st },
                ),
                Action::VerifyReplay => c.button(r, &crate::loc::tr("ui.menu.verify_hash", "VERIFY HASH"), st),
                Action::AnalyzeReplay => c.button(r, &crate::loc::tr("coach.btn", "ANALYSIS"), st),
                Action::WatchReplay => {
                    c.button(r, &crate::loc::tr("ui.menu.watch", "WATCH REPLAY"), WState { primary: true, ..st })
                }
                _ => {}
            }
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::good() });
    }

    // ---- Phase 51 Mod Manager ------------------------------------------------

    fn mods_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let c = f.content;
        let list_w = (c.w * 0.48).clamp(360.0, 580.0);
        let mut out = Vec::new();

        let row_y0 = c.y + 44.0;
        let row_step = 60.0;
        let max_rows = ((c.bottom() - 10.0 - row_y0) / row_step).floor().max(1.0) as usize;
        for r in 0..max_rows {
            let idx = self.mods_scroll + r;
            if idx >= self.mods_items.len() {
                break;
            }
            let ry = row_y0 + r as f32 * row_step;
            if ry + 56.0 > c.bottom() - 52.0 {
                break;
            }
            let row_x = c.x + 12.0;
            // Phase 170: room for the scrollbar at the right.
            let row_w = list_w - 38.0;
            // Click row body to select; click the switch at the left to toggle.
            out.push((Rect::new(row_x, ry, row_w, 56.0), Action::SelectMod(idx)));
            out.push((Rect::new(row_x + 8.0, ry + 14.0, 46.0, 28.0), Action::ToggleMod(idx)));
        }

        out.push((f.footer_button(0, false, 150.0), Action::BackToMain));
        out.push((f.footer_button(1, false, 150.0), Action::RefreshMods));
        // Phase 87: the online mod index, below the list.
        out.push((Rect::new(c.x + 12.0, c.bottom() - 46.0, list_w - 24.0, 34.0), Action::Go(ScreenId::ModBrowser)));
        if self.mods_items.iter().any(|m| m.enabled) {
            // Phase 176: left of the 185 px toggle button (`footer_button(1, ..)` steps by
            // its own width and overlapped it by 8 px).
            let t = f.footer_button(0, true, 185.0);
            out.push((Rect::new(t.x - 12.0 - 165.0, t.y, 165.0, t.h), Action::DisableAllMods));
        }
        if self.mods_items.get(self.mods_selected).is_some() {
            out.push((f.footer_button(0, true, 185.0), Action::ToggleSelectedMod));
        }
        out
    }

    fn mod_has_conflict(&self, it: &ModListItem) -> bool {
        if !it.enabled {
            return it.error.is_some();
        }
        if it.error.is_some() {
            return true;
        }
        let Some(ref m) = it.loaded else {
            return true;
        };
        self.mods_conflicts.iter().any(|c| match c {
            crate::mods::ModConflict::BlueprintOverride { mods, .. } => mods.iter().any(|(n, _)| n == &m.name),
            crate::mods::ModConflict::DuplicateUid { uid, .. } => uid.eq_ignore_ascii_case(&m.uid),
            crate::mods::ModConflict::LoadError { spec, .. } => spec == &m.name || spec == &it.spec,
            crate::mods::ModConflict::Dependency { mod_name, .. } => mod_name == &m.name,
        })
    }

    fn draw_mods(&self, c: &mut Canvas) {
        self.draw_mods_inner(c);
        if let Some((l, area)) = self.screen_list(c.w, c.h) {
            let l = match &self.kit.list_drag {
                Some((d, _)) => *d,
                None => l,
            };
            c.scrollbar(&l, area);
        }
    }

    fn draw_mods_inner(&self, c: &mut Canvas) {
        let f = Frame::new(c.w, c.h);
        let enabled_n = self.mods_items.iter().filter(|m| m.enabled).count();
        let conflict_n = self.mods_conflicts.len();
        // The mods folder is shown per mod in the details panel (a long path would run into
        // the screen title here).
        let subtitle = crate::loc::tr("ui.menu.mods_sub", "{a} installed · {b} enabled · {c} conflict(s)")
            .replace("{a}", &self.mods_items.len().to_string())
            .replace("{b}", &enabled_n.to_string())
            .replace("{c}", &conflict_n.to_string());
        c.chrome(&f, &crate::loc::tr("ui.menu.mod_manager", "MOD MANAGER"), &subtitle);
        let cnt = f.content;
        let list_w = (cnt.w * 0.48).clamp(360.0, 580.0);
        c.titled_panel(
            Rect::new(cnt.x, cnt.y, list_w, cnt.h),
            &crate::loc::tr("ui.menu.discovered", "DISCOVERED MODS"),
        );

        let rx = cnt_right_x(cnt.x, list_w);
        let rw = (cnt.right() - rx).max(260.0);
        let det_in = c.titled_panel(
            Rect::new(rx, cnt.y, rw, cnt.h),
            &crate::loc::tr("ui.menu.mod_details", "MOD DETAILS & CONFLICTS"),
        );

        if self.mods_items.is_empty() {
            c.text(
                cnt.x + 16.0,
                cnt.y + 58.0,
                body(15.0),
                &crate::loc::tr("ui.menu.no_mods", "No mods discovered."),
                theme::DIM,
            );
            c.text(
                cnt.x + 16.0,
                cnt.y + 84.0,
                body(13.0),
                &crate::loc::tr("ui.menu.place_mods", "Place mod folders (mod_info.lua + units/**/*.bp) in:"),
                theme::FAINT,
            );
            let dir_s = c.fonts.fit(body(13.0), &crate::mods::mods_dir().display().to_string(), list_w - 32.0);
            c.text(cnt.x + 16.0, cnt.y + 106.0, body(13.0), &dir_s, theme::ACCENT);
        }

        // Right panel top: selected mod metadata
        let conflict_top = (det_in.bottom() - 190.0).max(det_in.y + 180.0);
        if let Some(it) = self.mods_items.get(self.mods_selected) {
            let mut my = det_in.y + 4.0;
            let title_str =
                it.loaded.as_ref().map(|m| format!("{}  v{}", m.name, m.version)).unwrap_or_else(|| it.spec.clone());
            c.text(det_in.x, my, bold(16.0), &c.fonts.fit(bold(16.0), &title_str, det_in.w), theme::GOLD);
            my += 24.0;

            let tr = crate::loc::tr;
            let rows: Vec<(String, String, [f32; 4])> = if let Some(ref m) = it.loaded {
                vec![
                    (
                        tr("ui.mod.status", "Status"),
                        if it.enabled {
                            tr("ui.menu.enabled_persisted", "Enabled (persisted)")
                        } else {
                            tr("ui.menu.disabled", "Disabled")
                        },
                        if it.enabled { theme::good() } else { theme::DIM },
                    ),
                    ("UID".to_string(), m.uid.clone(), theme::TEXT),
                    (
                        tr("ui.mod.author", "Author"),
                        if m.author.is_empty() { "-".into() } else { m.author.clone() },
                        theme::TEXT,
                    ),
                    (
                        tr("ui.mod.depends", "Depends on"),
                        {
                            let (deps, _) = crate::mod_index::declared(&m.mod_info);
                            if deps.is_empty() { "-".into() } else { deps.join(", ") }
                        },
                        theme::TEXT,
                    ),
                    (
                        tr("ui.menu.blueprints", "Blueprints"),
                        tr("ui.menu.bp_files", "{n} file(s): {l}").replace("{n}", &m.files.len().to_string()).replace(
                            "{l}",
                            &if it.blueprint_ids.is_empty() { "-".into() } else { it.blueprint_ids.join(", ") },
                        ),
                        theme::ACCENT,
                    ),
                    (tr("ui.menu.content_hash", "Content Hash"), format!("#{:016x}", m.hash), theme::DIM),
                    (
                        tr("ui.menu.path", "Path"),
                        it.dir
                            .as_ref()
                            .map(|d| d.display().to_string())
                            .unwrap_or_else(|| tr("ui.menu.in_memory", "(in-memory)")),
                        theme::DIM,
                    ),
                ]
            } else {
                vec![
                    (tr("ui.mod.status", "Status"), tr("ui.menu.load_error", "Load Error"), theme::bad()),
                    (tr("ui.menu.spec", "Spec"), it.spec.clone(), theme::TEXT),
                    (
                        tr("ui.menu.path", "Path"),
                        it.dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "-".into()),
                        theme::DIM,
                    ),
                ]
            };
            // Label column as wide as the longest translated label.
            let lab_w = rows.iter().map(|(k, _, _)| c.fonts.measure(bold(13.0), k)).fold(92.0f32, f32::max) + 10.0;
            for (k, v, col) in rows {
                if my + 20.0 > conflict_top - 48.0 {
                    break;
                }
                c.text(det_in.x, my, bold(13.0), &k, theme::DIM);
                let val_r = Rect::new(det_in.x + lab_w, my - 1.0, (det_in.w - lab_w).max(60.0), 19.0);
                let fit = c.fonts.fit(body(13.0), &v, val_r.w);
                c.text_in(val_r, body(13.0), &fit, col, Align::Left);
                my += 21.0;
            }
            if let Some(ref m) = it.loaded
                && !m.description.is_empty()
                && my + 22.0 < conflict_top - 10.0
            {
                my += 4.0;
                c.text(det_in.x, my, bold(13.0), &crate::loc::tr("ui.mod.description", "DESCRIPTION"), theme::DIM);
                my += 19.0;
                let desc = c.fonts.fit(body(13.0), &m.description, det_in.w);
                c.text(det_in.x, my, body(13.0), &desc, theme::TEXT);
            }
            if let Some(ref err) = it.error
                && my + 22.0 < conflict_top - 10.0
            {
                my += 4.0;
                let err_fit = c.fonts.fit(
                    body(13.0),
                    &crate::loc::tr("ui.menu.error_prefix", "Error: {e}").replace("{e}", err),
                    det_in.w,
                );
                c.text(det_in.x, my, body(13.0), &err_fit, theme::bad());
            }
        } else {
            c.text(
                det_in.x,
                det_in.y + 8.0,
                body(14.0),
                &crate::loc::tr(
                    "ui.menu.select_mod",
                    "Select a mod on the left to inspect its blueprints and metadata.",
                ),
                theme::DIM,
            );
        }

        // Right panel bottom: Conflicts list
        c.rect(Rect::new(det_in.x, conflict_top - 6.0, det_in.w, 1.0), theme::BORDER);
        let c_hdr = crate::loc::tr("ui.menu.conflicts_hdr", "CONFLICTS ({n})")
            .replace("{n}", &self.mods_conflicts.len().to_string());
        let c_col = if self.mods_conflicts.is_empty() { theme::good() } else { theme::bad() };
        c.text(det_in.x, conflict_top + 2.0, bold(13.5), &c_hdr, c_col);
        if self.mods_conflicts.is_empty() {
            // Phase 90: fitted to the panel (overflowed the window at 1280 logical px).
            // Phase 176: both lines wrap instead of being shortened.
            let l1 = crate::loc::tr("ui.menu.no_conflicts", "No blueprint or load conflicts among enabled mods.");
            let used = c.text_wrapped(
                Rect::new(det_in.x, conflict_top + 26.0, det_in.w, 40.0),
                body(13.0),
                &l1,
                theme::good(),
            );
            let l2 = crate::loc::tr(
                "ui.menu.mp_sync_hint",
                "Multiplayer peers missing enabled mods receive them automatically with hash verification.",
            );
            let y2 = conflict_top + 26.0 + used.max(18.0) + 4.0;
            c.text_wrapped(
                Rect::new(det_in.x, y2, det_in.w, (det_in.bottom() - y2).max(18.0)),
                body(12.5),
                &l2,
                theme::DIM,
            );
        } else {
            let mut cy = conflict_top + 24.0;
            for conflict in &self.mods_conflicts {
                if cy + 20.0 > det_in.bottom() - 4.0 {
                    break;
                }
                let line = format!("! {conflict}");
                let fit = c.fonts.fit(body(12.5), &line, det_in.w);
                c.text(det_in.x, cy, body(12.5), &fit, theme::bad());
                cy += 21.0;
            }
        }

        // Interactive widgets
        for (r, act) in self.mods_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            match act {
                Action::SelectMod(idx) => {
                    let it = &self.mods_items[idx];
                    let sel = idx == self.mods_selected;
                    let has_err = self.mod_has_conflict(it);
                    c.list_row(r, sel, st.hover);
                    if has_err {
                        c.outline(r, 1.5, theme::bad());
                    }
                    let tx = r.x + 66.0;
                    let tw = (r.right() - tx - 8.0).max(60.0);
                    let (top_l, top_r, mid, bot) = if let Some(ref m) = it.loaded {
                        let n = m.files.len().to_string();
                        let badge = if it.error.is_some() {
                            crate::loc::tr("ui.menu.badge_error", "ERROR")
                        } else if has_err {
                            crate::loc::tr("ui.menu.badge_conflict", "{n} bp · CONFLICT").replace("{n}", &n)
                        } else {
                            crate::loc::tr("ui.menu.badge_bp", "{n} bp").replace("{n}", &n)
                        };
                        let author = if m.author.is_empty() {
                            crate::loc::tr("ui.menu.unknown", "unknown")
                        } else {
                            m.author.clone()
                        };
                        (
                            format!("{} v{}", m.name, m.version),
                            badge,
                            crate::loc::tr("ui.menu.uid_by", "uid: {u} · by {a}")
                                .replace("{u}", &m.uid)
                                .replace("{a}", &author),
                            if m.description.is_empty() {
                                crate::loc::tr("ui.menu.no_desc", "(no description)")
                            } else {
                                m.description.clone()
                            },
                        )
                    } else {
                        (
                            it.spec.clone(),
                            crate::loc::tr("ui.menu.load_error_badge", "LOAD ERROR"),
                            it.error.clone().unwrap_or_else(|| crate::loc::tr("ui.menu.failed_load", "failed to load")),
                            String::new(),
                        )
                    };
                    let badge_w = 108.0;
                    let fit_top = c.fonts.fit(bold(13.5), &top_l, (tw - badge_w).max(40.0));
                    c.text(tx, r.y + 4.0, bold(13.5), &fit_top, if sel { theme::TEXT } else { theme::DIM });
                    c.text_in(
                        Rect::new(r.right() - badge_w - 6.0, r.y + 4.0, badge_w, 18.0),
                        bold(11.5),
                        &top_r,
                        if has_err { theme::bad() } else { theme::ACCENT },
                        Align::Right,
                    );
                    let fit_mid = c.fonts.fit(body(12.0), &mid, tw);
                    c.text(
                        tx,
                        r.y + 22.0,
                        body(12.0),
                        &fit_mid,
                        if it.loaded.is_none() { theme::bad() } else { theme::DIM },
                    );
                    if !bot.is_empty() {
                        let fit_bot = c.fonts.fit(body(11.5), &bot, tw);
                        c.text(tx, r.y + 38.0, body(11.5), &fit_bot, theme::DIM);
                    }
                }
                Action::ToggleMod(idx) => {
                    // Phase 170: a switch (the state word is the tooltip and the ENABLE / DISABLE
                    // button; a 52 px button shortened `ВЫКЛ` to `В...`).
                    c.toggle(Rect::new(r.x + 4.0, r.y, 38.0, r.h), self.mods_items[idx].enabled, st);
                }
                Action::BackToMain => c.button(r, &crate::loc::tr("ui.back", "BACK"), st),
                Action::RefreshMods => c.button(r, &crate::loc::tr("ui.lobby2.refresh", "REFRESH"), st),
                Action::Go(ScreenId::ModBrowser) => {
                    c.button(r, &crate::loc::tr("ui.menu.browse_online", "BROWSE ONLINE MODS"), st)
                }
                Action::DisableAllMods => c.button(r, &crate::loc::tr("ui.menu.disable_all", "DISABLE ALL"), st),
                Action::ToggleSelectedMod => {
                    let on = self.mods_items.get(self.mods_selected).is_some_and(|m| m.enabled);
                    let lbl = if on {
                        crate::loc::tr("ui.menu.disable_mod", "DISABLE MOD")
                    } else {
                        crate::loc::tr("ui.menu.enable_mod", "ENABLE MOD")
                    };
                    c.button(r, &lbl, WState { primary: !on, active: on, ..st });
                }
                _ => {}
            }
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::good() });
    }

    // ---- Interaction handling ------------------------------------------------

    fn click(&mut self, w: f32, h: f32, px: f32, py: f32) -> MenuEvent {
        let ws = self.widgets(w, h);
        // Phase 168: the mouse hides the keyboard focus ring.
        self.kb_focus.clear();
        let Some((rect, act)) = ws.iter().rev().find(|(r, _)| r.contains(px, py)).cloned() else {
            // Phase 170: a click outside an open dropdown closes it; a dialog stays.
            if self.kit.dropdown.take().is_none() && self.kit.dialog.is_none() {
                self.focus = FocusField::None;
                // The list's scrollbar.
                if let Some((mut l, area)) = self.screen_list(w, h)
                    && l.press(area, px, py)
                {
                    self.set_list_offset(l.offset);
                    self.kit.list_drag = Some((l, area));
                }
            }
            return MenuEvent::None;
        };
        let ev = self.activate(h, rect, act, px);
        // Phase 170: a click in a text field puts the caret there.
        if let Action::Focus(f) = act
            && self.focus == f
        {
            self.sync_edit();
            let text = self.active_field_mut().map(|s| s.clone()).unwrap_or_default();
            let fonts = &self.fonts;
            self.kit.edit.click(fonts, rect, &text, px, false);
        }
        ev
    }

    /// Phase 168: what a click on widget `(rect, act)` at `px` does (window height `h` in
    /// logical px); the keyboard focus model activates the focused widget through the same
    /// path (`px` = its centre).
    fn activate(&mut self, h: f32, rect: Rect, act: Action, px: f32) -> MenuEvent {
        // Phase 175b: the press animation starts with the activation.
        self.motion.borrow_mut().note_press(rect, crate::menu_motion::now());
        // Phase 169: the click / back sound of the activation.
        self.cue = Some(if self.is_back_action(act) {
            crate::ui_parity::menu_cues::BACK
        } else {
            crate::ui_parity::menu_cues::CLICK
        });
        // Phase 170: dialog buttons, dropdown rows, dropdown fields and confirmations.
        match act {
            Action::DialogButton(i) => return self.dialog_choose(h, i),
            Action::DropItem(i) => return self.dropdown_pick(h, Some(i)),
            Action::OskKey(i) => return self.osk_press(usize::from(i)),
            Action::ReplaySort(col) => {
                self.replay_sort_click(col);
                return MenuEvent::None;
            }
            _ => {}
        }
        if self.open_dropdown(act, rect) {
            self.focus = FocusField::None;
            return MenuEvent::None;
        }
        if !self.kit.confirmed
            && let Some(d) = self.confirmation(act)
        {
            self.kit.dialog = Some((d, act));
            self.kit.dialog_focus = 0;
            self.kb_focus.current = Some(Action::DialogButton(0));
            return MenuEvent::None;
        }
        self.activate_inner(h, rect, act, px)
    }

    /// What a widget does once dropdowns and confirmations are handled (dropdown picks step
    /// fields through this).
    fn activate_inner(&mut self, h: f32, rect: Rect, act: Action, px: f32) -> MenuEvent {
        if !matches!(act, Action::Focus(_)) {
            self.focus = FocusField::None;
        }
        // Phase 169: every screen's Back pops one level of the screen stack.
        if self.is_back_action(act) {
            self.back();
            return MenuEvent::None;
        }
        match act {
            Action::Shell(a) => return self.shell_click(a),
            Action::Go(s) => self.navigate(s),
            Action::Friends(a) => self.friends_click(a),
            Action::Watch(a) => self.watch_click(a),
            // Handled by `activate` (widget kit).
            Action::DropItem(_)
            | Action::DialogButton(_)
            | Action::ReplaySort(_)
            | Action::OskKey(_)
            | Action::PadRow(_) => {}
            Action::ToggleMpBroadcast => self.mp_broadcast = !self.mp_broadcast,
            Action::ToggleMpClientBroadcast => self.mp_client_broadcast = !self.mp_client_broadcast,
            Action::CycleMpBroadcastMinDelay => {
                self.mp_broadcast_min = (self.mp_broadcast_min + 1) % BROADCAST_MIN_DELAYS.len();
            }
            Action::Tournaments(a) => self.tournaments_click(a),
            Action::Servers(a) => self.servers_click(a),
            Action::ProfileRefresh
            | Action::ProfileMode
            | Action::ProfileOpt
            | Action::ProfileExport
            | Action::ProfileStats
            | Action::ProfileQueue => self.profile_click(act),
            Action::MpHostBan(_)
            | Action::MpHostSilence(_)
            | Action::MpMutePeer(_)
            | Action::MpReportPeer(_)
            | Action::MpVoteMap
            | Action::MpVoteMod(_)
            | Action::MpBalance
            | Action::MpAutoBalance
            | Action::MpApplyVotes
            | Action::MpTogglePublic => self.room_click(act),
            Action::BrowserRefresh
            | Action::BrowserMode
            | Action::BrowserFree
            | Action::BrowserRating
            | Action::BrowserMods
            | Action::BrowserPassword
            | Action::BrowserSelect(_)
            | Action::BrowserJoin => self.browser_click(act),
            Action::ModBrowserRefresh
            | Action::ModBrowserSort
            | Action::ModBrowserPage(_)
            | Action::ModBrowserSelect(_)
            | Action::ModBrowserInstall => self.mod_browser_click(act),
            Action::PatchNotesScroll(_) | Action::OpenReleasePage => self.patch_notes_click(act),
            Action::UpdateInstall | Action::UpdateDismiss => self.update_notice_click(act),
            Action::Nemesis(a) => self.nemesis_click(a, rect, px),
            Action::SteamTogglePublic
            | Action::SteamHost
            | Action::SteamRefresh
            | Action::SteamSelect(_)
            | Action::SteamJoin
            | Action::SteamInviteDialog
            | Action::SteamInvite(_) => self.steam_click(act),
            Action::CampaignTrack(_)
            | Action::CampaignSelect(_)
            | Action::CampaignDifficulty
            | Action::CampaignBriefing
            | Action::CampaignStart
            | Action::CampaignHostCoop
            | Action::CampaignScroll(_)
            | Action::CampaignBack => return self.campaign_click(act),
            Action::ChallengeSelect(_)
            | Action::ChallengePlay
            | Action::ChallengeWatch
            | Action::ChallengeRetry
            | Action::ChallengeBack => return self.challenge_click(act),
            Action::OpenFactions(ret) => {
                self.factions.return_to = ret;
                self.factions.reload();
                if ret == ScreenId::Skirmish
                    && let Some(ref lob) = self.lobby
                    && let Some(slot) = lob.slots.iter().find(|s| s.kind == crate::lobby::SlotKind::Human)
                    && let Some((key, _)) = lob.factions.get(slot.faction)
                {
                    self.factions.select_by_key(key);
                } else {
                    self.factions.select_by_key(FACTION_KEYS[self.settings.default_faction % FACTION_KEYS.len()]);
                }
                self.navigate(ScreenId::Factions);
            }
            Action::FactionSelect(_)
            | Action::FactionChooseForSkirmish
            | Action::FactionPlayTutorial
            | Action::FactionBack => return self.faction_click(act),
            Action::PlaytestSelect(_)
            | Action::PlaytestOpen(_)
            | Action::PlaytestToggleClosed(_)
            | Action::PlaytestDelete(_) => return self.playtest_click(act),
            Action::AnalysisPlayer(_)
            | Action::AnalysisSeries(_)
            | Action::AnalysisTab(_)
            | Action::AnalysisFinding(_)
            | Action::AnalysisDetailRow(_)
            | Action::AnalysisScroll(_)
            | Action::AnalysisWatch
            | Action::AnalysisBack => return self.analysis_click(act),
            Action::StartTutorial => return MenuEvent::StartTutorial,
            Action::EditMap => {
                if let Some(lob) = &self.lobby {
                    return MenuEvent::EditMap(lob.map().id.clone());
                }
            }
            Action::RunFirstRun => self.start_first_run(true),
            Action::FrNext
            | Action::FrBack
            | Action::FrSkip
            | Action::FrBrowse
            | Action::FrNative
            | Action::FrRecheck
            | Action::FrUseSuggested
            | Action::FrPickFound(_)
            | Action::FrBrowser(_)
            | Action::FrBrowserUse
            | Action::FrPreset(_)
            | Action::FrLanguage(_)
            | Action::FrUpdateCheck
            | Action::FrTutorial
            | Action::FrSkirmish
            | Action::FrCampaign
            | Action::FrMainMenu => return self.first_run_click(act),
            Action::Opt(_) | Action::OptTab(_) => return self.options_click(act, rect, px),
            Action::Quit => return MenuEvent::Quit,
            Action::BackToMain => self.navigate(ScreenId::Main),
            Action::Skirmish(la) => {
                if matches!(la, LobbyAction::Back) {
                    self.navigate(ScreenId::Main);
                    return MenuEvent::None;
                }
                if let Some(ref mut lob) = self.lobby
                    && let Some(launch) = lob.apply(la)
                {
                    // Phase 171: remember the setup (Rematch / Continue / restore on open).
                    self.settings.last_skirmish = lob.saved_setup().encode();
                    self.settings.favourite_maps = lob.favourites.iter().cloned().collect::<Vec<_>>().join(",");
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    self.settings.recent_maps = format!("{}={}", launch.map_id, now);
                    if let Some(ref path) = self.settings_file.clone() {
                        let _ = self.settings.save_to(path);
                    }
                    return MenuEvent::StartSkirmish(launch);
                }
                self.ensure_lobby_preview_image();
            }
            Action::CycleAiDiff => {
                let i = Difficulty::ALL.iter().position(|d| *d == self.ai_difficulty).unwrap_or(0);
                self.ai_difficulty = Difficulty::ALL[(i + 1) % Difficulty::ALL.len()];
                self.set_status(format!("AI {}: {}", self.ai_difficulty.name(), self.ai_difficulty.describe()), false);
            }
            Action::CycleMode => {
                if self.modes.is_empty() {
                    self.modes = crate::game_mode::builtin_modes();
                }
                let i = self.modes.iter().position(|m| m.id == self.game_mode.id).map_or(0, |i| i + 1);
                self.game_mode = self.modes[i % self.modes.len()].clone();
                self.game_mode.apply_options(&mut self.game_options);
                self.set_status(format!("{}: {}", self.game_mode.label(), self.game_mode.tooltip()), false);
            }
            Action::CycleEcoRanks => {
                self.game_options.eco_ranks = !self.game_options.eco_ranks;
                self.set_status(
                    format!(
                        "{}: {}",
                        crate::loc::tr("ui.eco_ranks", "ECO RANKS"),
                        eco_ranks_label(self.game_options.eco_ranks)
                    ),
                    false,
                );
            }
            Action::CycleMassIncome => {
                self.game_options.mass_income_mult = next_income_mult(self.game_options.mass_income_mult);
                self.set_status(
                    format!(
                        "{}: {}",
                        crate::loc::tr("ui.mass_income", "MASS"),
                        income_mult_label(self.game_options.mass_income_mult)
                    ),
                    false,
                );
            }
            Action::CycleEnergyIncome => {
                self.game_options.energy_income_mult = next_income_mult(self.game_options.energy_income_mult);
                self.set_status(
                    format!(
                        "{}: {}",
                        crate::loc::tr("ui.energy_income", "ENERGY"),
                        income_mult_label(self.game_options.energy_income_mult)
                    ),
                    false,
                );
            }
            Action::CycleShare => {
                let all = crate::skirmish::ShareCondition::ALL;
                let i = all.iter().position(|v| *v == self.game_options.share).unwrap_or(0);
                self.game_options.share = all[(i + 1) % all.len()];
                self.set_status(
                    format!("{}: {}", share_label(self.game_options.share), share_tooltip(self.game_options.share)),
                    false,
                );
            }
            Action::CycleUnitCap => {
                let i = UNIT_CAPS.iter().position(|c| *c == self.game_options.unit_cap).unwrap_or(0);
                self.game_options.unit_cap = UNIT_CAPS[(i + 1) % UNIT_CAPS.len()];
            }
            Action::Focus(ff) => self.focus = ff,
            Action::ToggleMpUseCode => self.mp_use_code = !self.mp_use_code,
            Action::HostLobby => {
                let addr = self.mp_host_addr.clone();
                if let Err(e) = self.start_host_lobby(&addr) {
                    self.set_status(e, true);
                }
            }
            Action::JoinLobby => {
                if let Err(e) = self.start_join_lobby() {
                    self.set_status(e, true);
                }
            }
            Action::LeaveMpLobby => {
                self.close_mp_session();
                self.navigate(ScreenId::Multiplayer);
            }
            Action::MpCopyInviteCode => {
                if let MpSession::Host(ref h) = self.mp_session
                    && let Some(ref code) = h.invite_code
                {
                    let copied = copy_to_clipboard(code);
                    let suffix = if copied { " (copied to clipboard)" } else { "" };
                    self.set_status(format!("Share invite code: {code}{suffix}"), false);
                }
            }
            Action::MpHostNextMap | Action::MpHostPrevMap => {
                let maps = self.available_maps();
                let delta = if matches!(act, Action::MpHostNextMap) { 1 } else { maps.len() - 1 };
                self.mp_map_idx = (self.mp_map_idx + delta) % maps.len();
                let m = &maps[self.mp_map_idx];
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| s.set_map(&m.id, &m.name, m.armies));
                }
                self.identify_host_map();
                self.ensure_lobby_preview_image();
            }
            Action::MpHostSeedRandom => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    let t = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos() as u64)
                        .unwrap_or(1);
                    let seed = (t ^ (t >> 29)).wrapping_mul(0x9E37_79B9_7F4A_7C15) % 1_000_000;
                    host.edit(|s| {
                        s.seed = seed;
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleKind(i) => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        s.cycle_kind(i);
                        Vec::new()
                    });
                }
            }
            Action::MpHostTeamPreset => {
                let p = crate::lobby::TeamPreset::ALL[self.mp_preset_idx % crate::lobby::TeamPreset::ALL.len()];
                self.mp_preset_idx += 1;
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        s.apply_team_preset(p);
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleAi(i) => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        s.cycle_ai(i);
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleColor(i) => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        s.cycle_color(i);
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleFaction(i) => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        s.cycle_faction(i);
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleMode => {
                if self.modes.is_empty() {
                    self.modes = crate::game_mode::builtin_modes();
                }
                if let MpSession::Host(ref mut host) = self.mp_session {
                    let i = self.modes.iter().position(|m| m.id == host.state.mode_id).map_or(0, |i| i + 1);
                    let next = self.modes[i % self.modes.len()].clone();
                    host.edit(|s| {
                        s.set_mode(&next);
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleUnitCap => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        let i = UNIT_CAPS.iter().position(|c| *c == s.options.unit_cap).unwrap_or(0);
                        s.options.unit_cap = UNIT_CAPS[(i + 1) % UNIT_CAPS.len()];
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleShare => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        let all = crate::skirmish::ShareCondition::ALL;
                        let i = all.iter().position(|v| *v == s.options.share).unwrap_or(0);
                        s.options.share = all[(i + 1) % all.len()];
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleEcoRanks => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        s.options.eco_ranks = !s.options.eco_ranks;
                        Vec::new()
                    });
                }
            }
            Action::MpHostCycleTeam(i) => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        s.cycle_team(i);
                        Vec::new()
                    });
                }
            }
            Action::MpHostMoveSlot(i) => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.edit(|s| {
                        s.move_slot(i);
                        Vec::new()
                    });
                }
            }
            Action::MpHostKick(pid) => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    host.kick(pid);
                }
            }
            Action::MpClientToggleReady => {
                if let MpSession::Client(ref mut cl) = self.mp_session {
                    let next = !cl.ready;
                    cl.set_ready(next);
                }
            }
            Action::MpClientCycleFaction => {
                if let MpSession::Client(ref mut cl) = self.mp_session {
                    let next = cl
                        .peer_id
                        .and_then(|id| cl.state.as_ref().and_then(|s| s.slot_of(id).map(|si| s.slots[si].faction)))
                        .map(|f| (f + 1) % FACTION_KEYS.len() as u8)
                        .unwrap_or(0);
                    cl.set_faction(next);
                }
            }
            Action::MpSendChat => self.submit_mp_chat(),
            Action::MpStartMatch => {
                if let MpSession::Host(ref mut host) = self.mp_session {
                    if let Err(e) = host.begin_start() {
                        self.set_status(format!("Cannot start: {e}"), true);
                    } else {
                        self.set_status("Starting networked lockstep match...", false);
                    }
                }
            }
            Action::SelectReplay(idx) => {
                if idx < self.replays.len() {
                    self.replay_selected = idx;
                    self.set_status("Ready to verify, watch, or share replay", false);
                }
            }
            Action::ClearReplaySearch => {
                self.replay_search.clear();
                self.apply_replay_filter();
                self.set_status("Search cleared", false);
            }
            Action::RefreshReplays => {
                self.refresh_replays(true);
                self.set_status(format!("Vault refreshed ({} replays)", self.replays.len()), false);
            }
            Action::VerifyReplay | Action::WatchReplay | Action::WatchReplayBookmark(_)
                if self.replays.get(self.replay_selected).is_some_and(|it| it.entry.needs_older_build()) =>
            {
                // Phase 96: never mis-play a replay of other sim rules; use its archived build.
                let it = &self.replays[self.replay_selected];
                let (path, rules) = (it.path.clone(), it.entry.rules);
                self.start_legacy(path, rules, !matches!(act, Action::VerifyReplay));
            }
            Action::VerifyReplay => {
                if let Some(it) = self.replays.get(self.replay_selected) {
                    let t0 = Instant::now();
                    let res = Replay::load(&it.path).and_then(|rep| {
                        let cat = Catalog::load(&self.game_dir)?;
                        let map = MapContext::load(&self.game_dir, &rep.header.map_id)?;
                        rep.verify(cat, &map)
                    });
                    match res {
                        Ok(r) => self.set_status(
                            format!(
                                "VERIFIED OK ({:.0}ms): {} ticks, hash {:016x}",
                                t0.elapsed().as_secs_f64() * 1000.0,
                                r.ticks,
                                r.final_hash
                            ),
                            false,
                        ),
                        Err(e) => self.set_status(format!("Verify failed: {e}"), true),
                    }
                }
            }
            Action::WatchReplay => {
                if let Some(it) = self.replays.get(self.replay_selected).cloned() {
                    match Replay::load(&it.path) {
                        Ok(rep) => return MenuEvent::StartReplay(Box::new(rep), it.entry.bookmarks, None),
                        Err(e) => self.set_status(format!("Cannot open replay: {e}"), true),
                    }
                }
            }
            Action::AnalyzeReplay => {
                if let Some(it) = self.replays.get(self.replay_selected).cloned() {
                    if let Some(msg) = crate::legacy::refusal(&it.path, it.entry.rules) {
                        self.set_status(msg, true);
                    } else {
                        match Replay::load(&it.path) {
                            Ok(rep) => {
                                let focus = crate::achievements::perspective_of(&rep);
                                self.analysis.start_async(
                                    self.game_dir.clone(),
                                    rep,
                                    it.entry.bookmarks,
                                    focus,
                                    ScreenId::Replays,
                                );
                                self.navigate(ScreenId::Analysis);
                                self.set_status(
                                    format!(
                                        "{} {}...",
                                        crate::loc::tr("coach.analyzing", "Analyzing"),
                                        it.entry.map_id
                                    ),
                                    false,
                                );
                            }
                            Err(e) => self.set_status(
                                crate::coach::fmt_loc(
                                    &crate::loc::tr("coach.cannot_analyze", "Cannot analyze replay: {e}"),
                                    &[("e", &e)],
                                ),
                                true,
                            ),
                        }
                    }
                }
            }
            Action::WatchReplayBookmark(bi) => {
                if let Some(it) = self.replays.get(self.replay_selected).cloned() {
                    match Replay::load(&it.path) {
                        Ok(rep) => return MenuEvent::StartReplay(Box::new(rep), it.entry.bookmarks, Some(bi)),
                        Err(e) => self.set_status(format!("Cannot open replay: {e}"), true),
                    }
                }
            }
            Action::ShareReplay => {
                if let Some(it) = self.replays.get(self.replay_selected).cloned() {
                    let rv = if !self.mp_rendezvous.trim().is_empty() {
                        self.mp_rendezvous.trim().to_string()
                    } else {
                        settings::effective_rendezvous(Some(&self.settings))
                    };
                    match std::fs::read(&it.path)
                        .map_err(|e| format!("read {}: {e}", it.path.display()))
                        .and_then(|bytes| crate::rendezvous::upload_replay(&rv, &bytes, Duration::from_secs(10)))
                    {
                        Ok(up) => {
                            if self.vault_index.set_share_code(&it.entry.file_name, &up.code) {
                                let _ = self.vault_index.save(&self.vault_dir);
                                self.apply_replay_filter();
                            }
                            let copied = copy_to_clipboard(&up.code);
                            let note = if copied { " (copied)" } else { "" };
                            self.set_status(
                                format!("Shared! Code: {}{note} ({:.1} KiB)", up.code, up.size as f64 / 1024.0),
                                false,
                            );
                        }
                        Err(e) => self.set_status(format!("Share failed: {e}"), true),
                    }
                }
            }
            Action::CreateClipLink => self.create_clip_link_for_selected(),
            Action::DownloadReplay => return self.download_replay_by_code(),
            Action::SelectMod(idx) => {
                if idx < self.mods_items.len() {
                    self.mods_selected = idx;
                }
            }
            Action::ToggleMod(idx) => {
                if idx < self.mods_items.len() {
                    self.mods_selected = idx;
                    self.mods_items[idx].enabled = !self.mods_items[idx].enabled;
                    self.persist_mods_selection();
                }
            }
            Action::ToggleSelectedMod => {
                if self.mods_selected < self.mods_items.len() {
                    let idx = self.mods_selected;
                    self.mods_items[idx].enabled = !self.mods_items[idx].enabled;
                    self.persist_mods_selection();
                }
            }
            Action::DisableAllMods => {
                for it in &mut self.mods_items {
                    it.enabled = false;
                }
                self.persist_mods_selection();
            }
            Action::RefreshMods => {
                self.refresh_mods();
                let en = self.mods_items.iter().filter(|m| m.enabled).count();
                self.set_status(format!("Refreshed: {} mod(s) found ({en} enabled)", self.mods_items.len()), false);
            }
            a @ (Action::KeyRow(_)
            | Action::KeysReset
            | Action::KeysBack
            | Action::KeysGroup(_)
            | Action::KeysConflicts
            | Action::KeysPreset) => {
                if let Some(ev) = self.keys_activate(a, h) {
                    return ev;
                }
            }
            Action::ResetOptions => {
                // Phase 93: the game folder, wizard state, enabled mods and kept unknown keys
                // are not options; DEFAULTS leaves them alone.
                let keep = self.draft.clone();
                self.draft = Settings {
                    game_dir: keep.game_dir,
                    first_run_done: keep.first_run_done,
                    mods: keep.mods,
                    unknown: keep.unknown,
                    ..Settings::default()
                };
                self.publish_preview();
                self.set_status("Defaults restored (click SAVE & APPLY)", false);
            }
            Action::SaveOptions => {
                if let Err(e) = self.save_options() {
                    crate::ui_kit::toast(&e, crate::ui_kit::ToastKind::Bad);
                    self.set_status(e, true);
                } else {
                    self.set_status("Settings saved and applied", false);
                    crate::ui_kit::toast(
                        &crate::loc::tr("ui.toast.saved", "Settings saved and applied"),
                        crate::ui_kit::ToastKind::Good,
                    );
                    // Phase 96: turning the update check on starts it now.
                    self.update.start(settings::with_env(self.settings.clone()).update_check);
                    // Phase 117: flush locally queued telemetry if the player opted in.
                    crate::telemetry::spawn_flush_if_enabled();
                    return MenuEvent::SettingsChanged;
                }
            }
        }
        MenuEvent::None
    }

    fn drag_slider(&mut self, w: f32, h: f32, px: f32, py: f32) -> bool {
        self.screen == ScreenId::Options && self.options_drag(w, h, px, py)
    }

    // ---- Phase 23 / 174 Keys screen: see `keys_screen.rs` ---------------------------

    /// #111: starts the map editor for map `id`. Its own process, because a process can only
    /// run one window loop; the menu stays usable.
    fn open_map_editor(&mut self, id: &str) {
        let tr = crate::loc::tr;
        if self.map_editor.is_some() {
            self.editor_status(tr("ui.lobby.editor_open", "The map editor is already open"), true);
            return;
        }
        let child = std::env::current_exe()
            .and_then(|exe| std::process::Command::new(exe).arg("map-editor").arg(id).arg(&self.game_dir).spawn());
        match child {
            Ok(c) => {
                self.map_editor = Some(c);
                let text = tr("ui.lobby.editor_started", "Opening {id} in the map editor").replace("{id}", id);
                self.editor_status(text, false);
            }
            Err(e) => self.editor_failed(&e.to_string()),
        }
    }

    fn editor_failed(&mut self, e: &str) {
        let text = crate::loc::tr("ui.lobby.editor_failed", "The map editor failed: {e}").replace("{e}", e);
        self.editor_status(text, true);
    }

    /// The Skirmish footer shows the map list's status, not the menu's.
    fn editor_status(&mut self, text: String, err: bool) {
        if let Some(lob) = &mut self.lobby {
            lob.status = text;
            lob.status_err = err;
        }
    }

    /// Lists the maps again once the editor was closed. `true` = redraw.
    fn poll_map_editor(&mut self) -> bool {
        let Some(child) = &mut self.map_editor else { return false };
        let end = match child.try_wait() {
            Ok(None) => return false,
            Ok(Some(s)) if s.success() => Ok(()),
            Ok(Some(s)) => Err(s.to_string()),
            Err(e) => Err(e.to_string()),
        };
        self.map_editor = None;
        if let Some(lob) = &mut self.lobby
            && let Ok(maps) = lobby::scan_maps(&self.game_dir)
        {
            lob.replace_maps(maps);
            self.map_count = lob.maps.len();
        }
        self.ensure_lobby_preview_image();
        match end {
            Ok(()) => {
                let hint =
                    crate::loc::tr("ui.lobby.hint2", "Pick a map, set slots and teams - Enter starts - Esc goes back");
                self.editor_status(hint, false);
            }
            Err(e) => self.editor_failed(&e),
        }
        true
    }

    /// #105: takes over what a match stored in `settings.ini` (options of the pause menu, seen
    /// hints), or the next save here would write the older copy back.
    fn reload_settings(&mut self) {
        let Some(path) = &self.settings_file else { return };
        let stored = match Settings::stored_at(path) {
            Ok(Some(s)) => s,
            Ok(None) => return,
            Err(e) => return eprintln!("settings: {e}"),
        };
        self.settings = stored.clone();
        self.draft = stored;
        #[cfg(not(test))]
        {
            settings::set_active(Some(self.settings.clone()));
            crate::loc::set_language(&settings::language());
        }
    }

    fn save_options(&mut self) -> Result<(), String> {
        let name = validate_name(&self.draft.player_name)?;
        let last_host = validate_host_addr(&self.draft.last_host)?;
        let rendezvous = settings::validate_rendezvous_server(&self.draft.rendezvous_server)?;
        let telemetry_url = crate::telemetry::validate_telemetry_url(&self.draft.telemetry_url)?;
        let maps_dir = settings::validate_game_dir(&self.draft.maps_dir)?;
        let mods_dir = settings::validate_game_dir(&self.draft.mods_dir)?;
        self.draft.player_name = name;
        self.draft.last_host = last_host;
        self.draft.rendezvous_server = rendezvous;
        self.draft.telemetry_url = telemetry_url;
        let folders_changed = maps_dir != self.settings.maps_dir || mods_dir != self.settings.mods_dir;
        self.draft.maps_dir = maps_dir;
        self.draft.mods_dir = mods_dir;
        if let Some(p) = self.settings_file.as_ref() {
            self.draft.save_to(p)?;
        }
        self.settings = self.draft.clone();
        self.options.previewing = false;
        #[cfg(not(test))]
        {
            settings::set_active(Some(self.settings.clone()));
            crate::loc::set_language(&self.settings.language);
            // Phase 93: new maps / mods folders are scanned at once.
            if folders_changed {
                if let Ok(maps) = lobby::scan_maps(&self.game_dir) {
                    let cur = self.lobby.as_ref().map(|l| l.map().id.clone()).unwrap_or_else(|| "SCMP_001".into());
                    let seed = self.lobby.as_ref().map(|l| l.seed).unwrap_or(crate::sim::DEFAULT_SEED);
                    let s = &self.settings;
                    let lob =
                        LobbyState::with_maps(&self.game_dir, maps, &cur, seed, &s.player_name, s.default_faction);
                    self.map_count = lob.maps.len();
                    self.lobby = Some(lob);
                }
                self.refresh_mods();
            }
        }
        let _ = folders_changed;
        Ok(())
    }

    fn submit_mp_chat(&mut self) {
        let txt = std::mem::take(&mut self.mp_chat_input);
        // Phase 110: `/report NAME [category] [note]` and `/block NAME` run locally.
        if let Some(cmd) = crate::moderation::parse_chat_command(&txt) {
            match cmd {
                Ok(cmd) => {
                    let chat: &[crate::net_lobby::ChatLine] = match &self.mp_session {
                        MpSession::Host(h) => &h.chat,
                        MpSession::Client(cl) => &cl.chat,
                        MpSession::None => &[],
                    };
                    let excerpt = chat.iter().filter(|l| !l.from.is_empty()).map(|l| format!("{}: {}", l.from, l.text));
                    crate::moderation::run_chat_command_notice(
                        cmd,
                        self.settings.player_name.clone(),
                        crate::rendezvous::ReportContext::Lobby,
                        excerpt.collect(),
                        0,
                    );
                    self.set_status(
                        crate::loc::tr("ui.lobby.moderation_sending", "Sending to the rendezvous..."),
                        false,
                    );
                }
                Err(usage) => self.set_status(usage, true),
            }
            return;
        }
        match &mut self.mp_session {
            MpSession::Host(h) => h.send_chat(&txt),
            MpSession::Client(cl) => cl.send_chat(&txt),
            MpSession::None => {}
        }
    }

    fn create_clip_link_for_selected(&mut self) {
        let Some(it) = self.replays.get(self.replay_selected).cloned() else {
            return;
        };
        let e = &it.entry;
        let tick_ms = 1000 / crate::sim::TICK_HZ;
        let max_ms = e.duration_ticks.max(10) * tick_ms;
        let (from_ms, to_ms, title) = if let Some(bm) = e.bookmarks.first() {
            let from = bm.tick.saturating_sub(8 * crate::sim::TICK_HZ) * tick_ms;
            let to =
                (bm.tick.saturating_add(6 * crate::sim::TICK_HZ) * tick_ms).min(max_ms).max(from.saturating_add(1000));
            (from, to, Some(bm.label.clone()))
        } else {
            (0, max_ms.clamp(1000, 60_000), Some(e.map_id.clone()))
        };
        let link = crate::clip::link::ClipLink {
            replay: crate::clip::link::replay_ref_for_entry(e),
            from_ms,
            to_ms,
            camera: crate::clip::camera_script::CameraScript::default(),
            fps: Some(30),
            title,
        };
        let uri = link.to_uri();
        self.vault_clips.add(link);
        let _ = self.vault_clips.save(&self.vault_dir);
        let copied = copy_to_clipboard(&uri);
        let note = if copied { " (copied)" } else { "" };
        self.set_status(format!("Clip link{note}: {uri}"), false);
    }

    fn download_replay_by_code(&mut self) -> MenuEvent {
        let code = self.replay_download_code.trim().to_string();
        if code.is_empty() {
            self.set_status("Enter a share code (XXXX-XXXX) or farust://clip/... link", true);
            return MenuEvent::None;
        }
        let rv = if !self.mp_rendezvous.trim().is_empty() {
            self.mp_rendezvous.trim().to_string()
        } else {
            settings::effective_rendezvous(Some(&self.settings))
        };
        if crate::clip::link::ClipLink::is_clip_uri(&code) {
            let link = match crate::clip::link::ClipLink::parse(&code) {
                Ok(l) => l,
                Err(e) => {
                    self.set_status(format!("Invalid clip link: {e}"), true);
                    return MenuEvent::None;
                }
            };
            match link.resolve_replay(&self.vault_dir, Some(&rv), Duration::from_secs(10)) {
                Ok(path) => {
                    self.replay_download_code.clear();
                    self.vault_clips.add(link.clone());
                    let _ = self.vault_clips.save(&self.vault_dir);
                    self.refresh_replays(true);
                    match Replay::load(&path) {
                        Ok(rep) => {
                            let bookmarks = vault::VaultIndex::bookmarks_for_path(&self.vault_dir, &path);
                            let label =
                                link.title.clone().unwrap_or_else(|| format!("Clip {}", link.replay.format_id()));
                            return MenuEvent::StartReplayAt {
                                replay: Box::new(rep),
                                bookmarks,
                                tick: link.start_tick(),
                                pos: link.camera.focus_hint_milli(),
                                label,
                            };
                        }
                        Err(e) => {
                            self.set_status(format!("Cannot open clip replay: {e}"), true);
                            return MenuEvent::None;
                        }
                    }
                }
                Err(e) => {
                    self.set_status(format!("Clip open failed: {e}"), true);
                    return MenuEvent::None;
                }
            }
        }
        match crate::rendezvous::download_replay_into_vault(&rv, &code, &self.vault_dir, Duration::from_secs(10)) {
            Ok((saved, dl)) => {
                self.replay_download_code.clear();
                self.refresh_replays(true);
                if let Some(fname) = saved.file_name().map(|s| s.to_string_lossy().to_string()) {
                    if self.vault_index.set_share_code(&fname, &dl.code) {
                        let _ = self.vault_index.save(&self.vault_dir);
                        self.apply_replay_filter();
                    }
                    if let Some(pos) = self.replays.iter().position(|r| r.entry.file_name == fname) {
                        self.replay_selected = pos;
                    }
                }
                self.set_status(
                    format!(
                        "Downloaded {} ({}, {} ticks) into vault",
                        dl.code, dl.replay.header.map_id, dl.replay.final_tick
                    ),
                    false,
                );
            }
            Err(e) => self.set_status(format!("Download failed: {e}"), true),
        }
        MenuEvent::None
    }

    fn active_field_mut(&mut self) -> Option<&mut String> {
        match self.focus {
            FocusField::MpHostAddr => Some(&mut self.mp_host_addr),
            FocusField::MpRendezvous => Some(&mut self.mp_rendezvous),
            FocusField::MpJoinAddr => Some(&mut self.mp_join_addr),
            FocusField::MpChat => Some(&mut self.mp_chat_input),
            FocusField::OptPlayerName => Some(&mut self.draft.player_name),
            FocusField::OptLastHost => Some(&mut self.draft.last_host),
            FocusField::OptRendezvous => Some(&mut self.draft.rendezvous_server),
            FocusField::OptTelemetryUrl => Some(&mut self.draft.telemetry_url),
            FocusField::OptMapsDir => Some(&mut self.draft.maps_dir),
            FocusField::OptModsDir => Some(&mut self.draft.mods_dir),
            FocusField::ReplaySearch => Some(&mut self.replay_search),
            FocusField::LobbySearch => self.lobby.as_mut().map(|l| &mut l.search),
            FocusField::ReplayDownloadCode => Some(&mut self.replay_download_code),
            FocusField::ProfileName => Some(&mut self.profile.name),
            FocusField::MpPassword => Some(&mut self.mp_password),
            FocusField::BrowserMap => Some(&mut self.browser.filter.map),
            FocusField::ModSearch => Some(&mut self.mod_browser.query.text),
            FocusField::FriendName => Some(&mut self.friends.add_name),
            FocusField::WatchCode => Some(&mut self.watch.code),
            FocusField::KeySearch => Some(&mut self.keys_search),
            FocusField::ServerAddr => Some(&mut self.servers.addr),
            FocusField::OptSearch => Some(&mut self.options.search),
            FocusField::TournCreateName => Some(&mut self.tournaments.create_name),
            FocusField::TournCreateMaps => Some(&mut self.tournaments.create_maps),
            FocusField::TournPlayerName => Some(&mut self.tournaments.player_name),
            FocusField::None => None,
        }
    }
}

/// Phase 170: the Replays table header cells (map, date, length) above the list rows.
fn replay_header_cells(x: f32, search_y: f32, list_w: f32) -> [Rect; 3] {
    let (x0, w) = (x + 12.0, list_w - 38.0);
    let y = search_y + 34.0;
    let (a, b) = ((w * 0.5).floor(), (w * 0.27).floor());
    [Rect::new(x0, y, a, 24.0), Rect::new(x0 + a, y, b, 24.0), Rect::new(x0 + a + b, y, w - a - b, 24.0)]
}

fn cnt_right_x(cx: f32, list_w: f32) -> f32 {
    cx + list_w + 18.0
}

fn replay_bookmarks_top(cnt_y: f32, e: &VaultEntry) -> f32 {
    let det_top = cnt_y + 40.0;
    let army_rows = if e.armies.len() > 2 { e.armies.len().div_ceil(2) } else { e.armies.len() };
    det_top + 162.0 + 20.0 + army_rows as f32 * 20.0 + 10.0
}

/// Copies to the system clipboard; a toast says so (Phase 170).
fn copy_to_clipboard(text: &str) -> bool {
    use crate::ui_kit::Clipboard;
    let ok = !cfg!(test) && crate::ui_kit::SystemClipboard::default().set(text);
    if ok {
        crate::ui_kit::toast(
            &crate::loc::tr("ui.toast.copied", "Copied to the clipboard"),
            crate::ui_kit::ToastKind::Info,
        );
    }
    ok
}

enum MenuEvent {
    None,
    Quit,
    SettingsChanged,
    StartSkirmish(crate::lobby::LobbyLaunch),
    StartReplay(Box<Replay>, Vec<Bookmark>, Option<usize>),
    /// Phase 105: open a replay seeking directly to `tick` and focusing the camera on `pos`.
    StartReplayAt {
        replay: Box<Replay>,
        bookmarks: Vec<Bookmark>,
        tick: u64,
        pos: Option<(i64, i64)>,
        label: String,
    },
    /// Phase 67: start the briefed campaign operation.
    StartCampaign(crate::campaign::Launch),
    /// Phase 104: play a challenge (its mission source).
    StartChallenge(String),
    /// Phase 104: watch a challenge's scripted solution (run headless, then replayed).
    WatchSolution(String),
    StartTutorial,
    /// Phase 92: the wizard switched the game folder (fonts / art changed: rebuild the atlas).
    GameDirChanged,
    /// Phase 128: preview a faction's original select music stinger on the Faction Select screen.
    PlayFactionStinger(String),
    /// Phase 169: Continue loads the quicksave.
    LoadSave(PathBuf),
    /// #111: open this map in the map editor, a program of its own.
    EditMap(String),
}

// ---------------------------------------------------------------------------
// Single winit event loop hosting Menu + PlayApp
// ---------------------------------------------------------------------------

#[allow(clippy::large_enum_variant)] // a single long-lived value; the menu's GPU state stays inline
enum ActiveMode {
    Menu(Option<WindowGpu>),
    Match(Box<PlayApp>),
}

struct ShellApp {
    state: MenuState,
    active: ActiveMode,
    size: (u32, u32),
    init_err: Option<String>,
    hover: Option<(f32, f32)>,
    modifiers: ModifiersState,
    lmb_down: bool,
    /// Phase 67: the running match is a campaign operation (debrief on exit).
    campaign_match: bool,
    /// Phase 104: the running match is a challenge (result screen on exit).
    challenge_match: bool,
    /// Phase 100: menu sounds + briefing / debrief voices (dropped during a match).
    audio: MenuAudioSlot,
    /// Phase 100: widget under the cursor (rollover sound on change).
    hover_widget: Option<Rect>,
    /// Phase 106: presence shown to friends while a match window runs (playing / watching).
    match_presence: crate::rendezvous::Presence,
    /// Phase 170: IME input is allowed (a text field has focus).
    ime_on: bool,
    /// Phase 170: the last text a key event typed and when (an IME commit of the same text
    /// right after it is the same key press, not a second one).
    last_typed: Option<(String, Instant)>,
    /// Phase 170: a tooltip was pending at the last idle tick (redraw once it shows).
    tip_wait: bool,
    /// Phase 111: the gamepad in the menus.
    pad: MenuPad,
    /// Phase 120: exit immediately after the first presented menu frame and print timings.
    startup_probe_window: bool,
    ev_loop_create_ms: f64,
}

/// Phase 111: gamepad polling of the menu window.
#[derive(Default)]
struct MenuPad {
    pads: crate::gamepad::Gamepads,
    cfg: Option<(Instant, crate::gamepad::PadConfig)>,
    mapper: crate::pad_input::MenuPadMapper,
    last: Option<Instant>,
}

impl MenuPad {
    /// Navigation steps since the last poll (empty while no pad is connected).
    fn poll(&mut self) -> Vec<crate::pad_input::PadNav> {
        let now = Instant::now();
        if self.cfg.as_ref().is_none_or(|(t, _)| now.duration_since(*t) > Duration::from_secs(2)) {
            self.cfg = Some((now, crate::gamepad::PadConfig::from_settings(&crate::settings::input_settings())));
        }
        let dt = self.last.map_or(0.0, |t| now.duration_since(t).as_secs_f32());
        self.last = Some(now);
        let Some((_, cfg)) = self.cfg.as_ref() else { return Vec::new() };
        let Some(f) = self.pads.poll(cfg) else { return Vec::new() };
        if f.is_active() {
            crate::pad_input::note_pad(crate::pad_input::GlyphStyle::for_pad_name(self.pads.name.as_deref()));
        }
        self.mapper.step(&f, dt)
    }

    fn connected(&self) -> bool {
        self.pads.name.is_some()
    }
}

/// Phase 100: lazily started menu audio.
enum MenuAudioSlot {
    Uninit,
    Off,
    On(Box<crate::audio_play::MenuAudio>),
}

impl MenuState {
    /// Phase 100: the voice this screen plays — the operation's briefing wave on the
    /// briefing, the victory / defeat debrief line on the debrief.
    fn screen_voice(&self) -> Option<String> {
        match self.screen {
            ScreenId::Briefing => self.campaign.op()?.mission.briefing.iter().find_map(|b| b.voice.clone()),
            ScreenId::Debrief => {
                let d = self.campaign.debrief.as_ref()?;
                let op = self.campaign.ops.iter().find(|o| o.id == d.op_id)?;
                match d.report.outcome {
                    crate::campaign::Outcome::Victory => op.mission.debrief_win_voice.clone(),
                    _ => op.mission.debrief_lose_voice.clone(),
                }
            }
            _ => None,
        }
    }
}

impl ShellApp {
    /// Phase 100: the menu audio, started on first use (`None` without FA sounds).
    fn menu_audio(&mut self) -> Option<&mut crate::audio_play::MenuAudio> {
        if let MenuAudioSlot::Uninit = self.audio {
            self.audio = match crate::audio_play::MenuAudio::new(&self.state.game_dir) {
                Some(a) => MenuAudioSlot::On(Box::new(a)),
                None => MenuAudioSlot::Off,
            };
        }
        match &mut self.audio {
            MenuAudioSlot::On(a) => Some(a),
            _ => None,
        }
    }

    /// Phase 100: keeps the screen's voice playing (briefing / debrief) or silent.
    fn sync_menu_voice(&mut self) {
        let want = self.state.screen_voice();
        if want.is_none() && !matches!(self.audio, MenuAudioSlot::On(_)) {
            return;
        }
        if let Some(a) = self.menu_audio() {
            a.set_voice(want.as_deref());
        }
    }

    /// Leaves a finished / abandoned match: campaign operations go to the debrief.
    fn handle_play_exit(&mut self, event_loop: &ActiveEventLoop, exit: PlayExit) {
        self.state.reload_settings();
        if std::mem::take(&mut self.campaign_match)
            && let ActiveMode::Match(ref play) = self.active
        {
            let s = play.session();
            let report = crate::campaign::MatchReport::from_world(&s.world, s.human_army, &s.stats.rows(&s.world));
            self.state.finish_campaign(report);
        }
        if std::mem::take(&mut self.challenge_match)
            && let ActiveMode::Match(ref play) = self.active
        {
            let s = play.session();
            let unlocked = s.toasts.iter().map(|t| t.name.clone()).collect();
            self.state.finish_challenge(s.challenge_result.clone(), unlocked);
        }
        // Phase 137: a match against the Nemesis level is studied between matches.
        let nemesis_handoff = match self.active {
            ActiveMode::Match(ref play) if exit != PlayExit::Quit => play.nemesis_handoff(),
            _ => None,
        };
        let studied = nemesis_handoff.is_some();
        if let Some((rep, human, outcome)) = nemesis_handoff {
            let name = self.state.settings.player_name.clone();
            self.state.nemesis.refresh(&name);
            self.state.nemesis.start_learn(
                self.state.game_dir.clone(),
                savegame::data_dir("replays"),
                rep,
                human,
                outcome,
            );
        }
        let replay_error = match self.active {
            ActiveMode::Match(ref mut play) => play.take_replay_error(),
            _ => None,
        };
        let analysis_handoff = if exit == PlayExit::ToAnalysis
            && let ActiveMode::Match(ref mut play) = self.active
        {
            play.take_analysis_replay()
        } else {
            None
        };
        match exit {
            PlayExit::ToMenu => {
                self.state.close_mp_session();
                // Phase 137: after a game against Nemesis the menu opens on its report.
                self.state.navigate(if studied { ScreenId::Nemesis } else { self.state.screen });
                if let Err(e) = self.open_menu_window(event_loop) {
                    self.init_err = Some(e);
                    event_loop.exit();
                }
            }
            PlayExit::ToAnalysis => {
                self.state.close_mp_session();
                if let Some((rep, focus)) = analysis_handoff {
                    self.state.analysis.start_async(
                        self.state.game_dir.clone(),
                        rep,
                        Vec::new(),
                        focus,
                        ScreenId::Main,
                    );
                }
                self.state.navigate(ScreenId::Analysis);
                if let Err(e) = self.open_menu_window(event_loop) {
                    self.init_err = Some(e);
                    event_loop.exit();
                }
            }
            PlayExit::Quit => event_loop.exit(),
        }
        // After the navigation, which clears the status line.
        if let Some(e) = replay_error {
            self.state.set_status(e, true);
        }
    }

    fn open_menu_window(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let t_win = Instant::now();
        let gpu = WindowGpu::create(event_loop, crate::GAME_NAME, self.size, &self.state.fonts)?;
        self.state.startup_timings.window_gpu_ms = self.ev_loop_create_ms + t_win.elapsed().as_secs_f64() * 1000.0;
        settings::set_ui_dpi(gpu.window.scale_factor());
        // Phase 169: an interactive window animates screen changes.
        self.state.nav.animate = true;
        gpu.window.request_redraw();
        self.active = ActiveMode::Menu(Some(gpu));
        Ok(())
    }

    fn enter_match(
        &mut self,
        event_loop: &ActiveEventLoop,
        session: PlaySession,
        map: MapContext,
        meshes: UnitMeshCache,
    ) {
        let sz = match &self.active {
            ActiveMode::Menu(Some(gpu)) => (gpu.config.width, gpu.config.height),
            _ => self.size,
        };
        // Drop the menu window cleanly before opening the match window on the same event loop.
        self.active = ActiveMode::Menu(None);
        self.match_presence = match session.replay.is_some() {
            true => crate::rendezvous::Presence::Watching,
            false => crate::rendezvous::Presence::Playing,
        };
        let mut play = Box::new(PlayApp::new(Some(&self.state.game_dir), session, map, meshes, sz.0, sz.1));
        play.embedded = true;
        play.resumed(event_loop);
        if let Some(e) = play.take_init_err() {
            self.state.set_status(format!("Match launch failed: {e}"), true);
            if let Err(err) = self.open_menu_window(event_loop) {
                self.init_err = Some(err);
                event_loop.exit();
            }
            return;
        }
        self.active = ActiveMode::Match(play);
        // Phase 100: the match has its own audio; the menu's restarts afterwards.
        self.audio = MenuAudioSlot::Uninit;
    }

    fn handle_menu_event(&mut self, event_loop: &ActiveEventLoop, ev: MenuEvent) {
        match ev {
            MenuEvent::None => {}
            MenuEvent::Quit => event_loop.exit(),
            MenuEvent::EditMap(id) => self.state.open_map_editor(&id),
            MenuEvent::GameDirChanged => {
                if let ActiveMode::Menu(Some(ref mut gpu)) = self.active {
                    gpu.reload_fonts(&self.state.fonts);
                    gpu.window.request_redraw();
                }
            }
            MenuEvent::PlayFactionStinger(key) => {
                if let Some(a) = self.menu_audio() {
                    a.play_faction_stinger(&key);
                }
            }
            MenuEvent::SettingsChanged => {
                self.size = self.state.settings.resolution;
                if let ActiveMode::Menu(Some(ref mut gpu)) = self.active {
                    gpu.reconfigure();
                    let _ = gpu.window.request_inner_size(winit::dpi::PhysicalSize::new(self.size.0, self.size.1));
                    let fs = self.state.settings.fullscreen.then_some(winit::window::Fullscreen::Borderless(None));
                    gpu.window.set_fullscreen(fs);
                }
            }
            MenuEvent::StartSkirmish(launch) => {
                // Phase 169: the setup Continue offers as a rematch.
                self.state.remember_setup(&launch);
                match build_skirmish_from_menu(
                    &self.state.game_dir,
                    &launch,
                    self.state.ai_difficulty,
                    self.state.game_options,
                    &self.state.game_mode,
                ) {
                    Ok((mut sess, map, meshes)) => {
                        sess.muted = self.state.settings.master_volume == 0;
                        self.enter_match(event_loop, sess, map, meshes);
                    }
                    Err(e) => self.state.set_status(format!("Start failed: {e}"), true),
                }
            }
            MenuEvent::StartCampaign(launch) => match build_mission_from_source(&self.state.game_dir, &launch.source) {
                Ok((mut sess, map, meshes)) => {
                    sess.muted = self.state.settings.master_volume == 0;
                    self.enter_match(event_loop, sess, map, meshes);
                    if matches!(self.active, ActiveMode::Match(_)) {
                        self.campaign_match = true;
                    } else {
                        self.state.campaign.launch_failed();
                    }
                }
                Err(e) => {
                    self.state.campaign.launch_failed();
                    self.state.set_status(format!("Campaign failed: {e}"), true);
                }
            },
            MenuEvent::StartChallenge(source) => match build_mission_from_source(&self.state.game_dir, &source) {
                Ok((mut sess, map, meshes)) => {
                    sess.muted = self.state.settings.master_volume == 0;
                    self.enter_match(event_loop, sess, map, meshes);
                    self.challenge_match = matches!(self.active, ActiveMode::Match(_));
                }
                Err(e) => self.state.set_status(format!("Challenge failed: {e}"), true),
            },
            MenuEvent::WatchSolution(id) => match solution_replay(&self.state.game_dir, &id)
                .and_then(|rep| build_replay_from_menu(&self.state.game_dir, rep, Vec::new(), None))
            {
                Ok((mut sess, map, meshes)) => {
                    sess.muted = self.state.settings.master_volume == 0;
                    self.enter_match(event_loop, sess, map, meshes);
                }
                Err(e) => self.state.set_status(format!("Solution failed: {e}"), true),
            },
            MenuEvent::StartTutorial => match build_tutorial_from_menu(&self.state.game_dir) {
                Ok((mut sess, map, meshes)) => {
                    sess.muted = self.state.settings.master_volume == 0;
                    self.enter_match(event_loop, sess, map, meshes);
                }
                Err(e) => self.state.set_status(format!("Tutorial failed: {e}"), true),
            },
            MenuEvent::LoadSave(path) => match build_save_from_menu(&self.state.game_dir, &path) {
                Ok((mut sess, map, meshes)) => {
                    sess.muted = self.state.settings.master_volume == 0;
                    self.enter_match(event_loop, sess, map, meshes);
                }
                Err(e) => self.state.set_status(format!("Load failed: {e}"), true),
            },
            MenuEvent::StartReplay(rep, bookmarks, jump_bm) => {
                match build_replay_from_menu(&self.state.game_dir, *rep, bookmarks, jump_bm) {
                    Ok((mut sess, map, meshes)) => {
                        sess.muted = self.state.settings.master_volume == 0;
                        self.enter_match(event_loop, sess, map, meshes);
                    }
                    Err(e) => self.state.set_status(format!("Replay failed: {e}"), true),
                }
            }
            MenuEvent::StartReplayAt { replay, bookmarks, tick, pos, label } => {
                match build_replay_from_menu(&self.state.game_dir, *replay, bookmarks, None) {
                    Ok((mut sess, map, meshes)) => {
                        sess.muted = self.state.settings.master_volume == 0;
                        sess.seek_and_focus(tick, pos, &label);
                        self.enter_match(event_loop, sess, map, meshes);
                    }
                    Err(e) => self.state.set_status(format!("Replay failed: {e}"), true),
                }
            }
        }
    }

    /// Phase 70: a co-op match is running — its end records progress and opens the debrief
    /// (for an operation this build knows; others play without campaign tracking).
    fn begin_coop_match(&mut self, op_id: &str) {
        if matches!(self.active, ActiveMode::Match(_)) && self.state.campaign.begin_coop(op_id).is_ok() {
            self.campaign_match = true;
        } else if self.state.campaign.stage == crate::campaign::Stage::Briefing {
            self.state.campaign.launch_failed();
        }
    }

    fn poll_mp(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let mut dirty = false;
        // Phase 110: results of `/report` / `/block` from the lobby chat.
        for notice in crate::moderation::take_notices() {
            let failed = notice.contains("failed");
            self.state.set_status(notice, failed);
            dirty = true;
        }
        let mut host_launch = None;
        let mut launch_done: Option<Result<HostLaunchData, String>> = None;
        let mut client_launch = None;
        let mut fail_msg = None;

        // SEB-45: while the launch worker runs, its result is polled instead of the spent
        // lobby host (which would report Launch again); the room repaints for progress.
        if let Some(work) = &self.state.host_launch {
            match work.rx.try_recv() {
                Ok(r) => {
                    launch_done = Some(r);
                    dirty = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => dirty = true,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    launch_done = Some(Err("host-launch thread died".into()));
                    dirty = true;
                }
            }
        }

        match &mut self.state.mp_session {
            MpSession::Host(host) if self.state.host_launch.is_none() => match host.poll() {
                HostPoll::Idle => {}
                HostPoll::Changed => dirty = true,
                HostPoll::Launch(l) => {
                    host_launch = Some(*l);
                    dirty = true;
                }
                HostPoll::Failed(e) => {
                    fail_msg = Some(e);
                    dirty = true;
                }
            },
            // SEB-45: the launch worker runs; the spent host is left alone.
            MpSession::Host(_) => {}
            MpSession::Client(client) => match client.poll() {
                // Phase 88: the start handshake's map download progress.
                ClientPoll::Idle if client.starting && client.map_transfer().is_some() => dirty = true,
                ClientPoll::Idle => {}
                ClientPoll::Changed => dirty = true,
                ClientPoll::Launch(hs, transport) => {
                    // Phase 64: the match client reconnects by itself the way it joined.
                    let resilient = crate::net::RejoiningClient::new(*transport, client.reconnect.clone());
                    client_launch = Some((hs, resilient));
                    dirty = true;
                }
                ClientPoll::Closed(e) => {
                    fail_msg = Some(e);
                    dirty = true;
                }
            },
            MpSession::None => {}
        }

        if dirty {
            self.state.ensure_lobby_preview_image();
        }
        if let Some(msg) = fail_msg {
            self.state.close_mp_session();
            self.state.screen = ScreenId::Multiplayer;
            self.state.set_status(msg, true);
        }
        if let Some(launch) = host_launch {
            // Phase 70: a co-op lobby starts the briefed operation with the seated partners.
            let partners = launch.state.coop_partner_factions();
            let partners: Vec<&str> = partners.iter().map(String::as_str).collect();
            let coop = match launch.state.coop.as_ref() {
                Some(_) => match self.state.campaign.coop_launch(launch.state.peer_armies().len(), &partners) {
                    Ok(l) => Some(l),
                    Err(e) => {
                        self.state.mp_session = MpSession::None;
                        self.state.screen = ScreenId::Multiplayer;
                        self.state.set_status(format!("Co-op launch error: {e}"), true);
                        return true;
                    }
                },
                None => None,
            };
            let secs = BROADCAST_MIN_DELAYS[self.state.mp_broadcast_min];
            let bcast = HostBroadcast {
                rendezvous: settings::effective_rendezvous(Some(&self.state.settings)),
                broadcast: self.state.mp_broadcast,
                min_delay: (secs > 0).then(|| std::time::Duration::from_secs(secs)),
            };
            // SEB-45: the handshake + sync runs on the launch worker; the room stays up with
            // per-peer progress until it finishes.
            self.state.host_launch = Some(spawn_host_launch(&self.state.game_dir, launch, coop, bcast));
            self.state.set_status("Starting match - sending maps and mods...", false);
            return true;
        }
        if let Some(done) = launch_done {
            let work = self.state.host_launch.take().expect("launch work polled");
            self.state.mp_session = MpSession::None;
            let data = match done {
                Ok(d) => d,
                Err(e) => {
                    self.state.screen = ScreenId::Multiplayer;
                    self.state.set_status(format!("Net launch error: {e}"), true);
                    return true;
                }
            };
            match start_net_host_match(&self.state.game_dir, data, &self.state.settings, work.bcast) {
                Ok((sess, map, meshes)) => {
                    self.enter_match(event_loop, sess, map, meshes);
                    if let Some(op) = work.coop_op {
                        self.begin_coop_match(&op);
                    }
                }
                Err(e) => {
                    self.state.screen = ScreenId::Multiplayer;
                    self.state.set_status(format!("Net launch error: {e}"), true);
                }
            }
            return true;
        }
        if let Some((hs, transport)) = client_launch {
            self.state.mp_session = MpSession::None;
            let coop_op = crate::net::handshake_mission(&hs).ok().flatten().map(|m| m.map);
            // SEB-45: the host's custom mission travels in the handshake; adopt it for the
            // campaign shell when the partner lacks it, so the briefing, debrief and
            // progress work. A bad script leaves today's behaviour (no campaign match).
            if let Some(op_id) = &coop_op
                && !self.state.campaign.has_op(op_id)
                && let Some(src) = &hs.mission
            {
                let _ = self.state.campaign.adopt_remote_op(src);
            }
            match start_net_client_match(
                &self.state.game_dir,
                hs,
                transport,
                &self.state.settings,
                self.state.mp_client_broadcast,
            ) {
                Ok((sess, map, meshes)) => {
                    self.enter_match(event_loop, sess, map, meshes);
                    if let Some(op_id) = coop_op {
                        self.begin_coop_match(&op_id);
                    }
                }
                Err(e) => {
                    self.state.screen = ScreenId::Multiplayer;
                    self.state.set_status(format!("Net join error: {e}"), true);
                }
            }
            return true;
        }
        dirty
    }
}

impl ApplicationHandler for ShellApp {
    /// Drops the window and every GPU object while the event loop (and so the Wayland
    /// connection) is still alive; dropping them after `run_app` returned let driver teardown
    /// write through a closed connection (see `gpu_ctx`).
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.active = ActiveMode::Menu(None);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if matches!(self.active, ActiveMode::Menu(None))
            && let Err(e) = self.open_menu_window(event_loop)
        {
            self.init_err = Some(e);
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let ActiveMode::Match(ref mut play) = self.active {
            // Phase 86: rich presence while playing (and Steam invites queue a notice).
            self.state.poll_steam(true);
            // Phase 106: friends see "playing" / "watching".
            self.state.poll_friends(self.match_presence);
            play.about_to_wait(event_loop);
            if let Some(exit) = play.take_exit() {
                self.handle_play_exit(event_loop, exit);
            }
            return;
        }

        self.sync_menu_voice();
        let mp_dirty = self.poll_mp(event_loop);
        // `poll_mp` may just have entered a match (session handed over): keep the Steam lobby.
        let steam_dirty = self.state.poll_steam(matches!(self.active, ActiveMode::Match(_)));
        let profile_dirty = self.state.poll_profile();
        let tournaments_dirty = self.state.poll_tournaments();
        let servers_dirty = self.state.poll_servers();
        // Phase 265: one server status probe for the Options network page.
        let _net_status_dirty = self.state.poll_net_status();
        let friends_dirty = self.state.poll_friends(self.state.menu_presence());
        // Phase 107: WATCH LIVE list / feed; a connected feed opens the match window.
        let watch_dirty = self.state.poll_watch();
        if let Some((obs, hs, preset)) = self.state.watch.take_ready() {
            match watch_live_screen::start_watch_match(&self.state.game_dir, obs, hs, &preset, &self.state.settings) {
                Ok((sess, map, meshes)) => {
                    self.enter_match(event_loop, sess, map, meshes);
                    self.match_presence = crate::rendezvous::Presence::Watching;
                    return;
                }
                Err(e) => self.state.set_status(format!("Watch error: {e}"), true),
            }
        }
        let editor_dirty = self.state.poll_map_editor();
        let browser_dirty = self.state.poll_browser();
        let mod_browser_dirty = self.state.poll_mod_browser();
        let (first_run_dirty, ev) = self.state.poll_first_run();
        // Phase 93: "Detect best settings" progress / result.
        let bench_dirty = self.state.poll_bench();
        // Phase 96: update check / legacy replay worker.
        let update_dirty = self.state.poll_update();
        // Phase 105: post-game analysis worker.
        let analysis_dirty = self.state.poll_analysis();
        // Phase 137: Nemesis between-match learning worker.
        let nemesis_dirty = self.state.poll_nemesis();
        // Phase 169: the engine-rendered battle backdrop, the screen fade-in.
        let backdrop_dirty = self.state.poll_battle_backdrop();
        // Phase 111: the gamepad drives the focus chain.
        let navs = self.pad.poll();
        let pad_dirty = !navs.is_empty();
        if pad_dirty && let ActiveMode::Menu(Some(ref gpu)) = self.active {
            let (pw, ph) = gpu.size();
            let s = settings::ui_scale_for(pw as u32, ph as u32);
            let (w, h) = (pw / s, ph / s);
            for nav in navs {
                let ev = self.state.pad_nav(w, h, nav);
                self.handle_menu_event(event_loop, ev);
                if let Some(cue) = self.state.cue.take()
                    && let Some(a) = self.menu_audio()
                {
                    a.play_ui(cue);
                }
                if !matches!(self.active, ActiveMode::Menu(Some(_))) {
                    return;
                }
            }
        }
        let fading = self.state.transition_now() > 0.0;
        let drifting = self.state.screen == ScreenId::Main && self.state.nav.battle_ready;
        if !matches!(ev, MenuEvent::None) {
            self.handle_menu_event(event_loop, ev);
        }
        if let ActiveMode::Menu(Some(ref gpu)) = self.active {
            if mp_dirty
                || steam_dirty
                || profile_dirty
                || tournaments_dirty
                || servers_dirty
                || friends_dirty
                || watch_dirty
                || editor_dirty
                || browser_dirty
                || mod_browser_dirty
                || first_run_dirty
                || bench_dirty
                || update_dirty
                || analysis_dirty
                || nemesis_dirty
                || backdrop_dirty
                || pad_dirty
                || fading
                || drifting
            {
                gpu.window.request_redraw();
            }
            // Phase 170: a tooltip about to show, toasts fading.
            let now = crate::ui_kit::ui_now();
            let tip_pending = self.state.kit.tooltip.pending(now).is_some();
            let toasts = crate::ui_kit::toasts().lock().is_ok_and(|mut q| {
                q.expire(now);
                !q.is_empty()
            });
            if tip_pending || toasts || std::mem::replace(&mut self.tip_wait, tip_pending) {
                gpu.window.request_redraw();
            }
            let idle = matches!(self.state.mp_session, MpSession::None)
                && self.state.first_run.native.is_none()
                && !self.state.profile.busy()
                && !self.state.friends.busy()
                && !self.state.browser.busy()
                && !self.state.mod_browser.busy()
                && !self.state.update.busy()
                && !self.state.analysis.busy()
                && !self.state.nemesis.busy();
            let wait_ms = if fading {
                8
            } else if self.pad.connected() {
                // Phase 111: poll a connected pad at ~60 Hz.
                16
            } else if idle {
                100
            } else {
                20
            };
            event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(wait_ms)));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
        if let ActiveMode::Match(ref mut play) = self.active {
            play.window_event(event_loop, window_id, event);
            if let Some(exit) = play.take_exit() {
                self.handle_play_exit(event_loop, exit);
            }
            return;
        }

        let Some(gpu) = (match &mut self.active {
            ActiveMode::Menu(Some(g)) => Some(g),
            _ => None,
        }) else {
            return;
        };
        if gpu.window.id() != window_id {
            return;
        }

        // Phase 111: keyboard / mouse input switches prompts back from pad glyphs.
        if matches!(
            event,
            WindowEvent::KeyboardInput { .. } | WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. }
        ) {
            crate::pad_input::note_keyboard_mouse();
        }
        // Phase 90: every menu layout works in logical pixels (physical / UI scale).
        let (pw, ph) = gpu.size();
        let ui_scale = settings::ui_scale_for(pw as u32, ph as u32);
        let (w, h) = (pw / ui_scale, ph / ui_scale);
        let mut redraw = false;

        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                return;
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m.state(),
            WindowEvent::Resized(s) => {
                gpu.resize(s.width, s.height);
                if let Some(ref mut lob) = self.state.lobby {
                    let us = settings::ui_scale_for(s.width, s.height);
                    lob.visible_rows = lobby::visible_rows(lob, s.width as f32 / us, s.height as f32 / us);
                    lob.ensure_visible();
                }
                redraw = true;
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                settings::set_ui_dpi(scale_factor);
                if let Some(ref mut lob) = self.state.lobby {
                    let us = settings::ui_scale_for(gpu.config.width, gpu.config.height);
                    lob.visible_rows =
                        lobby::visible_rows(lob, gpu.config.width as f32 / us, gpu.config.height as f32 / us);
                    lob.ensure_visible();
                }
                redraw = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = (position.x as f32 / ui_scale, position.y as f32 / ui_scale);
                self.hover = Some(p);
                // Phase 100: menu rollover sound when the cursor enters another widget.
                let under = self.state.widgets(w, h).iter().rev().find(|(r, _)| r.contains(p.0, p.1)).map(|(r, _)| *r);
                self.state.kit.tooltip.hover(under, crate::ui_kit::ui_now());
                if under != self.hover_widget {
                    self.hover_widget = under;
                    if under.is_some()
                        && let Some(a) = self.menu_audio()
                    {
                        a.play_ui(crate::ui_parity::menu_cues::ROLLOVER);
                    }
                }
                if self.lmb_down {
                    // Phase 170: a list scrollbar drag, else a slider drag.
                    if let Some((mut l, area)) = self.state.kit.list_drag.take() {
                        if l.drag_to(area, p.1) {
                            self.state.set_list_offset(l.offset);
                        }
                        self.state.kit.list_drag = Some((l, area));
                    } else {
                        self.state.drag_slider(w, h, p.0, p.1);
                    }
                }
                redraw = true;
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let d = match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y.round() as i32,
                    MouseScrollDelta::PixelDelta(p) => -(p.y / 24.0).round() as i32,
                };
                if d != 0
                    && let Some((_, _, dd)) = self.state.kit.dropdown.as_mut()
                {
                    dd.wheel(d);
                    redraw = true;
                } else if d != 0 {
                    match self.state.screen {
                        ScreenId::Skirmish => {
                            if let Some(ref mut lob) = self.state.lobby {
                                lob.scroll_by(d);
                                redraw = true;
                            }
                        }
                        ScreenId::Keys => {
                            self.state.scroll_keys(d * 2, h);
                            redraw = true;
                        }
                        ScreenId::PatchNotes => {
                            self.state.patch_notes_wheel(d);
                            redraw = true;
                        }
                        ScreenId::Nemesis => {
                            self.state.nemesis_wheel(d);
                            redraw = true;
                        }
                        ScreenId::Replays => {
                            let max = self.state.replays.len().saturating_sub(12);
                            self.state.replay_scroll =
                                (self.state.replay_scroll as i64 + d as i64).clamp(0, max as i64) as usize;
                            redraw = true;
                        }
                        ScreenId::FirstRun(FirstRunStep::Browse) => {
                            if let Some(b) = self.state.first_run.browser.as_mut() {
                                b.scroll_by(d * 3);
                                redraw = true;
                            }
                        }
                        ScreenId::Mods => {
                            let max = self.state.mods_items.len().saturating_sub(8);
                            self.state.mods_scroll =
                                (self.state.mods_scroll as i64 + d as i64).clamp(0, max as i64) as usize;
                            redraw = true;
                        }
                        ScreenId::Campaign => {
                            self.state.campaign_scroll_by(d);
                            redraw = true;
                        }
                        _ => {}
                    }
                }
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => {
                let pressed = state == ElementState::Pressed;
                self.lmb_down = pressed;
                if !pressed {
                    self.state.kit.list_drag = None;
                }
                self.state.shift_held = self.modifiers.shift_key();
                if pressed && let Some((px, py)) = self.hover {
                    // Phase 100 / 169: the activation queues its click / back sound.
                    let ev = self.state.click(w, h, px, py);
                    self.handle_menu_event(event_loop, ev);
                    redraw = true;
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                // Phase 168: F9 files a playtest report from the menus too (note box first).
                if self.state.menu_report.typing() {
                    match event.physical_key {
                        PhysicalKey::Code(KeyCode::Escape) => self.state.menu_report.cancel(),
                        PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => {
                            if let Some(note) = self.state.menu_report.submit() {
                                let (pwu, phu) = (pw as u32, ph as u32);
                                let cursor = self.hover;
                                let input = self.state.menu_capture_input(w, h, note, cursor, (pwu, phu));
                                let st = &self.state;
                                let shot = crate::ui_kit::render_rgba(pwu, phu, &st.fonts, &st.images, |c| st.draw(c))
                                    .and_then(|(img, _)| {
                                        crate::playtest::encode_png(img.width, img.height, &img.pixels)
                                    });
                                let res = shot.and_then(|png| {
                                    self.state.save_menu_report(&crate::playtest::playtest_dir(), &input, &png)
                                });
                                match res {
                                    Ok(r) => self.state.set_status(
                                        format!("{} {}", crate::loc::tr("playtest.saved", "REPORT SAVED"), r.id),
                                        false,
                                    ),
                                    Err(e) => self.state.set_status(
                                        format!("{}: {e}", crate::loc::tr("playtest.failed", "REPORT FAILED")),
                                        true,
                                    ),
                                }
                            }
                        }
                        PhysicalKey::Code(KeyCode::Backspace) => self.state.menu_report.backspace(),
                        _ => {
                            if let Some(t) = &event.text {
                                self.state.menu_report.type_text(t);
                            }
                        }
                    }
                    gpu.window.request_redraw();
                    return;
                }
                if event.physical_key == PhysicalKey::Code(KeyCode::F9) && self.state.keys_capture.is_none() {
                    self.state.menu_report.open();
                    gpu.window.request_redraw();
                    return;
                }
                if self.state.screen == ScreenId::Keys
                    && let PhysicalKey::Code(code) = event.physical_key
                    && self.state.capture_key(code, self.modifiers)
                {
                    gpu.window.request_redraw();
                    return;
                }
                let code = match event.physical_key {
                    PhysicalKey::Code(c) => Some(c),
                    _ => None,
                };
                // Phase 170: modal dialog (Esc cancels; Tab / arrows / Enter below), open
                // dropdown, numeric slider entry.
                if code == Some(KeyCode::Escape)
                    && let Some((d, _)) = &self.state.kit.dialog
                {
                    let cancel = d.cancel();
                    self.state.dialog_choose(h, cancel);
                    gpu.window.request_redraw();
                    return;
                }
                if self.state.kit.dropdown.is_some() {
                    let list = code.and_then(ListKey::from_code);
                    if code == Some(KeyCode::Escape) {
                        self.state.kit.dropdown = None;
                    } else if let Some(k) = list.filter(|k| !matches!(k, ListKey::Up | ListKey::Down)) {
                        self.state.list_key(w, h, k);
                    } else if let Some(c) = code
                        && let Some(fk) = focus_audit::focus_key_for(c, self.modifiers.shift_key())
                    {
                        if let Some(ev) = self.state.focus_key(w, h, fk) {
                            self.handle_menu_event(event_loop, ev);
                        }
                    } else if let Some(t) = &event.text
                        && let Some((_, _, dd)) = self.state.kit.dropdown.as_mut()
                    {
                        for ch in t.chars().filter(|c| !c.is_control()) {
                            dd.type_char(ch, crate::ui_kit::ui_now());
                        }
                    }
                    if let ActiveMode::Menu(Some(ref g)) = self.active {
                        g.window.request_redraw();
                    }
                    return;
                }
                if self.state.kit.num_entry.is_some() {
                    match code {
                        Some(KeyCode::Enter | KeyCode::NumpadEnter) => self.state.num_entry_input(None, Some(true)),
                        Some(KeyCode::Escape) => self.state.num_entry_input(None, Some(false)),
                        Some(KeyCode::Tab) => {
                            self.state.num_entry_input(None, Some(true));
                            if let Some(fk) = focus_audit::focus_key_for(KeyCode::Tab, self.modifiers.shift_key()) {
                                self.state.focus_key(w, h, fk);
                            }
                        }
                        Some(c) if crate::ui_kit::edit_input_for(c, self.modifiers).is_some() => {
                            self.state.num_entry_input(crate::ui_kit::edit_input_for(c, self.modifiers), None)
                        }
                        _ => {
                            if let Some(t) = &event.text {
                                self.state.num_entry_input(Some(EditInput::Insert(t.to_string())), None);
                            }
                        }
                    }
                    gpu.window.request_redraw();
                    return;
                }
                if self.state.focus != FocusField::None {
                    match event.physical_key {
                        // Phase 168: Tab leaves the text field for the next widget.
                        PhysicalKey::Code(KeyCode::Tab) => {
                            let fk = focus_audit::focus_key_for(KeyCode::Tab, self.modifiers.shift_key());
                            if let Some(fk) = fk {
                                self.state.focus_key(w, h, fk);
                            }
                            redraw = true;
                        }
                        PhysicalKey::Code(KeyCode::Escape) => {
                            self.state.focus = FocusField::None;
                            redraw = true;
                        }
                        PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => {
                            // Phase 111: shared with the on-screen keyboard's DONE.
                            let ev = self.state.field_enter();
                            self.handle_menu_event(event_loop, ev);
                            redraw = true;
                        }
                        // Phase 170: caret, selection, word jumps, clipboard, undo.
                        PhysicalKey::Code(c) if crate::ui_kit::edit_input_for(c, self.modifiers).is_some() => {
                            if let Some(inp) = crate::ui_kit::edit_input_for(c, self.modifiers) {
                                self.state.edit_input(inp);
                            }
                            redraw = true;
                        }
                        _ => {
                            let cmd = self.modifiers.control_key() || self.modifiers.super_key();
                            if let Some(t) = event.text.as_ref().filter(|_| !cmd) {
                                self.last_typed = Some((t.to_string(), Instant::now()));
                                self.state.edit_input(EditInput::Insert(t.to_string()));
                                redraw = true;
                            }
                        }
                    }
                } else if let Some(k) = code
                    .and_then(ListKey::from_code)
                    .filter(|k| matches!(k, ListKey::PageUp | ListKey::PageDown | ListKey::Home | ListKey::End))
                    && self.state.list_key(w, h, k)
                {
                    // Phase 170: PageUp / PageDown / Home / End page the screen's list.
                    redraw = true;
                } else if let Some(t) = event.text.as_ref().filter(|t| t.chars().all(|c| c.is_ascii_digit()))
                    && let Some(Action::Opt(row)) = self.state.kb_focus.current
                    && self.state.start_num_entry(row, t)
                {
                    // Phase 170: typing a number on a focused slider edits its value.
                    redraw = true;
                } else if let PhysicalKey::Code(code) = event.physical_key
                    && let Some(fk) = focus_audit::focus_key_for(code, self.modifiers.shift_key())
                    && let Some(ev) = self.state.focus_key(w, h, fk)
                {
                    // Phase 168: keyboard focus (Tab / arrows / Enter on the focused widget).
                    self.handle_menu_event(event_loop, ev);
                    redraw = true;
                } else {
                    match event.physical_key {
                        PhysicalKey::Code(KeyCode::Escape) => {
                            // Phase 169: Esc pops one level on every screen (see `shell.rs`).
                            self.state.kb_focus.clear();
                            let ev = self.state.escape(h);
                            self.handle_menu_event(event_loop, ev);
                            redraw = true;
                        }
                        PhysicalKey::Code(KeyCode::ArrowUp) if self.state.screen == ScreenId::Factions => {
                            let ev = self.state.faction_select_relative(-1);
                            self.handle_menu_event(event_loop, ev);
                            redraw = true;
                        }
                        PhysicalKey::Code(KeyCode::ArrowDown) if self.state.screen == ScreenId::Factions => {
                            let ev = self.state.faction_select_relative(1);
                            self.handle_menu_event(event_loop, ev);
                            redraw = true;
                        }
                        PhysicalKey::Code(KeyCode::ArrowUp) if self.state.screen == ScreenId::Skirmish => {
                            if let Some(ref mut lob) = self.state.lobby {
                                lob.select_relative(-1);
                                self.state.ensure_lobby_preview_image();
                                redraw = true;
                            }
                        }
                        PhysicalKey::Code(KeyCode::ArrowDown) if self.state.screen == ScreenId::Skirmish => {
                            if let Some(ref mut lob) = self.state.lobby {
                                lob.select_relative(1);
                                self.state.ensure_lobby_preview_image();
                                redraw = true;
                            }
                        }
                        PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter)
                            if self.state.screen == ScreenId::Skirmish =>
                        {
                            if let Some(ref mut lob) = self.state.lobby
                                && let Some(launch) = lob.apply(LobbyAction::Start)
                            {
                                self.handle_menu_event(event_loop, MenuEvent::StartSkirmish(launch));
                                return;
                            }
                            redraw = true;
                        }
                        _ => {}
                    }
                }
            }
            // Phase 170: IME composition (Chinese, Japanese, Korean input methods).
            WindowEvent::Ime(ime) => {
                match ime {
                    winit::event::Ime::Preedit(text, cursor) => {
                        if self.state.focus != FocusField::None {
                            self.state.edit_input(EditInput::Preedit(text, cursor));
                        }
                    }
                    winit::event::Ime::Commit(text) => {
                        // A key event may already have typed the same text (no IME running).
                        let dup = self
                            .last_typed
                            .take()
                            .is_some_and(|(t, at)| t == text && at.elapsed() < Duration::from_millis(60));
                        if !dup {
                            if self.state.menu_report.typing() {
                                self.state.menu_report.type_text(&text);
                            } else if self.state.focus != FocusField::None {
                                self.state.edit_input(EditInput::Insert(text));
                            }
                        }
                    }
                    winit::event::Ime::Enabled | winit::event::Ime::Disabled => {}
                }
                redraw = true;
            }
            WindowEvent::RedrawRequested => {
                // SEB-51: battery frame cap, like the match window (no-op on mains / cap off).
                crate::low_end::pace_frame();
                let t_frame = Instant::now();
                if self.state.sync_fonts() {
                    gpu.reload_fonts(&self.state.fonts);
                }
                let mut canvas =
                    Canvas::new_scaled(pw, ph, ui_scale, &self.state.fonts, &self.state.images, self.hover);
                self.state.draw(&mut canvas);
                gpu.render(&canvas);
                if self.startup_probe_window {
                    gpu.wait_idle();
                    let first_frame_ms = t_frame.elapsed().as_secs_f64() * 1000.0;
                    let t = &self.state.startup_timings;
                    let sample = crate::perf_budget::ColdStartSample {
                        mode: "window".into(),
                        external_wall_ms: 0.0,
                        process_total_ms: crate::process_start().elapsed().as_secs_f64() * 1000.0,
                        settings_loc_ms: t.settings_loc_ms,
                        fonts_ms: t.fonts_ms,
                        images_ms: t.images_ms,
                        scan_maps_ms: t.scan_maps_ms,
                        state_other_ms: t.state_other_ms,
                        replays_mods_ms: t.replays_mods_ms,
                        window_gpu_ms: t.window_gpu_ms,
                        first_frame_ms,
                        peak_rss_kib: crate::perf_budget::peak_rss_kib(),
                        screen: format!("{:?}", self.state.screen),
                        adapter: gpu.adapter_name.clone(),
                        maps_found: self.state.map_count,
                    };
                    println!("{}", sample.to_json());
                    let display_probe = crate::display::DisplayProbeReport::capture(
                        event_loop,
                        &gpu.window,
                        gpu.config.width,
                        gpu.config.height,
                        &gpu.adapter_name,
                    );
                    println!("{}", display_probe.to_json());
                    self.startup_probe_window = false;
                    event_loop.exit();
                    return;
                }
            }
            _ => {}
        }

        // Phase 170: IME on while a text field has focus, its candidate window at the field.
        if let ActiveMode::Menu(Some(ref g)) = self.active {
            let want = self.state.focus != FocusField::None || self.state.menu_report.typing();
            if want != self.ime_on {
                g.window.set_ime_allowed(want);
                self.ime_on = want;
            }
            if want
                && let Some((r, _)) =
                    self.state.widgets(w, h).into_iter().find(|(_, a)| *a == Action::Focus(self.state.focus))
            {
                g.window.set_ime_cursor_area(
                    winit::dpi::LogicalPosition::new(f64::from(r.x * ui_scale), f64::from(r.bottom() * ui_scale)),
                    winit::dpi::LogicalSize::new(f64::from(r.w * ui_scale), f64::from(r.h * ui_scale)),
                );
            }
            if redraw {
                g.window.request_redraw();
            }
        }
        // Phase 169: the sound the last input queued (click / back / keyboard focus move).
        if let Some(cue) = self.state.cue.take()
            && let Some(a) = self.menu_audio()
        {
            a.play_ui(cue);
        }
    }
}

// ---------------------------------------------------------------------------
// Phase 67: headless campaign driver
// ---------------------------------------------------------------------------

/// Clicks the first widget of the current screen matching `pred`.
fn click_where(
    st: &mut MenuState,
    size: (f32, f32),
    what: &str,
    pred: impl Fn(&Action) -> bool,
) -> Result<MenuEvent, String> {
    // Phase 169: on the main menu, open the hub holding the entry first (as a player would).
    if st.screen == ScreenId::Main
        && !st.widgets(size.0, size.1).iter().any(|(_, a)| pred(a))
        && let Some(hub) = shell::Hub::ALL.into_iter().find(|h| h.entries().iter().any(|e| pred(&e.4)))
    {
        let r = st
            .widgets(size.0, size.1)
            .into_iter()
            .find(|(_, a)| *a == Action::Shell(shell::ShellAct::Hub(hub)))
            .map(|(r, _)| r.center());
        if let Some((x, y)) = r {
            st.click(size.0, size.1, x, y);
        }
    }
    let (x, y) = st
        .widgets(size.0, size.1)
        .into_iter()
        .find(|(_, a)| pred(a))
        .map(|(r, _)| r.center())
        .ok_or_else(|| format!("no {what} control on the {:?} screen", st.screen))?;
    Ok(st.click(size.0, size.1, x, y))
}

/// `farust campaign [GAME_DIR] [--op ID] [--difficulty D] [--human-ai DIFF] [--progress FILE]
/// [--seed S] [--max-ticks N] [--snapshots DIR] [--size WxH]`: drives the real menu state
/// machine headless — main menu CAMPAIGN → operation select → briefing → START → the mission
/// (human army played by `--human-ai`, idle without it) → debrief → progress saved → CONTINUE.
pub fn cmd_campaign(args: &[String]) -> Result<(), String> {
    // `--help` must not start an operation: that would play it through and record the result.
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "usage: farust campaign [GAME_DIR] [--op ID] [--difficulty easy|normal|hard] [--human-ai DIFF] \
             [--seed S] [--max-ticks N] [--progress FILE] [--snapshots DIR] [--size WxH]"
        );
        return Ok(());
    }
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let game_dir =
        args.get(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let size = flag("--size")
        .map(|s| settings::parse_resolution(&s))
        .transpose()?
        .map(|(w, h)| (w as f32, h as f32))
        .unwrap_or((1280.0, 800.0));
    let snapshots = flag("--snapshots").map(PathBuf::from);
    let mut st = MenuState::new(&game_dir, &MenuOptions::default())?;
    let progress = flag("--progress").map(PathBuf::from).unwrap_or_else(crate::campaign::default_progress_path);
    st.campaign.set_path(Some(progress.clone()));
    println!("progress: {}", progress.display());
    let snap = |st: &MenuState, name: &str| -> Result<(), String> {
        if let Some(dir) = &snapshots {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let out = dir.join(name);
            render_png(size.0 as u32, size.1 as u32, &out, &st.fonts, &st.images, |c| st.draw(c))?;
            println!("snapshot: {:?} -> {}", st.screen, out.display());
        }
        Ok(())
    };

    click_where(&mut st, size, "CAMPAIGN", |a| *a == Action::Go(ScreenId::Campaign))?;
    println!("[menu] main -> {:?}", st.screen);
    let want = flag("--op").unwrap_or_else(|| st.campaign.ops[st.campaign.selected].id.clone());
    let idx = st
        .campaign
        .ops
        .iter()
        .position(|o| o.id.eq_ignore_ascii_case(&want))
        .ok_or_else(|| format!("unknown operation '{want}'"))?;
    let target_track = st.campaign.ops[idx].track;
    if st.campaign.ops[idx].custom.is_none() && target_track != st.campaign_track {
        click_where(&mut st, size, "campaign track tab", |a| *a == Action::CampaignTrack(target_track))?;
    }
    click_where(&mut st, size, "operation row", |a| *a == Action::CampaignSelect(idx))?;
    if st.campaign.selected != idx {
        return Err(st.status.clone());
    }
    if let Some(d) = flag("--difficulty") {
        let d = crate::mission::MissionDifficulty::parse(&d).ok_or("bad --difficulty (easy, normal, hard)")?;
        for _ in 0..3 {
            if st.campaign.difficulty() == d {
                break;
            }
            click_where(&mut st, size, "difficulty", |a| *a == Action::CampaignDifficulty)?;
        }
    }
    let op = st.campaign.op().ok_or("no operation")?.clone();
    println!("[campaign] selected {} \"{}\" on {}", op.id, op.title(), st.campaign.difficulty().label());
    snap(&st, "campaign.png")?;

    click_where(&mut st, size, "BRIEFING", |a| *a == Action::CampaignBriefing)?;
    println!("[menu] campaign -> {:?}", st.screen);
    if let Some((_, v)) = &st.campaign_view {
        for (n, text, primary, marked) in &v.objectives {
            let m = if *marked { "marked" } else { "unmarked" };
            println!("  objective {n}: [{}] {text} ({m})", if *primary { "primary" } else { "secondary" });
        }
        if v.classified > 0 {
            println!("  + {} objective(s) classified until later phases", v.classified);
        }
    }
    for b in &op.mission.briefing {
        println!("  caption: {}{}", b.text, b.voice.as_ref().map(|v| format!("  (voice {v})")).unwrap_or_default());
    }
    snap(&st, "briefing.png")?;

    let MenuEvent::StartCampaign(launch) = click_where(&mut st, size, "START", |a| *a == Action::CampaignStart)? else {
        return Err(format!("START OPERATION did not launch: {}", st.status));
    };
    println!(
        "[menu] START OPERATION -> {} on {} (stage {:?})",
        launch.op_id,
        launch.difficulty.label(),
        st.campaign.stage
    );
    let seed = flag("--seed")
        .map(|s| s.parse::<u64>().map_err(|_| "bad --seed"))
        .transpose()?
        .unwrap_or(crate::sim::DEFAULT_SEED);
    let max_ticks = flag("--max-ticks")
        .map(|s| s.parse::<u64>().map_err(|_| "bad --max-ticks"))
        .transpose()?
        .unwrap_or(crate::mission::DEFAULT_MISSION_TICKS);
    let human_ai = flag("--human-ai");
    let opts =
        crate::mission::HeadlessOpts { seed, max_ticks, human_ai: human_ai.as_deref(), record: false, trace: None };
    let run = crate::mission::run_headless(&launch.source, &game_dir, &opts, &mut |l| println!("  {l}"))?;
    println!(
        "[play] result {:?} after {} ticks, hash {:016x}",
        run.world.result(),
        run.world.tick(),
        run.world.state_hash()
    );
    if let Some(rt) = run.world.mission() {
        let t = |p: &(u64, usize)| format!("{} @{}", run.mission.phases[p.1].id, crate::campaign::fmt_ticks(p.0));
        println!("[play] phases: {}", rt.phase_log.iter().map(t).collect::<Vec<_>>().join(" -> "));
    }
    let report = crate::campaign::MatchReport::from_world(&run.world, run.human, &run.rows);
    st.finish_campaign(report);
    println!("[menu] play -> {:?}", st.screen);
    if let Some(d) = &st.campaign.debrief {
        let r = &d.report;
        println!("  {} in {} on {}", r.outcome.title(), r.time_label(), r.difficulty.label());
        for o in &r.objectives {
            println!("  {:<9} {:?}  {}", if o.primary { "primary" } else { "secondary" }, o.state, o.text);
        }
        let s = &r.stats;
        println!(
            "  stats: built {} lost {} kills {} enemy-lost {} damage {} mass {} energy {}",
            s.built, s.lost, s.kills, s.enemy_lost, s.damage, s.mass_collected, s.energy_collected
        );
        match &d.saved {
            Ok(p) => println!(
                "  progress saved: {}{}",
                p.display(),
                if d.first_completion { " (first completion)" } else { "" }
            ),
            Err(e) => println!("  progress NOT saved: {e}"),
        }
    }
    snap(&st, "debrief.png")?;
    click_where(&mut st, size, "CONTINUE", |a| *a == Action::CampaignBack)?;
    println!("[menu] debrief -> {:?} (stage {:?})", st.screen, st.campaign.stage);
    // Phase 101: the operation select again, with the medals just earned.
    snap(&st, "campaign_after.png")?;
    let text = std::fs::read_to_string(&progress).map_err(|e| format!("{}: {e}", progress.display()))?;
    println!("--- {} ---\n{}", progress.display(), text.trim_end());
    Ok(())
}

/// Phase 92: drives the first-run wizard of a clean profile to a started skirmish with the
/// preselected defaults (NEXT, NEXT, NEXT, SKIRMISH, START); returns the clicks and the launch.
fn first_run_to_skirmish(
    st: &mut MenuState,
    size: (f32, f32),
    mut on_screen: impl FnMut(&MenuState, usize) -> Result<(), String>,
) -> Result<(usize, crate::lobby::LobbyLaunch), String> {
    if !st.maybe_start_first_run() {
        return Err("the first-run wizard did not open (profile not clean, game folder fine)".into());
    }
    let mut clicks = 0usize;
    on_screen(st, clicks)?;
    type Pred = fn(&Action) -> bool;
    let plan: [(&str, Pred); 5] = [
        ("NEXT (game folder)", |a| *a == Action::FrNext),
        ("NEXT (graphics)", |a| *a == Action::FrNext),
        ("NEXT (language)", |a| *a == Action::FrNext),
        ("SKIRMISH", |a| *a == Action::FrSkirmish),
        ("START", |a| *a == Action::Skirmish(LobbyAction::Start)),
    ];
    for (what, pred) in plan {
        let ev = click_where(st, size, what, pred)?;
        clicks += 1;
        if let MenuEvent::StartSkirmish(launch) = ev {
            return Ok((clicks, launch));
        }
        on_screen(st, clicks)?;
    }
    Err(format!("no skirmish after {clicks} clicks: {} (screen {:?})", st.status, st.screen))
}

/// `farust first-run [GAME_DIR] [--snapshots DIR] [--size WxH] [--ticks N]`: a clean temporary
/// profile, the real menu state machine driven by clicks through the first-run wizard to a
/// started skirmish (clicks counted), then the match built from the install and run N ticks
/// (default 300) headless. The user's own `settings.ini` is not touched.
pub fn cmd_first_run(args: &[String]) -> Result<(), String> {
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let game_dir =
        args.get(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let size = flag("--size")
        .map(|s| settings::parse_resolution(&s))
        .transpose()?
        .map(|(w, h)| (w as f32, h as f32))
        .unwrap_or((1280.0, 800.0));
    let ticks: u64 = flag("--ticks").map(|t| t.parse().map_err(|_| "bad --ticks")).transpose()?.unwrap_or(300);
    let snapshots = flag("--snapshots").map(PathBuf::from);
    let profile = std::env::temp_dir().join(format!("farust-first-run-{}", std::process::id())).join("settings.ini");
    let _ = std::fs::remove_file(&profile);
    println!("game dir: {}", game_dir.display());
    println!("profile:  {} (clean)", profile.display());

    let mut st = MenuState::new(&game_dir, &MenuOptions::default())?;
    st.settings = Settings::default();
    st.draft = Settings::default();
    st.settings_file = Some(profile.clone());
    let lang = st.settings.language.clone();
    let d = crate::install_check::diagnose(&game_dir);
    println!("install:  [{}] {} - {}", d.code(), d.headline(&lang), d.detail(&lang));
    let names = ["install", "graphics", "language", "start", "lobby"];
    let (clicks, launch) = first_run_to_skirmish(&mut st, size, |st, n| {
        println!("[{n} clicks] {:?}: {}", st.screen, st.status);
        if let ScreenId::FirstRun(FirstRunStep::Hardware) = st.screen
            && let Some(hw) = &st.first_run.hardware
        {
            println!(
                "    hardware: {} ({:?}, {}), {} threads, {} -> recommended {:?}",
                hw.gpu_name,
                hw.gpu,
                hw.backend,
                hw.cpu_threads,
                hw.ram_gib.map_or("? GiB".into(), |g| format!("{g:.1} GiB")),
                st.first_run.recommended
            );
        }
        if let Some(dir) = &snapshots {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let out = dir.join(format!("first-run-{n}-{}.png", names.get(n).unwrap_or(&"screen")));
            render_png(size.0 as u32, size.1 as u32, &out, &st.fonts, &st.images, |c| st.draw(c))?;
            println!("    snapshot -> {}", out.display());
        }
        Ok(())
    })?;
    println!(
        "[{clicks} clicks] skirmish started: map {} with {} armies, AI {}, seed {}",
        launch.map_id,
        launch.armies.len(),
        st.ai_difficulty.name(),
        launch.seed
    );
    let saved = Settings::load_from(&profile).0;
    println!(
        "profile saved: first_run_done={} language={} shadows={} water={} aa={}",
        saved.first_run_done,
        saved.language,
        saved.shadow_quality.key(),
        saved.water_quality.key(),
        saved.aa.key()
    );
    if ticks > 0 {
        let t0 = Instant::now();
        let (mut session, _map, _meshes) =
            build_skirmish_from_menu(&st.game_dir, &launch, st.ai_difficulty, st.game_options, &st.game_mode)?;
        println!("[play] match built in {:.1}s", t0.elapsed().as_secs_f32());
        while session.world.tick() < ticks {
            for ai in &mut session.ais {
                ai.think(&mut session.world);
            }
            session.world.step();
        }
        println!("[play] {} ticks, hash {:016x}", session.world.tick(), session.world.state_hash());
    }
    let _ = std::fs::remove_dir_all(profile.parent().unwrap_or(&profile));
    if clicks > 5 {
        return Err(format!("first skirmish took {clicks} clicks (limit 5)"));
    }
    println!("PASS: first skirmish in {clicks} clicks (limit 5)");
    Ok(())
}

// ---------------------------------------------------------------------------
// Match builders
// ---------------------------------------------------------------------------

fn build_skirmish_from_menu(
    game_dir: &Path,
    launch: &crate::lobby::LobbyLaunch,
    ai_diff: Difficulty,
    game_options: GameOptions,
    mode: &crate::game_mode::GameMode,
) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    // Phase 103: the mode may ally the players and add its wave army before the world exists.
    let (mut session, map, meshes) = lobby::build_match(game_dir, launch, game_options, Some(mode))?;
    let levels: Vec<(crate::skirmish::ArmyId, Difficulty)> = session
        .world
        .armies()
        .iter()
        .filter(|a| session.spectate || a.id != session.human_army)
        .map(|a| (a.id, launch.ai_for(a.id as usize, ai_diff)))
        .collect();
    // Phase 137: Nemesis armies get the local player model (opt-in) and the bandit's plan,
    // or the base portfolio without one; the snapshot goes into the replay header.
    let nem_armies: Vec<crate::skirmish::ArmyId> =
        levels.iter().filter(|l| l.1 == Difficulty::Nemesis).map(|l| l.0).collect();
    let (nem_setups, strength, micro) = if nem_armies.is_empty() {
        (Vec::new(), 100, None)
    } else {
        let dir = crate::nemesis::nemesis_dir();
        let prefs = crate::nemesis::session::Prefs::load(&dir);
        let profile = prefs.profile_for(&crate::settings::input_settings().player_name);
        let setups = crate::nemesis::session::menu_setups(&dir, &profile, &nem_armies, session.world.seed());
        // Phase 136: the learned engagement policy rides along with a model setup.
        let micro = if setups.is_empty() { None } else { crate::nemesis::micro::menu_policy(&dir, &profile) };
        (setups, prefs.strength, micro)
    };
    if let Some(rec) = session.recorder.as_mut() {
        rec.nemesis = crate::nemesis::session::entries(&nem_setups);
        if let Some(row) = &micro {
            crate::nemesis::micro::attach_to_entries(&mut rec.nemesis, row);
        }
    }
    let ais = levels
        .iter()
        .map(|&(army, d)| match d {
            Difficulty::Nemesis => {
                let setup = nem_setups.iter().find(|s| s.army == army);
                let ai = crate::nemesis::session::equip(army, setup, strength);
                match (&micro, setup) {
                    (Some(row), Some(_)) => ai.with_micro(row.params),
                    _ => ai,
                }
            }
            d => ScriptedAi::with_difficulty(army, d),
        })
        .collect();
    session.set_ais(ais);
    Ok((session, map, meshes))
}

pub(crate) fn build_mission_from_source(
    game_dir: &Path,
    source: &str,
) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    let m = crate::mission::Mission::parse(source)?;
    let catalog = m.load_catalog(game_dir)?;
    let map = MapContext::load(game_dir, &m.map)?;
    let meshes = UnitMeshCache::load(Some(game_dir), &catalog);
    let world = crate::mission::build_world(&m, catalog, &map, crate::sim::DEFAULT_SEED)?;
    let human = m.human_army().unwrap_or(0) as crate::skirmish::ArmyId;
    let mut session = PlaySession::new(world, human, false, 1);
    // Phase 156: only the mission's AI armies (not its scripted `ai none` ones) are AIs, also
    // for saves of this match.
    session.set_ais(crate::mission::ai_armies(&m, None)?);
    Ok((session, map, meshes))
}

/// Phase 104: the scripted solution of challenge `id`, played headless into a replay.
fn solution_replay(game_dir: &Path, id: &str) -> Result<Replay, String> {
    let ch = crate::challenge::find(id).ok_or_else(|| format!("unknown challenge '{id}'"))?;
    let (catalog, map) = crate::challenge::load_data(&ch, game_dir)?;
    let r = crate::challenge::run(
        &ch,
        catalog,
        &map,
        &crate::challenge::Player::Solution,
        1,
        crate::challenge::MAX_CHALLENGE_TICKS,
        &mut |_| {},
    )?;
    Ok(r.replay)
}

/// Phase 39: the built-in tutorial mission as a ready-to-play session.
fn build_tutorial_from_menu(game_dir: &Path) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    build_mission_from_source(game_dir, crate::mission::TUTORIAL)
}

/// Phase 169: a saved game (the quicksave) as a ready-to-play session.
fn build_save_from_menu(game_dir: &Path, path: &Path) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    let save = savegame::SaveGame::read(path)?;
    let rep = &save.replay;
    let needs_content = !rep.header.mods.is_empty()
        || rep
            .header
            .mission
            .as_deref()
            .and_then(|s| crate::mission::Mission::parse(s).ok())
            .is_some_and(|m| m.needs_content_pack());
    let mut catalog = if needs_content {
        Catalog::load_with_mods(game_dir, &crate::faction::mods_with_content(None))?
    } else {
        Catalog::load(game_dir)?
    };
    if let Some(src) = &rep.header.mission {
        crate::mission::ensure_mission_types_src(src, &mut catalog, game_dir)?;
    }
    let map = MapContext::load(game_dir, &rep.header.map_id)?;
    let meshes = UnitMeshCache::load(Some(game_dir), &catalog);
    let origin = savegame::origin_world(catalog, &map, rep)?;
    let session = save.into_session(origin)?;
    Ok((session, map, meshes))
}

fn build_replay_from_menu(
    game_dir: &Path,
    rep: Replay,
    bookmarks: Vec<Bookmark>,
    jump_bm: Option<usize>,
) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    let needs_content = !rep.header.mods.is_empty()
        || rep
            .header
            .mission
            .as_deref()
            .and_then(|s| crate::mission::Mission::parse(s).ok())
            .is_some_and(|m| m.needs_content_pack());
    let mut catalog = if needs_content {
        let mods = crate::faction::mods_with_content(None);
        Catalog::load_with_mods(game_dir, &mods)?
    } else {
        Catalog::load(game_dir)?
    };
    if let Some(src) = &rep.header.mission {
        crate::mission::ensure_mission_types_src(src, &mut catalog, game_dir)?;
    }
    let map = MapContext::load(game_dir, &rep.header.map_id)?;
    let meshes = UnitMeshCache::load(Some(game_dir), &catalog);
    let world = savegame::origin_world(catalog, &map, &rep)?;
    let mut session = PlaySession::new_replay(world, rep, 1);
    if !bookmarks.is_empty() {
        session.set_replay_bookmarks(bookmarks);
    }
    if let Some(bi) = jump_bm {
        session.jump_to_bookmark(bi);
    }
    Ok((session, map, meshes))
}

/// Phase 107: what the hub's host panel asked for: broadcast the match, minimum delay.
struct HostBroadcast {
    rendezvous: String,
    broadcast: bool,
    min_delay: Option<std::time::Duration>,
}

/// SEB-45: the host's START work that runs off the UI thread (catalog + map load,
/// handshakes, mod/map sync to every peer): the room stays responsive and shows per-peer
/// progress instead of freezing for the transfer.
struct HostLaunchWork {
    /// `(peer name, serving slot)` for the room's progress lines.
    progress: Vec<(String, crate::map_pack::HostSyncProgress)>,
    rx: std::sync::mpsc::Receiver<Result<HostLaunchData, String>>,
    /// The co-op operation's id (for the campaign shell when the match starts).
    coop_op: Option<String>,
    bcast: HostBroadcast,
}

/// What the launch worker hands back to the UI thread.
struct HostLaunchData {
    hs: crate::net::Handshake,
    host: crate::net::LockstepHost,
    map: MapContext,
    catalog: Catalog,
}

/// SEB-45: starts the launch worker (see [`HostLaunchWork`]).
fn spawn_host_launch(
    game_dir: &Path,
    launch: crate::net_lobby::NetHostLaunch,
    coop: Option<crate::campaign::Launch>,
    bcast: HostBroadcast,
) -> HostLaunchWork {
    // One serving slot per peer (peer-id keyed; the host serves itself nothing).
    let slots: Vec<(u8, String, crate::map_pack::HostSyncProgress)> = launch
        .state
        .peers
        .iter()
        .filter(|p| p.id != crate::net_lobby::HOST_ID)
        .map(|p| (p.id, p.name.clone(), std::sync::Arc::new(std::sync::Mutex::new(None))))
        .collect();
    let progress: Vec<(String, crate::map_pack::HostSyncProgress)> =
        slots.iter().map(|(_, n, s)| (n.clone(), s.clone())).collect();
    let wire: Vec<(u8, crate::map_pack::HostSyncProgress)> = slots.iter().map(|(id, _, s)| (*id, s.clone())).collect();
    let game_dir = game_dir.to_path_buf();
    let coop_op = coop.as_ref().map(|l| l.op_id.clone());
    let rendezvous = (bcast.rendezvous.clone(), bcast.min_delay);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("host-launch".into())
        .spawn(move || {
            let r = host_launch_worker(game_dir, launch, coop, rendezvous, &wire);
            let _ = tx.send(r);
        })
        .expect("host-launch thread spawns");
    HostLaunchWork { progress, rx, coop_op, bcast }
}

fn host_launch_worker(
    game_dir: PathBuf,
    mut launch: crate::net_lobby::NetHostLaunch,
    coop: Option<crate::campaign::Launch>,
    bcast_rendezvous: (String, Option<std::time::Duration>),
    slots: &[(u8, crate::map_pack::HostSyncProgress)],
) -> Result<HostLaunchData, String> {
    // Phase 107: the minimum delay is registered before the handshake leaves the host.
    launch.broadcast_policy = bcast_rendezvous.1.map(|d| (bcast_rendezvous.0.clone(), d));
    // Phase 85: the lobby's voted mods are the match's mods (the catalog loads the active set).
    let voted: Vec<crate::mods::ModIdentity> = launch.mods.iter().map(crate::mods::Mod::identity).collect();
    if voted != crate::mods::active_identities() {
        crate::mods::set_active_mods(launch.mods.clone());
    }
    let catalog = match &coop {
        Some(l) => crate::mission::Mission::parse(&l.source)?.load_catalog(&game_dir)?,
        None => Catalog::load(&game_dir)?,
    };
    let map = MapContext::load(&game_dir, &launch.state.map_id)?;
    let (hs, host) = match &coop {
        // Phase 70: the operation's own armies and script; the seats are armies 0..players.
        Some(l) => {
            let seed = launch.state.seed;
            launch.into_coop_transport(crate::net::coop_handshake(&l.source, &catalog, &map, seed, 0)?, slots)?
        }
        None => launch.into_transport_on(&map, &catalog, slots)?,
    };
    Ok(HostLaunchData { hs, host, map, catalog })
}

fn start_net_host_match(
    game_dir: &Path,
    data: HostLaunchData,
    settings: &Settings,
    bcast: HostBroadcast,
) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    let HostLaunchData { hs, mut host, map, catalog } = data;
    // Phase 64: the lobby listener / invite code keep accepting rejoins during the match.
    host.enable_rejoin(None, &hs, std::time::Duration::from_secs(20))?;
    let meshes = UnitMeshCache::load(Some(game_dir), &catalog);
    let world = world_from_handshake(catalog, &map, &hs)?;
    let mut session = PlaySession::new(world, 0, false, 1);
    session.muted = settings.master_volume == 0;
    let transport: Box<dyn crate::net::TurnTransport> = if bcast.broadcast {
        match crate::net::Broadcaster::start(&bcast.rendezvous, &hs, crate::net::DEFAULT_BROADCAST_DELAY) {
            Ok(up) => {
                session.status_banner = format!("Broadcasting: code {} ({} s delay)", up.code(), up.delay().as_secs());
                Box::new(crate::net::Broadcasting::new(host, up))
            }
            Err(e) => {
                session.status_banner = format!("Broadcast failed: {e}");
                Box::new(host)
            }
        }
    } else {
        Box::new(host)
    };
    NetHandle::start(&session.world, &hs, transport)?.attach(&mut session);
    Ok((session, map, meshes))
}

/// SEB-64: a joining menu client broadcasts when it toggled broadcast and holds a
/// player seat (observers join without turn-0 state, like the CLI's `--broadcast` rule).
fn client_wants_broadcast(toggled: bool, assigned_army: u8) -> bool {
    toggled && !crate::net::is_observer(assigned_army)
}

fn start_net_client_match(
    game_dir: &Path,
    hs: crate::net::Handshake,
    client: crate::net::RejoiningClient,
    settings: &Settings,
    broadcast: bool,
) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    let catalog = crate::net::load_handshake_catalog(game_dir, &hs)?;
    let map = MapContext::load_for_handshake(game_dir, &hs)?;
    let meshes = UnitMeshCache::load(Some(game_dir), &catalog);
    let world = world_from_handshake(catalog, &map, &hs)?;
    let mut session = PlaySession::new(world, hs.assigned_army, false, 1);
    session.muted = settings.master_volume == 0;
    // Phase 65: survive the loss of the host (lowest remaining player takes over).
    // Phase 107: as the new host, continue the lost host's broadcast.
    let cfg = crate::net::MigrationConfig {
        broadcast_handoff: Some(settings::effective_rendezvous(Some(settings))),
        ..crate::net::MigrationConfig::default()
    };
    let client = crate::net::MigratingClient::new(client, &hs, cfg);
    // SEB-64: broadcast the joined match through the same wrapper the CLI's
    // `join --broadcast` uses (listed, default delay, handoff on migration).
    let transport: Box<dyn crate::net::TurnTransport> = if client_wants_broadcast(broadcast, hs.assigned_army) {
        let rv = settings::effective_rendezvous(Some(settings));
        match crate::net::Broadcaster::start(&rv, &hs, crate::net::DEFAULT_BROADCAST_DELAY) {
            Ok(up) => {
                session.status_banner = format!("Broadcasting: code {} ({} s delay)", up.code(), up.delay().as_secs());
                Box::new(crate::net::Broadcasting::new(client, up))
            }
            Err(e) => {
                session.status_banner = format!("Broadcast failed: {e}");
                Box::new(client)
            }
        }
    } else {
        Box::new(client)
    };
    NetHandle::start(&session.world, &hs, transport)?.attach(&mut session);
    Ok((session, map, meshes))
}

/// Phase 114: verifies key menu screens (Main, Options) fit a synthetic HiDPI / multi-monitor
/// physical canvas `(w, h)` at effective UI scale `sc` with no clipped or overlapping widgets.
#[cfg(test)]
pub(crate) fn check_hidpi_menu_screens(w: u32, h: u32, sc: f32) -> Vec<String> {
    let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).expect("menu init");
    let (lw, lh) = (w as f32 / sc, h as f32 / sc);
    let mut errors = Vec::new();
    for screen in [ScreenId::Main, ScreenId::Options] {
        st.screen = screen;
        let rects: Vec<(String, [f32; 4])> =
            st.widgets(lw, lh).into_iter().map(|(r, a)| (format!("{a:?}"), [r.x, r.y, r.w, r.h])).collect();
        for p in crate::ui_kit::layout_check::problems(&rects, lw, lh, sc, true) {
            errors.push(format!("{screen:?}: {p}"));
        }
        let mut c = Canvas::new_scaled(w as f32, h as f32, sc, &st.fonts, &st.images, None);
        st.draw(&mut c);
        let outside = c
            .batches
            .iter()
            .flat_map(|b| b.verts.iter())
            .filter(|v| v.pos.iter().any(|p| !p.is_finite() || p.abs() > 1.001))
            .count();
        if outside > 0 {
            errors.push(format!("{screen:?}: {outside} vertices outside window"));
        }
    }
    errors
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay::ReplayHeader;
    use crate::skirmish::VictoryCondition;
    use crate::ui_kit::hit_test;

    fn sample_vault_entry(name: &str, map_id: &str) -> VaultEntry {
        VaultEntry {
            file_name: name.into(),
            file_size: 2048,
            mtime_secs: 1_760_000_000,
            mtime_nanos: 0,
            content_hash: 0x1234_5678,
            map_id: map_id.into(),
            map_name: format!("{map_id} Valley"),
            date_ymd: "2026-10-09".into(),
            duration_ticks: 1800,
            seed: 42,
            victory: VictoryCondition::Assassination,
            unit_cap: 500,
            rules: crate::skirmish::RULES_VERSION,
            armies: vec![
                vault::VaultArmy { name: "Alpha".into(), faction: 0, team: 0, start: (0, 0) },
                vault::VaultArmy { name: "Beta".into(), faction: 2, team: 1, start: (1000, 1000) },
            ],
            winner: Some(vault::VaultWinner::Army { id: 0, name: "Alpha".into(), faction: 0, team: 0 }),
            mods: vec![],
            mission_name: None,
            commands: 42,
            checkpoints: 6,
            final_hash: 0x1234,
            bookmarks: vec![vault::Bookmark {
                tick: 1750,
                kind: vault::BookmarkKind::AcuDeath,
                army: Some(1),
                pos: (1000, 1000),
                label: "Beta (Cybran) ACU destroyed".into(),
            }],
            sim_indexed: true,
            thumb_file: None,
            share_code: Some("ABCD-2345".into()),
        }
    }

    #[test]
    fn screen_id_parses_all_variants() {
        assert_eq!(ScreenId::from_str("main").unwrap(), ScreenId::Main);
        assert_eq!(ScreenId::from_str("skirmish").unwrap(), ScreenId::Skirmish);
        assert_eq!(ScreenId::from_str("lobby").unwrap(), ScreenId::Skirmish);
        assert_eq!(ScreenId::from_str("multiplayer").unwrap(), ScreenId::Multiplayer);
        assert_eq!(ScreenId::from_str("mp-lobby").unwrap(), ScreenId::MpLobby);
        assert_eq!(ScreenId::from_str("replays").unwrap(), ScreenId::Replays);
        assert_eq!(ScreenId::from_str("mods").unwrap(), ScreenId::Mods);
        assert_eq!(ScreenId::from_str("options").unwrap(), ScreenId::Options);
        assert_eq!(ScreenId::from_str("keys").unwrap(), ScreenId::Keys);
        assert_eq!(ScreenId::from_str("profile").unwrap(), ScreenId::Profile);
        assert_eq!(ScreenId::from_str("lobbies").unwrap(), ScreenId::LobbyBrowser);
        assert_eq!(ScreenId::from_str("mod-browser").unwrap(), ScreenId::ModBrowser);
        assert_eq!(ScreenId::from_str("first-run").unwrap(), ScreenId::FirstRun(FirstRunStep::Install));
        assert_eq!(ScreenId::from_str("first-run-start").unwrap(), ScreenId::FirstRun(FirstRunStep::Start));
        assert_eq!(ScreenId::from_str("analysis").unwrap(), ScreenId::Analysis);
        assert_eq!(ScreenId::from_str("coach").unwrap(), ScreenId::Analysis);
        assert_eq!(ScreenId::from_str("factions").unwrap(), ScreenId::Factions);
        assert_eq!(ScreenId::from_str("faction-select").unwrap(), ScreenId::Factions);
        assert!(ScreenId::from_str("bogus").is_err());
    }

    #[test]
    fn all_menu_screens_draw_and_hit_test_cleanly() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let entry = sample_vault_entry("test.farust-replay", "SCMP_001");
        st.vault_index.entries.push(entry.clone());
        st.replays.push(ReplayItem {
            path: PathBuf::from("/tmp/test.farust-replay"),
            thumb_key: "rthumb:1234".into(),
            entry,
        });
        st.lobby = Some(LobbyState::with_maps(
            Path::new("/nonexistent"),
            vec![LobbyMap {
                id: "SCMP_001".into(),
                name: "Burial Mounds".into(),
                size: (256, 256),
                armies: 2,
                meta: Default::default(),
            }],
            "SCMP_001",
            42,
            "Tester",
            0,
        ));
        st.start_host_lobby("127.0.0.1:0").unwrap();

        st.mods_items.push(ModListItem {
            spec: "heavy-tanks-001".into(),
            loaded: Some(crate::mods::Mod::from_memory(
                "name = 'Heavy Tanks'\nuid = 'heavy-tanks-001'\nversion = 1\nauthor = 'Test'\ndescription = 'Boosts tanks'\n",
                vec![("units/UEL0201/UEL0201_unit.bp".into(), "UnitBlueprint { Merge = true, Defense = { MaxHealth = 500 } }".into())],
                "heavy",
            )),
            error: None,
            dir: Some(PathBuf::from("/tmp/heavy")),
            blueprint_ids: vec!["UEL0201".into()],
            enabled: true,
        });
        st.recompute_mod_conflicts();

        let (af_rep, af_report) = analysis_screen::analysis_screen_fixture();
        st.analysis.set_ready(Some(af_rep), Vec::new(), af_report, Some(0));

        for screen in [
            ScreenId::Main,
            ScreenId::Skirmish,
            ScreenId::Multiplayer,
            ScreenId::MpLobby,
            ScreenId::Replays,
            ScreenId::Mods,
            ScreenId::Options,
            ScreenId::Keys,
            ScreenId::Profile,
            ScreenId::LobbyBrowser,
            ScreenId::ModBrowser,
            ScreenId::Challenges,
            ScreenId::ChallengeResult,
            ScreenId::Achievements,
            ScreenId::Analysis,
            ScreenId::Factions,
            ScreenId::Friends,
            ScreenId::WatchLive,
            ScreenId::CommunityServers,
        ] {
            st.screen = screen;
            let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, Some((200.0, 200.0)));
            st.draw(&mut c);
            let idx_count: usize = c.batches.iter().map(|b| b.idx.len()).sum();
            assert!(idx_count > 100, "{screen:?} drew too few indices ({idx_count})");
            let ws = st.widgets(1280.0, 800.0);
            assert!(!ws.is_empty(), "{screen:?} has no widgets");
            for (r, _) in &ws {
                assert!(r.right() <= 1280.5 && r.bottom() <= 800.5, "{screen:?} offscreen {r:?}");
                let (cx, cy) = r.center();
                assert!(hit_test(&ws, cx, cy).is_some(), "{screen:?} missed hit at {r:?}");
            }
        }
        st.close_mp_session();
    }

    #[test]
    fn options_and_skirmish_cycles_update_state() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Options);
        let ws = st.options_widgets(1280.0, 800.0);
        let find = |pred: fn(&Action) -> bool| ws.iter().find(|(_, a)| pred(a)).unwrap().0.center();
        let (rx, ry) = find(|a| matches!(a, Action::Opt(options_screen::OptRow::Resolution)));
        let before = st.draft.resolution;
        st.click(1280.0, 800.0, rx, ry);
        st.pick_next(800.0);
        assert_ne!(st.draft.resolution, before);

        let (vx, vy) = find(|a| matches!(a, Action::Opt(options_screen::OptRow::Vsync)));
        let bv = st.draft.vsync;
        st.click(1280.0, 800.0, vx, vy);
        assert_ne!(st.draft.vsync, bv);

        st.navigate(ScreenId::Skirmish);
        st.lobby = Some(LobbyState::with_maps(
            Path::new("/nonexistent"),
            vec![LobbyMap {
                id: "A".into(),
                name: "Alpha".into(),
                size: (256, 256),
                armies: 2,
                meta: Default::default(),
            }],
            "A",
            1,
            "You",
            0,
        ));
        let sws = st.skirmish_widgets(1280.0, 800.0);
        let (dx, dy) = sws.iter().find(|(_, a)| matches!(a, Action::CycleAiDiff)).unwrap().0.center();
        let d0 = st.ai_difficulty;
        st.click(1280.0, 800.0, dx, dy);
        st.pick_next(800.0);
        assert_ne!(st.ai_difficulty, d0);
        let (wx, wy) = sws.iter().find(|(_, a)| matches!(a, Action::CycleMode)).unwrap().0.center();
        let v0 = st.game_options.victory;
        st.click(1280.0, 800.0, wx, wy);
        st.pick_next(800.0);
        assert_ne!(st.game_options.victory, v0);
        let _ = ReplayHeader {
            map_id: "A".into(),
            seed: 1,
            setups: vec![],
            options: st.game_options,
            mods: vec![],
            rules: crate::skirmish::RULES_VERSION,
            mission: None,
            build: String::new(),
            mode: None,
            session: Default::default(),
            perspective: None,
            nemesis: Vec::new(),
        };
    }

    #[test]
    fn classic_theme_draws_and_hit_tests_all_screens() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings.ui_theme = UiTheme::Classic;
        st.draft.ui_theme = UiTheme::Classic;
        st.lobby = Some(LobbyState::with_maps(
            Path::new("/nonexistent"),
            vec![LobbyMap {
                id: "SCMP_001".into(),
                name: "Burial Mounds".into(),
                size: (256, 256),
                armies: 2,
                meta: Default::default(),
            }],
            "SCMP_001",
            42,
            "Tester",
            0,
        ));
        st.start_host_lobby("127.0.0.1:0").unwrap();
        let (af_rep, af_report) = analysis_screen::analysis_screen_fixture();
        st.analysis.set_ready(Some(af_rep), Vec::new(), af_report, Some(0));
        for fidx in 0..FACTION_KEYS.len() {
            st.settings.default_faction = fidx;
            st.draft.default_faction = fidx;
            for screen in [
                ScreenId::Main,
                ScreenId::Skirmish,
                ScreenId::Multiplayer,
                ScreenId::MpLobby,
                ScreenId::Replays,
                ScreenId::Mods,
                ScreenId::Options,
                ScreenId::Keys,
                ScreenId::Profile,
                ScreenId::LobbyBrowser,
                ScreenId::ModBrowser,
                ScreenId::Challenges,
                ScreenId::ChallengeResult,
                ScreenId::Achievements,
                ScreenId::Analysis,
            ] {
                st.screen = screen;
                let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, Some((200.0, 200.0)));
                st.draw(&mut c);
                assert!(c.classic.is_some());
                let idx_count: usize = c.batches.iter().map(|b| b.idx.len()).sum();
                assert!(idx_count > 100, "{screen:?} faction {fidx} drew too few indices");
                let ws = st.widgets(1280.0, 800.0);
                for (r, _) in &ws {
                    assert!(r.right() <= 1280.5 && r.bottom() <= 800.5, "{screen:?} offscreen {r:?}");
                    let (cx, cy) = r.center();
                    assert!(hit_test(&ws, cx, cy).is_some(), "{screen:?} missed hit at {r:?}");
                }
            }
        }
        st.close_mp_session();
    }

    #[test]
    fn options_language_cycler_switches_and_draws_german() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Options);
        assert_eq!(st.draft.language, "us");
        st.options.tab = options_screen::OptTab::Interface;
        let ws = st.options_widgets(1280.0, 800.0);
        let (cx, cy) =
            ws.iter().find(|(_, a)| matches!(a, Action::Opt(options_screen::OptRow::Language))).unwrap().0.center();
        st.click(1280.0, 800.0, cx, cy);
        st.pick_next(800.0);
        assert_eq!(st.draft.language, "de");
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);
        assert!(c.batches.iter().map(|b| b.idx.len()).sum::<usize>() > 100);
    }

    #[test]
    fn main_menu_campaign_and_tutorial_buttons_dispatch_events() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        // Phase 169: both live in the Play hub.
        assert!(!st.widgets(1280.0, 800.0).iter().any(|(_, a)| *a == Action::StartTutorial));
        st.nav.hub = Some(shell::Hub::Play);
        let ws = st.widgets(1280.0, 800.0);
        assert!(ws.iter().any(|(_, a)| *a == Action::Go(ScreenId::Campaign)), "CAMPAIGN button on main menu");
        let (tx, ty) = ws
            .iter()
            .find(|(_, a)| matches!(a, Action::StartTutorial))
            .expect("TUTORIAL button on main menu")
            .0
            .center();
        assert!(matches!(st.click(1280.0, 800.0, tx, ty), MenuEvent::StartTutorial));
    }

    /// SEB-45: the operation list scrolls (UP/DOWN buttons, wheel, clicks): rows below
    /// the fold — where custom and adopted co-op missions append — stay reachable, and
    /// over-scrolling never blanks the list.
    #[test]
    fn campaign_list_scrolls_to_operations_below_the_fold() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let ops: Vec<crate::campaign::Operation> = (0..12)
            .map(|i| {
                crate::campaign::Operation::from_source(&format!(
                    "mission \"Op {i:02}\"\nmap OP_{i:02}\narmy 0 faction uef human\n\
                     army 1 faction aeon ai none\nobjective win primary \"Win\"\n\
                     briefing \"[HQ]: Go.\" voice X01_HQ\n"
                ))
                .unwrap()
            })
            .collect();
        st.campaign = crate::campaign::CampaignFlow::new(ops, None);
        st.screen = ScreenId::Campaign;
        let size = (1280.0, 720.0);
        let rows = |st: &MenuState| {
            st.widgets(size.0, size.1)
                .into_iter()
                .filter_map(|(_, a)| match a {
                    Action::CampaignSelect(i) => Some(i),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let click = |st: &mut MenuState, act: Action| {
            let (x, y) = st.widgets(size.0, size.1).into_iter().find(|(_, a)| *a == act).expect("widget").0.center();
            st.click(size.0, size.1, x, y)
        };
        let r0 = rows(&st);
        assert!(r0.len() < 12, "{r0:?}");
        assert_eq!(r0[0], 0);
        let ws = st.widgets(size.0, size.1);
        assert!(ws.iter().any(|(_, a)| *a == Action::CampaignScroll(-1)), "UP button");
        assert!(ws.iter().any(|(_, a)| *a == Action::CampaignScroll(1)), "DOWN button");
        click(&mut st, Action::CampaignScroll(1));
        assert_eq!(rows(&st)[0], 1);
        click(&mut st, Action::CampaignScroll(-1));
        click(&mut st, Action::CampaignScroll(-1));
        assert_eq!(rows(&st)[0], 0, "clamped at the top");
        for _ in 0..30 {
            st.campaign_scroll_by(1);
        }
        let r = rows(&st);
        assert!(!r.is_empty() && *r.last().unwrap() == 11, "clamped at the bottom: {r:?}");
    }

    /// Phase 67 exit flow through the real widgets: CAMPAIGN → select X1CA_001 → difficulty →
    /// BRIEFING → START OPERATION → (match result) → debrief → progress file → CONTINUE.
    #[test]
    fn campaign_select_briefing_start_debrief_saves_progress() {
        let size = (1280.0, 800.0);
        let dir = std::env::temp_dir().join(format!("farust-menu-campaign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let progress = dir.join("progress.ini");
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.campaign.set_path(Some(progress.clone()));
        st.nav.hub = Some(shell::Hub::Play);
        let click = |st: &mut MenuState, act: Action| {
            let (x, y) = st.widgets(size.0, size.1).into_iter().find(|(_, a)| *a == act).expect("widget").0.center();
            st.click(size.0, size.1, x, y)
        };
        click(&mut st, Action::Go(ScreenId::Campaign));
        assert_eq!(st.screen, ScreenId::Campaign);
        click(&mut st, Action::CampaignSelect(0));
        assert_eq!(st.campaign.op().unwrap().id, "X1CA_001");
        let before = st.campaign.difficulty();
        click(&mut st, Action::CampaignDifficulty);
        assert_eq!(st.campaign.difficulty(), before.next());
        let mut c = Canvas::new(size.0, size.1, &st.fonts, &st.images, None);
        st.draw(&mut c);
        click(&mut st, Action::CampaignBriefing);
        assert_eq!((st.screen, st.campaign.stage), (ScreenId::Briefing, crate::campaign::Stage::Briefing));
        let view = &st.campaign_view.as_ref().expect("briefing view").1;
        assert!(view.classified > 0 && !view.objectives.is_empty(), "later-phase objectives classified");
        let mut c = Canvas::new(size.0, size.1, &st.fonts, &st.images, None);
        st.draw(&mut c);
        assert!(c.batches.iter().map(|b| b.idx.len()).sum::<usize>() > 100);
        let MenuEvent::StartCampaign(launch) = click(&mut st, Action::CampaignStart) else {
            panic!("START OPERATION launches the operation: {}", st.status);
        };
        assert_eq!((launch.op_id.as_str(), launch.difficulty), ("X1CA_001", before.next()));
        let m = crate::mission::Mission::parse(&launch.source).unwrap();
        assert_eq!(m.difficulty, before.next());

        // The match ran (a stand-in scripted world on the test map, won on the launched difficulty).
        let src = format!(
            "map TESTMAP\narmy 0 faction red human\narmy 1 faction blue ai none\nobjective o primary \"Win\"\n\
             when at 0:01 do objective o complete; win 0\ndifficulty {}\n",
            launch.difficulty.key()
        );
        let mut w = crate::skirmish::tests::test_world(3);
        w.set_mission(crate::mission::Mission::parse(&src).unwrap());
        w.run(30);
        let report = crate::campaign::MatchReport::from_world(&w, 0, &[]);
        assert_eq!((report.outcome, report.difficulty), (crate::campaign::Outcome::Victory, launch.difficulty));
        st.finish_campaign(report);
        assert_eq!(st.screen, ScreenId::Debrief);
        let mut c = Canvas::new(size.0, size.1, &st.fonts, &st.images, None);
        st.draw(&mut c);
        let text = std::fs::read_to_string(&progress).expect("progress written");
        assert!(
            text.contains("[X1CA_001]") && text.contains(&format!("completed = {}", before.next().key())),
            "{text}"
        );
        click(&mut st, Action::CampaignBack);
        assert_eq!((st.screen, st.campaign.stage), (ScreenId::Campaign, crate::campaign::Stage::Select));
        assert_eq!(st.campaign.op_progress(0).victories, 1);
        // Phase 129: switching to the Convergence tab exposes FC_001 unlocked immediately.
        click(&mut st, Action::CampaignTrack(crate::campaign::CampaignTrack::Convergence));
        assert_eq!(st.campaign.op().unwrap().id, "FC_001");
        let mut c = Canvas::new(size.0, size.1, &st.fonts, &st.images, None);
        st.draw(&mut c);
        click(&mut st, Action::CampaignBriefing);
        let MenuEvent::StartCampaign(fc_launch) = click(&mut st, Action::CampaignStart) else {
            panic!("START OPERATION launches FC_001: {}", st.status);
        };
        assert_eq!(fc_launch.op_id, "FC_001");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 70: BRIEFING → HOST CO-OP opens a 2-seat co-op lobby for the briefed operation;
    /// a co-op win records progress like a solo one plus `coop_victories`.
    #[test]
    fn briefing_host_coop_opens_a_coop_lobby_and_records_coop_progress() {
        let size = (1280.0, 800.0);
        let dir = std::env::temp_dir().join(format!("farust-menu-coop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let progress = dir.join("progress.ini");
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.campaign.set_path(Some(progress.clone()));
        st.nav.hub = Some(shell::Hub::Play);
        st.mp_host_addr = "127.0.0.1:0".into();
        st.mp_use_code = false;
        let click = |st: &mut MenuState, act: Action| {
            let (x, y) = st.widgets(size.0, size.1).into_iter().find(|(_, a)| *a == act).expect("widget").0.center();
            st.click(size.0, size.1, x, y)
        };
        click(&mut st, Action::Go(ScreenId::Campaign));
        click(&mut st, Action::CampaignSelect(0));
        click(&mut st, Action::CampaignDifficulty);
        let difficulty = st.campaign.difficulty();
        click(&mut st, Action::CampaignBriefing);
        let mut c = Canvas::new(size.0, size.1, &st.fonts, &st.images, None);
        st.draw(&mut c);
        click(&mut st, Action::CampaignHostCoop);
        assert_eq!(st.screen, ScreenId::MpLobby, "{}", st.status);
        let MpSession::Host(ref host) = st.mp_session else { panic!("hosting") };
        let coop = host.state.coop.clone().expect("a co-op lobby");
        assert_eq!((coop.op_id.as_str(), coop.difficulty), ("X1CA_001", difficulty));
        assert_eq!((host.state.map_id.as_str(), host.state.max_players), ("X1CA_001", 2));
        assert!(!st.widgets(size.0, size.1).iter().any(|(_, a)| *a == Action::MpHostNextMap), "no map choice");
        assert_eq!(st.campaign.stage, crate::campaign::Stage::Briefing, "briefing kept while the lobby fills");
        let mut c = Canvas::new(size.0, size.1, &st.fonts, &st.images, None);
        st.draw(&mut c);
        // The match (lobby start) and its end, as the shell drives them.
        let launch = st.campaign.coop_launch(2, &["aeon"]).unwrap();
        let m = crate::mission::Mission::parse(&launch.source).unwrap();
        assert_eq!((m.players, m.difficulty, m.armies[1].faction.as_str()), (2, difficulty, "aeon"));
        st.close_mp_session();
        st.campaign.begin_coop(&launch.op_id).unwrap();
        let map = crate::mission::test_map_context("TEST_MAP");
        let src = crate::mission::source_with_coop(crate::mission::COOP_TEST_MISSION, 2, &[]);
        let mut w = crate::mission::build_world(
            &crate::mission::Mission::parse(&src).unwrap(),
            crate::skirmish::tests::test_catalog(),
            &map,
            1,
        )
        .unwrap();
        for a in [0, 1] {
            let acu = w.commander_of(a).unwrap().id;
            w.issue(a, crate::skirmish::Command::Move { units: vec![acu], x: 120_000, y: 120_000, queue: false });
        }
        w.run(2400);
        let report = crate::campaign::MatchReport::from_world(&w, 1, &[]);
        assert_eq!((report.outcome, report.players), (crate::campaign::Outcome::Victory, 2));
        st.finish_campaign(report);
        assert_eq!(st.screen, ScreenId::Debrief);
        let text = std::fs::read_to_string(&progress).expect("progress written");
        assert!(text.contains("[X1CA_001]") && text.contains("coop_victories = 1"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replays_screen_filters_and_exposes_bookmarks_and_share_controls() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.vault_index.entries =
            vec![sample_vault_entry("a.farust-replay", "SCMP_001"), sample_vault_entry("b.farust-replay", "SCMP_009")];
        st.navigate(ScreenId::Replays);
        assert_eq!(st.replays.len(), 2);

        // Search filter narrows list live.
        st.replay_search = "map:scmp_009".into();
        st.apply_replay_filter();
        assert_eq!(st.replays.len(), 1);
        assert_eq!(st.replays[0].entry.map_id, "SCMP_009");

        let ws = st.replay_widgets(1280.0, 800.0);
        assert!(ws.iter().any(|(_, a)| matches!(a, Action::ClearReplaySearch)));
        assert!(ws.iter().any(|(_, a)| matches!(a, Action::ShareReplay)));
        assert!(ws.iter().any(|(_, a)| matches!(a, Action::DownloadReplay)));
        assert!(ws.iter().any(|(_, a)| matches!(a, Action::WatchReplayBookmark(0))));

        // Clicking Clear restores both replays.
        let clr = ws.iter().find(|(_, a)| matches!(a, Action::ClearReplaySearch)).unwrap().0.center();
        st.click(1280.0, 800.0, clr.0, clr.1);
        assert!(st.replay_search.is_empty());
        assert_eq!(st.replays.len(), 2);
    }

    /// Phase 96: a replay of older sim rules is never re-simulated in this build: VERIFY /
    /// WATCH become legacy-build actions (dispatched to the archived build's worker).
    #[test]
    fn older_rules_replay_routes_to_the_legacy_build() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let mut old = sample_vault_entry("old.farust-replay", "SCMP_001");
        old.rules = 14;
        st.vault_index.entries = vec![old];
        st.navigate(ScreenId::Replays);
        st.replay_selected = 0;
        let ws = st.replay_widgets(1280.0, 800.0);
        let (vx, vy) = ws.iter().find(|(_, a)| matches!(a, Action::VerifyReplay)).unwrap().0.center();
        let ev = st.click(1280.0, 800.0, vx, vy);
        assert!(matches!(ev, MenuEvent::None));
        assert!(st.status.contains("archived rules v14 build"), "{}", st.status);
        assert!(st.update.busy());
        // A second request while one runs is refused.
        let (wx, wy) = ws.iter().find(|(_, a)| matches!(a, Action::WatchReplay)).unwrap().0.center();
        assert!(matches!(st.click(1280.0, 800.0, wx, wy), MenuEvent::None));
        assert!(st.status_err && st.status.contains("already"), "{}", st.status);
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, Some((200.0, 200.0)));
        st.draw(&mut c);
    }

    /// Phase 96: PATCH NOTES screen (bundled changelog + fetched notes) and the main-menu notice.
    #[test]
    fn patch_notes_screen_and_update_notice() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        assert_eq!(ScreenId::from_str("patch-notes").unwrap(), ScreenId::PatchNotes);
        assert!(st.update_notice_rect(1280.0).is_none(), "no check, no notice");
        let main = st.main_widgets(1280.0, 720.0);
        assert!(main.iter().any(|(r, a)| *a == Action::Go(ScreenId::PatchNotes) && r.bottom() <= 720.0));
        st.update.outcome = Some(crate::update_check::Outcome {
            latest: crate::update_check::ReleaseInfo {
                tag: "v9.0.0".into(),
                url: "https://github.com/pittigs/farust/releases/tag/v9.0.0".into(),
                body: "## Highlights\n- legacy replays".into(),
                ..Default::default()
            },
            newer: true,
            cached: false,
        });
        let r = st.update_notice_rect(1280.0).unwrap();
        st.screen = ScreenId::Main;
        st.click(1280.0, 800.0, r.center().0, r.center().1);
        assert_eq!(st.screen, ScreenId::PatchNotes);
        let ws = st.widgets(1280.0, 800.0);
        assert!(ws.iter().any(|(_, a)| *a == Action::OpenReleasePage));
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, Some((200.0, 200.0)));
        st.draw(&mut c);
        let lines = st.patch_note_lines(&c, 1000.0);
        assert!(lines[0].text.contains("NEW RELEASE") && lines.iter().any(|l| l.text.contains("legacy replays")));
        assert!(lines.iter().any(|l| l.text.contains("rules v14")), "bundled changelog follows");
        let down = ws.iter().find(|(_, a)| matches!(a, Action::PatchNotesScroll(d) if *d > 0)).unwrap().0.center();
        st.click(1280.0, 800.0, down.0, down.1);
        assert!(st.update.scroll > 0);
    }

    /// The update notice offers UPDATE / LATER; nothing is downloaded before UPDATE is clicked.
    #[test]
    fn update_notice_offers_confirm_and_dismiss() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        assert!(st.update_notice_buttons(1280.0).is_empty());
        let release = crate::update_check::ReleaseInfo {
            tag: "v9.0.1".into(),
            assets: vec![(
                "SHA256SUMS.txt".into(),
                "https://github.com/pittigs/farust/releases/download/v9.0.1/SHA256SUMS.txt".into(),
            )],
            ..Default::default()
        };
        st.update.outcome = Some(crate::update_check::Outcome { latest: release, newer: true, cached: false });
        assert!(st.update.offering() && !st.update.installing());
        let ws = st.main_widgets(1280.0, 720.0);
        let btn = |a: Action| ws.iter().find(|(_, x)| *x == a).map(|(r, _)| *r);
        let (inst, later) = (btn(Action::UpdateInstall).unwrap(), btn(Action::UpdateDismiss).unwrap());
        let notice = st.update_notice_rect(1280.0).unwrap();
        assert!(inst.x >= notice.right() && later.x >= inst.right() && later.right() <= 1280.0);
        let mut c = Canvas::new(1280.0, 720.0, &st.fonts, &st.images, None);
        c.log = Some(Box::default());
        st.draw(&mut c);
        let texts: Vec<String> = c.log.unwrap().texts.iter().map(|t| t.text.clone()).collect();
        assert!(texts.iter().any(|t| t == "Update 9.0.1 available"), "{texts:?}");
        // No asset for this platform: the click reports it and starts nothing.
        st.click(1280.0, 720.0, inst.center().0, inst.center().1);
        assert!(st.status_err && st.status.contains("Update not installed"), "{}", st.status);
        assert!(!st.update.installing());
        // LATER hides the buttons and the click on the line still opens the notes.
        st.click(1280.0, 720.0, later.center().0, later.center().1);
        assert!(st.update.dismissed && st.update_notice_buttons(1280.0).is_empty());
    }

    #[test]
    fn mods_screen_toggles_and_detects_conflicts() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let mod_a = crate::mods::Mod::from_memory(
            "name = 'Mod Alpha'\nuid = 'mod-alpha'\nversion = 1\nauthor = 'Alice'\ndescription = 'Overrides Striker'\n",
            vec![(
                "units/UEL0201/UEL0201_unit.bp".into(),
                "UnitBlueprint { Merge = true, Defense = { MaxHealth = 500 } }".into(),
            )],
            "alpha",
        );
        let mod_b = crate::mods::Mod::from_memory(
            "name = 'Mod Beta'\nuid = 'mod-beta'\nversion = 2\nauthor = 'Bob'\ndescription = 'Also overrides Striker'\n",
            vec![(
                "units/UEL0201/UEL0201_unit.bp".into(),
                "UnitBlueprint { Merge = true, Defense = { MaxHealth = 700 } }".into(),
            )],
            "beta",
        );
        st.mods_items = vec![
            ModListItem {
                spec: "mod-alpha".into(),
                loaded: Some(mod_a),
                error: None,
                dir: None,
                blueprint_ids: vec!["UEL0201".into()],
                enabled: false,
            },
            ModListItem {
                spec: "mod-beta".into(),
                loaded: Some(mod_b),
                error: None,
                dir: None,
                blueprint_ids: vec!["UEL0201".into()],
                enabled: false,
            },
        ];
        st.navigate(ScreenId::Mods);
        assert!(st.mods_conflicts.is_empty());

        // Enable both mods via clicking their toggle buttons -> conflict detected!
        let ws = st.mods_widgets(1280.0, 800.0);
        let (ax, ay) = ws.iter().find(|(_, a)| *a == Action::ToggleMod(0)).unwrap().0.center();
        let (bx, by) = ws.iter().find(|(_, a)| *a == Action::ToggleMod(1)).unwrap().0.center();
        st.click(1280.0, 800.0, ax, ay);
        assert_eq!(st.settings.mods, vec!["mod-alpha"]);
        assert!(st.mods_conflicts.is_empty());
        st.click(1280.0, 800.0, bx, by);
        assert_eq!(st.settings.mods, vec!["mod-alpha", "mod-beta"]);
        assert_eq!(st.mods_conflicts.len(), 1);
        assert!(st.status_err);

        // Draw with conflict highlighted.
        let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
        st.draw(&mut c);
        assert!(c.batches.iter().map(|b| b.idx.len()).sum::<usize>() > 100);

        // Disable all clears enabled set and conflicts.
        let ws2 = st.mods_widgets(1280.0, 800.0);
        let (dx, dy) = ws2.iter().find(|(_, a)| *a == Action::DisableAllMods).unwrap().0.center();
        st.click(1280.0, 800.0, dx, dy);
        assert!(st.settings.mods.is_empty());
        assert!(st.mods_conflicts.is_empty());
    }

    /// Phase 90 exit: every menu screen (main, skirmish lobby, multiplayer, MP lobby, replays,
    /// mods, options, keys, campaign, briefing, debrief, profile, lobby browser, mod browser)
    /// lays out at 1280×720 … 4K under every UI scale: all widgets on the logical canvas, no
    /// overlapping widgets, every target at least `MIN_HIT_PX` physical pixels, and drawing
    /// never puts geometry outside the window.
    #[test]
    fn menu_layout_fits_every_resolution_and_ui_scale() {
        use crate::settings::effective_ui_scale;
        use crate::ui_kit::layout_check::{RESOLUTIONS, SCALES, problems};
        let screens = [
            ScreenId::Main,
            ScreenId::Skirmish,
            ScreenId::Multiplayer,
            ScreenId::MpLobby,
            ScreenId::Replays,
            ScreenId::Mods,
            ScreenId::Options,
            ScreenId::Keys,
            ScreenId::Campaign,
            ScreenId::Briefing,
            ScreenId::Debrief,
            ScreenId::Profile,
            ScreenId::LobbyBrowser,
            ScreenId::ModBrowser,
            ScreenId::PatchNotes,
            ScreenId::Challenges,
            ScreenId::ChallengeResult,
            ScreenId::Achievements,
            ScreenId::Analysis,
            ScreenId::Factions,
            ScreenId::Friends,
            ScreenId::WatchLive,
            ScreenId::CommunityServers,
            ScreenId::FirstRun(FirstRunStep::Install),
            ScreenId::FirstRun(FirstRunStep::Browse),
            ScreenId::FirstRun(FirstRunStep::Hardware),
            ScreenId::FirstRun(FirstRunStep::Language),
            ScreenId::FirstRun(FirstRunStep::Start),
        ];
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        // Phase 92 wizard with a suggestion, detected installs, a browser and probed hardware.
        st.start_first_run(true);
        st.first_run.diagnosis.suggestion = Some(PathBuf::from("/games/Supreme Commander Forged Alliance"));
        st.first_run.found = (0..6)
            .map(|i| crate::install_check::Found {
                source: "Steam",
                diagnosis: crate::install_check::diagnose(Path::new(&format!("/nonexistent/fa{i}"))),
            })
            .collect();
        st.first_run_go(FirstRunStep::Browse);
        if let Some(b) = st.first_run.browser.as_mut() {
            b.entries = (0..60).map(|i| format!("Folder {i:02}")).collect();
            b.scroll = 3;
        }
        st.first_run_go(FirstRunStep::Hardware);
        // Dense states: an 8-player skirmish lobby and a replay list with entries.
        let maps = (0..12)
            .map(|i| crate::lobby::LobbyMap {
                id: format!("M{i}"),
                name: format!("Map {i}"),
                size: (512, 512),
                armies: 8,
                meta: Default::default(),
            })
            .collect();
        let mut lob = LobbyState::with_maps(Path::new("/nonexistent"), maps, "M0", 7, "Tester", 0);
        lob.select_map(0);
        st.lobby = Some(lob);
        st.vault_index.entries =
            (0..20).map(|i| sample_vault_entry(&format!("r{i}.farust-replay"), "SCMP_001")).collect();
        st.navigate(ScreenId::Replays);
        assert_eq!(st.replays.len(), 20);
        challenge_screen_fixture(&mut st);
        let (af_rep, af_report) = analysis_screen::analysis_screen_fixture();
        st.analysis.set_ready(Some(af_rep), Vec::new(), af_report, Some(0));
        let mut errors = Vec::new();
        for screen in screens {
            st.screen = screen;
            for (w, h) in RESOLUTIONS {
                for setting in SCALES {
                    let s = effective_ui_scale(setting, w, h, 1.0);
                    let (lw, lh) = (w as f32 / s, h as f32 / s);
                    let ctx = format!("{screen:?} {w}x{h} {} (scale {s})", setting.key());
                    let rects: Vec<(String, [f32; 4])> =
                        st.widgets(lw, lh).into_iter().map(|(r, a)| (format!("{a:?}"), [r.x, r.y, r.w, r.h])).collect();
                    if rects.is_empty() {
                        errors.push(format!("{ctx}: no widgets"));
                    }
                    // The lobby's option cyclers always fit (they used to overlap the map info).
                    if screen == ScreenId::Skirmish && !rects.iter().any(|(n, _)| n == "CycleUnitCap") {
                        errors.push(format!("{ctx}: lobby option cyclers dropped"));
                    }
                    for p in problems(&rects, lw, lh, s, true) {
                        errors.push(format!("{ctx}: {p}"));
                    }
                    let mut c = Canvas::new_scaled(w as f32, h as f32, s, &st.fonts, &st.images, None);
                    assert!((c.w - lw).abs() < 0.01 && (c.h - lh).abs() < 0.01);
                    st.draw(&mut c);
                    let outside = c
                        .batches
                        .iter()
                        .flat_map(|b| b.verts.iter())
                        .filter(|v| v.pos.iter().any(|p| !p.is_finite() || p.abs() > 1.001))
                        .count();
                    if outside > 0 {
                        errors.push(format!("{ctx}: {outside} vertices drawn outside the window"));
                    }
                }
            }
        }
        errors.dedup();
        assert!(errors.is_empty(), "{} layout problems:\n{}", errors.len(), errors[..errors.len().min(60)].join("\n"));
    }

    /// Phase 93: every Options tab lays out at 1280×720 … 4K under every UI scale (no overlaps,
    /// big enough targets, nothing drawn off-window, each row's label inside the panel), in
    /// both themes, with an env override marker and a running benchmark shown.
    #[test]
    fn options_tabs_fit_every_resolution_and_ui_scale() {
        use crate::settings::effective_ui_scale;
        use crate::ui_kit::layout_check::{RESOLUTIONS, SCALES, problems};
        use options_screen::OptTab;
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Options);
        let mut errors = Vec::new();
        for classic in [false, true] {
            st.draft.ui_theme = if classic { UiTheme::Classic } else { UiTheme::Modern };
            for tab in OptTab::ALL {
                st.options.tab = tab;
                for (w, h) in RESOLUTIONS {
                    for setting in SCALES {
                        let sc = effective_ui_scale(setting, w, h, 1.0);
                        let (lw, lh) = (w as f32 / sc, h as f32 / sc);
                        let ctx = format!("{tab:?} classic={classic} {w}x{h} {} (scale {sc})", setting.key());
                        let ws = st.widgets(lw, lh);
                        let rows = ws.iter().filter(|(_, a)| MenuState::row_of(*a).is_some()).count();
                        if rows != tab.rows().len() {
                            errors.push(format!("{ctx}: {rows} of {} rows laid out", tab.rows().len()));
                        }
                        let rects: Vec<(String, [f32; 4])> =
                            ws.iter().map(|(r, a)| (format!("{a:?}"), [r.x, r.y, r.w, r.h])).collect();
                        for p in problems(&rects, lw, lh, sc, true) {
                            errors.push(format!("{ctx}: {p}"));
                        }
                        let f = Frame::new(lw, lh);
                        for (r, a) in &ws {
                            if MenuState::row_of(*a).is_some()
                                && (r.x - 200.0 < f.content.x || r.bottom() > f.content.bottom())
                            {
                                errors.push(format!("{ctx}: row {a:?} at {r:?} leaves the panel"));
                            }
                        }
                        let mut c = Canvas::new_scaled(w as f32, h as f32, sc, &st.fonts, &st.images, None);
                        st.draw(&mut c);
                        let outside = c
                            .batches
                            .iter()
                            .flat_map(|b| b.verts.iter())
                            .filter(|v| v.pos.iter().any(|p| !p.is_finite() || p.abs() > 1.001))
                            .count();
                        if outside > 0 {
                            errors.push(format!("{ctx}: {outside} vertices drawn outside the window"));
                        }
                    }
                }
            }
        }
        errors.dedup();
        assert!(errors.is_empty(), "{} layout problems:\n{}", errors.len(), errors[..errors.len().min(60)].join("\n"));
    }

    /// Phase 93: rows edit the draft, tabs switch, sliders drag, DEFAULTS keeps the game folder,
    /// leaving without saving drops the preview, the preset cycler applies whole presets.
    #[test]
    fn options_rows_tabs_and_preview() {
        use crate::first_run::GraphicsPreset;
        use options_screen::{OptRow, OptTab};
        let size = (1280.0, 800.0);
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.navigate(ScreenId::Options);
        let at = |st: &MenuState, pred: &dyn Fn(&Action) -> bool| {
            st.options_widgets(size.0, size.1).into_iter().find(|(_, a)| pred(a)).map(|(r, _)| r).unwrap()
        };
        // Tabs.
        let r = at(&st, &|a| *a == Action::OptTab(OptTab::Audio));
        st.click(size.0, size.1, r.center().0, r.center().1);
        assert_eq!(st.options.tab, OptTab::Audio);
        // A volume slider: click at the left end = 0 %, drag to the right end = 100 %.
        let r = at(&st, &|a| *a == Action::Opt(OptRow::Voice));
        st.click(size.0, size.1, r.x + 1.0, r.center().1);
        assert_eq!(st.draft.voice_volume, 0);
        assert!(st.options.previewing, "a change is previewed live");
        assert!(st.drag_slider(size.0, size.1, r.right() - 1.0, r.center().1));
        assert_eq!(st.draft.voice_volume, 100);
        // Camera speed slider snaps to 5 %.
        st.options.tab = OptTab::Camera;
        let r = at(&st, &|a| *a == Action::Opt(OptRow::ScrollSpeed));
        st.click(size.0, size.1, r.x + (r.w - 56.0) * 0.37, r.center().1);
        assert_eq!(st.draft.scroll_speed % 5, 0);
        assert_ne!(st.draft.scroll_speed, 100);
        // Graphics preset cycler: whole presets; a single knob makes it CUSTOM.
        st.options.tab = OptTab::Graphics;
        assert_eq!(GraphicsPreset::matching(&st.draft), Some(GraphicsPreset::High));
        let r = at(&st, &|a| *a == Action::Opt(OptRow::Preset));
        st.click(size.0, size.1, r.center().0, r.center().1);
        st.pick_next(size.1);
        assert_eq!(GraphicsPreset::matching(&st.draft), Some(GraphicsPreset::Ultra));
        st.click(size.0, size.1, r.center().0, r.center().1);
        st.pick_next(size.1);
        assert_eq!(GraphicsPreset::matching(&st.draft), Some(GraphicsPreset::Min));
        st.click(size.0, size.1, r.center().0, r.center().1);
        st.pick_next(size.1);
        assert_eq!(GraphicsPreset::matching(&st.draft), Some(GraphicsPreset::Low));
        let r = at(&st, &|a| *a == Action::Opt(OptRow::Bloom));
        st.click(size.0, size.1, r.center().0, r.center().1);
        assert_eq!(GraphicsPreset::matching(&st.draft), None);
        // The status says when a change applies.
        assert!(st.status.contains("next match"), "{}", st.status);
        // Network text rows edit their settings.
        st.options.tab = OptTab::Network;
        let r = at(&st, &|a| *a == Action::Focus(FocusField::OptRendezvous));
        st.click(size.0, size.1, r.center().0, r.center().1);
        assert_eq!(st.focus, FocusField::OptRendezvous);
        *st.active_field_mut().unwrap() = "relay.example.org:15050".into();
        // DEFAULTS keeps the game folder and the wizard state.
        st.draft.game_dir = "/games/fa".into();
        st.draft.first_run_done = true;
        st.click(size.0, size.1, Frame::new(size.0, size.1).footer_button(1, false, 160.0).center().0, size.1 - 32.0);
        // Phase 170: DEFAULTS asks first.
        assert!(st.kit.dialog.is_some(), "DEFAULTS opens a confirmation");
        st.dialog_choose(size.1, 0);
        assert_eq!(st.draft.game_dir, "/games/fa");
        assert!(st.draft.first_run_done);
        assert_eq!(st.draft.voice_volume, 100);
        // SAVE validates and keeps; leaving without saving drops the preview.
        st.draft.rendezvous_server = "bad address".into();
        assert!(st.save_options().is_err());
        st.draft.rendezvous_server = "relay.example.org:15050".into();
        st.draft.music_volume = 33;
        st.save_options().unwrap();
        assert_eq!(st.settings.music_volume, 33);
        assert!(!st.options.previewing);
        st.draft.music_volume = 5;
        st.publish_preview();
        st.navigate(ScreenId::Main);
        assert!(!st.options.previewing);
        st.navigate(ScreenId::Options);
        assert_eq!(st.draft.music_volume, 33, "the unsaved change is gone");
        // Key bindings and the mod manager open their screens.
        st.options.tab = OptTab::Controls;
        let r = at(&st, &|a| *a == Action::Opt(OptRow::KeyBindings));
        st.click(size.0, size.1, r.center().0, r.center().1);
        assert_eq!(st.screen, ScreenId::Keys);
    }

    /// #102: Options and Keys save from untouched defaults, where the rendezvous server is empty
    /// (= the built-in list), and again after DEFAULTS.
    #[test]
    fn options_and_keys_save_on_a_fresh_install() {
        let (h, z) = (800.0, Rect::new(0.0, 0.0, 0.0, 0.0));
        let dir = temp_root("fresh-save");
        let ini = dir.0.join("settings.ini");
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings = Settings::default();
        st.settings_file = Some(ini.clone());
        assert!(st.settings.rendezvous_server.is_empty());
        for (screen, volume) in [(ScreenId::Options, 31), (ScreenId::Keys, 32)] {
            st.navigate(screen);
            st.draft.music_volume = volume;
            assert!(matches!(st.activate(h, z, Action::SaveOptions, 0.0), MenuEvent::SettingsChanged), "{}", st.status);
            assert_eq!(Settings::load_from(&ini).0.music_volume, volume);
        }
        st.navigate(ScreenId::Options);
        st.activate(h, z, Action::ResetOptions, 0.0);
        if st.kit.dialog.is_some() {
            st.dialog_choose(h, 0);
        }
        assert!(matches!(st.activate(h, z, Action::SaveOptions, 0.0), MenuEvent::SettingsChanged), "{}", st.status);
        assert_eq!(Settings::load_from(&ini).0.rendezvous_server, "");
    }

    fn temp_root(tag: &str) -> crate::map_pack::TempDir {
        let p = std::env::temp_dir().join(format!("farust-menu-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        crate::map_pack::TempDir(p)
    }

    /// #111: the map list has an entry for the editor; after it was closed the list is read again
    /// and the setup stays.
    #[test]
    fn the_map_list_opens_the_editor_and_shows_the_saved_map() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        let maps = vec![
            crate::lobby::LobbyMap::stub("M0", "Zero", (256, 256), 2),
            crate::lobby::LobbyMap::stub("M1", "One", (256, 256), 4),
        ];
        st.lobby = Some(LobbyState::with_maps(Path::new("/nonexistent"), maps, "M1", 7, "Tester", 0));
        st.navigate(ScreenId::Skirmish);
        let id = st.lobby.as_ref().unwrap().map().id.clone();
        for (w, h) in [(800.0, 600.0), (1280.0, 800.0)] {
            let ws = st.widgets(w, h);
            let r = ws.iter().find(|(_, a)| *a == Action::EditMap).unwrap().0;
            assert!(
                ws.iter().all(|(o, a)| *a == Action::EditMap || o.y != r.y || o.right() <= r.x || o.x >= r.right())
            );
            assert!(matches!(st.click(w, h, r.center().0, r.center().1), MenuEvent::EditMap(m) if m == id));
        }
        // Its messages are on the line this screen shows, right of the button.
        st.editor_failed("boom");
        assert!(st.lobby.as_ref().unwrap().status.contains("boom"));
        let lob = st.lobby.as_mut().unwrap();
        lob.slots[1].team = 5;
        let mut maps = lob.maps.clone();
        maps.insert(0, crate::lobby::LobbyMap::stub("AAA_EDIT", "Edited", (256, 256), 2));
        lob.replace_maps(maps);
        assert_eq!((lob.map().id.as_str(), lob.slots[1].team), (id.as_str(), 5));
        assert!(lob.maps.iter().any(|m| m.id == "AAA_EDIT"));
    }

    /// #105: what a match stored survives the next save of the menu, and an unreadable or
    /// missing file does not reset the menu's settings.
    #[test]
    fn settings_stored_by_a_match_survive_the_next_menu_save() {
        let (h, z) = (800.0, Rect::new(0.0, 0.0, 0.0, 0.0));
        let dir = temp_root("match-settings");
        let ini = dir.0.join("settings.ini");
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings = Settings { player_name: "Before".into(), ..Settings::default() };
        st.settings_file = Some(ini.clone());
        st.reload_settings();
        assert_eq!(st.settings.player_name, "Before", "no file yet");
        st.settings.save_to(&ini).unwrap();
        // The match: one option and a hint.
        let after = Settings { master_volume: 33, hints_seen: "stall".into(), ..st.settings.clone() };
        after.save_changes_to(&st.settings, &ini).unwrap();
        st.reload_settings();
        st.navigate(ScreenId::Options);
        st.draft.music_volume = 31;
        assert!(matches!(st.activate(h, z, Action::SaveOptions, 0.0), MenuEvent::SettingsChanged), "{}", st.status);
        let s = Settings::load_from(&ini).0;
        assert_eq!((s.master_volume, s.music_volume, s.player_name.as_str()), (33, 31, "Before"));
        assert_eq!(s.hints_seen, after.hints_seen);
    }

    /// Phase 92 exit: a clean profile reaches a started skirmish in <= 5 clicks with the
    /// preselected defaults; the wizard's choices are saved and it does not come back.
    #[test]
    fn first_run_reaches_first_skirmish_in_five_clicks() {
        let t = temp_root("first-run");
        let fa = crate::install_check::fixtures::fa_install(&t.0);
        for size in [(1280.0, 720.0), (1280.0, 800.0), (1920.0, 1080.0)] {
            let profile = t.0.join("profile").join("settings.ini");
            let _ = std::fs::remove_file(&profile);
            let mut st = MenuState::new(&fa, &MenuOptions::default()).unwrap();
            st.settings_file = Some(profile.clone());
            assert!(!st.settings.first_run_done, "clean profile");
            let mut screens = Vec::new();
            let (clicks, launch) = first_run_to_skirmish(&mut st, size, |st, _| {
                screens.push(st.screen);
                Ok(())
            })
            .unwrap();
            assert!(clicks <= 5, "{clicks} clicks");
            assert_eq!(
                screens,
                vec![
                    ScreenId::FirstRun(FirstRunStep::Install),
                    ScreenId::FirstRun(FirstRunStep::Hardware),
                    ScreenId::FirstRun(FirstRunStep::Language),
                    ScreenId::FirstRun(FirstRunStep::Start),
                    ScreenId::Skirmish,
                ]
            );
            assert_eq!(launch.map_id, "SCMP_001");
            assert!(launch.armies.len() >= 2);
            assert_eq!(st.ai_difficulty, Difficulty::Easy, "first skirmish vs an easy AI");
            // Saved: done flag, the recommended preset (test probe: integrated GPU -> MEDIUM).
            let saved = Settings::load_from(&profile).0;
            assert!(saved.first_run_done);
            assert_eq!(
                crate::first_run::GraphicsPreset::matching(&saved),
                Some(crate::first_run::GraphicsPreset::Medium)
            );
            // The next start goes straight to the main menu.
            let mut again = MenuState::new(&fa, &MenuOptions::default()).unwrap();
            again.settings = saved;
            assert!(!again.maybe_start_first_run());
            assert_eq!(again.screen, ScreenId::Main);
        }
    }

    /// Phase 92 exit: each of the six broken-install fixtures goes through the real startup
    /// path (menu state, maps, art, fonts, wizard) and shows its own message, never a panic;
    /// starting a match from it fails with an error instead of a crash.
    #[test]
    fn broken_install_fixtures_show_their_message_at_startup() {
        let t = temp_root("broken");
        let fixtures = crate::install_check::fixtures::broken_fixtures(&t.0);
        assert_eq!(fixtures.len(), 6);
        for (dir, code, headline) in &fixtures {
            let mut st = MenuState::new(dir, &MenuOptions::default()).unwrap();
            st.settings.first_run_done = true; // an existing profile: only the folder check
            assert!(st.maybe_start_first_run(), "{code}: no folder check");
            assert_eq!(st.screen, ScreenId::FirstRun(FirstRunStep::Install));
            assert!(!st.first_run.full);
            assert_eq!(st.first_run.diagnosis.code(), *code);
            let lines = st.first_run_install_lines("us");
            assert_eq!(lines[0], *headline, "{code}");
            assert!(lines.len() >= 2 && !lines[1].is_empty());
            // German players read it in German.
            assert_ne!(st.first_run_install_lines("de")[0], *headline);
            for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0)] {
                let mut c = Canvas::new(w, h, &st.fonts, &st.images, Some((w * 0.5, h * 0.5)));
                st.draw(&mut c);
                assert!(c.batches.iter().map(|b| b.idx.len()).sum::<usize>() > 100, "{code}");
            }
            // CONTINUE ANYWAY -> main menu; every screen still draws without game data.
            click_where(&mut st, (1280.0, 800.0), "NEXT", |a| *a == Action::FrNext).unwrap();
            assert_eq!(st.screen, ScreenId::Main);
            for screen in [ScreenId::Main, ScreenId::Skirmish, ScreenId::Campaign, ScreenId::Options] {
                st.navigate(screen);
                let mut c = Canvas::new(1280.0, 800.0, &st.fonts, &st.images, None);
                st.draw(&mut c);
            }
            // The match builders report errors for broken data.
            let launch = crate::lobby::LobbyLaunch {
                map_id: "SCMP_001".into(),
                seed: 1,
                armies: vec![(0, "uef".into(), 1), (1, "cybran".into(), 2)],
                ai_levels: vec![],
                human: Some(0),
            };
            let mode = crate::game_mode::builtin_modes().remove(0);
            let _ = build_skirmish_from_menu(dir, &launch, Difficulty::Easy, GameOptions::default(), &mode).err();
            assert!(build_tutorial_from_menu(dir).is_err(), "{code}: tutorial built from broken data");
        }
    }

    /// Phase 92: the folder page offers the suggested folder, the browser picks a folder by
    /// clicks, a working pick switches the menu to it, and the wizard re-runs from Options.
    #[test]
    fn first_run_folder_picking_and_rerun_from_options() {
        let t = temp_root("pick");
        let lib = t.0.join("SteamLibrary");
        let fa = crate::install_check::fixtures::fa_install(&lib.join("steamapps").join("common"));
        let mut st = MenuState::new(&lib, &MenuOptions::default()).unwrap();
        st.settings.first_run_done = true;
        assert!(st.maybe_start_first_run());
        assert_eq!(st.first_run.diagnosis.code(), "steam_library_root");
        assert_eq!(st.map_count, 0);
        let size = (1280.0, 800.0);
        let ev = click_where(&mut st, size, "USE SUGGESTED", |a| *a == Action::FrUseSuggested).unwrap();
        assert!(matches!(ev, MenuEvent::GameDirChanged));
        assert_eq!(st.game_dir, fa);
        assert!(st.first_run.diagnosis.ok());
        assert_eq!(st.map_count, 1, "maps of the new folder");

        // Browse from the library root: steamapps -> common -> the install, USE THIS FOLDER.
        st.first_run.selected = lib.clone();
        click_where(&mut st, size, "BROWSE", |a| *a == Action::FrBrowse).unwrap();
        assert_eq!(st.screen, ScreenId::FirstRun(FirstRunStep::Browse));
        for name in ["steamapps", "common", "Supreme Commander Forged Alliance"] {
            let i = st.first_run.browser.as_ref().unwrap().entries.iter().position(|e| e == name).unwrap();
            click_where(&mut st, size, name, |a| *a == Action::FrBrowser(crate::ui_kit::DirBrowserAction::Open(i)))
                .unwrap();
        }
        assert!(st.first_run.browse_diag.as_ref().unwrap().ok());
        // Into gamedata/ (one level too deep): USE THIS FOLDER still takes the install.
        let i = st.first_run.browser.as_ref().unwrap().entries.iter().position(|e| e == "gamedata").unwrap();
        click_where(&mut st, size, "gamedata", |a| *a == Action::FrBrowser(crate::ui_kit::DirBrowserAction::Open(i)))
            .unwrap();
        assert_eq!(st.first_run.browse_diag.as_ref().unwrap().code(), "inside_install");
        click_where(&mut st, size, "USE", |a| *a == Action::FrBrowserUse).unwrap();
        assert_eq!(st.screen, ScreenId::FirstRun(FirstRunStep::Install));
        assert_eq!(st.first_run.selected, fa);
        assert!(st.first_run.picked && st.first_run.diagnosis.ok());
        click_where(&mut st, size, "DONE", |a| *a == Action::FrNext).unwrap();
        assert_eq!(st.screen, ScreenId::Main);
        assert_eq!(st.settings.game_dir, fa.display().to_string(), "picked folder remembered");

        // Options -> Setup wizard runs the full wizard again; the language page switches it.
        st.navigate(ScreenId::Options);
        st.options.tab = options_screen::OptTab::Interface;
        click_where(&mut st, size, "RUN SETUP", |a| *a == Action::RunFirstRun).unwrap();
        assert_eq!(st.screen, ScreenId::FirstRun(FirstRunStep::Install));
        assert!(st.first_run.full);
        click_where(&mut st, size, "NEXT", |a| *a == Action::FrNext).unwrap();
        click_where(&mut st, size, "LOW", |a| *a == Action::FrPreset(1)).unwrap();
        click_where(&mut st, size, "NEXT", |a| *a == Action::FrNext).unwrap();
        let de = st.first_run.languages.iter().position(|(c, _)| c == "de").unwrap();
        click_where(&mut st, size, "Deutsch", |a| *a == Action::FrLanguage(de)).unwrap();
        click_where(&mut st, size, "NEXT", |a| *a == Action::FrNext).unwrap();
        assert_eq!(st.status, "Einrichtung abgeschlossen - wie möchtest du beginnen?");
        click_where(&mut st, size, "CAMPAIGN", |a| *a == Action::FrCampaign).unwrap();
        assert_eq!(st.screen, ScreenId::Campaign);
        assert_eq!(st.settings.language, "de");
        assert_eq!(
            crate::first_run::GraphicsPreset::matching(&st.settings),
            Some(crate::first_run::GraphicsPreset::Low)
        );
    }

    /// SEB-49: every wizard page (folder check, browser, graphics, language, start) draws in
    /// every language at three window sizes without clipped text: no label, headline, detail or
    /// card text is cut with "..." (only a file path may be), and every page keeps its widgets.
    #[test]
    fn first_run_pages_draw_untruncated_in_every_language() {
        let t = temp_root("dialogs");
        let fa = crate::install_check::fixtures::fa_install(&t.0);
        let mut st = MenuState::new(&fa, &MenuOptions::default()).unwrap();
        assert!(st.maybe_start_first_run());
        let langs: Vec<String> = st.first_run.languages.iter().map(|(c, _)| c.clone()).collect();
        assert_eq!(langs.len(), 11);
        let mut bad: Vec<String> = Vec::new();
        for (li, code) in langs.iter().enumerate() {
            st.first_run_go(FirstRunStep::Language);
            click_where(&mut st, (1280.0, 800.0), code, |a| *a == Action::FrLanguage(li)).unwrap();
            for step in [
                FirstRunStep::Install,
                FirstRunStep::Browse,
                FirstRunStep::Hardware,
                FirstRunStep::Language,
                FirstRunStep::Start,
            ] {
                st.first_run_go(step);
                for (w, h) in [(1280.0, 720.0), (1280.0, 800.0), (1920.0, 1080.0)] {
                    assert!(!st.widgets(w, h).is_empty(), "{code} {step:?}: no widgets");
                    let mut c = Canvas::new(w, h, &st.fonts, &st.images, None);
                    c.start_log();
                    st.draw(&mut c);
                    let log = c.take_log();
                    assert!(log.texts.len() > 5, "{code} {step:?}: nothing logged");
                    for tx in log.texts {
                        if let Some(full) = tx.truncated_from
                            && !full.contains('/')
                            && !full.contains('\\')
                        {
                            bad.push(format!("{code} {step:?} {w}x{h}: \"{full}\""));
                        }
                    }
                }
            }
        }
        assert!(bad.is_empty(), "clipped first-run text:\n{}", bad.join("\n"));
    }

    /// SEB-49: the folder-check dialog of each broken install shows its headline and detail
    /// whole in every language (no "..." cut, only a path may be shortened).
    #[test]
    fn first_run_broken_install_dialogs_fit_in_every_language() {
        let t = temp_root("dialogs-broken");
        let fixtures = crate::install_check::fixtures::broken_fixtures(&t.0);
        let mut bad: Vec<String> = Vec::new();
        for (dir, code, _) in &fixtures {
            let mut st = MenuState::new(dir, &MenuOptions::default()).unwrap();
            st.settings.first_run_done = true;
            assert!(st.maybe_start_first_run(), "{code}");
            let langs: Vec<String> = st.first_run.languages.iter().map(|(c, _)| c.clone()).collect();
            for lang in &langs {
                st.settings.language = lang.clone();
                for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0)] {
                    let mut c = Canvas::new(w, h, &st.fonts, &st.images, None);
                    c.start_log();
                    st.draw(&mut c);
                    for tx in c.take_log().texts {
                        if let Some(full) = tx.truncated_from
                            && !full.contains('/')
                            && !full.contains('\\')
                        {
                            bad.push(format!("{code} {lang} {w}x{h}: \"{full}\""));
                        }
                    }
                }
            }
        }
        assert!(bad.is_empty(), "clipped text in the folder check:\n{}", bad.join("\n"));
    }

    /// Phase 104: a finished challenge with a new best and unlocked achievements, plus a
    /// ledger with games of every kind (dense result and achievement screens).
    fn challenge_screen_fixture(st: &mut MenuState) {
        use crate::achievements::GameFacts;
        use crate::replay::SessionKind;
        let ch = crate::challenge::find("hold_the_ridge").unwrap();
        st.challenges.progress.record(&ch, true, 1);
        st.challenges.result = Some(crate::challenge::MatchResult {
            id: ch.id().into(),
            finished: true,
            won: true,
            score: 1,
            medal: Some(crate::mission::MedalTier::Gold),
            previous: Default::default(),
            improved: true,
            saved: None,
        });
        st.challenges.unlocked = vec!["Proving Grounds".into(), "Gold Standard".into()];
        let defs = crate::achievements::definitions();
        for (i, kind) in
            [SessionKind::Skirmish, SessionKind::Challenge, SessionKind::Campaign, SessionKind::Multiplayer]
                .into_iter()
                .enumerate()
        {
            let f = GameFacts {
                kind,
                key: format!("k{i}"),
                map: "SCMP_001".into(),
                faction: "uef".into(),
                stats: [("finished", 1), ("won", 1), ("kills", 60), ("medal", 3), ("seconds", 400)]
                    .iter()
                    .map(|(k, v)| (k.to_string(), *v))
                    .collect(),
            };
            st.challenges.ledger.record(&format!("d{i}"), f, &defs);
        }
    }

    #[test]
    fn challenge_and_achievement_screens_flow_and_lay_out() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        assert_eq!(ScreenId::from_str("challenges").unwrap(), ScreenId::Challenges);
        assert_eq!(ScreenId::from_str("achievements").unwrap(), ScreenId::Achievements);
        // Main menu (Phase 169): CHALLENGES in the Play hub between SKIRMISH and TUTORIAL.
        st.nav.hub = Some(shell::Hub::Play);
        let main = st.main_widgets(1280.0, 720.0);
        let k = main.iter().position(|(_, a)| *a == Action::Go(ScreenId::Challenges)).unwrap();
        assert_eq!(main[k - 1].1, Action::Go(ScreenId::Skirmish));
        assert_eq!(main[k + 1].1, Action::StartTutorial);
        assert!(main.iter().all(|(r, _)| r.bottom() <= 720.0));
        st.navigate(ScreenId::Challenges);
        assert_eq!(st.challenges.list.len(), 18);
        let ws = st.challenge_widgets(1280.0, 720.0);
        assert_eq!(
            ws.iter().filter(|(_, a)| matches!(a, Action::ChallengeSelect(_))).count(),
            18,
            "every row fits 720"
        );
        let row = ws.iter().find(|(_, a)| *a == Action::ChallengeSelect(6)).unwrap().0;
        st.click(1280.0, 720.0, row.center().0, row.center().1);
        assert_eq!(st.challenges.selected, 6);
        let play = ws.iter().find(|(_, a)| *a == Action::ChallengePlay).unwrap().0;
        let ev = st.click(1280.0, 720.0, play.center().0, play.center().1);
        let MenuEvent::StartChallenge(src) = ev else { panic!("play starts the challenge") };
        assert_eq!(src, st.challenges.list[6].mission.source);
        let watch = ws.iter().find(|(_, a)| *a == Action::ChallengeWatch).unwrap().0;
        let MenuEvent::WatchSolution(id) = st.click(1280.0, 720.0, watch.center().0, watch.center().1) else {
            panic!("watch")
        };
        assert_eq!(id, st.challenges.list[6].id());
        // Result screen, then RETRY plays the same challenge again.
        challenge_screen_fixture(&mut st);
        let r = st.challenges.result.clone();
        st.finish_challenge(r, vec!["Gold Standard".into()]);
        assert_eq!(st.screen, ScreenId::ChallengeResult);
        let ws = st.challenge_result_widgets(1280.0, 720.0);
        let retry = ws.iter().find(|(_, a)| *a == Action::ChallengeRetry).unwrap().0;
        let MenuEvent::StartChallenge(src) = st.click(1280.0, 720.0, retry.center().0, retry.center().1) else {
            panic!("retry")
        };
        assert_eq!(src, crate::challenge::find("hold_the_ridge").unwrap().mission.source);
        for screen in [ScreenId::Challenges, ScreenId::ChallengeResult, ScreenId::Achievements] {
            st.screen = screen;
            for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0)] {
                let mut c = Canvas::new(w, h, &st.fonts, &st.images, None);
                st.draw(&mut c);
                let idx: usize = c.batches.iter().map(|b| b.idx.len()).sum();
                assert!(idx > 300, "{screen:?} {w}x{h} drew {idx}");
            }
        }
        // Achievements: BACK returns to the challenge list.
        st.navigate(ScreenId::Achievements);
        let back = st.achievement_widgets(1280.0, 720.0)[0].0;
        st.click(1280.0, 720.0, back.center().0, back.center().1);
        assert_eq!(st.screen, ScreenId::Challenges);
    }

    #[test]
    fn analysis_screen_flows_and_jumps_to_replay_finding() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        // Replay Vault exposes the ANALYSIS button when a replay is selected.
        let entry = sample_vault_entry("match.farust-replay", "SCMP_001");
        st.vault_index.entries.push(entry.clone());
        st.replays.push(ReplayItem {
            path: PathBuf::from("/tmp/match.farust-replay"),
            thumb_key: "rthumb:1".into(),
            entry,
        });
        st.navigate(ScreenId::Replays);
        let rws = st.replay_widgets(1280.0, 720.0);
        assert!(rws.iter().any(|(_, a)| *a == Action::AnalyzeReplay), "Replays screen has ANALYSIS button");

        // Load a real analyzed synthetic replay onto the Analysis screen.
        let (rep, report) = analysis_screen::analysis_screen_fixture();
        let expected_tick = report.player(0).unwrap().findings[0].start_tick;
        st.analysis.return_to = ScreenId::Replays;
        st.analysis.set_ready(Some(rep.clone()), Vec::new(), report, Some(0));
        st.navigate(ScreenId::Analysis);

        // Switch series and detail tabs cleanly.
        let ws = st.analysis_widgets(1280.0, 720.0);
        let series_btn =
            ws.iter().find(|(_, a)| *a == Action::AnalysisSeries(crate::coach::CoachSeries::ArmyValue)).unwrap().0;
        st.click(1280.0, 720.0, series_btn.center().0, series_btn.center().1);
        assert_eq!(st.analysis.series, crate::coach::CoachSeries::ArmyValue);

        for tab in analysis_screen::AnalysisTab::ALL {
            let ws = st.analysis_widgets(1280.0, 720.0);
            let tb = ws.iter().find(|(_, a)| *a == Action::AnalysisTab(tab)).unwrap().0;
            st.click(1280.0, 720.0, tb.center().0, tb.center().1);
            assert_eq!(st.analysis.tab, tab);
            let mut c = Canvas::new(1280.0, 720.0, &st.fonts, &st.images, None);
            st.draw(&mut c);
            let idx: usize = c.batches.iter().map(|b| b.idx.len()).sum();
            assert!(idx > 400, "Analysis {tab:?} drew too few indices ({idx})");
        }

        // Click the first finding -> opens replay seeking to its start timestamp.
        let ws = st.analysis_widgets(1280.0, 720.0);
        let f0 = ws.iter().find(|(_, a)| *a == Action::AnalysisFinding(0)).unwrap().0;
        let ev = st.click(1280.0, 720.0, f0.center().0, f0.center().1);
        let MenuEvent::StartReplayAt { replay, bookmarks, tick, pos, label } = ev else {
            panic!("clicking a finding must emit StartReplayAt");
        };
        assert_eq!(tick, expected_tick);
        assert!(!bookmarks.is_empty());

        // Verify the replay player actually seeks to that timestamp and queues camera focus.
        let cat = crate::coach::suite::synthetic_catalog();
        let map = crate::coach::suite::synthetic_map(&replay.header.map_id);
        let origin = crate::savegame::origin_world(cat, &map, &replay).unwrap();
        let mut sess = PlaySession::new_replay(origin, *replay, 1);
        sess.set_replay_bookmarks(bookmarks);
        sess.seek_and_focus(tick, pos, &label);
        while sess.seeking() {
            sess.pump_replay_seek(Duration::from_millis(50));
        }
        assert_eq!(sess.world.tick(), expected_tick, "replay seek landed on the finding timestamp");

        // BACK returns to Replays.
        let ws = st.analysis_widgets(1280.0, 720.0);
        let back = ws.iter().find(|(_, a)| *a == Action::AnalysisBack).unwrap().0;
        st.click(1280.0, 720.0, back.center().0, back.center().1);
        assert_eq!(st.screen, ScreenId::Replays);
    }

    #[test]
    fn phase128_faction_select_screen_shows_lore_themes_and_selects_skirmish() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.lobby = Some(LobbyState::with_maps(
            Path::new("/nonexistent"),
            vec![LobbyMap {
                id: "SCMP_001".into(),
                name: "Burial Mounds".into(),
                size: (256, 256),
                armies: 2,
                meta: Default::default(),
            }],
            "SCMP_001",
            7,
            "Commander",
            0,
        ));
        // Reachable from Main (Commander hub) and from Skirmish.
        st.nav.hub = Some(shell::Hub::Commander);
        let main_ws = st.main_widgets(1280.0, 720.0);
        let open_btn = main_ws.iter().find(|(_, a)| *a == Action::OpenFactions(ScreenId::Main)).unwrap().0;
        st.click(1280.0, 720.0, open_btn.center().0, open_btn.center().1);
        assert_eq!(st.screen, ScreenId::Factions);
        assert_eq!(st.factions.return_to, ScreenId::Main);
        assert!(st.factions.factions.len() >= 7, "expected 4 FA + 3 original factions");

        // Every faction renders cleanly; original factions activate their custom palette while
        // FA factions fall back to Modern FA (`None`) when Modern theme is selected.
        st.settings.ui_theme = UiTheme::Modern;
        for i in 0..st.factions.factions.len() {
            let ws = st.faction_widgets(1280.0, 720.0);
            let row = ws.iter().find(|(_, a)| *a == Action::FactionSelect(i)).unwrap().0;
            let ev = st.click(1280.0, 720.0, row.center().0, row.center().1);
            let def = st.factions.current().unwrap();
            assert!(!def.lore_text().is_empty(), "{} missing lore", def.key);
            assert!(matches!(ev, MenuEvent::PlayFactionStinger(ref k) if k == &def.key));
            let pal = st.preview_classic_palette();
            if def.is_builtin() {
                assert!(pal.is_none(), "FA faction {} should fall back to FA Modern look", def.key);
            } else {
                assert!(pal.is_some(), "original faction {} should activate custom UI theme", def.key);
                assert!(
                    st.faction_widgets(1280.0, 720.0).iter().any(|(_, a)| *a == Action::FactionPlayTutorial),
                    "original faction {} should offer PLAY TUTORIAL",
                    def.key
                );
            }
            let mut c = Canvas::new(1280.0, 720.0, &st.fonts, &st.images, None);
            st.draw(&mut c);
            let idx: usize = c.batches.iter().map(|b| b.idx.len()).sum();
            assert!(idx > 400, "Factions screen drew too few indices for {}", def.key);
        }

        // Selecting Verdant Bloom for Skirmish assigns it to the human lobby slot and opens Skirmish.
        let bloom_idx = st.factions.factions.iter().position(|f| f.key == "bloom").unwrap();
        st.faction_click(Action::FactionSelect(bloom_idx));
        // Clicking PLAY TUTORIAL launches that faction's Phase 104 tutorial challenge directly.
        let ws = st.faction_widgets(1280.0, 720.0);
        let tut = ws.iter().find(|(_, a)| *a == Action::FactionPlayTutorial).unwrap().0;
        let ev = st.click(1280.0, 720.0, tut.center().0, tut.center().1);
        assert!(
            matches!(ev, MenuEvent::StartChallenge(ref src) if src.contains("challenge bloom_roots tutorial")),
            "PLAY TUTORIAL should launch bloom_roots challenge"
        );
        // Phase 191: SELECT FOR SKIRMISH persists the content package (a temp settings file,
        // never the real one), stored by uid.
        let ini = std::env::temp_dir().join(format!("farust-191-faction-select-{}.ini", std::process::id()));
        let _ = std::fs::remove_file(&ini);
        st.settings_file = Some(ini.clone());
        st.settings.mods.clear();
        let ws = st.faction_widgets(1280.0, 720.0);
        let choose = ws.iter().find(|(_, a)| *a == Action::FactionChooseForSkirmish).unwrap().0;
        st.click(1280.0, 720.0, choose.center().0, choose.center().1);
        assert_eq!(st.screen, ScreenId::Skirmish);
        let lob = st.lobby.as_ref().unwrap();
        assert_eq!(lob.factions[lob.slots[0].faction].0, "bloom");
        assert_eq!(st.settings.mods, vec!["farust-content".to_string()]);
        let saved = crate::settings::Settings::load_from(&ini).0;
        assert_eq!(saved.mods, vec!["farust-content".to_string()], "persisted like the mod manager");
        // Choosing again does not add it twice.
        let def = st.factions.current().cloned().unwrap();
        let again = st.enable_faction_mods(&def, &crate::faction::mods_with_content(None)).unwrap();
        assert!(again.is_empty(), "{again:?}");
        let _ = std::fs::remove_file(&ini);
        st.settings_file = None;

        // Opening Factions from Skirmish returns to Skirmish on BACK.
        let sws = st.skirmish_widgets(1280.0, 720.0);
        let sk_fac = sws.iter().find(|(_, a)| *a == Action::OpenFactions(ScreenId::Skirmish)).unwrap().0;
        st.click(1280.0, 720.0, sk_fac.center().0, sk_fac.center().1);
        assert_eq!(st.screen, ScreenId::Factions);
        assert_eq!(st.factions.current().unwrap().key, "bloom");
        let fws = st.faction_widgets(1280.0, 720.0);
        let back = fws.iter().find(|(_, a)| *a == Action::FactionBack).unwrap().0;
        st.click(1280.0, 720.0, back.center().0, back.center().1);
        assert_eq!(st.screen, ScreenId::Skirmish);
    }

    /// SEB-64: a joining menu client broadcasts when it toggled broadcast and holds a
    /// player seat; observers never do (they join without turn-0 state).
    #[test]
    fn client_broadcast_needs_the_toggle_and_a_player_seat() {
        assert!(client_wants_broadcast(true, 0));
        assert!(client_wants_broadcast(true, 7));
        assert!(!client_wants_broadcast(false, 0));
        assert!(!client_wants_broadcast(true, crate::net::OBSERVER_ARMY_BASE));
        assert!(!client_wants_broadcast(true, crate::net::REJOIN_OBSERVER));
        assert!(!client_wants_broadcast(false, crate::net::REJOIN_OBSERVER));
    }

    /// A hosted lobby shows its invite code large inside the lobby screen (not only in the
    /// small subtitle), clear of the slot rows, with the COPY CODE button still there.
    #[test]
    fn hosted_lobby_shows_the_invite_code_large() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings.player_name = "Ash".into();
        st.start_host_lobby("127.0.0.1:0").unwrap();
        let draw = |st: &MenuState| {
            let mut c = Canvas::new_scaled(1280.0, 800.0, 1.0, &st.fonts, &st.images, None);
            st.draw(&mut c);
            c.batches.iter().map(|b| b.idx.len()).sum::<usize>()
        };
        let without = draw(&st);
        if let MpSession::Host(h) = &mut st.mp_session {
            h.invite_code = Some("ABCD-1234".into());
        }
        let with = draw(&st);
        assert!(with > without + 40, "the code band drew nothing: {without} -> {with} indices");
        let ws = st.widgets(1280.0, 800.0);
        assert!(ws.iter().any(|(_, a)| *a == Action::MpCopyInviteCode), "the copy button stays");
        st.close_mp_session();
    }

    /// Issue #58: when the server goes away the lobby notices, says so next to the code, and
    /// goes back to normal when the code is registered again. A public lobby is listed again.
    #[test]
    fn hosted_lobby_shows_an_offline_invite_code() {
        use crate::rendezvous::RendezvousServer;
        let mut rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings.player_name = "Ash".into();
        st.start_host_lobby("127.0.0.1:0").unwrap();
        fn host(st: &mut MenuState) -> &mut crate::net_lobby::NetLobbyHost {
            match &mut st.mp_session {
                MpSession::Host(h) => h,
                _ => panic!("host lobby"),
            }
        }
        fn poll_until(st: &mut MenuState, offline: bool) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while host(st).invite_offline() != offline {
                assert!(std::time::Instant::now() < deadline, "the lobby never showed offline = {offline}");
                std::thread::sleep(std::time::Duration::from_millis(20));
                let before = host(st).invite_offline();
                let changed = matches!(host(st).poll(), HostPoll::Changed);
                assert!(changed || host(st).invite_offline() == before, "a change asks for a repaint");
            }
        }
        let listed = || {
            crate::rendezvous::query_lobbies(&rv_addr, &crate::lobby_ii::LobbyFilter::default(), 10)
                .is_ok_and(|l| l.len() == 1)
        };
        let wait_listed = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !listed() {
                assert!(std::time::Instant::now() < deadline, "the lobby is not listed");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        };
        let code = host(&mut st).register_invite(&rv_addr, std::time::Duration::from_secs(2)).unwrap();
        host(&mut st).set_public(true).unwrap();
        assert!(!host(&mut st).invite_offline());
        wait_listed();
        let draw = |st: &MenuState| {
            let mut c = Canvas::new_scaled(1280.0, 800.0, 1.0, &st.fonts, &st.images, None);
            st.draw(&mut c);
            c.batches.iter().map(|b| b.idx.len()).sum::<usize>()
        };
        let online = draw(&st);
        rv.shutdown();
        drop(rv);
        poll_until(&mut st, true);
        assert!(draw(&st) > online, "the longer offline title is drawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let _rv = loop {
            match RendezvousServer::bind(&rv_addr) {
                Ok(s) => break s,
                Err(e) => assert!(std::time::Instant::now() < deadline, "{e}"),
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        poll_until(&mut st, false);
        assert_eq!(host(&mut st).invite_code.as_deref(), Some(code.as_str()));
        assert_eq!(draw(&st), online);
        wait_listed();
        st.close_mp_session();
    }

    /// SEB-64: the lobby offers a joining client a BROADCAST toggle next to its faction
    /// picker (the host view keeps only its hub toggle); clicking flips the flag that
    /// `start_net_client_match` wraps in `Broadcasting`.
    #[test]
    fn joining_client_lobby_offers_a_broadcast_toggle() {
        let mut host = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        host.settings.player_name = "Ash".into();
        host.start_host_lobby("127.0.0.1:0").unwrap();
        let addr = match &host.mp_session {
            MpSession::Host(h) => h.local_addr.to_string(),
            _ => panic!("host lobby"),
        };
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.settings.player_name = "Birch".into();
        st.mp_join_addr = addr;
        st.start_join_lobby().unwrap();
        assert_eq!(st.screen, ScreenId::MpLobby);
        assert!(matches!(st.mp_session, MpSession::Client(_)));
        assert!(!st.mp_client_broadcast, "broadcast is opt-in");
        let ws = st.widgets(1280.0, 800.0);
        let toggle = ws.iter().find(|(_, a)| *a == Action::ToggleMpClientBroadcast).expect("client broadcast toggle").0;
        let faction = ws.iter().find(|(_, a)| *a == Action::MpClientCycleFaction).expect("faction picker").0;
        assert!(toggle.x >= faction.right() + 8.0, "the toggle sits right of the faction picker");
        st.click(1280.0, 800.0, toggle.center().0, toggle.center().1);
        assert!(st.mp_client_broadcast);
        st.click(1280.0, 800.0, toggle.center().0, toggle.center().1);
        assert!(!st.mp_client_broadcast);
        // The client lobby draws with the toggle on and off.
        st.mp_client_broadcast = true;
        for _ in 0..2 {
            let mut c = Canvas::new_scaled(1280.0, 800.0, 1.0, &st.fonts, &st.images, None);
            st.draw(&mut c);
            st.mp_client_broadcast = !st.mp_client_broadcast;
        }
        // The host lobby has no client toggle (it broadcasts from the hub panel).
        host.screen = ScreenId::MpLobby;
        assert!(host.widgets(1280.0, 800.0).iter().all(|(_, a)| *a != Action::ToggleMpClientBroadcast));
    }

    /// `farust campaign --help` prints usage and neither plays an operation nor writes progress.
    #[test]
    fn campaign_help_does_not_play_or_save_progress() {
        let dir = std::env::temp_dir().join(format!("farust-campaign-help-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let progress = dir.join("progress.ini");
        let args: Vec<String> = ["farust", "campaign", "--help", "--progress"]
            .iter()
            .map(|s| s.to_string())
            .chain([progress.display().to_string()])
            .collect();
        assert!(cmd_campaign(&args).is_ok());
        assert!(!progress.exists(), "--help wrote {}", progress.display());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
