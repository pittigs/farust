//! Phase 113 exit check: `farust relay-bench` runs N concurrent headless 2-player lockstep
//! matches through **one relay node process**, and the same N matches connected directly,
//! and reports the turn latency the relay adds (p50 / p95 / p99 of the clients' per-turn
//! exchange time, relayed minus direct).
//!
//! Every match is a real lockstep match (`LockstepHost` / `LockstepClient` over the
//! invite-code path, `run_headless` with the scripted AI on the synthetic catalog, no FA data)
//! paced like a live game: host and client of a match exchange each turn at the same wall
//! clock deadline (`epoch + turn * turn_ms`, matches staggered over one turn), so a sample is
//! the network round trip through the path under test plus scheduling noise, not simulation
//! speed. The first [`WARMUP_TURNS`] turns are not counted. Both runs must end every match on
//! one hash per seed (the relay carries opaque bytes and never changes the match).
//!
//! By default the rendezvous and the relay node are separate child processes (this binary
//! with `rendezvous` / `relay`) on loopback; `--in-process` runs them as threads.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::{Duration, Instant};

use crate::net::{
    DEFAULT_INPUT_DELAY, Handshake, LockstepClient, LockstepCore, LockstepHost, TURN_TICKS, TurnBundle, TurnPacket,
    TurnTransport, run_headless,
};
use crate::pathfinding::PathGrid;
use crate::sim::SCALE;
use crate::skirmish::{ArmySetup, Skirmish};
use crate::{flag_str, flag_usize, has_flag};

/// Turns at the start of a match that are not counted (connection warm-up).
pub const WARMUP_TURNS: u64 = 10;
/// The Phase 113 exit: added client turn latency p95 below this.
pub const EXIT_ADDED_P95_MS: f64 = 5.0;

#[derive(Debug, Clone)]
pub struct BenchConfig {
    pub matches: usize,
    pub ticks: u64,
    pub turn: Duration,
}

/// One run (all matches direct, or all relayed).
#[derive(Debug, Clone, Default)]
pub struct RunStats {
    /// Clients' per-turn exchange times (ms), warm-up excluded.
    pub client_ms: Vec<f64>,
    /// Hosts' per-turn exchange times (ms), warm-up excluded.
    pub host_ms: Vec<f64>,
    /// Final hash per match (index = match), host and client agreed.
    pub hashes: Vec<u64>,
    /// Matches whose client connection went through a relay.
    pub relayed: usize,
    pub errors: Vec<String>,
    pub wall: Duration,
}

pub fn percentile(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s[((s.len() - 1) as f64 * p).round() as usize]
}

fn handshake(seed: u64, ticks: u64) -> Handshake {
    let setups = [(45, 45), (205, 205)]
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| ArmySetup {
            name: format!("ARMY_{}", i + 1),
            faction: i % 2,
            start: (x * SCALE, y * SCALE),
            team: i as u8,
        })
        .collect();
    Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: "RELAYBENCH".into(),
        seed,
        setups,
        player_count: 2,
        turn_ticks: TURN_TICKS,
        input_delay: DEFAULT_INPUT_DELAY,
        tick_limit: ticks,
        assigned_army: 0,
        observers: 0,
        join_turn: 0,
        mods: Vec::new(),
        mission: None,
        factions: Vec::new(),
        map_hash: 0,
        map_dir: None,
        options: crate::skirmish::GameOptions::default(),
        game_mode: None,
    }
}

fn world(hs: &Handshake) -> Result<Skirmish, String> {
    let grid = PathGrid::new(64, 64, 4 * SCALE);
    let mass = hs.setups.iter().map(|s| (s.start.0 - 5 * SCALE, s.start.1 - 5 * SCALE)).collect();
    Skirmish::new(crate::coach::suite::synthetic_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, &hs.setups, hs.seed)
}

/// Exchanges each turn at `epoch + turn * period` and records how long the exchange took.
struct Paced<T> {
    inner: T,
    epoch: Instant,
    period: Duration,
    samples: Vec<(u64, f64)>,
}

impl<T: TurnTransport> TurnTransport for Paced<T> {
    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
        let due = self.epoch + self.period * pkt.turn.min(u32::MAX as u64) as u32;
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
        let turn = pkt.turn;
        let t0 = Instant::now();
        let b = self.inner.exchange(pkt);
        self.samples.push((turn, t0.elapsed().as_secs_f64() * 1000.0));
        b
    }
}

/// Shared start signal: peers count themselves ready, the runner publishes the epoch.
struct Start {
    ready: AtomicUsize,
    epoch: OnceLock<Instant>,
}

impl Start {
    fn wait_epoch(&self) -> Result<Instant, String> {
        let t0 = Instant::now();
        loop {
            if let Some(e) = self.epoch.get() {
                return Ok(*e);
            }
            if t0.elapsed() > Duration::from_secs(180) {
                return Err("start signal never came".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

type PeerResult = Result<(u64, Vec<(u64, f64)>, bool), String>;

/// Runs `cfg.matches` concurrent matches registered on `rv`; clients connect directly or
/// (`force_relay`) through the relay.
pub fn run_matches(rv: &str, cfg: &BenchConfig, force_relay: bool, seed_base: u64) -> RunStats {
    let n = cfg.matches;
    let start = Arc::new(Start { ready: AtomicUsize::new(0), epoch: OnceLock::new() });
    let t0 = Instant::now();
    let mut joins: Vec<(std::thread::JoinHandle<PeerResult>, std::thread::JoinHandle<PeerResult>)> = Vec::new();
    for i in 0..n {
        let hs = handshake(seed_base + i as u64, cfg.ticks);
        let stagger = cfg.turn * i as u32 / n.max(1) as u32;
        let period = cfg.turn;
        let (code_tx, code_rx) = mpsc::channel::<String>();
        let (rv_h, st_h, hs_h) = (rv.to_string(), start.clone(), hs.clone());
        let host = std::thread::spawn(move || -> PeerResult {
            let mut on_code = |c: &str| {
                let _ = code_tx.send(c.to_string());
                Ok(())
            };
            let (host, _, _) = LockstepHost::bind_players_with_code_opts(
                "127.0.0.1:0",
                &rv_h,
                &hs_h,
                &mut on_code,
                Some(Duration::from_secs(90)),
                |_, _, _| {},
            )?;
            st_h.ready.fetch_add(1, Ordering::SeqCst);
            let epoch = st_h.wait_epoch()? + stagger;
            let mut w = world(&hs_h)?;
            let mut core = LockstepCore::from_handshake(&w, &hs_h);
            let mut t = Paced { inner: host, epoch, period, samples: Vec::new() };
            let h = run_headless(&mut t, &mut core, &mut w, hs_h.tick_limit)?;
            Ok((h, t.samples, false))
        });
        let (rv_c, st_c) = (rv.to_string(), start.clone());
        let client = std::thread::spawn(move || -> PeerResult {
            let code =
                code_rx.recv_timeout(Duration::from_secs(60)).map_err(|_| "host never registered".to_string())?;
            // SEB-138: an invite code relays by default, so the direct arm asks for the direct path.
            let pref =
                if force_relay { crate::rendezvous::PathPref::Relay } else { crate::rendezvous::PathPref::Direct };
            let (c, chs, via) = LockstepClient::connect_code_retry_pref(&rv_c, &code, pref, Duration::from_secs(60))?;
            if via.is_relayed() != force_relay {
                return Err(format!("client connected via {} (wanted relay={force_relay})", via.label()));
            }
            st_c.ready.fetch_add(1, Ordering::SeqCst);
            let epoch = st_c.wait_epoch()? + stagger;
            let mut w = world(&chs)?;
            let mut core = LockstepCore::from_handshake(&w, &chs);
            let mut t = Paced { inner: c, epoch, period, samples: Vec::new() };
            let h = run_headless(&mut t, &mut core, &mut w, chs.tick_limit)?;
            Ok((h, t.samples, via.is_relayed()))
        });
        joins.push((host, client));
    }
    // Everyone connected (or 120 s passed): start all matches 300 ms from now.
    let wait0 = Instant::now();
    while start.ready.load(Ordering::SeqCst) < 2 * n && wait0.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = start.epoch.set(Instant::now() + Duration::from_millis(300));
    let mut out = RunStats { hashes: vec![0; n], ..RunStats::default() };
    let keep = |s: Vec<(u64, f64)>| s.into_iter().filter(|(t, _)| *t >= WARMUP_TURNS).map(|(_, ms)| ms);
    for (i, (h, c)) in joins.into_iter().enumerate() {
        let h = h.join().unwrap_or_else(|_| Err("host thread panicked".into()));
        let c = c.join().unwrap_or_else(|_| Err("client thread panicked".into()));
        match (h, c) {
            (Ok((hh, hs, _)), Ok((ch, cs, relayed))) => {
                if hh != ch {
                    out.errors.push(format!("match {i}: host hash {hh:016x} != client hash {ch:016x}"));
                }
                out.hashes[i] = hh;
                out.relayed += relayed as usize;
                out.host_ms.extend(keep(hs));
                out.client_ms.extend(keep(cs));
            }
            (h, c) => out.errors.push(format!("match {i}: host {:?} / client {:?}", h.err(), c.err())),
        }
    }
    out.wall = t0.elapsed();
    out
}

/// Kills the child servers when the bench ends (also on error).
struct Children(Vec<Child>);

impl Drop for Children {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn free_port() -> Result<u16, String> {
    let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("free port: {e}"))?;
    l.local_addr().map(|a| a.port()).map_err(|e| format!("free port: {e}"))
}

fn wait_healthy(addr: &str, what: &str) -> Result<(), String> {
    let t0 = Instant::now();
    loop {
        match crate::rendezvous::http_get(addr, "/healthz", Duration::from_secs(1)) {
            Ok(_) => return Ok(()),
            Err(e) if t0.elapsed() > Duration::from_secs(20) => {
                return Err(format!("{what} never became healthy: {e}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Reads one unlabelled series from Prometheus text.
pub fn metric(text: &str, name: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix(' ')).and_then(|v| v.trim().parse().ok()))
}

pub fn cmd_relay_bench(args: &[String]) -> Result<(), String> {
    let cfg = BenchConfig {
        matches: flag_usize(args, "--matches").unwrap_or(50).clamp(1, 500),
        ticks: flag_usize(args, "--ticks").unwrap_or(900).clamp(90, 100_000) as u64,
        turn: Duration::from_millis(flag_usize(args, "--turn-ms").unwrap_or(100).clamp(10, 2000) as u64),
    };
    let dir = std::env::temp_dir().join(format!("farust_relay_bench_{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let key = format!("{:016x}{:016x}", crate::rendezvous::generate_token(), crate::rendezvous::generate_token());
    let (rv_port, relay_port, m_rv, m_relay) = (free_port()?, free_port()?, free_port()?, free_port()?);
    let mut rv = format!("127.0.0.1:{rv_port}");
    let (relay_metrics, _children, _inproc) = if let Some(ext) = flag_str(args, "--rendezvous") {
        // Servers already running elsewhere (e.g. the Compose stack in CI): the relay node's
        // metrics endpoint is needed to prove the tunnels went through it.
        rv = ext.to_string();
        let m = flag_str(args, "--relay-metrics").ok_or("--rendezvous needs --relay-metrics HOST:PORT")?;
        wait_healthy(m, "relay node")?;
        let (info, _) = crate::rendezvous::query_server_info(&rv, Duration::from_secs(5))?;
        if info.relay_nodes == 0 {
            return Err(format!("{rv} has no relay node registered"));
        }
        println!("relay-bench: external rendezvous {rv} ({}), {} relay node(s)", info.name, info.relay_nodes);
        (m.to_string(), Children(Vec::new()), None)
    } else if has_flag(args, "--in-process") {
        let opts = crate::rendezvous::ServerOptions {
            relay_key: Some(key.clone()),
            lobbies_per_ip_per_min: Some(10_000),
            ..Default::default()
        };
        let srv = crate::rendezvous::RendezvousServer::bind_with_options(
            &rv,
            crate::rendezvous::ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
            crate::rendezvous::MatchmakingConfig { ratings_dir: dir.join("ratings"), ..Default::default() },
            crate::rendezvous::ModStoreConfig { dir: dir.join("mods"), ..Default::default() },
            opts,
        )?;
        let node = crate::rendezvous::RelayNode::start(crate::rendezvous::RelayNodeConfig {
            bind: format!("127.0.0.1:{relay_port}"),
            rendezvous: rv.clone(),
            public_addr: Some(format!("127.0.0.1:{relay_port}")),
            key: key.clone(),
            capacity: 1000,
            tunnel_idle_secs: 0,
            tunnel_max_mb: 0,
        })?;
        let stats = node.stats();
        let m = crate::rendezvous::MetricsServer::start(
            &format!("127.0.0.1:{m_relay}"),
            Arc::new(move || crate::rendezvous::relay_metrics_text(&stats, 1000)),
            Arc::new(|| true),
        )?;
        let t0 = Instant::now();
        while srv.server_info().relay_nodes == 0 {
            if t0.elapsed() > Duration::from_secs(10) {
                return Err("relay node never registered".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        (format!("127.0.0.1:{m_relay}"), Children(Vec::new()), Some((srv, node, m)))
    } else {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let key_file = dir.join("relay.key");
        std::fs::write(&key_file, &key).map_err(|e| format!("{}: {e}", key_file.display()))?;
        let log = |name: &str| -> Result<Stdio, String> {
            std::fs::File::create(dir.join(name)).map(Stdio::from).map_err(|e| format!("{name}: {e}"))
        };
        let kf = key_file.to_string_lossy().to_string();
        let mut children = Children(Vec::new());
        let rv_child = Command::new(&exe)
            .args(["rendezvous", &rv, "--data-dir"])
            .arg(dir.join("data"))
            .args(["--relay-key-file", &kf, "--metrics", &format!("127.0.0.1:{m_rv}")])
            .args(["--lobbies-per-ip-per-min", "10000", "--name", "relay-bench"])
            .stdout(log("rendezvous.out")?)
            .stderr(log("rendezvous.err")?)
            .spawn()
            .map_err(|e| format!("spawn rendezvous: {e}"))?;
        children.0.push(rv_child);
        wait_healthy(&format!("127.0.0.1:{m_rv}"), "rendezvous")?;
        let relay_child = Command::new(&exe)
            .args(["relay", "--rendezvous", &rv, "--bind", &format!("127.0.0.1:{relay_port}")])
            .args(["--public-addr", &format!("127.0.0.1:{relay_port}"), "--relay-key-file", &kf])
            .args(["--capacity", "1000", "--metrics", &format!("127.0.0.1:{m_relay}")])
            .stdout(log("relay.out")?)
            .stderr(log("relay.err")?)
            .spawn()
            .map_err(|e| format!("spawn relay: {e}"))?;
        let relay_pid = relay_child.id();
        children.0.push(relay_child);
        // The relay node is healthy once it is registered with the rendezvous.
        wait_healthy(&format!("127.0.0.1:{m_relay}"), "relay node")?;
        println!("relay-bench: rendezvous and relay node (pid {relay_pid}) running as separate processes");
        (format!("127.0.0.1:{m_relay}"), children, None)
    };
    println!(
        "relay-bench: {} concurrent 2-player headless matches, {} ticks ({} turns at {} ms/turn), warm-up {WARMUP_TURNS} turns",
        cfg.matches,
        cfg.ticks,
        cfg.ticks / TURN_TICKS,
        cfg.turn.as_millis()
    );
    let before = crate::rendezvous::http_get(&relay_metrics, "/metrics", Duration::from_secs(2))?;
    let direct = run_matches(&rv, &cfg, false, 11_300);
    println!("direct  : {}", summarize(&direct));
    let relayed = run_matches(&rv, &cfg, true, 11_300);
    println!("relayed : {}", summarize(&relayed));
    let after = crate::rendezvous::http_get(&relay_metrics, "/metrics", Duration::from_secs(2))?;
    let tunnels = metric(&after, "farust_relay_tunnels_total").unwrap_or(0)
        - metric(&before, "farust_relay_tunnels_total").unwrap_or(0);
    let bytes = metric(&after, "farust_relay_bytes_total").unwrap_or(0)
        - metric(&before, "farust_relay_bytes_total").unwrap_or(0);
    let added = |p: f64| percentile(&relayed.client_ms, p) - percentile(&direct.client_ms, p);
    println!(
        "added by the relay (client turn latency): p50 {:+.3} ms, p95 {:+.3} ms, p99 {:+.3} ms",
        added(0.5),
        added(0.95),
        added(0.99)
    );
    println!("relay node: {tunnels} tunnels carried, {bytes} bytes forwarded during the relayed run");
    let mut problems: Vec<String> = direct.errors.iter().chain(&relayed.errors).cloned().collect();
    if relayed.relayed != cfg.matches {
        problems.push(format!("only {}/{} clients were relayed", relayed.relayed, cfg.matches));
    }
    if tunnels < cfg.matches as u64 {
        problems.push(format!("the relay node carried {tunnels} tunnels, expected {}", cfg.matches));
    }
    let same = direct.hashes.iter().zip(&relayed.hashes).filter(|(a, b)| a == b && **a != 0).count();
    if same != cfg.matches {
        problems.push(format!("{same}/{} matches ended on the same hash direct and relayed", cfg.matches));
    } else {
        println!("determinism: all {} matches ended on the same hash direct and relayed", cfg.matches);
    }
    let pass = problems.is_empty() && added(0.95) < EXIT_ADDED_P95_MS;
    if let Some(path) = flag_str(args, "--json") {
        let json = format!(
            "{{\"matches\":{},\"ticks\":{},\"turn_ms\":{},\"direct\":{},\"relayed\":{},\"added_p50_ms\":{:.3},\"added_p95_ms\":{:.3},\"added_p99_ms\":{:.3},\"relay_tunnels\":{tunnels},\"relay_bytes\":{bytes},\"pass\":{pass}}}\n",
            cfg.matches,
            cfg.ticks,
            cfg.turn.as_millis(),
            json_run(&direct),
            json_run(&relayed),
            added(0.5),
            added(0.95),
            added(0.99)
        );
        std::fs::File::create(PathBuf::from(path))
            .and_then(|mut f| f.write_all(json.as_bytes()))
            .map_err(|e| format!("{path}: {e}"))?;
    }
    let _ = std::fs::remove_dir_all(&dir);
    if !problems.is_empty() {
        return Err(format!("relay-bench failed: {}", problems.join("; ")));
    }
    if !pass {
        return Err(format!("relay-bench: added p95 {:.3} ms >= {EXIT_ADDED_P95_MS} ms (exit not met)", added(0.95)));
    }
    println!("PASS: added p95 {:.3} ms < {EXIT_ADDED_P95_MS} ms", added(0.95));
    Ok(())
}

fn summarize(r: &RunStats) -> String {
    format!(
        "{} samples, client turn latency p50 {:.3} / p95 {:.3} / p99 {:.3} ms, host p50 {:.3} / p95 {:.3} ms, relayed {}, errors {}, wall {:.1} s",
        r.client_ms.len(),
        percentile(&r.client_ms, 0.5),
        percentile(&r.client_ms, 0.95),
        percentile(&r.client_ms, 0.99),
        percentile(&r.host_ms, 0.5),
        percentile(&r.host_ms, 0.95),
        r.relayed,
        r.errors.len(),
        r.wall.as_secs_f64()
    )
}

fn json_run(r: &RunStats) -> String {
    format!(
        "{{\"samples\":{},\"client_p50_ms\":{:.3},\"client_p95_ms\":{:.3},\"client_p99_ms\":{:.3},\"host_p50_ms\":{:.3},\"host_p95_ms\":{:.3},\"relayed\":{},\"errors\":{}}}",
        r.client_ms.len(),
        percentile(&r.client_ms, 0.5),
        percentile(&r.client_ms, 0.95),
        percentile(&r.client_ms, 0.99),
        percentile(&r.host_ms, 0.5),
        percentile(&r.host_ms, 0.95),
        r.relayed,
        r.errors.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentile_and_metric_parsing() {
        assert_eq!(percentile(&[3.0, 1.0, 2.0], 0.5), 2.0);
        assert!(percentile(&[], 0.5).is_nan());
        let t = "# HELP farust_relay_tunnels_total x\n# TYPE farust_relay_tunnels_total counter\nfarust_relay_tunnels_total 42\nfarust_relay_tunnels_total_x 1\n";
        assert_eq!(metric(t, "farust_relay_tunnels_total"), Some(42));
        assert_eq!(metric(t, "farust_nope"), None);
    }

    /// Phase 113 (small loopback version of the exit check; the 50-match run is
    /// `farust relay-bench`): concurrent headless matches through one in-process relay node
    /// end on the same hash as the same matches connected directly, every client is relayed
    /// by the node (not the rendezvous), and the node's counters see every tunnel.
    #[test]
    fn headless_matches_through_a_relay_node_match_the_direct_hashes() {
        let dir = std::env::temp_dir().join(format!("farust_relay_bench_test_{}", std::process::id()));
        let key = "test-relay-key-0123456789".to_string();
        let opts = crate::rendezvous::ServerOptions {
            relay_key: Some(key.clone()),
            lobbies_per_ip_per_min: Some(1000),
            ..Default::default()
        };
        let srv = crate::rendezvous::RendezvousServer::bind_with_options(
            "127.0.0.1:0",
            crate::rendezvous::ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
            crate::rendezvous::MatchmakingConfig { ratings_dir: dir.join("ratings"), ..Default::default() },
            crate::rendezvous::ModStoreConfig { dir: dir.join("mods"), ..Default::default() },
            opts,
        )
        .unwrap();
        let rv = srv.local_addr().to_string();
        let mut node = crate::rendezvous::RelayNode::start(crate::rendezvous::RelayNodeConfig {
            bind: "127.0.0.1:0".into(),
            rendezvous: rv.clone(),
            public_addr: None,
            key,
            capacity: 64,
            tunnel_idle_secs: 0,
            tunnel_max_mb: 0,
        })
        .unwrap();
        let t0 = Instant::now();
        while srv.server_info().relay_nodes == 0 {
            assert!(t0.elapsed() < Duration::from_secs(10), "relay node never registered");
            std::thread::sleep(Duration::from_millis(10));
        }
        let cfg = BenchConfig { matches: 6, ticks: 150, turn: Duration::from_millis(30) };
        let direct = run_matches(&rv, &cfg, false, 500);
        assert!(direct.errors.is_empty(), "{:?}", direct.errors);
        let relayed = run_matches(&rv, &cfg, true, 500);
        assert!(relayed.errors.is_empty(), "{:?}", relayed.errors);
        assert_eq!(relayed.relayed, 6);
        assert_eq!(direct.hashes, relayed.hashes, "the relay must not change any match");
        let stats = node.stats();
        assert_eq!(stats.tunnels_total.load(Ordering::Relaxed), 6, "every tunnel went through the node");
        assert!(stats.bytes_total.load(Ordering::Relaxed) > 6 * 1000);
        let m = crate::rendezvous::relay_metrics_text(&stats, 64);
        assert_eq!(metric(&m, "farust_relay_tunnels_total"), Some(6));
        eprintln!("phase 113 relay test: direct {} | relayed {}", summarize(&direct), summarize(&relayed));
        node.shutdown();
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
