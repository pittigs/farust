//! Phase 200: `farust net-ping-check` — the multiplayer status line's numbers measured
//! headless on loopback, without a window or game data.
//!
//! Every peer runs the interactive pacing of [`NetPlay`](super::NetPlay): the transport sits
//! on an [`AsyncLockstepBridge`] worker, the first `input_delay` turns are primed, and the
//! peer executes turn `k` on its own clock (`epoch + offset + k * turn`, polled once per
//! frame) when that turn's bundle is there, submitting turn `k + input_delay` as it does. A
//! peer may start its clock later (`--slow-peer-ms`, like a second game started a moment
//! after the first). The report shows, per peer, the real round trip ([`PingBoard`]) next
//! to the old `PING` (submit → bundle, now `TURN`), and splits the old value into the wait
//! for the other peers' packets (measured from the submit times on the shared clock) and the
//! rest (network, scheduling).
//!
//! Links: direct TCP, UDP (reliable channel) and TCP through an in-process rendezvous relay
//! node. `--netem delay=D` adds a one-way delay of `D` ms in each direction: the UDP
//! emulator on both ends, a byte-delaying proxy in front of the host for TCP.

use super::*;

/// Which link the check runs over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckLink {
    Tcp,
    Udp,
    Relay,
}

impl CheckLink {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "tcp" | "direct" => Ok(Self::Tcp),
            "udp" => Ok(Self::Udp),
            "relay" => Ok(Self::Relay),
            o => Err(format!("unknown link '{o}' (tcp, udp, relay)")),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Relay => "relay",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CheckConfig {
    pub link: CheckLink,
    /// Human peers (host + clients), 2..=8.
    pub players: usize,
    pub turn: Duration,
    pub turns: u64,
    /// One-way delay added in each direction (ms).
    pub delay_ms: u64,
    /// The last client starts its turn clock this much later.
    pub slow_peer_ms: u64,
    /// Frame interval of the polling loop (the game checks for bundles once per frame).
    pub frame: Duration,
}

impl Default for CheckConfig {
    fn default() -> Self {
        Self {
            link: CheckLink::Tcp,
            players: 2,
            turn: Duration::from_millis(300),
            turns: 30,
            delay_ms: 0,
            slow_peer_ms: 0,
            frame: Duration::from_millis(16),
        }
    }
}

/// What one peer measured.
#[derive(Debug, Clone, Default)]
pub struct PeerReport {
    pub army: ArmyId,
    /// The status line's `PING`: worst round trip to another player (ms).
    pub ping_ms: Option<f64>,
    /// Round trip per other player (ms).
    pub players: Vec<(ArmyId, f64)>,
    /// Old `PING` / new `TURN`: submit → bundle, mean over the counted turns (ms).
    pub turn_ms: f64,
    /// Of that, the mean wait until the last other peer had submitted the same turn (ms).
    pub wait_ms: f64,
    /// Turns this peer stalled on a missing bundle.
    pub stalls: u64,
}

impl PeerReport {
    pub fn line(&self) -> String {
        let per: Vec<String> = self.players.iter().map(|(a, ms)| format!("A{a} {ms:.2}")).collect();
        format!(
            "army {}: ping {} (per player ms: {}) | old PING = TURN {:.1} ms = wait for other peers {:.1} ms + network/scheduling {:.1} ms | stalls {}",
            self.army,
            self.ping_ms.map_or("--".to_string(), |v| format!("{v:.2} ms")),
            if per.is_empty() { "-".to_string() } else { per.join(", ") },
            self.turn_ms,
            self.wait_ms,
            (self.turn_ms - self.wait_ms).max(0.0),
            self.stalls
        )
    }
}

fn handshake(players: usize, turns: u64) -> Handshake {
    let setups = (0..players)
        .map(|i| crate::skirmish::ArmySetup {
            name: format!("ARMY_{}", i + 1),
            faction: i % 4,
            start: ((40 + 20 * i as i64) * crate::sim::SCALE, 64 * crate::sim::SCALE),
            team: i as u8,
        })
        .collect();
    Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: "PINGCHECK".into(),
        seed: 200,
        setups,
        player_count: players,
        turn_ticks: TURN_TICKS,
        input_delay: DEFAULT_INPUT_DELAY,
        tick_limit: turns * TURN_TICKS,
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

// ---------------------------------------------------------------------------
// TCP delay proxy (one-way delay per direction)
// ---------------------------------------------------------------------------

/// Forwards every connection to `target`, holding each chunk `delay` in each direction.
pub struct DelayProxy {
    addr: SocketAddr,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl DelayProxy {
    pub fn start(target: SocketAddr, delay: Duration) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("delay proxy: {e}"))?;
        let addr = listener.local_addr().map_err(|e| format!("delay proxy: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| format!("delay proxy: {e}"))?;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let st = stop.clone();
        std::thread::spawn(move || {
            while !st.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((down, _)) => {
                        let _ = down.set_nonblocking(false);
                        let Ok(up) = TcpStream::connect(target) else { continue };
                        let _ = up.set_nodelay(true);
                        let _ = down.set_nodelay(true);
                        for (r, w) in [(down.try_clone(), up.try_clone()), (up.try_clone(), down.try_clone())] {
                            if let (Ok(r), Ok(w)) = (r, w) {
                                Self::pump(r, w, delay);
                            }
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Ok(Self { addr, stop })
    }

    fn pump(mut r: TcpStream, mut w: TcpStream, delay: Duration) {
        let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match r.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if tx.send((Instant::now() + delay, buf[..n].to_vec())).is_err() {
                            return;
                        }
                    }
                }
            }
        });
        std::thread::spawn(move || {
            while let Ok((due, chunk)) = rx.recv() {
                let now = Instant::now();
                if due > now {
                    std::thread::sleep(due - now);
                }
                if w.write_all(&chunk).is_err() {
                    break;
                }
            }
            let _ = w.shutdown(Shutdown::Both);
        });
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for DelayProxy {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------------------
// In-process rendezvous + relay node
// ---------------------------------------------------------------------------

struct LocalRelay {
    rv: String,
    _srv: crate::rendezvous::RendezvousServer,
    node: crate::rendezvous::RelayNode,
    dir: PathBuf,
}

impl LocalRelay {
    fn start() -> Result<Self, String> {
        let dir = std::env::temp_dir().join(format!(
            "farust_ping_check_{}_{}",
            std::process::id(),
            crate::rendezvous::generate_token()
        ));
        let key = format!("{:016x}{:016x}", crate::rendezvous::generate_token(), crate::rendezvous::generate_token());
        let opts = crate::rendezvous::ServerOptions {
            relay_key: Some(key.clone()),
            lobbies_per_ip_per_min: Some(10_000),
            ..Default::default()
        };
        let srv = crate::rendezvous::RendezvousServer::bind_with_options(
            "127.0.0.1:0",
            crate::rendezvous::ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
            crate::rendezvous::MatchmakingConfig { ratings_dir: dir.join("ratings"), ..Default::default() },
            crate::rendezvous::ModStoreConfig { dir: dir.join("mods"), ..Default::default() },
            opts,
        )?;
        let rv = srv.local_addr().to_string();
        let node = crate::rendezvous::RelayNode::start(crate::rendezvous::RelayNodeConfig {
            bind: "127.0.0.1:0".into(),
            rendezvous: rv.clone(),
            public_addr: None,
            key,
            capacity: 64,
            tunnel_idle_secs: 0,
            tunnel_max_mb: 0,
        })?;
        let t0 = Instant::now();
        while srv.server_info().relay_nodes == 0 {
            if t0.elapsed() > Duration::from_secs(10) {
                return Err("relay node never registered".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Self { rv, _srv: srv, node, dir })
    }
}

impl Drop for LocalRelay {
    fn drop(&mut self) {
        self.node.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

// ---------------------------------------------------------------------------
// The paced peers
// ---------------------------------------------------------------------------

/// Shared submit times: `submits[turn][army]`.
type Submits = Arc<Mutex<BTreeMap<u64, BTreeMap<ArmyId, Instant>>>>;

struct PeerRun {
    army: ArmyId,
    pings: Option<PingBoard>,
    /// `(turn, submit → bundle)`.
    turn_times: Vec<(u64, Duration)>,
    stalls: u64,
}

/// Plays `cfg.turns` turns paced like an interactive peer (see the module docs).
fn run_peer(
    transport: Box<dyn TurnTransport>,
    army: ArmyId,
    cfg: &CheckConfig,
    epoch: Instant,
    submits: &Submits,
) -> Result<PeerRun, String> {
    let pings = transport.ping_board();
    let bridge = AsyncLockstepBridge::spawn(transport);
    let delay = DEFAULT_INPUT_DELAY;
    // Lag-injection runs fast-forward after a stall instead of restarting the clock (below).
    let catch_up = cfg.slow_peer_ms > 0;
    let submit = |turn: u64| -> Result<(), String> {
        if let Ok(mut s) = submits.lock() {
            s.entry(turn).or_default().insert(army, Instant::now());
        }
        bridge.submit(TurnPacket { turn, hash: 0, commands: Vec::new(), controls: Vec::new() })
    };
    let mut have: BTreeMap<u64, ()> = BTreeMap::new();
    let mut turn_times = Vec::new();
    let mut exec = 0u64;
    let mut due = epoch;
    let mut stalls = 0u64;
    let mut stalled = false;
    // Primed turns go out when the peer's clock starts.
    let now = Instant::now();
    if epoch > now {
        std::thread::sleep(epoch - now);
    }
    for t in 0..delay.min(cfg.turns) {
        submit(t)?;
    }
    let deadline = Instant::now() + cfg.turn * (cfg.turns as u32 + 40) + Duration::from_secs(20);
    while exec < cfg.turns {
        if Instant::now() > deadline {
            return Err(format!("army {army} stuck at turn {exec}"));
        }
        // One frame: take every bundle that arrived.
        match bridge.recv_timeout(cfg.frame) {
            Some(Ok((b, took))) => {
                turn_times.push((b.turn, took));
                have.insert(b.turn, ());
                while let Some(Ok((b, took))) = bridge.try_recv() {
                    turn_times.push((b.turn, took));
                    have.insert(b.turn, ());
                }
            }
            Some(Err(e)) => return Err(format!("army {army}: {e}")),
            None => {}
        }
        let now = Instant::now();
        while exec < cfg.turns && now >= due {
            if !have.contains_key(&exec) {
                if !stalled {
                    stalls += 1;
                    stalled = true;
                }
                break;
            }
            stalled = false;
            if exec + delay < cfg.turns {
                submit(exec + delay)?;
            }
            exec += 1;
            // After a stall the clock restarts from now (the game does not fast-forward) —
            // except on lag-injection runs, where the injected phase is the measurement: a
            // restart there lands the clocks together and erases the lag for good (SEB-123),
            // while fast-forwarding keeps the 250 ms phase and the lag self-heals.
            due = if !catch_up && now > due + cfg.turn { now + cfg.turn } else { due + cfg.turn };
        }
    }
    Ok(PeerRun { army, pings, turn_times, stalls })
}

fn mean(v: impl Iterator<Item = f64>) -> f64 {
    let (s, n) = v.fold((0.0, 0u32), |(s, n), x| (s + x, n + 1));
    if n == 0 { 0.0 } else { s / n as f64 }
}

/// Runs the check and returns one report per peer (host first).
pub fn run_check(cfg: &CheckConfig) -> Result<Vec<PeerReport>, String> {
    if !(2..=8).contains(&cfg.players) {
        return Err(format!("players {} out of range 2..=8", cfg.players));
    }
    let hs = handshake(cfg.players, cfg.turns);
    let delay = Duration::from_millis(cfg.delay_ms);
    let netem = NetemConfig { delay_ms: cfg.delay_ms, ..NetemConfig::default() };
    let submits: Submits = Arc::default();
    let start_at: Arc<std::sync::OnceLock<Instant>> = Arc::default();
    let (addr_tx, addr_rx) = mpsc::channel::<String>();
    let relay = if cfg.link == CheckLink::Relay { Some(LocalRelay::start()?) } else { None };
    let rv = relay.as_ref().map(|r| r.rv.clone()).unwrap_or_default();

    let host = {
        let (hs, cfg, submits, start_at, rv, netem) =
            (hs.clone(), cfg.clone(), submits.clone(), start_at.clone(), rv.clone(), netem.clone());
        std::thread::spawn(move || -> Result<PeerRun, String> {
            let mut proxy = None;
            let host: LockstepHost = match cfg.link {
                CheckLink::Tcp => {
                    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("bind: {e}"))?;
                    let target = listener.local_addr().map_err(|e| e.to_string())?;
                    proxy = if delay.is_zero() { None } else { Some(DelayProxy::start(target, delay)?) };
                    let _ = addr_tx.send(proxy.as_ref().map_or(target, DelayProxy::addr).to_string());
                    LockstepHost::accept_players_with_mods(listener, &hs, &[], &mut |_, _| {})?
                }
                CheckLink::Udp => {
                    let mux = UdpMux::bind("127.0.0.1:0", netem)?;
                    let _ = addr_tx.send(mux.local_addr().to_string());
                    LockstepHost::accept_players_udp(mux, &hs, &mut |_, _| {})?
                }
                CheckLink::Relay => {
                    let mut on_code = |c: &str| {
                        let _ = addr_tx.send(c.to_string());
                        Ok(())
                    };
                    LockstepHost::bind_players_with_code_opts(
                        "127.0.0.1:0",
                        &rv,
                        &hs,
                        &mut on_code,
                        Some(Duration::from_secs(60)),
                        |_, _, _| {},
                    )?
                    .0
                }
            };
            let epoch = wait_start(&start_at)?;
            let run = run_peer(Box::new(host), HOST_ARMY, &cfg, epoch, &submits);
            drop(proxy);
            run
        })
    };
    let target = addr_rx.recv_timeout(Duration::from_secs(30)).map_err(|_| "host never came up".to_string())?;
    let (ready_tx, ready_rx) = mpsc::channel::<()>();
    let clients: Vec<_> = (1..cfg.players)
        .map(|k| {
            let (cfg, submits, start_at, rv, netem, target, ready_tx) = (
                cfg.clone(),
                submits.clone(),
                start_at.clone(),
                rv.clone(),
                netem.clone(),
                target.clone(),
                ready_tx.clone(),
            );
            std::thread::spawn(move || -> Result<PeerRun, String> {
                let timeout = Duration::from_secs(30);
                let (client, hs) = match cfg.link {
                    CheckLink::Tcp => LockstepClient::connect_with_mods(&target, &[], &std::env::temp_dir())
                        .map(|(c, h, _)| (c, h))?,
                    CheckLink::Udp => LockstepClient::connect_udp_retry(&target, netem, timeout)?,
                    CheckLink::Relay => {
                        let (c, h, via) = LockstepClient::connect_code_retry(&rv, &target, true, timeout)?;
                        if !via.is_relayed() {
                            return Err(format!("client connected via {} (wanted the relay)", via.label()));
                        }
                        (c, h)
                    }
                };
                let _ = ready_tx.send(());
                let slow = if k == cfg.players - 1 { Duration::from_millis(cfg.slow_peer_ms) } else { Duration::ZERO };
                let epoch = wait_start(&start_at)? + slow;
                run_peer(Box::new(client), hs.assigned_army, &cfg, epoch, &submits)
            })
        })
        .collect();
    drop(ready_tx);
    for _ in 1..cfg.players {
        ready_rx.recv_timeout(Duration::from_secs(60)).map_err(|_| "a client never connected".to_string())?;
    }
    let _ = start_at.set(Instant::now() + Duration::from_millis(200));
    let mut runs = vec![host.join().map_err(|_| "host thread panicked".to_string())??];
    for c in clients {
        runs.push(c.join().map_err(|_| "client thread panicked".to_string())??);
    }
    let submits = submits.lock().map(|s| s.clone()).unwrap_or_default();
    let skip = 4; // warm-up turns (connection set-up, first pings)
    Ok(runs
        .into_iter()
        .map(|r| {
            let counted: Vec<&(u64, Duration)> = r.turn_times.iter().filter(|(t, _)| *t >= skip).collect();
            let turn_ms = mean(counted.iter().map(|(_, d)| d.as_secs_f64() * 1000.0));
            let wait_ms = mean(counted.iter().filter_map(|(t, _)| {
                let s = submits.get(t)?;
                let mine = *s.get(&r.army)?;
                let last = s.values().max()?;
                Some(last.saturating_duration_since(mine).as_secs_f64() * 1000.0)
            }));
            let players: Vec<(ArmyId, f64)> = r
                .pings
                .as_ref()
                .map(|b| b.player_pings(r.army, cfg.players).into_iter().map(|(a, x)| (a, x.srtt_ms)).collect())
                .unwrap_or_default();
            PeerReport {
                army: r.army,
                ping_ms: r.pings.as_ref().and_then(|b| b.worst(r.army, cfg.players)),
                players,
                turn_ms,
                wait_ms,
                stalls: r.stalls,
            }
        })
        .collect())
}

fn wait_start(start: &std::sync::OnceLock<Instant>) -> Result<Instant, String> {
    let t0 = Instant::now();
    loop {
        if let Some(e) = start.get() {
            return Ok(*e);
        }
        if t0.elapsed() > Duration::from_secs(90) {
            return Err("start signal never came".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn flag_u64(args: &[String], name: &str) -> Result<Option<u64>, String> {
    flag(args, name).map(|v| v.parse::<u64>().map_err(|_| format!("{name}: '{v}' is not a number"))).transpose()
}

/// `farust net-ping-check [--link tcp|udp|relay] [--players N] [--turn-ms MS] [--turns N]
/// [--netem delay=D] [--slow-peer-ms MS] [--expect-max-ms MS]`.
pub fn cmd_net_ping_check(args: &[String]) -> Result<(), String> {
    let mut cfg = CheckConfig::default();
    if let Some(l) = flag(args, "--link") {
        cfg.link = CheckLink::parse(l)?;
    }
    cfg.players = flag_u64(args, "--players")?.unwrap_or(2) as usize;
    cfg.turn = Duration::from_millis(flag_u64(args, "--turn-ms")?.unwrap_or(300).clamp(10, 5000));
    cfg.turns = flag_u64(args, "--turns")?.unwrap_or(30).clamp(8, 100_000);
    cfg.slow_peer_ms = flag_u64(args, "--slow-peer-ms")?.unwrap_or(0).min(5000);
    if let Some(spec) = flag(args, "--netem") {
        let n = NetemConfig::parse(spec)?;
        if cfg.link != CheckLink::Udp
            && (n.loss_pct > 0.0 || n.dup_pct > 0.0 || n.reorder_window > 0 || n.jitter_ms > 0)
        {
            return Err("only 'delay' applies to tcp / relay links (loss, dup, reorder, jitter are UDP-only)".into());
        }
        if cfg.link == CheckLink::Relay && n.delay_ms > 0 {
            return Err("--netem delay is supported on tcp and udp links".into());
        }
        cfg.delay_ms = n.delay_ms;
    }
    let expect_max = flag_u64(args, "--expect-max-ms")?;
    println!(
        "net-ping-check: {} link, {} players, turn {} ms, {} turns, one-way delay {} ms, last client starts {} ms late",
        cfg.link.label(),
        cfg.players,
        cfg.turn.as_millis(),
        cfg.turns,
        cfg.delay_ms,
        cfg.slow_peer_ms
    );
    let reports = run_check(&cfg)?;
    for r in &reports {
        println!("  {}", r.line());
    }
    let worst = reports.iter().filter_map(|r| r.ping_ms).fold(0.0f64, f64::max);
    if reports.iter().any(|r| r.ping_ms.is_none()) {
        return Err("a peer measured no round trip".into());
    }
    println!("  status line PING (worst peer): {}", format_ms(Some(worst)));
    if let Some(m) = expect_max
        && worst > m as f64
    {
        return Err(format!("worst ping {worst:.1} ms is above --expect-max-ms {m}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(link: CheckLink, players: usize, turn_ms: u64, delay_ms: u64, slow_peer_ms: u64) -> Vec<PeerReport> {
        check_turns(link, players, turn_ms, delay_ms, slow_peer_ms, 14)
    }

    fn check_turns(
        link: CheckLink,
        players: usize,
        turn_ms: u64,
        delay_ms: u64,
        slow_peer_ms: u64,
        turns: u64,
    ) -> Vec<PeerReport> {
        let cfg = CheckConfig {
            link,
            players,
            turn: Duration::from_millis(turn_ms),
            turns,
            delay_ms,
            slow_peer_ms,
            frame: Duration::from_millis(16),
        };
        let r = run_check(&cfg).unwrap();
        for p in &r {
            eprintln!(
                "phase 200 {link:?} p{players} turn {turn_ms} delay {delay_ms} slow {slow_peer_ms}: {}",
                p.line()
            );
        }
        assert_eq!(r.len(), players);
        r
    }

    /// Slow-peer runs where the injected lag must materialize (SEB-123): the run is valid
    /// only if the host's harness-measured submit lag reaches `bound` (the same bound the
    /// test then asserts on the product-measured turn: a bundle cannot be ready before the
    /// last submit, so a valid setup guarantees the turn). A stall that dissolves the lag
    /// mid-run voids the run instead of failing it: one retry, then `None`, and the caller
    /// soft-reports it (hard under `FARUST_STRICT_PERF`, where the machine is unloaded).
    fn check_slow_peer(
        link: CheckLink,
        players: usize,
        turn_ms: u64,
        slow_peer_ms: u64,
        turns: u64,
        bound: f64,
    ) -> Option<Vec<PeerReport>> {
        for attempt in 1..=2 {
            let r = check_turns(link, players, turn_ms, 0, slow_peer_ms, turns);
            if r[0].wait_ms >= bound {
                return Some(r);
            }
            eprintln!(
                "phase 200 slow-peer setup voided (attempt {attempt}/2): host submit lag {:.1} ms, bound {bound} ms; {}",
                r[0].wait_ms,
                if attempt == 2 { "giving up" } else { "retrying" }
            );
        }
        None
    }

    // How these tests stay independent of machine load: a busy machine adds scheduling delay
    // to every echo (tens of ms seen under parallel builds), so each functional bound is tied
    // to what the test injects (a peer starting late, a delay proxy) with that much room, and
    // the loopback figures themselves are budgets ([`wall_clock_budget`]). The smoothed RTT
    // takes its first sample whole and then moves 1/8 per sample (one ping a second), so a
    // single stall at link start (~200 ms seen at load 100+) lingers: the late-peer checks
    // run 30 turns (9 s, ~9 samples) so that it has decayed below their bound. What load can
    // erase outright (the slow peer's lag, a short run's smoothed ceiling) is validated or
    // budgeted instead of asserted: [`check_slow_peer`] voids a dissolved setup, and the
    // delay ceiling and spread below are budgets (SEB-123).
    use crate::test_support::wall_clock_budget;
    const LATE_PEER_TURNS: u64 = 30;

    /// The owner's report: two games on one machine showed ~100 ms. A loopback pair whose
    /// second peer starts its turn clock 250 ms late now shows a ping well under that wait
    /// (a few ms on an idle machine), while the old submit→bundle value (now `TURN`) still
    /// holds the turn wait on the host.
    #[test]
    fn loopback_ping_is_small_while_the_turn_waits_for_a_late_peer() {
        let slow = 250.0;
        let Some(r) = check_slow_peer(CheckLink::Tcp, 2, 300, slow as u64, LATE_PEER_TURNS, 100.0) else {
            wall_clock_budget(false, || "slow-peer lag dissolved under load on every attempt".to_string());
            return;
        };
        for p in &r {
            let ping = p.ping_ms.expect("every peer measured a round trip");
            assert!(ping < slow * 0.5, "the late peer's wait entered the ping: {ping:.2} ms (army {})", p.army);
            wall_clock_budget(ping < 15.0, || format!("loopback ping {ping:.2} ms (army {})", p.army));
        }
        let host = &r[0];
        assert!(host.turn_ms > 100.0, "the old value contained the turn wait: {:.1} ms", host.turn_ms);
        assert!(host.wait_ms > 100.0, "and the wait explains it: {:.1} ms", host.wait_ms);
    }

    /// One-way delay D each way → ping ≈ 2·D, whatever the turn length. The delay proxy
    /// holds every byte D per direction, so 2·D is a hard floor no scheduling can shrink;
    /// above it only scheduling adds, and one stall lingers in the 1/8-blended average over
    /// the run's few samples, so the ceiling and the spread are wall-clock budgets (SEB-123).
    #[test]
    fn injected_delay_doubles_into_the_ping_independent_of_turn_length() {
        let d = 60.0;
        let mut seen = Vec::new();
        for turn_ms in [100, 300] {
            for p in check(CheckLink::Tcp, 2, turn_ms, d as u64, 0) {
                let ping = p.ping_ms.unwrap();
                assert!(ping >= 2.0 * d - 5.0, "tcp ping {ping:.1} ms for D = {d} ms is below the doubled delay");
                wall_clock_budget(ping < 2.0 * d + 30.0, || format!("tcp ping {ping:.1} ms for D = {d} ms"));
                seen.push(ping);
            }
        }
        let spread = seen.iter().cloned().fold(f64::MIN, f64::max) - seen.iter().cloned().fold(f64::MAX, f64::min);
        wall_clock_budget(spread < 20.0, || format!("ping spread over turn lengths: {seen:?}"));
    }

    #[test]
    fn udp_ping_reuses_the_channel_rtt_and_sees_the_delay() {
        let d = 60.0;
        for p in check(CheckLink::Udp, 2, 200, d as u64, 0) {
            let ping = p.ping_ms.unwrap();
            assert!((2.0 * d - 5.0..3.0 * d).contains(&ping), "udp ping {ping:.1} ms for D = {d} ms");
            wall_clock_budget(ping < 2.0 * d + 40.0, || format!("udp ping {ping:.1} ms for D = {d} ms"));
        }
    }

    /// A slow third peer makes everyone's turn wait, not anyone's ping; clients see the far
    /// client through the host.
    #[test]
    fn a_slow_third_peer_does_not_inflate_the_ping() {
        let slow = 250.0;
        let Some(r) = check_slow_peer(CheckLink::Tcp, 3, 300, slow as u64, LATE_PEER_TURNS, 150.0) else {
            wall_clock_budget(false, || "slow-peer lag dissolved under load on every attempt".to_string());
            return;
        };
        for p in &r {
            assert_eq!(p.players.len(), 2, "army {} sees both other players: {:?}", p.army, p.players);
            let ping = p.ping_ms.unwrap();
            assert!(ping < slow * 0.5, "army {}: the slow peer's wait entered the ping: {ping:.2} ms", p.army);
            wall_clock_budget(ping < 15.0, || format!("army {}: loopback ping {ping:.2} ms", p.army));
        }
        assert!(r[0].turn_ms > 150.0, "the host's turn waits for the slow peer: {:.1}", r[0].turn_ms);
    }

    /// Through an in-process rendezvous relay node the echo crosses both tunnels.
    #[test]
    fn relayed_links_measure_the_end_to_end_round_trip() {
        for p in check(CheckLink::Relay, 2, 200, 0, 0) {
            let ping = p.ping_ms.expect("relayed link measured");
            // A round trip, not a turn latency: under half the 200 ms turn even on a busy machine.
            assert!(ping > 0.0 && ping < 100.0, "relayed loopback ping {ping:.2} ms");
            wall_clock_budget(ping < 15.0, || format!("relayed loopback ping {ping:.2} ms"));
        }
    }
}
