//! Phase 95 fuzz targets for files that arrive over the network or from disk: replays,
//! save games, `FARMP1` map bundles, mod bundles, desync dumps (replay + hash trail + state
//! dump), the replay vault index, chat lines / pings, mod versions and `settings.ini`.

use crate::fuzz::Rng;
use crate::fuzz_net::{Outcome, Target, gen_command, gen_i64, gen_string, gen_u64};
use crate::replay::{Replay, ReplayCommand, ReplayHeader};
use crate::savegame::SaveGame;
use crate::skirmish::{ArmySetup, GameOptions, ShareCondition, VictoryCondition};

fn sample_replay(rng: &mut Rng, cmds: usize) -> Replay {
    let armies = 2 + rng.below(7);
    let setups = (0..armies)
        .map(|i| ArmySetup {
            name: if rng.below(4) == 0 { gen_string(rng) } else { format!("ARMY_{}", i + 1) },
            faction: rng.below(4),
            start: (gen_i64(rng) >> 8, gen_i64(rng) >> 8),
            team: (i % 2) as u8,
        })
        .collect();
    let victory =
        [VictoryCondition::Assassination, VictoryCondition::Supremacy, VictoryCondition::Sandbox][rng.below(3)];
    let mut tick = 0u64;
    let commands = (0..cmds)
        .map(|_| {
            tick += rng.below(20) as u64;
            ReplayCommand { tick, army: rng.below(armies) as u8, command: gen_command(rng) }
        })
        .collect();
    let checkpoints =
        (1..=rng.below(5) as u64).map(|i| crate::replay::HashCheckpoint { tick: i * 300, hash: rng.next() }).collect();
    Replay {
        header: ReplayHeader {
            map_id: "SCMP_001".into(),
            seed: gen_u64(rng),
            setups,
            options: GameOptions {
                victory,
                unit_cap: 500 + rng.below(1000) as u32,
                share: [ShareCondition::Destroy, ShareCondition::FullShare, ShareCondition::UntilDeath][rng.below(3)],
                eco_ranks: rng.below(2) == 0,
                mass_income_mult: 1 + rng.below(4) as u8,
                energy_income_mult: 1 + rng.below(4) as u8,
            },
            mods: Vec::new(),
            rules: crate::skirmish::RULES_VERSION,
            mission: if rng.below(4) == 0 { Some("-- mission".into()) } else { None },
            build: crate::crash::build_id(),
            mode: if rng.below(4) == 0 { Some("-- mode".into()) } else { None },
            session: crate::replay::SessionKind::from_code(rng.below(5) as u8).unwrap_or_default(),
            perspective: if rng.below(2) == 0 { None } else { Some(0) },
            nemesis: Vec::new(),
        },
        commands,
        checkpoints,
        final_tick: tick + 1,
        final_hash: rng.next(),
    }
}

fn sample_save(rng: &mut Rng) -> SaveGame {
    let n = rng.below(12);
    let replay = sample_replay(rng, n);
    let armies = replay.header.setups.len();
    SaveGame {
        human_army: rng.below(armies) as u8,
        spectate: rng.below(2) == 0,
        fog_of_war: rng.below(2) == 0,
        from_net: rng.below(2) == 0,
        speed: 1 + rng.below(8) as u32,
        ai_events: (0..rng.below(4)).map(|i| (i as u64 * 10, rng.below(armies) as u8, rng.below(2) == 0)).collect(),
        ai_profiles: Vec::new(),
        ai_strengths: Vec::new(),
        label: gen_string(rng),
        replay,
    }
}

fn map_bundle_seed() -> Vec<u8> {
    let files = vec![
        ("FUZZ_scenario.lua".to_string(), b"ScenarioInfo = { name = 'Fuzz' }".to_vec()),
        ("FUZZ_save.lua".to_string(), b"Scenario = {}".to_vec()),
        ("FUZZ.scmap".to_string(), vec![0x4D, 0x61, 0x70, 0x1A, 1, 2, 3]),
        ("sub/notes.txt".to_string(), b"hi".to_vec()),
    ];
    crate::map_pack::encode_bundle_raw("FUZZ", crate::map_pack::content_hash(&files), &files)
}

/// Decodes a map bundle against the identity in its own header (so intact bundles pass).
fn fuzz_map_bundle(d: &[u8]) -> Outcome {
    let mut pos = 8.min(d.len());
    let id = crate::replay::read_str(d, &mut pos).unwrap_or_default();
    let hash = crate::replay::read_u64(d, &mut pos).unwrap_or(0);
    let want = crate::map_pack::MapIdentity { id, hash };
    match crate::map_pack::decode_map_bundle(d, &want) {
        Ok(b) => Outcome::Encoded(crate::map_pack::encode_bundle_raw(&b.id, b.hash, &b.files)),
        Err(_) => Outcome::Rejected,
    }
}

fn mod_bundle_seeds() -> Vec<Vec<u8>> {
    let mk = |uid: &str, files: Vec<(String, String)>| {
        let info = format!("name = '{uid} mod'\nuid = '{uid}'\nversion = '1.2.0'\nauthor = 'T'\n");
        crate::mods::encode_mod_bundle(&crate::mods::Mod::from_memory(&info, files, uid)).ok()
    };
    [
        mk("a", vec![("units/UEL0201/UEL0201_unit.bp".into(), "UnitBlueprint { Merge = true }".into())]),
        mk(
            "b",
            vec![
                ("units/XYZ/XYZ_unit.bp".into(), "UnitBlueprint { Defense = { MaxHealth = 300 } }".into()),
                ("lua/x.lua".into(), "local a = 1".into()),
            ],
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn fuzz_mod_bundle(d: &[u8]) -> Outcome {
    match crate::mods::decode_mod_bundle_any(d) {
        Ok(m) => match crate::mods::encode_mod_bundle(&m) {
            Ok(e) => Outcome::Encoded(e),
            Err(_) => Outcome::Accepted,
        },
        Err(_) => Outcome::Rejected,
    }
}

/// A desync dump: `hashes.txt` and `state.txt` texts (the replay part is `file.replay`).
fn dump_seeds() -> Vec<Vec<u8>> {
    let trail: Vec<(u64, u64)> = (0..20u64).map(|t| (t, t.wrapping_mul(0x9E37_79B9_7F4A_7C15))).collect();
    let state = crate::skirmish::StateDump {
        tick: 300,
        hash: 0xfeed,
        fields: vec![
            ("army.0.mass".into(), "1200".into()),
            ("unit.17.pos".into(), "(40960, -3)".into()),
            ("unit.17.orders".into(), "[Move(1,2)]".into()),
        ],
    };
    vec![crate::desync_bisect::trail_to_text(&trail).into_bytes(), state.to_text().into_bytes()]
}

fn fuzz_dump(d: &[u8]) -> Outcome {
    let text = String::from_utf8_lossy(d);
    if text.starts_with(crate::desync_bisect::TRAIL_MAGIC) {
        return Outcome::encoded(crate::desync_bisect::parse_trail(&text), |t| {
            crate::desync_bisect::trail_to_text(t).into_bytes()
        });
    }
    match crate::skirmish::StateDump::parse(&text) {
        Ok(s) => {
            let _ = s.diff(&crate::skirmish::StateDump::default());
            Outcome::Encoded(s.to_text().into_bytes())
        }
        Err(_) => Outcome::Rejected,
    }
}

fn chat_seeds() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for (allies, text) in [(false, "gl hf"), (true, "attack at 10:00"), (false, "")] {
        let mut v = Vec::new();
        crate::chat::encode_chat(&mut v, allies, text);
        out.push(v);
    }
    let mut v = Vec::new();
    crate::chat::encode_chat(&mut v, true, &crate::chat::encode_ping(crate::chat::PingKind::Attack, -4096, 77));
    out.push(v);
    out
}

fn fuzz_chat(d: &[u8]) -> Outcome {
    let mut pos = 0;
    match crate::chat::decode_chat(d, &mut pos) {
        Ok((allies, text)) => {
            let _ = crate::chat::decode_ping(&text);
            let mut v = Vec::new();
            crate::chat::encode_chat(&mut v, allies, &text);
            // Trailing bytes belong to the next field of the enclosing message.
            v.extend_from_slice(&d[pos..]);
            Outcome::Encoded(v)
        }
        Err(_) => Outcome::Rejected,
    }
}

fn fuzz_mod_versions(d: &[u8]) -> Outcome {
    let text = String::from_utf8_lossy(d);
    let a = crate::mod_index::Version::parse(&text).is_ok();
    let b = crate::mod_index::VersionReq::parse(&text).is_ok();
    let c = crate::mod_index::Dependency::parse(&text).is_ok();
    if a || b || c { Outcome::Accepted } else { Outcome::Rejected }
}

fn settings_seeds() -> Vec<Vec<u8>> {
    let s = crate::settings::Settings::default();
    vec![
        s.to_ini().into_bytes(),
        b"schema=1\ngame_dir=/x\nresolution=1920x1080\nmods=a,b\nui_scale=125\n".to_vec(),
        b"[graphics]\nshadow_quality = high\nbogus line\n".to_vec(),
    ]
}

fn fuzz_settings(d: &[u8]) -> Outcome {
    let text = String::from_utf8_lossy(d);
    let (s, _warnings) = crate::settings::Settings::parse(&text);
    Outcome::Encoded(s.to_ini().into_bytes())
}

fn mapscript_seeds() -> Vec<Vec<u8>> {
    crate::fuzz::synthetic_map_scripts().into_iter().map(|(_, b)| b).collect()
}

fn fuzz_mapscript(d: &[u8]) -> Outcome {
    if crate::map_script::fuzz_lua_script(d) { Outcome::Accepted } else { Outcome::Rejected }
}

pub fn targets() -> Vec<Target> {
    let mut rng = Rng::new(0x95F1);
    let replays: Vec<Vec<u8>> = (0..12).map(|i| sample_replay(&mut rng, i * 3).to_bytes()).collect();
    let saves: Vec<Vec<u8>> = (0..8).map(|_| sample_save(&mut rng).to_bytes()).collect();
    vec![
        Target::new("file.replay", replays, |d| Outcome::encoded(Replay::from_bytes(d), Replay::to_bytes))
            .with_generator(|rng| {
                let n = rng.below(16);
                sample_replay(rng, n).to_bytes()
            }),
        Target::new("file.save", saves, |d| {
            // A plain replay loads as a save but re-encodes as one: compare save encodings.
            Outcome::encoded(SaveGame::from_bytes(d), SaveGame::to_bytes)
        })
        .with_generator(|rng| sample_save(rng).to_bytes()),
        Target::new("file.mapbundle", vec![map_bundle_seed()], fuzz_map_bundle),
        Target::new("file.modbundle", mod_bundle_seeds(), fuzz_mod_bundle),
        Target::new("file.desyncdump", dump_seeds(), fuzz_dump),
        Target::new("file.vault", vec![crate::vault::fuzz_sample_index().to_bytes()], |d| {
            Outcome::encoded(crate::vault::VaultIndex::from_bytes(d), crate::vault::VaultIndex::to_bytes)
        }),
        Target::new("text.chat", chat_seeds(), fuzz_chat),
        Target::new(
            "text.modversion",
            ["1.2.3", "^1.0", ">=1.0 <2", "uid@~1.2", "uid >= 1.0", "1", "*"]
                .iter()
                .map(|s| s.as_bytes().to_vec())
                .collect(),
            fuzz_mod_versions,
        ),
        Target::new("text.settings", settings_seeds(), fuzz_settings),
        Target::new("text.mapscript", mapscript_seeds(), fuzz_mapscript),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    /// `f` on every proper prefix of `data` must return an error with a message (no panic).
    fn every_prefix_fails<T>(what: &str, data: &[u8], f: impl Fn(&[u8]) -> Result<T, String>) {
        for cut in 0..data.len() {
            match catch_unwind(AssertUnwindSafe(|| f(&data[..cut]))) {
                Ok(Ok(_)) => panic!("{what} truncated to {cut} of {} bytes still decoded", data.len()),
                Ok(Err(e)) => assert!(!e.trim().is_empty(), "{what} @{cut}: empty error message"),
                Err(_) => panic!("{what} truncated to {cut} of {} bytes panicked", data.len()),
            }
        }
        assert!(f(data).is_ok(), "{what}: the intact file decodes");
    }

    /// Random byte corruption (1–8 bytes overwritten, or one bit flipped) never panics.
    fn corruption_never_panics<T>(what: &str, data: &[u8], cases: usize, f: impl Fn(&[u8]) -> Result<T, String>) {
        let mut rng = Rng::new(0xC0DE ^ data.len() as u64);
        for case in 0..cases {
            let mut d = data.to_vec();
            if rng.below(2) == 0 {
                let i = rng.below(d.len());
                d[i] ^= 1 << rng.below(8);
            } else {
                for _ in 0..1 + rng.below(8) {
                    let i = rng.below(d.len());
                    d[i] = rng.next() as u8;
                }
            }
            if catch_unwind(AssertUnwindSafe(|| f(&d))).is_err() {
                panic!("{what}: corruption case {case} panicked");
            }
        }
    }

    #[test]
    fn truncated_or_corrupted_saves_and_replays_give_errors_not_panics() {
        let mut rng = Rng::new(7);
        let save = sample_save(&mut rng);
        let bytes = save.to_bytes();
        every_prefix_fails("save", &bytes, |d| SaveGame::from_bytes(d).map(|_| ()));
        corruption_never_panics("save", &bytes, 20_000, |d| SaveGame::from_bytes(d).map(|_| ()));
        let replay = sample_replay(&mut rng, 20).to_bytes();
        every_prefix_fails("replay", &replay, |d| Replay::from_bytes(d).map(|_| ()));
        corruption_never_panics("replay", &replay, 20_000, |d| Replay::from_bytes(d).map(|_| ()));
        // A replay file loads as a save too; its prefixes fail the same way.
        every_prefix_fails("replay as save", &replay, |d| SaveGame::from_bytes(d).map(|_| ()));

        // Through the files: a truncated save on disk is an error naming the problem.
        let dir = std::env::temp_dir().join(format!("farust_p95_trunc_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cut.farust-save");
        std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
        let e = SaveGame::read(&path).unwrap_err();
        assert!(e.contains("truncated") || e.contains("EOF"), "{e}");
        let rpath = dir.join("cut.farust-replay");
        std::fs::write(&rpath, &replay[..replay.len() - 3]).unwrap();
        assert!(Replay::load(&rpath).is_err());
        assert!(Replay::load(&dir.join("missing.farust-replay")).unwrap_err().contains("failed to read"));
        // A desync dump whose replay is cut short fails to load with an error.
        let dump = dir.join("dump");
        std::fs::create_dir_all(&dump).unwrap();
        std::fs::write(dump.join(crate::desync_bisect::REPLAY_FILE), &replay[..40]).unwrap();
        std::fs::write(dump.join(crate::desync_bisect::HASH_TRAIL_FILE), "# farust-hash-trail 1\n3 ab").unwrap();
        assert!(crate::desync_bisect::DumpInput::load(&dump).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_or_corrupted_packs_and_indexes_give_errors_not_panics() {
        let map = map_bundle_seed();
        let decode_map = |d: &[u8]| -> Result<(), String> {
            match fuzz_map_bundle(d) {
                Outcome::Rejected => Err("rejected".into()),
                _ => Ok(()),
            }
        };
        every_prefix_fails("map bundle", &map, decode_map);
        corruption_never_panics("map bundle", &map, 5_000, decode_map);
        for m in mod_bundle_seeds() {
            every_prefix_fails("mod bundle", &m, |d| crate::mods::decode_mod_bundle_any(d).map(|_| ()));
            corruption_never_panics("mod bundle", &m, 5_000, |d| crate::mods::decode_mod_bundle_any(d).map(|_| ()));
        }
        let vault = crate::vault::fuzz_sample_index().to_bytes();
        every_prefix_fails("vault index", &vault, |d| crate::vault::VaultIndex::from_bytes(d).map(|_| ()));
        corruption_never_panics("vault index", &vault, 5_000, |d| crate::vault::VaultIndex::from_bytes(d).map(|_| ()));
    }

    #[test]
    fn damaged_settings_keep_their_readable_lines() {
        let s = crate::settings::Settings { game_dir: "/games/fa".into(), ..Default::default() };
        let ini = s.to_ini();
        // Every prefix parses (missing keys fall back to defaults) without panicking.
        for cut in (0..ini.len()).filter(|&c| ini.is_char_boundary(c)) {
            let _ = crate::settings::Settings::parse(&ini[..cut]);
        }
        // A file with a damaged (non-UTF-8) line keeps every other setting.
        let dir = std::env::temp_dir().join(format!("farust_p95_settings_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.ini");
        let mut bytes = ini.clone().into_bytes();
        bytes.extend_from_slice(b"\nbroken=\xff\xfe\n");
        std::fs::write(&path, &bytes).unwrap();
        let (loaded, warnings) = crate::settings::Settings::load_from(&path);
        assert_eq!(loaded.game_dir, "/games/fa", "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("not valid UTF-8")), "{warnings:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A save whose commands were corrupted but still decode (bit rot inside a coordinate or
    /// unit id) loads: the re-simulation finishes (hash mismatch reported), never panics.
    #[test]
    fn decodable_but_corrupted_save_loads_without_panicking() {
        use crate::skirmish_ai::ScriptedAi;
        let mut world = crate::skirmish::tests::test_world(5);
        let origin = world.clone();
        let setups = world
            .armies()
            .iter()
            .map(|a| ArmySetup { name: a.name.clone(), faction: a.faction, start: a.start, team: a.team })
            .collect();
        let mut rec = crate::replay::ReplayRecorder::new("TEST", 5, setups);
        let mut ais = [ScriptedAi::new(0), ScriptedAi::new(1)];
        for _ in 0..300 {
            for ai in &mut ais {
                for c in ai.decide(&world) {
                    rec.record(world.tick(), ai.army, &c);
                    world.issue(ai.army, c);
                }
            }
            world.step();
        }
        let mut replay = rec.finish(world.tick(), world.state_hash());
        assert!(!replay.commands.is_empty());
        let mut rng = Rng::new(99);
        let ids: Vec<u32> = world.units().map(|u| u.id).collect();
        for rc in replay.commands.iter_mut().step_by(2) {
            let mut id = |rng: &mut Rng| ids[rng.below(ids.len())];
            rc.command = crate::fuzz_net::gen_command_with(&mut rng, &mut id, &mut gen_i64, &mut gen_string);
        }
        let save = SaveGame {
            replay,
            human_army: 0,
            spectate: false,
            fog_of_war: false,
            from_net: false,
            speed: 1,
            ai_events: vec![(0, 1, true)],
            ai_profiles: Vec::new(),
            ai_strengths: Vec::new(),
            label: "corrupt".into(),
        };
        let loaded = SaveGame::from_bytes(&save.to_bytes()).unwrap();
        let mut sess = loaded.into_session(origin).unwrap();
        let res = loop {
            if let Some(r) = sess.pump_load(std::time::Duration::from_secs(5)) {
                break r;
            }
        };
        assert_eq!(res.tick, 300);
    }
}
