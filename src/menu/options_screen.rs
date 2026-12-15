//! Phase 93: the Options screen — seven tabs (graphics, audio, camera, controls, network,
//! accessibility, interface) covering every player-relevant knob, including each
//! player-relevant `FARUST_*` variable ([`crate::env_vars`]).
//!
//! Every row is an [`OptRow`]: its tab, the `settings.ini` key it edits, its widget kind and
//! when a change takes effect ([`Apply`]). Changes go to the draft and are published at once
//! as the active settings (live preview: UI scale, theme, language, colour-blind palette,
//! volumes, camera speeds, ...); SAVE & APPLY writes the file and applies the window
//! settings, leaving Options without saving restores the saved settings. Rows that cannot
//! take effect in the menu carry a marker (NEXT MATCH / ON SAVE). "Detect best settings" runs
//! the [`crate::graphics_bench`] benchmark on a worker thread.

use super::*;
use crate::first_run::GraphicsPreset;
use crate::graphics_bench::{BenchReport, BenchRun};

/// Options tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OptTab {
    #[default]
    Graphics,
    Audio,
    Camera,
    Controls,
    Network,
    Accessibility,
    Interface,
    /// Phase 169: build, install and setup facts (moved here from the main menu's side panel).
    About,
}

impl OptTab {
    pub const ALL: [OptTab; 8] = [
        Self::Graphics,
        Self::Audio,
        Self::Camera,
        Self::Controls,
        Self::Network,
        Self::Accessibility,
        Self::Interface,
        Self::About,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Graphics => "graphics",
            Self::Audio => "audio",
            Self::Camera => "camera",
            Self::Controls => "controls",
            Self::Network => "network",
            Self::Accessibility => "accessibility",
            Self::Interface => "interface",
            Self::About => "about",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key().eq_ignore_ascii_case(s.trim()))
    }

    /// `(loc key, English fallback)` of the tab label.
    pub fn label_key(self) -> (&'static str, &'static str) {
        match self {
            Self::Graphics => ("ui.opt.tab_graphics", "GRAPHICS"),
            Self::Audio => ("ui.opt.tab_audio", "AUDIO"),
            Self::Camera => ("ui.opt.tab_camera", "CAMERA"),
            Self::Controls => ("ui.opt.tab_controls", "CONTROLS"),
            Self::Network => ("ui.opt.tab_network", "NETWORK"),
            Self::Accessibility => ("ui.opt.tab_accessibility", "ACCESSIBILITY"),
            Self::Interface => ("ui.opt.tab_interface", "INTERFACE"),
            Self::About => ("ui.opt.tab_about", "ABOUT"),
        }
    }

    pub fn rows(self) -> &'static [OptRow] {
        use OptRow as R;
        match self {
            Self::Graphics => &[
                R::Preset,
                R::Detect,
                R::Resolution,
                R::Fullscreen,
                R::Vsync,
                R::Shadows,
                R::Water,
                R::Aa,
                R::Bloom,
                R::Gamma,
                R::EffectDensity,
                R::LodDetail,
                R::RenderScale,
                R::LowEnd,
                R::BatteryCap,
                R::PerfOverlay,
            ],
            Self::Audio => &[
                R::Master,
                R::Music,
                R::Sfx,
                R::Voice,
                R::Ambient,
                R::UiSound,
                R::NotifAsk,
                R::NotifGift,
                R::NotifAttack,
                R::NotifCommander,
                R::NotifBuild,
                R::NotifNetwork,
            ],
            Self::Camera => &[R::ScrollSpeed, R::ZoomSpeed, R::EdgeScroll],
            Self::Controls => &[
                R::KeyBindings,
                R::CardHotkeys,
                R::Gamepad,
                R::PadDeadzone,
                R::PadSpeed,
                R::PadInvert,
                R::FafSmartSelect,
                R::FafAllQueues,
                R::FafReclaimLabels,
                R::FafAreaOrders,
                R::FafCopyPaste,
                R::FafOrderFeedback,
            ],
            Self::Network => &[
                R::PlayerName,
                R::LastHost,
                R::Rendezvous,
                R::ForceRelay,
                R::SteamAppId,
                R::ChatFilter,
                R::Telemetry,
                R::TelemetryUrl,
                R::TelemetryShow,
                R::TelemetryClear,
                R::CrashReports,
            ],
            Self::Accessibility => {
                &[R::Colorblind, R::UnitOutline, R::Subtitles, R::UiScale, R::MouseSwap, R::ReducedMotion]
            }
            Self::Interface => &[
                R::PanelSymbols,
                R::BattlefieldSymbols,
                R::UiTheme,
                R::HudFinish,
                R::UiFont,
                R::MenuBackdrop,
                R::Language,
                R::DefaultFaction,
                R::RecordReplays,
                R::Hints,
                R::ResetHints,
                R::UpdateCheck,
                R::PatchNotes,
                R::MapsDir,
                R::ModsDir,
                R::ModManager,
                R::SetupWizard,
            ],
            Self::About => &[],
        }
    }
}

/// Most rows on one tab (the row pitch is the same on every tab).
pub const MAX_ROWS: usize = 17;

/// One Options row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptRow {
    Preset,
    Detect,
    Resolution,
    Fullscreen,
    Vsync,
    Shadows,
    Water,
    Aa,
    Bloom,
    Gamma,
    EffectDensity,
    LodDetail,
    /// Phase 94: internal 3D resolution / dynamic resolution, low-end mode, battery cap.
    RenderScale,
    LowEnd,
    BatteryCap,
    PerfOverlay,
    Master,
    Music,
    Sfx,
    Voice,
    Ambient,
    UiSound,
    /// Phase 267: per-kind notification sounds.
    NotifAsk,
    NotifGift,
    NotifAttack,
    NotifCommander,
    NotifBuild,
    NotifNetwork,
    ScrollSpeed,
    ZoomSpeed,
    EdgeScroll,
    KeyBindings,
    CardHotkeys,
    /// Phase 173 FAF-era interaction toggles (default off = FA behaviour).
    FafSmartSelect,
    FafAllQueues,
    FafReclaimLabels,
    FafAreaOrders,
    FafCopyPaste,
    FafOrderFeedback,
    Gamepad,
    PadDeadzone,
    PadSpeed,
    PadInvert,
    PlayerName,
    LastHost,
    Rendezvous,
    ForceRelay,
    /// Phase 86: Steam App ID of `steam` builds (480 / off / a custom id from the file).
    SteamAppId,
    /// Phase 110: opt-in chat word filter.
    ChatFilter,
    /// Phase 117: opt-in anonymous perf/crash telemetry, configurable endpoint, inspect & clear.
    Telemetry,
    TelemetryUrl,
    TelemetryShow,
    TelemetryClear,
    Colorblind,
    /// Phase 149: symbols in the panels / on the battlefield.
    PanelSymbols,
    BattlefieldSymbols,
    /// Phase 140: team-coloured rim on units.
    UnitOutline,
    Subtitles,
    UiScale,
    MouseSwap,
    /// Phase 169: no menu transitions / backdrop drift; the main-menu backdrop scene.
    ReducedMotion,
    MenuBackdrop,
    UiTheme,
    /// Phase 261: Modern HUD surface finish.
    HudFinish,
    /// Interface typeface (Noto Sans or the FA fonts).
    UiFont,
    Language,
    DefaultFaction,
    RecordReplays,
    CrashReports,
    /// Phase 96: opt-in update check and the patch-notes screen.
    UpdateCheck,
    /// Phase 174: contextual first-time hints on / off and "show them again".
    Hints,
    ResetHints,
    PatchNotes,
    MapsDir,
    ModsDir,
    ModManager,
    SetupWizard,
}

/// Widget of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Toggle,
    Cycle,
    /// `(min, max, step)` of the edited value.
    Slider(u16, u16, u16),
    Text(FocusField),
    Button,
}

/// When a change takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// At once (menu and in-match code read the active settings).
    Live,
    /// When the next match starts (the match renderer / audio / input are built then).
    NextMatch,
    /// On SAVE & APPLY (window mode, folders rescanned).
    OnSave,
}

impl OptRow {
    /// The `settings.ini` key the row edits.
    pub fn setting_key(self) -> Option<&'static str> {
        use OptRow as R;
        Some(match self {
            R::Preset
            | R::Detect
            | R::KeyBindings
            | R::SetupWizard
            | R::PatchNotes
            | R::TelemetryShow
            | R::TelemetryClear => return None,
            R::Resolution => "resolution",
            R::Fullscreen => "fullscreen",
            R::Vsync => "vsync",
            R::Shadows => "shadow_quality",
            R::Water => "water_quality",
            R::Aa => "aa",
            R::Bloom => "bloom",
            R::Gamma => "gamma",
            R::EffectDensity => "effect_density",
            R::LodDetail => "lod_detail",
            R::RenderScale => "render_scale",
            R::LowEnd => "low_end",
            R::BatteryCap => "battery_fps_cap",
            R::PerfOverlay => "perf_overlay",
            R::Master => "master_volume",
            R::Music => "music_volume",
            R::Sfx => "sfx_volume",
            R::Voice => "voice_volume",
            R::Ambient => "ambient_volume",
            R::UiSound => "ui_volume",
            R::NotifAsk => "notif_sound_ask",
            R::NotifGift => "notif_sound_gift",
            R::NotifAttack => "notif_sound_attack",
            R::NotifCommander => "notif_sound_commander",
            R::NotifBuild => "notif_sound_build",
            R::NotifNetwork => "notif_sound_network",
            R::ScrollSpeed => "scroll_speed",
            R::ZoomSpeed => "zoom_speed",
            R::EdgeScroll => "edge_scroll",
            R::CardHotkeys => "card_hotkeys",
            R::FafSmartSelect => "faf_smart_select",
            R::FafAllQueues => "faf_all_queues_shift",
            R::FafReclaimLabels => "faf_reclaim_labels",
            R::FafAreaOrders => "faf_area_orders",
            R::FafCopyPaste => "faf_copy_paste",
            R::FafOrderFeedback => "faf_order_feedback",
            R::Gamepad => "gamepad",
            R::PadDeadzone => "pad_deadzone",
            R::PadSpeed => "pad_speed",
            R::PadInvert => "pad_invert_y",
            R::PlayerName => "player_name",
            R::LastHost => "last_host",
            R::Rendezvous => "rendezvous_server",
            R::ForceRelay => "force_relay",
            R::SteamAppId => "steam_app_id",
            R::ChatFilter => "chat_filter",
            R::Telemetry => "telemetry",
            R::TelemetryUrl => "telemetry_url",
            R::Colorblind => "colorblind",
            R::UnitOutline => "unit_outline",
            R::PanelSymbols => "panel_symbols",
            R::BattlefieldSymbols => "battlefield_symbols",
            R::Subtitles => "subtitles",
            R::UiScale => "ui_scale",
            R::MouseSwap => "mouse_swap",
            R::ReducedMotion => "reduced_motion",
            R::MenuBackdrop => "menu_backdrop",
            R::UiTheme => "ui_theme",
            R::HudFinish => "hud_finish",
            R::UiFont => "ui_font",
            R::Language => "language",
            R::DefaultFaction => "default_faction",
            R::RecordReplays => "record_replays",
            R::CrashReports => "crash_reports",
            R::UpdateCheck => "update_check",
            R::Hints => "hints",
            R::ResetHints => "hints_seen",
            R::MapsDir => "maps_dir",
            R::ModsDir => "mods_dir",
            R::ModManager => "mods",
        })
    }

    pub fn kind(self) -> RowKind {
        use OptRow as R;
        use settings::{CAMERA_SPEED_RANGE as CS, EFFECT_DENSITY_RANGE as ED, LOD_DETAIL_RANGE as LD};
        match self {
            R::Fullscreen
            | R::Vsync
            | R::Bloom
            | R::LowEnd
            | R::PerfOverlay
            | R::EdgeScroll
            | R::CardHotkeys
            | R::FafSmartSelect
            | R::FafAllQueues
            | R::FafReclaimLabels
            | R::FafAreaOrders
            | R::FafCopyPaste
            | R::FafOrderFeedback
            | R::Gamepad
            | R::PadInvert
            | R::ForceRelay
            | R::ChatFilter
            | R::Telemetry
            | R::Colorblind
            | R::UnitOutline
            | R::PanelSymbols
            | R::BattlefieldSymbols
            | R::Subtitles
            | R::MouseSwap
            | R::ReducedMotion
            | R::RecordReplays
            | R::CrashReports
            | R::Hints
            | R::NotifAsk
            | R::NotifGift
            | R::NotifAttack
            | R::NotifCommander
            | R::NotifBuild
            | R::NotifNetwork
            | R::UpdateCheck => RowKind::Toggle,
            R::Preset
            | R::Resolution
            | R::Shadows
            | R::Water
            | R::Aa
            | R::RenderScale
            | R::BatteryCap
            | R::SteamAppId
            | R::UiScale
            | R::UiTheme
            | R::HudFinish
            | R::UiFont
            | R::MenuBackdrop
            | R::Language
            | R::DefaultFaction => RowKind::Cycle,
            R::Gamma => RowKind::Slider(settings::GAMMA_MIN_X100, settings::GAMMA_MAX_X100, 1),
            R::EffectDensity => RowKind::Slider(ED.0, ED.1, 5),
            R::LodDetail => RowKind::Slider(LD.0, LD.1, 5),
            R::Master | R::Music | R::Sfx | R::Voice | R::Ambient | R::UiSound => RowKind::Slider(0, 100, 1),
            R::ScrollSpeed | R::ZoomSpeed => RowKind::Slider(CS.0, CS.1, 5),
            R::PadDeadzone => RowKind::Slider(0, u16::from(settings::PAD_DEADZONE_MAX), 1),
            R::PadSpeed => RowKind::Slider(settings::PAD_SPEED_MIN, settings::PAD_SPEED_MAX, 5),
            R::PlayerName => RowKind::Text(FocusField::OptPlayerName),
            R::LastHost => RowKind::Text(FocusField::OptLastHost),
            R::Rendezvous => RowKind::Text(FocusField::OptRendezvous),
            R::TelemetryUrl => RowKind::Text(FocusField::OptTelemetryUrl),
            R::MapsDir => RowKind::Text(FocusField::OptMapsDir),
            R::ModsDir => RowKind::Text(FocusField::OptModsDir),
            R::Detect
            | R::KeyBindings
            | R::ModManager
            | R::SetupWizard
            | R::PatchNotes
            | R::ResetHints
            | R::TelemetryShow
            | R::TelemetryClear => RowKind::Button,
        }
    }

    pub fn apply(self) -> Apply {
        use OptRow as R;
        match self {
            R::Resolution
            | R::Fullscreen
            | R::Vsync
            | R::MapsDir
            | R::ModsDir
            | R::UpdateCheck
            | R::SteamAppId
            | R::Telemetry
            | R::TelemetryUrl => Apply::OnSave,
            R::Preset
            | R::Shadows
            | R::Water
            | R::Aa
            | R::Bloom
            | R::Gamma
            | R::EffectDensity
            | R::LodDetail
            | R::RenderScale
            | R::LowEnd
            | R::PerfOverlay
            | R::RecordReplays => Apply::NextMatch,
            _ => Apply::Live,
        }
    }

    /// `(loc key, English fallback)` of the row label.
    pub fn label_key(self) -> (&'static str, &'static str) {
        use OptRow as R;
        match self {
            R::Preset => ("ui.opt.preset", "Graphics Preset"),
            R::Detect => ("ui.opt.detect", "Auto-Detect"),
            R::Resolution => ("ui.resolution", "Resolution"),
            R::Fullscreen => ("ui.fullscreen", "Fullscreen"),
            R::Vsync => ("ui.vsync", "VSync"),
            R::Shadows => ("ui.shadows", "Shadows"),
            R::Water => ("ui.water", "Water"),
            R::Aa => ("ui.aa", "Anti-Aliasing"),
            R::Bloom => ("ui.bloom", "Bloom"),
            R::Gamma => ("ui.gamma", "Gamma"),
            R::EffectDensity => ("ui.opt.effect_density", "Effect Density"),
            R::LodDetail => ("ui.opt.lod_detail", "Detail Distance"),
            R::RenderScale => ("ui.opt.render_scale", "Render Scale"),
            R::LowEnd => ("ui.opt.low_end", "Low-End Mode"),
            R::BatteryCap => ("ui.opt.battery_cap", "Battery Frame Cap"),
            R::PerfOverlay => ("ui.opt.perf_overlay", "Performance Overlay"),
            R::Master => ("ui.master_volume", "Master Volume"),
            R::Music => ("ui.music_volume", "Music Volume"),
            R::Sfx => ("ui.sfx_volume", "SFX Volume"),
            R::Voice => ("ui.opt.voice_volume", "Voice Volume"),
            R::Ambient => ("ui.opt.ambient_volume", "Ambience Volume"),
            R::UiSound => ("ui.opt.ui_volume", "Interface Volume"),
            R::NotifAsk => ("notif.opt.ask", "Ask sound"),
            R::NotifGift => ("notif.opt.gift", "Gift sound"),
            R::NotifAttack => ("notif.opt.attack", "Attack sound"),
            R::NotifCommander => ("notif.opt.commander", "Commander sound"),
            R::NotifBuild => ("notif.opt.build", "Build done sound"),
            R::NotifNetwork => ("notif.opt.network", "Network sound"),
            R::ScrollSpeed => ("ui.opt.scroll_speed", "Scroll Speed"),
            R::ZoomSpeed => ("ui.opt.zoom_speed", "Zoom Speed"),
            R::EdgeScroll => ("ui.edge_scroll", "Edge Scroll"),
            R::KeyBindings => ("ui.key_bindings", "Key Bindings"),
            R::CardHotkeys => ("ui.card_hotkeys", "Card Grid Keys"),
            R::FafSmartSelect => ("ui.opt.faf_smart", "FAF Smart Selection"),
            R::FafAllQueues => ("ui.opt.faf_queues", "FAF All Queues on Shift"),
            R::FafReclaimLabels => ("ui.opt.faf_reclaim", "FAF Reclaim Value Labels"),
            R::FafAreaOrders => ("ui.opt.faf_area", "FAF Area Orders"),
            R::FafCopyPaste => ("ui.opt.faf_copy", "FAF Queue Copy/Paste"),
            R::FafOrderFeedback => ("ui.opt.faf_feedback", "FAF Order Sounds"),
            R::Gamepad => ("ui.gamepad", "Gamepad"),
            R::PadDeadzone => ("ui.pad_deadzone", "Stick Deadzone"),
            R::PadSpeed => ("ui.pad_speed", "Gamepad Speed"),
            R::PadInvert => ("ui.pad_invert", "Invert Stick Y"),
            R::PlayerName => ("ui.player_name", "Player Name"),
            R::LastHost => ("ui.default_host", "Default Host"),
            R::Rendezvous => ("ui.opt.rendezvous", "Rendezvous Server"),
            R::ForceRelay => ("ui.opt.force_relay", "Always Use Relay"),
            R::SteamAppId => ("ui.opt.steam_app_id", "Steam App ID"),
            R::ChatFilter => ("ui.opt.chat_filter", "Chat Word Filter"),
            R::Telemetry => ("ui.opt.telemetry", "Anonymous Telemetry"),
            R::TelemetryUrl => ("ui.opt.telemetry_url", "Telemetry Server"),
            R::TelemetryShow => ("ui.opt.telemetry_payload", "Telemetry Payload"),
            R::TelemetryClear => ("ui.opt.telemetry_queue", "Telemetry Queue"),
            R::Colorblind => ("ui.colorblind", "Colour-blind Mode"),
            R::UnitOutline => ("ui.opt.unit_outline", "Unit Outline"),
            R::PanelSymbols => ("ui.opt.panel_symbols", "Symbols instead of unit pictures"),
            R::BattlefieldSymbols => ("ui.opt.battlefield_symbols", "Unit symbols on the battlefield"),
            R::Subtitles => ("ui.subtitles", "Subtitles"),
            R::UiScale => ("ui.ui_scale", "UI Scale"),
            R::MouseSwap => ("ui.mouse_swap", "Swap Mouse Buttons"),
            R::ReducedMotion => ("ui.opt.reduced_motion", "Reduced Motion"),
            R::MenuBackdrop => ("ui.opt.menu_backdrop", "Menu Backdrop"),
            R::UiTheme => ("ui.ui_theme", "UI Theme"),
            R::HudFinish => ("ui.hud_finish", "HUD Finish"),
            R::UiFont => ("ui.ui_font", "Font"),
            R::Language => ("ui.language", "Language"),
            R::DefaultFaction => ("ui.default_faction", "Default Faction"),
            R::RecordReplays => ("ui.opt.record_replays", "Record Replays"),
            R::CrashReports => ("ui.opt.crash_reports", "Crash Reports"),
            R::UpdateCheck => ("ui.opt.update_check", "Check for Updates"),
            R::PatchNotes => ("ui.patch_notes", "Patch Notes"),
            R::Hints => ("ui.opt.hints", "First-Time Hints"),
            R::ResetHints => ("ui.opt.reset_hints", "Hints Already Shown"),
            R::MapsDir => ("ui.opt.maps_dir", "Extra Maps Folder"),
            R::ModsDir => ("ui.opt.mods_dir", "Mods Folder"),
            R::ModManager => ("ui.opt.mod_manager", "Mods"),
            R::SetupWizard => ("ui.fr.run_setup", "Setup Wizard"),
        }
    }

    /// The tab holding the row.
    #[cfg(test)]
    pub fn tab(self) -> OptTab {
        OptTab::ALL.into_iter().find(|t| t.rows().contains(&self)).unwrap_or_default()
    }
}

/// Setting keys some Options row edits (the env-var inventory test checks against it).
#[cfg(test)]
pub fn rows_by_setting_key() -> Vec<&'static str> {
    OptTab::ALL.iter().flat_map(|t| t.rows()).filter_map(|r| r.setting_key()).collect()
}

/// Which screen started a benchmark run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchFor {
    Options,
    FirstRun,
}

/// Phase 265: state of the configured server, shown on the network page
/// next to the raw fields (a word and a state colour, never colour alone).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum NetStatus {
    #[default]
    Idle,
    Checking,
    Online {
        ping_ms: u32,
        compat: String,
    },
    Offline(String),
}

/// Options screen state kept by the menu.
#[derive(Default)]
pub struct OptionsState {
    pub tab: OptTab,
    /// Phase 265: text of the sidebar search field (filters every tab).
    pub search: String,
    /// Phase 265: server state of the configured rendezvous.
    pub net_status: NetStatus,
    /// Phase 265: the one running status probe, if any.
    pub net_probe: Option<std::sync::mpsc::Receiver<(usize, crate::community_servers::Probe)>>,
    /// Phase 265: address the running or last probe was for.
    pub net_probed_addr: String,
    /// A "Detect best settings" run in progress.
    pub bench: Option<(BenchFor, BenchRun)>,
    /// The last finished run (shown on the Detect row and the wizard's hardware page).
    pub last: Option<BenchReport>,
    pub last_err: Option<String>,
    /// The draft was published as the active settings (revert when leaving unsaved).
    pub previewing: bool,
}

impl OptionsState {
    pub fn bench_running(&self) -> bool {
        self.bench.is_some()
    }
}

/// Row geometry of the Options body.
struct OptLayout {
    panel: Rect,
    label_w: f32,
    ctrl_x: f32,
    ctrl_w: f32,
    tag_x: f32,
    top: f32,
    step: f32,
    row_h: f32,
}

impl OptLayout {
    /// Phase 265: width of the Options sidebar (search + tab list).
    const SIDEBAR_W: f32 = 188.0;

    fn new(w: f32, h: f32) -> Self {
        let f = Frame::new(w, h);
        let c = f.content;
        // Phase 265: the tabs live in a sidebar inside the panel, so the
        // panel takes the whole content area.
        let panel = Rect::new(c.x, c.y, c.w, c.h);
        let inner_w = (panel.w - Self::SIDEBAR_W - 48.0).min(1100.0);
        let ix = panel.x + Self::SIDEBAR_W + 24.0 + ((panel.w - Self::SIDEBAR_W - 24.0 - inner_w) * 0.5).max(0.0);
        let label_w = (inner_w * 0.34).clamp(180.0, 320.0);
        let ctrl_w = (inner_w * 0.42).clamp(220.0, 460.0);
        let ctrl_x = ix + label_w + 16.0;
        // Below the panel's 30 px title strip.
        let top = panel.y + 44.0;
        // Phase 94: 16 Graphics rows fit a 720p window with a 26 px pitch.
        let step = ((panel.h - 56.0) / MAX_ROWS as f32).clamp(26.0, 44.0);
        // Phase 170: rows are at least 24 px (touch / pointer target).
        let row_h = (step - 2.0).clamp(24.0, 34.0);
        Self { panel, label_w, ctrl_x, ctrl_w, tag_x: ctrl_x + ctrl_w + 14.0, top, step, row_h }
    }

    fn row_rect(&self, i: usize) -> Rect {
        Rect::new(self.ctrl_x, self.top + i as f32 * self.step, self.ctrl_w, self.row_h)
    }

    /// Phase 265: the search field at the top of the sidebar.
    fn search_rect(&self) -> Rect {
        Rect::new(self.panel.x + 12.0, self.panel.y + 44.0, Self::SIDEBAR_W - 24.0, 28.0)
    }

    /// Phase 265: one tab row in the sidebar (below the search field).
    fn tab_rect(&self, i: usize) -> Rect {
        Rect::new(self.panel.x + 12.0, self.panel.y + 84.0 + i as f32 * 36.0, Self::SIDEBAR_W - 24.0, 32.0)
    }
}

impl MenuState {
    /// The action a row's widget carries.
    fn opt_action(row: OptRow) -> Action {
        match row.kind() {
            RowKind::Text(f) => Action::Focus(f),
            _ if row == OptRow::SetupWizard => Action::RunFirstRun,
            _ => Action::Opt(row),
        }
    }

    /// Phase 265: the tabs as rows in the sidebar (it was a top tab bar).
    fn opt_tab_rects(_fonts: &Fonts, w: f32, h: f32, _lang: &str) -> Vec<(Rect, OptTab)> {
        let l = OptLayout::new(w, h);
        OptTab::ALL.iter().enumerate().map(|(i, t)| (l.tab_rect(i), *t)).collect()
    }

    /// Phase 265: rows shown now — the tab's rows, or every tab's rows
    /// whose label or settings key matches the sidebar search.
    pub(super) fn options_visible_rows(&self) -> Vec<OptRow> {
        let q = self.options.search.trim().to_lowercase();
        if q.is_empty() {
            return self.options.tab.rows().to_vec();
        }
        let lang = self.preview_lang();
        OptTab::ALL
            .iter()
            .flat_map(|t| t.rows())
            .copied()
            .filter(|r| {
                let (k, fb) = r.label_key();
                crate::loc::tr_lang(&lang, k, fb).to_lowercase().contains(&q)
                    || fb.to_lowercase().contains(&q)
                    || r.setting_key().is_some_and(|s| s.to_lowercase().contains(&q))
            })
            .take(MAX_ROWS)
            .collect()
    }

    pub(super) fn options_widgets(&self, w: f32, h: f32) -> Vec<(Rect, Action)> {
        let f = Frame::new(w, h);
        let l = OptLayout::new(w, h);
        let mut out: Vec<(Rect, Action)> = vec![(l.search_rect(), Action::Focus(FocusField::OptSearch))];
        out.extend(
            Self::opt_tab_rects(&self.fonts, w, h, &self.preview_lang())
                .into_iter()
                .map(|(r, t)| (r, Action::OptTab(t))),
        );
        for (i, row) in self.options_visible_rows().iter().enumerate() {
            out.push((l.row_rect(i), Self::opt_action(*row)));
        }
        out.extend([
            (f.footer_button(0, false, 160.0), Action::BackToMain),
            (f.footer_button(1, false, 160.0), Action::ResetOptions),
            (f.footer_button(0, true, 220.0), Action::SaveOptions),
        ]);
        out
    }

    /// Row of an Options widget action.
    pub(super) fn row_of(act: Action) -> Option<OptRow> {
        match act {
            Action::Opt(r) => Some(r),
            Action::RunFirstRun => Some(OptRow::SetupWizard),
            Action::Focus(f) => OptTab::ALL
                .iter()
                .flat_map(|t| t.rows())
                .copied()
                .find(|r| matches!(r.kind(), RowKind::Text(ff) if ff == f)),
            _ => None,
        }
    }

    /// Current value of a slider row.
    fn slider_value(&self, row: OptRow) -> u16 {
        let d = &self.draft;
        match row {
            OptRow::Gamma => d.gamma_x100,
            OptRow::EffectDensity => d.effect_density,
            OptRow::LodDetail => d.lod_detail,
            OptRow::Master => d.master_volume.into(),
            OptRow::Music => d.music_volume.into(),
            OptRow::Sfx => d.sfx_volume.into(),
            OptRow::Voice => d.voice_volume.into(),
            OptRow::Ambient => d.ambient_volume.into(),
            OptRow::UiSound => d.ui_volume.into(),
            OptRow::ScrollSpeed => d.scroll_speed,
            OptRow::ZoomSpeed => d.zoom_speed,
            OptRow::PadDeadzone => d.pad_deadzone.into(),
            OptRow::PadSpeed => d.pad_speed,
            _ => 0,
        }
    }

    fn set_slider_value(&mut self, row: OptRow, v: u16) {
        let d = &mut self.draft;
        let pct = |v: u16| v.min(100) as u8;
        match row {
            OptRow::Gamma => d.gamma_x100 = v,
            OptRow::EffectDensity => d.effect_density = v,
            OptRow::LodDetail => d.lod_detail = v,
            OptRow::Master => d.master_volume = pct(v),
            OptRow::Music => d.music_volume = pct(v),
            OptRow::Sfx => d.sfx_volume = pct(v),
            OptRow::Voice => d.voice_volume = pct(v),
            OptRow::Ambient => d.ambient_volume = pct(v),
            OptRow::UiSound => d.ui_volume = pct(v),
            OptRow::ScrollSpeed => d.scroll_speed = v,
            OptRow::ZoomSpeed => d.zoom_speed = v,
            OptRow::PadDeadzone => d.pad_deadzone = v.min(u16::from(settings::PAD_DEADZONE_MAX)) as u8,
            OptRow::PadSpeed => d.pad_speed = v,
            _ => {}
        }
    }

    /// Phase 168: keyboard step on a focused slider row (`dir` -1 / +1, a twentieth of the
    /// range, at least the row's step). `false` for other rows.
    pub(super) fn options_slider_step(&mut self, row: OptRow, dir: i32) -> bool {
        let RowKind::Slider(lo, hi, step) = row.kind() else { return false };
        let big = ((hi - lo) / 20).max(step).max(1);
        let big = big.div_ceil(step) * step;
        let v = i32::from(self.slider_value(row)) + dir * i32::from(big);
        self.set_slider_value(row, v.clamp(i32::from(lo), i32::from(hi)) as u16);
        self.option_changed(row);
        true
    }

    /// Phase 170: a number typed on a slider (clamped to the row's range, snapped to its step).
    pub(super) fn set_slider_number(&mut self, row: OptRow, v: u32) {
        let RowKind::Slider(lo, hi, step) = row.kind() else { return };
        let v = v.clamp(u32::from(lo), u32::from(hi)) as u16;
        let step = step.max(1);
        let v = (lo + (v - lo + step / 2) / step * step).min(hi);
        self.set_slider_value(row, v);
        self.option_changed(row);
    }

    /// Slider value at pointer `px` over the row widget `r` (snapped to the row's step).
    fn slider_at(row: OptRow, r: Rect, px: f32) -> Option<u16> {
        let RowKind::Slider(lo, hi, step) = row.kind() else { return None };
        let track_w = (r.w - 64.0).max(20.0);
        let frac = ((px - r.x) / track_w).clamp(0.0, 1.0);
        let raw = f32::from(lo) + frac * f32::from(hi - lo);
        let snapped = ((raw / f32::from(step)).round() * f32::from(step)) as u16;
        Some(snapped.clamp(lo, hi))
    }

    /// Text shown on a slider.
    fn slider_text(&self, row: OptRow) -> String {
        let v = self.slider_value(row);
        match row {
            OptRow::Gamma => settings::format_gamma_x100(v),
            _ => format!("{v}%"),
        }
    }

    /// Click on an Options row.
    pub(super) fn options_click(&mut self, act: Action, rect: Rect, px: f32) -> MenuEvent {
        match act {
            Action::OptTab(t) => {
                self.options.tab = t;
                self.focus = FocusField::None;
                return MenuEvent::None;
            }
            Action::Opt(row) => {
                if let RowKind::Slider(..) = row.kind() {
                    if let Some(v) = Self::slider_at(row, rect, px) {
                        self.set_slider_value(row, v);
                    }
                } else if let Some(ev) = self.option_activate(row) {
                    return ev;
                }
                self.option_changed(row);
            }
            _ => {}
        }
        MenuEvent::None
    }

    /// Toggles / cycles / presses a non-slider row. `Some(event)` = handled, no live publish.
    fn option_activate(&mut self, row: OptRow) -> Option<MenuEvent> {
        let d = &mut self.draft;
        match row {
            OptRow::Fullscreen => d.fullscreen = !d.fullscreen,
            OptRow::Vsync => d.vsync = !d.vsync,
            OptRow::Bloom => d.bloom = !d.bloom,
            OptRow::PerfOverlay => d.perf_overlay = !d.perf_overlay,
            OptRow::LowEnd => d.low_end = !d.low_end,
            OptRow::RenderScale => d.render_scale = d.render_scale.next_preset(),
            OptRow::BatteryCap => {
                let caps = settings::BATTERY_CAPS;
                let i = caps.iter().position(|c| *c == d.battery_fps_cap).map_or(0, |i| i + 1);
                d.battery_fps_cap = caps[i % caps.len()];
            }
            OptRow::EdgeScroll => d.edge_scroll = !d.edge_scroll,
            OptRow::CardHotkeys => d.card_hotkeys = !d.card_hotkeys,
            OptRow::Gamepad => d.gamepad = !d.gamepad,
            OptRow::PadInvert => d.pad_invert_y = !d.pad_invert_y,
            OptRow::ForceRelay => d.force_relay = !d.force_relay,
            OptRow::SteamAppId => d.steam_app_id = crate::steam_net::next_app_id_choice(d.steam_app_id),
            OptRow::ChatFilter => d.chat_filter = !d.chat_filter,
            OptRow::Telemetry => d.telemetry = !d.telemetry,
            OptRow::TelemetryShow => {
                self.open_telemetry_payload_dialog();
                return Some(MenuEvent::None);
            }
            OptRow::TelemetryClear => {
                self.clear_telemetry_queue_action();
                return Some(MenuEvent::None);
            }
            OptRow::Colorblind => d.colorblind = !d.colorblind,
            OptRow::UnitOutline => d.unit_outline = !d.unit_outline,
            OptRow::PanelSymbols => d.panel_symbols = !d.panel_symbols,
            OptRow::BattlefieldSymbols => d.battlefield_symbols = !d.battlefield_symbols,
            OptRow::Subtitles => d.subtitles = !d.subtitles,
            OptRow::MouseSwap => d.mouse_swap = !d.mouse_swap,
            OptRow::ReducedMotion => d.reduced_motion = !d.reduced_motion,
            OptRow::NotifAsk => d.notif_sound_ask = !d.notif_sound_ask,
            OptRow::NotifGift => d.notif_sound_gift = !d.notif_sound_gift,
            OptRow::NotifAttack => d.notif_sound_attack = !d.notif_sound_attack,
            OptRow::NotifCommander => d.notif_sound_commander = !d.notif_sound_commander,
            OptRow::NotifBuild => d.notif_sound_build = !d.notif_sound_build,
            OptRow::NotifNetwork => d.notif_sound_network = !d.notif_sound_network,
            OptRow::MenuBackdrop => {
                let all = settings::MenuBackdrop::ALL;
                let i = all.iter().position(|b| *b == d.menu_backdrop).unwrap_or(0);
                d.menu_backdrop = all[(i + 1) % all.len()];
            }
            OptRow::RecordReplays => d.record_replays = !d.record_replays,
            OptRow::CrashReports => d.crash_reports = !d.crash_reports,
            OptRow::UpdateCheck => d.update_check = !d.update_check,
            OptRow::Hints => d.hints = !d.hints,
            OptRow::ResetHints => {
                d.hints = true;
                d.hints_seen.clear();
            }
            OptRow::Preset => {
                let next = GraphicsPreset::matching(d).map_or(GraphicsPreset::Low, GraphicsPreset::next);
                next.apply(d);
            }
            OptRow::Resolution => {
                let i = RESOLUTIONS.iter().position(|r| *r == d.resolution).unwrap_or(0);
                d.resolution = RESOLUTIONS[(i + 1) % RESOLUTIONS.len()];
            }
            OptRow::Shadows => {
                let i = ShadowQuality::ALL.iter().position(|q| *q == d.shadow_quality).unwrap_or(0);
                d.shadow_quality = ShadowQuality::ALL[(i + 1) % ShadowQuality::ALL.len()];
            }
            OptRow::Water => {
                let i = WaterQuality::ALL.iter().position(|q| *q == d.water_quality).unwrap_or(0);
                d.water_quality = WaterQuality::ALL[(i + 1) % WaterQuality::ALL.len()];
            }
            OptRow::Aa => {
                let i = settings::AaMode::ALL.iter().position(|m| *m == d.aa).unwrap_or(0);
                d.aa = settings::AaMode::ALL[(i + 1) % settings::AaMode::ALL.len()];
            }
            OptRow::UiScale => d.ui_scale = d.ui_scale.next_preset(),
            OptRow::UiTheme => {
                let i = UiTheme::ALL.iter().position(|t| *t == d.ui_theme).unwrap_or(0);
                d.ui_theme = UiTheme::ALL[(i + 1) % UiTheme::ALL.len()];
            }
            OptRow::HudFinish => {
                let i = settings::HudFinish::ALL.iter().position(|t| *t == d.hud_finish).unwrap_or(0);
                d.hud_finish = settings::HudFinish::ALL[(i + 1) % settings::HudFinish::ALL.len()];
            }
            OptRow::UiFont => {
                let i = settings::UiFont::ALL.iter().position(|t| *t == d.ui_font).unwrap_or(0);
                d.ui_font = settings::UiFont::ALL[(i + 1) % settings::UiFont::ALL.len()];
            }
            OptRow::Language => {
                let langs = crate::loc::available_languages();
                let i = langs.iter().position(|(c, _)| c == &d.language).unwrap_or(0);
                d.language = langs[(i + 1) % langs.len()].0.clone();
            }
            OptRow::DefaultFaction => d.default_faction = (d.default_faction + 1) % FACTIONS.len(),
            OptRow::Detect => {
                self.start_bench(BenchFor::Options);
                return Some(MenuEvent::None);
            }
            OptRow::KeyBindings => {
                self.navigate(ScreenId::Keys);
                return Some(MenuEvent::None);
            }
            OptRow::ModManager => {
                self.navigate(ScreenId::Mods);
                return Some(MenuEvent::None);
            }
            OptRow::PatchNotes => {
                self.navigate(ScreenId::PatchNotes);
                return Some(MenuEvent::None);
            }
            _ => return Some(MenuEvent::None),
        }
        None
    }

    /// After a draft change: live preview and a status line saying when it takes effect.
    pub(super) fn option_changed(&mut self, row: OptRow) {
        self.publish_preview();
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let (k, fb) = row.label_key();
        let what = tr(k, fb);
        let when = match row.apply() {
            Apply::Live => tr("ui.opt.status_live", "applied - SAVE & APPLY keeps it"),
            Apply::NextMatch => tr("ui.opt.status_next_match", "applies from the next match - SAVE & APPLY keeps it"),
            Apply::OnSave => tr("ui.opt.status_on_save", "applies when you click SAVE & APPLY"),
        };
        self.set_status(format!("{what}: {when}"), false);
    }

    /// Live preview: the draft becomes the active settings (menu scale, theme, palette, ...).
    pub(super) fn publish_preview(&mut self) {
        self.options.previewing = true;
        #[cfg(not(test))]
        {
            settings::set_active(Some(self.draft.clone()));
            crate::loc::set_language(&self.draft.language);
        }
    }

    /// Leaving Options without saving: the saved settings are active again.
    pub(super) fn revert_preview(&mut self) {
        let was_previewing = std::mem::take(&mut self.options.previewing);
        #[cfg(not(test))]
        if was_previewing {
            settings::set_active(Some(self.settings.clone()));
            crate::loc::set_language(&self.settings.language);
        }
        let _ = was_previewing;
    }

    // ---- benchmark --------------------------------------------------------------------

    /// Starts "Detect best settings" (no-op while one runs). Unit tests and snapshots never
    /// run the real benchmark.
    pub(super) fn start_bench(&mut self, target: BenchFor) {
        if self.options.bench_running() {
            return;
        }
        self.options.last_err = None;
        if cfg!(test) || self.snapshot_mode {
            return;
        }
        let base = if target == BenchFor::Options { self.draft.clone() } else { self.settings.clone() };
        let size = base.resolution;
        let game_dir = crate::install_check::diagnose(&self.game_dir).ok().then(|| self.game_dir.clone());
        self.options.bench = Some((target, BenchRun::spawn(game_dir, base, size)));
        let lang = self.preview_lang();
        self.set_status(
            crate::loc::tr_lang(&lang, "ui.opt.status_testing", "Testing graphics performance (about 10 seconds)..."),
            false,
        );
    }

    /// Polls a running benchmark; true when something changed (redraw).
    pub(super) fn poll_bench(&mut self) -> bool {
        let Some((target, run)) = self.options.bench.as_ref() else { return false };
        let target = *target;
        let Some(res) = run.take_result() else { return true };
        self.options.bench = None;
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        match res {
            Ok(rep) => {
                let summary = rep.summary(&lang);
                let label = rep.preset.label(&lang);
                match target {
                    BenchFor::Options => {
                        rep.preset.apply(&mut self.draft);
                        self.publish_preview();
                        if self.screen == ScreenId::Options {
                            let msg = tr("ui.opt.detected", "Detected {p} ({t}) - SAVE & APPLY keeps it")
                                .replace("{p}", &label)
                                .replace("{t}", &summary);
                            self.set_status(msg, false);
                        }
                    }
                    BenchFor::FirstRun => {
                        self.first_run.recommended = rep.preset;
                        self.first_run.measured = true;
                        if !self.first_run.preset_touched {
                            self.first_run.preset = rep.preset;
                        }
                    }
                }
                self.options.last = Some(rep);
            }
            Err(e) => {
                if target == BenchFor::Options && self.screen == ScreenId::Options {
                    self.set_status(format!("{}: {e}", tr("ui.opt.detect_failed", "Detection failed")), true);
                }
                self.options.last_err = Some(e);
            }
        }
        true
    }

    /// `TESTING HIGH... 4 s` while a run is going, else `None`.
    pub(super) fn bench_progress_text(&self, lang: &str) -> Option<String> {
        let (_, run) = self.options.bench.as_ref()?;
        let p = run.snapshot();
        let secs = p.started.map_or(0, |t| t.elapsed().as_secs());
        let tier = p.tier.map_or_else(|| crate::loc::tr_lang(lang, "ui.opt.loading", "LOADING"), |t| t.label(lang));
        Some(
            crate::loc::tr_lang(lang, "ui.opt.testing", "TESTING {p}... {s} s")
                .replace("{p}", &tier)
                .replace("{s}", &secs.to_string()),
        )
    }

    // ---- drawing ------------------------------------------------------------------------

    pub(super) fn draw_options(&self, c: &mut Canvas) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let f = Frame::new(c.w, c.h);
        let path_lbl =
            self.settings_file.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "settings.ini".to_string());
        c.chrome(&f, &tr("ui.options", "OPTIONS"), &path_lbl);
        let l = OptLayout::new(c.w, c.h);
        let tab = self.options.tab;
        let (tk, tfb) = tab.label_key();
        c.titled_panel(l.panel, &tr(tk, tfb));

        // Phase 265: sidebar — search field on top, the tabs as a list
        // below it (same list pattern as the lobby and browser screens).
        {
            let sr = l.search_rect();
            let st = WState { hover: c.is_hover(sr), ..Default::default() };
            let search = self.options.search.clone();
            self.field(c, sr, &search, FocusField::OptSearch, &tr("ui.opt.search", "Search settings"), st);
            for (r, t) in Self::opt_tab_rects(c.fonts, c.w, c.h, &lang) {
                let on = t == tab && self.options.search.trim().is_empty();
                c.list_row(r, on, c.is_hover(r));
                let (k, fb) = t.label_key();
                c.text_in(
                    Rect::new(r.x + 10.0, r.y, r.w - 16.0, r.h),
                    bold(crate::clean_tokens::PX_BODY),
                    &tr(k, fb),
                    if on { theme::TEXT } else { theme::DIM },
                    Align::Left,
                );
            }
            if !self.options.search.trim().is_empty() && self.options_visible_rows().is_empty() {
                let r = l.row_rect(0);
                c.text_in(
                    Rect::new(l.ctrl_x - l.label_w - 16.0, r.y, l.label_w + l.ctrl_w, r.h),
                    body(crate::clean_tokens::PX_BODY),
                    &tr("ui.opt.search_none", "No settings match"),
                    theme::DIM,
                    Align::Left,
                );
            }
        }
        for (r, act) in self.options_widgets(c.w, c.h) {
            let st = WState { hover: c.is_hover(r), ..Default::default() };
            if let Action::OptTab(_) = act {
                continue;
            }
            match act {
                Action::BackToMain => c.button(r, &tr("ui.back", "BACK"), st),
                Action::ResetOptions => c.button(r, &tr("ui.defaults", "DEFAULTS"), st),
                Action::SaveOptions => {
                    c.button(r, &tr("ui.save_apply", "SAVE & APPLY"), WState { primary: true, ..st })
                }
                _ => {}
            }
            let Some(row) = Self::row_of(act) else { continue };
            let (k, fb) = row.label_key();
            // Phase 176: a long label wraps onto two lines instead of being shortened.
            let lr = Rect::new(r.x - l.label_w - 16.0, r.y, l.label_w - 8.0, r.h);
            c.text_in_2lines(lr, bold(crate::clean_tokens::PX_BODY), &tr(k, fb), theme::DIM, Align::Left);
            self.draw_row(c, row, r, st, &lang);
            // An environment variable wins over the row (it is shown, not hidden); else when
            // the change takes effect (rows that are not live in the menu).
            let env = row.setting_key().and_then(crate::env_vars::overriding);
            let tag = match (env, row.apply()) {
                (Some(var), _) => Some(format!("{}: {var}", tr("ui.opt.env_override", "SET BY"))),
                (None, Apply::Live) => None,
                (None, Apply::NextMatch) => Some(tr("ui.opt.next_match", "NEXT MATCH")),
                (None, Apply::OnSave) => Some(tr("ui.opt.on_save", "ON SAVE")),
            };
            if let Some(tag) = tag
                && l.tag_x + 60.0 < l.panel.right() - 12.0
            {
                let tw =
                    (c.measure(bold(crate::clean_tokens::PX_BODY), &tag) + 14.0).min(l.panel.right() - 12.0 - l.tag_x);
                let tr_ = Rect::new(l.tag_x, r.y + (r.h - 20.0) * 0.5, tw, 20.0);
                c.rect(tr_, crate::clean_tokens::with_alpha(crate::clean_tokens::WARN, 0.07));
                let tag = c.fonts.fit(bold(crate::clean_tokens::PX_BODY), &tag, tw - 6.0);
                c.text_in(tr_, bold(crate::clean_tokens::PX_BODY), &tag, theme::GOLD, Align::Center);
            }
        }

        if tab == OptTab::Controls {
            self.draw_mouse_legend(c, &l);
        }
        if tab == OptTab::Network {
            self.draw_net_status(c, &l, &lang);
            self.draw_telemetry_note(c, &l, &lang);
        }
        if tab == OptTab::About {
            self.draw_about(
                c,
                Rect::new(
                    l.ctrl_x - l.label_w - 16.0,
                    l.top,
                    l.label_w + 16.0 + l.ctrl_w,
                    l.panel.bottom() - l.top - 12.0,
                ),
                &lang,
            );
        }
        c.footer_status(&f, &self.status, if self.status_err { theme::bad() } else { theme::good() });
    }

    fn draw_row(&self, c: &mut Canvas, row: OptRow, r: Rect, st: WState, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let d = &self.draft;
        let toggle = |row: OptRow| match row {
            OptRow::Fullscreen => d.fullscreen,
            OptRow::Vsync => d.vsync,
            OptRow::Bloom => d.bloom,
            OptRow::PerfOverlay => d.perf_overlay,
            OptRow::LowEnd => d.low_end,
            OptRow::EdgeScroll => d.edge_scroll,
            OptRow::CardHotkeys => d.card_hotkeys,
            OptRow::Gamepad => d.gamepad,
            OptRow::PadInvert => d.pad_invert_y,
            OptRow::ForceRelay => d.force_relay,
            OptRow::ChatFilter => d.chat_filter,
            OptRow::Telemetry => d.telemetry,
            OptRow::Colorblind => d.colorblind,
            OptRow::UnitOutline => d.unit_outline,
            OptRow::PanelSymbols => d.panel_symbols,
            OptRow::BattlefieldSymbols => d.battlefield_symbols,
            OptRow::Subtitles => d.subtitles,
            OptRow::MouseSwap => d.mouse_swap,
            OptRow::ReducedMotion => d.reduced_motion,
            OptRow::RecordReplays => d.record_replays,
            OptRow::CrashReports => d.crash_reports,
            OptRow::UpdateCheck => d.update_check,
            OptRow::Hints => d.hints,
            OptRow::NotifAsk => d.notif_sound_ask,
            OptRow::NotifGift => d.notif_sound_gift,
            OptRow::NotifAttack => d.notif_sound_attack,
            OptRow::NotifCommander => d.notif_sound_commander,
            OptRow::NotifBuild => d.notif_sound_build,
            OptRow::NotifNetwork => d.notif_sound_network,
            _ => false,
        };
        match row.kind() {
            RowKind::Toggle => c.toggle(r, toggle(row), st),
            RowKind::Slider(lo, hi, _) => {
                let v = self.slider_value(row);
                let frac = f32::from(v.saturating_sub(lo)) / f32::from((hi - lo).max(1));
                let entry = self.kit.num_entry.as_ref().filter(|(n, _, _)| *n == row).map(|(_, t, e)| (t.as_str(), e));
                c.slider_entry(r, frac.clamp(0.0, 1.0), &self.slider_text(row), entry, st);
            }
            RowKind::Cycle => {
                let quality = |k: &str| match k {
                    "off" => tr("ui.off", "OFF"),
                    "low" => tr("ui.fr.preset_low", "LOW"),
                    _ => tr("ui.fr.preset_high", "HIGH"),
                };
                let txt = match row {
                    OptRow::Preset => match GraphicsPreset::matching(d) {
                        Some(p) => p.label(lang),
                        None => tr("ui.opt.custom", "CUSTOM"),
                    },
                    OptRow::Resolution => format!("{}x{}", d.resolution.0, d.resolution.1),
                    OptRow::Shadows => quality(d.shadow_quality.key()),
                    OptRow::Water => quality(d.water_quality.key()),
                    OptRow::Aa => match d.aa {
                        settings::AaMode::Off => tr("ui.off", "OFF"),
                        a => a.label().to_string(),
                    },
                    OptRow::RenderScale => match d.render_scale {
                        settings::RenderScale::Auto => tr("ui.opt.render_scale_auto", "AUTO (DYNAMIC)"),
                        p => p.label(),
                    },
                    OptRow::BatteryCap => match d.battery_fps_cap {
                        0 => tr("ui.off", "OFF"),
                        c => format!("{c} FPS"),
                    },
                    OptRow::SteamAppId => match d.steam_app_id {
                        0 => tr("ui.off", "OFF"),
                        crate::steam_net::DEFAULT_APP_ID => {
                            format!("480 ({})", tr("ui.opt.steam_test_app", "SPACEWAR TEST APP"))
                        }
                        id => id.to_string(),
                    },
                    OptRow::UiTheme => match d.ui_theme {
                        settings::UiTheme::Modern => tr("ui.opt.theme_modern", "MODERN"),
                        settings::UiTheme::Classic => tr("ui.opt.theme_classic", "CLASSIC"),
                    },
                    OptRow::HudFinish => match d.hud_finish {
                        settings::HudFinish::Solid => tr("ui.opt.finish_solid", "SOLID"),
                        settings::HudFinish::LiquidGlass => tr("ui.opt.finish_glass", "LIQUID GLASS"),
                        settings::HudFinish::FrostedIce => tr("ui.opt.finish_frost", "FROSTED ICE"),
                        settings::HudFinish::Clean => tr("ui.opt.finish_clean", "CLEAN"),
                    },
                    OptRow::UiFont => match d.ui_font {
                        settings::UiFont::Noto => tr("ui.opt.font_noto", "NOTO SANS"),
                        settings::UiFont::Fa => tr("ui.opt.font_fa", "FA FONTS"),
                    },
                    OptRow::MenuBackdrop => super::shell::backdrop_label(d.menu_backdrop, lang),
                    OptRow::Language => crate::loc::language_display_name(lang),
                    OptRow::DefaultFaction => faction_label(d.default_faction),
                    OptRow::UiScale => {
                        // The scale `auto` picks for this window (physical size = logical × scale).
                        let eff = settings::effective_ui_scale(
                            d.ui_scale,
                            (c.w * c.scale).round() as u32,
                            (c.h * c.scale).round() as u32,
                            settings::ui_dpi(),
                        );
                        match d.ui_scale {
                            settings::UiScale::Auto | settings::UiScale::Handheld => {
                                tr("ui.opt.scale_effective", "{s} ({p}%)")
                                    .replace("{s}", &d.ui_scale.label())
                                    .replace("{p}", &format!("{:.0}", eff * 100.0))
                            }
                            p => p.label(),
                        }
                    }
                    _ => String::new(),
                };
                // Phase 170: more than three values open a dropdown.
                if self.option_values(row).is_some() {
                    c.dropdown(r, &txt, self.dropdown_open(Action::Opt(row)), st);
                } else {
                    let n = match row {
                        OptRow::SteamAppId | OptRow::UiTheme => 2,
                        _ => 3,
                    };
                    c.cycler(r, &txt, n, st);
                }
            }
            RowKind::Text(field) => {
                let (text, placeholder) = match row {
                    OptRow::PlayerName => (&d.player_name, "Commander".to_string()),
                    OptRow::LastHost => (&d.last_host, "127.0.0.1:15000".to_string()),
                    OptRow::Rendezvous => (&d.rendezvous_server, crate::rendezvous::DEFAULT_ADDR.to_string()),
                    OptRow::TelemetryUrl => (&d.telemetry_url, tr("ui.opt.telemetry_url_hint", "(none - off)")),
                    OptRow::MapsDir => (&d.maps_dir, tr("ui.opt.default_folder", "(default)")),
                    _ => (&d.mods_dir, crate::mods::default_mods_dir().display().to_string()),
                };
                self.field(c, r, text, field, &placeholder, st);
            }
            RowKind::Button => {
                let txt = match row {
                    OptRow::Detect => self
                        .bench_progress_text(lang)
                        .unwrap_or_else(|| tr("ui.opt.detect_btn", "DETECT BEST SETTINGS")),
                    OptRow::KeyBindings => {
                        let n = d.keys.conflicts().len();
                        let edit = tr("ui.edit_keys", "EDIT KEYS");
                        if n > 0 {
                            format!("{edit} ({n} {})", tr("ui.conflicts", "CONFLICTS"))
                        } else if d.keys.is_default() {
                            format!("{edit} ({})", tr("ui.keys_default", "DEFAULT"))
                        } else {
                            format!("{edit} ({})", tr("ui.keys_custom", "CUSTOM"))
                        }
                    }
                    OptRow::ModManager => {
                        format!("{} ({})", tr("ui.opt.open_mods", "MOD MANAGER"), d.mods.len())
                    }
                    OptRow::SetupWizard => tr("ui.fr.run", "RUN SETUP"),
                    OptRow::PatchNotes => tr("ui.patch_notes_open", "VIEW PATCH NOTES"),
                    OptRow::ResetHints => tr("ui.opt.reset_hints_btn", "SHOW AGAIN ({n} SHOWN)")
                        .replace("{n}", &crate::hints::parse_seen(&d.hints_seen).len().to_string()),
                    OptRow::TelemetryShow => tr("ui.opt.telemetry_show_btn", "SHOW PAYLOAD"),
                    OptRow::TelemetryClear => tr("ui.opt.telemetry_clear_btn", "DELETE QUEUE ({n})")
                        .replace("{n}", &self.telemetry_local_count().to_string()),
                    _ => String::new(),
                };
                let running = row == OptRow::Detect && self.options.bench_running();
                c.button(r, &txt, WState { active: running, ..st });
            }
        }
    }

    /// Mouse legend under the Controls rows when there is room (keys: see EDIT KEYS).
    fn draw_mouse_legend(&self, c: &mut Canvas, l: &OptLayout) {
        let n = OptTab::Controls.rows().len();
        let x = l.ctrl_x - l.label_w - 16.0;
        let y0 = l.top + l.step * n as f32 + 14.0;
        if y0 + 20.0 < l.panel.bottom() - 8.0 {
            c.text(x, y0, bold(crate::clean_tokens::PX_BODY), &crate::loc::tr("ui.opt.mouse", "MOUSE"), theme::GOLD);
        }
        let binds = [
            crate::loc::tr("ui.opt.mouse1", "LMB / Box : Select units   Dbl-click : Select same type"),
            crate::loc::tr("ui.opt.mouse2", "RMB / Drag : Order / Formation   Ctrl+RMB drag : Area"),
            crate::loc::tr("ui.opt.mouse3", "Card: LMB queue/place, Shift x5, RMB remove one"),
            crate::loc::tr("ui.opt.mouse4", "Alt+LMB : Alert ping   Alt+Shift+LMB : Attack ping"),
            crate::loc::tr("ui.opt.mouse5", "Alt+RMB : Move ping   Edge of screen : Scroll"),
        ];
        for (i, line) in binds.iter().enumerate() {
            let y = y0 + 24.0 + i as f32 * 22.0;
            if y + 20.0 < l.panel.bottom() - 8.0 {
                c.text(x, y, body(crate::clean_tokens::PX_BODY), line.as_str(), theme::TEXT);
            }
        }
    }

    /// Phase 117: local queued summaries + pending crash signatures (`0` in snapshot/audit mode
    /// so rendered snapshots never depend on local disk contents).
    pub(super) fn telemetry_local_count(&self) -> usize {
        if self.snapshot_mode {
            return 0;
        }
        let dir = crate::telemetry::default_dir();
        crate::telemetry::queue_len(&dir) + crate::telemetry::peek_pending_crashes(&dir).len()
    }

    fn open_telemetry_payload_dialog(&mut self) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        let dir = crate::telemetry::default_dir();
        let queued = if self.snapshot_mode { Vec::new() } else { crate::telemetry::list_queue(&dir) };
        let body = if let Some((_, raw)) = queued.first() {
            let shown = crate::telemetry::validate_payload_json(raw)
                .map(|p| p.to_dialog_text())
                .unwrap_or_else(|_| raw.clone());
            let head = tr("ui.opt.telemetry_dlg_queued", "Queued summary (1 of {n}) - exact JSON:")
                .replace("{n}", &queued.len().to_string());
            format!("{head}\n{shown}")
        } else {
            let hw = (!cfg!(test) && !self.snapshot_mode).then(crate::first_run::probe_hardware);
            let payload = crate::telemetry::preview_payload(&self.draft, &dir, hw.as_ref());
            let head = tr("ui.opt.telemetry_dlg_preview", "Preview (nothing queued, nothing sent) - exact JSON:");
            format!("{head}\n{}", payload.to_dialog_text())
        };
        let title = tr("ui.opt.telemetry_dlg_title", "TELEMETRY PAYLOAD (SCHEMA V1)");
        let close = tr("ui.close", "CLOSE");
        self.kit.dialog =
            Some((crate::ui_kit::Dialog::info(&title, &body, &close), Action::Opt(OptRow::TelemetryShow)));
        self.kit.dialog_focus = 0;
    }

    fn clear_telemetry_queue_action(&mut self) {
        let lang = self.preview_lang();
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(&lang, k, fb);
        if self.snapshot_mode {
            return;
        }
        let dir = crate::telemetry::default_dir();
        match crate::telemetry::clear_queue(&dir) {
            Ok(0) => {
                let msg = tr("ui.opt.telemetry_empty", "Telemetry queue is already empty");
                self.set_status(msg, false);
            }
            Ok(n) => {
                let msg = tr("ui.opt.telemetry_cleared", "Deleted {n} queued telemetry item(s)")
                    .replace("{n}", &n.to_string());
                crate::ui_kit::toast(&msg, crate::ui_kit::ToastKind::Good);
                self.set_status(msg, false);
            }
            Err(e) => {
                self.set_status(e, true);
            }
        }
    }

    /// Plain-language disclosure under the Network tab rows explaining exactly what telemetry
    /// sends (and never sends).
    fn draw_telemetry_note(&self, c: &mut Canvas, l: &OptLayout, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let n = OptTab::Network.rows().len();
        let x = l.ctrl_x - l.label_w - 16.0;
        let w = (l.panel.right() - 16.0 - x).max(200.0);
        // Phase 265: below the server state line.
        let y0 = l.top + l.step * n as f32 + 38.0;
        if y0 + 20.0 < l.panel.bottom() - 8.0 {
            c.text(
                x,
                y0,
                bold(crate::clean_tokens::PX_BODY),
                &tr("ui.opt.telemetry_note_title", "Telemetry and privacy"),
                theme::GOLD,
            );
        }
        let body_y = y0 + 22.0;
        let avail_h = l.panel.bottom() - 8.0 - body_y;
        if avail_h >= 20.0 {
            let note = tr(
                "ui.opt.telemetry_note_body",
                "Off by default. Sends only frame-time percentiles, GPU model, preset, OS/arch, build version and anonymized crash signatures to your chosen server. Never sends names, IDs, IPs, paths, replays or chat.",
            );
            c.text_wrapped(Rect::new(x, body_y, w, avail_h), body(crate::clean_tokens::PX_BODY), &note, theme::TEXT);
        }
    }

    /// Phase 265: starts the one status probe of the configured server
    /// (network page only; never in snapshots or tests, so no traffic
    /// there). A changed address starts a fresh probe.
    pub(super) fn poll_net_status(&mut self) -> bool {
        if self.screen != ScreenId::Options || self.options.tab != OptTab::Network || self.snapshot_mode || cfg!(test) {
            return false;
        }
        if let Some(rx) = &self.options.net_probe {
            match rx.try_recv() {
                Ok((_, p)) => {
                    self.options.net_probe = None;
                    self.options.net_status = match p {
                        crate::community_servers::Probe::Online { ping_ms, .. } => {
                            NetStatus::Online { ping_ms, compat: String::new() }
                        }
                        crate::community_servers::Probe::OnlineCompat { ping_ms, compat, .. } => {
                            NetStatus::Online { ping_ms, compat }
                        }
                        crate::community_servers::Probe::Offline(e) => NetStatus::Offline(e),
                        crate::community_servers::Probe::Pending => NetStatus::Checking,
                    };
                    return true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return false,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.options.net_probe = None;
                    self.options.net_status = NetStatus::Offline("no answer".into());
                    return true;
                }
            }
        }
        let addr = self.draft.rendezvous_server.trim().to_string();
        if addr.is_empty() || self.options.net_probed_addr == addr {
            return false;
        }
        self.options.net_probed_addr = addr.clone();
        self.options.net_status = NetStatus::Checking;
        let entry = crate::community_servers::ServerEntry { addr, name: String::new(), builtin: false };
        self.options.net_probe = Some(crate::community_servers::probe_all(&[entry]));
        true
    }

    /// Phase 265: the server state line under the network rows.
    fn draw_net_status(&self, c: &mut Canvas, l: &OptLayout, lang: &str) {
        let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
        let n = OptTab::Network.rows().len();
        let x = l.ctrl_x - l.label_w - 16.0;
        let w = (l.panel.right() - 16.0 - x).max(200.0);
        let y = l.top + l.step * n as f32 + 12.0;
        if y + 20.0 >= l.panel.bottom() - 8.0 {
            return;
        }
        let addr = settings::effective_rendezvous(Some(&self.draft));
        let (txt, col) = match &self.options.net_status {
            NetStatus::Idle => (tr("ui.opt.net_idle", "Server: not checked yet"), theme::DIM),
            NetStatus::Checking => (tr("ui.opt.net_checking", "Server: checking…"), theme::DIM),
            NetStatus::Online { ping_ms, compat } => {
                let base =
                    tr("ui.opt.net_online", "Server: reachable ({ping} ms)").replace("{ping}", &ping_ms.to_string());
                let txt = if compat.is_empty() { base } else { format!("{base} — {compat}") };
                (txt, theme::good())
            }
            NetStatus::Offline(e) => {
                (format!("{}: {e}", tr("ui.opt.net_offline", "Server: not reachable")), theme::bad())
            }
        };
        let txt = format!("{txt}  ({addr})");
        let (sty, txt) = c.fonts.fit_shrink(bold(crate::clean_tokens::PX_BODY), &txt, w, 9.0);
        c.text(x, y, sty, &txt, col);
    }

    /// Slider drag on the Options screen; true when a slider moved.
    pub(super) fn options_drag(&mut self, w: f32, h: f32, px: f32, py: f32) -> bool {
        for (r, act) in self.options_widgets(w, h) {
            if let Action::Opt(row) = act
                && r.contains(px, py)
                && let Some(v) = Self::slider_at(row, r, px)
            {
                if v != self.slider_value(row) {
                    self.set_slider_value(row, v);
                    self.option_changed(row);
                }
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_is_on_exactly_one_tab_and_tabs_fit_the_row_budget() {
        let mut seen = Vec::new();
        for t in OptTab::ALL {
            // Phase 169: About shows facts, not rows.
            assert!((t == OptTab::About || !t.rows().is_empty()) && t.rows().len() <= MAX_ROWS, "{t:?}");
            for r in t.rows() {
                assert!(!seen.contains(r), "{r:?} on two tabs");
                seen.push(*r);
                assert_eq!(r.tab(), t);
            }
            assert_eq!(OptTab::parse(t.key()), Some(t));
        }
        // Every settings key a player edits has a row (keys / pads have their own screen;
        // the folder of the game is picked by the setup wizard, `first_run_done` is internal).
        let rows = rows_by_setting_key();
        for k in crate::settings::KEYS {
            if [
                "game_dir",
                "first_run_done",
                "table_sort",
                "last_skirmish",
                "skirmish_presets",
                "favourite_maps",
                "recent_maps",
            ]
            .contains(&k)
            {
                continue;
            }
            assert!(rows.contains(&k), "settings key '{k}' has no Options row");
        }
    }

    #[test]
    fn row_labels_and_markers_are_catalogued() {
        let us = &crate::loc::farust_table("us").unwrap().entries;
        let mut keys: Vec<&str> = OptTab::ALL.iter().map(|t| t.label_key().0).collect();
        keys.extend(OptTab::ALL.iter().flat_map(|t| t.rows()).map(|r| r.label_key().0));
        for k in keys {
            assert!(us.contains_key(k), "'{k}' missing in data/loc/farust/us.lua");
        }
    }

    #[test]
    fn sliders_snap_to_their_range_and_step() {
        let r = Rect::new(100.0, 0.0, 364.0, 30.0); // track 300 px
        assert_eq!(MenuState::slider_at(OptRow::EffectDensity, r, 100.0), Some(25));
        assert_eq!(MenuState::slider_at(OptRow::EffectDensity, r, 400.0), Some(200));
        assert_eq!(MenuState::slider_at(OptRow::EffectDensity, r, 9999.0), Some(200));
        assert_eq!(MenuState::slider_at(OptRow::ScrollSpeed, r, 250.0).map(|v| v % 5), Some(0));
        assert_eq!(MenuState::slider_at(OptRow::Master, r, 250.0), Some(50));
        assert_eq!(MenuState::slider_at(OptRow::Fullscreen, r, 250.0), None);
    }

    #[test]
    fn network_telemetry_controls_toggle_preview_payload_and_validate_url() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.screen = ScreenId::Options;
        st.options.tab = OptTab::Network;
        // Off by default, no hard-coded production server.
        assert!(!st.draft.telemetry);
        assert!(st.draft.telemetry_url.is_empty());

        // Toggle telemetry on.
        st.options_click(Action::Opt(OptRow::Telemetry), Rect::default(), 0.0);
        assert!(st.draft.telemetry);

        // Invalid URL surfaces an inline validation error; valid URL clears it.
        st.draft.telemetry_url = "ftp://bad".into();
        assert!(st.field_error(FocusField::OptTelemetryUrl).is_some());
        st.draft.telemetry_url = "http://127.0.0.1:15080".into();
        assert!(st.field_error(FocusField::OptTelemetryUrl).is_none());

        // Clicking SHOW PAYLOAD opens an info modal containing the exact schema JSON.
        st.options_click(Action::Opt(OptRow::TelemetryShow), Rect::default(), 0.0);
        let (dlg, _) = st.kit.dialog.as_ref().expect("payload modal opened");
        assert!(dlg.body.contains("\"schema_version\": 1"), "{}", dlg.body);
        assert!(dlg.body.contains("\"frame_time_ms\""), "{}", dlg.body);
        assert!(dlg.body.contains("\"crash_signatures\""), "{}", dlg.body);
        // Clicking CLOSE (button 0 == cancel) closes the dialog cleanly.
        st.dialog_choose(720.0, 0);
        assert!(st.kit.dialog.is_none());
    }

    /// Phase 265: the sidebar search filters rows across tabs, and the
    /// network page starts no probe in tests (no traffic).
    #[test]
    fn options_search_filters_across_tabs_and_net_probe_stays_off_in_tests() {
        let mut st = MenuState::new(Path::new("/nonexistent"), &MenuOptions::default()).unwrap();
        st.screen = ScreenId::Options;
        st.options.tab = OptTab::Graphics;
        assert_eq!(st.options_visible_rows(), OptTab::Graphics.rows().to_vec());
        st.options.search = "volume".into();
        let rows = st.options_visible_rows();
        assert!(!rows.is_empty() && rows.len() <= MAX_ROWS, "{rows:?}");
        assert!(rows.iter().all(|r| {
            let (k, fb) = r.label_key();
            crate::loc::tr(k, fb).to_lowercase().contains("volume") || fb.to_lowercase().contains("volume")
        }));
        st.options.search = "zzz_no_match".into();
        assert!(st.options_visible_rows().is_empty());
        // The search field is a widget of the screen (keyboard and pad reach it).
        st.options.search.clear();
        assert!(
            st.options_widgets(1280.0, 720.0).iter().any(|(_, a)| *a == Action::Focus(FocusField::OptSearch)),
            "the search field must be in the widget list"
        );
        // Network page: no probe and no status change while testing.
        st.options.tab = OptTab::Network;
        assert!(!st.poll_net_status());
        assert_eq!(st.options.net_status, NetStatus::Idle);
        assert!(st.options.net_probe.is_none());
    }
}
