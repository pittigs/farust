//! Phase 64: rejoin everywhere.
//!
//! Phase 45 let a peer reconnect to a *direct TCP* host. This module generalizes it:
//! - **Host sources** ([`RejoinSources`] → [`RejoinAcceptor`]): the match's TCP listener,
//!   its UDP mux and its invite-code registration (relay tunnels + UDP hole punching) all
//!   stay open for the whole match, so rejoins and late observers work on direct TCP, UDP,
//!   `--code` (TCP or UDP) and menu-lobby hosts. The rendezvous keeps the code registered
//!   until the host ends the match.
//! - **Stale links**: a UDP peer that dies sends nothing, and a relay may keep a dead tunnel
//!   open. While the host waits for a packet it watches the rejoin queue: a request for the
//!   army it is waiting on replaces the old link at that very turn; a UDP peer whose
//!   datagrams (keepalives included) stop for [`UDP_SILENCE_LIMIT`] counts as lost.
//! - **Client auto-retry** ([`RejoiningClient`]): when the link to the host breaks, the
//!   client reconnects the same way it first connected, asks to rejoin its own army, skips
//!   the turns it already has and continues; [`LinkStatus`] feeds the interactive
//!   "RECONNECTING…" overlay.
//! - **Interactive catch-up** ([`NetHandle::start_rejoined`], [`catch_up_burst`]): the
//!   re-simulation runs inside the window in time-boxed bursts behind a
//!   "RECONNECTING… (RE-SIMULATING x %)" overlay, and everything re-simulated is recorded,
//!   so the rejoined client's save / auto replay covers the whole match.
//!
//! The wire format is unchanged (the Phase 45 `MSG_REJOIN` / `MSG_HISTORY` exchange, now
//! over any [`PeerStream`]).

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

/// A UDP peer silent this long (no data, acks or 1 s keepalives) is treated as lost.
pub(crate) const UDP_SILENCE_LIMIT: Duration = Duration::from_secs(6);
/// How often the host looks at the rejoin queue while it waits for a peer's packet.
const POLL_SLICE: Duration = Duration::from_millis(25);
/// How long a client keeps trying to reconnect after its link to the host broke.
pub const RECONNECT_WINDOW: Duration = Duration::from_secs(45);
/// Wall-clock budget of one interactive re-simulation burst (one frame).
const CATCH_UP_BUDGET: Duration = Duration::from_millis(14);
/// How long a freshly accepted connection may take to send its rejoin request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Host: connection sources kept for the match's lifetime
// ---------------------------------------------------------------------------

type RouteFn = Box<dyn Fn(TcpStream, SocketAddr) + Send>;

/// A switchable destination for TCP connections arriving through a long-lived source (the
/// rendezvous relay callback): the lobby / initial accept loop first, the rejoin acceptor
/// during the match. Connections arriving while it is closed are dropped.
#[derive(Clone)]
pub(crate) struct ConnRoute(Arc<Mutex<Option<RouteFn>>>);

impl ConnRoute {
    pub(crate) fn new(f: impl Fn(TcpStream, SocketAddr) + Send + 'static) -> Self {
        Self(Arc::new(Mutex::new(Some(Box::new(f)))))
    }

    pub(crate) fn deliver(&self, stream: TcpStream, addr: SocketAddr) {
        match self.0.lock().ok().as_ref().and_then(|g| g.as_ref()) {
            Some(f) => f(stream, addr),
            None => {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }

    pub(crate) fn set(&self, f: impl Fn(TcpStream, SocketAddr) + Send + 'static) {
        if let Ok(mut g) = self.0.lock() {
            *g = Some(Box::new(f));
        }
    }

    pub(crate) fn close(&self) {
        if let Ok(mut g) = self.0.lock() {
            *g = None;
        }
    }
}

/// The ways peers reached the host before the match started, kept so they can come back.
#[derive(Default)]
pub struct RejoinSources {
    pub(crate) tcp: Option<TcpListener>,
    pub(crate) udp: Option<Arc<UdpMux>>,
    /// The invite code stays registered on the rendezvous while this lives.
    pub(crate) registration: Option<crate::rendezvous::HostRegistration>,
    /// Re-routed relay tunnels of `registration`.
    pub(crate) route: Option<ConnRoute>,
}

impl RejoinSources {
    fn is_empty(&self) -> bool {
        self.tcp.is_none() && self.udp.is_none() && self.route.is_none()
    }
}

/// Reads the rejoin request of a fresh connection off-thread (a silent connection must not
/// block the others) and queues `(stream, army)` for the host.
fn offer(tx: &Sender<(PeerStream, ArmyId)>, mut stream: PeerStream) {
    let tx = tx.clone();
    std::thread::spawn(move || {
        stream.set_read_timeout(Some(REQUEST_TIMEOUT));
        match stream.read_frame().and_then(|raw| decode_rejoin(&raw)) {
            Ok(army) => {
                let _ = tx.send((stream, army));
            }
            Err(e) => {
                eprintln!("lockstep host: ignored connection ({e})");
                stream.shutdown();
            }
        }
    });
}

/// Accept threads (TCP listener, UDP mux, relay route) feeding the host's rejoin queue.
pub(crate) struct RejoinAcceptor {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    udp: Option<Arc<UdpMux>>,
    route: Option<ConnRoute>,
    registration: Option<crate::rendezvous::HostRegistration>,
}

impl RejoinAcceptor {
    fn start(src: RejoinSources, tx: Sender<(PeerStream, ArmyId)>) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        if let Some(listener) = src.tcp {
            listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking failed: {e}"))?;
            let (tx, stop) = (tx.clone(), stop.clone());
            threads.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((s, _)) => {
                            let _ = s.set_nonblocking(false);
                            let _ = s.set_nodelay(true);
                            offer(&tx, PeerStream::Tcp(s));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => return,
                    }
                }
            }));
        }
        if let Some(mux) = &src.udp {
            mux.set_accepting(true);
            let (tx, stop, mux) = (tx.clone(), stop.clone(), mux.clone());
            threads.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(ch) = mux.accept(Some(Duration::from_millis(50))) {
                        offer(&tx, PeerStream::Udp(ch));
                    }
                }
            }));
        }
        if let Some(route) = &src.route {
            let tx = tx.clone();
            route.set(move |s, _| {
                let _ = s.set_nodelay(true);
                offer(&tx, PeerStream::Tcp(s));
            });
        }
        Ok(Self { stop, threads, udp: src.udp, route: src.route, registration: src.registration })
    }

    fn code(&self) -> Option<&str> {
        self.registration.as_ref().map(|r| r.code.as_str())
    }
}

impl Drop for RejoinAcceptor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(route) = &self.route {
            route.close();
        }
        if let Some(mux) = &self.udp {
            mux.set_accepting(false);
        }
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        // The match is over: the rendezvous forgets the code now.
        if let Some(mut r) = self.registration.take() {
            r.close();
        }
    }
}

impl PeerStream {
    /// Waits up to `slice` for the next frame; `Ok(None)` if none started arriving.
    fn poll_frame(&mut self, slice: Duration) -> Result<Option<Vec<u8>>, String> {
        let frame = self.poll_any_frame(slice)?;
        // Phase 200: link traffic on a link without a network thread (answered here).
        match frame {
            Some(f) if ping::is_link_frame(&f) => {
                self.link_frame(&f, None);
                Ok(None)
            }
            other => Ok(other),
        }
    }

    fn poll_any_frame(&mut self, slice: Duration) -> Result<Option<Vec<u8>>, String> {
        match self {
            PeerStream::Tcp(s) => {
                let _ = s.set_read_timeout(Some(slice));
                let mut probe = [0u8; 1];
                let r = s.peek(&mut probe);
                let _ = s.set_read_timeout(Some(NET_TIMEOUT));
                match r {
                    Ok(0) => Err("connection closed".to_string()),
                    Ok(_) => read_frame(s).map(Some),
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                        Ok(None)
                    }
                    Err(e) => Err(format!("net read: {e}")),
                }
            }
            PeerStream::Udp(c) => c.poll_frame(slice),
            PeerStream::Pinged(l) => l.poll_frame(slice),
        }
    }

    /// How long a UDP peer has been completely silent (always zero for TCP).
    fn silent_for(&self) -> Duration {
        match self {
            PeerStream::Tcp(_) | PeerStream::Pinged(_) => Duration::ZERO,
            PeerStream::Udp(c) => c.silent_for(),
        }
    }
}

impl LockstepHost {
    /// Phase 45/64: keeps accepting on the match's connection sources for the rest of the
    /// match — the TCP listener (`listener`, or the one the `bind_*` constructor kept), the
    /// UDP mux and the invite-code registration (relay tunnels, hole punching). A peer
    /// sending `MSG_REJOIN` gets the handshake plus every turn so far, re-simulates them
    /// and continues:
    /// - a player that dropped reconnects within `grace` → the turn is held for it and the
    ///   match continues exactly as if it never left (same hashes as an uninterrupted run);
    /// - a connected player asking again lost its link → the link is replaced at once;
    /// - a player whose army the AI already took over → control is handed back at a
    ///   synchronized turn ([`NetControl::Rejoined`]);
    /// - `REJOIN_OBSERVER` → a new live observer joins the running match.
    ///
    /// Must be called before the first turn (the history starts at turn 0).
    pub fn enable_rejoin(
        &mut self,
        listener: Option<TcpListener>,
        hs: &Handshake,
        grace: Duration,
    ) -> Result<(), String> {
        if self.next_turn != 0 {
            return Err("rejoin must be enabled before the first turn".to_string());
        }
        let mut src = std::mem::take(&mut self.rejoin.spare);
        if listener.is_some() {
            src.tcp = listener;
        }
        if src.is_empty() {
            return Err("rejoin needs the match's TCP listener, UDP socket or invite code".to_string());
        }
        let (tx, rx) = mpsc::channel::<(PeerStream, ArmyId)>();
        self.rejoin.acceptor = Some(RejoinAcceptor::start(src, tx)?);
        self.rejoin.hs = Some(hs.clone());
        self.rejoin.rx = Some(rx);
        // Other peers time out after NET_TIMEOUT while a turn is held.
        self.rejoin.grace = grace.min(NET_TIMEOUT / 2);
        self.rejoin.next_observer = first_observer_army(hs);
        Ok(())
    }

    /// Phase 64: hands the lobby's connection sources to the match (menu-lobby hosts).
    pub fn set_rejoin_sources(&mut self, src: RejoinSources) {
        self.rejoin.spare = src;
    }

    /// Phase 64: the invite code rejoining peers can use (code hosts with rejoin enabled).
    pub fn rejoin_code(&self) -> Option<String> {
        self.rejoin.acceptor.as_ref().and_then(|a| a.code()).map(str::to_string)
    }

    /// Phase 64: replaces connected `army`'s (presumably dead) link with `stream` at `turn`.
    pub(super) fn replace_link(&mut self, army: ArmyId, stream: PeerStream, turn: u64) {
        // An army handed back from the AI keeps the announced hand-back turn.
        let join = self.rejoin.listen_from.get(&army).copied().unwrap_or(0).max(turn);
        match self.send_rejoin_state(stream, army, join) {
            Ok(ps) => {
                if let Some((_, old)) = self.clients.iter_mut().find(|(a, _)| *a == army) {
                    old.shutdown();
                    *old = ps;
                }
                if join > turn {
                    self.rejoin.listen_from.insert(army, join);
                }
                self.rejoin.rejoins.push((turn, army));
                eprintln!(
                    "lockstep host: army {army} reconnected at turn {turn} (link replaced, joins at turn {join})"
                );
            }
            Err(e) => eprintln!("lockstep host: reconnect of army {army} failed: {e}"),
        }
    }

    /// Phase 64: reads `clients[idx]`'s next packet. With rejoin enabled the wait is sliced:
    /// a rejoin request for that very army replaces its link, and a UDP peer that went
    /// completely silent counts as lost (the caller then holds the turn for its rejoin).
    pub(super) fn read_client_turn(&mut self, idx: usize, turn: u64) -> Result<TurnPacket, String> {
        if self.rejoin.rx.is_none() {
            return self.clients[idx].1.read_frame().and_then(|raw| decode_turn(&raw));
        }
        let army = self.clients[idx].0;
        let mut deadline = Instant::now() + NET_TIMEOUT;
        loop {
            if let Some(raw) = self.clients[idx].1.poll_frame(POLL_SLICE)? {
                return decode_turn(&raw);
            }
            let silent = self.clients[idx].1.silent_for();
            if silent >= UDP_SILENCE_LIMIT {
                return Err(format!("udp peer silent for {:.1}s", silent.as_secs_f64()));
            }
            if Instant::now() >= deadline {
                return Err(format!("no packet for turn {turn} within {}s", NET_TIMEOUT.as_secs()));
            }
            if let Some(rx) = &self.rejoin.rx {
                self.rejoin.deferred.extend(rx.try_iter());
            }
            if let Some(i) = self.rejoin.deferred.iter().position(|(_, want)| *want == army) {
                let (stream, _) = self.rejoin.deferred.remove(i);
                self.replace_link(army, stream, turn);
                deadline = Instant::now() + NET_TIMEOUT;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Client: reconnect targets, rejoin handshake, auto-retry
// ---------------------------------------------------------------------------

/// How a client reaches the host again (the way it first connected).
#[derive(Debug, Clone)]
pub enum Reconnect {
    Tcp(String),
    Udp { addr: String, netem: NetemConfig },
    Code { rendezvous: String, code: String, relay: bool, udp: bool, netem: NetemConfig },
}

impl Reconnect {
    fn open(&self) -> Result<PeerStream, String> {
        let stream = match self {
            Reconnect::Tcp(addr) => {
                PeerStream::Tcp(TcpStream::connect(addr).map_err(|e| format!("failed to connect {addr}: {e}"))?)
            }
            Reconnect::Udp { addr, netem } => {
                PeerStream::Udp(UdpChannel::connect(addr, netem.clone(), Duration::from_secs(2))?)
            }
            Reconnect::Code { rendezvous, code, relay, udp: true, netem } => {
                match crate::rendezvous::connect_via_code_udp(
                    rendezvous,
                    code,
                    *relay,
                    netem.clone(),
                    Duration::from_secs(3),
                    Duration::from_millis(800),
                )? {
                    (crate::rendezvous::RendezvousStream::Udp(ch), _) => PeerStream::Udp(ch),
                    (crate::rendezvous::RendezvousStream::Tcp(s), _) => PeerStream::Tcp(s),
                }
            }
            Reconnect::Code { rendezvous, code, relay, udp: false, .. } => PeerStream::Tcp(
                crate::rendezvous::connect_via_code(rendezvous, code, *relay, Duration::from_millis(800))?.0,
            ),
        };
        if let PeerStream::Tcp(s) = &stream {
            let _ = s.set_nodelay(true);
            let _ = s.set_write_timeout(Some(NET_TIMEOUT));
        }
        Ok(stream)
    }
}

/// Sends the rejoin request on a fresh link and reads the handshake + full turn history.
fn rejoin_handshake(target: &Reconnect, army: ArmyId) -> Result<(PeerStream, Handshake, Vec<Vec<u8>>), String> {
    let mut stream = target.open()?;
    stream.set_read_timeout(Some(NET_TIMEOUT));
    stream.write_frame(&encode_rejoin(army))?;
    let hs = decode_handshake(&stream.read_frame().map_err(|e| format!("rejoin refused by host: {e}"))?)?;
    // A rejoining peer must already have the host's mods (it played this match before).
    crate::mods::check_match(&hs.mods, &crate::mods::active_identities(), "the host")?;
    // Phase 157: a late observer (or a reinstalled player) with other FA data would desync.
    if !hs.sim_data.is_empty() {
        let local = crate::sim_data::fingerprint(&crate::map_pack::MapSyncCfg::user_default().game_dir);
        if let Some(msg) = crate::sim_data::refusal(&crate::sim_data::compare(&hs.sim_data, &local)) {
            return Err(msg);
        }
    }
    let raw = stream.read_frame()?;
    let mut pos = 0;
    if read_u8(&raw, &mut pos)? != MSG_HISTORY {
        return Err("expected turn history after the rejoin handshake".to_string());
    }
    let count = read_u64(&raw, &mut pos)?;
    if count > hs.join_turn || count > MAX_HISTORY_TURNS {
        return Err(format!("invalid turn history length {count} (join turn {})", hs.join_turn));
    }
    let mut history = Vec::with_capacity(count as usize);
    for _ in 0..count {
        history.push(stream.read_frame()?);
    }
    Ok((stream, hs, history))
}

impl LockstepClient {
    /// Phase 45/64: reconnects to a running match via `target` (direct TCP, UDP or invite
    /// code) as `army` (or [`REJOIN_OBSERVER`]). Receives the handshake and the turn history;
    /// the caller re-simulates it by running its lockstep loop as usual (packets before
    /// `hs.join_turn` are not sent).
    pub fn connect_rejoin_via(target: &Reconnect, army: ArmyId) -> Result<(Self, Handshake), String> {
        let (stream, hs, history) = rejoin_handshake(target, army)?;
        let client = Self {
            stream,
            local_army: hs.assigned_army,
            next_turn: 0,
            silent_until: hs.join_turn,
            backlog: history.into(),
            pings: Default::default(),
        };
        Ok((client, hs))
    }

    /// `"UDP"` or `"TCP"`: the kind of link to the host (a code rejoin may fall back to TCP).
    pub fn link_kind(&self) -> &'static str {
        if self.stream.is_udp() { "UDP" } else { "TCP" }
    }

    /// [`Self::connect_rejoin_via`] retried until `timeout` (the host may still be busy).
    pub fn connect_rejoin_via_retry(
        target: &Reconnect,
        army: ArmyId,
        timeout: Duration,
    ) -> Result<(Self, Handshake), String> {
        let t0 = Instant::now();
        loop {
            match Self::connect_rejoin_via(target, army) {
                Ok(c) => return Ok(c),
                Err(e)
                    if t0.elapsed() >= timeout
                        || e.contains("mismatch")
                        || crate::net::handshake_refused(&e)
                        || e.contains("invalid invite code")
                        || e.contains("unknown or expired") =>
                {
                    return Err(e);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }
}

/// Reconnect state of a [`RejoiningClient`] shared with the UI.
#[derive(Debug, Clone, Default)]
pub struct LinkState {
    /// A reconnect is in progress.
    pub reconnecting: bool,
    /// Attempts of the current (or last) reconnect.
    pub attempts: u32,
    /// Successful reconnects so far.
    pub reconnects: u32,
    /// Join turn of the last reconnect (turns before it are re-simulated, not sent).
    pub join_turn: u64,
}

#[derive(Debug, Clone, Default)]
pub struct LinkStatus(Arc<Mutex<LinkState>>);

impl LinkStatus {
    pub fn get(&self) -> LinkState {
        self.0.lock().map(|g| g.clone()).unwrap_or_default()
    }

    fn update(&self, f: impl FnOnce(&mut LinkState)) {
        if let Ok(mut g) = self.0.lock() {
            f(&mut g);
        }
    }
}

/// Phase 64: a [`LockstepClient`] that reconnects by itself when its link to the host
/// breaks: it rejoins its own army through `target`, skips the history it already
/// executed and resends the packet in flight if the host still needs it.
pub struct RejoiningClient {
    inner: LockstepClient,
    target: Reconnect,
    status: LinkStatus,
    window: Duration,
    /// Test hook: run the recovery path once for this turn (as if the exchange failed).
    #[cfg(test)]
    fail_once_at: Option<u64>,
}

impl RejoiningClient {
    pub fn new(inner: LockstepClient, target: Reconnect) -> Self {
        Self {
            inner,
            target,
            status: LinkStatus::default(),
            window: RECONNECT_WINDOW,
            #[cfg(test)]
            fail_once_at: None,
        }
    }

    /// Test hook (SEB-40): the exchange for `turn` fails once as a severed link would,
    /// so the test exercises the real rejoin handshake mid-match, deterministically.
    #[cfg(test)]
    pub(crate) fn set_fail_once_at(&mut self, turn: u64) {
        self.fail_once_at = Some(turn);
    }

    /// The wrapped client (Phase 65 reads its army, turn and socket).
    pub(in crate::net) fn client(&self) -> &LockstepClient {
        &self.inner
    }

    /// How long a lost link is retried before the loss is reported.
    pub(in crate::net) fn set_window(&mut self, window: Duration) {
        self.window = window;
    }

    #[allow(dead_code)]
    pub fn status(&self) -> LinkStatus {
        self.status.clone()
    }

    /// Test hook: cuts the current link (as a network outage would).
    #[cfg(test)]
    pub(crate) fn sever(&self) {
        self.inner.stream.shutdown();
    }

    fn recover(&mut self, pkt: TurnPacket, first: String) -> Result<TurnBundle, String> {
        let turn = pkt.turn;
        let army = self.inner.local_army;
        eprintln!("lockstep client: link to the host lost at turn {turn} ({first}); reconnecting");
        self.inner.stream.shutdown();
        self.status.update(|s| {
            s.reconnecting = true;
            s.attempts = 0;
        });
        let t0 = Instant::now();
        let mut last = first;
        let mut backoff = Duration::from_millis(100);
        while t0.elapsed() < self.window {
            self.status.update(|s| s.attempts += 1);
            match rejoin_handshake(&self.target, army) {
                Ok((stream, hs, history)) if hs.join_turn >= turn && history.len() as u64 >= turn => {
                    self.inner.stream = stream;
                    self.inner.backlog = history.into_iter().skip(turn as usize).collect();
                    self.inner.silent_until = hs.join_turn;
                    eprintln!(
                        "lockstep client: army {army} reconnected at turn {turn} (live from turn {})",
                        hs.join_turn
                    );
                    self.status.update(|s| {
                        s.reconnecting = false;
                        s.reconnects += 1;
                        s.join_turn = hs.join_turn;
                    });
                    match self.inner.exchange(pkt.clone()) {
                        Ok(b) => return Ok(b),
                        Err(e) => {
                            self.status.update(|s| s.reconnecting = true);
                            last = e;
                            continue;
                        }
                    }
                }
                Ok((_, hs, history)) => {
                    last = format!(
                        "host is behind (join turn {}, {} turns of history, need {turn})",
                        hs.join_turn,
                        history.len()
                    );
                }
                // Mod/version mismatch, or the host unregistered its code (the match is over).
                Err(e)
                    if e.contains("mismatch")
                        || e.contains("invalid invite code")
                        || e.contains("unknown or expired") =>
                {
                    last = e;
                    break;
                }
                Err(e) => last = e,
            }
            std::thread::sleep(backoff.min(self.window.saturating_sub(t0.elapsed())));
            backoff = (backoff * 2).min(Duration::from_secs(1));
        }
        self.status.update(|s| s.reconnecting = false);
        Err(format!("host disconnected: {last} (gave up reconnecting after {}s)", t0.elapsed().as_secs()))
    }
}

impl TurnTransport for RejoiningClient {
    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
        let turn = pkt.turn;
        #[cfg(test)]
        if self.fail_once_at == Some(turn) {
            self.fail_once_at = None;
            return self.recover(pkt, "test sever".to_string());
        }
        match self.inner.exchange(pkt.clone()) {
            Ok(b) => Ok(b),
            // Protocol errors (wrong turn order) are not link failures.
            Err(e) if self.inner.next_turn != turn || e.contains("turn mismatch") || e.contains("submitted turn") => {
                Err(e)
            }
            Err(e) => self.recover(pkt, e),
        }
    }

    fn link_status(&self) -> Option<LinkStatus> {
        Some(self.status.clone())
    }

    fn ping_board(&self) -> Option<PingBoard> {
        self.inner.ping_board()
    }
}

// ---------------------------------------------------------------------------
// Interactive catch-up (re-simulation behind the RECONNECTING overlay)
// ---------------------------------------------------------------------------

/// Turn the interactive peer must reach before it plays live again: the whole history of a
/// fresh rejoin, or after an auto-reconnect the turns the match ran on without this peer (a
/// link swapped while the host waited for it joins `input_delay` turns ahead of the executed
/// turn, which needs no catch-up).
pub(super) fn catch_up_target(n: &NetPlay) -> u64 {
    let reconnect = n.link.as_ref().map_or(0, |l| l.get().join_turn.saturating_sub(n.core.input_delay + 1));
    n.catch_up_to.max(reconnect)
}

/// Overlay text while reconnecting or re-simulating.
pub(super) fn overlay_text(n: &NetPlay) -> Option<String> {
    if n.failure.is_some() {
        return None;
    }
    let link = n.link.as_ref().map(LinkStatus::get).unwrap_or_default();
    if link.reconnecting {
        return Some(format!("RECONNECTING... (ATTEMPT {})", link.attempts.max(1)));
    }
    let target = catch_up_target(n);
    let exec = n.core.exec_turn();
    (exec < target).then(|| format!("RECONNECTING... (RE-SIMULATING {} %)", exec * 100 / target.max(1)))
}

/// Re-simulates as many turns as fit in [`CATCH_UP_BUDGET`] (local input is discarded:
/// turns before the join turn are history). Everything applied is recorded like a live
/// step, including hash checkpoints, so the session's replay covers the whole match.
pub(super) fn catch_up_burst(n: &mut NetPlay, s: &mut PlaySession, target: u64) {
    let t0 = Instant::now();
    loop {
        loop {
            let msg = if n.core.buffered_turns() == 0 && n.core.in_flight_turns() > 0 && t0.elapsed() < CATCH_UP_BUDGET
            {
                n.bridge.recv_timeout(Duration::from_millis(2))
            } else {
                n.bridge.try_recv()
            };
            let Some(msg) = msg else { break };
            match msg {
                Ok((bundle, _)) => {
                    if let Err(d) = n.core.receive(bundle) {
                        eprintln!("{d}");
                        n.failure = Some(format!("DESYNC T{} TICK {} (WHILE RE-SIMULATING)", d.turn, d.tick));
                        s.status_banner = "DESYNC - SIMULATION HALTED".to_string();
                        return;
                    }
                }
                Err(e) => {
                    eprintln!("lockstep network error: {e}");
                    n.failure = Some(format!("NET ERROR: {e}"));
                    s.status_banner = "NETWORK ERROR - SIMULATION HALTED".to_string();
                    s.chat.system("CONNECTION TO THE HOST LOST - MATCH ENDED");
                    return;
                }
            }
        }
        if n.core.exec_turn() >= target || t0.elapsed() >= CATCH_UP_BUDGET {
            break;
        }
        // Commands clicked while re-simulating would change history: drop them.
        let _ = s.world.drain_pending();
        let before = s.world.tick();
        match n.core.tick(&mut s.world) {
            TickOutcome::Stalled => {
                if n.core.in_flight_turns() == 0 {
                    break;
                }
            }
            TickOutcome::Stepped(pkts) | TickOutcome::Paused(pkts) => {
                for pkt in pkts {
                    if let Err(e) = n.bridge.submit(pkt) {
                        n.failure = Some(format!("NET ERROR: {e}"));
                        return;
                    }
                }
                if s.world.tick() == before {
                    continue;
                }
                let new = &n.core.recorded[n.recorded_seen..];
                let mut counts = Vec::new();
                for (_, a, _) in new {
                    crate::savegame::bump(&mut counts, *a);
                }
                if let Some(rec) = s.recorder.as_mut() {
                    rec.commands.extend(new.iter().cloned());
                }
                n.recorded_seen = n.core.recorded.len();
                s.stats.observe(&s.world, &counts);
            }
        }
    }
    if let Some(rec) = s.recorder.as_mut() {
        for &(t, h) in &n.core.checkpoints {
            if rec.checkpoints.last().is_none_or(|c| c.0 < t) {
                rec.checkpoints.push((t, h));
            }
        }
    }
    s.interp.borrow_mut().reset();
    s.selected.retain(|id| s.world.unit(*id).is_some());
    flush_events(n, s);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_catalog;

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
            map_id: "LOOP".into(),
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

    fn world(hs: &Handshake) -> Skirmish {
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let mass = hs.setups.iter().map(|s| (s.start.0 - 5 * SCALE, s.start.1 - 5 * SCALE)).collect();
        Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, &hs.setups, hs.seed).unwrap()
    }

    fn limit(hs: &Handshake) -> u64 {
        hs.tick_limit.div_ceil(TURN_TICKS) * TURN_TICKS
    }

    /// Plays `transport` headless to the end; `(final hash, end tick)`.
    fn play(transport: &mut dyn TurnTransport, hs: &Handshake) -> (u64, u64) {
        let mut w = world(hs);
        let mut core = LockstepCore::from_handshake(&w, hs);
        let h = run_headless(transport, &mut core, &mut w, hs.tick_limit).unwrap();
        (h, w.tick())
    }

    /// Plays until tick `leave_at`, then the process "dies" (the transport is dropped).
    fn play_until(mut transport: impl TurnTransport, hs: &Handshake, leave_at: u64) {
        let mut w = world(hs);
        let mut core = LockstepCore::from_handshake(&w, hs);
        run_headless_with(&mut transport, &mut core, &mut w, hs.tick_limit, &mut |_, w| w.tick() < leave_at).unwrap();
        drop(transport);
    }

    /// The same match over direct UDP with nobody leaving.
    fn uninterrupted(hs: &Handshake) -> u64 {
        let mux = UdpMux::bind("127.0.0.1:0", NetemConfig::default()).unwrap();
        let addr = mux.local_addr().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players_udp(mux, &hs_host, &mut |_, _| {}).unwrap();
            play(&mut t, &hs_host)
        });
        let (mut c, chs) =
            LockstepClient::connect_udp_retry(&addr, NetemConfig::default(), Duration::from_secs(15)).unwrap();
        let client = play(&mut c, &chs);
        let host = host.join().unwrap();
        assert_eq!(host, client);
        host.0
    }

    /// Host thread for a `--code --udp` match with rejoin enabled; returns the invite code
    /// and the join handle (`(hash, tick, rejoins)`).
    #[allow(clippy::type_complexity)]
    fn code_udp_host(
        rv_addr: &str,
        hs: &Handshake,
        grace: Duration,
    ) -> (String, JoinHandle<(u64, u64, Vec<(u64, ArmyId)>)>) {
        let (code_tx, code_rx) = mpsc::channel();
        let (rv, hs) = (rv_addr.to_string(), hs.clone());
        let host = std::thread::spawn(move || {
            let (mut host, _, _) = LockstepHost::bind_players_udp_with_code_notify(
                "127.0.0.1:0",
                &rv,
                &hs,
                NetemConfig::default(),
                move |code| {
                    let _ = code_tx.send(code.to_string());
                },
                |_, _, _| {},
            )
            .unwrap();
            host.enable_rejoin(None, &hs, grace).unwrap();
            assert!(host.rejoin_code().is_some(), "the code stays registered for the match");
            let (h, tick) = play(&mut host, &hs);
            (h, tick, host.rejoins().to_vec())
        });
        (code_rx.recv_timeout(Duration::from_secs(10)).unwrap(), host)
    }

    /// Phase 64 exit check on loopback: a client of a `--code --udp` match is killed
    /// mid-match and a fresh process rejoins through the invite code → every peer ends on
    /// the hash of the uninterrupted match.
    #[test]
    fn killed_client_of_a_code_udp_match_rejoins_via_the_code_on_the_uninterrupted_hash() {
        let hs = handshake(6464, 900);
        let expected = uninterrupted(&hs);
        let rv = crate::rendezvous::RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let (code, host) = code_udp_host(&rv_addr, &hs, Duration::from_secs(20));
        let netem = NetemConfig::default();
        // The punched UDP path is the explicit direct choice (the default relays).
        let (c, chs, via) = LockstepClient::connect_code_udp_retry_pref(
            &rv_addr,
            &code,
            crate::rendezvous::PathPref::Direct,
            netem.clone(),
            Duration::from_secs(15),
        )
        .unwrap();
        assert!(via.is_udp(), "expected a punched UDP link, got {via:?}");
        play_until(c, &chs, 300);
        let target = Reconnect::Code { rendezvous: rv_addr.clone(), code, relay: false, udp: true, netem };
        let (mut c, rhs) = LockstepClient::connect_rejoin_via_retry(&target, 1, Duration::from_secs(30)).unwrap();
        assert_eq!(rhs.assigned_army, 1);
        assert_eq!(c.link_kind(), "TCP", "the rejoin takes the default path, the relay (SEB-138)");
        assert!(rhs.join_turn >= 100, "joins where it left (turn {})", rhs.join_turn);
        let (h_client, t_client) = play(&mut c, &rhs);
        let (h_host, t_host, rejoins) = host.join().unwrap();
        assert_eq!((t_host, t_client), (limit(&hs), limit(&hs)));
        assert_eq!(h_host, expected, "host {h_host:016x} vs uninterrupted {expected:016x}");
        assert_eq!(h_client, expected, "rejoined client {h_client:016x} vs uninterrupted {expected:016x}");
        assert_eq!(rejoins.len(), 1, "{rejoins:?}");
        assert_eq!(rejoins[0], (rhs.join_turn, 1));
    }

    /// Cuts the link of a [`RejoiningClient`] before the packet of `at_turn`.
    struct CutAt {
        inner: RejoiningClient,
        at_turn: u64,
    }

    impl TurnTransport for CutAt {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            if pkt.turn == self.at_turn {
                self.inner.sever();
            }
            self.inner.exchange(pkt)
        }

        fn link_status(&self) -> Option<LinkStatus> {
            self.inner.link_status()
        }
    }

    /// Auto-retry: the client's UDP link breaks mid-match, the client reconnects by itself
    /// through the invite code and the match ends on the uninterrupted hash.
    #[test]
    fn client_reconnects_by_itself_after_its_link_breaks() {
        let hs = handshake(6465, 600);
        let expected = uninterrupted(&hs);
        let rv = crate::rendezvous::RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let (code, host) = code_udp_host(&rv_addr, &hs, Duration::from_secs(20));
        let netem = NetemConfig::default();
        let (c, chs, _) =
            LockstepClient::connect_code_udp_retry(&rv_addr, &code, false, netem.clone(), Duration::from_secs(15))
                .unwrap();
        let target = Reconnect::Code { rendezvous: rv_addr.clone(), code, relay: false, udp: true, netem };
        let mut t = CutAt { inner: RejoiningClient::new(c, target), at_turn: 70 };
        let status = t.inner.link_status().unwrap();
        let (h_client, _) = play(&mut t, &chs);
        let (h_host, _, rejoins) = host.join().unwrap();
        let st = status.get();
        assert_eq!(st.reconnects, 1, "{st:?}");
        assert!(!st.reconnecting);
        assert_eq!(st.join_turn, 70, "the host held turn 70 for the reconnect");
        assert_eq!(rejoins, vec![(70, 1)]);
        assert_eq!(h_host, expected);
        assert_eq!(h_client, expected);
    }

    /// Auto-retry in the window: the interactive client's link breaks, it reconnects by itself
    /// through the code (the host held the turn), the overlay clears and host and client end
    /// on one hash.
    #[test]
    fn interactive_client_reconnects_by_itself_and_plays_on() {
        let hs = handshake(6468, 600);
        let rv = crate::rendezvous::RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let (code, host) = code_udp_host(&rv_addr, &hs, Duration::from_secs(20));
        let netem = NetemConfig::default();
        let (c, chs, _) =
            LockstepClient::connect_code_udp_retry(&rv_addr, &code, false, netem.clone(), Duration::from_secs(15))
                .unwrap();
        let target = Reconnect::Code { rendezvous: rv_addr.clone(), code, relay: false, udp: true, netem };
        let t = CutAt { inner: RejoiningClient::new(c, target), at_turn: 80 };
        let status = t.link_status().unwrap();
        let mut session = PlaySession::new(world(&chs), 1, false, 1);
        let handle = NetHandle::start(&session.world, &chs, Box::new(t)).unwrap();
        handle.clone().attach(&mut session);
        let end = limit(&hs);
        let t0 = Instant::now();
        let mut banner_after_reconnect = None;
        while session.world.tick() < end {
            assert!(t0.elapsed() < Duration::from_secs(60), "stuck at tick {}", session.world.tick());
            assert!(handle.failure_banner().is_none(), "{:?}", handle.failure_banner());
            session.step_sim();
            // Sampled mid-match: at the very end the bridge (turns ahead) sees the host leave.
            if banner_after_reconnect.is_none() && session.world.tick() >= 120 * TURN_TICKS {
                banner_after_reconnect = Some(handle.reconnect_banner());
            }
        }
        assert_eq!(banner_after_reconnect, Some(None), "the overlay clears after the reconnect");
        let st = status.get();
        assert_eq!((st.reconnects, st.join_turn), (1, 80), "{st:?}");
        let (h_host, _, rejoins) = host.join().unwrap();
        assert_eq!(rejoins, vec![(80, 1)]);
        assert_eq!(session.world.state_hash(), h_host, "the window client and the host agree");
    }

    /// Host wrapper: at `hold_turn` it releases `go` and waits until a late joiner is queued.
    struct HoldForObserver {
        host: LockstepHost,
        hold_turn: u64,
        go: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl TurnTransport for HoldForObserver {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            if pkt.turn == self.hold_turn {
                *self.go.0.lock().unwrap() = true;
                self.go.1.notify_all();
                assert_eq!(self.host.wait_for_late_joiners(1, Duration::from_secs(60)), 1);
            }
            self.host.exchange(pkt)
        }
    }

    /// Client wrapper: before `at_turn` it opens a fresh rejoin link while the old UDP link
    /// stays up (keepalives flowing), as after a NAT rebinding the host cannot see.
    struct ReconnectKeepingOld {
        inner: LockstepClient,
        target: Reconnect,
        at_turn: u64,
        zombies: Vec<PeerStream>,
    }

    impl TurnTransport for ReconnectKeepingOld {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            if pkt.turn == self.at_turn {
                let (stream, hs, history) = rejoin_handshake(&self.target, self.inner.local_army).unwrap();
                assert_eq!(hs.join_turn, pkt.turn, "the host swaps the link at the turn it waits for");
                self.zombies.push(std::mem::replace(&mut self.inner.stream, stream));
                self.inner.backlog = history.into_iter().skip(pkt.turn as usize).collect();
                self.inner.silent_until = hs.join_turn;
            }
            self.inner.exchange(pkt)
        }
    }

    /// Direct UDP host: a peer whose old link still looks alive reconnects (the host swaps
    /// the link at once, no grace needed) and a late observer joins over UDP; all agree on
    /// the uninterrupted hash.
    #[test]
    fn udp_host_replaces_a_stale_link_and_takes_a_late_observer() {
        let hs = handshake(6466, 600);
        let expected = uninterrupted(&hs);
        let mux = UdpMux::bind("127.0.0.1:0", NetemConfig::default()).unwrap();
        let addr = mux.local_addr().to_string();
        let go = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (hs_host, host_go) = (hs.clone(), go.clone());
        let host = std::thread::spawn(move || {
            let mut host = LockstepHost::accept_players_udp(mux.clone(), &hs_host, &mut |_, _| {}).unwrap();
            host.set_rejoin_sources(RejoinSources { udp: Some(mux), ..Default::default() });
            // Grace 0: only the link swap can keep army 1 out of the AI's hands.
            host.enable_rejoin(None, &hs_host, Duration::ZERO).unwrap();
            let mut t = HoldForObserver { host, hold_turn: 120, go: host_go };
            let out = play(&mut t, &hs_host);
            (out, t.host.rejoins().to_vec())
        });
        let target = Reconnect::Udp { addr: addr.clone(), netem: NetemConfig::default() };
        let obs_target = target.clone();
        let observer = std::thread::spawn(move || {
            let (lock, cv) = &*go;
            let released = cv.wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(60), |go| !*go).unwrap();
            assert!(*released.0, "the host never reached its hold turn");
            drop(released);
            let (mut c, ohs) =
                LockstepClient::connect_rejoin_via_retry(&obs_target, REJOIN_OBSERVER, Duration::from_secs(30))
                    .unwrap();
            assert!(is_observer(ohs.assigned_army));
            play(&mut c, &ohs)
        });
        let (c, chs) =
            LockstepClient::connect_udp_retry(&addr, NetemConfig::default(), Duration::from_secs(15)).unwrap();
        let mut t = ReconnectKeepingOld { inner: c, target, at_turn: 50, zombies: Vec::new() };
        let (h_client, _) = play(&mut t, &chs);
        let (h_obs, t_obs) = observer.join().unwrap();
        let ((h_host, _), rejoins) = host.join().unwrap();
        assert_eq!(rejoins, vec![(50, 1)], "link replaced at turn 50, no AI takeover");
        assert_eq!(h_host, expected);
        assert_eq!(h_client, expected);
        assert_eq!((h_obs, t_obs), (expected, limit(&hs)), "the late observer follows to the end");
        assert_eq!(t.zombies.len(), 1);
    }

    /// SEB-52: the soak's UDP shape — lossy `Netem` (loss + dup + reorder) with a
    /// mid-match drop and rejoin — ends on the uninterrupted hash.
    #[test]
    fn udp_lossy_netem_match_with_drop_and_rejoin_ends_on_the_uninterrupted_hash() {
        let hs = handshake(52_001, 600);
        let expected = uninterrupted(&hs);
        let lossy =
            NetemConfig { loss_pct: 5.0, dup_pct: 2.0, reorder_window: 3, delay_ms: 0, jitter_ms: 0, seed: 52_001 };
        let mux = UdpMux::bind("127.0.0.1:0", lossy.clone()).unwrap();
        let addr = mux.local_addr().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let mut host = LockstepHost::accept_players_udp(mux.clone(), &hs_host, &mut |_, _| {}).unwrap();
            host.set_rejoin_sources(RejoinSources { udp: Some(mux), ..Default::default() });
            host.enable_rejoin(None, &hs_host, Duration::from_secs(25)).unwrap();
            let out = play(&mut host, &hs_host);
            (out, host.rejoins().to_vec(), host.netem_stats().unwrap_or_default())
        });
        let mut cn = lossy.clone();
        cn.seed = cn.seed.wrapping_add(7919);
        let (c, chs) = LockstepClient::connect_udp_retry(&addr, cn, Duration::from_secs(15)).unwrap();
        play_until(c, &chs, 200);
        let mut rn = lossy.clone();
        rn.seed = rn.seed.wrapping_add(0x1e101);
        let target = Reconnect::Udp { addr: addr.clone(), netem: rn };
        let (mut c, rhs) = LockstepClient::connect_rejoin_via_retry(&target, 1, Duration::from_secs(30)).unwrap();
        assert!(rhs.join_turn > 0);
        let (h_client, t_client) = play(&mut c, &rhs);
        let st_client = c.netem_stats().unwrap_or_default();
        let ((h_host, t_host), rejoins, st_host) = host.join().unwrap();
        assert_eq!(rejoins.len(), 1, "one rejoin, got {rejoins:?}");
        assert_eq!((h_host, t_host), (expected, limit(&hs)));
        assert_eq!((h_client, t_client), (expected, limit(&hs)));
        let dropped = st_host.dropped + st_client.dropped;
        let reordered = st_host.reordered + st_client.reordered;
        assert!(dropped > 0, "expected simulated drops (host {st_host:?}, client {st_client:?})");
        assert!(reordered > 0, "expected simulated reorders (host {st_host:?}, client {st_client:?})");
    }

    /// Issue #39: the interactive rejoin with the window loop's sim worker. The catch-up
    /// bursts run in the frame (a jump: a discontinuity that counts as a step, as on the old
    /// path), the live ticks run on the worker, and the client ends on the host's hash.
    #[test]
    fn interactive_rejoin_on_the_sim_worker_ends_on_the_host_hash() {
        let hs = handshake(6468, 900);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let spare = listener.try_clone().unwrap();
            let mut host = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            host.enable_rejoin(Some(spare), &hs_host, Duration::from_secs(20)).unwrap();
            play(&mut host, &hs_host)
        });
        let (c, chs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        play_until(c, &chs, 330);
        let (c, rhs) =
            LockstepClient::connect_rejoin_via_retry(&Reconnect::Tcp(addr), 1, Duration::from_secs(30)).unwrap();
        let mut session = PlaySession::new(world(&rhs), 1, false, 1);
        session.muted = true;
        session.sim_async.enabled = true;
        let handle = NetHandle::start_rejoined(&session.world, &rhs, Box::new(c)).unwrap();
        handle.clone().attach(&mut session);
        let end = limit(&hs);
        let mut clock = crate::interp::SimClock::new();
        let (mut jumps, mut worker_frames) = (0, 0);
        let t0 = Instant::now();
        while session.world.tick() < end || session.sim_async.in_flight() {
            assert!(t0.elapsed() < Duration::from_secs(60), "stuck at tick {}", session.world.tick());
            assert!(handle.failure_banner().is_none(), "{:?}", handle.failure_banner());
            let before = session.world.tick();
            let active = session.sim_active();
            let d = session.drive_sim(&mut clock, 0.1, active || session.sim_async.in_flight(), |_| {});
            if d.discontinuity {
                jumps += 1;
                assert!(d.steps > 0, "a catch-up jump {before} -> {} reported no step", session.world.tick());
            }
            if d.in_flight {
                worker_frames += 1;
            }
            if session.world.tick() >= end && !session.sim_async.in_flight() {
                break;
            }
            std::thread::sleep(Duration::from_micros(500));
        }
        assert!(jumps > 0, "no catch-up burst");
        assert!(worker_frames > 0, "no live tick ran on the worker");
        let (h_host, _) = host.join().unwrap();
        assert_eq!(session.world.state_hash(), h_host);
    }

    /// Interactive rejoin: the window path re-simulates behind the overlay, then plays live,
    /// and the session's recording covers the whole match (it replays to the final hash).
    #[test]
    fn interactive_rejoin_resimulates_behind_the_overlay_and_records_the_whole_match() {
        let hs = handshake(6467, 900);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let spare = listener.try_clone().unwrap();
            let mut host = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            host.enable_rejoin(Some(spare), &hs_host, Duration::from_secs(20)).unwrap();
            play(&mut host, &hs_host)
        });
        let (c, chs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        play_until(c, &chs, 330);
        let (c, rhs) =
            LockstepClient::connect_rejoin_via_retry(&Reconnect::Tcp(addr), 1, Duration::from_secs(30)).unwrap();
        assert!(rhs.join_turn >= 110);
        let mut session = PlaySession::new(world(&rhs), 1, false, 1);
        let handle = NetHandle::start_rejoined(&session.world, &rhs, Box::new(c)).unwrap();
        handle.clone().attach(&mut session);
        let banner = handle.reconnect_banner().expect("overlay while re-simulating");
        assert!(banner.contains("RE-SIMULATING 0 %"), "{banner}");
        let end = limit(&hs);
        let t0 = Instant::now();
        let mut live_at = None;
        while session.world.tick() < end {
            assert!(t0.elapsed() < Duration::from_secs(60), "stuck at tick {}", session.world.tick());
            assert!(handle.failure_banner().is_none(), "{:?}", handle.failure_banner());
            session.step_sim();
            if live_at.is_none() && handle.reconnect_banner().is_none() {
                live_at = Some(session.world.tick());
            }
        }
        let join_tick = rhs.join_turn * TURN_TICKS;
        assert!(live_at.is_some_and(|t| t >= join_tick), "overlay gone at {live_at:?}, join tick {join_tick}");
        let (h_host, _) = host.join().unwrap();
        assert_eq!(session.world.state_hash(), h_host);

        // The recording starts at tick 0, not at the rejoin.
        let rec = session.recorder.as_ref().unwrap();
        let rep = rec.to_replay("LOOP", &session.world);
        assert!(rep.commands.iter().any(|c| c.tick < join_tick && c.army == 1), "army 1's pre-drop commands");
        assert!(rep.checkpoints.iter().any(|c| c.tick < join_tick), "{:?}", rep.checkpoints);
        let mut w = world(&hs);
        let (mut ci, mut cp) = (0, 0);
        while w.tick() < rep.final_tick {
            while ci < rep.commands.len() && rep.commands[ci].tick == w.tick() {
                w.issue(rep.commands[ci].army, rep.commands[ci].command.clone());
                ci += 1;
            }
            w.step();
            while cp < rep.checkpoints.len() && rep.checkpoints[cp].tick == w.tick() {
                assert_eq!(w.state_hash(), rep.checkpoints[cp].hash, "checkpoint at tick {}", w.tick());
                cp += 1;
            }
        }
        assert_eq!(cp, rep.checkpoints.len());
        assert_eq!(w.state_hash(), h_host, "the rejoined client's replay reaches the final hash");
    }
}
