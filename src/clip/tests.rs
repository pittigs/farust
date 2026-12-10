use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::clip::camera_script::{CameraKeyframe, CameraScript};
use crate::clip::highlights::{
    DeathEvent, HighlightKind, HighlightOptions, detect_highlights, find_highlights, format_highlights_json,
};
use crate::clip::link::{ClipLink, ClipStore, ReplayRef};
use crate::clip::parse_time_ms;
use crate::clip::render::{ClipRenderConfig, find_ffmpeg, is_video_path, render_clip};
use crate::coach::suite::{synthetic_catalog, synthetic_map};
use crate::rendezvous::{self, RendezvousServer, ReplayStoreConfig};
use crate::replay::{Replay, ReplayRecorder, SessionKind};
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{MapContext, RULES_VERSION, Role};
use crate::vault::{SyncOptions, VaultIndex};

fn temp_dir(label: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("farust_clip_test_{}_{}_{}", std::process::id(), label, n));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn parse_time_ms_handles_seconds_mmss_hhmmss_and_ticks() {
    assert_eq!(parse_time_ms("0").unwrap(), 0);
    assert_eq!(parse_time_ms("120").unwrap(), 120_000);
    assert_eq!(parse_time_ms("45.5").unwrap(), 45_500);
    assert_eq!(parse_time_ms("90s").unwrap(), 90_000);
    assert_eq!(parse_time_ms("2:00").unwrap(), 120_000);
    assert_eq!(parse_time_ms("01:30.25").unwrap(), 90_250);
    assert_eq!(parse_time_ms("1:02:03").unwrap(), 3_723_000);
    assert_eq!(parse_time_ms("1200t").unwrap(), 120_000);
    assert!(parse_time_ms("").is_err());
    assert!(parse_time_ms("-5").is_err());
    assert!(parse_time_ms("1:75").is_err());
    assert!(parse_time_ms("NaN").is_err());
    assert!(parse_time_ms("inf").is_err());
}

#[test]
fn camera_script_round_trips_all_modes_and_rejects_invalid() {
    let cases = [
        CameraScript::default(),
        CameraScript::FollowFight { distance: Some(150.0), yaw_deg: 25.0, pitch_deg: 48.0 },
        CameraScript::Fixed { target: None, distance: 140.0, yaw_deg: 0.0, pitch_deg: 45.0 },
        CameraScript::Fixed { target: Some((256.5, 192.25)), distance: 120.0, yaw_deg: -30.0, pitch_deg: 50.0 },
        CameraScript::Orbit {
            target: Some((200.0, 200.0)),
            distance: 135.0,
            yaw_deg: 15.0,
            pitch_deg: 40.0,
            rate_deg_s: 12.0,
        },
        CameraScript::FollowUnit { unit_id: 42, distance: 95.0, yaw_deg: 0.0, pitch_deg: 45.0 },
        CameraScript::FollowAcu { army: 1, distance: 110.0, yaw_deg: 10.0, pitch_deg: 42.0 },
        CameraScript::Keyframes(vec![
            CameraKeyframe { time_s: 0.0, x: 100.0, z: 100.0, distance: 160.0, yaw_deg: 0.0, pitch_deg: 48.0 },
            CameraKeyframe { time_s: 15.5, x: 240.0, z: 210.0, distance: 110.0, yaw_deg: 45.0, pitch_deg: 40.0 },
        ]),
    ];
    for script in cases {
        let spec = script.to_spec();
        let parsed = CameraScript::parse(&spec).unwrap_or_else(|e| panic!("failed to re-parse '{spec}': {e}"));
        assert_eq!(parsed, script, "round-trip mismatch for '{spec}'");
    }
    assert!(CameraScript::parse("").is_err());
    assert!(CameraScript::parse("bogus:1,2").is_err());
    assert!(CameraScript::parse("fixed:100,200,5").is_err()); // distance < 10
    assert!(CameraScript::parse("fixed:100,200,120,0,95").is_err()); // pitch > 86
    assert!(CameraScript::parse("script:10,1,1,100,0,45;5,2,2,100,0,45").is_err()); // decreasing time
    assert!(CameraScript::parse("fixed:NaN,100").is_err());
}

#[test]
fn clip_link_uri_round_trips_and_rejects_malformed() {
    let link = ClipLink {
        replay: ReplayRef::ShareCode("5K4B-DK6D".into()),
        from_ms: 45_500,
        to_ms: 105_500,
        camera: CameraScript::Keyframes(vec![
            CameraKeyframe { time_s: 0.0, x: 120.0, z: 180.0, distance: 140.0, yaw_deg: 0.0, pitch_deg: 45.0 },
            CameraKeyframe { time_s: 30.0, x: 260.0, z: 240.0, distance: 110.0, yaw_deg: 35.0, pitch_deg: 40.0 },
        ]),
        fps: Some(30),
        title: Some("Mid Push + ACU Snipe".into()),
    };
    let uri = link.to_uri();
    assert!(ClipLink::is_clip_uri(&uri));
    let parsed = ClipLink::parse(&uri).expect("parse round-trip");
    assert_eq!(parsed, link);

    let hash_link = ClipLink {
        replay: ReplayRef::ContentHash(0x74eb_2ae3_00b2_5619),
        from_ms: 10_000,
        to_ms: 25_000,
        camera: CameraScript::default(),
        fps: None,
        title: None,
    };
    let h_uri = hash_link.to_uri();
    assert_eq!(h_uri, "farust://clip/h:74eb2ae300b25619?from=10&to=25&cam=follow-fight");
    assert_eq!(ClipLink::parse(&h_uri).unwrap(), hash_link);

    // Malformed / adversarial inputs rejected cleanly.
    assert!(ClipLink::parse("http://example.com").is_err());
    assert!(ClipLink::parse("farust://clip/BAD?from=0&to=10&cam=fixed").is_err());
    assert!(ClipLink::parse("farust://clip/5K4B-DK6D?from=20&to=10&cam=fixed").is_err());
    assert!(ClipLink::parse("farust://clip/5K4B-DK6D?from=0&to=10&fps=999").is_err());
    assert!(ClipLink::parse("farust://clip/5K4B-DK6D?from=0&to=10&unknown=1").is_err());
    assert!(ClipLink::parse(&format!("farust://clip/5K4B-DK6D?from=0&to=10&title={}", "A".repeat(5000))).is_err());
}

/// Synthetic catalog (`coach::suite`, factions `red` / `blue`) plus one red experimental
/// (`RX`) so the fixture covers big fights, an experimental death and an ACU death without an
/// FA install.
pub(crate) fn synthetic_clip_catalog() -> crate::skirmish::Catalog {
    let mut cat = synthetic_catalog();
    let mut exp = cat.get("RT").expect("synthetic red tank").clone();
    exp.id = "RX".into();
    exp.name = "Synthetic Colossus".into();
    exp.role = Role::Experimental;
    exp.tier = 4;
    exp.max_hp = 9_000 * SCALE;
    exp.cost_mass = 12_000 * SCALE;
    exp.cost_energy = 120_000 * SCALE;
    exp.radius = 3 * SCALE;
    exp.weapons[0].damage = 120 * SCALE;
    exp.weapons[0].range = 26 * SCALE;
    cat.types.insert("RX".into(), exp);
    cat
}

/// The five scripted fights of the fixture: `(name, spawn second, zone centre in metres)`.
/// Zones are ≥ 90 m apart and ≥ 40 s apart so a correct finder must separate them.
pub(crate) const FIXTURE_FIGHTS: [(&str, u64, (i64, i64)); 5] = [
    ("Fight 1 (west)", 15, (55, 190)),
    ("Fight 2 (centre)", 65, (128, 128)),
    ("Fight 3 (east T2)", 115, (195, 60)),
    ("Fight 4 (north experimental)", 165, (128, 225)),
    ("Fight 5 (blue ACU)", 215, (206, 206)),
];

/// Mission script for the five-fight fixture (plus two small noise skirmishes that must not
/// outrank the real fights).
fn five_fight_mission() -> String {
    let at = |(x, z): (i64, i64), dx: i64| format!("{},{}", x + dx, z);
    let f = |i: usize| FIXTURE_FIGHTS[i].2;
    let t = |i: usize| {
        let s = FIXTURE_FIGHTS[i].1;
        format!("{}:{:02}", s / 60, s % 60)
    };
    format!(
        "mission \"Five Fight Highlight Fixture\"\n\
         map SYN_VALLEY\n\
         victory assassination\n\
         army 0 faction red ai none\n\
         army 1 faction blue ai none\n\
         when at 0:05 do spawn 0 RT x1 at 120,40 attack 132,40; spawn 1 BT x1 at 132,40 attack 120,40\n\
         when at {t0} do spawn 0 RT x10 at {a0} attack {b0}; spawn 1 BT x10 at {b0} attack {a0}\n\
         when at 0:45 do spawn 0 RT x1 at 30,110 attack 42,110; spawn 1 BT x1 at 42,110 attack 30,110\n\
         when at {t1} do spawn 0 RT x12 at {a1} attack {b1}; spawn 1 BT x12 at {b1} attack {a1}\n\
         when at {t2} do spawn 0 RT2 x8 at {a2} attack {b2}; spawn 1 BT2 x8 at {b2} attack {a2}\n\
         when at {t3} do spawn 0 RX x1 at {a3} attack {b3}; spawn 1 BT x26 at {b3} attack {a3}\n\
         when at {t4} do spawn 0 RT x26 at {a4} attack {b4}\n",
        t0 = t(0),
        a0 = at(f(0), -9),
        b0 = at(f(0), 9),
        t1 = t(1),
        a1 = at(f(1), -9),
        b1 = at(f(1), 9),
        t2 = t(2),
        a2 = at(f(2), -9),
        b2 = at(f(2), 9),
        t3 = t(3),
        a3 = at(f(3), -10),
        b3 = at(f(3), 10),
        t4 = t(4),
        a4 = at((f(4).0 - 30, f(4).1), 0),
        b4 = at(f(4), 0),
    )
}

/// Records the deterministic five-fight replay (mission-scripted spawns, no player commands).
pub(crate) fn record_five_fight_replay() -> (Replay, crate::skirmish::Catalog, MapContext) {
    let cat = synthetic_clip_catalog();
    let map = synthetic_map("SYN_VALLEY");
    let mission = crate::mission::Mission::parse(&five_fight_mission()).expect("fixture mission parses");
    let mut world = crate::mission::build_world(&mission, cat.clone(), &map, 109_001).expect("fixture world");
    let mut rec = ReplayRecorder::for_world(&map.map_id, &world);
    rec.set_session(SessionKind::Skirmish, None);
    while world.tick() < 300 * TICK_HZ && world.result().is_none() {
        world.step();
        rec.maybe_checkpoint(world.tick(), world.state_hash());
    }
    let rep = Replay::from_bytes(&rec.finish(world.tick(), world.state_hash()).to_bytes()).expect("round-trip");
    (rep, cat, map)
}

/// Hand-marks the five fights from the replay's own state (independently of the highlight
/// module): re-simulates and records, per fixture zone, the first and last tick at which a unit
/// that was alive within 45 m of the zone centre disappeared. Returns `(name, first, last, centre)`.
pub(crate) fn mark_fixture_fights(
    rep: &Replay,
    cat: crate::skirmish::Catalog,
    map: &MapContext,
) -> Vec<(&'static str, u64, u64, (i64, i64))> {
    let mut prev: std::collections::BTreeMap<crate::skirmish::UnitId, ((i64, i64), bool)> = Default::default();
    let mut spans: Vec<Option<(u64, u64)>> = vec![None; FIXTURE_FIGHTS.len()];
    rep.resimulate(cat, map, None, &mut |w| {
        let now: std::collections::BTreeMap<_, _> =
            w.units().filter(|u| u.alive).map(|u| (u.id, ((u.pos.x, u.pos.y), u.role == Role::Commander))).collect();
        for (id, &(p, commander)) in &prev {
            // The assassination defeat wipe (the tick the result is decided) is not combat,
            // except for the commander whose death decided it.
            if now.contains_key(id) || (w.result().is_some() && !commander) {
                continue;
            }
            for (zi, (_, _, c)) in FIXTURE_FIGHTS.iter().enumerate() {
                let (dx, dz) = (p.0 / SCALE - c.0, p.1 / SCALE - c.1);
                if dx * dx + dz * dz <= 45 * 45 {
                    let s = spans[zi].get_or_insert((w.tick(), w.tick()));
                    s.1 = w.tick();
                }
            }
        }
        prev = now;
    })
    .expect("fixture replay verifies");
    FIXTURE_FIGHTS
        .iter()
        .zip(spans)
        .map(|((name, _, c), s)| {
            let (a, b) = s.unwrap_or_else(|| panic!("fixture {name} produced no deaths"));
            (*name, a, b, (c.0 * SCALE, c.1 * SCALE))
        })
        .collect()
}

#[test]
fn phase109_exit_highlight_finder_hits_at_least_4_of_5_marked_fights_synthetic() {
    let (rep, cat, map) = record_five_fight_replay();
    let marked = mark_fixture_fights(&rep, cat.clone(), &map);
    let opts = HighlightOptions { top: 6, threads: 1, ..HighlightOptions::default() };
    let r1 = find_highlights(&rep, cat.clone(), &map, &opts).expect("find_highlights 1t");
    let r4 = find_highlights(&rep, cat, &map, &HighlightOptions { threads: 4, ..opts }).expect("find_highlights 4t");

    // 1-thread vs 4-thread determinism (exact struct + byte-identical JSON).
    assert_eq!(r1, r4, "highlight reports must be identical across 1 and 4 threads");
    assert_eq!(
        format_highlights_json(&r1, None).as_bytes(),
        format_highlights_json(&r4, None).as_bytes(),
        "highlight JSON must be byte-identical"
    );

    // Must detect ACU death and Experimental death with top ranks.
    assert!(
        r1.highlights.iter().any(|h| h.kind == HighlightKind::AcuDeath),
        "expected ACU death highlight, got {:?}",
        r1.highlights
    );
    assert!(
        r1.highlights.iter().any(|h| h.kind == HighlightKind::ExperimentalDeath),
        "expected Experimental death highlight, got {:?}",
        r1.highlights
    );

    eprintln!("{}", crate::clip::highlights::format_highlights_text(&r1, "fixture", None));
    eprintln!("marked: {marked:?}");
    // Check hits against the 5 event-log-marked fights (require >= 4 of 5; expect 5 of 5).
    let mut hits = 0usize;
    for &(name, m_start, m_end, m_pos) in &marked {
        let matched = r1.highlights.iter().any(|h| {
            let overlaps = h.from_tick <= m_end && h.to_tick >= m_start;
            let dx_m = (h.focus.0 - m_pos.0) / SCALE;
            let dz_m = (h.focus.1 - m_pos.1) / SCALE;
            overlaps && (dx_m * dx_m + dz_m * dz_m) <= 40 * 40
        });
        if matched {
            hits += 1;
        } else {
            eprintln!("missed marked fight {name} ({m_start}..{m_end})");
        }
    }
    assert!(hits >= 4, "highlight finder hit only {hits}/5 marked fights (need >= 4); got: {:#?}", r1.highlights);
    assert_eq!(hits, 5, "expected 5/5 on synthetic fixture; got {hits}/5");
}

#[test]
fn highlight_finder_handles_simultaneous_distant_fights_and_solo_acu_snipe() {
    let deaths = vec![
        // Simultaneous fight A at (100, 100)
        DeathEvent {
            tick: 200,
            pos: (100 * SCALE, 100 * SCALE),
            mass_milli: 600 * SCALE,
            victim_army: 0,
            killer_army: Some(1),
            role: Role::Mobile,
            tier: 2,
            type_id: "T2A".into(),
            unit_name: "Tank".into(),
        },
        DeathEvent {
            tick: 210,
            pos: (105 * SCALE, 102 * SCALE),
            mass_milli: 700 * SCALE,
            victim_army: 1,
            killer_army: Some(0),
            role: Role::Mobile,
            tier: 2,
            type_id: "T2B".into(),
            unit_name: "Tank".into(),
        },
        // Simultaneous fight B at (420, 420) — 450m away!
        DeathEvent {
            tick: 205,
            pos: (420 * SCALE, 420 * SCALE),
            mass_milli: 900 * SCALE,
            victim_army: 1,
            killer_army: Some(0),
            role: Role::Mobile,
            tier: 2,
            type_id: "T2C".into(),
            unit_name: "Tank".into(),
        },
        // Solo ACU snipe later with zero surrounding unit deaths
        DeathEvent {
            tick: 900,
            pos: (80 * SCALE, 420 * SCALE),
            mass_milli: 18_000 * SCALE,
            victim_army: 0,
            killer_army: Some(1),
            role: Role::Commander,
            tier: 1,
            type_id: "UEL0001".into(),
            unit_name: "ACU".into(),
        },
    ];
    let labels = vec!["Alpha (UEF)".into(), "Beta (Cybran)".into()];
    let hs = detect_highlights(&deaths, 1200, &labels, &HighlightOptions::default());
    assert_eq!(hs.len(), 3, "expected 3 distinct highlights: {hs:#?}");
    assert_eq!(hs[0].kind, HighlightKind::AcuDeath);
    assert_eq!(hs[1].kind, HighlightKind::BigFight);
    assert_eq!(hs[2].kind, HighlightKind::BigFight);
    assert!(hs[1].mass_destroyed >= hs[2].mass_destroyed);
}

#[test]
fn highlight_finder_refuses_tampered_and_legacy_replays() {
    let (rep, cat, map) = record_five_fight_replay();
    let mut bad_hash = rep.clone();
    bad_hash.final_hash ^= 0xDEAD;
    assert!(find_highlights(&bad_hash, cat.clone(), &map, &HighlightOptions::default()).is_err());

    let mut old_rules = rep.clone();
    old_rules.header.rules = RULES_VERSION.saturating_sub(1);
    assert!(find_highlights(&old_rules, cat, &map, &HighlightOptions::default()).is_err());
}

#[test]
fn shareable_clip_link_resolves_across_vaults_via_rendezvous() {
    let (rep, _cat, _map) = record_five_fight_replay();
    let bytes = rep.to_bytes();

    // Start a loopback rendezvous server with replay storage.
    let srv_dir = temp_dir("rv_srv");
    let cfg = ReplayStoreConfig { dir: srv_dir.join("replays"), ..ReplayStoreConfig::default() };
    let srv = RendezvousServer::bind_with_replays("127.0.0.1:0", cfg).expect("start rendezvous");
    let addr = srv.local_addr().to_string();

    // Vault A uploads the replay and creates a shareable clip link.
    let vault_a = temp_dir("vault_a");
    let rep_a = vault_a.join("match.farust-replay");
    fs::write(&rep_a, &bytes).unwrap();
    let mut idx_a = VaultIndex::load_or_empty(&vault_a);
    idx_a.sync(&vault_a, None, SyncOptions { run_sim: false, generate_thumbs: false, force_rebuild: false }).unwrap();
    let up = rendezvous::upload_replay(&addr, &bytes, Duration::from_secs(5)).expect("upload replay");
    assert!(idx_a.set_share_code("match.farust-replay", &up.code));
    idx_a.save(&vault_a).unwrap();

    let clip = ClipLink {
        replay: ReplayRef::ShareCode(up.code.clone()),
        from_ms: 20_000,
        to_ms: 35_000,
        camera: CameraScript::Orbit {
            target: Some((150.0, 140.0)),
            distance: 120.0,
            yaw_deg: 15.0,
            pitch_deg: 42.0,
            rate_deg_s: 8.0,
        },
        fps: Some(30),
        title: Some("NW Clash".into()),
    };
    let uri = clip.to_uri();

    // Persist in vault A's clip store and verify round-trip + entry matching.
    let mut store_a = ClipStore::load_or_empty(&vault_a);
    assert!(store_a.add(clip.clone()));
    assert!(!store_a.add(clip.clone())); // deduped
    store_a.save(&vault_a).unwrap();
    let reloaded_a = ClipStore::load(&vault_a).unwrap();
    assert_eq!(reloaded_a.for_entry(&idx_a.entries[0]).len(), 1);

    // Vault B (completely separate, empty machine) parses the URI, resolves via rendezvous,
    // downloads the exact replay, and verifies bytes match!
    let vault_b = temp_dir("vault_b");
    let parsed = ClipLink::parse(&uri).expect("parse clip uri");
    let resolved_b =
        parsed.resolve_replay(&vault_b, Some(&addr), Duration::from_secs(5)).expect("resolve replay on vault B");
    assert!(resolved_b.is_file());
    assert_eq!(fs::read(&resolved_b).unwrap(), bytes);

    // Second resolve on Vault B works completely offline (no rendezvous needed)!
    let resolved_offline =
        parsed.resolve_replay(&vault_b, None, Duration::from_secs(1)).expect("resolve offline from vault B");
    assert_eq!(resolved_offline, resolved_b);

    let _ = fs::remove_dir_all(&srv_dir);
    let _ = fs::remove_dir_all(&vault_a);
    let _ = fs::remove_dir_all(&vault_b);
}

#[test]
fn offline_clip_renders_bit_identically_twice_synthetic() {
    // Runs on a real GPU if available (skips gracefully on headless CI without Vulkan).
    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }));
    if adapter.is_none() {
        eprintln!("skipping offline_clip_renders_bit_identically_twice_synthetic: no GPU adapter");
        return;
    }

    let (rep, cat, map) = record_five_fight_replay();
    let out1 = temp_dir("clip_syn_1");
    let out2 = temp_dir("clip_syn_2");

    let cfg1 = ClipRenderConfig {
        from_ms: 20_000,
        to_ms: 22_000, // 2 s @ 15 fps = 30 frames (fast unit test; 60 s FA check runs separately)
        fps: 15,
        width: 320,
        height: 180,
        camera: CameraScript::default(),
        hud: true,
        caster_graphs: false,
        out_path: out1.clone(),
        mux_video: None,
        keep_frames: false,
        write_pngs: true,
        clip_link: None,
        threads: 2,
    };
    let cfg2 = ClipRenderConfig { out_path: out2.clone(), ..cfg1.clone() };

    let r1 = render_clip(None, &rep, cat.clone(), &map, &cfg1).expect("render clip pass 1");
    let r2 = render_clip(None, &rep, cat, &map, &cfg2).expect("render clip pass 2");

    assert_eq!(r1.frames, 30);
    assert_eq!(r1.frame_hashes.len(), 30);
    assert_eq!(r1.frame_hashes, r2.frame_hashes, "every frame must be bit-identical across runs");
    let distinct: std::collections::BTreeSet<&String> = r1.frame_hashes.iter().collect();
    assert!(distinct.len() > 10, "the clip must actually animate ({} distinct frames)", distinct.len());
    assert_eq!(r1.frames_sha256, r2.frames_sha256);
    assert_eq!(r1.audio_sha256, r2.audio_sha256);
    assert!(out1.join("frame_000000.png").is_file());
    assert!(out1.join("frame_000029.png").is_file());
    assert!(out1.join("audio.wav").is_file());
    assert!(out1.join("manifest.json").is_file());

    // Optional ffmpeg mux check when system ffmpeg is installed.
    if find_ffmpeg().is_some() {
        let vid = out1.join("out.mp4");
        assert!(is_video_path(&vid));
        crate::clip::render::mux_with_ffmpeg(&out1, 15, &vid).expect("ffmpeg mux");
        assert!(fs::metadata(&vid).unwrap().len() > 1000, "muxed mp4 must be non-empty");
    }

    let _ = fs::remove_dir_all(&out1);
    let _ = fs::remove_dir_all(&out2);
}
