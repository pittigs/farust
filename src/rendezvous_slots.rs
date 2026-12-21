//! Launcher plan phase 6b: matchmaking for dedicated servers. A dedicated server registers its
//! waiting match slots with the rendezvous; a client that wants "any server match" asks for one
//! and receives the address of a free slot.
//!
//! * `SlotHello` / `SlotChallenge` / `SlotRegister` / `SlotOk` (ids `123..=126`): the server
//!   proves it knows the operator's slot key (HMAC-SHA-256 over a fresh nonce, its id, its game
//!   version and the slot list; the key itself is never sent) and then *replaces* its whole slot
//!   list. The same call is the heartbeat (every [`HEARTBEAT`]) and the way a slot is closed:
//!   leave it out of the list. A server that stays silent for [`SERVER_TTL`] loses its slots.
//!   A rendezvous started without `--slot-key-file` accepts no servers.
//! * `SlotRequest` / `SlotAssigned` (ids `127` / `128`): a client names its game version and gets
//!   `addr` + map of a slot with a free seat, or an error. A handed-out seat is held for
//!   [`HOLD`] (the client is on its way); the next heartbeat's `joined` count turns it into a
//!   real seat, and a client that never shows up gives the seat back.
//!
//! The board itself ([`SlotBoard`]) takes the time as a plain millisecond number, so tests run
//! it on a fake clock.

use super::*;

pub(super) const MSG_SLOT_HELLO: u8 = 123;
pub(super) const MSG_SLOT_CHALLENGE: u8 = 124;
pub(super) const MSG_SLOT_REGISTER: u8 = 125;
pub(super) const MSG_SLOT_OK: u8 = 126;
pub(super) const MSG_SLOT_REQUEST: u8 = 127;
pub(super) const MSG_SLOT_ASSIGNED: u8 = 128;

/// How often a dedicated server repeats its registration.
pub const HEARTBEAT: Duration = Duration::from_secs(30);
/// A server not heard from for this long loses its slots.
pub const SERVER_TTL_MS: u64 = 90_000;
/// How long a handed-out seat is held for the client that asked for it.
pub const HOLD_MS: u64 = 60_000;
/// Limits (a hostile or buggy registrant cannot grow the board without bound).
pub const MAX_SERVERS: usize = 256;
pub const MAX_SLOTS_PER_SERVER: usize = 64;
const MAX_ADDR: usize = 100;
const MAX_ID: usize = 48;

/// One waiting match of a dedicated server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotInfo {
    /// `host:port` clients connect to.
    pub addr: String,
    pub map_id: String,
    /// Clients the match needs (armies `0..capacity`).
    pub capacity: u8,
    /// Clients already connected.
    pub joined: u8,
}

/// What a client gets for a server match request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotAssignment {
    pub addr: String,
    pub map_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SlMsg {
    Hello { server_id: String },
    Challenge { nonce: [u8; 16] },
    Register { mac: [u8; 32], version: GameVersion, slots: Vec<SlotInfo> },
    Ok { slots: u16 },
    Request { version: GameVersion },
    Assigned(SlotAssignment),
}

fn write_slot(out: &mut Vec<u8>, s: &SlotInfo) {
    write_str(out, &s.addr);
    write_str(out, &s.map_id);
    out.push(s.capacity);
    out.push(s.joined);
}

fn read_slot(data: &[u8], pos: &mut usize) -> Result<SlotInfo, String> {
    let addr = read_str(data, pos)?;
    let map_id = read_str(data, pos)?;
    let (capacity, joined) = (read_u8(data, pos)?, read_u8(data, pos)?);
    Ok(SlotInfo { addr, map_id, capacity, joined })
}

fn slots_bytes(version: GameVersion, slots: &[SlotInfo]) -> Vec<u8> {
    let mut out = Vec::new();
    write_game_version(&mut out, version);
    write_u16(&mut out, slots.len() as u16);
    for s in slots {
        write_slot(&mut out, s);
    }
    out
}

pub(super) fn encode(out: &mut Vec<u8>, m: &SlMsg) {
    match m {
        SlMsg::Hello { server_id } => {
            out.push(MSG_SLOT_HELLO);
            write_str(out, server_id);
        }
        SlMsg::Challenge { nonce } => {
            out.push(MSG_SLOT_CHALLENGE);
            out.extend_from_slice(nonce);
        }
        SlMsg::Register { mac, version, slots } => {
            out.push(MSG_SLOT_REGISTER);
            out.extend_from_slice(mac);
            out.extend_from_slice(&slots_bytes(*version, slots));
        }
        SlMsg::Ok { slots } => {
            out.push(MSG_SLOT_OK);
            write_u16(out, *slots);
        }
        SlMsg::Request { version } => {
            out.push(MSG_SLOT_REQUEST);
            write_game_version(out, *version);
        }
        SlMsg::Assigned(a) => {
            out.push(MSG_SLOT_ASSIGNED);
            write_str(out, &a.addr);
            write_str(out, &a.map_id);
        }
    }
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<SlMsg, String> {
    Ok(match id {
        MSG_SLOT_HELLO => SlMsg::Hello { server_id: read_str(data, pos)? },
        MSG_SLOT_CHALLENGE => {
            let mut nonce = [0u8; 16];
            for b in &mut nonce {
                *b = read_u8(data, pos)?;
            }
            SlMsg::Challenge { nonce }
        }
        MSG_SLOT_REGISTER => {
            let mut mac = [0u8; 32];
            for b in &mut mac {
                *b = read_u8(data, pos)?;
            }
            let version = read_game_version(data, pos)?;
            let n = read_u16(data, pos)? as usize;
            if n > MAX_SLOTS_PER_SERVER {
                return Err(format!("{n} slots in one registration (at most {MAX_SLOTS_PER_SERVER})"));
            }
            let slots = (0..n).map(|_| read_slot(data, pos)).collect::<Result<Vec<_>, _>>()?;
            SlMsg::Register { mac, version, slots }
        }
        MSG_SLOT_OK => SlMsg::Ok { slots: read_u16(data, pos)? },
        MSG_SLOT_REQUEST => SlMsg::Request { version: read_game_version(data, pos)? },
        MSG_SLOT_ASSIGNED => {
            SlMsg::Assigned(SlotAssignment { addr: read_str(data, pos)?, map_id: read_str(data, pos)? })
        }
        other => return Err(format!("unknown slot message {other}")),
    })
}

pub(super) fn fuzz_samples() -> Vec<SlMsg> {
    let v = GameVersion { rules: 70, protocol: 37 };
    vec![
        SlMsg::Hello { server_id: "eu-1".into() },
        SlMsg::Challenge { nonce: [7; 16] },
        SlMsg::Register {
            mac: [9; 32],
            version: v,
            slots: vec![SlotInfo {
                addr: "203.0.113.5:7000".into(),
                map_id: "SCMP_001".into(),
                capacity: 2,
                joined: 1,
            }],
        },
        SlMsg::Ok { slots: 1 },
        SlMsg::Request { version: v },
        SlMsg::Assigned(SlotAssignment { addr: "203.0.113.5:7000".into(), map_id: "SCMP_001".into() }),
    ]
}

// ---------------------------------------------------------------------------
// The board
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SlotState {
    info: SlotInfo,
    /// Expiry (ms) of every seat handed out and not yet seen as joined.
    holds: Vec<u64>,
}

#[derive(Debug)]
struct ServerSlots {
    version: GameVersion,
    slots: Vec<SlotState>,
    last_seen_ms: u64,
}

/// Why a request got no slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotRefusal {
    /// No server of this game version is registered at all.
    NoServer,
    /// Servers exist, but every seat is taken (or held).
    Full,
}

impl SlotRefusal {
    pub fn text(&self, version: GameVersion) -> String {
        match self {
            Self::NoServer => format!(
                "no server match for rules v{} / protocol v{} is listed right now",
                version.rules, version.protocol
            ),
            Self::Full => "every listed server match is full; try again in a moment".to_string(),
        }
    }
}

/// The registered slots of all dedicated servers, and the clock-free rules for handing them out.
#[derive(Debug, Default)]
pub struct SlotBoard {
    servers: HashMap<String, ServerSlots>,
}

impl SlotBoard {
    /// Replaces `server_id`'s slot list (registration and heartbeat in one). Slots that are not
    /// in the list are closed. Returns how many slots are open for requests.
    pub fn register(
        &mut self,
        server_id: &str,
        version: GameVersion,
        slots: Vec<SlotInfo>,
        now_ms: u64,
    ) -> Result<usize, String> {
        self.expire(now_ms);
        if server_id.is_empty() || server_id.len() > MAX_ID {
            return Err(format!("server id must be 1..={MAX_ID} characters"));
        }
        if slots.len() > MAX_SLOTS_PER_SERVER {
            return Err(format!("{} slots (at most {MAX_SLOTS_PER_SERVER})", slots.len()));
        }
        for s in &slots {
            if s.addr.is_empty() || s.addr.len() > MAX_ADDR || !s.addr.contains(':') {
                return Err("a slot needs a host:port address".to_string());
            }
            if s.capacity == 0 || s.capacity > 8 || s.joined > s.capacity {
                return Err(format!("slot {}: capacity {} / joined {} out of range", s.addr, s.capacity, s.joined));
            }
        }
        if !self.servers.contains_key(server_id) && self.servers.len() >= MAX_SERVERS {
            return Err(format!("{MAX_SERVERS} servers are registered already"));
        }
        let old = self.servers.remove(server_id);
        let new_slots: Vec<SlotState> = slots
            .into_iter()
            .map(|info| {
                let mut holds = Vec::new();
                if let Some(prev) = old.as_ref().and_then(|o| o.slots.iter().find(|p| p.info.addr == info.addr)) {
                    holds = prev.holds.clone();
                    // Seats that turned into connected clients are no longer holds (oldest first).
                    let arrived = info.joined.saturating_sub(prev.info.joined) as usize;
                    holds.drain(..arrived.min(holds.len()));
                }
                SlotState { info, holds }
            })
            .collect();
        let open = new_slots.iter().filter(|s| s.info.joined < s.info.capacity).count();
        self.servers.insert(server_id.to_string(), ServerSlots { version, slots: new_slots, last_seen_ms: now_ms });
        Ok(open)
    }

    /// Hands out one seat of a slot of `version`: the fullest match first (so matches start
    /// sooner), then by address.
    pub fn request(&mut self, version: GameVersion, now_ms: u64) -> Result<SlotAssignment, SlotRefusal> {
        self.expire(now_ms);
        let mut any_server = false;
        let mut best: Option<(&String, usize, u32)> = None;
        for (id, srv) in self.servers.iter().filter(|(_, s)| s.version == version) {
            any_server = true;
            for (i, s) in srv.slots.iter().enumerate() {
                let taken = u32::from(s.info.joined) + s.holds.len() as u32;
                if taken >= u32::from(s.info.capacity) {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some((bid, bi, btaken)) => {
                        let b = &self.servers[bid].slots[bi].info.addr;
                        taken > btaken || (taken == btaken && s.info.addr < *b)
                    }
                };
                if better {
                    best = Some((id, i, taken));
                }
            }
        }
        let Some((id, i, _)) = best.map(|(id, i, t)| (id.clone(), i, t)) else {
            return Err(if any_server { SlotRefusal::Full } else { SlotRefusal::NoServer });
        };
        let slot = &mut self.servers.get_mut(&id).expect("chosen server").slots[i];
        slot.holds.push(now_ms + HOLD_MS);
        Ok(SlotAssignment { addr: slot.info.addr.clone(), map_id: slot.info.map_id.clone() })
    }

    /// Drops silent servers and expired holds.
    pub fn expire(&mut self, now_ms: u64) {
        self.servers.retain(|_, s| now_ms.saturating_sub(s.last_seen_ms) < SERVER_TTL_MS);
        for s in self.servers.values_mut().flat_map(|s| s.slots.iter_mut()) {
            s.holds.retain(|&e| e > now_ms);
        }
    }

    /// Seats still free for `version` (numbers only: server info / tests).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn free_seats(&self, version: GameVersion) -> usize {
        self.servers
            .values()
            .filter(|s| s.version == version)
            .flat_map(|s| s.slots.iter())
            .map(|s| usize::from(s.info.capacity).saturating_sub(usize::from(s.info.joined) + s.holds.len()))
            .sum()
    }
}

// ---------------------------------------------------------------------------
// Server side
// ---------------------------------------------------------------------------

/// The board plus the operator's slot key.
#[derive(Default)]
pub(super) struct Slots {
    board: Mutex<SlotBoard>,
    key: Mutex<Option<Vec<u8>>>,
}

impl Slots {
    pub(super) fn set_key(&self, key: Option<String>) {
        *self.key.lock().unwrap_or_else(|p| p.into_inner()) = key.map(String::into_bytes);
    }

    fn key(&self) -> Option<Vec<u8>> {
        self.key.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

fn slot_mac(key: &[u8], nonce: &[u8; 16], server_id: &str, version: GameVersion, slots: &[SlotInfo]) -> [u8; 32] {
    let mut msg = b"farust-slots-v1\0".to_vec();
    msg.extend_from_slice(nonce);
    msg.extend_from_slice(server_id.as_bytes());
    msg.push(0);
    msg.extend_from_slice(&slots_bytes(version, slots));
    relay_node::hmac_sha256(key, &msg)
}

fn now_ms(state: &ServerState) -> u64 {
    state.ops.started.elapsed().as_millis() as u64
}

pub(super) fn serve(mut stream: TcpStream, state: &ServerState, m: SlMsg) {
    let fail = |stream: &mut TcpStream, why: &str| {
        let _ = send_msg(stream, &RvMsg::Error(why.to_string()));
    };
    match m {
        SlMsg::Hello { server_id } => {
            let Some(key) = state.slots.key() else {
                return fail(&mut stream, "this rendezvous accepts no server slots (start it with --slot-key-file)");
            };
            let nonce = relay_node::random_bytes::<16>();
            let _ = stream.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
            if send_msg(&mut stream, &RvMsg::Slots(SlMsg::Challenge { nonce })).is_err() {
                return;
            }
            let (mac, version, slots) = match recv_msg(&mut stream) {
                Ok(RvMsg::Slots(SlMsg::Register { mac, version, slots })) => (mac, version, slots),
                _ => return fail(&mut stream, "expected a slot registration"),
            };
            if !relay_node::ct_eq(&mac, &slot_mac(&key, &nonce, &server_id, version, &slots)) {
                return fail(&mut stream, "slot registration refused (wrong slot key)");
            }
            let now = now_ms(state);
            let reply = match state
                .slots
                .board
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .register(&server_id, version, slots, now)
            {
                Ok(open) => RvMsg::Slots(SlMsg::Ok { slots: open as u16 }),
                Err(e) => RvMsg::Error(e),
            };
            let _ = send_msg(&mut stream, &reply);
        }
        SlMsg::Request { version } => {
            let now = now_ms(state);
            let reply = match state.slots.board.lock().unwrap_or_else(|p| p.into_inner()).request(version, now) {
                Ok(a) => RvMsg::Slots(SlMsg::Assigned(a)),
                Err(r) => RvMsg::Error(r.text(version)),
            };
            let _ = send_msg(&mut stream, &reply);
        }
        SlMsg::Challenge { .. } | SlMsg::Register { .. } | SlMsg::Ok { .. } | SlMsg::Assigned(_) => {
            fail(&mut stream, "unexpected slot message");
        }
    }
}

// ---------------------------------------------------------------------------
// Client side
// ---------------------------------------------------------------------------

/// A dedicated server (re)registers its waiting slots at `rendezvous`. Returns how many slots
/// the rendezvous lists as open. Call it at start, every [`HEARTBEAT`], and whenever a slot
/// opens, fills or closes; a slot left out of `slots` is closed.
pub fn register_slots(
    rendezvous: &str,
    key: &str,
    server_id: &str,
    version: GameVersion,
    slots: &[SlotInfo],
    timeout: Duration,
) -> Result<usize, String> {
    let (mut s, _) = connect_with_timeout(rendezvous, timeout)?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    send_msg(&mut s, &RvMsg::Slots(SlMsg::Hello { server_id: server_id.to_string() }))?;
    let nonce = match recv_msg(&mut s)? {
        RvMsg::Slots(SlMsg::Challenge { nonce }) => nonce,
        RvMsg::Error(e) => return Err(e),
        other => return Err(format!("unexpected slot reply {other:?}")),
    };
    let mac = slot_mac(key.as_bytes(), &nonce, server_id, version, slots);
    send_msg(&mut s, &RvMsg::Slots(SlMsg::Register { mac, version, slots: slots.to_vec() }))?;
    match recv_msg(&mut s)? {
        RvMsg::Slots(SlMsg::Ok { slots }) => Ok(slots as usize),
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected slot reply {other:?}")),
    }
}

/// A client asks for the address of a free server match of its own game version.
pub fn request_server_slot(
    rendezvous: &str,
    version: GameVersion,
    timeout: Duration,
) -> Result<SlotAssignment, String> {
    let (mut s, _) = connect_with_timeout(rendezvous, timeout)?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    send_msg(&mut s, &RvMsg::Slots(SlMsg::Request { version }))?;
    match recv_msg(&mut s)? {
        RvMsg::Slots(SlMsg::Assigned(a)) => Ok(a),
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected slot reply {other:?}")),
    }
}

/// A loopback rendezvous that accepts slot registrations under `key` (tests).
#[cfg(test)]
pub(crate) fn test_server(tag: &str, key: Option<&str>) -> (RendezvousServer, PathBuf) {
    let dir = crate::platform::test_sandbox().join(format!("farust_slots_{tag}_{}", generate_token()));
    let opts = ServerOptions { slot_key: key.map(str::to_string), ..ServerOptions::default() };
    let srv = RendezvousServer::bind_with_options(
        "127.0.0.1:0",
        ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
        MatchmakingConfig { ratings_dir: dir.join("ratings"), ..Default::default() },
        ModStoreConfig { dir: dir.join("mods"), ..Default::default() },
        opts,
    )
    .unwrap();
    (srv, dir)
}

#[cfg(test)]
pub(crate) fn test_server_with_slot_key(tag: &str, key: &str) -> (RendezvousServer, PathBuf) {
    test_server(tag, Some(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    const V: GameVersion = GameVersion { rules: 70, protocol: 37 };
    const OTHER: GameVersion = GameVersion { rules: 70, protocol: 36 };

    fn slot(addr: &str, capacity: u8, joined: u8) -> SlotInfo {
        SlotInfo { addr: addr.into(), map_id: "SCMP_001".into(), capacity, joined }
    }

    #[test]
    fn a_seat_is_handed_out_once() {
        let mut b = SlotBoard::default();
        assert_eq!(b.register("s1", V, vec![slot("1.2.3.4:7000", 1, 0)], 0).unwrap(), 1);
        let a = b.request(V, 10).unwrap();
        assert_eq!(a.addr, "1.2.3.4:7000");
        assert_eq!(b.request(V, 11), Err(SlotRefusal::Full), "the single seat is held for the first client");
        // Two seats: two clients, the third is refused.
        b.register("s2", V, vec![slot("5.6.7.8:7000", 2, 0)], 20).unwrap();
        assert_eq!(b.request(V, 21).unwrap().addr, "5.6.7.8:7000");
        assert_eq!(b.request(V, 22).unwrap().addr, "5.6.7.8:7000");
        assert_eq!(b.request(V, 23), Err(SlotRefusal::Full));
    }

    #[test]
    fn a_full_server_is_refused_and_a_hold_that_never_arrives_is_given_back() {
        let mut b = SlotBoard::default();
        b.register("s1", V, vec![slot("1.2.3.4:7000", 2, 2)], 0).unwrap();
        assert_eq!(b.request(V, 1), Err(SlotRefusal::Full), "all seats are connected clients");
        b.register("s1", V, vec![slot("1.2.3.4:7000", 2, 1)], 2).unwrap();
        assert!(b.request(V, 3).is_ok());
        assert_eq!(b.request(V, 4), Err(SlotRefusal::Full));
        // The client never shows up: the hold runs out and the seat is free again (heartbeats
        // keep the server alive).
        b.register("s1", V, vec![slot("1.2.3.4:7000", 2, 1)], 40_000).unwrap();
        assert_eq!(b.request(V, 40_001), Err(SlotRefusal::Full));
        b.register("s1", V, vec![slot("1.2.3.4:7000", 2, 1)], 70_000).unwrap();
        assert!(b.request(V, 70_001).is_ok(), "hold of {HOLD_MS} ms expired");
    }

    #[test]
    fn an_arriving_client_turns_its_hold_into_a_seat_without_counting_twice() {
        let mut b = SlotBoard::default();
        b.register("s1", V, vec![slot("1.2.3.4:7000", 3, 0)], 0).unwrap();
        assert!(b.request(V, 1).is_ok());
        // The client connected: joined 1, and the hold must not count on top of it.
        b.register("s1", V, vec![slot("1.2.3.4:7000", 3, 1)], 2).unwrap();
        assert_eq!(b.free_seats(V), 2);
    }

    #[test]
    fn a_closed_slot_is_not_handed_out_again() {
        let mut b = SlotBoard::default();
        b.register("s1", V, vec![slot("1.2.3.4:7000", 2, 0), slot("1.2.3.4:7001", 2, 0)], 0).unwrap();
        // The match on 7000 closes: the next registration leaves it out.
        b.register("s1", V, vec![slot("1.2.3.4:7001", 2, 0)], 5).unwrap();
        for _ in 0..2 {
            assert_eq!(b.request(V, 6).unwrap().addr, "1.2.3.4:7001");
        }
        assert_eq!(b.request(V, 7), Err(SlotRefusal::Full));
        // A server that goes silent loses everything; an empty list closes all.
        b.register("s1", V, vec![], 8).unwrap();
        assert_eq!(b.request(V, 9), Err(SlotRefusal::Full));
        b.register("s2", V, vec![slot("9.9.9.9:7000", 2, 0)], 10).unwrap();
        assert!(b.request(V, 11).is_ok());
        b.expire(10 + SERVER_TTL_MS + 1);
        assert_eq!(b.request(V, 10 + SERVER_TTL_MS + 1), Err(SlotRefusal::NoServer));
    }

    #[test]
    fn only_servers_of_the_same_game_version_are_listed_and_the_fullest_match_goes_first() {
        let mut b = SlotBoard::default();
        b.register("old", OTHER, vec![slot("1.1.1.1:7000", 2, 0)], 0).unwrap();
        assert_eq!(b.request(V, 1), Err(SlotRefusal::NoServer));
        b.register("new", V, vec![slot("2.2.2.2:7000", 4, 0), slot("2.2.2.2:7001", 4, 2)], 0).unwrap();
        assert_eq!(b.request(V, 1).unwrap().addr, "2.2.2.2:7001", "the match with players fills first");
    }

    #[test]
    fn registrations_are_bounded_and_validated() {
        let mut b = SlotBoard::default();
        assert!(b.register("", V, vec![], 0).is_err());
        assert!(b.register("s", V, vec![slot("no-port", 2, 0)], 0).is_err());
        assert!(b.register("s", V, vec![slot("1.2.3.4:1", 0, 0)], 0).is_err());
        assert!(b.register("s", V, vec![slot("1.2.3.4:1", 2, 3)], 0).is_err());
        let many = (0..=MAX_SLOTS_PER_SERVER).map(|i| slot(&format!("1.2.3.4:{}", 1000 + i), 2, 0)).collect();
        assert!(b.register("s", V, many, 0).is_err());
    }

    #[test]
    fn messages_round_trip() {
        for m in fuzz_samples() {
            let mut out = Vec::new();
            encode(&mut out, &m);
            let mut pos = 1;
            assert_eq!(decode(out[0], &out, &mut pos).unwrap(), m);
            assert_eq!(pos, out.len());
        }
    }

    // ---- over the wire ----

    const KEY: &str = "slot-key-for-tests-0123456789";

    fn server(tag: &str, key: Option<&str>) -> (RendezvousServer, PathBuf) {
        test_server(tag, key)
    }

    const T: Duration = Duration::from_secs(5);

    #[test]
    fn a_registered_slot_is_handed_to_one_client_through_the_rendezvous() {
        let (mut srv, dir) = server("flow", Some(KEY));
        let rv = srv.local_addr().to_string();
        assert_eq!(register_slots(&rv, KEY, "eu-1", V, &[slot("127.0.0.1:7000", 1, 0)], T).unwrap(), 1);
        let got = request_server_slot(&rv, V, T).unwrap();
        assert_eq!((got.addr.as_str(), got.map_id.as_str()), ("127.0.0.1:7000", "SCMP_001"));
        let err = request_server_slot(&rv, V, T).unwrap_err();
        assert!(err.contains("full"), "{err}");
        // The match closes: registering without the slot keeps it closed.
        register_slots(&rv, KEY, "eu-1", V, &[], T).unwrap();
        assert!(request_server_slot(&rv, V, T).is_err());
        // Another game version never gets it.
        register_slots(&rv, KEY, "eu-1", V, &[slot("127.0.0.1:7001", 2, 0)], T).unwrap();
        let e = request_server_slot(&rv, OTHER, T).unwrap_err();
        assert!(e.contains("protocol v36"), "{e}");
        srv.shutdown();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn registration_needs_the_slot_key_and_a_server_without_one_accepts_nothing() {
        let (mut srv, dir) = server("auth", Some(KEY));
        let rv = srv.local_addr().to_string();
        let e =
            register_slots(&rv, "another-key-0123456789abcdef", "x", V, &[slot("127.0.0.1:1", 2, 0)], T).unwrap_err();
        assert!(e.contains("wrong slot key") && !e.contains(KEY), "{e}");
        assert!(request_server_slot(&rv, V, T).is_err(), "a refused registration lists nothing");
        srv.shutdown();
        let (mut open, dir2) = server("nokey", None);
        let e = register_slots(&open.local_addr().to_string(), KEY, "x", V, &[], T).unwrap_err();
        assert!(e.contains("accepts no server slots"), "{e}");
        open.shutdown();
        let _ = fs::remove_dir_all(dir);
        let _ = fs::remove_dir_all(dir2);
    }
}
