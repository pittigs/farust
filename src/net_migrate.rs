//! Phase 65: host migration for the star-topology lockstep (`net::migrate`).
//!
//! Every non-observer client wraps its transport in a [`MigratingClient`]. It binds a small
//! TCP *migration listener* at the start of the match and announces it once in its first
//! packet ([`NetControl::MigrateAddr`]); the address reaches every peer inside the bundles, so
//! all peers hold the same directory. When the relay (host) drops:
//!
//! 1. Every survivor elects the **lowest remaining player army** that announced an address
//!    (the armies with a hash in its last bundle, minus the lost host). The elected peer
//!    becomes the new relay; everyone else connects to it — directly at the announced
//!    address, or for invite-code matches via the rendezvous under a code derived from the
//!    match code and the new host's army ([`migration_code`], TCP relay fallback included).
//! 2. Each follower sends a hello: its army, the lost host, the next bundle turn it expects
//!    and its last bundle. Peers already hold every bundle up to their last turn; in a star
//!    they differ by at most one (the relay may die mid-broadcast), so the new host takes the
//!    newest bundle it sees and the **agreed resume turn** is the turn after it.
//! 3. The new host answers each follower with the resume turn (plus the missing bundle for a
//!    follower one turn behind), then relays from that turn on. Its first bundle announces
//!    `Dropped(lost host)` (and any survivor that never arrived), so — per the Phase 21 drop
//!    rule — the lost host's army goes to the deterministic takeover AI on every peer at that
//!    turn. Followers re-send the packet the old host never bundled; the match continues with
//!    every hash still verified.
//!
//! Survivors may notice the loss up to [`NET_TIMEOUT`] apart (closed socket vs. silent link),
//! so the new host gathers for `NET_TIMEOUT + wait` (ending early once all expected survivors
//! arrived) and followers wait for it correspondingly long; hellos reaching a peer that is
//! still served by that host are held until it notices the loss. A hello that comes too late
//! (the migration resumed without its sender) gets a `Closed` reply and the sender ends instead
//! of hosting a match of its own.
//!
//! The result is bit-identical to an uninterrupted relay in which the lost host's player
//! simply disconnected at the resume turn (tested against an in-memory relay that never
//! fails). After a migration the session runs over TCP (direct or rendezvous relay), keeps
//! the current input delay (no adaptive changes), and the new host accepts Phase 45 rejoins
//! only while gathering (from peers that never received bundle 0); game speed stays
//! host-army-0-only, so it is fixed after army 0 is lost.
//!
//! A peer that never received bundle 0 (host lost during the first turn) has no
//! directory, so it falls back to the handshake lineup (SEB-28): the lowest survivor
//! hosts, and the rest fetch the missing history from it through the rejoin protocol on
//! invite-code matches (the new host serves rejoins while gathering). A direct peer that
//! is not the lowest survivor still ends — nobody knows its address and it knows nobody's
//! (fixing that needs a wire change: the handshake would have to carry the migration
//! addresses, or the new host would have to dial the missing peer) — as does every
//! survivor of a direct match where nobody received bundle 0. A Phase 45 rejoiner still
//! re-simulating its history is not yet a member and keeps today's error: serving it
//! would need the relay to keep the full history plus a world rebuild on its side.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{
    Broadcaster, Handshake, LinkStatus, LockstepClient, MAX_FRAME_BYTES, MSG_REJOIN, NET_TIMEOUT, NetControl,
    OBSERVER_ARMY_BASE, PROTOCOL_VERSION, PeerStream, Reconnect, RejoiningClient, SYSTEM_SENDER, TurnBundle,
    TurnPacket, TurnTransport, canonicalize_bundle, decode_rejoin, decode_turn, decode_turn_bundle, encode_turn,
    encode_turn_bundle, is_observer, read_frame, send_rejoin_state_to, write_frame,
};
use crate::replay::{read_str, read_u8, read_u32, read_u64, write_str};
use crate::skirmish::ArmyId;
use crate::udp_transport::{NetemConfig, NetemStats};

const MSG_MIGRATE_HELLO: u8 = 9;
const MSG_MIGRATE_RESUME: u8 = 10;
const MSG_MIGRATE_REJECT: u8 = 11;
const MSG_MIGRATE_CLOSED: u8 = 12;
/// Extra time a new host waits for the other survivors beyond the loss-detection skew.
///
/// Survivors notice a lost host at different times: a closed TCP socket or a UDP close is
/// immediate, a silent link only fails after [`NET_TIMEOUT`] (the UDP idle timeout is the
/// same 60 s). So the new host gathers for `NET_TIMEOUT + wait` (it stops as soon as every
/// expected survivor arrived), and a follower waits for the elected host to notice the loss
/// too and finish gathering ([`MigrationConfig::follow_timeout`]) before giving up on it —
/// giving up earlier splits the match in two.
pub const DEFAULT_MIGRATE_WAIT: Duration = Duration::from_secs(20);
/// Phase 107: newest encoded bundles a player keeps for a broadcast handoff (the old host's
/// upload may lag behind the match; the new host back-fills from these).
pub const HANDOFF_RING: usize = crate::rendezvous::MAX_HANDOFF_TAIL;
/// Same alphabet as the rendezvous invite codes (no 0/O/1/I).
const CODE_ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Host-migration settings of one client.
#[derive(Debug, Clone)]
pub struct MigrationConfig {
    /// `false` = Phase 21 behaviour (losing the host ends the match for this peer).
    pub enabled: bool,
    /// Migration listener port (0 = any free port).
    pub port: u16,
    /// Invite-code matches: `(rendezvous address, match code)`; the new host registers
    /// [`migration_code`] there and followers reach it through it.
    pub rendezvous: Option<(String, String)>,
    /// Followers skip the direct addresses and use the rendezvous TCP relay.
    pub force_relay: bool,
    /// Slack on top of the loss-detection skew (see [`DEFAULT_MIGRATE_WAIT`]).
    pub wait: Duration,
    /// How long a Phase 64 [`RejoiningClient`] retries the same host before the survivors
    /// migrate (default [`REJOIN_WINDOW_UNDER_MIGRATION`]).
    pub rejoin_window: Duration,
    /// Phase 107: rendezvous on which this peer, once it becomes the host, takes over the
    /// match's orphaned broadcast upload (`None` = no handoff; players keep their newest
    /// [`HANDOFF_RING`] bundles for it).
    pub broadcast_handoff: Option<String>,
    /// Test override for [`MigrationConfig::gather_timeout`] (a have-not host with nobody
    /// arriving would otherwise wait out the whole loss-detection slack).
    #[cfg(test)]
    pub(crate) gather_override: Option<Duration>,
}

impl MigrationConfig {
    /// How long a new host gathers the other survivors.
    fn gather_timeout(&self) -> Duration {
        #[cfg(test)]
        if let Some(g) = self.gather_override {
            return g;
        }
        NET_TIMEOUT + self.wait
    }

    /// How long a follower waits for the elected host: it may notice the loss up to
    /// [`NET_TIMEOUT`] later, then gathers.
    fn follow_timeout(&self) -> Duration {
        NET_TIMEOUT + self.gather_timeout() + Duration::from_secs(15)
    }
}

impl Default for MigrationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 0,
            rendezvous: None,
            force_relay: false,
            wait: DEFAULT_MIGRATE_WAIT,
            rejoin_window: REJOIN_WINDOW_UNDER_MIGRATION,
            broadcast_handoff: None,
            #[cfg(test)]
            gather_override: None,
        }
    }
}

/// One completed host migration as seen by this peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Migration {
    /// First turn relayed by the new host (its bundle announces `Dropped(old_host)`).
    pub resume_turn: u64,
    pub old_host: ArmyId,
    pub new_host: ArmyId,
    /// This peer lacked bundle `resume_turn - 1` and received it during the migration.
    pub caught_up: bool,
}

/// Rendezvous code a migrated host registers (derived from the match code and its army, so
/// every survivor computes the same one without talking to anybody).
pub fn migration_code(code: &str, new_host: ArmyId) -> String {
    let norm = crate::rendezvous::normalize_code(code).unwrap_or_else(|| code.trim().to_ascii_uppercase());
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in norm.bytes().chain([0xA5, new_host]) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    h ^= h >> 31;
    let mut out = String::with_capacity(9);
    for i in 0..8 {
        if i == 4 {
            out.push('-');
        }
        out.push(CODE_ALPHABET[(h & 31) as usize] as char);
        h >>= 5;
    }
    out
}

// ---------------------------------------------------------------------------
// Migration frames (on the follower → new host TCP connection)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hello {
    army: ArmyId,
    old_host: ArmyId,
    /// Next bundle turn this peer expects (= bundles it holds).
    next_turn: u64,
    /// Encoded bundle `next_turn - 1`.
    last: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Resume {
    Go {
        turn: u64,
        bundle: Option<Vec<u8>>,
    },
    /// Try the next candidate.
    Reject(String),
    /// The migration this hello belongs to is over (it resumed without the sender, or the
    /// sender lost a host that is still running): the sender must not try further.
    Closed(String),
}

fn write_blob(out: &mut Vec<u8>, blob: Option<&[u8]>) {
    match blob {
        Some(b) => {
            out.push(1);
            out.extend_from_slice(&(b.len() as u32).to_le_bytes());
            out.extend_from_slice(b);
        }
        None => out.push(0),
    }
}

fn read_blob(data: &[u8], pos: &mut usize) -> Result<Option<Vec<u8>>, String> {
    match read_u8(data, pos)? {
        0 => Ok(None),
        1 => {
            let n = read_u32(data, pos)? as usize;
            if n > MAX_FRAME_BYTES || *pos + n > data.len() {
                return Err(format!("invalid migration bundle length {n}"));
            }
            let b = data[*pos..*pos + n].to_vec();
            *pos += n;
            Ok(Some(b))
        }
        f => Err(format!("invalid migration bundle flag {f}")),
    }
}

fn encode_hello(h: &Hello) -> Vec<u8> {
    let mut out = vec![MSG_MIGRATE_HELLO];
    out.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out.push(h.army);
    out.push(h.old_host);
    out.extend_from_slice(&h.next_turn.to_le_bytes());
    write_blob(&mut out, h.last.as_deref());
    out
}

fn decode_hello(data: &[u8]) -> Result<Hello, String> {
    let mut pos = 0;
    if read_u8(data, &mut pos)? != MSG_MIGRATE_HELLO {
        return Err("expected host-migration hello".to_string());
    }
    let v = read_u32(data, &mut pos)?;
    if v != PROTOCOL_VERSION {
        return Err(format!("migration protocol mismatch: peer v{v}, local v{PROTOCOL_VERSION}"));
    }
    let h = Hello {
        army: read_u8(data, &mut pos)?,
        old_host: read_u8(data, &mut pos)?,
        next_turn: read_u64(data, &mut pos)?,
        last: read_blob(data, &mut pos)?,
    };
    if pos != data.len() {
        return Err("migration hello has trailing bytes".to_string());
    }
    Ok(h)
}

fn encode_resume(r: &Resume) -> Vec<u8> {
    match r {
        Resume::Go { turn, bundle } => {
            let mut out = vec![MSG_MIGRATE_RESUME];
            out.extend_from_slice(&turn.to_le_bytes());
            write_blob(&mut out, bundle.as_deref());
            out
        }
        Resume::Reject(why) | Resume::Closed(why) => {
            let tag = if matches!(r, Resume::Reject(_)) { MSG_MIGRATE_REJECT } else { MSG_MIGRATE_CLOSED };
            let mut out = vec![tag];
            write_str(&mut out, why);
            out
        }
    }
}

fn decode_resume(data: &[u8]) -> Result<Resume, String> {
    let mut pos = 0;
    let r = match read_u8(data, &mut pos)? {
        MSG_MIGRATE_RESUME => Resume::Go { turn: read_u64(data, &mut pos)?, bundle: read_blob(data, &mut pos)? },
        MSG_MIGRATE_REJECT => Resume::Reject(read_str(data, &mut pos)?),
        MSG_MIGRATE_CLOSED => Resume::Closed(read_str(data, &mut pos)?),
        t => return Err(format!("unexpected migration reply tag {t}")),
    };
    if pos != data.len() {
        return Err("migration reply has trailing bytes".to_string());
    }
    Ok(r)
}

fn reject(mut s: TcpStream, why: &str) {
    eprintln!("host migration: refused a follower ({why})");
    let _ = write_frame(&mut s, &encode_resume(&Resume::Reject(why.to_string())));
}

fn close(mut s: TcpStream, why: &str) {
    eprintln!("host migration: turned away a follower ({why})");
    let _ = write_frame(&mut s, &encode_resume(&Resume::Closed(why.to_string())));
}

// ---------------------------------------------------------------------------
// Migration listener
// ---------------------------------------------------------------------------

type HelloMsg = (TcpStream, Hello);

/// Accepts follower connections for the whole match (it only matters once this peer becomes
/// the host); each connection's hello is read off-thread and queued.
struct MigrationListener {
    /// Announced address (the IP this peer reaches the host from).
    addr: SocketAddr,
    /// Actually bound address (for rendezvous registration).
    bound: SocketAddr,
    tx: Sender<HelloMsg>,
    rx: Receiver<HelloMsg>,
    /// SEB-28: rejoin requests (`MSG_REJOIN`) from peers that never received bundle 0.
    rejoin_tx: Sender<(PeerStream, ArmyId)>,
    rejoin_rx: Receiver<(PeerStream, ArmyId)>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MigrationListener {
    fn bind(ip: IpAddr, port: u16) -> Result<Self, String> {
        let bind_ip: IpAddr = if ip.is_loopback() {
            ip
        } else if ip.is_ipv4() {
            Ipv4Addr::UNSPECIFIED.into()
        } else {
            Ipv6Addr::UNSPECIFIED.into()
        };
        let listener =
            TcpListener::bind((bind_ip, port)).map_err(|e| format!("migration listener {bind_ip}:{port}: {e}"))?;
        let bound = listener.local_addr().map_err(|e| format!("migration listener: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking failed: {e}"))?;
        let (tx, rx) = mpsc::channel();
        let (rejoin_tx, rejoin_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (atx, artx, astop) = (tx.clone(), rejoin_tx.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            while !astop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((s, _)) => spawn_migrate_reader(s, atx.clone(), artx.clone()),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => return,
                }
            }
        });
        Ok(Self {
            addr: SocketAddr::new(ip, bound.port()),
            bound,
            tx,
            rx,
            rejoin_tx,
            rejoin_rx,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for MigrationListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn spawn_migrate_reader(mut s: TcpStream, tx: Sender<HelloMsg>, rejoin_tx: Sender<(PeerStream, ArmyId)>) {
    std::thread::spawn(move || {
        let _ = s.set_nonblocking(false);
        let _ = s.set_nodelay(true);
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        let raw = match read_frame(&mut s) {
            Ok(raw) => raw,
            Err(e) => {
                eprintln!("host migration: ignored connection ({e})");
                return;
            }
        };
        if raw.first() == Some(&MSG_REJOIN) {
            // SEB-28: a peer that never received bundle 0 fetches the history through
            // the rejoin protocol instead of offering a hello.
            match decode_rejoin(&raw) {
                Ok(army) => {
                    let _ = rejoin_tx.send((PeerStream::Tcp(s), army));
                }
                Err(e) => eprintln!("host migration: ignored connection ({e})"),
            }
            return;
        }
        match decode_hello(&raw) {
            Ok(h) => {
                let _ = tx.send((s, h));
            }
            Err(e) => eprintln!("host migration: ignored connection ({e})"),
        }
    });
}

/// Local IP this machine uses to reach `peer` (no packet is sent).
fn route_ip(peer: SocketAddr) -> IpAddr {
    if peer.ip().is_loopback() {
        return peer.ip();
    }
    let any: IpAddr = if peer.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    UdpSocket::bind((any, 0))
        .and_then(|s| {
            s.connect(peer)?;
            s.local_addr()
        })
        .map(|a| a.ip())
        .ok()
        .filter(|ip| !ip.is_unspecified())
        .unwrap_or(Ipv4Addr::LOCALHOST.into())
}

fn announce_ip(stream: &PeerStream) -> IpAddr {
    match stream {
        PeerStream::Tcp(s) => match s.local_addr() {
            Ok(a) if !a.ip().is_unspecified() => a.ip(),
            _ => s.peer_addr().map(route_ip).unwrap_or(Ipv4Addr::LOCALHOST.into()),
        },
        PeerStream::Udp(c) => route_ip(c.peer_addr()),
        PeerStream::Pinged(l) => match l.local_addr() {
            Some(a) if !a.ip().is_unspecified() => a.ip(),
            _ => Ipv4Addr::LOCALHOST.into(),
        },
    }
}

// ---------------------------------------------------------------------------
// Relay run by a migrated host
// ---------------------------------------------------------------------------

/// Star relay of a migrated host: the Phase 21 drop rule, no rejoin, fixed input delay.
struct Relay {
    clients: Vec<(ArmyId, PeerStream)>,
    local: ArmyId,
    next_turn: u64,
    /// System controls for the next bundle (the `Dropped` notices of the migration).
    carry: Vec<(ArmyId, NetControl)>,
    /// Phase 110: in-game chat flood guard, as on the original host.
    chat_throttle: crate::chat::ChatThrottle,
    /// Test hook: at this turn send the bundle only to these armies, then die.
    #[cfg(test)]
    die_at: Option<(u64, Vec<ArmyId>)>,
}

impl Relay {
    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
        let turn = self.next_turn;
        if pkt.turn != turn {
            return Err(format!("host submitted turn {} but expected {turn}", pkt.turn));
        }
        let local = self.local;
        let mut hashes = vec![(local, pkt.hash)];
        let mut batches = vec![(local, pkt.commands)];
        let mut controls = std::mem::take(&mut self.carry);
        controls.extend(pkt.controls.into_iter().filter(NetControl::peer_may_send).map(|c| (local, c)));
        let mut dropped = Vec::new();
        for (army, stream) in &mut self.clients {
            match stream.read_frame().and_then(|raw| decode_turn(&raw)) {
                Ok(p) if p.turn == turn => {
                    hashes.push((*army, p.hash));
                    batches.push((*army, p.commands));
                    let a = *army;
                    controls.extend(p.controls.into_iter().filter(NetControl::peer_may_send).map(|c| (a, c)));
                }
                other => {
                    let why = match other {
                        Ok(p) => format!("sent turn {} at turn {turn}", p.turn),
                        Err(e) => e,
                    };
                    eprintln!("lockstep host: army {army} disconnected at turn {turn} ({why}); AI takes over");
                    stream.shutdown();
                    dropped.push(*army);
                }
            }
        }
        if !dropped.is_empty() {
            self.clients.retain(|(a, _)| !dropped.contains(a));
            controls.extend(dropped.iter().map(|&a| (SYSTEM_SENDER, NetControl::Dropped(a))));
        }
        self.chat_throttle.filter(&mut controls, crate::net::chat_text);
        let bundle = canonicalize_bundle(TurnBundle { turn, hashes, batches, controls });
        let encoded = encode_turn_bundle(&bundle);
        #[cfg(test)]
        if let Some((t, to)) = &self.die_at
            && *t == turn
        {
            for (army, stream) in &mut self.clients {
                if to.contains(army) {
                    let _ = stream.write_frame(&encoded);
                    stream.deliver_then_close();
                }
            }
            for (_, stream) in &self.clients {
                stream.shutdown();
            }
            self.clients.clear();
            return Err(format!("relay killed by the test at turn {turn}"));
        }
        for (army, stream) in &mut self.clients {
            if let Err(e) = stream.write_frame(&encoded) {
                eprintln!("lockstep host: send to army {army} failed: {e}");
                stream.shutdown();
            }
        }
        self.next_turn += 1;
        Ok(bundle)
    }
}

// ---------------------------------------------------------------------------
// Migrating client transport
// ---------------------------------------------------------------------------

/// Reconnect window of a Phase 64 [`RejoiningClient`] under migration: a short outage is
/// bridged by rejoining the same host; a host that stays unreachable this long is gone and
/// the survivors migrate (well inside the survivors' `NET_TIMEOUT` gathering slack).
pub const REJOIN_WINDOW_UNDER_MIGRATION: Duration = Duration::from_secs(10);

/// The connection the match started on: a plain client, or (Phase 64) one that first tries to
/// rejoin the same host when its link breaks and only reports a loss once that fails.
pub enum InitialLink {
    Plain(LockstepClient),
    Rejoining(RejoiningClient),
}

impl From<LockstepClient> for InitialLink {
    fn from(c: LockstepClient) -> Self {
        Self::Plain(c)
    }
}

impl From<RejoiningClient> for InitialLink {
    fn from(c: RejoiningClient) -> Self {
        Self::Rejoining(c)
    }
}

impl InitialLink {
    fn client(&self) -> &LockstepClient {
        match self {
            Self::Plain(c) => c,
            Self::Rejoining(r) => r.client(),
        }
    }

    fn netem_stats(&self) -> Option<NetemStats> {
        self.client().netem_stats()
    }

    fn ping_board(&self) -> Option<crate::net::PingBoard> {
        self.client().ping_board()
    }

    fn link_status(&self) -> Option<LinkStatus> {
        match self {
            Self::Plain(_) => None,
            Self::Rejoining(r) => r.link_status(),
        }
    }

    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
        match self {
            Self::Plain(c) => c.exchange(pkt),
            Self::Rejoining(r) => r.exchange(pkt),
        }
    }
}

enum Link {
    /// The connection the match started on (TCP, UDP or rendezvous relay).
    Initial(InitialLink),
    /// Follower of a migrated host.
    Follower(PeerStream),
    /// This peer is the (migrated) host.
    Host(Relay),
}

/// Client transport that survives the loss of its host (see the module docs). Drop-in for
/// [`LockstepClient`] wherever a [`TurnTransport`] is taken.
pub struct MigratingClient {
    link: Link,
    local_army: ArmyId,
    host_army: ArmyId,
    /// Next bundle turn (= bundles received so far).
    next_turn: u64,
    /// Encoded bundle `next_turn - 1`.
    last_bundle: Option<Vec<u8>>,
    /// Armies with a hash in the last bundle (the peers alive at that turn).
    members: Vec<ArmyId>,
    /// Announced migration listeners, from the bundles (identical on every peer).
    dir: BTreeMap<ArmyId, SocketAddr>,
    /// Own listener address until it came back in a bundle.
    announce: Option<SocketAddr>,
    listener: Option<MigrationListener>,
    /// Hellos about the current host that arrived while it still works for this peer (the
    /// sender noticed its loss first); [`Self::become_host`] takes them first.
    held: Vec<HelloMsg>,
    cfg: MigrationConfig,
    map_id: String,
    /// SEB-28: the match handshake (the lineup when no bundle was ever received, and the
    /// handshake served to a peer that never received bundle 0).
    handshake: Handshake,
    migrations: Vec<Migration>,
    /// Phase 107: newest encoded bundles (for a broadcast handoff), oldest first.
    ring: VecDeque<(u64, Vec<u8>)>,
    /// Phase 107: this peer just became the host; take over the broadcast after this bundle.
    resume_broadcast: bool,
    /// Phase 107: the broadcast upload this peer took over as the new host.
    broadcast: Option<Broadcaster>,
    /// Test hook forwarded to the relay if this peer becomes the host.
    #[cfg(test)]
    pub(super) kill_relay_at: Option<(u64, Vec<ArmyId>)>,
    #[cfg(test)]
    pub(super) hooks: TestHooks,
}

/// Event hooks that let a test order the survivors' loss detection (no sleeps).
#[cfg(test)]
#[derive(Default)]
pub(super) struct TestHooks {
    /// Block on losing the host until this fires (late loss detection).
    pub hold_before_migrate: Option<Receiver<()>>,
    /// Fired when this peer, as the new host, starts gathering the survivors.
    pub on_gather: Option<Sender<()>>,
    /// Fired when this peer sent its hello to an elected host.
    pub on_hello_sent: Option<Sender<()>>,
}

impl MigratingClient {
    /// Wraps a connected client. Observers follow migrations but never host; a player binds
    /// its migration listener now (a bind failure only disables hosting for this peer).
    /// A Phase 64 [`RejoiningClient`] keeps rejoining the same host first, for at most
    /// `cfg.rejoin_window` while migration is enabled.
    pub fn new(client: impl Into<InitialLink>, hs: &super::Handshake, cfg: MigrationConfig) -> Self {
        let mut client = client.into();
        if cfg.enabled
            && let InitialLink::Rejoining(r) = &mut client
        {
            r.set_window(cfg.rejoin_window);
        }
        let local_army = client.client().local_army;
        let next_turn = client.client().next_turn;
        let mut listener = None;
        if cfg.enabled && !is_observer(local_army) {
            match MigrationListener::bind(announce_ip(&client.client().stream), cfg.port) {
                Ok(l) => listener = Some(l),
                Err(e) => eprintln!("host migration: this peer cannot become host ({e})"),
            }
        }
        Self {
            announce: listener.as_ref().map(|l| l.addr),
            listener,
            held: Vec::new(),
            next_turn,
            link: Link::Initial(client),
            local_army,
            host_army: super::HOST_ARMY,
            last_bundle: None,
            members: Vec::new(),
            dir: BTreeMap::new(),
            cfg,
            map_id: hs.map_id.clone(),
            handshake: hs.clone(),
            migrations: Vec::new(),
            ring: VecDeque::new(),
            resume_broadcast: false,
            broadcast: None,
            #[cfg(test)]
            kill_relay_at: None,
            #[cfg(test)]
            hooks: TestHooks::default(),
        }
    }

    /// Host migrations this peer went through, in order.
    pub fn migrations(&self) -> &[Migration] {
        &self.migrations
    }

    /// Army currently relaying the match.
    #[allow(dead_code)]
    pub fn host_army(&self) -> ArmyId {
        self.host_army
    }

    /// This peer's migration-listener address (what it announces to become host).
    #[cfg(test)]
    pub(super) fn migration_addr(&self) -> Option<SocketAddr> {
        self.listener.as_ref().map(|l| l.addr)
    }

    /// SEB-28: survivors from the handshake lineup (players then initial observers), for a
    /// peer that never received bundle 0 and has no member list yet.
    fn lineup_survivors(&self, old: ArmyId) -> Vec<ArmyId> {
        let players = self.handshake.player_count;
        let observers = self.handshake.observers;
        (0..players)
            .chain((OBSERVER_ARMY_BASE as usize)..(OBSERVER_ARMY_BASE as usize).saturating_add(observers))
            .map(|a| a as ArmyId)
            .filter(|&a| a != old)
            .collect()
    }

    /// Next turn of the wrapped initial link (0 = this peer never exchanged a turn).
    fn initial_next_turn(&self) -> Option<u64> {
        match &self.link {
            Link::Initial(InitialLink::Plain(c)) => Some(c.next_turn),
            Link::Initial(InitialLink::Rejoining(r)) => Some(r.client().next_turn),
            _ => None,
        }
    }

    /// Netem counters of the initial UDP connection (until a migration replaces it).
    pub fn netem_stats(&self) -> Option<NetemStats> {
        match &self.link {
            Link::Initial(c) => c.netem_stats(),
            _ => None,
        }
    }

    /// Phase 107: the broadcast this peer took over as the new host (its code; empty until
    /// the rendezvous accepted the handoff, which runs in the background: call
    /// [`Self::finish_broadcast`] first for the final answer).
    pub fn broadcast_code(&self) -> Option<String> {
        self.broadcast.as_ref().map(Broadcaster::code)
    }

    /// Phase 107: ends a broadcast this peer took over (uploads the rest + the end marker);
    /// `None` when it took over none. A headless peer calls this before exiting.
    pub fn finish_broadcast(&mut self, timeout: Duration) -> Option<bool> {
        self.broadcast.as_mut().map(|b| b.finish(timeout))
    }

    fn observe(&mut self, b: &TurnBundle) {
        self.next_turn = b.turn + 1;
        let encoded = encode_turn_bundle(b);
        if self.cfg.broadcast_handoff.is_some() && !is_observer(self.local_army) {
            if self.ring.len() >= HANDOFF_RING {
                self.ring.pop_front();
            }
            self.ring.push_back((b.turn, encoded.clone()));
        }
        self.last_bundle = Some(encoded);
        self.members = b.hashes.iter().map(|(a, _)| *a).collect();
        for (from, c) in &b.controls {
            if let NetControl::MigrateAddr(addr) = c
                && *from != SYSTEM_SENDER
            {
                self.dir.insert(*from, *addr);
                // Only our *current* listener counts: a rejoiner's history still holds the
                // address of its previous life, which must not suppress the new announcement.
                if *from == self.local_army && self.announce == Some(*addr) {
                    self.announce = None;
                }
            }
        }
    }

    /// Answers hellos that can no longer lead anywhere: while hosting every hello is too
    /// late (its sender was dropped, or lost this live host); while following, hellos about
    /// an earlier host are too late, and ones about the current host are held — this peer
    /// may be the next host once it notices the loss itself.
    fn turn_away_late_hellos(&mut self) {
        let Some(listener) = &self.listener else { return };
        let hosting = matches!(self.link, Link::Host(_));
        if !hosting && !matches!(self.link, Link::Follower(_)) {
            return;
        }
        while let Ok((s, h)) = listener.rx.try_recv() {
            if !hosting && h.old_host == self.host_army {
                self.held.push((s, h));
            } else {
                close(
                    s,
                    &format!("army {} lost host {}, but army {} relays the match", h.army, h.old_host, self.host_army),
                );
            }
        }
    }

    /// The relay is gone: elect the lowest remaining player and continue with it.
    fn migrate(&mut self, pkt: TurnPacket, why: &str) -> Result<TurnBundle, String> {
        let old = self.host_army;
        #[cfg(test)]
        if let Some(rx) = self.hooks.hold_before_migrate.take() {
            let _ = rx.recv();
        }
        eprintln!("host migration: host (army {old}) lost before turn {} ({why})", self.next_turn);
        let candidates: Vec<ArmyId> = self
            .members
            .iter()
            .copied()
            .filter(|&a| a != old && !is_observer(a) && self.dir.contains_key(&a))
            .collect();
        for c in candidates {
            if c == self.local_army {
                return self.become_host(old, pkt);
            }
            match self.follow(c, old, &pkt) {
                Ok(b) => return Ok(b),
                Err(FollowError::Closed(why)) => {
                    return Err(format!("host disconnected ({why}); the migrated match goes on without this peer"));
                }
                Err(FollowError::Retry(e)) => eprintln!("host migration: army {c} unavailable ({e})"),
            }
        }
        // SEB-28: no address for any survivor — this peer never received bundle 0 (the
        // host died during the first broadcast). A fresh peer falls back to the handshake
        // lineup: the lowest survivor hosts (its gather serves hellos and rejoin requests
        // alike), the rest fetch the missing history from it through the rejoin protocol
        // on invite-code matches. A peer already re-simulating a rejoin, and a direct
        // peer that is not the lowest survivor, keep today's error (see the module docs).
        if self.initial_next_turn() == Some(0) {
            let lineup = self.lineup_survivors(old);
            if lineup.iter().filter(|&&a| !is_observer(a)).min() == Some(&self.local_army) {
                return self.become_host(old, pkt);
            }
            if self.cfg.rendezvous.is_some() {
                return self.rejoin_new_host(old, pkt, &lineup, why);
            }
        }
        Err(format!("host disconnected ({why}) and no remaining player could take over"))
    }

    /// SEB-28: invite-code fallback for a peer that never received bundle 0 — round-robin
    /// over the handshake lineup, fetching the missing history from whoever hosts through
    /// the rejoin protocol. Listens for hellos meanwhile: a lower survivor may have died
    /// unseen, in which case an elected peer hosts instead.
    fn rejoin_new_host(
        &mut self,
        old: ArmyId,
        pkt: TurnPacket,
        lineup: &[ArmyId],
        why: &str,
    ) -> Result<TurnBundle, String> {
        let Some((rv, code)) = self.cfg.rendezvous.clone() else {
            return Err(format!("host disconnected ({why}) and no remaining player could take over"));
        };
        let players: Vec<ArmyId> =
            lineup.iter().copied().filter(|&a| !is_observer(a) && a != self.local_army).collect();
        if players.is_empty() {
            return Err(format!("host disconnected ({why}) and no remaining player could take over"));
        }
        let deadline = Instant::now() + self.cfg.follow_timeout();
        let mut last_err = String::from("no candidate answered");
        loop {
            if let Some(listener) = &self.listener {
                let mut elected = false;
                for (s, h) in listener.rx.try_iter() {
                    if h.old_host == old && h.army != self.local_army {
                        elected = true;
                    }
                    self.held.push((s, h));
                }
                if elected {
                    return self.become_host(old, pkt);
                }
            }
            for &c in &players {
                let target = Reconnect::Code {
                    rendezvous: rv.clone(),
                    code: migration_code(&code, c),
                    relay: self.cfg.force_relay,
                    udp: false,
                    netem: NetemConfig::default(),
                };
                match LockstepClient::connect_rejoin_via(&target, self.local_army) {
                    Ok((mut client, hs)) => {
                        // The history replays through a fresh link (this peer never stepped);
                        // afterwards it is a plain follower of the new host.
                        let b = client.exchange(pkt)?;
                        self.observe(&b);
                        self.link = Link::Initial(InitialLink::Plain(client));
                        self.host_army = c;
                        self.migrations.push(Migration {
                            resume_turn: hs.join_turn,
                            old_host: old,
                            new_host: c,
                            caught_up: hs.join_turn > 0,
                        });
                        return Ok(b);
                    }
                    Err(e) => {
                        if e.contains("mismatch") || super::handshake_refused(&e) {
                            return Err(e);
                        }
                        last_err = e;
                    }
                }
            }
            if Instant::now() >= deadline {
                return Err(format!("host disconnected ({last_err}) and no remaining player could take over"));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Connects to the elected host `c` (direct or via the rendezvous) and sends the hello.
    fn connect_new_host(&self, c: ArmyId, old: ArmyId) -> Result<(TcpStream, Resume), String> {
        let mut stream = match &self.cfg.rendezvous {
            Some((rv, code)) => {
                let mc = migration_code(code, c);
                // The new host registers once it noticed the loss itself.
                let deadline = Instant::now() + NET_TIMEOUT + self.cfg.wait;
                loop {
                    match crate::rendezvous::connect_via_code(rv, &mc, self.cfg.force_relay, Duration::from_millis(800))
                    {
                        Ok((s, _)) => break s,
                        Err(e) if Instant::now() >= deadline => return Err(e),
                        Err(_) => std::thread::sleep(Duration::from_millis(100)),
                    }
                }
            }
            None => {
                let addr = self.dir.get(&c).ok_or("no migration address")?;
                TcpStream::connect_timeout(addr, Duration::from_secs(3)).map_err(|e| format!("connect {addr}: {e}"))?
            }
        };
        let _ = stream.set_nodelay(true);
        let _ = stream.set_write_timeout(Some(NET_TIMEOUT));
        let _ = stream.set_read_timeout(Some(self.cfg.follow_timeout()));
        let hello =
            Hello { army: self.local_army, old_host: old, next_turn: self.next_turn, last: self.last_bundle.clone() };
        write_frame(&mut stream, &encode_hello(&hello))?;
        #[cfg(test)]
        if let Some(tx) = &self.hooks.on_hello_sent {
            let _ = tx.send(());
        }
        let resume = decode_resume(&read_frame(&mut stream)?)?;
        let _ = stream.set_read_timeout(Some(NET_TIMEOUT));
        Ok((stream, resume))
    }

    fn follow(&mut self, c: ArmyId, old: ArmyId, pkt: &TurnPacket) -> Result<TurnBundle, FollowError> {
        let (stream, resume) = self.connect_new_host(c, old)?;
        let (resume, bundle) = match resume {
            Resume::Go { turn, bundle } => (turn, bundle),
            Resume::Reject(why) => return Err(FollowError::Retry(format!("refused: {why}"))),
            Resume::Closed(why) => return Err(FollowError::Closed(format!("army {c}: {why}"))),
        };
        let mut stream = PeerStream::Tcp(stream);
        let caught_up = resume == self.next_turn + 1;
        let b = if caught_up {
            let b = decode_turn_bundle(&bundle.ok_or("the new host sent no catch-up bundle")?)?;
            if b.turn != self.next_turn {
                return Err(format!("catch-up bundle for turn {} (want {})", b.turn, self.next_turn).into());
            }
            b
        } else if resume == self.next_turn {
            follower_exchange(&mut stream, pkt, self.next_turn)?
        } else {
            return Err(format!("new host resumes at turn {resume}, this peer is at turn {}", self.next_turn).into());
        };
        eprintln!("host migration: army {c} is the new host from turn {resume}; army {old} goes to the AI");
        self.forget_pings();
        self.link = Link::Follower(stream);
        self.host_army = c;
        self.migrations.push(Migration { resume_turn: resume, old_host: old, new_host: c, caught_up });
        Ok(b)
    }

    /// This peer is the lowest remaining player: gather the followers, agree on the resume
    /// turn and relay from there.
    fn become_host(&mut self, old: ArmyId, pkt: TurnPacket) -> Result<TurnBundle, String> {
        let local = self.local_army;
        let listener = self.listener.as_ref().ok_or("no migration listener")?;
        let _reg = match &self.cfg.rendezvous {
            Some((rv, code)) => {
                let tx = listener.tx.clone();
                let rtx = listener.rejoin_tx.clone();
                let reg = crate::rendezvous::HostRegistration::register_with_code(
                    rv,
                    listener.bound,
                    &migration_code(code, local),
                    "Host",
                    &self.map_id,
                    Duration::from_secs(4),
                    Box::new(move |s, _| spawn_migrate_reader(s, tx.clone(), rtx.clone())),
                );
                reg.map_err(|e| eprintln!("host migration: rendezvous registration failed ({e}); direct only")).ok()
            }
            None => None,
        };
        eprintln!("host migration: army {local} takes over as host");
        // Newest bundle any survivor holds; the turn after it is where the match resumes.
        let mut best_turn = self.next_turn;
        let mut best = self.last_bundle.clone();
        let survivors = |hashes: &mut dyn Iterator<Item = ArmyId>| -> BTreeSet<ArmyId> {
            hashes.filter(|&a| a != old && a != local).collect()
        };
        // SEB-28: a new host that never received bundle 0 has no member list yet; wait
        // for the handshake lineup instead (shrinks to the first bundle's survivors when
        // a hello brings one).
        let mut expected = if self.members.is_empty() {
            self.lineup_survivors(old).into_iter().filter(|&a| a != local).collect()
        } else {
            survivors(&mut self.members.iter().copied())
        };
        let mut arrived: BTreeMap<ArmyId, HelloMsg> = BTreeMap::new();
        let mut rejoined: Vec<(PeerStream, ArmyId)> = Vec::new();
        let mut held = std::mem::take(&mut self.held);
        #[cfg(test)]
        if let Some(tx) = self.hooks.on_gather.take() {
            let _ = tx.send(());
        }
        let deadline = Instant::now() + self.cfg.gather_timeout();
        let all_here =
            |expected: &BTreeSet<ArmyId>, arrived: &BTreeMap<ArmyId, HelloMsg>, rejoined: &[(PeerStream, ArmyId)]| {
                expected.iter().all(|a| arrived.contains_key(a) || rejoined.iter().any(|(_, w)| *w == *a))
            };
        loop {
            // SEB-28: drain rejoin requests (peers that never received bundle 0 fetch the
            // history through the rejoin protocol); they carry no bundle, so `best` stands.
            // Poll both queues: blocking on hellos alone would starve rejoins (and miss
            // the gather entirely when only rejoins arrive).
            for (s, want) in listener.rejoin_rx.try_iter() {
                if want == local {
                    continue;
                }
                rejoined.push((s, want));
            }
            if all_here(&expected, &arrived, &rejoined) {
                break;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let next = match held.pop() {
                Some(m) => Ok(m),
                None => listener.rx.recv_timeout(left.min(Duration::from_millis(100))),
            };
            let (s, h) = match next {
                Ok(m) => m,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if h.old_host != old {
                close(s, &format!("army {} lost host {}, but this migration replaces host {old}", h.army, h.old_host));
                continue;
            }
            // Membership is checked at the end: a later hello may carry a newer bundle whose
            // survivor set includes this army (e.g. one that rejoined in that very bundle).
            if h.army == local || arrived.contains_key(&h.army) {
                reject(s, &format!("army {} is already connected", h.army));
                continue;
            }
            if h.next_turn > best_turn {
                match h.last.as_deref().map(decode_turn_bundle) {
                    Some(Ok(b)) if b.turn + 1 == h.next_turn => {
                        best_turn = h.next_turn;
                        best = h.last.clone();
                        expected = survivors(&mut b.hashes.iter().map(|(a, _)| *a));
                    }
                    _ => {
                        reject(s, "inconsistent last bundle");
                        continue;
                    }
                }
            }
            arrived.insert(h.army, (s, h));
        }
        // SEB-28: a new host that never received bundle 0 either, and that nobody
        // followed, has no match state to preserve (a direct match where every survivor
        // missed bundle 0): end instead of relaying alone with frozen armies.
        if self.last_bundle.is_none() && arrived.is_empty() && rejoined.is_empty() {
            return Err(
                "host disconnected (no peer holds bundle 0) and no remaining player could take over".to_string()
            );
        }
        let resume = best_turn;
        if self.next_turn + 1 < resume {
            return Err(format!("host migration: this peer is at turn {}, survivors at {resume}", self.next_turn));
        }
        let mut clients = Vec::new();
        for (army, (mut s, h)) in arrived {
            let catch_up = h.next_turn < resume;
            if !expected.contains(&army) {
                close(s, &format!("army {army} is not a survivor of host {old}"));
                continue;
            }
            if h.next_turn + 1 < resume || (catch_up && best.is_none()) {
                close(s, &format!("army {army} cannot resume at turn {resume}"));
                continue;
            }
            let _ = s.set_read_timeout(Some(NET_TIMEOUT));
            let go = Resume::Go { turn: resume, bundle: if catch_up { best.clone() } else { None } };
            match write_frame(&mut s, &encode_resume(&go)) {
                Ok(()) => clients.push((army, PeerStream::Tcp(s))),
                Err(e) => eprintln!("host migration: army {army} lost during the migration ({e})"),
            }
        }
        // SEB-28: serve the peers that never received bundle 0 through the rejoin
        // protocol. They join at the resume turn with the newest bundle as their whole
        // history (or an empty one at turn 0); they were never dropped, so no `Rejoined`
        // control is announced. Only bundle 0 can be missing this way (a later loss
        // leaves every survivor holding an earlier bundle), so anything past turn 1 is
        // refused rather than served a partial history.
        if resume <= 1 {
            let history: &[Vec<u8>] = best.as_slice();
            for (stream, want) in rejoined {
                if !expected.contains(&want) || clients.iter().any(|(c, _)| *c == want) {
                    continue;
                }
                match send_rejoin_state_to(stream, &self.handshake, history, want, resume) {
                    Ok(stream) => clients.push((want, stream)),
                    Err(e) => eprintln!("host migration: army {want} lost during the migration ({e})"),
                }
            }
        }
        let mut carry = vec![(SYSTEM_SENDER, NetControl::Dropped(old))];
        for &a in &expected {
            if !clients.iter().any(|(c, _)| *c == a) {
                eprintln!("host migration: army {a} did not follow; AI takes over");
                carry.push((SYSTEM_SENDER, NetControl::Dropped(a)));
            }
        }
        eprintln!(
            "host migration: army {local} is the new host from turn {resume} ({} peers followed); army {old} goes to the AI",
            clients.len()
        );
        let mut relay = Relay {
            clients,
            local,
            next_turn: resume,
            carry,
            chat_throttle: Default::default(),
            #[cfg(test)]
            die_at: self.kill_relay_at.take(),
        };
        let caught_up = self.next_turn < resume;
        let bundle = if caught_up {
            let b = decode_turn_bundle(best.as_deref().ok_or("no bundle to resume from")?)?;
            if b.turn != self.next_turn {
                return Err(format!("catch-up bundle for turn {} (want {})", b.turn, self.next_turn));
            }
            b
        } else {
            relay.exchange(pkt)?
        };
        self.forget_pings();
        self.link = Link::Host(relay);
        self.host_army = local;
        self.resume_broadcast = self.cfg.broadcast_handoff.is_some();
        self.migrations.push(Migration { resume_turn: resume, old_host: old, new_host: local, caught_up });
        Ok(bundle)
    }
}

/// Why following an elected host failed.
enum FollowError {
    /// Unreachable / refused: try the next candidate.
    Retry(String),
    /// The migration is over without this peer: stop.
    Closed(String),
}

impl From<String> for FollowError {
    fn from(e: String) -> Self {
        Self::Retry(e)
    }
}

impl From<&str> for FollowError {
    fn from(e: &str) -> Self {
        Self::Retry(e.to_string())
    }
}

fn follower_exchange(stream: &mut PeerStream, pkt: &TurnPacket, turn: u64) -> Result<TurnBundle, String> {
    if pkt.turn != turn {
        return Err(format!("client submitted turn {} but expected {turn}", pkt.turn));
    }
    stream.write_frame(&encode_turn(pkt))?;
    let raw = stream.read_frame().map_err(|e| format!("host disconnected: {e}"))?;
    let b = decode_turn_bundle(&raw)?;
    if b.turn != turn {
        return Err(format!("lockstep turn mismatch: expected {turn}, got {}", b.turn));
    }
    Ok(b)
}

/// Errors that mean "the relay is gone" (not protocol bugs on a live host).
fn is_link_loss(e: &str) -> bool {
    !(e.contains("turn mismatch") || e.contains("submitted turn"))
}

impl MigratingClient {
    /// Phase 200: the links after a migration are not measured (the relay of a migrated
    /// host sends no echo requests); the status line shows `--` instead of the old host's
    /// round trips.
    fn forget_pings(&self) {
        if let Link::Initial(c) = &self.link
            && let Some(b) = c.ping_board()
        {
            b.clear();
        }
    }
}

impl TurnTransport for MigratingClient {
    /// The Phase 64 reconnect state of the initial link (shared with the UI for the whole
    /// match; it stays idle after a migration).
    fn link_status(&self) -> Option<LinkStatus> {
        match &self.link {
            Link::Initial(c) => c.link_status(),
            _ => None,
        }
    }

    fn ping_board(&self) -> Option<crate::net::PingBoard> {
        match &self.link {
            Link::Initial(c) => c.ping_board(),
            _ => None,
        }
    }

    fn exchange(&mut self, mut pkt: TurnPacket) -> Result<TurnBundle, String> {
        if let Some(addr) = self.announce {
            pkt.controls.push(NetControl::MigrateAddr(addr));
        }
        let res = match &mut self.link {
            Link::Initial(c) => c.exchange(pkt.clone()),
            Link::Follower(s) => follower_exchange(s, &pkt, self.next_turn),
            Link::Host(r) => r.exchange(pkt.clone()),
        };
        let bundle = match res {
            Ok(b) => b,
            Err(e) if self.cfg.enabled && !matches!(self.link, Link::Host(_)) && is_link_loss(&e) => {
                self.migrate(pkt, &e)?
            }
            Err(e) => return Err(e),
        };
        self.observe(&bundle);
        self.turn_away_late_hellos();
        if std::mem::take(&mut self.resume_broadcast) {
            // Phase 107: continue the lost host's broadcast (off the turn path; the ring holds
            // this bundle, later ones are pushed).
            if let Some(rv) = &self.cfg.broadcast_handoff {
                let tail = self.ring.iter().cloned().collect();
                self.broadcast = Some(Broadcaster::resume(rv, tail, crate::rendezvous::HANDOFF_WINDOW));
            }
        } else if let Some(up) = &self.broadcast {
            up.push(&bundle);
        }
        Ok(bundle)
    }
}

/// Phase 95: host-migration hello / resume frames (fuzz targets).
pub(crate) fn fuzz_targets() -> Vec<crate::fuzz_net::Target> {
    use crate::fuzz_net::{Outcome, Target};
    let h = Hello { army: 2, old_host: 0, next_turn: 77, last: Some(vec![3, 1, 4]) };
    let seeds = vec![
        encode_hello(&h),
        encode_hello(&Hello { last: None, ..h }),
        encode_resume(&Resume::Go { turn: 9, bundle: None }),
        encode_resume(&Resume::Go { turn: 10, bundle: Some(vec![1; 300]) }),
        encode_resume(&Resume::Reject("nope".into())),
        encode_resume(&Resume::Closed("too late".into())),
    ];
    vec![Target::new("net.migrate", seeds, |d| {
        if d.first() == Some(&MSG_MIGRATE_HELLO) {
            Outcome::encoded(decode_hello(d), encode_hello)
        } else {
            Outcome::encoded(decode_resume(d), encode_resume)
        }
    })]
}

#[cfg(test)]
mod tests {
    use super::super::{
        DEFAULT_INPUT_DELAY, Handshake, LockstepCore, LockstepHost, OBSERVER_ARMY_BASE, Reconnect, TURN_TICKS,
        run_headless, run_headless_with,
    };
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::rendezvous::{HostRegistration, RendezvousServer};
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_catalog;
    use crate::skirmish::{ArmySetup, Skirmish};
    use crate::udp_transport::{NetemConfig, UdpMux};

    fn setups(n: usize) -> Vec<ArmySetup> {
        let spots = [(45, 45), (205, 205), (205, 45), (45, 205), (125, 30), (125, 220)];
        (0..n)
            .map(|i| ArmySetup {
                name: format!("ARMY_{}", i + 1),
                faction: i % 2,
                start: (spots[i].0 * SCALE, spots[i].1 * SCALE),
                team: i as u8,
            })
            .collect()
    }

    fn world(setups: &[ArmySetup], seed: u64) -> Skirmish {
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let mass = setups.iter().map(|s| (s.start.0 - 5 * SCALE, s.start.1 - 5 * SCALE)).collect();
        Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, setups, seed).unwrap()
    }

    /// The tick-0 world of `hs` (Phase 70: a co-op operation when it carries a mission).
    fn hs_world(hs: &Handshake) -> Skirmish {
        match hs.mission {
            Some(_) => crate::net::tests::coop_world(hs),
            None => world(&hs.setups, hs.seed),
        }
    }

    fn handshake(players: usize, armies: usize, seed: u64, ticks: u64) -> Handshake {
        Handshake {
            sim_data: Vec::new(),
            seatless: false,
            observers: 0,
            join_turn: 0,
            map_id: "LOOP".into(),
            seed,
            setups: setups(armies),
            player_count: players,
            turn_ticks: TURN_TICKS,
            input_delay: DEFAULT_INPUT_DELAY,
            tick_limit: ticks,
            assigned_army: 0,
            mods: Vec::new(),
            mission: None,
            factions: Vec::new(),
            map_hash: 0,
            map_dir: None,
            options: crate::skirmish::GameOptions::default(),
            game_mode: None,
        }
    }

    #[test]
    fn migration_codecs_round_trip_and_codes_are_stable() {
        let h = Hello { army: 2, old_host: 0, next_turn: 77, last: Some(vec![3, 1, 4]) };
        assert_eq!(decode_hello(&encode_hello(&h)).unwrap(), h);
        let h = Hello { last: None, ..h };
        assert_eq!(decode_hello(&encode_hello(&h)).unwrap(), h);
        let mut bad = encode_hello(&h);
        bad[1] ^= 0xff;
        assert!(decode_hello(&bad).unwrap_err().contains("mismatch"));
        for r in [
            Resume::Go { turn: 9, bundle: None },
            Resume::Go { turn: 10, bundle: Some(vec![1; 300]) },
            Resume::Reject("nope".into()),
            Resume::Closed("too late".into()),
        ] {
            assert_eq!(decode_resume(&encode_resume(&r)).unwrap(), r);
        }
        let c = migration_code("abcd-efgh", 1);
        assert_eq!(c, migration_code("ABCDEFGH", 1), "derived from the normalized code");
        assert_ne!(c, migration_code("ABCD-EFGH", 2));
        assert_eq!(crate::rendezvous::normalize_code(&c).as_deref(), Some(c.as_str()));
        // MigrateAddr travels in packets and bundles.
        let addr: SocketAddr = "127.0.0.1:4567".parse().unwrap();
        let pkt = TurnPacket { turn: 3, hash: 5, commands: vec![], controls: vec![NetControl::MigrateAddr(addr)] };
        assert_eq!(decode_turn(&encode_turn(&pkt)).unwrap(), pkt);
        assert!(NetControl::MigrateAddr(addr).peer_may_send());
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Start {
        Tcp,
        Udp,
        Code,
    }

    #[derive(Debug)]
    struct Peer {
        army: ArmyId,
        result: Result<u64, String>,
        tick: u64,
        migrations: Vec<Migration>,
        takeovers: Vec<(u64, ArmyId)>,
    }

    /// Host + `players - 1` migrating clients over loopback. The host leaves at tick
    /// `kill_host_at` (dropping its transport, as if the process died); `relay_kill =
    /// (army, turn, send_to)` makes a migrated host die mid-broadcast of `turn`.
    /// Per-army [`TestHooks`] (taken by the client assigned that army) and the migration wait.
    struct Knobs {
        wait: Duration,
        hooks: BTreeMap<ArmyId, TestHooks>,
        /// Phase 64 + 65: clients are auto-rejoining (they retry the dead host first).
        rejoin: bool,
        /// SEB-28: the ORIGINAL host dies mid-broadcast of this turn, delivering the
        /// bundle only to these armies (`None` = it leaves cleanly at `kill_host_at`).
        orig_die_at: Option<(u64, Vec<ArmyId>)>,
        /// SEB-28: each client reports `(assigned army, migration-listener address)` here
        /// once wrapped (lets a test talk to a new host's listener mid-run).
        addrs: Option<Sender<(ArmyId, Option<SocketAddr>)>>,
        /// Override for the gather timeout (a have-not host with nobody arriving would
        /// otherwise wait out the whole loss-detection slack).
        gather: Option<Duration>,
    }

    impl Default for Knobs {
        fn default() -> Self {
            Self {
                wait: Duration::from_secs(30),
                hooks: BTreeMap::new(),
                rejoin: false,
                orig_die_at: None,
                addrs: None,
                gather: None,
            }
        }
    }

    fn run_migration(
        start: Start,
        hs: Handshake,
        kill_host_at: u64,
        relay_kill: Option<(ArmyId, u64, Vec<ArmyId>)>,
        knobs: Knobs,
    ) -> Vec<Peer> {
        let wait = knobs.wait;
        let rejoin = knobs.rejoin;
        let hooks = Arc::new(std::sync::Mutex::new(knobs.hooks));
        let orig_die_at = knobs.orig_die_at;
        let addrs = knobs.addrs;
        let gather = knobs.gather;
        let rv = (start == Start::Code).then(|| RendezvousServer::bind("127.0.0.1:0").unwrap());
        let rv_addr = rv.as_ref().map(|r| r.local_addr().to_string());
        let (target_tx, target_rx) = mpsc::channel::<String>();
        let hs_host = hs.clone();
        let rv_h = rv_addr.clone();
        let host = std::thread::spawn(move || {
            let mut t = match start {
                Start::Tcp => {
                    let l = TcpListener::bind("127.0.0.1:0").unwrap();
                    target_tx.send(l.local_addr().unwrap().to_string()).unwrap();
                    LockstepHost::accept_players(l, &hs_host, &mut |_, _| {}).unwrap()
                }
                Start::Udp => {
                    let mux = UdpMux::bind("127.0.0.1:0", NetemConfig::default()).unwrap();
                    target_tx.send(mux.local_addr().to_string()).unwrap();
                    let mut h = LockstepHost::accept_players_udp(mux, &hs_host, &mut |_, _| {}).unwrap();
                    // Keep the input delay fixed so the reference relay needs no delay changes.
                    h.set_adaptive_delay(false);
                    h
                }
                Start::Code => {
                    let l = TcpListener::bind("127.0.0.1:0").unwrap();
                    let bound = l.local_addr().unwrap();
                    let rv = rv_h.as_deref().unwrap();
                    let mut reg = HostRegistration::register(
                        rv,
                        bound,
                        "Host",
                        &hs_host.map_id,
                        Duration::from_secs(5),
                        Box::new(|_, _| {}),
                    )
                    .unwrap();
                    target_tx.send(reg.code.clone()).unwrap();
                    let h = LockstepHost::accept_players(l, &hs_host, &mut |_, _| {}).unwrap();
                    reg.close();
                    h
                }
            };
            t.die_at = orig_die_at;
            let mut w = hs_world(&hs_host);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            let result =
                run_headless_with(&mut t, &mut core, &mut w, hs_host.tick_limit, &mut |_, w| w.tick() < kill_host_at);
            drop(t); // the host process is gone
            Peer { army: 0, result, tick: w.tick(), migrations: Vec::new(), takeovers: core.takeovers().to_vec() }
        });
        let target = target_rx.recv_timeout(Duration::from_secs(60)).unwrap();
        let clients: Vec<_> = (1..hs.player_count + hs.observers)
            .map(|_| {
                let (target, rv_addr, relay_kill) = (target.clone(), rv_addr.clone(), relay_kill.clone());
                let hooks = hooks.clone();
                let addrs = addrs.clone();
                std::thread::spawn(move || {
                    let (c, hs) = match start {
                        Start::Tcp => LockstepClient::connect_retry(&target, Duration::from_secs(10)).unwrap(),
                        Start::Udp => {
                            LockstepClient::connect_udp_retry(&target, NetemConfig::default(), Duration::from_secs(15))
                                .unwrap()
                        }
                        Start::Code => {
                            let rv = rv_addr.as_deref().unwrap();
                            // The original host listens on its own address only (it drops
                            // relay tunnels), so the first connection is the direct one.
                            let (c, hs, _) = LockstepClient::connect_code_retry_pref(
                                rv,
                                &target,
                                crate::rendezvous::PathPref::Direct,
                                Duration::from_secs(10),
                            )
                            .unwrap();
                            (c, hs)
                        }
                    };
                    let reconnect = match (&rv_addr, start) {
                        (Some(rv), _) => Reconnect::Code {
                            rendezvous: rv.clone(),
                            code: target.clone(),
                            relay: false,
                            udp: false,
                            netem: NetemConfig::default(),
                        },
                        (None, Start::Udp) => Reconnect::Udp { addr: target.clone(), netem: NetemConfig::default() },
                        (None, _) => Reconnect::Tcp(target.clone()),
                    };
                    let cfg = MigrationConfig {
                        wait,
                        // Invite-code matches migrate through the rendezvous TCP relay.
                        force_relay: rv_addr.is_some(),
                        rendezvous: rv_addr.map(|rv| (rv, target)),
                        rejoin_window: Duration::from_millis(600),
                        gather_override: gather,
                        ..MigrationConfig::default()
                    };
                    let initial: InitialLink =
                        if rejoin { RejoiningClient::new(c, reconnect).into() } else { c.into() };
                    let mut t = MigratingClient::new(initial, &hs, cfg);
                    if let Some(tx) = &addrs {
                        let _ = tx.send((hs.assigned_army, t.migration_addr()));
                    }
                    if let Some((army, turn, to)) = relay_kill
                        && army == hs.assigned_army
                    {
                        t.kill_relay_at = Some((turn, to));
                    }
                    t.hooks = hooks.lock().unwrap().remove(&hs.assigned_army).unwrap_or_default();
                    let mut w = hs_world(&hs);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let result = run_headless(&mut t, &mut core, &mut w, hs.tick_limit);
                    let migrations = t.migrations().to_vec();
                    drop(t);
                    Peer {
                        army: hs.assigned_army,
                        result,
                        tick: w.tick(),
                        migrations,
                        takeovers: core.takeovers().to_vec(),
                    }
                })
            })
            .collect();
        let mut out = vec![host.join().unwrap()];
        out.extend(clients.into_iter().map(|c| c.join().unwrap()));
        out.sort_by_key(|p| p.army);
        drop(rv);
        out
    }

    /// In-memory link to [`run_reference`]'s relay.
    struct MemLink {
        tx: Sender<TurnPacket>,
        rx: Receiver<TurnBundle>,
    }

    impl TurnTransport for MemLink {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            self.tx.send(pkt).map_err(|_| "reference relay gone".to_string())?;
            self.rx.recv().map_err(|_| "dropped by the reference relay".to_string())
        }
    }

    /// The uninterrupted reference: every army is a peer of an in-memory relay that never
    /// fails; at `(army, turn)` in `drops` it stops reading that army and announces
    /// `Dropped(army)` in that turn's bundle — what a migration at that resume turn must
    /// reproduce. Returns `(army, result)` of every peer.
    fn run_reference(hs: &Handshake, drops: &[(ArmyId, u64)]) -> Vec<(ArmyId, Result<u64, String>)> {
        let n = hs.player_count;
        let mut pkt_rx = Vec::new();
        let mut bundle_tx = Vec::new();
        let mut peers = Vec::new();
        for army in 0..n as ArmyId {
            let (ptx, prx) = mpsc::channel();
            let (btx, brx) = mpsc::channel();
            pkt_rx.push(prx);
            bundle_tx.push(Some(btx));
            let mut phs = hs.clone();
            phs.assigned_army = army;
            peers.push(std::thread::spawn(move || {
                let mut link = MemLink { tx: ptx, rx: brx };
                let mut w = hs_world(&phs);
                let mut core = LockstepCore::from_handshake(&w, &phs);
                (army, run_headless(&mut link, &mut core, &mut w, phs.tick_limit))
            }));
        }
        let drops = drops.to_vec();
        let relay = std::thread::spawn(move || {
            for turn in 0u64.. {
                let mut b = TurnBundle { turn, hashes: vec![], batches: vec![], controls: vec![] };
                for army in 0..n {
                    let a = army as ArmyId;
                    if bundle_tx[army].is_none() {
                        continue;
                    }
                    if drops.contains(&(a, turn)) {
                        bundle_tx[army] = None;
                        b.controls.push((SYSTEM_SENDER, NetControl::Dropped(a)));
                        continue;
                    }
                    let Ok(p) = pkt_rx[army].recv() else {
                        return; // the match ended
                    };
                    assert_eq!(p.turn, turn);
                    b.hashes.push((a, p.hash));
                    b.batches.push((a, p.commands));
                    b.controls.extend(p.controls.into_iter().filter(NetControl::peer_may_send).map(|c| (a, c)));
                }
                let b = canonicalize_bundle(b);
                for tx in bundle_tx.iter().flatten() {
                    let _ = tx.send(b.clone());
                }
            }
        });
        let out = peers.into_iter().map(|p| p.join().unwrap()).collect();
        relay.join().unwrap();
        out
    }

    /// Survivors all reach the tick limit on one hash; returns it.
    fn agreed_hash(peers: &[&Peer], limit: u64) -> u64 {
        let h = *peers[0].result.as_ref().unwrap_or_else(|e| panic!("army {}: {e}", peers[0].army));
        for p in peers {
            assert_eq!(p.tick, limit, "army {} played to the end", p.army);
            assert_eq!(p.result.as_ref().unwrap(), &h, "army {} agrees", p.army);
        }
        h
    }

    fn assert_reference(hs: &Handshake, drops: &[(ArmyId, u64)], survivors: &[ArmyId], hash: u64) {
        let reference = run_reference(hs, drops);
        for (army, r) in reference {
            if survivors.contains(&army) {
                let r = r.unwrap();
                assert_eq!(r, hash, "army {army}: migrated {hash:016x} vs uninterrupted relay {r:016x}");
            } else {
                assert!(r.is_err(), "army {army} was dropped in the reference too");
            }
        }
    }

    #[allow(clippy::too_many_arguments)] // test matrix knobs
    fn single_migration_exit_check(
        start: Start,
        players: usize,
        observers: usize,
        armies: usize,
        ticks: u64,
        kill_at: u64,
        sensitive: bool,
    ) {
        let mut hs = handshake(players, armies, 6565, ticks);
        hs.observers = observers;
        migration_exit_check(start, hs, kill_at, sensitive);
    }

    fn migration_exit_check(start: Start, hs: Handshake, kill_at: u64, sensitive: bool) {
        let (players, observers, ticks) = (hs.player_count, hs.observers, hs.tick_limit);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let peers = run_migration(start, hs.clone(), kill_at, None, Knobs::default());
        assert!(peers[0].tick < limit, "the host died mid-match");
        let survivors: Vec<&Peer> = peers[1..].iter().collect();
        assert_eq!(survivors.len(), players - 1 + observers);
        assert_eq!(survivors.iter().filter(|p| is_observer(p.army)).count(), observers, "observers followed");
        let hash = agreed_hash(&survivors, limit);
        let resume = survivors[0].migrations[0].resume_turn;
        for p in &survivors {
            assert_eq!(p.migrations.len(), 1, "army {}: {:?}", p.army, p.migrations);
            let m = p.migrations[0];
            assert_eq!((m.old_host, m.new_host, m.resume_turn), (0, 1, resume), "army {}", p.army);
            assert_eq!(
                p.takeovers.iter().filter(|(_, a)| *a == 0).count(),
                1,
                "army {}: the AI took over the lost host's army",
                p.army
            );
            assert_eq!(p.takeovers, survivors[0].takeovers);
        }
        assert!(resume * TURN_TICKS >= kill_at && resume * TURN_TICKS < limit, "resume turn {resume}");
        let ids: Vec<ArmyId> = survivors.iter().map(|p| p.army).filter(|&a| !is_observer(a)).collect();
        assert_reference(&hs, &[(0, resume)], &ids, hash);
        if sensitive {
            // The comparison is not vacuous: losing the host 40 turns later (well beyond the
            // AI's decision cadence), or never, ends on other hashes. (Phase 98: 10 turns no
            // longer suffice — the takeover AI re-issues its group moves and the new
            // formations start from the units' positions, so a drop anywhere in the first ~20
            // turns after `resume` converges to the same state.)
            for drops in [vec![(0, resume + 40)], vec![]] {
                let other = run_reference(&hs, &drops);
                assert_ne!(other[1].1.as_ref().unwrap(), &hash, "drops {drops:?} must change the hash");
            }
        }
    }

    /// Phase 107: any peer can broadcast. A client broadcasting its own transport keeps its
    /// upload through a host migration (no handoff needed); the new host's handoff finds only
    /// that live broadcast and leaves it alone; the watcher ends on the survivors' hash.
    #[test]
    fn a_client_broadcast_survives_host_migration() {
        use super::super::{Broadcaster, Broadcasting, RelayObserver, run_watch_headless};
        let ticks = 1500;
        let hs = handshake(3, 3, 10708, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let target = l.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players(l, &hs_host, &mut |_, _| {}).unwrap();
            let mut w = hs_world(&hs_host);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            let _ = run_headless_with(&mut t, &mut core, &mut w, hs_host.tick_limit, &mut |_, w| w.tick() < 450);
        });
        let (code_tx, code_rx) = mpsc::channel::<String>();
        let clients: Vec<_> = (1..hs.player_count)
            .map(|_| {
                let (target, rv, code_tx) = (target.clone(), rv_addr.clone(), code_tx.clone());
                std::thread::spawn(move || {
                    let (c, hs) = LockstepClient::connect_retry(&target, Duration::from_secs(10)).unwrap();
                    let cfg = MigrationConfig { broadcast_handoff: Some(rv.clone()), ..MigrationConfig::default() };
                    let t = MigratingClient::new(c, &hs, cfg);
                    let mut w = hs_world(&hs);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    if hs.assigned_army == 2 {
                        let up = Broadcaster::start(&rv, &hs, Duration::ZERO).unwrap();
                        code_tx.send(up.code()).unwrap();
                        let mut t = Broadcasting::new(t, up);
                        let r = run_headless(&mut t, &mut core, &mut w, hs.tick_limit);
                        let ended = t.broadcaster().finish(Duration::from_secs(20));
                        (hs.assigned_army, r, w.tick(), ended, t.inner_mut().finish_broadcast(Duration::from_secs(5)))
                    } else {
                        let mut t = t;
                        let r = run_headless(&mut t, &mut core, &mut w, hs.tick_limit);
                        let took = t.finish_broadcast(Duration::from_secs(5));
                        (hs.assigned_army, r, w.tick(), true, took)
                    }
                })
            })
            .collect();
        let code = code_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let (mut obs, ohs) = RelayObserver::watch(&rv_addr, &code).unwrap();
        let mut w = hs_world(&ohs);
        let mut core = LockstepCore::from_handshake(&w, &ohs);
        let watched = run_watch_headless(&mut obs, &mut core, &mut w, ohs.tick_limit).unwrap();
        host.join().unwrap();
        let peers: Vec<_> = clients.into_iter().map(|c| c.join().unwrap()).collect();
        let hash = *peers[0].1.as_ref().unwrap();
        for (army, r, tick, ended, took) in &peers {
            assert_eq!((r.as_ref().unwrap(), *tick, *ended), (&hash, limit, true), "army {army}");
            // Army 1 hosts after the migration; its handoff found no orphan (the only
            // broadcast of the match is army 2's live one) and stopped at finish.
            let want = if *army == 1 { Some(false) } else { None };
            assert_eq!(*took, want, "army {army}");
        }
        assert_eq!((watched.hash, watched.tick), (hash, limit));
    }

    /// Phase 107 exit check (loopback): a 3-player TCP match is broadcast by its host through
    /// a rendezvous to 20 relay observers (15 from turn 0 — 2 simulating live, the rest
    /// buffering the feed — and 5 joining after the handoff). The host dies mid-match without
    /// ending its upload; the survivors migrate to army 1, which takes over the orphaned
    /// broadcast (proof: the hash of the newest stored bundle, which no watcher was sent) and
    /// back-fills what the old host never uploaded. Every watcher verifies every bundle's
    /// player hashes and ends on the survivors' hash at the tick limit; the listing shows the
    /// broadcast live, then handed off once.
    #[test]
    fn broadcast_continues_after_host_migration_and_twenty_watchers_match() {
        use super::super::{Broadcaster, Broadcasting, RELAY_OBSERVER_ARMY, RelayObserver, run_watch_headless};
        use crate::rendezvous::{BroadcastState, list_broadcasts};
        let ticks = 2400;
        let kill_at = 600;
        let hs = handshake(3, 3, 10707, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();

        let (target_tx, target_rx) = mpsc::channel::<String>();
        let (code_tx, code_rx) = mpsc::channel::<String>();
        let (hs_host, rv_h) = (hs.clone(), rv_addr.clone());
        let host = std::thread::spawn(move || {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            target_tx.send(l.local_addr().unwrap().to_string()).unwrap();
            let up = Broadcaster::start(&rv_h, &hs_host, Duration::ZERO).unwrap();
            code_tx.send(up.code()).unwrap();
            let h = LockstepHost::accept_players(l, &hs_host, &mut |_, _| {}).unwrap();
            let mut t = Broadcasting::new(h, up);
            let mut w = hs_world(&hs_host);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            let r = run_headless_with(&mut t, &mut core, &mut w, hs_host.tick_limit, &mut |_, w| w.tick() < kill_at);
            // The host process dies: players and the upload lose it at once, no end marker.
            let (inner, up) = t.into_parts();
            drop(inner);
            up.abandon();
            (r, w.tick())
        });
        let target = target_rx.recv_timeout(Duration::from_secs(60)).unwrap();
        let code = code_rx.recv_timeout(Duration::from_secs(60)).unwrap();
        let clients: Vec<_> = (1..hs.player_count)
            .map(|_| {
                let (target, rv) = (target.clone(), rv_addr.clone());
                std::thread::spawn(move || {
                    let (c, hs) = LockstepClient::connect_retry(&target, Duration::from_secs(10)).unwrap();
                    let cfg = MigrationConfig {
                        wait: Duration::from_secs(30),
                        broadcast_handoff: Some(rv),
                        ..MigrationConfig::default()
                    };
                    let mut t = MigratingClient::new(c, &hs, cfg);
                    let mut w = hs_world(&hs);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let result = run_headless(&mut t, &mut core, &mut w, hs.tick_limit);
                    // Phase 177: the handoff completes in the background; `finish` waits for
                    // it, so the code is read afterwards (reading it first raced on Windows).
                    let finished = t.finish_broadcast(Duration::from_secs(30));
                    let took_over = t.broadcast_code();
                    (hs.assigned_army, result, w.tick(), t.migrations().to_vec(), took_over, finished)
                })
            })
            .collect();

        let spawn_watcher = |live: bool| {
            let (rv_addr, code) = (rv_addr.clone(), code.clone());
            // Phase 177: errors are returned, not unwrapped in the thread (a feed reset after
            // another assertion failed was reported as a second panic).
            std::thread::spawn(move || -> Result<_, String> {
                let (mut obs, ohs) = RelayObserver::watch(&rv_addr, &code)?;
                let mut w = hs_world(&ohs);
                let mut core = LockstepCore::from_handshake(&w, &ohs);
                assert_eq!(core.local_army, RELAY_OBSERVER_ARMY);
                let r = if live {
                    run_watch_headless(&mut obs, &mut core, &mut w, ohs.tick_limit)?
                } else {
                    let mut all = std::collections::VecDeque::new();
                    while let Some(b) = obs.next_bundle()? {
                        all.push_back(b);
                    }
                    let mut rec = super::super::broadcast::tests::Recorded(all);
                    run_watch_headless(&mut rec, &mut core, &mut w, ohs.tick_limit)?
                };
                Ok((r, ohs.join_turn))
            })
        };
        let mut watchers: Vec<_> = (0..15).map(|i| spawn_watcher(i < 2)).collect();
        let listed = list_broadcasts(&rv_addr, 50).unwrap();
        let row = listed.iter().find(|l| l.code == code).expect("the broadcast is listed");
        assert_eq!(row.label, "LOOP (3 players)");

        // Five more join once the upload was handed to the new host. Phase 177: a handoff
        // that is already over (`Ended`, the survivors finished between two polls on a loaded
        // machine) counts too, and once every survivor has returned there is nothing left to
        // wait for (fail now instead of at the deadline).
        let t0 = Instant::now();
        let mut seen_handoff_state = false;
        let mut survivors_done: Option<Instant> = None;
        loop {
            let rows = list_broadcasts(&rv_addr, 50).unwrap();
            let row = rows.iter().find(|l| l.code == code).expect("still listed");
            seen_handoff_state |= row.state == BroadcastState::Handoff;
            if row.handoffs == 1 && row.state != BroadcastState::Handoff {
                break;
            }
            // The survivors return only after `finish_broadcast`, i.e. after the handoff
            // completed or gave up: a few seconds for the listing to catch up, then fail.
            if clients.iter().all(|c| c.is_finished()) {
                let since = *survivors_done.get_or_insert_with(Instant::now);
                assert!(
                    since.elapsed() < Duration::from_secs(5),
                    "every survivor returned, but the broadcast was never handed off: {row:?}"
                );
            }
            assert!(t0.elapsed() < Duration::from_secs(180), "the broadcast was never handed off: {row:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        watchers.extend((0..5).map(|_| spawn_watcher(false)));

        let (host_result, host_tick) = host.join().unwrap();
        assert!(host_result.is_ok() && host_tick < limit, "the host died mid-match at tick {host_tick}");
        let survivors: Vec<_> = clients.into_iter().map(|c| c.join().unwrap()).collect();
        let hash = *survivors[0].1.as_ref().unwrap();
        for (army, result, tick, migrations, took_over, finished) in &survivors {
            assert_eq!((result.as_ref().unwrap(), *tick), (&hash, limit), "army {army}");
            assert_eq!(migrations.len(), 1);
            assert_eq!((migrations[0].old_host, migrations[0].new_host), (0, 1));
            if *army == 1 {
                assert_eq!(took_over.as_deref(), Some(code.as_str()), "army 1 continues the broadcast");
                assert_eq!(*finished, Some(true), "army 1 ended the broadcast cleanly");
            } else {
                assert_eq!((took_over, finished), (&None, &None));
            }
        }
        let results: Vec<_> = watchers
            .into_iter()
            .enumerate()
            .map(|(i, w)| w.join().unwrap().unwrap_or_else(|e| panic!("relay observer {i}: {e}")))
            .collect();
        assert_eq!(results.len(), 20);
        for (i, (r, _)) in results.iter().enumerate() {
            assert_eq!((r.hash, r.tick), (hash, limit), "relay observer {i} after the handoff");
        }
        let resume = survivors[0].3[0].resume_turn;
        assert!(results[15..].iter().all(|(_, j)| *j >= resume), "late watchers caught up past the handoff");
        let rows = list_broadcasts(&rv_addr, 50).unwrap();
        let row = rows.iter().find(|l| l.code == code).unwrap();
        assert_eq!((row.state, row.handoffs), (BroadcastState::Ended, 1));
        assert!(row.uploaded >= limit / TURN_TICKS, "the whole match was uploaded: {row:?}");
        eprintln!(
            "phase 107 handoff: resume turn {resume}, handoff state observed {seen_handoff_state}, 20 watchers on {hash:016x}"
        );
    }

    /// Phase 65 exit check: kill the host of a 4-player (+1 AI slot, +1 observer) TCP match
    /// mid-game; the three surviving players and the observer migrate to army 1, play to the
    /// end on one hash, and that hash equals the never-failing relay where army 0 drops at the
    /// agreed resume turn.
    #[test]
    fn killed_host_migrates_to_lowest_army_and_matches_uninterrupted_relay() {
        single_migration_exit_check(Start::Tcp, 4, 1, 5, 3000, 300, true);
    }

    /// Phase 70: a 3-player co-op operation survives losing its host — the partners migrate
    /// to army 1, the script keeps running and they end on the never-failing relay's hash.
    #[test]
    fn coop_operation_survives_host_loss() {
        let hs = crate::net::tests::coop_handshake_for_test(3, 2400);
        migration_exit_check(Start::Tcp, hs, 300, false);
    }

    /// Same over a UDP match: the survivors migrate to a TCP relay on army 1.
    #[test]
    fn udp_match_survives_host_loss() {
        single_migration_exit_check(Start::Udp, 3, 0, 3, 2400, 450, false);
    }

    /// Phase 64 + 65 together: auto-rejoining clients first retry the dead host (for the
    /// short rejoin window), then give up and migrate; the result is the same as without
    /// rejoin (the reconnect attempts add no turns).
    #[test]
    fn rejoining_clients_fall_back_to_migration_when_the_host_is_gone() {
        for start in [Start::Tcp, Start::Udp] {
            let hs = handshake(3, 3, 6565, 2400);
            let limit = 2400u64.div_ceil(TURN_TICKS) * TURN_TICKS;
            let knobs = Knobs { rejoin: true, ..Knobs::default() };
            let peers = run_migration(start, hs.clone(), 450, None, knobs);
            let survivors: Vec<&Peer> = peers[1..].iter().collect();
            let hash = agreed_hash(&survivors, limit);
            let resume = survivors[0].migrations[0].resume_turn;
            for p in &survivors {
                assert_eq!(p.migrations.len(), 1, "army {}: {:?}", p.army, p.migrations);
                assert_eq!(p.migrations[0].new_host, 1);
            }
            assert_reference(&hs, &[(0, resume)], &[1, 2], hash);
        }
    }

    /// Invite-code match: the new host registers the derived code on the rendezvous and the
    /// followers reach it through the rendezvous TCP relay.
    #[test]
    fn code_match_migrates_through_the_rendezvous_relay() {
        single_migration_exit_check(Start::Code, 3, 0, 3, 2400, 600, false);
    }

    /// Two migrations, the second one uneven: host 0 dies, army 1 takes over, then army 1
    /// dies after sending bundle 400 to army 3 only. Army 2 (lowest) becomes host with bundle
    /// 400 taken from army 3's hello; both end on the reference hash with drops at both
    /// resume turns.
    #[test]
    fn relay_dying_mid_broadcast_migrates_again_with_the_newest_bundle() {
        let ticks = 3000;
        let hs = handshake(4, 4, 6566, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let peers = run_migration(Start::Tcp, hs.clone(), 240, Some((1, 400, vec![3])), Knobs::default());
        assert!(peers[1].result.as_ref().unwrap_err().contains("killed by the test"), "{:?}", peers[1]);
        let first = peers[1].migrations[0];
        assert_eq!((first.old_host, first.new_host), (0, 1));
        let (p2, p3) = (&peers[2], &peers[3]);
        let hash = agreed_hash(&[p2, p3], limit);
        let second = Migration { resume_turn: 401, old_host: 1, new_host: 2, caught_up: true };
        assert_eq!(p2.migrations, vec![first, second], "army 2 caught up from army 3's bundle");
        assert_eq!(p3.migrations, vec![first, Migration { caught_up: false, ..second }]);
        assert_eq!(p2.takeovers, p3.takeovers);
        let lost: Vec<ArmyId> = p2.takeovers.iter().map(|(_, a)| *a).collect();
        assert_eq!(lost, vec![0, 1]);
        assert_reference(&hs, &[(0, first.resume_turn), (1, second.resume_turn)], &[2, 3], hash);
    }

    /// SEB-28 (establishing): the host dies mid-broadcast of bundle 0 without
    /// delivering it to anyone in a direct match, so no peer holds a bundle, a member
    /// list or the address directory. The lowest survivor hosts but nobody can follow,
    /// so it aborts and every survivor ends with "no remaining player could take over".
    /// (The direct case needs a wire change; the shortened gather only hurries the abort.)
    #[test]
    fn peers_without_bundle_zero_cannot_migrate_after_total_turn_zero_loss() {
        let hs = handshake(3, 3, 2801, 300);
        let knobs = Knobs {
            wait: Duration::ZERO,
            gather: Some(Duration::from_secs(2)),
            orig_die_at: Some((0, vec![])),
            ..Knobs::default()
        };
        let peers = run_migration(Start::Tcp, hs, 300, None, knobs);
        assert!(peers[0].result.as_ref().unwrap_err().contains("killed by the test"), "{:?}", peers[0]);
        assert_eq!(peers[0].tick, 0, "the host died during the first broadcast");
        for p in &peers[1..] {
            match &p.result {
                Err(e) => assert!(e.contains("no remaining player could take over"), "army {}: {e}", p.army),
                Ok(h) => panic!("army {} migrated without bundle 0: {h:016x}", p.army),
            }
            assert!(p.migrations.is_empty(), "army {}: {:?}", p.army, p.migrations);
            assert_eq!(p.tick, 0, "army {} never executed a turn", p.army);
        }
    }

    /// SEB-28 (establishing): the host dies mid-broadcast of bundle 0 after delivering it
    /// to army 1 only. Army 1 migrates and finishes alone (armies 0 and 2 go to the AI);
    /// army 2 never received bundle 0, has no directory, and ends with "no remaining
    /// player could take over".
    ///
    /// (The test stands in for army 2 at army 1's migration listener — one hello, then it
    /// hangs up — so army 1's gather completes at once instead of waiting out the 60 s
    /// loss-detection slack for a peer that can never arrive. Army 2 itself is untouched:
    /// it still fails exactly as without the stand-in.)
    #[test]
    fn peer_missing_bundle_zero_is_left_behind_after_partial_turn_zero_broadcast() {
        let ticks = 600;
        let hs = handshake(3, 3, 2802, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let (addr_tx, addr_rx) = mpsc::channel();
        let knobs =
            Knobs { wait: Duration::ZERO, orig_die_at: Some((0, vec![1])), addrs: Some(addr_tx), ..Knobs::default() };
        let hs_run = hs.clone();
        let run = std::thread::spawn(move || run_migration(Start::Tcp, hs_run, ticks, None, knobs));
        // Both clients report once wrapped; army 1 is the survivor that will host.
        let mut host_addr = None;
        for _ in 0..2 {
            let (army, addr) = addr_rx.recv_timeout(Duration::from_secs(30)).unwrap();
            if army == 1 {
                host_addr = addr;
            }
        }
        let host_addr = host_addr.unwrap();
        // Stand in for army 2: announce it, read the resume, hang up. The new host then
        // drops it on the first relay turn instead of waiting out the gather.
        let mut s = TcpStream::connect_timeout(&host_addr, Duration::from_secs(10)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        s.set_write_timeout(Some(Duration::from_secs(10))).unwrap();
        write_frame(&mut s, &encode_hello(&Hello { army: 2, old_host: 0, next_turn: 0, last: None })).unwrap();
        match decode_resume(&read_frame(&mut s).unwrap()).unwrap() {
            Resume::Go { turn, bundle } => {
                assert_eq!(turn, 1);
                let b = decode_turn_bundle(bundle.as_deref().expect("catch-up bundle 0")).unwrap();
                assert_eq!(b.turn, 0, "the stand-in is offered exactly the missing bundle 0");
            }
            r => panic!("unexpected resume for the stand-in: {r:?}"),
        }
        drop(s);
        let peers = run.join().unwrap();
        assert!(peers[0].result.as_ref().unwrap_err().contains("killed by the test"), "{:?}", peers[0]);
        assert_eq!(peers[0].tick, 0);
        let (p1, p2) = (&peers[1], &peers[2]);
        assert_eq!((p1.army, p2.army), (1, 2));
        // Army 1 migrates to itself at turn 1 and plays to the end alone.
        let hash = *p1.result.as_ref().unwrap();
        assert_eq!(p1.tick, limit);
        assert_eq!(p1.migrations, vec![Migration { resume_turn: 1, old_host: 0, new_host: 1, caught_up: false }]);
        assert_eq!(p1.takeovers.iter().map(|(_, a)| *a).collect::<Vec<_>>(), vec![0, 2]);
        // Army 2 never received bundle 0 and cannot migrate.
        match &p2.result {
            Err(e) => assert!(e.contains("no remaining player could take over"), "army 2: {e}"),
            Ok(h) => panic!("army 2 migrated without bundle 0: {h:016x}"),
        }
        assert!(p2.migrations.is_empty());
        assert_eq!(p2.tick, 0);
        assert_reference(&hs, &[(0, 1), (2, 1)], &[1], hash);
    }

    /// SEB-28: invite-code match, the host dies mid-broadcast of bundle 0 after delivering
    /// it to army 1 only. Army 2 never received bundle 0; it derives the new host's code
    /// from the handshake lineup, fetches the missing bundle through the rejoin protocol
    /// and plays to the end (only the dead host goes to the AI).
    #[test]
    fn code_match_peer_without_bundle_zero_rejoins_the_new_host() {
        let ticks = 600;
        let hs = handshake(3, 3, 2805, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let knobs = Knobs { wait: Duration::ZERO, orig_die_at: Some((0, vec![1])), ..Knobs::default() };
        let peers = run_migration(Start::Code, hs.clone(), ticks, None, knobs);
        assert!(peers[0].result.as_ref().unwrap_err().contains("killed by the test"), "{:?}", peers[0]);
        let (p1, p2) = (&peers[1], &peers[2]);
        assert_eq!((p1.army, p2.army), (1, 2));
        let hash = *p1.result.as_ref().unwrap();
        assert_eq!(*p2.result.as_ref().unwrap(), hash);
        assert_eq!(p1.tick, limit);
        assert_eq!(p2.tick, limit);
        assert_eq!(p1.migrations, vec![Migration { resume_turn: 1, old_host: 0, new_host: 1, caught_up: false }]);
        assert_eq!(p2.migrations, vec![Migration { resume_turn: 1, old_host: 0, new_host: 1, caught_up: true }]);
        assert_eq!(p1.takeovers, vec![(3, 0)]);
        assert_eq!(p2.takeovers, vec![(3, 0)]);
        assert_reference(&hs, &[(0, 1)], &[1, 2], hash);
    }

    /// SEB-28: invite-code match, the host dies mid-broadcast of bundle 0 without delivering
    /// it to anyone. Army 1 (lowest survivor) hosts from turn 0; army 2 rejoins it through
    /// the rejoin protocol with an empty history. Both play to the end.
    #[test]
    fn code_match_without_bundle_zero_anywhere_hosts_from_turn_zero() {
        let ticks = 600;
        let hs = handshake(3, 3, 2806, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let knobs = Knobs { wait: Duration::ZERO, orig_die_at: Some((0, vec![])), ..Knobs::default() };
        let peers = run_migration(Start::Code, hs.clone(), ticks, None, knobs);
        assert!(peers[0].result.as_ref().unwrap_err().contains("killed by the test"), "{:?}", peers[0]);
        let (p1, p2) = (&peers[1], &peers[2]);
        assert_eq!((p1.army, p2.army), (1, 2));
        let hash = *p1.result.as_ref().unwrap();
        assert_eq!(*p2.result.as_ref().unwrap(), hash);
        assert_eq!(p1.tick, limit);
        assert_eq!(p2.tick, limit);
        assert_eq!(p1.migrations, vec![Migration { resume_turn: 0, old_host: 0, new_host: 1, caught_up: false }]);
        assert_eq!(p2.migrations, vec![Migration { resume_turn: 0, old_host: 0, new_host: 1, caught_up: false }]);
        assert_eq!(p1.takeovers, vec![(0, 0)]);
        assert_eq!(p2.takeovers, vec![(0, 0)]);
        assert_reference(&hs, &[(0, 0)], &[1, 2], hash);
    }

    /// SEB-28: direct match, the host dies mid-broadcast of bundle 0 after delivering it to
    /// army 2 only. Army 1 (lowest survivor, no bundle) hosts; army 2 follows with its hello
    /// carrying bundle 0, which army 1 adopts. Nobody is dropped except the dead host.
    #[test]
    fn direct_match_lowest_survivor_without_bundle_zero_hosts() {
        let ticks = 600;
        let hs = handshake(3, 3, 2807, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let knobs = Knobs { wait: Duration::ZERO, orig_die_at: Some((0, vec![2])), ..Knobs::default() };
        let peers = run_migration(Start::Tcp, hs.clone(), ticks, None, knobs);
        assert!(peers[0].result.as_ref().unwrap_err().contains("killed by the test"), "{:?}", peers[0]);
        let (p1, p2) = (&peers[1], &peers[2]);
        assert_eq!((p1.army, p2.army), (1, 2));
        let hash = *p1.result.as_ref().unwrap();
        assert_eq!(*p2.result.as_ref().unwrap(), hash);
        assert_eq!(p1.tick, limit);
        assert_eq!(p2.tick, limit);
        assert_eq!(p1.migrations, vec![Migration { resume_turn: 1, old_host: 0, new_host: 1, caught_up: true }]);
        assert_eq!(p2.migrations, vec![Migration { resume_turn: 1, old_host: 0, new_host: 1, caught_up: false }]);
        assert_eq!(p1.takeovers, vec![(3, 0)]);
        assert_eq!(p2.takeovers, vec![(3, 0)]);
        assert_reference(&hs, &[(0, 1)], &[1, 2], hash);
    }

    /// Survivors noticing the loss far apart (a silent link only fails after `NET_TIMEOUT`)
    /// still end up in one match, with no slack (`wait = 0`): army 3's hello reaches the
    /// elected army 1 before army 1 notices the loss itself, and army 2 only notices after
    /// army 1 started gathering. Giving up on either side earlier split the match in two.
    #[test]
    fn survivors_noticing_the_loss_far_apart_still_end_together() {
        let ticks = 2400;
        let hs = handshake(4, 4, 6567, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let (hello3_tx, hello3_rx) = mpsc::channel();
        let (gather1_tx, gather1_rx) = mpsc::channel();
        let mut hooks = BTreeMap::new();
        hooks.insert(
            1,
            TestHooks { hold_before_migrate: Some(hello3_rx), on_gather: Some(gather1_tx), ..TestHooks::default() },
        );
        hooks.insert(2, TestHooks { hold_before_migrate: Some(gather1_rx), ..TestHooks::default() });
        hooks.insert(3, TestHooks { on_hello_sent: Some(hello3_tx), ..TestHooks::default() });
        let peers = run_migration(
            Start::Tcp,
            hs.clone(),
            450,
            None,
            Knobs { wait: Duration::ZERO, hooks, rejoin: false, ..Knobs::default() },
        );
        let survivors: Vec<&Peer> = peers[1..].iter().collect();
        let hash = agreed_hash(&survivors, limit);
        let resume = survivors[0].migrations[0].resume_turn;
        for p in &survivors {
            assert_eq!(p.migrations.len(), 1, "army {}", p.army);
            assert_eq!((p.migrations[0].old_host, p.migrations[0].new_host), (0, 1), "army {}", p.army);
            assert_eq!(p.takeovers.iter().map(|(_, a)| *a).collect::<Vec<_>>(), vec![0], "army {}", p.army);
        }
        assert_reference(&hs, &[(0, resume)], &[1, 2, 3], hash);
    }

    #[test]
    fn observers_follow_but_never_host() {
        let o = OBSERVER_ARMY_BASE;
        assert!(is_observer(o));
        let hs = handshake(2, 2, 1, 30);
        // An observer gets no listener, so it is never in anyone's candidate list.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let mut hs_obs = hs.clone();
        hs_obs.observers = 1;
        let h = std::thread::spawn(move || LockstepHost::accept_players(l, &hs_obs, &mut |_, _| {}).map(|_| ()));
        let (c1, hs1) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        let (c2, hs2) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        h.join().unwrap().unwrap();
        let m1 = MigratingClient::new(c1, &hs1, MigrationConfig::default());
        let m2 = MigratingClient::new(c2, &hs2, MigrationConfig::default());
        let (mut player, obs) = if is_observer(m1.local_army) { (m2, m1) } else { (m1, m2) };
        assert!(player.announce.is_some() && player.listener.is_some());
        assert!(obs.announce.is_none() && obs.listener.is_none());
        // A rejoiner's history holds the address of its previous life: recorded, but the
        // current listener keeps being announced until it comes back in a bundle.
        let me = player.local_army;
        let current = player.announce.unwrap();
        let stale: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let bundle = |turn, addr| TurnBundle {
            turn,
            hashes: vec![(me, 1)],
            batches: vec![],
            controls: vec![(me, NetControl::MigrateAddr(addr))],
        };
        player.observe(&bundle(0, stale));
        assert_eq!((player.announce, player.dir.get(&me)), (Some(current), Some(&stale)));
        player.observe(&bundle(1, current));
        assert_eq!((player.announce, player.dir.get(&me)), (None, Some(&current)));
    }
}
