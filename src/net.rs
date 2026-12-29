//! Phases 9 & 15 deterministic 2–8 player TCP lockstep synchronization.
//!
//! Star topology: the host (army 0) accepts `players - 1` clients (armies `1..players`).
//! Every turn (`turn_ticks` sim ticks) each peer sends a [`TurnPacket`] holding its
//! locally issued [`Command`]s plus its `Skirmish::state_hash()`; the host gathers all
//! packets, canonicalizes them into a [`TurnBundle`] (ascending `ArmyId`, per-army issue
//! order preserved) and broadcasts it. Every peer executes the identical bundle.
//!
//! Latency hiding: commands collected while turn `n` runs are scheduled for turn
//! `n + input_delay`, so a bundle normally arrives before it is needed. Each packet's
//! hash is the state at the moment it was submitted (the same tick on every peer), and
//! every peer independently verifies all hashes of each received bundle ([`LockstepCore`]),
//! producing a desync report with tick, both hashes, state summary and recent commands.
//!
//! Armies with index `>= players` are AI slots: their [`ScriptedAi`] runs on every peer
//! inside [`LockstepCore::tick`], deterministically, and never goes over the wire.
//!
//! Users:
//! - `farust host/join --headless-ticks N` → [`run_headless`] (blocking transport)
//! - `farust host/join --play` → [`NetHandle`] driving [`crate::play::PlaySession`] through the
//!   non-blocking [`AsyncLockstepBridge`] worker thread.
//!
//! Phase 21 match session (protocol v3): packets and bundles also carry [`NetControl`]s,
//! applied by every peer at the start of the bundle's turn (same tick everywhere):
//! - **Synchronized pause** — any player may pause, at most [`MAX_PAUSES_PER_PLAYER`] times
//!   per match (further requests are denied deterministically); any player may resume. A
//!   paused turn is a *null turn*: turns keep flowing at the normal pace (so a resume can be
//!   delivered) but the simulation does not step.
//! - **Speed** — only the host (army [`HOST_ARMY`]) can change the game speed (1x–8x).
//! - **Chat** — delivered in bundles; allies-only lines are discarded by non-allied peers.
//! - **Disconnects** — when the host loses a client (EOF, socket error or read timeout) it
//!   stops waiting for it and adds `Dropped(army)` to that turn's bundle; every remaining peer
//!   hands the army to a deterministic [`ScriptedAi`] at that turn, so the match continues
//!   with identical state everywhere. Phase 65: losing the host (the relay) migrates the
//!   relay to the lowest remaining player ([`MigratingClient`], `net_migrate.rs`).
//! - **Desync dumps** — on a hash mismatch peers stop simulating, exchange their state
//!   summaries for a few null turns and write `desyncs/<timestamp>-army<N>/` (replay of every
//!   executed command + per-peer summaries), see [`write_desync_dump`].

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::play::PlaySession;
use crate::replay::{decode_command, encode_command, read_i64, read_str, read_u8, read_u32, read_u64, write_str};
use crate::skirmish::{ArmyId, ArmySetup, Command, Skirmish};
use crate::skirmish_ai::ScriptedAi;
use crate::udp_transport::{NetemConfig, NetemStats, ROLE_HOST, UdpChannel, UdpMux};

mod broadcast;
mod ping;
mod ping_check;
mod rejoin;
#[cfg(test)]
pub use broadcast::RELAY_OBSERVER_ARMY;
pub use broadcast::{
    Broadcaster, Broadcasting, DEFAULT_BROADCAST_DELAY, RelayObserver, broadcast_handshake, run_watch_headless,
};
pub use ping::{PingBoard, PingLevel, PingLink, format_ms, ping_level};
pub use ping_check::cmd_net_ping_check;
pub(crate) use rejoin::ConnRoute;
pub use rejoin::{LinkStatus, Reconnect, RejoinSources, RejoiningClient};
/// Phase 65 host migration (child module so it can reuse the private framing and codecs).
#[path = "net_migrate.rs"]
mod migrate;
pub use migrate::{MigratingClient, MigrationConfig};

pub const TURN_TICKS: u64 = 3;
/// Turns between collecting a command and executing it (latency hiding).
pub const DEFAULT_INPUT_DELAY: u64 = 2;
pub const MIN_INPUT_DELAY: u64 = 1;
pub const MAX_INPUT_DELAY: u64 = 8;
pub const ADAPTIVE_MIN_DELAY: u64 = 2;
pub const ADAPTIVE_MAX_DELAY: u64 = 8;
const ADAPTIVE_EVAL_INTERVAL: u64 = 8;
const ADAPTIVE_DOWN_HYSTERESIS: u8 = 2;
/// v3: menu-hosted lobbies greet with `Welcome` (`net_lobby.rs`); in-game turns carry [`NetControl`]s.
/// v4 (Phase 24): handshake carries the enabled mods' identities.
/// v5 (Phase 28): wall sections are buildable and block pathing (older peers would reject
/// wall `Build` commands and desync), so mixed v4/v5 games are refused at the handshake.
/// v6 (Phase 29): sim rules v2 (ballistics, turrets, structure footprints).
/// v7 (Phase 30): sim rules v3 (air fuel & staging).
/// v8 (Phase 31): sim rules v4 (engineering stations & pod drones).
/// v9 (Phase 32): sim rules v5 (mobile factories & staging, hatching eggs).
/// v10 (Phase 33): sim rules v6 (Novax, EMP stun, death weapons, kamikaze).
/// v11 (Phase 34): sim rules v7 (prop & live-unit reclaim).
/// v12 (Phase 35): sim rules v8 (fire states, ground fire, guard, build pause).
/// v13 (Phase 36): sim rules v9 (waypoint moves, ferries).
/// v14 (Phase 44): reliable UDP lockstep transport & synchronized adaptive input delay (`NetControl::InputDelay`).
/// v15 (Phase 53): sim rules v10 (pings as commands).
/// v16 (Phase 45): rejoin & late join (`MSG_REJOIN`, handshake `join_turn`, turn history
/// transfer, `NetControl::Rejoined`).
/// v16 (Phase 51): automatic lobby/handshake mod sync with hash verification.
/// v17: both of the above (Phase 45 rejoin + Phase 51 mod sync).
/// v18 (Phase 59): sim rules v11 (air speeds, acceleration, turn rates & flight model).
/// v19 (Phase 65): host migration (`NetControl::MigrateAddr`, migration hello / resume frames).
/// v20 (Phase 70): co-op campaign — handshake carries the mission script; sim rules v13
/// (`Command::GiveUnits`, up to 16 armies).
/// v21 (Phase 79): handshake carries the AI profiles digest (`skirmish_ai::profiles_digest`);
/// every peer runs the AI slots, so peers whose (self-play tuned) profiles differ are refused.
/// v22 (Phase 85): lobby wire only — `Hello` v2 (install id + password), vote requests, lobby
/// state with per-peer moderation / rating / votes and the mod vote pool. The lockstep
/// handshake and turn stream are unchanged.
/// v23 (Phase 88): the handshake carries the map's content hash; the sync request asks for the
/// map too and the host streams it as a `FARMP1` bundle (chunk index [`MAP_CHUNK_INDEX`]).
/// Lobby state: map hash / size, the host's map vote pool, per-peer map status.
/// v24 (Phase 89): `Command::Teleport` (command tag 31); sim rules v16.
/// v25 (Phase 122): the handshake ends with a faction table naming every non-FA faction an
/// army plays (wire id, stable key, content hash); FA factions keep ids 0..4 and are not
/// listed. Lobby slot faction indices cover mod factions after the FA four.
/// v26 (Phase 103): the handshake carries the game options (victory condition, unit cap,
/// share condition) and the game mode source; the lobby state carries the options and the
/// mode id / name. Sim rules v19.
/// v27 (Phase 99): custom-map `_script.lua` compatibility subset (sandboxed deterministic
/// Lua VM stepped inside the sim tick; `map_hash` already covers map scripts and modules).
/// Sim rules v22.
/// v28 (Phase 124): `Command::Mutate` (command tag 32); sim rules v23 (faction layers).
/// v29 (Phase 125): `Command::Deploy`, `SwapHardpoint`, `ScrapUnit` (tags 33–35); sim rules v24 (salvage economy).
/// v30 (Phase 126): `Command::GateTransit` (tag 36) and `Command::TetherNode` (tag 37); sim rules v25.
/// v31 (Phase 157): the handshake ends with the host's sim-data fingerprint (one hash per FA
/// archive the sim reads, [`crate::sim_data`]); a peer whose install differs answers the
/// handshake with a refusal frame naming the files (instead of a sync request) and the host
/// keeps the slot open. The lobby `Hello` is followed by the client's fingerprint
/// (`ClientRequest::DataFingerprint`) and lobby peers carry the names of differing archives.
/// Sim rules unchanged.
/// v32 (Phase 195): `Command::SetShare` (command tag 38, team resource sharing); sim rules v37.
/// v33 (Phase 197): the handshake and the lobby state carry the economy-rank option
/// (`GameOptions::eco_ranks`) after the share condition; sim rules v38.
/// v34 (Phase 200): network round trips on the turn connection (`net/ping.rs`): TCP links
/// exchange echo requests / replies (`MSG_NET_PING` 40 / `MSG_NET_PONG` 41, answered by the
/// receiver's network thread) about once per second, and the host sends its per-link table
/// (`MSG_NET_PINGS` 42) after a bundle about once per second. UI only: nothing enters the sim,
/// the bundles or the hashes; sim rules unchanged (v38).
/// v35 (Phase 260): `Command::Gift` (tag 39) and `Command::Ask` (tag 40); sim rules v43.
/// v36 (Phase 277): the handshake and the lobby state carry the mass and energy income
/// multipliers (`GameOptions::mass_income_mult` / `energy_income_mult`, 1..=4) after the
/// economy-rank option; sim rules unchanged.
/// v37 (seatless dedicated server): the handshake carries a `seatless` byte (last field). A
/// seatless match has no host army: clients take armies `0..player_count`, the server's own
/// peer is the observer [`SERVER_ARMY`] (empty turns, hashes still checked), and nobody may
/// change the game speed. Sim rules unchanged.
/// v38 (#117): the handshake carries the AI level of every AI army (`ai_levels`, after
/// `seatless`), so rejoined peers, late observers, broadcast viewers and migrated hosts run
/// the same AIs as the original lobby instead of Normal. Sim rules unchanged.
pub const PROTOCOL_VERSION: u32 = 38;
/// The host's army (star-topology relay); only it may change the game speed.
pub const HOST_ARMY: ArmyId = 0;
/// Sender id of host-generated control messages (`Dropped`).
pub const SYSTEM_SENDER: ArmyId = 255;
/// Synchronized pauses each player may request per match.
pub const MAX_PAUSES_PER_PLAYER: u8 = 3;
/// Phase 91: per-tick hashes kept for desync dumps (≈ 1.8 h of game time, 1 MiB).
pub const HASH_TRAIL_TICKS: usize = 1 << 16;

/// Null turns exchanged after a desync (beyond the input delay) to collect peer summaries.
const DESYNC_EXTRA_TURNS: u64 = 3;
const MAX_CONTROLS: usize = 1024;
const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;
const MOD_CHUNK_BYTES: usize = 512 * 1024;
/// Phase 88: chunk index of the map bundle in the handshake sync stream (mods use 0..n).
const MAP_CHUNK_INDEX: u32 = u32::MAX;
const NET_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a waiting host gives a new connection to answer the handshake. The host serves one
/// connection at a time, so a silent one holds up the others for this long. Clients hash their
/// game data before they connect ([`warm_sim_data`]) and answer at once.
const FIRST_REPLY_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 5 } else { 15 });
/// Largest `turn_ticks` a handshake may carry (this build plays [`TURN_TICKS`]).
const MAX_TURN_TICKS: u64 = 60;
const HISTORY_TURNS: usize = 4;
const MSG_HANDSHAKE: u8 = 1;
const MSG_TURN: u8 = 2;
const MSG_TURN_BUNDLE: u8 = 3;
const MSG_MOD_SYNC_REQ: u8 = 4;
const MSG_MOD_CHUNK: u8 = 5;
const MSG_MOD_SYNC_ACK: u8 = 6;
/// Phase 45: first frame of a peer that rejoins a running match (`[7, version u32, army u8]`,
/// army [`REJOIN_OBSERVER`] = join as a new live observer).
const MSG_REJOIN: u8 = 7;
/// Phase 45: precedes the turn history sent to a rejoining peer (`[8, count u64]`).
const MSG_HISTORY: u8 = 8;
/// A dedicated server closes a match that never filled: `[9, reason str]`, sent to every
/// client already connected, in place of the first turn bundle (the client reports the reason).
const MSG_MATCH_CLOSED: u8 = 9;
/// Phase 157: prefix of the host-side error when a peer refuses the handshake (see
/// [`peer_refusal`]).
const PEER_REFUSED: &str = "peer refused the match: ";

/// Phase 157: the peer's reason when `err` is a handshake refusal (the host then keeps the
/// slot open for another player instead of aborting).
pub fn peer_refusal(err: &str) -> Option<&str> {
    err.strip_prefix(PEER_REFUSED)
}

/// Phase 157: whether a client-side handshake error is final — the host's data, protocol or
/// AI profiles differ from this install's — so connect-retry loops give up at once instead
/// of knocking again until their timeout.
pub fn handshake_refused(err: &str) -> bool {
    err.contains(crate::sim_data::REFUSAL_HEAD)
        || err.starts_with("lockstep protocol mismatch")
        || err.starts_with("AI profile mismatch")
        // A greeting this build cannot read: the host is not a farust of this protocol.
        || err.starts_with("unexpected lobby message type")
        || err.starts_with("unexpected greeting")
        || err.starts_with("income multiplier mismatch")
}

/// Phase 45: `--rejoin observer` request byte.
pub const REJOIN_OBSERVER: ArmyId = 255;
/// Most turn bundles a rejoining peer accepts as history (~10 h at 3-tick turns).
const MAX_HISTORY_TURNS: u64 = 120_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    pub map_id: String,
    pub seed: u64,
    /// All armies in the match; `setups[..player_count]` are humans/peers, the rest AI.
    pub setups: Vec<ArmySetup>,
    pub player_count: usize,
    pub turn_ticks: u64,
    pub input_delay: u64,
    /// Host-authoritative tick limit for headless matches (0 = unlimited).
    pub tick_limit: u64,
    pub assigned_army: ArmyId,
    /// Phase 38: live observers the host accepts after the players (host-side only; each
    /// gets `assigned_army` ≥ [`OBSERVER_ARMY_BASE`], which no army uses).
    pub observers: usize,
    /// Phase 45: first turn this peer sends packets for (0 = from the start). A rejoining
    /// peer re-simulates the history before it and only listens for those turns.
    pub join_turn: u64,
    /// Phase 24/51: host-authoritative enabled mod identities (synced automatically in v16).
    pub mods: Vec<crate::mods::ModIdentity>,
    /// Phase 70: mission script of a co-op operation (with its `difficulty` / `coop` lines);
    /// every peer installs it into the tick-0 world. `None` = skirmish.
    pub mission: Option<String>,
    /// Phase 88: content hash of the map folder ([`crate::map_pack`]); 0 = not identified
    /// (peers load the map by id, nothing is synced).
    pub map_hash: u64,
    /// Phase 122: every non-FA faction an army plays (wire id >= 4, key, content hash);
    /// peers whose catalog has a different faction there refuse the match.
    pub factions: Vec<crate::faction::FactionWire>,
    /// Phase 88, not on the wire: this peer's folder of the map — the host's source for map
    /// sync, the client's local copy (found or downloaded) after the handshake.
    pub map_dir: Option<PathBuf>,
    /// Phase 103: host-authoritative game options (victory, unit cap, share condition).
    pub options: crate::skirmish::GameOptions,
    /// Phase 103: game mode source with rules (KOTH / survival / mod modes); `setups` already
    /// include its wave army.
    pub game_mode: Option<String>,
    /// Phase 157: the host's fingerprint of the FA archives the sim reads
    /// ([`crate::sim_data`]); empty = not identified (no check). A peer whose install
    /// differs refuses the match and names the files.
    pub sim_data: Vec<crate::sim_data::ArchiveHash>,
    /// Protocol v37: a dedicated server without an army. The host's peer is [`SERVER_ARMY`]
    /// (an observer), clients take armies `0..player_count`, and army 0 has no host
    /// privileges (nobody changes the game speed).
    pub seatless: bool,
    /// Protocol v38 (#117): level of every AI army, in army order
    /// (`setups[player_count..]`). Empty (hand-built handshakes) means every AI army is
    /// [`Difficulty::Normal`](crate::skirmish_ai::Difficulty::Normal), as before v38.
    pub ai_levels: Vec<crate::skirmish_ai::Difficulty>,
}

impl Handshake {
    /// Phase 122: lists the non-FA factions of `setups` from the host's `catalog`.
    pub fn with_factions(mut self, catalog: &crate::skirmish::Catalog) -> Self {
        self.factions = crate::faction::catalog_wire_entries(catalog, self.setups.iter().map(|s| s.faction));
        self
    }

    /// Phase 88: identifies the match map by `files`' folder (content hash + source folder).
    pub fn with_map_files(mut self, files: &crate::scenario::MapFiles) -> Result<Self, String> {
        self.map_hash = crate::map_pack::hash_map_dir(&files.dir)?.hash;
        self.map_dir = Some(files.dir.clone());
        Ok(self)
    }

    /// Phase 157: identifies the host's FA data (one hash per sim archive of `game_dir`).
    pub fn with_sim_data(mut self, game_dir: &Path) -> Self {
        self.sim_data = crate::sim_data::fingerprint(game_dir);
        self
    }

    /// Phase 88: the map identity (`None` when the host did not identify it).
    pub fn map_identity(&self) -> Option<crate::map_pack::MapIdentity> {
        (self.map_hash != 0).then(|| crate::map_pack::MapIdentity {
            id: crate::map_pack::base_id(&self.map_id).to_string(),
            hash: self.map_hash,
        })
    }
}

/// Phase 38: first army id given to live observers (they send empty turns, so their
/// hashes are still desync-checked but they never affect the sim).
pub const OBSERVER_ARMY_BASE: ArmyId = 200;

/// Army id of a seatless dedicated server's own peer: the first observer id. Live observers
/// that join such a match start after it (see [`Handshake::seatless`]).
pub const SERVER_ARMY: ArmyId = OBSERVER_ARMY_BASE;

/// Phase 38: army id of accept slot `slot` with `players` players (then observers).
fn slot_army(slot: usize, players: usize) -> ArmyId {
    if slot < players { slot as ArmyId } else { OBSERVER_ARMY_BASE + (slot - players) as ArmyId }
}

/// First army id handed to a live observer joining `hs`'s match.
pub(crate) fn first_observer_army(hs: &Handshake) -> ArmyId {
    OBSERVER_ARMY_BASE + hs.seatless as ArmyId + hs.observers as ArmyId
}

/// The accept loops other than the TCP direct host keep a host army; a seatless handshake
/// is refused there instead of producing a match with a missing army.
fn refuse_seatless(hs: &Handshake) -> Result<(), String> {
    if hs.seatless { Err("a seatless (dedicated) match needs the TCP direct host".to_string()) } else { Ok(()) }
}

/// Phase 38: whether `army` belongs to a live observer.
pub fn is_observer(army: ArmyId) -> bool {
    army >= OBSERVER_ARMY_BASE
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnPacket {
    pub turn: u64,
    pub hash: u64,
    pub commands: Vec<Command>,
    /// Phase 21 session control requests (pause, speed, chat, desync summary).
    pub controls: Vec<NetControl>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnBundle {
    pub turn: u64,
    pub hashes: Vec<(ArmyId, u64)>,
    pub batches: Vec<(ArmyId, Vec<Command>)>,
    /// `(sender, control)` in canonical order (ascending sender, per-sender issue order).
    pub controls: Vec<(ArmyId, NetControl)>,
}

/// In-game control messages carried next to the commands of a turn. They never enter the
/// simulation directly: pause/speed/drop are applied by [`LockstepCore`] at the start of the
/// bundle's turn on every peer, chat is UI-only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetControl {
    /// Request a synchronized pause (`true`) or resume (`false`).
    Pause(bool),
    /// Request a game speed (1–8); honored from [`HOST_ARMY`] only.
    Speed(u32),
    /// Chat line; `allies` = allies only.
    Chat { allies: bool, text: String },
    /// Host-generated ([`SYSTEM_SENDER`]): `army` disconnected; AI takes over at this turn.
    Dropped(ArmyId),
    /// Post-desync diagnostics: the sender's state summary at the desync turn.
    DesyncSummary { turn: u64, tick: u64, hash: u64, text: String },
    /// Host-generated ([`SYSTEM_SENDER`]): all peers switch `input_delay` at this turn boundary.
    InputDelay(u8),
    /// Phase 45, host-generated ([`SYSTEM_SENDER`]): the dropped `army`'s player rejoined; the
    /// takeover AI hands control back at the start of `turn` (its packets count from then).
    Rejoined { army: ArmyId, turn: u64 },
    /// Phase 65: the sender's host-migration listener (UI-only for the sim; every peer keeps
    /// the latest address per army so it can reach the next host if the relay drops).
    MigrateAddr(SocketAddr),
}

/// Phase 110: the text of a chat control (for [`crate::chat::ChatThrottle`]).
pub fn chat_text(c: &NetControl) -> Option<&str> {
    match c {
        NetControl::Chat { text, .. } => Some(text),
        _ => None,
    }
}

impl NetControl {
    /// Controls a peer may put in its own packet (the host strips everything else).
    pub fn peer_may_send(&self) -> bool {
        !matches!(self, NetControl::Dropped(_) | NetControl::InputDelay(_) | NetControl::Rejoined { .. })
    }
}

fn encode_control(out: &mut Vec<u8>, c: &NetControl) {
    match c {
        NetControl::Pause(p) => {
            out.push(1);
            out.push(u8::from(*p));
        }
        NetControl::Speed(s) => {
            out.push(2);
            out.extend_from_slice(&s.to_le_bytes());
        }
        NetControl::Chat { allies, text } => {
            out.push(3);
            crate::chat::encode_chat(out, *allies, text);
        }
        NetControl::Dropped(a) => {
            out.push(4);
            out.push(*a);
        }
        NetControl::DesyncSummary { turn, tick, hash, text } => {
            out.push(5);
            out.extend_from_slice(&turn.to_le_bytes());
            out.extend_from_slice(&tick.to_le_bytes());
            out.extend_from_slice(&hash.to_le_bytes());
            let t: String = text.chars().take(4000).collect();
            write_str(out, &t);
        }
        NetControl::InputDelay(d) => {
            out.push(6);
            out.push(*d);
        }
        NetControl::Rejoined { army, turn } => {
            out.push(7);
            out.push(*army);
            out.extend_from_slice(&turn.to_le_bytes());
        }
        NetControl::MigrateAddr(addr) => {
            out.push(8);
            crate::rendezvous::write_addr(out, *addr);
        }
    }
}

fn decode_control(data: &[u8], pos: &mut usize) -> Result<NetControl, String> {
    match read_u8(data, pos)? {
        1 => match read_u8(data, pos)? {
            0 => Ok(NetControl::Pause(false)),
            1 => Ok(NetControl::Pause(true)),
            b => Err(format!("invalid pause flag {b}")),
        },
        2 => Ok(NetControl::Speed(read_u32(data, pos)?)),
        3 => {
            let (allies, text) = crate::chat::decode_chat(data, pos)?;
            Ok(NetControl::Chat { allies, text })
        }
        4 => Ok(NetControl::Dropped(read_u8(data, pos)?)),
        5 => Ok(NetControl::DesyncSummary {
            turn: read_u64(data, pos)?,
            tick: read_u64(data, pos)?,
            hash: read_u64(data, pos)?,
            text: read_str(data, pos)?,
        }),
        6 => Ok(NetControl::InputDelay(read_u8(data, pos)?)),
        7 => Ok(NetControl::Rejoined { army: read_u8(data, pos)?, turn: read_u64(data, pos)? }),
        8 => Ok(NetControl::MigrateAddr(crate::rendezvous::read_addr(data, pos)?)),
        t => Err(format!("unknown net control tag {t}")),
    }
}

fn read_u16(data: &[u8], pos: &mut usize) -> Result<u16, String> {
    let lo = read_u8(data, pos)?;
    let hi = read_u8(data, pos)?;
    Ok(u16::from_le_bytes([lo, hi]))
}

// ---------------------------------------------------------------------------
// Framing & codecs
// ---------------------------------------------------------------------------

pub(crate) fn write_frame(stream: &mut TcpStream, payload: &[u8]) -> Result<(), String> {
    let len = u32::try_from(payload.len()).map_err(|_| "frame too large".to_string())?;
    let mut buf = Vec::with_capacity(4 + payload.len());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(payload);
    stream.write_all(&buf).map_err(|e| format!("net write: {e}"))?;
    stream.flush().map_err(|e| format!("net flush: {e}"))
}

pub(crate) fn read_frame(stream: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf).map_err(|e| format!("net read len: {e}"))?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(format!("invalid net frame length {len}"));
    }
    read_payload(stream, len).map_err(|e| format!("net read payload: {e}"))
}

/// Phase 95: reads exactly `len` bytes, growing the buffer as data arrives (a peer that
/// announces a large frame and sends nothing costs no up-front allocation).
pub(crate) fn read_payload(stream: &mut impl Read, len: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(len.min(64 * 1024));
    stream.take(len as u64).read_to_end(&mut buf)?;
    if buf.len() != len {
        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "frame truncated"));
    }
    Ok(buf)
}

/// Protocol v38: wire code of an AI level (stable; never reorder).
fn difficulty_code(d: crate::skirmish_ai::Difficulty) -> u8 {
    use crate::skirmish_ai::Difficulty::*;
    match d {
        Legacy => 0,
        Easy => 1,
        Normal => 2,
        Hard => 3,
        Adaptive => 4,
        Hard19 => 5,
        Hard52 => 6,
        StandinWeak => 7,
        StandinStrong => 8,
        Nemesis => 9,
        Fortress => 10,
    }
}

fn difficulty_from_code(c: u8) -> Result<crate::skirmish_ai::Difficulty, String> {
    use crate::skirmish_ai::Difficulty::*;
    Ok(match c {
        0 => Legacy,
        1 => Easy,
        2 => Normal,
        3 => Hard,
        4 => Adaptive,
        5 => Hard19,
        6 => Hard52,
        7 => StandinWeak,
        8 => StandinStrong,
        9 => Nemesis,
        10 => Fortress,
        _ => return Err(format!("invalid AI level {c} in handshake")),
    })
}

pub(crate) fn encode_handshake(h: &Handshake) -> Vec<u8> {
    let mut out = Vec::with_capacity(160);
    out.push(MSG_HANDSHAKE);
    out.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    write_str(&mut out, &h.map_id);
    out.extend_from_slice(&h.seed.to_le_bytes());
    out.extend_from_slice(&h.turn_ticks.to_le_bytes());
    out.extend_from_slice(&h.input_delay.to_le_bytes());
    out.extend_from_slice(&h.tick_limit.to_le_bytes());
    out.push(h.player_count as u8);
    out.push(h.assigned_army);
    out.extend_from_slice(&(h.setups.len() as u32).to_le_bytes());
    for s in &h.setups {
        write_str(&mut out, &s.name);
        out.extend_from_slice(&(s.faction as u32).to_le_bytes());
        out.extend_from_slice(&s.start.0.to_le_bytes());
        out.extend_from_slice(&s.start.1.to_le_bytes());
        out.push(s.team);
    }
    // Protocol v4/v16 (Phase 24/51): host-authoritative mod identities (synced on mismatch).
    crate::mods::encode_identities(&mut out, &h.mods);
    // Protocol v17 (Phase 45): first turn the receiver submits packets for.
    out.extend_from_slice(&h.join_turn.to_le_bytes());
    // Protocol v20 (Phase 70): co-op mission script.
    match &h.mission {
        Some(src) => {
            out.push(1);
            write_str(&mut out, src);
        }
        None => out.push(0),
    }
    // Protocol v21 (Phase 79): AI profile data every peer's AI slots must share.
    out.extend_from_slice(&crate::skirmish_ai::profiles_digest().to_le_bytes());
    // Protocol v23 (Phase 88): map content hash (0 = load by id, no map sync).
    out.extend_from_slice(&h.map_hash.to_le_bytes());
    // Protocol v25 (Phase 122): non-FA faction table.
    crate::faction::encode_wire(&mut out, &h.factions);
    // Protocol v26 (Phase 103): game options and mode.
    out.push(h.options.victory.code());
    out.extend_from_slice(&h.options.unit_cap.to_le_bytes());
    out.push(h.options.share.code());
    // Protocol v33 (Phase 197): economy-rank option.
    out.push(h.options.eco_ranks as u8);
    // Protocol v36 (Phase 277): income multipliers.
    out.push(h.options.mass_income_mult);
    out.push(h.options.energy_income_mult);
    match &h.game_mode {
        Some(src) => {
            out.push(1);
            write_str(&mut out, src);
        }
        None => out.push(0),
    }
    // Protocol v31 (Phase 157): the host's sim-data fingerprint.
    crate::sim_data::encode_wire(&mut out, &h.sim_data);
    // Protocol v37: seatless dedicated server.
    out.push(h.seatless as u8);
    // Protocol v38 (#117): AI level of every AI army.
    out.extend_from_slice(&(h.ai_levels.len() as u32).to_le_bytes());
    for d in &h.ai_levels {
        out.push(difficulty_code(*d));
    }
    out
}

pub(crate) fn decode_handshake(data: &[u8]) -> Result<Handshake, String> {
    let mut pos = 0;
    if read_u8(data, &mut pos)? != MSG_HANDSHAKE {
        return Err("expected handshake message".to_string());
    }
    let version = read_u32(data, &mut pos)?;
    if version != PROTOCOL_VERSION {
        return Err(format!("lockstep protocol mismatch: host v{version}, local v{PROTOCOL_VERSION}"));
    }
    let map_id = read_str(data, &mut pos)?;
    let seed = read_u64(data, &mut pos)?;
    let turn_ticks = read_u64(data, &mut pos)?;
    if !(1..=MAX_TURN_TICKS).contains(&turn_ticks) {
        return Err(format!("handshake turn length {turn_ticks} outside 1..={MAX_TURN_TICKS} ticks"));
    }
    // The client builds this many packets before the first turn.
    let input_delay = read_u64(data, &mut pos)?;
    if !(MIN_INPUT_DELAY..=MAX_INPUT_DELAY).contains(&input_delay) {
        return Err(format!("handshake input delay {input_delay} outside {MIN_INPUT_DELAY}..={MAX_INPUT_DELAY} turns"));
    }
    let tick_limit = read_u64(data, &mut pos)?;
    let player_count = read_u8(data, &mut pos)? as usize;
    let assigned_army = read_u8(data, &mut pos)?;
    let n = read_u32(data, &mut pos)? as usize;
    if n > crate::skirmish::MAX_ARMIES {
        return Err(format!("handshake lists {n} armies (max {})", crate::skirmish::MAX_ARMIES));
    }
    let mut setups = Vec::with_capacity(n);
    for _ in 0..n {
        let name = read_str(data, &mut pos)?;
        let faction = read_u32(data, &mut pos)? as usize;
        let x = read_i64(data, &mut pos)?;
        let y = read_i64(data, &mut pos)?;
        let team = read_u8(data, &mut pos)?;
        setups.push(ArmySetup { name, faction, start: (x, y), team });
    }
    let mods = crate::mods::decode_identities(data, &mut pos)?;
    let join_turn = read_u64(data, &mut pos)?;
    let mission = match read_u8(data, &mut pos)? {
        0 => None,
        _ => Some(read_str(data, &mut pos)?),
    };
    let ai_digest = read_u64(data, &mut pos)?;
    if ai_digest != crate::skirmish_ai::profiles_digest() {
        return Err(format!(
            "AI profile mismatch: host {ai_digest:016x}, local {:016x} (different data/ai/hard.profile)",
            crate::skirmish_ai::profiles_digest()
        ));
    }
    let map_hash = read_u64(data, &mut pos)?;
    let factions = crate::faction::decode_wire(data, &mut pos)?;
    let vc = read_u8(data, &mut pos)?;
    let victory =
        crate::skirmish::VictoryCondition::from_code(vc).ok_or_else(|| format!("unknown victory condition {vc}"))?;
    let unit_cap = read_u32(data, &mut pos)?;
    let sc = read_u8(data, &mut pos)?;
    let share =
        crate::skirmish::ShareCondition::from_code(sc).ok_or_else(|| format!("unknown share condition {sc}"))?;
    let eco_ranks = read_u8(data, &mut pos)? != 0;
    let mass_income_mult = read_u8(data, &mut pos)?;
    let energy_income_mult = read_u8(data, &mut pos)?;
    let range = crate::skirmish::INCOME_MULT_MIN..=crate::skirmish::INCOME_MULT_MAX;
    if !range.contains(&mass_income_mult) || !range.contains(&energy_income_mult) {
        return Err(format!(
            "income multiplier mismatch: host mass x{mass_income_mult} energy x{energy_income_mult} (allowed 1..=4)"
        ));
    }
    let options =
        crate::skirmish::GameOptions { victory, unit_cap, share, eco_ranks, mass_income_mult, energy_income_mult };
    let game_mode = match read_u8(data, &mut pos)? {
        0 => None,
        _ => Some(read_str(data, &mut pos)?),
    };
    let sim_data = crate::sim_data::decode_wire(data, &mut pos)?;
    let seatless = read_u8(data, &mut pos)? != 0;
    if player_count < 2 || player_count > setups.len() {
        return Err(format!("handshake player_count {player_count} invalid for {} armies", setups.len()));
    }
    // Protocol v38 (#117): AI levels. The count is untrusted: reject anything that is
    // neither empty (= all Normal) nor exactly one level per AI army before allocating.
    let ai_count = setups.len() - player_count;
    let n_ai = read_u32(data, &mut pos)? as usize;
    if n_ai > crate::skirmish::MAX_ARMIES || (n_ai != 0 && n_ai != ai_count) {
        return Err(format!("handshake lists {n_ai} AI levels for {ai_count} AI armies"));
    }
    let mut ai_levels = Vec::with_capacity(n_ai);
    for _ in 0..n_ai {
        ai_levels.push(difficulty_from_code(read_u8(data, &mut pos)?)?);
    }
    Ok(Handshake {
        sim_data,
        seatless,
        ai_levels,
        factions,
        map_hash,
        map_dir: None,
        options,
        game_mode,
        observers: 0,
        join_turn,
        map_id,
        seed,
        setups,
        player_count,
        turn_ticks,
        input_delay,
        tick_limit,
        assigned_army,
        mods,
        mission,
    })
}

// ---------------------------------------------------------------------------
// Phase 51: Handshake mod sync wire codecs & transfer
// ---------------------------------------------------------------------------

fn encode_mod_sync_req(indices: &[u32], want_map: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + indices.len() * 4);
    out.push(MSG_MOD_SYNC_REQ);
    out.extend_from_slice(&(indices.len() as u32).to_le_bytes());
    for &i in indices {
        out.extend_from_slice(&i.to_le_bytes());
    }
    // Protocol v23 (Phase 88): the peer lacks the map and asks for it too.
    out.push(u8::from(want_map));
    out
}

/// `(missing mod indices, wants the map)`.
fn decode_mod_sync_req(data: &[u8]) -> Result<(Vec<u32>, bool), String> {
    let mut pos = 0;
    if read_u8(data, &mut pos)? != MSG_MOD_SYNC_REQ {
        return Err("expected mod sync request message".to_string());
    }
    let n = read_u32(data, &mut pos)? as usize;
    if n > 256 {
        return Err(format!("mod sync request lists {n} mods (max 256)"));
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(read_u32(data, &mut pos)?);
    }
    let want_map = read_u8(data, &mut pos)? != 0;
    if pos != data.len() {
        return Err(format!("mod sync request has {} trailing bytes", data.len() - pos));
    }
    Ok((out, want_map))
}

fn encode_mod_chunk(mod_idx: u32, total_len: u32, offset: u32, chunk: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(13 + chunk.len());
    out.push(MSG_MOD_CHUNK);
    out.extend_from_slice(&mod_idx.to_le_bytes());
    out.extend_from_slice(&total_len.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(chunk);
    out
}

fn decode_mod_chunk(data: &[u8]) -> Result<(u32, u32, u32, &[u8]), String> {
    let mut pos = 0;
    if read_u8(data, &mut pos)? != MSG_MOD_CHUNK {
        return Err("expected mod bundle chunk message".to_string());
    }
    let mod_idx = read_u32(data, &mut pos)?;
    let total_len = read_u32(data, &mut pos)?;
    let offset = read_u32(data, &mut pos)?;
    Ok((mod_idx, total_len, offset, &data[pos..]))
}

fn encode_mod_sync_ack(ok: bool, err: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + err.len());
    out.push(MSG_MOD_SYNC_ACK);
    out.push(u8::from(ok));
    write_str(&mut out, err);
    out
}

fn decode_mod_sync_ack(data: &[u8]) -> Result<Result<(), String>, String> {
    let mut pos = 0;
    if read_u8(data, &mut pos)? != MSG_MOD_SYNC_ACK {
        return Err("expected mod sync ack message".to_string());
    }
    let ok = read_u8(data, &mut pos)? != 0;
    let err = read_str(data, &mut pos)?;
    if pos != data.len() {
        return Err(format!("mod sync ack has {} trailing bytes", data.len() - pos));
    }
    if ok { Ok(Ok(())) } else { Ok(Err(err)) }
}

/// Host side of the v16 handshake: sends `Handshake` (carrying `host_mods` identities),
/// reads the peer's missing-mod request, streams each requested bundle in 512 KiB chunks,
/// and waits for the peer's verified acknowledgement. Phase 88: a peer without the map gets
/// the map folder of `hs.map_dir` the same way (chunk index [`MAP_CHUNK_INDEX`]).
/// SEB-45: where one peer's START sync reports (`None` = the CLI path, silent).
pub type HostSyncSlot<'a> = Option<&'a crate::map_pack::HostSyncProgress>;

fn host_send_handshake_and_sync(
    stream: &mut PeerStream,
    hs: &Handshake,
    host_mods: &[crate::mods::Mod],
    slot: HostSyncSlot<'_>,
) -> Result<(), String> {
    let mut client_hs = hs.clone();
    client_hs.mods = host_mods.iter().map(crate::mods::Mod::identity).collect();
    stream.write_frame(&encode_handshake(&client_hs))?;
    let req_raw = stream.read_frame().map_err(|e| format!("mod sync request read failed: {e}"))?;
    // The peer answers: from here on the transfers get the full time.
    stream.set_read_timeout(Some(NET_TIMEOUT));
    // Phase 157: the peer refused the match (different FA data, AI profiles, protocol).
    if req_raw.first() == Some(&MSG_MOD_SYNC_ACK)
        && let Ok(Err(reason)) = decode_mod_sync_ack(&req_raw)
    {
        return Err(format!("{PEER_REFUSED}{reason}"));
    }
    let (missing, want_map) = decode_mod_sync_req(&req_raw)?;
    if missing.is_empty() && !want_map {
        return Ok(());
    }
    let report = |slot: HostSyncSlot<'_>, what: &str, done: usize, total: usize| {
        if let Some(s) = slot
            && let Ok(mut g) = s.lock()
        {
            *g = Some(crate::map_pack::HostTransfer {
                what: what.to_string(),
                done: done as u64,
                total: total as u64,
                finished: None,
            });
        }
    };
    let finish = |slot: HostSyncSlot<'_>, what: &str, total: usize, r: Result<(), String>| {
        if let Some(s) = slot
            && let Ok(mut g) = s.lock()
        {
            *g = Some(crate::map_pack::HostTransfer {
                what: what.to_string(),
                done: total as u64,
                total: total as u64,
                finished: Some(r),
            });
        }
    };
    let mut sent = vec![false; host_mods.len()];
    let mut last = ("sync".to_string(), 0usize);
    for idx in missing {
        let i = idx as usize;
        if i >= host_mods.len() {
            return Err(format!("peer requested invalid mod index {i} (host has {})", host_mods.len()));
        }
        if sent[i] {
            return Err(format!("peer requested duplicate mod index {i}"));
        }
        sent[i] = true;
        let bundle = crate::mods::encode_mod_bundle(&host_mods[i])?;
        let what = format!("mod {}", host_mods[i].uid);
        send_chunks(stream, idx, &bundle, &mut |done, total| report(slot, &what, done, total))?;
        last = (what, bundle.len());
    }
    if want_map {
        let (Some(dir), Some(want)) = (hs.map_dir.as_deref(), hs.map_identity()) else {
            return Err(format!("peer requested map {} but the host has no map folder to send", hs.map_id));
        };
        let bundle = crate::map_pack::encode_map_bundle(&want.id, dir)?;
        // The folder changed on disk since the lobby identified it: refuse rather than send
        // something the peer will reject anyway.
        let check = crate::map_pack::decode_map_bundle(&bundle, &want).map_err(|e| format!("host map: {e}"))?;
        drop(check);
        let what = format!("map {}", want.id);
        send_chunks(stream, MAP_CHUNK_INDEX, &bundle, &mut |done, total| report(slot, &what, done, total))?;
        last = (what, bundle.len());
    }
    let ack_raw = stream.read_frame().map_err(|e| format!("mod sync ack read failed: {e}"))?;
    // The slot keeps the last bundle sent (usually the map, else the last mod).
    let (what, total) = last;
    match decode_mod_sync_ack(&ack_raw)? {
        Ok(()) => {
            finish(slot, &what, total, Ok(()));
            Ok(())
        }
        Err(reason) => {
            let e = format!("peer rejected mod sync: {reason}");
            finish(slot, &what, total, Err(e.clone()));
            Err(e)
        }
    }
}

static HOST_LABEL: Mutex<Option<String>> = Mutex::new(None);

/// The name a CLI host (`farust host --code`) registers its lobby under at the rendezvous
/// (shown in friends' invites and the lobby list); "Host" until [`set_host_label`] names it.
pub fn set_host_label(name: &str) {
    *HOST_LABEL.lock().unwrap_or_else(|p| p.into_inner()) = Some(name.to_string());
}

fn host_label() -> String {
    HOST_LABEL.lock().unwrap_or_else(|p| p.into_inner()).clone().unwrap_or_else(|| "Host".to_string())
}

/// A way for another thread to call off a match that is still waiting for its clients (see
/// [`LockstepHost::bind_players_abortable`]).
#[derive(Clone, Default)]
pub struct CloseSignal(Arc<Mutex<Option<String>>>);

impl CloseSignal {
    /// Closes the match; `reason` is shown to the waiting clients in plain words.
    pub fn close(&self, reason: &str) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(reason.to_string());
    }

    pub fn reason(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// Accepts the next connection, polling `close`. `Ok(None)` once it is closed: the clients
/// connected so far (`clients`) have been told why and their links shut.
fn accept_unless_closed(
    listener: &TcpListener,
    close: &CloseSignal,
    clients: &mut Vec<(ArmyId, PeerStream)>,
    slot: usize,
) -> Result<Option<(TcpStream, SocketAddr)>, String> {
    listener.set_nonblocking(true).map_err(|e| format!("accept slot {slot} failed: {e}"))?;
    let result = loop {
        if let Some(reason) = close.reason() {
            let mut frame = vec![MSG_MATCH_CLOSED];
            write_str(&mut frame, &reason);
            for (_, ps) in clients.iter_mut() {
                if ps.write_frame(&frame).is_ok() {
                    // Closing a socket with unread data resets it and the notice is lost: let
                    // the client read it and hang up first (bounded).
                    if let PeerStream::Tcp(s) = ps {
                        let _ = s.shutdown(Shutdown::Write);
                    }
                    ps.set_read_timeout(Some(Duration::from_millis(500)));
                    while ps.read_frame().is_ok() {}
                }
                ps.shutdown();
            }
            clients.clear();
            break Ok(None);
        }
        match listener.accept() {
            Ok(accepted) => break Ok(Some(accepted)),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || connection_error(&e) => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Err(e) => break Err(format!("accept slot {slot} failed: {e}")),
        }
    };
    // The listener is shared with the rejoin spare: hand it back blocking, and the accepted
    // socket too (some platforms inherit the flag).
    let _ = listener.set_nonblocking(false);
    if let Ok(Some((s, _))) = &result {
        let _ = s.set_nonblocking(false);
    }
    result
}

/// Hands every connection of a non-blocking `listener` to `on_conn` (as a blocking socket) until
/// `stop` is set or `on_conn` returns `false`. An accept error (an aborted connection, a short
/// lack of file descriptors) is logged and accepting goes on: it must not end joins and rejoins
/// for the rest of the session.
pub(crate) fn accept_until_stopped(
    listener: &TcpListener,
    stop: &std::sync::atomic::AtomicBool,
    who: &str,
    on_conn: impl FnMut(TcpStream, SocketAddr) -> bool,
) {
    accept_loop(|| listener.accept(), stop, who, on_conn);
}

/// [`accept_until_stopped`] over any source of connections, so a test can inject errors.
fn accept_loop(
    mut accept: impl FnMut() -> std::io::Result<(TcpStream, SocketAddr)>,
    stop: &std::sync::atomic::AtomicBool,
    who: &str,
    mut on_conn: impl FnMut(TcpStream, SocketAddr) -> bool,
) {
    // A lasting error is reported once, not ten times a second.
    let mut last_error = None;
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        match accept() {
            Ok((s, addr)) => {
                last_error = None;
                let _ = s.set_nonblocking(false);
                if !on_conn(s, addr) {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let text = e.to_string();
                if last_error.as_ref() != Some(&text) {
                    eprintln!("{who}: accepting a connection failed, still listening: {text}");
                    last_error = Some(text);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// [`host_send_handshake_and_sync`] for a host that waits for players: `false` after logging
/// why and closing the connection when the peer refuses the match (Phase 157), hangs up, stays
/// silent or sends something else. The slot stays open for the next player; one bad connection
/// must not end the match for those who already joined.
fn host_handshake_or_turn_away(
    stream: &mut PeerStream,
    hs: &Handshake,
    host_mods: &[crate::mods::Mod],
    peer: SocketAddr,
) -> bool {
    stream.set_read_timeout(Some(FIRST_REPLY_TIMEOUT));
    let Err(e) = host_send_handshake_and_sync(stream, hs, host_mods, None) else {
        return true;
    };
    match peer_refusal(&e) {
        Some(reason) => eprintln!("  player from {peer} turned away: {reason}"),
        None => eprintln!("  connection from {peer} dropped, still waiting for players: {e}"),
    }
    stream.shutdown();
    false
}

/// Accept errors that concern one connection, not the listener.
fn connection_error(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionReset, Interrupted};
    matches!(e.kind(), ConnectionAborted | ConnectionReset | Interrupted)
}

/// Hashes this install's game data before connecting (kept in memory): a slow disk takes longer
/// than a waiting host's [`FIRST_REPLY_TIMEOUT`].
fn warm_sim_data() {
    let _ = crate::sim_data::fingerprint(&crate::map_pack::MapSyncCfg::user_default().game_dir);
}

fn send_chunks(
    stream: &mut PeerStream,
    idx: u32,
    bundle: &[u8],
    progress: &mut dyn FnMut(usize, usize),
) -> Result<(), String> {
    let total = u32::try_from(bundle.len()).map_err(|_| "bundle exceeds u32 length".to_string())?;
    let mut offset = 0usize;
    // SEB-45: report before the first chunk too, so a small bundle still shows up.
    progress(0, bundle.len());
    while offset < bundle.len() {
        let end = (offset + MOD_CHUNK_BYTES).min(bundle.len());
        stream.write_frame(&encode_mod_chunk(idx, total, offset as u32, &bundle[offset..end]))?;
        offset = end;
        progress(offset, bundle.len());
    }
    Ok(())
}

/// Receives one chunked bundle with index `idx` (≤ `max` bytes); `progress(done, total)` after
/// every chunk.
fn recv_chunks(
    stream: &mut PeerStream,
    idx: u32,
    what: &str,
    max: usize,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<Vec<u8>, String> {
    let mut buf: Vec<u8> = Vec::new();
    let mut expected_total: Option<usize> = None;
    loop {
        let raw = stream.read_frame().map_err(|e| format!("{what} download failed: {e}"))?;
        let (c_idx, total_len, offset, payload) = decode_mod_chunk(&raw)?;
        if c_idx != idx {
            return Err(format!("unexpected chunk index {c_idx} (expected {idx})"));
        }
        let total = total_len as usize;
        if total == 0 || total > max {
            return Err(format!("{what} size {total} exceeds {} MiB limit", max / (1024 * 1024)));
        }
        if let Some(prev) = expected_total {
            if prev != total {
                return Err(format!("{what} inconsistent bundle size {total} != {prev}"));
            }
        } else {
            expected_total = Some(total);
            buf.reserve(total.min(1024 * 1024));
        }
        if offset as usize != buf.len() || buf.len() + payload.len() > total {
            return Err(format!("{what} invalid chunk offset {offset} / len {}", payload.len()));
        }
        buf.extend_from_slice(payload);
        progress(buf.len(), total);
        if buf.len() == total {
            return Ok(buf);
        }
    }
}

/// Client side of the v16 handshake: given the already-read `MSG_HANDSHAKE` frame, requests
/// any missing host mods, verifies their content hashes against `hs.mods`, installs them into
/// `cache_dir`, and returns `(Handshake, synced_mods, downloaded_count)`. Phase 88: when the
/// host identified its map (`hs.map_hash`) and no local copy has that hash, the map is
/// requested, verified and installed into `maps.cache_dir`; `hs.map_dir` is the local copy.
fn client_finish_handshake_and_sync(
    stream: &mut PeerStream,
    first_frame: &[u8],
    local_mods: &[crate::mods::Mod],
    cache_dir: &Path,
    search_mods_dir: bool,
    maps: &crate::map_pack::MapSyncCfg,
) -> Result<(Handshake, Vec<crate::mods::Mod>, usize), String> {
    let mut hs = match decode_handshake(first_frame) {
        Ok(hs) => hs,
        Err(e) => {
            // Phase 157: tell the host why instead of just hanging up.
            let _ = stream.write_frame(&encode_mod_sync_ack(false, &e));
            return Err(e);
        }
    };
    // Phase 157: same FA data as the host, or refuse with the names of the files that differ.
    let local_data = if hs.sim_data.is_empty() { Vec::new() } else { crate::sim_data::fingerprint(&maps.game_dir) };
    if let Some(msg) = crate::sim_data::refusal(&crate::sim_data::compare(&hs.sim_data, &local_data)) {
        let _ = stream.write_frame(&encode_mod_sync_ack(false, &msg));
        return Err(msg);
    }
    let mut resolved: Vec<Option<crate::mods::Mod>> = vec![None; hs.mods.len()];
    let mut missing: Vec<u32> = Vec::new();
    for (i, want) in hs.mods.iter().enumerate() {
        if let Some(found) = crate::mods::find_local_mod(want, local_mods, cache_dir, search_mods_dir) {
            resolved[i] = Some(found);
        } else {
            missing.push(i as u32);
        }
    }
    let want_map = hs.map_identity();
    if let Some(w) = &want_map {
        // Phase 102: a generated map is regenerated from its seed (hash-verified) instead of
        // being transferred.
        hs.map_dir = crate::map_pack::find_or_generate_local_map(&maps.game_dir, &maps.cache_dir, w);
    }
    let need_map = want_map.is_some() && hs.map_dir.is_none();
    stream.write_frame(&encode_mod_sync_req(&missing, need_map))?;
    let nack = |stream: &mut PeerStream, msg: String| -> String {
        let _ = stream.write_frame(&encode_mod_sync_ack(false, &msg));
        msg
    };
    let downloaded = missing.len();
    for idx in missing {
        let i = idx as usize;
        let expected = &hs.mods[i];
        let what = format!("mod '{}'", expected.name);
        let buf = match recv_chunks(stream, idx, &what, crate::mods::MAX_MOD_BUNDLE_BYTES, &mut |_, _| {}) {
            Ok(b) => b,
            Err(e) => return Err(nack(stream, e)),
        };
        let mut decoded = match crate::mods::decode_mod_bundle(&buf, expected) {
            Ok(m) => m,
            Err(e) => return Err(nack(stream, e)),
        };
        match crate::mods::install_cached_mod(&decoded, cache_dir) {
            Ok(dir) => {
                decoded.dir = Some(dir);
                resolved[i] = Some(decoded);
            }
            Err(e) => return Err(nack(stream, e)),
        }
    }
    if let (true, Some(want)) = (need_map, want_map) {
        let what = format!("map '{}'", want.id);
        let report = |done: usize, total: usize, finished: Option<Result<(), String>>| {
            maps.report(crate::map_pack::Transfer {
                map: want.id.clone(),
                done: done as u64,
                total: total as u64,
                finished,
            });
        };
        report(0, 0, None);
        let got = recv_chunks(
            stream,
            MAP_CHUNK_INDEX,
            &what,
            crate::map_pack::MAX_MAP_BUNDLE_BYTES + 64 * 1024,
            &mut |d, t| report(d, t, None),
        )
        .and_then(|buf| {
            let n = buf.len();
            crate::map_pack::decode_map_bundle(&buf, &want).map(|b| (b, n))
        })
        .and_then(|(b, n)| crate::map_pack::install_synced_map(&b, &maps.cache_dir).map(|d| (d, n)));
        match got {
            Ok((dir, n)) => {
                report(n, n, Some(Ok(())));
                println!("synced map {} from host into {}", want, dir.display());
                hs.map_dir = Some(dir);
            }
            Err(e) => {
                report(0, 0, Some(Err(e.clone())));
                return Err(nack(stream, e));
            }
        }
    }
    if downloaded > 0 || need_map {
        stream.write_frame(&encode_mod_sync_ack(true, ""))?;
    }
    let synced: Vec<crate::mods::Mod> = resolved.into_iter().flatten().collect();
    Ok((hs, synced, downloaded))
}

fn activate_synced_mods(hs: &Handshake, synced: Vec<crate::mods::Mod>, downloaded: usize) {
    if downloaded > 0 {
        let names: Vec<String> = synced.iter().map(|m| m.identity().to_string()).collect();
        println!("synced {downloaded} mod(s) from host: {}", names.join(", "));
    }
    if !hs.mods.is_empty() || crate::mods::active_identities() != hs.mods {
        crate::mods::set_active_mods(synced);
    }
}

fn encode_turn(p: &TurnPacket) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.push(MSG_TURN);
    out.extend_from_slice(&p.turn.to_le_bytes());
    out.extend_from_slice(&p.hash.to_le_bytes());
    out.extend_from_slice(&(p.commands.len() as u32).to_le_bytes());
    for cmd in &p.commands {
        encode_command(&mut out, cmd);
    }
    let n = p.controls.len().min(MAX_CONTROLS);
    out.extend_from_slice(&(n as u16).to_le_bytes());
    for c in p.controls.iter().take(n) {
        encode_control(&mut out, c);
    }
    out
}

fn decode_turn(data: &[u8]) -> Result<TurnPacket, String> {
    let mut pos = 0;
    if read_u8(data, &mut pos)? != MSG_TURN {
        return Err("expected turn packet".to_string());
    }
    let turn = read_u64(data, &mut pos)?;
    let hash = read_u64(data, &mut pos)?;
    let n = read_u32(data, &mut pos)? as usize;
    let mut commands = Vec::with_capacity(crate::replay::bounded_capacity(n, data, pos, 5));
    for _ in 0..n {
        commands.push(decode_command(data, &mut pos)?);
    }
    let nc = read_u16(data, &mut pos)? as usize;
    if nc > MAX_CONTROLS {
        return Err(format!("turn packet lists {nc} controls"));
    }
    let mut controls = Vec::with_capacity(nc);
    for _ in 0..nc {
        controls.push(decode_control(data, &mut pos)?);
    }
    if pos != data.len() {
        return Err(format!("turn packet has {} trailing bytes", data.len() - pos));
    }
    Ok(TurnPacket { turn, hash, commands, controls })
}

pub(crate) fn encode_turn_bundle(b: &TurnBundle) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    out.push(MSG_TURN_BUNDLE);
    out.extend_from_slice(&b.turn.to_le_bytes());
    out.push(b.hashes.len().min(255) as u8);
    for &(army, hash) in b.hashes.iter().take(255) {
        out.push(army);
        out.extend_from_slice(&hash.to_le_bytes());
    }
    out.push(b.batches.len().min(255) as u8);
    for (army, cmds) in b.batches.iter().take(255) {
        out.push(*army);
        out.extend_from_slice(&(cmds.len() as u32).to_le_bytes());
        for cmd in cmds {
            encode_command(&mut out, cmd);
        }
    }
    let n = b.controls.len().min(MAX_CONTROLS);
    out.extend_from_slice(&(n as u16).to_le_bytes());
    for (army, c) in b.controls.iter().take(n) {
        out.push(*army);
        encode_control(&mut out, c);
    }
    out
}

fn decode_turn_bundle(data: &[u8]) -> Result<TurnBundle, String> {
    let mut pos = 0;
    let kind = read_u8(data, &mut pos)?;
    if kind == MSG_MATCH_CLOSED {
        return Err(read_str(data, &mut pos)?);
    }
    if kind != MSG_TURN_BUNDLE {
        return Err("expected turn bundle packet".to_string());
    }
    let turn = read_u64(data, &mut pos)?;
    let nh = read_u8(data, &mut pos)? as usize;
    let mut hashes = Vec::with_capacity(nh);
    for _ in 0..nh {
        let army = read_u8(data, &mut pos)?;
        let hash = read_u64(data, &mut pos)?;
        hashes.push((army, hash));
    }
    let nb = read_u8(data, &mut pos)? as usize;
    let mut batches = Vec::with_capacity(nb);
    for _ in 0..nb {
        let army = read_u8(data, &mut pos)?;
        let nc = read_u32(data, &mut pos)? as usize;
        let mut cmds = Vec::with_capacity(crate::replay::bounded_capacity(nc, data, pos, 5));
        for _ in 0..nc {
            cmds.push(decode_command(data, &mut pos)?);
        }
        batches.push((army, cmds));
    }
    let nc = read_u16(data, &mut pos)? as usize;
    if nc > MAX_CONTROLS {
        return Err(format!("turn bundle lists {nc} controls"));
    }
    let mut controls = Vec::with_capacity(nc);
    for _ in 0..nc {
        let army = read_u8(data, &mut pos)?;
        controls.push((army, decode_control(data, &mut pos)?));
    }
    if pos != data.len() {
        return Err(format!("turn bundle has {} trailing bytes", data.len() - pos));
    }
    Ok(canonicalize_bundle(TurnBundle { turn, hashes, batches, controls }))
}

/// Canonical execution order shared by all peers: hashes and batches sorted by ascending
/// `ArmyId`; duplicate army batches are merged (in arrival order) so per-army issue
/// order is preserved; empty batches are dropped. Controls are stably sorted by sender.
pub fn canonicalize_bundle(mut b: TurnBundle) -> TurnBundle {
    b.hashes.sort_by_key(|(a, _)| *a);
    b.hashes.dedup_by_key(|(a, _)| *a);
    b.controls.sort_by_key(|(a, _)| *a);
    // Stable sort keeps arrival order among equal armies.
    b.batches.sort_by_key(|(a, _)| *a);
    let mut merged: Vec<(ArmyId, Vec<Command>)> = Vec::with_capacity(b.batches.len());
    for (army, cmds) in b.batches {
        if cmds.is_empty() {
            continue;
        }
        match merged.last_mut() {
            Some((last, v)) if *last == army => v.extend(cmds),
            _ => merged.push((army, cmds)),
        }
    }
    b.batches = merged;
    b
}

/// Issues a bundle's commands into `world` in canonical order (for the next `step`).
pub fn issue_bundle(world: &mut Skirmish, bundle: &TurnBundle) {
    for (army, cmds) in &bundle.batches {
        for c in cmds {
            world.issue(*army, c.clone());
        }
    }
}

// ---------------------------------------------------------------------------
// Transports: star-topology host & client (TCP + reliable-ordered UDP)
// ---------------------------------------------------------------------------

/// Blocking per-turn exchange: submit the local packet, get the canonical bundle back.
pub trait TurnTransport: Send {
    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String>;

    /// Phase 64: reconnect state for the UI (auto-retrying clients only).
    fn link_status(&self) -> Option<LinkStatus> {
        None
    }

    /// Phase 200: the measured network round trips of this transport's links (shared with
    /// the UI; the transport itself moves onto the lockstep worker thread).
    fn ping_board(&self) -> Option<PingBoard> {
        None
    }
}

/// Transport abstraction so the lockstep core runs identically over TCP or reliable-ordered UDP.
pub enum PeerStream {
    Tcp(TcpStream),
    Udp(UdpChannel),
    /// Phase 200: a TCP link in the turn phase, read by a network thread that answers
    /// round-trip probes at once ([`PingLink`]).
    Pinged(PingLink),
}

impl PeerStream {
    pub fn write_frame(&mut self, payload: &[u8]) -> Result<(), String> {
        match self {
            PeerStream::Tcp(s) => write_frame(s, payload),
            PeerStream::Udp(c) => c.write_frame(payload),
            PeerStream::Pinged(l) => l.write_frame(payload),
        }
    }

    /// The next frame that is not Phase 200 link traffic (a ping reaching a link that has no
    /// network thread yet is answered here; table frames are dropped).
    pub fn read_frame(&mut self) -> Result<Vec<u8>, String> {
        self.read_frame_with(None)
    }

    /// [`Self::read_frame`] that hands the host's ping table to `board`.
    pub(crate) fn read_frame_with(&mut self, board: Option<&PingBoard>) -> Result<Vec<u8>, String> {
        loop {
            let frame = match self {
                PeerStream::Tcp(s) => read_frame(s)?,
                PeerStream::Udp(c) => c.read_frame()?,
                PeerStream::Pinged(l) => return l.read_frame(),
            };
            if !ping::is_link_frame(&frame) {
                return Ok(frame);
            }
            self.link_frame(&frame, board);
        }
    }

    /// Handles a link frame read by the lockstep thread itself (plain TCP or UDP links).
    fn link_frame(&mut self, frame: &[u8], board: Option<&PingBoard>) {
        if let Some(pong) = ping::pong_for(frame) {
            let _ = self.write_frame(&pong);
        } else if frame[0] == ping::MSG_NET_PINGS
            && let (Some(b), Ok(table)) = (board, ping::decode_pings(frame))
        {
            b.set_via_host(table);
        }
    }

    /// Phase 200: registers this link's round trip on `board` as the link to `army`: a plain
    /// TCP link moves onto a [`PingLink`] (network reader + 1 Hz echo requests), a UDP link
    /// exposes its ack-based estimator. Called when the turn stream starts (and again for
    /// links replaced during the match); a no-op for links already registered.
    pub(crate) fn start_pings(&mut self, board: &PingBoard, army: ArmyId) {
        match self {
            PeerStream::Udp(c) => board.udp_link(army, c.stats_handle()),
            // Registered when it was converted.
            PeerStream::Pinged(_) => {}
            PeerStream::Tcp(s) => {
                let Ok(clone) = s.try_clone() else {
                    return;
                };
                let _ = s.set_nodelay(true);
                let read_timeout = s.read_timeout().ok().flatten();
                let est = board.echo_link(army);
                // Only a client's link to the host receives the host's table.
                let table = (army == HOST_ARMY).then(|| board.clone());
                match PingLink::start(clone, est, table, ping::PING_INTERVAL) {
                    Ok(mut link) => {
                        link.set_read_timeout(read_timeout);
                        *self = PeerStream::Pinged(link);
                    }
                    Err(e) => {
                        board.remove(army);
                        eprintln!("lockstep: no round-trip measurement on the link to army {army}: {e}");
                    }
                }
            }
        }
    }

    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) {
        match self {
            PeerStream::Tcp(s) => {
                let _ = s.set_read_timeout(timeout);
            }
            PeerStream::Udp(c) => c.set_read_timeout(timeout),
            PeerStream::Pinged(l) => l.set_read_timeout(timeout),
        }
    }

    /// SEB-15: a write deadline for links that can block on send (TCP only; UDP channel
    /// sends are queued and never block, pinged links own their writer thread).
    pub fn set_write_timeout(&mut self, timeout: Option<Duration>) {
        if let PeerStream::Tcp(s) = self {
            let _ = s.set_write_timeout(timeout);
        }
    }

    pub fn shutdown(&self) {
        match self {
            PeerStream::Tcp(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            PeerStream::Udp(c) => c.shutdown(),
            PeerStream::Pinged(l) => l.shutdown(),
        }
    }

    /// Test fault injection for a host that dies right after a send: closes the sending half
    /// and gives the peer a moment to read. An abrupt close with unread input resets the
    /// connection, and on Windows a reset discards what the peer had not read yet.
    #[cfg(test)]
    pub(crate) fn deliver_then_close(&self) {
        match self {
            PeerStream::Tcp(s) => {
                let _ = s.shutdown(Shutdown::Write);
            }
            PeerStream::Pinged(l) => l.shutdown_write(),
            PeerStream::Udp(_) => return,
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    /// UDP `(srtt_ms, rttvar_ms)` for the adaptive input delay. Phase 200 leaves TCP links out
    /// on purpose (their echo RTT is shown, not yet fed to the delay controller).
    pub fn rtt_stats(&self) -> Option<(f64, f64)> {
        match self {
            PeerStream::Tcp(_) | PeerStream::Pinged(_) => None,
            PeerStream::Udp(c) => c.rtt_stats(),
        }
    }

    pub fn netem_stats(&self) -> Option<NetemStats> {
        match self {
            PeerStream::Tcp(_) | PeerStream::Pinged(_) => None,
            PeerStream::Udp(c) => Some(c.netem_stats()),
        }
    }

    pub fn is_udp(&self) -> bool {
        matches!(self, PeerStream::Udp(_))
    }
}

/// Computes the target lockstep `input_delay` (in turns) from measured `(srtt_ms, rttvar_ms)`.
///
/// Uses `srtt + 2 * rttvar` against half a nominal turn (`turn_ticks * 50 ms`, i.e. 150 ms for
/// `TURN_TICKS = 3`), clamped to `[ADAPTIVE_MIN_DELAY, ADAPTIVE_MAX_DELAY]` (`2..=8`).
/// Local/LAN/lossy-loopback links stay at `2` turns (`DEFAULT_INPUT_DELAY`); high-RTT links
/// automatically scale up to prevent stalls.
pub fn compute_adaptive_delay(srtt_ms: f64, rttvar_ms: f64, turn_ticks: u64) -> u64 {
    let effective_ms = srtt_ms.max(0.0) + 2.0 * rttvar_ms.max(0.0);
    let half_turn_ms = (turn_ticks.max(1) as f64) * 50.0;
    let raw = (effective_ms / half_turn_ms).ceil() as u64 + 1;
    raw.clamp(ADAPTIVE_MIN_DELAY, ADAPTIVE_MAX_DELAY)
}

/// Host-side adaptive input-delay controller with hysteresis to prevent oscillation.
#[derive(Debug, Clone)]
pub struct AdaptiveDelayController {
    pub enabled: bool,
    pub current_delay: u64,
    pub turn_ticks: u64,
    last_eval_turn: u64,
    low_streak: u8,
}

impl AdaptiveDelayController {
    pub fn new(enabled: bool, initial_delay: u64, turn_ticks: u64) -> Self {
        Self {
            enabled,
            current_delay: initial_delay.clamp(MIN_INPUT_DELAY, MAX_INPUT_DELAY),
            turn_ticks: turn_ticks.max(1),
            last_eval_turn: 0,
            low_streak: 0,
        }
    }

    /// Evaluates worst-peer `(srtt_ms, rttvar_ms)` at `turn`; returns `Some(new_delay)` only
    /// when a synchronized delay change should be emitted in this turn's bundle.
    pub fn maybe_adjust(&mut self, turn: u64, worst_srtt_ms: f64, worst_rttvar_ms: f64) -> Option<u64> {
        if !self.enabled || turn < 4 || turn.saturating_sub(self.last_eval_turn) < ADAPTIVE_EVAL_INTERVAL {
            return None;
        }
        self.last_eval_turn = turn;
        let desired = compute_adaptive_delay(worst_srtt_ms, worst_rttvar_ms, self.turn_ticks);
        if desired > self.current_delay {
            self.low_streak = 0;
            self.current_delay = desired;
            return Some(desired);
        }
        if desired < self.current_delay {
            let effective_ms = worst_srtt_ms.max(0.0) + 2.0 * worst_rttvar_ms.max(0.0);
            let half_turn_ms = (self.turn_ticks as f64) * 50.0;
            let down_threshold = ((self.current_delay.saturating_sub(2)) as f64) * half_turn_ms;
            if effective_ms + 30.0 <= down_threshold.max(half_turn_ms) {
                self.low_streak = self.low_streak.saturating_add(1);
                if self.low_streak >= ADAPTIVE_DOWN_HYSTERESIS {
                    self.low_streak = 0;
                    self.current_delay = self.current_delay.saturating_sub(1).max(ADAPTIVE_MIN_DELAY);
                    return Some(self.current_delay);
                }
            } else {
                self.low_streak = 0;
            }
        } else {
            self.low_streak = 0;
        }
        None
    }
}

pub struct LockstepHost {
    clients: Vec<(ArmyId, PeerStream)>,
    pub local_army: ArmyId,
    next_turn: u64,
    adaptive: AdaptiveDelayController,
    /// Phase 45 reconnect / late-join state (TCP direct hosts, see [`LockstepHost::enable_rejoin`]).
    rejoin: RejoinState,
    /// Phase 110: in-game chat flood guard (lines past the limit never reach a bundle).
    chat_throttle: crate::chat::ChatThrottle,
    /// Phase 200: round trips of every client link, and when the table last went out.
    pings: PingBoard,
    pings_sent: Option<Instant>,
    /// Test hook: at this turn send the bundle only to these armies, then die
    /// (SEB-28: the original host dying mid-broadcast; mirrors `Relay::die_at`).
    #[cfg(test)]
    die_at: Option<(u64, Vec<ArmyId>)>,
}

/// Phase 45: host-side reconnect & late-join bookkeeping.
#[derive(Default)]
struct RejoinState {
    /// Phase 64: the match's connection sources (TCP listener, UDP mux, invite-code
    /// registration) kept for rejoins until [`LockstepHost::enable_rejoin`].
    spare: RejoinSources,
    hs: Option<Handshake>,
    /// `(stream, requested army)` from the rejoin acceptor.
    rx: Option<Receiver<(PeerStream, ArmyId)>>,
    /// Phase 64: accept threads (TCP, UDP, relay tunnels) + the kept rendezvous registration.
    acceptor: Option<rejoin::RejoinAcceptor>,
    /// How long a turn is held for a dropped player to reconnect before the AI takes over.
    grace: Duration,
    /// Every broadcast bundle (encoded), turn 0 onwards: the history a rejoiner re-simulates.
    log: Vec<Vec<u8>>,
    /// First turn the host reads packets from a late joiner.
    listen_from: BTreeMap<ArmyId, u64>,
    /// Dropped player armies currently run by the takeover AI.
    ai_armies: Vec<ArmyId>,
    next_observer: ArmyId,
    deferred: Vec<(PeerStream, ArmyId)>,
    /// `(turn, army)` of peers that reconnected (in the grace window or later).
    rejoins: Vec<(u64, ArmyId)>,
}

fn encode_rejoin(army: ArmyId) -> Vec<u8> {
    let mut out = vec![MSG_REJOIN];
    out.extend_from_slice(&PROTOCOL_VERSION.to_le_bytes());
    out.push(army);
    out
}

fn decode_rejoin(data: &[u8]) -> Result<ArmyId, String> {
    let mut pos = 0;
    if read_u8(data, &mut pos)? != MSG_REJOIN {
        return Err("expected rejoin request".to_string());
    }
    let v = read_u32(data, &mut pos)?;
    if v != PROTOCOL_VERSION {
        return Err(format!("rejoin protocol mismatch: peer v{v}, host v{PROTOCOL_VERSION}"));
    }
    read_u8(data, &mut pos)
}

/// Sends the rejoin state (handshake + turn history) on a fresh link: shared by the
/// original host ([`LockstepHost::send_rejoin_state`]) and a migrated host serving a peer
/// that never received bundle 0 (SEB-28).
pub(crate) fn send_rejoin_state_to(
    mut stream: PeerStream,
    hs: &Handshake,
    log: &[Vec<u8>],
    army: ArmyId,
    join_turn: u64,
) -> Result<PeerStream, String> {
    let mut h = hs.clone();
    h.assigned_army = army;
    h.join_turn = join_turn;
    if let PeerStream::Tcp(s) = &stream {
        let _ = s.set_nodelay(true);
    }
    stream.set_read_timeout(Some(NET_TIMEOUT));
    stream.write_frame(&encode_handshake(&h))?;
    let mut hdr = vec![MSG_HISTORY];
    hdr.extend_from_slice(&(log.len() as u64).to_le_bytes());
    stream.write_frame(&hdr)?;
    for f in log {
        stream.write_frame(f)?;
    }
    Ok(stream)
}

impl LockstepHost {
    /// Enables or disables host-driven adaptive `input_delay` announcements.
    #[cfg(test)]
    pub fn set_adaptive_delay(&mut self, enabled: bool) {
        self.adaptive.enabled = enabled;
    }

    /// Returns the worst-peer `(srtt_ms, rttvar_ms)` across UDP peers, if available.
    pub fn worst_rtt_stats(&self) -> Option<(f64, f64)> {
        let mut worst: Option<(f64, f64)> = None;
        for (_, stream) in &self.clients {
            if let Some((srtt, var)) = stream.rtt_stats() {
                let score = srtt + 2.0 * var;
                if worst.is_none_or(|(ws, wv)| score > ws + 2.0 * wv) {
                    worst = Some((srtt, var));
                }
            }
        }
        worst
    }

    /// Returns Netem impairment counters from the host's UDP mux, if running over UDP.
    pub fn netem_stats(&self) -> Option<NetemStats> {
        self.clients.iter().find_map(|(_, s)| s.netem_stats())
    }

    /// Binds `addr`, accepts `hs.player_count - 1` remote clients (`2..=8` players) and
    /// sends each its [`Handshake`] (with `assigned_army` filled in). `on_join` is called
    /// after every accepted client with `(army, peer_addr)`.
    pub fn bind_players(
        addr: &str,
        hs: &Handshake,
        on_join: impl FnMut(ArmyId, SocketAddr),
    ) -> Result<(Self, SocketAddr), String> {
        Self::bind_players_abortable(addr, hs, &CloseSignal::default(), on_join)
    }

    /// [`Self::bind_players`] that another thread can call off: once `close` is given a reason
    /// the accept loop sends it to every client already connected (they report it in words) and
    /// returns it as the error.
    pub fn bind_players_abortable(
        addr: &str,
        hs: &Handshake,
        close: &CloseSignal,
        mut on_join: impl FnMut(ArmyId, SocketAddr),
    ) -> Result<(Self, SocketAddr), String> {
        let listener = TcpListener::bind(addr).map_err(|e| format!("failed to bind {addr}: {e}"))?;
        let local_addr = listener.local_addr().map_err(|e| format!("local_addr failed: {e}"))?;
        let spare = listener.try_clone().ok();
        let host_mods = crate::mods::active()?;
        let mut host = Self::accept_players_abortable(listener, hs, &host_mods, close, &mut on_join)?;
        host.rejoin.spare.tcp = spare;
        Ok((host, local_addr))
    }

    /// Phase 45: `(turn, army)` of every peer that reconnected so far.
    pub fn rejoins(&self) -> &[(u64, ArmyId)] {
        &self.rejoin.rejoins
    }

    /// Test hook: blocks until `n` late-join requests are queued for the next
    /// [`Self::adopt_late_joiners`] (or `timeout` passes) and returns how many are. Lets a
    /// test pin the turn they are adopted at instead of racing the accept thread.
    #[cfg(test)]
    fn wait_for_late_joiners(&mut self, n: usize, timeout: Duration) -> usize {
        let deadline = Instant::now() + timeout;
        while self.rejoin.deferred.len() < n {
            let Some(rx) = &self.rejoin.rx else { break };
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(req) => self.rejoin.deferred.push(req),
                Err(_) => break,
            }
        }
        self.rejoin.deferred.len()
    }

    /// Sends a rejoining peer its handshake (`join_turn`) and the full turn history.
    fn send_rejoin_state(&self, stream: PeerStream, army: ArmyId, join_turn: u64) -> Result<PeerStream, String> {
        let hs = self.rejoin.hs.as_ref().ok_or("rejoin disabled")?;
        send_rejoin_state_to(stream, hs, &self.rejoin.log, army, join_turn)
    }

    /// Phase 45: adopts queued late joiners at the start of `turn` (AI hand-back / observers).
    fn adopt_late_joiners(&mut self, turn: u64, controls: &mut Vec<(ArmyId, NetControl)>) {
        let Some(rx) = &self.rejoin.rx else {
            return;
        };
        let mut reqs = std::mem::take(&mut self.rejoin.deferred);
        reqs.extend(rx.try_iter());
        for (stream, want) in reqs {
            // Phase 64: a connected peer asking again lost its link (UDP / relay drops are
            // not always visible to the host): swap the link at this very turn.
            if self.clients.iter().any(|(a, _)| *a == want) {
                self.replace_link(want, stream, turn);
                continue;
            }
            let join = turn + self.adaptive.current_delay + 1;
            let army = if want == REJOIN_OBSERVER {
                if self.rejoin.next_observer >= REJOIN_OBSERVER - 1 {
                    continue;
                }
                self.rejoin.next_observer += 1;
                self.rejoin.next_observer - 1
            } else if self.rejoin.ai_armies.contains(&want)
                || (is_observer(want) && want != self.local_army && want < self.rejoin.next_observer)
            {
                // A dropped player, or (Phase 64) a dropped observer getting its seat back.
                want
            } else {
                eprintln!("lockstep host: rejected rejoin request for army {want} (not a dropped player)");
                continue;
            };
            match self.send_rejoin_state(stream, army, join) {
                Ok(ps) => {
                    self.clients.push((army, ps));
                    self.rejoin.listen_from.insert(army, join);
                    if is_observer(army) {
                        eprintln!("lockstep host: observer {army} joined the running match at turn {turn}");
                    } else {
                        self.rejoin.ai_armies.retain(|a| *a != army);
                        self.rejoin.rejoins.push((turn, army));
                        controls.push((SYSTEM_SENDER, NetControl::Rejoined { army, turn: join }));
                        eprintln!("lockstep host: army {army} rejoined; the AI hands back control at turn {join}");
                    }
                }
                Err(e) => eprintln!("lockstep host: rejoin of army {want} failed: {e}"),
            }
        }
    }

    /// Serves one rejoin request for `army` at the held `turn`: sends the handshake +
    /// history and reads its packet for `turn`. `None` means the request was unusable and
    /// the host should wait for (or serve) the next one.
    fn accept_rejoin(&mut self, stream: PeerStream, army: ArmyId, turn: u64) -> Option<(PeerStream, TurnPacket)> {
        let Ok(mut ps) = self.send_rejoin_state(stream, army, turn) else {
            return None;
        };
        match ps.read_frame().and_then(|raw| decode_turn(&raw)) {
            Ok(p) if p.turn == turn => {
                eprintln!("lockstep host: army {army} rejoined at turn {turn}; match resumes");
                self.rejoin.rejoins.push((turn, army));
                Some((ps, p))
            }
            Ok(p) => {
                eprintln!("lockstep host: rejoining army {army} sent turn {} (want {turn})", p.turn);
                None
            }
            Err(e) => {
                eprintln!("lockstep host: rejoining army {army} failed: {e}");
                None
            }
        }
    }

    /// Phase 45: holds `turn` for up to the grace period while the lost player `army`
    /// reconnects; returns its new stream and its packet for `turn`.
    fn await_rejoin(&mut self, army: ArmyId, turn: u64) -> Option<(PeerStream, TurnPacket)> {
        if self.rejoin.rx.is_none() || self.rejoin.grace.is_zero() || is_observer(army) {
            return None;
        }
        let grace = self.rejoin.grace;
        eprintln!(
            "lockstep host: army {army} lost at turn {turn}; holding the match up to {}s for it to rejoin",
            grace.as_secs()
        );
        let deadline = Instant::now() + grace;
        loop {
            // SEB-52: a request that arrived while the host was still reading the other
            // armies' packets was already drained into `deferred` — serve it instead of
            // waiting out the grace for a second request that never comes.
            if let Some(i) = self.rejoin.deferred.iter().position(|(_, want)| *want == army) {
                let (stream, _) = self.rejoin.deferred.remove(i);
                if let Some(done) = self.accept_rejoin(stream, army, turn) {
                    return Some(done);
                }
                continue;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let req = self.rejoin.rx.as_ref()?.recv_timeout(left.min(Duration::from_millis(250)));
            match req {
                Ok((stream, want)) if want == army => {
                    if let Some(done) = self.accept_rejoin(stream, army, turn) {
                        return Some(done);
                    }
                }
                Ok(other) => self.rejoin.deferred.push(other),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// Binds a UDP socket on `addr` (with optional `netem`), accepts `hs.player_count - 1`
    /// reliable-ordered UDP clients, and sends each its [`Handshake`].
    pub fn bind_players_udp(
        addr: &str,
        hs: &Handshake,
        netem: NetemConfig,
        mut on_join: impl FnMut(ArmyId, SocketAddr),
    ) -> Result<(Self, SocketAddr), String> {
        let mux = UdpMux::bind(addr, netem)?;
        let local_addr = mux.local_addr();
        let mut host = Self::accept_players_udp(mux.clone(), hs, &mut on_join)?;
        host.rejoin.spare.udp = Some(mux);
        Ok((host, local_addr))
    }

    /// Accepts `hs.player_count - 1` reliable-ordered UDP clients on an already-bound [`UdpMux`].
    pub fn accept_players_udp(
        mux: Arc<UdpMux>,
        hs: &Handshake,
        on_join: &mut dyn FnMut(ArmyId, SocketAddr),
    ) -> Result<Self, String> {
        let n = hs.player_count;
        if !(2..=8).contains(&n) {
            return Err(format!("player count {n} out of range 2..=8"));
        }
        refuse_seatless(hs)?;
        if hs.setups.len() < n {
            return Err(format!("{n} players need at least {n} armies, got {}", hs.setups.len()));
        }
        let host_mods = crate::mods::active()?;
        mux.set_accepting(true);
        let mut clients = Vec::with_capacity(n - 1 + hs.observers);
        let mut slot = 1;
        while slot < n + hs.observers {
            let mut ch = mux.accept(None).map_err(|e| format!("udp accept slot {slot} failed: {e}"))?;
            let peer = ch.peer_addr();
            ch.set_read_timeout(Some(NET_TIMEOUT));
            let army = slot_army(slot, n);
            let mut client_hs = hs.clone();
            client_hs.assigned_army = army;
            let mut ps = PeerStream::Udp(ch);
            if !host_handshake_or_turn_away(&mut ps, &client_hs, &host_mods, peer) {
                continue;
            }
            on_join(army, peer);
            clients.push((army, ps));
            slot += 1;
        }
        mux.set_accepting(false);
        Ok(Self {
            clients,
            local_army: 0,
            next_turn: 0,
            adaptive: AdaptiveDelayController::new(true, hs.input_delay, hs.turn_ticks),
            rejoin: RejoinState::default(),
            chat_throttle: Default::default(),
            pings: Default::default(),
            pings_sent: None,
            #[cfg(test)]
            die_at: None,
        })
    }

    /// Binds BOTH UDP (reliable-ordered + NAT hole punching) and TCP (direct + relay fallback)
    /// and registers an invite code on `rendezvous_addr`. Each client connects over punched UDP
    /// when possible, or falls back transparently to TCP direct / TCP relay.
    pub fn bind_players_udp_with_code(
        addr: &str,
        rendezvous_addr: &str,
        hs: &Handshake,
        netem: NetemConfig,
        on_join: impl FnMut(ArmyId, SocketAddr, crate::rendezvous::ConnectVia),
    ) -> Result<(Self, SocketAddr, String), String> {
        Self::bind_players_udp_with_code_notify(addr, rendezvous_addr, hs, netem, |_| {}, on_join)
    }

    /// [`Self::bind_players_udp_with_code`] that reports the invite code (`on_code`) as soon
    /// as it is registered, before the players join.
    pub fn bind_players_udp_with_code_notify(
        addr: &str,
        rendezvous_addr: &str,
        hs: &Handshake,
        netem: NetemConfig,
        on_code: impl FnOnce(&str),
        on_join: impl FnMut(ArmyId, SocketAddr, crate::rendezvous::ConnectVia),
    ) -> Result<(Self, SocketAddr, String), String> {
        let mut once = Some(on_code);
        let mut on_code = |code: &str| {
            if let Some(f) = once.take() {
                f(code);
            }
            Ok(())
        };
        Self::bind_players_udp_with_code_opts(addr, rendezvous_addr, hs, netem, &mut on_code, None, on_join)
    }

    /// SEB-40: [`Self::bind_players_udp_with_code_notify`] that hands the registered code
    /// to `on_code` (fallibly, before accepting) and gives up when not every player
    /// connected within `accept_timeout` (mirrors [`Self::bind_players_with_code_opts`]).
    pub fn bind_players_udp_with_code_opts(
        addr: &str,
        rendezvous_addr: &str,
        hs: &Handshake,
        netem: NetemConfig,
        on_code: &mut dyn FnMut(&str) -> Result<(), String>,
        accept_timeout: Option<Duration>,
        mut on_join: impl FnMut(ArmyId, SocketAddr, crate::rendezvous::ConnectVia),
    ) -> Result<(Self, SocketAddr, String), String> {
        let n = hs.player_count;
        if !(2..=8).contains(&n) {
            return Err(format!("player count {n} out of range 2..=8"));
        }
        refuse_seatless(hs)?;
        if hs.setups.len() < n {
            return Err(format!("{n} players need at least {n} armies, got {}", hs.setups.len()));
        }
        let listener = TcpListener::bind(addr).map_err(|e| format!("failed to bind {addr}: {e}"))?;
        let local_addr = listener.local_addr().map_err(|e| format!("local_addr failed: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking failed: {e}"))?;
        let spare_tcp = listener.try_clone().ok();

        let udp_mux = match UdpMux::bind(&local_addr.to_string(), netem.clone()) {
            Ok(m) => m,
            Err(_) => {
                let fallback = if local_addr.is_ipv4() {
                    if local_addr.ip().is_loopback() { "127.0.0.1:0" } else { "0.0.0.0:0" }
                } else if local_addr.ip().is_loopback() {
                    "[::1]:0"
                } else {
                    "[::]:0"
                };
                UdpMux::bind(fallback, netem)?
            }
        };
        udp_mux.set_accepting(true);

        let (tx, rx) = mpsc::channel::<(PeerStream, SocketAddr, crate::rendezvous::ConnectVia)>();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let (atx, astop) = (tx.clone(), stop.clone());
        let tcp_thread = std::thread::spawn(move || {
            accept_until_stopped(&listener, &astop, "host", |s, p| {
                atx.send((PeerStream::Tcp(s), p, crate::rendezvous::ConnectVia::Direct(p))).is_ok()
            });
        });

        let (utx, ustop, umux) = (tx.clone(), stop.clone(), udp_mux.clone());
        let udp_thread = std::thread::spawn(move || {
            while !ustop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok(ch) = umux.accept(Some(Duration::from_millis(50))) {
                    let p = ch.peer_addr();
                    if utx.send((PeerStream::Udp(ch), p, crate::rendezvous::ConnectVia::UdpPunched(p))).is_err() {
                        return;
                    }
                }
            }
        });

        let rtx = tx.clone();
        // Phase 64: relay tunnels opened during the match are re-routed to the rejoin acceptor.
        let route = rejoin::ConnRoute::new(move |s, p| {
            let _ = rtx.send((PeerStream::Tcp(s), p, crate::rendezvous::ConnectVia::Relayed(p)));
        });
        let relay = route.clone();
        let punch_mux = udp_mux.clone();
        let reg = crate::rendezvous::HostRegistration::register_with_udp(
            rendezvous_addr,
            local_addr,
            udp_mux.clone(),
            &host_label(),
            &hs.map_id,
            Duration::from_secs(4),
            Box::new(move |s, p| relay.deliver(s, p)),
            Box::new(move |token, targets| {
                let _ = punch_mux.start_punch(token, ROLE_HOST, targets, Duration::from_secs(3));
            }),
        );
        let reg = match reg {
            Ok(r) => r,
            Err(e) => {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                udp_mux.set_accepting(false);
                let _ = tcp_thread.join();
                let _ = udp_thread.join();
                return Err(e);
            }
        };
        let code = reg.code.clone();
        println!("Invite code: {code} (rendezvous {rendezvous_addr}, UDP punch + TCP relay)");

        let deadline = accept_timeout.map(|t| Instant::now() + t);
        let mut accept_all = || -> Result<Vec<(ArmyId, PeerStream)>, String> {
            on_code(&code)?;
            let host_mods = crate::mods::active()?;
            let mut clients = Vec::with_capacity(n - 1 + hs.observers);
            let mut slot = 1;
            while slot < n + hs.observers {
                let (mut stream, peer, via) = match deadline {
                    Some(d) => rx
                        .recv_timeout(d.saturating_duration_since(Instant::now()))
                        .map_err(|_| format!("accept slot {slot} failed: no player within the accept timeout"))?,
                    None => rx.recv().map_err(|_| format!("accept slot {slot} failed: listener closed"))?,
                };
                if let PeerStream::Tcp(s) = &stream {
                    let _ = s.set_nodelay(true);
                    let _ = s.set_write_timeout(Some(NET_TIMEOUT));
                }
                stream.set_read_timeout(Some(NET_TIMEOUT));
                let army = slot_army(slot, n);
                let mut client_hs = hs.clone();
                client_hs.assigned_army = army;
                if !host_handshake_or_turn_away(&mut stream, &client_hs, &host_mods, peer) {
                    continue;
                }
                on_join(army, peer, via);
                clients.push((army, stream));
                slot += 1;
            }
            Ok(clients)
        };
        let clients = match accept_all() {
            Ok(c) => c,
            Err(e) => {
                route.close();
                udp_mux.set_accepting(false);
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = tcp_thread.join();
                let _ = udp_thread.join();
                return Err(e);
            }
        };

        // Phase 64: the code stays registered (and the sockets open) for rejoins.
        route.close();
        udp_mux.set_accepting(false);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = tcp_thread.join();
        let _ = udp_thread.join();

        let has_udp = clients.iter().any(|(_, s)| s.is_udp());
        let mut host = Self {
            clients,
            local_army: 0,
            next_turn: 0,
            adaptive: AdaptiveDelayController::new(has_udp, hs.input_delay, hs.turn_ticks),
            rejoin: RejoinState::default(),
            chat_throttle: Default::default(),
            pings: Default::default(),
            pings_sent: None,
            #[cfg(test)]
            die_at: None,
        };
        host.rejoin.spare =
            RejoinSources { tcp: spare_tcp, udp: Some(udp_mux), registration: Some(reg), route: Some(route) };
        Ok((host, local_addr, code))
    }

    /// Binds `addr` AND registers an invite code on `rendezvous_addr`, accepting `hs.player_count - 1`
    /// players from either direct TCP or relayed tunnels. `on_join(army, peer_addr, relayed)`.
    pub fn bind_players_with_code(
        addr: &str,
        rendezvous_addr: &str,
        hs: &Handshake,
        on_join: impl FnMut(ArmyId, SocketAddr, bool),
    ) -> Result<(Self, SocketAddr, String), String> {
        Self::bind_players_with_code_opts(addr, rendezvous_addr, hs, &mut |_| Ok(()), None, on_join)
    }

    /// Phase 83: [`Self::bind_players_with_code`] that hands the registered code to `on_code`
    /// before accepting (a ranked host tells the matchmaker) and gives up when not every
    /// player connected within `accept_timeout`.
    pub fn bind_players_with_code_opts(
        addr: &str,
        rendezvous_addr: &str,
        hs: &Handshake,
        on_code: &mut dyn FnMut(&str) -> Result<(), String>,
        accept_timeout: Option<Duration>,
        mut on_join: impl FnMut(ArmyId, SocketAddr, bool),
    ) -> Result<(Self, SocketAddr, String), String> {
        let n = hs.player_count;
        if !(2..=8).contains(&n) {
            return Err(format!("player count {n} out of range 2..=8"));
        }
        refuse_seatless(hs)?;
        if hs.setups.len() < n {
            return Err(format!("{n} players need at least {n} armies, got {}", hs.setups.len()));
        }
        let listener = TcpListener::bind(addr).map_err(|e| format!("failed to bind {addr}: {e}"))?;
        let local_addr = listener.local_addr().map_err(|e| format!("local_addr failed: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking failed: {e}"))?;
        let spare_tcp = listener.try_clone().ok();

        let (tx, rx) = mpsc::channel::<(TcpStream, SocketAddr, bool)>();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (atx, astop) = (tx.clone(), stop.clone());
        let accept_thread = std::thread::spawn(move || {
            accept_until_stopped(&listener, &astop, "host", |s, p| atx.send((s, p, false)).is_ok());
        });

        let rtx = tx.clone();
        let route = rejoin::ConnRoute::new(move |s, p| {
            let _ = rtx.send((s, p, true));
        });
        let relay = route.clone();
        let reg = crate::rendezvous::HostRegistration::register(
            rendezvous_addr,
            local_addr,
            &host_label(),
            &hs.map_id,
            Duration::from_secs(4),
            Box::new(move |s, p| relay.deliver(s, p)),
        );
        let reg = match reg {
            Ok(r) => r,
            Err(e) => {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = accept_thread.join();
                return Err(e);
            }
        };
        let code = reg.code.clone();
        println!("Invite code: {code} (rendezvous {rendezvous_addr})");

        let deadline = accept_timeout.map(|t| Instant::now() + t);
        let mut accept_all = || -> Result<Vec<(ArmyId, PeerStream)>, String> {
            on_code(&code)?;
            let host_mods = crate::mods::active()?;
            let mut clients = Vec::with_capacity(n - 1 + hs.observers);
            let mut slot = 1;
            while slot < n + hs.observers {
                let (stream, peer, relayed) = match deadline {
                    Some(d) => rx
                        .recv_timeout(d.saturating_duration_since(Instant::now()))
                        .map_err(|_| format!("accept slot {slot} failed: no player within the accept timeout"))?,
                    None => rx.recv().map_err(|_| format!("accept slot {slot} failed: listener closed"))?,
                };
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(NET_TIMEOUT));
                let _ = stream.set_write_timeout(Some(NET_TIMEOUT));
                let army = slot_army(slot, n);
                let mut client_hs = hs.clone();
                client_hs.assigned_army = army;
                let mut ps = PeerStream::Tcp(stream);
                if !host_handshake_or_turn_away(&mut ps, &client_hs, &host_mods, peer) {
                    continue;
                }
                on_join(army, peer, relayed);
                clients.push((army, ps));
                slot += 1;
            }
            Ok(clients)
        };
        let clients = match accept_all() {
            Ok(c) => c,
            Err(e) => {
                route.close();
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = accept_thread.join();
                return Err(e);
            }
        };

        // Phase 64: the code stays registered (and the listener open) for rejoins.
        route.close();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = accept_thread.join();

        let mut host = Self {
            clients,
            local_army: 0,
            next_turn: 0,
            adaptive: AdaptiveDelayController::new(false, hs.input_delay, hs.turn_ticks),
            rejoin: RejoinState::default(),
            chat_throttle: Default::default(),
            pings: Default::default(),
            pings_sent: None,
            #[cfg(test)]
            die_at: None,
        };
        host.rejoin.spare = RejoinSources { tcp: spare_tcp, udp: None, registration: Some(reg), route: Some(route) };
        Ok((host, local_addr, code))
    }

    pub fn accept_players(
        listener: TcpListener,
        hs: &Handshake,
        on_join: &mut dyn FnMut(ArmyId, SocketAddr),
    ) -> Result<Self, String> {
        let host_mods = crate::mods::active()?;
        Self::accept_players_with_mods(listener, hs, &host_mods, on_join)
    }

    pub fn accept_players_with_mods(
        listener: TcpListener,
        hs: &Handshake,
        host_mods: &[crate::mods::Mod],
        on_join: &mut dyn FnMut(ArmyId, SocketAddr),
    ) -> Result<Self, String> {
        Self::accept_players_inner(listener, hs, host_mods, None, on_join)
    }

    /// [`Self::accept_players_with_mods`] that `close` can call off (see
    /// [`Self::bind_players_abortable`]).
    pub fn accept_players_abortable(
        listener: TcpListener,
        hs: &Handshake,
        host_mods: &[crate::mods::Mod],
        close: &CloseSignal,
        on_join: &mut dyn FnMut(ArmyId, SocketAddr),
    ) -> Result<Self, String> {
        Self::accept_players_inner(listener, hs, host_mods, Some(close), on_join)
    }

    fn accept_players_inner(
        listener: TcpListener,
        hs: &Handshake,
        host_mods: &[crate::mods::Mod],
        close: Option<&CloseSignal>,
        on_join: &mut dyn FnMut(ArmyId, SocketAddr),
    ) -> Result<Self, String> {
        let n = hs.player_count;
        // A seatless (dedicated) server has no army of its own: its clients are all `n` players.
        if !(2..=8).contains(&n) {
            return Err(format!("player count {n} out of range 2..=8"));
        }
        if hs.setups.len() < n {
            return Err(format!("{n} players need at least {n} armies, got {}", hs.setups.len()));
        }
        let mut clients = Vec::with_capacity(n + hs.observers);
        let mut slot = usize::from(!hs.seatless);
        while slot < n + hs.observers {
            let (stream, peer) = match close {
                None => match listener.accept() {
                    Ok(accepted) => accepted,
                    Err(e) if connection_error(&e) => continue,
                    Err(e) => return Err(format!("accept slot {slot} failed: {e}")),
                },
                Some(close) => match accept_unless_closed(&listener, close, &mut clients, slot)? {
                    Some(accepted) => accepted,
                    None => return Err(close.reason().unwrap_or_default()),
                },
            };
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(NET_TIMEOUT));
            let _ = stream.set_write_timeout(Some(NET_TIMEOUT));
            let army = slot_army(slot, n) + ArmyId::from(hs.seatless && slot >= n);
            let mut client_hs = hs.clone();
            client_hs.assigned_army = army;
            let mut ps = PeerStream::Tcp(stream);
            if !host_handshake_or_turn_away(&mut ps, &client_hs, host_mods, peer) {
                continue;
            }
            on_join(army, peer);
            clients.push((army, ps));
            slot += 1;
        }
        Ok(Self {
            clients,
            local_army: if hs.seatless { SERVER_ARMY } else { 0 },
            next_turn: 0,
            adaptive: AdaptiveDelayController::new(false, hs.input_delay, hs.turn_ticks),
            rejoin: RejoinState::default(),
            chat_throttle: Default::default(),
            pings: Default::default(),
            pings_sent: None,
            #[cfg(test)]
            die_at: None,
        })
    }
}

impl TurnTransport for LockstepHost {
    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
        let turn = self.next_turn;
        if pkt.turn != turn {
            return Err(format!("host submitted turn {} but expected {turn}", pkt.turn));
        }
        let mut hashes = Vec::with_capacity(self.clients.len() + 1);
        let mut batches = Vec::with_capacity(self.clients.len() + 1);
        let mut controls: Vec<(ArmyId, NetControl)> = Vec::new();
        hashes.push((self.local_army, pkt.hash));
        batches.push((self.local_army, pkt.commands));
        let local = self.local_army;
        controls.extend(pkt.controls.into_iter().filter(NetControl::peer_may_send).map(|c| (local, c)));
        // Phase 45: peers reconnecting after an AI takeover, and late observers.
        self.adopt_late_joiners(turn, &mut controls);
        // Phase 200: links (new ones too: rejoins, late observers) measure round trips.
        for (army, stream) in &mut self.clients {
            stream.start_pings(&self.pings, *army);
        }
        // Phase 21: a client that fails (EOF, socket error, read timeout, garbage, wrong
        // turn) is dropped instead of ending the match; the bundle announces it. Phase 45:
        // with rejoin enabled the turn is first held for the player to reconnect.
        let mut dropped: Vec<ArmyId> = Vec::new();
        for idx in 0..self.clients.len() {
            let army = self.clients[idx].0;
            if self.rejoin.listen_from.get(&army).is_some_and(|&j| turn < j) {
                continue;
            }
            let p = match self.read_client_turn(idx, turn) {
                Ok(p) if p.turn == turn => p,
                other => {
                    let why = match other {
                        Ok(p) => format!("sent turn {} at turn {turn}", p.turn),
                        Err(e) => e,
                    };
                    match self.await_rejoin(army, turn) {
                        Some((stream, p)) => {
                            self.clients[idx].1 = stream;
                            p
                        }
                        None => {
                            eprintln!("lockstep host: army {army} disconnected at turn {turn} ({why}); AI takes over");
                            dropped.push(army);
                            continue;
                        }
                    }
                }
            };
            hashes.push((army, p.hash));
            batches.push((army, p.commands));
            controls.extend(p.controls.into_iter().filter(NetControl::peer_may_send).map(|c| (army, c)));
        }
        if !dropped.is_empty() {
            self.clients.retain(|(a, _)| !dropped.contains(a));
            for &a in &dropped {
                self.pings.remove(a);
                self.rejoin.listen_from.remove(&a);
                if !is_observer(a) && !self.rejoin.ai_armies.contains(&a) {
                    self.rejoin.ai_armies.push(a);
                }
            }
            controls.extend(dropped.iter().map(|&a| (SYSTEM_SENDER, NetControl::Dropped(a))));
        }
        self.chat_throttle.filter(&mut controls, chat_text);
        // Phase 44: adaptive input delay announced at agreed turn boundary from measured RTT + jitter.
        if let Some((srtt, rttvar)) = self.worst_rtt_stats()
            && let Some(new_delay) = self.adaptive.maybe_adjust(turn, srtt, rttvar)
        {
            controls.push((SYSTEM_SENDER, NetControl::InputDelay(new_delay as u8)));
        }
        let bundle = canonicalize_bundle(TurnBundle { turn, hashes, batches, controls });
        let encoded = encode_turn_bundle(&bundle);
        if self.rejoin.rx.is_some() {
            self.rejoin.log.push(encoded.clone());
        }
        // Phase 200: about once per second the clients get the host's round trips (after the
        // bundle, so turn traffic is never held back by it).
        let table = if self.pings_sent.is_none_or(|t| t.elapsed() >= ping::PING_INTERVAL) {
            let direct = self.pings.direct();
            self.pings_sent = Some(Instant::now());
            (!direct.is_empty()).then(|| ping::encode_pings(&direct))
        } else {
            None
        };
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
            return Err(format!("host killed by the test at turn {turn}"));
        }
        for (army, stream) in &mut self.clients {
            if let Err(e) = stream.write_frame(&encoded) {
                // The next read fails too, so the drop is announced in the next bundle.
                eprintln!("lockstep host: send to army {army} failed: {e}");
                stream.shutdown();
            } else if let Some(t) = &table {
                let _ = stream.write_frame(t);
            }
        }
        self.next_turn += 1;
        Ok(bundle)
    }

    fn ping_board(&self) -> Option<PingBoard> {
        Some(self.pings.clone())
    }
}

pub struct LockstepClient {
    stream: PeerStream,
    pub local_army: ArmyId,
    next_turn: u64,
    /// Phase 45: packets of turns before this are re-simulated locally, never sent.
    silent_until: u64,
    /// Phase 45: turn history received on rejoin, consumed before the live stream.
    backlog: VecDeque<Vec<u8>>,
    /// Phase 200: round trip to the host and the host's table of the other links.
    pings: PingBoard,
}

impl LockstepClient {
    pub fn from_stream(mut stream: TcpStream) -> Result<(Self, Handshake), String> {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(NET_TIMEOUT));
        let _ = stream.set_write_timeout(Some(NET_TIMEOUT));
        let raw = read_frame(&mut stream)?;
        let (stream, hs) = if raw.first() == Some(&MSG_HANDSHAKE) {
            let local_mods = crate::mods::active().unwrap_or_default();
            let cache_dir = crate::mods::downloaded_mods_dir();
            let mut ps = PeerStream::Tcp(stream);
            let (hs, synced, dl) = client_finish_handshake_and_sync(
                &mut ps,
                &raw,
                &local_mods,
                &cache_dir,
                true,
                &crate::map_pack::MapSyncCfg::user_default(),
            )?;
            activate_synced_mods(&hs, synced, dl);
            (ps, hs)
        } else {
            // Phase 20: a menu-hosted lobby greets first; join it as an auto-ready peer.
            let mut ps = PeerStream::Tcp(stream);
            let hs = crate::net_lobby::auto_join(&mut ps, &raw)?;
            ps.set_read_timeout(Some(NET_TIMEOUT));
            ps.set_write_timeout(Some(NET_TIMEOUT));
            (ps, hs)
        };
        let client = Self {
            stream,
            local_army: hs.assigned_army,
            next_turn: 0,
            silent_until: 0,
            backlog: VecDeque::new(),
            pings: Default::default(),
        };
        Ok((client, hs))
    }

    /// Connects to `addr` using explicit `local_mods` and `cache_dir` (isolated from global mod
    /// state; used for tests and custom mod sandboxes).
    pub fn connect_with_mods(
        addr: &str,
        local_mods: &[crate::mods::Mod],
        cache_dir: &Path,
    ) -> Result<(Self, Handshake, Vec<crate::mods::Mod>), String> {
        Self::connect_with_sync(addr, local_mods, cache_dir, &crate::map_pack::MapSyncCfg::user_default())
    }

    /// Phase 88: [`Self::connect_with_mods`] with an explicit map lookup / cache setup.
    pub fn connect_with_sync(
        addr: &str,
        local_mods: &[crate::mods::Mod],
        cache_dir: &Path,
        maps: &crate::map_pack::MapSyncCfg,
    ) -> Result<(Self, Handshake, Vec<crate::mods::Mod>), String> {
        let mut stream = TcpStream::connect(addr).map_err(|e| format!("failed to connect {addr}: {e}"))?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(NET_TIMEOUT));
        let _ = stream.set_write_timeout(Some(NET_TIMEOUT));
        let raw = read_frame(&mut stream)?;
        let mut ps = PeerStream::Tcp(stream);
        let (hs, synced, _) = client_finish_handshake_and_sync(&mut ps, &raw, local_mods, cache_dir, false, maps)?;
        let client = Self {
            stream: ps,
            local_army: hs.assigned_army,
            next_turn: 0,
            silent_until: 0,
            backlog: VecDeque::new(),
            pings: Default::default(),
        };
        Ok((client, hs, synced))
    }

    pub fn from_udp(mut channel: UdpChannel) -> Result<(Self, Handshake), String> {
        channel.set_read_timeout(Some(NET_TIMEOUT));
        let raw = channel.read_frame()?;
        let mut ps = PeerStream::Udp(channel);
        // SEB-15: a UDP menu-hosted lobby greets first, like its TCP sibling in
        // `from_stream`; join it as an auto-ready peer.
        if raw.first() != Some(&MSG_HANDSHAKE) {
            let hs = crate::net_lobby::auto_join(&mut ps, &raw)?;
            let client = Self {
                stream: ps,
                local_army: hs.assigned_army,
                next_turn: 0,
                silent_until: 0,
                backlog: VecDeque::new(),
                pings: Default::default(),
            };
            return Ok((client, hs));
        }
        let local_mods = crate::mods::active().unwrap_or_default();
        let cache_dir = crate::mods::downloaded_mods_dir();
        let (hs, synced, dl) = client_finish_handshake_and_sync(
            &mut ps,
            &raw,
            &local_mods,
            &cache_dir,
            true,
            &crate::map_pack::MapSyncCfg::user_default(),
        )?;
        activate_synced_mods(&hs, synced, dl);
        let client = Self {
            stream: ps,
            local_army: hs.assigned_army,
            next_turn: 0,
            silent_until: 0,
            backlog: VecDeque::new(),
            pings: Default::default(),
        };
        Ok((client, hs))
    }

    pub fn connect(addr: &str) -> Result<(Self, Handshake), String> {
        warm_sim_data();
        let stream = TcpStream::connect(addr).map_err(|e| format!("failed to connect {addr}: {e}"))?;
        Self::from_stream(stream)
    }

    pub fn connect_udp(addr: &str, netem: NetemConfig, timeout: Duration) -> Result<(Self, Handshake), String> {
        warm_sim_data();
        let channel = UdpChannel::connect(addr, netem, timeout)?;
        Self::from_udp(channel)
    }

    pub fn connect_udp_retry(addr: &str, netem: NetemConfig, timeout: Duration) -> Result<(Self, Handshake), String> {
        warm_sim_data();
        let t0 = Instant::now();
        loop {
            // One connection attempt gets the whole remaining time: it resends its SYN every
            // 60 ms by itself, so a host that is not up yet is no reason to start over. Giving
            // up after 2 s and reconnecting on a fresh socket could leave the host with the
            // abandoned attempt accepted (its SYN_ACK late under load): the host then sent the
            // handshake into the void and waited `NET_TIMEOUT` on it.
            let left = timeout.saturating_sub(t0.elapsed()).max(Duration::from_millis(200));
            match Self::connect_udp(addr, netem.clone(), left) {
                Ok(c) => return Ok(c),
                Err(e) if t0.elapsed() >= timeout || handshake_refused(&e) => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    /// Connects via invite code trying UDP NAT hole punching first, then TCP direct / TCP relay.
    pub fn connect_code_udp_retry(
        rendezvous_addr: &str,
        code: &str,
        force_relay: bool,
        netem: NetemConfig,
        timeout: Duration,
    ) -> Result<(Self, Handshake, crate::rendezvous::ConnectVia), String> {
        let pref =
            if force_relay { crate::rendezvous::PathPref::Relay } else { crate::rendezvous::default_path_pref() };
        Self::connect_code_udp_retry_pref(rendezvous_addr, code, pref, netem, timeout)
    }

    /// [`Self::connect_code_udp_retry`] with an explicit path (SEB-138: the default is the relay;
    /// [`crate::rendezvous::PathPref::Direct`] tries UDP hole punching first).
    pub fn connect_code_udp_retry_pref(
        rendezvous_addr: &str,
        code: &str,
        pref: crate::rendezvous::PathPref,
        netem: NetemConfig,
        timeout: Duration,
    ) -> Result<(Self, Handshake, crate::rendezvous::ConnectVia), String> {
        warm_sim_data();
        let t0 = Instant::now();
        loop {
            match crate::rendezvous::connect_via_code_udp_pref(
                rendezvous_addr,
                code,
                pref,
                netem.clone(),
                Duration::from_secs(3),
                Duration::from_millis(800),
            ) {
                Ok((crate::rendezvous::RendezvousStream::Udp(ch), via)) => match Self::from_udp(ch) {
                    Ok((c, hs)) => return Ok((c, hs, via)),
                    Err(e) if t0.elapsed() >= timeout || handshake_refused(&e) => return Err(e),
                    Err(_) => std::thread::sleep(Duration::from_millis(80)),
                },
                Ok((crate::rendezvous::RendezvousStream::Tcp(s), via)) => match Self::from_stream(s) {
                    Ok((c, hs)) => return Ok((c, hs, via)),
                    Err(e) if t0.elapsed() >= timeout || handshake_refused(&e) => return Err(e),
                    Err(_) => std::thread::sleep(Duration::from_millis(80)),
                },
                Err(e) if e.contains("invalid invite code") || t0.elapsed() >= timeout => {
                    return Err(e);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    /// Connects to a host via `XXXX-XXXX` invite code (direct TCP first, automatic TCP relay fallback).
    pub fn connect_code_retry(
        rendezvous_addr: &str,
        code: &str,
        force_relay: bool,
        timeout: Duration,
    ) -> Result<(Self, Handshake, crate::rendezvous::ConnectVia), String> {
        let pref =
            if force_relay { crate::rendezvous::PathPref::Relay } else { crate::rendezvous::default_path_pref() };
        Self::connect_code_retry_pref(rendezvous_addr, code, pref, timeout)
    }

    /// [`Self::connect_code_retry`] with an explicit path (SEB-138: the default is the relay;
    /// [`crate::rendezvous::PathPref::Direct`] tries the host's own address first).
    pub fn connect_code_retry_pref(
        rendezvous_addr: &str,
        code: &str,
        pref: crate::rendezvous::PathPref,
        timeout: Duration,
    ) -> Result<(Self, Handshake, crate::rendezvous::ConnectVia), String> {
        warm_sim_data();
        let t0 = Instant::now();
        loop {
            match crate::rendezvous::connect_via_code_pref(rendezvous_addr, code, pref, Duration::from_millis(800)) {
                Ok((stream, via)) => match Self::from_stream(stream) {
                    Ok((c, hs)) => return Ok((c, hs, via)),
                    Err(e) if t0.elapsed() >= timeout || handshake_refused(&e) => return Err(e),
                    Err(_) => std::thread::sleep(Duration::from_millis(80)),
                },
                Err(e) if e.contains("invalid invite code") || t0.elapsed() >= timeout => {
                    return Err(e);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    /// Retries `connect` until it succeeds or `timeout` elapses (host may start later).
    /// Phase 45: reconnects to a running match on `addr` as `army` (or [`REJOIN_OBSERVER`]).
    /// Receives the handshake and the turn history; the caller re-simulates the history by
    /// running its lockstep loop as usual (packets before `hs.join_turn` are not sent).
    pub fn connect_rejoin(addr: &str, army: ArmyId) -> Result<(Self, Handshake), String> {
        Self::connect_rejoin_via(&Reconnect::Tcp(addr.to_string()), army)
    }

    /// [`Self::connect_rejoin`] retried until `timeout` (the host may still be busy).
    pub fn connect_rejoin_retry(addr: &str, army: ArmyId, timeout: Duration) -> Result<(Self, Handshake), String> {
        let t0 = Instant::now();
        loop {
            match Self::connect_rejoin(addr, army) {
                Ok(c) => return Ok(c),
                Err(e) if t0.elapsed() >= timeout || e.contains("mismatch") => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    pub fn connect_retry(addr: &str, timeout: Duration) -> Result<(Self, Handshake), String> {
        warm_sim_data();
        let t0 = Instant::now();
        loop {
            match Self::connect(addr) {
                Ok(c) => return Ok(c),
                Err(e) if t0.elapsed() >= timeout || handshake_refused(&e) => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    pub fn netem_stats(&self) -> Option<NetemStats> {
        self.stream.netem_stats()
    }
}

impl TurnTransport for LockstepClient {
    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
        let turn = self.next_turn;
        if pkt.turn != turn {
            return Err(format!("client submitted turn {} but expected {turn}", pkt.turn));
        }
        // Phase 200: the link to the host measures its round trip (a no-op once running).
        self.stream.start_pings(&self.pings, HOST_ARMY);
        if pkt.turn >= self.silent_until {
            self.stream.write_frame(&encode_turn(&pkt))?;
        }
        let raw = match self.backlog.pop_front() {
            Some(raw) => raw,
            None => self.stream.read_frame_with(Some(&self.pings)).map_err(|e| format!("host disconnected: {e}"))?,
        };
        let bundle = decode_turn_bundle(&raw)?;
        if bundle.turn != turn {
            return Err(format!(
                "lockstep turn mismatch on army {}: expected {turn}, got {}",
                self.local_army, bundle.turn
            ));
        }
        self.next_turn += 1;
        Ok(bundle)
    }

    fn ping_board(&self) -> Option<PingBoard> {
        Some(self.pings.clone())
    }
}

// ---------------------------------------------------------------------------
// Phase 20 pre-game lobby hooks (frames + lobby → lockstep handover; see net_lobby.rs)
// ---------------------------------------------------------------------------

pub(crate) fn lobby_write_frame(stream: &mut PeerStream, payload: &[u8]) -> Result<(), String> {
    stream.write_frame(payload)
}

pub(crate) fn lobby_read_frame(stream: &mut PeerStream) -> Result<Vec<u8>, String> {
    stream.read_frame()
}

/// Whether `data` is a lockstep [`Handshake`] frame.
pub(crate) fn lobby_is_handshake(data: &[u8]) -> bool {
    data.first() == Some(&MSG_HANDSHAKE)
}

/// Finishes a lockstep [`Handshake`] on an already-open lobby stream (TCP or UDP),
/// performing v16 automatic mod sync (downloading, hash-verifying, caching and activating
/// any missing host mods).
pub(crate) fn lobby_finish_handshake(stream: &mut PeerStream, first_frame: &[u8]) -> Result<Handshake, String> {
    lobby_finish_handshake_with(stream, first_frame, None, None).map(|(hs, _)| hs)
}

/// Phase 85: where a lobby client looks for / caches the host's mods. `None` in
/// [`lobby_finish_handshake_with`] = the process-wide enabled mods and the per-user cache,
/// and the synced mods are activated process-wide (the menu path).
#[derive(Debug, Clone)]
pub struct LobbyModSync {
    /// Mods already loaded on this client.
    pub local: Vec<crate::mods::Mod>,
    /// Download cache for missing mods.
    pub cache_dir: std::path::PathBuf,
    /// Also search the user's mods directory.
    pub search_mods_dir: bool,
}

/// Finishes the lockstep handshake on a lobby stream with an explicit mod sync setup; returns
/// the handshake and the mods of the match (host order). Phase 88: `maps` = where the host's
/// map is looked up / cached (`None` = the process-wide game dir and per-user cache).
pub(crate) fn lobby_finish_handshake_with(
    ps: &mut PeerStream,
    first_frame: &[u8],
    sync: Option<&LobbyModSync>,
    maps: Option<&crate::map_pack::MapSyncCfg>,
) -> Result<(Handshake, Vec<crate::mods::Mod>), String> {
    let default_maps;
    let maps = match maps {
        Some(m) => m,
        None => {
            default_maps = crate::map_pack::MapSyncCfg::user_default();
            &default_maps
        }
    };
    ps.set_read_timeout(Some(NET_TIMEOUT));
    ps.set_write_timeout(Some(NET_TIMEOUT));
    match sync {
        Some(cfg) => {
            let (hs, synced, dl) = client_finish_handshake_and_sync(
                ps,
                first_frame,
                &cfg.local,
                &cfg.cache_dir,
                cfg.search_mods_dir,
                maps,
            )?;
            if dl > 0 {
                let names: Vec<String> = synced.iter().map(|m| m.identity().to_string()).collect();
                println!("synced {dl} mod(s) from host: {}", names.join(", "));
            }
            Ok((hs, synced))
        }
        None => {
            let local_mods = crate::mods::active().unwrap_or_default();
            let cache_dir = crate::mods::downloaded_mods_dir();
            let (hs, synced, dl) =
                client_finish_handshake_and_sync(ps, first_frame, &local_mods, &cache_dir, true, maps)?;
            activate_synced_mods(&hs, synced.clone(), dl);
            Ok((hs, synced))
        }
    }
}

impl LockstepHost {
    /// SEB-15: the already-open peer streams of a lobby (TCP, UDP or a mix) become the
    /// lockstep links.
    ///
    /// SEB-45: peers are served on one thread each;
    /// `progress` carries the army-keyed [`HostSyncProgress`](crate::map_pack::HostSyncProgress) slots.
    pub fn from_lobby_streams(
        peers: Vec<(ArmyId, PeerStream)>,
        hs: &Handshake,
        host_mods: &[crate::mods::Mod],
        progress: &[(ArmyId, crate::map_pack::HostSyncProgress)],
    ) -> Result<Self, String> {
        let n = hs.player_count;
        if !(2..=8).contains(&n) || peers.len() + 1 != n {
            return Err(format!("lobby start with {} peers for {n} players", peers.len()));
        }
        let mut clients = Vec::with_capacity(peers.len());
        let mut errors: Vec<(ArmyId, String)> = Vec::new();
        std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(peers.len());
            for (army, stream) in peers {
                let slot = progress.iter().find(|(a, _)| *a == army).map(|(_, p)| p);
                handles.push((
                    army,
                    s.spawn(move || {
                        let mut ps = stream;
                        ps.set_read_timeout(Some(NET_TIMEOUT));
                        ps.set_write_timeout(Some(NET_TIMEOUT));
                        let mut client_hs = hs.clone();
                        client_hs.assigned_army = army;
                        host_send_handshake_and_sync(&mut ps, &client_hs, host_mods, slot).map(|()| ps)
                    }),
                ));
            }
            for (army, h) in handles {
                match h.join() {
                    Ok(Ok(ps)) => clients.push((army, ps)),
                    Ok(Err(e)) => errors.push((army, e)),
                    Err(_) => errors.push((army, "serve thread panicked".to_string())),
                }
            }
        });
        if !errors.is_empty() {
            errors.sort_by_key(|(a, _)| *a);
            let msg = errors.iter().map(|(a, e)| format!("army {a}: {e}")).collect::<Vec<_>>().join("; ");
            return Err(msg);
        }
        clients.sort_by_key(|(a, _)| *a);
        Ok(Self {
            clients,
            local_army: 0,
            next_turn: 0,
            adaptive: AdaptiveDelayController::new(false, hs.input_delay, hs.turn_ticks),
            rejoin: RejoinState::default(),
            chat_throttle: Default::default(),
            pings: Default::default(),
            pings_sent: None,
            #[cfg(test)]
            die_at: None,
        })
    }
}

impl LockstepClient {
    /// SEB-15: the client on a lobby stream of either transport (TCP or UDP) whose
    /// [`Handshake`] was already received.
    pub fn from_lobby_stream(stream: PeerStream, hs: &Handshake) -> Self {
        let mut stream = stream;
        stream.set_read_timeout(Some(NET_TIMEOUT));
        Self {
            stream,
            local_army: hs.assigned_army,
            next_turn: 0,
            silent_until: 0,
            backlog: VecDeque::new(),
            pings: Default::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Transport-independent lockstep core (turn scheduling + desync verification)
// ---------------------------------------------------------------------------

struct SentTurn {
    turn: u64,
    hash: u64,
    tick: u64,
    summary: String,
}

/// Desync diagnostics: which turn, at which tick, which armies disagreed.
#[derive(Debug, Clone)]
pub struct DesyncReport {
    pub turn: u64,
    pub tick: u64,
    pub local_army: ArmyId,
    pub local_hash: u64,
    pub mismatches: Vec<(ArmyId, u64)>,
    /// Every hash carried by the offending bundle.
    pub peer_hashes: Vec<(ArmyId, u64)>,
    pub summary: String,
    pub recent: Vec<String>,
}

impl fmt::Display for DesyncReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "LOCKSTEP DESYNC at turn {} (tick {}): local army {}={:016x}",
            self.turn, self.tick, self.local_army, self.local_hash
        )?;
        for (a, h) in &self.mismatches {
            write!(f, " vs army {a}={h:016x}")?;
        }
        write!(f, "\n  local state: {}", self.summary)?;
        if self.recent.is_empty() {
            write!(f, "\n  last commands: (none)")?;
        }
        for r in &self.recent {
            write!(f, "\n  last commands: {r}")?;
        }
        Ok(())
    }
}

/// Tick outcome of [`LockstepCore::tick`].
#[derive(Debug)]
pub enum TickOutcome {
    /// The next turn's bundle has not arrived; the sim did not advance.
    Stalled,
    /// One tick ran; contains 0, 1, or more turn packets when a turn completed (0 when shrinking
    /// adaptive `input_delay`, >1 when growing `input_delay`).
    Stepped(Vec<TurnPacket>),
    /// A synchronized pause is active: the turn advanced (null turn) but the simulation did
    /// not step; emitted packets follow the same rules as [`TickOutcome::Stepped`].
    Paused(Vec<TurnPacket>),
}

/// Issue #39: [`LockstepCore::tick_begin`]'s result.
pub(crate) enum TickBegin {
    /// Nothing to step (stalled, a paused null turn, or the match is over).
    Done(TickOutcome),
    /// One sim step to run with [`NetStep::run`], then [`LockstepCore::tick_finish`].
    Step(NetStep),
}

/// Issue #39: the stepping part of lockstep ticks (shared AI think, record, step, hash).
/// `Send`, so the sim worker can run it.
pub(crate) struct NetStep {
    shared_ais: Vec<ScriptedAi>,
    recorded: Vec<(u64, ArmyId, Command)>,
    /// `(tick, state hash)` after each step run.
    hashes: Vec<(u64, u64)>,
    /// Ticks to run: 1, or up to the rest of the current turn ([`NetHandle::job_ticks`]).
    ticks: u32,
    #[cfg(test)]
    perturb: Option<(u64, crate::skirmish::DebugPerturb)>,
}

impl NetStep {
    /// Exactly [`LockstepCore::tick`]'s step: the shared AI slots think, the pending commands
    /// are recorded, the world steps and is hashed.
    pub(crate) fn run(&mut self, world: &mut Skirmish) {
        self.run_with(world, |_, _| {}, |_, _| {});
    }

    /// [`Self::run`] for `ticks` ticks, all inside one turn (no turn start after the first,
    /// so no bundle and no control applies in between). Stops early once the match has a
    /// result (`PlaySession::step_sim` would not call the next tick). `before(i, world)` runs
    /// before step `i`, `after(world, commands)` after each step with the commands it applied.
    pub(crate) fn run_with(
        &mut self,
        world: &mut Skirmish,
        mut before: impl FnMut(u32, &Skirmish),
        mut after: impl FnMut(&Skirmish, &[(u64, ArmyId, Command)]),
    ) {
        for i in 0..self.ticks.max(1) {
            if i > 0 && world.result().is_some() {
                break;
            }
            before(i, world);
            for ai in &mut self.shared_ais {
                ai.think(world);
            }
            let t = world.tick();
            let from = self.recorded.len();
            self.recorded.extend(world.pending_view().iter().map(|(a, c)| (t, *a, c.clone())));
            world.step();
            #[cfg(test)]
            if let Some((at, p)) = &self.perturb
                && *at == world.tick()
            {
                world.debug_perturb(p);
            }
            self.hashes.push((world.tick(), world.state_hash()));
            after(world, &self.recorded[from..]);
        }
    }

    /// Ticks this step will run.
    pub(crate) fn ticks(&self) -> u32 {
        self.ticks.max(1)
    }

    /// Steps run so far.
    pub(crate) fn ticks_run(&self) -> u32 {
        self.hashes.len() as u32
    }
}

/// Session events for the UI ([`LockstepCore::drain_events`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetEvent {
    Chat {
        from: ArmyId,
        allies: bool,
        text: String,
    },
    Paused {
        by: ArmyId,
        paused: bool,
        pauses_left: u8,
    },
    PauseDenied {
        by: ArmyId,
    },
    Speed {
        by: ArmyId,
        speed: u32,
    },
    SpeedDenied {
        by: ArmyId,
    },
    Dropped {
        army: ArmyId,
        tick: u64,
    },
    /// Phase 45: a dropped player reconnected; the takeover AI handed control back.
    Rejoined {
        army: ArmyId,
        tick: u64,
    },
    InputDelay {
        turn: u64,
        delay: u64,
    },
}

/// A pause/speed/drop control as applied at a turn start — identical on every peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedControl {
    pub turn: u64,
    pub tick: u64,
    pub from: ArmyId,
    pub control: NetControl,
    pub accepted: bool,
}

pub struct LockstepCore {
    pub local_army: ArmyId,
    pub player_count: usize,
    pub turn_ticks: u64,
    pub input_delay: u64,
    next_submit: u64,
    next_recv: u64,
    next_exec: u64,
    tick_in_turn: u64,
    ready: VecDeque<TurnBundle>,
    sent: VecDeque<SentTurn>,
    history: VecDeque<TurnBundle>,
    outbox: Vec<Command>,
    shared_ais: Vec<ScriptedAi>,
    // Phase 21 match session state (all of it derived from the bundle stream, so equal on
    // every peer).
    outbox_controls: Vec<NetControl>,
    teams: Vec<u8>,
    dropped: Vec<ArmyId>,
    paused: bool,
    turn_paused: bool,
    speed: u32,
    pauses_used: BTreeMap<ArmyId, u8>,
    events: Vec<NetEvent>,
    applied: Vec<AppliedControl>,
    takeovers: Vec<(u64, ArmyId)>,
    /// Phase 45: announced AI hand-backs `(turn, army)` not yet due.
    pending_handbacks: Vec<(u64, ArmyId)>,
    /// Phase 45: `(tick, army)` hand-backs from the takeover AI to a rejoined player.
    handbacks: Vec<(u64, ArmyId)>,
    /// Synchronized `(turn, new_input_delay)` transitions applied at turn boundaries.
    delay_changes: Vec<(u64, u64)>,
    /// Every command applied to the local world `(tick, army, command)` (all sources).
    recorded: Vec<(u64, ArmyId, Command)>,
    checkpoints: Vec<(u64, u64)>,
    /// Phase 91: `(tick, state hash)` after every executed sim tick (the newest
    /// [`HASH_TRAIL_TICKS`]), written to desync dumps so `farust desync-bisect` can pinpoint
    /// the exact tick a peer's live state left the deterministic re-simulation.
    hash_trail: VecDeque<(u64, u64)>,
    /// Phase 91 test hook: perturb the world right after stepping to this tick (one peer
    /// only), the way a non-deterministic bug would.
    #[cfg(test)]
    pub(crate) debug_perturb: Option<(u64, crate::skirmish::DebugPerturb)>,
    /// Map id used for desync-dump replays.
    pub map_id: String,
    /// Desync dump base directory (default `savegame::data_dir("desyncs")`).
    pub dump_dir: Option<PathBuf>,
    /// Protocol v37: the match has no host army (see [`Handshake::seatless`]).
    seatless: bool,
}

impl LockstepCore {
    pub fn new(world: &Skirmish, local_army: ArmyId, player_count: usize, turn_ticks: u64, input_delay: u64) -> Self {
        // Phase 70: in a co-op operation only the mission's `ai D` armies get a shared AI (the
        // others are driven by the script alone), with their declared difficulty / style.
        let shared_ais = match world.mission() {
            Some(rt) => rt
                .mission
                .armies
                .iter()
                .filter(|d| d.index >= player_count)
                .filter_map(|d| match &d.control {
                    crate::mission::Control::Ai(diff) => Some(ScriptedAi::with_personality(
                        d.index as ArmyId,
                        diff.parse().unwrap_or_default(),
                        d.personality,
                    )),
                    _ => None,
                })
                .collect(),
            None => {
                world.armies().iter().filter(|a| a.id as usize >= player_count).map(|a| ScriptedAi::new(a.id)).collect()
            }
        };
        Self {
            local_army,
            player_count,
            turn_ticks: turn_ticks.max(1),
            input_delay: input_delay.max(1),
            next_submit: 0,
            next_recv: 0,
            next_exec: 0,
            tick_in_turn: 0,
            ready: VecDeque::new(),
            sent: VecDeque::new(),
            history: VecDeque::new(),
            outbox: Vec::new(),
            shared_ais,
            outbox_controls: Vec::new(),
            teams: world.armies().iter().map(|a| a.team).collect(),
            dropped: Vec::new(),
            paused: false,
            turn_paused: false,
            speed: 1,
            pauses_used: BTreeMap::new(),
            events: Vec::new(),
            applied: Vec::new(),
            takeovers: Vec::new(),
            pending_handbacks: Vec::new(),
            handbacks: Vec::new(),
            delay_changes: Vec::new(),
            recorded: Vec::new(),
            checkpoints: Vec::new(),
            hash_trail: VecDeque::new(),
            #[cfg(test)]
            debug_perturb: None,
            map_id: String::from("UNKNOWN"),
            dump_dir: None,
            seatless: false,
        }
    }

    pub fn from_handshake(world: &Skirmish, hs: &Handshake) -> Self {
        let mut core = Self::new(world, hs.assigned_army, hs.player_count, hs.turn_ticks, hs.input_delay);
        core.map_id = hs.map_id.clone();
        core.seatless = hs.seatless;
        // Protocol v38 (#117): every peer (fresh, rejoined, observer, broadcast, migrated)
        // runs the lobby's AI levels from the handshake itself.
        let levels: Vec<(crate::skirmish::ArmyId, crate::skirmish_ai::Difficulty)> = hs
            .ai_levels
            .iter()
            .enumerate()
            .map(|(i, d)| ((hs.player_count + i) as crate::skirmish::ArmyId, *d))
            .collect();
        core.set_ai_levels(&levels);
        core
    }

    /// AI-controlled army ids simulated identically on every peer.
    pub fn shared_ai_armies(&self) -> Vec<ArmyId> {
        self.shared_ais.iter().map(|a| a.army).collect()
    }

    /// Phase 171: per-army AI levels from the lobby (replaces shared AIs with
    /// `ScriptedAi::with_difficulty`; deterministic on every peer because all peers
    /// derive it from the same mirrored lobby state). No sim-rules change.
    pub fn set_ai_levels(&mut self, levels: &[(crate::skirmish::ArmyId, crate::skirmish_ai::Difficulty)]) {
        for ai in &mut self.shared_ais {
            if let Some((_, d)) = levels.iter().find(|(a, _)| *a == ai.army) {
                *ai = crate::skirmish_ai::ScriptedAi::with_difficulty(ai.army, *d);
            }
        }
    }

    /// Phase 171: difficulty of a shared AI army (tests / HUD).
    #[cfg(test)]
    pub fn shared_ai_difficulty(&self, army: crate::skirmish::ArmyId) -> Option<crate::skirmish_ai::Difficulty> {
        self.shared_ais.iter().find(|a| a.army == army).map(|a| a.difficulty)
    }

    fn make_packet(&mut self, world: &Skirmish) -> TurnPacket {
        let hash = world.state_hash();
        self.packet_with_hash(world, hash)
    }

    fn packet_with_hash(&mut self, world: &Skirmish, hash: u64) -> TurnPacket {
        let turn = self.next_submit;
        self.next_submit += 1;
        self.sent.push_back(SentTurn { turn, hash, tick: world.tick(), summary: world.desync_summary() });
        TurnPacket {
            turn,
            hash,
            commands: std::mem::take(&mut self.outbox),
            controls: std::mem::take(&mut self.outbox_controls),
        }
    }

    /// The first `input_delay` (empty) packets, all hashed at the initial state.
    pub fn prime(&mut self, world: &Skirmish) -> Vec<TurnPacket> {
        (0..self.input_delay).map(|_| self.make_packet(world)).collect()
    }

    /// Buffers locally issued commands for the next submitted turn.
    pub fn queue_local(&mut self, cmds: impl IntoIterator<Item = Command>) {
        self.outbox.extend(cmds);
    }

    /// Buffers a session control (pause / speed / chat) for the next submitted turn.
    pub fn queue_control(&mut self, c: NetControl) {
        if c.peer_may_send() && self.outbox_controls.len() < 64 {
            self.outbox_controls.push(c);
        }
    }

    /// Bundles received but not yet executed.
    pub fn buffered_turns(&self) -> usize {
        self.ready.len()
    }

    /// Turns submitted whose bundle has not arrived yet.
    pub fn in_flight_turns(&self) -> u64 {
        self.next_submit - self.next_recv
    }

    pub fn exec_turn(&self) -> u64 {
        self.next_exec
    }

    /// Next bundle turn this peer expects.
    pub fn received_turns(&self) -> u64 {
        self.next_recv
    }

    /// Synchronized pause state (as of the executing turn).
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Synchronized game speed (host controlled).
    #[cfg(test)]
    pub fn speed(&self) -> u32 {
        self.speed
    }

    pub fn pauses_left(&self, army: ArmyId) -> u8 {
        MAX_PAUSES_PER_PLAYER.saturating_sub(self.pauses_used.get(&army).copied().unwrap_or(0))
    }

    /// `(tick, army)` AI takeovers after disconnects.
    #[cfg(test)]
    pub fn takeovers(&self) -> &[(u64, ArmyId)] {
        &self.takeovers
    }

    /// Phase 45: `(tick, army)` hand-backs from the takeover AI to a rejoined player.
    #[cfg(test)]
    pub fn handbacks(&self) -> &[(u64, ArmyId)] {
        &self.handbacks
    }

    /// Synchronized `(turn, new_input_delay)` transitions applied identically on all peers.
    #[cfg(test)]
    pub fn delay_changes(&self) -> &[(u64, u64)] {
        &self.delay_changes
    }

    /// Applied pause/speed/drop controls in execution order.
    #[cfg(test)]
    pub fn applied_controls(&self) -> &[AppliedControl] {
        &self.applied
    }

    /// Every command applied to the local world so far.
    pub fn recorded_commands(&self) -> &[(u64, ArmyId, Command)] {
        &self.recorded
    }

    pub fn drain_events(&mut self) -> Vec<NetEvent> {
        std::mem::take(&mut self.events)
    }

    fn allied(&self, a: ArmyId, b: ArmyId) -> bool {
        a == b
            || matches!(
                (self.teams.get(a as usize), self.teams.get(b as usize)),
                (Some(x), Some(y)) if x == y
            )
    }

    /// Verifies a received bundle against the hash this peer submitted for that turn.
    pub fn receive(&mut self, bundle: TurnBundle) -> Result<(), Box<DesyncReport>> {
        // Disconnect notices first: a dropped army's hash is absent from this very bundle.
        for (from, c) in &bundle.controls {
            if let (SYSTEM_SENDER, NetControl::Dropped(a)) = (*from, c)
                && !self.dropped.contains(a)
            {
                self.dropped.push(*a);
            }
        }
        let expected = self.next_recv;
        let sent_idx = self.sent.iter().position(|s| s.turn == bundle.turn);
        let (local_hash, tick, summary) = sent_idx
            .map(|i| (self.sent[i].hash, self.sent[i].tick, self.sent[i].summary.clone()))
            .unwrap_or((0, 0, String::new()));
        let mut mismatches: Vec<(ArmyId, u64)> =
            bundle.hashes.iter().filter(|(a, h)| *a != self.local_army && *h != local_hash).copied().collect();
        let own_ok = bundle.hashes.iter().all(|(a, h)| *a != self.local_army || *h == local_hash);
        let present = bundle.hashes.len() + self.dropped.len() >= self.player_count;
        if bundle.turn != expected || sent_idx.is_none() || !own_ok || !present {
            mismatches.push((255, bundle.turn));
            let summary = format!(
                "protocol error: expected bundle turn {expected}, got {} with {} hashes{}",
                bundle.turn,
                bundle.hashes.len(),
                if own_ok { "" } else { " (own hash altered)" }
            );
            return Err(Box::new(self.report(
                bundle.turn,
                tick,
                local_hash,
                mismatches,
                bundle.hashes.clone(),
                summary,
            )));
        }
        if !mismatches.is_empty() {
            return Err(Box::new(self.report(
                bundle.turn,
                tick,
                local_hash,
                mismatches,
                bundle.hashes.clone(),
                summary,
            )));
        }
        // Drop hash records that are verified.
        while self.sent.front().is_some_and(|s| s.turn <= bundle.turn) {
            self.sent.pop_front();
        }
        // Chat is UI-only: surface it on arrival (allies-only lines for allies only).
        for (from, c) in &bundle.controls {
            if let NetControl::Chat { allies, text } = c
                && (*from as usize) < self.teams.len()
                && (!*allies || self.allied(*from, self.local_army))
            {
                self.events.push(NetEvent::Chat { from: *from, allies: *allies, text: text.clone() });
            }
        }
        self.next_recv += 1;
        self.ready.push_back(bundle);
        Ok(())
    }

    fn report(
        &self,
        turn: u64,
        tick: u64,
        local_hash: u64,
        mismatches: Vec<(ArmyId, u64)>,
        peer_hashes: Vec<(ArmyId, u64)>,
        summary: String,
    ) -> DesyncReport {
        let recent = self
            .history
            .iter()
            .rev()
            .map(|b| {
                let cmds: Vec<String> = b.batches.iter().map(|(a, c)| format!("A{a}:{c:?}")).collect();
                let mut line = format!("turn {}: ", b.turn);
                let joined = if cmds.is_empty() { "-".to_string() } else { cmds.join(" ; ") };
                line.push_str(&joined.chars().take(400).collect::<String>());
                line
            })
            .collect();
        DesyncReport { turn, tick, local_army: self.local_army, local_hash, mismatches, peer_hashes, summary, recent }
    }

    /// Applies a bundle's pause / speed / disconnect controls at its turn start.
    fn apply_controls(&mut self, bundle: &TurnBundle, world: &Skirmish) {
        let tick = world.tick();
        // Phase 45: hand-backs due at this turn (announced `input_delay + 1` turns earlier,
        // so the rejoined peer's packets are part of this very bundle).
        let due: Vec<ArmyId> =
            self.pending_handbacks.iter().filter(|(t, _)| *t <= bundle.turn).map(|(_, a)| *a).collect();
        self.pending_handbacks.retain(|(t, _)| *t > bundle.turn);
        for a in due {
            self.shared_ais.retain(|x| x.army != a);
            // Lost again at this very turn or in one already received: `receive` found the army
            // still listed then, and its hash is missing from that bundle on.
            let notice = (SYSTEM_SENDER, NetControl::Dropped(a));
            if !std::iter::once(bundle).chain(&self.ready).any(|b| b.controls.contains(&notice)) {
                self.dropped.retain(|x| *x != a);
            }
            self.handbacks.push((tick, a));
            self.events.push(NetEvent::Rejoined { army: a, tick });
        }
        for (from, c) in &bundle.controls {
            let from = *from;
            let accepted = match c {
                NetControl::Pause(true) => {
                    if self.paused {
                        continue;
                    }
                    let used = self.pauses_used.entry(from).or_insert(0);
                    if (from as usize) < self.player_count && *used < MAX_PAUSES_PER_PLAYER {
                        *used += 1;
                        self.paused = true;
                        let pauses_left = MAX_PAUSES_PER_PLAYER - *used;
                        self.events.push(NetEvent::Paused { by: from, paused: true, pauses_left });
                        true
                    } else {
                        self.events.push(NetEvent::PauseDenied { by: from });
                        false
                    }
                }
                NetControl::Pause(false) => {
                    if !self.paused {
                        continue;
                    }
                    self.paused = false;
                    let pauses_left = self.pauses_left(from);
                    self.events.push(NetEvent::Paused { by: from, paused: false, pauses_left });
                    true
                }
                NetControl::Speed(s) => {
                    // A seatless match has no host: army 0 is an ordinary player there.
                    if from == HOST_ARMY && !self.seatless {
                        self.speed = (*s).clamp(1, 8);
                        self.events.push(NetEvent::Speed { by: from, speed: self.speed });
                        true
                    } else {
                        self.events.push(NetEvent::SpeedDenied { by: from });
                        false
                    }
                }
                NetControl::Dropped(a) if from == SYSTEM_SENDER => {
                    let a = *a;
                    let fresh = world.army(a).is_some() && !self.shared_ais.iter().any(|x| x.army == a);
                    if fresh {
                        self.shared_ais.push(ScriptedAi::new(a));
                        self.shared_ais.sort_by_key(|x| x.army);
                        self.takeovers.push((tick, a));
                    }
                    self.events.push(NetEvent::Dropped { army: a, tick });
                    fresh
                }
                NetControl::Rejoined { army, turn } if from == SYSTEM_SENDER => {
                    let ok = *turn > bundle.turn && self.dropped.contains(army);
                    if ok {
                        self.pending_handbacks.push((*turn, *army));
                    }
                    ok
                }
                NetControl::InputDelay(d) if from == SYSTEM_SENDER => {
                    let clamped = u64::from(*d).clamp(MIN_INPUT_DELAY, MAX_INPUT_DELAY);
                    if clamped != self.input_delay {
                        self.input_delay = clamped;
                        self.delay_changes.push((bundle.turn, clamped));
                        self.events.push(NetEvent::InputDelay { turn: bundle.turn, delay: clamped });
                    }
                    continue;
                }
                _ => continue,
            };
            self.applied.push(AppliedControl { turn: bundle.turn, tick, from, control: c.clone(), accepted });
        }
    }

    /// Advances one sim tick if the current turn's bundle is available. At a turn start
    /// the bundle's controls are applied and its commands issued; shared AI slots think every
    /// tick; when a turn completes the next local packet (turn `exec + input_delay`) is
    /// returned. While a synchronized pause is active turns are *null turns*: they advance at
    /// the same pace but the world does not step.
    pub fn tick(&mut self, world: &mut Skirmish) -> TickOutcome {
        match self.tick_begin(world) {
            TickBegin::Done(outcome) => outcome,
            TickBegin::Step(mut step) => {
                step.run(world);
                self.tick_finish(world, step)
            }
        }
    }

    /// Issue #39: the part of [`Self::tick`] before the step (turn start: the bundle's
    /// controls and commands go into `world.pending`). [`TickBegin::Step`] carries the shared
    /// AI slots and runs the step anywhere ([`NetStep::run`], e.g. on the sim worker on a copy
    /// of `world`, after moving `world.pending` into it); [`Self::tick_finish`] completes it.
    pub(crate) fn tick_begin(&mut self, world: &mut Skirmish) -> TickBegin {
        if self.tick_in_turn == 0 {
            let Some(bundle) = self.ready.pop_front() else {
                return TickBegin::Done(TickOutcome::Stalled);
            };
            debug_assert_eq!(bundle.turn, self.next_exec);
            self.apply_controls(&bundle, world);
            issue_bundle(world, &bundle);
            self.turn_paused = self.paused;
            self.history.push_back(bundle);
            while self.history.len() > HISTORY_TURNS {
                self.history.pop_front();
            }
        }
        if !self.turn_paused && world.result().is_none() {
            return TickBegin::Step(NetStep {
                shared_ais: std::mem::take(&mut self.shared_ais),
                recorded: Vec::new(),
                hashes: Vec::new(),
                ticks: 1,
                #[cfg(test)]
                perturb: self.debug_perturb,
            });
        }
        TickBegin::Done(self.tick_end(world, None))
    }

    /// Issue #39: the part of [`Self::tick`] after [`NetStep::run`], once per step it ran;
    /// `world` is the stepped world (or a copy of it).
    pub(crate) fn tick_finish(&mut self, world: &Skirmish, step: NetStep) -> TickOutcome {
        self.shared_ais = step.shared_ais;
        self.recorded.extend(step.recorded);
        let last = step.hashes.len();
        let mut out = TickOutcome::Stepped(Vec::new());
        for (i, (t, hash)) in step.hashes.into_iter().enumerate() {
            if self.hash_trail.len() >= HASH_TRAIL_TICKS {
                self.hash_trail.pop_front();
            }
            self.hash_trail.push_back((t, hash));
            if t.is_multiple_of(crate::replay::CHECKPOINT_INTERVAL) && self.checkpoints.last().is_none_or(|c| c.0 < t) {
                self.checkpoints.push((t, hash));
            }
            out = self.tick_end(world, Some(hash));
            // A multi-tick step stays inside one turn: packets only after its last step
            // (where `world` is the turn's end state).
            debug_assert!(
                i + 1 == last || matches!(&out, TickOutcome::Stepped(p) if p.is_empty()),
                "multi-tick lockstep step crossed a turn end"
            );
        }
        out
    }

    /// Issue #39: ticks left in the current turn (a multi-tick [`NetStep`] stays inside it).
    pub(crate) fn ticks_left_in_turn(&self) -> u64 {
        self.turn_ticks.saturating_sub(self.tick_in_turn).max(1)
    }

    fn tick_end(&mut self, world: &Skirmish, stepped_hash: Option<u64>) -> TickOutcome {
        self.tick_in_turn += 1;
        let pkts = if self.tick_in_turn >= self.turn_ticks {
            self.tick_in_turn = 0;
            self.next_exec += 1;
            let target_submit = self.next_exec + self.input_delay;
            let mut out = Vec::new();
            // The world was hashed right after this call's step: reuse it.
            let fresh = stepped_hash;
            while self.next_submit < target_submit {
                out.push(match fresh {
                    Some(h) => self.packet_with_hash(world, h),
                    None => self.make_packet(world),
                });
            }
            out
        } else {
            Vec::new()
        };
        if self.turn_paused { TickOutcome::Paused(pkts) } else { TickOutcome::Stepped(pkts) }
    }

    // ----- post-desync diagnostics exchange ----------------------------------------------

    /// Starts the desync exchange: our state summary goes out with the next packet and peers
    /// keep exchanging null turns up to (and including) the returned turn.
    pub fn begin_desync_exchange(&mut self, report: &DesyncReport) -> u64 {
        self.outbox.clear();
        self.outbox_controls.clear();
        self.outbox_controls.push(NetControl::DesyncSummary {
            turn: report.turn,
            tick: report.tick,
            hash: report.local_hash,
            text: report.summary.clone(),
        });
        self.next_recv = self.next_recv.max(report.turn + 1);
        report.turn + self.input_delay + DESYNC_EXTRA_TURNS
    }

    /// Null packet for the next turn during the desync exchange (`None` once `until` is sent).
    pub fn halted_packet(&mut self, world: &Skirmish, until: u64) -> Option<TurnPacket> {
        if self.next_submit > until {
            return None;
        }
        let turn = self.next_submit;
        self.next_submit += 1;
        Some(TurnPacket {
            turn,
            hash: world.state_hash(),
            commands: Vec::new(),
            controls: std::mem::take(&mut self.outbox_controls),
        })
    }

    /// Accepts a bundle without verification (after a desync); returns its summaries.
    pub fn receive_unverified(&mut self, bundle: &TurnBundle) -> Vec<(ArmyId, String)> {
        self.next_recv = self.next_recv.max(bundle.turn + 1);
        bundle
            .controls
            .iter()
            .filter_map(|(a, c)| match c {
                NetControl::DesyncSummary { text, .. } => Some((*a, text.clone())),
                _ => None,
            })
            .collect()
    }
}

/// Writes `desyncs/<timestamp>-army<N>/`: `commands.farust-replay` (every command this peer
/// executed, verifiable with `farust replay verify`), `report.txt` (report, all hashes of the
/// offending turn, per-peer summaries) and one `peer-army<N>.txt` per summary received.
/// Phase 91: plus `hashes.txt` (per-tick hash trail) and `state.txt` (full field dump of the
/// live world), the inputs of `farust desync-bisect`.
pub fn write_desync_dump(
    core: &LockstepCore,
    world: &Skirmish,
    report: &DesyncReport,
    summaries: &BTreeMap<ArmyId, String>,
) -> Result<PathBuf, String> {
    let base = core.dump_dir.clone().unwrap_or_else(|| crate::savegame::data_dir("desyncs"));
    let dir = unique_dir(&base, &format!("{}-army{}", crate::savegame::utc_stamp(), core.local_army));
    std::fs::create_dir_all(&dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    let mut rec = crate::replay::ReplayRecorder::for_world(&core.map_id, world);
    for (tick, army, cmd) in core.recorded.iter().filter(|c| c.0 < world.tick()) {
        rec.record(*tick, *army, cmd);
    }
    for &(tick, hash) in &core.checkpoints {
        rec.maybe_checkpoint(tick, hash);
    }
    rec.finish(world.tick(), world.state_hash()).save(&dir.join("commands.farust-replay"))?;
    let mut txt = format!("{report}\n\nhashes of turn {} (tick {}):\n", report.turn, report.tick);
    for (a, h) in &report.peer_hashes {
        let tag = if *h == report.local_hash { "" } else { "   <-- differs from local" };
        txt.push_str(&format!("  army {a}: {h:016x}{tag}\n"));
    }
    txt.push_str(&format!(
        "\nlocal army {} world at dump: tick {} hash {:016x}\n\nper-peer state summaries at the desync turn:\n",
        core.local_army,
        world.tick(),
        world.state_hash()
    ));
    for a in 0..core.player_count as ArmyId {
        match summaries.get(&a) {
            Some(s) => {
                txt.push_str(&format!("  army {a}: {s}\n"));
                std::fs::write(dir.join(format!("peer-army{a}.txt")), format!("{s}\n"))
                    .map_err(|e| format!("failed to write peer summary: {e}"))?;
            }
            None if core.dropped.contains(&a) => txt.push_str(&format!("  army {a}: (disconnected)\n")),
            None => txt.push_str(&format!("  army {a}: (no summary received)\n")),
        }
    }
    std::fs::write(dir.join("report.txt"), txt).map_err(|e| format!("failed to write report: {e}"))?;
    std::fs::write(
        dir.join(crate::desync_bisect::HASH_TRAIL_FILE),
        crate::desync_bisect::trail_to_text(&core.hash_trail),
    )
    .map_err(|e| format!("failed to write hash trail: {e}"))?;
    std::fs::write(dir.join(crate::desync_bisect::STATE_FILE), world.state_dump().to_text())
        .map_err(|e| format!("failed to write state dump: {e}"))?;
    Ok(dir)
}

fn unique_dir(base: &Path, name: &str) -> PathBuf {
    let mut dir = base.join(name);
    let mut i = 1;
    while dir.exists() {
        i += 1;
        dir = base.join(format!("{name}-{i}"));
    }
    dir
}

// ---------------------------------------------------------------------------
// Headless driver (AI on every slot)
// ---------------------------------------------------------------------------

/// Runs a complete headless lockstep match: the local army is driven by [`ScriptedAi`]
/// whose commands go over the wire; AI slots run inside the core. Returns the final hash.
pub fn run_headless(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &mut Skirmish,
    ticks: u64,
) -> Result<u64, String> {
    run_headless_with(transport, core, world, ticks, &mut |_, _| true)
}

/// Dedicated server peer: [`run_headless`] for a peer that owns no army (`farust dedicated`,
/// seatless since protocol v37). It is the observer [`SERVER_ARMY`]: it relays and checks the
/// hashes like any observer and issues no commands (no local AI).
pub fn run_headless_passive(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &mut Skirmish,
    ticks: u64,
) -> Result<u64, String> {
    run_headless_inner(transport, core, world, ticks, None, &mut |_, _| true)
}

/// Phase 70: [`run_headless`] with the local army played by `ai` (e.g. `--human-ai hard`).
pub fn run_headless_ai(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &mut Skirmish,
    ticks: u64,
    ai: ScriptedAi,
) -> Result<u64, String> {
    run_headless_inner(transport, core, world, ticks, Some(ai), &mut |_, _| true)
}

/// Phase 70: [`run_headless_with`] without a local AI — `hook` issues every local command
/// (scripted co-op tests).
#[cfg(test)]
pub fn run_headless_scripted(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &mut Skirmish,
    ticks: u64,
    hook: &mut dyn FnMut(&mut LockstepCore, &Skirmish) -> bool,
) -> Result<u64, String> {
    run_headless_inner(transport, core, world, ticks, None, hook)
}

/// [`run_headless`] with a per-iteration `hook` (queue controls, inspect state); returning
/// `false` leaves the match immediately (the transport is dropped by the caller =
/// disconnect). On a desync the peer runs the summary exchange, writes the dump and errors.
pub fn run_headless_with(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &mut Skirmish,
    ticks: u64,
    hook: &mut dyn FnMut(&mut LockstepCore, &Skirmish) -> bool,
) -> Result<u64, String> {
    let ai = ScriptedAi::new(core.local_army);
    run_headless_inner(transport, core, world, ticks, Some(ai), hook)
}

fn run_headless_inner(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &mut Skirmish,
    ticks: u64,
    mut ai: Option<ScriptedAi>,
    hook: &mut dyn FnMut(&mut LockstepCore, &Skirmish) -> bool,
) -> Result<u64, String> {
    // Round the limit up to a turn boundary so every peer stops after the same exchange.
    let limit = tick_limit_end(ticks, core.turn_ticks);
    let mut primed: VecDeque<TurnPacket> = core.prime(world).into();
    while let Some(pkt) = primed.pop_front() {
        let b = transport.exchange(pkt)?;
        receive_or_dump(transport, core, world, b, &mut primed)?;
    }
    let mut ai_tick = None;
    while world.tick() < limit && world.result().is_none() {
        if !hook(core, world) {
            return Ok(world.state_hash());
        }
        // Decide once per sim tick (paused null turns do not advance it).
        if ai_tick != Some(world.tick())
            && let Some(ai) = ai.as_mut()
        {
            ai_tick = Some(world.tick());
            let cmds = ai.decide(world);
            core.queue_local(cmds);
        }
        match core.tick(world) {
            TickOutcome::Stalled => {
                return Err(format!("headless lockstep stalled at tick {}", world.tick()));
            }
            TickOutcome::Stepped(pkts) | TickOutcome::Paused(pkts) => {
                if !pkts.is_empty() {
                    if world.tick() >= limit || world.result().is_some() {
                        break;
                    }
                    let mut pending: VecDeque<TurnPacket> = pkts.into();
                    while let Some(pkt) = pending.pop_front() {
                        let b = transport.exchange(pkt)?;
                        receive_or_dump(transport, core, world, b, &mut pending)?;
                    }
                }
            }
        }
    }
    Ok(world.state_hash())
}

/// Verifies `bundle`; on a desync exchanges summaries (after sending any still `unsent`
/// primed packets, keeping turn order), writes the dump and returns the error.
fn receive_or_dump(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &Skirmish,
    bundle: TurnBundle,
    unsent: &mut VecDeque<TurnPacket>,
) -> Result<(), String> {
    let Err(report) = core.receive(bundle) else {
        return Ok(());
    };
    let until = core.begin_desync_exchange(&report);
    let mut summaries = BTreeMap::new();
    summaries.insert(core.local_army, report.summary.clone());
    while let Some(pkt) = unsent.pop_front().or_else(|| core.halted_packet(world, until)) {
        match transport.exchange(pkt) {
            Ok(b) => summaries.extend(core.receive_unverified(&b)),
            Err(_) => break,
        }
    }
    Err(match write_desync_dump(core, world, &report, &summaries) {
        Ok(dir) => format!("{report}\n  desync dump: {}", dir.display()),
        Err(e) => format!("{report}\n  desync dump failed: {e}"),
    })
}

// ---------------------------------------------------------------------------
// Non-blocking GUI bridge
// ---------------------------------------------------------------------------

pub struct AsyncLockstepBridge {
    tx: Option<Sender<TurnPacket>>,
    rx: Receiver<Result<(TurnBundle, Duration), String>>,
    worker: Option<JoinHandle<()>>,
}

impl AsyncLockstepBridge {
    /// Moves `transport` onto a worker thread; submitted packets are exchanged in order and
    /// each resulting bundle comes back with its submit→receive round-trip time.
    pub fn spawn(mut transport: Box<dyn TurnTransport>) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<TurnPacket>();
        let (resp_tx, resp_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut submitted: VecDeque<Instant> = VecDeque::new();
            while let Ok(pkt) = req_rx.recv() {
                submitted.push_back(Instant::now());
                let res = transport.exchange(pkt);
                let sent_at = submitted.pop_front().unwrap_or_else(Instant::now);
                let err = res.is_err();
                let msg = res.map(|b| (b, sent_at.elapsed()));
                if resp_tx.send(msg).is_err() || err {
                    break;
                }
            }
        });
        Self { tx: Some(req_tx), rx: resp_rx, worker: Some(worker) }
    }

    pub fn submit(&self, pkt: TurnPacket) -> Result<(), String> {
        self.tx
            .as_ref()
            .ok_or_else(|| "lockstep bridge closed".to_string())?
            .send(pkt)
            .map_err(|_| "lockstep worker exited".to_string())
    }

    pub fn try_recv(&self) -> Option<Result<(TurnBundle, Duration), String>> {
        self.rx.try_recv().ok()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<Result<(TurnBundle, Duration), String>> {
        self.rx.recv_timeout(timeout).ok()
    }
}

impl Drop for AsyncLockstepBridge {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(worker) = self.worker.take() {
            // The worker may be blocked in a socket read; never hang the UI on exit.
            if worker.is_finished() {
                let _ = worker.join();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Interactive play session hook
// ---------------------------------------------------------------------------

/// Post-desync state of an interactive peer (summary exchange, then dump).
struct DesyncState {
    report: DesyncReport,
    until: u64,
    summaries: BTreeMap<ArmyId, String>,
    started: Instant,
    dump: Option<PathBuf>,
    closed: bool,
}

pub struct NetPlay {
    core: LockstepCore,
    bridge: AsyncLockstepBridge,
    failure: Option<String>,
    /// SEB-40: the tick the match ends on (the handshake's limit rounded up to a turn
    /// boundary, like `run_headless_inner`; 0 = unlimited, as in interactive matches).
    tick_limit_end: u64,
    /// SEB-40: set once the tick limit stopped the pump (the world sits at the final tick).
    net_done: bool,
    /// Smoothed time from submitting a turn packet to receiving that turn's bundle (the
    /// status line's `TURN`; it was shown as `PING` before Phase 200).
    turn_ms: f64,
    stall_ticks: u64,
    stalled_now: bool,
    desync: Option<DesyncState>,
    /// Prefix of `core.recorded` already copied into the session recorder.
    recorded_seen: usize,
    /// Sim tick the `F1` assist AI last decided on (once per tick, not per stalled call).
    assist_tick: Option<u64>,
    /// Phase 64: reconnect state of an auto-retrying client transport.
    link: Option<LinkStatus>,
    /// Phase 64: turns before this are history being re-simulated behind the overlay.
    catch_up_to: u64,
    /// Phase 110: refuses this client's own chat past the host's flood limit (with a notice).
    chat_throttle: crate::chat::ChatThrottle,
    /// Phase 200: measured network round trips (`None` for transports without links).
    pings: Option<PingBoard>,
}

/// SEB-40: the tick a match with handshake limit `ticks` ends on: rounded up to a turn
/// boundary so every peer stops after the same exchange (0 = unlimited). Shared by the
/// headless loop and the window pump.
fn tick_limit_end(ticks: u64, turn_ticks: u64) -> u64 {
    if ticks == 0 || turn_ticks == 0 { 0 } else { ticks.div_ceil(turn_ticks) * turn_ticks }
}

/// Shared handle stored on [`PlaySession::net`] (Clone + Debug like the session).
#[derive(Clone)]
pub struct NetHandle(Arc<Mutex<NetPlay>>);

impl fmt::Debug for NetHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NetHandle")
    }
}

pub(crate) fn army_label(world: &Skirmish, army: ArmyId) -> String {
    world.army(army).map(|a| a.name.clone()).unwrap_or_else(|| format!("ARMY {army}"))
}

/// SEB-67: after the match ends the lockstep pump stops, so `/report` and `/block`
/// typed on the score screen would sit in the chat outbox forever. Drain just those
/// (local-only rendezvous calls, never sent to peers) plus any pending moderation
/// notices. No-op while the sim runs (the pump owns the outbox there) and in solo
/// matches. Ordinary chat still needs the pump, as before.
pub fn drain_postgame_moderation(s: &mut PlaySession) {
    if s.world.result().is_none() || s.net.is_none() {
        return;
    }
    for notice in crate::moderation::take_notices() {
        s.chat.system(&notice);
    }
    drain_moderation_commands(s, crate::rendezvous::ReportContext::PostGame);
}

/// Runs queued moderation chat commands locally, leaving ordinary chat queued.
/// `pub(crate)` for tests; the pump (mid-match) and [`drain_postgame_moderation`]
/// (post-game) own the two call sites.
pub(crate) fn drain_moderation_commands(s: &mut PlaySession, context: crate::rendezvous::ReportContext) {
    let mut rest = Vec::new();
    for (allies, text) in std::mem::take(&mut s.chat.outbox) {
        match crate::moderation::parse_chat_command(&text) {
            Some(Ok(cmd)) => {
                let me = army_label(&s.world, s.human_army);
                let excerpt: Vec<String> = s.chat.lines.iter().map(|l| format!("{}: {}", l.name, l.text)).collect();
                crate::moderation::run_chat_command_notice(cmd, me, context, excerpt, 0);
            }
            Some(Err(usage)) => s.chat.system(&usage),
            None => rest.push((allies, text)),
        }
    }
    s.chat.outbox = rest;
}

impl NetHandle {
    /// Primes the first `input_delay` turns and starts the worker.
    pub fn start(world: &Skirmish, hs: &Handshake, transport: Box<dyn TurnTransport>) -> Result<Self, String> {
        Self::start_with_levels(world, hs, transport, &[])
    }

    /// Phase 171: [`Self::start`] with per-army AI levels from the lobby.
    pub fn start_with_levels(
        world: &Skirmish,
        hs: &Handshake,
        transport: Box<dyn TurnTransport>,
        levels: &[(crate::skirmish::ArmyId, crate::skirmish_ai::Difficulty)],
    ) -> Result<Self, String> {
        let mut core = LockstepCore::from_handshake(world, hs);
        core.set_ai_levels(levels);
        let link = transport.link_status();
        let pings = transport.ping_board();
        let bridge = AsyncLockstepBridge::spawn(transport);
        for pkt in core.prime(world) {
            bridge.submit(pkt)?;
        }
        // SEB-40: the headless end tick, so a window peer stops on the same exchange.
        let tick_limit_end = tick_limit_end(hs.tick_limit, core.turn_ticks);
        Ok(Self(Arc::new(Mutex::new(NetPlay {
            core,
            bridge,
            failure: None,
            tick_limit_end,
            net_done: false,
            turn_ms: 0.0,
            stall_ticks: 0,
            stalled_now: false,
            desync: None,
            recorded_seen: 0,
            assist_tick: None,
            link,
            catch_up_to: 0,
            chat_throttle: Default::default(),
            pings,
        }))))
    }

    /// Phase 45/64: like [`Self::start`] for a peer that rejoined a running match
    /// ([`LockstepClient::connect_rejoin_via`]): the window opens at once and the turn
    /// history is re-simulated in time-boxed bursts behind the "RECONNECTING…
    /// (RE-SIMULATING x %)" overlay, then the match continues live from `hs.join_turn`.
    pub fn start_rejoined(world: &Skirmish, hs: &Handshake, transport: Box<dyn TurnTransport>) -> Result<Self, String> {
        let handle = Self::start(world, hs, transport)?;
        if let Ok(mut n) = handle.0.lock() {
            n.catch_up_to = hs.join_turn;
        }
        Ok(handle)
    }

    /// Phase 64: "RECONNECTING…" overlay text while the link is re-established or the
    /// history is re-simulated.
    pub fn reconnect_banner(&self) -> Option<String> {
        self.0.lock().ok().and_then(|n| rejoin::overlay_text(&n))
    }

    /// SEB-40: the tick limit ended the match (the pump stopped submitting; the world sits
    /// at the final tick and the window may show the score screen or leave the match).
    pub fn match_done(&self) -> bool {
        self.0.lock().is_ok_and(|n| n.net_done)
    }

    /// Turns a fresh single-player session into a networked one for `hs.assigned_army`.
    pub fn attach(self, session: &mut PlaySession) {
        let (army, shared) =
            self.0.lock().map(|n| (n.core.local_army, n.core.shared_ai_armies())).unwrap_or((0, Vec::new()));
        session.human_army = army;
        // Phase 38: live observers stay in spectate mode (observer HUD, no local commands).
        session.spectate = is_observer(army);
        session.ais.clear();
        session.speed = 1;
        session.paused = false;
        session.selected.clear();
        if let Some(acu) = session.world.commander_of(army) {
            session.selected.push(acu.id);
        }
        session.status_banner = format!("LOCKSTEP: ARMY {army}");
        // Everything the lockstep core applies is recorded (saves, auto replay); AI slots
        // are logged so a loaded save resumes them exactly.
        let mut rec = crate::savegame::MatchRecorder { from_net: true, ..Default::default() };
        for a in shared {
            rec.ai_event(0, a, true);
        }
        session.recorder = Some(rec);
        session.net = Some(self);
    }

    /// Replaces `PlaySession::step_sim` while networked: routes locally issued commands
    /// into the next turn packet and only advances when the turn bundle is present.
    pub fn step_session(&self, s: &mut PlaySession) {
        let Ok(mut n) = self.0.lock() else {
            return;
        };
        let n = &mut *n;
        if !session_pre_tick(n, s) {
            return;
        }
        let before = s.world.tick();
        let outcome = n.core.tick(&mut s.world);
        session_post_tick(n, s, before, outcome, None);
    }

    /// Issue #39: [`Self::step_session`] up to the step. `Some` hands the step to the caller
    /// (the sim worker); `s.world.pending` then holds the commands the step issues first.
    pub(crate) fn step_session_begin(&self, s: &mut PlaySession, ticks: u32) -> Option<NetStep> {
        let Ok(mut n) = self.0.lock() else {
            return None;
        };
        let n = &mut *n;
        if !session_pre_tick(n, s) {
            return None;
        }
        let before = s.world.tick();
        match n.core.tick_begin(&mut s.world) {
            TickBegin::Done(outcome) => {
                session_post_tick(n, s, before, outcome, None);
                None
            }
            TickBegin::Step(mut step) => {
                step.ticks = ticks.clamp(1, n.core.ticks_left_in_turn().min(u64::from(u32::MAX)) as u32);
                Some(step)
            }
        }
    }

    /// Issue #39: the rest of [`Self::step_session`] once the step ran; `s.world` is the
    /// stepped world and `before` the tick it stepped from. Stats and achievements were
    /// observed per tick where the step ran.
    pub(crate) fn step_session_finish(&self, s: &mut PlaySession, before: u64, step: NetStep) {
        let Ok(mut n) = self.0.lock() else {
            return;
        };
        let n = &mut *n;
        let hashes = step.hashes.clone();
        let outcome = n.core.tick_finish(&s.world, step);
        session_post_tick(n, s, before, outcome, Some(&hashes));
    }

    /// Issue #39: how many ticks the next worker job may run: the rest of the current turn,
    /// or 1 while the F1 assist AI decides for the local army (it decides every tick, on the
    /// frame thread).
    pub(crate) fn job_ticks(&self, s: &PlaySession) -> u32 {
        let Ok(n) = self.0.lock() else {
            return 1;
        };
        if s.ais.iter().any(|ai| ai.army == n.core.local_army) {
            return 1;
        }
        n.core.ticks_left_in_turn().min(u64::from(u32::MAX)) as u32
    }

    /// Phase 200: the lockstep HUD line in parts (the ping is coloured by its level).
    pub fn hud_status(&self) -> Option<NetStatusLine> {
        self.0.lock().ok().map(|n| format_status(&n))
    }

    /// Phase 200: measured lockstep latency (round trip, ms) to every other player army.
    pub fn player_pings(&self) -> BTreeMap<ArmyId, f64> {
        self.0
            .lock()
            .ok()
            .and_then(|n| {
                let b = n.pings.as_ref()?;
                Some(
                    b.player_pings(n.core.local_army, n.core.player_count)
                        .into_iter()
                        .map(|(a, r)| (a, r.srtt_ms))
                        .collect(),
                )
            })
            .unwrap_or_default()
    }

    /// Red banner text after a desync or a network failure.
    pub fn failure_banner(&self) -> Option<String> {
        self.0.lock().ok().and_then(|n| n.failure.clone())
    }

    /// Phase 70: human peers of the match (armies `0..player_count`).
    pub fn player_count(&self) -> usize {
        self.0.lock().map(|n| n.core.player_count).unwrap_or(0)
    }

    /// Synchronized pause currently in effect.
    pub fn is_paused(&self) -> bool {
        self.0.lock().is_ok_and(|n| n.core.is_paused())
    }

    /// Requests a synchronized pause / resume (applied by every peer at the same turn).
    pub fn request_pause(&self, paused: bool) -> Result<(), String> {
        let Ok(mut n) = self.0.lock() else {
            return Err("network session unavailable".to_string());
        };
        if paused && !n.core.is_paused() && n.core.pauses_left(n.core.local_army) == 0 {
            return Err(format!("no pauses left ({MAX_PAUSES_PER_PLAYER} per match)"));
        }
        n.core.queue_control(NetControl::Pause(paused));
        Ok(())
    }

    /// Requests a synchronized speed change (host only).
    pub fn request_speed(&self, speed: u32) -> Result<(), String> {
        let Ok(mut n) = self.0.lock() else {
            return Err("network session unavailable".to_string());
        };
        if n.core.local_army != HOST_ARMY || n.core.seatless {
            return Err("only the host can change the game speed".to_string());
        }
        n.core.queue_control(NetControl::Speed(speed.clamp(1, 8)));
        Ok(())
    }
}

/// Turns core events into chat-log lines and session state (pause mirror, speed, AI log).
/// [`NetHandle::step_session`] before the lockstep tick: desync / failure / catch-up handling,
/// incoming bundles, chat, local commands and the assist AI. False when the session returned
/// early (no tick this call).
fn session_pre_tick(n: &mut NetPlay, s: &mut PlaySession) -> bool {
    if n.desync.is_some() {
        pump_desync(n, s);
        return false;
    }
    if n.failure.is_some() {
        return false;
    }
    // SEB-40: the tick limit already ended the match; the world sits at the final tick.
    if n.net_done {
        return false;
    }
    // Phase 64: re-simulate history (fresh rejoin or after a reconnect) at full speed.
    let target = rejoin::catch_up_target(n);
    if n.core.exec_turn() < target {
        rejoin::catch_up_burst(n, s, target);
        return false;
    }
    while let Some(msg) = n.bridge.try_recv() {
        match msg {
            Ok((bundle, turn_time)) => {
                let ms = turn_time.as_secs_f64() * 1000.0;
                n.turn_ms = if n.turn_ms == 0.0 { ms } else { n.turn_ms * 0.85 + ms * 0.15 };
                if let Err(d) = n.core.receive(bundle) {
                    let text = d.to_string();
                    eprintln!("{text}");
                    n.failure = Some(format!("DESYNC T{} TICK {}", d.turn, d.tick));
                    s.status_banner = "DESYNC - SIMULATION HALTED".to_string();
                    s.chat.system("DESYNC DETECTED - COLLECTING PEER STATE FOR THE DUMP");
                    let until = n.core.begin_desync_exchange(&d);
                    let mut summaries = BTreeMap::new();
                    summaries.insert(n.core.local_army, d.summary.clone());
                    n.desync = Some(DesyncState {
                        report: *d,
                        until,
                        summaries,
                        started: Instant::now(),
                        dump: None,
                        closed: false,
                    });
                    pump_desync(n, s);
                    return false;
                }
            }
            Err(e) => {
                eprintln!("lockstep network error: {e}");
                n.failure = Some(format!("NET ERROR: {e}"));
                s.status_banner = "NETWORK ERROR - SIMULATION HALTED".to_string();
                s.chat.system("CONNECTION TO THE HOST LOST - MATCH ENDED");
                return false;
            }
        }
    }
    flush_events(n, s);
    for notice in crate::moderation::take_notices() {
        s.chat.system(&notice);
    }
    let now = Instant::now();
    for (allies, text) in std::mem::take(&mut s.chat.outbox) {
        // Phase 110: `/report NAME ...` and `/block NAME` run locally, never sent.
        if let Some(cmd) = crate::moderation::parse_chat_command(&text) {
            let me = army_label(&s.world, n.core.local_army);
            let excerpt: Vec<String> = s.chat.lines.iter().map(|l| format!("{}: {}", l.name, l.text)).collect();
            match cmd {
                Ok(cmd) => crate::moderation::run_chat_command_notice(
                    cmd,
                    me,
                    crate::rendezvous::ReportContext::Game,
                    excerpt,
                    0,
                ),
                Err(usage) => s.chat.system(&usage),
            }
            continue;
        }
        if !n.chat_throttle.allow(n.core.local_army, &text, now) {
            s.chat.system("Slow down: too many chat messages");
            continue;
        }
        n.core.queue_control(NetControl::Chat { allies, text });
    }
    // Everything in `pending` was issued by local input since the last tick.
    let local = n.core.local_army;
    let drained = s.world.drain_pending();
    n.core.queue_local(drained.into_iter().filter(|(a, _)| *a == local).map(|(_, c)| c));
    // F1 assist AI for the local army also goes over the wire.
    if n.assist_tick != Some(s.world.tick()) {
        n.assist_tick = Some(s.world.tick());
        for ai in &mut s.ais {
            if ai.army == local {
                let cmds = ai.decide(&s.world);
                n.core.queue_local(cmds);
            }
        }
    }
    true
}

/// [`NetHandle::step_session`] after the lockstep tick (`before`: the tick before it).
/// `observed`: the step ran on the sim worker, which already fed stats and achievements per
/// tick; these are its `(tick, hash)` pairs for the recorder's checkpoints.
fn session_post_tick(
    n: &mut NetPlay,
    s: &mut PlaySession,
    before: u64,
    outcome: TickOutcome,
    observed: Option<&[(u64, u64)]>,
) {
    let local = n.core.local_army;
    match outcome {
        TickOutcome::Stalled => {
            n.stalled_now = true;
            n.stall_ticks += 1;
        }
        TickOutcome::Stepped(pkts) | TickOutcome::Paused(pkts) => {
            n.stalled_now = false;
            s.selected.retain(|id| s.world.unit(*id).is_some());
            // SEB-40: the headless end rule (`run_headless_inner`): once the tick limit
            // is reached, no further turn is submitted, so a window peer ends on the
            // same exchange (and hash) as its headless peers. A decided result already
            // stops the driver above us.
            if !pkts.is_empty() && n.tick_limit_end > 0 && s.world.tick() >= n.tick_limit_end {
                n.net_done = true;
                s.status_banner = format!("TICK LIMIT {} REACHED", n.tick_limit_end);
            } else {
                for pkt in pkts {
                    if pkt.turn % 100 == 0 && std::env::var_os("FARUST_NET_LOG").is_some() {
                        println!(
                            "[net] army {} tick {} hash {:016x} | {}",
                            local,
                            s.world.tick(),
                            pkt.hash,
                            format_status(n).text()
                        );
                    }
                    if let Err(e) = n.bridge.submit(pkt) {
                        n.failure = Some(format!("NET ERROR: {e}"));
                        break;
                    }
                }
            }
        }
    }
    if let Some(hashes) = observed {
        if s.world.tick() != before {
            if let Some(rec) = s.recorder.as_mut() {
                rec.commands.extend(n.core.recorded[n.recorded_seen..].iter().cloned());
                for (t, h) in hashes {
                    rec.push_checkpoint(*t, *h);
                }
            }
            n.recorded_seen = n.core.recorded.len();
        }
    } else if s.world.tick() != before {
        // Record what the core applied this step (bundles + shared AI) and sample stats.
        let new = &n.core.recorded[n.recorded_seen..];
        let mut counts = Vec::new();
        for (_, a, c) in new {
            crate::savegame::bump(&mut counts, *a);
            if let Some(t) = s.achievements.as_mut() {
                t.command(*a, c);
            }
        }
        if let Some(t) = s.achievements.as_mut() {
            t.observe(&s.world);
        }
        if let Some(rec) = s.recorder.as_mut() {
            rec.commands.extend(new.iter().cloned());
            rec.after_step(&s.world);
        }
        n.recorded_seen = n.core.recorded.len();
        s.stats.observe(&s.world, &counts);
    }
    flush_events(n, s);
}

fn flush_events(n: &mut NetPlay, s: &mut PlaySession) {
    for ev in n.core.drain_events() {
        match ev {
            NetEvent::Chat { from, allies, text } => {
                let name = army_label(&s.world, from);
                // Phase 110: blocked players' chat and pings are hidden; the opt-in word
                // filter masks the rest (pings are never masked).
                if from != n.core.local_army && crate::chat_filter::is_blocked(&name) {
                    continue;
                }
                let text = if text.starts_with(crate::chat::PING_PREFIX) {
                    text
                } else {
                    crate::chat_filter::filter_text(&text)
                };
                s.chat.push(Some(from), &name, &text, allies);
            }
            NetEvent::Paused { by, paused, pauses_left } => {
                s.paused = paused;
                let who = army_label(&s.world, by);
                let line = if paused {
                    format!("{who} PAUSED THE GAME ({pauses_left} PAUSES LEFT) - SPACE TO RESUME")
                } else {
                    format!("{who} RESUMED THE GAME")
                };
                s.status_banner = line.clone();
                s.chat.system(&line);
            }
            NetEvent::PauseDenied { by } => {
                let who = army_label(&s.world, by);
                s.chat.system(&format!("{who} HAS NO PAUSES LEFT"));
            }
            NetEvent::Speed { by: _, speed } => {
                s.speed = speed;
                s.chat.system(&format!("GAME SPEED SET TO {speed}X BY THE HOST"));
            }
            NetEvent::SpeedDenied { by } => {
                if by == n.core.local_army {
                    s.chat.system("ONLY THE HOST CAN CHANGE THE GAME SPEED");
                }
            }
            NetEvent::Dropped { army, tick } => {
                let who = army_label(&s.world, army);
                s.chat.system(&format!("{who} DISCONNECTED - AI TAKES OVER"));
                s.status_banner = format!("{who} DISCONNECTED - AI TAKES OVER");
                if let Some(rec) = s.recorder.as_mut() {
                    rec.ai_event(tick, army, true);
                }
            }
            NetEvent::Rejoined { army, tick } => {
                let who = army_label(&s.world, army);
                s.chat.system(&format!("{who} RECONNECTED - TAKES BACK CONTROL"));
                s.status_banner = format!("{who} RECONNECTED");
                if let Some(rec) = s.recorder.as_mut() {
                    rec.ai_event(tick, army, false);
                }
            }
            NetEvent::InputDelay { turn: _, delay } => {
                s.chat.system(&format!("ADAPTIVE INPUT DELAY SET TO {delay} TURNS"));
            }
        }
    }
}

/// Post-desync pump: collect summaries, keep the null-turn exchange going, write the dump.
fn pump_desync(n: &mut NetPlay, s: &mut PlaySession) {
    let Some(dx) = n.desync.as_mut() else {
        return;
    };
    while let Some(msg) = n.bridge.try_recv() {
        match msg {
            Ok((b, _)) => dx.summaries.extend(n.core.receive_unverified(&b)),
            Err(_) => {
                dx.closed = true;
                break;
            }
        }
    }
    if !dx.closed
        && let Some(pkt) = n.core.halted_packet(&s.world, dx.until)
        && n.bridge.submit(pkt).is_err()
    {
        dx.closed = true;
    }
    let live = n.core.player_count.saturating_sub(n.core.dropped.len());
    let complete = dx.summaries.len() >= live
        || n.core.received_turns() > dx.until
        || dx.closed
        || dx.started.elapsed() > Duration::from_secs(20);
    if dx.dump.is_none() && complete {
        match write_desync_dump(&n.core, &s.world, &dx.report, &dx.summaries) {
            Ok(dir) => {
                eprintln!("desync dump written to {}", dir.display());
                s.chat.system(&format!("DESYNC DUMP WRITTEN: {}", dir.display()));
                n.failure = Some(format!("DESYNC T{} - DUMP WRITTEN", dx.report.turn));
                dx.dump = Some(dir);
            }
            Err(e) => {
                eprintln!("desync dump failed: {e}");
                dx.dump = Some(PathBuf::new());
            }
        }
    }
}

/// Phase 200: the multiplayer status line in three parts so the HUD can colour the ping:
/// `NET A0 P2 PING ` + `23MS` + ` TURN 140MS BUF 2/2 LAG 2`.
#[derive(Debug, Clone, PartialEq)]
pub struct NetStatusLine {
    pub before: String,
    /// The worst measured network round trip to another player (`--` before the first).
    pub ping: String,
    pub level: PingLevel,
    pub after: String,
}

impl NetStatusLine {
    pub fn text(&self) -> String {
        format!("{}{}{}", self.before, self.ping, self.after)
    }
}

/// Builds the status line. `PING` is the real network round trip (worst other player);
/// `TURN` is the smoothed time from sending a turn to receiving its bundle, which also
/// contains the wait for the other peers to reach that turn.
#[allow(clippy::too_many_arguments)]
fn status_line(
    local: ArmyId,
    players: usize,
    ping_ms: Option<f64>,
    turn_ms: f64,
    buffered: usize,
    input_delay: u64,
    in_flight: u64,
    wait: Option<u64>,
    dropped: usize,
) -> NetStatusLine {
    let turn = if turn_ms > 0.0 { format_ms(Some(turn_ms)) } else { format_ms(None) };
    NetStatusLine {
        before: format!("NET A{local} P{players} PING "),
        ping: format_ms(ping_ms),
        level: ping_ms.map_or(PingLevel::Good, ping_level),
        after: format!(
            " {} {turn} BUF {buffered}/{input_delay} LAG {in_flight}{}{}",
            crate::loc::tr("hud.net.turn", "TURN"),
            wait.map(|w| format!(" WAIT {w}")).unwrap_or_default(),
            if dropped == 0 { String::new() } else { format!(" DROPPED {dropped}") }
        ),
    }
}

fn format_status(n: &NetPlay) -> NetStatusLine {
    let ping = n.pings.as_ref().and_then(|b| b.worst(n.core.local_army, n.core.player_count));
    status_line(
        n.core.local_army,
        n.core.player_count,
        ping,
        n.turn_ms,
        n.core.buffered_turns(),
        n.core.input_delay,
        n.core.in_flight_turns(),
        n.stalled_now.then_some(n.stall_ticks),
        n.core.dropped.len(),
    )
}

// ---------------------------------------------------------------------------
// Match setup helpers shared by `farust host/join`
// ---------------------------------------------------------------------------

/// Builds the deterministic world every peer simulates from the handshake.
pub fn world_from_handshake(
    mut catalog: crate::skirmish::Catalog,
    map: &crate::skirmish::MapContext,
    hs: &Handshake,
) -> Result<Skirmish, String> {
    if !map.map_id.eq_ignore_ascii_case(&hs.map_id) {
        return Err(format!("map mismatch: host {} local {}", hs.map_id, map.map_id));
    }
    // Phase 122: mod factions must be the same definitions on every peer.
    crate::faction::verify_wire(&catalog, &hs.factions)?;
    let use_map_script =
        hs.mission.is_none() && hs.game_mode.is_none() && crate::map_script::map_has_custom_script(map);
    if use_map_script {
        crate::map_script::preload_map_unit_types(map, &mut catalog);
    }
    let mut world = Skirmish::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &hs.setups, hs.seed)?;
    world.attach_map(map);
    // Phase 70: a co-op operation installs its script (victory condition, starting units,
    // triggers) exactly like a single-player mission world.
    if let Some(m) = handshake_mission(hs)? {
        crate::mission::install_world(&m, &mut world, map)?;
    } else {
        // Phase 103: skirmish options and game mode (the setups already hold its wave army).
        world.set_options(hs.options);
        crate::game_mode::install_source(hs.game_mode.as_deref(), &mut world, Some(map))?;
        if use_map_script {
            crate::map_script::MapScriptRuntime::install_for_world(
                &mut world,
                map,
                &std::collections::BTreeMap::new(),
            )?;
        }
    }
    Ok(world)
}

/// Phase 70: the parsed co-op mission of `hs` (`None` for a skirmish). The mission's
/// campaign blueprints must be in the catalog first ([`ensure_handshake_types`]).
pub fn handshake_mission(hs: &Handshake) -> Result<Option<crate::mission::Mission>, String> {
    hs.mission.as_deref().map(crate::mission::Mission::parse).transpose().map_err(|e| format!("co-op mission: {e}"))
}

/// Phase 70/99: loads the campaign / civilian blueprints a co-op mission or custom map script references.
pub fn ensure_handshake_types(
    catalog: &mut crate::skirmish::Catalog,
    game_dir: &std::path::Path,
    hs: &Handshake,
) -> Result<(), String> {
    match handshake_mission(hs)? {
        Some(m) => m.ensure_catalog_types(catalog, game_dir),
        None => {
            if hs.game_mode.is_none()
                && let Some(dir) = hs.map_dir.as_deref()
            {
                for id in crate::map_script::scan_map_referenced_unit_ids(dir) {
                    if catalog.get(&id).is_none() {
                        let _ = catalog.ensure_mission_types(game_dir, &[id]);
                    }
                }
            }
            Ok(())
        }
    }
}

/// Phase 129: loads the catalog for a network handshake (including `farust-content` when the
/// handshake names non-FA factions, active content mods, or a content-faction co-op mission) and
/// ensures any mission/map-script blueprints are present.
pub fn load_handshake_catalog(game_dir: &std::path::Path, hs: &Handshake) -> Result<crate::skirmish::Catalog, String> {
    let needs_content = !hs.factions.is_empty()
        || !hs.mods.is_empty()
        || handshake_mission(hs)?.is_some_and(|m| m.needs_content_pack());
    let mut catalog = if needs_content {
        let mods = crate::faction::mods_with_content(None);
        crate::skirmish::Catalog::load_with_mods(game_dir, &mods)?
    } else {
        crate::skirmish::Catalog::load(game_dir)?
    };
    ensure_handshake_types(&mut catalog, game_dir, hs)?;
    Ok(catalog)
}

/// Phase 70: the host handshake of a co-op operation: `source` (with its `coop N` line) on
/// `map`, the peers being the mission's co-op group (armies `0..players`), every other
/// mission army simulated on all peers by the script (and its own AI when declared `ai D`).
pub fn coop_handshake(
    source: &str,
    catalog: &crate::skirmish::Catalog,
    map: &crate::skirmish::MapContext,
    seed: u64,
    tick_limit: u64,
) -> Result<Handshake, String> {
    let m = crate::mission::Mission::parse(source)?;
    if !map.map_id.eq_ignore_ascii_case(&m.map) {
        return Err(format!("mission is for map {} but {} is loaded", m.map, map.map_id));
    }
    if m.players < 2 || m.coop_group.first() != Some(&0) {
        return Err("a co-op operation needs `coop 2..4` and the human army as army 0".into());
    }
    let setups = crate::mission::mission_setups(&m, catalog, map)?;
    let factions = crate::faction::catalog_wire_entries(catalog, setups.iter().map(|s| s.faction));
    Ok(Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: map.map_id.clone(),
        seed,
        setups,
        player_count: m.players,
        turn_ticks: TURN_TICKS,
        input_delay: DEFAULT_INPUT_DELAY,
        tick_limit,
        assigned_army: 0,
        observers: 0,
        join_turn: 0,
        mods: catalog.mods.clone(),
        mission: Some(source.to_string()),
        factions,
        map_hash: 0,
        map_dir: None,
        options: crate::skirmish::GameOptions::default(),
        game_mode: None,
    })
}

// ---------------------------------------------------------------------------
// Phase 95: fuzz targets (`farust fuzz-net`)
// ---------------------------------------------------------------------------

fn fuzz_handshake() -> Handshake {
    let setups = (0..4)
        .map(|i| ArmySetup {
            name: format!("ARMY_{}", i + 1),
            faction: i % 4,
            start: (1000 * i as i64, -500),
            team: (i % 2) as u8,
        })
        .collect();
    Handshake {
        sim_data: Vec::new(),
        seatless: false,
        ai_levels: Vec::new(),
        map_id: "SCMP_001".into(),
        seed: 4242,
        setups,
        player_count: 2,
        turn_ticks: TURN_TICKS,
        input_delay: DEFAULT_INPUT_DELAY,
        tick_limit: 900,
        assigned_army: 1,
        observers: 0,
        join_turn: 0,
        mods: vec![crate::mods::ModIdentity {
            name: "Fuzz Mod".into(),
            uid: "fuzz-uid".into(),
            version: "1.0.0".into(),
            hash: 0xfeed,
        }],
        mission: None,
        map_hash: 0x1234,
        factions: Vec::new(),
        map_dir: None,
        options: crate::skirmish::GameOptions::default(),
        game_mode: None,
    }
}

fn fuzz_control(rng: &mut crate::fuzz::Rng) -> NetControl {
    use crate::fuzz_net::{gen_addr, gen_string, gen_u32, gen_u64};
    match rng.below(8) {
        0 => NetControl::Pause(rng.below(2) == 0),
        1 => NetControl::Speed(gen_u32(rng)),
        2 => NetControl::Chat { allies: rng.below(2) == 0, text: crate::chat::sanitize(&gen_string(rng)) },
        3 => NetControl::Dropped(rng.next() as u8),
        4 => NetControl::DesyncSummary {
            turn: gen_u64(rng),
            tick: gen_u64(rng),
            hash: gen_u64(rng),
            text: gen_string(rng),
        },
        5 => NetControl::InputDelay(rng.next() as u8),
        6 => NetControl::Rejoined { army: rng.next() as u8, turn: gen_u64(rng) },
        _ => NetControl::MigrateAddr(gen_addr(rng)),
    }
}

fn fuzz_turn(rng: &mut crate::fuzz::Rng) -> TurnPacket {
    TurnPacket {
        turn: crate::fuzz_net::gen_u64(rng),
        hash: rng.next(),
        commands: (0..rng.below(8)).map(|_| crate::fuzz_net::gen_command(rng)).collect(),
        controls: (0..rng.below(4)).map(|_| fuzz_control(rng)).collect(),
    }
}

fn fuzz_bundle(rng: &mut crate::fuzz::Rng) -> TurnBundle {
    TurnBundle {
        turn: crate::fuzz_net::gen_u64(rng),
        hashes: (0..rng.below(9)).map(|_| (rng.next() as u8, rng.next())).collect(),
        batches: (0..rng.below(9))
            .map(|_| (rng.next() as u8, (0..rng.below(5)).map(|_| crate::fuzz_net::gen_command(rng)).collect()))
            .collect(),
        controls: (0..rng.below(5)).map(|_| (rng.next() as u8, fuzz_control(rng))).collect(),
    }
}

/// Phase 95: lockstep decoders — handshake, turn packets, bundles, mod/map sync, rejoin,
/// turn history header and the TCP frame reader.
pub(crate) fn fuzz_targets() -> Vec<crate::fuzz_net::Target> {
    use crate::fuzz_net::{Outcome, Target};
    let mut rng = crate::fuzz::Rng::new(95);
    let migrate = migrate::fuzz_targets();
    let mut hs_coop = fuzz_handshake();
    hs_coop.mission = Some("mission 'x'".into());
    hs_coop.mods.clear();
    let turns: Vec<Vec<u8>> = (0..24).map(|_| encode_turn(&fuzz_turn(&mut rng))).collect();
    let bundles: Vec<Vec<u8>> =
        (0..24).map(|_| encode_turn_bundle(&canonicalize_bundle(fuzz_bundle(&mut rng)))).collect();
    let mut frames = Vec::new();
    for payload in [&turns[0][..], &bundles[0][..], b"x"] {
        let mut f = (payload.len() as u32).to_le_bytes().to_vec();
        f.extend_from_slice(payload);
        frames.push(f);
    }
    let mut history = vec![MSG_HISTORY];
    history.extend_from_slice(&77u64.to_le_bytes());
    vec![
        Target::new("net.handshake", vec![encode_handshake(&fuzz_handshake()), encode_handshake(&hs_coop)], |d| {
            Outcome::encoded(decode_handshake(d), encode_handshake)
        }),
        Target::new("net.turn", turns, |d| Outcome::encoded(decode_turn(d), encode_turn))
            .with_generator(|rng| encode_turn(&fuzz_turn(rng))),
        Target::new("net.bundle", bundles, |d| Outcome::encoded(decode_turn_bundle(d), encode_turn_bundle))
            .with_generator(|rng| encode_turn_bundle(&fuzz_bundle(rng))),
        Target::new(
            "net.modsync",
            vec![
                encode_mod_sync_req(&[0, 3, 7], true),
                encode_mod_sync_req(&[], false),
                encode_mod_chunk(2, 1000, 512, &[7u8; 40]),
                encode_mod_sync_ack(true, ""),
                encode_mod_sync_ack(false, "hash mismatch"),
            ],
            |d| match d.first() {
                Some(&MSG_MOD_SYNC_REQ) => {
                    Outcome::encoded(decode_mod_sync_req(d), |(v, m)| encode_mod_sync_req(v, *m))
                }
                Some(&MSG_MOD_CHUNK) => {
                    Outcome::encoded(decode_mod_chunk(d), |(i, t, o, c)| encode_mod_chunk(*i, *t, *o, c))
                }
                _ => Outcome::encoded(decode_mod_sync_ack(d), |r| match r {
                    Ok(()) => encode_mod_sync_ack(true, ""),
                    Err(e) => encode_mod_sync_ack(false, e),
                }),
            },
        ),
        Target::new("net.rejoin", vec![encode_rejoin(3), encode_rejoin(REJOIN_OBSERVER), history], |d| {
            if d.first() == Some(&MSG_HISTORY) {
                let mut pos = 0;
                let r = read_u8(d, &mut pos).and_then(|_| read_u64(d, &mut pos));
                return Outcome::accepted(r);
            }
            Outcome::encoded(decode_rejoin(d), |a| encode_rejoin(*a))
        }),
        Target::new("net.frame", frames, |d| {
            let mut r = d;
            let mut n = 0;
            while let Ok(f) = read_frame(&mut r) {
                n += f.len();
            }
            if n > 0 { Outcome::Accepted } else { Outcome::Rejected }
        }),
    ]
    .into_iter()
    .chain(migrate)
    .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Issue #59: a failed accept must not end the loop; the next connection still arrives.
    #[test]
    fn accepting_continues_after_an_error() {
        use std::io::{Error, ErrorKind};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let _client = TcpStream::connect(addr).unwrap();
        let mut errors = vec![ErrorKind::ConnectionAborted, ErrorKind::WouldBlock, ErrorKind::Other];
        let mut got = 0;
        accept_loop(
            || errors.pop().map_or_else(|| listener.accept(), |k| Err(Error::from(k))),
            &std::sync::atomic::AtomicBool::new(false),
            "test",
            |_, _| {
                got += 1;
                false
            },
        );
        assert_eq!(got, 1);
        assert!(errors.is_empty());
    }

    /// SEB-67: the post-game drain answers usage errors synchronously and leaves
    /// ordinary chat queued for the pump.
    #[test]
    fn postgame_drain_runs_moderation_and_keeps_chat() {
        let _ = crate::moderation::take_notices();
        let w = crate::skirmish::tests::test_world(3);
        let mut sess = crate::play::PlaySession::new(w, 0, false, 1);
        sess.chat.outbox.push((false, "hello all".to_string()));
        sess.chat.outbox.push((false, "/report".to_string()));
        drain_moderation_commands(&mut sess, crate::rendezvous::ReportContext::PostGame);
        assert_eq!(sess.chat.outbox, vec![(false, "hello all".to_string())]);
        assert!(sess.chat.lines.iter().any(|l| l.text.contains("usage: /report")), "usage error shown");
        let _ = crate::moderation::take_notices();
    }

    /// A host that greets with a frame this build does not understand (not a handshake, not
    /// a lobby message of this protocol) is final: the join gives up at once instead of
    /// knocking again for its whole timeout.
    #[test]
    fn connect_retry_gives_up_at_once_on_an_unknown_greeting() {
        use std::io::Write;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let payload = [0xEEu8; 16];
                let _ = s.write_all(&(payload.len() as u32).to_le_bytes());
                let _ = s.write_all(&payload);
            }
        });
        let t0 = Instant::now();
        let err = LockstepClient::connect_retry(&addr, Duration::from_secs(20)).err().expect("refused");
        assert!(t0.elapsed() < Duration::from_secs(5), "retried for {:?}: {err}", t0.elapsed());
        assert!(err.contains("unexpected lobby message type"), "{err}");
    }

    /// Phase 95: a frame header announcing the maximum size reserves nothing up front.
    #[test]
    fn announced_frame_size_is_not_allocated_before_the_bytes_arrive() {
        let mut wire = (MAX_FRAME_BYTES as u32).to_le_bytes().to_vec();
        wire.extend_from_slice(&[1; 10]);
        crate::fuzz::alloc_guard::arm();
        let e = read_frame(&mut &wire[..]).unwrap_err();
        assert!(crate::fuzz::alloc_guard::disarm() <= 64 * 1024, "{e}");
        assert!(e.contains("truncated"), "{e}");
        let mut ok = 3u32.to_le_bytes().to_vec();
        ok.extend_from_slice(b"abc");
        assert_eq!(read_frame(&mut &ok[..]).unwrap(), b"abc");
        assert!(read_frame(&mut &(MAX_FRAME_BYTES as u32 + 1).to_le_bytes()[..]).is_err());
    }
    use crate::pathfinding::PathGrid;
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_catalog;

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

    /// Phase 107: a synthetic handshake for other modules' tests.
    pub(crate) fn handshake_for_test(players: usize, armies: usize, seed: u64, ticks: u64) -> Handshake {
        handshake(players, armies, seed, ticks)
    }

    /// SEB-40: the shared headless/window end tick (0 = unlimited).
    #[test]
    fn tick_limit_end_rounds_up_to_a_turn_boundary() {
        assert_eq!(tick_limit_end(0, TURN_TICKS), 0);
        assert_eq!(tick_limit_end(240, 10), 240);
        assert_eq!(tick_limit_end(241, 10), 250);
        assert_eq!(tick_limit_end(1, 10), 10);
    }

    /// SEB-40: the window pump ends a tick-limited match on the same exchange as headless
    /// peers (same final tick and hash), so `queue --play` reports agree with the others.
    #[test]
    fn window_pump_stops_at_the_tick_limit_like_headless() {
        let ticks = 100u64;
        let hs_host = handshake(2, 2, 4242, ticks);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            let mut w = world(&hs_host.setups, hs_host.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            let h = run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap();
            (h, w.tick())
        });
        let (c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        assert_eq!(hs.tick_limit, ticks);
        let w = world(&hs.setups, hs.seed);
        let mut sess = crate::play::PlaySession::new(w, hs.assigned_army, false, 1);
        let handle = NetHandle::start(&sess.world, &hs, Box::new(c)).unwrap();
        handle.attach(&mut sess);
        let net = sess.net.clone().unwrap();
        let t0 = std::time::Instant::now();
        while !net.match_done() {
            assert!(t0.elapsed() < Duration::from_secs(30), "pump did not reach the tick limit");
            net.step_session(&mut sess);
            std::thread::sleep(Duration::from_millis(1));
        }
        let (host_hash, host_tick) = host.join().unwrap();
        let want_tick = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        assert_eq!(sess.world.tick(), want_tick);
        assert_eq!(host_tick, want_tick);
        assert_eq!(sess.world.state_hash(), host_hash, "window peer hash == headless hash");
    }

    /// Issue #39: a window peer whose lockstep ticks run on the sim worker (multi-tick jobs
    /// inside a turn, local orders issued while jobs run) ends on the headless host's hash,
    /// and records the same command stream, checkpoints and score samples as a window peer
    /// on the old in-frame `step_session` path.
    #[test]
    fn worker_window_peer_matches_host_and_inline_peer() {
        let ticks = 240u64;
        let hs_host = handshake(3, 3, 3939, ticks);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            let mut w = world(&hs_host.setups, hs_host.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            let h = run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap();
            (h, w.tick())
        });
        let connect = |addr: String| {
            std::thread::spawn(move || {
                let (c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
                let w = world(&hs.setups, hs.seed);
                let mut sess = crate::play::PlaySession::new(w, hs.assigned_army, false, 1);
                sess.muted = true;
                let handle = NetHandle::start(&sess.world, &hs, Box::new(c)).unwrap();
                handle.attach(&mut sess);
                sess
            })
        };
        let (ca, cb) = (connect(addr.clone()), connect(addr));
        let (mut inline, mut worker) = (ca.join().unwrap(), cb.join().unwrap());
        worker.sim_async.enabled = true;
        let (net_a, net_b) = (inline.net.clone().unwrap(), worker.net.clone().unwrap());
        let army = worker.human_army;
        let acu = worker.world.commander_of(army).map(|u| u.id).expect("acu");
        let mut clock = crate::interp::SimClock::new();
        let (mut multi, mut in_flight) = (0, 0);
        let t0 = std::time::Instant::now();
        let mut f = 0u64;
        while !(net_a.match_done() && net_b.match_done() && !worker.sim_async.in_flight()) {
            assert!(t0.elapsed() < Duration::from_secs(60), "peers did not reach the tick limit");
            assert!(
                net_a.failure_banner().is_none() && net_b.failure_banner().is_none(),
                "{:?} {:?}",
                net_a.failure_banner(),
                net_b.failure_banner()
            );
            if !net_a.match_done() {
                net_a.step_session(&mut inline);
            }
            if f % 17 == 3 {
                let off = (f as i64 % 5 - 2) * 4 * SCALE;
                worker.issue_local(Command::Move {
                    units: vec![acu],
                    x: 40 * SCALE + off,
                    y: 40 * SCALE - off,
                    queue: false,
                });
            }
            // Long frames now and then: two or three ticks due, one job for the rest of the turn.
            let dt = if f.is_multiple_of(9) { 0.25 } else { 1.0 / 60.0 };
            let active = worker.sim_active();
            let d = worker.drive_sim(&mut clock, dt, active || worker.sim_async.in_flight(), |_| {});
            if d.steps > 1 {
                multi += 1;
            }
            if d.in_flight {
                in_flight += 1;
            }
            f += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
        let (host_hash, host_tick) = host.join().unwrap();
        let want_tick = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        assert_eq!(host_tick, want_tick);
        assert_eq!(inline.world.tick(), want_tick);
        assert_eq!(worker.world.tick(), want_tick);
        assert_eq!(inline.world.state_hash(), host_hash, "inline window peer == host");
        assert_eq!(worker.world.state_hash(), host_hash, "worker window peer == host");
        assert!(multi > 0, "no multi-tick lockstep job ran");
        assert!(in_flight > 0, "no frame saw a running job");
        let (ra, rb) = (inline.recorder.as_ref().unwrap(), worker.recorder.as_ref().unwrap());
        assert!(rb.commands.iter().any(|(_, a, _)| *a == army), "the worker peer's orders went over the wire");
        assert_eq!(format!("{:?}", ra.commands), format!("{:?}", rb.commands));
        assert_eq!(ra.checkpoints, rb.checkpoints);
        assert_eq!(format!("{:?}", inline.stats), format!("{:?}", worker.stats));
    }

    fn handshake(players: usize, armies: usize, seed: u64, ticks: u64) -> Handshake {
        Handshake {
            sim_data: Vec::new(),
            seatless: false,
            ai_levels: Vec::new(),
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

    fn sample_commands() -> Vec<Command> {
        vec![
            Command::Move { units: vec![1, 2, 3], x: 10 * SCALE, y: -4, queue: true },
            Command::Produce { factory: 7, unit_type: "UEL0105".into(), count: 3 },
            Command::Stop { units: vec![] },
            Command::Build { builder: 1, unit_type: "UEB1103".into(), x: 5, y: 6, queue: false },
        ]
    }

    // -----------------------------------------------------------------------------------
    // Phase 70: co-op campaign over lockstep (synthetic operation, no game data)
    // -----------------------------------------------------------------------------------

    pub(crate) fn coop_handshake_for_test(players: usize, ticks: u64) -> Handshake {
        let map = crate::mission::test_map_context("TEST_MAP");
        let src = crate::mission::source_with_coop(crate::mission::COOP_TEST_MISSION, players, &[]);
        coop_handshake(&src, &test_catalog(), &map, 7070, ticks).unwrap()
    }

    pub(crate) fn coop_world(hs: &Handshake) -> Skirmish {
        world_from_handshake(test_catalog(), &crate::mission::test_map_context("TEST_MAP"), hs).unwrap()
    }

    /// The co-op plan of `army` (commands only from `from_tick` on, so a rejoined peer does
    /// not repeat what its history already holds): both commanders head for the rendezvous,
    /// army 0 lends its first tank to army 1, army 1 pings and then moves the lent tank.
    pub(crate) fn coop_plan(army: ArmyId, from_tick: u64) -> impl FnMut(&mut LockstepCore, &Skirmish) -> bool {
        let mut last = None;
        move |core, w| {
            let t = w.tick();
            if last == Some(t) || t < from_tick {
                return true;
            }
            last = Some(t);
            let tank = || w.units().filter(|u| u.alive && u.type_id == "RT").map(|u| (u.army, u.id)).min();
            let cmd = match (army, t) {
                (_, 10) => w.commander_of(army).map(|c| Command::Move {
                    units: vec![c.id],
                    x: (116 + 6 * army as i64) * SCALE,
                    y: 120 * SCALE,
                    queue: false,
                }),
                (0, 20) => tank().map(|(_, id)| Command::GiveUnits { units: vec![id], to: 1 }),
                // Phase 195: team resource shares over lockstep (both directions).
                (0, 25) => Some(Command::SetShare { to: 1, resource: 1, pct: 30 }),
                (1, 30) => Some(Command::SetShare { to: 0, resource: 0, pct: 40 }),
                (1, 40) => Some(Command::Ping { kind: 1, x: 120 * SCALE, y: 120 * SCALE }),
                (1, 90) => w.units().find(|u| u.army == 1 && u.type_id == "RT").map(|u| Command::Move {
                    units: vec![u.id],
                    x: 110 * SCALE,
                    y: 110 * SCALE,
                    queue: false,
                }),
                _ => None,
            };
            core.queue_local(cmd);
            true
        }
    }

    /// Host + `players - 1` co-op clients over loopback TCP (rejoin enabled); with
    /// `leave = Some((army, tick))` that client drops its link at `tick` and rejoins.
    /// Returns every peer's `(army, final hash, world)`.
    fn run_coop(players: usize, ticks: u64, leave: Option<(ArmyId, u64)>) -> Vec<(ArmyId, u64, Skirmish)> {
        let hs = coop_handshake_for_test(players, ticks);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let spare = listener.try_clone().unwrap();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            t.enable_rejoin(Some(spare), &hs_host, Duration::from_secs(30)).unwrap();
            let mut w = coop_world(&hs_host);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            assert!(core.shared_ai_armies().is_empty(), "script-only armies get no shared AI");
            let h = run_headless_scripted(&mut t, &mut core, &mut w, hs_host.tick_limit, &mut coop_plan(0, 0)).unwrap();
            (0, h, w)
        });
        let clients: Vec<_> = (1..players)
            .map(|_| {
                let addr = addr.clone();
                std::thread::spawn(move || {
                    let (mut c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
                    assert!(hs.mission.is_some(), "the handshake carries the operation");
                    let army = hs.assigned_army;
                    let mut w = coop_world(&hs);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let mut plan = coop_plan(army, 0);
                    let Some((_, at)) = leave.filter(|(a, _)| *a == army) else {
                        let h = run_headless_scripted(&mut c, &mut core, &mut w, hs.tick_limit, &mut plan).unwrap();
                        return (army, h, w);
                    };
                    run_headless_scripted(&mut c, &mut core, &mut w, hs.tick_limit, &mut |core, w| {
                        plan(core, w) && w.tick() < at
                    })
                    .unwrap();
                    drop(c); // "process killed"
                    let (mut c, hs) =
                        LockstepClient::connect_rejoin_retry(&addr, army, Duration::from_secs(30)).unwrap();
                    assert!(hs.join_turn > 0 && hs.mission.is_some());
                    let mut w = coop_world(&hs);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let mut plan = coop_plan(army, hs.join_turn * hs.turn_ticks);
                    let h = run_headless_scripted(&mut c, &mut core, &mut w, hs.tick_limit, &mut plan).unwrap();
                    (army, h, w)
                })
            })
            .collect();
        let mut out = vec![host.join().unwrap()];
        out.extend(clients.into_iter().map(|c| c.join().unwrap()));
        out
    }

    /// Phase 70 exit check (no game data): a 2-peer co-op operation ends on one hash with
    /// Victory on both peers; the lent tank and the partner's ping reach both worlds.
    #[test]
    fn coop_operation_ends_in_victory_on_one_hash_with_lend_and_ping() {
        let peers = run_coop(2, 6000, None);
        assert_eq!(peers.len(), 2);
        let (h0, w0) = (peers[0].1, &peers[0].2);
        assert_eq!(w0.result(), Some(crate::skirmish::GameResult::Victory(0)), "the operation is won");
        assert!(w0.tick() < 6000, "won before the tick limit ({})", w0.tick());
        for (army, h, w) in &peers {
            assert_eq!(*h, h0, "army {army}: {h:016x} vs host {h0:016x}");
            assert_eq!(w.tick(), w0.tick());
            let report = crate::campaign::MatchReport::from_world(w, *army, &[]);
            assert_eq!(report.outcome, crate::campaign::Outcome::Victory, "army {army}");
            assert_eq!(report.text.as_deref(), Some("[HQ]: Linked up."));
            // Army 0's first tank now belongs to army 1 and followed army 1's order.
            // (SEB-33: the script's 2 tanks split 1/1 at install, then army 0 lends its
            // last one, so army 0 ends with none and army 1 with the shared plus lent tank.)
            let lent = w.units().find(|u| u.type_id == "RT" && u.army == 1).expect("a lent tank");
            assert!(lent.pos.x > 80 * SCALE, "army 1 moved it ({})", lent.pos.x);
            assert_eq!(w.units().filter(|u| u.type_id == "RT" && u.army == 0).count(), 0);
            assert_eq!(w.units().filter(|u| u.type_id == "RT" && u.army == 1).count(), 2);
            assert!(w.pings().any(|p| p.1 == 1 && p.2 == 1), "army 1's ping reached army {army}");
            // Phase 195: both peers' share settings and delivered totals are identical (the
            // commanders' storage is full in this operation, so the shares stay with the givers).
            let ts = w.team_shares();
            assert_eq!((ts.pct_of(0, 1, 1), ts.pct_of(1, 0, 0)), (30, 40), "army {army}");
            assert_eq!(ts.pair_total, w0.team_shares().pair_total, "army {army}");
        }
    }

    /// Phase 64 + 70: a co-op partner whose link breaks rejoins (the host holds its seat) and
    /// the operation still ends on the uninterrupted hash.
    #[test]
    fn coop_partner_rejoins_and_the_operation_ends_on_the_uninterrupted_hash() {
        let reference = run_coop(2, 6000, None);
        let peers = run_coop(2, 6000, Some((1, 50)));
        for (army, h, w) in &peers {
            assert_eq!(*h, reference[0].1, "army {army}: {h:016x} vs uninterrupted {:016x}", reference[0].1);
            assert_eq!(w.result(), Some(crate::skirmish::GameResult::Victory(0)));
        }
    }

    #[test]
    fn coop_handshake_carries_the_mission_and_only_ai_armies_get_shared_ais() {
        let hs = coop_handshake_for_test(2, 0);
        assert_eq!((hs.player_count, hs.setups.len()), (2, 3));
        assert_eq!(hs.setups[1].name, "Coop1");
        assert_eq!(hs.setups[1].team, hs.setups[0].team);
        let back = decode_handshake(&encode_handshake(&hs)).unwrap();
        assert_eq!(back, hs);
        assert!(back.mission.as_deref().unwrap().contains("\ncoop 2"));
        let w = coop_world(&back);
        assert_eq!(w.mission().unwrap().mission.coop_group, vec![0, 1]);
        assert!(LockstepCore::from_handshake(&w, &back).shared_ai_armies().is_empty());
        // A mission army declared `ai D` is played by a shared AI on every peer.
        let src = crate::mission::source_with_coop(
            &crate::mission::COOP_TEST_MISSION.replace("team 1 ai none", "team 1 ai hard"),
            2,
            &[],
        );
        let hs = coop_handshake(&src, &test_catalog(), &crate::mission::test_map_context("TEST_MAP"), 1, 0).unwrap();
        assert_eq!(LockstepCore::from_handshake(&coop_world(&hs), &hs).shared_ai_armies(), vec![2]);
        // Single-player sources and the wrong map are refused.
        let map = crate::mission::test_map_context("TEST_MAP");
        assert!(coop_handshake(crate::mission::COOP_TEST_MISSION, &test_catalog(), &map, 1, 0).is_err());
        let other = crate::mission::test_map_context("OTHER");
        assert!(coop_handshake(&src, &test_catalog(), &other, 1, 0).is_err());
    }

    #[test]
    fn handshake_and_turn_codecs_round_trip() {
        let mut hs = handshake(3, 4, 99, 600);
        hs.assigned_army = 2;
        assert_eq!(decode_handshake(&encode_handshake(&hs)).unwrap(), hs);
        // Protocol v31 (Phase 157): the sim-data fingerprint travels with the handshake.
        hs.sim_data = vec![
            crate::sim_data::ArchiveHash { name: "units.scd".into(), hash: 0x1234_5678_9abc },
            crate::sim_data::ArchiveHash { name: "mohodata.scd".into(), hash: 0 },
        ];
        assert_eq!(decode_handshake(&encode_handshake(&hs)).unwrap(), hs);
        let pkt = TurnPacket {
            turn: 41,
            hash: 0xdead_beef_1234,
            commands: sample_commands(),
            controls: vec![
                NetControl::Pause(true),
                NetControl::Speed(4),
                NetControl::Chat { allies: true, text: "gl hf".into() },
                NetControl::DesyncSummary { turn: 3, tick: 9, hash: 7, text: "units=4".into() },
            ],
        };
        assert_eq!(decode_turn(&encode_turn(&pkt)).unwrap(), pkt);
    }

    #[test]
    fn turn_bundle_codec_round_trip() {
        let b = TurnBundle {
            turn: 1234,
            hashes: vec![(0, 1), (1, u64::MAX), (2, 77)],
            batches: vec![(0, sample_commands()), (2, vec![Command::Stop { units: vec![9] }])],
            controls: vec![
                (0, NetControl::Speed(2)),
                (1, NetControl::Chat { allies: false, text: "hi".into() }),
                (SYSTEM_SENDER, NetControl::Dropped(2)),
            ],
        };
        let enc = encode_turn_bundle(&b);
        assert_eq!(decode_turn_bundle(&enc).unwrap(), b);
        // Truncation and trailing garbage are rejected.
        assert!(decode_turn_bundle(&enc[..enc.len() - 1]).is_err());
        let mut extra = enc.clone();
        extra.push(0);
        assert!(decode_turn_bundle(&extra).is_err());
    }

    #[test]
    fn canonicalization_sorts_armies_and_preserves_issue_order() {
        let c = |u: u32| Command::Stop { units: vec![u] };
        let b = canonicalize_bundle(TurnBundle {
            turn: 5,
            hashes: vec![(2, 20), (0, 0), (1, 10), (2, 20)],
            batches: vec![(2, vec![c(1), c(2)]), (0, vec![]), (1, vec![c(3)]), (2, vec![c(4)]), (0, vec![c(5)])],
            controls: vec![(2, NetControl::Pause(true)), (0, NetControl::Speed(3)), (2, NetControl::Pause(false))],
        });
        assert_eq!(b.hashes, vec![(0, 0), (1, 10), (2, 20)]);
        assert_eq!(b.batches, vec![(0, vec![c(5)]), (1, vec![c(3)]), (2, vec![c(1), c(2), c(4)])]);
        // Permuted arrival yields the identical canonical bundle.
        let b2 = canonicalize_bundle(TurnBundle {
            turn: 5,
            hashes: vec![(1, 10), (2, 20), (0, 0)],
            batches: vec![(1, vec![c(3)]), (0, vec![c(5)]), (2, vec![c(1), c(2), c(4)])],
            controls: vec![(0, NetControl::Speed(3)), (2, NetControl::Pause(true)), (2, NetControl::Pause(false))],
        });
        assert_eq!(b, b2);
    }

    #[test]
    fn core_detects_desync_with_diagnostics() {
        let s = setups(2);
        let mut w = world(&s, 5);
        let mut core = LockstepCore::new(&w, 1, 2, TURN_TICKS, 1);
        let p0 = core.prime(&w).remove(0);
        let good = TurnBundle { turn: 0, hashes: vec![(0, p0.hash), (1, p0.hash)], batches: vec![], controls: vec![] };
        core.receive(good).unwrap();
        core.queue_local(vec![Command::Stop { units: vec![1] }]);
        let mut pkt = None;
        while pkt.is_none() {
            match core.tick(&mut w) {
                TickOutcome::Stepped(mut pkts) => pkt = pkts.pop(),
                TickOutcome::Stalled | TickOutcome::Paused(_) => panic!("bundle was buffered"),
            }
        }
        let pkt = pkt.unwrap();
        assert_eq!(pkt.turn, 1);
        assert_eq!(pkt.commands.len(), 1);
        assert!(matches!(core.tick(&mut w), TickOutcome::Stalled));
        let bad = TurnBundle {
            turn: 1,
            hashes: vec![(0, pkt.hash ^ 1), (1, pkt.hash)],
            batches: vec![(1, pkt.commands.clone())],
            controls: vec![],
        };
        let d = core.receive(bad).unwrap_err();
        assert_eq!(d.turn, 1);
        assert_eq!(d.tick, TURN_TICKS);
        assert_eq!(d.local_hash, pkt.hash);
        assert_eq!(d.mismatches, vec![(0, pkt.hash ^ 1)]);
        let text = d.to_string();
        assert!(text.contains("LOCKSTEP DESYNC at turn 1 (tick 3)"), "{text}");
        assert!(text.contains("last commands: turn 0"), "{text}");
        // Out-of-order bundles are protocol errors.
        let skip = TurnBundle { turn: 7, hashes: vec![], batches: vec![], controls: vec![] };
        assert!(core.receive(skip).is_err());
    }

    /// A player lost again at the turn of its hand-back (#118): before, at and right after it,
    /// with the bundles executed one by one and with one bundle received ahead.
    #[test]
    fn a_drop_around_the_hand_back_turn_keeps_the_match_going() {
        for (lost_again, ahead) in [(3, 0), (3, 1), (4, 0), (4, 1), (5, 1)] {
            let mut w = world(&setups(2), 5);
            let mut core = LockstepCore::new(&w, 1, 2, TURN_TICKS, 1 + ahead);
            let mut mine: VecDeque<TurnPacket> = core.prime(&w).into();
            let mut there = true;
            let mut hashes = 0;
            for turn in 0..10u64 {
                while core.next_recv <= turn + ahead {
                    let p = mine.pop_front().unwrap();
                    let mut controls = Vec::new();
                    match p.turn {
                        0 => controls.push((SYSTEM_SENDER, NetControl::Dropped(0))),
                        1 => controls.push((SYSTEM_SENDER, NetControl::Rejoined { army: 0, turn: 3 })),
                        3 => there = true,
                        _ => {}
                    }
                    if p.turn == lost_again {
                        controls.push((SYSTEM_SENDER, NetControl::Dropped(0)));
                    }
                    if p.turn == 0 || p.turn == lost_again {
                        there = false;
                    }
                    let hashes_of = if there { vec![(0, p.hash), (1, p.hash)] } else { vec![(1, p.hash)] };
                    hashes += hashes_of.len();
                    let b = TurnBundle { turn: p.turn, hashes: hashes_of, batches: vec![], controls };
                    core.receive(b).unwrap_or_else(|d| panic!("lost at {lost_again}, ahead {ahead}: {d}"));
                }
                while core.next_exec <= turn {
                    match core.tick(&mut w) {
                        TickOutcome::Stepped(pkts) => mine.extend(pkts),
                        _ => panic!("the bundle was buffered"),
                    }
                }
            }
            assert_eq!(hashes as u64, 10 + ahead + (lost_again - 3), "the scenario ran as written");
            assert_eq!(core.dropped, vec![0]);
            assert_eq!(core.shared_ais.iter().map(|a| a.army).collect::<Vec<_>>(), vec![0], "the AI plays on");
        }
    }

    #[test]
    fn a_handshake_with_absurd_turn_values_is_refused() {
        let decoded = |turn_ticks, input_delay| {
            let hs = Handshake { turn_ticks, input_delay, ..handshake(2, 2, 5, 90) };
            decode_handshake(&encode_handshake(&hs))
        };
        for (t, d) in [(1, MIN_INPUT_DELAY), (TURN_TICKS, DEFAULT_INPUT_DELAY), (MAX_TURN_TICKS, MAX_INPUT_DELAY)] {
            assert!(decoded(t, d).is_ok(), "{t} {d}");
        }
        for d in [0, MAX_INPUT_DELAY + 1, 1 << 30, u64::MAX] {
            assert!(decoded(TURN_TICKS, d).unwrap_err().contains("input delay"), "{d}");
        }
        for t in [0, MAX_TURN_TICKS + 1, u64::MAX] {
            assert!(decoded(t, 2).unwrap_err().contains("turn length"), "{t}");
        }
    }

    /// Connections that hang up, send garbage or stay silent take no slot and end nothing (#116).
    #[test]
    fn bad_connections_do_not_end_hosting() {
        let hs = handshake(2, 2, 7, 30);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).map(|h| h.clients.len())
        });
        drop(TcpStream::connect(addr).unwrap());
        let mut garbage = TcpStream::connect(addr).unwrap();
        garbage.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        let silent = TcpStream::connect(addr).unwrap();
        let t0 = Instant::now();
        let (_c, got) = LockstepClient::connect_retry(&addr.to_string(), Duration::from_secs(40)).unwrap();
        assert_eq!(got.assigned_army, 1);
        assert!(t0.elapsed() < NET_TIMEOUT / 2, "a silent peer held the others up for {:?}", t0.elapsed());
        assert_eq!(host.join().unwrap(), Ok(1));
        drop((garbage, silent));
    }

    #[test]
    fn an_aborted_udp_connection_does_not_end_hosting() {
        let hs = handshake(2, 2, 7, 30);
        let mux = UdpMux::bind("127.0.0.1:0", NetemConfig::default()).unwrap();
        let addr = mux.local_addr().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            LockstepHost::accept_players_udp(mux, &hs_host, &mut |_, _| {}).map(|h| h.clients.len())
        });
        drop(UdpChannel::connect(&addr, NetemConfig::default(), Duration::from_secs(5)).unwrap());
        let (_c, got) =
            LockstepClient::connect_udp_retry(&addr, NetemConfig::default(), Duration::from_secs(40)).unwrap();
        assert_eq!(got.assigned_army, 1);
        assert_eq!(host.join().unwrap(), Ok(1));
    }

    /// Runs host + clients as threads over 127.0.0.1 and returns every final hash.
    fn run_loopback(players: usize, armies: usize, ticks: u64) -> Vec<u64> {
        run_loopback_obs(players, armies, ticks, 0)
    }

    fn run_loopback_obs(players: usize, armies: usize, ticks: u64, observers: usize) -> Vec<u64> {
        let mut hs = handshake(players, armies, 4242, ticks);
        hs.observers = observers;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            let mut w = world(&hs_host.setups, hs_host.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            assert_eq!(core.shared_ai_armies().len(), armies - players);
            run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap()
        });
        let clients: Vec<_> = (1..players + observers)
            .map(|_| {
                let addr = addr.clone();
                std::thread::spawn(move || {
                    let (mut c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
                    let mut w = world(&hs.setups, hs.seed);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let h = run_headless(&mut c, &mut core, &mut w, hs.tick_limit).unwrap();
                    (hs.assigned_army, h, w.tick())
                })
            })
            .collect();
        let mut out = vec![host.join().unwrap()];
        let mut seen = Vec::new();
        for c in clients {
            let (army, h, tick) = c.join().unwrap();
            assert_eq!(tick, ticks.div_ceil(TURN_TICKS) * TURN_TICKS);
            seen.push(army);
            out.push(h);
        }
        seen.sort();
        let mut want: Vec<ArmyId> = (1..players as ArmyId).collect();
        want.extend((0..observers as ArmyId).map(|i| OBSERVER_ARMY_BASE + i));
        assert_eq!(seen, want);
        out
    }

    /// `farust dedicated` harness (seatless, protocol v37): the host peer is the observer
    /// [`SERVER_ARMY`] and runs [`run_headless_passive`]; `clients` remote peers take armies
    /// `0..clients` and play with the built-in AI. Returns the server's final hash and the
    /// clients' `(army, hash)` pairs.
    fn run_loopback_dedicated(clients: usize, ticks: u64) -> (u64, Vec<(ArmyId, u64)>) {
        let mut hs = handshake(clients, clients, 4242, ticks);
        hs.seatless = true;
        hs.assigned_army = SERVER_ARMY;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            assert_eq!(t.local_army, SERVER_ARMY);
            let mut w = world(&hs_host.setups, hs_host.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            assert!(core.shared_ai_armies().is_empty(), "every army is a client");
            let h = run_headless_passive(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap();
            assert_eq!(w.tick(), ticks.div_ceil(TURN_TICKS) * TURN_TICKS);
            h
        });
        let client_threads: Vec<_> = (0..clients)
            .map(|_| {
                let addr = addr.clone();
                std::thread::spawn(move || {
                    let (mut c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
                    assert!(hs.seatless);
                    let mut w = world(&hs.setups, hs.seed);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let h = run_headless(&mut c, &mut core, &mut w, hs.tick_limit).unwrap();
                    (hs.assigned_army, h)
                })
            })
            .collect();
        let server = host.join().unwrap();
        let mut seen: Vec<(ArmyId, u64)> = client_threads.into_iter().map(|c| c.join().unwrap()).collect();
        seen.sort();
        let want: Vec<ArmyId> = (0..clients as ArmyId).collect();
        assert_eq!(seen.iter().map(|(a, _)| *a).collect::<Vec<_>>(), want, "armies 0..N-1 in join order");
        (server, seen)
    }

    #[test]
    fn dedicated_server_without_a_seat_and_two_remote_clients_matches_hashes() {
        let (server, clients) = run_loopback_dedicated(2, 300);
        assert_eq!(clients.len(), 2);
        assert!(clients.iter().all(|(_, h)| *h == server), "server {server:016x} clients {clients:x?}");
    }

    #[test]
    fn seatless_handshake_round_trips_and_a_v36_peer_is_refused() {
        let mut hs = handshake(2, 2, 7, 30);
        hs.seatless = true;
        hs.assigned_army = 0;
        let back = decode_handshake(&encode_handshake(&hs)).unwrap();
        assert!(back.seatless && back.player_count == 2 && back.assigned_army == 0);
        assert!(!decode_handshake(&encode_handshake(&handshake(2, 2, 7, 30))).unwrap().seatless);
        // A v36 peer is refused with the protocol mismatch message, never half-read.
        let mut old = encode_handshake(&hs);
        old[1..5].copy_from_slice(&36u32.to_le_bytes());
        let err = decode_handshake(&old).unwrap_err();
        assert!(err.contains("protocol mismatch") && err.contains("v36"), "{err}");
    }

    #[test]
    fn live_observer_follows_a_2_player_match_without_desync_or_influence() {
        let with_obs = run_loopback_obs(2, 2, 300, 1);
        assert_eq!(with_obs.len(), 3);
        assert!(with_obs.iter().all(|h| *h == with_obs[0]), "{with_obs:x?}");
        let without = run_loopback(2, 2, 300);
        assert_eq!(without[0], with_obs[0], "an observer never changes the match");
        assert!(is_observer(OBSERVER_ARMY_BASE) && !is_observer(7));
    }

    /// Host transport for [`run_rejoin`]: at turn `hold_turn` it releases the late joiners
    /// (`go`) and blocks until all `want` of their requests are queued, so they are adopted
    /// at exactly that turn however slow the machine is.
    struct HoldForJoiners {
        host: LockstepHost,
        hold_turn: Option<u64>,
        want: usize,
        go: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl TurnTransport for HoldForJoiners {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            if self.hold_turn == Some(pkt.turn) {
                *self.go.0.lock().unwrap() = true;
                self.go.1.notify_all();
                let queued = self.host.wait_for_late_joiners(self.want, Duration::from_secs(60));
                assert_eq!(queued, self.want, "late joiners never reached the host");
            }
            self.host.exchange(pkt)
        }
    }

    /// Phase 45 harness: host (rejoin enabled with `grace`) + `players - 1` clients; client
    /// `leaver` quits at tick `leave_at`, then reconnects as `rejoin_as` (and optionally a
    /// late observer joins). With `host_wait_at`, the reconnects only start once the host
    /// reaches the turn of that tick, and the host holds that turn until they arrived (so
    /// late adoption happens mid-match, at a known turn). Returns `(army, final hash, end
    /// tick)` for host, staying clients and rejoiners, plus the host core's hand-backs.
    #[allow(clippy::type_complexity)]
    fn run_rejoin(
        players: usize,
        ticks: u64,
        grace: Duration,
        leave_at: u64,
        host_wait_at: Option<u64>,
        late_observer: bool,
    ) -> (Vec<(ArmyId, u64, u64)>, Vec<(u64, ArmyId)>) {
        run_rejoin_ai(players, players, ticks, grace, leave_at, host_wait_at, late_observer, &[])
    }

    /// #117 variant of [`run_rejoin`] with AI armies: the host and the initially
    /// connected peers get `levels` explicitly (the old lobby path), while rejoiners
    /// and late observers rely only on the handshake's `ai_levels`.
    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    fn run_rejoin_ai(
        players: usize,
        armies: usize,
        ticks: u64,
        grace: Duration,
        leave_at: u64,
        host_wait_at: Option<u64>,
        late_observer: bool,
        levels: &[(ArmyId, crate::skirmish_ai::Difficulty)],
    ) -> (Vec<(ArmyId, u64, u64)>, Vec<(u64, ArmyId)>) {
        let mut hs = handshake(players, armies, 4242, ticks);
        hs.ai_levels = levels.iter().map(|(_, d)| *d).collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let spare = listener.try_clone().unwrap();
        // Without a hold the reconnects start right away (released from the beginning).
        let go = Arc::new((Mutex::new(host_wait_at.is_none()), std::sync::Condvar::new()));
        let want = 1 + usize::from(late_observer);
        let hs_host = hs.clone();
        let levels_host = levels.to_vec();
        let host_go = go.clone();
        let host = std::thread::spawn(move || {
            let mut host = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            host.enable_rejoin(Some(spare), &hs_host, grace).unwrap();
            let mut t =
                HoldForJoiners { host, hold_turn: host_wait_at.map(|at| at.div_ceil(TURN_TICKS)), want, go: host_go };
            let mut w = world(&hs_host.setups, hs_host.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            core.set_ai_levels(&levels_host);
            let h = run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap();
            (h, w.tick(), core.handbacks().to_vec())
        });
        let leaver = (players - 1) as ArmyId;
        let mut handles = Vec::new();
        for _ in 1..players {
            let addr = addr.clone();
            let go = go.clone();
            let levels_client = levels.to_vec();
            handles.push(std::thread::spawn(move || {
                let (mut c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
                let mut w = world(&hs.setups, hs.seed);
                let mut core = LockstepCore::from_handshake(&w, &hs);
                core.set_ai_levels(&levels_client);
                if hs.assigned_army != leaver {
                    let h = run_headless(&mut c, &mut core, &mut w, hs.tick_limit).unwrap();
                    return vec![(hs.assigned_army, h, w.tick())];
                }
                // Leave mid-match: dropping the transport disconnects ("process killed").
                run_headless_with(&mut c, &mut core, &mut w, hs.tick_limit, &mut |_, w| w.tick() < leave_at).unwrap();
                drop(c);
                let mut out = Vec::new();
                let mut joins = vec![leaver];
                if late_observer {
                    joins.push(REJOIN_OBSERVER);
                }
                let rejoiners: Vec<_> = joins
                    .into_iter()
                    .map(|want| {
                        let addr = addr.clone();
                        let go = go.clone();
                        std::thread::spawn(move || {
                            let (lock, cv) = &*go;
                            let released = cv
                                .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(60), |go| !*go)
                                .unwrap();
                            assert!(*released.0, "the host never reached its hold turn");
                            drop(released);
                            let (mut c, hs) =
                                LockstepClient::connect_rejoin_retry(&addr, want, Duration::from_secs(30)).unwrap();
                            assert!(hs.join_turn > 0);
                            let mut w = world(&hs.setups, hs.seed);
                            let mut core = LockstepCore::from_handshake(&w, &hs);
                            let h = run_headless(&mut c, &mut core, &mut w, hs.tick_limit).unwrap();
                            (hs.assigned_army, h, w.tick())
                        })
                    })
                    .collect();
                for r in rejoiners {
                    out.push(r.join().unwrap());
                }
                out
            }));
        }
        let (h, tick, handbacks) = host.join().unwrap();
        let mut out = vec![(0, h, tick)];
        for c in handles {
            out.extend(c.join().unwrap());
        }
        (out, handbacks)
    }

    #[test]
    fn killed_peer_rejoins_within_grace_and_ends_on_the_uninterrupted_hash() {
        let ticks = 900;
        let uninterrupted = run_loopback(2, 2, ticks);
        let (peers, handbacks) = run_rejoin(2, ticks, Duration::from_secs(20), 240, None, false);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        assert_eq!(peers.len(), 2, "{peers:?}");
        for &(army, h, tick) in &peers {
            assert_eq!(tick, limit, "army {army} played to the end");
            assert_eq!(h, uninterrupted[0], "army {army}: {h:016x} vs uninterrupted {:016x}", uninterrupted[0]);
        }
        assert!(handbacks.is_empty(), "the AI never took over");
    }

    /// Client transport for [`early_rejoin_request_is_served_without_waiting_out_the_grace`]:
    /// the first few exchanges after the leaver drops are delayed, so the host polls this
    /// army while the leaver's rejoin request arrives (it lands in `deferred`).
    struct DelayAfterDrop {
        inner: LockstepClient,
        dropped: Arc<std::sync::atomic::AtomicBool>,
        delay: Duration,
        delayed: u32,
    }

    impl TurnTransport for DelayAfterDrop {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            // The drop manifests within ~`input_delay` turns; six delayed turns cover it
            // with margin while keeping the test fast.
            if self.delayed < 6 && self.dropped.load(std::sync::atomic::Ordering::Relaxed) {
                self.delayed += 1;
                std::thread::sleep(self.delay);
            }
            self.inner.exchange(pkt)
        }
    }

    /// SEB-52: with 3 players, army 2's rejoin request reaches the host while it is still
    /// reading army 1's packet, so it is parked in `deferred`. The hold must serve it at
    /// once (no takeover, uninterrupted hash) instead of waiting out the grace and handing
    /// back from the AI. Found as ~27 s UDP soak cycles (full 25 s grace + hand-back).
    #[test]
    fn early_rejoin_request_is_served_without_waiting_out_the_grace() {
        let ticks = 900;
        let uninterrupted = run_loopback(3, 3, ticks);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let hs = handshake(3, 3, 4242, ticks);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let spare = listener.try_clone().unwrap();
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let mut host = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            host.enable_rejoin(Some(spare), &hs_host, Duration::from_secs(8)).unwrap();
            let mut w = world(&hs_host.setups, hs_host.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            let h = run_headless(&mut host, &mut core, &mut w, hs_host.tick_limit).unwrap();
            (h, w.tick(), core.handbacks().to_vec(), host.rejoins().to_vec())
        });
        let mut clients = Vec::new();
        for _ in 1..3 {
            let addr = addr.clone();
            let dropped = dropped.clone();
            clients.push(std::thread::spawn(move || {
                let (mut c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
                let mut w = world(&hs.setups, hs.seed);
                let mut core = LockstepCore::from_handshake(&w, &hs);
                if hs.assigned_army != 2 {
                    let mut t = DelayAfterDrop { inner: c, dropped, delay: Duration::from_millis(800), delayed: 0 };
                    let h = run_headless(&mut t, &mut core, &mut w, hs.tick_limit).unwrap();
                    return (hs.assigned_army, h, w.tick());
                }
                run_headless_with(&mut c, &mut core, &mut w, hs.tick_limit, &mut |_, w| w.tick() < 240).unwrap();
                dropped.store(true, std::sync::atomic::Ordering::Relaxed);
                drop(c);
                drop(core);
                drop(w);
                let (mut c, hs) = LockstepClient::connect_rejoin_retry(&addr, 2, Duration::from_secs(30)).unwrap();
                let mut w = world(&hs.setups, hs.seed);
                let mut core = LockstepCore::from_handshake(&w, &hs);
                let h = run_headless(&mut c, &mut core, &mut w, hs.tick_limit).unwrap();
                (hs.assigned_army, h, w.tick())
            }));
        }
        let (h_host, tick_host, handbacks, rejoins) = host.join().unwrap();
        assert_eq!(tick_host, limit);
        let mut peers = vec![(0, h_host, tick_host)];
        for c in clients {
            peers.push(c.join().unwrap());
        }
        assert_eq!(peers.len(), 3, "{peers:?}");
        for &(army, h, tick) in &peers {
            assert_eq!(tick, limit, "army {army} played to the end");
            assert_eq!(h, uninterrupted[0], "army {army}: {h:016x} vs uninterrupted {:016x}", uninterrupted[0]);
        }
        assert!(handbacks.is_empty(), "the AI never took over: {handbacks:?}");
        assert_eq!(rejoins.len(), 1, "one resume within grace: {rejoins:?}");
    }

    #[test]
    fn late_rejoin_takes_control_back_from_the_ai_and_a_late_observer_follows() {
        let ticks = 1200;
        let (peers, handbacks) = run_rejoin(3, ticks, Duration::ZERO, 150, Some(450), true);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        // host, staying client 1, rejoined army 2, late observer.
        let mut armies: Vec<ArmyId> = peers.iter().map(|p| p.0).collect();
        armies.sort();
        assert_eq!(armies, vec![0, 1, 2, OBSERVER_ARMY_BASE], "{peers:?}");
        for &(army, h, tick) in &peers {
            assert_eq!(tick, limit, "army {army} played to the end");
            assert_eq!(h, peers[0].1, "army {army} agrees with the host");
        }
        assert_eq!(handbacks.len(), 1, "{handbacks:?}");
        assert_eq!(handbacks[0].1, 2);
        assert!(handbacks[0].0 >= 450 && handbacks[0].0 < limit, "{handbacks:?}");
    }

    /// #117: the handshake carries every AI army's level; invalid codes and counts
    /// that do not match the AI armies are refused without trusting the count.
    #[test]
    fn handshake_ai_levels_round_trip_and_reject_invalid() {
        use crate::skirmish_ai::Difficulty;
        let mut hs = handshake(2, 4, 7, 30);
        hs.ai_levels = vec![Difficulty::Hard, Difficulty::Easy];
        let back = decode_handshake(&encode_handshake(&hs)).unwrap();
        assert_eq!(back.ai_levels, hs.ai_levels);
        let w = world(&hs.setups, hs.seed);
        let core = LockstepCore::from_handshake(&w, &back);
        assert_eq!(core.shared_ai_difficulty(2), Some(Difficulty::Hard));
        assert_eq!(core.shared_ai_difficulty(3), Some(Difficulty::Easy));
        // Empty means all Normal (hand-built handshakes).
        let plain = handshake(2, 4, 7, 30);
        let back = decode_handshake(&encode_handshake(&plain)).unwrap();
        assert!(back.ai_levels.is_empty());
        assert_eq!(LockstepCore::from_handshake(&w, &back).shared_ai_difficulty(2), Some(Difficulty::Normal));
        // Invalid level code.
        let mut bad = encode_handshake(&hs);
        *bad.last_mut().unwrap() = 200;
        assert!(decode_handshake(&bad).unwrap_err().contains("invalid AI level"));
        // Count that does not match the AI armies.
        let mut wrong = hs.clone();
        wrong.ai_levels = vec![Difficulty::Hard];
        assert!(decode_handshake(&encode_handshake(&wrong)).unwrap_err().contains("AI levels"));
        // Absurd count is rejected before any allocation sized by it.
        let mut huge = encode_handshake(&hs);
        let n = huge.len();
        huge[n - 6..n - 2].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_handshake(&huge).is_err());
    }

    /// #117: a match with a Hard AI (host/initial peers levelled the old lobby way)
    /// is rejoined after a restart and watched by a late observer; both get their
    /// level only from the handshake and end on the host's hash.
    #[test]
    fn rejoin_and_late_observer_with_hard_ai_match_host_hash() {
        use crate::skirmish_ai::Difficulty;
        let ticks = 1200;
        let levels = [(2, Difficulty::Hard)];
        let (peers, handbacks) = run_rejoin_ai(2, 3, ticks, Duration::ZERO, 150, Some(450), true, &levels);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let mut armies: Vec<ArmyId> = peers.iter().map(|p| p.0).collect();
        armies.sort();
        assert_eq!(armies, vec![0, 1, OBSERVER_ARMY_BASE], "{peers:?}");
        for &(army, h, tick) in &peers {
            assert_eq!(tick, limit, "army {army} played to the end");
            assert_eq!(h, peers[0].1, "army {army} agrees with the host");
        }
        assert_eq!(handbacks.len(), 1, "{handbacks:?}");
        assert_eq!(handbacks[0].1, 1);
    }

    #[test]
    fn rejoin_codecs_round_trip_and_reject_other_versions() {
        assert_eq!(decode_rejoin(&encode_rejoin(3)).unwrap(), 3);
        let mut bad = encode_rejoin(3);
        bad[1] ^= 0xff;
        assert!(decode_rejoin(&bad).unwrap_err().contains("mismatch"));
        let mut out = Vec::new();
        let c = NetControl::Rejoined { army: 2, turn: 77 };
        encode_control(&mut out, &c);
        assert_eq!(decode_control(&out, &mut 0).unwrap(), c);
        assert!(!c.peer_may_send(), "only the host announces hand-backs");
        let mut hs = handshake(2, 2, 1, 0);
        hs.join_turn = 123;
        assert_eq!(decode_handshake(&encode_handshake(&hs)).unwrap().join_turn, 123);
    }

    /// Phase 277: a host and a client with non-default income multipliers stay in lockstep;
    /// the client takes the values from the handshake. The multiplier changes the hash.
    #[test]
    fn loopback_income_multipliers_match_hashes_and_differ_from_default() {
        let run = |opts: crate::skirmish::GameOptions| -> (u64, u64) {
            let mut hs = handshake(2, 2, 4242, 300);
            hs.options = opts;
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let hs_host = hs.clone();
            let host = std::thread::spawn(move || {
                let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
                let mut w = world(&hs_host.setups, hs_host.seed);
                w.set_options(hs_host.options);
                let mut core = LockstepCore::from_handshake(&w, &hs_host);
                run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap()
            });
            let (mut c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
            assert_eq!(hs.options, opts, "client sees the host's options");
            let mut w = world(&hs.setups, hs.seed);
            w.set_options(hs.options);
            let mut core = LockstepCore::from_handshake(&w, &hs);
            let ch = run_headless(&mut c, &mut core, &mut w, hs.tick_limit).unwrap();
            (host.join().unwrap(), ch)
        };
        let boosted = crate::skirmish::GameOptions { mass_income_mult: 2, energy_income_mult: 3, ..Default::default() };
        let (h, c) = run(boosted);
        assert_eq!(h, c, "host and client hashes equal");
        let (dh, dc) = run(crate::skirmish::GameOptions::default());
        assert_eq!(dh, dc);
        assert_ne!(h, dh, "multipliers change the sim");
    }

    /// Phase 277: the handshake carries the multipliers; out-of-range values are refused
    /// as a final handshake error. A peer that ignores the host's values desyncs.
    #[test]
    fn income_multiplier_mismatch_is_refused_at_the_handshake() {
        let mut hs = handshake(2, 2, 7, 30);
        hs.options.mass_income_mult = 2;
        hs.options.energy_income_mult = 4;
        let back = decode_handshake(&encode_handshake(&hs)).unwrap();
        assert_eq!((back.options.mass_income_mult, back.options.energy_income_mult), (2, 4));
        for (m, e) in [(0u8, 1u8), (1, 5), (9, 9)] {
            let mut bad = hs.clone();
            bad.options.mass_income_mult = m;
            bad.options.energy_income_mult = e;
            let err = decode_handshake(&encode_handshake(&bad)).unwrap_err();
            assert!(handshake_refused(&err), "{err}");
        }
        // A peer simulating different values than the host's credits another income (and so
        // diverges as soon as resources are spent), which is why the host's values rule.
        let income = |m: u8| {
            let mut w = world(&hs.setups, hs.seed);
            w.set_options(crate::skirmish::GameOptions { mass_income_mult: m, energy_income_mult: m, ..hs.options });
            w.run(30);
            (w.armies()[0].income_mass, w.armies()[0].income_energy)
        };
        assert_ne!(income(2), income(1));
    }

    #[test]
    fn loopback_4_players_match_hashes() {
        let hashes = run_loopback(4, 4, 300);
        assert!(hashes.iter().all(|h| *h == hashes[0]), "{hashes:x?}");
    }

    #[test]
    fn loopback_3_players_plus_ai_slot_match_hashes() {
        let hashes = run_loopback(3, 4, 301);
        assert!(hashes.iter().all(|h| *h == hashes[0]), "{hashes:x?}");
    }

    #[test]
    fn async_bridge_drives_two_cores_in_lockstep() {
        let hs = handshake(2, 3, 42, 0);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host_t =
            std::thread::spawn(move || LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap());
        let (client, hs_c) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        let host = host_t.join().unwrap();
        let mut peers = vec![
            (world(&hs.setups, hs.seed), AsyncLockstepBridge::spawn(Box::new(host)), {
                let w = world(&hs.setups, hs.seed);
                LockstepCore::from_handshake(&w, &hs)
            }),
            (world(&hs_c.setups, hs_c.seed), AsyncLockstepBridge::spawn(Box::new(client)), {
                let w = world(&hs_c.setups, hs_c.seed);
                LockstepCore::from_handshake(&w, &hs_c)
            }),
        ];
        for (w, b, core) in &mut peers {
            for p in core.prime(w) {
                b.submit(p).unwrap();
            }
        }
        for _ in 0..90 {
            for (w, b, core) in &mut peers {
                loop {
                    core.queue_local(vec![Command::Stop { units: vec![] }]);
                    match core.tick(w) {
                        TickOutcome::Stalled => {
                            let (bundle, _) = b.recv_timeout(Duration::from_secs(5)).expect("bundle").expect("ok");
                            core.receive(bundle).unwrap();
                        }
                        TickOutcome::Stepped(pkts) | TickOutcome::Paused(pkts) => {
                            for p in pkts {
                                b.submit(p).unwrap();
                            }
                            break;
                        }
                    }
                }
            }
        }
        assert_eq!(peers[0].0.tick(), 90);
        assert_eq!(peers[0].0.state_hash(), peers[1].0.state_hash());
    }

    /// Phase 199: a Fortress AI slot (state, rings and crew planned on every peer) stays
    /// in sync over the lockstep loopback, beside a hard one.
    #[test]
    fn fortress_ai_slot_stays_in_lockstep() {
        use crate::skirmish_ai::Difficulty;
        let hs = handshake(2, 4, 42, 0);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host_t =
            std::thread::spawn(move || LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap());
        let (client, hs_c) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        let host = host_t.join().unwrap();
        let levels = [(2, Difficulty::Fortress), (3, Difficulty::Hard)];
        let core_for = |hs: &Handshake| {
            let w = world(&hs.setups, hs.seed);
            let mut core = LockstepCore::from_handshake(&w, hs);
            core.set_ai_levels(&levels);
            core
        };
        let mut peers = vec![
            (world(&hs.setups, hs.seed), AsyncLockstepBridge::spawn(Box::new(host)), core_for(&hs)),
            (world(&hs_c.setups, hs_c.seed), AsyncLockstepBridge::spawn(Box::new(client)), core_for(&hs_c)),
        ];
        assert_eq!(peers[0].2.shared_ai_difficulty(2), Some(Difficulty::Fortress));
        for (w, b, core) in &mut peers {
            for p in core.prime(w) {
                b.submit(p).unwrap();
            }
        }
        let ticks = 1_500;
        for _ in 0..ticks {
            for (w, b, core) in &mut peers {
                loop {
                    match core.tick(w) {
                        TickOutcome::Stalled => {
                            let (bundle, _) = b.recv_timeout(Duration::from_secs(5)).expect("bundle").expect("ok");
                            core.receive(bundle).unwrap();
                        }
                        TickOutcome::Stepped(pkts) | TickOutcome::Paused(pkts) => {
                            for p in pkts {
                                b.submit(p).unwrap();
                            }
                            break;
                        }
                    }
                }
            }
            assert_eq!(peers[0].0.state_hash(), peers[1].0.state_hash(), "desync at tick {}", peers[0].0.tick());
        }
        assert_eq!(peers[0].0.tick(), ticks);
        // The Fortress slot actually played: it owns more than its starting units.
        let owned = peers[0].0.units().filter(|u| u.army == 2 && u.alive).count();
        assert!(owned > 3, "fortress slot built nothing ({owned} units)");
    }

    // ----- Phase 21 match session -------------------------------------------------------

    type Hook = Box<dyn FnMut(&mut LockstepCore, &Skirmish) -> bool + Send>;

    struct PeerOut {
        army: ArmyId,
        result: Result<u64, String>,
        tick: u64,
        speed: u32,
        applied: Vec<AppliedControl>,
        events: Vec<NetEvent>,
        takeovers: Vec<(u64, ArmyId)>,
        shared: Vec<ArmyId>,
        recorded: Vec<(u64, ArmyId, Command)>,
    }

    fn run_peer(
        t: &mut dyn TurnTransport,
        hs: &Handshake,
        seed: u64,
        dump: Option<PathBuf>,
        make_hook: fn(ArmyId) -> Hook,
    ) -> PeerOut {
        let mut w = world(&hs.setups, seed);
        let mut core = LockstepCore::from_handshake(&w, hs);
        core.dump_dir = dump;
        let mut hook = make_hook(hs.assigned_army);
        let result = run_headless_with(t, &mut core, &mut w, hs.tick_limit, &mut *hook);
        PeerOut {
            army: hs.assigned_army,
            result,
            tick: w.tick(),
            speed: core.speed(),
            applied: core.applied_controls().to_vec(),
            events: core.drain_events(),
            takeovers: core.takeovers().to_vec(),
            shared: core.shared_ai_armies(),
            recorded: core.recorded_commands().to_vec(),
        }
    }

    /// Host + `players - 1` clients over 127.0.0.1 with per-army hooks / seeds; sorted by army.
    fn run_session(
        hs: Handshake,
        seed_of: fn(ArmyId, u64) -> u64,
        dump: Option<PathBuf>,
        make_hook: fn(ArmyId) -> Hook,
    ) -> Vec<PeerOut> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let dump_h = dump.clone();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players(listener, &hs_host, &mut |_, _| {}).unwrap();
            run_peer(&mut t, &hs_host, seed_of(0, hs_host.seed), dump_h, make_hook)
        });
        let clients: Vec<_> = (1..hs.player_count)
            .map(|_| {
                let addr = addr.clone();
                let dump = dump.clone();
                std::thread::spawn(move || {
                    let (mut c, hs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
                    let seed = seed_of(hs.assigned_army, hs.seed);
                    // `c` is dropped when this returns: a hook that leaves early disconnects.
                    run_peer(&mut c, &hs, seed, dump, make_hook)
                })
            })
            .collect();
        let mut out = vec![host.join().unwrap()];
        out.extend(clients.into_iter().map(|c| c.join().unwrap()));
        out.sort_by_key(|p| p.army);
        out
    }

    /// SEB-52: [`run_session`] over reliable-ordered UDP with `netem` impairment (per-peer
    /// seeds derived from `netem.seed`).
    fn run_session_udp(
        hs: Handshake,
        seed_of: fn(ArmyId, u64) -> u64,
        dump: Option<PathBuf>,
        make_hook: fn(ArmyId) -> Hook,
        netem: NetemConfig,
    ) -> Vec<PeerOut> {
        let mux = UdpMux::bind("127.0.0.1:0", netem.clone()).unwrap();
        let addr = mux.local_addr().to_string();
        let hs_host = hs.clone();
        let dump_h = dump.clone();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players_udp(mux, &hs_host, &mut |_, _| {}).unwrap();
            run_peer(&mut t, &hs_host, seed_of(0, hs_host.seed), dump_h, make_hook)
        });
        let clients: Vec<_> = (1..hs.player_count)
            .map(|idx| {
                let addr = addr.clone();
                let dump = dump.clone();
                let mut cn = netem.clone();
                cn.seed = cn.seed.wrapping_add((idx as u64) * 7919);
                std::thread::spawn(move || {
                    let (mut c, hs) = LockstepClient::connect_udp_retry(&addr, cn, Duration::from_secs(15)).unwrap();
                    let seed = seed_of(hs.assigned_army, hs.seed);
                    // `c` is dropped when this returns: a hook that leaves early disconnects.
                    run_peer(&mut c, &hs, seed, dump, make_hook)
                })
            })
            .collect();
        let mut out = vec![host.join().unwrap()];
        out.extend(clients.into_iter().map(|c| c.join().unwrap()));
        out.sort_by_key(|p| p.army);
        out
    }

    fn same_seed(_: ArmyId, s: u64) -> u64 {
        s
    }

    fn control_plan(army: ArmyId) -> Hook {
        use NetControl::*;
        let plan: Vec<(u64, ArmyId, NetControl)> = vec![
            (8, 1, Pause(true)),
            (12, 0, Speed(4)),
            (14, 2, Speed(2)),
            (16, 2, Pause(false)),
            (20, 1, Chat { allies: false, text: "push now".into() }),
            (21, 2, Chat { allies: true, text: "team only".into() }),
            (24, 1, Pause(true)),
            (28, 0, Pause(false)),
            (32, 1, Pause(true)),
            (36, 0, Pause(false)),
            (40, 1, Pause(true)),
            (44, 2, Pause(true)),
            (48, 2, Pause(false)),
        ];
        let mut done = vec![false; plan.len()];
        Box::new(move |core, _w| {
            let turn = core.exec_turn();
            for (i, (t, a, c)) in plan.iter().enumerate() {
                if *a == army && turn >= *t && !done[i] {
                    done[i] = true;
                    core.queue_control(c.clone());
                }
            }
            true
        })
    }

    #[test]
    fn pause_speed_and_chat_controls_apply_identically_across_peers() {
        let ticks = 240;
        let peers = run_session(handshake(3, 3, 777, ticks), same_seed, None, control_plan);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let h0 = *peers[0].result.as_ref().unwrap();
        for p in &peers {
            assert_eq!(p.result.as_ref().unwrap(), &h0, "army {} hash", p.army);
            assert_eq!(p.tick, limit);
            assert_eq!(p.applied, peers[0].applied, "army {} applied a different control order", p.army);
            assert_eq!(p.speed, 4, "host speed change applies everywhere");
            assert_eq!(p.recorded, peers[0].recorded);
        }
        let log = &peers[0].applied;
        let find = |from: ArmyId, c: NetControl| log.iter().filter(move |a| a.from == from && a.control == c);
        // First pause by army 1 and its resume by army 2 happen at the same sim tick.
        let p1 = find(1, NetControl::Pause(true)).next().unwrap();
        let r2 = find(2, NetControl::Pause(false)).next().unwrap();
        assert!(p1.accepted && r2.accepted);
        assert!(r2.turn > p1.turn);
        assert_eq!(p1.tick, r2.tick, "no ticks run while paused");
        // Speed: host accepted, client denied.
        assert!(find(0, NetControl::Speed(4)).next().unwrap().accepted);
        assert!(!find(2, NetControl::Speed(2)).next().unwrap().accepted);
        // Army 1: three pauses accepted, the fourth denied; army 2 still has its own budget.
        let a1: Vec<bool> = find(1, NetControl::Pause(true)).map(|a| a.accepted).collect();
        assert_eq!(a1, vec![true, true, true, false]);
        assert!(find(2, NetControl::Pause(true)).next().unwrap().accepted);
        // Every pause/resume pair spans zero ticks; overall the sim still reached the limit.
        let paused_turns: u64 = log
            .windows(2)
            .filter(|w| {
                w[0].control == NetControl::Pause(true) && w[0].accepted && w[1].control == NetControl::Pause(false)
            })
            .map(|w| {
                assert_eq!(w[0].tick, w[1].tick);
                w[1].turn - w[0].turn
            })
            .sum();
        assert!(paused_turns >= 4 * 3, "{paused_turns}");
        // Chat: public line everywhere, allies-only line only for army 2 (teams differ).
        let chats = |p: &PeerOut| -> Vec<String> {
            p.events
                .iter()
                .filter_map(|e| match e {
                    NetEvent::Chat { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(chats(&peers[0]), vec!["push now".to_string()]);
        assert_eq!(chats(&peers[1]), vec!["push now".to_string()]);
        assert_eq!(chats(&peers[2]), vec!["push now".to_string(), "team only".to_string()]);
    }

    /// Phase 110 abuse scenario: one peer floods in-game chat (30 lines in one turn, past its
    /// own client's guard). The host bundles only `CHAT_BURST` of them, so every peer sees the
    /// same short burst; another peer's line and the match itself are unaffected.
    #[test]
    fn in_game_chat_spam_is_throttled_by_the_host() {
        let ticks = 120;
        let plan = |army: ArmyId| -> Hook {
            let mut sent = false;
            Box::new(move |core, _w| {
                if !sent && core.exec_turn() >= 6 {
                    sent = true;
                    if army == 1 {
                        for i in 0..30 {
                            core.queue_control(NetControl::Chat { allies: false, text: format!("spam {i}") });
                        }
                    } else if army == 2 {
                        core.queue_control(NetControl::Chat { allies: false, text: "gl hf".into() });
                    }
                }
                true
            })
        };
        let peers = run_session(handshake(3, 3, 1100, ticks), same_seed, None, plan);
        let h0 = *peers[0].result.as_ref().unwrap();
        for p in &peers {
            assert_eq!(p.result.as_ref().unwrap(), &h0, "army {} hash", p.army);
            let lines: Vec<(ArmyId, String)> = p
                .events
                .iter()
                .filter_map(|e| match e {
                    NetEvent::Chat { from, text, .. } => Some((*from, text.clone())),
                    _ => None,
                })
                .collect();
            let spam = lines.iter().filter(|(f, _)| *f == 1).count();
            assert_eq!(spam, crate::chat::CHAT_BURST, "army {}: {lines:?}", p.army);
            assert!(lines.contains(&(2, "gl hf".to_string())), "army {}: {lines:?}", p.army);
        }
    }

    fn leave_at_turn_40(army: ArmyId) -> Hook {
        Box::new(move |core, _| army != 2 || core.exec_turn() < 40)
    }

    #[test]
    fn disconnect_hands_army_to_ai_and_remaining_peers_agree() {
        let ticks = 420;
        let peers = run_session(handshake(3, 3, 991, ticks), same_seed, None, leave_at_turn_40);
        let limit = ticks.div_ceil(TURN_TICKS) * TURN_TICKS;
        let (host, c1, gone) = (&peers[0], &peers[1], &peers[2]);
        assert!(gone.tick < limit, "army 2 left early");
        let h = host.result.as_ref().unwrap();
        assert_eq!(c1.result.as_ref().unwrap(), h, "remaining peers agree");
        assert_eq!(host.tick, limit);
        assert_eq!(c1.tick, limit);
        assert_eq!(host.takeovers, c1.takeovers);
        assert_eq!(host.takeovers.len(), 1);
        let (takeover_tick, army) = host.takeovers[0];
        assert_eq!(army, 2);
        assert!(takeover_tick >= gone.tick.saturating_sub(3 * TURN_TICKS));
        assert_eq!(host.shared, vec![2]);
        assert_eq!(c1.shared, vec![2]);
        assert_eq!(host.recorded, c1.recorded);
        assert!(
            host.recorded.iter().any(|(t, a, _)| *a == 2 && *t >= takeover_tick),
            "the takeover AI commands army 2"
        );
        assert!(host.events.iter().any(|e| matches!(e, NetEvent::Dropped { army: 2, .. })));
    }

    fn desync_seed(army: ArmyId, s: u64) -> u64 {
        if army == 1 { s + 1 } else { s }
    }

    fn no_hook(_: ArmyId) -> Hook {
        Box::new(|_, _| true)
    }

    #[test]
    fn desync_exchanges_summaries_and_writes_dumps() {
        let base = std::env::temp_dir().join(format!(
            "farust-desync-test-{}-{}",
            std::process::id(),
            crate::savegame::utc_stamp()
        ));
        let peers = run_session(handshake(2, 2, 31337, 300), desync_seed, Some(base.clone()), no_hook);
        for p in &peers {
            let err = p.result.as_ref().unwrap_err();
            assert!(err.contains("LOCKSTEP DESYNC at turn 0"), "{err}");
            let dir = err.split("desync dump: ").nth(1).map(PathBuf::from).expect("dump path");
            assert!(dir.starts_with(&base));
            let report = std::fs::read_to_string(dir.join("report.txt")).unwrap();
            assert!(report.contains("army 0: tick=0 units="), "{report}");
            assert!(report.contains("army 1: tick=0 units="), "{report}");
            assert!(report.contains("<-- differs from local"), "{report}");
            assert!(dir.join("peer-army0.txt").is_file() && dir.join("peer-army1.txt").is_file());
            let rep = crate::replay::Replay::load(&dir.join("commands.farust-replay")).unwrap();
            assert_eq!(rep.header.map_id, "LOOP");
            assert_eq!(rep.header.seed, desync_seed(p.army, 31337));
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Phase 91 exit: a desync injected on one peer (army 1's commander loses 5 hp on peer
    /// 0's world right after tick 40, outside any command) is pinpointed by
    /// `desync-bisect` on the two real dumps to exactly tick 40 and `units[ID].hp`.
    #[test]
    fn desync_bisect_pinpoints_an_injected_desync_to_its_tick_and_field() {
        const AT: u64 = 40;
        let base = std::env::temp_dir().join(format!(
            "farust-bisect-test-{}-{}",
            std::process::id(),
            crate::savegame::utc_stamp()
        ));
        fn perturb_on_army0(army: ArmyId) -> Hook {
            let mut armed = army == 0;
            Box::new(move |core, w| {
                if armed {
                    armed = false;
                    let unit = w.commander_of(1).expect("army 1 commander").id;
                    core.debug_perturb = Some((AT, crate::skirmish::DebugPerturb::UnitHp { unit, delta: -5 }));
                }
                true
            })
        }
        let peers = run_session(handshake(2, 2, 9191, 600), same_seed, Some(base.clone()), perturb_on_army0);
        let dirs: Vec<PathBuf> = peers
            .iter()
            .map(|p| {
                let err = p.result.as_ref().expect_err("the injected desync is detected");
                assert!(err.contains("LOCKSTEP DESYNC"), "{err}");
                err.split("desync dump: ").nth(1).map(PathBuf::from).expect("dump path")
            })
            .collect();
        for d in &dirs {
            assert!(d.join("hashes.txt").is_file() && d.join("state.txt").is_file(), "{}", d.display());
        }
        let a = crate::desync_bisect::DumpInput::load(&dirs[0]).unwrap();
        let b = crate::desync_bisect::DumpInput::load(&dirs[1]).unwrap();
        let rep = crate::desync_bisect::bisect(&a, &b, &mut |h| Ok(world(&h.setups, h.seed))).unwrap();
        let text = crate::desync_bisect::format_text(&rep, 20);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(rep.first_divergent_tick, Some(AT), "{text}");
        assert_eq!(rep.trail_divergence, Some(AT), "{text}");
        assert_eq!(rep.live[0].first_bad_tick, Some(AT), "{text}");
        assert_eq!(rep.live[0].last_good_tick, Some(AT - 1), "{text}");
        assert_eq!(rep.live[1].first_bad_tick, None, "{text}");
        assert_eq!(rep.resim_divergence, None, "same commands re-simulate identically: {text}");
        assert!(rep.command_diff.is_none() && rep.header_diffs.is_empty(), "{text}");
        let id = world(&setups(2), 9191).commander_of(1).unwrap().id;
        let paths: Vec<&str> = rep.fields().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec![format!("units[{id}].hp")], "{text}");
        let f = &rep.fields()[0];
        let (live, resim): (i64, i64) =
            (f.a.as_ref().unwrap().parse().unwrap(), f.b.as_ref().unwrap().parse().unwrap());
        assert_eq!(live - resim, -5, "{text}");
        assert!(rep.verdict.starts_with("NON-REPRODUCIBLE"), "{text}");
        assert!(text.contains(&format!("FIRST DIVERGENT TICK: {AT}")), "{text}");
    }

    /// SEB-52: the same injected desync over lossy UDP pinpoints the same tick and field.
    #[test]
    fn desync_bisect_pinpoints_an_injected_desync_over_udp() {
        const AT: u64 = 40;
        let base = std::env::temp_dir().join(format!(
            "farust-bisect-test-udp-{}-{}",
            std::process::id(),
            crate::savegame::utc_stamp()
        ));
        fn perturb_on_army0(army: ArmyId) -> Hook {
            let mut armed = army == 0;
            Box::new(move |core, w| {
                if armed {
                    armed = false;
                    let unit = w.commander_of(1).expect("army 1 commander").id;
                    core.debug_perturb = Some((AT, crate::skirmish::DebugPerturb::UnitHp { unit, delta: -5 }));
                }
                true
            })
        }
        let netem =
            NetemConfig { loss_pct: 5.0, dup_pct: 2.0, reorder_window: 3, delay_ms: 0, jitter_ms: 0, seed: 52_002 };
        let peers = run_session_udp(handshake(2, 2, 9192, 600), same_seed, Some(base.clone()), perturb_on_army0, netem);
        let dirs: Vec<PathBuf> = peers
            .iter()
            .map(|p| {
                let err = p.result.as_ref().expect_err("the injected desync is detected");
                assert!(err.contains("LOCKSTEP DESYNC"), "{err}");
                err.split("desync dump: ").nth(1).map(PathBuf::from).expect("dump path")
            })
            .collect();
        for d in &dirs {
            assert!(d.join("hashes.txt").is_file() && d.join("state.txt").is_file(), "{}", d.display());
        }
        let a = crate::desync_bisect::DumpInput::load(&dirs[0]).unwrap();
        let b = crate::desync_bisect::DumpInput::load(&dirs[1]).unwrap();
        let rep = crate::desync_bisect::bisect(&a, &b, &mut |h| Ok(world(&h.setups, h.seed))).unwrap();
        let text = crate::desync_bisect::format_text(&rep, 20);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(rep.first_divergent_tick, Some(AT), "{text}");
        assert_eq!(rep.trail_divergence, Some(AT), "{text}");
        assert_eq!(rep.live[0].first_bad_tick, Some(AT), "{text}");
        assert_eq!(rep.live[0].last_good_tick, Some(AT - 1), "{text}");
        assert_eq!(rep.live[1].first_bad_tick, None, "{text}");
        assert_eq!(rep.resim_divergence, None, "same commands re-simulate identically: {text}");
        assert!(rep.command_diff.is_none() && rep.header_diffs.is_empty(), "{text}");
        let id = world(&setups(2), 9192).commander_of(1).unwrap().id;
        let paths: Vec<&str> = rep.fields().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec![format!("units[{id}].hp")], "{text}");
        let f = &rep.fields()[0];
        let (live, resim): (i64, i64) =
            (f.a.as_ref().unwrap().parse().unwrap(), f.b.as_ref().unwrap().parse().unwrap());
        assert_eq!(live - resim, -5, "{text}");
        assert!(rep.verdict.starts_with("NON-REPRODUCIBLE"), "{text}");
        assert!(text.contains(&format!("FIRST DIVERGENT TICK: {AT}")), "{text}");
    }

    #[test]
    fn control_codec_round_trips_in_packets_and_rejects_forged_drops() {
        let pkt = TurnPacket {
            turn: 2,
            hash: 3,
            commands: vec![],
            controls: vec![NetControl::Chat { allies: false, text: "x".into() }],
        };
        let enc = encode_turn(&pkt);
        assert_eq!(decode_turn(&enc).unwrap(), pkt);
        assert!(decode_turn(&enc[..enc.len() - 1]).is_err());
        let mut bad = enc.clone();
        bad.push(9);
        assert!(decode_turn(&bad).is_err());
        let s = setups(2);
        let w = world(&s, 1);
        let mut core = LockstepCore::new(&w, 1, 2, TURN_TICKS, 1);
        core.queue_control(NetControl::Dropped(0));
        core.queue_control(NetControl::InputDelay(5));
        core.queue_control(NetControl::Pause(true));
        assert_eq!(core.prime(&w)[0].controls, vec![NetControl::Pause(true)]);
    }

    // ----- Phase 44: UDP lockstep, lossy netem, adaptive input delay & hole punching ----

    struct UdpLoopbackRun {
        hashes: Vec<u64>,
        host_netem: NetemStats,
        client_netem: Vec<NetemStats>,
        delay_changes: Vec<Vec<(u64, u64)>>,
    }

    fn run_udp_loopback(
        players: usize,
        armies: usize,
        ticks: u64,
        host_netem: NetemConfig,
        client_netem_base: NetemConfig,
    ) -> UdpLoopbackRun {
        let hs = handshake(players, armies, 4242, ticks);
        let mux = UdpMux::bind("127.0.0.1:0", host_netem).unwrap();
        let addr = mux.local_addr().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players_udp(mux, &hs_host, &mut |_, _| {}).unwrap();
            let mut w = world(&hs_host.setups, hs_host.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            let h = run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap();
            let st = t.netem_stats().unwrap_or_default();
            (h, st, core.delay_changes().to_vec())
        });
        let clients: Vec<_> = (1..players)
            .map(|idx| {
                let addr = addr.clone();
                let mut cn = client_netem_base.clone();
                cn.seed = cn.seed.wrapping_add((idx as u64) * 7919);
                std::thread::spawn(move || {
                    let (mut c, hs) = LockstepClient::connect_udp_retry(&addr, cn, Duration::from_secs(15)).unwrap();
                    let mut w = world(&hs.setups, hs.seed);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    let h = run_headless(&mut c, &mut core, &mut w, hs.tick_limit).unwrap();
                    let st = c.netem_stats().unwrap_or_default();
                    (hs.assigned_army, h, w.tick(), st, core.delay_changes().to_vec())
                })
            })
            .collect();
        let (h_host, host_st, host_dc) = host.join().unwrap();
        let mut hashes = vec![h_host];
        let mut client_sts = Vec::new();
        let mut dcs = vec![host_dc];
        let mut seen = Vec::new();
        for c in clients {
            let (army, h, tick, st, dc) = c.join().unwrap();
            assert_eq!(tick, ticks.div_ceil(TURN_TICKS) * TURN_TICKS);
            seen.push(army);
            hashes.push(h);
            client_sts.push(st);
            dcs.push(dc);
        }
        seen.sort();
        assert_eq!(seen, (1..players as ArmyId).collect::<Vec<_>>());
        UdpLoopbackRun { hashes, host_netem: host_st, client_netem: client_sts, delay_changes: dcs }
    }

    #[test]
    fn udp_lossy_netem_2_and_3_peer_matches_tcp_hash() {
        let lossy =
            NetemConfig { loss_pct: 5.0, dup_pct: 2.0, reorder_window: 3, delay_ms: 0, jitter_ms: 0, seed: 44_001 };
        for (players, armies, ticks) in [(2, 2, 240u64), (3, 4, 240u64)] {
            let tcp_hashes = run_loopback(players, armies, ticks);
            assert!(tcp_hashes.iter().all(|h| *h == tcp_hashes[0]));
            let expected = tcp_hashes[0];

            let clean = run_udp_loopback(players, armies, ticks, NetemConfig::default(), NetemConfig::default());
            assert!(
                clean.hashes.iter().all(|h| *h == expected),
                "clean UDP ({players}p) mismatch: {:x?} vs tcp {expected:x}",
                clean.hashes
            );

            let lossy_run = run_udp_loopback(players, armies, ticks, lossy.clone(), lossy.clone());
            assert!(
                lossy_run.hashes.iter().all(|h| *h == expected),
                "lossy UDP ({players}p) mismatch: {:x?} vs tcp {expected:x}",
                lossy_run.hashes
            );
            let total_dropped: u64 =
                lossy_run.host_netem.dropped + lossy_run.client_netem.iter().map(|s| s.dropped).sum::<u64>();
            let total_duped: u64 =
                lossy_run.host_netem.duplicated + lossy_run.client_netem.iter().map(|s| s.duplicated).sum::<u64>();
            let total_reordered: u64 =
                lossy_run.host_netem.reordered + lossy_run.client_netem.iter().map(|s| s.reordered).sum::<u64>();
            assert!(total_dropped > 0, "expected simulated drops ({players}p)");
            assert!(total_duped > 0, "expected simulated duplicates ({players}p)");
            assert!(total_reordered > 0, "expected simulated reorders ({players}p)");
        }
    }

    #[test]
    fn adaptive_input_delay_curve_core_sync_and_high_rtt_udp() {
        // 1. Curve & clamping checks.
        assert_eq!(compute_adaptive_delay(1.0, 0.5, TURN_TICKS), 2);
        assert_eq!(compute_adaptive_delay(120.0, 10.0, TURN_TICKS), 2);
        assert_eq!(compute_adaptive_delay(160.0, 20.0, TURN_TICKS), 3);
        assert_eq!(compute_adaptive_delay(320.0, 40.0, TURN_TICKS), 4);
        assert_eq!(compute_adaptive_delay(2000.0, 500.0, TURN_TICKS), ADAPTIVE_MAX_DELAY);

        // 2. Controller step-up and hysteresis step-down.
        let mut ctrl = AdaptiveDelayController::new(true, DEFAULT_INPUT_DELAY, TURN_TICKS);
        assert_eq!(ctrl.maybe_adjust(2, 400.0, 50.0), None, "wait until turn 4");
        assert_eq!(ctrl.maybe_adjust(8, 350.0, 50.0), Some(4));
        assert_eq!(ctrl.maybe_adjust(16, 10.0, 2.0), None, "first low window builds hysteresis");
        assert_eq!(ctrl.maybe_adjust(24, 10.0, 2.0), Some(3), "steps down by 1 after hysteresis");
        assert_eq!(ctrl.maybe_adjust(32, 10.0, 2.0), None);
        assert_eq!(ctrl.maybe_adjust(40, 10.0, 2.0), Some(2));
        assert_eq!(ctrl.maybe_adjust(48, 10.0, 2.0), None, "clamped at ADAPTIVE_MIN_DELAY");

        // 3. Synchronized delay increase (2 -> 4) AND decrease (4 -> 2) across two cores.
        let s = setups(2);
        let mut w0 = world(&s, 101);
        let mut w1 = world(&s, 101);
        let mut c0 = LockstepCore::new(&w0, 0, 2, TURN_TICKS, 2);
        let mut c1 = LockstepCore::new(&w1, 1, 2, TURN_TICKS, 2);
        let mut q0: VecDeque<TurnPacket> = c0.prime(&w0).into();
        let mut q1: VecDeque<TurnPacket> = c1.prime(&w1).into();
        let exchange_pair = |c0: &mut LockstepCore, c1: &mut LockstepCore, p0: TurnPacket, p1: TurnPacket| {
            assert_eq!(p0.turn, p1.turn);
            let turn = p0.turn;
            let mut controls = Vec::new();
            if turn == 5 {
                controls.push((SYSTEM_SENDER, NetControl::InputDelay(4)));
            } else if turn == 14 {
                controls.push((SYSTEM_SENDER, NetControl::InputDelay(2)));
            }
            let b = canonicalize_bundle(TurnBundle {
                turn,
                hashes: vec![(0, p0.hash), (1, p1.hash)],
                batches: vec![(0, p0.commands), (1, p1.commands)],
                controls,
            });
            c0.receive(b.clone()).unwrap();
            c1.receive(b).unwrap();
        };
        while let (Some(p0), Some(p1)) = (q0.pop_front(), q1.pop_front()) {
            exchange_pair(&mut c0, &mut c1, p0, p1);
        }
        for _ in 0..90 {
            let o0 = c0.tick(&mut w0);
            let o1 = c1.tick(&mut w1);
            let (TickOutcome::Stepped(pkts0), TickOutcome::Stepped(pkts1)) = (o0, o1) else {
                panic!("expected both cores to step cleanly without stalling");
            };
            assert_eq!(pkts0.len(), pkts1.len());
            for (p0, p1) in pkts0.into_iter().zip(pkts1) {
                exchange_pair(&mut c0, &mut c1, p0, p1);
            }
        }
        assert_eq!(w0.state_hash(), w1.state_hash());
        assert_eq!(c0.delay_changes(), &[(5, 4), (14, 2)]);
        assert_eq!(c1.delay_changes(), &[(5, 4), (14, 2)]);
        assert_eq!(c0.input_delay, 2);
        assert_eq!(c1.input_delay, 2);

        // 4. Live high-RTT UDP loopback triggers host-driven adaptive delay and stays in sync.
        let high_rtt =
            NetemConfig { loss_pct: 2.0, dup_pct: 1.0, reorder_window: 0, delay_ms: 95, jitter_ms: 15, seed: 44_999 };
        let run = run_udp_loopback(2, 2, 48, high_rtt.clone(), high_rtt);
        assert_eq!(run.hashes[0], run.hashes[1], "high-RTT UDP peers desynced");
        assert!(!run.delay_changes[0].is_empty(), "expected host to increase input_delay under ~200ms RTT");
        assert_eq!(
            run.delay_changes[0], run.delay_changes[1],
            "all peers must apply identical delay changes on the same turns"
        );
        assert!(run.delay_changes[0][0].1 > DEFAULT_INPUT_DELAY, "expected delay > 2, got {:?}", run.delay_changes[0]);
    }

    #[test]
    fn udp_rendezvous_hole_punch_lockstep_match() {
        let rv = crate::rendezvous::RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();
        let hs = handshake(2, 2, 7744, 150);
        let lossy =
            NetemConfig { loss_pct: 5.0, dup_pct: 2.0, reorder_window: 3, delay_ms: 0, jitter_ms: 0, seed: 44_777 };
        let (code_tx, code_rx) = mpsc::channel();
        let hs_host = hs.clone();
        let rv_h = rv_addr.clone();
        let netem_h = lossy.clone();
        let host_t = std::thread::spawn(move || {
            // Register via code with UDP hole punching enabled; send invite code once bound.
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let tcp_addr = listener.local_addr().unwrap();
            let udp_mux = UdpMux::bind("127.0.0.1:0", netem_h).unwrap();
            udp_mux.set_accepting(true);
            let punch_mux = udp_mux.clone();
            let mut reg = crate::rendezvous::HostRegistration::register_with_udp(
                &rv_h,
                tcp_addr,
                udp_mux.clone(),
                "Host",
                &hs_host.map_id,
                Duration::from_secs(3),
                Box::new(|_, _| {}),
                Box::new(move |tok, targets| {
                    let _ = punch_mux.start_punch(tok, ROLE_HOST, targets, Duration::from_secs(3));
                }),
            )
            .unwrap();
            let _ = code_tx.send(reg.code.clone());
            let mut t = LockstepHost::accept_players_udp(udp_mux, &hs_host, &mut |_, _| {}).unwrap();
            reg.close();
            let mut w = world(&hs_host.setups, hs_host.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap()
        });

        let code = code_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (mut client, c_hs, via) = LockstepClient::connect_code_udp_retry_pref(
            &rv_addr,
            &code,
            crate::rendezvous::PathPref::Direct,
            lossy,
            Duration::from_secs(10),
        )
        .unwrap();
        assert!(via.is_udp(), "expected punched UDP connection, got {via:?}");
        let mut w_c = world(&c_hs.setups, c_hs.seed);
        let mut core_c = LockstepCore::from_handshake(&w_c, &c_hs);
        let h_client = run_headless(&mut client, &mut core_c, &mut w_c, c_hs.tick_limit).unwrap();
        let h_host = host_t.join().unwrap();
        assert_eq!(h_host, h_client, "punched UDP lockstep hashes must match");
    }

    #[test]
    fn loopback_mod_sync_transfers_mod_and_matches_sim_hash() {
        use crate::blueprint;
        use crate::mods::{Mod, apply};
        use crate::skirmish::{Role, UnitType};

        let mod_info = "name = 'Sync Heavy Tank'\nuid = 'sync-heavy-tank-v1'\nversion = 1\nauthor = 'Test'\ndescription = 'Boosts UEL0201 gun'\n";
        let mod_bp = r#"UnitBlueprint {
            Merge = true,
            Defense = { MaxHealth = 500 },
            Weapon = { { Damage = 85, MaxRadius = 32, RateOfFire = 2.0, MuzzleVelocity = 48, DamageRadius = 2.5 } },
        }"#;
        let host_mod =
            Mod::from_memory(mod_info, vec![("units/UEL0201/UEL0201_unit.bp".into(), mod_bp.into())], "sync-heavy");
        let expected_id = host_mod.identity();

        let base_bp = r#"UnitBlueprint {
            Description = 'Light Tank',
            Categories = {'UEF','MOBILE','LAND','TECH1','DIRECTFIRE'},
            Defense = { MaxHealth = 250 },
            Economy = { BuildCostMass = 50, BuildCostEnergy = 250, BuildTime = 200 },
            Intel = { VisionRadius = 20 },
            Physics = { MaxSpeed = 3.5, MotionType = 'RULEUMT_Land' },
            Weapon = { { Label = 'Gun', Damage = 15, MaxRadius = 18, RateOfFire = 0.5, MuzzleVelocity = 25 } },
        }"#;

        let build_modded_world = |setups: &[ArmySetup], seed: u64, applied: &[Mod]| {
            let mut cat = test_catalog();
            let mut roots = BTreeMap::new();
            roots.insert("UEL0201".into(), blueprint::parse_blueprint(base_bp).unwrap());
            apply(&mut roots, applied).unwrap();
            cat.types.insert("UEL0201".into(), UnitType::from_blueprint("UEL0201", Role::Mobile, &roots["UEL0201"]));
            cat.mods = applied.iter().map(Mod::identity).collect();
            let grid = PathGrid::new(64, 64, 4 * SCALE);
            let mut w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], setups, seed).unwrap();
            let u0 = w.spawn_unit(0, "UEL0201", (100 * SCALE, 100 * SCALE)).unwrap();
            let u1 = w.spawn_unit(1, "RT", (124 * SCALE, 100 * SCALE)).unwrap();
            w.issue(0, Command::Attack { units: vec![u0], target: u1, queue: false });
            w.issue(1, Command::Attack { units: vec![u1], target: u0, queue: false });
            w
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let mut hs_host = handshake(2, 2, 777, 90);
        hs_host.mods = vec![expected_id.clone()];
        let host_mod_clone = host_mod.clone();
        let hs_for_host = hs_host.clone();

        let host_thread = std::thread::spawn(move || {
            let mut t = LockstepHost::accept_players_with_mods(
                listener,
                &hs_for_host,
                std::slice::from_ref(&host_mod_clone),
                &mut |_, _| {},
            )
            .unwrap();
            let mut w =
                build_modded_world(&hs_for_host.setups, hs_for_host.seed, std::slice::from_ref(&host_mod_clone));
            let mut core = LockstepCore::from_handshake(&w, &hs_for_host);
            run_headless(&mut t, &mut core, &mut w, hs_for_host.tick_limit).unwrap()
        });

        let cache_dir = std::env::temp_dir().join(format!("farust-net-modsync-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache_dir);
        let (mut client, hs_client, synced) = LockstepClient::connect_with_mods(&addr, &[], &cache_dir).unwrap();
        assert_eq!(hs_client.mods, vec![expected_id.clone()]);
        assert_eq!(synced.len(), 1);
        assert_eq!(synced[0].identity(), expected_id);
        assert!(synced[0].dir.as_ref().is_some_and(|d| d.starts_with(&cache_dir)));

        let mut w_client = build_modded_world(&hs_client.setups, hs_client.seed, &synced);
        let mut core_client = LockstepCore::from_handshake(&w_client, &hs_client);
        let h_client = run_headless(&mut client, &mut core_client, &mut w_client, hs_client.tick_limit).unwrap();
        let h_host = host_thread.join().unwrap();
        assert_eq!(h_host, h_client, "host and synced client must finish with identical sim hash");

        // Verify the synced mod actually changed the sim hash relative to unmodded stock.
        let mut w_stock = build_modded_world(&hs_host.setups, hs_host.seed, &[]);
        w_stock.run(hs_host.tick_limit);
        assert_ne!(h_host, w_stock.state_hash(), "mod must alter sim outcome");
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn mod_sync_hash_mismatch_aborts_cleanly() {
        use crate::mods::{Mod, encode_mod_bundle};

        let host_mod = Mod::from_memory(
            "name = 'Tamper Test'\nuid = 'tamper-test-v1'\nversion = 1\n",
            vec![(
                "units/UEL0201/UEL0201_unit.bp".into(),
                "UnitBlueprint { Merge = true, Defense = { MaxHealth = 500 } }".into(),
            )],
            "tamper",
        );
        let mut bad_bundle = encode_mod_bundle(&host_mod).unwrap();
        let last = bad_bundle.len() - 2;
        bad_bundle[last] ^= 0x01; // Corrupt blueprint byte -> hash mismatch!

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let mut hs_host = handshake(2, 2, 123, 30);
        hs_host.mods = vec![host_mod.identity()];

        let host_t = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ps = PeerStream::Tcp(stream);
            ps.write_frame(&encode_handshake(&hs_host)).unwrap();
            let req = decode_mod_sync_req(&ps.read_frame().unwrap()).unwrap();
            assert_eq!(req, (vec![0], false));
            ps.write_frame(&encode_mod_chunk(0, bad_bundle.len() as u32, 0, &bad_bundle)).unwrap();
            decode_mod_sync_ack(&ps.read_frame().unwrap()).unwrap()
        });

        let cache_dir = std::env::temp_dir().join(format!("farust-net-modsync-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache_dir);
        let Err(client_err) = LockstepClient::connect_with_mods(&addr, &[], &cache_dir) else {
            panic!("expected a hash mismatch")
        };
        assert!(client_err.contains("hash mismatch"), "expected hash mismatch error, got: {client_err}");
        let host_ack = host_t.join().unwrap();
        assert!(host_ack.is_err(), "host should receive mod sync rejection");
        assert!(!cache_dir.exists() || std::fs::read_dir(&cache_dir).unwrap().count() == 0);
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    /// Phase 102: a client without a generated map regenerates it from the seed in its id and
    /// requests no transfer; when the host's folder differs from the regenerated one (hash
    /// mismatch) the client falls back to the Phase 88 transfer and gets the host's bytes.
    #[test]
    fn generated_map_syncs_by_seed_and_falls_back_to_transfer() {
        use crate::map_pack::{MapSyncCfg, TempDir, hash_map_dir};
        let g = crate::mapgen::generate(&crate::mapgen::Spec::new(77, 5, 2).unwrap(), 2).unwrap();
        let host_game = TempDir::new("gen_host");
        let host_dir = g.write_to(&host_game.0).unwrap();
        let client_game = TempDir::new("gen_client");
        let cache = TempDir::new("gen_cache");
        let cfg = MapSyncCfg {
            game_dir: client_game.0.clone(),
            cache_dir: cache.0.join("maps"),
            progress: Some(Default::default()),
        };
        let mut hs = handshake(2, 2, 88, 30);
        hs.map_id = g.id.clone();
        hs.map_hash = g.hash;
        hs.map_dir = Some(host_dir.clone());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host_t = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ps = PeerStream::Tcp(stream);
            ps.write_frame(&encode_handshake(&hs_host)).unwrap();
            decode_mod_sync_req(&ps.read_frame().unwrap()).unwrap()
        });
        let (_c, chs, _) = LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &cfg).unwrap();
        assert_eq!(host_t.join().unwrap(), (vec![], false), "no map transfer requested");
        let got = chs.map_dir.clone().expect("regenerated");
        assert!(got.starts_with(cache.0.join("maps")));
        assert_eq!(hash_map_dir(&got).unwrap().hash, g.hash);
        assert!(cfg.progress.as_ref().unwrap().lock().unwrap().is_none(), "no download");
        let ctx = crate::skirmish::MapContext::load_for_handshake(&client_game.0, &chs).unwrap();
        assert_eq!(ctx.starts.len(), 2);

        // A host whose folder differs (edited after generation): regeneration gives another hash,
        // so the client requests the map and installs the host's bytes.
        let save = host_dir.join(format!("{}_save.lua", g.id));
        let mut text = std::fs::read_to_string(&save).unwrap();
        text.push_str("-- edited\n");
        std::fs::write(&save, text).unwrap();
        let edited = hash_map_dir(&host_dir).unwrap();
        assert_ne!(edited.hash, g.hash);
        hs.map_hash = edited.hash;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host_t = std::thread::spawn(move || {
            LockstepHost::accept_players_with_mods(listener, &hs_host, &[], &mut |_, _| {}).map(|_| ())
        });
        let (_c, chs, _) = LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &cfg).unwrap();
        host_t.join().unwrap().unwrap();
        assert_eq!(hash_map_dir(&chs.map_dir.unwrap()).unwrap(), edited);
        let t = cfg.progress.as_ref().unwrap().lock().unwrap().clone().expect("transfer");
        assert_eq!(t.finished, Some(Ok(())));
    }

    /// A dedicated match that is called off while it waits tells the clients already connected
    /// why, in words, instead of leaving them on a dead link.
    #[test]
    fn a_closed_waiting_match_tells_its_clients_why() {
        let mut hs = handshake(2, 2, 7, 0);
        hs.seatless = true; // a dedicated server: both seats are for clients
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let close = CloseSignal::default();
        let (c2, hs2) = (close.clone(), hs.clone());
        let server = std::thread::spawn(move || {
            LockstepHost::accept_players_abortable(listener, &hs2, &[], &c2, &mut |_, _| {}).map(|_| ())
        });
        let waiting = std::thread::spawn(move || {
            let (mut c, _) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
            c.exchange(TurnPacket { turn: 0, hash: 0, commands: Vec::new(), controls: Vec::new() }).err()
        });
        // Give the client time to be accepted (it takes the first of two seats), then close.
        std::thread::sleep(Duration::from_millis(500));
        close.close("This match was closed: only 1 of 2 players arrived.");
        let told = waiting.join().unwrap().expect("the client gets an error, not a turn");
        assert_eq!(told, "This match was closed: only 1 of 2 players arrived.");
        let ended = server.join().unwrap().unwrap_err();
        assert!(ended.contains("was closed"), "{ended}");
    }

    /// Phase 157: a client whose FA data differs from the host's refuses the handshake and
    /// names the files (instead of desyncing at tick 0); the host turns it away and keeps
    /// the slot open, so a client with the same data still joins and the match starts.
    #[test]
    fn different_fa_data_is_refused_by_name_and_the_slot_stays_open() {
        use crate::map_pack::{MapSyncCfg, TempDir};
        use crate::sim_data::tests::sim_install;
        let host_game = TempDir::new("simdata_host");
        let good_game = TempDir::new("simdata_good");
        let bad_game = TempDir::new("simdata_bad");
        let cache = TempDir::new("simdata_cache");
        sim_install(&host_game.0);
        sim_install(&good_game.0);
        sim_install(&bad_game.0);
        crate::install_check::fixtures::zip_with(
            &bad_game.0.join("gamedata").join("env.scd"),
            &["env/fixture.lua", "env/props/extra_prop.bp"],
        );
        let cfg = |g: &Path| MapSyncCfg { game_dir: g.to_path_buf(), cache_dir: cache.0.join("maps"), progress: None };
        let hs = handshake(2, 2, 88, 30).with_sim_data(&host_game.0);
        // Phase 177: the sim archives plus the never-compared legacy `loc_US.scd` slot.
        assert_eq!(hs.sim_data.len(), crate::sim_data::SIM_ARCHIVES.len() + 1);
        assert!(hs.sim_data.iter().filter(|a| !crate::sim_data::is_language_archive(&a.name)).all(|a| a.hash != 0));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host_t = std::thread::spawn(move || {
            let mut joined = Vec::new();
            LockstepHost::accept_players_with_mods(listener, &hs_host, &[], &mut |a, _| joined.push(a))
                .map(|h| (joined, h.clients.len()))
        });
        let err = LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &cfg(&bad_game.0))
            .map(|_| ())
            .unwrap_err();
        assert!(err.contains("env.scd differs from the host's"), "{err}");
        assert!(!err.contains("units.scd"), "only the altered archive is named: {err}");
        let (_c, chs, _) =
            LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &cfg(&good_game.0)).unwrap();
        assert_eq!(chs.sim_data, hs.sim_data);
        let (joined, clients) = host_t.join().unwrap().unwrap();
        assert_eq!((joined, clients), (vec![1], 1), "the refused client took no slot");

        // A refusal reaches the host as a named reason, not a broken stream.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host_t = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ps = PeerStream::Tcp(stream);
            host_send_handshake_and_sync(&mut ps, &hs_host, &[], None)
        });
        let _ = LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &cfg(&bad_game.0));
        let host_err = host_t.join().unwrap().unwrap_err();
        assert_eq!(peer_refusal(&host_err).map(|r| r.contains("env.scd differs")), Some(true), "{host_err}");
        // An unidentified host (no fingerprint) checks nothing: the different install joins.
        let mut plain = hs.clone();
        plain.sim_data.clear();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let host_t = std::thread::spawn(move || {
            LockstepHost::accept_players_with_mods(listener, &plain, &[], &mut |_, _| {}).map(|_| ())
        });
        LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &cfg(&bad_game.0)).unwrap();
        host_t.join().unwrap().unwrap();
    }

    /// Phase 88: the CLI host path streams the map to a client without it; a host that sends a
    /// tampered map (byte flipped / forged content) or an oversize one is refused, nothing is
    /// cached and the host gets the rejection.
    #[test]
    fn map_sync_over_the_handshake_and_tamper_or_oversize_refusal() {
        use crate::map_pack::{MapSyncCfg, TempDir, encode_map_bundle, hash_map_dir, write_test_map};
        let host_game = TempDir::new("wire_host");
        let host_dir = write_test_map(&host_game.0.join("maps"), "PACK_W", 3);
        let want = hash_map_dir(&host_dir).unwrap();
        let client_game = TempDir::new("wire_client");
        let cache = TempDir::new("wire_cache");
        let cfg = |sub: &str| MapSyncCfg {
            game_dir: client_game.0.clone(),
            cache_dir: cache.0.join(sub),
            progress: Some(Default::default()),
        };
        let mut hs = handshake(2, 2, 88, 30);
        hs.map_id = "PACK_W".into();
        hs.map_hash = want.hash;
        hs.map_dir = Some(host_dir.clone());

        // Honest CLI host.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host_t = std::thread::spawn(move || {
            LockstepHost::accept_players_with_mods(listener, &hs_host, &[], &mut |_, _| {}).map(|_| ())
        });
        let ok_cfg = cfg("ok");
        let (_c, chs, _) = LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &ok_cfg).unwrap();
        host_t.join().unwrap().unwrap();
        let got = chs.map_dir.clone().unwrap();
        assert_eq!(hash_map_dir(&got).unwrap(), want);
        assert_eq!(chs.map_identity().unwrap().hash, want.hash);
        let ctx = crate::skirmish::MapContext::load_for_handshake(&client_game.0, &chs).unwrap();
        assert_eq!((ctx.map_id.as_str(), ctx.starts.len()), ("PACK_W", 4));
        // A second join finds the cached copy and requests nothing.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_again = hs.clone();
        let host_t = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ps = PeerStream::Tcp(stream);
            ps.write_frame(&encode_handshake(&hs_again)).unwrap();
            decode_mod_sync_req(&ps.read_frame().unwrap()).unwrap()
        });
        let (_c, chs2, _) = LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &ok_cfg).unwrap();
        assert_eq!(host_t.join().unwrap(), (vec![], false));
        assert_eq!(chs2.map_dir, Some(got));

        // Malicious hosts: a flipped byte, forged content under the advertised hash, oversize.
        let honest = encode_map_bundle("PACK_W", &host_dir).unwrap();
        let mut flipped = honest.clone();
        let n = flipped.len();
        flipped[n - 3] ^= 0x40;
        let files = vec![("PACK_W_scenario.lua".to_string(), b"ScenarioInfo = {}".to_vec())];
        let forged = crate::map_pack::encode_bundle_raw("PACK_W", want.hash, &files);
        let oversize_total = (crate::map_pack::MAX_MAP_BUNDLE_BYTES + 64 * 1024 + 1) as u32;
        for (case, bundle, total, expect) in [
            ("flip", flipped, None, "hash mismatch"),
            ("forged", forged, None, "hash mismatch"),
            ("oversize", vec![0u8; 1024], Some(oversize_total), "exceeds"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let hs_bad = hs.clone();
            let host_t = std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let mut ps = PeerStream::Tcp(stream);
                ps.write_frame(&encode_handshake(&hs_bad)).unwrap();
                let req = decode_mod_sync_req(&ps.read_frame().unwrap()).unwrap();
                assert_eq!(req, (vec![], true), "the client asks for the map");
                let total = total.unwrap_or(bundle.len() as u32);
                ps.write_frame(&encode_mod_chunk(MAP_CHUNK_INDEX, total, 0, &bundle)).unwrap();
                decode_mod_sync_ack(&ps.read_frame().unwrap()).unwrap()
            });
            let bad_cfg = cfg(case);
            let Err(e) = LockstepClient::connect_with_sync(&addr, &[], &cache.0.join("mods"), &bad_cfg) else {
                panic!("{case}: tampered map accepted");
            };
            assert!(e.contains(expect), "{case}: {e}");
            assert!(host_t.join().unwrap().is_err(), "{case}: the host is told");
            let slot = cache.0.join(case);
            assert!(crate::map_pack::synced_map_dirs(&slot).is_empty(), "{case}: nothing cached");
            let t = bad_cfg.progress.as_ref().unwrap().lock().unwrap().clone().unwrap();
            assert!(matches!(t.finished, Some(Err(_))), "{case}: {t:?}");
        }
    }

    // -----------------------------------------------------------------------------------
    // Phase 200: real network round trips
    // -----------------------------------------------------------------------------------

    /// Exchanges turn `k` no earlier than `epoch + k * period` (a live game's pacing).
    struct Paced<T: TurnTransport> {
        inner: T,
        epoch: Instant,
        period: Duration,
    }

    impl<T: TurnTransport> TurnTransport for Paced<T> {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            let due = self.epoch + self.period * pkt.turn as u32;
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
            self.inner.exchange(pkt)
        }

        fn ping_board(&self) -> Option<PingBoard> {
            self.inner.ping_board()
        }
    }

    /// A real (scripted-AI) match over loopback TCP paced at 60 ms turns for ~2.5 s: echo
    /// requests flow on both links the whole time, the peers stay in sync, and both boards
    /// end with a small round trip.
    #[test]
    fn lockstep_stays_in_sync_with_pings_flowing() {
        let hs = handshake(2, 2, 200, 120);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let epoch = Instant::now() + Duration::from_millis(300);
        let period = Duration::from_millis(60);
        let hs_h = hs.clone();
        let host = std::thread::spawn(move || {
            let t = LockstepHost::accept_players_with_mods(listener, &hs_h, &[], &mut |_, _| {}).unwrap();
            let mut t = Paced { inner: t, epoch, period };
            let mut w = world(&hs_h.setups, hs_h.seed);
            let mut core = LockstepCore::from_handshake(&w, &hs_h);
            let h = run_headless(&mut t, &mut core, &mut w, hs_h.tick_limit).unwrap();
            (h, t.ping_board().unwrap())
        });
        let (c, chs) =
            LockstepClient::connect_with_mods(&addr, &[], &std::env::temp_dir()).map(|(c, h, _)| (c, h)).unwrap();
        let mut c = Paced { inner: c, epoch, period };
        let mut w = world(&chs.setups, chs.seed);
        let mut core = LockstepCore::from_handshake(&w, &chs);
        let ch = run_headless(&mut c, &mut core, &mut w, chs.tick_limit).unwrap();
        let cb = c.ping_board().unwrap();
        let (hh, hb) = host.join().unwrap();
        assert_eq!(hh, ch, "peers out of sync with pings flowing");
        let (h_ping, c_ping) = (hb.worst(0, 2), cb.worst(1, 2));
        eprintln!("phase 200 in-sync match: host ping {h_ping:?} ms, client ping {c_ping:?} ms");
        // A round trip measured during the match cannot exceed the match's own wall time (this
        // holds on a loaded machine too and catches a wrong unit); "small" is a budget.
        let elapsed_ms = epoch.elapsed().as_secs_f64() * 1000.0;
        for (who, ping) in [("host", h_ping), ("client", c_ping)] {
            assert!(ping.is_some_and(|p| p > 0.0 && p <= elapsed_ms), "{who} measured {ping:?} in {elapsed_ms:.0} ms");
            crate::test_support::wall_clock_budget(ping.is_some_and(|p| p < 15.0), || format!("{who} ping {ping:?}"));
        }
    }

    /// The pinged link keeps turn frames in order, answers echo requests by itself and
    /// takes the host's table; a plain link answers echo requests inline.
    #[test]
    fn link_frames_never_reach_the_turn_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || listener.accept().unwrap().0);
        let a = TcpStream::connect(addr).unwrap();
        let b = peer.join().unwrap();
        // `a` is a client's link to the host; `b` (the "host") stays a plain stream.
        let board = PingBoard::default();
        let mut pa = PeerStream::Tcp(a);
        let pings_from = Instant::now();
        pa.start_pings(&board, HOST_ARMY);
        assert!(matches!(pa, PeerStream::Pinged(_)));
        let mut pb = PeerStream::Tcp(b);
        pb.write_frame(&[MSG_TURN_BUNDLE, 1]).unwrap();
        pb.write_frame(&ping::encode_ping(5)).unwrap();
        pb.write_frame(&ping::encode_pings(&[(1, ping::Rtt { srtt_ms: 12.0, rttvar_ms: 1.0 })])).unwrap();
        pb.write_frame(&[MSG_TURN_BUNDLE, 2]).unwrap();
        pa.set_read_timeout(Some(Duration::from_secs(5)));
        assert_eq!(pa.read_frame().unwrap(), vec![MSG_TURN_BUNDLE, 1]);
        assert_eq!(pa.read_frame().unwrap(), vec![MSG_TURN_BUNDLE, 2]);
        pa.write_frame(&[MSG_TURN, 9]).unwrap();
        // The plain side sees the turn frame, never the link traffic (the pong to its own
        // request and the pinged side's requests, which it answers while reading).
        pb.set_read_timeout(Some(Duration::from_secs(5)));
        assert_eq!(pb.read_frame().unwrap(), vec![MSG_TURN, 9]);
        let t = Instant::now();
        pb.set_read_timeout(Some(Duration::from_millis(100)));
        while board.worst(2, 3).is_none() && t.elapsed() < Duration::from_secs(5) {
            let _ = pb.read_frame();
        }
        let p = board.player_pings(2, 3);
        let up = p.get(&HOST_ARMY).expect("round trip to the host measured").srtt_ms;
        // The echo went out after `start_pings` and came back before now: a hard bound on any
        // machine (and a wrong unit would break it); the loopback figure is a budget.
        let waited_ms = pings_from.elapsed().as_secs_f64() * 1000.0;
        assert!(up > 0.0 && up <= waited_ms, "loopback round trip {up:.2} ms within {waited_ms:.1} ms");
        crate::test_support::wall_clock_budget(up < 50.0, || format!("loopback round trip {up:.2} ms"));
        let far = p.get(&1).expect("army 1 through the host's table").srtt_ms;
        assert!((far - up - 12.0).abs() < 0.01, "far = up + host's 12 ms: {far} vs {up}");
        drop(pa);
        pb.set_read_timeout(Some(Duration::from_secs(5)));
        assert!(pb.read_frame().is_err(), "dropping a pinged link closes the connection");
    }

    #[test]
    fn status_line_shows_ping_and_turn_separately() {
        let l = status_line(0, 2, Some(23.4), 140.2, 2, 2, 2, None, 0);
        assert_eq!(l.text(), "NET A0 P2 PING 23MS TURN 140MS BUF 2/2 LAG 2");
        assert_eq!(l.ping, "23MS");
        assert_eq!(l.level, PingLevel::Good);
        let l = status_line(1, 3, Some(210.0), 0.0, 1, 3, 4, Some(12), 1);
        assert_eq!(l.text(), "NET A1 P3 PING 210MS TURN -- BUF 1/3 LAG 4 WAIT 12 DROPPED 1");
        assert_eq!(l.level, PingLevel::Warn);
        assert_eq!(status_line(0, 2, Some(450.0), 10.0, 2, 2, 2, None, 0).level, PingLevel::Bad);
        let none = status_line(0, 2, None, 0.0, 0, 2, 0, None, 0);
        assert_eq!(none.ping, "--");
        assert_eq!(none.level, PingLevel::Good);
        // Same width budget as before Phase 200 plus the TURN field (the line is
        // right-aligned under the top-right pod, which is ≥ 236 px wide at UI scale 1).
        let worst = status_line(255, 8, Some(9999.0), 9999.0, 8, 8, 8, Some(99_999), 8);
        assert!(worst.text().len() <= 72, "{}", worst.text());
    }
}
