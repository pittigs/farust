//! Phase 86: Steamworks — everything that does not need the Steam SDK.
//!
//! farust is GPL-3.0-or-later and the Steamworks SDK (`libsteam_api`) is proprietary, so the
//! SDK binding lives behind the optional cargo feature `steam` (`src/steam_client.rs`, off
//! by default). This module is always compiled and unit-tested without Steam:
//!
//! - **App ID** ([`DEFAULT_APP_ID`] = 480, Valve's public *Spacewar* test app; settings key
//!   `steam_app_id`, `FARUST_STEAM_APP_ID`; `0` = Steam off).
//! - **Lobby metadata** ([`lobby_data`] / [`parse_lobby`]): 480 is shared by every developer
//!   testing on it, so a Steam lobby only counts as a farust lobby when it carries
//!   `farust_game = farust` *and* this build's `farust_proto` (= [`PROTOCOL_VERSION`]); the
//!   list request filters on both server-side and [`parse_lobby`] checks again.
//! - **Connect strings** ([`connect_string`] / [`parse_connect_string`]): `+connect_lobby
//!   <lobby id>` (rich presence "Join game", invites, launch argument).
//! - **Rich presence** ([`presence_keys`]): menu / lobby / match status strings.
//! - **Steam Datagram Relay tunnel** ([`Tunnel`], [`TunnelHub`]): the Steam lobby is only the
//!   discovery / invite layer. The farust lobby protocol (Phase 20/85: votes, balance, map and
//!   mod sync) and the lockstep turn stream run unchanged over TCP; on the host every
//!   accepted SDR connection (identity = SteamID) is bridged to the lobby's local TCP port,
//!   on a client a `127.0.0.1` listener bridges each local connection (the lobby, later
//!   rejoins) to the host's SteamID. The bytes are forwarded verbatim, so the wire, the
//!   handshake and the sim hashes are exactly those of a direct TCP game. The SDR side is
//!   abstracted by [`SdrBackend`] / [`SdrLink`] (a mock pair in the tests, Steam networking
//!   sockets in `steam_client`).
//! - **Facade** ([`SteamApi`], [`global`]): what the menu and the match call; `None` in builds
//!   without the feature or when Steam is not running.

// Most of the SDK-facing API (metadata keys, the tunnel hub, the facade) is used by
// `steam_client` only; default builds compile it for the tests and the menu stubs.
#![cfg_attr(not(feature = "steam"), allow(dead_code))]

use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::net::PROTOCOL_VERSION;

// ---------------------------------------------------------------------------
// App ID
// ---------------------------------------------------------------------------

/// Valve's public test App ID ("Spacewar"). Friends see a farust player as playing
/// *Spacewar*; fine for the user and friends, never for a store release.
pub const DEFAULT_APP_ID: u32 = 480;

/// `steam_app_id` / `FARUST_STEAM_APP_ID`: a decimal App ID, `0` / `off` = Steam disabled.
pub fn parse_app_id(v: &str) -> Result<u32, String> {
    let t = v.trim();
    if t.eq_ignore_ascii_case("off") || t.eq_ignore_ascii_case("none") {
        return Ok(0);
    }
    t.parse::<u32>().map_err(|_| format!("'{t}' is not a Steam App ID (a number, 0 = off)"))
}

/// Options row cycle: 480 → off → 480 (a custom id from the file or env cycles to 480).
pub fn next_app_id_choice(cur: u32) -> u32 {
    if cur == DEFAULT_APP_ID { 0 } else { DEFAULT_APP_ID }
}

/// One-line notes for the shared test app (status line, `farust steam-status`).
pub fn app_id_note(app_id: u32) -> &'static str {
    match app_id {
        0 => "Steam is off (steam_app_id = 0)",
        DEFAULT_APP_ID => "App ID 480 (Valve's Spacewar test app: friends see 'Spacewar'; not for store releases)",
        _ => "custom App ID",
    }
}

// ---------------------------------------------------------------------------
// Lobby metadata
// ---------------------------------------------------------------------------

/// Steam P2P virtual port of the farust SDR listen socket.
pub const SDR_VIRTUAL_PORT: i32 = 86;
/// Most members of a farust Steam lobby (8 slots + observers).
pub const STEAM_LOBBY_MAX_MEMBERS: u32 = 16;

pub const KEY_GAME: &str = "farust_game";
pub const GAME_TAG: &str = "farust";
pub const KEY_PROTO: &str = "farust_proto";
pub const KEY_BUILD: &str = "farust_build";
pub const KEY_HOST: &str = "farust_host";
pub const KEY_PORT: &str = "farust_port";
pub const KEY_NAME: &str = "name";
pub const KEY_MAP: &str = "map";
pub const KEY_PLAYERS: &str = "players";
pub const KEY_MAX: &str = "max_players";
pub const KEY_MODE: &str = "mode";
pub const KEY_PASSWORD: &str = "password";
pub const KEY_STATE: &str = "state";

const MAX_TEXT: usize = 64;

fn clip(s: &str, n: usize) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(n).collect();
    t.trim().to_string()
}

/// What a farust host advertises in its Steam lobby.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LobbyMeta {
    pub name: String,
    pub map: String,
    pub players: u8,
    pub max_players: u8,
    pub mode: String,
    pub password: bool,
    pub playing: bool,
}

/// `(key, value)` pairs the host writes with `SetLobbyData` (host = its SteamID).
pub fn lobby_data(meta: &LobbyMeta, host_steam_id: u64) -> Vec<(&'static str, String)> {
    let b = |v: bool| if v { "1" } else { "0" }.to_string();
    vec![
        (KEY_GAME, GAME_TAG.to_string()),
        (KEY_PROTO, PROTOCOL_VERSION.to_string()),
        (KEY_BUILD, env!("CARGO_PKG_VERSION").to_string()),
        (KEY_HOST, host_steam_id.to_string()),
        (KEY_PORT, SDR_VIRTUAL_PORT.to_string()),
        (KEY_NAME, clip(&meta.name, MAX_TEXT)),
        (KEY_MAP, clip(&meta.map, MAX_TEXT)),
        (KEY_PLAYERS, meta.players.to_string()),
        (KEY_MAX, meta.max_players.to_string()),
        (KEY_MODE, clip(&meta.mode, MAX_TEXT)),
        (KEY_PASSWORD, b(meta.password)),
        (KEY_STATE, if meta.playing { "playing" } else { "lobby" }.to_string()),
    ]
}

/// A Steam lobby that passed the farust filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamLobbyInfo {
    pub lobby: u64,
    /// The host's SteamID (SDR identity).
    pub host: u64,
    pub build: String,
    pub meta: LobbyMeta,
}

impl SteamLobbyInfo {
    pub fn label(&self) -> String {
        let mut s = format!(
            "{} - {} ({}/{})",
            if self.meta.name.is_empty() { "farust lobby" } else { &self.meta.name },
            if self.meta.map.is_empty() { "?" } else { &self.meta.map },
            self.meta.players,
            self.meta.max_players
        );
        if self.meta.password {
            s.push_str(" [password]");
        }
        if self.meta.playing {
            s.push_str(" [in game]");
        }
        s
    }
}

/// Why a Steam lobby is not offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LobbyReject {
    /// No `farust_game = farust` (another game on the shared App ID).
    NotFarust,
    /// A farust lobby of another protocol version.
    Protocol(String),
    /// No usable host SteamID.
    NoHost,
}

impl std::fmt::Display for LobbyReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LobbyReject::NotFarust => write!(f, "not a farust lobby"),
            LobbyReject::Protocol(p) => {
                write!(f, "farust lobby of protocol {p} (this build speaks {PROTOCOL_VERSION}) - update both games")
            }
            LobbyReject::NoHost => write!(f, "the lobby has no host SteamID"),
        }
    }
}

/// Reads a lobby's metadata through `get` (`GetLobbyData`; missing = `None` or empty).
pub fn parse_lobby(lobby: u64, get: impl Fn(&str) -> Option<String>) -> Result<SteamLobbyInfo, LobbyReject> {
    let val = |k: &str| get(k).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    if val(KEY_GAME).as_deref() != Some(GAME_TAG) {
        return Err(LobbyReject::NotFarust);
    }
    let proto = val(KEY_PROTO).unwrap_or_default();
    if proto.parse::<u32>().ok() != Some(PROTOCOL_VERSION) {
        return Err(LobbyReject::Protocol(if proto.is_empty() { "?".into() } else { clip(&proto, 16) }));
    }
    let host = val(KEY_HOST).and_then(|h| h.parse::<u64>().ok()).filter(|h| *h != 0).ok_or(LobbyReject::NoHost)?;
    let num = |k: &str| val(k).and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
    Ok(SteamLobbyInfo {
        lobby,
        host,
        build: clip(&val(KEY_BUILD).unwrap_or_default(), 32),
        meta: LobbyMeta {
            name: clip(&val(KEY_NAME).unwrap_or_default(), MAX_TEXT),
            map: clip(&val(KEY_MAP).unwrap_or_default(), MAX_TEXT),
            players: num(KEY_PLAYERS),
            max_players: num(KEY_MAX),
            mode: clip(&val(KEY_MODE).unwrap_or_default(), MAX_TEXT),
            password: val(KEY_PASSWORD).as_deref() == Some("1"),
            playing: val(KEY_STATE).as_deref() == Some("playing"),
        },
    })
}

/// Keeps the farust lobbies of `lobbies` (`(id, metadata getter)`), joinable ones first
/// (open, not in game), then by name and id.
pub fn filter_lobbies<G: Fn(&str) -> Option<String>>(
    lobbies: impl IntoIterator<Item = (u64, G)>,
) -> Vec<SteamLobbyInfo> {
    let mut out: Vec<SteamLobbyInfo> = lobbies.into_iter().filter_map(|(id, get)| parse_lobby(id, get).ok()).collect();
    out.sort_by(|a, b| {
        let full =
            |l: &SteamLobbyInfo| l.meta.playing || (l.meta.max_players > 0 && l.meta.players >= l.meta.max_players);
        (full(a), a.meta.name.to_lowercase(), a.lobby).cmp(&(full(b), b.meta.name.to_lowercase(), b.lobby))
    });
    out.dedup_by_key(|l| l.lobby);
    out
}

// ---------------------------------------------------------------------------
// Connect strings
// ---------------------------------------------------------------------------

/// True for a 64-bit SteamID of a lobby: public-ish universe (1..=4), account type 8 (chat)
/// and the lobby instance flag.
pub fn is_lobby_steam_id(id: u64) -> bool {
    let universe = id >> 56;
    let account_type = (id >> 52) & 0xF;
    let instance = (id >> 32) & 0xF_FFFF;
    (1..=4).contains(&universe) && account_type == 8 && instance & 0x4_0000 != 0 && id & 0xFFFF_FFFF != 0
}

/// Rich presence `connect` value / invite connect string of a lobby.
pub fn connect_string(lobby: u64) -> String {
    format!("+connect_lobby {lobby}")
}

/// A Steam lobby id in `raw`: `+connect_lobby <id>`, `+connect_lobby=<id>`, a bare id, or a
/// `steam://joinlobby/<app>/<lobby>[/<friend>]` URL. Invite codes and `HOST:PORT` are not.
pub fn parse_connect_string(raw: &str) -> Option<u64> {
    let t = raw.trim();
    let body = if let Some(rest) = t.strip_prefix("steam://joinlobby/") {
        rest.split('/').nth(1)?
    } else if let Some(rest) = t.strip_prefix("+connect_lobby") {
        rest.trim_start_matches(['=', ' ', '\t'])
    } else {
        t
    };
    let id = body.split_whitespace().next()?.parse::<u64>().ok()?;
    is_lobby_steam_id(id).then_some(id)
}

// ---------------------------------------------------------------------------
// Rich presence
// ---------------------------------------------------------------------------

/// Where the player is, for Steam rich presence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    Menu,
    Lobby { map: String, players: u8, max_players: u8, lobby: Option<u64> },
    Match { mode: String, minutes: u32, players: u8, lobby: Option<u64> },
}

pub const RP_STATUS: &str = "status";
pub const RP_CONNECT: &str = "connect";
pub const RP_DISPLAY: &str = "steam_display";
pub const RP_GROUP: &str = "steam_player_group";
pub const RP_GROUP_SIZE: &str = "steam_player_group_size";
pub const RP_PROTO: &str = "farust_proto";
pub const RP_LOBBY: &str = "farust_lobby";
/// Substitution keys of the `steam_display` tokens (`packaging/steam/rich_presence.vdf`).
pub const RP_MAP: &str = "map";
pub const RP_PLAYERS: &str = "players";
pub const RP_MODE: &str = "mode";
pub const RP_MINUTES: &str = "minutes";

/// Rich presence `(key, value)`; `None` clears the key. `status` is plain text (shown by
/// "view game info"); `steam_display` localisation tokens are only set for a real App ID
/// (480's tokens belong to Spacewar). `connect` makes "Join game" in the friends list work
/// while the player is in a farust Steam lobby.
pub fn presence_keys(p: &Presence, app_id: u32) -> Vec<(&'static str, Option<String>)> {
    let own_tokens = app_id != DEFAULT_APP_ID && app_id != 0;
    let (status, token, lobby, group_size) = match p {
        Presence::Menu => ("In the main menu".to_string(), "#Status_Menu", None, None),
        Presence::Lobby { map, players, max_players, lobby } => (
            format!("In a lobby: {} ({players}/{max_players})", if map.is_empty() { "?" } else { map }),
            "#Status_Lobby",
            *lobby,
            Some(*players),
        ),
        Presence::Match { mode, minutes, lobby, players } => (
            format!("In a match: {} - {minutes} min", if mode.is_empty() { "skirmish" } else { mode }),
            "#Status_Match",
            *lobby,
            Some(*players),
        ),
    };
    let mut out: Vec<(&'static str, Option<String>)> = vec![
        (RP_STATUS, Some(clip(&status, 250))),
        (RP_PROTO, Some(PROTOCOL_VERSION.to_string())),
        (RP_LOBBY, lobby.map(|l| l.to_string())),
        (RP_CONNECT, lobby.map(connect_string)),
        (RP_GROUP, lobby.map(|l| l.to_string())),
        (RP_GROUP_SIZE, lobby.and(group_size).map(|n| n.max(1).to_string())),
    ];
    if own_tokens {
        out.push((RP_DISPLAY, Some(token.to_string())));
        let (map, players, mode, minutes) = match p {
            Presence::Menu => (None, None, None, None),
            Presence::Lobby { map, players, max_players, .. } => {
                (Some(clip(map, MAX_TEXT)), Some(format!("{players}/{max_players}")), None, None)
            }
            Presence::Match { mode, minutes, .. } => {
                (None, None, Some(clip(mode, MAX_TEXT)), Some(minutes.to_string()))
            }
        };
        out.extend([(RP_MAP, map), (RP_PLAYERS, players), (RP_MODE, mode), (RP_MINUTES, minutes)]);
    } else {
        out.push((RP_DISPLAY, None));
    }
    out
}

/// A friend's farust lobby from their rich presence (same protocol only): `(lobby, status)`.
pub fn friend_lobby(get: impl Fn(&str) -> Option<String>) -> Option<(u64, String)> {
    if get(RP_PROTO)?.trim().parse::<u32>().ok()? != PROTOCOL_VERSION {
        return None;
    }
    let lobby = get(RP_LOBBY)?.trim().parse::<u64>().ok().filter(|l| is_lobby_steam_id(*l))?;
    Some((lobby, clip(&get(RP_STATUS).unwrap_or_default(), 120)))
}

// ---------------------------------------------------------------------------
// SDR tunnel framing
// ---------------------------------------------------------------------------

pub const TUNNEL_MAGIC: [u8; 4] = *b"FRSD";
/// Version of the tunnel framing below (independent of the farust wire protocol).
pub const TUNNEL_VERSION: u16 = 1;
/// Largest TCP chunk per SDR message (Steam allows 512 KiB reliable messages).
pub const MAX_CHUNK: usize = 60 * 1024;

const TM_HELLO: u8 = 1;
const TM_WELCOME: u8 = 2;
const TM_REJECT: u8 = 3;
const TM_DATA: u8 = 4;
const TM_PING: u8 = 5;
const TM_PONG: u8 = 6;
const TM_CLOSE: u8 = 7;

/// One reliable SDR message of a farust tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelMsg {
    /// Client → host, first message: tunnel framing and farust protocol versions.
    Hello {
        tunnel: u16,
        protocol: u32,
    },
    /// Host → client: bridged to the lobby, TCP bytes may flow.
    Welcome {
        tunnel: u16,
    },
    Reject(String),
    /// TCP bytes, forwarded verbatim (≤ [`MAX_CHUNK`]).
    Data(Vec<u8>),
    /// Latency probe: the sender's own microsecond clock, echoed by `Pong`.
    Ping(u64),
    Pong(u64),
    Close(String),
}

pub fn encode_tunnel(m: &TunnelMsg) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    let text = |out: &mut Vec<u8>, s: &str| out.extend_from_slice(clip(s, 200).as_bytes());
    match m {
        TunnelMsg::Hello { tunnel, protocol } => {
            out.push(TM_HELLO);
            out.extend_from_slice(&TUNNEL_MAGIC);
            out.extend_from_slice(&tunnel.to_le_bytes());
            out.extend_from_slice(&protocol.to_le_bytes());
        }
        TunnelMsg::Welcome { tunnel } => {
            out.push(TM_WELCOME);
            out.extend_from_slice(&TUNNEL_MAGIC);
            out.extend_from_slice(&tunnel.to_le_bytes());
        }
        TunnelMsg::Reject(r) => {
            out.push(TM_REJECT);
            text(&mut out, r);
        }
        TunnelMsg::Data(d) => {
            out.reserve(d.len());
            out.push(TM_DATA);
            out.extend_from_slice(d);
        }
        TunnelMsg::Ping(t) => {
            out.push(TM_PING);
            out.extend_from_slice(&t.to_le_bytes());
        }
        TunnelMsg::Pong(t) => {
            out.push(TM_PONG);
            out.extend_from_slice(&t.to_le_bytes());
        }
        TunnelMsg::Close(r) => {
            out.push(TM_CLOSE);
            text(&mut out, r);
        }
    }
    out
}

pub fn decode_tunnel(d: &[u8]) -> Result<TunnelMsg, String> {
    let (&kind, rest) = d.split_first().ok_or("empty tunnel message")?;
    let exact = |n: usize| {
        if rest.len() == n { Ok(()) } else { Err(format!("tunnel message {kind}: {} bytes, want {n}", rest.len())) }
    };
    let magic = |r: &[u8]| {
        if r.get(..4) == Some(&TUNNEL_MAGIC[..]) { Ok(()) } else { Err("not a farust tunnel".to_string()) }
    };
    let u64_at = |r: &[u8]| u64::from_le_bytes(r[..8].try_into().expect("8 bytes"));
    let text = |r: &[u8]| {
        if r.len() > 200 {
            return Err("tunnel reason too long".to_string());
        }
        String::from_utf8(r.to_vec()).map_err(|_| "tunnel reason is not UTF-8".to_string())
    };
    Ok(match kind {
        TM_HELLO => {
            exact(10)?;
            magic(rest)?;
            TunnelMsg::Hello {
                tunnel: u16::from_le_bytes([rest[4], rest[5]]),
                protocol: u32::from_le_bytes([rest[6], rest[7], rest[8], rest[9]]),
            }
        }
        TM_WELCOME => {
            exact(6)?;
            magic(rest)?;
            TunnelMsg::Welcome { tunnel: u16::from_le_bytes([rest[4], rest[5]]) }
        }
        TM_REJECT => TunnelMsg::Reject(text(rest)?),
        TM_DATA => {
            if rest.is_empty() || rest.len() > MAX_CHUNK {
                return Err(format!("tunnel data chunk of {} bytes", rest.len()));
            }
            TunnelMsg::Data(rest.to_vec())
        }
        TM_PING => {
            exact(8)?;
            TunnelMsg::Ping(u64_at(rest))
        }
        TM_PONG => {
            exact(8)?;
            TunnelMsg::Pong(u64_at(rest))
        }
        TM_CLOSE => TunnelMsg::Close(text(rest)?),
        other => return Err(format!("unknown tunnel message {other}")),
    })
}

// ---------------------------------------------------------------------------
// SDR backend abstraction
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    Connecting,
    Connected,
    Closed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Sent,
    /// The send queue is full; retry later (back-pressure).
    Busy,
    Closed(String),
}

/// One reliable, ordered, message-based SDR connection (a Steam networking socket).
pub trait SdrLink {
    fn send(&mut self, msg: &[u8]) -> SendOutcome;
    /// Appends every received message to `out`; `Err` = the connection is gone.
    fn recv(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String>;
    fn state(&mut self) -> LinkState;
    /// The transport's own ping estimate (Steam's), if it has one.
    fn transport_ping_ms(&mut self) -> Option<u32> {
        None
    }
    fn close(&mut self, reason: &str);
}

/// Opens and accepts [`SdrLink`]s by SteamID.
pub trait SdrBackend {
    type Link: SdrLink;
    fn connect(&mut self, peer: u64) -> Result<Self::Link, String>;
    /// A connection a remote peer opened to our listen socket (`(their SteamID, link)`).
    fn accept(&mut self) -> Option<(u64, Self::Link)>;
}

/// Per-tunnel numbers for the UI and logs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LinkStats {
    pub peer: u64,
    pub host_side: bool,
    pub open: bool,
    /// Measured tunnel round trip (Ping/Pong over the SDR connection, smoothed).
    pub rtt_ms: Option<f64>,
    pub transport_ping_ms: Option<u32>,
    pub bytes_in: u64,
    pub bytes_out: u64,
}

fn clock_us() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_micros() as u64
}

const PING_EVERY: Duration = Duration::from_secs(1);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// Stop reading TCP while this many SDR messages wait for the send queue.
const MAX_QUEUED: usize = 64;
/// Stop draining SDR while this many bytes wait for the local TCP socket.
const MAX_TCP_BACKLOG: usize = 4 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Client: SDR connection being established.
    Connecting,
    /// Host: waiting for the client's `Hello`.
    AwaitHello,
    /// Client: `Hello` sent, waiting for `Welcome`.
    AwaitWelcome,
    Open,
    Closed,
}

/// One TCP ⇄ SDR bridge.
pub struct Tunnel<L: SdrLink> {
    link: L,
    tcp: Option<TcpStream>,
    /// Host side: the local lobby address the tunnel connects to after `Hello`.
    target: Option<SocketAddr>,
    phase: Phase,
    started: Instant,
    to_link: VecDeque<Vec<u8>>,
    to_tcp: Vec<u8>,
    last_ping: Option<Instant>,
    stats: LinkStats,
    /// Why the tunnel closed, when that is worth telling the player.
    pub error: Option<String>,
    rx: Vec<Vec<u8>>,
}

impl<L: SdrLink> Tunnel<L> {
    /// Client side: `local` is the farust client's connection to the local listener.
    pub fn client(link: L, local: TcpStream, peer: u64) -> Self {
        let _ = local.set_nodelay(true);
        let _ = local.set_nonblocking(true);
        Self::new(link, Some(local), None, peer, false, Phase::Connecting)
    }

    /// Host side: an accepted SDR connection that will be bridged to `target` (the lobby).
    pub fn host(link: L, target: SocketAddr, peer: u64) -> Self {
        Self::new(link, None, Some(target), peer, true, Phase::AwaitHello)
    }

    fn new(link: L, tcp: Option<TcpStream>, target: Option<SocketAddr>, peer: u64, host: bool, phase: Phase) -> Self {
        Self {
            link,
            tcp,
            target,
            phase,
            started: Instant::now(),
            to_link: VecDeque::new(),
            to_tcp: Vec::new(),
            last_ping: None,
            stats: LinkStats { peer, host_side: host, ..LinkStats::default() },
            error: None,
            rx: Vec::new(),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.phase == Phase::Closed
    }

    pub fn stats(&mut self) -> LinkStats {
        let mut s = self.stats.clone();
        s.open = self.phase == Phase::Open;
        s.transport_ping_ms = self.link.transport_ping_ms();
        s
    }

    fn queue(&mut self, m: &TunnelMsg) {
        self.to_link.push_back(encode_tunnel(m));
    }

    fn flush_link(&mut self) -> Result<(), String> {
        while let Some(front) = self.to_link.front() {
            match self.link.send(front) {
                SendOutcome::Sent => {
                    if front.first() == Some(&TM_DATA) {
                        self.stats.bytes_out += front.len() as u64 - 1;
                    }
                    self.to_link.pop_front();
                }
                SendOutcome::Busy => break,
                SendOutcome::Closed(r) => return Err(r),
            }
        }
        Ok(())
    }

    fn flush_tcp(&mut self) -> Result<(), String> {
        let Some(tcp) = self.tcp.as_mut() else { return Ok(()) };
        let mut done = 0;
        while done < self.to_tcp.len() {
            match tcp.write(&self.to_tcp[done..]) {
                Ok(0) => return Err("local connection closed".into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("local connection: {e}")),
            }
        }
        self.to_tcp.drain(..done);
        Ok(())
    }

    fn finish(&mut self, reason: Option<String>, tell_peer: Option<&str>) {
        if self.phase == Phase::Closed {
            return;
        }
        if let Some(r) = tell_peer {
            self.queue(&TunnelMsg::Close(r.to_string()));
            let _ = self.flush_link();
            self.link.close(r);
        }
        let _ = self.flush_tcp();
        if let Some(tcp) = self.tcp.take() {
            let _ = tcp.shutdown(Shutdown::Both);
        }
        self.phase = Phase::Closed;
        if self.error.is_none() {
            self.error = reason;
        }
    }

    /// One non-blocking step; returns `false` once the tunnel is closed.
    pub fn pump(&mut self) -> bool {
        if self.phase == Phase::Closed {
            return false;
        }
        match self.link.state() {
            LinkState::Closed(r) => {
                // Deliver what already arrived, then close the local side.
                let _ = self.receive();
                let quiet = self.phase == Phase::Open;
                self.finish((!quiet).then(|| format!("Steam connection closed: {r}")), None);
                return false;
            }
            LinkState::Connecting => {
                if self.started.elapsed() > HANDSHAKE_TIMEOUT {
                    self.finish(Some("Steam connection timed out".into()), Some("timeout"));
                    return false;
                }
                return true;
            }
            LinkState::Connected => {}
        }
        if self.phase == Phase::Connecting {
            self.queue(&TunnelMsg::Hello { tunnel: TUNNEL_VERSION, protocol: PROTOCOL_VERSION });
            self.phase = Phase::AwaitWelcome;
        }
        if matches!(self.phase, Phase::AwaitHello | Phase::AwaitWelcome) && self.started.elapsed() > HANDSHAKE_TIMEOUT {
            self.finish(Some("tunnel handshake timed out".into()), Some("timeout"));
            return false;
        }
        if let Err(e) = self.receive() {
            let tell = (e != "closed by peer").then_some("error");
            self.finish(Some(e), tell);
            return false;
        }
        if self.phase == Phase::Closed {
            return false;
        }
        // Latency probe.
        if self.phase == Phase::Open && self.last_ping.is_none_or(|t| t.elapsed() >= PING_EVERY) {
            self.last_ping = Some(Instant::now());
            self.queue(&TunnelMsg::Ping(clock_us()));
        }
        if self.phase == Phase::Open
            && let Err(e) = self.read_tcp()
        {
            self.finish(e, Some("peer left"));
            return false;
        }
        if let Err(e) = self.flush_link() {
            self.finish(Some(format!("Steam connection: {e}")), None);
            return false;
        }
        if let Err(e) = self.flush_tcp() {
            self.finish(Some(e), Some("peer left"));
            return false;
        }
        true
    }

    /// Reads the local TCP side into `Data` messages (`Err(None)` = closed cleanly).
    fn read_tcp(&mut self) -> Result<(), Option<String>> {
        let Some(tcp) = self.tcp.as_mut() else { return Ok(()) };
        let mut buf = vec![0u8; MAX_CHUNK];
        while self.to_link.len() < MAX_QUEUED {
            match tcp.read(&mut buf) {
                Ok(0) => return Err(None),
                Ok(n) => {
                    let mut m = Vec::with_capacity(n + 1);
                    m.push(TM_DATA);
                    m.extend_from_slice(&buf[..n]);
                    self.to_link.push_back(m);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(Some(format!("local connection: {e}"))),
            }
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<(), String> {
        if self.to_tcp.len() >= MAX_TCP_BACKLOG {
            return Ok(());
        }
        let mut msgs = std::mem::take(&mut self.rx);
        let r = self.link.recv(&mut msgs);
        for m in msgs.drain(..) {
            if self.phase == Phase::Closed {
                break;
            }
            self.handle(decode_tunnel(&m)?)?;
        }
        self.rx = msgs;
        r
    }

    fn handle(&mut self, m: TunnelMsg) -> Result<(), String> {
        match (self.phase, m) {
            (Phase::AwaitHello, TunnelMsg::Hello { tunnel, protocol }) => {
                let reason = if tunnel != TUNNEL_VERSION {
                    Some(format!("tunnel version {tunnel}, host speaks {TUNNEL_VERSION}"))
                } else if protocol != PROTOCOL_VERSION {
                    Some(format!("farust protocol {protocol}, host speaks {PROTOCOL_VERSION} - update both games"))
                } else {
                    None
                };
                if let Some(r) = reason {
                    self.queue(&TunnelMsg::Reject(r.clone()));
                    self.finish(Some(format!("rejected a peer: {r}")), Some("rejected"));
                    return Ok(());
                }
                let target = self.target.ok_or("host tunnel without a lobby address")?;
                let tcp = TcpStream::connect_timeout(&target, Duration::from_secs(3))
                    .map_err(|e| format!("cannot reach the local lobby {target}: {e}"))?;
                let _ = tcp.set_nodelay(true);
                tcp.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;
                self.tcp = Some(tcp);
                self.queue(&TunnelMsg::Welcome { tunnel: TUNNEL_VERSION });
                self.phase = Phase::Open;
            }
            (Phase::AwaitWelcome, TunnelMsg::Welcome { tunnel }) => {
                if tunnel != TUNNEL_VERSION {
                    return Err(format!("host tunnel version {tunnel}, this build speaks {TUNNEL_VERSION}"));
                }
                self.phase = Phase::Open;
            }
            (Phase::AwaitWelcome, TunnelMsg::Reject(r)) => {
                self.finish(Some(format!("the host refused the connection: {r}")), None);
            }
            (Phase::Open, TunnelMsg::Data(d)) => {
                self.stats.bytes_in += d.len() as u64;
                self.to_tcp.extend_from_slice(&d);
            }
            (_, TunnelMsg::Ping(t)) => self.queue(&TunnelMsg::Pong(t)),
            (_, TunnelMsg::Pong(t)) => {
                let sample = clock_us().saturating_sub(t) as f64 / 1000.0;
                self.stats.rtt_ms = Some(match self.stats.rtt_ms {
                    Some(r) => r * 0.75 + sample * 0.25,
                    None => sample,
                });
            }
            (_, TunnelMsg::Close(_)) => return Err("closed by peer".into()),
            (phase, other) => return Err(format!("unexpected tunnel message {other:?} in {phase:?}")),
        }
        Ok(())
    }
}

/// Every tunnel of this process: hosting (accepted SDR links → the local lobby) and / or a
/// client listener (local connections → the host's SteamID).
pub struct TunnelHub<B: SdrBackend> {
    pub backend: B,
    host_target: Option<SocketAddr>,
    client: Option<(TcpListener, u64)>,
    tunnels: Vec<Tunnel<B::Link>>,
}

impl<B: SdrBackend> TunnelHub<B> {
    pub fn new(backend: B) -> Self {
        Self { backend, host_target: None, client: None, tunnels: Vec::new() }
    }

    /// Bridges every accepted SDR connection to `lobby` (the farust lobby's TCP address).
    pub fn host(&mut self, lobby: SocketAddr) {
        // A lobby bound to 0.0.0.0 is reached on loopback.
        let ip = if lobby.ip().is_unspecified() { [127, 0, 0, 1].into() } else { lobby.ip() };
        self.host_target = Some(SocketAddr::new(ip, lobby.port()));
    }

    /// Opens a `127.0.0.1` listener whose connections are tunnelled to `peer`; the farust
    /// client connects there (lobby first, later rejoins).
    pub fn connect_to(&mut self, peer: u64) -> Result<SocketAddr, String> {
        let l = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("local tunnel listener: {e}"))?;
        l.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;
        let addr = l.local_addr().map_err(|e| format!("local_addr: {e}"))?;
        self.client = Some((l, peer));
        Ok(addr)
    }

    /// Stops hosting / the client listener and closes every tunnel.
    pub fn reset(&mut self) {
        self.host_target = None;
        self.client = None;
        for t in &mut self.tunnels {
            t.finish(None, Some("left"));
        }
        self.tunnels.clear();
    }

    pub fn tunnel_count(&self) -> usize {
        self.tunnels.len()
    }

    /// One non-blocking step of every tunnel; returns the errors worth showing.
    pub fn pump(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        while let Some((peer, link)) = self.backend.accept() {
            match self.host_target {
                Some(target) => self.tunnels.push(Tunnel::host(link, target, peer)),
                None => {
                    let mut link = link;
                    link.close("not hosting");
                }
            }
        }
        if let Some((listener, peer)) = &self.client {
            let peer = *peer;
            loop {
                match listener.accept() {
                    Ok((s, _)) => match self.backend.connect(peer) {
                        Ok(link) => self.tunnels.push(Tunnel::client(link, s, peer)),
                        Err(e) => {
                            let _ = s.shutdown(Shutdown::Both);
                            errors.push(format!("Steam connect failed: {e}"));
                        }
                    },
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => {
                        errors.push(format!("local tunnel listener: {e}"));
                        break;
                    }
                }
            }
        }
        for t in &mut self.tunnels {
            t.pump();
        }
        self.tunnels.retain_mut(|t| {
            if t.is_closed() {
                if let Some(e) = t.error.take() {
                    errors.push(e);
                }
                false
            } else {
                true
            }
        });
        errors
    }

    pub fn stats(&mut self) -> Vec<LinkStats> {
        self.tunnels.iter_mut().map(Tunnel::stats).collect()
    }
}

// ---------------------------------------------------------------------------
// Facade for the menu and the match
// ---------------------------------------------------------------------------

/// The signed-in Steam user.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SteamUser {
    pub name: String,
    pub steam_id: u64,
    pub app_id: u32,
}

/// A friend running farust (same App ID), with their lobby if they are in one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamFriend {
    pub id: u64,
    pub name: String,
    pub lobby: Option<u64>,
    pub status: String,
}

/// Asynchronous results of [`SteamApi`] requests and Steam callbacks.
#[derive(Debug, Clone, PartialEq)]
pub enum SteamEvent {
    /// Our Steam lobby exists and the SDR listen socket forwards to the farust lobby.
    LobbyHosted {
        lobby: u64,
    },
    LobbyList(Vec<SteamLobbyInfo>),
    Friends(Vec<SteamFriend>),
    /// Joined a farust Steam lobby; the farust client connects to `addr` (the local tunnel).
    JoinReady {
        info: SteamLobbyInfo,
        addr: SocketAddr,
    },
    /// An invite was accepted / "Join game" was clicked in Steam: join this lobby.
    JoinRequested {
        lobby: u64,
    },
    Info(String),
    Error(String),
}

/// What the menu and the match use; implemented by `steam_client` (feature `steam`).
pub trait SteamApi: Send + Sync {
    fn user(&self) -> SteamUser;
    /// Creates a Steam lobby (friends-only or public) advertising `meta`, and bridges SDR
    /// connections to the farust lobby on `lobby_addr`.
    fn host_lobby(&self, public: bool, lobby_addr: SocketAddr, meta: LobbyMeta);
    fn update_lobby(&self, meta: LobbyMeta);
    fn join_lobby(&self, lobby: u64);
    /// Leaves the Steam lobby and closes every tunnel.
    fn leave_lobby(&self);
    /// Public farust lobbies (filtered by metadata + protocol); answers `LobbyList`.
    fn request_lobby_list(&self);
    /// Friends running farust; answers `Friends`.
    fn request_friends(&self);
    /// Opens the Steam overlay invite dialog for the current lobby.
    fn invite_dialog(&self);
    /// Sends `friend` an invite to the current lobby.
    fn invite_friend(&self, friend: u64);
    fn set_presence(&self, p: Presence);
    fn poll_events(&self) -> Vec<SteamEvent>;
    fn link_stats(&self) -> Vec<LinkStats>;
    /// Leaves the lobby, clears presence and shuts the Steam API down (before exit).
    fn shutdown(&self);
}

static GLOBAL: OnceLock<Box<dyn SteamApi>> = OnceLock::new();
static INIT_NOTE: OnceLock<String> = OnceLock::new();

/// The process's Steam connection (`None`: no `steam` feature, Steam off or not running).
pub fn global() -> Option<&'static dyn SteamApi> {
    GLOBAL.get().map(|b| b.as_ref())
}

/// Why [`global`] is `None` (or the init note), for the menu status line.
pub fn init_note() -> Option<&'static str> {
    INIT_NOTE.get().map(String::as_str)
}

/// Installs the process-wide Steam connection (first call wins).
pub fn install(api: Box<dyn SteamApi>, note: String) {
    let _ = INIT_NOTE.set(note);
    let _ = GLOBAL.set(api);
}

pub fn set_init_note(note: String) {
    let _ = INIT_NOTE.set(note);
}

/// Shuts Steam down cleanly before the process exits (no-op without Steam).
pub fn shutdown() {
    if let Some(s) = global() {
        s.shutdown();
    }
}

/// True when this binary was built with the `steam` feature.
pub const fn compiled_in() -> bool {
    cfg!(feature = "steam")
}

/// Starts Steam for the menu (feature `steam`; no-op otherwise). Prints a clear line and
/// carries on without Steam when it cannot start (Steam not running / not logged in).
pub fn init_for_menu() {
    #[cfg(feature = "steam")]
    {
        let app_id = crate::settings::steam_app_id();
        match crate::steam_client::init(app_id) {
            Ok((api, note)) => {
                eprintln!("steam: {note}");
                install(api, note);
            }
            Err(e) => {
                eprintln!("steam: {e} - continuing without Steam");
                set_init_note(e);
            }
        }
    }
}

/// `farust steam-status` / `farust steam-smoke` in builds without the feature.
#[cfg(not(feature = "steam"))]
pub fn cmd_steam(_args: &[String]) -> Result<(), String> {
    Err("this build has no Steam support - rebuild with `cargo build --release --features steam` \
         (see docs/STEAM.md)"
        .into())
}

#[cfg(feature = "steam")]
pub use crate::steam_client::cmd_steam;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    const LOBBY: u64 = 109_775_241_234_567_890;

    #[test]
    fn app_id_setting_parses_and_cycles() {
        assert_eq!(parse_app_id(" 480 "), Ok(480));
        assert_eq!(parse_app_id("off"), Ok(0));
        assert_eq!(parse_app_id("0"), Ok(0));
        assert!(parse_app_id("spacewar").is_err());
        assert!(parse_app_id("-1").is_err());
        assert_eq!(next_app_id_choice(480), 0);
        assert_eq!(next_app_id_choice(0), 480);
        assert_eq!(next_app_id_choice(2_000_000), 480);
        assert!(app_id_note(480).contains("Spacewar"));
    }

    fn meta_map(pairs: &[(&str, String)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
    }

    #[test]
    fn lobby_metadata_round_trips_and_foreign_lobbies_are_filtered() {
        let meta = LobbyMeta {
            name: "Bob's\n game".into(),
            map: "Seton's Clutch".into(),
            players: 3,
            max_players: 8,
            mode: "assassination".into(),
            password: true,
            playing: false,
        };
        let data = meta_map(&lobby_data(&meta, 76_561_198_000_000_001));
        let info = parse_lobby(LOBBY, |k| data.get(k).cloned()).unwrap();
        assert_eq!(info.host, 76_561_198_000_000_001);
        assert_eq!(info.meta.name, "Bob's game", "control characters stripped");
        assert_eq!(info.meta.map, meta.map);
        assert_eq!((info.meta.players, info.meta.max_players), (3, 8));
        assert!(info.meta.password && !info.meta.playing);
        assert!(info.label().contains("(3/8)") && info.label().contains("[password]"));

        // A Spacewar (or any other 480 developer's) lobby has none of our keys.
        let spacewar = meta_map(&[("name", "Spacewar lobby".into()), ("game", "spacewar".into())]);
        assert_eq!(parse_lobby(1, |k| spacewar.get(k).cloned()), Err(LobbyReject::NotFarust));
        // Another protocol version of farust.
        let mut other = data.clone();
        other.insert(KEY_PROTO.into(), (PROTOCOL_VERSION + 1).to_string());
        let err = parse_lobby(2, |k| other.get(k).cloned()).unwrap_err();
        assert!(matches!(err, LobbyReject::Protocol(_)) && err.to_string().contains("update both"), "{err}");
        // A farust lobby without a host SteamID cannot be connected to.
        let mut hostless = data.clone();
        hostless.insert(KEY_HOST.into(), "0".into());
        assert_eq!(parse_lobby(3, |k| hostless.get(k).cloned()), Err(LobbyReject::NoHost));

        // The list keeps farust lobbies only, joinable first, then by name.
        let mut full = data.clone();
        full.insert(KEY_NAME.into(), "aaa full".into());
        full.insert(KEY_PLAYERS.into(), "8".into());
        let mut zed = data.clone();
        zed.insert(KEY_NAME.into(), "Zed".into());
        let lobbies = [(10u64, &full), (11, &spacewar), (12, &zed), (13, &other), (14, &data), (14, &data)];
        let list = filter_lobbies(lobbies.iter().map(|(id, m)| (*id, |k: &str| m.get(k).cloned())));
        let ids: Vec<u64> = list.iter().map(|l| l.lobby).collect();
        assert_eq!(ids, vec![14, 12, 10]);
    }

    #[test]
    fn connect_strings_parse_lobby_ids_only() {
        assert!(is_lobby_steam_id(LOBBY));
        assert!(!is_lobby_steam_id(76_561_198_000_000_001), "a user SteamID is not a lobby");
        assert_eq!(connect_string(LOBBY), format!("+connect_lobby {LOBBY}"));
        assert_eq!(parse_connect_string(&connect_string(LOBBY)), Some(LOBBY));
        assert_eq!(parse_connect_string(&format!("+connect_lobby={LOBBY}")), Some(LOBBY));
        assert_eq!(parse_connect_string(&format!("  {LOBBY} ")), Some(LOBBY));
        assert_eq!(parse_connect_string(&format!("steam://joinlobby/480/{LOBBY}/76561198000000001")), Some(LOBBY));
        for bad in ["", "+connect_lobby", "ABCD-EFGH", "127.0.0.1:15000", "+connect_lobby 12", "steam://joinlobby/480"]
        {
            assert_eq!(parse_connect_string(bad), None, "{bad}");
        }
        assert_eq!(parse_connect_string("+connect_lobby 76561198000000001"), None);
    }

    #[test]
    fn rich_presence_for_the_test_app_and_a_real_app() {
        let get = |keys: &[(&'static str, Option<String>)], k: &str| {
            keys.iter().find(|(kk, _)| *kk == k).and_then(|(_, v)| v.clone())
        };
        let menu = presence_keys(&Presence::Menu, 480);
        assert_eq!(get(&menu, RP_STATUS).as_deref(), Some("In the main menu"));
        assert_eq!(get(&menu, RP_CONNECT), None, "nothing to join from the menu");
        assert!(menu.iter().any(|(k, v)| *k == RP_DISPLAY && v.is_none()), "480 never sets Spacewar's tokens");

        let lobby = Presence::Lobby { map: "Seton's Clutch".into(), players: 2, max_players: 8, lobby: Some(LOBBY) };
        let k = presence_keys(&lobby, 480);
        assert_eq!(get(&k, RP_STATUS).as_deref(), Some("In a lobby: Seton's Clutch (2/8)"));
        assert_eq!(get(&k, RP_CONNECT).and_then(|c| parse_connect_string(&c)), Some(LOBBY));
        assert_eq!(get(&k, RP_GROUP_SIZE).as_deref(), Some("2"));
        // A friend's presence leads back to the lobby.
        assert_eq!(friend_lobby(|key| get(&k, key)).map(|(l, _)| l), Some(LOBBY));
        // ... unless they run another protocol.
        assert_eq!(friend_lobby(|key| if key == RP_PROTO { Some("1".into()) } else { get(&k, key) }), None);

        let m = Presence::Match { mode: "domination".into(), minutes: 12, players: 4, lobby: Some(LOBBY) };
        let real = presence_keys(&m, 2_000_000);
        assert_eq!(get(&real, RP_STATUS).as_deref(), Some("In a match: domination - 12 min"));
        assert_eq!(get(&real, RP_DISPLAY).as_deref(), Some("#Status_Match"));
        assert_eq!(get(&real, RP_MINUTES).as_deref(), Some("12"));
        // The localisation template defines every token we set.
        let vdf = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/steam/rich_presence.vdf"),
        )
        .unwrap();
        for t in ["#Status_Menu", "#Status_Lobby", "#Status_Match"] {
            assert!(vdf.contains(&format!("\"{t}\"")), "{t}");
        }
        for (key, value) in real {
            assert!(key.len() < 64 && value.is_none_or(|v| v.len() < 256));
        }
    }

    #[test]
    fn tunnel_codec_round_trips_and_rejects_garbage() {
        let msgs = vec![
            TunnelMsg::Hello { tunnel: TUNNEL_VERSION, protocol: PROTOCOL_VERSION },
            TunnelMsg::Welcome { tunnel: 7 },
            TunnelMsg::Reject("protocol 25".into()),
            TunnelMsg::Data(vec![1, 2, 3]),
            TunnelMsg::Data(vec![9; MAX_CHUNK]),
            TunnelMsg::Ping(u64::MAX - 1),
            TunnelMsg::Pong(42),
            TunnelMsg::Close(String::new()),
        ];
        for m in msgs {
            let enc = encode_tunnel(&m);
            assert_eq!(decode_tunnel(&enc).unwrap(), m);
            if !matches!(m, TunnelMsg::Reject(_) | TunnelMsg::Close(_) | TunnelMsg::Data(_)) {
                assert!(decode_tunnel(&enc[..enc.len() - 1]).is_err(), "{m:?} truncated");
                let mut long = enc.clone();
                long.push(0);
                assert!(decode_tunnel(&long).is_err(), "{m:?} extended");
            }
        }
        assert!(decode_tunnel(&[]).is_err());
        assert!(decode_tunnel(&[TM_DATA]).is_err(), "empty data chunk");
        assert!(decode_tunnel(&[0xEE, 1]).is_err());
        let mut bad_magic = encode_tunnel(&TunnelMsg::Hello { tunnel: 1, protocol: 1 });
        bad_magic[1] = b'X';
        assert!(decode_tunnel(&bad_magic).is_err());
        assert!(decode_tunnel(&[TM_CLOSE, 0xFF, 0xFE]).is_err(), "reason not UTF-8");
        let mut huge = vec![TM_DATA];
        huge.resize(MAX_CHUNK + 2, 0);
        assert!(decode_tunnel(&huge).is_err());
    }

    // --- mock SDR backend --------------------------------------------------------

    #[derive(Default)]
    struct Pipe {
        q: Mutex<VecDeque<Vec<u8>>>,
        closed: AtomicBool,
    }

    /// One end of an in-memory reliable message connection; `cap` bounds the send queue
    /// (→ `Busy`), `delay` holds messages back to emulate latency.
    struct MemLink {
        tx: Arc<Pipe>,
        rx: Arc<Pipe>,
        cap: usize,
        ready_at: Instant,
        /// Emulates an older / newer client: added to the protocol of the `Hello` it sends.
        hello_offset: u32,
    }

    impl SdrLink for MemLink {
        fn send(&mut self, msg: &[u8]) -> SendOutcome {
            if self.tx.closed.load(Ordering::SeqCst) || self.rx.closed.load(Ordering::SeqCst) {
                return SendOutcome::Closed("closed".into());
            }
            let mut q = self.tx.q.lock().unwrap();
            if q.len() >= self.cap {
                return SendOutcome::Busy;
            }
            match decode_tunnel(msg) {
                Ok(TunnelMsg::Hello { tunnel, protocol }) if self.hello_offset != 0 => {
                    q.push_back(encode_tunnel(&TunnelMsg::Hello {
                        tunnel,
                        protocol: protocol.wrapping_add(self.hello_offset),
                    }))
                }
                _ => q.push_back(msg.to_vec()),
            }
            SendOutcome::Sent
        }
        fn recv(&mut self, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
            out.extend(self.rx.q.lock().unwrap().drain(..));
            Ok(())
        }
        fn state(&mut self) -> LinkState {
            if self.tx.closed.load(Ordering::SeqCst) || self.rx.closed.load(Ordering::SeqCst) {
                LinkState::Closed("peer closed".into())
            } else if Instant::now() < self.ready_at {
                LinkState::Connecting
            } else {
                LinkState::Connected
            }
        }
        fn close(&mut self, _reason: &str) {
            self.tx.closed.store(true, Ordering::SeqCst);
        }
    }

    /// In-memory "Steam": SteamID → pending accepted links.
    #[derive(Default)]
    struct MemNet {
        pending: Mutex<HashMap<u64, Vec<(u64, MemLink)>>>,
    }

    struct MemBackend {
        net: Arc<MemNet>,
        me: u64,
        cap: usize,
        hello_offset: u32,
    }

    impl SdrBackend for MemBackend {
        type Link = MemLink;
        fn connect(&mut self, peer: u64) -> Result<MemLink, String> {
            let (a, b) = (Arc::new(Pipe::default()), Arc::new(Pipe::default()));
            let ready_at = Instant::now() + Duration::from_millis(30);
            let ours =
                MemLink { tx: a.clone(), rx: b.clone(), cap: self.cap, ready_at, hello_offset: self.hello_offset };
            let theirs = MemLink { tx: b, rx: a, cap: self.cap, ready_at, hello_offset: 0 };
            self.net.pending.lock().unwrap().entry(peer).or_default().push((self.me, theirs));
            Ok(ours)
        }
        fn accept(&mut self) -> Option<(u64, MemLink)> {
            self.net.pending.lock().unwrap().get_mut(&self.me).and_then(|v| v.pop())
        }
    }

    const HOST_SID: u64 = 76_561_198_000_000_001;
    const CLIENT_SID: u64 = 76_561_198_000_000_002;

    /// Host and client hubs pumped by one background thread until dropped.
    struct Hubs {
        stop: Arc<AtomicBool>,
        errors: Arc<Mutex<Vec<String>>>,
        stats: Arc<Mutex<Vec<LinkStats>>>,
        /// The last non-empty stats (tunnels close at the end of a match).
        last_open: Arc<Mutex<Vec<LinkStats>>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Hubs {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Tunnels `lobby` (a farust TCP address) to a local address for the client side.
    fn tunnel_to(lobby: SocketAddr, cap: usize, hello_protocol_offset: u32) -> (SocketAddr, Hubs) {
        let net = Arc::new(MemNet::default());
        let mut host = TunnelHub::new(MemBackend { net: net.clone(), me: HOST_SID, cap, hello_offset: 0 });
        host.host(lobby);
        let mut client = TunnelHub::new(MemBackend { net, me: CLIENT_SID, cap, hello_offset: hello_protocol_offset });
        let local = client.connect_to(HOST_SID).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let errors = Arc::new(Mutex::new(Vec::new()));
        let stats = Arc::new(Mutex::new(Vec::new()));
        let last_open = Arc::new(Mutex::new(Vec::new()));
        let (s, e, st, lo) = (stop.clone(), errors.clone(), stats.clone(), last_open.clone());
        let thread = std::thread::spawn(move || {
            while !s.load(Ordering::SeqCst) {
                for hub_errors in [host.pump(), client.pump()] {
                    e.lock().unwrap().extend(hub_errors);
                }
                let mut all = host.stats();
                all.extend(client.stats());
                if !all.is_empty() {
                    *lo.lock().unwrap() = all.clone();
                }
                *st.lock().unwrap() = all;
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        (local, Hubs { stop, errors, stats, last_open, thread: Some(thread) })
    }

    #[test]
    fn tunnel_carries_bytes_verbatim_with_back_pressure_both_ways() {
        // An echo server stands in for the lobby.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let lobby = l.local_addr().unwrap();
        let echo = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = vec![0u8; 8192];
            loop {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => s.write_all(&buf[..n]).unwrap(),
                }
            }
        });
        // A send queue of 4 messages forces Busy → queued → retried.
        let (local, hubs) = tunnel_to(lobby, 4, 0);
        let mut c = TcpStream::connect(local).unwrap();
        let payload: Vec<u8> = (0..3_000_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let mut w = c.try_clone().unwrap();
        let p2 = payload.clone();
        let writer = std::thread::spawn(move || w.write_all(&p2).unwrap());
        let mut back = vec![0u8; payload.len()];
        c.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        c.read_exact(&mut back).unwrap();
        writer.join().unwrap();
        assert!(back == payload, "bytes changed in the tunnel");
        // The stats snapshot is taken after each pump round; wait for the one after the read.
        let t0 = Instant::now();
        loop {
            let stats = hubs.stats.lock().unwrap().clone();
            if stats.len() == 2 && stats.iter().all(|s| s.open && s.bytes_in >= payload.len() as u64) {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(5), "{stats:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(c);
        echo.join().unwrap();
        // The local close travels through the tunnel and both ends go away.
        let t0 = Instant::now();
        while !hubs.stats.lock().unwrap().is_empty() {
            assert!(t0.elapsed() < Duration::from_secs(5), "tunnels did not close");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(hubs.errors.lock().unwrap().is_empty(), "{:?}", hubs.errors.lock().unwrap());
    }

    #[test]
    fn host_rejects_a_peer_of_another_protocol() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let lobby = l.local_addr().unwrap();
        l.set_nonblocking(true).unwrap();
        let (local, hubs) = tunnel_to(lobby, 64, 1);
        let mut c = TcpStream::connect(local).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut b = [0u8; 1];
        assert!(matches!(c.read(&mut b), Ok(0) | Err(_)), "the local side is closed");
        let t0 = Instant::now();
        loop {
            let errs = hubs.errors.lock().unwrap().clone();
            if errs.iter().any(|e| e.contains("refused") && e.contains("update both"))
                && errs.iter().any(|e| e.contains("rejected a peer"))
            {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(5), "{errs:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(l.accept().is_err(), "the lobby never saw the rejected peer");
    }

    /// Phase 86 exit (mocked SDR): the Phase 20/85 lobby runs over the tunnel - join,
    /// ready, START, handover to lockstep - as over plain TCP.
    #[test]
    fn farust_lobby_runs_over_the_sdr_tunnel() {
        use crate::net::{TurnPacket, TurnTransport};
        use crate::net_lobby::{ClientPoll, HostPoll, NetLobbyClient, NetLobbyHost, NetLobbyState};
        let st = NetLobbyState::new("LOOP", "Loop", 2, 4242, 2, "Host", 0);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let (local, hubs) = tunnel_to(host.local_addr, 64, 0);
        let mut c = NetLobbyClient::connect(&local.to_string(), "SteamFriend");
        let t0 = Instant::now();
        while !(host.state.peers.len() == 2 && c.state.as_ref() == Some(&host.state)) {
            assert!(t0.elapsed() < Duration::from_secs(10), "join over the tunnel timed out");
            host.poll();
            c.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        c.set_ready(true);
        c.send_chat("hi via steam");
        let t0 = Instant::now();
        while host.state.start_check().is_err() || !host.chat.iter().any(|l| l.text == "hi via steam") {
            assert!(t0.elapsed() < Duration::from_secs(10));
            host.poll();
            c.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        host.begin_start().unwrap();
        let t0 = Instant::now();
        let launch = loop {
            assert!(t0.elapsed() < Duration::from_secs(10));
            match host.poll() {
                HostPoll::Launch(l) => break l,
                HostPoll::Failed(e) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        let starts: Vec<(String, (i64, i64))> = (0..2).map(|i| (format!("ARMY_{}", i + 1), (1000 * i, 500))).collect();
        let (hs_host, mut t_host) = launch.into_transport(&starts, &[]).unwrap();
        let t0 = Instant::now();
        let (hs, mut t_client) = loop {
            assert!(t0.elapsed() < Duration::from_secs(10));
            match c.poll() {
                ClientPoll::Launch(hs, t) => break (hs, t),
                ClientPoll::Closed(e) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        assert_eq!(hs.assigned_army, 1);
        let mut same = hs.clone();
        same.assigned_army = 0;
        assert_eq!(same, hs_host);
        let w = std::thread::spawn(move || {
            t_client.exchange(TurnPacket { turn: 0, hash: 5, commands: vec![], controls: vec![] }).unwrap()
        });
        let hb = t_host.exchange(TurnPacket { turn: 0, hash: 5, commands: vec![], controls: vec![] }).unwrap();
        assert_eq!(w.join().unwrap(), hb);
        assert!(hubs.errors.lock().unwrap().is_empty(), "{:?}", hubs.errors.lock().unwrap());
    }

    /// Phase 86 exit (mocked SDR): a 2-player lockstep match over the tunnel ends on the
    /// hash of the same match over direct TCP, and the tunnel measured its latency.
    #[test]
    fn lockstep_over_the_tunnel_matches_the_direct_tcp_hash() {
        use crate::net::{
            DEFAULT_INPUT_DELAY, Handshake, LockstepClient, LockstepCore, LockstepHost, TURN_TICKS, run_headless,
        };
        use crate::pathfinding::PathGrid;
        use crate::sim::SCALE;
        use crate::skirmish::tests::test_catalog;
        use crate::skirmish::{ArmySetup, Skirmish};

        let setups: Vec<ArmySetup> = [(45, 45), (205, 205)]
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| ArmySetup {
                name: format!("ARMY_{}", i + 1),
                faction: i % 2,
                start: (x * SCALE, y * SCALE),
                team: i as u8,
            })
            .collect();
        let hs = Handshake {
            sim_data: Vec::new(),
            seatless: false,
            ai_levels: Vec::new(),
            map_id: "LOOP".into(),
            seed: 8686,
            setups,
            player_count: 2,
            turn_ticks: TURN_TICKS,
            input_delay: DEFAULT_INPUT_DELAY,
            tick_limit: 600,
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
        };
        let world = |hs: &Handshake| {
            let grid = PathGrid::new(64, 64, 4 * SCALE);
            let mass = hs.setups.iter().map(|s| (s.start.0 - 5 * SCALE, s.start.1 - 5 * SCALE)).collect();
            Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, &hs.setups, hs.seed).unwrap()
        };
        let run = |via_tunnel: bool| -> (Vec<u64>, Option<Hubs>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let lobby = listener.local_addr().unwrap();
            let (addr, hubs) = if via_tunnel {
                let (a, h) = tunnel_to(lobby, 64, 0);
                (a, Some(h))
            } else {
                (lobby, None)
            };
            let hs_host = hs.clone();
            let host = std::thread::spawn(move || {
                let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
                let mut w = world(&hs_host);
                let mut core = LockstepCore::from_handshake(&w, &hs_host);
                run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap()
            });
            let (mut c, hs_c) = LockstepClient::connect_retry(&addr.to_string(), Duration::from_secs(10)).unwrap();
            let mut w = world(&hs_c);
            let mut core = LockstepCore::from_handshake(&w, &hs_c);
            let hc = run_headless(&mut c, &mut core, &mut w, hs_c.tick_limit).unwrap();
            (vec![host.join().unwrap(), hc], hubs)
        };
        let (direct, _) = run(false);
        let (tunnelled, hubs) = run(true);
        assert_eq!(direct[0], direct[1]);
        assert_eq!(tunnelled, direct, "the SDR tunnel changed the match");
        let hubs = hubs.unwrap();
        let stats = hubs.last_open.lock().unwrap().clone();
        assert!(
            stats.iter().any(|s| s.rtt_ms.is_some_and(|r| (0.0..1000.0).contains(&r))),
            "tunnel latency measured: {stats:?}"
        );
        assert!(hubs.errors.lock().unwrap().is_empty(), "{:?}", hubs.errors.lock().unwrap());
    }
}
