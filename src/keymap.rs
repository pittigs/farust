//! Phase 23 remappable key bindings.
//!
//! A [`KeyMap`] maps every in-match [`Action`] to zero or more [`KeyChord`]s (`key` plus
//! `Ctrl`/`Shift`/`Alt`). Defaults equal the hard-wired bindings of earlier phases. Bindings
//! are stored in `settings.ini` as `key.<action>=Ctrl+Shift+K` (several chords separated by
//! `,`; an empty value unbinds) and edited on the Options → Keys screen.
//!
//! Lookup is exact on the modifiers first; actions marked [`Flex::Shift`] also match with
//! an extra `Shift` (which then means "×5" / "queue"), and [`Flex::Any`] actions (control
//! groups) ignore `Ctrl`/`Shift` entirely (`Ctrl` assigns, `Ctrl+Shift` adds, `Shift`
//! recalls additively). Command-card grid slots live in their own [`Ctx::Card`] context,
//! active only while card hotkeys are enabled and a builder or factory is selected, so they
//! never conflict with the global bindings.

use std::sync::OnceLock;

use winit::keyboard::KeyCode;

/// One in-match action that can be bound to keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    CancelOrMenu,
    ChatAll,
    ChatAllies,
    ScoreScreen,
    QuickSave,
    QuickLoad,
    /// Phase 147: file a playtest report of this exact moment (note box).
    PlaytestCapture,
    SelectAcu,
    SelectFactories,
    SelectArmy,
    IdleEngineer,
    ReplayPerspective,
    ReplayBack,
    ReplayForward,
    ReplayStart,
    CenterSelection,
    ResetCamera,
    PanUp,
    PanDown,
    PanLeft,
    PanRight,
    OrbitLeft,
    OrbitRight,
    AttackMove,
    Stop,
    BuildFactory,
    BuildExtractor,
    BuildGenerator,
    BuildPointDefense,
    BuildRadar,
    ProduceEngineer,
    ProduceTank,
    ProduceBot,
    ProduceArtillery,
    OverchargeNearest,
    UnloadMode,
    Enhance,
    EnhanceCycle,
    ToggleShield,
    ToggleRepeat,
    /// Phase 70: lend the selected units to the co-op partner / nearest ally.
    GiveToAlly,
    /// Phase 195: open / close the team resource sharing panel.
    TeamShare,
    Pause,
    SpeedUp,
    SpeedDown,
    ToggleAi,
    ToggleFog,
    ToggleProfiler,
    OrderMove,
    OrderPatrol,
    OrderAssist,
    OrderGuard,
    OrderRepair,
    OrderReclaim,
    OrderLoad,
    OrderOvercharge,
    OrderLaunchMissile,
    CardNextTab,
    /// Phase 36: hotbuild group cycles and build templates.
    HotbuildFactory,
    HotbuildDefense,
    HotbuildEconomy,
    HotbuildIntel,
    TemplateSave,
    TemplateCycle,
    /// Phase 72 caster tools (spectate sessions).
    CasterGraphs,
    CasterGraphSeries,
    CasterPip,
    CasterFollow,
    CasterFollowNext,
    /// Phase 107: next caster overlay preset / save the current overlay as a preset.
    CasterPreset,
    CasterPresetSave,
    /// Phase 100: Tab-style selection sub-group cycling, economy overlay, ping wheel.
    CycleSubgroup,
    EconomyOverlay,
    /// Phase 141: range / layer rings of every unit (default: selected units only).
    RangeOverlay,
    PingWheel,
    /// Phase 101: campaign transmission log viewer.
    TransmissionLog,
    /// Phase 143: FA selection keys (`Ctrl-B/X/Z`, `Ctrl+Shift+A/S/L`, `Alt+.`, `,`).
    SelectEngineers,
    SelectAllUnits,
    SelectSameTypeMap,
    SelectAir,
    SelectNaval,
    SelectLand,
    SelectIdleAll,
    GotoCommander,
    /// Phase 173: factory-group recall `Ctrl+Shift+digit`.
    FactoryGroup(u8),
    /// Phase 173: copy / paste build & factory queues (FAF toggle).
    CopyQueue,
    PasteQueue,
    /// Phase 172: jump camera to the most recent alert (FA Space-style; Alt+Space because Space pauses).
    JumpLastAlert,
    /// Phase 267: open / close the notification history (last 50).
    NotificationHistory,
    /// Phase 174: the in-match hotkey overlay (FA's `F1` "key bindings").
    HotkeyOverlay,
    /// Control group `0..=9`.
    Group(u8),
    /// Camera bookmark `0..4` (save / recall).
    BookmarkSave(u8),
    BookmarkRecall(u8),
    /// Command card grid slot `0..15` (row-major, 5 columns).
    CardSlot(u8),
}

/// Binding context: card slots only conflict with each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ctx {
    Global,
    Card,
}

/// How strictly the modifiers must match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flex {
    Exact,
    /// An extra `Shift` still matches (×5 / queue).
    Shift,
    /// `Ctrl` and `Shift` are ignored (control groups).
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub key: KeyCode,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyChord {
    pub const fn plain(key: KeyCode) -> Self {
        Self { key, ctrl: false, shift: false, alt: false }
    }
}

#[derive(Debug, Clone)]
pub struct ActionInfo {
    pub action: Action,
    /// Settings id (`key.<id>`).
    pub id: String,
    pub label: String,
    pub ctx: Ctx,
    pub flex: Flex,
    pub defaults: Vec<KeyChord>,
}

/// Number of camera bookmarks.
pub const BOOKMARKS: usize = 4;
/// Command card grid: 5 columns × 3 rows.
pub const CARD_SLOTS: usize = 15;

/// Default card slot keys (FA grid layout).
pub const CARD_GRID_KEYS: [&str; CARD_SLOTS] =
    ["Q", "W", "E", "R", "T", "A", "S", "D", "F", "G", "Z", "X", "C", "V", "B"];

const BOOKMARK_KEYS: [&str; BOOKMARKS] = ["F7", "F8", "F10", "F11"];

/// Every bindable action in display order.
pub fn actions() -> &'static [ActionInfo] {
    static TABLE: OnceLock<Vec<ActionInfo>> = OnceLock::new();
    TABLE.get_or_init(build_table)
}

fn build_table() -> Vec<ActionInfo> {
    use Action as A;
    use Flex::{Any, Exact, Shift};
    let fixed: &[(Action, &str, &str, Flex, &str)] = &[
        (A::CancelOrMenu, "cancel_menu", "Cancel mode / pause menu", Exact, "Escape"),
        (A::ChatAll, "chat_all", "Chat (all)", Exact, "Enter"),
        (A::ChatAllies, "chat_allies", "Chat (allies)", Exact, "Shift+Enter"),
        (A::ScoreScreen, "score", "Score screen", Shift, "Tab"),
        (A::QuickSave, "quicksave", "Quicksave", Exact, "F6"),
        (A::QuickLoad, "quickload", "Quickload", Exact, "Shift+F9"),
        (A::PlaytestCapture, "playtest_capture", "Report a problem (playtest)", Exact, "F9"),
        (A::SelectAcu, "select_acu", "Select commander", Shift, "F"),
        (A::SelectFactories, "select_factories", "Select land factories", Shift, "H"),
        (A::SelectArmy, "select_army", "Select all mobile units", Shift, "J"),
        (A::IdleEngineer, "idle_engineer", "Next idle engineer", Shift, "Period"),
        (A::ReplayPerspective, "replay_view", "Cycle perspective (replay / observer fog)", Shift, "V"),
        (A::ReplayBack, "replay_back", "Replay: back 30s", Shift, "BracketLeft"),
        (A::ReplayForward, "replay_forward", "Replay: forward 30s", Shift, "BracketRight"),
        (A::ReplayStart, "replay_start", "Replay: restart", Shift, "Home"),
        (A::CenterSelection, "center", "Center on selection", Shift, "C"),
        (A::ResetCamera, "reset_camera", "Reset camera", Exact, "R"),
        (A::PanUp, "pan_up", "Pan up", Shift, "ArrowUp,W"),
        (A::PanDown, "pan_down", "Pan down", Shift, "ArrowDown"),
        (A::PanLeft, "pan_left", "Pan left", Shift, "ArrowLeft"),
        (A::PanRight, "pan_right", "Pan right", Shift, "ArrowRight"),
        (A::OrbitLeft, "orbit_left", "Orbit left", Shift, "Q"),
        (A::OrbitRight, "orbit_right", "Orbit right", Shift, "E"),
        (A::AttackMove, "attack", "Attack / attack-move", Shift, "A"),
        (A::Stop, "stop", "Stop", Shift, "S"),
        (A::BuildFactory, "build_factory", "Build land factory", Shift, "B"),
        (A::BuildExtractor, "build_mex", "Build mass extractor", Shift, "M"),
        (A::BuildGenerator, "build_pgen", "Build power generator", Shift, "P"),
        (A::BuildPointDefense, "build_pd", "Build point defense", Shift, "D"),
        (A::BuildRadar, "build_radar", "Build radar", Shift, "N"),
        (A::ProduceEngineer, "produce_engineer", "Produce engineer (Shift x5)", Shift, "G"),
        (A::ProduceTank, "produce_tank", "Produce tank (Shift x5)", Shift, "T"),
        (A::ProduceBot, "produce_bot", "Produce bot (Shift x5)", Shift, "Y"),
        (A::ProduceArtillery, "produce_arty", "Produce artillery (Shift x5)", Shift, "U"),
        (A::OverchargeNearest, "overcharge_nearest", "Overcharge nearest enemy", Shift, "O"),
        (A::UnloadMode, "unload", "Transport unload mode", Shift, "L"),
        (A::Enhance, "enhance", "Upgrades panel / install chosen upgrade", Exact, "K"),
        (A::EnhanceCycle, "enhance_cycle", "Choose next upgrade", Exact, "Shift+K"),
        (A::ToggleShield, "toggle_shield", "Toggle shields", Shift, "X"),
        (A::ToggleRepeat, "toggle_repeat", "Toggle factory repeat", Shift, "Z,Ctrl+R"),
        (A::GiveToAlly, "give_ally", "Give selected units to your ally (co-op)", Exact, "Ctrl+Shift+G"),
        (A::TeamShare, "team_share", "Team resource sharing panel", Exact, "Ctrl+Shift+T"),
        (A::Pause, "pause", "Pause", Shift, "Space"),
        (A::SpeedUp, "speed_up", "Game speed +", Shift, "Equal,NumpadAdd"),
        (A::SpeedDown, "speed_down", "Game speed -", Shift, "Minus,NumpadSubtract"),
        (A::ToggleAi, "toggle_ai", "Toggle AI control", Exact, "Ctrl+F1"),
        (A::ToggleFog, "toggle_fog", "Toggle fog of war", Exact, "F2"),
        (A::ToggleProfiler, "toggle_profiler", "Toggle profiler overlay", Exact, "F12"),
        (A::OrderMove, "order_move", "Order: move", Exact, "Ctrl+M"),
        (A::OrderPatrol, "order_patrol", "Order: patrol", Exact, "Ctrl+P"),
        (A::OrderAssist, "order_assist", "Order: assist", Exact, "Ctrl+A"),
        (A::OrderGuard, "order_guard", "Order: guard", Exact, "Ctrl+G"),
        (A::OrderRepair, "order_repair", "Order: repair", Exact, "Ctrl+E"),
        (A::OrderReclaim, "order_reclaim", "Order: reclaim", Exact, "Ctrl+C"),
        (A::OrderLoad, "order_load", "Order: load into transport", Exact, "Ctrl+L"),
        (A::OrderOvercharge, "order_overcharge", "Order: overcharge target", Exact, "Ctrl+O"),
        (A::OrderLaunchMissile, "order_missile", "Order: launch missile", Exact, "Ctrl+N"),
        (A::CardNextTab, "card_next_tab", "Command card: next tech tab", Exact, "Backquote"),
        (A::HotbuildFactory, "hotbuild_factory", "Hotbuild: cycle factories", Exact, "Alt+F"),
        (A::HotbuildDefense, "hotbuild_defense", "Hotbuild: cycle defenses", Exact, "Alt+D"),
        (A::HotbuildEconomy, "hotbuild_economy", "Hotbuild: cycle economy", Exact, "Alt+E"),
        (A::HotbuildIntel, "hotbuild_intel", "Hotbuild: cycle intel", Exact, "Alt+R"),
        (A::TemplateSave, "template_save", "Save selected structures as template", Exact, "Alt+S"),
        (A::TemplateCycle, "template_cycle", "Place / cycle build templates", Exact, "Alt+T"),
        (A::CasterGraphs, "caster_graphs", "Observer: toggle live graphs", Exact, "Alt+G"),
        (A::CasterGraphSeries, "caster_graph_series", "Observer: next graph series", Exact, "Alt+Shift+G"),
        (A::CasterPip, "caster_pip", "Observer: toggle overview minimap (PiP)", Exact, "Alt+M"),
        (A::CasterFollow, "caster_follow", "Follow camera: hovered / selected unit", Exact, "Ctrl+F"),
        (A::CasterFollowNext, "caster_follow_next", "Follow camera: next commander", Exact, "Ctrl+Shift+F"),
        (A::CasterPreset, "caster_preset", "Observer: next overlay preset", Exact, "Alt+P"),
        (A::CasterPresetSave, "caster_preset_save", "Observer: save overlay as preset", Exact, "Alt+Shift+P"),
        (A::CycleSubgroup, "cycle_subgroup", "Cycle selection sub-groups (Shift: back)", Shift, "Ctrl+Tab"),
        (A::EconomyOverlay, "econ_overlay", "Toggle economy overlay", Exact, "Ctrl+Shift+E"),
        (A::RangeOverlay, "range_overlay", "Toggle range rings (all units)", Exact, "Ctrl+Shift+R"),
        (A::PingWheel, "ping_wheel", "Ping / marker wheel", Exact, "Alt+Q"),
        (A::TransmissionLog, "transmission_log", "Transmission log", Exact, "Alt+L"),
        (A::SelectEngineers, "select_engineers", "Select all engineers", Shift, "Ctrl+B"),
        (A::SelectAllUnits, "select_all_units", "Select all units", Shift, "Ctrl+X"),
        (A::SelectSameTypeMap, "select_same_map", "Select all of selected type (map)", Shift, "Ctrl+Z"),
        (A::SelectAir, "select_air", "Select all air units", Shift, "Ctrl+Shift+A"),
        (A::SelectNaval, "select_naval", "Select all naval units", Shift, "Ctrl+Shift+S"),
        (A::SelectLand, "select_land", "Select all land units", Shift, "Ctrl+Shift+L"),
        (A::SelectIdleAll, "select_idle_all", "Select all idle engineers", Shift, "Alt+Period"),
        (A::GotoCommander, "goto_commander", "Go to commander", Shift, "Comma"),
        (A::CopyQueue, "copy_queue", "Copy factory / build queue", Exact, "Ctrl+Shift+C"),
        (A::PasteQueue, "paste_queue", "Paste factory / build queue", Exact, "Ctrl+Shift+V"),
        (A::JumpLastAlert, "jump_last_alert", "Go to last alert", Exact, "Alt+Space"),
        (A::NotificationHistory, "notif_history", "Notification history", Exact, "Alt+N"),
        (A::HotkeyOverlay, "hotkey_overlay", "Show hotkeys (help)", Exact, "F1"),
    ];
    let mut out: Vec<ActionInfo> = fixed
        .iter()
        .map(|&(action, id, label, flex, keys)| ActionInfo {
            action,
            id: id.to_string(),
            label: label.to_string(),
            ctx: Ctx::Global,
            flex,
            defaults: parse_chord_list(keys).expect("valid default binding"),
        })
        .collect();
    for d in [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 0] {
        out.push(ActionInfo {
            action: A::Group(d),
            id: format!("group_{d}"),
            label: format!("Control group {d} (Ctrl assign)"),
            ctx: Ctx::Global,
            flex: Any,
            defaults: vec![KeyChord::plain(parse_key_name(&format!("Digit{d}")).unwrap())],
        });
        out.push(ActionInfo {
            action: A::FactoryGroup(d),
            id: format!("factory_group_{d}"),
            label: format!("Factory group {d} (Ctrl+Shift recall)"),
            ctx: Ctx::Global,
            flex: Exact,
            defaults: vec![KeyChord {
                ctrl: true,
                shift: true,
                alt: false,
                ..KeyChord::plain(parse_key_name(&format!("Digit{d}")).unwrap())
            }],
        });
    }
    for (i, k) in BOOKMARK_KEYS.iter().enumerate() {
        let key = parse_key_name(k).unwrap();
        out.push(ActionInfo {
            action: A::BookmarkSave(i as u8),
            id: format!("bookmark_save_{}", i + 1),
            label: format!("Save camera bookmark {}", i + 1),
            ctx: Ctx::Global,
            flex: Exact,
            defaults: vec![KeyChord { ctrl: true, ..KeyChord::plain(key) }],
        });
        out.push(ActionInfo {
            action: A::BookmarkRecall(i as u8),
            id: format!("bookmark_{}", i + 1),
            label: format!("Recall camera bookmark {}", i + 1),
            ctx: Ctx::Global,
            flex: Exact,
            defaults: vec![KeyChord::plain(key)],
        });
    }
    for (i, k) in CARD_GRID_KEYS.iter().enumerate() {
        out.push(ActionInfo {
            action: A::CardSlot(i as u8),
            id: format!("card_slot_{}", i + 1),
            label: format!("Card slot {} (row {}, col {})", i + 1, i / 5 + 1, i % 5 + 1),
            ctx: Ctx::Card,
            flex: Shift,
            defaults: vec![KeyChord::plain(parse_key_name(k).unwrap())],
        });
    }
    out
}

/// Phase 90: loc key of an action's label (`key.<id>`, or the shared template key of the
/// numbered families: `key.group`, `key.bookmark_save`, `key.bookmark`, `key.card_slot`).
pub fn label_key(info: &ActionInfo) -> String {
    match info.action {
        Action::Group(_) => "key.group".to_string(),
        Action::FactoryGroup(_) => "key.factory_group".to_string(),
        Action::BookmarkSave(_) => "key.bookmark_save".to_string(),
        Action::BookmarkRecall(_) => "key.bookmark".to_string(),
        Action::CardSlot(_) => "key.card_slot".to_string(),
        _ => format!("key.{}", info.id),
    }
}

/// Phase 90: the action's label in `lang` (placeholders `{n}`, `{r}`, `{c}` filled in).
pub fn localized_label_lang(info: &ActionInfo, lang: &str) -> String {
    let fallback = match info.action {
        Action::Group(_) => "Control group {n} (Ctrl assign)",
        Action::FactoryGroup(_) => "Factory group {n} (Ctrl+Shift recall)",
        Action::BookmarkSave(_) => "Save camera bookmark {n}",
        Action::BookmarkRecall(_) => "Recall camera bookmark {n}",
        Action::CardSlot(_) => "Card slot {n} (row {r}, col {c})",
        _ => info.label.as_str(),
    };
    let t = crate::loc::tr_lang(lang, &label_key(info), fallback);
    match info.action {
        Action::Group(d) | Action::FactoryGroup(d) => t.replace("{n}", &d.to_string()),
        Action::BookmarkSave(i) | Action::BookmarkRecall(i) => t.replace("{n}", &(i + 1).to_string()),
        Action::CardSlot(i) => t
            .replace("{n}", &(i + 1).to_string())
            .replace("{r}", &(i / 5 + 1).to_string())
            .replace("{c}", &(i % 5 + 1).to_string()),
        _ => t,
    }
}

/// The action's label in the active language.
pub fn localized_label(info: &ActionInfo) -> String {
    localized_label_lang(info, &crate::loc::active_language())
}

pub fn info(action: Action) -> Option<&'static ActionInfo> {
    actions().iter().find(|a| a.action == action)
}

pub fn action_by_id(id: &str) -> Option<Action> {
    let id = id.trim();
    actions().iter().find(|a| a.id.eq_ignore_ascii_case(id)).map(|a| a.action)
}

// ---------------------------------------------------------------------------
// Key names
// ---------------------------------------------------------------------------

const NAMED_KEYS: &[(&str, KeyCode)] = &[
    ("Escape", KeyCode::Escape),
    ("Enter", KeyCode::Enter),
    ("Tab", KeyCode::Tab),
    ("Space", KeyCode::Space),
    ("Backspace", KeyCode::Backspace),
    ("Delete", KeyCode::Delete),
    ("Insert", KeyCode::Insert),
    ("Home", KeyCode::Home),
    ("End", KeyCode::End),
    ("PageUp", KeyCode::PageUp),
    ("PageDown", KeyCode::PageDown),
    ("ArrowUp", KeyCode::ArrowUp),
    ("ArrowDown", KeyCode::ArrowDown),
    ("ArrowLeft", KeyCode::ArrowLeft),
    ("ArrowRight", KeyCode::ArrowRight),
    ("Period", KeyCode::Period),
    ("Comma", KeyCode::Comma),
    ("Slash", KeyCode::Slash),
    ("Backslash", KeyCode::Backslash),
    ("Semicolon", KeyCode::Semicolon),
    ("Quote", KeyCode::Quote),
    ("Backquote", KeyCode::Backquote),
    ("BracketLeft", KeyCode::BracketLeft),
    ("BracketRight", KeyCode::BracketRight),
    ("Minus", KeyCode::Minus),
    ("Equal", KeyCode::Equal),
    ("NumpadAdd", KeyCode::NumpadAdd),
    ("NumpadSubtract", KeyCode::NumpadSubtract),
    ("NumpadMultiply", KeyCode::NumpadMultiply),
    ("NumpadDivide", KeyCode::NumpadDivide),
    ("NumpadEnter", KeyCode::NumpadEnter),
    ("NumpadDecimal", KeyCode::NumpadDecimal),
    ("Numpad0", KeyCode::Numpad0),
    ("Numpad1", KeyCode::Numpad1),
    ("Numpad2", KeyCode::Numpad2),
    ("Numpad3", KeyCode::Numpad3),
    ("Numpad4", KeyCode::Numpad4),
    ("Numpad5", KeyCode::Numpad5),
    ("Numpad6", KeyCode::Numpad6),
    ("Numpad7", KeyCode::Numpad7),
    ("Numpad8", KeyCode::Numpad8),
    ("Numpad9", KeyCode::Numpad9),
    ("Digit0", KeyCode::Digit0),
    ("Digit1", KeyCode::Digit1),
    ("Digit2", KeyCode::Digit2),
    ("Digit3", KeyCode::Digit3),
    ("Digit4", KeyCode::Digit4),
    ("Digit5", KeyCode::Digit5),
    ("Digit6", KeyCode::Digit6),
    ("Digit7", KeyCode::Digit7),
    ("Digit8", KeyCode::Digit8),
    ("Digit9", KeyCode::Digit9),
    ("F1", KeyCode::F1),
    ("F2", KeyCode::F2),
    ("F3", KeyCode::F3),
    ("F4", KeyCode::F4),
    ("F5", KeyCode::F5),
    ("F6", KeyCode::F6),
    ("F7", KeyCode::F7),
    ("F8", KeyCode::F8),
    ("F9", KeyCode::F9),
    ("F10", KeyCode::F10),
    ("F11", KeyCode::F11),
    ("F12", KeyCode::F12),
    ("A", KeyCode::KeyA),
    ("B", KeyCode::KeyB),
    ("C", KeyCode::KeyC),
    ("D", KeyCode::KeyD),
    ("E", KeyCode::KeyE),
    ("F", KeyCode::KeyF),
    ("G", KeyCode::KeyG),
    ("H", KeyCode::KeyH),
    ("I", KeyCode::KeyI),
    ("J", KeyCode::KeyJ),
    ("K", KeyCode::KeyK),
    ("L", KeyCode::KeyL),
    ("M", KeyCode::KeyM),
    ("N", KeyCode::KeyN),
    ("O", KeyCode::KeyO),
    ("P", KeyCode::KeyP),
    ("Q", KeyCode::KeyQ),
    ("R", KeyCode::KeyR),
    ("S", KeyCode::KeyS),
    ("T", KeyCode::KeyT),
    ("U", KeyCode::KeyU),
    ("V", KeyCode::KeyV),
    ("W", KeyCode::KeyW),
    ("X", KeyCode::KeyX),
    ("Y", KeyCode::KeyY),
    ("Z", KeyCode::KeyZ),
];

/// Settings name of a bindable key (`None` for keys that cannot be bound).
pub fn key_name(key: KeyCode) -> Option<&'static str> {
    NAMED_KEYS.iter().find(|(_, k)| *k == key).map(|(n, _)| *n)
}

/// Parses a key name (case-insensitive; `Esc`, `Return`, `Up`, `1`, `KeyA` aliases accepted).
pub fn parse_key_name(s: &str) -> Option<KeyCode> {
    let s = s.trim();
    let alias = match s.to_ascii_lowercase().as_str() {
        "esc" => "Escape",
        "return" => "Enter",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "." => "Period",
        "," => "Comma",
        "`" => "Backquote",
        "[" => "BracketLeft",
        "]" => "BracketRight",
        "=" | "plus" => "Equal",
        "-" => "Minus",
        _ => s,
    };
    let digit;
    let alias = if alias.len() == 1 && alias.as_bytes()[0].is_ascii_digit() {
        digit = format!("Digit{alias}");
        digit.as_str()
    } else if alias.len() == 4 && alias.is_ascii() && alias[..3].eq_ignore_ascii_case("key") {
        &alias[3..]
    } else {
        alias
    };
    NAMED_KEYS.iter().find(|(n, _)| n.eq_ignore_ascii_case(alias)).map(|(_, k)| *k)
}

/// `Ctrl+Shift+K` style chord parser.
pub fn parse_chord(s: &str) -> Result<KeyChord, String> {
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    let (key_part, mods) = match parts.split_last() {
        Some((k, m)) if !k.is_empty() => (*k, m),
        _ => return Err(format!("'{s}' has no key")),
    };
    let mut c = KeyChord::plain(parse_key_name(key_part).ok_or_else(|| format!("unknown key '{key_part}'"))?);
    for m in mods {
        match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => c.ctrl = true,
            "shift" => c.shift = true,
            "alt" => c.alt = true,
            other => return Err(format!("unknown modifier '{other}'")),
        }
    }
    Ok(c)
}

/// Comma-separated chord list; an empty string is an empty (unbound) list.
pub fn parse_chord_list(s: &str) -> Result<Vec<KeyChord>, String> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let c = parse_chord(part)?;
        if !out.contains(&c) {
            out.push(c);
        }
    }
    Ok(out)
}

pub fn chord_to_string(c: &KeyChord) -> String {
    let mut s = String::new();
    if c.ctrl {
        s.push_str("Ctrl+");
    }
    if c.shift {
        s.push_str("Shift+");
    }
    if c.alt {
        s.push_str("Alt+");
    }
    s.push_str(key_name(c.key).unwrap_or("?"));
    s
}

pub fn chords_to_string(v: &[KeyChord]) -> String {
    v.iter().map(chord_to_string).collect::<Vec<_>>().join(",")
}

/// Localized display name of one key in `lang` (letters, digits and F-keys stay as-is).
pub fn key_display_name_lang(key: KeyCode, lang: &str) -> String {
    let name = key_name(key).unwrap_or("?");
    if let Some(d) = name.strip_prefix("Digit") {
        return d.to_string();
    }
    let loc_key = match name {
        "Space" => Some("key.name.space"),
        "Escape" => Some("key.name.escape"),
        "Enter" => Some("key.name.enter"),
        "Tab" => Some("key.name.tab"),
        "Backspace" => Some("key.name.backspace"),
        "Delete" => Some("key.name.delete"),
        "Insert" => Some("key.name.insert"),
        "Home" => Some("key.name.home"),
        "End" => Some("key.name.end"),
        "PageUp" => Some("key.name.page_up"),
        "PageDown" => Some("key.name.page_down"),
        "ArrowUp" => Some("key.name.arrow_up"),
        "ArrowDown" => Some("key.name.arrow_down"),
        "ArrowLeft" => Some("key.name.arrow_left"),
        "ArrowRight" => Some("key.name.arrow_right"),
        "Period" => Some("key.name.period"),
        "Comma" => Some("key.name.comma"),
        "Slash" => Some("key.name.slash"),
        "Backslash" => Some("key.name.backslash"),
        "Semicolon" => Some("key.name.semicolon"),
        "Quote" => Some("key.name.quote"),
        "Backquote" => Some("key.name.backquote"),
        "BracketLeft" => Some("key.name.bracket_left"),
        "BracketRight" => Some("key.name.bracket_right"),
        "Minus" => Some("key.name.minus"),
        "Equal" => Some("key.name.equal"),
        "NumpadAdd" => Some("key.name.numpad_add"),
        "NumpadSubtract" => Some("key.name.numpad_subtract"),
        "NumpadMultiply" => Some("key.name.numpad_multiply"),
        "NumpadDivide" => Some("key.name.numpad_divide"),
        "NumpadEnter" => Some("key.name.numpad_enter"),
        "NumpadDecimal" => Some("key.name.numpad_decimal"),
        _ => None,
    };
    match loc_key {
        Some(k) => crate::loc::tr_lang(lang, k, name),
        None => name.to_string(),
    }
}

/// Localized display name of a chord in `lang`, e.g. `Alt+Space` (us) / `Alt+Leertaste` (de).
pub fn chord_display_lang(c: &KeyChord, lang: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if c.ctrl {
        parts.push(crate::loc::tr_lang(lang, "key.mod.ctrl", "Ctrl"));
    }
    if c.shift {
        parts.push(crate::loc::tr_lang(lang, "key.mod.shift", "Shift"));
    }
    if c.alt {
        parts.push(crate::loc::tr_lang(lang, "key.mod.alt", "Alt"));
    }
    parts.push(key_display_name_lang(c.key, lang));
    parts.join("+")
}

/// Localized display name of a chord in the active language.
pub fn chord_display(c: &KeyChord) -> String {
    chord_display_lang(c, &crate::loc::active_language())
}

/// Short HUD label of a chord (`^` = Ctrl, `+` = Shift prefix kept readable).
pub fn short_label(c: &KeyChord) -> String {
    let base = match key_name(c.key).unwrap_or("?") {
        n if n.starts_with("Digit") => n[5..].to_string(),
        "Period" => ".".to_string(),
        "Backquote" => "`".to_string(),
        "Escape" => "ESC".to_string(),
        "Space" => "SPC".to_string(),
        n => n.to_ascii_uppercase(),
    };
    let mut s = String::new();
    if c.ctrl {
        s.push('^');
    }
    if c.alt {
        s.push_str("A-");
    }
    if c.shift {
        s.push_str("S-");
    }
    s.push_str(&base);
    s
}

// ---------------------------------------------------------------------------
// KeyMap
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMap {
    /// Parallel to [`actions`].
    binds: Vec<Vec<KeyChord>>,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self { binds: actions().iter().map(|a| a.defaults.clone()).collect() }
    }
}

/// A chord bound to two actions of the same context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub a: Action,
    pub b: Action,
    pub chord: KeyChord,
}

fn index_of(action: Action) -> Option<usize> {
    actions().iter().position(|a| a.action == action)
}

impl KeyMap {
    pub fn get(&self, action: Action) -> &[KeyChord] {
        index_of(action).and_then(|i| self.binds.get(i)).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn set(&mut self, action: Action, chords: Vec<KeyChord>) {
        if let Some(i) = index_of(action) {
            self.binds[i] = chords;
        }
    }

    pub fn reset(&mut self, action: Action) {
        if let Some(i) = index_of(action) {
            self.binds[i] = actions()[i].defaults.clone();
        }
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Applies one `key.<id>` settings value.
    pub fn set_from_setting(&mut self, id: &str, value: &str) -> Result<(), String> {
        let action = action_by_id(id).ok_or_else(|| format!("unknown key action '{id}'"))?;
        let chords = parse_chord_list(value)?;
        self.set(action, chords);
        Ok(())
    }

    /// `(settings key, value)` for every action, in table order.
    pub fn to_settings(&self) -> Vec<(String, String)> {
        actions().iter().zip(&self.binds).map(|(a, b)| (format!("key.{}", a.id), chords_to_string(b))).collect()
    }

    /// First chord of `action` as a short HUD label.
    pub fn label(&self, action: Action) -> Option<String> {
        self.get(action).first().map(short_label)
    }

    /// First chord of `action` as a localized display name (keycap pills, tooltips).
    pub fn display_label(&self, action: Action) -> Option<String> {
        self.get(action).first().map(chord_display)
    }

    /// Resolves a key press. `card_active` enables the [`Ctx::Card`] slot bindings, which
    /// then take precedence over global ones.
    pub fn lookup(&self, key: KeyCode, ctrl: bool, shift: bool, alt: bool, card_active: bool) -> Option<Action> {
        let ctxs: &[Ctx] = if card_active { &[Ctx::Card, Ctx::Global] } else { &[Ctx::Global] };
        for &ctx in ctxs {
            // Pass 1: exact modifiers. Pass 2: Shift-flexible. Pass 3: modifier-agnostic.
            for pass in 0..3 {
                for (info, chords) in actions().iter().zip(&self.binds) {
                    if info.ctx != ctx {
                        continue;
                    }
                    let hit = chords.iter().any(|c| {
                        c.key == key
                            && match pass {
                                0 => c.ctrl == ctrl && c.shift == shift && c.alt == alt,
                                1 => info.flex == Flex::Shift && c.ctrl == ctrl && c.alt == alt && !c.shift && shift,
                                _ => info.flex == Flex::Any && c.alt == alt,
                            }
                    });
                    if hit {
                        return Some(info.action);
                    }
                }
            }
        }
        None
    }

    /// All duplicate chords within one context.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let table = actions();
        let mut out = Vec::new();
        for i in 0..table.len() {
            for j in i + 1..table.len() {
                if table[i].ctx != table[j].ctx {
                    continue;
                }
                for c in &self.binds[i] {
                    if self.binds[j].contains(c) {
                        out.push(Conflict { a: table[i].action, b: table[j].action, chord: *c });
                    }
                }
            }
        }
        out
    }

    /// Actions sharing a chord with `action`.
    pub fn conflicts_with(&self, action: Action) -> Vec<Action> {
        self.conflicts()
            .into_iter()
            .filter_map(|c| {
                if c.a == action {
                    Some(c.b)
                } else if c.b == action {
                    Some(c.a)
                } else {
                    None
                }
            })
            .collect()
    }
}

/// Key map of the active settings (or `settings.ini` for the plain CLI, see
/// [`crate::settings::input_settings`]).
pub fn active() -> KeyMap {
    (*active_arc()).clone()
}

/// Phase 175a: shared cached key map, rebuilt only when [`crate::settings::generation`] moves.
/// Avoids cloning `Settings` + 100 `Vec<KeyChord>`s on every HUD frame.
pub fn active_arc() -> std::sync::Arc<KeyMap> {
    use std::sync::{Arc, RwLock};
    static CACHE: RwLock<Option<(u64, Arc<KeyMap>)>> = RwLock::new(None);
    let cur_gen = crate::settings::generation();
    if let Ok(g) = CACHE.read()
        && let Some((cached_gen, ref km)) = *g
        && cached_gen == cur_gen
    {
        return Arc::clone(km);
    }
    let km = Arc::new(crate::settings::input_settings().keys);
    if let Ok(mut g) = CACHE.write() {
        *g = Some((cur_gen, Arc::clone(&km)));
    }
    km
}

// ---------------------------------------------------------------------------
// Phase 174: help groups and presets
// ---------------------------------------------------------------------------

/// Phase 174: the context an action belongs to on the F1 overlay and the Keys screen filter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyGroup {
    Camera,
    Selection,
    Orders,
    Build,
    Groups,
    Ui,
}

impl KeyGroup {
    pub const ALL: [KeyGroup; 6] =
        [KeyGroup::Camera, KeyGroup::Selection, KeyGroup::Orders, KeyGroup::Build, KeyGroup::Groups, KeyGroup::Ui];

    pub fn id(self) -> &'static str {
        match self {
            KeyGroup::Camera => "camera",
            KeyGroup::Selection => "selection",
            KeyGroup::Orders => "orders",
            KeyGroup::Build => "build",
            KeyGroup::Groups => "groups",
            KeyGroup::Ui => "ui",
        }
    }

    /// Localized group name in `lang` (`key.group_name.<id>`).
    pub fn label_lang(self, lang: &str) -> String {
        let fb = match self {
            KeyGroup::Camera => "Camera",
            KeyGroup::Selection => "Selection",
            KeyGroup::Orders => "Orders",
            KeyGroup::Build => "Build",
            KeyGroup::Groups => "Groups",
            KeyGroup::Ui => "Interface",
        };
        crate::loc::tr_lang(lang, &format!("key.group_name.{}", self.id()), fb)
    }

    /// Group of `action`. The `match` has no wildcard, so a new action must pick a group.
    pub fn of(action: Action) -> KeyGroup {
        use Action as A;
        match action {
            A::CenterSelection
            | A::ResetCamera
            | A::PanUp
            | A::PanDown
            | A::PanLeft
            | A::PanRight
            | A::OrbitLeft
            | A::OrbitRight
            | A::BookmarkSave(_)
            | A::BookmarkRecall(_)
            | A::CasterFollow
            | A::CasterFollowNext
            | A::GotoCommander
            | A::JumpLastAlert => KeyGroup::Camera,
            A::NotificationHistory => KeyGroup::Camera,
            A::SelectAcu
            | A::SelectFactories
            | A::SelectArmy
            | A::IdleEngineer
            | A::SelectEngineers
            | A::SelectAllUnits
            | A::SelectSameTypeMap
            | A::SelectAir
            | A::SelectNaval
            | A::SelectLand
            | A::SelectIdleAll
            | A::CycleSubgroup => KeyGroup::Selection,
            A::AttackMove
            | A::Stop
            | A::OrderMove
            | A::OrderPatrol
            | A::OrderAssist
            | A::OrderGuard
            | A::OrderRepair
            | A::OrderReclaim
            | A::OrderLoad
            | A::OrderOvercharge
            | A::OrderLaunchMissile
            | A::OverchargeNearest
            | A::UnloadMode
            | A::ToggleShield
            | A::ToggleRepeat
            | A::GiveToAlly
            | A::Enhance
            | A::EnhanceCycle
            | A::CopyQueue
            | A::PasteQueue => KeyGroup::Orders,
            A::BuildFactory
            | A::BuildExtractor
            | A::BuildGenerator
            | A::BuildPointDefense
            | A::BuildRadar
            | A::ProduceEngineer
            | A::ProduceTank
            | A::ProduceBot
            | A::ProduceArtillery
            | A::CardNextTab
            | A::HotbuildFactory
            | A::HotbuildDefense
            | A::HotbuildEconomy
            | A::HotbuildIntel
            | A::TemplateSave
            | A::TemplateCycle
            | A::CardSlot(_) => KeyGroup::Build,
            A::Group(_) | A::FactoryGroup(_) => KeyGroup::Groups,
            A::CancelOrMenu
            | A::ChatAll
            | A::ChatAllies
            | A::ScoreScreen
            | A::QuickSave
            | A::QuickLoad
            | A::PlaytestCapture
            | A::ReplayPerspective
            | A::ReplayBack
            | A::ReplayForward
            | A::ReplayStart
            | A::Pause
            | A::SpeedUp
            | A::SpeedDown
            | A::ToggleAi
            | A::ToggleFog
            | A::ToggleProfiler
            | A::CasterGraphs
            | A::CasterGraphSeries
            | A::CasterPip
            | A::CasterPreset
            | A::CasterPresetSave
            | A::EconomyOverlay
            | A::RangeOverlay
            | A::PingWheel
            | A::TransmissionLog
            | A::TeamShare
            | A::HotkeyOverlay => KeyGroup::Ui,
        }
    }
}

/// Phase 174: a whole key map to start from on the Keys screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// The defaults of this game (Phases 23–173).
    FrontierRift,
    /// Forged Alliance's `lua/keymap/defaultKeyMap.lua` where farust has the action (Phase 143
    /// lists the differences).
    Fa,
    /// The FA preset plus the FAF-era additions farust has (queue copy / paste).
    Faf,
}

/// FA's `defaultKeyMap.lua` chords for the farust actions that exist in FA (read from the
/// install; see the Phase 143 notes in `docs/PLAN.md`). Control and factory groups and `Esc`
/// already match. Keys FA uses for actions farust lacks (pings on `F6`–`F8`, zoom on `Q` / `W`,
/// `B` build mode, `Z` pause unit) are left to farust's own bindings when free.
pub const FA_PRESET: &[(&str, &str)] = &[
    ("hotkey_overlay", "F1"),
    ("score", "F2"),
    ("quicksave", "F3"),
    ("ping_wheel", "F5"),
    ("select_air", "Ctrl+A"),
    ("select_naval", "Ctrl+S"),
    ("select_land", "Ctrl+L"),
    ("select_same_map", "Ctrl+Z"),
    ("select_engineers", "Ctrl+B"),
    ("select_all_units", "Ctrl+X"),
    ("select_idle_all", "Alt+Period"),
    ("idle_engineer", "Period"),
    ("goto_commander", "Comma"),
    ("select_acu", "Alt+Comma"),
    ("select_factories", "H"),
    ("reset_camera", "V"),
    ("caster_follow", "T"),
    ("order_move", "M"),
    ("order_patrol", "P"),
    ("attack", "A"),
    ("stop", "S"),
    ("order_repair", "R"),
    ("order_reclaim", "E"),
    ("order_guard", "I"),
    ("order_load", "U"),
    ("order_missile", "L,N"),
    ("order_overcharge", "O"),
    ("speed_up", "NumpadAdd"),
    ("speed_down", "NumpadSubtract"),
    ("template_save", "Shift+T"),
];

/// FAF-era actions (Phase 173) that plain FA has no key for: unbound in the FA preset.
pub const FAF_ONLY: &[&str] = &["copy_queue", "paste_queue"];

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::FrontierRift, Preset::Fa, Preset::Faf];

    pub fn id(self) -> &'static str {
        match self {
            Preset::FrontierRift => "frontier_rift",
            Preset::Fa => "fa",
            Preset::Faf => "faf",
        }
    }

    pub fn label_lang(self, lang: &str) -> String {
        let fb = match self {
            Preset::FrontierRift => "Frontier Rift (default)",
            Preset::Fa => "Forged Alliance",
            Preset::Faf => "FAF",
        };
        crate::loc::tr_lang(lang, &format!("key.preset.{}", self.id()), fb)
    }

    /// The preset's key map. FA chords win; a farust action whose default chord FA uses for
    /// something else loses that chord (it may end up unbound; the Keys screen shows it).
    pub fn keymap(self) -> KeyMap {
        let mut m = KeyMap::default();
        if self == Preset::FrontierRift {
            return m;
        }
        let mut taken: Vec<(Ctx, KeyChord)> = Vec::new();
        let mut set: Vec<Action> = Vec::new();
        for (id, chords) in FA_PRESET {
            let a = action_by_id(id).expect("FA preset action");
            let c = parse_chord_list(chords).expect("FA preset chord");
            let ctx = info(a).map_or(Ctx::Global, |i| i.ctx);
            taken.extend(c.iter().map(|k| (ctx, *k)));
            m.set(a, c);
            set.push(a);
        }
        if self == Preset::Fa {
            for id in FAF_ONLY {
                if let Some(a) = action_by_id(id) {
                    m.set(a, Vec::new());
                    set.push(a);
                }
            }
        }
        for info in actions() {
            if set.contains(&info.action) {
                continue;
            }
            let kept: Vec<KeyChord> =
                m.get(info.action).iter().copied().filter(|c| !taken.contains(&(info.ctx, *c))).collect();
            m.set(info.action, kept);
        }
        m
    }

    /// The preset `m` equals, if any.
    pub fn matching(m: &KeyMap) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.keymap() == *m)
    }
}

impl KeyMap {
    /// Phase 174: resets every action of `group` to its default.
    pub fn reset_group(&mut self, group: KeyGroup) {
        for a in actions() {
            if KeyGroup::of(a.action) == group {
                self.reset(a.action);
            }
        }
    }

    /// Phase 174: the chords of `action` as localized display names, `, `-separated (`-` when
    /// unbound).
    pub fn display_all_lang(&self, action: Action, lang: &str) -> String {
        let v = self.get(action);
        if v.is_empty() {
            return "-".to_string();
        }
        v.iter().map(|c| chord_display_lang(c, lang)).collect::<Vec<_>>().join(", ")
    }
}

/// Every `Action` value (the exhaustive list of the keymap tests).
#[cfg(test)]
pub fn every_action_for_tests() -> Vec<Action> {
    tests::every_action()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chords_parse_and_serialize_round_trip() {
        let c = parse_chord("Ctrl+Shift+K").unwrap();
        assert_eq!(c, KeyChord { key: KeyCode::KeyK, ctrl: true, shift: true, alt: false });
        assert_eq!(chord_to_string(&c), "Ctrl+Shift+K");
        assert_eq!(parse_chord("alt+f7").unwrap(), KeyChord { alt: true, ..KeyChord::plain(KeyCode::F7) });
        assert_eq!(parse_chord("1").unwrap().key, KeyCode::Digit1);
        assert_eq!(parse_chord("KeyA").unwrap().key, KeyCode::KeyA);
        assert_eq!(parse_chord("Esc").unwrap().key, KeyCode::Escape);
        assert!(parse_chord("Ctrl+").is_err());
        assert!(parse_chord("Hyper+K").is_err());
        assert!(parse_chord("Ctrl+Banana").is_err());
        let list = parse_chord_list("Z, Ctrl+R ,Z").unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(chords_to_string(&list), "Z,Ctrl+R");
        assert!(parse_chord_list("").unwrap().is_empty());
        // Every key name round-trips.
        for (n, k) in NAMED_KEYS {
            assert_eq!(parse_key_name(n), Some(*k), "{n}");
            assert_eq!(key_name(*k), Some(*n));
        }
    }

    #[test]
    fn defaults_match_legacy_bindings_and_are_conflict_free() {
        let m = KeyMap::default();
        assert!(m.conflicts().is_empty(), "{:?}", m.conflicts());
        let ids: Vec<&str> = actions().iter().map(|a| a.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len(), "duplicate action ids");
        let k = |key| m.lookup(key, false, false, false, false);
        assert_eq!(k(KeyCode::KeyB), Some(Action::BuildFactory));
        assert_eq!(k(KeyCode::KeyM), Some(Action::BuildExtractor));
        assert_eq!(k(KeyCode::KeyT), Some(Action::ProduceTank));
        assert_eq!(k(KeyCode::KeyW), Some(Action::PanUp));
        assert_eq!(k(KeyCode::ArrowUp), Some(Action::PanUp));
        assert_eq!(k(KeyCode::KeyR), Some(Action::ResetCamera));
        // Phase 147: F9 files a playtest report; quickload moved to Shift+F9.
        assert_eq!(k(KeyCode::F9), Some(Action::PlaytestCapture));
        assert_eq!(m.lookup(KeyCode::F9, false, true, false, false), Some(Action::QuickLoad));
        assert_eq!(k(KeyCode::F7), Some(Action::BookmarkRecall(0)));
        assert_eq!(k(KeyCode::F10), Some(Action::BookmarkRecall(2)));
        assert_eq!(m.lookup(KeyCode::F8, true, false, false, false), Some(Action::BookmarkSave(1)));
        // Ctrl+R repeat vs. plain R camera reset.
        assert_eq!(m.lookup(KeyCode::KeyR, true, false, false, false), Some(Action::ToggleRepeat));
        // Shift = x5 on produce keys; Shift+K is its own action.
        assert_eq!(m.lookup(KeyCode::KeyT, false, true, false, false), Some(Action::ProduceTank));
        assert_eq!(m.lookup(KeyCode::KeyK, false, true, false, false), Some(Action::EnhanceCycle));
        assert_eq!(m.lookup(KeyCode::KeyK, false, false, false, false), Some(Action::Enhance));
        assert_eq!(m.lookup(KeyCode::Enter, false, true, false, false), Some(Action::ChatAllies));
        // Phase 173: Ctrl+Shift+digit is the factory group; plain/Ctrl digits stay control groups.
        assert_eq!(m.lookup(KeyCode::Digit3, true, true, false, false), Some(Action::FactoryGroup(3)));
        assert_eq!(m.lookup(KeyCode::Digit0, false, false, false, false), Some(Action::Group(0)));
        // Exact actions do not fire with extra modifiers.
        assert_eq!(m.lookup(KeyCode::F1, false, true, false, false), None);
        assert_eq!(m.lookup(KeyCode::KeyB, false, false, true, false), None);
        // Card context overrides the global grid letters only while active.
        assert_eq!(m.lookup(KeyCode::KeyQ, false, false, false, true), Some(Action::CardSlot(0)));
        assert_eq!(m.lookup(KeyCode::KeyB, false, true, false, true), Some(Action::CardSlot(14)));
        assert_eq!(m.lookup(KeyCode::KeyQ, false, false, false, false), Some(Action::OrbitLeft));
        // Non-card keys still work with the card active.
        assert_eq!(m.lookup(KeyCode::KeyM, false, false, false, true), Some(Action::BuildExtractor));
    }

    #[test]
    fn chord_display_is_localized_in_every_language() {
        let alt_space = parse_chord("Alt+Space").unwrap();
        assert_eq!(chord_display_lang(&alt_space, "us"), "Alt+Space");
        assert_eq!(chord_display_lang(&alt_space, "de"), "Alt+Leertaste");
        for lang in crate::loc::FA_LANGUAGES {
            let shown = chord_display_lang(&alt_space, lang);
            assert_ne!(shown, "A-SPC", "{lang}");
            assert!(!shown.is_empty(), "{lang}");
            if lang != "us" {
                assert_ne!(shown, "Alt+Space", "{lang} keeps the English key name");
            }
            let ctrl_shift_k = chord_display_lang(&parse_chord("Ctrl+Shift+K").unwrap(), lang);
            assert!(ctrl_shift_k.ends_with("+K"), "{lang}: {ctrl_shift_k}");
        }
    }

    #[test]
    fn settings_round_trip_and_conflicts() {
        let mut m = KeyMap::default();
        m.set_from_setting("build_factory", "Ctrl+Shift+K").unwrap();
        m.set_from_setting("toggle_fog", "").unwrap();
        assert!(m.set_from_setting("nope", "K").is_err());
        assert!(m.set_from_setting("stop", "Ctrl+Nope").is_err());
        assert_eq!(m.get(Action::BuildFactory), &[parse_chord("Ctrl+Shift+K").unwrap()]);
        assert!(m.get(Action::ToggleFog).is_empty());
        assert_eq!(m.lookup(KeyCode::KeyB, false, false, false, false), None);
        assert_eq!(m.lookup(KeyCode::KeyK, true, true, false, false), Some(Action::BuildFactory));

        let mut back = KeyMap::default();
        for (k, v) in m.to_settings() {
            back.set_from_setting(k.strip_prefix("key.").unwrap(), &v).unwrap();
        }
        assert_eq!(back, m);
        assert!(!back.is_default());

        // Conflict: bind stop to B as well as ... the factory key moved away, so bind it to S's twin.
        m.set(Action::Stop, vec![KeyChord::plain(KeyCode::KeyA)]);
        let c = m.conflicts();
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].chord, KeyChord::plain(KeyCode::KeyA));
        assert_eq!(m.conflicts_with(Action::Stop), vec![Action::AttackMove]);
        // Card slots never conflict with global keys.
        m.set(Action::CardSlot(0), vec![KeyChord::plain(KeyCode::KeyM)]);
        assert_eq!(m.conflicts().len(), 1);
        m.reset(Action::Stop);
        m.reset(Action::CardSlot(0));
        assert!(m.conflicts().is_empty());
        assert_eq!(short_label(&parse_chord("Ctrl+F7").unwrap()), "^F7");
        assert_eq!(short_label(&parse_chord("Digit4").unwrap()), "4");
    }

    /// Every `Action` value, written out so a new variant fails to compile here until it is
    /// added (the `match` has no wildcard).
    pub(super) fn every_action() -> Vec<Action> {
        use Action as A;
        let mut v = vec![
            A::CancelOrMenu,
            A::ChatAll,
            A::ChatAllies,
            A::ScoreScreen,
            A::QuickSave,
            A::QuickLoad,
            A::PlaytestCapture,
            A::SelectAcu,
            A::SelectFactories,
            A::SelectArmy,
            A::IdleEngineer,
            A::ReplayPerspective,
            A::ReplayBack,
            A::ReplayForward,
            A::ReplayStart,
            A::CenterSelection,
            A::ResetCamera,
            A::PanUp,
            A::PanDown,
            A::PanLeft,
            A::PanRight,
            A::OrbitLeft,
            A::OrbitRight,
            A::AttackMove,
            A::Stop,
            A::BuildFactory,
            A::BuildExtractor,
            A::BuildGenerator,
            A::BuildPointDefense,
            A::BuildRadar,
            A::ProduceEngineer,
            A::ProduceTank,
            A::ProduceBot,
            A::ProduceArtillery,
            A::OverchargeNearest,
            A::UnloadMode,
            A::Enhance,
            A::EnhanceCycle,
            A::ToggleShield,
            A::ToggleRepeat,
            A::GiveToAlly,
            A::TeamShare,
            A::Pause,
            A::SpeedUp,
            A::SpeedDown,
            A::ToggleAi,
            A::ToggleFog,
            A::ToggleProfiler,
            A::OrderMove,
            A::OrderPatrol,
            A::OrderAssist,
            A::OrderGuard,
            A::OrderRepair,
            A::OrderReclaim,
            A::OrderLoad,
            A::OrderOvercharge,
            A::OrderLaunchMissile,
            A::CardNextTab,
            A::HotbuildFactory,
            A::HotbuildDefense,
            A::HotbuildEconomy,
            A::HotbuildIntel,
            A::TemplateSave,
            A::TemplateCycle,
            A::CasterGraphs,
            A::CasterGraphSeries,
            A::CasterPip,
            A::CasterFollow,
            A::CasterFollowNext,
            A::CasterPreset,
            A::CasterPresetSave,
            A::CycleSubgroup,
            A::EconomyOverlay,
            A::RangeOverlay,
            A::PingWheel,
            A::TransmissionLog,
            A::SelectEngineers,
            A::SelectAllUnits,
            A::SelectSameTypeMap,
            A::SelectAir,
            A::SelectNaval,
            A::SelectLand,
            A::SelectIdleAll,
            A::GotoCommander,
            A::CopyQueue,
            A::PasteQueue,
            A::JumpLastAlert,
            A::NotificationHistory,
            A::HotkeyOverlay,
        ];
        v.extend((0..=9).map(A::Group));
        v.extend((0..=9).map(A::FactoryGroup));
        v.extend((0..BOOKMARKS as u8).map(A::BookmarkSave));
        v.extend((0..BOOKMARKS as u8).map(A::BookmarkRecall));
        v.extend((0..CARD_SLOTS as u8).map(A::CardSlot));
        for a in &v {
            // Exhaustiveness guard: add new variants to the list above.
            match a {
                A::CancelOrMenu | A::ChatAll | A::ChatAllies | A::ScoreScreen | A::QuickSave | A::QuickLoad => {}
                A::PlaytestCapture => {}
                A::SelectAcu | A::SelectFactories | A::SelectArmy | A::IdleEngineer | A::ReplayPerspective => {}
                A::ReplayBack | A::ReplayForward | A::ReplayStart | A::CenterSelection | A::ResetCamera => {}
                A::PanUp | A::PanDown | A::PanLeft | A::PanRight | A::OrbitLeft | A::OrbitRight => {}
                A::AttackMove | A::Stop | A::BuildFactory | A::BuildExtractor | A::BuildGenerator => {}
                A::BuildPointDefense | A::BuildRadar | A::ProduceEngineer | A::ProduceTank | A::ProduceBot => {}
                A::ProduceArtillery | A::OverchargeNearest | A::UnloadMode | A::Enhance | A::EnhanceCycle => {}
                A::ToggleShield | A::ToggleRepeat | A::GiveToAlly | A::Pause | A::SpeedUp | A::SpeedDown => {}
                A::TeamShare => {}
                A::ToggleAi | A::ToggleFog | A::ToggleProfiler | A::OrderMove | A::OrderPatrol => {}
                A::OrderAssist | A::OrderGuard | A::OrderRepair | A::OrderReclaim | A::OrderLoad => {}
                A::OrderOvercharge | A::OrderLaunchMissile | A::CardNextTab | A::HotbuildFactory => {}
                A::HotbuildDefense | A::HotbuildEconomy | A::HotbuildIntel | A::TemplateSave => {}
                A::TemplateCycle | A::CasterGraphs | A::CasterGraphSeries | A::CasterPip | A::CasterFollow => {}
                A::CasterFollowNext | A::Group(_) | A::BookmarkSave(_) | A::BookmarkRecall(_) | A::CardSlot(_) => {}
                A::CycleSubgroup | A::EconomyOverlay | A::PingWheel | A::TransmissionLog => {}
                A::RangeOverlay | A::CasterPreset | A::CasterPresetSave => {}
                A::SelectEngineers | A::SelectAllUnits | A::SelectSameTypeMap | A::SelectAir => {}
                A::SelectNaval | A::SelectLand | A::SelectIdleAll | A::GotoCommander => {}
                A::FactoryGroup(_) | A::CopyQueue | A::PasteQueue => {}
                A::JumpLastAlert | A::HotkeyOverlay => {}
                A::NotificationHistory => {}
            }
        }
        v
    }

    /// Phase 90: every hotkey action is in the rebinding table with a default binding, a
    /// settings key that round-trips a rebinding, and a localized label in every FA language.
    #[test]
    fn every_action_is_rebindable_persisted_and_labelled_in_every_language() {
        let all = every_action();
        let table: Vec<Action> = actions().iter().map(|a| a.action).collect();
        assert_eq!(all.len(), table.len(), "table vs enum");
        for a in &all {
            let info = info(*a).unwrap_or_else(|| panic!("{a:?} has no binding entry"));
            assert!(!info.defaults.is_empty(), "{a:?} has no default binding");
            // Rebind to an unusual chord, persist, reload.
            let mut s = crate::settings::Settings::default();
            s.set(&format!("key.{}", info.id), "Ctrl+Alt+F12").unwrap();
            let (back, warnings) = crate::settings::Settings::parse(&s.to_ini());
            assert!(warnings.is_empty(), "{warnings:?}");
            assert_eq!(back.keys.get(*a), &[KeyChord { ctrl: true, alt: true, ..KeyChord::plain(KeyCode::F12) }]);
            // The new chord collides with nothing else; binding it to a second action is reported.
            if !matches!(a, Action::CardSlot(_)) {
                assert!(back.keys.conflicts_with(*a).is_empty(), "{a:?}");
            }
            let key = label_key(info);
            for lang in crate::loc::FA_LANGUAGES {
                let t = crate::loc::tr_lang(lang, &key, "");
                assert!(!t.is_empty(), "{a:?}: no {lang} label ({key})");
                let shown = localized_label_lang(info, lang);
                assert!(!shown.contains('{'), "{a:?} {lang}: unfilled placeholder in '{shown}'");
            }
        }
        // Conflicts are detected: bind Stop to the Pause key.
        let mut m = KeyMap::default();
        m.set(Action::Stop, m.get(Action::Pause).to_vec());
        assert!(m.conflicts_with(Action::Stop).contains(&Action::Pause));
        // Numbered families get their numbers.
        let g = info(Action::Group(3)).unwrap();
        assert_eq!(localized_label_lang(g, "us"), "Control group 3 (Ctrl assign)");
        assert_eq!(localized_label_lang(info(Action::CardSlot(6)).unwrap(), "de"), "Kartenfeld 7 (Zeile 2, Spalte 2)");
    }

    /// Phase 174: every action has a help group, groups and presets have labels in every
    /// language, and the Frontier Rift / FA / FAF presets are conflict-free and distinct.
    #[test]
    fn help_groups_and_presets() {
        use std::collections::HashSet;
        let groups: HashSet<KeyGroup> = every_action().into_iter().map(KeyGroup::of).collect();
        assert_eq!(groups.len(), KeyGroup::ALL.len(), "every group has actions");
        for lang in crate::loc::FA_LANGUAGES {
            for g in KeyGroup::ALL {
                assert!(
                    !crate::loc::tr_lang(lang, &format!("key.group_name.{}", g.id()), "").is_empty(),
                    "{lang} {g:?}"
                );
            }
            for p in Preset::ALL {
                assert!(!crate::loc::tr_lang(lang, &format!("key.preset.{}", p.id()), "").is_empty(), "{lang} {p:?}");
            }
        }
        for p in Preset::ALL {
            let m = p.keymap();
            assert!(m.conflicts().is_empty(), "{p:?}: {:?}", m.conflicts());
            assert_eq!(Preset::matching(&m), Some(p), "{p:?} is recognised");
        }
        assert_eq!(Preset::keymap(Preset::FrontierRift), KeyMap::default());
        // FA preset: FA's defaultKeyMap.lua chords (Phase 143 list).
        let fa = Preset::Fa.keymap();
        let k = |m: &KeyMap, s: &str| {
            let c = parse_chord(s).unwrap();
            m.lookup(c.key, c.ctrl, c.shift, c.alt, false)
        };
        assert_eq!(k(&fa, "M"), Some(Action::OrderMove));
        assert_eq!(k(&fa, "P"), Some(Action::OrderPatrol));
        assert_eq!(k(&fa, "R"), Some(Action::OrderRepair));
        assert_eq!(k(&fa, "E"), Some(Action::OrderReclaim));
        assert_eq!(k(&fa, "I"), Some(Action::OrderGuard));
        assert_eq!(k(&fa, "V"), Some(Action::ResetCamera));
        assert_eq!(k(&fa, "T"), Some(Action::CasterFollow));
        assert_eq!(k(&fa, "F1"), Some(Action::HotkeyOverlay));
        assert_eq!(k(&fa, "F2"), Some(Action::ScoreScreen));
        assert_eq!(k(&fa, "F3"), Some(Action::QuickSave));
        assert_eq!(k(&fa, "Ctrl+A"), Some(Action::SelectAir));
        assert_eq!(k(&fa, "Ctrl+S"), Some(Action::SelectNaval));
        assert_eq!(k(&fa, "Ctrl+L"), Some(Action::SelectLand));
        assert_eq!(k(&fa, "Shift+T"), Some(Action::TemplateSave));
        assert_eq!(k(&fa, "Ctrl+Shift+3"), Some(Action::FactoryGroup(3)));
        assert!(fa.get(Action::CopyQueue).is_empty(), "FAF-era copy is not in plain FA");
        // FAF = FA + the FAF-era queue copy / paste.
        let faf = Preset::Faf.keymap();
        assert_eq!(k(&faf, "Ctrl+Shift+C"), Some(Action::CopyQueue));
        assert_eq!(k(&faf, "M"), Some(Action::OrderMove));
        // Section reset only touches its group.
        let mut m = Preset::Fa.keymap();
        m.reset_group(KeyGroup::Orders);
        assert_eq!(m.get(Action::OrderMove), KeyMap::default().get(Action::OrderMove));
        assert_eq!(k(&m, "V"), Some(Action::ResetCamera), "camera keys keep the FA chord");
        assert_eq!(KeyMap::default().display_all_lang(Action::JumpLastAlert, "de"), "Alt+Leertaste");
    }
}
