//! Phase 93: `settings.ini` schema versioning and migration.
//!
//! Since Phase 93 the file starts with `schema=N` ([`SCHEMA_VERSION`]). Files written before
//! that carry no version; their format is recognised by the keys they hold (every earlier
//! options screen wrote every key it knew, see [`FORMATS`]), and the chain of [`step`]s brings
//! them to the current format: value changes (a removed shadow level, an old default that
//! never reached the mixer) are rewritten, keys that did not exist yet keep their defaults.
//!
//! The formats, reconstructed from the history of `src/settings.rs`:
//!
//! | schema | phase | keys added | value changes on upgrade |
//! |---|---|---|---|
//! | 1 | 20–25 | resolution … card_hotkeys, `key.<action>` | |
//! | 2 | 26–27 | ui_theme, rendezvous_server | |
//! | 3 | 37 | language | |
//! | 4 | 39 | colorblind, mouse_swap, subtitles | |
//! | 5 | 42 | bloom, aa, gamma | |
//! | 6 | 51–67 | mods | |
//! | 7 | 75 | (none) | `shadow_quality=medium` → `high` |
//! | 8 | 76 | water_quality | |
//! | 9 | 90 | ui_scale, gamepad, pad_*, `pad.<button>` | |
//! | 10 | 92 | game_dir, first_run_done | a missing `first_run_done` → `true` |
//! | 11 | 93 | schema, voice/ambient/ui volume, effect_density, lod_detail, perf_overlay, scroll/zoom speed, force_relay, record_replays, crash_reports, maps_dir, mods_dir | `music_volume=80` → `100`; LOW / MEDIUM preset graphics gain the preset's effect density and detail |
//! | 12 | 94 | render_scale, low_end, battery_fps_cap | |
//! | 13 | 96 | update_check | |
//! | 14 | 86 | steam_app_id | |
//! | 15 | 140 | unit_outline | |
//! | 16 | 149 | panel_symbols, battlefield_symbols | |
//! | 17 | 110 | chat_filter | |
//! | 18 | 174 | hints, hints_seen | `key.toggle_ai=F1` → `Ctrl+F1` (F1 opens the hotkey overlay now) |
//! | 19 | 117 | telemetry, telemetry_url | |
//! | 20 | 191 | (none) | `last_skirmish` / `skirmish_presets`: setups `v1` (faction = list index) → `v2` (faction = key) |
//! | 21 | 267 | notif_sound_ask, notif_sound_gift, notif_sound_attack, notif_sound_commander, notif_sound_build, notif_sound_network | |
//!
//! Unknown keys are not dropped here: [`crate::settings::Settings::parse`] keeps them verbatim
//! (and reports them), so a file from a newer version survives a save by this one.

/// The current settings format.
pub const SCHEMA_VERSION: u32 = 21;

/// One settings format: the keys its options screen introduced.
#[derive(Debug, Clone, Copy)]
pub struct Format {
    pub schema: u32,
    pub phase: &'static str,
    /// Keys first written by this format (`key.` / `pad.` stand for their families).
    pub added: &'static [&'static str],
}

pub const FORMATS: [Format; 21] = [
    Format {
        schema: 1,
        phase: "20",
        added: &[
            "resolution",
            "fullscreen",
            "vsync",
            "shadow_quality",
            "master_volume",
            "music_volume",
            "sfx_volume",
            "default_faction",
            "player_name",
            "edge_scroll",
            "last_host",
            "card_hotkeys",
            "key.",
        ],
    },
    Format { schema: 2, phase: "26-27", added: &["ui_theme", "rendezvous_server"] },
    Format { schema: 3, phase: "37", added: &["language"] },
    Format { schema: 4, phase: "39", added: &["colorblind", "mouse_swap", "subtitles"] },
    Format { schema: 5, phase: "42", added: &["bloom", "aa", "gamma"] },
    Format { schema: 6, phase: "51", added: &["mods"] },
    Format { schema: 7, phase: "75", added: &[] },
    Format { schema: 8, phase: "76", added: &["water_quality"] },
    Format {
        schema: 9,
        phase: "90",
        added: &["ui_scale", "gamepad", "pad_deadzone", "pad_speed", "pad_invert_y", "pad."],
    },
    Format { schema: 10, phase: "92", added: &["game_dir", "first_run_done"] },
    Format {
        schema: 11,
        phase: "93",
        added: &[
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
        ],
    },
    Format { schema: 12, phase: "94", added: &["render_scale", "low_end", "battery_fps_cap"] },
    Format { schema: 13, phase: "96", added: &["update_check"] },
    Format { schema: 14, phase: "86", added: &["steam_app_id"] },
    Format { schema: 15, phase: "140", added: &["unit_outline"] },
    Format { schema: 16, phase: "149", added: &["panel_symbols", "battlefield_symbols"] },
    Format { schema: 17, phase: "110", added: &["chat_filter"] },
    Format { schema: 18, phase: "174", added: &["hints", "hints_seen"] },
    Format { schema: 19, phase: "117", added: &["telemetry", "telemetry_url"] },
    Format { schema: 20, phase: "191", added: &[] },
    Format {
        schema: 21,
        phase: "267",
        added: &[
            "notif_sound_ask",
            "notif_sound_gift",
            "notif_sound_attack",
            "notif_sound_commander",
            "notif_sound_build",
            "notif_sound_network",
        ],
    },
];

/// One `key=value` line of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 1-based line number in the original text (`0` for lines a migration added).
    pub line: usize,
    pub key: String,
    pub value: String,
}

/// The file's lines in the current format.
#[derive(Debug, Clone, Default)]
pub struct Migrated {
    /// Format of the file as read (`SCHEMA_VERSION` for a clean or current file).
    pub from: u32,
    /// The file said `schema=N` (else the format was detected from its keys).
    pub explicit: bool,
    pub entries: Vec<Entry>,
    /// Lines that could not be read (missing `=`, bad `schema`, newer version notice).
    pub warnings: Vec<String>,
    /// What the migration changed, one line per step that changed something.
    pub notes: Vec<String>,
}

fn key_is(e: &Entry, k: &str) -> bool {
    e.key.trim().eq_ignore_ascii_case(k)
}

fn has(entries: &[Entry], key: &str) -> bool {
    if let Some(prefix) = key.strip_suffix('.') {
        let p = format!("{prefix}.");
        return entries.iter().any(|e| e.key.trim().to_ascii_lowercase().starts_with(&p));
    }
    entries.iter().any(|e| key_is(e, key))
}

fn value_of<'a>(entries: &'a [Entry], key: &str) -> Option<&'a str> {
    entries.iter().rev().find(|e| key_is(e, key)).map(|e| e.value.trim())
}

fn set_value(entries: &mut Vec<Entry>, key: &str, value: &str) {
    let mut found = false;
    for e in entries.iter_mut().filter(|e| key_is(e, key)) {
        e.value = value.to_string();
        found = true;
    }
    if !found {
        entries.push(Entry { line: 0, key: key.to_string(), value: value.to_string() });
    }
}

/// The newest pre-schema format whose keys appear in `entries` (at least 1).
pub fn detect_legacy(entries: &[Entry]) -> u32 {
    FORMATS
        .iter()
        .filter(|f| f.schema < SCHEMA_VERSION && f.added.iter().any(|k| has(entries, k)))
        .map(|f| f.schema)
        .max()
        .unwrap_or(1)
}

/// Phase 92 graphics presets (shadows, water, bloom, anti-aliasing) and the effect density /
/// detail distance the Phase 93 preset of the same name adds.
const PHASE92_PRESETS: [(&str, &str, bool, &str, u16, u16); 2] =
    [("off", "low", false, "off", 50, 75), ("low", "low", true, "fxaa", 75, 90)];

/// Upgrades `entries` from format `from` to `from + 1`; returns a note when it changed anything.
pub fn step(from: u32, entries: &mut Vec<Entry>) -> Option<String> {
    match from {
        // Phase 75: the single 2048² shadow map (`medium`) became the cascaded `high`.
        6 => {
            let v = value_of(entries, "shadow_quality")?;
            v.eq_ignore_ascii_case("medium").then(|| {
                set_value(entries, "shadow_quality", "high");
                "shadow_quality medium -> high (Phase 75 cascades)".to_string()
            })
        }
        // Phase 92: a profile that existed before the first-run wizard is already set up.
        9 => (!entries.is_empty() && !has(entries, "first_run_done")).then(|| {
            set_value(entries, "first_run_done", "true");
            "first_run_done = true (profile predates the setup wizard)".to_string()
        }),
        // Phase 93: volumes reach the mixer now. 80 % music was the old default that never
        // played quieter, so it becomes the new default (100 %); a LOW / MEDIUM preset
        // picked in the Phase 92 wizard gains that preset's new effect density and detail.
        10 => {
            let mut notes = Vec::new();
            if value_of(entries, "music_volume") == Some("80") {
                set_value(entries, "music_volume", "100");
                notes.push("music_volume 80 -> 100 (old default)".to_string());
            }
            let graphics = (
                value_of(entries, "shadow_quality").unwrap_or("high").to_ascii_lowercase(),
                value_of(entries, "water_quality").unwrap_or("high").to_ascii_lowercase(),
                value_of(entries, "bloom")
                    .map(|b| matches!(b.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")),
                value_of(entries, "aa").unwrap_or("msaa4").to_ascii_lowercase(),
            );
            let no_new = !has(entries, "effect_density") && !has(entries, "lod_detail");
            for (sh, wa, bloom, aa, density, detail) in PHASE92_PRESETS {
                if no_new
                    && graphics.0 == sh
                    && graphics.1 == wa
                    && graphics.2.unwrap_or(true) == bloom
                    && graphics.3 == aa
                {
                    set_value(entries, "effect_density", &density.to_string());
                    set_value(entries, "lod_detail", &detail.to_string());
                    notes.push(format!("preset graphics -> effect_density {density}, lod_detail {detail}"));
                }
            }
            (!notes.is_empty()).then(|| notes.join("; "))
        }
        // Phase 174: F1 opens the hotkey overlay (FA's key-bindings help); the AI toggle that
        // had it moves to Ctrl+F1 unless the player already bound the overlay themselves.
        17 => (value_of(entries, "key.toggle_ai").is_some_and(|v| v.eq_ignore_ascii_case("F1"))
            && !has(entries, "key.hotkey_overlay"))
        .then(|| {
            set_value(entries, "key.toggle_ai", "Ctrl+F1");
            "key.toggle_ai F1 -> Ctrl+F1 (F1 shows the hotkeys now)".to_string()
        }),
        // Phase 191: saved skirmish setups named factions by their index in the lobby list,
        // which shifts with the enabled mods (an out-of-range index silently became UEF). They
        // name the faction key now; the index form is rewritten with the order it had
        // (`crate::lobby::LEGACY_FACTION_ORDER`).
        19 => {
            let mut notes = Vec::new();
            if let Some(v) = value_of(entries, "last_skirmish").map(str::to_string)
                && v.starts_with("v1|")
                && let Some(up) = crate::lobby::SavedSetup::upgrade_text(&v)
            {
                set_value(entries, "last_skirmish", &up);
                notes.push("last_skirmish factions by key".to_string());
            }
            if let Some(v) = value_of(entries, "skirmish_presets").map(str::to_string)
                && v.contains("v1|")
            {
                let up: Vec<String> = v
                    .split(';')
                    .map(|p| match p.split_once('=') {
                        Some((name, enc)) if enc.starts_with("v1|") => crate::lobby::SavedSetup::upgrade_text(enc)
                            .map_or_else(|| p.to_string(), |e| format!("{name}={e}")),
                        _ => p.to_string(),
                    })
                    .collect();
                set_value(entries, "skirmish_presets", &up.join(";"));
                notes.push("skirmish_presets factions by key".to_string());
            }
            (!notes.is_empty()).then(|| notes.join("; "))
        }
        _ => None,
    }
}

/// Reads `text` and brings it to [`SCHEMA_VERSION`].
pub fn migrate(text: &str) -> Migrated {
    let mut m = Migrated { from: SCHEMA_VERSION, ..Migrated::default() };
    let mut schema: Option<u32> = None;
    for (n, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            m.warnings.push(format!("line {}: missing '='", n + 1));
            continue;
        };
        if k.trim().eq_ignore_ascii_case("schema") {
            match v.trim().parse::<u32>() {
                Ok(s) if s >= 1 => schema = Some(s),
                _ => m.warnings.push(format!("line {}: '{}' is not a schema version", n + 1, v.trim())),
            }
            continue;
        }
        m.entries.push(Entry { line: n + 1, key: k.trim().to_string(), value: v.trim().to_string() });
    }
    m.from = match schema {
        Some(s) => {
            m.explicit = true;
            s
        }
        None if m.entries.is_empty() => SCHEMA_VERSION,
        None => detect_legacy(&m.entries),
    };
    if m.from > SCHEMA_VERSION {
        m.warnings.push(format!(
            "settings written by a newer farust (schema {} > {SCHEMA_VERSION}); unknown keys are kept",
            m.from
        ));
        return m;
    }
    for v in m.from..SCHEMA_VERSION {
        if let Some(note) = step(v, &mut m.entries) {
            let phase = FORMATS.iter().find(|f| f.schema == v + 1).map_or("?", |f| f.phase);
            m.notes.push(format!("schema {v} -> {} (Phase {phase}): {note}", v + 1));
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{AaMode, Settings, ShadowQuality, UiScale, UiTheme, WaterQuality};

    fn fixture(name: &str) -> String {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/settings").join(name);
        std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
    }

    /// Every pre-schema fixture: (file, detected schema, check of the migrated settings).
    #[allow(clippy::type_complexity)]
    fn fixtures() -> Vec<(&'static str, u32, Box<dyn Fn(&Settings)>)> {
        vec![
            (
                "v01_phase20.ini",
                1,
                Box::new(|s: &Settings| {
                    assert_eq!(s.resolution, (1600, 900));
                    assert!(s.fullscreen && !s.vsync);
                    assert_eq!(s.shadow_quality, ShadowQuality::High, "medium -> high");
                    assert_eq!((s.master_volume, s.music_volume, s.sfx_volume), (70, 100, 90));
                    assert_eq!(s.default_faction, 1);
                    assert_eq!(s.player_name, "Old Guard");
                    assert!(!s.edge_scroll && s.card_hotkeys);
                    assert_eq!(s.last_host, "10.0.0.2:15000");
                    let ka = crate::keymap::action_by_id("build_factory").unwrap();
                    assert_eq!(crate::keymap::chords_to_string(s.keys.get(ka)), "Ctrl+B");
                    // Keys introduced later keep their defaults.
                    let d = Settings::default();
                    assert_eq!(s.ui_theme, d.ui_theme);
                    assert_eq!(s.water_quality, WaterQuality::High);
                    assert!(s.first_run_done, "an old profile is set up");
                }),
            ),
            (
                "v02_phase26.ini",
                2,
                Box::new(|s: &Settings| {
                    assert_eq!(s.ui_theme, UiTheme::Classic);
                    assert_eq!(s.rendezvous_server, "relay.example.net:15050");
                    assert_eq!(s.shadow_quality, ShadowQuality::Low);
                    assert!(s.first_run_done);
                }),
            ),
            (
                "v03_phase37.ini",
                3,
                Box::new(|s: &Settings| {
                    assert_eq!(s.language, "de");
                    assert_eq!(s.music_volume, 40, "a non-default music volume stays");
                }),
            ),
            (
                "v04_phase39.ini",
                4,
                Box::new(|s: &Settings| {
                    assert!(s.colorblind && s.mouse_swap && !s.subtitles);
                    assert_eq!(s.shadow_quality, ShadowQuality::High);
                }),
            ),
            (
                "v05_phase42.ini",
                5,
                Box::new(|s: &Settings| {
                    assert!(!s.bloom);
                    assert_eq!(s.aa, AaMode::Fxaa);
                    assert_eq!(s.gamma_x100, 115);
                }),
            ),
            (
                "v06_phase51.ini",
                6,
                Box::new(|s: &Settings| {
                    assert_eq!(s.mods, vec!["heavy-armor-001".to_string(), "Better Lights".to_string()]);
                    assert_eq!(s.shadow_quality, ShadowQuality::High, "medium -> high");
                }),
            ),
            (
                "v08_phase76.ini",
                8,
                Box::new(|s: &Settings| {
                    assert_eq!(s.water_quality, WaterQuality::Low);
                    assert_eq!(s.music_volume, 100, "old default 80 -> 100");
                }),
            ),
            (
                "v09_phase90.ini",
                9,
                Box::new(|s: &Settings| {
                    assert_eq!(s.ui_scale, UiScale::Percent(125));
                    assert!(!s.gamepad && s.pad_invert_y);
                    assert_eq!((s.pad_deadzone, s.pad_speed), (25, 150));
                    assert_eq!(s.pad.get_setting("a").as_deref(), Some("command"));
                    assert!(s.first_run_done);
                }),
            ),
            (
                "v10_phase92.ini",
                10,
                Box::new(|s: &Settings| {
                    assert_eq!(s.game_dir, "/games/Forged Alliance");
                    assert!(!s.first_run_done, "an explicit false stays");
                    // The Phase 92 LOW preset gains the new preset knobs.
                    assert_eq!(s.shadow_quality, ShadowQuality::Off);
                    assert_eq!((s.effect_density, s.lod_detail), (50, 75));
                    assert_eq!(
                        crate::first_run::GraphicsPreset::matching(s),
                        Some(crate::first_run::GraphicsPreset::Low)
                    );
                    // New Phase 93 keys: defaults.
                    assert_eq!((s.voice_volume, s.ambient_volume, s.ui_volume), (100, 100, 100));
                    assert!(s.record_replays && s.crash_reports && !s.force_relay);
                }),
            ),
            (
                "v11_phase93.ini",
                11,
                Box::new(|s: &Settings| {
                    // The Phase 93 MEDIUM preset stays MEDIUM; the Phase 94 keys get defaults.
                    assert_eq!(
                        crate::first_run::GraphicsPreset::matching(s),
                        Some(crate::first_run::GraphicsPreset::Medium)
                    );
                    assert_eq!((s.music_volume, s.voice_volume, s.zoom_speed), (70, 90, 80));
                    assert!(s.perf_overlay && !s.crash_reports);
                    assert_eq!(s.render_scale, crate::settings::RenderScale::Percent(100));
                    assert!(!s.low_end);
                    assert_eq!(s.battery_fps_cap, crate::settings::BATTERY_CAP_DEFAULT);
                }),
            ),
            (
                "v12_phase94.ini",
                12,
                Box::new(|s: &Settings| {
                    // Phase 94 keys kept; the Phase 96 update check stays off (opt-in).
                    assert_eq!(s.render_scale, crate::settings::RenderScale::Auto);
                    assert!(s.low_end);
                    assert_eq!(s.battery_fps_cap, 45);
                    assert!(!s.update_check);
                }),
            ),
            (
                "v13_phase96.ini",
                13,
                Box::new(|s: &Settings| {
                    // The Phase 96 opt-in survives; the Phase 86 Steam App ID gets its default.
                    assert!(s.update_check);
                    assert_eq!(s.steam_app_id, crate::steam_net::DEFAULT_APP_ID);
                }),
            ),
            (
                "v15_phase140.ini",
                15,
                Box::new(|s: &Settings| {
                    assert!(s.unit_outline);
                    assert!(!s.panel_symbols && !s.battlefield_symbols, "Phase 149 options default off");
                }),
            ),
            (
                "v16_phase149.ini",
                16,
                Box::new(|s: &Settings| {
                    assert!(s.panel_symbols && !s.battlefield_symbols);
                    assert!(!s.chat_filter, "the Phase 110 chat filter defaults off (opt-in)");
                }),
            ),
            (
                "v17_phase110.ini",
                17,
                Box::new(|s: &Settings| {
                    use crate::keymap::Action as KA;
                    assert!(s.chat_filter);
                    // Phase 174: the old F1 AI toggle moves aside for the hotkey overlay.
                    let ai: Vec<String> = s.keys.get(KA::ToggleAi).iter().map(crate::keymap::chord_display).collect();
                    assert_eq!(ai, vec!["Ctrl+F1".to_string()]);
                    assert!(s.keys.conflicts_with(KA::HotkeyOverlay).is_empty(), "{:?}", s.keys.conflicts());
                    assert!(s.hints && s.hints_seen.is_empty(), "first-time hints start on");
                }),
            ),
            (
                "v18_phase174.ini",
                18,
                Box::new(|s: &Settings| {
                    assert!(s.hints && s.hints_seen == "adjacency");
                    assert!(!s.telemetry, "Phase 117 telemetry defaults off (strictly opt-in)");
                    assert!(s.telemetry_url.is_empty(), "Phase 117 telemetry_url has no default server");
                }),
            ),
            (
                "v19_phase117.ini",
                19,
                Box::new(|s: &Settings| {
                    // Phase 191: the owner's setup (all seven factions by list index) keeps
                    // its factions by key instead of turning the content factions into UEF.
                    assert_eq!(
                        s.last_skirmish,
                        "v2|SCMP_009|64087|a:uef:0:1:0,a:aeon:1:1:1,a:cybran:0:1:2,a:seraphim:1:1:3,a:bloom:0:1:4,a:lattice:1:1:5,a:rustborn:0:1:6,h:aeon:1:1:7"
                    );
                    // Presets too; an index past the known list stays visible as `#9`.
                    assert_eq!(
                        s.skirmish_presets,
                        "Duel=v2|SCMP_001|7|h:bloom:0:1:0,a:rustborn:1:2:1;Odd=v2|SCMP_002|9|h:uef:0:1:0,a:#9:1:1:1"
                    );
                    assert!(!s.telemetry);
                }),
            ),
            (
                "v20_phase191.ini",
                20,
                Box::new(|s: &Settings| {
                    // Phase 267: a file from before the notification sounds gets every kind on.
                    assert_eq!(s.last_skirmish, "v2|SCMP_009|64087|a:uef:0:1:0,h:aeon:1:1:1");
                    assert!(s.notif_sound_ask && s.notif_sound_gift && s.notif_sound_attack);
                    assert!(s.notif_sound_commander && s.notif_sound_build && s.notif_sound_network);
                }),
            ),
            (
                "v14_phase86.ini",
                14,
                Box::new(|s: &Settings| {
                    // The Phase 86 App ID survives; the Phase 140 unit outline gets its default.
                    assert_eq!(s.steam_app_id, 2_000_000);
                    assert!(!s.unit_outline);
                }),
            ),
        ]
    }

    #[test]
    fn every_earlier_format_migrates_to_the_current_schema() {
        let mut seen = std::collections::BTreeSet::new();
        for (file, schema, check) in fixtures() {
            let text = fixture(file);
            let m = migrate(&text);
            // Since Phase 93 (schema 11) files say their schema.
            assert_eq!(m.explicit, schema >= 11, "{file}");
            assert_eq!(m.from, schema, "{file}: detected format");
            seen.insert(schema);
            let (s, warnings) = Settings::parse(&text);
            assert!(warnings.is_empty(), "{file}: {warnings:?}");
            check(&s);
            // Saving writes the current schema, and reading that back changes nothing.
            let out = s.to_ini();
            assert!(out.contains(&format!("\nschema={SCHEMA_VERSION}\n")), "{file}");
            let again = migrate(&out);
            assert!(again.explicit && again.from == SCHEMA_VERSION && again.notes.is_empty(), "{file}");
            let (back, w2) = Settings::parse(&out);
            assert!(w2.is_empty(), "{file}: {w2:?}");
            assert_eq!(back, s, "{file}: round trip");
        }
        // Schema 7 (Phase 75) only changed a value: its files hold the schema 6 keys and are
        // detected as 6 (the 6 -> 7 step is a no-op for them unless they still say `medium`).
        for f in FORMATS.iter().filter(|f| f.schema < SCHEMA_VERSION && f.schema != 7) {
            assert!(seen.contains(&f.schema), "no fixture for schema {} (Phase {})", f.schema, f.phase);
        }
    }

    #[test]
    fn current_file_has_an_explicit_schema_and_needs_no_migration() {
        let text = Settings::default().to_ini();
        let m = migrate(&text);
        assert!(m.explicit);
        assert_eq!(m.from, SCHEMA_VERSION);
        assert!(m.notes.is_empty() && m.warnings.is_empty());
        // A clean (empty) file is current too.
        assert_eq!(migrate("").from, SCHEMA_VERSION);
        assert_eq!(migrate("# just a comment\n").from, SCHEMA_VERSION);
    }

    #[test]
    fn unknown_and_newer_keys_are_kept_and_reported() {
        let text = format!(
            "schema={}\nresolution=1920x1080\nhud_glow=on\nkey.warp_drive=Ctrl+W\npad.paddle_l=select\n",
            SCHEMA_VERSION + 3
        );
        let (s, w) = Settings::parse(&text);
        assert_eq!(s.resolution, (1920, 1080));
        assert!(w.iter().any(|m| m.contains("newer farust")), "{w:?}");
        for k in ["hud_glow", "key.warp_drive", "pad.paddle_l"] {
            assert!(w.iter().any(|m| m.contains(&format!("unknown key '{k}' (kept)"))), "{k}: {w:?}");
            assert!(s.unknown.iter().any(|(uk, _)| uk == k), "{k}");
        }
        let out = s.to_ini();
        assert!(out.contains("\nhud_glow=on\n") && out.contains("\nkey.warp_drive=Ctrl+W\n"), "{out}");
        // Saving by this version writes its own schema, and the kept keys survive again.
        let (back, _) = Settings::parse(&out);
        assert_eq!(back.unknown, s.unknown);
        // A bad schema line is reported and the format detected from the keys instead.
        let m = migrate("schema=abc\nshadow_quality=medium\n");
        assert!(!m.explicit && m.from == 1 && m.warnings.len() == 1);
        assert_eq!(value_of(&m.entries, "shadow_quality"), Some("high"));
    }

    #[test]
    fn steps_only_touch_what_they_own() {
        // A Phase 92 HIGH profile keeps its graphics; a custom one gets no preset knobs.
        let m = migrate("first_run_done=true\nshadow_quality=high\nwater_quality=high\nbloom=on\naa=msaa4\n");
        assert!(!has(&m.entries, "effect_density"));
        let m = migrate("first_run_done=true\nshadow_quality=off\nwater_quality=high\nbloom=off\naa=off\n");
        assert!(!has(&m.entries, "effect_density"), "custom graphics stay custom");
        let m = migrate("first_run_done=true\nshadow_quality=low\nwater_quality=low\nbloom=on\naa=fxaa\n");
        assert_eq!(value_of(&m.entries, "effect_density"), Some("75"));
        assert_eq!(m.from, 10);
        assert_eq!(m.notes.len(), 1, "{:?}", m.notes);
        // `music_volume=80` in a current file is a real choice.
        let m = migrate(&format!("schema={SCHEMA_VERSION}\nmusic_volume=80\n"));
        assert_eq!(value_of(&m.entries, "music_volume"), Some("80"));
    }
}
