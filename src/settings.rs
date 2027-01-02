//! Phase 20 user settings: `$XDG_CONFIG_HOME/farust/settings.ini` (fallback
//! `~/.config/farust/settings.ini`), a flat `key=value` file with `#`/`;` comments.
//!
//! Unknown keys are ignored, invalid values fall back to their defaults (each reported as
//! a warning), and [`Settings::to_ini`] always writes every key, so a load → save round
//! trip normalizes the file. The front end ([`crate::menu`]) edits and saves it; the
//! active copy is published process-wide ([`set_active`]) so window creation in `play.rs`
//! can honor fullscreen / vsync without threading the struct through every constructor.

use std::path::{Path, PathBuf};
use std::sync::RwLock;

pub const FILE_NAME: &str = "settings.ini";
pub const FACTION_KEYS: [&str; 4] = ["uef", "aeon", "cybran", "seraphim"];
/// Resolution presets offered by the options screen (any valid `WxH` is accepted in the file).
pub const RESOLUTIONS: [(u32, u32); 9] = [
    (1024, 768),
    (1280, 720),
    (1280, 800),
    (1366, 768),
    (1600, 900),
    (1680, 1050),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
];
pub const MAX_NAME_LEN: usize = 20;

/// Phase 75 shadow quality: `off` (no shadow pass, the pre-Phase-75 image), `low` (2 cascades of
/// 1024², 4-tap PCF) or `high` (4 cascades of 2048², 9-tap PCF with blended cascade seams).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowQuality {
    Off,
    Low,
    High,
}

impl ShadowQuality {
    pub const ALL: [ShadowQuality; 3] = [Self::Off, Self::Low, Self::High];

    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::High => "high",
        }
    }

    /// Parses `off|low|high`; the pre-Phase-75 `medium` (single 2048² map) reads as `high`.
    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        if t.eq_ignore_ascii_case("medium") {
            return Some(Self::High);
        }
        Self::ALL.into_iter().find(|q| q.key().eq_ignore_ascii_case(t))
    }

    /// Whether a shadow pass runs at all.
    pub fn enabled(self) -> bool {
        self != Self::Off
    }
}

/// Phase 76 water quality: `off` (the pre-Phase-76 water: alpha-blended, sky cubemap only),
/// `low` (refraction with depth tint, shore foam, wakes, shadows on the water, half-resolution
/// planar reflection of terrain and units) or `high` (full-resolution reflection that also
/// holds props).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WaterQuality {
    #[default]
    Off,
    Low,
    High,
}

impl WaterQuality {
    pub const ALL: [WaterQuality; 3] = [Self::Off, Self::Low, Self::High];

    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::High => "high",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        Self::ALL.into_iter().find(|q| q.key().eq_ignore_ascii_case(t))
    }

    /// Whether the Phase 76 water path (refraction, reflection, foam, wakes) runs.
    pub fn enabled(self) -> bool {
        self != Self::Off
    }
}

/// Phase 169: the main menu's backdrop scene (`menu_backdrop`): three Frontier Rift mock-ups
/// for the owner to pick from. `horizon` (the default) is the most neutral one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MenuBackdrop {
    /// The planet's edge with the rift of light rising from it (the logo's scene), stars.
    #[default]
    Horizon,
    /// The seven factions' emblems in an arc over the horizon.
    Emblems,
    /// A battle from the newest local replay, rendered by the engine (a still on low-end
    /// machines or without a replay).
    Battle,
}

impl MenuBackdrop {
    pub const ALL: [MenuBackdrop; 3] = [Self::Horizon, Self::Emblems, Self::Battle];

    pub fn key(self) -> &'static str {
        match self {
            Self::Horizon => "horizon",
            Self::Emblems => "emblems",
            Self::Battle => "battle",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        let t = s.trim();
        Self::ALL.into_iter().find(|q| q.key().eq_ignore_ascii_case(t))
    }
}

/// Phase 42 anti-aliasing mode (`off`, `fxaa`, `msaa4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AaMode {
    Off,
    Fxaa,
    #[default]
    Msaa4,
}

impl AaMode {
    pub const ALL: [AaMode; 3] = [Self::Off, Self::Fxaa, Self::Msaa4];

    pub fn key(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fxaa => "fxaa",
            Self::Msaa4 => "msaa4",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Fxaa => "FXAA",
            Self::Msaa4 => "MSAA 4x",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "0" => Some(Self::Off),
            "fxaa" => Some(Self::Fxaa),
            "msaa4" | "msaa" | "msaa4x" | "4x" => Some(Self::Msaa4),
            _ => None,
        }
    }

    /// MSAA sample count for the 3D HDR scene target (`4` for `Msaa4`, `1` otherwise).
    pub fn sample_count(self) -> u32 {
        match self {
            Self::Msaa4 => 4,
            Self::Off | Self::Fxaa => 1,
        }
    }
}

/// Gamma bounds in hundredths (`80..=140` => `0.80..=1.40`, default `100` => `1.00`).
pub const GAMMA_MIN_X100: u16 = 80;
pub const GAMMA_MAX_X100: u16 = 140;
pub const GAMMA_DEFAULT_X100: u16 = 100;

/// Front-end & in-match HUD visual theme (`modern` = default FARust gunmetal/cyan,
/// `classic` = old-school Forged Alliance bottom console + faction skins).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiTheme {
    #[default]
    Modern,
    Classic,
}

impl UiTheme {
    pub const ALL: [UiTheme; 2] = [Self::Modern, Self::Classic];

    pub fn key(self) -> &'static str {
        match self {
            Self::Modern => "modern",
            Self::Classic => "classic",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "modern" => Some(Self::Modern),
            "classic" | "fa" | "oldschool" => Some(Self::Classic),
            _ => None,
        }
    }
}

/// Interface typeface (`noto` = default: the bundled Noto Sans; `fa` = the Forged Alliance
/// install's Arial / zeroes_3, the look before). The Classic theme always draws with the FA
/// fonts when the install has them ([`ui_font`]); without them every choice draws Noto Sans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UiFont {
    #[default]
    Noto,
    Fa,
}

impl UiFont {
    pub const ALL: [UiFont; 2] = [Self::Noto, Self::Fa];

    pub fn key(self) -> &'static str {
        match self {
            Self::Noto => "noto",
            Self::Fa => "fa",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "noto" | "noto-sans" | "notosans" => Some(Self::Noto),
            "fa" | "arial" | "classic" => Some(Self::Fa),
            _ => None,
        }
    }
}

/// Phase 261: Modern HUD surface finish (`solid`, `liquid-glass`,
/// `frosted-ice`). Phase 263 adds `clean`: the Clean design language's
/// neutral tint (`data/ui/clean.toml`: `#17191C` at 0.78 over an 18 px
/// backdrop blur, hairline edge, no top highlight). Phase 264: `clean`
/// is the default — Modern + `clean` is the Clean look; the other
/// finishes stay selectable and Classic always renders solid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HudFinish {
    Solid,
    LiquidGlass,
    FrostedIce,
    #[default]
    Clean,
}

impl HudFinish {
    pub const ALL: [HudFinish; 4] = [Self::Solid, Self::LiquidGlass, Self::FrostedIce, Self::Clean];

    pub fn key(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::LiquidGlass => "liquid-glass",
            Self::FrostedIce => "frosted-ice",
            Self::Clean => "clean",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "solid" => Some(Self::Solid),
            "liquid-glass" | "liquid" | "glass" => Some(Self::LiquidGlass),
            "frosted-ice" | "frosted" | "ice" => Some(Self::FrostedIce),
            "clean" => Some(Self::Clean),
            _ => None,
        }
    }

    /// Whether this finish asks for the Phase 263 backdrop blur (Modern only).
    pub fn uses_blur(self) -> bool {
        matches!(self, Self::Clean | Self::LiquidGlass | Self::FrostedIce)
    }

    /// Panel fill / border / top-edge highlight for this finish.
    pub fn panel_colors(self) -> ([f32; 4], [f32; 4], [f32; 4]) {
        match self {
            Self::Solid => ([0.04, 0.06, 0.10, 0.86], [0.30, 0.44, 0.64, 0.95], [0.0, 0.0, 0.0, 0.0]),
            Self::LiquidGlass => ([0.03, 0.06, 0.09, 0.85], [0.72, 0.88, 1.0, 0.62], [1.0, 1.0, 1.0, 0.34]),
            Self::FrostedIce => ([0.05, 0.10, 0.14, 0.87], [0.82, 0.94, 1.0, 0.72], [1.0, 1.0, 1.0, 0.48]),
            // Clean: the tokens of `data/ui/clean.toml` (Phase 264 loads
            // them): neutral tint at panel_alpha, hairline edge, no highlight.
            Self::Clean => {
                let t = crate::clean_tokens::tokens();
                (
                    crate::clean_tokens::with_alpha(t.panel, t.panel_alpha),
                    crate::clean_tokens::with_alpha(t.border, 0.35),
                    [0.0, 0.0, 0.0, 0.0],
                )
            }
        }
    }

    /// The same tint drawn solid (alpha 1) when blur cannot run; text
    /// contrast then holds exactly as on the solid surface.
    pub fn solid_fallback_colors(self) -> ([f32; 4], [f32; 4], [f32; 4]) {
        let (mut fill, brd, hi) = self.panel_colors();
        fill[3] = 1.0;
        (fill, brd, hi)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub resolution: (u32, u32),
    pub fullscreen: bool,
    pub vsync: bool,
    pub shadow_quality: ShadowQuality,
    /// Phase 76: water rendering quality.
    pub water_quality: WaterQuality,
    /// Volumes in percent, `0..=100` (100 = the audio engine's stock mix).
    pub master_volume: u8,
    pub music_volume: u8,
    pub sfx_volume: u8,
    /// Index into [`FACTION_KEYS`].
    pub default_faction: usize,
    pub player_name: String,
    pub edge_scroll: bool,
    /// Last address used in "Join game" (`host:port`).
    pub last_host: String,
    /// Phase 23: FA grid hotkeys (Q W E R T / A S D F G / Z X C V B) on the command card
    /// while a builder or factory is selected (off = legacy single-key bindings win).
    pub card_hotkeys: bool,
    /// Phase 27: UI layout & skin theme (`modern` or `classic`).
    pub ui_theme: UiTheme,
    /// Phase 261: Modern HUD surface finish (`solid`/`liquid-glass`/`frosted-ice`).
    pub hud_finish: HudFinish,
    /// Interface typeface (`noto` or `fa`); Classic always uses the FA fonts.
    pub ui_font: UiFont,
    /// Phase 37: localization language code (`us`, `de`, `fr`, ...).
    pub language: String,
    /// Phase 26: lightweight TCP rendezvous + relay server (`HOST:PORT`).
    pub rendezvous_server: String,
    /// Phase 39 accessibility: colour-blind safe army palette, swapped mouse buttons and
    /// on-screen captions for announcer voice lines.
    pub colorblind: bool,
    pub mouse_swap: bool,
    pub subtitles: bool,
    /// Phase 42 HDR post-processing: bloom, anti-aliasing (`off|fxaa|msaa4`), gamma (`80..=140` => `0.80..=1.40`).
    pub bloom: bool,
    pub aa: AaMode,
    pub gamma_x100: u16,
    /// Phase 51: persisted enabled blueprint mods (`mods=uid1,uid2`).
    pub mods: Vec<String>,
    /// Phase 23: remappable key bindings (`key.<action>=Ctrl+Shift+K`).
    pub keys: crate::keymap::KeyMap,
    /// Phase 90: UI scale for menu, lobby, HUD, tooltips and minimap (`auto` or a percentage).
    pub ui_scale: UiScale,
    /// Phase 90 gamepad camera: enabled, stick deadzone (percent of full deflection),
    /// cursor / camera speed (percent) and inverted vertical look.
    pub gamepad: bool,
    pub pad_deadzone: u8,
    pub pad_speed: u16,
    pub pad_invert_y: bool,
    /// Phase 90: gamepad button bindings (`pad.<button>=select|command|<key action id>`).
    pub pad: crate::gamepad::PadMap,
    /// Phase 92: Forged Alliance folder picked in the first-run wizard (empty = auto-detect;
    /// `FA_PATH` and a folder given on the command line still win).
    pub game_dir: String,
    /// Phase 92: the first-run wizard was completed or skipped. A profile written before
    /// Phase 92 (an existing file without the key) counts as set up.
    pub first_run_done: bool,
    /// Phase 170: sort column / direction of the menu tables (`replays=1:desc;mods=0:asc`).
    pub table_sort: String,
    /// Phase 171: last skirmish setup (`SavedSetup` encoding, see crate::lobby) restored
    /// when the skirmish screen opens; also the Rematch source. Small documented API:
    /// read/write only via these two string keys so Phase 169 Continue can reuse it.
    pub last_skirmish: String,
    /// Phase 171: named presets `name=encoded;...` (same encoding as `last_skirmish`).
    pub skirmish_presets: String,
    /// Phase 171: comma-separated favourite map ids.
    pub favourite_maps: String,
    /// Phase 171: `mapid=unix_secs,...` recently-played stamps for map sort.
    pub recent_maps: String,
    /// Phase 93 audio buses (percent, `0..=100`; 100 = the stock mix): announcer / unit
    /// voices, ambience beds and interface sounds.
    pub voice_volume: u8,
    pub ambient_volume: u8,
    pub ui_volume: u8,
    /// Phase 93 graphics: particle effect density (percent, `25..=200`; `FARUST_FX_DENSITY`),
    /// mesh detail distance (percent, `50..=200`; `FARUST_LOD_BIAS`) and the F12 performance
    /// overlay shown from the start of a match (`FARUST_PROFILE=overlay`).
    pub effect_density: u16,
    pub lod_detail: u16,
    pub perf_overlay: bool,
    /// Phase 93 camera: keyboard / edge pan speed and mouse-wheel zoom speed (percent, `25..=300`).
    pub scroll_speed: u16,
    pub zoom_speed: u16,
    /// Phase 93 network: always tunnel through the rendezvous relay (`FARUST_FORCE_RELAY=1`).
    pub force_relay: bool,
    /// Phase 93 interface: write the automatic match replay (`FARUST_NO_RECORD` turns it off),
    /// write crash reports (`FARUST_NO_CRASH_REPORT`), extra maps folder (`FARUST_MAPS_DIR`) and
    /// mods folder (`FARUST_MODS_DIR`; empty = the default under the data dir).
    pub record_replays: bool,
    pub crash_reports: bool,
    pub maps_dir: String,
    pub mods_dir: String,
    /// Phase 94 low-end target: internal 3D resolution (`auto` = dynamic resolution, else a
    /// fixed `50..=100` percent; HUD stays native), low-end mode (half-rate shadow / water
    /// updates, smaller shadow maps, frame-time particle / decal budgets, 4 worker threads,
    /// 1024 px texture cap) and the frame cap on battery power (`0` = off).
    pub render_scale: RenderScale,
    pub low_end: bool,
    pub battery_fps_cap: u16,
    /// Phase 96: check GitHub once a day for a newer release (opt-in, default off; asked on the
    /// first-run wizard's last page; `FARUST_UPDATE_CHECK`). See [`crate::update_check`].
    pub update_check: bool,
    /// Phase 86: Steam App ID the `steam` build initialises with (`FARUST_STEAM_APP_ID`;
    /// default 480 = Valve's public "Spacewar" test app, `0` = Steam off). Ignored by builds
    /// without the `steam` feature. See [`crate::steam_net`].
    pub steam_app_id: u32,
    /// Phase 140: team-coloured rim on units so they stand out from the terrain (accessibility;
    /// default off, `FARUST_UNIT_OUTLINE`).
    pub unit_outline: bool,
    /// Phase 149: symbol tiles instead of unit pictures in the panels (all factions;
    /// default off, `FARUST_PANEL_SYMBOLS`). Content factions always use symbols.
    pub panel_symbols: bool,
    /// Phase 149: small army-coloured symbol above each unit at close zoom
    /// (default off, `FARUST_BATTLEFIELD_SYMBOLS`).
    pub battlefield_symbols: bool,
    /// Phase 110: mask words from the local list in chat (opt-in, default off;
    /// see [`crate::chat_filter`]).
    pub chat_filter: bool,
    /// Phase 173 (FAF-era, all default off = FA behaviour): smart box select,
    /// all-queues-on-Shift, reclaim Alt labels, area attack/move, queue
    /// copy/paste and per-order feedback sounds.
    pub faf_smart_select: bool,
    pub faf_all_queues_shift: bool,
    pub faf_reclaim_labels: bool,
    pub faf_area_orders: bool,
    pub faf_copy_paste: bool,
    pub faf_order_feedback: bool,
    /// Phase 174: contextual first-time hints (adjacency, overflow, stall, …) on / off, and
    /// the hints already shown (comma-separated ids, see [`crate::hints::HintId`]).
    pub hints: bool,
    pub hints_seen: String,
    /// Phase 169: no menu transitions or backdrop camera drift (`FARUST_REDUCED_MOTION`).
    pub reduced_motion: bool,
    /// Phase 267: per-kind notification sounds (Audio tab toggles).
    pub notif_sound_ask: bool,
    pub notif_sound_gift: bool,
    pub notif_sound_attack: bool,
    pub notif_sound_commander: bool,
    pub notif_sound_build: bool,
    pub notif_sound_network: bool,
    /// Phase 169: main-menu backdrop scene (`FARUST_MENU_BACKDROP`).
    pub menu_backdrop: MenuBackdrop,
    /// Phase 117: strictly opt-in anonymous perf/crash telemetry (default off,
    /// `FARUST_TELEMETRY`) and configurable receiver URL (default empty = no server,
    /// `FARUST_TELEMETRY_URL`). See [`crate::telemetry`].
    pub telemetry: bool,
    pub telemetry_url: String,
    /// Phase 93: lines this version does not understand (from a newer farust, a removed key or
    /// a key binding for an action that no longer exists), kept verbatim and written back.
    pub unknown: Vec<(String, String)>,
}

/// Phase 90 UI scale setting: `auto` picks a scale from the window size and the display's DPI
/// factor; a fixed percentage (`75..=200`) is honoured as far as the window fits it (see
/// [`effective_ui_scale`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiScale {
    Auto,
    Percent(u16),
    /// Phase 111: handheld (Steam Deck class) preset — the largest scale that still leaves
    /// the [`UI_MIN_LOGICAL`] canvas, so text is as big as the layout allows (100 % at
    /// 1280×800, 150 % at 1920×1080 / 1200).
    Handheld,
}

/// Options presets for [`UiScale`] (the file accepts any `75..=200`).
pub const UI_SCALE_PRESETS: [UiScale; 10] = [
    UiScale::Auto,
    UiScale::Handheld,
    UiScale::Percent(75),
    UiScale::Percent(90),
    UiScale::Percent(100),
    UiScale::Percent(110),
    UiScale::Percent(125),
    UiScale::Percent(150),
    UiScale::Percent(175),
    UiScale::Percent(200),
];
pub const UI_SCALE_MIN: u16 = 75;
pub const UI_SCALE_MAX: u16 = 200;
/// Smallest logical canvas every menu screen and the match HUD are laid out for: a fixed
/// scale is reduced until the window holds at least this many logical pixels.
pub const UI_MIN_LOGICAL: (f32, f32) = (1280.0, 720.0);

impl UiScale {
    pub fn key(self) -> String {
        match self {
            UiScale::Auto => "auto".to_string(),
            UiScale::Percent(p) => p.to_string(),
            UiScale::Handheld => "handheld".to_string(),
        }
    }

    pub fn label(self) -> String {
        match self {
            UiScale::Auto => crate::loc::tr("ui.auto", "AUTO"),
            UiScale::Percent(p) => format!("{p}%"),
            UiScale::Handheld => crate::loc::tr("ui.ui_scale_handheld", "HANDHELD"),
        }
    }

    pub fn parse(v: &str) -> Option<Self> {
        let t = v.trim().trim_end_matches('%').trim();
        if t.eq_ignore_ascii_case("auto") {
            return Some(UiScale::Auto);
        }
        if t.eq_ignore_ascii_case("handheld") {
            return Some(UiScale::Handheld);
        }
        let p: u16 = t.parse().ok()?;
        (UI_SCALE_MIN..=UI_SCALE_MAX).contains(&p).then_some(UiScale::Percent(p))
    }

    /// Next options preset after `self` (wrapping).
    pub fn next_preset(self) -> Self {
        let i = UI_SCALE_PRESETS.iter().position(|p| *p == self).map_or(0, |i| i + 1);
        UI_SCALE_PRESETS[i % UI_SCALE_PRESETS.len()]
    }
}

/// Scale `auto` picks: the display's DPI factor or the window size against a
/// 1440p layout (Phase 142b: at 1440p the default is 100 % and at 4K 150 %,
/// so the HUD is clearly smaller relative to the screen than at 1080p and
/// text stays near FA's physical size; the 75–200 % setting is the lever),
/// whichever is larger, snapped down to a quarter step, never below 100 %.
pub fn auto_ui_scale(w: u32, h: u32, dpi: f32) -> f32 {
    let by_size = (w as f32 / 2560.0).min(h as f32 / 1440.0);
    let dpi_capped = if dpi.is_finite() { dpi.clamp(1.0, 1.5) } else { 1.0 };
    let want = by_size.max(dpi_capped).max(1.0);
    ((want * 4.0 + 1e-3).floor() / 4.0).min(UI_SCALE_MAX as f32 / 100.0)
}

/// Phase 90: the UI scale actually applied to a `w`×`h` window. A fixed or automatic scale is
/// capped so the logical canvas (`w / scale` × `h / scale`) stays at least
/// [`UI_MIN_LOGICAL`]; windows smaller than that shrink the UI below 100 % (down to 50 %)
/// instead of letting it run off-screen.
pub fn effective_ui_scale(setting: UiScale, w: u32, h: u32, dpi: f32) -> f32 {
    let want = match setting {
        UiScale::Auto => auto_ui_scale(w, h, dpi),
        UiScale::Percent(p) => p.clamp(UI_SCALE_MIN, UI_SCALE_MAX) as f32 / 100.0,
        UiScale::Handheld => UI_SCALE_MAX as f32 / 100.0,
    };
    let fit = (w.max(1) as f32 / UI_MIN_LOGICAL.0).min(h.max(1) as f32 / UI_MIN_LOGICAL.1);
    want.min(fit.max(0.5)).max(0.5)
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            resolution: (1280, 800),
            fullscreen: false,
            vsync: true,
            shadow_quality: ShadowQuality::High,
            water_quality: WaterQuality::High,
            master_volume: 100,
            music_volume: 100,
            sfx_volume: 100,
            default_faction: 0,
            player_name: "Commander".to_string(),
            edge_scroll: true,
            last_host: "127.0.0.1:15000".to_string(),
            card_hotkeys: false,
            ui_theme: UiTheme::Modern,
            hud_finish: HudFinish::Clean,
            ui_font: UiFont::Noto,
            language: "us".to_string(),
            // Phase 276: empty = nothing set; the built-in default list
            // (public server, then 127.0.0.1:15050) is used instead.
            rendezvous_server: String::new(),
            colorblind: false,
            mouse_swap: false,
            subtitles: true,
            bloom: true,
            aa: AaMode::Msaa4,
            gamma_x100: GAMMA_DEFAULT_X100,
            mods: Vec::new(),
            keys: crate::keymap::KeyMap::default(),
            ui_scale: UiScale::Auto,
            gamepad: true,
            pad_deadzone: PAD_DEADZONE_DEFAULT,
            pad_speed: 100,
            pad_invert_y: false,
            pad: crate::gamepad::PadMap::default(),
            game_dir: String::new(),
            first_run_done: false,
            table_sort: String::new(),
            last_skirmish: String::new(),
            skirmish_presets: String::new(),
            favourite_maps: String::new(),
            recent_maps: String::new(),
            voice_volume: 100,
            ambient_volume: 100,
            ui_volume: 100,
            effect_density: 100,
            lod_detail: 100,
            perf_overlay: false,
            scroll_speed: 100,
            zoom_speed: 100,
            force_relay: false,
            record_replays: true,
            crash_reports: true,
            maps_dir: String::new(),
            mods_dir: String::new(),
            render_scale: RenderScale::Percent(100),
            low_end: false,
            battery_fps_cap: BATTERY_CAP_DEFAULT,
            update_check: false,
            steam_app_id: crate::steam_net::DEFAULT_APP_ID,
            unit_outline: false,
            panel_symbols: false,
            battlefield_symbols: false,
            chat_filter: false,
            faf_smart_select: false,
            faf_all_queues_shift: false,
            faf_reclaim_labels: false,
            faf_area_orders: false,
            faf_copy_paste: false,
            faf_order_feedback: false,
            hints: true,
            hints_seen: String::new(),
            reduced_motion: false,
            notif_sound_ask: true,
            notif_sound_gift: true,
            notif_sound_attack: true,
            notif_sound_commander: true,
            notif_sound_build: true,
            notif_sound_network: true,
            menu_backdrop: MenuBackdrop::Horizon,
            telemetry: false,
            telemetry_url: String::new(),
            unknown: Vec::new(),
        }
    }
}

pub const PAD_DEADZONE_DEFAULT: u8 = 18;
pub const PAD_DEADZONE_MAX: u8 = 60;
pub const PAD_SPEED_MIN: u16 = 25;
pub const PAD_SPEED_MAX: u16 = 300;
/// Phase 93 ranges (percent).
pub const EFFECT_DENSITY_RANGE: (u16, u16) = (25, 200);
pub const LOD_DETAIL_RANGE: (u16, u16) = (50, 200);
pub const CAMERA_SPEED_RANGE: (u16, u16) = (25, 300);
/// Phase 94: fixed render scale range (percent) and the battery frame cap.
pub const RENDER_SCALE_RANGE: (u16, u16) = (50, 100);
pub const BATTERY_CAP_DEFAULT: u16 = 30;
/// Options cycler values of `battery_fps_cap` (the file accepts `0` or `15..=240`).
pub const BATTERY_CAPS: [u16; 4] = [0, 30, 45, 60];

/// Phase 94: internal 3D resolution (`render_scale`): dynamic (`auto`) or a fixed percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderScale {
    Auto,
    Percent(u16),
}

/// Options cycler values of [`RenderScale`] (the file accepts any `50..=100`).
pub const RENDER_SCALE_PRESETS: [RenderScale; 6] = [
    RenderScale::Percent(100),
    RenderScale::Percent(85),
    RenderScale::Percent(75),
    RenderScale::Percent(67),
    RenderScale::Percent(50),
    RenderScale::Auto,
];

impl RenderScale {
    pub fn key(self) -> String {
        match self {
            Self::Auto => "auto".to_string(),
            Self::Percent(p) => p.to_string(),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Auto => "AUTO".to_string(),
            Self::Percent(p) => format!("{p}%"),
        }
    }

    pub fn parse(v: &str) -> Option<Self> {
        let t = v.trim().trim_end_matches('%').trim();
        if t.eq_ignore_ascii_case("auto") || t.eq_ignore_ascii_case("dynamic") {
            return Some(Self::Auto);
        }
        let p: u16 = t.parse().ok()?;
        (RENDER_SCALE_RANGE.0..=RENDER_SCALE_RANGE.1).contains(&p).then_some(Self::Percent(p))
    }

    /// Next Options cycler value (wrapping).
    pub fn next_preset(self) -> Self {
        let i = RENDER_SCALE_PRESETS.iter().position(|p| *p == self).map_or(0, |i| i + 1);
        RENDER_SCALE_PRESETS[i % RENDER_SCALE_PRESETS.len()]
    }
}

/// `battery_fps_cap`: `0` (off) or `15..=240` frames per second.
pub fn parse_battery_cap(v: &str) -> Result<u16, String> {
    let t = v.trim();
    if t.eq_ignore_ascii_case("off") {
        return Ok(0);
    }
    t.parse::<u16>()
        .ok()
        .filter(|c| *c == 0 || (15..=240).contains(c))
        .ok_or_else(|| format!("'{t}' is not off, 0 or 15..=240"))
}

/// Every key written to / understood in `settings.ini`, in file order (followed by one
/// `key.<action>` line per bindable action, see [`crate::keymap`]).
pub const KEYS: [&str; 77] = [
    "resolution",
    "fullscreen",
    "vsync",
    "shadow_quality",
    "water_quality",
    "bloom",
    "aa",
    "gamma",
    "master_volume",
    "music_volume",
    "sfx_volume",
    "default_faction",
    "player_name",
    "edge_scroll",
    "last_host",
    "card_hotkeys",
    "ui_theme",
    "hud_finish",
    "ui_font",
    "language",
    "rendezvous_server",
    "colorblind",
    "mouse_swap",
    "subtitles",
    "mods",
    "ui_scale",
    "gamepad",
    "pad_deadzone",
    "pad_speed",
    "pad_invert_y",
    "game_dir",
    "first_run_done",
    "voice_volume",
    "ambient_volume",
    "ui_volume",
    "effect_density",
    "lod_detail",
    "perf_overlay",
    "scroll_speed",
    "zoom_speed",
    "force_relay",
    "record_replays",
    "crash_reports",
    "maps_dir",
    "mods_dir",
    "render_scale",
    "low_end",
    "battery_fps_cap",
    "update_check",
    "steam_app_id",
    "unit_outline",
    "panel_symbols",
    "battlefield_symbols",
    "chat_filter",
    "faf_smart_select",
    "faf_all_queues_shift",
    "faf_reclaim_labels",
    "faf_area_orders",
    "faf_copy_paste",
    "faf_order_feedback",
    "hints",
    "hints_seen",
    "table_sort",
    "last_skirmish",
    "skirmish_presets",
    "favourite_maps",
    "recent_maps",
    "reduced_motion",
    "menu_backdrop",
    "telemetry",
    "telemetry_url",
    "notif_sound_ask",
    "notif_sound_gift",
    "notif_sound_attack",
    "notif_sound_commander",
    "notif_sound_build",
    "notif_sound_network",
];

fn parse_bool(v: &str) -> Result<bool, String> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        other => Err(format!("'{other}' is not a boolean (true/false)")),
    }
}

pub fn parse_gamma_x100(v: &str) -> Result<u16, String> {
    let f: f32 = v.trim().parse().map_err(|_| format!("'{}' is not a gamma number 0.8..1.4", v.trim()))?;
    if !f.is_finite() || !(0.8..=1.4).contains(&f) {
        return Err(format!("{f} is out of gamma range 0.8..1.4"));
    }
    Ok((f * 100.0).round().clamp(GAMMA_MIN_X100 as f32, GAMMA_MAX_X100 as f32) as u16)
}

pub fn format_gamma_x100(g: u16) -> String {
    let clamped = g.clamp(GAMMA_MIN_X100, GAMMA_MAX_X100);
    format!("{:.2}", clamped as f32 / 100.0)
}

/// A percentage inside `range` (inclusive; a trailing `%` is allowed).
pub fn parse_pct_range(v: &str, range: (u16, u16)) -> Result<u16, String> {
    let t = v.trim().trim_end_matches('%').trim();
    t.parse::<u16>()
        .ok()
        .filter(|p| (range.0..=range.1).contains(p))
        .ok_or_else(|| format!("'{t}' is not {}..={}", range.0, range.1))
}

fn parse_percent(v: &str) -> Result<u8, String> {
    let n: u32 = v.trim().parse().map_err(|_| format!("'{}' is not a number 0..100", v.trim()))?;
    if n > 100 {
        return Err(format!("{n} is out of range 0..100"));
    }
    Ok(n as u8)
}

pub fn parse_resolution(v: &str) -> Result<(u32, u32), String> {
    let (w, h) = v.trim().split_once(['x', 'X']).ok_or_else(|| format!("'{}' is not WIDTHxHEIGHT", v.trim()))?;
    let w: u32 = w.trim().parse().map_err(|_| format!("bad width '{w}'"))?;
    let h: u32 = h.trim().parse().map_err(|_| format!("bad height '{h}'"))?;
    if !(640..=7680).contains(&w) || !(480..=4320).contains(&h) {
        return Err(format!("{w}x{h} outside 640x480..7680x4320"));
    }
    Ok((w, h))
}

/// Player names: 1..=20 printable ASCII characters (no `=`), trimmed.
pub fn validate_name(v: &str) -> Result<String, String> {
    let t = v.trim();
    if t.is_empty() {
        return Err("player name is empty".into());
    }
    if t.len() > MAX_NAME_LEN {
        return Err(format!("player name longer than {MAX_NAME_LEN} characters"));
    }
    if !t.bytes().all(|b| (0x20..0x7f).contains(&b) && b != b'=') {
        return Err("player name must be printable ASCII without '='".into());
    }
    Ok(t.to_string())
}

/// `host:port` with a non-empty host and a valid non-zero port.
pub fn validate_host_addr(v: &str) -> Result<String, String> {
    let t = v.trim();
    let (host, port) = t.rsplit_once(':').ok_or_else(|| format!("'{t}' must be HOST:PORT"))?;
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err(format!("'{t}' has an empty or invalid host"));
    }
    match port.parse::<u16>() {
        Ok(p) if p > 0 => Ok(t.to_string()),
        _ => Err(format!("'{port}' is not a valid port 1..65535")),
    }
}

/// The `rendezvous_server` setting: a `HOST:PORT`, or empty for the built-in server list.
pub fn validate_rendezvous_server(v: &str) -> Result<String, String> {
    if v.trim().is_empty() { Ok(String::new()) } else { validate_host_addr(v) }
}

pub fn faction_index(key: &str) -> Option<usize> {
    FACTION_KEYS.iter().position(|k| k.eq_ignore_ascii_case(key.trim()))
}

/// Validates a localization language code (`us`, `de`, `fr`, `en_US`, ...).
pub fn validate_language(v: &str) -> Result<String, String> {
    let t = v.trim();
    if !(2..=12).contains(&t.len()) || !t.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_' || b == b'-') {
        return Err(format!("'{t}' is not a valid language code (e.g. us, de, fr)"));
    }
    let norm = crate::loc::normalize_lang(t);
    if norm == "pseudo" || norm == "rtl" {
        return Ok(norm);
    }
    if !(2..=4).contains(&norm.len()) || !norm.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Err(format!("'{t}' is not a valid language code"));
    }
    Ok(norm)
}

/// Phase 92: a saved game folder (one line, no control characters; empty = auto-detect).
pub fn validate_game_dir(v: &str) -> Result<String, String> {
    let t = v.trim();
    if t.len() > 4096 || t.chars().any(char::is_control) {
        return Err("game_dir must be a single-line folder path".to_string());
    }
    Ok(t.to_string())
}

/// Parses a comma-separated mod spec list (`mods=uid1,uid2`), deduplicating case-insensitively.
pub fn parse_mod_list(v: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for raw in v.split(',') {
        let item = raw.trim();
        if item.is_empty() {
            continue;
        }
        if item.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'=') {
            return Err(format!("invalid mod entry '{item}'"));
        }
        if !out.iter().any(|x| x.eq_ignore_ascii_case(item)) {
            out.push(item.to_string());
        }
    }
    Ok(out)
}

impl Settings {
    /// Applies one `key=value` pair; returns an error (and leaves the field unchanged)
    /// for unknown keys or invalid values.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let v = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "resolution" => self.resolution = parse_resolution(v)?,
            "fullscreen" => self.fullscreen = parse_bool(v)?,
            "vsync" => self.vsync = parse_bool(v)?,
            "shadow_quality" => {
                self.shadow_quality = ShadowQuality::parse(v).ok_or_else(|| format!("'{v}' is not off/low/high"))?
            }
            "water_quality" => {
                self.water_quality = WaterQuality::parse(v).ok_or_else(|| format!("'{v}' is not off/low/high"))?
            }
            "master_volume" => self.master_volume = parse_percent(v)?,
            "music_volume" => self.music_volume = parse_percent(v)?,
            "sfx_volume" => self.sfx_volume = parse_percent(v)?,
            "default_faction" => {
                self.default_faction =
                    faction_index(v).ok_or_else(|| format!("'{v}' is not uef/aeon/cybran/seraphim"))?
            }
            "player_name" => self.player_name = validate_name(v)?,
            "edge_scroll" => self.edge_scroll = parse_bool(v)?,
            "last_host" => self.last_host = validate_host_addr(v)?,
            "card_hotkeys" => self.card_hotkeys = parse_bool(v)?,
            "ui_theme" => self.ui_theme = UiTheme::parse(v).ok_or_else(|| format!("'{v}' is not modern/classic"))?,
            "hud_finish" => {
                self.hud_finish =
                    HudFinish::parse(v).ok_or_else(|| format!("'{v}' is not solid/liquid-glass/frosted-ice/clean"))?
            }
            "ui_font" => self.ui_font = UiFont::parse(v).ok_or_else(|| format!("'{v}' is not noto/fa"))?,
            "language" => self.language = validate_language(v)?,
            "rendezvous_server" => self.rendezvous_server = validate_rendezvous_server(v)?,
            "colorblind" => self.colorblind = parse_bool(v)?,
            "mouse_swap" => self.mouse_swap = parse_bool(v)?,
            "subtitles" => self.subtitles = parse_bool(v)?,
            "bloom" => self.bloom = parse_bool(v)?,
            "aa" => self.aa = AaMode::parse(v).ok_or_else(|| format!("'{v}' is not off/fxaa/msaa4"))?,
            "gamma" => self.gamma_x100 = parse_gamma_x100(v)?,
            "mods" => self.mods = parse_mod_list(v)?,
            "ui_scale" => {
                self.ui_scale = UiScale::parse(v)
                    .ok_or_else(|| format!("'{v}' is not auto, handheld or {UI_SCALE_MIN}..={UI_SCALE_MAX}"))?
            }
            "gamepad" => self.gamepad = parse_bool(v)?,
            "pad_deadzone" => {
                let p = parse_percent(v)?;
                if p > PAD_DEADZONE_MAX {
                    return Err(format!("'{v}' is not 0..={PAD_DEADZONE_MAX}"));
                }
                self.pad_deadzone = p;
            }
            "pad_speed" => {
                self.pad_speed = v
                    .parse::<u16>()
                    .ok()
                    .filter(|p| (PAD_SPEED_MIN..=PAD_SPEED_MAX).contains(p))
                    .ok_or_else(|| format!("'{v}' is not {PAD_SPEED_MIN}..={PAD_SPEED_MAX}"))?
            }
            "pad_invert_y" => self.pad_invert_y = parse_bool(v)?,
            "game_dir" => self.game_dir = validate_game_dir(v)?,
            "first_run_done" => self.first_run_done = parse_bool(v)?,
            "table_sort" => self.table_sort = v.trim().chars().filter(|c| !c.is_control()).take(256).collect(),
            "last_skirmish" => self.last_skirmish = v.trim().chars().filter(|c| !c.is_control()).take(512).collect(),
            "skirmish_presets" => {
                self.skirmish_presets = v.trim().chars().filter(|c| !c.is_control()).take(2048).collect()
            }
            "favourite_maps" => self.favourite_maps = v.trim().chars().filter(|c| !c.is_control()).take(1024).collect(),
            "recent_maps" => self.recent_maps = v.trim().chars().filter(|c| !c.is_control()).take(1024).collect(),
            "voice_volume" => self.voice_volume = parse_percent(v)?,
            "ambient_volume" => self.ambient_volume = parse_percent(v)?,
            "ui_volume" => self.ui_volume = parse_percent(v)?,
            "effect_density" => self.effect_density = parse_pct_range(v, EFFECT_DENSITY_RANGE)?,
            "lod_detail" => self.lod_detail = parse_pct_range(v, LOD_DETAIL_RANGE)?,
            "perf_overlay" => self.perf_overlay = parse_bool(v)?,
            "scroll_speed" => self.scroll_speed = parse_pct_range(v, CAMERA_SPEED_RANGE)?,
            "zoom_speed" => self.zoom_speed = parse_pct_range(v, CAMERA_SPEED_RANGE)?,
            "force_relay" => self.force_relay = parse_bool(v)?,
            "record_replays" => self.record_replays = parse_bool(v)?,
            "crash_reports" => self.crash_reports = parse_bool(v)?,
            "maps_dir" => self.maps_dir = validate_game_dir(v)?,
            "mods_dir" => self.mods_dir = validate_game_dir(v)?,
            "render_scale" => {
                self.render_scale = RenderScale::parse(v).ok_or_else(|| {
                    format!("'{v}' is not auto or {}..={}", RENDER_SCALE_RANGE.0, RENDER_SCALE_RANGE.1)
                })?
            }
            "low_end" => self.low_end = parse_bool(v)?,
            "battery_fps_cap" => self.battery_fps_cap = parse_battery_cap(v)?,
            "update_check" => self.update_check = parse_bool(v)?,
            "steam_app_id" => self.steam_app_id = crate::steam_net::parse_app_id(v)?,
            "unit_outline" => self.unit_outline = parse_bool(v)?,
            "panel_symbols" => self.panel_symbols = parse_bool(v)?,
            "battlefield_symbols" => self.battlefield_symbols = parse_bool(v)?,
            "chat_filter" => self.chat_filter = parse_bool(v)?,
            "faf_smart_select" => self.faf_smart_select = parse_bool(v)?,
            "faf_all_queues_shift" => self.faf_all_queues_shift = parse_bool(v)?,
            "faf_reclaim_labels" => self.faf_reclaim_labels = parse_bool(v)?,
            "faf_area_orders" => self.faf_area_orders = parse_bool(v)?,
            "faf_copy_paste" => self.faf_copy_paste = parse_bool(v)?,
            "reduced_motion" => self.reduced_motion = parse_bool(v)?,
            "menu_backdrop" => {
                self.menu_backdrop =
                    MenuBackdrop::parse(v).ok_or_else(|| format!("'{v}' is not horizon, emblems or battle"))?
            }
            "faf_order_feedback" => self.faf_order_feedback = parse_bool(v)?,
            "hints" => self.hints = parse_bool(v)?,
            "hints_seen" => self.hints_seen = crate::hints::normalize_seen(v),
            "telemetry" => self.telemetry = parse_bool(v)?,
            "telemetry_url" => self.telemetry_url = crate::telemetry::validate_telemetry_url(v)?,
            "notif_sound_ask" => self.notif_sound_ask = parse_bool(v)?,
            "notif_sound_gift" => self.notif_sound_gift = parse_bool(v)?,
            "notif_sound_attack" => self.notif_sound_attack = parse_bool(v)?,
            "notif_sound_commander" => self.notif_sound_commander = parse_bool(v)?,
            "notif_sound_build" => self.notif_sound_build = parse_bool(v)?,
            "notif_sound_network" => self.notif_sound_network = parse_bool(v)?,
            other => {
                if let Some(id) = other.strip_prefix("key.") {
                    self.keys.set_from_setting(id, v)?
                } else if let Some(id) = other.strip_prefix("pad.") {
                    self.pad.set_from_setting(id, v)?
                } else {
                    return Err(format!("unknown key '{other}'"));
                }
            }
        }
        Ok(())
    }

    /// Value of `key` exactly as written to the file.
    pub fn get(&self, key: &str) -> Option<String> {
        let b = |v: bool| if v { "true" } else { "false" }.to_string();
        Some(match key {
            "resolution" => format!("{}x{}", self.resolution.0, self.resolution.1),
            "fullscreen" => b(self.fullscreen),
            "vsync" => b(self.vsync),
            "shadow_quality" => self.shadow_quality.key().to_string(),
            "water_quality" => self.water_quality.key().to_string(),
            "master_volume" => self.master_volume.to_string(),
            "music_volume" => self.music_volume.to_string(),
            "sfx_volume" => self.sfx_volume.to_string(),
            "default_faction" => FACTION_KEYS[self.default_faction.min(3)].to_string(),
            "player_name" => self.player_name.clone(),
            "edge_scroll" => b(self.edge_scroll),
            "last_host" => self.last_host.clone(),
            "card_hotkeys" => b(self.card_hotkeys),
            "ui_theme" => self.ui_theme.key().to_string(),
            "hud_finish" => self.hud_finish.key().to_string(),
            "ui_font" => self.ui_font.key().to_string(),
            "language" => self.language.clone(),
            "rendezvous_server" => self.rendezvous_server.clone(),
            "colorblind" => b(self.colorblind),
            "mouse_swap" => b(self.mouse_swap),
            "subtitles" => b(self.subtitles),
            "bloom" => if self.bloom { "on" } else { "off" }.to_string(),
            "aa" => self.aa.key().to_string(),
            "gamma" => format_gamma_x100(self.gamma_x100),
            "mods" => self.mods.join(","),
            "ui_scale" => self.ui_scale.key(),
            "gamepad" => b(self.gamepad),
            "pad_deadzone" => self.pad_deadzone.to_string(),
            "pad_speed" => self.pad_speed.to_string(),
            "pad_invert_y" => b(self.pad_invert_y),
            "game_dir" => self.game_dir.clone(),
            "first_run_done" => b(self.first_run_done),
            "table_sort" => self.table_sort.clone(),
            "last_skirmish" => self.last_skirmish.clone(),
            "skirmish_presets" => self.skirmish_presets.clone(),
            "favourite_maps" => self.favourite_maps.clone(),
            "recent_maps" => self.recent_maps.clone(),
            "voice_volume" => self.voice_volume.to_string(),
            "ambient_volume" => self.ambient_volume.to_string(),
            "ui_volume" => self.ui_volume.to_string(),
            "effect_density" => self.effect_density.to_string(),
            "lod_detail" => self.lod_detail.to_string(),
            "perf_overlay" => b(self.perf_overlay),
            "scroll_speed" => self.scroll_speed.to_string(),
            "zoom_speed" => self.zoom_speed.to_string(),
            "force_relay" => b(self.force_relay),
            "record_replays" => b(self.record_replays),
            "crash_reports" => b(self.crash_reports),
            "maps_dir" => self.maps_dir.clone(),
            "mods_dir" => self.mods_dir.clone(),
            "render_scale" => self.render_scale.key(),
            "low_end" => b(self.low_end),
            "battery_fps_cap" => self.battery_fps_cap.to_string(),
            "update_check" => b(self.update_check),
            "steam_app_id" => self.steam_app_id.to_string(),
            "unit_outline" => b(self.unit_outline),
            "panel_symbols" => b(self.panel_symbols),
            "battlefield_symbols" => b(self.battlefield_symbols),
            "chat_filter" => b(self.chat_filter),
            "faf_smart_select" => b(self.faf_smart_select),
            "faf_all_queues_shift" => b(self.faf_all_queues_shift),
            "faf_reclaim_labels" => b(self.faf_reclaim_labels),
            "faf_area_orders" => b(self.faf_area_orders),
            "faf_copy_paste" => b(self.faf_copy_paste),
            "faf_order_feedback" => b(self.faf_order_feedback),
            "hints" => b(self.hints),
            "hints_seen" => self.hints_seen.clone(),
            "reduced_motion" => b(self.reduced_motion),
            "menu_backdrop" => self.menu_backdrop.key().to_string(),
            "telemetry" => b(self.telemetry),
            "telemetry_url" => self.telemetry_url.clone(),
            "notif_sound_ask" => b(self.notif_sound_ask),
            "notif_sound_gift" => b(self.notif_sound_gift),
            "notif_sound_attack" => b(self.notif_sound_attack),
            "notif_sound_commander" => b(self.notif_sound_commander),
            "notif_sound_build" => b(self.notif_sound_build),
            "notif_sound_network" => b(self.notif_sound_network),
            other => {
                if let Some(id) = other.strip_prefix("pad.") {
                    return self.pad.get_setting(id);
                }
                let id = other.strip_prefix("key.")?;
                let action = crate::keymap::action_by_id(id)?;
                crate::keymap::chords_to_string(self.keys.get(action))
            }
        })
    }

    /// Parses `settings.ini` text on top of the defaults, migrating files of every earlier
    /// format first ([`crate::settings_migrate`]). Returns the settings plus one warning per
    /// ignored line (invalid value, missing `=`) and per kept unknown key.
    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let m = crate::settings_migrate::migrate(text);
        let mut s = Self::default();
        let mut warnings = m.warnings;
        for e in m.entries {
            let key = e.key.trim().to_ascii_lowercase();
            if s.get(&key).is_none() {
                // Unknown here (a newer version's key, a removed one, an unknown action):
                // keep the line verbatim so saving does not lose it.
                warnings.push(format!("line {}: unknown key '{}' (kept)", e.line, e.key.trim()));
                if !s.unknown.iter().any(|(k, _)| k.eq_ignore_ascii_case(e.key.trim())) {
                    s.unknown.push((e.key.trim().to_string(), e.value.trim().to_string()));
                }
                continue;
            }
            if let Err(err) = s.set(&key, &e.value) {
                warnings.push(format!("line {}: {err}", e.line));
            }
        }
        // Phase 111: an untouched Phase 90 pad layout becomes the new default (radial build /
        // order menus on X / Y). A value upgrade only, no schema step: the old layout is
        // still the file's own words until the next save writes the new one.
        if s.pad == crate::gamepad::PadMap::phase90_default() {
            s.pad = crate::gamepad::PadMap::default();
        }
        (s, warnings)
    }

    pub fn to_ini(&self) -> String {
        let mut out = String::from("# FARust settings (written by the options screen)\n");
        out.push_str(&format!(
            "# schema: settings format version (older files are migrated on load)\nschema={}\n",
            crate::settings_migrate::SCHEMA_VERSION
        ));
        for k in KEYS {
            out.push_str(k);
            out.push('=');
            out.push_str(&self.get(k).unwrap_or_default());
            out.push('\n');
        }
        out.push_str("# Key bindings: key.<action>=Ctrl+Shift+K (comma-separated alternatives, empty = unbound)\n");
        for (k, v) in self.keys.to_settings() {
            out.push_str(&k);
            out.push('=');
            out.push_str(&v);
            out.push('\n');
        }
        out.push_str("# Gamepad buttons: pad.<button>=select|command|<key action id> (empty = unbound)\n");
        for (k, v) in self.pad.to_settings() {
            out.push_str(&k);
            out.push('=');
            out.push_str(&v);
            out.push('\n');
        }
        if !self.unknown.is_empty() {
            out.push_str("# Unknown keys (kept from another farust version)\n");
            for (k, v) in &self.unknown {
                out.push_str(k);
                out.push('=');
                out.push_str(v);
                out.push('\n');
            }
        }
        out
    }

    pub fn load_from(path: &Path) -> (Self, Vec<String>) {
        match read_settings_text(path) {
            Ok((text, lossy)) => {
                let (s, mut warnings) = Self::parse(&text);
                if lossy {
                    warnings.insert(
                        0,
                        format!("{} is not valid UTF-8 (damaged?); kept the readable lines", path.display()),
                    );
                }
                (s, warnings)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Self::default(), Vec::new()),
            Err(e) => (Self::default(), vec![format!("cannot read {}: {e}", path.display())]),
        }
    }

    /// Phase 93: what [`Self::parse`] would migrate in `text`: `(format read, notes)`.
    pub fn migration_of(text: &str) -> (u32, Vec<String>) {
        let m = crate::settings_migrate::migrate(text);
        (m.from, m.notes)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let tmp = path.with_extension("ini.tmp");
        std::fs::write(&tmp, self.to_ini()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
    }

    /// The settings stored at `path`; `None` without a file. Unlike [`Self::load_from`] it does not
    /// turn an unreadable file into defaults, so a caller never saves those over it.
    pub fn stored_at(path: &Path) -> Result<Option<Self>, String> {
        match read_settings_text(path) {
            Ok((text, _)) => Ok(Some(Self::parse(&text).0)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }

    /// Writes to `path` only the [`KEYS`] in which `self` differs from `before`: whatever else
    /// was stored since `before` was read (last setup, seen hints) stays. Key and pad bindings
    /// are not compared.
    pub fn save_changes_to(&self, before: &Self, path: &Path) -> Result<(), String> {
        let Some(mut stored) = Self::stored_at(path)? else {
            return self.save_to(path);
        };
        for k in KEYS {
            if let Some(v) = self.get(k).filter(|v| before.get(k).as_ref() != Some(v)) {
                stored.set(k, &v)?;
            }
        }
        stored.save_to(path)
    }

    #[allow(dead_code)]
    pub fn faction_key(&self) -> &'static str {
        FACTION_KEYS[self.default_faction.min(FACTION_KEYS.len() - 1)]
    }

    /// `(master, music, sfx)` as linear gains `0.0..=1.0`.
    #[allow(dead_code)]
    pub fn volume_gains(&self) -> (f32, f32, f32) {
        (self.master_volume as f32 / 100.0, self.music_volume as f32 / 100.0, self.sfx_volume as f32 / 100.0)
    }
}

/// `$XDG_CONFIG_HOME/farust` or `~/.config/farust` (Windows `%APPDATA%\farust`, macOS
/// `~/Library/Application Support/farust`; see [`crate::platform::config_home`]).
pub fn config_dir() -> Option<PathBuf> {
    crate::platform::config_home().map(|d| d.join("farust"))
}

/// `$XDG_DATA_HOME/farust` or `~/.local/share/farust` (per-OS, see [`crate::platform::data_home`]).
pub fn data_dir() -> Option<PathBuf> {
    Some(crate::platform::data_home().join("farust"))
}

pub fn settings_path() -> Option<PathBuf> {
    config_dir().map(|d| d.join(FILE_NAME))
}

/// Phase 93: loads `path` and, when it was written in an earlier format, upgrades the file in
/// place (the original is kept as `settings.ini.schema<N>.bak`). Prints the warnings and what
/// the migration changed.
/// Phase 95: `settings.ini` as text; a damaged file (invalid UTF-8) is decoded lossily
/// (`true`) so the readable settings survive instead of all falling back to defaults.
fn read_settings_text(path: &Path) -> std::io::Result<(String, bool)> {
    let bytes = std::fs::read(path)?;
    match String::from_utf8(bytes) {
        Ok(t) => Ok((t, false)),
        Err(e) => Ok((String::from_utf8_lossy(e.as_bytes()).into_owned(), true)),
    }
}

pub fn load_upgrading(path: &Path) -> Settings {
    let Ok((text, lossy)) = read_settings_text(path) else {
        return Settings::load_from(path).0;
    };
    if lossy {
        eprintln!("settings: {} is not valid UTF-8 (damaged?); kept the readable lines", path.display());
    }
    let (s, warnings) = Settings::parse(&text);
    for w in &warnings {
        eprintln!("settings: {}: {w}", path.display());
    }
    let (from, notes) = Settings::migration_of(&text);
    if from < crate::settings_migrate::SCHEMA_VERSION {
        let bak = path.with_extension(format!("ini.schema{from}.bak"));
        let backed_up = bak.exists() || std::fs::write(&bak, &text).is_ok();
        for n in &notes {
            println!("settings: migrated {}: {n}", path.display());
        }
        if backed_up && s.save_to(path).is_ok() {
            println!(
                "settings: upgraded {} from schema {from} to {} (backup {})",
                path.display(),
                crate::settings_migrate::SCHEMA_VERSION,
                bak.display()
            );
        }
    }
    s
}

/// Phase 92: the game folder saved in `settings.ini` (`None` when unset or no file).
pub fn saved_game_dir() -> Option<PathBuf> {
    let (s, _) = Settings::load_from(&settings_path()?);
    (!s.game_dir.is_empty()).then(|| PathBuf::from(s.game_dir))
}

// ---------------------------------------------------------------------------
// Process-wide active settings (window-creation hooks)
// ---------------------------------------------------------------------------

static ACTIVE: RwLock<Option<Settings>> = RwLock::new(None);

/// Publishes the settings window creation should honor (`None` = stock behavior, used by
/// the plain CLI commands). Bumps [`generation`] so live consumers (audio mixer, camera,
/// effects) pick the change up on their next frame.
pub fn set_active(s: Option<Settings>) {
    if let Ok(mut g) = ACTIVE.write() {
        *g = s;
    }
    ACCESS_FLAGS.store(0, std::sync::atomic::Ordering::Relaxed);
    RENDER_POST_CACHE.store(0, std::sync::atomic::Ordering::Relaxed);
    UI_SCALE_CACHE.store(0, std::sync::atomic::Ordering::Relaxed);
    LIVE_CACHE.store(0, std::sync::atomic::Ordering::Relaxed);
    LOW_END_CACHE.store(0, std::sync::atomic::Ordering::Relaxed);
    CRASH_FLAG.store(0, std::sync::atomic::Ordering::Relaxed);
    TELEMETRY_FLAG.store(0, std::sync::atomic::Ordering::Relaxed);
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

thread_local! {
    /// Phase 93: settings the graphics accessors use on this thread instead of the active ones
    /// (the preset benchmark renders each tier on its worker thread while the menu draws on).
    static THREAD_OVERRIDE: std::cell::RefCell<Option<Settings>> = const { std::cell::RefCell::new(None) };
    /// Packed [`live_packed`] / [`render_post_packed`] values of the override (`0` = none).
    static THREAD_PACKED: std::cell::Cell<(u64, u32)> = const { std::cell::Cell::new((0, 0)) };
}

/// Runs `f` with `s` as this thread's graphics settings (render post, shadows, water, effect
/// density, detail): see [`THREAD_OVERRIDE`].
pub fn with_thread_override<R>(s: Settings, f: impl FnOnce() -> R) -> R {
    let packed = (pack_live(&s), pack_post(&s));
    let prev = THREAD_OVERRIDE.with(|o| o.borrow_mut().replace(s));
    let prev_packed = THREAD_PACKED.with(|c| c.replace(packed));
    struct Restore(Option<Settings>, (u64, u32));
    impl Drop for Restore {
        fn drop(&mut self) {
            let prev = self.0.take();
            THREAD_OVERRIDE.with(|o| *o.borrow_mut() = prev);
            THREAD_PACKED.with(|c| c.set(self.1));
        }
    }
    let _restore = Restore(prev, prev_packed);
    f()
}

fn thread_override() -> Option<Settings> {
    THREAD_OVERRIDE.with(|o| o.borrow().clone())
}

/// Phase 93: bumped by every [`set_active`]; consumers re-read the settings when it changes.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Phase 93: environment overrides
// ---------------------------------------------------------------------------

/// Applies every player-relevant `FARUST_*` environment override (see
/// [`crate::env_vars::ENV_VARS`]) to `s`, reading variables through `get`. Returns the names of
/// the variables that changed something. Invalid values are ignored (the setting stays).
pub fn apply_env_overrides(s: &mut Settings, get: &dyn Fn(&str) -> Option<String>) -> Vec<&'static str> {
    let mut applied = Vec::new();
    let mut env = |name: &'static str, f: &mut dyn FnMut(&str) -> bool| {
        if let Some(v) = get(name)
            && f(&v)
        {
            applied.push(name);
        }
    };
    env("FARUST_LANG", &mut |v| validate_language(v).map(|c| s.language = c).is_ok());
    env("FARUST_UI_THEME", &mut |v| UiTheme::parse(v).map(|t| s.ui_theme = t).is_some());
    env("FARUST_HUD_FINISH", &mut |v| HudFinish::parse(v).map(|t| s.hud_finish = t).is_some());
    env("FARUST_UI_FONT", &mut |v| UiFont::parse(v).map(|t| s.ui_font = t).is_some());
    env("FARUST_UI_SCALE", &mut |v| UiScale::parse(v).map(|u| s.ui_scale = u).is_some());
    env("FARUST_SHADOWS", &mut |v| ShadowQuality::parse(v).map(|q| s.shadow_quality = q).is_some());
    env("FARUST_WATER", &mut |v| WaterQuality::parse(v).map(|q| s.water_quality = q).is_some());
    env("FARUST_BLOOM", &mut |v| parse_bool(v).map(|b| s.bloom = b).is_ok());
    env("FARUST_AA", &mut |v| AaMode::parse(v).map(|a| s.aa = a).is_some());
    env("FARUST_GAMMA", &mut |v| parse_gamma_x100(v).map(|g| s.gamma_x100 = g).is_ok());
    env("FARUST_COLORBLIND", &mut |v| parse_bool(v).map(|b| s.colorblind = b).is_ok());
    env("FARUST_UNIT_OUTLINE", &mut |v| parse_bool(v).map(|b| s.unit_outline = b).is_ok());
    env("FARUST_PANEL_SYMBOLS", &mut |v| parse_bool(v).map(|b| s.panel_symbols = b).is_ok());
    env("FARUST_BATTLEFIELD_SYMBOLS", &mut |v| parse_bool(v).map(|b| s.battlefield_symbols = b).is_ok());
    env("FARUST_CARD_HOTKEYS", &mut |v| parse_bool(v).map(|b| s.card_hotkeys = b).is_ok());
    env("FARUST_RENDEZVOUS", &mut |v| {
        let t = v.trim();
        (!t.is_empty()).then(|| s.rendezvous_server = t.to_string()).is_some()
    });
    env("FARUST_FORCE_RELAY", &mut |v| parse_bool(v).map(|b| s.force_relay = b).is_ok());
    env("FARUST_MODS", &mut |v| parse_mod_list(v).map(|m| s.mods = m).is_ok());
    env("FARUST_MODS_DIR", &mut |v| (!v.trim().is_empty()).then(|| s.mods_dir = v.trim().to_string()).is_some());
    env("FARUST_MAPS_DIR", &mut |v| (!v.trim().is_empty()).then(|| s.maps_dir = v.trim().to_string()).is_some());
    env("FARUST_RENDER_SCALE", &mut |v| RenderScale::parse(v).map(|r| s.render_scale = r).is_some());
    env("FARUST_LOW_END", &mut |v| parse_bool(v).map(|b| s.low_end = b).is_ok());
    env("FARUST_REDUCED_MOTION", &mut |v| parse_bool(v).map(|b| s.reduced_motion = b).is_ok());
    env("FARUST_MENU_BACKDROP", &mut |v| MenuBackdrop::parse(v).map(|m| s.menu_backdrop = m).is_some());
    env("FARUST_BATTERY_CAP", &mut |v| parse_battery_cap(v).map(|c| s.battery_fps_cap = c).is_ok());
    env("FARUST_UPDATE_CHECK", &mut |v| parse_bool(v).map(|b| s.update_check = b).is_ok());
    env("FARUST_TELEMETRY", &mut |v| parse_bool(v).map(|b| s.telemetry = b).is_ok());
    env("FARUST_TELEMETRY_URL", &mut |v| {
        crate::telemetry::validate_telemetry_url(v).map(|u| s.telemetry_url = u).is_ok()
    });
    env("FARUST_STEAM_APP_ID", &mut |v| crate::steam_net::parse_app_id(v).map(|id| s.steam_app_id = id).is_ok());
    // Multipliers (`1.5`) map onto the percentage settings, clamped to the menu's range.
    env("FARUST_FX_DENSITY", &mut |v| {
        let pct = |f: f32| (f * 100.0).round().clamp(EFFECT_DENSITY_RANGE.0 as f32, EFFECT_DENSITY_RANGE.1 as f32);
        v.trim()
            .parse::<f32>()
            .ok()
            .filter(|f| f.is_finite() && *f > 0.0)
            .map(|f| s.effect_density = pct(f) as u16)
            .is_some()
    });
    env("FARUST_LOD_BIAS", &mut |v| {
        let pct = |f: f32| (f * 100.0).round().clamp(LOD_DETAIL_RANGE.0 as f32, LOD_DETAIL_RANGE.1 as f32);
        v.trim()
            .parse::<f32>()
            .ok()
            .filter(|f| f.is_finite() && *f > 0.0)
            .map(|f| s.lod_detail = pct(f) as u16)
            .is_some()
    });
    // Presence flags: any value (the historical behaviour).
    env("FARUST_PROFILE", &mut |v| {
        s.perf_overlay = v.trim().eq_ignore_ascii_case("overlay");
        true
    });
    env("FARUST_NO_RECORD", &mut |_| {
        s.record_replays = false;
        true
    });
    env("FARUST_NO_CRASH_REPORT", &mut |_| {
        s.crash_reports = false;
        true
    });
    applied
}

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// `s` with this process's environment overrides applied.
pub fn with_env(mut s: Settings) -> Settings {
    apply_env_overrides(&mut s, &process_env);
    s
}

/// Phase 93: the settings in effect for in-match code: [`input_settings`] plus the
/// environment overrides.
pub fn effective() -> Settings {
    with_env(input_settings())
}

/// Phase 93 live values (bit 63 = known): effect density % (bits 0..16), LOD detail %
/// (bits 16..32), scroll % (32..48), zoom % (48..63).
static LIVE_CACHE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn pack_live(s: &Settings) -> u64 {
    (1u64 << 63)
        | u64::from(s.effect_density)
        | u64::from(s.lod_detail) << 16
        | u64::from(s.scroll_speed) << 32
        | u64::from(s.zoom_speed & 0x7FFF) << 48
}

fn live_packed() -> u64 {
    use std::sync::atomic::Ordering::Relaxed;
    let t = THREAD_PACKED.with(|c| c.get()).0;
    if t != 0 {
        return t;
    }
    let c = LIVE_CACHE.load(Relaxed);
    if c >> 63 != 0 {
        return c;
    }
    let p = pack_live(&effective());
    LIVE_CACHE.store(p, Relaxed);
    p
}

/// Phase 94 packed low-end values (bit 63 = known): render scale % (bits 0..8, 0 = auto),
/// low-end mode (bit 8), battery frame cap (bits 16..32).
static LOW_END_CACHE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn pack_low_end(s: &Settings) -> u64 {
    let scale = match s.render_scale {
        RenderScale::Auto => 0,
        RenderScale::Percent(p) => u64::from(p.min(255)),
    };
    (1u64 << 63) | scale | u64::from(s.low_end) << 8 | u64::from(s.battery_fps_cap) << 16
}

/// Phase 94: `(render scale, low-end mode, battery frame cap)` in effect (thread override,
/// else the active settings with environment overrides; cached until [`set_active`]).
pub fn low_end_values() -> (RenderScale, bool, u16) {
    use std::sync::atomic::Ordering::Relaxed;
    let p = match thread_override() {
        Some(s) => pack_low_end(&s),
        None => {
            let c = LOW_END_CACHE.load(Relaxed);
            if c >> 63 != 0 {
                c
            } else {
                let p = pack_low_end(&with_env(active().unwrap_or_default()));
                LOW_END_CACHE.store(p, Relaxed);
                p
            }
        }
    };
    let scale = match (p & 0xFF) as u16 {
        0 => RenderScale::Auto,
        v => RenderScale::Percent(v),
    };
    (scale, (p >> 8) & 1 == 1, ((p >> 16) & 0xFFFF) as u16)
}

/// Phase 93: particle effect density multiplier (`effect_density` / `FARUST_FX_DENSITY`).
pub fn effect_density() -> f32 {
    f32::from((live_packed() & 0xFFFF) as u16) / 100.0
}

/// Phase 93: LOD detail multiplier (`lod_detail` / `FARUST_LOD_BIAS`; `2.0` keeps the full
/// meshes twice as far away). A `FARUST_LOD_BIAS` outside the menu range still applies as
/// given (it is a tuning knob too).
pub fn lod_detail() -> f32 {
    static ENV: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    let env = ENV.get_or_init(|| {
        std::env::var("FARUST_LOD_BIAS")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|f| f.is_finite() && *f > 0.0)
    });
    if let Some(f) = *env {
        return f;
    }
    f32::from(((live_packed() >> 16) & 0xFFFF) as u16) / 100.0
}

/// Phase 93: camera `(pan, zoom)` speed multipliers (`scroll_speed`, `zoom_speed`).
pub fn camera_speeds() -> (f32, f32) {
    let p = live_packed();
    (f32::from(((p >> 32) & 0xFFFF) as u16) / 100.0, f32::from(((p >> 48) & 0x7FFF) as u16) / 100.0)
}

/// Phase 93: linear gains `0.0..=1.0` of the audio buses (1.0 = the stock mix).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioVolumes {
    pub master: f32,
    pub music: f32,
    pub sfx: f32,
    pub voice: f32,
    pub ambient: f32,
    pub ui: f32,
}

impl Settings {
    pub fn audio_volumes(&self) -> AudioVolumes {
        let g = |v: u8| f32::from(v.min(100)) / 100.0;
        AudioVolumes {
            master: g(self.master_volume),
            music: g(self.music_volume),
            sfx: g(self.sfx_volume),
            voice: g(self.voice_volume),
            ambient: g(self.ambient_volume),
            ui: g(self.ui_volume),
        }
    }
}

/// Phase 93: bus volumes of the settings in effect.
pub fn audio_volumes() -> AudioVolumes {
    input_settings().audio_volumes()
}

/// Phase 93: always relay through the rendezvous server (`force_relay`, `FARUST_FORCE_RELAY`).
pub fn force_relay() -> bool {
    effective().force_relay
}

/// Phase 93: the F12 overlay is shown from the start of a match (`perf_overlay`,
/// `FARUST_PROFILE=overlay`).
pub fn perf_overlay() -> bool {
    effective().perf_overlay
}

/// Phase 86: the Steam App ID in effect (`steam_app_id`, `FARUST_STEAM_APP_ID`; `0` = off).
#[cfg_attr(not(feature = "steam"), allow(dead_code))]
pub fn steam_app_id() -> u32 {
    effective().steam_app_id
}

/// Phase 96: the opt-in update check is on (`update_check`, `FARUST_UPDATE_CHECK`).
pub fn update_check() -> bool {
    effective().update_check
}

/// Phase 93: write the automatic match replay (`record_replays`; `FARUST_NO_RECORD` and
/// `--no-record` turn it off).
pub fn record_replays() -> bool {
    effective().record_replays && !std::env::args().any(|a| a == "--no-record")
}

/// Phase 93: crash reports on (`crash_reports`, `FARUST_NO_CRASH_REPORT`). Read at panic time,
/// so it never takes the settings lock: the active settings publish it through an atomic.
pub fn crash_reports() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    match CRASH_FLAG.load(Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let on = effective().crash_reports;
            CRASH_FLAG.store(if on { 2 } else { 1 }, Relaxed);
            on
        }
    }
}

static CRASH_FLAG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Phase 117: opt-in telemetry flag (`telemetry`, `FARUST_TELEMETRY`, default off).
/// Read at panic time too, so it uses an atomic cache and never takes the settings lock.
pub fn telemetry_enabled() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    match TELEMETRY_FLAG.load(Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let on = effective().telemetry;
            TELEMETRY_FLAG.store(if on { 2 } else { 1 }, Relaxed);
            on
        }
    }
}

static TELEMETRY_FLAG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Phase 93: extra maps folder (`maps_dir`, `FARUST_MAPS_DIR`).
pub fn maps_dir() -> Option<PathBuf> {
    let d = effective().maps_dir;
    (!d.is_empty()).then(|| PathBuf::from(d))
}

/// Phase 93: mods folder override (`mods_dir`, `FARUST_MODS_DIR`).
pub fn mods_dir() -> Option<PathBuf> {
    let d = effective().mods_dir;
    (!d.is_empty()).then(|| PathBuf::from(d))
}

/// Phase 90: cached UI scale setting (bit 31 = known, low 16 bits = percent, 0 = auto, 1 = handheld).
static UI_SCALE_CACHE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Phase 90: DPI factor of the window the UI is drawn in (`f32` bits; 0 = unknown = 1.0).
static UI_DPI: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The UI scale setting in effect: `FARUST_UI_SCALE=auto|75..200` overrides the active /
/// file settings. Cached; [`set_active`] resets it.
pub fn ui_scale_setting() -> UiScale {
    use std::sync::atomic::Ordering::Relaxed;
    let c = UI_SCALE_CACHE.load(Relaxed);
    if c & (1 << 31) != 0 {
        let p = (c & 0xFFFF) as u16;
        return match p {
            0 => UiScale::Auto,
            1 => UiScale::Handheld,
            p => UiScale::Percent(p),
        };
    }
    let s = effective().ui_scale;
    let p = match s {
        UiScale::Auto => 0,
        UiScale::Handheld => 1,
        UiScale::Percent(p) => u32::from(p),
    };
    UI_SCALE_CACHE.store((1 << 31) | p, Relaxed);
    s
}

/// Records the DPI factor of the window the UI is drawn in (winit `scale_factor`).
pub fn set_ui_dpi(dpi: f64) {
    let v = if dpi.is_finite() && dpi > 0.0 { dpi as f32 } else { 1.0 };
    UI_DPI.store(v.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

pub fn ui_dpi() -> f32 {
    let b = UI_DPI.load(std::sync::atomic::Ordering::Relaxed);
    if b == 0 { 1.0 } else { f32::from_bits(b) }
}

/// Phase 90: UI scale for a `w`×`h` physical-pixel window under the active settings.
pub fn ui_scale_for(w: u32, h: u32) -> f32 {
    effective_ui_scale(ui_scale_setting(), w, h, ui_dpi())
}

/// Phase 39: cached accessibility flags (bit 0 = known, 1 = colour-blind, 2 = mouse swap,
/// 3 = subtitles, 4 = Phase 140 unit outline, 5/6 = Phase 149 panel / battlefield symbols). Read per unit per frame, so never clone the settings on the hot path.
static ACCESS_FLAGS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Phase 42: cached HDR post-processing settings (bit 0 = known, bit 1 = bloom,
/// bits 2..=3 = AaMode, bits 8..=15 = gamma_x100). Read per frame without locking/cloning.
static RENDER_POST_CACHE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn pack_post(s: &Settings) -> u32 {
    let gamma_x100 = s.gamma_x100.clamp(GAMMA_MIN_X100, GAMMA_MAX_X100);
    let aa_bits: u32 = match s.aa {
        AaMode::Off => 0,
        AaMode::Fxaa => 1,
        AaMode::Msaa4 => 2,
    };
    1 | (u32::from(s.bloom) << 1) | (aa_bits << 2) | (u32::from(gamma_x100) << 8)
}

fn render_post_packed() -> u32 {
    use std::sync::atomic::Ordering::Relaxed;
    let t = THREAD_PACKED.with(|c| c.get()).1;
    if t != 0 {
        return t;
    }
    let p = RENDER_POST_CACHE.load(Relaxed);
    if p & 1 != 0 {
        return p;
    }
    let packed = pack_post(&effective());
    RENDER_POST_CACHE.store(packed, Relaxed);
    packed
}

/// Phase 42: lock-free cached `(bloom_enabled, aa_mode, gamma)` for the renderer hot path.
pub fn render_post() -> (bool, AaMode, f32) {
    let p = render_post_packed();
    let bloom = (p & 2) != 0;
    let aa = match (p >> 2) & 3 {
        0 => AaMode::Off,
        1 => AaMode::Fxaa,
        _ => AaMode::Msaa4,
    };
    let gamma = ((p >> 8) & 0xFF).clamp(u32::from(GAMMA_MIN_X100), u32::from(GAMMA_MAX_X100)) as f32 / 100.0;
    (bloom, aa, gamma)
}

#[allow(dead_code)]
pub fn bloom_enabled() -> bool {
    render_post().0
}

#[allow(dead_code)]
pub fn aa_mode() -> AaMode {
    render_post().1
}

#[allow(dead_code)]
pub fn gamma() -> f32 {
    render_post().2
}

fn access_flags() -> u8 {
    use std::sync::atomic::Ordering::Relaxed;
    let f = ACCESS_FLAGS.load(Relaxed);
    if f & 1 != 0 {
        return f;
    }
    let s = effective();
    let cb = s.colorblind;
    let f = 1
        | u8::from(cb) << 1
        | u8::from(s.mouse_swap) << 2
        | u8::from(s.subtitles) << 3
        | u8::from(s.unit_outline) << 4
        | u8::from(s.panel_symbols) << 5
        | u8::from(s.battlefield_symbols) << 6;
    ACCESS_FLAGS.store(f, Relaxed);
    f
}

pub fn active() -> Option<Settings> {
    ACTIVE.read().ok().and_then(|g| g.clone())
}

/// Window hook: borderless fullscreen when the active settings ask for it.
pub fn apply_window_attrs(attrs: winit::window::WindowAttributes) -> winit::window::WindowAttributes {
    match active() {
        Some(s) if s.fullscreen => attrs.with_fullscreen(Some(winit::window::Fullscreen::Borderless(None))),
        _ => attrs,
    }
}

/// Surface present mode for the active settings (`Fifo` when none are active).
pub fn present_mode() -> wgpu::PresentMode {
    match active() {
        Some(s) if !s.vsync => wgpu::PresentMode::AutoNoVsync,
        Some(_) => wgpu::PresentMode::AutoVsync,
        None => wgpu::PresentMode::Fifo,
    }
}

/// Shadow quality for the active settings (`High` when none are active); `FARUST_SHADOWS=off|low|high`
/// overrides both.
pub fn shadow_quality() -> ShadowQuality {
    thread_override().unwrap_or_else(|| with_env(active().unwrap_or_default())).shadow_quality
}

/// Phase 76 water quality for the active settings (`High` when none are active);
/// `FARUST_WATER=off|low|high` overrides both.
pub fn water_quality() -> WaterQuality {
    thread_override().unwrap_or_else(|| with_env(active().unwrap_or_default())).water_quality
}

/// Whether camera edge scrolling is enabled (defaults to on without active settings).
pub fn edge_scroll_enabled() -> bool {
    active().is_none_or(|s| s.edge_scroll)
}

/// Settings for in-match input: the active settings, else (plain CLI `play`) the user's
/// `settings.ini` read once, else defaults. Tests always see defaults.
pub fn input_settings() -> Settings {
    if let Some(s) = active() {
        return s;
    }
    #[cfg(test)]
    {
        Settings::default()
    }
    #[cfg(not(test))]
    {
        static FILE: std::sync::OnceLock<Settings> = std::sync::OnceLock::new();
        FILE.get_or_init(|| settings_path().map(|p| Settings::load_from(&p).0).unwrap_or_default()).clone()
    }
}

/// Phase 175a: lock-free cached HUD display flags, tagged with the [`generation`] they were
/// read at (`gen << 8 | flags`; bit 0 = known, bit 1 = Classic theme, bit 2 = card_hotkeys,
/// bit 3 = reduced_motion, bit 4 = faf_all_queues_shift), so a [`set_active`] racing a reader
/// can never leave stale flags behind.
static HUD_SETTINGS_CACHE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn hud_settings_flags() -> u8 {
    use std::sync::atomic::Ordering::Relaxed;
    let cur_gen = generation();
    let c = HUD_SETTINGS_CACHE.load(Relaxed);
    if c & 1 != 0 && c >> 8 == cur_gen {
        return c as u8;
    }
    let s = effective();
    let f = 1
        | u8::from(s.ui_theme == UiTheme::Classic) << 1
        | u8::from(s.card_hotkeys) << 2
        | u8::from(s.reduced_motion) << 3
        | u8::from(s.faf_all_queues_shift) << 4;
    HUD_SETTINGS_CACHE.store(cur_gen << 8 | u64::from(f), Relaxed);
    f
}

/// Whether the command card grid hotkeys are enabled (`card_hotkeys`, or
/// `FARUST_CARD_HOTKEYS=1`).
pub fn card_hotkeys_enabled() -> bool {
    hud_settings_flags() & 4 != 0
}

/// Phase 39: colour-blind safe army colours (`FARUST_COLORBLIND=1` overrides).
pub fn colorblind() -> bool {
    access_flags() & 2 != 0
}

/// Phase 110: the opt-in chat word filter (`chat_filter`; read when chat is shown, not per frame).
pub fn chat_filter() -> bool {
    effective().chat_filter
}

/// Phase 173: FAF-era interaction toggles (all default off = FA behaviour).
pub fn faf_smart_select() -> bool {
    effective().faf_smart_select
}
pub fn faf_all_queues_shift() -> bool {
    // Read every frame by the pending-order overlays: the cached flag.
    hud_settings_flags() & 16 != 0
}
pub fn faf_reclaim_labels() -> bool {
    effective().faf_reclaim_labels
}
pub fn faf_area_orders() -> bool {
    effective().faf_area_orders
}
pub fn faf_copy_paste() -> bool {
    effective().faf_copy_paste
}
pub fn faf_order_feedback() -> bool {
    effective().faf_order_feedback
}

/// Phase 174: writes the first-time hint state (on / off, hints shown) to `settings.ini` and
/// the active settings, so a hint is not shown again in later matches. No-op in tests and
/// without a config dir.
pub fn persist_hints(enabled: bool, seen: &str) {
    let seen = crate::hints::normalize_seen(seen);
    if let Ok(mut g) = ACTIVE.write()
        && let Some(s) = g.as_mut()
    {
        s.hints = enabled;
        s.hints_seen = seen.clone();
    }
    if cfg!(test) {
        return;
    }
    if let Some(path) = settings_path() {
        let (mut s, _) = Settings::load_from(&path);
        if s.hints_seen != seen || s.hints != enabled {
            s.hints = enabled;
            s.hints_seen = seen;
            let _ = s.save_to(&path);
        }
    }
}

/// Phase 169: menus skip transitions and backdrop drift (`reduced_motion`,
/// `FARUST_REDUCED_MOTION`).
pub fn reduced_motion() -> bool {
    // Asked several times per HUD frame: the cached flag, not a settings clone per call.
    hud_settings_flags() & 8 != 0
}

/// Phase 140: team-coloured unit rim (`unit_outline`, `FARUST_UNIT_OUTLINE`).
pub fn unit_outline() -> bool {
    access_flags() & 16 != 0
}

/// Phase 149: symbols instead of unit pictures in the panels (`panel_symbols`,
/// `FARUST_PANEL_SYMBOLS`; content factions always use symbols).
pub fn panel_symbols() -> bool {
    access_flags() & 32 != 0
}

/// Phase 149: unit symbols on the battlefield (`battlefield_symbols`,
/// `FARUST_BATTLEFIELD_SYMBOLS`).
pub fn battlefield_symbols() -> bool {
    access_flags() & 64 != 0
}

/// Phase 140: rim strength the unit shader gets (`0` = off).
pub fn unit_outline_strength() -> f32 {
    if unit_outline() { UNIT_OUTLINE_STRENGTH } else { 0.0 }
}

/// Phase 140: rim strength of the `unit_outline` option.
pub const UNIT_OUTLINE_STRENGTH: f32 = 1.0;

/// Phase 39: left / right mouse buttons swapped in matches.
pub fn mouse_swap() -> bool {
    access_flags() & 4 != 0
}

/// Phase 39: captions for announcer voice lines.
pub fn subtitles() -> bool {
    access_flags() & 8 != 0
}

/// Active UI visual theme (`FARUST_UI_THEME` env var overrides `settings.ini`, default `Modern`).
pub fn ui_theme() -> UiTheme {
    if hud_settings_flags() & 2 != 0 { UiTheme::Classic } else { UiTheme::Modern }
}

/// The interface typeface to load: the `ui_font` setting (`FARUST_UI_FONT`), except that the
/// Classic theme always asks for the FA fonts ("Classic stays exactly as it is").
pub fn ui_font() -> UiFont {
    let s = effective();
    if s.ui_theme == UiTheme::Classic { UiFont::Fa } else { s.ui_font }
}

/// SEB-23: lock-free cached HUD finish + graphics preset, tagged with the
/// [`generation`] they were read at (same scheme as [`hud_settings_flags`]).
/// `hud_finish()` and `panel_blur_active()` run per HUD widget (every button,
/// panel and order tile); resolving them through `effective()` re-reads the
/// environment on every call, which cost the Modern command cluster ~0.14 ms
/// a frame. Packing: bit 0 = known, bits 1..3 = finish, bits 4..7 = preset
/// (`0` = custom, else the `ALL` index + 1).
static HUD_FINISH_CACHE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn hud_finish_cached() -> (HudFinish, Option<crate::first_run::GraphicsPreset>) {
    use std::sync::atomic::Ordering::Relaxed;
    let cur_gen = generation();
    let c = HUD_FINISH_CACHE.load(Relaxed);
    if c & 1 != 0 && c >> 8 == cur_gen {
        let finish = match (c >> 1) & 0x3 {
            0 => HudFinish::Solid,
            1 => HudFinish::LiquidGlass,
            2 => HudFinish::FrostedIce,
            _ => HudFinish::Clean,
        };
        let preset = match (c >> 4) & 0x7 {
            0 => None,
            i => crate::first_run::GraphicsPreset::ALL.get(i as usize - 1).copied(),
        };
        return (finish, preset);
    }
    let s = effective();
    let finish = s.hud_finish;
    let preset = crate::first_run::GraphicsPreset::matching(&s);
    let f = match finish {
        HudFinish::Solid => 0,
        HudFinish::LiquidGlass => 1,
        HudFinish::FrostedIce => 2,
        HudFinish::Clean => 3,
    };
    let p =
        preset.and_then(|g| crate::first_run::GraphicsPreset::ALL.iter().position(|a| *a == g)).map_or(0, |i| i + 1);
    HUD_FINISH_CACHE.store(cur_gen << 8 | 1 | (f << 1) | ((p as u64) << 4), Relaxed);
    (finish, preset)
}

/// Phase 261: active Modern HUD finish (`FARUST_HUD_FINISH`, default liquid glass).
pub fn hud_finish() -> HudFinish {
    hud_finish_cached().0
}

/// Phase 263: set by the renderer once the adapter is known (whether the
/// LDR target format is filterable). Defaults to supported; headless CPU
/// paths never draw, so the default cannot change their behaviour.
static PANEL_BLUR_SUPPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_panel_blur_supported(supported: bool) {
    PANEL_BLUR_SUPPORTED.store(supported, std::sync::atomic::Ordering::Relaxed);
}

/// Phase 263: whether panel backdrop blur runs this frame (Modern only;
/// solid fallback at the LOW/MINIMUM preset or without adapter support).
/// SEB-23: finish + preset come from the lock-free cache; adapter support is
/// still read live (the renderer sets it without bumping [`generation`]).
pub fn panel_blur_active(classic: bool) -> bool {
    let (finish, preset) = hud_finish_cached();
    crate::panel_blur::blur_active(
        finish,
        classic,
        preset,
        PANEL_BLUR_SUPPORTED.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// Active localization language (`FARUST_LANG` env var overrides `settings.ini`, default `"us"`).
pub fn language() -> String {
    static CACHE: RwLock<Option<(u64, String)>> = RwLock::new(None);
    let cur_gen = generation();
    if let Ok(g) = CACHE.read()
        && let Some((cached_gen, ref lang)) = *g
        && cached_gen == cur_gen
    {
        return lang.clone();
    }
    let lang = effective().language;
    if let Ok(mut g) = CACHE.write() {
        *g = Some((cur_gen, lang.clone()));
    }
    lang
}

/// Active rendezvous server address (`FARUST_RENDEZVOUS` env var overrides `settings.ini`).
/// Phase 276: with nothing set (empty, or the pre-276 loopback default an
/// untouched install saved), the first entry of the built-in default list
/// is returned; use [`effective_rendezvous_list`] to try them all. An
/// explicit setting (including an explicit public address) always wins.
pub fn effective_rendezvous(override_s: Option<&Settings>) -> String {
    effective_rendezvous_list(override_s)
        .into_iter()
        .next()
        .unwrap_or_else(|| crate::rendezvous::DEFAULT_ADDR.to_string())
}

/// Phase 276: every rendezvous address to try, in order.
pub fn effective_rendezvous_list(override_s: Option<&Settings>) -> Vec<String> {
    if let Ok(v) = std::env::var("FARUST_RENDEZVOUS")
        && !v.trim().is_empty()
    {
        return vec![v.trim().to_string()];
    }
    let s = with_env(override_s.cloned().unwrap_or_else(input_settings));
    let addrs = crate::rendezvous::resolve_server_addrs(&s.rendezvous_server);
    // Tests never talk to a machine other than this one: with nothing set explicitly, a test
    // build drops the public default and keeps loopback (a test that hosts a lobby would
    // otherwise register it with the public server wherever that server is reachable).
    #[cfg(test)]
    let addrs: Vec<String> = {
        let mut a = addrs;
        a.retain(|x| x != crate::rendezvous::PUBLIC_DEFAULT_ADDR);
        if a.is_empty() {
            a.push(crate::rendezvous::DEFAULT_ADDR.to_string());
        }
        a
    };
    addrs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #105: options saved in a match change nothing else in the file.
    #[test]
    fn saving_changes_keeps_everything_else_in_the_file() {
        let ini = std::env::temp_dir().join(format!("farust-105-changes-{}.ini", std::process::id()));
        let before = Settings::default();
        // Stored since `before` was read.
        let stored = Settings { player_name: "Later".into(), music_volume: 12, ..Settings::default() };
        stored.save_to(&ini).unwrap();
        let after = Settings { master_volume: 33, ..before.clone() };
        after.save_changes_to(&before, &ini).unwrap();
        assert_eq!(Settings::load_from(&ini).0, Settings { master_volume: 33, ..stored });
        std::fs::remove_file(&ini).unwrap();
        // Without a file all of them are written.
        after.save_changes_to(&before, &ini).unwrap();
        assert_eq!(Settings::load_from(&ini).0, after);
        // An unreadable file is left alone.
        std::fs::remove_file(&ini).unwrap();
        std::fs::create_dir(&ini).unwrap();
        assert!(after.save_changes_to(&before, &ini).is_err());
        std::fs::remove_dir(&ini).unwrap();
    }

    /// Tests must not reach the public server: the built-in default list loses it in a test
    /// build, and what is left is loopback.
    #[test]
    fn test_builds_never_default_to_the_public_rendezvous() {
        if std::env::var_os("FARUST_RENDEZVOUS").is_some() {
            return;
        }
        for setting in ["", crate::rendezvous::DEFAULT_ADDR] {
            let s = Settings { rendezvous_server: setting.to_string(), ..Settings::default() };
            let list = effective_rendezvous_list(Some(&s));
            assert_eq!(list, [crate::rendezvous::DEFAULT_ADDR], "{setting:?}");
            assert_eq!(effective_rendezvous(Some(&s)), crate::rendezvous::DEFAULT_ADDR);
        }
    }

    /// SEB-23: the lock-free finish/preset cache agrees with the uncached
    /// resolution (read-only: no global is touched, so parallel tests are safe).
    #[test]
    fn hud_finish_cache_matches_effective() {
        let s = effective();
        assert_eq!(hud_finish(), s.hud_finish);
        let (finish, preset) = hud_finish_cached();
        assert_eq!(finish, s.hud_finish);
        assert_eq!(preset, crate::first_run::GraphicsPreset::matching(&s));
        for classic in [false, true] {
            assert_eq!(
                panel_blur_active(classic),
                crate::panel_blur::blur_active(
                    s.hud_finish,
                    classic,
                    crate::first_run::GraphicsPreset::matching(&s),
                    PANEL_BLUR_SUPPORTED.load(std::sync::atomic::Ordering::Relaxed),
                ),
                "classic={classic}"
            );
        }
    }

    /// Phase 111: the handheld preset is the largest scale with a 1280×720 logical canvas.
    #[test]
    fn handheld_ui_scale_fills_the_minimum_canvas() {
        assert_eq!(UiScale::parse("handheld"), Some(UiScale::Handheld));
        assert_eq!(UiScale::Handheld.key(), "handheld");
        assert!(UI_SCALE_PRESETS.contains(&UiScale::Handheld));
        assert_eq!(effective_ui_scale(UiScale::Handheld, 1280, 800, 1.0), 1.0);
        assert_eq!(effective_ui_scale(UiScale::Handheld, 1920, 1080, 1.0), 1.5);
        assert_eq!(effective_ui_scale(UiScale::Handheld, 1920, 1200, 1.0), 1.5);
        assert_eq!(effective_ui_scale(UiScale::Handheld, 3840, 2160, 1.0), 2.0);
        let st = Settings { ui_scale: UiScale::Handheld, ..Settings::default() };
        let (back, errs) = Settings::parse(&st.to_ini());
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(back.ui_scale, UiScale::Handheld);
    }

    #[test]
    fn round_trip_preserves_every_key() {
        let s = Settings {
            resolution: (1920, 1080),
            fullscreen: true,
            vsync: false,
            shadow_quality: ShadowQuality::Low,
            water_quality: WaterQuality::Low,
            master_volume: 35,
            music_volume: 0,
            sfx_volume: 100,
            default_faction: 2,
            player_name: "Red Leader 7".into(),
            edge_scroll: false,
            last_host: "192.168.1.20:15400".into(),
            card_hotkeys: true,
            ui_theme: UiTheme::Classic,
            hud_finish: HudFinish::FrostedIce,
            ui_font: UiFont::Fa,
            language: "de".into(),
            rendezvous_server: "relay.example.org:15050".into(),
            colorblind: true,
            mouse_swap: true,
            subtitles: false,
            bloom: false,
            aa: AaMode::Fxaa,
            gamma_x100: 125,
            mods: vec!["heavy-tanks-001".into(), "extra-units".into()],
            keys: {
                let mut k = crate::keymap::KeyMap::default();
                k.set_from_setting("build_factory", "Ctrl+Shift+K").unwrap();
                k.set_from_setting("toggle_repeat", "").unwrap();
                k
            },
            ui_scale: UiScale::Percent(150),
            gamepad: false,
            pad_deadzone: 30,
            pad_speed: 175,
            pad_invert_y: true,
            pad: {
                let mut p = crate::gamepad::PadMap::default();
                p.set_from_setting("a", "command").unwrap();
                p.set_from_setting("dpad_left", "").unwrap();
                p
            },
            game_dir: "/games/Supreme Commander Forged Alliance".into(),
            first_run_done: true,
            table_sort: "replays=2:asc".into(),
            last_skirmish: String::new(),
            skirmish_presets: String::new(),
            favourite_maps: String::new(),
            recent_maps: String::new(),
            voice_volume: 55,
            ambient_volume: 0,
            ui_volume: 80,
            effect_density: 150,
            lod_detail: 75,
            perf_overlay: true,
            scroll_speed: 250,
            zoom_speed: 40,
            force_relay: true,
            record_replays: false,
            crash_reports: false,
            maps_dir: "/srv/fa maps".into(),
            mods_dir: "C:\\Games\\farust mods".into(),
            render_scale: RenderScale::Auto,
            low_end: true,
            battery_fps_cap: 45,
            update_check: true,
            steam_app_id: 2_000_000,
            unit_outline: true,
            panel_symbols: true,
            battlefield_symbols: true,
            chat_filter: true,
            faf_smart_select: true,
            faf_all_queues_shift: true,
            faf_reclaim_labels: true,
            faf_area_orders: true,
            faf_copy_paste: true,
            faf_order_feedback: true,
            hints: false,
            hints_seen: "stall,shield".into(),
            reduced_motion: true,
            notif_sound_ask: false,
            notif_sound_gift: false,
            notif_sound_attack: true,
            notif_sound_commander: false,
            notif_sound_build: true,
            notif_sound_network: false,
            menu_backdrop: MenuBackdrop::Battle,
            telemetry: true,
            telemetry_url: "https://telemetry.example.org/v1/telemetry".into(),
            unknown: vec![("hud_glow".into(), "on".into())],
        };
        let text = s.to_ini();
        for k in KEYS {
            assert!(text.contains(&format!("{k}=")), "{k} missing in\n{text}");
        }
        assert!(text.contains("\nkey.build_factory=Ctrl+Shift+K\n"), "{text}");
        assert!(text.contains("\nkey.toggle_repeat=\n"), "{text}");
        assert!(text.contains("\nkey.bookmark_save_1=Ctrl+F7\n"), "{text}");
        assert_eq!(s.get("key.build_factory").as_deref(), Some("Ctrl+Shift+K"));
        let (back, warnings) = Settings::parse(&text);
        // The kept unknown key is reported on every load, nothing else.
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("unknown key 'hud_glow' (kept)"), "{warnings:?}");
        assert_eq!(back, s);
        // Defaults round-trip too.
        assert_eq!(Settings::parse(&Settings::default().to_ini()).0, Settings::default());
    }

    /// Phase 94: render scale, low-end mode and battery cap parse, validate and pack.
    #[test]
    fn low_end_keys_parse_and_validate() {
        let mut s = Settings::default();
        assert_eq!(s.render_scale, RenderScale::Percent(100));
        assert!(!s.low_end);
        assert_eq!(s.battery_fps_cap, BATTERY_CAP_DEFAULT);
        s.set("render_scale", "75%").unwrap();
        assert_eq!(s.render_scale, RenderScale::Percent(75));
        s.set("render_scale", "AUTO").unwrap();
        assert_eq!(s.render_scale, RenderScale::Auto);
        assert!(s.set("render_scale", "40").is_err() && s.set("render_scale", "120").is_err());
        assert_eq!(s.render_scale, RenderScale::Auto, "invalid values leave it");
        s.set("battery_fps_cap", "off").unwrap();
        assert_eq!(s.battery_fps_cap, 0);
        s.set("battery_fps_cap", "45").unwrap();
        assert_eq!(s.battery_fps_cap, 45);
        assert!(s.set("battery_fps_cap", "5").is_err());
        s.set("low_end", "on").unwrap();
        assert!(s.low_end);
        // The cycler visits every preset and wraps.
        let mut r = RenderScale::Percent(100);
        for _ in 0..RENDER_SCALE_PRESETS.len() {
            r = r.next_preset();
        }
        assert_eq!(r, RenderScale::Percent(100));
        assert_eq!(RenderScale::Percent(67).next_preset(), RenderScale::Percent(50));
        assert_eq!(RenderScale::Auto.label(), "AUTO");
        // Thread override reaches the packed accessor.
        let v = with_thread_override(s.clone(), low_end_values);
        assert_eq!(v, (RenderScale::Auto, true, 45));
        let p = pack_low_end(&Settings { render_scale: RenderScale::Percent(85), ..Settings::default() });
        assert_eq!(p & 0xFF, 85);
    }

    /// Phase 92: a clean profile needs the first-run wizard; a profile written before Phase 92
    /// (no `first_run_done` key) does not; an explicit `false` does.
    #[test]
    fn first_run_flag_defaults_and_legacy_profiles() {
        assert!(!Settings::default().first_run_done);
        assert!(!Settings::parse("").0.first_run_done);
        assert!(!Settings::parse("# only a comment\n").0.first_run_done);
        assert!(Settings::parse("resolution=1920x1080\n").0.first_run_done);
        assert!(!Settings::parse("resolution=1920x1080\nfirst_run_done=false\n").0.first_run_done);
        let (s, w) = Settings::parse("game_dir=  /opt/fa  \nfirst_run_done=true\n");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(s.game_dir, "/opt/fa");
        assert!(Settings::parse("game_dir=a\u{7}b\n").1.len() == 1);
    }

    #[test]
    fn invalid_values_fall_back_to_defaults_with_warnings() {
        let text = "# comment\n\
                    resolution = 100x50\n\
                    fullscreen=maybe\n\
                    master_volume=140\n\
                    music_volume= 25 \n\
                    default_faction=CYBRAN\n\
                    player_name=\n\
                    last_host=nohost\n\
                    shadow_quality=ultra\n\
                    water_quality=ocean\n\
                    bogus=1\n\
                    no equals sign\n\
                    vsync=off\n";
        let (s, w) = Settings::parse(text);
        let d = Settings::default();
        assert_eq!(s.resolution, d.resolution);
        assert_eq!(s.fullscreen, d.fullscreen);
        assert_eq!(s.master_volume, d.master_volume);
        assert_eq!(s.music_volume, 25);
        assert_eq!(s.default_faction, 2);
        assert_eq!(s.player_name, d.player_name);
        assert_eq!(s.last_host, d.last_host);
        assert_eq!(s.shadow_quality, d.shadow_quality);
        assert_eq!(s.water_quality, d.water_quality);
        assert!(!s.vsync);
        assert_eq!(w.len(), 9, "{w:?}");
        assert!(w.iter().any(|m| m.contains("unknown key 'bogus'")));
        assert!(w.iter().any(|m| m.starts_with("line 12") && m.contains("missing '='")));
    }

    #[test]
    fn phase142b_auto_scale_shrinks_at_1440p_and_4k() {
        assert_eq!(auto_ui_scale(1920, 1080, 1.0), 1.0);
        assert_eq!(auto_ui_scale(2560, 1440, 1.0), 1.0, "1440p default no longer 125 %");
        assert_eq!(auto_ui_scale(3840, 2160, 1.0), 1.5, "4K default 150 %, not 200 %");
    }

    #[test]
    fn validators() {
        assert_eq!(parse_resolution("2560X1440"), Ok((2560, 1440)));
        assert!(parse_resolution("1280").is_err());
        assert!(parse_resolution("99999x10").is_err());
        assert_eq!(validate_name("  Ace  ").as_deref(), Ok("Ace"));
        assert!(validate_name("a=b").is_err());
        assert!(validate_name(&"x".repeat(MAX_NAME_LEN + 1)).is_err());
        assert!(validate_host_addr("example.org:15000").is_ok());
        assert!(validate_host_addr("[::1]:15000").is_ok());
        assert!(validate_host_addr("host:0").is_err());
        assert!(validate_host_addr(":15000").is_err());
        assert!(validate_host_addr("host:99999").is_err());
        assert_eq!(ShadowQuality::parse("HIGH"), Some(ShadowQuality::High));
        // Pre-Phase-75 settings files may still say `medium`.
        assert_eq!(ShadowQuality::parse("medium"), Some(ShadowQuality::High));
        assert_eq!(ShadowQuality::parse(" Off "), Some(ShadowQuality::Off));
        assert_eq!(ShadowQuality::parse("ultra"), None);
        assert_eq!(WaterQuality::parse(" LOW "), Some(WaterQuality::Low));
        assert_eq!(WaterQuality::parse("medium"), None);
        assert!(!WaterQuality::Off.enabled() && WaterQuality::High.enabled());
    }

    #[test]
    fn shadow_quality_hook_defaults_and_follows_active() {
        // No active settings: High. (`FARUST_SHADOWS` is not set in the test environment.)
        if std::env::var_os("FARUST_SHADOWS").is_some() {
            return;
        }
        let prev = active();
        set_active(None);
        assert_eq!(shadow_quality(), ShadowQuality::High);
        assert!(shadow_quality().enabled());
        let low = Settings { shadow_quality: ShadowQuality::Low, ..Settings::default() };
        set_active(Some(low));
        assert_eq!(shadow_quality(), ShadowQuality::Low);
        let off = Settings { shadow_quality: ShadowQuality::Off, ..Settings::default() };
        set_active(Some(off));
        assert!(!shadow_quality().enabled());
        // Phase 76: same hook for the water quality (serialized here: both use the global).
        if std::env::var_os("FARUST_WATER").is_none() {
            set_active(None);
            assert_eq!(water_quality(), WaterQuality::High);
            set_active(Some(Settings { water_quality: WaterQuality::Off, ..Settings::default() }));
            assert_eq!(water_quality(), WaterQuality::Off);
        }
        set_active(prev);
    }

    /// Phase 93: an old file is upgraded in place on load, with a backup of the original.
    #[test]
    fn load_upgrading_rewrites_old_files_with_a_backup() {
        let dir = std::env::temp_dir().join(format!("farust-settings-upgrade-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let old = "# FARust settings\nshadow_quality=medium\nmusic_volume=80\nplayer_name=Old\n";
        std::fs::write(&path, old).unwrap();
        let s = load_upgrading(&path);
        assert_eq!((s.shadow_quality, s.music_volume, s.player_name.as_str()), (ShadowQuality::High, 100, "Old"));
        assert!(s.first_run_done);
        let now = std::fs::read_to_string(&path).unwrap();
        assert!(now.contains(&format!("\nschema={}\n", crate::settings_migrate::SCHEMA_VERSION)), "{now}");
        assert_eq!(std::fs::read_to_string(dir.join("settings.ini.schema1.bak")).unwrap(), old);
        assert_eq!(Settings::migration_of(&now), (crate::settings_migrate::SCHEMA_VERSION, Vec::new()));
        // A current file is left alone.
        let again = load_upgrading(&path);
        assert_eq!(again, s);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), now);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 93: env overrides map onto settings; the live caches follow `set_active`.
    #[test]
    fn env_overrides_and_live_values() {
        let mut s = Settings::default();
        let env = |n: &str| match n {
            "FARUST_SHADOWS" => Some("off".to_string()),
            "FARUST_FX_DENSITY" => Some("9".to_string()),
            "FARUST_NO_RECORD" => Some(String::new()),
            "FARUST_GAMMA" => Some("bogus".to_string()),
            _ => None,
        };
        let applied = apply_env_overrides(&mut s, &env);
        assert_eq!(applied, vec!["FARUST_SHADOWS", "FARUST_FX_DENSITY", "FARUST_NO_RECORD"]);
        assert_eq!(s.shadow_quality, ShadowQuality::Off);
        assert_eq!(s.effect_density, EFFECT_DENSITY_RANGE.1, "clamped to the menu range");
        assert!(!s.record_replays);
        assert_eq!(s.gamma_x100, GAMMA_DEFAULT_X100, "invalid values are ignored");
        // Thread override: only this thread sees it.
        let fast = Settings { effect_density: 50, aa: AaMode::Off, ..Settings::default() };
        with_thread_override(fast, || {
            assert!((effect_density() - 0.5).abs() < 1e-6);
            assert_eq!(render_post().1, AaMode::Off);
            std::thread::spawn(|| assert_eq!(effect_density() > 0.5, std::env::var_os("FARUST_FX_DENSITY").is_none()))
                .join()
                .unwrap();
        });
        let v = Settings { music_volume: 40, ui_volume: 0, ..Settings::default() }.audio_volumes();
        assert_eq!((v.master, v.music, v.ui), (1.0, 0.4, 0.0));
    }

    #[test]
    fn save_and_load_file() {
        let dir = std::env::temp_dir().join(format!("farust-settings-{}", std::process::id()));
        let path = dir.join("sub").join(FILE_NAME);
        let s = Settings { player_name: "Saver".into(), sfx_volume: 12, ..Settings::default() };
        s.save_to(&path).unwrap();
        let (back, w) = Settings::load_from(&path);
        assert!(w.is_empty());
        assert_eq!(back, s);
        let _ = std::fs::remove_dir_all(&dir);
        // Missing file = defaults, no warnings.
        let (d, w) = Settings::load_from(&dir.join("missing.ini"));
        assert_eq!(d, Settings::default());
        assert!(w.is_empty());
    }

    #[test]
    fn ui_theme_and_rendezvous_round_trip_and_defaults() {
        assert_eq!(UiTheme::parse("CLASSIC"), Some(UiTheme::Classic));
        assert_eq!(UiTheme::parse("fa"), Some(UiTheme::Classic));
        assert_eq!(UiTheme::parse("modern"), Some(UiTheme::Modern));
        assert_eq!(UiTheme::parse("unknown"), None);

        let (s, w) = Settings::parse("ui_theme=retro\nrendezvous_server=badaddr\n");
        assert_eq!(s.ui_theme, UiTheme::Modern);
        assert_eq!(s.rendezvous_server, "", "Phase 276: an invalid value falls back to 'nothing set'");
        assert_eq!(w.len(), 2, "{w:?}");

        let (c, cw) = Settings::parse("ui_theme=classic\nlanguage=DE\nrendezvous_server=10.0.0.5:15050\n");
        assert!(cw.is_empty(), "{cw:?}");
        assert_eq!(c.ui_theme, UiTheme::Classic);
        assert_eq!(c.language, "de");
        assert_eq!(c.rendezvous_server, "10.0.0.5:15050");
        assert_eq!(c.get("ui_theme").as_deref(), Some("classic"));
        assert_eq!(c.get("language").as_deref(), Some("de"));
        assert_eq!(c.get("rendezvous_server").as_deref(), Some("10.0.0.5:15050"));

        assert_eq!(Settings::default().ui_font, UiFont::Noto);
        assert_eq!(UiFont::parse("FA"), Some(UiFont::Fa));
        assert_eq!(UiFont::parse("noto"), Some(UiFont::Noto));
        assert_eq!(UiFont::parse("comic"), None);
        let (f, fw) = Settings::parse("ui_font=fa\n");
        assert!(fw.is_empty(), "{fw:?}");
        assert_eq!((f.ui_font, f.get("ui_font").as_deref()), (UiFont::Fa, Some("fa")));

        let (bad, bw) = Settings::parse("language=123!!\n");
        assert_eq!(bad.language, "us");
        assert_eq!(bw.len(), 1, "{bw:?}");
        assert_eq!(validate_language("en_US").as_deref(), Ok("us"));
        assert_eq!(validate_language("de-DE").as_deref(), Ok("de"));
        assert_eq!(validate_language("fr").as_deref(), Ok("fr"));
    }

    #[test]
    fn phase42_hdr_post_settings_round_trip_and_cache() {
        assert_eq!(AaMode::parse("OFF"), Some(AaMode::Off));
        assert_eq!(AaMode::parse("fxaa"), Some(AaMode::Fxaa));
        assert_eq!(AaMode::parse("MSAA4"), Some(AaMode::Msaa4));
        assert_eq!(AaMode::parse("taa"), None);
        assert_eq!(AaMode::Off.sample_count(), 1);
        assert_eq!(AaMode::Fxaa.sample_count(), 1);
        assert_eq!(AaMode::Msaa4.sample_count(), 4);

        assert_eq!(parse_gamma_x100("0.8"), Ok(80));
        assert_eq!(parse_gamma_x100("1.00"), Ok(100));
        assert_eq!(parse_gamma_x100("1.4"), Ok(140));
        assert!(parse_gamma_x100("0.79").is_err());
        assert!(parse_gamma_x100("1.41").is_err());
        assert!(parse_gamma_x100("nan").is_err());

        let (s, w) = Settings::parse("bloom=off\naa=fxaa\ngamma=1.15\n");
        assert!(w.is_empty(), "{w:?}");
        assert!(!s.bloom);
        assert_eq!(s.aa, AaMode::Fxaa);
        assert_eq!(s.gamma_x100, 115);
        assert_eq!(s.get("bloom").as_deref(), Some("off"));
        assert_eq!(s.get("aa").as_deref(), Some("fxaa"));
        assert_eq!(s.get("gamma").as_deref(), Some("1.15"));

        let (bad, bw) = Settings::parse("bloom=maybe\naa=ssaa\ngamma=2.5\n");
        assert_eq!(bw.len(), 3, "{bw:?}");
        assert!(bad.bloom);
        assert_eq!(bad.aa, AaMode::Msaa4);
        assert_eq!(bad.gamma_x100, GAMMA_DEFAULT_X100);

        let prev = active();
        set_active(Some(s));
        let (bl, aa, gam) = render_post();
        assert!(!bl);
        assert_eq!(aa, AaMode::Fxaa);
        assert!((gam - 1.15).abs() < 1e-5);
        set_active(prev);
    }
}
