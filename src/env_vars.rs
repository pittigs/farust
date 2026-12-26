//! Phase 93: inventory of every `FARUST_*` environment variable the sources read.
//!
//! Each variable is either **player-relevant** — it has a `settings.ini` key and a row on the
//! Options screen, and the variable still overrides the saved setting
//! ([`crate::settings::apply_env_overrides`]) — or an env-only knob for developers, tests,
//! the rendezvous server or the build, documented here and in `docs/SETTINGS.md`.
//! The tests grep the sources: a new `FARUST_*` name without an entry fails the build.

/// What a variable is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Has a `settings.ini` key with an Options row; the variable overrides the setting.
    /// `example` = (variable value, the setting value it produces).
    Player { key: &'static str, example: (&'static str, &'static str) },
    /// Developer / debugging / benchmarking knob (env-only).
    Dev,
    /// Test and snapshot hooks (env-only).
    Test,
    /// The rendezvous server process (`farust rendezvous`), not the game client.
    Server,
    /// Read at compile time (`option_env!`).
    Build,
}

#[derive(Debug, Clone, Copy)]
pub struct EnvVar {
    pub name: &'static str,
    pub class: Class,
    pub doc: &'static str,
}

const fn player(
    name: &'static str,
    key: &'static str,
    example: (&'static str, &'static str),
    doc: &'static str,
) -> EnvVar {
    EnvVar { name, class: Class::Player { key, example }, doc }
}

const fn env(name: &'static str, class: Class, doc: &'static str) -> EnvVar {
    EnvVar { name, class, doc }
}

pub const ENV_VARS: &[EnvVar] = &[
    // --- player-relevant: Options rows -------------------------------------------------
    player("FARUST_LANG", "language", ("fr", "fr"), "UI language code (us, de, fr, ...)"),
    player("FARUST_UI_THEME", "ui_theme", ("classic", "classic"), "modern or classic (FA console layout)"),
    player(
        "FARUST_HUD_FINISH",
        "hud_finish",
        ("solid", "solid"),
        "solid, liquid-glass, frosted-ice or clean (Phase 261/263)",
    ),
    player(
        "FARUST_UI_FONT",
        "ui_font",
        ("fa", "fa"),
        "noto (bundled Noto Sans) or fa (FA install fonts); Classic uses fa",
    ),
    player("FARUST_UI_SCALE", "ui_scale", ("150", "150"), "auto, handheld or 75..200 percent"),
    player("FARUST_SHADOWS", "shadow_quality", ("low", "low"), "off, low or high"),
    player("FARUST_WATER", "water_quality", ("off", "off"), "off, low or high"),
    player("FARUST_BLOOM", "bloom", ("0", "off"), "bloom on / off"),
    player("FARUST_AA", "aa", ("fxaa", "fxaa"), "off, fxaa or msaa4"),
    player("FARUST_GAMMA", "gamma", ("1.2", "1.20"), "0.8 .. 1.4"),
    player("FARUST_COLORBLIND", "colorblind", ("1", "true"), "colour-blind safe army palette"),
    player("FARUST_UNIT_OUTLINE", "unit_outline", ("1", "true"), "team-coloured rim on units (Phase 140)"),
    player(
        "FARUST_PANEL_SYMBOLS",
        "panel_symbols",
        ("1", "true"),
        "symbol tiles instead of unit pictures in the panels (Phase 149)",
    ),
    player(
        "FARUST_BATTLEFIELD_SYMBOLS",
        "battlefield_symbols",
        ("1", "true"),
        "unit symbols on the battlefield at close zoom (Phase 149)",
    ),
    player("FARUST_CARD_HOTKEYS", "card_hotkeys", ("1", "true"), "FA grid hotkeys on the command card"),
    player(
        "FARUST_RENDEZVOUS",
        "rendezvous_server",
        ("relay.example.org:15050", "relay.example.org:15050"),
        "rendezvous / relay server HOST:PORT",
    ),
    player("FARUST_FORCE_RELAY", "force_relay", ("1", "true"), "always tunnel online games through the relay"),
    player("FARUST_MODS", "mods", ("alpha,beta", "alpha,beta"), "enabled mods (comma-separated; empty = none)"),
    player("FARUST_MODS_DIR", "mods_dir", ("/srv/mods", "/srv/mods"), "mods folder"),
    player("FARUST_MAPS_DIR", "maps_dir", ("/srv/maps", "/srv/maps"), "extra maps folder"),
    player("FARUST_FX_DENSITY", "effect_density", ("1.5", "150"), "particle effect density multiplier"),
    player("FARUST_LOD_BIAS", "lod_detail", ("2", "200"), "mesh detail distance multiplier"),
    player(
        "FARUST_PROFILE",
        "perf_overlay",
        ("overlay", "true"),
        "profiler on (=overlay: F12 overlay shown from the start)",
    ),
    player("FARUST_NO_RECORD", "record_replays", ("1", "false"), "do not write the automatic match replay"),
    player("FARUST_NO_CRASH_REPORT", "crash_reports", ("1", "false"), "do not write crash reports"),
    player(
        "FARUST_RENDER_SCALE",
        "render_scale",
        ("auto", "auto"),
        "3D render scale: auto (dynamic) or 50..100 percent",
    ),
    player(
        "FARUST_REDUCED_MOTION",
        "reduced_motion",
        ("1", "true"),
        "no menu screen transitions, backdrop camera drift, HUD number tickers or panel slides (Phases 169 / 175)",
    ),
    player(
        "FARUST_MENU_BACKDROP",
        "menu_backdrop",
        ("emblems", "emblems"),
        "main-menu backdrop: horizon, emblems or battle (Phase 169)",
    ),
    player(
        "FARUST_LOW_END",
        "low_end",
        ("1", "true"),
        "low-end mode: half-rate shadows / water, frame-time effect budgets, 4 threads",
    ),
    player("FARUST_BATTERY_CAP", "battery_fps_cap", ("45", "45"), "frame cap on battery power (0 = off)"),
    player(
        "FARUST_UPDATE_CHECK",
        "update_check",
        ("1", "true"),
        "check GitHub once a day for a newer release (opt-in; one plain GET, nothing else sent)",
    ),
    player(
        "FARUST_TELEMETRY",
        "telemetry",
        ("1", "true"),
        "opt-in anonymous perf & crash telemetry (off by default; Phase 117)",
    ),
    player(
        "FARUST_TELEMETRY_URL",
        "telemetry_url",
        ("http://127.0.0.1:15080", "http://127.0.0.1:15080"),
        "telemetry receiver URL (empty by default; Phase 117)",
    ),
    player(
        "FARUST_STEAM_APP_ID",
        "steam_app_id",
        ("2000000", "2000000"),
        "Steam App ID of `steam` builds (default 480 = Valve's Spacewar test app; 0 = Steam off)",
    ),
    // --- developer / benchmarking ------------------------------------------------------
    env("FARUST_PROFILE_EXIT", Class::Dev, "print the profiler span table on exit"),
    env("FARUST_DUMP_TYPES", Class::Dev, "`skirmish` prints each army's living units by type at the end"),
    env("FARUST_MOTION_TRACE", Class::Dev, "`motion-audit` prints every frame of each scripted course"),
    env(
        "FARUST_BOMB_TRACE",
        Class::Dev,
        "`weapon-fire bombs`: print every impact of the first pass of UNIT (along / across the track)",
    ),
    env(
        "FARUST_PARTICLES",
        Class::Dev,
        "=cpu forces the CPU particle fallback; =gpu-unchecked keeps the compute pool even if its startup self-test fails",
    ),
    env(
        "FARUST_CONTENT_DIR",
        Class::Dev,
        "folder of the bundled farust-content package (default: next to the executable, ../share/farust, the app bundle's Resources, ./content)",
    ),
    env(
        "FARUST_NO_SYSTEM_FONTS",
        Class::Dev,
        "do not look for an installed CJK font; draw CJK text with the bundled subset only (Phase 170)",
    ),
    env("FARUST_CPU_PARTICLES", Class::Dev, "slot budget of the CPU particle fallback"),
    env("FARUST_CULL", Class::Dev, "=cpu forces CPU frustum culling"),
    env(
        "FARUST_IDLE_LIFE",
        Class::Dev,
        "=0 turns off structure idle motion and ambient effects (Phase 179 before / after timings)",
    ),
    env(
        "FARUST_CONTENT_NAME_RULES",
        Class::Dev,
        "=1 moves content bones by their name again (wheels, rotors, doors; Phase 212 before / after)",
    ),
    env(
        "FARUST_PER_WEAPON_FX",
        Class::Dev,
        "=0 draws all weapon fire the old per-unit way; a faction list (`cybran`, `cybran,uef,aeon`, `all`) picks the per-weapon factions (Phases 208 / 214 before / after shots)",
    ),
    env("FARUST_NUKE_FX", Class::Dev, "=0 draws nukes as the Phase 144 burst (Phase 207 before / after shots)"),
    env(
        "FARUST_DEATH_FX",
        Class::Dev,
        "=0 draws unit deaths as the Phase 144 burst and crater (Phase 217 before / after shots)",
    ),
    env("FARUST_AEON_POOL", Class::Dev, "=0 turns off the Aeon build mercury pool (Phase 159 before / after shots)"),
    env(
        "FARUST_BUILD_LOOKS",
        Class::Dev,
        "=0 turns off FA's Seraphim / Aeon build looks (Phase 202 before / after shots)",
    ),
    env(
        "FARUST_TARMACS",
        Class::Dev,
        "=0 turns off FA's tarmac pads under structures (Phase 219 before / after shots)",
    ),
    env(
        "FARUST_SHIELD_FX",
        Class::Dev,
        "=0 draws shields as the procedural dome again (Phase 220 before / after shots)",
    ),
    env(
        "FARUST_CONSTRUCTION_STYLES",
        Class::Dev,
        "=0 turns off the content factions' construction looks (Phase 191 A/B and frame-time measurement)",
    ),
    env(
        "FARUST_SKIP_LOG",
        Class::Dev,
        "collect the names of the tests that skip themselves because Forged Alliance data is missing (CI prints the total)",
    ),
    env(
        "FARUST_STRICT_PERF",
        Class::Dev,
        "enforce the wall-clock budgets inside unit tests (latency probes, loopback pings; the nightly perf step sets it)",
    ),
    env("FARUST_NET_LOG", Class::Dev, "log lockstep turn traffic every 100 turns"),
    env(
        "FARUST_SIM_INLINE",
        Class::Dev,
        "1 = run sim ticks inside the frame (the pre-#39 path) instead of on the sim worker",
    ),
    env(
        "FARUST_DIRECT",
        Class::Dev,
        "=1 tries the host's direct addresses / UDP punching before the relay (default: relay, D6)",
    ),
    env("FARUST_FORCE_TCP_FALLBACK", Class::Dev, "=1 skips UDP hole punching (tests the TCP relay path)"),
    env("FARUST_FUZZ_TRACE", Class::Dev, "print every fuzz case"),
    env("FARUST_MM_KEY", Class::Dev, "matchmaking identity key (overrides the generated one)"),
    env("FARUST_LOBBY_PASSWORD", Class::Dev, "password `farust join` presents (the menu has its own field)"),
    env("FARUST_DATA_DIR", Class::Dev, "base folder of saves, replays and desync dumps"),
    env("FARUST_VAULT_DIR", Class::Dev, "replay vault folder"),
    env("FARUST_CAMPAIGN_PROGRESS", Class::Dev, "campaign progress file"),
    env("FARUST_CHALLENGE_PROGRESS", Class::Dev, "challenge best-medal file (Phase 104)"),
    env("FARUST_ACHIEVEMENTS", Class::Dev, "achievement ledger file (Phase 104)"),
    env("FARUST_CHALLENGE_TRACE", Class::Dev, "challenge runs: print every mobile unit every N ticks (authoring)"),
    env("FARUST_CHALLENGE_TRACE_ALL", Class::Dev, "with FARUST_CHALLENGE_TRACE: structures too"),
    env("FARUST_MAPS_CACHE_DIR", Class::Dev, "cache of maps downloaded from lobby hosts"),
    env("FARUST_MAPGEN_DEBUG", Class::Dev, "print random map generator layout attempts (Phase 102)"),
    env("FARUST_MODS_CACHE_DIR", Class::Dev, "cache of mods downloaded from lobby hosts"),
    env("FARUST_POWER", Class::Dev, "=battery / =ac pretends the power source (battery frame cap testing)"),
    env("FARUST_LEGACY_DIR", Class::Dev, "cache of archived builds for legacy replays (Phase 96)"),
    env("FARUST_UPDATE_URL", Class::Dev, "releases API URL of the update check (mirrors, mocked tests)"),
    env(
        "FARUST_TRACE_ARMY",
        Class::Dev,
        "mission --trace: list army N's mobile units by type / order and its AI target",
    ),
    env("FARUST_TRACE_NEAR", Class::Dev, "mission --trace: list every unit within R of X,Z (`X,Z,R`)"),
    env("FARUST_TRACE_REACH", Class::Dev, "mission --trace: land / hover connectivity of points (`X,Z X,Z ...`)"),
    // --- tests / snapshots -------------------------------------------------------------
    env("FARUST_FIXED_TIME", Class::Test, "pin the shader clock (seconds) for byte-comparable snapshots"),
    env("FARUST_SNAPSHOT_SELECT", Class::Test, "snapshot hook: preselect units / open card panels"),
    env("FARUST_SNAPSHOT_TAB", Class::Test, "snapshot hook: command card tech tab"),
    env("FARUST_SNAPSHOT_HOVER", Class::Test, "snapshot hook: hover the first card entry"),
    env("FARUST_SNAPSHOT_WHEEL", Class::Test, "snapshot hook: open the ping wheel and place a marker"),
    env(
        "FARUST_SNAPSHOT_ALLY",
        Class::Test,
        "snapshot hook: make army 1 a stalling, asking ally (`pop` opens its popover)",
    ),
    env("FARUST_SNAPSHOT_NOTIF", Class::Test, "snapshot hook: three notifications (`history` opens the history)"),
    env("FARUST_SNAPSHOT_HELP", Class::Test, "snapshot hook: `overlay` (F1 hotkeys) or `hint:<id>` (first-time hint)"),
    env(
        "FARUST_SNAPSHOT_PAD",
        Class::Test,
        "snapshot hook: pad prompts (`hints`, `gamepad`, `osk`; match: `radial`, `orders`, `overlay`; `,shapes` for shape glyphs)",
    ),
    env("FARUST_PLAYTEST_OUT", Class::Test, "playtest reproduction test: keep the report in this directory"),
    env("FARUST_ENH_AUDIT", Class::Test, "enhancement audit tests: append the Phase 198 table to this file"),
    env(
        "FARUST_PLAYTHROUGH_PROFILE",
        Class::Test,
        "set by `farust playthrough` on its child run: the throw-away profile folder (Phase 156)",
    ),
    env(
        "FARUST_SWEEP135",
        Class::Test,
        "Phase 135 stand-in style sweep (`style135_sweep`, ignored test): style names, comma-separated",
    ),
    env(
        "FARUST_PROBE135",
        Class::Test,
        "Phase 135 learner probe (`robust135_probe`, ignored test): `switch`, `bait`, `mirror` or `fixed`",
    ),
    env("FARUST_PROBE135_STYLES", Class::Test, "Phase 135 probe: stand-in style names, comma-separated"),
    env("FARUST_PROBE135_RUNS", Class::Test, "Phase 135 probe: cold-start learning runs per learner"),
    env("FARUST_PROBE135_GAMES", Class::Test, "Phase 135 probe: games per learning run"),
    env("FARUST_PROBE135_SEED", Class::Test, "Phase 135 probe: base match seed (51000; 41000 = the Phase 134 seeds)"),
    env(
        "FARUST_HABIT228",
        Class::Test,
        "Phase 228 stand-in habit probe (`habit228_probe`, ignored test): style names, comma-separated",
    ),
    env("FARUST_HABIT228_TRAIN", Class::Test, "Phase 228 habit probe: games the model is built from (6)"),
    env("FARUST_HABIT228_SEED", Class::Test, "Phase 228 habit probe: base match seed (41000 = the Phase 134 seeds)"),
    env(
        "FARUST_P138_FACTIONS",
        Class::Test,
        "Phase 138 probe (`faction138_probe`, ignored test): AI factions, comma-separated (default all seven)",
    ),
    env("FARUST_P138_RUNS", Class::Test, "Phase 138 probe: cold-start learning runs per faction (6)"),
    env("FARUST_P138_GAMES", Class::Test, "Phase 138 probe: games per learning run (15)"),
    env(
        "FARUST_P138_SEED",
        Class::Test,
        "Phase 138 probe: base match seed (61000 = the calibration seeds; 41000 = the exit seeds)",
    ),
    env("FARUST_P138_HARD_ONLY", Class::Test, "Phase 138 probe: set to play only the plain hard learner"),
    env("FARUST_P138_THREADS", Class::Test, "Phase 138 probe and exit test: worker threads (6)"),
    env(
        "FARUST_GOLDEN_OUT",
        Class::Test,
        "golden-hash tests record their values in this directory instead of asserting (scripts/golden-rebaseline.sh)",
    ),
    env(
        "FARUST_SHADER_TABLE",
        Class::Test,
        "`shader_compat` test prints the shader x backend translation table (SPIR-V / HLSL / MSL / GLSL)",
    ),
    // --- rendezvous server --------------------------------------------------------------
    env("FARUST_RENDEZVOUS_MODS_DIR", Class::Server, "server: hosted mod archives"),
    env("FARUST_RENDEZVOUS_REPLAY_DIR", Class::Server, "server: shared replay store"),
    env("FARUST_RENDEZVOUS_RATINGS_DIR", Class::Server, "server: ladder ratings store"),
    env("FARUST_ADMIN_TOKEN_FILE", Class::Server, "server: file holding the admin token (e.g. a Docker secret)"),
    env("FARUST_ADMIN_TOKEN", Class::Server, "server: the admin token itself (prefer the _FILE form)"),
    env("FARUST_RELAY_KEY_FILE", Class::Server, "server / relay node: file holding the shared relay key"),
    env("FARUST_RELAY_KEY", Class::Server, "server / relay node: the shared relay key itself (prefer the _FILE form)"),
    env(
        "FARUST_SLOT_KEY_FILE",
        Class::Server,
        "rendezvous / dedicated server: file holding the key for server-match slots",
    ),
    env("FARUST_SLOT_KEY", Class::Server, "rendezvous / dedicated server: the slot key itself (prefer the _FILE form)"),
    // --- build ---------------------------------------------------------------------------
    env("FARUST_BUILD_ID", Class::Build, "compile-time build identity (CI sets the tag / commit)"),
];

#[cfg(test)]
pub fn find(name: &str) -> Option<&'static EnvVar> {
    ENV_VARS.iter().find(|v| v.name == name)
}

/// The player-relevant variables.
pub fn player_vars() -> impl Iterator<Item = (&'static EnvVar, &'static str, (&'static str, &'static str))> {
    ENV_VARS.iter().filter_map(|v| match v.class {
        Class::Player { key, example } => Some((v, key, example)),
        _ => None,
    })
}

/// The player-relevant variable overriding settings key `key` in this process, if one is set.
pub fn overriding(key: &str) -> Option<&'static str> {
    player_vars().find(|(v, k, _)| *k == key && std::env::var_os(v.name).is_some()).map(|(v, _, _)| v.name)
}

/// `farust env-vars`: prints the inventory (name, class, settings key, what it does).
pub fn cmd_env_vars() -> Result<(), String> {
    println!("{:<30} {:<8} {:<18} description", "variable", "class", "settings key");
    for v in ENV_VARS {
        let (class, key) = match v.class {
            Class::Player { key, .. } => ("player", key),
            Class::Dev => ("dev", "-"),
            Class::Test => ("test", "-"),
            Class::Server => ("server", "-"),
            Class::Build => ("build", "-"),
        };
        let set = if std::env::var_os(v.name).is_some() { " [set]" } else { "" };
        println!("{:<30} {class:<8} {key:<18} {}{set}", v.name, v.doc);
    }
    Ok(())
}

/// Every `FARUST_[A-Z0-9_]+` name in `text`.
#[cfg(test)]
pub fn names_in(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = text[i..].find("FARUST_") {
        let start = i + off;
        // Part of a longer identifier (`XFARUST_`)? Skip.
        let glued = start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_');
        let mut end = start + "FARUST_".len();
        while end < b.len() && (b[end].is_ascii_uppercase() || b[end].is_ascii_digit() || b[end] == b'_') {
            end += 1;
        }
        let name = text[start..end].trim_end_matches('_');
        if !glued && name.len() > "FARUST_".len() {
            out.push(name.to_string());
        }
        i = end.max(start + 1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source_files() -> Vec<std::path::PathBuf> {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut files = vec![root.join("README.md")];
        let mut dirs = vec![root.join("src"), root.join("examples"), root.join("packaging"), root.join("scripts")];
        while let Some(d) = dirs.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p
                    .extension()
                    .is_some_and(|x| ["rs", "sh", "ps1", "md", "toml", "yml"].iter().any(|y| x == *y))
                {
                    files.push(p);
                }
            }
        }
        files
    }

    /// Phase 93 exit: every `FARUST_*` name in the sources is in the inventory (and the
    /// inventory has no stale entries).
    #[test]
    fn every_farust_env_var_in_the_sources_is_inventoried() {
        let mut found = std::collections::BTreeMap::<String, String>::new();
        for f in source_files() {
            let text = std::fs::read_to_string(&f).unwrap_or_default();
            for n in names_in(&text) {
                found.entry(n).or_insert_with(|| f.display().to_string());
            }
        }
        let missing: Vec<String> =
            found.iter().filter(|(n, _)| find(n).is_none()).map(|(n, f)| format!("{n} ({f})")).collect();
        assert!(missing.is_empty(), "FARUST_* names missing from src/env_vars.rs ENV_VARS: {missing:?}");
        for v in ENV_VARS {
            assert!(found.contains_key(v.name), "{} is inventoried but no longer read anywhere", v.name);
        }
        let mut names: Vec<&str> = ENV_VARS.iter().map(|v| v.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ENV_VARS.len(), "duplicate inventory entries");
        assert!(found.len() >= 40, "grep found only {} names", found.len());
    }

    /// Every player-relevant variable has a `settings.ini` key, an Options row for it, and
    /// still overrides the saved setting.
    #[test]
    fn player_vars_have_a_setting_an_options_row_and_override_it() {
        let rows = crate::menu::options_rows_by_setting_key();
        for (v, key, (value, expect)) in player_vars() {
            assert!(crate::settings::KEYS.contains(&key), "{}: '{key}' is not a settings.ini key", v.name);
            assert!(rows.contains(&key), "{}: no Options row edits '{key}'", v.name);
            // The variable wins over a saved setting.
            let mut s = crate::settings::Settings::default();
            let get = |n: &str| (n == v.name).then(|| value.to_string());
            let applied = crate::settings::apply_env_overrides(&mut s, &get);
            assert_eq!(applied, vec![v.name], "{}", v.name);
            assert_eq!(s.get(key).as_deref(), Some(expect), "{}={value}", v.name);
        }
        // `apply_env_overrides` knows no variable the inventory does not list as player-relevant.
        let all = |n: &str| Some(if n == "FARUST_PROFILE" { "overlay".into() } else { "1".into() });
        let mut s = crate::settings::Settings::default();
        for n in crate::settings::apply_env_overrides(&mut s, &all) {
            assert!(matches!(find(n).map(|v| v.class), Some(Class::Player { .. })), "{n}");
        }
    }

    /// `docs/SETTINGS.md` lists every variable with its class.
    #[test]
    fn settings_doc_lists_every_variable() {
        let doc = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/SETTINGS.md"))
            .expect("docs/SETTINGS.md");
        for v in ENV_VARS {
            assert!(doc.contains(&format!("`{}`", v.name)), "docs/SETTINGS.md misses {}", v.name);
            if let Class::Player { key, .. } = v.class {
                assert!(doc.contains(&format!("`{key}`")), "docs/SETTINGS.md misses the key of {}", v.name);
            }
        }
    }

    #[test]
    fn names_in_finds_whole_names_only() {
        assert_eq!(
            names_in("a FARUST_LANG=de `FARUST_NO_RECORD` XFARUST_NOPE FARUST_"),
            vec!["FARUST_LANG".to_string(), "FARUST_NO_RECORD".to_string()]
        );
    }
}
