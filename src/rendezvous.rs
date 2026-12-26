//! Phase 26 invite codes, lightweight TCP rendezvous, and zero-dependency TCP relay fallback.
//!
//! Peers behind strict NAT or firewalls do not need port-forwarding or IP sharing:
//! 1. The host opens a local listener (as usual) and holds one outbound control TCP stream to a
//!    `farust rendezvous` server under a random unambiguous 8-char code (`XXXX-XXXX`).
//! 2. Invited players look up the code: the client tries direct addresses first (short timeout)
//!    and automatically falls back to opening a relayed TCP stream through the rendezvous server.
//! 3. Once `RelayReady` / `TunnelGo` completes, the rendezvous server splices bytes
//!    bi-directionally (`std::io::copy`), so the existing v4 lobby and lockstep protocols run
//!    over the exact returned `TcpStream` unchanged.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::replay::{REPLAY_MAGIC, Replay, read_str, read_u8, read_u32, read_u64, write_str};
use crate::udp_transport::{
    NetemConfig, ROLE_CLIENT, ROLE_HOST, UdpChannel, UdpMux, decode_rv_reg, encode_rv_ack, next_punch_token,
};

pub const DEFAULT_ADDR: &str = "127.0.0.1:15050";
/// Phase 276: the built-in public rendezvous. One constant, so the name is
/// easy to change; tests never contact it (they inject loopback lists).
pub const PUBLIC_DEFAULT_ADDR: &str = "play.frontierrift.eu:15050";
/// Phase 276: servers tried, in order, when the player has set nothing:
/// the public server first, then a server on this machine.
pub const DEFAULT_SERVER_ADDRS: &[&str] = &[PUBLIC_DEFAULT_ADDR, DEFAULT_ADDR];
/// Phase 276: the slowly changing version of the rendezvous wire itself
/// (the frame byte and the `WireHello` negotiation). It is not the game
/// rules or lockstep protocol version and changes only when rendezvous
/// messages change incompatibly.
pub const SERVER_WIRE_VERSION: u16 = 2;
/// The wire version before the authenticated key handshake (launcher plan phase 4b): a server
/// or client of this version sends the player key in the clear.
pub const LEGACY_WIRE_VERSION: u16 = 1;

/// Phase 276: one game build's rules + lockstep protocol version, as
/// carried by lobbies, listings, the ranked queue and reports. The server
/// brings players of the same version together; it needs its own sim only
/// for the versions in [`GameVersion::known_by_server`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct GameVersion {
    pub rules: u32,
    pub protocol: u32,
}

impl GameVersion {
    /// This build's version.
    pub const LOCAL: Self = Self { rules: crate::skirmish::RULES_VERSION, protocol: crate::net::PROTOCOL_VERSION };
    /// A version this server build can judge itself (ranked results, stored
    /// replays): only its own sim. Other versions still play unranked.
    pub fn known_by_server(self) -> bool {
        self == Self::LOCAL
    }
    /// Plain words for a mismatch between `self` (mine) and `other`.
    pub fn mismatch_text(self, other: Self, what: &str) -> String {
        format!(
            "{what} is for rules v{} / protocol v{}; you are rules v{} / protocol v{} — players on different game versions cannot meet; update the older game (unranked play on your own version is unaffected on a server that lists it)",
            other.rules, other.protocol, self.rules, self.protocol
        )
    }
}

/// Phase 276: what a client learns about a server before trusting it with
/// a lobby or a queue join (shown on the network page).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerCompat {
    pub reachable: bool,
    /// The server speaks this client's rendezvous wire version.
    pub wire_ok: bool,
    /// A pre-276 server (no `WireHello`): it only serves its own build.
    pub legacy_server: bool,
    pub server_version: Option<GameVersion>,
    /// The server can judge ranked results and replays of my version.
    pub known_for_my_version: bool,
    /// Launcher plan phase 4b: the server speaks wire 2, so the player key is never sent to
    /// it. `false` = an older server (or `--auth legacy`): sign-in sends the key unprotected.
    pub secure_signin: bool,
    pub note: String,
}

impl ServerCompat {
    pub fn summary(&self, mine: GameVersion) -> String {
        if !self.reachable {
            return "server unreachable".into();
        }
        if self.legacy_server {
            return format!(
                "server reachable; pre-276 server (serves only its own build: rules v{} / protocol v{} assumed)",
                mine.rules, mine.protocol
            );
        }
        let sv = self.server_version.unwrap_or(GameVersion::LOCAL);
        if !self.wire_ok {
            return format!(
                "server reachable but rendezvous wire mismatch (server rules v{} / protocol v{})",
                sv.rules, sv.protocol
            );
        }
        let signin = if self.secure_signin {
            "secure sign-in"
        } else {
            "this server does not support secure sign-in; your player key would be sent unprotected"
        };
        if self.known_for_my_version {
            format!(
                "server reachable; wire v{SERVER_WIRE_VERSION} ok; ranked and replays available for your version (server build rules v{} / protocol v{}); {signin}",
                sv.rules, sv.protocol
            )
        } else {
            format!(
                "server reachable; wire v{SERVER_WIRE_VERSION} ok; unranked play available, but this server does not know rules v{} / protocol v{}, so ranked results and replay storage are refused (server build rules v{} / protocol v{})",
                mine.rules, mine.protocol, sv.rules, sv.protocol
            )
        }
    }
}
/// Phase 47: maximum single replay upload size (8 MiB).
pub const MAX_REPLAY_UPLOAD_BYTES: usize = 8 * 1024 * 1024;
/// Phase 47: default total replay storage quota on the rendezvous server (256 MiB).
pub const DEFAULT_REPLAY_QUOTA_BYTES: u64 = 256 * 1024 * 1024;
/// Wire frame cap for rendezvous TCP streams (accommodates 8 MiB replay payloads + headers).
const MAX_RV_FRAME_BYTES: usize = MAX_REPLAY_UPLOAD_BYTES + 4096;
const REPLAY_XFER_TIMEOUT: Duration = Duration::from_secs(15);

/// Unambiguous 32-character Crockford-like alphabet (no 0/O/1/I).
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

const MAGIC: u8 = b'R';
const VERSION: u8 = 1;

const MSG_REGISTER: u8 = 1;
const MSG_REGISTERED: u8 = 2;
const MSG_PING: u8 = 3;
const MSG_PONG: u8 = 4;
const MSG_UNREGISTER: u8 = 5;
const MSG_LOOKUP: u8 = 6;
const MSG_FOUND: u8 = 7;
const MSG_CLIENT_RELAY: u8 = 8;
const MSG_OPEN_TUNNEL: u8 = 9;
const MSG_HOST_TUNNEL: u8 = 10;
const MSG_TUNNEL_GO: u8 = 11;
const MSG_RELAY_READY: u8 = 12;
const MSG_ERROR: u8 = 13;
// Phase 44 backward-compatible extensions (UDP NAT hole punching):
const MSG_REGISTER_UDP: u8 = 14;
const MSG_UDP_REGISTERED: u8 = 15;
const MSG_CLIENT_PUNCH: u8 = 16;
const MSG_HOST_PUNCH: u8 = 17;
const MSG_PUNCH_INFO: u8 = 18;
// Phase 276 backward-compatible extensions (version negotiation and
// version-carrying variants of the room, lobby and queue messages; the
// old ids keep their old bodies, so pre-276 peers still work):
pub(super) const MSG_WIRE_HELLO: u8 = 107;
const MSG_WIRE_WELCOME: u8 = 108;
const MSG_REGISTER_V2: u8 = 109;
const MSG_LOOKUP_V2: u8 = 110;
// Phase 47 backward-compatible extensions (replay upload & download):
const MSG_REPLAY_UPLOAD: u8 = 19;
const MSG_REPLAY_UPLOADED: u8 = 20;
const MSG_REPLAY_DOWNLOAD: u8 = 21;
const MSG_REPLAY_DATA: u8 = 22;
// Phase 73 backward-compatible extensions (delayed broadcast relay, `rendezvous_broadcast.rs`):
const MSG_BCAST_OPEN: u8 = 23;
const MSG_BCAST_OPENED: u8 = 24;
const MSG_BCAST_BUNDLE: u8 = 25;
const MSG_BCAST_END: u8 = 26;
const MSG_BCAST_WATCH: u8 = 27;
const MSG_BCAST_INFO: u8 = 28;

/// Phase 73 delayed broadcast relay (child module: reuses the private framing and messages).
#[path = "rendezvous_broadcast.rs"]
mod broadcast;
#[cfg(test)]
pub(crate) use broadcast::dead_broadcast_server;
#[cfg(test)]
pub use broadcast::match_fingerprint;
pub use broadcast::{
    BroadcastConfig, BroadcastFeed, BroadcastListing, BroadcastOpenOpts, BroadcastState, BroadcastUplink, FeedItem,
    HANDOFF_NONE, HANDOFF_WINDOW, MAX_HANDOFF_TAIL, bundle_hash, list_broadcasts, set_broadcast_policy,
};

/// Phase 83 ranked matchmaking queue and ratings (child module: same framing and messages).
#[path = "rendezvous_match.rs"]
mod matchmaking;
pub(crate) use matchmaking::FactionStat;
#[cfg(test)]
pub(crate) use matchmaking::test_server;
#[allow(unused_imports)]
pub use matchmaking::{
    GameResult, HistoryEntry, MatchAssignment, MatchOutcome, MatchReport, MatchResolution, MatchmakingConfig,
    NO_PUBLIC_PROFILE, Profile, ProfileChoice, ProfileState, QueueMode, QueueSession, RatingEntry, default_ratings_dir,
    export_profile, profile_from_bytes, profile_to_bytes, query_profile, query_ratings, report_result_versioned,
    report_result_with_factions, set_profile, valid_name,
};

/// Phase 85 public lobby browser (child module: same framing, listings live in the rooms).
#[path = "rendezvous_lobby.rs"]
mod lobby_list;
#[allow(unused_imports)]
pub use lobby_list::{ListingHandle, query_lobbies, query_lobbies_versioned};

/// Phase 87 mod index (child module: same framing; hash-addressed mod bundles).
#[path = "rendezvous_mods.rs"]
mod mods_index;
pub use mods_index::{
    ModStoreConfig, delete_mod, download_mod_bundle, mod_versions, publish_mod, search_mods, transfer_mod, unyank_mod,
    yank_mod,
};

/// Phase 106 friends, parties and presence (child module: same framing, store next to the
/// ratings).
#[path = "rendezvous_social.rs"]
mod social;
#[cfg(test)]
pub(crate) use social::{Friend, GameInvite, PartyInfo};
pub use social::{MAX_PARTY, NOT_OPTED_IN, Presence, SocialClient, SocialReq, SocialState};

/// Phase 108 tournaments (child module: same framing, store next to the ratings).
#[path = "rendezvous_tournament.rs"]
mod tournament_srv;
#[allow(unused_imports)]
pub use tournament_srv::TOURNAMENT_VERSION;
pub use tournament_srv::{
    TourneyReq, tournament_create, tournament_list, tournament_list_as, tournament_report, tournament_status,
    tourney_call, view_from_bytes,
};
/// Phase 110 moderation: reports, blocks, rate limits, bans and admin tools (child module:
/// same framing, store next to the ratings).
#[path = "rendezvous_moderation.rs"]
mod moderation;
pub use moderation::{
    AdminCmd, MAX_EXCERPT_LINES, ReportCategory, ReportContext, ReportDraft, admin_request, block_player, list_blocks,
    read_admin_token, submit_report, unblock_player,
};
#[cfg(test)]
pub(crate) use moderation::{STORED_RECORDS, assert_lines_declared};

/// Phase 113 relay nodes: horizontal relay scaling (child module: same framing).
#[path = "rendezvous_relay.rs"]
mod relay_node;
pub use relay_node::{
    DEFAULT_RELAY_CAPACITY, DEFAULT_RELAY_PORT, RelayNode, RelayNodeConfig, load_secret, relay_metrics_text,
};

/// Launcher plan phase 4b: authenticated key handshake (docs/AUTH-HANDSHAKE.md).
#[path = "rendezvous_auth.rs"]
mod auth;
pub use auth::{AuthMode, legacy_from_full, register_install_key};

/// Phase 113 operations: server info, metrics / health endpoint, operator options.
#[path = "rendezvous_ops.rs"]
mod ops;

/// Launcher plan phase 6b: slots of dedicated servers, handed out to clients (child module).
#[path = "rendezvous_slots.rs"]
mod slots;
pub use ops::{
    DEFAULT_SERVER_NAME, MetricsServer, ServerInfo, ServerLimits, ServerOptions, http_get, query_server_info,
    sanitize_text,
};
#[cfg(test)]
pub(crate) use slots::test_server_with_slot_key;
#[allow(unused_imports)]
pub use slots::{
    HEARTBEAT as SLOT_HEARTBEAT, SlotAssignment, SlotBoard, SlotInfo, SlotRefusal, register_slots, request_server_slot,
};

const CTRL_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);
/// A host's control connection that has not heard anything (not even the answer to a ping) for
/// this long is dead, also when no error was reported (a network drop closes nothing).
const CTRL_SILENCE_LIMIT: Duration = Duration::from_secs(35);
/// Longest wait between two attempts to register a lost invite code again.
const REGISTER_BACKOFF_MAX: Duration = Duration::from_secs(30);
const RELAY_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Generates a random invite code formatted as `XXXX-XXXX`.
/// Phase 274 (finding 7): codes and tokens come from the OS random source
/// (the relay secrets' `random_bytes`: the OS generator, never a clock), not from the clock.
pub fn generate_code() -> String {
    let mut v = relay_node::random_u64();
    let mut out = String::with_capacity(9);
    for i in 0..8 {
        if i == 4 {
            out.push('-');
        }
        if i == 5 {
            v ^= relay_node::random_u64();
        }
        out.push(ALPHABET[(v & 31) as usize] as char);
        v >>= 5;
    }
    out
}

/// A fresh 128-bit install key from the OS generator (launcher plan phase 4b).
pub fn generate_install_key() -> [u8; 16] {
    relay_node::random_bytes::<16>()
}

pub fn generate_token() -> u64 {
    relay_node::random_u64()
}

/// Validates and canonicalizes a typed invite code (`xxxx xxxx` / `XXXX-XXXX` → `XXXX-XXXX`).
pub fn normalize_code(raw: &str) -> Option<String> {
    let clean: Vec<u8> =
        raw.trim().bytes().filter(|b| !b.is_ascii_whitespace() && *b != b'-').map(|b| b.to_ascii_uppercase()).collect();
    if clean.len() != 8 || !clean.iter().all(|b| ALPHABET.contains(b)) {
        return None;
    }
    let mut out = String::with_capacity(9);
    for (i, &b) in clean.iter().enumerate() {
        if i == 4 {
            out.push('-');
        }
        out.push(b as char);
    }
    Some(out)
}

/// True when `raw` looks like an invite code rather than a `HOST:PORT` socket address.
pub fn looks_like_code(raw: &str) -> bool {
    let t = raw.trim();
    !t.contains(':') && normalize_code(t).is_some()
}

/// Returns candidate direct addresses for a bound game socket (LAN primary IP + localhost if loopback).
pub fn discover_local_addrs(bound: SocketAddr) -> Vec<SocketAddr> {
    let port = bound.port();
    let mut addrs = Vec::new();
    if !bound.ip().is_unspecified() {
        addrs.push(bound);
    } else {
        // Query kernel route table for default outbound interface IP (UDP connect sends zero packets).
        if let Ok(sock) = UdpSocket::bind((IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0))
            && sock.connect("192.0.2.1:80").is_ok()
            && let Ok(local) = sock.local_addr()
            && !local.ip().is_unspecified()
        {
            addrs.push(SocketAddr::new(local.ip(), port));
        }
        let lo = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        if !addrs.contains(&lo) {
            addrs.push(lo);
        }
    }
    addrs
}

// ---------------------------------------------------------------------------
// Wire messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum RvMsg {
    Register {
        code: String,
        token: u64,
        listen_port: u16,
        local_addrs: Vec<SocketAddr>,
        host_name: String,
        map_id: String,
    },
    Registered {
        code: String,
        addrs: Vec<SocketAddr>,
    },
    Ping,
    Pong,
    Unregister {
        code: String,
        token: u64,
    },
    Lookup {
        code: String,
    },
    Found {
        code: String,
        addrs: Vec<SocketAddr>,
        host_name: String,
        map_id: String,
    },
    ClientRelay {
        code: String,
    },
    OpenTunnel {
        tunnel_id: u64,
        client_addr: SocketAddr,
    },
    HostTunnel {
        code: String,
        token: u64,
        tunnel_id: u64,
    },
    TunnelGo,
    RelayReady {
        host_addr: SocketAddr,
    },
    Error(String),
    RegisterUdp {
        code: String,
        token: u64,
        udp_local_addrs: Vec<SocketAddr>,
    },
    UdpRegistered,
    ClientPunch {
        code: String,
        punch_token: u64,
        client_udp_addrs: Vec<SocketAddr>,
    },
    HostPunch {
        punch_token: u64,
        client_udp_addrs: Vec<SocketAddr>,
    },
    PunchInfo {
        host_udp_addrs: Vec<SocketAddr>,
    },
    ReplayUpload {
        data: Vec<u8>,
    },
    ReplayUploaded {
        code: String,
        size: u64,
        content_hash: u64,
    },
    ReplayDownload {
        code: String,
    },
    ReplayData {
        code: String,
        data: Vec<u8>,
    },
    /// Phase 73: the match's turn-stream holder opens a delayed broadcast (`handshake` is the
    /// encoded lockstep handshake relay observers start from; opaque to the server).
    BcastOpen {
        delay_ms: u32,
        label: String,
        handshake: Vec<u8>,
    },
    BcastOpened {
        code: String,
        delay_ms: u32,
    },
    /// One confirmed turn bundle (encoded lockstep `TurnBundle`, opaque to the server):
    /// uploaded once by the broadcaster, fanned out verbatim to every watcher.
    BcastBundle {
        turn: u64,
        data: Vec<u8>,
    },
    /// The broadcast ended after `turns` bundles.
    BcastEnd {
        turns: u64,
    },
    BcastWatch {
        code: String,
    },
    /// Reply to `BcastWatch`: `released` bundles are past the delay (sent at once as the
    /// catch-up), `uploaded` exist on the server.
    BcastInfo {
        code: String,
        delay_ms: u32,
        released: u64,
        uploaded: u64,
        label: String,
        handshake: Vec<u8>,
    },
    /// Phase 83: matchmaking queue, match setup, result reports and rating queries
    /// (ids `MSG_QUEUE_JOIN..=MSG_RATINGS`, encoded by the child module); Phase 84 profiles
    /// (`..=MSG_PROFILE_EXPORT_DATA`).
    Mm(matchmaking::MmMsg),
    /// Phase 85: lobby browser publish / query (ids `48..=52`, encoded by the child module).
    Lobby(lobby_list::LbMsg),
    /// Phase 87: mod index publish / search / versions / download (ids `53..=59`).
    Mods(mods_index::MdMsg),
    /// Phase 106: friends / party / presence session and party queue joins (ids `60..=66`).
    Social(social::SoMsg),
    /// Phase 107: broadcast list, v2 open, upload handoff and delay policy (ids `70..=77`).
    Bc(broadcast::BcMsg),
    /// Phase 108: tournaments (ids `80..=89`).
    Tourney(tournament_srv::ToMsg),
    /// Phase 110: reports, blocks and operator commands (ids `90..=94`).
    Moderation(moderation::MoMsg),
    /// Phase 113: relay nodes and v2 relay requests (ids `95..=104`).
    Relay(relay_node::RlMsg),
    /// Phase 113: server info for the community-server list (ids `105..=106`).
    Ops(ops::OpsMsg),
    Slots(slots::SlMsg),
    /// Launcher plan phase 4b: authenticated key handshake (ids `129..=134`).
    Auth(auth::AuMsg),
    /// Phase 276: wire negotiation (ids 107/108).
    WireHello {
        wire: u16,
        version: GameVersion,
    },
    WireWelcome {
        wire: u16,
        server_version: GameVersion,
        known: bool,
    },
    /// Phase 276: `Register` carrying the host's game version (id 109).
    RegisterV2 {
        code: String,
        token: u64,
        listen_port: u16,
        local_addrs: Vec<SocketAddr>,
        host_name: String,
        map_id: String,
        version: GameVersion,
    },
    /// Phase 276: `Lookup` carrying the joiner's game version (id 110).
    LookupV2 {
        code: String,
        version: GameVersion,
    },
}

fn write_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn read_u16(data: &[u8], pos: &mut usize) -> Result<u16, String> {
    if *pos + 2 > data.len() {
        return Err("truncated u16".into());
    }
    let v = u16::from_le_bytes([data[*pos], data[*pos + 1]]);
    *pos += 2;
    Ok(v)
}

pub(crate) fn write_addr(out: &mut Vec<u8>, addr: SocketAddr) {
    match addr {
        SocketAddr::V4(v4) => {
            out.push(4);
            out.extend_from_slice(&v4.ip().octets());
            write_u16(out, v4.port());
        }
        SocketAddr::V6(v6) => {
            out.push(6);
            out.extend_from_slice(&v6.ip().octets());
            write_u16(out, v6.port());
        }
    }
}

pub(crate) fn read_addr(data: &[u8], pos: &mut usize) -> Result<SocketAddr, String> {
    let kind = read_u8(data, pos)?;
    match kind {
        4 => {
            if *pos + 4 > data.len() {
                return Err("truncated ipv4".into());
            }
            let ip = Ipv4Addr::new(data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]);
            *pos += 4;
            let port = read_u16(data, pos)?;
            Ok(SocketAddr::new(IpAddr::V4(ip), port))
        }
        6 => {
            if *pos + 16 > data.len() {
                return Err("truncated ipv6".into());
            }
            let mut oct = [0u8; 16];
            oct.copy_from_slice(&data[*pos..*pos + 16]);
            *pos += 16;
            let port = read_u16(data, pos)?;
            Ok(SocketAddr::new(IpAddr::from(oct), port))
        }
        other => Err(format!("invalid address kind {other}")),
    }
}

fn write_addrs(out: &mut Vec<u8>, addrs: &[SocketAddr]) {
    let n = addrs.len().min(16);
    out.push(n as u8);
    for &a in &addrs[..n] {
        write_addr(out, a);
    }
}

fn read_addrs(data: &[u8], pos: &mut usize) -> Result<Vec<SocketAddr>, String> {
    let n = read_u8(data, pos)? as usize;
    if n > 16 {
        return Err(format!("address list of {n} entries (max 16)"));
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(read_addr(data, pos)?);
    }
    Ok(out)
}

fn encode_msg(m: &RvMsg) -> Vec<u8> {
    let mut out = vec![MAGIC, VERSION];
    match m {
        RvMsg::Register { code, token, listen_port, local_addrs, host_name, map_id } => {
            out.push(MSG_REGISTER);
            write_str(&mut out, code);
            out.extend_from_slice(&token.to_le_bytes());
            write_u16(&mut out, *listen_port);
            write_addrs(&mut out, local_addrs);
            write_str(&mut out, host_name);
            write_str(&mut out, map_id);
        }
        RvMsg::Registered { code, addrs } => {
            out.push(MSG_REGISTERED);
            write_str(&mut out, code);
            write_addrs(&mut out, addrs);
        }
        RvMsg::Ping => out.push(MSG_PING),
        RvMsg::Pong => out.push(MSG_PONG),
        RvMsg::Unregister { code, token } => {
            out.push(MSG_UNREGISTER);
            write_str(&mut out, code);
            out.extend_from_slice(&token.to_le_bytes());
        }
        RvMsg::Lookup { code } => {
            out.push(MSG_LOOKUP);
            write_str(&mut out, code);
        }
        RvMsg::Found { code, addrs, host_name, map_id } => {
            out.push(MSG_FOUND);
            write_str(&mut out, code);
            write_addrs(&mut out, addrs);
            write_str(&mut out, host_name);
            write_str(&mut out, map_id);
        }
        RvMsg::ClientRelay { code } => {
            out.push(MSG_CLIENT_RELAY);
            write_str(&mut out, code);
        }
        RvMsg::OpenTunnel { tunnel_id, client_addr } => {
            out.push(MSG_OPEN_TUNNEL);
            out.extend_from_slice(&tunnel_id.to_le_bytes());
            write_addr(&mut out, *client_addr);
        }
        RvMsg::HostTunnel { code, token, tunnel_id } => {
            out.push(MSG_HOST_TUNNEL);
            write_str(&mut out, code);
            out.extend_from_slice(&token.to_le_bytes());
            out.extend_from_slice(&tunnel_id.to_le_bytes());
        }
        RvMsg::TunnelGo => out.push(MSG_TUNNEL_GO),
        RvMsg::RelayReady { host_addr } => {
            out.push(MSG_RELAY_READY);
            write_addr(&mut out, *host_addr);
        }
        RvMsg::Error(e) => {
            out.push(MSG_ERROR);
            write_str(&mut out, e);
        }
        RvMsg::RegisterUdp { code, token, udp_local_addrs } => {
            out.push(MSG_REGISTER_UDP);
            write_str(&mut out, code);
            out.extend_from_slice(&token.to_le_bytes());
            write_addrs(&mut out, udp_local_addrs);
        }
        RvMsg::UdpRegistered => out.push(MSG_UDP_REGISTERED),
        RvMsg::ClientPunch { code, punch_token, client_udp_addrs } => {
            out.push(MSG_CLIENT_PUNCH);
            write_str(&mut out, code);
            out.extend_from_slice(&punch_token.to_le_bytes());
            write_addrs(&mut out, client_udp_addrs);
        }
        RvMsg::HostPunch { punch_token, client_udp_addrs } => {
            out.push(MSG_HOST_PUNCH);
            out.extend_from_slice(&punch_token.to_le_bytes());
            write_addrs(&mut out, client_udp_addrs);
        }
        RvMsg::PunchInfo { host_udp_addrs } => {
            out.push(MSG_PUNCH_INFO);
            write_addrs(&mut out, host_udp_addrs);
        }
        RvMsg::ReplayUpload { data } => {
            out.push(MSG_REPLAY_UPLOAD);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }
        RvMsg::ReplayUploaded { code, size, content_hash } => {
            out.push(MSG_REPLAY_UPLOADED);
            write_str(&mut out, code);
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&content_hash.to_le_bytes());
        }
        RvMsg::ReplayDownload { code } => {
            out.push(MSG_REPLAY_DOWNLOAD);
            write_str(&mut out, code);
        }
        RvMsg::ReplayData { code, data } => {
            out.push(MSG_REPLAY_DATA);
            write_str(&mut out, code);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }
        RvMsg::BcastOpen { delay_ms, label, handshake } => {
            out.push(MSG_BCAST_OPEN);
            out.extend_from_slice(&delay_ms.to_le_bytes());
            write_str(&mut out, label);
            write_blob(&mut out, handshake);
        }
        RvMsg::BcastOpened { code, delay_ms } => {
            out.push(MSG_BCAST_OPENED);
            write_str(&mut out, code);
            out.extend_from_slice(&delay_ms.to_le_bytes());
        }
        RvMsg::BcastBundle { turn, data } => {
            out.push(MSG_BCAST_BUNDLE);
            out.extend_from_slice(&turn.to_le_bytes());
            write_blob(&mut out, data);
        }
        RvMsg::BcastEnd { turns } => {
            out.push(MSG_BCAST_END);
            out.extend_from_slice(&turns.to_le_bytes());
        }
        RvMsg::BcastWatch { code } => {
            out.push(MSG_BCAST_WATCH);
            write_str(&mut out, code);
        }
        RvMsg::BcastInfo { code, delay_ms, released, uploaded, label, handshake } => {
            out.push(MSG_BCAST_INFO);
            write_str(&mut out, code);
            out.extend_from_slice(&delay_ms.to_le_bytes());
            out.extend_from_slice(&released.to_le_bytes());
            out.extend_from_slice(&uploaded.to_le_bytes());
            write_str(&mut out, label);
            write_blob(&mut out, handshake);
        }
        RvMsg::Mm(m) => matchmaking::encode(&mut out, m),
        RvMsg::Lobby(m) => lobby_list::encode(&mut out, m),
        RvMsg::Mods(m) => mods_index::encode(&mut out, m),
        RvMsg::Social(m) => social::encode(&mut out, m),
        RvMsg::Bc(m) => broadcast::encode(&mut out, m),
        RvMsg::Tourney(m) => tournament_srv::encode(&mut out, m),
        RvMsg::Moderation(m) => moderation::encode(&mut out, m),
        RvMsg::Relay(m) => relay_node::encode(&mut out, m),
        RvMsg::Ops(m) => ops::encode(&mut out, m),
        RvMsg::Slots(m) => slots::encode(&mut out, m),
        RvMsg::Auth(m) => auth::encode(&mut out, m),
        RvMsg::WireHello { wire, version } => {
            out.push(MSG_WIRE_HELLO);
            write_u16(&mut out, *wire);
            write_game_version(&mut out, *version);
        }
        RvMsg::WireWelcome { wire, server_version, known } => {
            out.push(MSG_WIRE_WELCOME);
            write_u16(&mut out, *wire);
            write_game_version(&mut out, *server_version);
            out.push(*known as u8);
        }
        RvMsg::RegisterV2 { code, token, listen_port, local_addrs, host_name, map_id, version } => {
            out.push(MSG_REGISTER_V2);
            write_str(&mut out, code);
            out.extend_from_slice(&token.to_le_bytes());
            write_u16(&mut out, *listen_port);
            write_addrs(&mut out, local_addrs);
            write_str(&mut out, host_name);
            write_str(&mut out, map_id);
            write_game_version(&mut out, *version);
        }
        RvMsg::LookupV2 { code, version } => {
            out.push(MSG_LOOKUP_V2);
            write_str(&mut out, code);
            write_game_version(&mut out, *version);
        }
    }
    out
}

fn write_game_version(out: &mut Vec<u8>, v: GameVersion) {
    out.extend_from_slice(&v.rules.to_le_bytes());
    out.extend_from_slice(&v.protocol.to_le_bytes());
}

fn read_game_version(data: &[u8], pos: &mut usize) -> Result<GameVersion, String> {
    Ok(GameVersion { rules: read_u32(data, pos)?, protocol: read_u32(data, pos)? })
}

fn write_blob(out: &mut Vec<u8>, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
}

fn read_blob(data: &[u8], pos: &mut usize, what: &str) -> Result<Vec<u8>, String> {
    let len = read_u32(data, pos)? as usize;
    let end = pos.checked_add(len).filter(|&e| e <= data.len()).ok_or_else(|| format!("truncated {what}"))?;
    let bytes = data[*pos..end].to_vec();
    *pos = end;
    Ok(bytes)
}

fn decode_msg(data: &[u8]) -> Result<RvMsg, String> {
    let mut pos = 0usize;
    let magic = read_u8(data, &mut pos)?;
    if magic != MAGIC {
        return Err(format!("bad rendezvous magic {magic}"));
    }
    let ver = read_u8(data, &mut pos)?;
    if ver != VERSION {
        return Err(format!("rendezvous protocol mismatch v{ver} (expected v{VERSION})"));
    }
    let msg = match read_u8(data, &mut pos)? {
        MSG_REGISTER => RvMsg::Register {
            code: read_str(data, &mut pos)?,
            token: read_u64(data, &mut pos)?,
            listen_port: read_u16(data, &mut pos)?,
            local_addrs: read_addrs(data, &mut pos)?,
            host_name: read_str(data, &mut pos)?,
            map_id: read_str(data, &mut pos)?,
        },
        MSG_REGISTERED => RvMsg::Registered { code: read_str(data, &mut pos)?, addrs: read_addrs(data, &mut pos)? },
        MSG_PING => RvMsg::Ping,
        MSG_PONG => RvMsg::Pong,
        MSG_UNREGISTER => RvMsg::Unregister { code: read_str(data, &mut pos)?, token: read_u64(data, &mut pos)? },
        MSG_LOOKUP => RvMsg::Lookup { code: read_str(data, &mut pos)? },
        MSG_FOUND => RvMsg::Found {
            code: read_str(data, &mut pos)?,
            addrs: read_addrs(data, &mut pos)?,
            host_name: read_str(data, &mut pos)?,
            map_id: read_str(data, &mut pos)?,
        },
        MSG_CLIENT_RELAY => RvMsg::ClientRelay { code: read_str(data, &mut pos)? },
        MSG_OPEN_TUNNEL => {
            RvMsg::OpenTunnel { tunnel_id: read_u64(data, &mut pos)?, client_addr: read_addr(data, &mut pos)? }
        }
        MSG_HOST_TUNNEL => RvMsg::HostTunnel {
            code: read_str(data, &mut pos)?,
            token: read_u64(data, &mut pos)?,
            tunnel_id: read_u64(data, &mut pos)?,
        },
        MSG_TUNNEL_GO => RvMsg::TunnelGo,
        MSG_RELAY_READY => RvMsg::RelayReady { host_addr: read_addr(data, &mut pos)? },
        MSG_ERROR => RvMsg::Error(read_str(data, &mut pos)?),
        MSG_REGISTER_UDP => RvMsg::RegisterUdp {
            code: read_str(data, &mut pos)?,
            token: read_u64(data, &mut pos)?,
            udp_local_addrs: read_addrs(data, &mut pos)?,
        },
        MSG_UDP_REGISTERED => RvMsg::UdpRegistered,
        MSG_CLIENT_PUNCH => RvMsg::ClientPunch {
            code: read_str(data, &mut pos)?,
            punch_token: read_u64(data, &mut pos)?,
            client_udp_addrs: read_addrs(data, &mut pos)?,
        },
        MSG_HOST_PUNCH => {
            RvMsg::HostPunch { punch_token: read_u64(data, &mut pos)?, client_udp_addrs: read_addrs(data, &mut pos)? }
        }
        MSG_PUNCH_INFO => RvMsg::PunchInfo { host_udp_addrs: read_addrs(data, &mut pos)? },
        MSG_REPLAY_UPLOAD => {
            let len = read_u32(data, &mut pos)? as usize;
            let end = pos
                .checked_add(len)
                .filter(|&e| e <= data.len())
                .ok_or_else(|| "truncated replay upload payload".to_string())?;
            let bytes = data[pos..end].to_vec();
            pos = end;
            RvMsg::ReplayUpload { data: bytes }
        }
        MSG_REPLAY_UPLOADED => RvMsg::ReplayUploaded {
            code: read_str(data, &mut pos)?,
            size: read_u64(data, &mut pos)?,
            content_hash: read_u64(data, &mut pos)?,
        },
        MSG_REPLAY_DOWNLOAD => RvMsg::ReplayDownload { code: read_str(data, &mut pos)? },
        MSG_REPLAY_DATA => {
            let code = read_str(data, &mut pos)?;
            let len = read_u32(data, &mut pos)? as usize;
            let end = pos
                .checked_add(len)
                .filter(|&e| e <= data.len())
                .ok_or_else(|| "truncated replay data payload".to_string())?;
            let bytes = data[pos..end].to_vec();
            pos = end;
            RvMsg::ReplayData { code, data: bytes }
        }
        MSG_BCAST_OPEN => RvMsg::BcastOpen {
            delay_ms: read_u32(data, &mut pos)?,
            label: read_str(data, &mut pos)?,
            handshake: read_blob(data, &mut pos, "broadcast handshake")?,
        },
        MSG_BCAST_OPENED => RvMsg::BcastOpened { code: read_str(data, &mut pos)?, delay_ms: read_u32(data, &mut pos)? },
        MSG_BCAST_BUNDLE => {
            RvMsg::BcastBundle { turn: read_u64(data, &mut pos)?, data: read_blob(data, &mut pos, "broadcast bundle")? }
        }
        MSG_BCAST_END => RvMsg::BcastEnd { turns: read_u64(data, &mut pos)? },
        MSG_BCAST_WATCH => RvMsg::BcastWatch { code: read_str(data, &mut pos)? },
        MSG_BCAST_INFO => RvMsg::BcastInfo {
            code: read_str(data, &mut pos)?,
            delay_ms: read_u32(data, &mut pos)?,
            released: read_u64(data, &mut pos)?,
            uploaded: read_u64(data, &mut pos)?,
            label: read_str(data, &mut pos)?,
            handshake: read_blob(data, &mut pos, "broadcast handshake")?,
        },
        id @ matchmaking::MSG_QUEUE_JOIN..=matchmaking::MSG_PROFILE_EXPORT_DATA => {
            RvMsg::Mm(matchmaking::decode(id, data, &mut pos)?)
        }
        // SEB-40: 115 is the lobby list v2 (its own arm below), so the v4 matchmaking
        // ids join the range as explicit alternatives, not an extension.
        id @ (matchmaking::MSG_QUEUE_JOIN_V3..=114 | matchmaking::MSG_QUEUE_JOIN_V4 | matchmaking::MSG_MATCHED_V2) => {
            RvMsg::Mm(matchmaking::decode(id, data, &mut pos)?)
        }
        id @ lobby_list::MSG_LOBBY_PUBLISH..=lobby_list::MSG_LOBBY_LIST => {
            RvMsg::Lobby(lobby_list::decode(id, data, &mut pos)?)
        }
        id @ lobby_list::MSG_LOBBY_PUBLISH_V2..=lobby_list::MSG_LOBBY_QUERY_V2 => {
            RvMsg::Lobby(lobby_list::decode(id, data, &mut pos)?)
        }
        lobby_list::MSG_LOBBY_LIST_V2 => {
            RvMsg::Lobby(lobby_list::decode(lobby_list::MSG_LOBBY_LIST_V2, data, &mut pos)?)
        }
        id @ mods_index::MSG_MOD_PUBLISH..=mods_index::MSG_MOD_DATA => {
            RvMsg::Mods(mods_index::decode(id, data, &mut pos)?)
        }
        // SEB-44: yank / unyank / delete / transfer + ack.
        id @ mods_index::MSG_MOD_YANK..=mods_index::MSG_MOD_MANAGED => {
            RvMsg::Mods(mods_index::decode(id, data, &mut pos)?)
        }
        id @ social::MSG_SOCIAL_HELLO..=social::MSG_PARTY_QUEUE_JOIN => {
            RvMsg::Social(social::decode(id, data, &mut pos)?)
        }
        id @ broadcast::MSG_BC_OPEN..=broadcast::MSG_BC_POLICY_SET => RvMsg::Bc(broadcast::decode(id, data, &mut pos)?),
        id @ tournament_srv::MSG_TOURN_HELLO..=86 => RvMsg::Tourney(tournament_srv::decode(id, data, &mut pos)?),
        id @ moderation::MSG_MOD_REQUEST..=moderation::MSG_ADMIN_REPLY => {
            RvMsg::Moderation(moderation::decode(id, data, &mut pos)?)
        }
        id @ relay_node::MSG_RELAY_HELLO..=relay_node::MSG_HOST_TUNNEL_V2 => {
            RvMsg::Relay(relay_node::decode(id, data, &mut pos)?)
        }
        id @ ops::MSG_SERVER_INFO_QUERY..=ops::MSG_SERVER_INFO => RvMsg::Ops(ops::decode(id, data, &mut pos)?),
        id @ slots::MSG_SLOT_HELLO..=slots::MSG_SLOT_ASSIGNED => RvMsg::Slots(slots::decode(id, data, &mut pos)?),
        id @ auth::MSG_AUTH_HELLO..=auth::MSG_AUTH_OK => RvMsg::Auth(auth::decode(id, data, &mut pos)?),
        MSG_WIRE_HELLO => {
            RvMsg::WireHello { wire: read_u16(data, &mut pos)?, version: read_game_version(data, &mut pos)? }
        }
        MSG_WIRE_WELCOME => RvMsg::WireWelcome {
            wire: read_u16(data, &mut pos)?,
            server_version: read_game_version(data, &mut pos)?,
            known: read_u8(data, &mut pos)? != 0,
        },
        MSG_REGISTER_V2 => RvMsg::RegisterV2 {
            code: read_str(data, &mut pos)?,
            token: read_u64(data, &mut pos)?,
            listen_port: read_u16(data, &mut pos)?,
            local_addrs: read_addrs(data, &mut pos)?,
            host_name: read_str(data, &mut pos)?,
            map_id: read_str(data, &mut pos)?,
            version: read_game_version(data, &mut pos)?,
        },
        MSG_LOOKUP_V2 => {
            RvMsg::LookupV2 { code: read_str(data, &mut pos)?, version: read_game_version(data, &mut pos)? }
        }
        other => return Err(format!("unknown rendezvous message {other}")),
    };
    if pos != data.len() {
        return Err("trailing bytes in rendezvous message".into());
    }
    Ok(msg)
}

fn rv_write_frame(stream: &mut TcpStream, payload: &[u8]) -> Result<(), String> {
    let len = u32::try_from(payload.len()).map_err(|_| "frame too large".to_string())?;
    let mut header = [0u8; 4];
    header.copy_from_slice(&len.to_le_bytes());
    stream.write_all(&header).map_err(|e| format!("net write: {e}"))?;
    stream.write_all(payload).map_err(|e| format!("net write: {e}"))?;
    stream.flush().map_err(|e| format!("net flush: {e}"))
}

enum ReadFrameErr {
    TooLarge(usize),
    Other(String),
}

/// `read_exact` for the long-lived control streams (Phase 64): a read timeout before any byte
/// of the frame arrived is reported as `TimedOut` (the callers' idle signal — the io error's
/// `Display` text, e.g. "Resource temporarily unavailable", names no kind), and a frame that
/// already started is read to its end instead of being torn apart by the timeout.
fn rv_read_exact(stream: &mut impl Read, buf: &mut [u8], frame_started: bool, what: &str) -> Result<(), String> {
    let mut filled = 0;
    let mut stalled_since: Option<Instant> = None;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => return Err(format!("net read {what}: connection closed")),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            // Phase 177: Windows reports a peer that closed with unread data (or vanished) as
            // a reset (os error 10054) where Linux usually returns EOF. Between frames that is
            // the same end of stream; inside a frame it stays an error (the frame is cut).
            Err(e)
                if matches!(e.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted)
                    && !frame_started
                    && filled == 0 =>
            {
                return Err(format!("net read {what}: connection closed ({e})"));
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                if !frame_started && filled == 0 {
                    return Err(format!("net read {what}: TimedOut ({e})"));
                }
                // A started frame gets a few more seconds (short control-stream timeouts).
                if stalled_since.get_or_insert_with(Instant::now).elapsed() >= RELAY_HANDSHAKE_TIMEOUT {
                    return Err(format!("net read {what}: frame stalled ({e})"));
                }
            }
            Err(e) => return Err(format!("net read {what}: {e}")),
        }
    }
    Ok(())
}

fn rv_read_frame_checked(stream: &mut impl Read) -> Result<Vec<u8>, ReadFrameErr> {
    let mut len_buf = [0u8; 4];
    rv_read_exact(stream, &mut len_buf, false, "len").map_err(ReadFrameErr::Other)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 {
        return Err(ReadFrameErr::Other("invalid empty rendezvous frame".into()));
    }
    if len > MAX_RV_FRAME_BYTES {
        return Err(ReadFrameErr::TooLarge(len));
    }
    // Phase 95: grow the buffer as the payload arrives (an announced size costs nothing
    // up front: a peer that announces 64 MiB and stalls holds at most one chunk).
    let mut buf = Vec::with_capacity(len.min(RV_READ_CHUNK));
    while buf.len() < len {
        let have = buf.len();
        let take = (len - have).min(RV_READ_CHUNK);
        buf.resize(have + take, 0);
        rv_read_exact(stream, &mut buf[have..], true, "payload").map_err(ReadFrameErr::Other)?;
    }
    Ok(buf)
}

const RV_READ_CHUNK: usize = 64 * 1024;

/// Phase 95: the frame reader over any byte source (fuzzing).
fn rv_read_frame_from(stream: &mut impl Read) -> Result<Vec<u8>, String> {
    match rv_read_frame_checked(stream) {
        Ok(f) => Ok(f),
        Err(ReadFrameErr::TooLarge(n)) => Err(format!("frame size {n} exceeds limit")),
        Err(ReadFrameErr::Other(e)) => Err(e),
    }
}

fn send_msg(stream: &mut TcpStream, m: &RvMsg) -> Result<(), String> {
    rv_write_frame(stream, &encode_msg(m))
}

fn recv_msg(stream: &mut TcpStream) -> Result<RvMsg, String> {
    match rv_read_frame_checked(stream) {
        Ok(raw) => decode_msg(&raw),
        Err(ReadFrameErr::TooLarge(n)) => {
            Err(format!("frame size {n} exceeds limit ({MAX_REPLAY_UPLOAD_BYTES} bytes)"))
        }
        Err(ReadFrameErr::Other(e)) => Err(e),
    }
}

/// Stagger between side-by-side connection attempts (Phase 274).
pub(crate) const HAPPY_STAGGER: Duration = Duration::from_millis(250);

/// Phase 274: tries every resolved address side by side with a short
/// stagger, instead of waiting for a dead address (for example an IPv6
/// record whose port never answers) to time out first. The total wait is
/// still `timeout`; the first connection to complete wins.
pub(crate) fn connect_with_timeout(addr: &str, timeout: Duration) -> Result<(TcpStream, SocketAddr), String> {
    let addrs: Vec<SocketAddr> =
        addr.to_socket_addrs().map_err(|e| format!("cannot resolve rendezvous {addr}: {e}"))?.collect();
    connect_any_happy(&addrs, timeout).map_err(|e| format!("rendezvous {addr}: {e}"))
}

/// The racing core of [`connect_with_timeout`] over already-resolved
/// addresses (tested directly with a dead and a live loopback address).
pub(crate) fn connect_any_happy(addrs: &[SocketAddr], timeout: Duration) -> Result<(TcpStream, SocketAddr), String> {
    if addrs.is_empty() {
        return Err("no address".into());
    }
    if addrs.len() == 1 {
        return TcpStream::connect_timeout(&addrs[0], timeout)
            .map(|s| (s, addrs[0]))
            .map_err(|e| format!("{}: {e}", addrs[0]));
    }
    let (tx, rx) = mpsc::channel::<Result<(TcpStream, SocketAddr), String>>();
    for (i, sa) in addrs.iter().copied().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let stagger = HAPPY_STAGGER.saturating_mul(i as u32);
            if stagger > Duration::ZERO {
                std::thread::sleep(stagger);
            }
            let left = timeout.saturating_sub(stagger).max(Duration::from_millis(50));
            let r = TcpStream::connect_timeout(&sa, left).map(|s| (s, sa)).map_err(|e| format!("{sa}: {e}"));
            let _ = tx.send(r);
        });
    }
    drop(tx);
    let deadline = Instant::now() + timeout;
    let mut last = "no address".to_string();
    let mut pending = addrs.len();
    while pending > 0 {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        match rx.recv_timeout(left) {
            Ok(Ok(v)) => return Ok(v),
            Ok(Err(e)) => {
                last = e;
                pending -= 1;
            }
            Err(_) => break,
        }
    }
    Err(last)
}

// ---------------------------------------------------------------------------
// Server (rendezvous directory + bi-directional TCP relay)
// ---------------------------------------------------------------------------

struct RoomEntry {
    token: u64,
    ctrl_writer: Arc<Mutex<TcpStream>>,
    addrs: Vec<SocketAddr>,
    udp_observed: Option<SocketAddr>,
    udp_local_addrs: Vec<SocketAddr>,
    host_name: String,
    map_id: String,
    /// Phase 85: the lobby's public browser listing (and when it was published).
    listing: Option<(crate::lobby_ii::LobbyListing, Instant)>,
    /// Phase 276: the host's game version (old `Register` = this build's).
    version: GameVersion,
}

struct PendingTunnel {
    token: u64,
    /// The host's tunnel stream and whether it asked with `HostTunnelV2` (Phase 113).
    tx: SyncSender<(TcpStream, bool)>,
}

/// Configuration for optional server-side replay storage on [`RendezvousServer`].
#[derive(Debug, Clone)]
pub struct ReplayStoreConfig {
    pub dir: PathBuf,
    pub max_replay_bytes: usize,
    pub max_total_bytes: u64,
}

impl Default for ReplayStoreConfig {
    fn default() -> Self {
        Self {
            dir: default_replay_store_dir(),
            max_replay_bytes: MAX_REPLAY_UPLOAD_BYTES,
            max_total_bytes: DEFAULT_REPLAY_QUOTA_BYTES,
        }
    }
}

pub fn default_replay_store_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FARUST_RENDEZVOUS_REPLAY_DIR")
        && !d.is_empty()
    {
        return PathBuf::from(d);
    }
    crate::savegame::data_dir("rendezvous-replays")
}

/// Metadata returned when a replay is uploaded to a rendezvous server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadedReplay {
    pub code: String,
    pub size: u64,
    pub content_hash: u64,
}

/// Validated replay downloaded from a rendezvous server.
#[derive(Debug, Clone)]
pub struct DownloadedReplay {
    pub code: String,
    pub bytes: Vec<u8>,
    pub replay: Replay,
}

struct ReplayStore {
    cfg: ReplayStoreConfig,
    /// Lazy-initialized total bytes of `.farust-replay` files currently in `cfg.dir`.
    total_bytes: Option<u64>,
}

impl ReplayStore {
    fn new(cfg: ReplayStoreConfig) -> Self {
        Self { cfg, total_bytes: None }
    }

    fn ensure_total(&mut self) -> u64 {
        if let Some(t) = self.total_bytes {
            return t;
        }
        let mut sum = 0u64;
        if let Ok(rd) = fs::read_dir(&self.cfg.dir) {
            for ent in rd.filter_map(Result::ok) {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) == Some(crate::savegame::REPLAY_EXT)
                    && let Ok(m) = fs::metadata(&p)
                {
                    sum = sum.saturating_add(m.len());
                }
            }
        }
        self.total_bytes = Some(sum);
        sum
    }

    /// Stores a replay the caller has already fully parsed (Phase 274: the
    /// parse happens outside the store lock; size and magic are re-checked).
    fn store_preparsed(&mut self, data: &[u8]) -> Result<UploadedReplay, String> {
        if data.is_empty() {
            return Err("replay upload is empty".into());
        }
        if data.len() > self.cfg.max_replay_bytes {
            return Err(format!("replay size {} exceeds maximum {} bytes", data.len(), self.cfg.max_replay_bytes));
        }
        if data.len() < REPLAY_MAGIC.len() || &data[0..REPLAY_MAGIC.len()] != REPLAY_MAGIC {
            return Err("invalid replay: missing FARPL1 magic".into());
        }

        let content_hash = crate::vault::content_hash_bytes(data);
        let cur_total = self.ensure_total();

        // Derive deterministic unambiguous share code from content hash; deduplicate identical bytes.
        let mut chosen: Option<(String, PathBuf, bool)> = None;
        for salt in 0u8..=255 {
            let code = replay_code_from_bytes(data, salt);
            let path = safe_replay_path(&self.cfg.dir, &code)?;
            if path.is_file() {
                if let Ok(existing) = fs::read(&path)
                    && existing == data
                {
                    chosen = Some((code, path, true));
                    break;
                }
                continue;
            }
            chosen = Some((code, path, false));
            break;
        }
        let (code, path, already_present) = chosen.ok_or_else(|| "unable to allocate replay share code".to_string())?;

        if !already_present {
            let need = cur_total.saturating_add(data.len() as u64);
            if need > self.cfg.max_total_bytes {
                return Err(format!(
                    "server replay storage quota exceeded ({} + {} > {} bytes)",
                    cur_total,
                    data.len(),
                    self.cfg.max_total_bytes
                ));
            }
            fs::create_dir_all(&self.cfg.dir).map_err(|e| format!("failed to create replay storage dir: {e}"))?;
            let tmp = path.with_extension("tmp");
            // Extra belt-and-suspenders check: never write outside storage dir.
            if tmp.parent() != Some(self.cfg.dir.as_path()) || path.parent() != Some(self.cfg.dir.as_path()) {
                return Err("refusing to write outside replay storage directory".into());
            }
            fs::write(&tmp, data).map_err(|e| format!("failed to write replay temp file: {e}"))?;
            fs::rename(&tmp, &path).map_err(|e| format!("failed to store replay: {e}"))?;
            self.total_bytes = Some(need);
        }

        Ok(UploadedReplay { code, size: data.len() as u64, content_hash })
    }

    fn load(&self, raw_code: &str) -> Result<(String, Vec<u8>), String> {
        let code =
            normalize_code(raw_code).ok_or_else(|| format!("invalid replay share code '{}'", raw_code.trim()))?;
        let path = safe_replay_path(&self.cfg.dir, &code)?;
        if !path.is_file() {
            return Err(format!("replay code '{code}' not found"));
        }
        let meta = fs::metadata(&path).map_err(|e| format!("replay stat failed: {e}"))?;
        if meta.len() as usize > self.cfg.max_replay_bytes {
            return Err(format!("stored replay exceeds size cap ({})", meta.len()));
        }
        let bytes = fs::read(&path).map_err(|e| format!("failed to read stored replay: {e}"))?;
        Ok((code, bytes))
    }
}

fn replay_code_from_bytes(bytes: &[u8], salt: u8) -> String {
    let mut h = crate::vault::content_hash_bytes(bytes);
    if salt != 0 {
        h ^= (salt as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    let mut v = mix64(h);
    let mut out = String::with_capacity(9);
    for i in 0..8 {
        if i == 4 {
            out.push('-');
        }
        out.push(ALPHABET[(v & 31) as usize] as char);
        v >>= 5;
    }
    out
}

fn safe_replay_path(dir: &Path, norm_code: &str) -> Result<PathBuf, String> {
    let Some(checked) = normalize_code(norm_code) else {
        return Err(format!("invalid replay share code '{norm_code}'"));
    };
    let clean: String = checked.bytes().filter(|&b| b != b'-').map(|b| b as char).collect();
    if clean.len() != 8 || !clean.bytes().all(|b| ALPHABET.contains(&b)) {
        return Err("invalid canonical replay code".into());
    }
    let file_name = format!("{clean}.{}", crate::savegame::REPLAY_EXT);
    let path = dir.join(&file_name);
    if path.parent() != Some(dir) || path.file_name().and_then(|s| s.to_str()) != Some(&file_name) {
        return Err("refusing path outside replay storage dir".into());
    }
    Ok(path)
}

struct ServerState {
    rooms: Mutex<HashMap<String, RoomEntry>>,
    tunnels: Mutex<HashMap<(String, u64), PendingTunnel>>,
    client_udp: Mutex<HashMap<(String, u64), (SocketAddr, Instant)>>,
    replays: Mutex<ReplayStore>,
    next_tunnel: AtomicU64,
    /// Phase 73: delayed broadcast relays by broadcast code.
    broadcasts: broadcast::Broadcasts,
    /// Phase 83: ranked queue, pending matches and the rating store.
    matchmaker: matchmaking::Matchmaker,
    /// Phase 87: the mod index (hash-addressed bundles).
    mods: Mutex<mods_index::ModStore>,
    /// Phase 106: friends, parties and presence (store next to the ratings).
    social: social::Social,
    /// Phase 108: tournaments (store next to the ratings).
    tournaments: tournament_srv::Tournaments,
    /// Phase 110: blocks, bans, reports and rate limits (store next to the ratings).
    moderation: moderation::Moderation,
    /// Phase 113: registered relay nodes.
    relays: relay_node::RelayPool,
    /// Phase 113: counters for the metrics endpoint and server info.
    ops: ops::Ops,
    /// Launcher plan phase 6b: slots of dedicated servers.
    slots: slots::Slots,
    /// Phase 274: resource limits and live connection accounting.
    limits: ops::ServerLimits,
    /// Launcher plan phase 4b: which key flows this server serves.
    auth_mode: auth::AuthMode,
    conn_per_ip: Mutex<HashMap<IpAddr, u64>>,
}

/// Phase 274: releases the connection counts of one handler on drop.
struct ConnGuard {
    state: Arc<ServerState>,
    ip: IpAddr,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.state.ops.connections_active.fetch_sub(1, Ordering::Relaxed);
        if let Ok(mut per) = self.state.conn_per_ip.lock()
            && let Some(n) = per.get_mut(&self.ip)
        {
            *n = n.saturating_sub(1);
            if *n == 0 {
                per.remove(&self.ip);
            }
        }
    }
}

impl ServerState {
    fn new(replay_cfg: ReplayStoreConfig, mm_cfg: MatchmakingConfig, mod_cfg: ModStoreConfig) -> Self {
        let social = social::Social::new(mm_cfg.ratings_dir.clone());
        let tournaments = tournament_srv::Tournaments::new(mm_cfg.ratings_dir.clone());
        let moderation = moderation::Moderation::new(mm_cfg.ratings_dir.clone());
        Self {
            social,
            tournaments,
            moderation,
            rooms: Mutex::new(HashMap::new()),
            tunnels: Mutex::new(HashMap::new()),
            client_udp: Mutex::new(HashMap::new()),
            replays: Mutex::new(ReplayStore::new(replay_cfg)),
            next_tunnel: AtomicU64::new(1),
            broadcasts: broadcast::Broadcasts::default(),
            matchmaker: matchmaking::Matchmaker::new(mm_cfg),
            mods: Mutex::new(mods_index::ModStore::new(mod_cfg)),
            relays: relay_node::RelayPool::default(),
            ops: ops::Ops::default(),
            slots: slots::Slots::default(),
            limits: ops::ServerLimits::default(),
            auth_mode: auth::AuthMode::default(),
            conn_per_ip: Mutex::new(HashMap::new()),
        }
    }

    /// Phase 274: admits one connection under the total and per-address caps.
    /// The returned guard releases both counts when the handler ends, so the
    /// number of handler threads is bounded by `max_connections`.
    fn admit_conn(self: &Arc<Self>, ip: IpAddr) -> Option<ConnGuard> {
        if self.ops.connections_active.fetch_add(1, Ordering::Relaxed) + 1 > self.limits.max_connections as u64 {
            self.ops.connections_active.fetch_sub(1, Ordering::Relaxed);
            self.ops.connections_refused.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let mut per = self.conn_per_ip.lock().unwrap_or_else(|p| p.into_inner());
        let n = per.entry(ip).or_insert(0);
        if *n >= self.limits.max_per_ip as u64 {
            drop(per);
            self.ops.connections_active.fetch_sub(1, Ordering::Relaxed);
            self.ops.connections_refused.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        *n += 1;
        Some(ConnGuard { state: self.clone(), ip })
    }

    /// Phase 110: refuses a banned or cleared `name`, then counts one rate-limited `action`.
    fn admit(&self, name: &str, action: moderation::Action) -> Result<(), String> {
        self.moderation.check_name(name)?;
        self.moderation.limit(action, name)
    }

    /// Phase 110: files the matchmaker's result-mismatch flags as moderation reports.
    fn flush_result_flags(&self) {
        self.matchmaker.drain_flags(|f| self.moderation.flag_result(f));
    }

    /// Ends the room of a control connection that is over, unless the host has registered the
    /// code again on a newer connection.
    fn remove_room_of(&self, code: &str, token: u64, writer: &Arc<Mutex<TcpStream>>) {
        let replaced = self
            .rooms
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(code)
            .is_some_and(|r| !Arc::ptr_eq(&r.ctrl_writer, writer));
        if !replaced {
            self.remove_room_if_token(code, token);
        }
    }

    fn remove_room_if_token(&self, code: &str, token: u64) {
        if let Ok(mut rooms) = self.rooms.lock()
            && rooms.get(code).is_some_and(|r| r.token == token)
        {
            rooms.remove(code);
        }
        if let Ok(mut tunnels) = self.tunnels.lock() {
            tunnels.retain(|(c, _), p| c != code || p.token != token);
        }
        if let Ok(mut cudp) = self.client_udp.lock() {
            cudp.retain(|(c, _), _| c != code);
        }
    }
}

pub struct RendezvousServer {
    local_addr: SocketAddr,
    replay_dir: PathBuf,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    udp_thread: Option<JoinHandle<()>>,
    mm_thread: Option<JoinHandle<()>>,
    state: Arc<ServerState>,
}

impl RendezvousServer {
    #[allow(dead_code)]
    pub fn bind(addr: &str) -> Result<Self, String> {
        Self::bind_with_replays(addr, ReplayStoreConfig::default())
    }

    pub fn bind_with_replays(addr: &str, replay_cfg: ReplayStoreConfig) -> Result<Self, String> {
        Self::bind_with_config(addr, replay_cfg, MatchmakingConfig::default())
    }

    /// Phase 83: [`Self::bind_with_replays`] with an explicit matchmaking configuration.
    pub fn bind_with_config(
        addr: &str,
        replay_cfg: ReplayStoreConfig,
        mm_cfg: MatchmakingConfig,
    ) -> Result<Self, String> {
        Self::bind_full(addr, replay_cfg, mm_cfg, ModStoreConfig::default())
    }

    /// Phase 87: [`Self::bind_with_config`] with an explicit mod index configuration.
    pub fn bind_full(
        addr: &str,
        replay_cfg: ReplayStoreConfig,
        mm_cfg: MatchmakingConfig,
        mod_cfg: ModStoreConfig,
    ) -> Result<Self, String> {
        Self::bind_with_options(addr, replay_cfg, mm_cfg, mod_cfg, ServerOptions::default())
    }

    /// Phase 113: [`Self::bind_full`] with the operator options (name, MOTD, admin token from
    /// the environment, relay key, lobby rate limit).
    pub fn bind_with_options(
        addr: &str,
        replay_cfg: ReplayStoreConfig,
        mm_cfg: MatchmakingConfig,
        mod_cfg: ModStoreConfig,
        opts: ServerOptions,
    ) -> Result<Self, String> {
        let replay_dir = replay_cfg.dir.clone();
        let mut last_err = String::new();
        let (listener, udp_sock, local_addr) = {
            let mut bound = None;
            // An ephemeral TCP port is not always free for UDP: Windows keeps excluded port
            // ranges (os error 10013) that can span many consecutive ports, and the failed
            // listeners are held until the loop ends so each try gets a new port.
            let mut rejected = Vec::new();
            let mut rejected_udp = Vec::new();
            let ephemeral = addr.ends_with(":0");
            for attempt in 0..64 {
                // Every other try starts from the UDP side: a port the system hands out for UDP
                // is outside the UDP exclusions, which a run of TCP ports can sit in for longer
                // than this loop.
                if ephemeral && attempt % 2 == 1 {
                    let u = UdpSocket::bind(addr).map_err(|e| format!("cannot bind rendezvous UDP on {addr}: {e}"))?;
                    let la = u.local_addr().map_err(|e| format!("local_addr: {e}"))?;
                    match TcpListener::bind(la) {
                        Ok(l) => {
                            bound = Some((l, u, la));
                            break;
                        }
                        Err(e) => {
                            last_err = format!("cannot bind rendezvous server on {la}: {e}");
                            rejected_udp.push(u);
                        }
                    }
                    continue;
                }
                let l = TcpListener::bind(addr).map_err(|e| format!("cannot bind rendezvous server on {addr}: {e}"))?;
                let la = l.local_addr().map_err(|e| format!("local_addr: {e}"))?;
                match UdpSocket::bind(la) {
                    Ok(u) => {
                        bound = Some((l, u, la));
                        break;
                    }
                    Err(e) => {
                        last_err = format!("cannot bind rendezvous UDP on {la}: {e}");
                        // Only retry if caller asked for an ephemeral port.
                        if !ephemeral {
                            break;
                        }
                        rejected.push(l);
                    }
                }
            }
            match bound {
                Some(v) => v,
                None => return Err(last_err),
            }
        };
        // Phase 274: blocking accept (no 20 ms poll). `shutdown` wakes it
        // with one throwaway connection, which the loop drops unadmitted.
        listener.set_nonblocking(false).map_err(|e| format!("set_nonblocking: {e}"))?;
        udp_sock.set_read_timeout(Some(Duration::from_millis(50))).map_err(|e| format!("udp set_read_timeout: {e}"))?;
        let mut state_inner = ServerState::new(replay_cfg, mm_cfg, mod_cfg);
        state_inner.limits = opts.limits;
        state_inner.auth_mode = opts.auth;
        let state = Arc::new(state_inner);
        state.broadcasts.set_limits(
            (opts.limits.broadcast_global_mb.max(1) * 1024 * 1024) as usize,
            (opts.limits.broadcast_per_mb.max(1) * 1024 * 1024) as usize,
        );
        // Phase 113: operator options (before the admin token is first read).
        state.ops.configure(&opts.name, &opts.motd);
        if let Some(t) = opts.admin_token {
            state.moderation.preset_admin_token(t);
        }
        if let Some(n) = opts.lobbies_per_ip_per_min {
            state.moderation.set_lobby_limit(n);
        }
        state.relays.set_key(opts.relay_key);
        state.slots.set_key(opts.slot_key);
        // Phase 110: the operator's admin token exists from the first start.
        if let Err(e) = state.moderation.admin_token() {
            eprintln!("moderation: {e} (admin commands unavailable)");
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (st, sp) = (state.clone(), stop.clone());
        let accept_thread = std::thread::spawn(move || {
            while !sp.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, peer)) => {
                        if sp.load(Ordering::Relaxed) {
                            let _ = stream.shutdown(Shutdown::Both);
                            break;
                        }
                        // Phase 274: refuse over the caps before any thread
                        // or buffer is spent on the connection.
                        let Some(guard) = st.admit_conn(peer.ip()) else {
                            let _ = stream.shutdown(Shutdown::Both);
                            continue;
                        };
                        st.ops.connections.fetch_add(1, Ordering::Relaxed);
                        let st2 = st.clone();
                        let spawned = std::thread::Builder::new().stack_size(512 * 1024).spawn(move || {
                            let _guard = guard;
                            handle_server_conn(stream, peer, st2);
                        });
                        if spawned.is_err() {
                            st.ops.connections_refused.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Err(_) => {
                        if sp.load(Ordering::Relaxed) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        });
        // Phase 83: matching, setup and report timeouts run on one ticker.
        let (mst, msp) = (state.clone(), stop.clone());
        let mm_thread = std::thread::spawn(move || {
            while !msp.load(Ordering::Relaxed) {
                mst.matchmaker.tick();
                mst.flush_result_flags();
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let (ust, usp) = (state.clone(), stop.clone());
        let udp_thread = std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            while !usp.load(Ordering::Relaxed) {
                let (n, src) = match udp_sock.recv_from(&mut buf) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let Some((role, token, code)) = decode_rv_reg(&buf[..n]) else {
                    continue;
                };
                let Some(norm) = normalize_code(&code) else {
                    continue;
                };
                if role == ROLE_HOST {
                    if let Ok(mut rooms) = ust.rooms.lock()
                        && let Some(r) = rooms.get_mut(&norm)
                        && r.token == token
                    {
                        r.udp_observed = Some(src);
                        let ack = encode_rv_ack(token, src);
                        let _ = udp_sock.send_to(&ack, src);
                    }
                } else if role == ROLE_CLIENT {
                    let now = Instant::now();
                    if let Ok(mut cudp) = ust.client_udp.lock() {
                        cudp.retain(|_, (_, ts)| now.duration_since(*ts) < Duration::from_secs(60));
                        // Phase 274: cap the map; a new key past the cap is
                        // dropped (its ack below still answers the sender).
                        if cudp.len() < ust.limits.udp_client_max || cudp.contains_key(&(norm.clone(), token)) {
                            cudp.insert((norm, token), (src, now));
                        }
                    }
                    let ack = encode_rv_ack(token, src);
                    let _ = udp_sock.send_to(&ack, src);
                }
            }
        });
        Ok(Self {
            local_addr,
            replay_dir,
            stop,
            accept_thread: Some(accept_thread),
            udp_thread: Some(udp_thread),
            mm_thread: Some(mm_thread),
            state,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn replay_dir(&self) -> &Path {
        &self.replay_dir
    }

    /// Phase 107: server-wide broadcast minimum delay and handoff window.
    pub fn set_broadcast_config(&self, cfg: BroadcastConfig) {
        self.state.broadcasts.configure(cfg);
    }

    /// Phase 110: where the operator's admin token is (`farust rendezvous admin` reads it).
    pub fn admin_token_path(&self) -> PathBuf {
        self.state.moderation.token_path()
    }

    /// Blocks forever until [`Self::shutdown`] (used by `farust rendezvous`).
    pub fn run_forever(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    pub fn shutdown(&mut self) {
        if !self.stop.swap(true, Ordering::Relaxed) {
            let wake_ip = match self.local_addr.ip() {
                ip if ip.is_unspecified() && self.local_addr.is_ipv4() => IpAddr::V4(Ipv4Addr::LOCALHOST),
                ip if ip.is_unspecified() => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                ip => ip,
            };
            let wake_sa = SocketAddr::new(wake_ip, self.local_addr.port());
            let _ = TcpStream::connect_timeout(&wake_sa, Duration::from_millis(100));
            if let Ok(u) = UdpSocket::bind(if wake_sa.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }) {
                let _ = u.send_to(&[0u8], wake_sa);
            }
        }
        if let Some(h) = self.accept_thread.take() {
            let _ = h.join();
        }
        // The hosts learn at once that their codes are gone, as when the process ends.
        for r in self.state.rooms.lock().unwrap_or_else(|p| p.into_inner()).values() {
            if let Ok(w) = r.ctrl_writer.try_lock() {
                let _ = w.shutdown(Shutdown::Both);
            }
        }
        if let Some(h) = self.udp_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.mm_thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for RendezvousServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Phase 274: the per-address rate-limit class of a first message (`None` =
/// handled by its own named limits, e.g. lobby creation and queue joins).
fn class_action(m: &RvMsg) -> Option<moderation::Action> {
    use moderation::Action as A;
    Some(match m {
        RvMsg::Register { .. } | RvMsg::Ping | RvMsg::Pong => return None,
        RvMsg::Lookup { .. } | RvMsg::LookupV2 { .. } => A::Lookup,
        RvMsg::RegisterV2 { .. } => return None,
        RvMsg::WireHello { .. } | RvMsg::WireWelcome { .. } => A::ServerInfo,
        RvMsg::Auth(auth::AuMsg::Hello { .. }) => A::AuthAttempt,
        RvMsg::Ops(ops::OpsMsg::InfoQuery) => A::ServerInfo,
        RvMsg::ClientRelay { .. } | RvMsg::HostTunnel { .. } => A::RelayRequest,
        RvMsg::Relay(relay_node::RlMsg::ClientRelayV2 { .. } | relay_node::RlMsg::HostTunnelV2 { .. }) => {
            A::RelayRequest
        }
        RvMsg::ClientPunch { .. } => A::Punch,
        RvMsg::ReplayUpload { .. } => A::ReplayUpload,
        RvMsg::ReplayDownload { .. } => A::ReplayDownload,
        RvMsg::Mods(mods_index::MdMsg::Publish { .. }) => A::ModPublish,
        RvMsg::Mods(_) => A::ModQuery,
        RvMsg::Mm(matchmaking::MmMsg::RatingsQuery { .. }) => A::RatingsQuery,
        RvMsg::Mm(
            matchmaking::MmMsg::ProfileQuery { .. }
            | matchmaking::MmMsg::ProfileSet { .. }
            | matchmaking::MmMsg::ProfileExport { .. },
        ) => A::ProfileAccess,
        RvMsg::Mm(
            matchmaking::MmMsg::QueueJoin { .. }
            | matchmaking::MmMsg::QueueJoinV3 { .. }
            | matchmaking::MmMsg::QueueJoinV4 { .. },
        ) => return None,
        RvMsg::Lobby(lobby_list::LbMsg::Query { .. }) => A::LobbyQuery,
        RvMsg::Lobby(_) => A::LobbyPublish,
        RvMsg::BcastOpen { .. } => A::BroadcastOpen,
        RvMsg::BcastWatch { .. } => A::BroadcastQuery,
        RvMsg::Bc(b) if b.id == broadcast::MSG_BC_OPEN => A::BroadcastOpen,
        RvMsg::Bc(_) => A::BroadcastQuery,
        RvMsg::Tourney(_) => A::TournamentAccess,
        RvMsg::Social(social::SoMsg::Hello { .. }) => A::SocialHello,
        RvMsg::Social(social::SoMsg::PartyQueueJoin { .. }) => return None,
        _ => A::GenericQuery,
    })
}

/// Longest a finished connection is kept to let the peer read the last reply.
const CLOSE_DRAIN_DEADLINE: Duration = Duration::from_millis(1000);
/// Most bytes read and thrown away from a finished connection.
const CLOSE_DRAIN_MAX_BYTES: usize = 256 * 1024;

/// Closes a refused connection without losing the refusal: closing a socket with unread received
/// data sends a reset, and a reset can make the peer drop a reply it has not read yet (seen on
/// Windows). So the write side is shut down first, what the peer still sends is read and thrown
/// away until it closes, and then the socket closes. Bounded in time and in bytes, so a hostile
/// peer cannot hold the connection. Only for a stream nobody else holds: a tunnel or broadcast
/// that a handler passed on lives longer than that handler.
fn close_after_final_reply(stream: TcpStream) {
    use std::io::Read as _;
    let _ = stream.shutdown(Shutdown::Write);
    let deadline = Instant::now() + CLOSE_DRAIN_DEADLINE;
    let mut left = CLOSE_DRAIN_MAX_BYTES;
    let mut buf = [0u8; 4096];
    let mut s = &stream;
    loop {
        let now = Instant::now();
        if now >= deadline || left == 0 {
            break;
        }
        // Without the timeout the read could outlast the deadline.
        if stream.set_read_timeout(Some((deadline - now).min(Duration::from_millis(200)))).is_err() {
            break;
        }
        match s.read(&mut buf[..left.min(4096)]) {
            Ok(0) => break,
            Ok(n) => left -= n,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// Reads the first request and runs the checks every request has to pass (sign-in, rate limits).
/// `None` when it was refused; the peer has been told why and may still be sending.
fn admit_request(
    stream: &mut TcpStream,
    peer: SocketAddr,
    state: &Arc<ServerState>,
) -> Option<(RvMsg, Option<auth::ProvenScope>)> {
    let first = match rv_read_frame_checked(stream) {
        Ok(raw) => match decode_msg(&raw) {
            Ok(m) => m,
            Err(e) => {
                let _ = send_msg(stream, &RvMsg::Error(e));
                return None;
            }
        },
        Err(ReadFrameErr::TooLarge(n)) => {
            let _ = send_msg(
                stream,
                &RvMsg::Error(format!(
                    "upload size {n} exceeds maximum allowed replay size ({MAX_REPLAY_UPLOAD_BYTES} bytes)"
                )),
            );
            return None;
        }
        Err(ReadFrameErr::Other(_)) => return None,
    };

    // Phase 4b: a secure sign-in wraps the real request. The hello is rate-limited here; the
    // proof is checked by the exchange, and the held request then takes the normal path below
    // (its own limits included) with the name marked as authenticated on this thread.
    let mut proven = None;
    let first = if let RvMsg::Auth(auth::AuMsg::Hello { name, wire }) = first {
        if let Err(e) = state.moderation.limit(moderation::Action::AuthAttempt, &format!("ip:{}", peer.ip())) {
            state.ops.rate_limited.fetch_add(1, Ordering::Relaxed);
            let _ = send_msg(stream, &RvMsg::Error(e));
            return None;
        }
        let a = auth::serve_exchange(stream, peer, state, name, wire)?;
        proven = Some(auth::ProvenScope::enter(&a.name));
        a.request
    } else {
        // `--auth require`: a request that would carry its key in the clear is refused in words.
        if state.auth_mode == auth::AuthMode::Require && auth::keyed(&first).is_some() {
            let _ = send_msg(stream, &RvMsg::Error(auth::REQUIRE_TEXT.into()));
            return None;
        }
        first
    };

    // Phase 274: every message class is rate-limited per address before any
    // expensive parse, disk work or lock is touched (named limits still apply
    // inside their handlers).
    if let Some(action) = class_action(&first)
        && let Err(e) = state.moderation.limit(action, &format!("ip:{}", peer.ip()))
    {
        state.ops.rate_limited.fetch_add(1, Ordering::Relaxed);
        let _ = send_msg(stream, &RvMsg::Error(e));
        return None;
    }
    // Queue joins and party queue joins also count against the address, so a
    // flood of fresh names cannot walk around the per-name limit (finding 9).
    let queue_by_ip = match &first {
        RvMsg::Mm(
            matchmaking::MmMsg::QueueJoin { .. }
            | matchmaking::MmMsg::QueueJoinV3 { .. }
            | matchmaking::MmMsg::QueueJoinV4 { .. },
        )
        | RvMsg::Social(social::SoMsg::PartyQueueJoin { .. }) => Some(moderation::Action::QueueJoinIp),
        _ => None,
    };
    if let Some(action) = queue_by_ip
        && let Err(e) = state.moderation.limit(action, &format!("ip:{}", peer.ip()))
    {
        state.ops.rate_limited.fetch_add(1, Ordering::Relaxed);
        let _ = send_msg(stream, &RvMsg::Error(e));
        return None;
    }
    Some((first, proven))
}

fn handle_server_conn(mut stream: TcpStream, peer: SocketAddr, state: Arc<ServerState>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_nodelay(true);
    // Phase 274: a short first-frame deadline (per read); long-lived handlers
    // set their own timeouts after the first message.
    let handshake = Duration::from_secs(state.limits.handshake_secs.max(1));
    let _ = stream.set_read_timeout(Some(handshake));
    let _ = stream.set_write_timeout(Some(REPLAY_XFER_TIMEOUT));

    // `_proven` marks the name as authenticated on this thread until the request is served.
    let Some((first, _proven)) = admit_request(&mut stream, peer, &state) else {
        close_after_final_reply(stream);
        return;
    };

    // Phase 276: the versioned variants fold into the old handlers with
    // their version remembered; old messages mean "this build's version".
    let mut register_version = GameVersion::LOCAL;
    let mut lookup_version = GameVersion::LOCAL;
    let first = match first {
        RvMsg::RegisterV2 { code, token, listen_port, local_addrs, host_name, map_id, version } => {
            register_version = version;
            RvMsg::Register { code, token, listen_port, local_addrs, host_name, map_id }
        }
        RvMsg::LookupV2 { code, version } => {
            lookup_version = version;
            RvMsg::Lookup { code }
        }
        other => other,
    };
    match first {
        RvMsg::WireHello { wire, version } => {
            // Phase 4b: wire 1 and 2 clients are both served (the difference is only how a key
            // is sent); a server in `--auth legacy` mode advertises wire 1.
            let ours = state.auth_mode.wire();
            let reply = if !(LEGACY_WIRE_VERSION..=SERVER_WIRE_VERSION).contains(&wire) {
                RvMsg::Error(format!(
                    "server wire version mismatch: server v{ours}, client v{wire} — update the older side (the game version does not matter here)"
                ))
            } else {
                RvMsg::WireWelcome {
                    wire: wire.min(ours),
                    server_version: GameVersion::LOCAL,
                    known: version.known_by_server(),
                }
            };
            let _ = send_msg(&mut stream, &reply);
        }
        RvMsg::Register { code, token, listen_port, local_addrs, host_name, map_id } => {
            let Some(norm) = normalize_code(&code) else {
                let _ = send_msg(&mut stream, &RvMsg::Error("invalid invite code".into()));
                return;
            };
            if listen_port == 0 {
                let _ = send_msg(&mut stream, &RvMsg::Error("invalid listen port 0".into()));
                return;
            }
            // Phase 110: lobby flood guard (per client address, in memory only).
            if let Err(e) = state.moderation.limit(moderation::Action::LobbyCreate, &peer.ip().to_string()) {
                let _ = send_msg(&mut stream, &RvMsg::Error(e));
                return;
            }
            let mut addrs = Vec::new();
            // Prefer public/observed peer IP first unless both local and observed are loopback.
            if !peer.ip().is_unspecified() && !peer.ip().is_loopback() {
                addrs.push(SocketAddr::new(peer.ip(), listen_port));
            }
            for a in local_addrs {
                if !a.ip().is_unspecified() && a.port() > 0 && !addrs.contains(&a) {
                    addrs.push(a);
                }
            }
            if addrs.is_empty() && !peer.ip().is_unspecified() {
                addrs.push(SocketAddr::new(peer.ip(), listen_port));
            }
            let Ok(writer_clone) = stream.try_clone() else {
                return;
            };
            let ctrl_writer = Arc::new(Mutex::new(writer_clone));
            {
                let mut rooms = state.rooms.lock().unwrap_or_else(|p| p.into_inner());
                // The same host (it knows the token) comes back before its lost connection was
                // noticed here: the new connection takes the code over, the old one is ended.
                let listing = match rooms.get(&norm) {
                    Some(r) if r.token != token => {
                        let _ = send_msg(&mut stream, &RvMsg::Error(format!("code {norm} already in use")));
                        return;
                    }
                    Some(r) => {
                        // `try_lock`: a write to the dead connection may be holding it.
                        if let Ok(w) = r.ctrl_writer.try_lock() {
                            let _ = w.shutdown(Shutdown::Both);
                        }
                        r.listing.clone()
                    }
                    None => None,
                };
                rooms.insert(
                    norm.clone(),
                    RoomEntry {
                        token,
                        ctrl_writer: ctrl_writer.clone(),
                        addrs: addrs.clone(),
                        udp_observed: None,
                        udp_local_addrs: Vec::new(),
                        host_name,
                        map_id,
                        listing,
                        version: register_version,
                    },
                );
            }
            if let Ok(mut w) = ctrl_writer.lock()
                && send_msg(&mut w, &RvMsg::Registered { code: norm.clone(), addrs }).is_err()
            {
                state.remove_room_of(&norm, token, &ctrl_writer);
                return;
            }
            // Control stream stays open until the host closes it or disconnects.
            // Phase 274: a control stream silent for the idle limit (the
            // client pings every 10 s) gives its room up.
            let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
            let idle_limit = Duration::from_secs(state.limits.control_idle_secs.max(10));
            let mut last_heard = Instant::now();
            loop {
                match recv_msg(&mut stream) {
                    Ok(RvMsg::Ping) => {
                        last_heard = Instant::now();
                        if let Ok(mut w) = ctrl_writer.lock()
                            && send_msg(&mut w, &RvMsg::Pong).is_err()
                        {
                            break;
                        }
                    }
                    Ok(RvMsg::RegisterUdp { code: c, token: t, udp_local_addrs }) => {
                        if let Some(nc) = normalize_code(&c)
                            && nc == norm
                            && t == token
                        {
                            if let Ok(mut rooms) = state.rooms.lock()
                                && let Some(r) = rooms.get_mut(&norm)
                            {
                                r.udp_local_addrs = udp_local_addrs
                                    .into_iter()
                                    .filter(|a| !a.ip().is_unspecified() && a.port() > 0)
                                    .collect();
                            }
                            if let Ok(mut w) = ctrl_writer.lock()
                                && send_msg(&mut w, &RvMsg::UdpRegistered).is_err()
                            {
                                break;
                            }
                        }
                    }
                    Ok(RvMsg::Unregister { code: c, token: t }) => {
                        if let Some(nc) = normalize_code(&c) {
                            state.remove_room_if_token(&nc, t);
                        }
                        break;
                    }
                    Ok(_) => last_heard = Instant::now(),
                    Err(e) if e.contains("TimedOut") || e.contains("WouldBlock") => {
                        if last_heard.elapsed() >= idle_limit {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            state.remove_room_of(&norm, token, &ctrl_writer);
        }
        RvMsg::Lookup { code } => {
            let Some(norm) = normalize_code(&code) else {
                let _ = send_msg(&mut stream, &RvMsg::Error(format!("invalid invite code '{code}'")));
                return;
            };
            let reply = match state.rooms.lock().unwrap_or_else(|p| p.into_inner()).get(&norm) {
                Some(r) if r.version != lookup_version => {
                    RvMsg::Error(lookup_version.mismatch_text(r.version, &format!("invite code '{norm}'")))
                }
                Some(r) => RvMsg::Found {
                    code: norm,
                    addrs: r.addrs.clone(),
                    host_name: r.host_name.clone(),
                    map_id: r.map_id.clone(),
                },
                None => RvMsg::Error(format!("unknown or expired invite code '{norm}'")),
            };
            let _ = send_msg(&mut stream, &reply);
        }
        // Phase 113: v1 relay request (in-process splice; `ClientRelayV2` may use a relay node).
        RvMsg::ClientRelay { code } => relay_node::serve_client_relay(stream, peer, &state, &code, false),
        RvMsg::HostTunnel { code, token, tunnel_id } => {
            hand_host_tunnel(stream, &state, &code, token, tunnel_id, false)
        }
        RvMsg::Relay(relay_node::RlMsg::HostTunnelV2 { code, token, tunnel_id }) => {
            hand_host_tunnel(stream, &state, &code, token, tunnel_id, true)
        }
        RvMsg::Relay(relay_node::RlMsg::ClientRelayV2 { code }) => {
            relay_node::serve_client_relay(stream, peer, &state, &code, true)
        }
        RvMsg::Relay(relay_node::RlMsg::Hello { version, public_addr, capacity }) => {
            relay_node::serve_node(stream, peer, &state, version, public_addr, capacity)
        }
        RvMsg::Ops(m) => ops::serve(stream, &state, m),
        RvMsg::Slots(m) => slots::serve(stream, &state, m),
        RvMsg::ClientPunch { code, punch_token, client_udp_addrs } => {
            let Some(norm) = normalize_code(&code) else {
                let _ = send_msg(&mut stream, &RvMsg::Error(format!("invalid invite code '{code}'")));
                return;
            };
            let (ctrl_writer, host_targets) = {
                let rooms = state.rooms.lock().unwrap_or_else(|p| p.into_inner());
                let Some(r) = rooms.get(&norm) else {
                    drop(rooms);
                    let _ = send_msg(&mut stream, &RvMsg::Error(format!("unknown or expired invite code '{norm}'")));
                    return;
                };
                let mut h_addrs: Vec<SocketAddr> = Vec::new();
                if let Some(obs) = r.udp_observed
                    && !obs.ip().is_unspecified()
                    && obs.port() > 0
                {
                    h_addrs.push(obs);
                }
                for &a in &r.udp_local_addrs {
                    if !a.ip().is_unspecified() && a.port() > 0 && !h_addrs.contains(&a) {
                        h_addrs.push(a);
                    }
                }
                if h_addrs.is_empty() {
                    drop(rooms);
                    let _ = send_msg(&mut stream, &RvMsg::Error("host does not support UDP hole punching".into()));
                    return;
                }
                (r.ctrl_writer.clone(), h_addrs)
            };
            let client_observed =
                state.client_udp.lock().ok().and_then(|mut m| m.remove(&(norm.clone(), punch_token))).map(|(sa, _)| sa);
            let mut client_targets: Vec<SocketAddr> = Vec::new();
            if let Some(obs) = client_observed
                && !obs.ip().is_unspecified()
                && obs.port() > 0
            {
                client_targets.push(obs);
            }
            for a in client_udp_addrs {
                if !a.ip().is_unspecified() && a.port() > 0 && !client_targets.contains(&a) {
                    client_targets.push(a);
                }
            }
            if client_targets.is_empty() {
                let _ = send_msg(&mut stream, &RvMsg::Error("no client UDP endpoint observed".into()));
                return;
            }
            // Trigger both peers simultaneously: host via control channel, client via reply.
            let host_res = ctrl_writer.lock().map_err(|_| "host control poisoned".to_string()).and_then(|mut w| {
                send_msg(&mut w, &RvMsg::HostPunch { punch_token, client_udp_addrs: client_targets })
            });
            if host_res.is_err() {
                let _ = send_msg(&mut stream, &RvMsg::Error("host control connection lost".into()));
                return;
            }
            let _ = send_msg(&mut stream, &RvMsg::PunchInfo { host_udp_addrs: host_targets });
        }
        RvMsg::ReplayUpload { data } => {
            // Phase 274: the rate limit above already ran; the expensive full
            // parse runs here, before (and outside) the store lock, which is
            // then held only for the quota check and the file write.
            let parsed = if data.len() < REPLAY_MAGIC.len() || &data[0..REPLAY_MAGIC.len()] != REPLAY_MAGIC {
                Err("invalid replay: missing FARPL1 magic".to_string())
            } else {
                Replay::from_bytes(&data).map_err(|e| format!("invalid replay payload: {e}"))
            };
            let reply = match parsed {
                Err(e) => RvMsg::Error(e),
                Ok(rep) if rep.header.rules != crate::skirmish::RULES_VERSION => RvMsg::Error(format!(
                    "replay is for rules v{}; this server knows rules v{} — replay not stored (ask the server operator to update it; unranked play is unaffected)",
                    rep.header.rules,
                    crate::skirmish::RULES_VERSION
                )),
                Ok(_) => match state.replays.lock() {
                    Ok(mut store) => match store.store_preparsed(&data) {
                        Ok(up) => RvMsg::ReplayUploaded { code: up.code, size: up.size, content_hash: up.content_hash },
                        Err(e) => RvMsg::Error(e),
                    },
                    Err(_) => RvMsg::Error("replay store unavailable".into()),
                },
            };
            let _ = send_msg(&mut stream, &reply);
        }
        RvMsg::ReplayDownload { code } => {
            let reply = match state.replays.lock() {
                Ok(store) => match store.load(&code) {
                    Ok((norm, data)) => RvMsg::ReplayData { code: norm, data },
                    Err(e) => RvMsg::Error(e),
                },
                Err(_) => RvMsg::Error("replay store unavailable".into()),
            };
            let _ = send_msg(&mut stream, &reply);
        }
        RvMsg::BcastOpen { delay_ms, label, handshake } => {
            broadcast::serve_upload(stream, &state.broadcasts, delay_ms, label, handshake);
        }
        RvMsg::BcastWatch { code } => broadcast::serve_watch(stream, &state.broadcasts, &code),
        RvMsg::Mm(matchmaking::MmMsg::QueueJoin { mode, name, key, faction, profile }) => {
            if let Err(e) = state.admit(&name, moderation::Action::QueueJoin) {
                let _ = send_msg(&mut stream, &RvMsg::Error(e));
                return;
            }
            matchmaking::serve_queue(
                stream,
                &state.matchmaker,
                mode,
                name,
                key,
                faction,
                profile,
                None,
                GameVersion::LOCAL,
                false,
            );
        }
        RvMsg::Mm(matchmaking::MmMsg::QueueJoinV3 { mode, name, key, faction, profile, version }) => {
            if let Err(e) = state.admit(&name, moderation::Action::QueueJoin) {
                let _ = send_msg(&mut stream, &RvMsg::Error(e));
                return;
            }
            matchmaking::serve_queue(
                stream,
                &state.matchmaker,
                mode,
                name,
                key,
                faction,
                profile,
                None,
                version,
                false,
            );
        }
        RvMsg::Mm(matchmaking::MmMsg::QueueJoinV4 { mode, name, key, faction, profile, version, udp }) => {
            if let Err(e) = state.admit(&name, moderation::Action::QueueJoin) {
                let _ = send_msg(&mut stream, &RvMsg::Error(e));
                return;
            }
            matchmaking::serve_queue(stream, &state.matchmaker, mode, name, key, faction, profile, None, version, udp);
        }
        RvMsg::Mm(matchmaking::MmMsg::ReportV3 { match_id, ticket, report, factions, .. }) => {
            matchmaking::serve_report(stream, &state.matchmaker, match_id, ticket, report, factions, || {
                state.flush_result_flags()
            });
        }
        RvMsg::Mm(matchmaking::MmMsg::Report { match_id, ticket, report, factions }) => {
            matchmaking::serve_report(stream, &state.matchmaker, match_id, ticket, report, factions, || {
                state.flush_result_flags()
            });
        }
        RvMsg::Mm(
            m @ (matchmaking::MmMsg::ProfileQuery { .. }
            | matchmaking::MmMsg::ProfileSet { .. }
            | matchmaking::MmMsg::ProfileExport { .. }),
        ) => matchmaking::serve_profile(stream, &state.matchmaker, m),
        RvMsg::Mm(matchmaking::MmMsg::RatingsQuery { mode, name, limit }) => {
            matchmaking::serve_ratings(stream, &state.matchmaker, mode, &name, limit);
        }
        RvMsg::Lobby(m) => lobby_list::serve(stream, &state, m),
        RvMsg::Mods(m) => mods_index::serve(stream, &state, m),
        RvMsg::Social(m) => social::serve(stream, &state, m),
        RvMsg::Bc(m) => broadcast::serve(stream, &state.broadcasts, m),
        RvMsg::Tourney(m) => tournament_srv::serve(stream, &state, m),
        RvMsg::Moderation(m) => moderation::serve(stream, peer, &state, m),
        _ => {
            let _ = send_msg(&mut stream, &RvMsg::Error("unexpected initial rendezvous message".into()));
        }
    }
}

/// A host's answer to `OpenTunnel` (`HostTunnel` / Phase 113 `HostTunnelV2`): handed to the
/// waiting client-relay thread when code, token and tunnel id match.
fn hand_host_tunnel(stream: TcpStream, state: &ServerState, code: &str, token: u64, tunnel_id: u64, v2: bool) {
    let Some(norm) = normalize_code(code) else {
        return;
    };
    let tx = {
        let mut tunnels = state.tunnels.lock().unwrap_or_else(|p| p.into_inner());
        match tunnels.get(&(norm.clone(), tunnel_id)) {
            Some(p) if p.token == token => tunnels.remove(&(norm, tunnel_id)).map(|p| p.tx),
            _ => None,
        }
    };
    if let Some(tx) = tx {
        let _ = tx.send((stream, v2));
    }
}

// ---------------------------------------------------------------------------
// Phase 276: server compatibility probe and default server list
// ---------------------------------------------------------------------------

/// Asks `addr` which game versions it serves. A pre-276 server answers
/// `unknown rendezvous message`; that is reported as `legacy_server`, not
/// as an error, so a new client still works against the deployed server.
pub fn query_server_compat(addr: &str, mine: GameVersion, timeout: Duration) -> Result<ServerCompat, String> {
    let (mut s, _) = connect_with_timeout(addr, timeout)?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    send_msg(&mut s, &RvMsg::WireHello { wire: SERVER_WIRE_VERSION, version: mine })?;
    let mut reply = recv_msg(&mut s);
    // Phase 4b: a wire-1 server refuses a wire-2 hello ("server v1, client v2"); it is still a
    // usable server, just without secure sign-in, so ask again in its own wire.
    if let Ok(RvMsg::Error(e)) = &reply
        && e.contains(&format!("server v{LEGACY_WIRE_VERSION}, client v{SERVER_WIRE_VERSION}"))
    {
        let (mut s2, _) = connect_with_timeout(addr, timeout)?;
        let _ = s2.set_read_timeout(Some(timeout));
        let _ = s2.set_write_timeout(Some(timeout));
        send_msg(&mut s2, &RvMsg::WireHello { wire: LEGACY_WIRE_VERSION, version: mine })?;
        reply = recv_msg(&mut s2);
    }
    match reply {
        Ok(RvMsg::WireWelcome { wire, server_version, known }) => Ok(ServerCompat {
            reachable: true,
            wire_ok: (LEGACY_WIRE_VERSION..=SERVER_WIRE_VERSION).contains(&wire),
            legacy_server: false,
            server_version: Some(server_version),
            known_for_my_version: known,
            secure_signin: wire >= SERVER_WIRE_VERSION,
            note: String::new(),
        }),
        Ok(RvMsg::Error(e)) if e.contains("unknown rendezvous message") || e.contains("unexpected initial") => {
            Ok(ServerCompat {
                reachable: true,
                wire_ok: true,
                legacy_server: true,
                server_version: None,
                known_for_my_version: mine.known_by_server(),
                secure_signin: false,
                note: "pre-276 server: serves only its own build".into(),
            })
        }
        Ok(RvMsg::Error(e)) => Ok(ServerCompat {
            reachable: true,
            wire_ok: false,
            legacy_server: false,
            server_version: None,
            known_for_my_version: false,
            secure_signin: false,
            note: e,
        }),
        Ok(other) => Err(format!("unexpected wire negotiation reply {other:?}")),
        Err(e) => Err(e),
    }
}

/// The first reachable server of `addrs` for `mine`, with its compat.
/// Tests inject loopback lists; the built-in [`DEFAULT_SERVER_ADDRS`] is
/// only used by the game itself, never by tests.
#[cfg_attr(not(test), allow(dead_code))]
pub fn first_reachable_server(addrs: &[&str], mine: GameVersion, timeout: Duration) -> Option<(String, ServerCompat)> {
    addrs.iter().find_map(|a| query_server_compat(a, mine, timeout).ok().map(|c| (a.to_string(), c)))
}

/// Resolves the rendezvous to use: an explicit `setting` (non-empty and
/// not the old loopback default placeholder left by an untouched install)
/// wins; otherwise the built-in default list in order.
pub fn resolve_server_addrs(setting: &str) -> Vec<String> {
    let s = setting.trim();
    if !s.is_empty() && s != DEFAULT_ADDR {
        return vec![s.to_string()];
    }
    DEFAULT_SERVER_ADDRS.iter().map(|a| a.to_string()).collect()
}

// ---------------------------------------------------------------------------
// Host registration
// ---------------------------------------------------------------------------

pub struct HostRegistration {
    pub code: String,
    #[allow(dead_code)]
    pub rendezvous_addr: SocketAddr,
    token: u64,
    link: Arc<ControlLink>,
    udp_mux: Option<Arc<UdpMux>>,
    thread: Option<JoinHandle<()>>,
}

/// State of a host's control connection, shared with the thread that keeps it.
struct ControlLink {
    stop: AtomicBool,
    /// Whether the server currently knows the code.
    online: AtomicBool,
    /// How often the code was registered (1 = never lost). A server that restarted has
    /// forgotten the lobby's browser listing, so a change means: publish it again.
    registrations: AtomicU64,
    /// The current connection, replaced on every reconnect.
    writer: Mutex<TcpStream>,
}

impl ControlLink {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn send(&self, m: &RvMsg) -> Result<(), String> {
        send_msg(&mut self.writer.lock().unwrap_or_else(|p| p.into_inner()), m)
    }

    /// Tells the server that the code is no longer used and ends the connection.
    fn unregister(&self, code: &str, token: u64) {
        let mut w = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        let _ = send_msg(&mut w, &RvMsg::Unregister { code: code.to_string(), token });
        let _ = w.shutdown(Shutdown::Both);
    }
}

/// Why a registration did not work.
enum RegisterError {
    /// The server answered and refused.
    Refused(String),
    /// No usable answer.
    Failed(String),
}

/// What a host registers. Kept for the lifetime of the registration, so a lost code can be
/// registered again.
struct RegisterRequest {
    rendezvous: String,
    bound: SocketAddr,
    host_name: String,
    map_id: String,
    token: u64,
    version: GameVersion,
    connect_timeout: Duration,
    on_tunnel: TunnelCallback,
    udp: Option<(Arc<UdpMux>, PunchCallback)>,
}

impl RegisterRequest {
    /// Opens a control connection and registers `code` on it. Returns the connection, the
    /// server's address and the code as the server knows it.
    fn register(&self, code: &str) -> Result<(TcpStream, SocketAddr, String), RegisterError> {
        match self.register_as(code, false) {
            // Phase 276: a pre-276 server does not know the versioned message; it only ever
            // served its own build, which is this version.
            Err(RegisterError::Refused(e)) if e.contains("unknown rendezvous message") => self.register_as(code, true),
            r => r,
        }
    }

    fn register_as(&self, code: &str, legacy: bool) -> Result<(TcpStream, SocketAddr, String), RegisterError> {
        let failed = RegisterError::Failed;
        let (mut ctrl, rv_sa) = connect_with_timeout(&self.rendezvous, self.connect_timeout).map_err(failed)?;
        let _ = ctrl.set_nodelay(true);
        let _ = ctrl.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = ctrl.set_write_timeout(Some(Duration::from_secs(3)));
        // Collected on every attempt: a reconnect often follows a change of network.
        let local_addrs = discover_local_addrs(self.bound);
        let (code, token, listen_port) = (code.to_string(), self.token, self.bound.port());
        let (host_name, map_id, version) = (self.host_name.clone(), self.map_id.clone(), self.version);
        let msg = if legacy {
            RvMsg::Register { code, token, listen_port, local_addrs, host_name, map_id }
        } else {
            RvMsg::RegisterV2 { code, token, listen_port, local_addrs, host_name, map_id, version }
        };
        send_msg(&mut ctrl, &msg).map_err(failed)?;
        match recv_msg(&mut ctrl).map_err(failed)? {
            RvMsg::Registered { code, .. } => {
                self.register_udp(&mut ctrl, rv_sa, &code);
                let _ = ctrl.set_read_timeout(Some(Duration::from_millis(400)));
                Ok((ctrl, rv_sa, code))
            }
            RvMsg::Error(e) => Err(RegisterError::Refused(e)),
            other => Err(RegisterError::Failed(format!("unexpected register reply: {other:?}"))),
        }
    }

    /// Best-effort UDP endpoint observation + local UDP addr publication. Even if UDP
    /// registration fails (e.g. strict firewall), the TCP relay still works.
    fn register_udp(&self, ctrl: &mut TcpStream, rv_sa: SocketAddr, code: &str) {
        let Some((mux, _)) = &self.udp else { return };
        let timeout = self.connect_timeout.min(Duration::from_secs(2));
        if mux.register_rendezvous_udp(rv_sa, ROLE_HOST, self.token, code.to_string(), timeout, true).is_err() {
            return;
        }
        let udp_local_addrs = discover_local_addrs(mux.local_addr());
        if send_msg(ctrl, &RvMsg::RegisterUdp { code: code.to_string(), token: self.token, udp_local_addrs }).is_ok() {
            let _ = recv_msg(ctrl);
        }
    }

    /// Answers the server's requests on `ctrl` until the connection is lost or the
    /// registration is closed.
    fn serve(&self, ctrl: &mut TcpStream, rv_sa: SocketAddr, code: &str, link: &ControlLink) {
        let mut last_ping = Instant::now();
        let mut last_heard = Instant::now();
        while !link.stopped() {
            let msg = recv_msg(ctrl);
            if msg.is_ok() {
                last_heard = Instant::now();
            }
            match msg {
                Ok(RvMsg::OpenTunnel { tunnel_id, client_addr }) => {
                    let (cb, code, token) = (self.on_tunnel.clone(), code.to_string(), self.token);
                    std::thread::spawn(move || {
                        // Phase 113: v2 first (may be redirected to a relay node).
                        if let Some(s) = relay_node::host_tunnel(rv_sa, &code, token, tunnel_id) {
                            cb(s, client_addr);
                        }
                    });
                }
                Ok(RvMsg::HostPunch { punch_token, client_udp_addrs }) => {
                    if let Some((_, on_punch)) = &self.udp {
                        on_punch(punch_token, client_udp_addrs);
                    }
                }
                Ok(_) => {}
                Err(e) if e.contains("TimedOut") || e.contains("WouldBlock") => {
                    if last_heard.elapsed() >= CTRL_SILENCE_LIMIT {
                        return;
                    }
                    if last_ping.elapsed() >= CTRL_HEARTBEAT_INTERVAL {
                        last_ping = Instant::now();
                        if link.send(&RvMsg::Ping).is_err() {
                            return;
                        }
                    }
                }
                Err(_) => return,
            }
        }
    }

    /// Keeps `code` registered until the registration is closed: serves the connection, and
    /// when it is lost registers the same code again, waiting longer after every failure.
    fn keep_registered(&self, mut ctrl: TcpStream, mut rv_sa: SocketAddr, code: &str, link: &ControlLink) {
        let mut backoff = Duration::from_secs(1);
        loop {
            let served = Instant::now();
            self.serve(&mut ctrl, rv_sa, code, link);
            if link.stopped() {
                break;
            }
            link.online.store(false, Ordering::SeqCst);
            let _ = ctrl.shutdown(Shutdown::Both);
            eprintln!("rendezvous {}: connection lost, invite code {code} is offline", self.rendezvous);
            if served.elapsed() > REGISTER_BACKOFF_MAX {
                backoff = Duration::from_secs(1);
            }
            let mut last_error = String::new();
            (ctrl, rv_sa) = loop {
                let until = Instant::now() + backoff;
                while Instant::now() < until {
                    if link.stopped() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                backoff = (backoff * 2).min(REGISTER_BACKOFF_MAX);
                match self.register(code).and_then(|(c, sa, _)| {
                    c.try_clone().map(|w| (c, sa, w)).map_err(|e| RegisterError::Failed(e.to_string()))
                }) {
                    Ok((c, sa, w)) => {
                        *link.writer.lock().unwrap_or_else(|p| p.into_inner()) = w;
                        break (c, sa);
                    }
                    Err(RegisterError::Refused(e) | RegisterError::Failed(e)) => {
                        if e != last_error {
                            eprintln!("rendezvous {}: cannot register {code} again yet: {e}", self.rendezvous);
                            last_error = e;
                        }
                    }
                }
            };
            link.registrations.fetch_add(1, Ordering::SeqCst);
            link.online.store(true, Ordering::SeqCst);
            eprintln!("rendezvous {}: invite code {code} is online again", self.rendezvous);
        }
        // Closed while a reconnect was under way: `close` could not reach this connection.
        link.unregister(code, self.token);
        if let Some((mux, _)) = &self.udp {
            mux.clear_rendezvous_keepalive();
        }
    }
}

type TunnelCallback = Arc<dyn Fn(TcpStream, SocketAddr) + Send + Sync + 'static>;
type PunchCallback = Arc<dyn Fn(u64, Vec<SocketAddr>) + Send + Sync + 'static>;

impl HostRegistration {
    /// Registers a listening match/lobby at `rendezvous_addr` and spawns a control loop that
    /// opens outbound relay tunnels (`on_tunnel`) whenever direct TCP connections fail.
    pub fn register(
        rendezvous_addr: &str,
        bound: SocketAddr,
        host_name: &str,
        map_id: &str,
        connect_timeout: Duration,
        on_tunnel: Box<dyn Fn(TcpStream, SocketAddr) + Send + Sync + 'static>,
    ) -> Result<Self, String> {
        Self::register_inner(
            rendezvous_addr,
            bound,
            None,
            host_name,
            map_id,
            connect_timeout,
            Arc::from(on_tunnel),
            None,
            GameVersion::LOCAL,
        )
    }

    /// Phase 276: registers under an explicit game version (tests and
    /// builds whose version differs from this build's own).
    #[allow(clippy::too_many_arguments)]
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn register_versioned(
        rendezvous_addr: &str,
        bound: SocketAddr,
        host_name: &str,
        map_id: &str,
        connect_timeout: Duration,
        on_tunnel: Box<dyn Fn(TcpStream, SocketAddr) + Send + Sync + 'static>,
        version: GameVersion,
    ) -> Result<Self, String> {
        Self::register_inner(
            rendezvous_addr,
            bound,
            None,
            host_name,
            map_id,
            connect_timeout,
            Arc::from(on_tunnel),
            None,
            version,
        )
    }

    /// Phase 65: like [`Self::register`] but under a caller-chosen `code` (a migrated host
    /// registers the code every survivor derives from the match's invite code).
    pub fn register_with_code(
        rendezvous_addr: &str,
        bound: SocketAddr,
        code: &str,
        host_name: &str,
        map_id: &str,
        connect_timeout: Duration,
        on_tunnel: Box<dyn Fn(TcpStream, SocketAddr) + Send + Sync + 'static>,
    ) -> Result<Self, String> {
        let code = normalize_code(code).ok_or_else(|| format!("invalid invite code '{code}'"))?;
        Self::register_inner(
            rendezvous_addr,
            bound,
            Some(&code),
            host_name,
            map_id,
            connect_timeout,
            Arc::from(on_tunnel),
            None,
            GameVersion::LOCAL,
        )
    }

    /// Registers a host supporting both UDP NAT hole punching (`udp_mux` + `on_punch`) and
    /// TCP direct/relay fallback (`on_tunnel`).
    #[allow(clippy::too_many_arguments)]
    pub fn register_with_udp(
        rendezvous_addr: &str,
        tcp_bound: SocketAddr,
        udp_mux: Arc<UdpMux>,
        host_name: &str,
        map_id: &str,
        connect_timeout: Duration,
        on_tunnel: Box<dyn Fn(TcpStream, SocketAddr) + Send + Sync + 'static>,
        on_punch: Box<dyn Fn(u64, Vec<SocketAddr>) + Send + Sync + 'static>,
    ) -> Result<Self, String> {
        Self::register_inner(
            rendezvous_addr,
            tcp_bound,
            None,
            host_name,
            map_id,
            connect_timeout,
            Arc::from(on_tunnel),
            Some((udp_mux, Arc::from(on_punch))),
            GameVersion::LOCAL,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn register_inner(
        rendezvous_addr: &str,
        bound: SocketAddr,
        fixed_code: Option<&str>,
        host_name: &str,
        map_id: &str,
        connect_timeout: Duration,
        on_tunnel: TunnelCallback,
        udp: Option<(Arc<UdpMux>, PunchCallback)>,
        version: GameVersion,
    ) -> Result<Self, String> {
        let udp_mux = udp.as_ref().map(|(mux, _)| mux.clone());
        let req = RegisterRequest {
            rendezvous: rendezvous_addr.to_string(),
            bound,
            host_name: host_name.to_string(),
            map_id: map_id.to_string(),
            token: generate_token(),
            version,
            connect_timeout,
            on_tunnel,
            udp,
        };
        let mut last_err = String::new();
        for _attempt in 0..4 {
            let code = fixed_code.map_or_else(generate_code, str::to_string);
            let (ctrl, rv_sa, code) = match req.register(&code) {
                Ok(r) => r,
                Err(RegisterError::Failed(e)) => return Err(e),
                Err(RegisterError::Refused(e)) => {
                    last_err = e;
                    continue;
                }
            };
            let link = Arc::new(ControlLink {
                stop: AtomicBool::new(false),
                online: AtomicBool::new(true),
                registrations: AtomicU64::new(1),
                writer: Mutex::new(ctrl.try_clone().map_err(|e| format!("ctrl clone: {e}"))?),
            });
            let token = req.token;
            let (t_code, t_link) = (code.clone(), link.clone());
            let thread = std::thread::spawn(move || req.keep_registered(ctrl, rv_sa, &t_code, &t_link));
            return Ok(Self { code, rendezvous_addr: rv_sa, token, link, udp_mux, thread: Some(thread) });
        }
        Err(if last_err.is_empty() { "failed to register invite code".into() } else { last_err })
    }

    /// Whether the server currently knows the code. `false` while the connection is lost: the
    /// code is registered again as soon as the server answers, but nobody can join with it now.
    pub fn online(&self) -> bool {
        self.link.online.load(Ordering::SeqCst)
    }

    /// How often the code was registered: 1, plus one per recovered connection.
    pub fn registrations(&self) -> u64 {
        self.link.registrations.load(Ordering::SeqCst)
    }

    pub fn close(&mut self) {
        if let Some(mux) = self.udp_mux.take() {
            mux.clear_rendezvous_keepalive();
        }
        let first = !self.link.stop.swap(true, Ordering::SeqCst);
        // While the code is offline the thread may be waiting for a connection attempt. It sees
        // the flag afterwards and cleans up by itself; the caller (the UI) does not wait for it.
        let online = self.online();
        if first && online {
            self.link.unregister(&self.code, self.token);
        }
        if let Some(h) = self.thread.take()
            && online
        {
            let _ = h.join();
        }
    }
}

impl HostRegistration {
    /// Phase 85: credentials to publish this code's lobby listing from any thread.
    pub fn listing_handle(&self) -> ListingHandle {
        ListingHandle { rendezvous: self.rendezvous_addr, code: self.code.clone(), token: self.token }
    }
}

impl Drop for HostRegistration {
    fn drop(&mut self) {
        self.close();
    }
}

// ---------------------------------------------------------------------------
// Client lookup + UDP hole punch + TCP direct / relay fallback
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectVia {
    Direct(SocketAddr),
    UdpPunched(SocketAddr),
    Relayed(SocketAddr),
}

impl ConnectVia {
    pub fn is_relayed(self) -> bool {
        matches!(self, ConnectVia::Relayed(_))
    }

    #[allow(dead_code)]
    pub fn is_udp(self) -> bool {
        matches!(self, ConnectVia::UdpPunched(_))
    }

    pub fn addr(self) -> SocketAddr {
        match self {
            ConnectVia::Direct(a) | ConnectVia::UdpPunched(a) | ConnectVia::Relayed(a) => a,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ConnectVia::Direct(_) => "direct-tcp",
            ConnectVia::UdpPunched(_) => "udp-punch",
            ConnectVia::Relayed(_) => "tcp-relay",
        }
    }
}

pub enum RendezvousStream {
    Udp(UdpChannel),
    Tcp(TcpStream),
}

/// SEB-138 (D6): which path game traffic takes when a rendezvous server is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathPref {
    /// Every game connection is relayed through the rendezvous server; the client never opens a
    /// connection to the host's own address. The default.
    Relay,
    /// LAN / owner's choice: try UDP hole punching and the host's direct addresses first, the
    /// relay stays the fallback.
    Direct,
}

/// The path in effect when the caller does not force one: [`PathPref::Relay`] unless
/// `FARUST_DIRECT=1` is set.
pub fn default_path_pref() -> PathPref {
    if std::env::var("FARUST_DIRECT").is_ok_and(|v| v.trim() == "1") { PathPref::Direct } else { PathPref::Relay }
}

fn pref_for(force_relay: bool) -> PathPref {
    if force_relay { PathPref::Relay } else { default_path_pref() }
}

/// Resolves an invite code on `rendezvous_addr`. With [`PathPref::Direct`] it attempts
/// simultaneous UDP NAT hole punching first, then direct TCP, and finally a server-spliced TCP
/// relay tunnel; the default (see [`default_path_pref`]) goes straight to the relay.
pub fn connect_via_code_udp(
    rendezvous_addr: &str,
    code_raw: &str,
    force_relay: bool,
    netem: NetemConfig,
    punch_timeout: Duration,
    direct_tcp_timeout: Duration,
) -> Result<(RendezvousStream, ConnectVia), String> {
    connect_via_code_udp_pref(
        rendezvous_addr,
        code_raw,
        pref_for(force_relay),
        netem,
        punch_timeout,
        direct_tcp_timeout,
    )
}

pub fn connect_via_code_udp_pref(
    rendezvous_addr: &str,
    code_raw: &str,
    pref: PathPref,
    netem: NetemConfig,
    punch_timeout: Duration,
    direct_tcp_timeout: Duration,
) -> Result<(RendezvousStream, ConnectVia), String> {
    let force_relay = pref == PathPref::Relay;
    let code = normalize_code(code_raw)
        .ok_or_else(|| format!("invalid invite code '{}' (expected 8 characters like XXXX-XXXX)", code_raw.trim()))?;
    let env_relay = crate::settings::force_relay();
    let env_no_punch = std::env::var("FARUST_FORCE_TCP_FALLBACK").is_ok_and(|v| v == "1");
    if !force_relay && !env_relay && !env_no_punch {
        match try_udp_hole_punch(rendezvous_addr, &code, netem, punch_timeout) {
            Ok((ch, peer)) => return Ok((RendezvousStream::Udp(ch), ConnectVia::UdpPunched(peer))),
            Err(e) if e.contains("unknown or expired") || e.contains("invalid invite code") => {
                return Err(e);
            }
            Err(_) => {
                // Hole punch failed (e.g. symmetric NAT, UDP blocked, or TCP-only host): fall back.
            }
        }
    }
    let (stream, via) = connect_via_code_pref(rendezvous_addr, &code, pref, direct_tcp_timeout)?;
    Ok((RendezvousStream::Tcp(stream), via))
}

fn try_udp_hole_punch(
    rendezvous_addr: &str,
    code: &str,
    netem: NetemConfig,
    punch_timeout: Duration,
) -> Result<(UdpChannel, SocketAddr), String> {
    let (mut q, rv_sa) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
    let _ = q.set_nodelay(true);
    let _ = q.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
    let _ = q.set_write_timeout(Some(Duration::from_secs(4)));

    let bind_local = match rv_sa {
        SocketAddr::V4(v4) if v4.ip().is_loopback() => "127.0.0.1:0",
        SocketAddr::V4(_) => "0.0.0.0:0",
        SocketAddr::V6(v6) if v6.ip().is_loopback() => "[::1]:0",
        SocketAddr::V6(_) => "[::]:0",
    };
    let client_mux = UdpMux::bind(bind_local, netem)?;
    let punch_token = next_punch_token();
    let _observed = client_mux.register_rendezvous_udp(
        rv_sa,
        ROLE_CLIENT,
        punch_token,
        code.to_string(),
        punch_timeout.min(Duration::from_secs(2)),
        false,
    )?;
    let client_udp_addrs = discover_local_addrs(client_mux.local_addr());
    send_msg(&mut q, &RvMsg::ClientPunch { code: code.to_string(), punch_token, client_udp_addrs })?;
    let host_udp_addrs = match recv_msg(&mut q)? {
        RvMsg::PunchInfo { host_udp_addrs } => host_udp_addrs,
        RvMsg::Error(e) => return Err(e),
        other => return Err(format!("unexpected punch reply {other:?}")),
    };
    drop(q);

    let punched_host = client_mux.punch(punch_token, ROLE_CLIENT, host_udp_addrs, punch_timeout)?;
    let ch = client_mux.connect(punched_host, punch_timeout.max(Duration::from_secs(2)))?;
    Ok((ch, punched_host))
}

/// Resolves an invite code on `rendezvous_addr` and connects through the relay tunnel (SEB-138,
/// D6). Direct host addresses are tried first only with `FARUST_DIRECT=1`
/// ([`default_path_pref`]); `force_relay` / `FARUST_FORCE_RELAY=1` always relay.
pub fn connect_via_code(
    rendezvous_addr: &str,
    code_raw: &str,
    force_relay: bool,
    direct_timeout: Duration,
) -> Result<(TcpStream, ConnectVia), String> {
    connect_via_code_pref(rendezvous_addr, code_raw, pref_for(force_relay), direct_timeout)
}

pub fn connect_via_code_pref(
    rendezvous_addr: &str,
    code_raw: &str,
    pref: PathPref,
    direct_timeout: Duration,
) -> Result<(TcpStream, ConnectVia), String> {
    let force_relay = pref == PathPref::Relay;
    let code = normalize_code(code_raw)
        .ok_or_else(|| format!("invalid invite code '{}' (expected 8 characters like XXXX-XXXX)", code_raw.trim()))?;
    let (mut q, rv_sa) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
    let _ = q.set_nodelay(true);
    let _ = q.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
    let _ = q.set_write_timeout(Some(Duration::from_secs(4)));
    // Phase 276: versioned lookup (a mismatch is refused in plain words);
    // a pre-276 server gets the old lookup on a fresh connection.
    send_msg(&mut q, &RvMsg::LookupV2 { code: code.clone(), version: GameVersion::LOCAL })?;
    let found = match recv_msg(&mut q) {
        Ok(RvMsg::Found { addrs, .. }) => addrs,
        Ok(RvMsg::Error(e)) if e.contains("unknown rendezvous message") => {
            let (mut q2, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
            let _ = q2.set_read_timeout(Some(RELAY_HANDSHAKE_TIMEOUT));
            send_msg(&mut q2, &RvMsg::Lookup { code: code.clone() })?;
            match recv_msg(&mut q2)? {
                RvMsg::Found { addrs, .. } => addrs,
                RvMsg::Error(e) => return Err(e),
                other => return Err(format!("unexpected lookup response {other:?}")),
            }
        }
        Ok(RvMsg::Error(e)) => return Err(e),
        Ok(other) => return Err(format!("unexpected lookup response {other:?}")),
        Err(e) => return Err(e),
    };
    let addrs = found;
    drop(q);

    let env_relay = crate::settings::force_relay();
    if !force_relay && !env_relay {
        for addr in &addrs {
            if let Ok(s) = TcpStream::connect_timeout(addr, direct_timeout) {
                let _ = s.set_nodelay(true);
                return Ok((s, ConnectVia::Direct(*addr)));
            }
        }
    }

    // Phase 113: v2 request (the rendezvous may hand the tunnel to a relay node).
    relay_node::client_relay(rv_sa, &code)
}

// ---------------------------------------------------------------------------
// Phase 47: replay upload & download client
// ---------------------------------------------------------------------------

/// Uploads a validated `.farust-replay` byte buffer to a rendezvous server and returns
/// its short share code (`XXXX-XXXX`).
pub fn upload_replay(rendezvous_addr: &str, data: &[u8], timeout: Duration) -> Result<UploadedReplay, String> {
    if data.is_empty() {
        return Err("replay file is empty".into());
    }
    if data.len() > MAX_REPLAY_UPLOAD_BYTES {
        return Err(format!(
            "replay size {} bytes exceeds maximum {} bytes (8 MiB)",
            data.len(),
            MAX_REPLAY_UPLOAD_BYTES
        ));
    }
    if data.len() < REPLAY_MAGIC.len() || &data[0..REPLAY_MAGIC.len()] != REPLAY_MAGIC {
        return Err("invalid replay file: missing FARPL1 header".into());
    }
    Replay::from_bytes(data).map_err(|e| format!("cannot upload invalid replay: {e}"))?;

    let (mut s, _) = connect_with_timeout(rendezvous_addr, timeout)?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(timeout.max(REPLAY_XFER_TIMEOUT)));
    let _ = s.set_write_timeout(Some(timeout.max(REPLAY_XFER_TIMEOUT)));

    send_msg(&mut s, &RvMsg::ReplayUpload { data: data.to_vec() })?;
    match recv_msg(&mut s)? {
        RvMsg::ReplayUploaded { code, size, content_hash } => Ok(UploadedReplay { code, size, content_hash }),
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected upload reply {other:?}")),
    }
}

/// Downloads a replay by share code from a rendezvous server and validates its size,
/// `FARPL1` magic, and binary structure before returning.
pub fn download_replay(rendezvous_addr: &str, code_raw: &str, timeout: Duration) -> Result<DownloadedReplay, String> {
    let code = normalize_code(code_raw).ok_or_else(|| {
        format!("invalid replay share code '{}' (expected 8 characters like XXXX-XXXX)", code_raw.trim())
    })?;
    let (mut s, _) = connect_with_timeout(rendezvous_addr, timeout)?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(timeout.max(REPLAY_XFER_TIMEOUT)));
    let _ = s.set_write_timeout(Some(timeout.max(REPLAY_XFER_TIMEOUT)));

    send_msg(&mut s, &RvMsg::ReplayDownload { code: code.clone() })?;
    match recv_msg(&mut s)? {
        RvMsg::ReplayData { code: resp_code, data } => {
            if data.is_empty() || data.len() > MAX_REPLAY_UPLOAD_BYTES {
                return Err(format!(
                    "downloaded replay size {} outside 1..={MAX_REPLAY_UPLOAD_BYTES} bytes",
                    data.len()
                ));
            }
            if data.len() < REPLAY_MAGIC.len() || &data[0..REPLAY_MAGIC.len()] != REPLAY_MAGIC {
                return Err("downloaded payload is not a FARPL1 replay".into());
            }
            let replay = Replay::from_bytes(&data).map_err(|e| format!("downloaded replay failed validation: {e}"))?;
            Ok(DownloadedReplay { code: resp_code, bytes: data, replay })
        }
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected download reply {other:?}")),
    }
}

/// Downloads a shared replay by code and writes it safely into `vault_dir` (never outside).
pub fn download_replay_into_vault(
    rendezvous_addr: &str,
    code_raw: &str,
    vault_dir: &Path,
    timeout: Duration,
) -> Result<(PathBuf, DownloadedReplay), String> {
    let dl = download_replay(rendezvous_addr, code_raw, timeout)?;
    let clean_code: String = dl.code.bytes().filter(|&b| b != b'-').map(|b| b as char).collect();
    let safe_map: String = dl
        .replay
        .header
        .map_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(32)
        .collect();
    let map_part = if safe_map.is_empty() { "map" } else { &safe_map };
    let file_name = format!("shared_{clean_code}_{map_part}.{}", crate::savegame::REPLAY_EXT);
    fs::create_dir_all(vault_dir).map_err(|e| format!("failed to create vault {}: {e}", vault_dir.display()))?;
    let target = vault_dir.join(&file_name);
    if target.parent() != Some(vault_dir) {
        return Err("refusing to write downloaded replay outside vault dir".into());
    }
    let tmp = vault_dir.join(format!("{file_name}.tmp"));
    fs::write(&tmp, &dl.bytes).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, &target).map_err(|e| format!("failed to save {}: {e}", target.display()))?;
    Ok((target, dl))
}

// ---------------------------------------------------------------------------
// Phase 95: fuzz targets (`farust fuzz-net`)
// ---------------------------------------------------------------------------

/// One valid message for every rendezvous id (1–66, 70–77, 80–86, 90–106).
fn fuzz_samples() -> Vec<RvMsg> {
    let a4: SocketAddr = "10.0.0.2:15000".parse().expect("addr");
    let a6: SocketAddr = "[2001:db8::7]:4000".parse().expect("addr");
    let mut v = vec![
        RvMsg::Register {
            code: "ABCD-EFGH".into(),
            token: 7,
            listen_port: 15001,
            local_addrs: vec![a4, a6],
            host_name: "Ash".into(),
            map_id: "SCMP_001".into(),
        },
        RvMsg::Registered { code: "ABCD-EFGH".into(), addrs: vec![a4] },
        RvMsg::Ping,
        RvMsg::Pong,
        RvMsg::Unregister { code: "ABCD-EFGH".into(), token: 7 },
        RvMsg::Lookup { code: "ABCD-EFGH".into() },
        RvMsg::WireHello { wire: SERVER_WIRE_VERSION, version: GameVersion::LOCAL },
        RvMsg::WireWelcome { wire: SERVER_WIRE_VERSION, server_version: GameVersion::LOCAL, known: true },
        RvMsg::RegisterV2 {
            code: "ABCD-EFGH".into(),
            token: 7,
            listen_port: 15000,
            local_addrs: vec![a4],
            host_name: "H".into(),
            map_id: "M".into(),
            version: GameVersion::LOCAL,
        },
        RvMsg::LookupV2 { code: "ABCD-EFGH".into(), version: GameVersion::LOCAL },
        RvMsg::Found { code: "ABCD-EFGH".into(), addrs: vec![a6], host_name: "Ash".into(), map_id: "SCMP_009".into() },
        RvMsg::ClientRelay { code: "ABCD-EFGH".into() },
        RvMsg::OpenTunnel { tunnel_id: 99, client_addr: a4 },
        RvMsg::HostTunnel { code: "ABCD-EFGH".into(), token: 7, tunnel_id: 99 },
        RvMsg::TunnelGo,
        RvMsg::RelayReady { host_addr: a6 },
        RvMsg::Error("no such code".into()),
        RvMsg::RegisterUdp { code: "ABCD-EFGH".into(), token: 7, udp_local_addrs: vec![a4] },
        RvMsg::UdpRegistered,
        RvMsg::ClientPunch { code: "ABCD-EFGH".into(), punch_token: 5, client_udp_addrs: vec![a4, a6] },
        RvMsg::HostPunch { punch_token: 5, client_udp_addrs: vec![a6] },
        RvMsg::PunchInfo { host_udp_addrs: vec![a4] },
        RvMsg::ReplayUpload { data: b"FARPL1\0\0replay".to_vec() },
        RvMsg::ReplayUploaded { code: "RPL-1234".into(), size: 14, content_hash: 0xdead },
        RvMsg::ReplayDownload { code: "RPL-1234".into() },
        RvMsg::ReplayData { code: "RPL-1234".into(), data: vec![1, 2, 3] },
        RvMsg::BcastOpen { delay_ms: 120_000, label: "SCMP_001".into(), handshake: vec![1, 2, 3] },
        RvMsg::BcastOpened { code: "ABCD-EFGH".into(), delay_ms: 5 },
        RvMsg::BcastBundle { turn: 77, data: vec![3; 40] },
        RvMsg::BcastEnd { turns: 900 },
        RvMsg::BcastWatch { code: "ABCD-EFGH".into() },
        RvMsg::BcastInfo {
            code: "ABCD-EFGH".into(),
            delay_ms: 1,
            released: 2,
            uploaded: 3,
            label: String::new(),
            handshake: vec![9],
        },
    ];
    v.extend(matchmaking::fuzz_samples().into_iter().map(RvMsg::Mm));
    v.extend(lobby_list::fuzz_samples().into_iter().map(RvMsg::Lobby));
    v.extend(mods_index::fuzz_samples().into_iter().map(RvMsg::Mods));
    v.extend(social::fuzz_samples().into_iter().map(RvMsg::Social));
    v.extend(broadcast::fuzz_samples().into_iter().map(RvMsg::Bc));
    v.extend(tournament_srv::fuzz_samples().into_iter().map(RvMsg::Tourney));
    v.extend(moderation::fuzz_samples().into_iter().map(RvMsg::Moderation));
    v.extend(relay_node::fuzz_samples().into_iter().map(RvMsg::Relay));
    v.extend(ops::fuzz_samples().into_iter().map(RvMsg::Ops));
    v.extend(slots::fuzz_samples().into_iter().map(RvMsg::Slots));
    v.extend(auth::fuzz_samples().into_iter().map(RvMsg::Auth));
    v
}

/// Client streams: each sample message as one frame, and register / lookup sequences.
fn session_seeds(msgs: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let frame = |m: &[u8]| {
        let mut f = (m.len() as u32).to_le_bytes().to_vec();
        f.extend_from_slice(m);
        f
    };
    let mut out: Vec<Vec<u8>> = msgs.iter().map(|m| frame(m)).collect();
    let mut reg = frame(&msgs[0]);
    reg.extend(frame(&encode_msg(&RvMsg::Ping)));
    reg.extend(frame(&encode_msg(&RvMsg::Unregister { code: "ABCD-EFGH".into(), token: 7 })));
    out.push(reg);
    out
}

struct FuzzServer {
    srv: RendezvousServer,
    addr: String,
    dir: PathBuf,
    cases: u64,
}

impl Drop for FuzzServer {
    fn drop(&mut self) {
        self.srv.shutdown();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

thread_local! {
    /// One live rendezvous server per fuzz thread (temp stores, removed with the thread).
    static FUZZ_SERVER: std::cell::RefCell<Option<FuzzServer>> = const { std::cell::RefCell::new(None) };
}

fn rendezvous_panics_since(mark: usize) -> Option<String> {
    let v = crate::fuzz::FOREIGN_PANICS.lock().ok()?;
    v.iter().skip(mark).find(|p| p.contains("rendezvous")).cloned()
}

/// Phase 95 stateful protocol fuzzing: the case is the byte stream of one client
/// connection to a live server (any number of frames). The server must neither panic in its
/// connection thread nor stop answering (checked every 64 cases with a lookup).
fn fuzz_server_session(d: &[u8]) -> crate::fuzz_net::Outcome {
    use crate::fuzz_net::Outcome;
    FUZZ_SERVER.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let dir = std::env::temp_dir().join(format!("farust_fuzz_rv_{}_{}", std::process::id(), generate_token()));
            let replays = ReplayStoreConfig { dir: dir.join("replays"), ..ReplayStoreConfig::default() };
            let mm = MatchmakingConfig {
                ratings_dir: dir.join("ratings"),
                setup_timeout: Duration::from_millis(500),
                report_timeout: Duration::from_millis(500),
                ..MatchmakingConfig::default()
            };
            let mods = ModStoreConfig { dir: dir.join("mods"), ..ModStoreConfig::default() };
            let Ok(srv) = RendezvousServer::bind_full("127.0.0.1:0", replays, mm, mods) else {
                return Outcome::Rejected;
            };
            let addr = srv.local_addr().to_string();
            *slot = Some(FuzzServer { srv, addr, dir, cases: 0 });
        }
        let fs = slot.as_mut().expect("server");
        let mark = crate::fuzz::FOREIGN_PANICS.lock().map(|v| v.len()).unwrap_or(0);
        let Ok(mut s) = TcpStream::connect(&fs.addr) else { return Outcome::Rejected };
        let _ = s.set_write_timeout(Some(Duration::from_millis(500)));
        let _ = s.set_read_timeout(Some(Duration::from_millis(25)));
        let _ = s.write_all(d);
        let _ = s.shutdown(Shutdown::Write);
        let mut buf = [0u8; 4096];
        let mut got = 0usize;
        let t0 = Instant::now();
        while let Ok(n) = s.read(&mut buf) {
            if n == 0 || t0.elapsed() > Duration::from_millis(100) {
                break;
            }
            got += n;
        }
        drop(s);
        if let Some(p) = rendezvous_panics_since(mark) {
            panic!("rendezvous server thread panicked: {p}");
        }
        fs.cases += 1;
        if fs.cases.is_multiple_of(64) {
            let alive = TcpStream::connect(&fs.addr).map_err(|e| e.to_string()).and_then(|mut c| {
                let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                send_msg(&mut c, &RvMsg::Lookup { code: "ZZZZ-ZZZZ".into() })?;
                recv_msg(&mut c)
            });
            assert!(alive.is_ok(), "rendezvous server stopped answering: {alive:?}");
        }
        if got > 0 { Outcome::Accepted } else { Outcome::Rejected }
    })
}

/// Rendezvous messages of every id, the frame reader, cached player profiles, and live
/// server sessions.
pub(crate) fn fuzz_targets() -> Vec<crate::fuzz_net::Target> {
    use crate::fuzz_net::{Outcome, Target};
    let msgs: Vec<Vec<u8>> = fuzz_samples().iter().map(encode_msg).collect();
    let mut frames = Vec::new();
    for m in msgs.iter().take(6) {
        let mut f = (m.len() as u32).to_le_bytes().to_vec();
        f.extend_from_slice(m);
        frames.push(f);
    }
    let profiles: Vec<Vec<u8>> = matchmaking::fuzz_samples()
        .into_iter()
        .filter_map(|m| match m {
            matchmaking::MmMsg::Profile(p) => Some(profile_to_bytes(&p)),
            _ => None,
        })
        .collect();
    vec![
        Target::new("rv.msg", msgs.clone(), |d| Outcome::encoded(decode_msg(d), encode_msg)),
        Target::new("rv.frame", frames, |d| {
            let mut r = d;
            let mut n = 0;
            while let Ok(f) = rv_read_frame_from(&mut r) {
                n += 1;
                if decode_msg(&f).is_err() {
                    break;
                }
            }
            if n > 0 { Outcome::Accepted } else { Outcome::Rejected }
        }),
        Target::new("rv.profile", profiles, |d| Outcome::encoded(profile_from_bytes(d), profile_to_bytes)),
        Target::new("rv.server", session_seeds(&msgs), fuzz_server_session).seeds_may_be_rejected(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 95: the fuzz corpus holds every message id the protocol defines (1–66,
    /// Phase 107's 70–77, Phase 108's 80–86, Phase 110's 90–94 and Phase 113's 95–106; 67–69,
    /// 78–79 and 87–89 are reserved), so
    /// `farust fuzz-net --decoder rv.msg` mutates real encodings of all of them.
    #[test]
    fn fuzz_corpus_covers_every_message_id() {
        let ids: std::collections::BTreeSet<u8> = fuzz_samples().iter().map(|m| encode_msg(m)[2]).collect();
        let mut want: std::collections::BTreeSet<u8> = (1..=social::MSG_PARTY_QUEUE_JOIN).collect();
        want.extend(broadcast::MSG_BC_OPEN..=broadcast::MSG_BC_POLICY_SET);
        want.extend(80..=86);
        want.extend(moderation::MSG_MOD_REQUEST..=moderation::MSG_ADMIN_REPLY);
        // Phase 113: relay nodes / v2 relay requests (95–104) and server info (105–106).
        want.extend(relay_node::MSG_RELAY_HELLO..=relay_node::MSG_HOST_TUNNEL_V2);
        want.extend(ops::MSG_SERVER_INFO_QUERY..=ops::MSG_SERVER_INFO);
        // Launcher phase 6b: dedicated server slots (123–128).
        want.extend(slots::MSG_SLOT_HELLO..=slots::MSG_SLOT_ASSIGNED);
        // Launcher phase 4b: authenticated key handshake (129–134).
        want.extend(auth::MSG_AUTH_HELLO..=auth::MSG_AUTH_OK);
        // Phase 276: wire negotiation, versioned rooms / lobbies / queue (107–115).
        want.extend(MSG_WIRE_HELLO..=lobby_list::MSG_LOBBY_LIST_V2);
        // SEB-40: ranked transport wish (V4 queue join + v2 matched, 116–117).
        want.extend(matchmaking::MSG_QUEUE_JOIN_V4..=matchmaking::MSG_MATCHED_V2);
        // SEB-44: mod yank / unyank / delete / transfer + ack (118–122).
        want.extend(mods_index::MSG_MOD_YANK..=mods_index::MSG_MOD_MANAGED);
        assert_eq!(ids, want);
        for m in fuzz_samples() {
            assert_eq!(decode_msg(&encode_msg(&m)).unwrap(), m);
        }
    }
    use crate::net::{read_frame as tcp_read_frame, write_frame as tcp_write_frame};

    #[test]
    fn code_codec_validates_and_normalizes() {
        let code = generate_code();
        assert_eq!(code.len(), 9);
        assert_eq!(code.as_bytes()[4], b'-');
        assert!(looks_like_code(&code));

        let squeezed = code.replace('-', "").to_ascii_lowercase();
        assert_eq!(normalize_code(&format!("  {squeezed}  ")).as_deref(), Some(code.as_str()));
        // Ambiguous characters (0, O, 1, I) and host:port strings are rejected.
        assert_eq!(normalize_code("ABCD-0000"), None);
        assert_eq!(normalize_code("ABCD-IIII"), None);
        assert_eq!(normalize_code("ABC"), None);
        assert!(!looks_like_code("127.0.0.1:15000"));
        assert!(!looks_like_code("host:1234"));
    }

    /// SEB-138 (D6): with a rendezvous in use the client relays through the server by default
    /// and never opens a connection to the host's own listener; `PathPref::Direct` is the
    /// explicit LAN / owner choice that still does.
    #[test]
    fn rendezvous_mode_relays_by_default_and_makes_no_direct_connection() {
        assert_eq!(default_path_pref(), PathPref::Relay, "FARUST_DIRECT must be unset for this test");
        let rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let host_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        host_listener.set_nonblocking(true).unwrap();
        let host_bound = host_listener.local_addr().unwrap();
        let (tunnel_tx, tunnel_rx) = mpsc::channel();
        let reg = HostRegistration::register(
            &rv_addr,
            host_bound,
            "HostRelay",
            "SCMP_001",
            Duration::from_secs(2),
            Box::new(move |s, a| {
                let _ = tunnel_tx.send((s, a));
            }),
        )
        .unwrap();
        let code = reg.code.clone();

        // The default path (force_relay = false) goes through the relay tunnel.
        let (mut cs, via) = connect_via_code(&rv_addr, &code, false, Duration::from_millis(500)).unwrap();
        assert!(via.is_relayed(), "default path must be the relay, got {via:?}");
        let (mut hs, _) = tunnel_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        tcp_write_frame(&mut cs, b"game-frame").unwrap();
        assert_eq!(tcp_read_frame(&mut hs).unwrap(), b"game-frame");

        // The same for the UDP-capable entry point: no hole punch, no host address.
        let (stream, via_udp) = connect_via_code_udp(
            &rv_addr,
            &code,
            false,
            NetemConfig::default(),
            Duration::from_secs(1),
            Duration::from_millis(500),
        )
        .unwrap();
        assert!(via_udp.is_relayed(), "UDP entry point must relay by default, got {via_udp:?}");
        assert!(matches!(stream, RendezvousStream::Tcp(_)));
        let _second = tunnel_rx.recv_timeout(Duration::from_secs(2)).unwrap();

        // Nothing ever reached the host's own address.
        assert!(
            matches!(host_listener.accept(), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "a client connected to the host directly in rendezvous mode"
        );

        // Direct mode is still there for LAN / explicit choice.
        host_listener.set_nonblocking(false).unwrap();
        let (_cd, via_d) = connect_via_code_pref(&rv_addr, &code, PathPref::Direct, Duration::from_secs(1)).unwrap();
        assert!(!via_d.is_relayed());
        let _ = host_listener.accept().unwrap();
        drop(reg);
    }

    fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ok() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Starts a server on `addr`, which a server that just ended may still hold for a moment.
    fn server_again(addr: &str) -> RendezvousServer {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match RendezvousServer::bind(addr) {
                Ok(s) => return s,
                Err(e) if Instant::now() > deadline => panic!("cannot bind {addr} again: {e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// Issue #58: the server restarts under a waiting host. The host reports the outage,
    /// registers the same code again, and a client joins with it.
    #[test]
    fn a_host_keeps_its_code_over_a_server_restart() {
        let mut rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (tunnel_tx, tunnel_rx) = mpsc::channel();
        let mut reg = HostRegistration::register(
            &rv_addr,
            listener.local_addr().unwrap(),
            "Ash",
            "SCMP_001",
            Duration::from_secs(2),
            Box::new(move |s, a| {
                let _ = tunnel_tx.send((s, a));
            }),
        )
        .unwrap();
        let code = reg.code.clone();
        assert!(reg.online());
        assert_eq!(reg.registrations(), 1);

        rv.shutdown();
        drop(rv);
        wait_for("the outage is reported", || !reg.online());

        let rv = server_again(&rv_addr);
        wait_for("the code is back", || reg.online());
        assert_eq!(reg.registrations(), 2);
        assert_eq!(reg.code, code);
        let (mut cs, via) = connect_via_code(&rv_addr, &code, true, Duration::from_millis(500)).unwrap();
        assert!(via.is_relayed());
        let (mut hs, _) = tunnel_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        tcp_write_frame(&mut cs, b"after the restart").unwrap();
        assert_eq!(tcp_read_frame(&mut hs).unwrap(), b"after the restart");

        // Closing still withdraws the code.
        reg.close();
        wait_for("the code is gone", || {
            connect_via_code(&rv_addr, &code, true, Duration::from_millis(500))
                .is_err_and(|e| e.contains("unknown or expired"))
        });
        drop(rv);
    }

    /// Issue #58: closing a lobby whose server is away does not wait for the server, and the
    /// code does not come back later.
    #[test]
    fn closing_an_offline_host_is_quick_and_final() {
        let mut rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let bound: SocketAddr = "127.0.0.1:4000".parse().unwrap();
        let mut reg =
            HostRegistration::register(&rv_addr, bound, "Ash", "M", Duration::from_secs(2), Box::new(|_, _| {}))
                .unwrap();
        let code = reg.code.clone();
        rv.shutdown();
        drop(rv);
        wait_for("the outage is reported", || !reg.online());
        let t = Instant::now();
        reg.close();
        assert!(t.elapsed() < Duration::from_millis(500), "close took {:?}", t.elapsed());
        let _rv = server_again(&rv_addr);
        std::thread::sleep(Duration::from_millis(2500));
        let e = connect_via_code(&rv_addr, &code, true, Duration::from_millis(500)).unwrap_err();
        assert!(e.contains("unknown or expired"), "{e}");
    }

    /// Issue #58: after a network drop the server may still believe in the old connection. The
    /// host that knows the token takes its code over at once and keeps the listing; the end of
    /// the old connection does not remove the new room, and another host cannot take the code.
    #[test]
    fn a_reconnecting_host_takes_its_code_over() {
        let rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let request = |token| RegisterRequest {
            rendezvous: rv_addr.clone(),
            bound: "127.0.0.1:4000".parse().unwrap(),
            host_name: "Ash".into(),
            map_id: "M".into(),
            token,
            version: GameVersion::LOCAL,
            connect_timeout: Duration::from_secs(2),
            on_tunnel: Arc::new(|_, _| {}),
            udp: None,
        };
        let code = generate_code();
        let ours = request(7);
        let Ok((mut old, ..)) = ours.register(&code) else { panic!("first registration") };
        assert!(matches!(request(8).register(&code), Err(RegisterError::Refused(e)) if e.contains("already in use")));
        let Ok((_new, ..)) = ours.register(&code) else { panic!("the same host is let in again") };
        // The server ends the old connection, and with it the old handler.
        old.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert!(recv_msg(&mut old).is_err_and(|e| !e.contains("TimedOut") && !e.contains("WouldBlock")));
        std::thread::sleep(Duration::from_millis(200));
        let rooms = rv.state.rooms.lock().unwrap();
        assert_eq!(rooms.get(&code).map(|r| r.token), Some(7), "the new room survives the old connection");
    }

    #[test]
    fn rendezvous_direct_relay_and_expiry() {
        let rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();

        // Unknown code errors cleanly.
        let err = connect_via_code(&rv_addr, "ABCD-2345", false, Duration::from_millis(300)).unwrap_err();
        assert!(err.contains("unknown or expired"), "{err}");

        let host_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host_bound = host_listener.local_addr().unwrap();
        let (tunnel_tx, tunnel_rx) = mpsc::channel();
        let mut reg = HostRegistration::register(
            &rv_addr,
            host_bound,
            "HostOne",
            "SCMP_001",
            Duration::from_secs(2),
            Box::new(move |s, a| {
                let _ = tunnel_tx.send((s, a));
            }),
        )
        .unwrap();
        let code = reg.code.clone();

        // 1. Direct path connects directly to host_listener.
        let (mut cs_direct, via) =
            connect_via_code_pref(&rv_addr, &code.to_ascii_lowercase(), PathPref::Direct, Duration::from_secs(1))
                .unwrap();
        assert!(!via.is_relayed());
        let (mut hs_direct, _) = host_listener.accept().unwrap();
        tcp_write_frame(&mut cs_direct, b"ping-direct").unwrap();
        assert_eq!(tcp_read_frame(&mut hs_direct).unwrap(), b"ping-direct");

        // 2. Forced-relay path splices frames cleanly in both directions through the server.
        let (mut cs_relay, via_r) = connect_via_code(&rv_addr, &code, true, Duration::from_millis(200)).unwrap();
        assert!(via_r.is_relayed());
        let (mut hs_relay, _) = tunnel_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        tcp_write_frame(&mut cs_relay, b"ping-relay").unwrap();
        assert_eq!(tcp_read_frame(&mut hs_relay).unwrap(), b"ping-relay");
        tcp_write_frame(&mut hs_relay, b"pong-relay").unwrap();
        assert_eq!(tcp_read_frame(&mut cs_relay).unwrap(), b"pong-relay");

        // 3. Dropping/closing the registration immediately expires the code.
        reg.close();
        // The server drops the room when it sees the control stream close; under load a
        // join can arrive first and is then refused with "host control connection lost".
        let deadline = Instant::now() + Duration::from_secs(5);
        let gone = loop {
            let e = connect_via_code(&rv_addr, &code, true, Duration::from_millis(200)).unwrap_err();
            if e.contains("unknown or expired") || Instant::now() >= deadline {
                break e;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(gone.contains("unknown or expired"), "{gone}");
    }

    /// Phase 64: the host's control stream (400 ms read timeout) must survive idle periods for
    /// the whole match — an idle timeout is reported as `TimedOut` and a frame split across
    /// timeouts is read whole — so relay tunnels still reach the host long after registration.
    #[test]
    fn control_stream_idle_timeouts_keep_the_registration_alive() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut w = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (mut r, _) = l.accept().unwrap();
        r.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let idle = recv_msg(&mut r).unwrap_err();
        assert!(idle.contains("TimedOut"), "{idle}");
        let mut frame = Vec::new();
        let payload = encode_msg(&RvMsg::Lookup { code: "ABCD-2345".into() });
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(&payload);
        w.write_all(&frame[..3]).unwrap();
        let writer = std::thread::spawn(move || {
            // Network delay mid-frame: the reader times out several times meanwhile.
            std::thread::sleep(Duration::from_millis(100));
            w.write_all(&frame[3..]).unwrap();
            w
        });
        assert!(matches!(recv_msg(&mut r).unwrap(), RvMsg::Lookup { code } if code == "ABCD-2345"));
        drop(writer.join().unwrap());
        assert!(recv_msg(&mut r).unwrap_err().contains("connection closed"));
        // Phase 177: a reset between frames (what Windows reports instead of EOF) is the same
        // end of stream; a reset inside a frame stays a cut frame.
        struct Reset(Vec<u8>);
        impl Read for Reset {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Err(io::Error::from(io::ErrorKind::ConnectionReset));
                }
                let n = buf.len().min(self.0.len());
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0.drain(..n);
                Ok(n)
            }
        }
        let e = rv_read_frame_from(&mut Reset(Vec::new())).unwrap_err();
        assert!(e.contains("connection closed"), "{e}");
        let e = rv_read_frame_from(&mut Reset(vec![9, 0, 0, 0, 1])).unwrap_err();
        assert!(!e.contains("connection closed"), "{e}");

        let rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let (tunnel_tx, tunnel_rx) = mpsc::channel();
        let reg = HostRegistration::register(
            &rv_addr,
            "127.0.0.1:9".parse().unwrap(),
            "IdleHost",
            "SCMP_001",
            Duration::from_secs(2),
            Box::new(move |s, a| {
                let _ = tunnel_tx.send((s, a));
            }),
        )
        .unwrap();
        // The condition under test: the control stream idles past its 400 ms read timeout.
        std::thread::sleep(Duration::from_millis(1200));
        let (mut cs, via) = connect_via_code(&rv_addr, &reg.code, true, Duration::from_millis(200)).unwrap();
        assert!(via.is_relayed());
        let (mut hs, _) = tunnel_rx.recv_timeout(Duration::from_secs(5)).expect("tunnel after an idle period");
        tcp_write_frame(&mut cs, b"still-here").unwrap();
        assert_eq!(tcp_read_frame(&mut hs).unwrap(), b"still-here");
    }

    #[test]
    fn rendezvous_udp_hole_punch_and_tcp_fallback() {
        let rv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();

        // 1. Host with UDP hole punching + TCP fallback.
        let host_tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let host_bound = host_tcp.local_addr().unwrap();
        let host_mux = UdpMux::bind("127.0.0.1:0", NetemConfig::default()).unwrap();
        host_mux.set_accepting(true);
        let (tunnel_tx, tunnel_rx) = mpsc::channel();
        let punch_mux = host_mux.clone();
        let mut reg = HostRegistration::register_with_udp(
            &rv_addr,
            host_bound,
            host_mux.clone(),
            "UdpHost",
            "SCMP_001",
            Duration::from_secs(2),
            Box::new(move |s, a| {
                let _ = tunnel_tx.send((s, a));
            }),
            Box::new(move |token, targets| {
                let _ = punch_mux.start_punch(token, ROLE_HOST, targets, Duration::from_secs(3));
            }),
        )
        .unwrap();
        let code = reg.code.clone();

        // Client connects via UDP hole punching through the rendezvous server.
        let accept_mux = host_mux.clone();
        let accept_t = std::thread::spawn(move || {
            let mut ch = accept_mux.accept(Some(Duration::from_secs(5))).unwrap();
            assert_eq!(ch.read_frame().unwrap(), b"hello-over-punched-udp");
            ch.write_frame(b"reply-over-punched-udp").unwrap();
        });
        let (stream, via) = connect_via_code_udp_pref(
            &rv_addr,
            &code,
            PathPref::Direct,
            NetemConfig::default(),
            Duration::from_secs(3),
            Duration::from_millis(400),
        )
        .unwrap();
        assert!(via.is_udp(), "expected UdpPunched, got {via:?}");
        let mut ch = match stream {
            RendezvousStream::Udp(c) => c,
            RendezvousStream::Tcp(_) => panic!("expected UDP stream"),
        };
        ch.write_frame(b"hello-over-punched-udp").unwrap();
        assert_eq!(ch.read_frame().unwrap(), b"reply-over-punched-udp");
        accept_t.join().unwrap();

        // Forced relay falls back cleanly to TCP relay even on a UDP-registered host.
        let (stream_r, via_r) = connect_via_code_udp(
            &rv_addr,
            &code,
            true,
            NetemConfig::default(),
            Duration::from_secs(2),
            Duration::from_millis(200),
        )
        .unwrap();
        assert!(via_r.is_relayed(), "expected Relayed, got {via_r:?}");
        let mut cs_r = match stream_r {
            RendezvousStream::Tcp(s) => s,
            RendezvousStream::Udp(_) => panic!("expected TCP relay fallback"),
        };
        let (mut hs_r, _) = tunnel_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        tcp_write_frame(&mut cs_r, b"fallback-relay").unwrap();
        assert_eq!(tcp_read_frame(&mut hs_r).unwrap(), b"fallback-relay");
        reg.close();

        // 2. TCP-only host (no UDP registered): UDP client falls back to TCP direct seamlessly.
        let tcp_only = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp_bound = tcp_only.local_addr().unwrap();
        let mut reg_tcp = HostRegistration::register(
            &rv_addr,
            tcp_bound,
            "TcpOnlyHost",
            "SCMP_001",
            Duration::from_secs(2),
            Box::new(|_, _| {}),
        )
        .unwrap();
        let tcp_code = reg_tcp.code.clone();
        let (stream_fb, via_fb) = connect_via_code_udp_pref(
            &rv_addr,
            &tcp_code,
            PathPref::Direct,
            NetemConfig::default(),
            Duration::from_secs(2),
            Duration::from_secs(1),
        )
        .unwrap();
        assert_eq!(via_fb, ConnectVia::Direct(tcp_bound));
        let mut cs_fb = match stream_fb {
            RendezvousStream::Tcp(s) => s,
            RendezvousStream::Udp(_) => panic!("expected TCP direct fallback"),
        };
        let (mut hs_fb, _) = tcp_only.accept().unwrap();
        tcp_write_frame(&mut cs_fb, b"tcp-direct-fallback").unwrap();
        assert_eq!(tcp_read_frame(&mut hs_fb).unwrap(), b"tcp-direct-fallback");
        reg_tcp.close();
    }

    #[test]
    fn replay_upload_download_and_validation_over_loopback() {
        use crate::replay::ReplayRecorder;
        use crate::skirmish::ArmySetup;
        use std::sync::atomic::AtomicU64;

        static SEQ: AtomicU64 = AtomicU64::new(1);
        let base = std::env::temp_dir().join(format!(
            "farust_rv_replay_test_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let srv_dir = base.join("server");
        let vault_b = base.join("vault_b");
        let _ = fs::remove_dir_all(&base);

        // Configure tight limits to test both single-file cap and total quota cleanly.
        let setups = vec![
            ArmySetup { name: "UEF".into(), faction: 0, start: (1000, 1000), team: 0 },
            ArmySetup { name: "Cybran".into(), faction: 2, start: (9000, 9000), team: 1 },
        ];
        let rep1 = ReplayRecorder::new("SCMP_009", 11, setups.clone()).finish(300, 0xaaaa_bbbb);
        let bytes1 = rep1.to_bytes();
        let rep2 = ReplayRecorder::new("SCMP_001", 22, setups).finish(600, 0xcccc_dddd);
        let bytes2 = rep2.to_bytes();

        let rv = RendezvousServer::bind_with_replays(
            "127.0.0.1:0",
            ReplayStoreConfig {
                dir: srv_dir.clone(),
                max_replay_bytes: bytes1.len() + 256,
                max_total_bytes: (bytes1.len() + 64) as u64,
            },
        )
        .unwrap();
        let rv_addr = rv.local_addr().to_string();

        // 1. Valid upload returns a short code and deduplicates on second upload.
        let up1 = upload_replay(&rv_addr, &bytes1, Duration::from_secs(3)).unwrap();
        assert!(looks_like_code(&up1.code), "bad share code {}", up1.code);
        assert_eq!(up1.size, bytes1.len() as u64);
        let up1_dup = upload_replay(&rv_addr, &bytes1, Duration::from_secs(3)).unwrap();
        assert_eq!(up1_dup.code, up1.code);

        // 2. Download by code into another vault validates and reproduces exact bytes.
        let (saved_path, dl) =
            download_replay_into_vault(&rv_addr, &up1.code.to_ascii_lowercase(), &vault_b, Duration::from_secs(3))
                .unwrap();
        assert!(saved_path.is_file());
        assert_eq!(dl.bytes, bytes1);
        assert_eq!(dl.replay, rep1);

        // 3. Server rejects non-FARPL1 garbage even when sent directly over TCP.
        {
            let mut raw = TcpStream::connect(&rv_addr).unwrap();
            send_msg(&mut raw, &RvMsg::ReplayUpload { data: b"NOT_A_REPLAY_12345".to_vec() }).unwrap();
            let resp = recv_msg(&mut raw).unwrap();
            assert!(
                matches!(resp, RvMsg::Error(ref e) if e.contains("FARPL1")),
                "expected FARPL1 rejection, got {resp:?}"
            );
        }

        // 4. Server rejects truncated/corrupt FARPL1 payloads (parse check before storing).
        {
            let mut bad = REPLAY_MAGIC.to_vec();
            bad.extend_from_slice(&[6, 0, 0, 0, 255, 255, 255, 255]);
            let mut raw = TcpStream::connect(&rv_addr).unwrap();
            send_msg(&mut raw, &RvMsg::ReplayUpload { data: bad }).unwrap();
            let resp = recv_msg(&mut raw).unwrap();
            assert!(
                matches!(resp, RvMsg::Error(ref e) if e.contains("invalid replay")),
                "expected parse rejection, got {resp:?}"
            );
        }

        // 5. Server rejects uploads exceeding max_replay_bytes.
        {
            let mut oversized = bytes1.clone();
            oversized.resize(bytes1.len() + 512, 0);
            let mut raw = TcpStream::connect(&rv_addr).unwrap();
            send_msg(&mut raw, &RvMsg::ReplayUpload { data: oversized }).unwrap();
            let resp = recv_msg(&mut raw).unwrap();
            assert!(
                matches!(resp, RvMsg::Error(ref e) if e.contains("exceeds maximum")),
                "expected size cap rejection, got {resp:?}"
            );
        }

        // 6. Server rejects uploads exceeding total quota (rep2 won't fit alongside rep1).
        let quota_err = upload_replay(&rv_addr, &bytes2, Duration::from_secs(3)).unwrap_err();
        assert!(quota_err.contains("quota"), "{quota_err}");

        // 7. Unknown/traversal codes are rejected safely.
        assert!(download_replay(&rv_addr, "../etc/passwd", Duration::from_secs(2)).is_err());
        assert!(download_replay(&rv_addr, "ZZZZ-ZZZZ", Duration::from_secs(2)).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    fn limited_server(limits: ServerLimits) -> (RendezvousServer, PathBuf) {
        let dir = crate::platform::test_sandbox().join(format!("farust_limits_{}", generate_token()));
        let opts = ServerOptions { limits, lobbies_per_ip_per_min: Some(10_000), ..Default::default() };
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

    /// Phase 274: idle connections past the per-address cap are refused at
    /// accept, and real lookups keep working while the flood is held.
    #[test]
    fn connection_cap_refuses_idle_flood_and_real_lookups_still_work() {
        let limits = ServerLimits { max_connections: 8, max_per_ip: 4, ..Default::default() };
        let (srv, dir) = limited_server(limits);
        let addr = srv.local_addr();
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(TcpStream::connect(addr).unwrap());
        }
        // Past the per-address cap the server drops new connections at once.
        let mut extra = TcpStream::connect(addr).unwrap();
        extra.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut buf = [0u8; 1];
        assert!(extra.read(&mut buf).is_err() || buf[0] == 0, "over-cap connection should be closed");
        assert!(srv.state.ops.connections_refused.load(Ordering::Relaxed) >= 1);
        drop(extra);
        // A lookup from the same address is refused too while the cap is
        // full, but after the flood drains the server answers again.
        drop(held);
        std::thread::sleep(Duration::from_millis(200));
        let (info, _) = query_server_info(&addr.to_string(), Duration::from_secs(2)).unwrap();
        assert_eq!(info.build, env!("CARGO_PKG_VERSION"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Phase 274: every message class has a per-address rate limit; a flood
    /// of lookups is refused with a clear error and counted.
    #[test]
    fn lookup_flood_is_rate_limited_per_address() {
        let (srv, dir) = limited_server(ServerLimits::default());
        let addr = srv.local_addr().to_string();
        let lookup = || {
            let mut s = TcpStream::connect(srv.local_addr()).unwrap();
            send_msg(&mut s, &RvMsg::Lookup { code: "ABCD-2345".into() }).unwrap();
            match recv_msg(&mut s) {
                Ok(RvMsg::Error(e)) => e,
                other => panic!("a lookup of an unknown code is an error: {other:?}"),
            }
        };
        assert!(!lookup().contains(moderation::RATE_LIMITED), "the first lookup is answered");
        // The rest of the flood is counted directly: over a slow runner's sockets 1200 lookups
        // take longer than the one-minute window and never reach the limit.
        let max = moderation::Action::Lookup.limit().0;
        for _ in 1..max {
            srv.state.moderation.limit(moderation::Action::Lookup, "ip:127.0.0.1").unwrap();
        }
        let limited = lookup();
        assert!(limited.contains(moderation::RATE_LIMITED) && limited.contains("invite lookups"), "{limited}");
        assert!(srv.state.ops.rate_limited.load(Ordering::Relaxed) >= 1);
        // One fresh server-info query still works after the flood stops.
        assert!(query_server_info(&addr, Duration::from_secs(2)).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Phase 274: a dead first address no longer costs a full timeout.
    #[test]
    fn happy_eyeballs_skips_a_dead_first_address() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let live = listener.local_addr().unwrap();
        let dead: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let t0 = Instant::now();
        let (s, sa) = connect_any_happy(&[dead, live], Duration::from_secs(4)).unwrap();
        assert_eq!(sa, live);
        // Functional bound: well under the 4 s a dead first address used to cost. The 300 ms
        // figure is a wall-clock budget (loaded CI runners stall for longer than that).
        let took = t0.elapsed();
        assert!(took < Duration::from_secs(2), "took {took:?}");
        crate::test_support::wall_clock_budget(took < Duration::from_millis(300), || format!("took {took:?}"));
        drop(s);
        // All-dead still fails, with the last error.
        assert!(connect_any_happy(&[dead, dead], Duration::from_millis(500)).is_err());
    }

    /// Phase 274: tunnel byte accounting ends an over-budget splice.
    #[test]
    fn splice_limited_counts_bytes_and_idle_ends_a_silent_tunnel() {
        let pair = || {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            let (b, _) = l.accept().unwrap();
            (a, b)
        };
        let (x1, mut x2) = pair();
        let (y1, _y2) = pair();
        let bytes = AtomicU64::new(0);
        let t = std::thread::spawn(move || relay_node::splice_limited(x1, y1, &bytes, Duration::from_secs(5), 10));
        x2.write_all(b"0123456789ABCDEF").unwrap();
        let limited = t.join().unwrap();
        assert!(limited, "byte budget should end the tunnel");
    }
}

#[cfg(test)]
mod phase276_tests {
    use super::*;
    use crate::lobby_ii::{LobbyFilter, LobbyListing};

    fn listing(host: &str) -> LobbyListing {
        LobbyListing {
            host_name: host.into(),
            map_id: "SCMP_015".into(),
            map_name: "Map".into(),
            mode: "1v1".into(),
            players: 1,
            max_players: 2,
            free: 1,
            ..Default::default()
        }
    }

    #[test]
    fn default_server_list_and_explicit_setting() {
        assert_eq!(DEFAULT_SERVER_ADDRS, ["play.frontierrift.eu:15050", "127.0.0.1:15050"]);
        assert_eq!(resolve_server_addrs(""), DEFAULT_SERVER_ADDRS);
        assert_eq!(resolve_server_addrs("127.0.0.1:15050"), DEFAULT_SERVER_ADDRS, "the pre-276 untouched default");
        assert_eq!(
            resolve_server_addrs("10.0.0.5:15050"),
            vec!["10.0.0.5:15050".to_string()],
            "an explicit setting wins"
        );
        assert!(!GameVersion { rules: 43, protocol: 34 }.known_by_server());
        assert!(GameVersion::LOCAL.known_by_server());
    }

    #[test]
    fn wire_negotiation_reports_unknown_version_but_still_answers() {
        let srv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv = srv.local_addr().to_string();
        let mine = GameVersion::LOCAL;
        let c = query_server_compat(&rv, mine, Duration::from_secs(2)).unwrap();
        assert!(c.reachable && c.wire_ok && !c.legacy_server && c.known_for_my_version, "{c:?}");
        assert!(c.summary(mine).contains("ranked and replays available"), "{}", c.summary(mine));
        let other = GameVersion { rules: 43, protocol: 34 };
        let c2 = query_server_compat(&rv, other, Duration::from_secs(2)).unwrap();
        assert!(c2.wire_ok && !c2.known_for_my_version, "{c2:?}");
        assert!(c2.summary(other).contains("unranked play available"), "{}", c2.summary(other));
        let (found, compat) = first_reachable_server(&["127.0.0.1:1", &rv], mine, Duration::from_millis(500)).unwrap();
        assert_eq!(found, rv);
        assert!(compat.wire_ok);
    }

    #[test]
    fn replay_of_an_unknown_rules_version_is_refused_with_the_reason() {
        use crate::replay::ReplayRecorder;
        use crate::skirmish::ArmySetup;
        let dir = crate::platform::test_sandbox().join(format!("farust_rv276_{}", generate_token()));
        let srv = RendezvousServer::bind_with_replays(
            "127.0.0.1:0",
            ReplayStoreConfig { dir: dir.clone(), ..Default::default() },
        )
        .unwrap();
        let rv = srv.local_addr().to_string();
        let setups = vec![
            ArmySetup { name: "UEF".into(), faction: 0, start: (1000, 1000), team: 0 },
            ArmySetup { name: "Cybran".into(), faction: 2, start: (9000, 9000), team: 1 },
        ];
        let mut rep = ReplayRecorder::new("SCMP_009", 11, setups).finish(300, 0xaaaa);
        let good = rep.to_bytes();
        upload_replay(&rv, &good, Duration::from_secs(3)).expect("a replay of the server's rules still stores");
        rep.header.rules = 43;
        let old = rep.to_bytes();
        let e = upload_replay(&rv, &old, Duration::from_secs(3)).unwrap_err();
        assert!(e.contains("rules v43") && e.contains("not stored"), "{e}");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Two game versions use one server at once: the lobby list and the
    /// invite-code lookup keep them apart, in plain words, and each version
    /// still finds its own.
    #[test]
    fn two_versions_share_one_server_without_meeting() {
        let srv = RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv = srv.local_addr().to_string();
        let other = GameVersion { rules: 43, protocol: 34 };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let bound = listener.local_addr().unwrap();
        let mut old = HostRegistration::register_versioned(
            &rv,
            bound,
            "OldHost",
            "M",
            Duration::from_secs(2),
            Box::new(|_, _| {}),
            other,
        )
        .unwrap();
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let bound2 = listener2.local_addr().unwrap();
        let mut new =
            HostRegistration::register(&rv, bound2, "NewHost", "M", Duration::from_secs(2), Box::new(|_, _| {}))
                .unwrap();
        old.listing_handle().publish_versioned(&listing("OldHost"), other).unwrap();
        new.listing_handle().publish(&listing("NewHost")).unwrap();
        let names = |v| {
            query_lobbies_versioned(&rv, &LobbyFilter::default(), 50, v)
                .unwrap()
                .into_iter()
                .map(|l| l.host_name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(other), vec!["OldHost".to_string()]);
        assert_eq!(names(GameVersion::LOCAL), vec!["NewHost".to_string()]);
        let shown = query_lobbies_versioned(&rv, &LobbyFilter::default(), 50, other).unwrap();
        assert_eq!((shown[0].rules, shown[0].protocol), (43, 34), "the listing carries its version");
        // The other version's invite code is refused in plain words, not found.
        let (mut s, _) = connect_with_timeout(&rv, Duration::from_secs(2)).unwrap();
        send_msg(&mut s, &RvMsg::LookupV2 { code: old.code.clone(), version: GameVersion::LOCAL }).unwrap();
        match recv_msg(&mut s).unwrap() {
            RvMsg::Error(e) => {
                assert!(e.contains("rules v43") && e.contains("cannot meet"), "{e}");
            }
            other_msg => panic!("expected a version refusal, got {other_msg:?}"),
        }
        // Its own version resolves it (direct connect to the bound listener).
        let (_stream, via) =
            connect_via_code_pref(&rv, &new.code, PathPref::Direct, Duration::from_millis(500)).unwrap();
        assert!(!via.is_relayed());
        old.close();
        new.close();
    }
}
