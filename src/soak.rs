//! Phase 95 stability soak: `farust soak --hours H`.
//!
//! Loops three workloads until the deadline and samples the process every minute:
//!
//! 1. **AI 4v4** — eight scripted AIs (two teams) on an FA map with eight start spots,
//!    recorded as a replay; the replay and a save game of the end state round-trip through
//!    their codecs and the files on disk, and the save is loaded back (re-simulated) to its
//!    recorded hash.
//! 2. **Network** — a 4-player lockstep match (+ 4 shared AI armies) hosted over loopback
//!    TCP or UDP (alternating by default, `--net-transport` overrides) with rejoin enabled;
//!    one client drops mid-match, reconnects through the rejoin path and re-simulates the
//!    history; every peer must end on the same hash. UDP cycles run with `Netem` loss /
//!    duplicate / reorder impairment switched on (`--netem` overrides the spec, the seed
//!    rotates per cycle).
//! 3. **Seek-heavy replay** — the AI 4v4 replay played back with a dozen random backward /
//!    forward seeks, checked against its hash checkpoints and the final hash.
//!
//! A sampler thread appends `elapsed_s,cycle,phase,rss_kb,fds,threads,crashes` to the CSV
//! (RSS / threads / fds from [`crate::proc_stats`]). After the
//! warm-up the RSS drift is `median(last window) / median(first window) - 1`; the run fails
//! on more than `--max-drift` percent (default 5) or on any crash (a panic or a failed
//! check in a workload).

use std::net::TcpListener;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::net::{self, Handshake, LockstepClient, LockstepCore, LockstepHost, Reconnect, RejoinSources};
use crate::replay::{Replay, ReplayRecorder};
use crate::savegame::SaveGame;
use crate::skirmish::{ArmyId, ArmySetup, Catalog, MapContext, Skirmish};
use crate::skirmish_ai::{Difficulty, ScriptedAi};
use crate::udp_transport::{NetemConfig, NetemStats, UdpMux};

/// One process sample.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub elapsed_s: f64,
    pub rss_kb: u64,
    pub fds: u64,
    pub threads: u64,
}

/// `(rss_kb, threads)` of this process (see [`crate::proc_stats`]).
pub fn proc_status() -> Option<(u64, u64)> {
    crate::proc_stats::proc_status()
}

/// Open file descriptors of this process (see [`crate::proc_stats`]).
pub fn open_fds() -> u64 {
    crate::proc_stats::open_fds()
}

fn median(v: &mut [u64]) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

/// RSS drift verdict over `samples` (ordered by time).
#[derive(Debug, Clone, PartialEq)]
pub struct Drift {
    pub baseline_kb: u64,
    pub final_kb: u64,
    pub peak_kb: u64,
    pub drift_pct: f64,
    pub fds_first: u64,
    pub fds_last: u64,
    pub threads_first: u64,
    pub threads_last: u64,
    /// Samples after the warm-up the verdict is based on.
    pub samples: usize,
}

/// Compares the median RSS of the first `window` seconds after `warmup_s` with the median of
/// the last `window` seconds (the windows never overlap: each is at most half the measured
/// span). `None` when fewer than four samples follow the warm-up.
pub fn rss_drift(samples: &[Sample], warmup_s: f64, window_s: f64) -> Option<Drift> {
    let post: Vec<&Sample> = samples.iter().filter(|s| s.elapsed_s >= warmup_s).collect();
    if post.len() < 4 {
        return None;
    }
    let (t0, t1) = (post[0].elapsed_s, post[post.len() - 1].elapsed_s);
    let window = window_s.min((t1 - t0) / 2.0).max(0.0);
    let mut first: Vec<&Sample> = post.iter().copied().filter(|s| s.elapsed_s <= t0 + window).collect();
    let mut last: Vec<&Sample> = post.iter().copied().filter(|s| s.elapsed_s >= t1 - window).collect();
    if first.len() < 2 {
        first = post[..post.len() / 2].to_vec();
    }
    if last.len() < 2 {
        last = post[post.len() / 2..].to_vec();
    }
    let baseline_kb = median(&mut first.iter().map(|s| s.rss_kb).collect::<Vec<_>>());
    let final_kb = median(&mut last.iter().map(|s| s.rss_kb).collect::<Vec<_>>());
    let drift_pct = if baseline_kb == 0 { 0.0 } else { (final_kb as f64 / baseline_kb as f64 - 1.0) * 100.0 };
    Some(Drift {
        baseline_kb,
        final_kb,
        peak_kb: post.iter().map(|s| s.rss_kb).max().unwrap_or(0),
        drift_pct,
        fds_first: median(&mut first.iter().map(|s| s.fds).collect::<Vec<_>>()),
        fds_last: median(&mut last.iter().map(|s| s.fds).collect::<Vec<_>>()),
        threads_first: median(&mut first.iter().map(|s| s.threads).collect::<Vec<_>>()),
        threads_last: median(&mut last.iter().map(|s| s.threads).collect::<Vec<_>>()),
        samples: post.len(),
    })
}

/// Which transport the network workload uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetTransport {
    Tcp,
    Udp,
    /// Alternate TCP / UDP per cycle (odd cycles TCP, even cycles UDP).
    #[default]
    Both,
}

impl NetTransport {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "tcp" => Ok(Self::Tcp),
            "udp" => Ok(Self::Udp),
            "both" | "alternate" | "all" => Ok(Self::Both),
            other => Err(format!("invalid --net-transport '{other}' (expected tcp|udp|both)")),
        }
    }

    /// Transport of cycle `cycle` (1-based).
    pub fn for_cycle(self, cycle: u64) -> Self {
        match self {
            Self::Both if cycle.is_multiple_of(2) => Self::Udp,
            Self::Both => Self::Tcp,
            other => other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Both => "both",
        }
    }
}

/// Default UDP impairment for the soak: the Phase 44 lossy spec (5 % loss, 2 % dup,
/// reorder window 3). The seed rotates per cycle; `--netem` overrides the whole spec.
pub fn default_soak_netem() -> NetemConfig {
    NetemConfig { loss_pct: 5.0, dup_pct: 2.0, reorder_window: 3, delay_ms: 0, jitter_ms: 0, seed: 0x50A4 }
}

/// Soak configuration (`farust soak` flags).
#[derive(Debug, Clone)]
pub struct SoakConfig {
    pub game_dir: PathBuf,
    pub duration: Duration,
    pub out_dir: PathBuf,
    pub sample_every: Duration,
    pub warmup: Duration,
    pub window: Duration,
    pub max_drift_pct: f64,
    /// Ticks of each AI 4v4 match (ends earlier on a result).
    pub match_ticks: u64,
    /// Ticks of each network match.
    pub net_ticks: u64,
    pub seed: u64,
    /// Maps to rotate through (empty: every installed map with eight start spots).
    pub maps: Vec<String>,
    /// Transport of the network workload.
    pub net_transport: NetTransport,
    /// Base UDP impairment (seed rotated per cycle).
    pub netem: NetemConfig,
}

struct Shared {
    cycle: AtomicU64,
    crashes: AtomicU64,
    phase: Mutex<&'static str>,
    stop: AtomicBool,
}

/// Per-workload counters for the summary.
#[derive(Debug, Default, Clone)]
pub struct SoakTotals {
    pub cycles: u64,
    pub matches: u64,
    pub match_ticks: u64,
    pub net_matches: u64,
    pub tcp_net_matches: u64,
    pub udp_net_matches: u64,
    pub rejoins: u64,
    /// Aggregated UDP impairment counters over all UDP net matches.
    pub udp_dropped: u64,
    pub udp_duplicated: u64,
    pub udp_reordered: u64,
    pub seeks: u64,
    pub saves_loaded: u64,
    pub crashes: Vec<String>,
}

/// Result of [`run_soak`].
#[derive(Debug, Clone)]
pub struct SoakReport {
    pub totals: SoakTotals,
    #[allow(dead_code)]
    pub samples: Vec<Sample>,
    pub drift: Option<Drift>,
    pub elapsed: Duration,
    pub csv: PathBuf,
}

impl SoakReport {
    pub fn passed(&self, max_drift_pct: f64) -> bool {
        self.totals.crashes.is_empty() && self.drift.as_ref().is_some_and(|d| d.drift_pct < max_drift_pct)
    }
}

fn log_line(log: &Mutex<std::fs::File>, line: &str) {
    use std::io::Write;
    println!("{line}");
    if let Ok(mut f) = log.lock() {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Eight armies, teams 0/1 alternating, factions cycling.
fn four_v_four(map: &MapContext, rotate: usize) -> Vec<ArmySetup> {
    (0..8)
        .map(|i| {
            let (name, start) = map.starts[i].clone();
            ArmySetup { name, faction: (i + rotate) % 4, start, team: (i % 2) as u8 }
        })
        .collect()
}

/// Workload 1: an AI 4v4 match recorded as a replay. Returns the replay.
fn ai_match(catalog: &Catalog, map: &MapContext, seed: u64, ticks: u64, rotate: usize) -> Result<Replay, String> {
    let setups = four_v_four(map, rotate);
    let rec = ReplayRecorder::new(&map.map_id, seed, setups);
    let mut world = rec.header().build_world(catalog.clone(), map, "soak match")?;
    let mut rec = rec;
    let diffs = [Difficulty::Normal, Difficulty::Hard];
    let mut ais: Vec<ScriptedAi> =
        (0..8).map(|i| ScriptedAi::with_difficulty(i as ArmyId, diffs[(i + rotate) % 2])).collect();
    while world.tick() < ticks && world.result().is_none() {
        let tick = world.tick();
        for ai in &mut ais {
            for cmd in ai.decide(&world) {
                rec.record(tick, ai.army, &cmd);
                world.issue(ai.army, cmd);
            }
        }
        world.step();
        rec.maybe_checkpoint(world.tick(), world.state_hash());
        let _ = world.drain_events();
        let _ = world.drain_audio_events();
    }
    Ok(rec.finish(world.tick(), world.state_hash()))
}

/// Workload 1b: replay + save codecs and files round-trip; the save loads back to its hash.
fn save_roundtrip(catalog: &Catalog, map: &MapContext, replay: &Replay, dir: &Path) -> Result<(), String> {
    let rpath = dir.join("soak.fareplay");
    replay.save(&rpath)?;
    let back = Replay::load(&rpath)?;
    if &back != replay {
        return Err("replay changed through its file".into());
    }
    let save = SaveGame {
        replay: replay.clone(),
        human_army: 0,
        spectate: false,
        fog_of_war: false,
        from_net: false,
        speed: 1,
        ai_events: (0..8).map(|a| (0, a, true)).collect(),
        ai_profiles: Vec::new(),
        ai_strengths: Vec::new(),
        label: format!("SOAK {}", replay.header.map_id),
    };
    let spath = dir.join("soak.farust-save");
    save.write(&spath)?;
    let loaded = SaveGame::read(&spath)?;
    // Truncated copies must fail with an error (never panic).
    let bytes = std::fs::read(&spath).map_err(|e| e.to_string())?;
    for cut in [0, 7, 12, bytes.len() / 3, bytes.len() / 2, bytes.len() - 1] {
        if SaveGame::from_bytes(&bytes[..cut]).is_ok() {
            return Err(format!("save truncated at {cut} bytes still loaded"));
        }
    }
    let origin = loaded.replay.header.build_world(catalog.clone(), map, "soak save")?;
    let mut session = loaded.into_session(origin)?;
    let res = loop {
        if let Some(r) = session.pump_load(Duration::from_secs(5)) {
            break r;
        }
    };
    if !res.verified() {
        return Err(format!(
            "save loaded at tick {} with hash {:016x}, expected {:016x}",
            res.tick, res.hash, res.expected_hash
        ));
    }
    Ok(())
}

/// Workload 3: seek-heavy replay playback.
fn replay_seeks(catalog: &Catalog, map: &MapContext, replay: &Replay, seed: u64) -> Result<u64, String> {
    let origin = replay.header.build_world(catalog.clone(), map, "soak replay")?;
    let mut sess = crate::play::PlaySession::new_replay(origin, replay.clone(), 1);
    let fin = replay.final_tick.max(1);
    let mut rng = seed | 1;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let pump = |s: &mut crate::play::PlaySession| {
        while s.seeking() {
            s.pump_replay_seek(Duration::from_secs(5));
        }
    };
    let mut seeks = 0;
    for _ in 0..12 {
        let target = next() % (fin + 1);
        sess.request_seek_tick(target);
        pump(&mut sess);
        seeks += 1;
        let now = sess.world.tick();
        if let Some(cp) = replay.checkpoints.iter().find(|c| c.tick == now)
            && sess.world.state_hash() != cp.hash
        {
            return Err(format!(
                "seek to tick {now}: hash {:016x}, checkpoint {:016x}",
                sess.world.state_hash(),
                cp.hash
            ));
        }
        // Land exactly on a checkpoint now and then (seek targets rarely hit one).
        if let Some(cp) = replay.checkpoints.get((next() as usize) % replay.checkpoints.len().max(1)) {
            sess.request_seek_tick(cp.tick);
            pump(&mut sess);
            seeks += 1;
            if sess.world.tick() == cp.tick && sess.world.state_hash() != cp.hash {
                return Err(format!("seek to checkpoint {}: hash mismatch", cp.tick));
            }
        }
    }
    sess.request_seek_tick(fin);
    pump(&mut sess);
    seeks += 1;
    if sess.world.tick() != replay.final_tick || sess.world.state_hash() != replay.final_hash {
        return Err(format!(
            "replay end after seeks: tick {} hash {:016x}, expected tick {} hash {:016x}",
            sess.world.tick(),
            sess.world.state_hash(),
            replay.final_tick,
            replay.final_hash
        ));
    }
    Ok(seeks)
}

fn soak_handshake(catalog: &Catalog, map: &MapContext, seed: u64, ticks: u64, players: usize) -> Handshake {
    Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: map.map_id.clone(),
        seed,
        setups: four_v_four(map, seed as usize),
        player_count: players,
        turn_ticks: net::TURN_TICKS,
        input_delay: net::DEFAULT_INPUT_DELAY,
        tick_limit: ticks,
        assigned_army: 0,
        observers: 0,
        join_turn: 0,
        mods: catalog.mods.clone(),
        mission: None,
        map_hash: 0,
        factions: Vec::new(),
        map_dir: None,
        options: crate::skirmish::GameOptions::default(),
        game_mode: None,
    }
}

/// Workload 2: 4 players + 4 shared AIs over loopback TCP; the last client drops at
/// `leave_at` and rejoins. Returns the agreed final hash.
fn net_match_tcp(catalog: &Catalog, map: &MapContext, seed: u64, ticks: u64, leave_at: u64) -> Result<u64, String> {
    let players = 4;
    let hs = soak_handshake(catalog, map, seed, ticks, players);
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?.to_string();
    let spare = listener.try_clone().map_err(|e| e.to_string())?;
    let leaver = (players - 1) as ArmyId;
    let run_peer = |hs: &Handshake, t: &mut dyn net::TurnTransport, w: &mut Skirmish| -> Result<u64, String> {
        let mut core = LockstepCore::from_handshake(w, hs);
        net::run_headless(t, &mut core, w, hs.tick_limit)
    };
    std::thread::scope(|s| {
        let host = s.spawn(|| -> Result<(u64, u64, usize), String> {
            let mut host = LockstepHost::accept_players(listener, &hs, &mut |_, _| {})?;
            host.enable_rejoin(Some(spare), &hs, Duration::from_secs(25))?;
            let mut w = net::world_from_handshake(catalog.clone(), map, &hs)?;
            let h = run_peer(&hs, &mut host, &mut w)?;
            Ok((h, w.tick(), host.rejoins().len()))
        });
        let clients: Vec<_> = (1..players)
            .map(|_| {
                let addr = addr.clone();
                s.spawn(move || -> Result<Vec<(ArmyId, u64, u64)>, String> {
                    let (mut c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(20))?;
                    let mut w = net::world_from_handshake(catalog.clone(), map, &hs)?;
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    if hs.assigned_army != leaver {
                        let h = net::run_headless(&mut c, &mut core, &mut w, hs.tick_limit)?;
                        return Ok(vec![(hs.assigned_army, h, w.tick())]);
                    }
                    // Forced disconnect: leave mid-match and drop the link.
                    net::run_headless_with(&mut c, &mut core, &mut w, hs.tick_limit, &mut |_, w| w.tick() < leave_at)?;
                    drop(c);
                    drop(core);
                    drop(w);
                    let (mut c, hs) = LockstepClient::connect_rejoin_retry(&addr, leaver, Duration::from_secs(30))?;
                    let mut w = net::world_from_handshake(catalog.clone(), map, &hs)?;
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let h = net::run_headless(&mut c, &mut core, &mut w, hs.tick_limit)?;
                    Ok(vec![(hs.assigned_army, h, w.tick())])
                })
            })
            .collect();
        let (host_hash, host_tick, rejoins) = host.join().map_err(|_| "host thread panicked".to_string())??;
        let mut peers = vec![(0, host_hash, host_tick)];
        for c in clients {
            peers.extend(c.join().map_err(|_| "client thread panicked".to_string())??);
        }
        if peers.len() != players {
            return Err(format!("{} of {players} peers finished", peers.len()));
        }
        if let Some(bad) = peers.iter().find(|p| p.1 != host_hash || p.2 != host_tick) {
            return Err(format!(
                "army {} ended on {:016x}@{} vs host {host_hash:016x}@{host_tick}",
                bad.0, bad.1, bad.2
            ));
        }
        if rejoins != 1 {
            return Err(format!("host saw {rejoins} rejoins (expected 1)"));
        }
        Ok(host_hash)
    })
}

/// A finished UDP soak client: its peers plus its aggregated `Netem` counters.
type UdpClientOut = (Vec<(ArmyId, u64, u64)>, NetemStats);

/// Workload 2 over loopback UDP with `Netem` impairment: same 4-player + rejoin shape as
/// [`net_match_tcp`]. Returns the agreed final hash plus the aggregated impairment counters
/// (host + all clients, initial links and the rejoin link).
fn net_match_udp(
    catalog: &Catalog,
    map: &MapContext,
    seed: u64,
    ticks: u64,
    leave_at: u64,
    netem_base: &NetemConfig,
) -> Result<(u64, NetemStats), String> {
    let players = 4;
    let hs = soak_handshake(catalog, map, seed, ticks, players);
    let mut host_netem = netem_base.clone();
    host_netem.seed = host_netem.seed.wrapping_add(seed).wrapping_add(0x5eed);
    let mux = UdpMux::bind("127.0.0.1:0", host_netem)?;
    let addr = mux.local_addr().to_string();
    let leaver = (players - 1) as ArmyId;
    let run_peer = |hs: &Handshake, t: &mut dyn net::TurnTransport, w: &mut Skirmish| -> Result<u64, String> {
        let mut core = LockstepCore::from_handshake(w, hs);
        net::run_headless(t, &mut core, w, hs.tick_limit)
    };
    std::thread::scope(|s| {
        let mux_host = mux.clone();
        let host = s.spawn(move || -> Result<(u64, u64, usize, NetemStats), String> {
            let mut host = LockstepHost::accept_players_udp(mux_host.clone(), &hs, &mut |_, _| {})?;
            host.set_rejoin_sources(RejoinSources { udp: Some(mux_host), ..Default::default() });
            host.enable_rejoin(None, &hs, Duration::from_secs(25))?;
            let mut w = net::world_from_handshake(catalog.clone(), map, &hs)?;
            let h = run_peer(&hs, &mut host, &mut w)?;
            Ok((h, w.tick(), host.rejoins().len(), host.netem_stats().unwrap_or_default()))
        });
        let clients: Vec<_> = (1..players)
            .map(|idx| {
                let addr = addr.clone();
                let mut cn = netem_base.clone();
                cn.seed = cn.seed.wrapping_add(seed).wrapping_add((idx as u64) * 7919 + 1);
                s.spawn(move || -> Result<UdpClientOut, String> {
                    let (mut c, hs) = LockstepClient::connect_udp_retry(&addr, cn.clone(), Duration::from_secs(20))?;
                    let mut w = net::world_from_handshake(catalog.clone(), map, &hs)?;
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    if hs.assigned_army != leaver {
                        let h = net::run_headless(&mut c, &mut core, &mut w, hs.tick_limit)?;
                        let st = c.netem_stats().unwrap_or_default();
                        return Ok((vec![(hs.assigned_army, h, w.tick())], st));
                    }
                    // Forced disconnect: leave mid-match and drop the link.
                    net::run_headless_with(&mut c, &mut core, &mut w, hs.tick_limit, &mut |_, w| w.tick() < leave_at)?;
                    let st0 = c.netem_stats().unwrap_or_default();
                    drop(c);
                    drop(core);
                    drop(w);
                    let mut rn = netem_base.clone();
                    rn.seed = rn.seed.wrapping_add(seed).wrapping_add(0x1e101).wrapping_add(leaver as u64);
                    let target = Reconnect::Udp { addr: addr.clone(), netem: rn };
                    let (mut c, hs) =
                        LockstepClient::connect_rejoin_via_retry(&target, leaver, Duration::from_secs(30))?;
                    let mut w = net::world_from_handshake(catalog.clone(), map, &hs)?;
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let h = net::run_headless(&mut c, &mut core, &mut w, hs.tick_limit)?;
                    let st1 = c.netem_stats().unwrap_or_default();
                    let st = NetemStats {
                        sent: st0.sent + st1.sent,
                        dropped: st0.dropped + st1.dropped,
                        duplicated: st0.duplicated + st1.duplicated,
                        reordered: st0.reordered + st1.reordered,
                    };
                    Ok((vec![(hs.assigned_army, h, w.tick())], st))
                })
            })
            .collect();
        let (host_hash, host_tick, rejoins, host_st) =
            host.join().map_err(|_| "host thread panicked".to_string())??;
        let mut peers = vec![(0, host_hash, host_tick)];
        let mut agg = host_st;
        for c in clients {
            let (got, st) = c.join().map_err(|_| "client thread panicked".to_string())??;
            peers.extend(got);
            agg.sent += st.sent;
            agg.dropped += st.dropped;
            agg.duplicated += st.duplicated;
            agg.reordered += st.reordered;
        }
        if peers.len() != players {
            return Err(format!("{} of {players} peers finished", peers.len()));
        }
        if let Some(bad) = peers.iter().find(|p| p.1 != host_hash || p.2 != host_tick) {
            return Err(format!(
                "army {} ended on {:016x}@{} vs host {host_hash:016x}@{host_tick}",
                bad.0, bad.1, bad.2
            ));
        }
        if rejoins != 1 {
            return Err(format!("host saw {rejoins} rejoins (expected 1)"));
        }
        Ok((host_hash, agg))
    })
}

/// Every installed map with at least eight start spots (fallback: `SCMP_001`).
fn soak_maps(game_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(maps) = crate::scenario::list_maps(game_dir) {
        for m in maps {
            if let Ok(meta) = crate::scenario::parse_scenario_file(&m.scenario_path, &m.id)
                && meta.armies.len() >= 8
                && meta.scenario_type.eq_ignore_ascii_case("skirmish")
            {
                out.push(m.id.clone());
            }
        }
    }
    if out.is_empty() {
        out.push("SCMP_001".into());
    }
    out
}

/// Runs the soak until `cfg.duration` passes (finishing the cycle in progress).
pub fn run_soak(cfg: &SoakConfig) -> Result<SoakReport, String> {
    std::fs::create_dir_all(&cfg.out_dir).map_err(|e| format!("create {}: {e}", cfg.out_dir.display()))?;
    let stamp = unix_now();
    let csv = cfg.out_dir.join(format!("soak-{stamp}.csv"));
    let log = Arc::new(Mutex::new(
        std::fs::File::create(cfg.out_dir.join(format!("soak-{stamp}.log"))).map_err(|e| e.to_string())?,
    ));
    let work = cfg.out_dir.join(format!("work-{stamp}"));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;

    let catalog = Catalog::load(&cfg.game_dir)?;
    let names = if cfg.maps.is_empty() { soak_maps(&cfg.game_dir) } else { cfg.maps.clone() };
    let mut maps: Vec<MapContext> = Vec::new();
    for n in &names {
        match MapContext::load(&cfg.game_dir, n) {
            Ok(m) if m.starts.len() >= 8 => maps.push(m),
            Ok(m) => log_line(&log, &format!("soak: skipping {n} ({} start spots)", m.starts.len())),
            Err(e) => log_line(&log, &format!("soak: skipping {n}: {e}")),
        }
    }
    if maps.is_empty() {
        return Err("soak: no map with eight start spots".into());
    }
    log_line(
        &log,
        &format!(
            "soak: {:.2} h on {} maps ({}), match {} ticks, net {} ticks ({}), udp netem loss={} dup={} reorder={} delay={} jitter={}, csv {}",
            cfg.duration.as_secs_f64() / 3600.0,
            maps.len(),
            maps.iter().map(|m| m.map_id.as_str()).collect::<Vec<_>>().join(","),
            cfg.match_ticks,
            cfg.net_ticks,
            cfg.net_transport.name(),
            cfg.netem.loss_pct,
            cfg.netem.dup_pct,
            cfg.netem.reorder_window,
            cfg.netem.delay_ms,
            cfg.netem.jitter_ms,
            csv.display()
        ),
    );

    let shared = Arc::new(Shared {
        cycle: AtomicU64::new(0),
        crashes: AtomicU64::new(0),
        phase: Mutex::new("start"),
        stop: AtomicBool::new(false),
    });
    let samples = Arc::new(Mutex::new(Vec::<Sample>::new()));
    let t0 = Instant::now();
    let sampler = {
        let shared = shared.clone();
        let samples = samples.clone();
        let csv = csv.clone();
        let every = cfg.sample_every;
        std::thread::Builder::new()
            .name("soak-sampler".into())
            .spawn(move || {
                use std::io::Write;
                let mut f = std::fs::File::create(&csv).ok();
                if let Some(f) = f.as_mut() {
                    let _ = writeln!(f, "unix_time,elapsed_s,cycle,phase,rss_kb,fds,threads,crashes");
                }
                let mut next = Instant::now();
                loop {
                    let (rss_kb, threads) = proc_status().unwrap_or((0, 0));
                    let s = Sample { elapsed_s: t0.elapsed().as_secs_f64(), rss_kb, fds: open_fds(), threads };
                    let phase = *shared.phase.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(f) = f.as_mut() {
                        let _ = writeln!(
                            f,
                            "{},{:.0},{},{},{},{},{},{}",
                            unix_now(),
                            s.elapsed_s,
                            shared.cycle.load(Ordering::Relaxed),
                            phase,
                            s.rss_kb,
                            s.fds,
                            s.threads,
                            shared.crashes.load(Ordering::Relaxed)
                        );
                        let _ = f.flush();
                    }
                    samples.lock().unwrap_or_else(|e| e.into_inner()).push(s);
                    next += every;
                    while Instant::now() < next {
                        if shared.stop.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(200).min(every));
                    }
                }
            })
            .map_err(|e| e.to_string())?
    };

    let mut totals = SoakTotals::default();
    let set_phase = |p: &'static str| *shared.phase.lock().unwrap_or_else(|e| e.into_inner()) = p;
    let crash = |totals: &mut SoakTotals, what: String| {
        shared.crashes.fetch_add(1, Ordering::Relaxed);
        log_line(&log, &format!("soak: CRASH {what}"));
        totals.crashes.push(what);
    };
    let mut cycle = 0u64;
    while t0.elapsed() < cfg.duration {
        cycle += 1;
        shared.cycle.store(cycle, Ordering::Relaxed);
        let map = &maps[(cycle as usize - 1) % maps.len()];
        let seed = cfg.seed.wrapping_add(cycle.wrapping_mul(0x9E37_79B9));
        let tc = Instant::now();

        set_phase("ai4v4");
        let replay = catch_unwind(AssertUnwindSafe(|| ai_match(&catalog, map, seed, cfg.match_ticks, cycle as usize)));
        let replay = match replay {
            Ok(Ok(r)) => {
                totals.matches += 1;
                totals.match_ticks += r.final_tick;
                Some(r)
            }
            Ok(Err(e)) => {
                crash(&mut totals, format!("cycle {cycle} ai4v4 {}: {e}", map.map_id));
                None
            }
            Err(_) => {
                crash(&mut totals, format!("cycle {cycle} ai4v4 {}: panic", map.map_id));
                None
            }
        };
        if let Some(ref replay) = replay {
            set_phase("save");
            match catch_unwind(AssertUnwindSafe(|| save_roundtrip(&catalog, map, replay, &work))) {
                Ok(Ok(())) => totals.saves_loaded += 1,
                Ok(Err(e)) => crash(&mut totals, format!("cycle {cycle} save {}: {e}", map.map_id)),
                Err(_) => crash(&mut totals, format!("cycle {cycle} save {}: panic", map.map_id)),
            }
            set_phase("seek");
            match catch_unwind(AssertUnwindSafe(|| replay_seeks(&catalog, map, replay, seed))) {
                Ok(Ok(n)) => totals.seeks += n,
                Ok(Err(e)) => crash(&mut totals, format!("cycle {cycle} seek {}: {e}", map.map_id)),
                Err(_) => crash(&mut totals, format!("cycle {cycle} seek {}: panic", map.map_id)),
            }
        }
        drop(replay);

        set_phase("net");
        let leave_at = cfg.net_ticks / 3 + (seed % (cfg.net_ticks / 4).max(1));
        let transport = cfg.net_transport.for_cycle(cycle);
        match transport {
            NetTransport::Tcp | NetTransport::Both => {
                match catch_unwind(AssertUnwindSafe(|| net_match_tcp(&catalog, map, seed, cfg.net_ticks, leave_at))) {
                    Ok(Ok(_)) => {
                        totals.net_matches += 1;
                        totals.tcp_net_matches += 1;
                        totals.rejoins += 1;
                    }
                    Ok(Err(e)) => crash(&mut totals, format!("cycle {cycle} net-tcp {}: {e}", map.map_id)),
                    Err(_) => crash(&mut totals, format!("cycle {cycle} net-tcp {}: panic", map.map_id)),
                }
            }
            NetTransport::Udp => {
                let netem = cfg.netem.clone();
                match catch_unwind(AssertUnwindSafe(|| {
                    net_match_udp(&catalog, map, seed, cfg.net_ticks, leave_at, &netem)
                })) {
                    Ok(Ok((_, st))) => {
                        totals.net_matches += 1;
                        totals.udp_net_matches += 1;
                        totals.rejoins += 1;
                        totals.udp_dropped += st.dropped;
                        totals.udp_duplicated += st.duplicated;
                        totals.udp_reordered += st.reordered;
                        log_line(
                            &log,
                            &format!(
                                "soak: cycle {cycle} net-udp {} hash ok (netem sent={} dropped={} dup={} reordered={})",
                                map.map_id, st.sent, st.dropped, st.duplicated, st.reordered
                            ),
                        );
                    }
                    Ok(Err(e)) => crash(&mut totals, format!("cycle {cycle} net-udp {}: {e}", map.map_id)),
                    Err(_) => crash(&mut totals, format!("cycle {cycle} net-udp {}: panic", map.map_id)),
                }
            }
        }
        set_phase("idle");
        totals.cycles = cycle;
        let (rss, thr) = proc_status().unwrap_or((0, 0));
        log_line(
            &log,
            &format!(
                "soak: cycle {cycle} {} done in {:.1}s | t={:.0}m rss={} MiB fds={} threads={} crashes={}",
                map.map_id,
                tc.elapsed().as_secs_f64(),
                t0.elapsed().as_secs_f64() / 60.0,
                rss / 1024,
                open_fds(),
                thr,
                totals.crashes.len()
            ),
        );
    }
    shared.stop.store(true, Ordering::Relaxed);
    let _ = sampler.join();
    let _ = std::fs::remove_dir_all(&work);
    let samples = samples.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let drift = rss_drift(&samples, cfg.warmup.as_secs_f64(), cfg.window.as_secs_f64());
    Ok(SoakReport { totals, samples, drift, elapsed: t0.elapsed(), csv })
}

fn parse_duration(args: &[String]) -> Result<Duration, String> {
    let num = |flag: &str| -> Result<Option<f64>, String> {
        crate::flag_str(args, flag).map(|v| v.parse::<f64>().map_err(|_| format!("invalid {flag} '{v}'"))).transpose()
    };
    let secs = match (num("--hours")?, num("--minutes")?, num("--seconds")?) {
        (Some(h), _, _) => h * 3600.0,
        (None, Some(m), _) => m * 60.0,
        (None, None, Some(s)) => s,
        _ => 3600.0,
    };
    if !(secs.is_finite() && secs > 0.0) {
        return Err("soak duration must be positive".into());
    }
    Ok(Duration::from_secs_f64(secs))
}

/// `farust soak [GAME_DIR] [--hours H | --minutes M] [--out DIR] [--sample-secs S]
/// [--warmup-min M] [--window-min M] [--max-drift PCT] [--match-ticks N] [--net-ticks N]
/// [--seed S] [--maps A,B] [--net-transport tcp|udp|both] [--netem SPEC]`.
pub fn cmd_soak(args: &[String]) -> Result<(), String> {
    let duration = parse_duration(args)?;
    let game_dir =
        args.get(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let minutes = |flag: &str, default: f64| -> Result<Duration, String> {
        let m = crate::flag_str(args, flag)
            .map(|v| v.parse::<f64>().map_err(|_| format!("invalid {flag} '{v}'")))
            .transpose()?
            .unwrap_or(default);
        Ok(Duration::from_secs_f64(m.max(0.0) * 60.0))
    };
    // Warm-up: 30 min (or a tenth of a short run); windows: 30 min (capped to half the rest).
    let default_warm = (duration.as_secs_f64() / 60.0 / 10.0).min(30.0);
    let net_transport =
        crate::flag_str(args, "--net-transport").map(NetTransport::parse).transpose()?.unwrap_or_default();
    let netem = match crate::flag_str(args, "--netem") {
        Some(spec) => NetemConfig::parse(spec)?,
        None => default_soak_netem(),
    };
    let cfg = SoakConfig {
        game_dir,
        duration,
        out_dir: crate::flag_str(args, "--out").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("target/soak")),
        sample_every: Duration::from_secs(crate::flag_usize(args, "--sample-secs").unwrap_or(60).max(1) as u64),
        warmup: minutes("--warmup-min", default_warm)?,
        window: minutes("--window-min", 30.0)?,
        max_drift_pct: crate::flag_str(args, "--max-drift").and_then(|v| v.parse().ok()).unwrap_or(5.0),
        match_ticks: crate::flag_usize(args, "--match-ticks").unwrap_or(9000) as u64,
        net_ticks: crate::flag_usize(args, "--net-ticks").unwrap_or(1800) as u64,
        seed: crate::flag_str(args, "--seed").and_then(|v| v.parse().ok()).unwrap_or(0x50A4),
        maps: crate::flag_str(args, "--maps").map(|m| m.split(',').map(str::to_string).collect()).unwrap_or_default(),
        net_transport,
        netem,
    };
    let report = run_soak(&cfg)?;
    let t = &report.totals;
    println!(
        "soak: {:.2} h, {} cycles: {} AI 4v4 matches ({} ticks), {} saves loaded, {} replay seeks, {} net matches (tcp={} udp={}) with {} rejoins, {} crashes",
        report.elapsed.as_secs_f64() / 3600.0,
        t.cycles,
        t.matches,
        t.match_ticks,
        t.saves_loaded,
        t.seeks,
        t.net_matches,
        t.tcp_net_matches,
        t.udp_net_matches,
        t.rejoins,
        t.crashes.len()
    );
    if t.udp_net_matches > 0 {
        println!(
            "soak: udp netem totals: dropped={} duplicated={} reordered={}",
            t.udp_dropped, t.udp_duplicated, t.udp_reordered
        );
    }
    match &report.drift {
        Some(d) => println!(
            "soak: RSS baseline {} MiB -> final {} MiB (peak {} MiB): drift {:+.2}% over {} samples; fds {} -> {}; threads {} -> {}",
            d.baseline_kb / 1024,
            d.final_kb / 1024,
            d.peak_kb / 1024,
            d.drift_pct,
            d.samples,
            d.fds_first,
            d.fds_last,
            d.threads_first,
            d.threads_last
        ),
        None => println!("soak: too few samples after the warm-up for a drift verdict"),
    }
    println!("soak: samples in {}", report.csv.display());
    if report.passed(cfg.max_drift_pct) {
        println!("soak: PASS");
        Ok(())
    } else {
        Err(format!(
            "soak failed: {} crash(es), drift {}",
            t.crashes.len(),
            report.drift.map(|d| format!("{:+.2}%", d.drift_pct)).unwrap_or_else(|| "unknown".into())
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: f64, rss: u64) -> Sample {
        Sample { elapsed_s: t, rss_kb: rss, fds: 10, threads: 4 }
    }

    #[test]
    fn drift_compares_post_warmup_window_medians() {
        // Warm-up growth is ignored; a flat plateau is 0 % drift.
        let mut v: Vec<Sample> = (0..10).map(|i| s(i as f64 * 60.0, 1000 + i * 100)).collect();
        v.extend((10..100).map(|i| s(i as f64 * 60.0, 3000 + (i % 3))));
        let d = rss_drift(&v, 600.0, 1800.0).unwrap();
        assert_eq!(d.baseline_kb, 3001);
        assert!(d.drift_pct.abs() < 0.1, "{d:?}");
        // A steady leak shows up.
        let leak: Vec<Sample> = (0..100).map(|i| s(i as f64 * 60.0, 3000 + i * 10)).collect();
        let d = rss_drift(&leak, 600.0, 1800.0).unwrap();
        assert!(d.drift_pct > 15.0, "{d:?}");
        // Too short: no verdict.
        assert!(rss_drift(&v[..12], 600.0, 1800.0).is_none());
    }

    #[test]
    fn net_transport_parses_and_alternates() {
        assert_eq!(NetTransport::parse("tcp").unwrap(), NetTransport::Tcp);
        assert_eq!(NetTransport::parse("UDP").unwrap(), NetTransport::Udp);
        assert_eq!(NetTransport::parse("both").unwrap(), NetTransport::Both);
        assert!(NetTransport::parse("quic").is_err());
        assert_eq!(NetTransport::default(), NetTransport::Both);
        // Odd cycles TCP, even cycles UDP.
        assert_eq!(NetTransport::Both.for_cycle(1), NetTransport::Tcp);
        assert_eq!(NetTransport::Both.for_cycle(2), NetTransport::Udp);
        assert_eq!(NetTransport::Both.for_cycle(3), NetTransport::Tcp);
        assert_eq!(NetTransport::Tcp.for_cycle(2), NetTransport::Tcp);
        assert_eq!(NetTransport::Udp.for_cycle(1), NetTransport::Udp);
    }

    #[test]
    fn default_soak_netem_has_loss_and_reorder_on() {
        let n = default_soak_netem();
        assert!(n.is_active());
        assert!(n.loss_pct > 0.0, "{n:?}");
        assert!(n.reorder_window > 0, "{n:?}");
        assert!(n.dup_pct > 0.0, "{n:?}");
    }
}
