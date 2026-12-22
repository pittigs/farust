//! Phase 200: real network round-trip times for the multiplayer status line.
//!
//! Before Phase 200 the HUD's `PING` was the time from submitting the local turn packet to
//! receiving that turn's bundle. That is a *turn* latency: it contains the wait for the
//! other peers to reach and send the same turn (each peer runs on its own clock, so their
//! turn boundaries are offset by up to the input delay) and, on the host, the slowest peer.
//! Two games on one machine showed about 100 ms there although the network takes well
//! under a millisecond.
//!
//! Now every lockstep link measures the real round trip, independent of turn pacing:
//! - **TCP** (direct, rendezvous relay, Steam Datagram Relay bridge — all three carry the
//!   turn stream over a TCP byte stream): the link is moved onto a [`PingLink`] when the turn
//!   stream starts. Its reader thread takes every frame off the socket at once, answers a
//!   [`MSG_NET_PING`] immediately with a [`MSG_NET_PONG`] echoing the sender's timestamp, and
//!   passes turn frames on (in order) to the lockstep thread. A pinger thread sends one ping
//!   per [`PING_INTERVAL`]. Through a relay the echo travels both tunnels, so the value is
//!   the end-to-end round trip through the relay.
//! - **UDP**: the reliable channel already keeps a Karn/Jacobson smoothed RTT from its acks
//!   (answered by the mux thread, not the sim); the board reads it live.
//! - **Per-player pings** for clients and observers: the host sends its own per-link table
//!   ([`MSG_NET_PINGS`]) about once per second after a bundle. A client's latency to
//!   another player is its own round trip to the host plus the host's round trip to that
//!   player (the star topology every turn travels).
//!
//! Nothing here touches the simulation: no sim state, nothing hashed, nothing recorded. The
//! frames are new on the turn connection, hence protocol v34.

use std::collections::BTreeMap;
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::skirmish::ArmyId;
use crate::udp_transport::{ChannelStats, RttEstimator};

/// `[40, t u64]`: echo request; `t` is opaque to the receiver (the sender's clock, µs).
pub(crate) const MSG_NET_PING: u8 = 40;
/// `[41, t u64]`: echo reply, the request's payload unchanged.
pub(crate) const MSG_NET_PONG: u8 = 41;
/// `[42, n u8, (army u8, srtt_ms u16, rttvar_ms u16) × n]`: the host's per-link round trips.
pub(crate) const MSG_NET_PINGS: u8 = 42;
/// One echo request per link and second (9 bytes + framing).
pub const PING_INTERVAL: Duration = Duration::from_secs(1);
/// Status-line colour thresholds (round trip, ms).
pub const PING_WARN_MS: f64 = 150.0;
pub const PING_BAD_MS: f64 = 300.0;
/// A host table older than this is not used for per-player values.
const TABLE_STALE: Duration = Duration::from_secs(5);

/// Whether a frame is Phase 200 link traffic (never a turn frame).
pub(crate) fn is_link_frame(frame: &[u8]) -> bool {
    matches!(frame.first(), Some(&(MSG_NET_PING | MSG_NET_PONG | MSG_NET_PINGS)))
}

pub(crate) fn encode_ping(t_us: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    out.push(MSG_NET_PING);
    out.extend_from_slice(&t_us.to_le_bytes());
    out
}

/// The reply to a ping frame (`None` if `frame` is not a well-formed ping).
pub(crate) fn pong_for(frame: &[u8]) -> Option<Vec<u8>> {
    (frame.len() == 9 && frame[0] == MSG_NET_PING).then(|| {
        let mut out = frame.to_vec();
        out[0] = MSG_NET_PONG;
        out
    })
}

pub(crate) fn decode_pong(frame: &[u8]) -> Option<u64> {
    (frame.len() == 9 && frame[0] == MSG_NET_PONG).then(|| u64::from_le_bytes(frame[1..9].try_into().unwrap_or([0; 8])))
}

/// One measured round trip: smoothed value and its mean deviation (jitter), ms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rtt {
    pub srtt_ms: f64,
    pub rttvar_ms: f64,
}

fn ms_u16(v: f64) -> u16 {
    v.round().clamp(0.0, u16::MAX as f64) as u16
}

pub(crate) fn encode_pings(table: &[(ArmyId, Rtt)]) -> Vec<u8> {
    let n = table.len().min(255);
    let mut out = Vec::with_capacity(2 + 5 * n);
    out.push(MSG_NET_PINGS);
    out.push(n as u8);
    for (army, r) in table.iter().take(n) {
        out.push(*army);
        out.extend_from_slice(&ms_u16(r.srtt_ms).to_le_bytes());
        out.extend_from_slice(&ms_u16(r.rttvar_ms).to_le_bytes());
    }
    out
}

pub(crate) fn decode_pings(frame: &[u8]) -> Result<Vec<(ArmyId, Rtt)>, String> {
    if frame.first() != Some(&MSG_NET_PINGS) || frame.len() < 2 {
        return Err("expected ping table".to_string());
    }
    let n = frame[1] as usize;
    if frame.len() != 2 + 5 * n {
        return Err(format!("ping table of {n} entries has {} bytes", frame.len()));
    }
    Ok(frame[2..]
        .as_chunks::<5>()
        .0
        .iter()
        .map(|c| {
            let srtt = u16::from_le_bytes([c[1], c[2]]) as f64;
            let var = u16::from_le_bytes([c[3], c[4]]) as f64;
            (c[0], Rtt { srtt_ms: srtt, rttvar_ms: var })
        })
        .collect())
}

/// Where a direct link's round trip comes from.
#[derive(Clone)]
enum Source {
    /// Ping/pong on a TCP link ([`PingLink`]).
    Echo(Arc<Mutex<RttEstimator>>),
    /// The UDP channel's own ack-based estimator.
    Udp(Arc<Mutex<ChannelStats>>),
}

impl Source {
    fn read(&self) -> Option<Rtt> {
        match self {
            Source::Echo(e) => {
                let e = e.lock().ok()?;
                e.srtt_ms().map(|s| Rtt { srtt_ms: s, rttvar_ms: e.rttvar_ms() })
            }
            Source::Udp(s) => {
                let s = s.lock().ok()?;
                s.has_rtt.then_some(Rtt { srtt_ms: s.srtt_ms, rttvar_ms: s.rttvar_ms })
            }
        }
    }
}

#[derive(Default)]
struct BoardInner {
    /// This peer's direct links (host: every client; client: the host).
    links: BTreeMap<ArmyId, Source>,
    /// The host's direct links as it last reported them (clients and observers).
    via_host: Vec<(ArmyId, Rtt)>,
    via_host_at: Option<Instant>,
}

/// Phase 200: this peer's measured round trips, shared between the network threads (which
/// write) and the UI (which reads). Cheap to clone.
#[derive(Clone, Default)]
pub struct PingBoard(Arc<Mutex<BoardInner>>);

impl PingBoard {
    fn with<R>(&self, f: impl FnOnce(&mut BoardInner) -> R) -> Option<R> {
        self.0.lock().ok().map(|mut g| f(&mut g))
    }

    /// A fresh echo estimator for the link to `army` (replacing an older link's).
    pub(crate) fn echo_link(&self, army: ArmyId) -> Arc<Mutex<RttEstimator>> {
        let est = Arc::new(Mutex::new(RttEstimator::new()));
        self.with(|b| b.links.insert(army, Source::Echo(est.clone())));
        est
    }

    pub(crate) fn udp_link(&self, army: ArmyId, stats: Arc<Mutex<ChannelStats>>) {
        self.with(|b| {
            let same = matches!(b.links.get(&army), Some(Source::Udp(s)) if Arc::ptr_eq(s, &stats));
            if !same {
                b.links.insert(army, Source::Udp(stats));
            }
        });
    }

    pub(crate) fn remove(&self, army: ArmyId) {
        self.with(|b| b.links.remove(&army));
    }

    /// Forgets everything (host migration: the links are new).
    pub(crate) fn clear(&self) {
        self.with(|b| *b = BoardInner::default());
    }

    pub(crate) fn set_via_host(&self, table: Vec<(ArmyId, Rtt)>) {
        self.with(|b| {
            b.via_host = table;
            b.via_host_at = Some(Instant::now());
        });
    }

    /// Every measured direct link (the host's [`MSG_NET_PINGS`] table).
    pub fn direct(&self) -> Vec<(ArmyId, Rtt)> {
        self.with(|b| b.links.iter().filter_map(|(a, s)| s.read().map(|r| (*a, r))).collect()).unwrap_or_default()
    }

    /// Lockstep latency from `local` to every other player army `0..players` that has a
    /// value: the direct link where there is one, else (on a client or observer) the round
    /// trip to the host plus the host's round trip to that player.
    pub fn player_pings(&self, local: ArmyId, players: usize) -> BTreeMap<ArmyId, Rtt> {
        let host = super::HOST_ARMY;
        self.with(|b| {
            let mut out = BTreeMap::new();
            let to_host = b.links.get(&host).and_then(Source::read);
            let fresh = b.via_host_at.is_some_and(|t| t.elapsed() < TABLE_STALE);
            for army in 0..players.min(super::OBSERVER_ARMY_BASE as usize) as ArmyId {
                if army == local {
                    continue;
                }
                let direct = b.links.get(&army).and_then(Source::read);
                let relayed = || {
                    let up = to_host?;
                    let (_, far) = b.via_host.iter().find(|(a, _)| *a == army).filter(|_| fresh)?;
                    Some(Rtt { srtt_ms: up.srtt_ms + far.srtt_ms, rttvar_ms: up.rttvar_ms + far.rttvar_ms })
                };
                if let Some(r) = direct.or_else(relayed) {
                    out.insert(army, r);
                }
            }
            out
        })
        .unwrap_or_default()
    }

    /// The highest [`Self::player_pings`] value (the status line's `PING`).
    pub fn worst(&self, local: ArmyId, players: usize) -> Option<f64> {
        self.player_pings(local, players)
            .values()
            .map(|r| r.srtt_ms)
            .fold(None, |m, v| Some(m.map_or(v, |m: f64| m.max(v))))
    }
}

/// Colour class of a round trip on the HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PingLevel {
    Good,
    Warn,
    Bad,
}

pub fn ping_level(ms: f64) -> PingLevel {
    if ms > PING_BAD_MS {
        PingLevel::Bad
    } else if ms > PING_WARN_MS {
        PingLevel::Warn
    } else {
        PingLevel::Good
    }
}

/// `23MS`, `<1MS`, or `--` before the first measurement.
pub fn format_ms(ms: Option<f64>) -> String {
    match ms {
        Some(v) if v < 0.5 => "<1MS".to_string(),
        Some(v) => format!("{:.0}MS", v.min(9999.0)),
        None => "--".to_string(),
    }
}

// ---------------------------------------------------------------------------
// TCP link with a network reader thread
// ---------------------------------------------------------------------------

/// A TCP lockstep link whose frames are read by a network thread: echo requests are
/// answered there at once (whatever the sim or the lockstep thread are doing), replies
/// update the link's estimator, the host's ping table goes to the board, and every other
/// frame reaches [`Self::read_frame`] in order.
pub struct PingLink {
    writer: Arc<Mutex<TcpStream>>,
    rx: Receiver<Result<Vec<u8>, String>>,
    read_timeout: Option<Duration>,
    stop: Arc<AtomicBool>,
    local_addr: Option<SocketAddr>,
    /// The reader thread reported EOF / an error (every later read fails at once).
    closed: bool,
}

impl PingLink {
    /// Moves `stream` onto a reader and a pinger thread. `board` receives the host's ping
    /// table when this link is a client's link to the host.
    ///
    /// The first echo request goes out once a frame from the peer arrived: the peer is then
    /// in the turn phase with its own reader running, so no request waits in its socket
    /// while it still accepts other players or syncs (a sample that long would linger in the
    /// smoothed value for many seconds).
    pub fn start(
        stream: TcpStream,
        est: Arc<Mutex<RttEstimator>>,
        board: Option<PingBoard>,
        interval: Duration,
    ) -> Result<Self, String> {
        let local_addr = stream.local_addr().ok();
        let mut reader = stream.try_clone().map_err(|e| format!("ping link clone: {e}"))?;
        // The reader blocks until data, EOF or the shutdown in `Drop`; read deadlines are
        // applied to the channel instead.
        let _ = reader.set_read_timeout(None);
        let writer = Arc::new(Mutex::new(stream));
        let stop = Arc::new(AtomicBool::new(false));
        let live = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let epoch = Instant::now();
        {
            let (writer, live) = (writer.clone(), live.clone());
            std::thread::Builder::new()
                .name("net-link-read".into())
                .spawn(move || {
                    loop {
                        let frame = match super::read_frame(&mut reader) {
                            Ok(f) => f,
                            Err(e) => {
                                let _ = tx.send(Err(e));
                                return;
                            }
                        };
                        live.store(true, Ordering::Relaxed);
                        match frame[0] {
                            MSG_NET_PING => {
                                if let Some(pong) = pong_for(&frame)
                                    && let Ok(mut w) = writer.lock()
                                {
                                    let _ = super::write_frame(&mut w, &pong);
                                }
                            }
                            MSG_NET_PONG => {
                                if let Some(t) = decode_pong(&frame) {
                                    let now = epoch.elapsed().as_micros() as u64;
                                    if now >= t
                                        && let Ok(mut e) = est.lock()
                                    {
                                        e.observe((now - t) as f64 / 1000.0);
                                    }
                                }
                            }
                            MSG_NET_PINGS => {
                                if let (Some(b), Ok(table)) = (&board, decode_pings(&frame)) {
                                    b.set_via_host(table);
                                }
                            }
                            _ => {
                                if tx.send(Ok(frame)).is_err() {
                                    return;
                                }
                            }
                        }
                    }
                })
                .map_err(|e| format!("ping link reader: {e}"))?;
        }
        {
            let (writer, stop) = (writer.clone(), stop.clone());
            std::thread::Builder::new()
                .name("net-link-ping".into())
                .spawn(move || {
                    while !live.load(Ordering::Relaxed) {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    while !stop.load(Ordering::Relaxed) {
                        let t = epoch.elapsed().as_micros() as u64;
                        let sent = writer.lock().map(|mut w| super::write_frame(&mut w, &encode_ping(t)).is_ok());
                        if !matches!(sent, Ok(true)) {
                            return;
                        }
                        let next = Instant::now() + interval;
                        while !stop.load(Ordering::Relaxed) && Instant::now() < next {
                            std::thread::sleep(Duration::from_millis(20).min(interval));
                        }
                    }
                })
                .map_err(|e| format!("ping link pinger: {e}"))?;
        }
        Ok(Self { writer, rx, read_timeout: None, stop, local_addr, closed: false })
    }

    pub fn write_frame(&mut self, payload: &[u8]) -> Result<(), String> {
        let mut w = self.writer.lock().map_err(|_| "net write: link poisoned".to_string())?;
        super::write_frame(&mut w, payload)
    }

    /// Next turn-stream frame, honouring the read timeout.
    pub fn read_frame(&mut self) -> Result<Vec<u8>, String> {
        if self.closed {
            return Err("net read: connection closed".to_string());
        }
        let r = match self.read_timeout {
            Some(t) => self.rx.recv_timeout(t),
            None => self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        self.take(r)
    }

    /// Waits up to `slice` for the next frame; `Ok(None)` if none arrived.
    pub fn poll_frame(&mut self, slice: Duration) -> Result<Option<Vec<u8>>, String> {
        if self.closed {
            return Err("connection closed".to_string());
        }
        match self.rx.recv_timeout(slice) {
            Err(RecvTimeoutError::Timeout) => Ok(None),
            r => self.take(r).map(Some),
        }
    }

    fn take(&mut self, r: Result<Result<Vec<u8>, String>, RecvTimeoutError>) -> Result<Vec<u8>, String> {
        match r {
            Ok(Ok(f)) => Ok(f),
            Ok(Err(e)) => {
                self.closed = true;
                Err(e)
            }
            Err(RecvTimeoutError::Timeout) => Err("net read len: timed out".to_string()),
            Err(RecvTimeoutError::Disconnected) => {
                self.closed = true;
                Err("net read: connection closed".to_string())
            }
        }
    }

    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) {
        self.read_timeout = timeout;
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(w) = self.writer.lock() {
            let _ = w.shutdown(Shutdown::Both);
        }
    }

    /// Test fault injection: closes only the sending half, so what was written still arrives.
    #[cfg(test)]
    pub fn shutdown_write(&self) {
        if let Ok(w) = self.writer.lock() {
            let _ = w.shutdown(Shutdown::Write);
        }
    }

    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.local_addr
    }
}

impl Drop for PingLink {
    fn drop(&mut self) {
        // The reader thread holds a clone of the socket: close the connection explicitly so
        // it ends (and the peer sees EOF) exactly as when a plain stream is dropped.
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_are_told_apart_from_turn_frames() {
        let ping = encode_ping(123_456);
        assert!(is_link_frame(&ping));
        let pong = pong_for(&ping).unwrap();
        assert_eq!(decode_pong(&pong), Some(123_456));
        assert!(pong_for(&pong).is_none());
        let t = vec![(1, Rtt { srtt_ms: 23.4, rttvar_ms: 2.0 }), (201, Rtt { srtt_ms: 70_000.0, rttvar_ms: 0.0 })];
        let enc = encode_pings(&t);
        assert!(is_link_frame(&enc));
        let dec = decode_pings(&enc).unwrap();
        assert_eq!(dec[0], (1, Rtt { srtt_ms: 23.0, rttvar_ms: 2.0 }));
        assert_eq!(dec[1].1.srtt_ms, 65_535.0);
        assert!(decode_pings(&enc[..enc.len() - 1]).is_err());
        // Every lockstep, handshake and migration tag stays outside the link range.
        for tag in 1u8..=17 {
            assert!(!is_link_frame(&[tag, 0]));
        }
    }

    #[test]
    fn client_latency_to_a_far_player_goes_through_the_host() {
        let b = PingBoard::default();
        let est = b.echo_link(0);
        est.lock().unwrap().observe(20.0);
        b.set_via_host(vec![(1, Rtt { srtt_ms: 10.0, rttvar_ms: 1.0 }), (2, Rtt { srtt_ms: 80.0, rttvar_ms: 4.0 })]);
        let p = b.player_pings(1, 3);
        assert_eq!(p.len(), 2, "host and army 2, not self: {p:?}");
        assert_eq!(p[&0].srtt_ms, 20.0);
        assert_eq!(p[&2].srtt_ms, 100.0);
        assert_eq!(b.worst(1, 3), Some(100.0));
        // Observers are never "players" of the line.
        b.set_via_host(vec![(200, Rtt { srtt_ms: 900.0, rttvar_ms: 0.0 })]);
        assert_eq!(b.worst(1, 3), Some(20.0));
        b.clear();
        assert_eq!(b.worst(1, 3), None);
    }

    #[test]
    fn levels_and_text() {
        assert_eq!(ping_level(23.0), PingLevel::Good);
        assert_eq!(ping_level(150.0), PingLevel::Good);
        assert_eq!(ping_level(151.0), PingLevel::Warn);
        assert_eq!(ping_level(300.0), PingLevel::Warn);
        assert_eq!(ping_level(301.0), PingLevel::Bad);
        assert_eq!(format_ms(Some(0.2)), "<1MS");
        assert_eq!(format_ms(Some(23.4)), "23MS");
        assert_eq!(format_ms(None), "--");
    }
}
