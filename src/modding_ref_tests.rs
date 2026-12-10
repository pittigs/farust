//! Phase 116: the generated modding reference cannot drift from the engine.

use std::collections::BTreeSet;

use super::*;

const MISSION_SRC: &str = include_str!("mission.rs");
const MODE_SRC: &str = include_str!("game_mode.rs");
const MODS_SRC: &str = include_str!("mods.rs");
const MOD_INDEX_SRC: &str = include_str!("mod_index.rs");
const MAIN_SRC: &str = include_str!("main.rs");
const CONTENT_SRC: &str = include_str!("content_pack.rs");
/// `(reader name used in BP_EXTENSIONS, source)` of every file that reads unit blueprint keys.
const READERS: &[(&str, &str)] = &[
    ("skirmish.rs", include_str!("skirmish.rs")),
    ("abilities.rs", include_str!("skirmish/abilities.rs")),
    ("layers.rs", include_str!("skirmish/layers.rs")),
    ("salvage.rs", include_str!("skirmish/salvage.rs")),
    ("fields.rs", include_str!("skirmish/fields.rs")),
    ("mods.rs", include_str!("mods.rs")),
    ("blueprint.rs", include_str!("blueprint.rs")),
];

fn keys(rows: &[Entry]) -> BTreeSet<String> {
    rows.iter().map(|r| r.key.to_string()).collect()
}

#[test]
fn committed_reference_pages_are_up_to_date() {
    let stale = stale_pages(&default_dir());
    assert!(
        stale.is_empty(),
        "stale docs/modding/reference page(s): {stale:?} — run `cargo run --release -- modding-ref --write`"
    );
}

#[test]
fn mission_keywords_match_the_parser() {
    let statements = arm_keywords(MISSION_SRC, "let mut during: Option<String> = None;", "unknown statement");
    assert_eq!(statements, keys(MISSION_STATEMENTS), "mission statements (Mission::parse)");
    let conds = arm_keywords(MISSION_SRC, "fn parse_cond(", "unknown condition");
    assert_eq!(conds, keys(MISSION_CONDITIONS), "conditions (parse_cond)");
    let actions = arm_keywords(MISSION_SRC, "fn parse_action(", "unknown action");
    assert_eq!(actions, keys(MISSION_ACTIONS), "actions (parse_action)");
}

const PRELUDE: &str = "mission \"Ref\"\nmap SYNTH\narmy 0 faction uef human\narmy 1 faction cybran ai none\nphase p1 \"One\"\nobjective hold primary \"Hold\"\n";

#[test]
fn every_mission_example_parses() {
    for r in MISSION_STATEMENTS {
        // The `objective` example declares the prelude's objective itself.
        let prelude = if r.key == "objective" {
            PRELUDE.replace("objective hold primary \"Hold\"\n", "")
        } else {
            PRELUDE.into()
        };
        let src = format!("{prelude}{}\n{}\n", r.ctx, r.example);
        crate::mission::Mission::parse(&src).unwrap_or_else(|e| panic!("statement `{}`: {e}\n{src}", r.key));
    }
    for r in MISSION_CONDITIONS {
        let src = format!("{PRELUDE}phase p2 \"Two\"\nwhen {} do win 0\n", r.example);
        crate::mission::Mission::parse(&src).unwrap_or_else(|e| panic!("condition `{}`: {e}", r.key));
    }
    for r in MISSION_ACTIONS {
        let src = format!("{PRELUDE}phase p2 \"Two\"\nwhen at 0:10 do {}\n", r.example);
        crate::mission::Mission::parse(&src).unwrap_or_else(|e| panic!("action `{}`: {e}", r.key));
    }
    for r in MISSION_STATEMENTS.iter().chain(MISSION_CONDITIONS).chain(MISSION_ACTIONS) {
        assert!(r.example.starts_with(r.key), "example of `{}` must start with it: {}", r.key, r.example);
        assert!(r.syntax.starts_with(r.key), "syntax of `{}` must start with it", r.key);
    }
}

#[test]
fn mode_keywords_match_the_parser_and_examples_parse() {
    let found = arm_keywords(MODE_SRC, "fn parse_collect(", "unknown statement");
    assert_eq!(found, keys(MODE_STATEMENTS), "mode statements (GameMode::parse)");
    for r in MODE_STATEMENTS {
        let head = if r.key == "mode" { String::new() } else { "mode ref_test \"Ref\"\n".to_string() };
        let src = format!("{head}{}\n{}\n", r.ctx, r.example);
        crate::game_mode::GameMode::parse(&src).unwrap_or_else(|e| panic!("mode `{}`: {e}\n{src}", r.key));
        assert!(r.example.starts_with(r.key) && r.syntax.starts_with(r.key), "{}", r.key);
    }
}

#[test]
fn manifest_fields_match_the_reader() {
    let read = arm_keywords(MODS_SRC, "pub fn parse_mod_info_full", "_ => {}");
    let mut documented: BTreeSet<String> = MOD_INFO_FIELDS.iter().map(|f| f.key.to_string()).collect();
    for list_key in ["dependencies", "requires", "conflicts"] {
        assert!(documented.remove(list_key), "{list_key} documented");
        assert!(MOD_INDEX_SRC.contains(&format!("\"{list_key}\"")), "mod_index reads {list_key}");
    }
    assert_eq!(read, documented, "mod_info.lua scalar fields (parse_mod_info_full)");
    // The example manifest parses into every field, and the index accepts it.
    let info = crate::mods::parse_mod_info_full(EXAMPLE_MOD_INFO);
    assert_eq!(info.name.as_deref(), Some("Rally Banner"));
    assert_eq!(info.uid.as_deref(), Some("rally-banner"));
    assert!(info.version.is_some() && info.author.is_some() && info.description.is_some());
    let m = crate::mods::Mod::from_memory(EXAMPLE_MOD_INFO, vec![], "x");
    let man = crate::mod_index::manifest(&m).unwrap();
    assert_eq!((man.dependencies.len(), man.conflicts.len()), (1, 1));
    assert!(crate::mod_index::valid_uid(&m.uid));
}

#[test]
fn ability_tables_match_the_engine() {
    let affects: BTreeSet<&str> = crate::skirmish::BuffAffect::ALL.iter().map(|a| a.key()).collect();
    let documented: BTreeSet<&str> = AFFECT_DOCS.iter().map(|(k, _)| *k).collect();
    assert_eq!(affects, documented, "one AFFECT_DOCS row per BuffAffect");
    let v = crate::blueprint::parse_any_blueprint(EXAMPLE_BUFF).unwrap().1;
    let def = crate::skirmish::BuffDef::from_value("x", &v);
    assert_eq!(def.name, "RallySpeed");
    assert_eq!(def.mods.len(), 2, "both example affects are recognised");
    assert!(def.mods.iter().any(|m| m.weapons == ["Cannon".to_string()]));
}

#[test]
fn blueprint_keys_are_documented_and_read() {
    let mut read = BTreeSet::new();
    for (name, src) in READERS {
        let ks = read_keys(non_test(src));
        assert!(!ks.is_empty(), "{name}: no keys scanned");
        read.extend(ks);
    }
    let mut documented: BTreeSet<String> = FA_KEYS.iter().map(|s| s.to_string()).collect();
    documented.extend(SCAN_SUBKEYS.iter().map(|s| s.to_string()));
    for (_, keys) in BP_EXTENSIONS {
        for key in *keys {
            let src = READERS.iter().find(|(n, _)| *n == key.reader).map(|(_, s)| non_test(s));
            let src = src.unwrap_or_else(|| panic!("{}: unknown reader {}", key.path, key.reader));
            let last = key.path.rsplit('.').next().unwrap().trim_end_matches("[]");
            assert!(src.contains(&format!("\"{last}\"")), "{} is not read in {}", key.path, key.reader);
            for seg in key.path.split('.') {
                let seg = seg.trim_end_matches("[]");
                if !seg.starts_with('<') && seg != "BuffBlueprint" {
                    documented.insert(seg.to_string());
                }
            }
        }
    }
    let undocumented: Vec<&String> = read.difference(&documented).collect();
    assert!(
        undocumented.is_empty(),
        "blueprint keys read by the engine but not in the reference (add them to BP_EXTENSIONS or FA_KEYS): {undocumented:?}"
    );
    let unread: Vec<&String> = documented.difference(&read).collect();
    assert!(unread.is_empty(), "documented keys the engine no longer reads: {unread:?}");
}

#[test]
fn modder_commands_exist_and_have_usage_lines() {
    for (cmd, _) in MODDER_COMMANDS {
        let first = cmd.split_whitespace().next().unwrap();
        assert!(
            MAIN_SRC.contains(&format!("\"{first}\" =>")) || MAIN_SRC.contains(&format!("\"{first}\" |")),
            "`{first}` is not a farust command"
        );
        assert!(!usage_lines(cmd).is_empty(), "no `farust --help` line for `{cmd}`");
    }
}

#[test]
fn scanners_handle_their_inputs() {
    let src = "match x {\n    \"a\" => 1,\n    \"b\" | \"c\" if y => 2,\n    k @ (\"d\" | \"e\") => {\n        \"nested\" => 3,\n    }\n    o => panic!(\"end\"),\n}";
    let got: Vec<String> = arm_keywords(src, "match x", "panic!").into_iter().collect();
    assert_eq!(got, ["a", "b", "c", "d", "e"]);
    let r: Vec<String> = read_keys("v.get_f64(\"Radius\"); f(\"Charge\"); w.get(\"lower\"); g(\"Skip\"); i_f(\"Jam\")")
        .into_iter()
        .collect();
    assert_eq!(r, ["Charge", "Jam", "Radius"]);
    assert_eq!(non_test("a\n#[cfg(test)]\nmod x;\nb\n#[cfg(test)]\nmod tests {\nc"), "a\n#[cfg(test)]\nmod x;\nb");
}

#[test]
fn package_fields_match_the_reader() {
    let src = non_test(CONTENT_SRC);
    let mut read = BTreeSet::new();
    for call in ["need(\"", "pkg.str(\""] {
        let mut rest = src;
        while let Some(i) = rest.find(call) {
            rest = &rest[i + call.len()..];
            read.insert(format!("[package] {}", &rest[..rest.find('"').unwrap()]));
        }
    }
    let documented: BTreeSet<String> =
        PACKAGE_TOML_FIELDS.iter().filter(|f| f.key != "[files]").map(|f| f.key.to_string()).collect();
    assert_eq!(read, documented, "package.toml [package] keys (content_pack::parse_manifest)");
    for f in CREDITS_FIELDS {
        assert!(src.contains(&format!("\"{}\"", f.key)), "CREDITS.toml key {} is not read", f.key);
    }
}
