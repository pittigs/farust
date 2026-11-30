//! Phase 95 fuzz targets for files that arrive over the network or from disk: replays,
//! save games, `FARMP1` map bundles, mod bundles, desync dumps (replay + hash trail + state
//! dump), the replay vault index, chat lines / pings, mod versions and `settings.ini`.

use crate::fuzz::Rng;
use crate::fuzz_net::{Outcome, Target, gen_command, gen_i64, gen_string, gen_u64};
use crate::replay::{Replay, ReplayCommand, ReplayHeader};
use crate::savegame::SaveGame;
use crate::skirmish::{ArmySetup, GameOptions, VictoryCondition};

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
            options: GameOptions { victory, unit_cap: 500 + rng.below(1000) as u32 },
            mods: Vec::new(),
            rules: crate::skirmish::RULES_VERSION,
            mission: if rng.below(4) == 0 { Some("-- mission".into()) } else { None },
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
    ]
}
