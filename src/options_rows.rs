//! SEB-50: the Options row model shared by the menu Options screen and the in-match
//! options panel — tabs, rows, the `settings.ini` key each row edits, its widget kind
//! and when a change takes effect ([`Apply`]).
//!
//! Row behaviour lives here too ([`activate`], sliders, value text) so the menu and the
//! match cannot drift apart; each surface only draws its own widgets. Menu-only rows
//! (navigation, dialogs, the benchmark) report `false` from [`activate`] and the menu
//! handles them itself.

use crate::first_run::GraphicsPreset;
use crate::lobby::{FACTIONS, faction_label};
use crate::settings::{self, Settings};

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

    /// SEB-50: tabs with settable rows in a match (About is facts only).
    pub const IN_MATCH: [OptTab; 7] = [
        Self::Graphics,
        Self::Audio,
        Self::Camera,
        Self::Controls,
        Self::Network,
        Self::Accessibility,
        Self::Interface,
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

/// Which setting a text row edits (the menu maps these to its focus fields).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFieldId {
    PlayerName,
    LastHost,
    Rendezvous,
    TelemetryUrl,
    MapsDir,
    ModsDir,
}

/// Widget of a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Toggle,
    Cycle,
    /// `(min, max, step)` of the edited value.
    Slider(u16, u16, u16),
    Text(TextFieldId),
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
            R::PlayerName => RowKind::Text(TextFieldId::PlayerName),
            R::LastHost => RowKind::Text(TextFieldId::LastHost),
            R::Rendezvous => RowKind::Text(TextFieldId::Rendezvous),
            R::TelemetryUrl => RowKind::Text(TextFieldId::TelemetryUrl),
            R::MapsDir => RowKind::Text(TextFieldId::MapsDir),
            R::ModsDir => RowKind::Text(TextFieldId::ModsDir),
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

/// Whether the row can change in a match: live toggle / cycle / slider rows. Text rows
/// need the menu's text fields and button rows open menu screens, run the benchmark or
/// inspect telemetry; `NextMatch` and `OnSave` rows take effect later.
pub fn in_match_enabled(row: OptRow) -> bool {
    row.apply() == Apply::Live && matches!(row.kind(), RowKind::Toggle | RowKind::Cycle | RowKind::Slider(..))
}

/// Marker drawn on an in-match row that cannot change: the apply marker, or MENU ONLY
/// for live rows without an in-match widget (text / button rows). `None` for rows that
/// work in a match. An environment override wins over everything, like in the menu.
pub fn in_match_marker(row: OptRow, lang: &str) -> Option<String> {
    let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
    if let Some(var) = row.setting_key().and_then(crate::env_vars::overriding) {
        return Some(format!("{}: {var}", tr("ui.opt.env_override", "SET BY")));
    }
    match row.apply() {
        Apply::NextMatch => Some(tr("ui.opt.next_match", "NEXT MATCH")),
        Apply::OnSave => Some(tr("ui.opt.on_save", "ON SAVE")),
        Apply::Live if in_match_enabled(row) => None,
        Apply::Live => Some(tr("ui.opt.menu_only", "MENU ONLY")),
    }
}

/// Toggles / cycles / presses a row against `s`. `false` = a menu-only row (navigation,
/// dialogs, the benchmark, text entry): the menu handles it, the match disables it.
pub fn activate(row: OptRow, s: &mut Settings) -> bool {
    use OptRow as R;
    let d = s;
    match row {
        R::Fullscreen => d.fullscreen = !d.fullscreen,
        R::Vsync => d.vsync = !d.vsync,
        R::Bloom => d.bloom = !d.bloom,
        R::PerfOverlay => d.perf_overlay = !d.perf_overlay,
        R::LowEnd => d.low_end = !d.low_end,
        R::RenderScale => d.render_scale = d.render_scale.next_preset(),
        R::BatteryCap => {
            let caps = settings::BATTERY_CAPS;
            let i = caps.iter().position(|c| *c == d.battery_fps_cap).map_or(0, |i| i + 1);
            d.battery_fps_cap = caps[i % caps.len()];
        }
        R::EdgeScroll => d.edge_scroll = !d.edge_scroll,
        R::CardHotkeys => d.card_hotkeys = !d.card_hotkeys,
        R::Gamepad => d.gamepad = !d.gamepad,
        R::PadInvert => d.pad_invert_y = !d.pad_invert_y,
        R::ForceRelay => d.force_relay = !d.force_relay,
        R::SteamAppId => d.steam_app_id = crate::steam_net::next_app_id_choice(d.steam_app_id),
        R::ChatFilter => d.chat_filter = !d.chat_filter,
        R::Telemetry => d.telemetry = !d.telemetry,
        R::Colorblind => d.colorblind = !d.colorblind,
        R::UnitOutline => d.unit_outline = !d.unit_outline,
        R::PanelSymbols => d.panel_symbols = !d.panel_symbols,
        R::BattlefieldSymbols => d.battlefield_symbols = !d.battlefield_symbols,
        R::Subtitles => d.subtitles = !d.subtitles,
        R::MouseSwap => d.mouse_swap = !d.mouse_swap,
        R::ReducedMotion => d.reduced_motion = !d.reduced_motion,
        R::NotifAsk => d.notif_sound_ask = !d.notif_sound_ask,
        R::NotifGift => d.notif_sound_gift = !d.notif_sound_gift,
        R::NotifAttack => d.notif_sound_attack = !d.notif_sound_attack,
        R::NotifCommander => d.notif_sound_commander = !d.notif_sound_commander,
        R::NotifBuild => d.notif_sound_build = !d.notif_sound_build,
        R::NotifNetwork => d.notif_sound_network = !d.notif_sound_network,
        R::MenuBackdrop => {
            let all = settings::MenuBackdrop::ALL;
            let i = all.iter().position(|b| *b == d.menu_backdrop).unwrap_or(0);
            d.menu_backdrop = all[(i + 1) % all.len()];
        }
        R::RecordReplays => d.record_replays = !d.record_replays,
        R::CrashReports => d.crash_reports = !d.crash_reports,
        R::UpdateCheck => d.update_check = !d.update_check,
        R::Hints => d.hints = !d.hints,
        R::ResetHints => {
            d.hints = true;
            d.hints_seen.clear();
        }
        R::Preset => {
            let next = GraphicsPreset::matching(d).map_or(GraphicsPreset::Low, GraphicsPreset::next);
            next.apply(d);
        }
        R::Resolution => {
            let i = settings::RESOLUTIONS.iter().position(|r| *r == d.resolution).unwrap_or(0);
            d.resolution = settings::RESOLUTIONS[(i + 1) % settings::RESOLUTIONS.len()];
        }
        R::Shadows => {
            let i = settings::ShadowQuality::ALL.iter().position(|q| *q == d.shadow_quality).unwrap_or(0);
            d.shadow_quality = settings::ShadowQuality::ALL[(i + 1) % settings::ShadowQuality::ALL.len()];
        }
        R::Water => {
            let i = settings::WaterQuality::ALL.iter().position(|q| *q == d.water_quality).unwrap_or(0);
            d.water_quality = settings::WaterQuality::ALL[(i + 1) % settings::WaterQuality::ALL.len()];
        }
        R::Aa => {
            let i = settings::AaMode::ALL.iter().position(|m| *m == d.aa).unwrap_or(0);
            d.aa = settings::AaMode::ALL[(i + 1) % settings::AaMode::ALL.len()];
        }
        R::UiScale => d.ui_scale = d.ui_scale.next_preset(),
        R::UiTheme => {
            let i = settings::UiTheme::ALL.iter().position(|t| *t == d.ui_theme).unwrap_or(0);
            d.ui_theme = settings::UiTheme::ALL[(i + 1) % settings::UiTheme::ALL.len()];
        }
        R::HudFinish => {
            let i = settings::HudFinish::ALL.iter().position(|t| *t == d.hud_finish).unwrap_or(0);
            d.hud_finish = settings::HudFinish::ALL[(i + 1) % settings::HudFinish::ALL.len()];
        }
        R::UiFont => {
            let i = settings::UiFont::ALL.iter().position(|t| *t == d.ui_font).unwrap_or(0);
            d.ui_font = settings::UiFont::ALL[(i + 1) % settings::UiFont::ALL.len()];
        }
        R::Language => {
            let langs = crate::loc::available_languages();
            let i = langs.iter().position(|(c, _)| c == &d.language).unwrap_or(0);
            d.language = langs[(i + 1) % langs.len()].0.clone();
        }
        R::DefaultFaction => d.default_faction = (d.default_faction + 1) % FACTIONS.len(),
        R::FafSmartSelect => d.faf_smart_select = !d.faf_smart_select,
        R::FafAllQueues => d.faf_all_queues_shift = !d.faf_all_queues_shift,
        R::FafReclaimLabels => d.faf_reclaim_labels = !d.faf_reclaim_labels,
        R::FafAreaOrders => d.faf_area_orders = !d.faf_area_orders,
        R::FafCopyPaste => d.faf_copy_paste = !d.faf_copy_paste,
        R::FafOrderFeedback => d.faf_order_feedback = !d.faf_order_feedback,
        _ => return false,
    }
    true
}

/// Current value of a slider row.
pub fn slider_value(row: OptRow, s: &Settings) -> u16 {
    use OptRow as R;
    match row {
        R::Gamma => s.gamma_x100,
        R::EffectDensity => s.effect_density,
        R::LodDetail => s.lod_detail,
        R::Master => s.master_volume.into(),
        R::Music => s.music_volume.into(),
        R::Sfx => s.sfx_volume.into(),
        R::Voice => s.voice_volume.into(),
        R::Ambient => s.ambient_volume.into(),
        R::UiSound => s.ui_volume.into(),
        R::ScrollSpeed => s.scroll_speed,
        R::ZoomSpeed => s.zoom_speed,
        R::PadDeadzone => s.pad_deadzone.into(),
        R::PadSpeed => s.pad_speed,
        _ => 0,
    }
}

/// Writes a slider row, clamped to its range.
pub fn set_slider_value(row: OptRow, s: &mut Settings, v: u16) {
    use OptRow as R;
    let pct = |v: u16| v.min(100) as u8;
    match row {
        R::Gamma => s.gamma_x100 = v,
        R::EffectDensity => s.effect_density = v,
        R::LodDetail => s.lod_detail = v,
        R::Master => s.master_volume = pct(v),
        R::Music => s.music_volume = pct(v),
        R::Sfx => s.sfx_volume = pct(v),
        R::Voice => s.voice_volume = pct(v),
        R::Ambient => s.ambient_volume = pct(v),
        R::UiSound => s.ui_volume = pct(v),
        R::ScrollSpeed => s.scroll_speed = v,
        R::ZoomSpeed => s.zoom_speed = v,
        R::PadDeadzone => s.pad_deadzone = v.min(u16::from(settings::PAD_DEADZONE_MAX)) as u8,
        R::PadSpeed => s.pad_speed = v,
        _ => {}
    }
}

/// Slider value at pointer `px` over a track (`track_x`, `track_w`), snapped to the step.
pub fn slider_at(row: OptRow, track_x: f32, track_w: f32, px: f32) -> Option<u16> {
    let RowKind::Slider(lo, hi, step) = row.kind() else { return None };
    let frac = ((px - track_x) / track_w.max(20.0)).clamp(0.0, 1.0);
    let raw = f32::from(lo) + frac * f32::from(hi - lo);
    let snapped = ((raw / f32::from(step)).round() * f32::from(step)) as u16;
    Some(snapped.clamp(lo, hi))
}

/// Fill fraction of a slider row (`0.0` for non-sliders).
pub fn slider_frac(row: OptRow, s: &Settings) -> f32 {
    let RowKind::Slider(lo, hi, _) = row.kind() else { return 0.0 };
    f32::from(slider_value(row, s).saturating_sub(lo)) / f32::from((hi - lo).max(1))
}

/// Text shown on a slider.
pub fn slider_text(row: OptRow, s: &Settings) -> String {
    let v = slider_value(row, s);
    match row {
        OptRow::Gamma => settings::format_gamma_x100(v),
        _ => format!("{v}%"),
    }
}

/// Current value of a toggle row.
pub fn toggle_value(row: OptRow, s: &Settings) -> bool {
    use OptRow as R;
    match row {
        R::Fullscreen => s.fullscreen,
        R::Vsync => s.vsync,
        R::Bloom => s.bloom,
        R::PerfOverlay => s.perf_overlay,
        R::LowEnd => s.low_end,
        R::EdgeScroll => s.edge_scroll,
        R::CardHotkeys => s.card_hotkeys,
        R::Gamepad => s.gamepad,
        R::PadInvert => s.pad_invert_y,
        R::ForceRelay => s.force_relay,
        R::ChatFilter => s.chat_filter,
        R::Telemetry => s.telemetry,
        R::Colorblind => s.colorblind,
        R::UnitOutline => s.unit_outline,
        R::PanelSymbols => s.panel_symbols,
        R::BattlefieldSymbols => s.battlefield_symbols,
        R::Subtitles => s.subtitles,
        R::MouseSwap => s.mouse_swap,
        R::ReducedMotion => s.reduced_motion,
        R::RecordReplays => s.record_replays,
        R::CrashReports => s.crash_reports,
        R::UpdateCheck => s.update_check,
        R::Hints => s.hints,
        R::NotifAsk => s.notif_sound_ask,
        R::NotifGift => s.notif_sound_gift,
        R::NotifAttack => s.notif_sound_attack,
        R::NotifCommander => s.notif_sound_commander,
        R::NotifBuild => s.notif_sound_build,
        R::NotifNetwork => s.notif_sound_network,
        R::FafSmartSelect => s.faf_smart_select,
        R::FafAllQueues => s.faf_all_queues_shift,
        R::FafReclaimLabels => s.faf_reclaim_labels,
        R::FafAreaOrders => s.faf_area_orders,
        R::FafCopyPaste => s.faf_copy_paste,
        R::FafOrderFeedback => s.faf_order_feedback,
        _ => false,
    }
}

/// Value text of a cycle row (`phys` = physical window size for the UI-scale readout).
pub fn cycle_text(row: OptRow, s: &Settings, lang: &str, phys_w: u32, phys_h: u32) -> String {
    use OptRow as R;
    let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
    let quality = |k: &str| match k {
        "off" => tr("ui.off", "OFF"),
        "low" => tr("ui.fr.preset_low", "LOW"),
        _ => tr("ui.fr.preset_high", "HIGH"),
    };
    match row {
        R::Preset => match GraphicsPreset::matching(s) {
            Some(p) => p.label(lang),
            None => tr("ui.opt.custom", "CUSTOM"),
        },
        R::Resolution => format!("{}x{}", s.resolution.0, s.resolution.1),
        R::Shadows => quality(s.shadow_quality.key()),
        R::Water => quality(s.water_quality.key()),
        R::Aa => match s.aa {
            settings::AaMode::Off => tr("ui.off", "OFF"),
            a => a.label().to_string(),
        },
        R::RenderScale => match s.render_scale {
            settings::RenderScale::Auto => tr("ui.opt.render_scale_auto", "AUTO (DYNAMIC)"),
            p => p.label(),
        },
        R::BatteryCap => match s.battery_fps_cap {
            0 => tr("ui.off", "OFF"),
            c => format!("{c} FPS"),
        },
        R::SteamAppId => match s.steam_app_id {
            0 => tr("ui.off", "OFF"),
            crate::steam_net::DEFAULT_APP_ID => {
                format!("480 ({})", tr("ui.opt.steam_test_app", "SPACEWAR TEST APP"))
            }
            id => id.to_string(),
        },
        R::UiTheme => match s.ui_theme {
            settings::UiTheme::Modern => tr("ui.opt.theme_modern", "MODERN"),
            settings::UiTheme::Classic => tr("ui.opt.theme_classic", "CLASSIC"),
        },
        R::HudFinish => match s.hud_finish {
            settings::HudFinish::Solid => tr("ui.opt.finish_solid", "SOLID"),
            settings::HudFinish::LiquidGlass => tr("ui.opt.finish_glass", "LIQUID GLASS"),
            settings::HudFinish::FrostedIce => tr("ui.opt.finish_frost", "FROSTED ICE"),
            settings::HudFinish::Clean => tr("ui.opt.finish_clean", "CLEAN"),
        },
        R::UiFont => match s.ui_font {
            settings::UiFont::Noto => tr("ui.opt.font_noto", "Noto Sans"),
            settings::UiFont::Fa => tr("ui.opt.font_fa", "Fa fonts"),
        },
        R::MenuBackdrop => backdrop_label(s.menu_backdrop, lang),
        R::Language => crate::loc::language_display_name(lang),
        R::DefaultFaction => faction_label(s.default_faction),
        R::UiScale => {
            // The scale `auto` picks for this window (physical size = logical × scale).
            let eff = settings::effective_ui_scale(s.ui_scale, phys_w, phys_h, settings::ui_dpi());
            match s.ui_scale {
                settings::UiScale::Auto | settings::UiScale::Handheld => tr("ui.opt.scale_effective", "{s} ({p}%)")
                    .replace("{s}", &s.ui_scale.label())
                    .replace("{p}", &format!("{:.0}", eff * 100.0)),
                p => p.label(),
            }
        }
        _ => String::new(),
    }
}

/// Current value of a text row.
pub fn text_value(row: OptRow, s: &Settings) -> Option<&str> {
    use OptRow as R;
    match row {
        R::PlayerName => Some(&s.player_name),
        R::LastHost => Some(&s.last_host),
        R::Rendezvous => Some(&s.rendezvous_server),
        R::TelemetryUrl => Some(&s.telemetry_url),
        R::MapsDir => Some(&s.maps_dir),
        R::ModsDir => Some(&s.mods_dir),
        _ => None,
    }
}

/// Placeholder shown when a text row is empty (same strings the menu field shows).
pub fn text_placeholder(row: OptRow, lang: &str) -> String {
    use OptRow as R;
    let tr = |k: &str, fb: &str| crate::loc::tr_lang(lang, k, fb);
    match row {
        R::PlayerName => "Commander".to_string(),
        R::LastHost => "127.0.0.1:15000".to_string(),
        R::Rendezvous => crate::rendezvous::DEFAULT_ADDR.to_string(),
        R::TelemetryUrl => tr("ui.opt.telemetry_url_hint", "(none - off)"),
        R::MapsDir => tr("ui.opt.default_folder", "(default)"),
        R::ModsDir => crate::mods::default_mods_dir().display().to_string(),
        _ => String::new(),
    }
}

/// Display name of a menu backdrop.
pub fn backdrop_label(b: settings::MenuBackdrop, lang: &str) -> String {
    let (k, fb) = match b {
        settings::MenuBackdrop::Horizon => ("ui.opt.backdrop_horizon", "HORIZON"),
        settings::MenuBackdrop::Emblems => ("ui.opt.backdrop_emblems", "FACTION EMBLEMS"),
        settings::MenuBackdrop::Battle => ("ui.opt.backdrop_battle", "BATTLE REPLAY"),
    };
    crate::loc::tr_lang(lang, k, fb)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SEB-50: the in-match contract over the whole row matrix: exactly the live
    /// toggle / cycle / slider rows work in a match; every other row carries a marker
    /// (environment overrides win, like in the menu).
    #[test]
    fn in_match_matrix_matches_contract() {
        for tab in OptTab::ALL {
            for row in tab.rows() {
                let expect = row.apply() == Apply::Live
                    && matches!(row.kind(), RowKind::Toggle | RowKind::Cycle | RowKind::Slider(..));
                assert_eq!(in_match_enabled(*row), expect, "{row:?}");
                let overridden = row.setting_key().and_then(crate::env_vars::overriding).is_some();
                match in_match_marker(*row, "us") {
                    None => assert!(expect && !overridden, "{row:?}"),
                    Some(m) => {
                        assert!(!m.is_empty(), "{row:?}");
                        assert!(!expect || overridden, "{row:?}");
                    }
                }
            }
        }
        // Spot checks: a live slider, a live toggle, a next-match toggle, a text row.
        assert!(in_match_enabled(OptRow::Master));
        assert!(in_match_enabled(OptRow::Subtitles));
        assert!(!in_match_enabled(OptRow::Vsync));
        assert!(!in_match_enabled(OptRow::PlayerName));
        assert!(in_match_marker(OptRow::Vsync, "us").is_some());
        // Every in-match tab has something to change.
        for tab in OptTab::IN_MATCH {
            assert!(tab.rows().iter().any(|r| in_match_enabled(*r)), "{tab:?}");
        }
    }

    /// SEB-50: slider endpoints: fill 0/1, click-to-set min/max, non-sliders opt out.
    #[test]
    fn slider_endpoints_roundtrip() {
        let mut s = Settings::default();
        let RowKind::Slider(lo, hi, _) = OptRow::Master.kind() else { panic!("Master is a slider") };
        set_slider_value(OptRow::Master, &mut s, lo);
        assert_eq!(slider_frac(OptRow::Master, &s), 0.0);
        assert_eq!(slider_at(OptRow::Master, 100.0, 200.0, 100.0), Some(lo));
        set_slider_value(OptRow::Master, &mut s, hi);
        assert_eq!(slider_frac(OptRow::Master, &s), 1.0);
        assert_eq!(slider_at(OptRow::Master, 100.0, 200.0, 300.0), Some(hi));
        assert_eq!(slider_frac(OptRow::Vsync, &s), 0.0);
        assert_eq!(slider_at(OptRow::Vsync, 100.0, 200.0, 200.0), None);
    }
}
