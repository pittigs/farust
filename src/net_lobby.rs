//! Phase 20 network lobby: the pre-game phase of lockstep protocol v3.
//!
//! Same TCP star as the game ([`crate::net`]): the host listens, every client keeps one
//! connection that is handed over to [`LockstepHost`] / [`LockstepClient`] on start.
//!
//! ```text
//! client                          host
//!   connect  ───────────────────▶ accept
//!            ◀─────────────────── Welcome{version, peer_id, host_name}
//!   Hello{version, name} ───────▶ add peer to first open slot
//!            ◀─────────────────── State{map, seed, slots, peers} (after every change)
//!   Request{Ready|Faction|Chat} ▶            Chat{from, text} broadcast
//!            ◀─────────────────── Start                 (host pressed START)
//!   StartAck ───────────────────▶ (last lobby frame on this stream)
//!            ◀─────────────────── Handshake (lockstep, `assigned_army` per peer)
//!   … turn packets / bundles (net.rs) …
//! ```
//!
//! `StartAck` is a barrier: after it neither side sends lobby frames, so the stream
//! carries only lockstep traffic. A client meeting a CLI host (`farust host`) receives
//! the `Handshake` as its first frame and starts immediately; a CLI `farust join` meeting
//! a menu host answers `Welcome` via [`auto_join`] as an always-ready peer.
//!
//! Slots and lockstep armies: the host is army 0, other peers follow in slot order, AI
//! slots come last (armies `>= player_count`, simulated on every peer).

use std::collections::{HashMap, VecDeque};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::lobby_ii::{BanList, LobbyListing};
use crate::mods::{Mod, ModIdentity};
use crate::net::{
    DEFAULT_INPUT_DELAY, Handshake, LobbyModSync, LockstepClient, LockstepHost, PROTOCOL_VERSION, PeerStream,
    TURN_TICKS, lobby_finish_handshake, lobby_finish_handshake_with, lobby_is_handshake, lobby_read_frame,
    lobby_write_frame,
};
use crate::replay::{read_str, read_u8, read_u32, read_u64, write_str};
use crate::skirmish::{ArmyId, ArmySetup};
use crate::udp_transport::{NetemConfig, UdpChannel, UdpMux};

pub const MSG_WELCOME: u8 = 10;
pub const MSG_HELLO: u8 = 11;
pub const MSG_STATE: u8 = 12;
pub const MSG_REQUEST: u8 = 13;
pub const MSG_CHAT: u8 = 14;
pub const MSG_START: u8 = 15;
pub const MSG_START_ACK: u8 = 16;
pub const MSG_BYE: u8 = 17;
/// Phase 85 (protocol v22): `Hello` with the client's install id and the lobby password.
pub const MSG_HELLO_V2: u8 = 18;

pub const MAX_SLOTS: usize = 8;
pub const HOST_ID: u8 = 0;
const MAX_CHAT: usize = 200;
const MAX_CHAT_LEN: usize = 160;
/// Phase 85 flood guard: at most this many chat lines per peer within [`CHAT_WINDOW`].
const CHAT_BURST: usize = 5;
const CHAT_WINDOW: Duration = Duration::from_secs(5);
/// Longest lobby password.
pub const MAX_PASSWORD_LEN: usize = 32;
/// Most mods a host offers for the vote.
pub const MAX_MOD_POOL: usize = 16;
/// Phase 157: most differing archives a lobby peer lists.
const MAX_DATA_DIFF: usize = 16;
/// Phase 88: most maps a host offers for the map vote beyond the peers' own lists.
pub const MAX_MAP_POOL: usize = 64;
const START_TIMEOUT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Lobby model (host-authoritative, mirrored on clients)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetSlotKind {
    Open,
    Closed,
    Ai,
    Peer(u8),
}

/// Phase 122: faction keys a lobby slot index selects — the FA factions in lobby order
/// (UEF, Aeon, Cybran, Seraphim), then the enabled mods' factions.
pub fn faction_keys() -> Vec<String> {
    crate::faction::active_lobby_entries().into_iter().map(|(k, _)| k).collect()
}

/// Number of selectable factions (wraps slot faction cycling).
pub fn faction_count() -> u8 {
    faction_keys().len().clamp(1, 255) as u8
}

/// Faction key of lobby slot faction index `i` (wrapping).
pub fn slot_faction_key(i: u8) -> String {
    let keys = faction_keys();
    keys[i as usize % keys.len()].clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetSlot {
    pub kind: NetSlotKind,
    /// Index into [`faction_keys`] (the FA factions in lobby order, then mod factions).
    pub faction: u8,
    pub team: u8,
    /// Phase 171: per-slot AI level (`Difficulty::ALL` index) and army colour 0..8.
    /// Shared slot component with `crate::lobby::Slot`; MP adds ready/host state only.
    pub ai: u8,
    pub color: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetPeer {
    pub id: u8,
    pub name: String,
    pub ready: bool,
    /// Phase 85: the host muted this peer's lobby chat for everyone.
    pub silenced: bool,
    /// Phase 85: lobby rating (points of the Phase 83 `mu`, fetched by the host; `None` =
    /// not fetched / unrated).
    pub rating: Option<i32>,
    /// Phase 85: the map id this peer votes for (empty = no vote).
    pub map_vote: String,
    /// Phase 85: uids of the offered mods this peer approves.
    pub mod_votes: Vec<String>,
    /// Phase 88: whether this peer has the lobby map (reported by the peer).
    pub map_state: PeerMapState,
    /// Phase 157: FA archives whose content differs from the host's (empty = same data or
    /// not checked); the match cannot start while any peer lists one.
    pub data_diff: Vec<String>,
}

/// Phase 88: a peer's copy of the lobby map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PeerMapState {
    /// Not reported yet (or the host did not identify its map).
    #[default]
    Unknown,
    /// The peer has a copy with the host's content hash.
    Have,
    /// The peer lacks it; the host streams it at START.
    Missing,
}

/// Phase 88: a map the host offers for the vote (peers may vote for it without having it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolMap {
    pub id: String,
    pub name: String,
    pub armies: u8,
}

impl NetPeer {
    pub fn new(id: u8, name: &str, ready: bool) -> Self {
        Self {
            id,
            name: name.to_string(),
            ready,
            silenced: false,
            rating: None,
            map_vote: String::new(),
            mod_votes: Vec::new(),
            map_state: if id == HOST_ID { PeerMapState::Have } else { PeerMapState::Unknown },
            data_diff: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetLobbyState {
    pub map_id: String,
    pub map_name: String,
    pub seed: u64,
    /// Human players including the host (`2..=8`).
    pub max_players: u8,
    pub slots: Vec<NetSlot>,
    pub peers: Vec<NetPeer>,
    /// Phase 51: host-enabled mods advertised in the lobby (auto-synced at match start).
    pub mods: Vec<crate::mods::ModIdentity>,
    /// Phase 70: the campaign operation of a co-op lobby (`None` = skirmish).
    pub coop: Option<CoopLobby>,
    /// Phase 85: the mods the host offers for the mod vote (`mods` is the voted subset plus
    /// whatever the host had enabled outside the pool).
    pub mod_pool: Vec<crate::mods::ModIdentity>,
    /// Phase 85: joining needs a password.
    pub password: bool,
    /// Phase 88: content hash of the host's map (0 = not identified: no map sync).
    pub map_hash: u64,
    /// Phase 88: size of the host's map folder in bytes (what a peer without it downloads).
    pub map_bytes: u64,
    /// Phase 88: maps the host offers for the vote (≤ [`MAX_MAP_POOL`]).
    pub map_pool: Vec<PoolMap>,
    /// Phase 88, host only (not on the wire): the host's map folder, streamed by map sync.
    pub map_dir: Option<std::path::PathBuf>,
    /// Phase 103: game options the host picked (victory condition, unit cap, share condition).
    pub options: crate::skirmish::GameOptions,
    /// Phase 103: the game mode's id and display name (`assassination` by default).
    pub mode_id: String,
    pub mode_name: String,
    /// Phase 103, host only (not on the wire): the source of a mode with rules (KOTH /
    /// survival), sent to every peer in the handshake.
    pub mode_source: Option<String>,
    /// Phase 157, host only (not on the wire): the host's sim-data fingerprint (empty = not
    /// identified: peers' data is not compared).
    pub sim_data: Vec<crate::sim_data::ArchiveHash>,
}

/// Phase 70: what a co-op lobby plays — the host picks the operation and difficulty, the
/// partner's slot faction becomes the partner army's faction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoopLobby {
    pub op_id: String,
    pub title: String,
    pub difficulty: crate::mission::MissionDifficulty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatLine {
    /// Empty = system message.
    pub from: String,
    pub text: String,
}

impl NetLobbyState {
    pub fn new(
        map_id: &str,
        map_name: &str,
        spots: usize,
        seed: u64,
        max_players: u8,
        host_name: &str,
        host_faction: u8,
    ) -> Self {
        let mut s = Self {
            map_id: map_id.to_string(),
            map_name: map_name.to_string(),
            seed,
            max_players: max_players.clamp(2, MAX_SLOTS as u8),
            slots: Vec::new(),
            peers: vec![NetPeer::new(HOST_ID, host_name, true)],
            mods: crate::mods::active_identities(),
            coop: None,
            mod_pool: Vec::new(),
            password: false,
            map_hash: 0,
            map_bytes: 0,
            map_pool: Vec::new(),
            map_dir: None,
            // Phase 197: the lobby defaults economy ranks on (headless tools and
            // tests keep `GameOptions::default()`, ranks off).
            options: crate::skirmish::GameOptions { eco_ranks: true, ..Default::default() },
            mode_id: "assassination".into(),
            mode_name: "Assassination".into(),
            mode_source: None,
            sim_data: Vec::new(),
        };
        s.resize_slots(spots);
        s.slots[0] = NetSlot { kind: NetSlotKind::Peer(HOST_ID), faction: host_faction % 4, team: 0, ai: 1, color: 0 };
        s
    }

    fn resize_slots(&mut self, spots: usize) {
        let n = spots.clamp(2, MAX_SLOTS);
        while self.slots.len() < n {
            let i = self.slots.len();
            self.slots.push(NetSlot {
                kind: NetSlotKind::Open,
                faction: (i % 4) as u8,
                team: i as u8,
                ai: 1,
                color: i as u8 % 8,
            });
        }
        // Peers in removed slots move to free ones (or lose their slot: kicked by caller).
        let removed: Vec<NetSlot> = self.slots.drain(n..).collect();
        for s in removed {
            if let NetSlotKind::Peer(id) = s.kind
                && let Some(free) = self.first_free()
            {
                self.slots[free] = NetSlot {
                    kind: NetSlotKind::Peer(id),
                    faction: s.faction,
                    team: self.slots[free].team,
                    ai: 1,
                    color: free as u8 % 8,
                };
            }
        }
    }

    fn first_free(&self) -> Option<usize> {
        self.slots
            .iter()
            .position(|s| s.kind == NetSlotKind::Open)
            .or_else(|| self.slots.iter().position(|s| s.kind == NetSlotKind::Ai))
    }

    /// Phase 103: plays `mode` (its victory condition; a rules mode's source goes into the
    /// handshake). Unit cap and share condition stay as chosen.
    pub fn set_mode(&mut self, mode: &crate::game_mode::GameMode) {
        mode.apply_options(&mut self.options);
        self.mode_id = mode.id.clone();
        self.mode_name = mode.name.clone();
        self.mode_source = mode.rules_source();
    }

    /// Switches maps; returns peers that no longer fit (they should be dropped).
    pub fn set_map(&mut self, map_id: &str, map_name: &str, spots: usize) -> Vec<u8> {
        self.map_id = map_id.to_string();
        self.map_name = map_name.to_string();
        // Phase 88: the new map is unidentified until the host calls `set_map_identity`.
        self.map_hash = 0;
        self.map_bytes = 0;
        self.map_dir = None;
        for p in &mut self.peers {
            if p.id != HOST_ID {
                p.map_state = PeerMapState::Unknown;
            }
        }
        self.resize_slots(spots);
        let seated: Vec<u8> = self.peers.iter().map(|p| p.id).filter(|id| self.slot_of(*id).is_some()).collect();
        self.peers.iter().map(|p| p.id).filter(|id| !seated.contains(id)).collect()
    }

    /// Phase 88: identifies the current map (content hash, size, the host's folder) so peers
    /// without it receive it at START.
    pub fn set_map_identity(&mut self, hash: u64, bytes: u64, dir: Option<std::path::PathBuf>) {
        if hash != self.map_hash {
            for p in &mut self.peers {
                if p.id != HOST_ID {
                    p.map_state = PeerMapState::Unknown;
                }
            }
        }
        self.map_hash = hash;
        self.map_bytes = bytes;
        self.map_dir = dir;
    }

    /// Phase 88: records a peer's report of having the map (or not).
    pub fn set_peer_map_state(&mut self, id: u8, have: bool) {
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id) {
            p.map_state = if have { PeerMapState::Have } else { PeerMapState::Missing };
        }
    }

    /// Phase 157: compares a peer's reported sim-data fingerprint with the host's and
    /// records the archives that differ (nothing when the host's data is not identified).
    pub fn set_peer_data(&mut self, id: u8, fp: &[crate::sim_data::ArchiveHash]) -> Vec<crate::sim_data::DataDiff> {
        let diffs = crate::sim_data::compare(&self.sim_data, fp);
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id) {
            p.data_diff = diffs.iter().map(|d| d.name().to_string()).collect();
        }
        diffs
    }

    /// Phase 157: `(peer name, differing archives)` of every peer whose FA data differs.
    pub fn peers_with_other_data(&self) -> Vec<(String, Vec<String>)> {
        self.peers.iter().filter(|p| !p.data_diff.is_empty()).map(|p| (p.name.clone(), p.data_diff.clone())).collect()
    }

    /// Phase 88: names of the peers that will receive the map at START.
    pub fn peers_missing_map(&self) -> Vec<String> {
        self.peers.iter().filter(|p| p.map_state == PeerMapState::Missing).map(|p| p.name.clone()).collect()
    }

    pub fn peer(&self, id: u8) -> Option<&NetPeer> {
        self.peers.iter().find(|p| p.id == id)
    }

    pub fn slot_of(&self, id: u8) -> Option<usize> {
        self.slots.iter().position(|s| s.kind == NetSlotKind::Peer(id))
    }

    /// Seats a new peer in the first open (else AI) slot.
    pub fn add_peer(&mut self, id: u8, name: &str) -> Result<usize, String> {
        if self.peers.len() >= self.max_players as usize {
            return Err(format!("lobby is full ({} players)", self.max_players));
        }
        let slot = self.first_free().ok_or("no free slot on this map")?;
        let mut unique = name.to_string();
        let mut n = 2;
        while self.peers.iter().any(|p| p.name.eq_ignore_ascii_case(&unique)) {
            unique = format!("{name} {n}");
            n += 1;
        }
        self.peers.push(NetPeer::new(id, &unique, false));
        self.slots[slot].kind = NetSlotKind::Peer(id);
        Ok(slot)
    }

    pub fn remove_peer(&mut self, id: u8) -> Option<NetPeer> {
        if let Some(i) = self.slot_of(id) {
            self.slots[i].kind = NetSlotKind::Open;
        }
        let idx = self.peers.iter().position(|p| p.id == id)?;
        Some(self.peers.remove(idx))
    }

    /// Host: Open → AI → Closed → Open (occupied slots are not changed).
    pub fn cycle_kind(&mut self, slot: usize) {
        if let Some(s) = self.slots.get_mut(slot) {
            s.kind = match s.kind {
                NetSlotKind::Open => NetSlotKind::Ai,
                NetSlotKind::Ai => NetSlotKind::Closed,
                NetSlotKind::Closed => NetSlotKind::Open,
                p @ NetSlotKind::Peer(_) => p,
            };
        }
    }

    pub fn cycle_faction(&mut self, slot: usize) {
        if let Some(s) = self.slots.get_mut(slot) {
            s.faction = (s.faction + 1) % faction_count();
        }
    }

    pub fn cycle_team(&mut self, slot: usize) {
        let n = self.slots.len().max(2) as u8;
        if let Some(s) = self.slots.get_mut(slot) {
            s.team = (s.team + 1) % n;
        }
    }

    /// Phase 171: per-slot AI level (shared slot component).
    pub fn cycle_ai(&mut self, slot: usize) {
        if let Some(s) = self.slots.get_mut(slot) {
            s.ai = crate::skirmish_ai::Difficulty::next_shared(s.ai);
        }
    }

    /// Phase 171: next colour not used by another active slot.
    pub fn cycle_color(&mut self, slot: usize) {
        if slot < self.slots.len() {
            let cur = self.slots[slot].color;
            for step in 1..=8u8 {
                let c = (cur + step) % 8;
                if self.slots.iter().enumerate().all(|(i, s)| {
                    i == slot || s.color != c || matches!(s.kind, NetSlotKind::Open | NetSlotKind::Closed)
                }) {
                    self.slots[slot].color = c;
                    return;
                }
            }
        }
    }

    /// Phase 171: team preset over the active slots (shared with `crate::lobby`).
    pub fn apply_team_preset(&mut self, p: crate::lobby::TeamPreset) {
        let active: Vec<usize> = (0..self.slots.len())
            .filter(|&i| !matches!(self.slots[i].kind, NetSlotKind::Open | NetSlotKind::Closed))
            .collect();
        if let Some(teams) = p.teams(active.len()) {
            for (pos, &i) in active.iter().enumerate() {
                self.slots[i].team = teams[pos];
            }
        }
    }

    /// Phase 171: `(army, Difficulty)` for AI armies in handshake order.
    pub fn handshake_ai_levels(&self) -> Vec<(crate::skirmish::ArmyId, crate::skirmish_ai::Difficulty)> {
        let mut order: Vec<usize> = Vec::new();
        if let Some(h) = self.slot_of(HOST_ID) {
            order.push(h);
        }
        for (i, s) in self.slots.iter().enumerate() {
            if matches!(s.kind, NetSlotKind::Peer(id) if id != HOST_ID) {
                order.push(i);
            }
        }
        order.extend(self.slots.iter().enumerate().filter(|(_, s)| s.kind == NetSlotKind::Ai).map(|(i, _)| i));
        order
            .iter()
            .enumerate()
            .filter(|(_, slot)| self.slots[**slot].kind == NetSlotKind::Ai)
            .map(|(army, slot)| {
                let slot = *slot;
                (army as crate::skirmish::ArmyId, crate::skirmish_ai::Difficulty::shared_level(self.slots[slot].ai))
            })
            .collect()
    }

    /// Host: moves the occupant of `slot` to the next non-occupied slot (swapping kinds,
    /// keeping each spot's team).
    pub fn move_slot(&mut self, slot: usize) {
        let n = self.slots.len();
        if slot >= n || !matches!(self.slots[slot].kind, NetSlotKind::Peer(_)) {
            return;
        }
        for k in 1..n {
            let to = (slot + k) % n;
            if !matches!(self.slots[to].kind, NetSlotKind::Peer(_)) {
                let (a, b) = (self.slots[slot], self.slots[to]);
                self.slots[slot] = NetSlot { kind: b.kind, faction: b.faction, team: a.team, ai: b.ai, color: b.color };
                self.slots[to] = NetSlot { kind: a.kind, faction: a.faction, team: b.team, ai: a.ai, color: a.color };
                return;
            }
        }
    }

    pub fn set_ready(&mut self, id: u8, ready: bool) {
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id) {
            p.ready = ready || id == HOST_ID;
        }
    }

    pub fn set_peer_faction(&mut self, id: u8, faction: u8) {
        if let Some(i) = self.slot_of(id) {
            self.slots[i].faction = faction % faction_count();
        }
    }

    #[allow(dead_code)]
    pub fn army_count(&self) -> usize {
        self.slots.iter().filter(|s| matches!(s.kind, NetSlotKind::Peer(_) | NetSlotKind::Ai)).count()
    }

    /// Phase 85: records `id`'s map vote (empty = withdrawn).
    pub fn set_map_vote(&mut self, id: u8, map: &str) {
        let map = clean_text(map, 64);
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id) {
            p.map_vote = map;
        }
    }

    /// Phase 85: records the offered mods `id` approves (unknown uids are ignored).
    pub fn set_mod_votes(&mut self, id: u8, uids: &[String]) {
        let mut votes: Vec<String> =
            self.mod_pool.iter().filter(|m| uids.contains(&m.uid)).map(|m| m.uid.clone()).collect();
        votes.dedup();
        if let Some(p) = self.peers.iter_mut().find(|p| p.id == id) {
            p.mod_votes = votes;
        }
    }

    /// Phase 85: the map vote's current winner `(map id, votes)`.
    pub fn map_vote_winner(&self) -> Option<(String, usize)> {
        let votes: Vec<(bool, &str)> = self.peers.iter().map(|p| (p.id == HOST_ID, p.map_vote.as_str())).collect();
        crate::lobby_ii::tally_map(&votes, &self.map_id)
    }

    /// Phase 85: per offered mod, `(yes votes, passes)`.
    pub fn mod_vote_tally(&self) -> Vec<(usize, bool)> {
        let pool: Vec<String> = self.mod_pool.iter().map(|m| m.uid.clone()).collect();
        let ballots: Vec<(bool, &[String])> =
            self.peers.iter().map(|p| (p.id == HOST_ID, p.mod_votes.as_slice())).collect();
        let pass = crate::lobby_ii::tally_mods(&pool, &ballots);
        pool.iter()
            .zip(pass)
            .map(|(uid, ok)| (self.peers.iter().filter(|p| p.mod_votes.contains(uid)).count(), ok))
            .collect()
    }

    /// Phase 70: a co-op lobby for `op` on its map: `players` seats (host + partners), no AI
    /// slots — the operation's own armies are the opponents.
    pub fn new_coop(op: CoopLobby, map_name: &str, players: u8, seed: u64, host_name: &str, host_faction: u8) -> Self {
        let players = players.clamp(2, crate::mission::MAX_COOP_PLAYERS as u8);
        let mut s = Self::new(&op.op_id, map_name, players as usize, seed, players, host_name, host_faction);
        for slot in &mut s.slots {
            slot.team = 0;
        }
        s.coop = Some(op);
        s
    }

    /// Why START is not possible yet (`Ok` = all good).
    pub fn start_check(&self) -> Result<(), String> {
        if self.peers.len() < 2 {
            return Err("waiting for players to join".into());
        }
        if let Some(p) = self.peers.iter().find(|p| p.id != HOST_ID && !p.ready) {
            return Err(format!("{} is not ready", p.name));
        }
        if let Some(p) = self.peers.iter().find(|p| self.slot_of(p.id).is_none()) {
            return Err(format!("{} has no slot", p.name));
        }
        // Phase 157: different FA data desyncs at tick 0; name the files instead.
        if let Some((name, files)) = self.peers_with_other_data().into_iter().next() {
            return Err(format!("{name}'s Forged Alliance data differs from the host's: {}", files.join(", ")));
        }
        if self.coop.is_some() {
            // Phase 70: every seat is a player on the shared team.
            return Ok(());
        }
        let teams: Vec<u8> = self
            .slots
            .iter()
            .filter(|s| matches!(s.kind, NetSlotKind::Peer(_) | NetSlotKind::Ai))
            .map(|s| s.team)
            .collect();
        if teams.len() < 2 {
            return Err("need at least 2 armies".into());
        }
        if teams.iter().all(|t| *t == teams[0]) {
            return Err("all armies are on one team".into());
        }
        Ok(())
    }

    /// Phase 70: `(peer id, army)` of every human — the host is army 0, the others follow in
    /// slot order (what [`Self::build_handshake`] assigns).
    pub fn peer_armies(&self) -> Vec<(u8, ArmyId)> {
        let mut out = Vec::new();
        if self.slot_of(HOST_ID).is_some() {
            out.push(HOST_ID);
        }
        out.extend(self.slots.iter().filter_map(|s| match s.kind {
            NetSlotKind::Peer(id) if id != HOST_ID => Some(id),
            _ => None,
        }));
        out.into_iter().enumerate().map(|(a, id)| (id, a as ArmyId)).collect()
    }

    /// Phase 70: partner faction keys of a co-op lobby (armies 1.. in seat order).
    pub fn coop_partner_factions(&self) -> Vec<String> {
        self.peer_armies()
            .into_iter()
            .skip(1)
            .filter_map(|(id, _)| self.slot_of(id))
            .map(|i| slot_faction_key(self.slots[i].faction))
            .collect()
    }

    /// Builds the lockstep handshake (host view, `assigned_army` 0) from the map's start
    /// spots `(ARMY_n name, sim position)`; returns `(peer id, army)` for every human.
    pub fn build_handshake(&self, starts: &[(String, (i64, i64))]) -> Result<(Handshake, Vec<(u8, ArmyId)>), String> {
        self.start_check()?;
        let mut order: Vec<usize> = Vec::new();
        if let Some(h) = self.slot_of(HOST_ID) {
            order.push(h);
        }
        for (i, s) in self.slots.iter().enumerate() {
            if matches!(s.kind, NetSlotKind::Peer(id) if id != HOST_ID) {
                order.push(i);
            }
        }
        let player_count = order.len();
        order.extend(self.slots.iter().enumerate().filter(|(_, s)| s.kind == NetSlotKind::Ai).map(|(i, _)| i));
        let registry = crate::faction::active_registry();
        let mut setups = Vec::with_capacity(order.len());
        let mut peers = Vec::new();
        for (army, &slot) in order.iter().enumerate() {
            let s = self.slots[slot];
            let (name, start) =
                starts.get(slot).cloned().ok_or_else(|| format!("map has no start spot {}", slot + 1))?;
            let key = slot_faction_key(s.faction);
            let faction = registry
                .iter()
                .position(|d| d.key.eq_ignore_ascii_case(&key))
                .ok_or_else(|| format!("unknown faction {key}"))?;
            setups.push(ArmySetup { name, faction, start, team: s.team });
            if let NetSlotKind::Peer(id) = s.kind {
                peers.push((id, army as ArmyId));
            }
        }
        let factions = crate::faction::wire_entries(&registry, setups.iter().map(|s| s.faction));
        Ok((
            Handshake {
                observers: 0,
                join_turn: 0,
                map_id: self.map_id.clone(),
                seed: self.seed,
                setups,
                player_count,
                turn_ticks: TURN_TICKS,
                input_delay: DEFAULT_INPUT_DELAY,
                tick_limit: 0,
                assigned_army: 0,
                mods: self.mods.clone(),
                mission: None,
                factions,
                // Phase 88: peers without this exact map receive it during the handshake.
                map_hash: self.map_hash,
                map_dir: self.map_dir.clone(),
                options: self.options,
                game_mode: self.mode_source.clone(),
                // Phase 157: the start handshake re-checks every peer's FA data.
                sim_data: self.sim_data.clone(),
                seatless: false,
                // Protocol v38 (#117): rejoined/late/broadcast peers get the levels from
                // the handshake, not only from this lobby state.
                ai_levels: self.handshake_ai_levels().into_iter().map(|(_, d)| d).collect(),
            },
            peers,
        ))
    }
}

// ---------------------------------------------------------------------------
// Messages & codec
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientRequest {
    Ready(bool),
    Faction(u8),
    Chat(String),
    /// Phase 85: vote for a map id (empty = withdraw the vote).
    VoteMap(String),
    /// Phase 85: the offered mods (uids) this peer approves.
    VoteMods(Vec<String>),
    /// Phase 88: whether this peer has the lobby map (id + content hash).
    MapStatus(bool),
    /// Phase 157: this peer's sim-data fingerprint ([`crate::sim_data`]), sent after `Hello`.
    DataFingerprint(Vec<crate::sim_data::ArchiveHash>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // lobby frames are rare; the state is the common one
pub enum LobbyMsg {
    Welcome {
        version: u32,
        peer_id: u8,
        host_name: String,
    },
    /// `install` (Phase 85): the client's per-install id ([`crate::lobby_ii::install_id`],
    /// 0 = unknown); `password`: the lobby password it was given (empty = none).
    Hello {
        version: u32,
        name: String,
        install: u64,
        password: String,
    },
    State(NetLobbyState),
    Request(ClientRequest),
    Chat(ChatLine),
    Start,
    StartAck,
    Bye {
        reason: String,
    },
}

pub(crate) fn encode_state(out: &mut Vec<u8>, s: &NetLobbyState) {
    write_str(out, &s.map_id);
    write_str(out, &s.map_name);
    out.extend_from_slice(&s.seed.to_le_bytes());
    out.push(s.max_players);
    out.push(s.slots.len().min(MAX_SLOTS) as u8);
    for slot in s.slots.iter().take(MAX_SLOTS) {
        match slot.kind {
            NetSlotKind::Open => out.push(0),
            NetSlotKind::Closed => out.push(1),
            NetSlotKind::Ai => out.push(2),
            NetSlotKind::Peer(id) => out.extend_from_slice(&[3, id]),
        }
        out.push(slot.faction);
        out.push(slot.team);
        // Phase 171: per-slot AI level + colour (same-build peers; PROTOCOL_VERSION unchanged per Phase 171 rules).
        out.push(slot.ai);
        out.push(slot.color);
    }
    out.push(s.peers.len().min(16) as u8);
    for p in s.peers.iter().take(16) {
        out.push(p.id);
        write_str(out, &p.name);
        out.push(p.ready as u8);
        // Protocol v22 (Phase 85): moderation, rating and votes.
        out.push(p.silenced as u8);
        match p.rating {
            Some(r) => {
                out.push(1);
                out.extend_from_slice(&r.to_le_bytes());
            }
            None => out.push(0),
        }
        write_str(out, &p.map_vote);
        out.push(p.mod_votes.len().min(MAX_MOD_POOL) as u8);
        for v in p.mod_votes.iter().take(MAX_MOD_POOL) {
            write_str(out, v);
        }
        // Protocol v23 (Phase 88): the peer's copy of the map.
        out.push(match p.map_state {
            PeerMapState::Unknown => 0,
            PeerMapState::Have => 1,
            PeerMapState::Missing => 2,
        });
        // Protocol v31 (Phase 157): archives whose content differs from the host's.
        out.push(p.data_diff.len().min(MAX_DATA_DIFF) as u8);
        for f in p.data_diff.iter().take(MAX_DATA_DIFF) {
            write_str(out, f);
        }
    }
    crate::mods::encode_identities(out, &s.mods);
    // Protocol v20 (Phase 70): co-op operation.
    match &s.coop {
        Some(c) => {
            out.push(1);
            write_str(out, &c.op_id);
            write_str(out, &c.title);
            out.push(c.difficulty as u8);
        }
        None => out.push(0),
    }
    // Protocol v22 (Phase 85): mod vote pool and password flag.
    let pool: Vec<crate::mods::ModIdentity> = s.mod_pool.iter().take(MAX_MOD_POOL).cloned().collect();
    crate::mods::encode_identities(out, &pool);
    out.push(s.password as u8);
    // Protocol v23 (Phase 88): map identity and the host's map vote pool.
    out.extend_from_slice(&s.map_hash.to_le_bytes());
    out.extend_from_slice(&s.map_bytes.to_le_bytes());
    out.push(s.map_pool.len().min(MAX_MAP_POOL) as u8);
    for m in s.map_pool.iter().take(MAX_MAP_POOL) {
        write_str(out, &m.id);
        write_str(out, &m.name);
        out.push(m.armies);
    }
    // Protocol v26 (Phase 103): game options and mode.
    out.push(s.options.victory.code());
    out.extend_from_slice(&s.options.unit_cap.to_le_bytes());
    out.push(s.options.share.code());
    // Protocol v33 (Phase 197): economy-rank option.
    out.push(s.options.eco_ranks as u8);
    out.push(s.options.mass_income_mult);
    out.push(s.options.energy_income_mult);
    write_str(out, &s.mode_id);
    write_str(out, &s.mode_name);
}

pub(crate) fn decode_state(d: &[u8], pos: &mut usize) -> Result<NetLobbyState, String> {
    let map_id = read_str(d, pos)?;
    let map_name = read_str(d, pos)?;
    let seed = read_u64(d, pos)?;
    let max_players = read_u8(d, pos)?;
    let ns = read_u8(d, pos)? as usize;
    if ns > MAX_SLOTS {
        return Err(format!("lobby state lists {ns} slots"));
    }
    let mut slots = Vec::with_capacity(ns);
    for _ in 0..ns {
        let kind = match read_u8(d, pos)? {
            0 => NetSlotKind::Open,
            1 => NetSlotKind::Closed,
            2 => NetSlotKind::Ai,
            3 => NetSlotKind::Peer(read_u8(d, pos)?),
            k => return Err(format!("bad slot kind {k}")),
        };
        let faction = read_u8(d, pos)?;
        let team = read_u8(d, pos)?;
        let ai = read_u8(d, pos)?;
        let color = read_u8(d, pos)?;
        slots.push(NetSlot { kind, faction, team, ai, color });
    }
    let np = read_u8(d, pos)? as usize;
    let mut peers = Vec::with_capacity(np);
    for _ in 0..np {
        let id = read_u8(d, pos)?;
        let name = read_str(d, pos)?;
        let ready = read_u8(d, pos)? != 0;
        let silenced = read_u8(d, pos)? != 0;
        let rating = match read_u8(d, pos)? {
            0 => None,
            _ => Some(read_u32(d, pos)? as i32),
        };
        let map_vote = read_str(d, pos)?;
        let nv = read_u8(d, pos)? as usize;
        if nv > MAX_MOD_POOL {
            return Err(format!("peer lists {nv} mod votes"));
        }
        let mod_votes = (0..nv).map(|_| read_str(d, pos)).collect::<Result<Vec<_>, _>>()?;
        let map_state = match read_u8(d, pos)? {
            0 => PeerMapState::Unknown,
            1 => PeerMapState::Have,
            2 => PeerMapState::Missing,
            k => return Err(format!("bad peer map state {k}")),
        };
        let nd = read_u8(d, pos)? as usize;
        if nd > MAX_DATA_DIFF {
            return Err(format!("peer lists {nd} differing archives"));
        }
        let data_diff = (0..nd).map(|_| read_str(d, pos)).collect::<Result<Vec<_>, _>>()?;
        peers.push(NetPeer { id, name, ready, silenced, rating, map_vote, mod_votes, map_state, data_diff });
    }
    let mods = crate::mods::decode_identities(d, pos)?;
    let coop = match read_u8(d, pos)? {
        0 => None,
        _ => {
            let op_id = read_str(d, pos)?;
            let title = read_str(d, pos)?;
            let difficulty = match read_u8(d, pos)? {
                0 => crate::mission::MissionDifficulty::Easy,
                1 => crate::mission::MissionDifficulty::Normal,
                _ => crate::mission::MissionDifficulty::Hard,
            };
            Some(CoopLobby { op_id, title, difficulty })
        }
    };
    let mod_pool = crate::mods::decode_identities(d, pos)?;
    if mod_pool.len() > MAX_MOD_POOL {
        return Err(format!("lobby offers {} mods", mod_pool.len()));
    }
    let password = read_u8(d, pos)? != 0;
    let map_hash = read_u64(d, pos)?;
    let map_bytes = read_u64(d, pos)?;
    let np = read_u8(d, pos)? as usize;
    if np > MAX_MAP_POOL {
        return Err(format!("lobby offers {np} maps"));
    }
    let mut map_pool = Vec::with_capacity(np);
    for _ in 0..np {
        map_pool.push(PoolMap { id: read_str(d, pos)?, name: read_str(d, pos)?, armies: read_u8(d, pos)? });
    }
    let vc = read_u8(d, pos)?;
    let victory = crate::skirmish::VictoryCondition::from_code(vc).ok_or_else(|| format!("bad victory {vc}"))?;
    let unit_cap = read_u32(d, pos)?;
    let sc = read_u8(d, pos)?;
    let share = crate::skirmish::ShareCondition::from_code(sc).ok_or_else(|| format!("bad share condition {sc}"))?;
    let eco_ranks = read_u8(d, pos)? != 0;
    let mass_income_mult = read_u8(d, pos)?;
    let energy_income_mult = read_u8(d, pos)?;
    let range = crate::skirmish::INCOME_MULT_MIN..=crate::skirmish::INCOME_MULT_MAX;
    if !range.contains(&mass_income_mult) || !range.contains(&energy_income_mult) {
        return Err(format!("bad income multiplier {mass_income_mult}/{energy_income_mult}"));
    }
    let mode_id = read_str(d, pos)?;
    let mode_name = read_str(d, pos)?;
    Ok(NetLobbyState {
        options: crate::skirmish::GameOptions {
            victory,
            unit_cap,
            share,
            eco_ranks,
            mass_income_mult,
            energy_income_mult,
        },
        mode_id,
        mode_name,
        mode_source: None,
        sim_data: Vec::new(),
        map_id,
        map_name,
        seed,
        max_players,
        slots,
        peers,
        mods,
        coop,
        mod_pool,
        password,
        map_hash,
        map_bytes,
        map_pool,
        map_dir: None,
    })
}

pub fn encode_lobby_msg(m: &LobbyMsg) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    match m {
        LobbyMsg::Welcome { version, peer_id, host_name } => {
            out.push(MSG_WELCOME);
            out.extend_from_slice(&version.to_le_bytes());
            out.push(*peer_id);
            write_str(&mut out, host_name);
        }
        LobbyMsg::Hello { version, name, install, password } => {
            out.push(MSG_HELLO_V2);
            out.extend_from_slice(&version.to_le_bytes());
            write_str(&mut out, name);
            out.extend_from_slice(&install.to_le_bytes());
            write_str(&mut out, password);
        }
        LobbyMsg::State(s) => {
            out.push(MSG_STATE);
            encode_state(&mut out, s);
        }
        LobbyMsg::Request(r) => {
            out.push(MSG_REQUEST);
            match r {
                ClientRequest::Ready(b) => out.extend_from_slice(&[0, *b as u8]),
                ClientRequest::Faction(f) => out.extend_from_slice(&[1, *f]),
                ClientRequest::Chat(t) => {
                    out.push(2);
                    write_str(&mut out, t);
                }
                ClientRequest::VoteMap(m) => {
                    out.push(3);
                    write_str(&mut out, m);
                }
                ClientRequest::VoteMods(v) => {
                    out.push(4);
                    out.push(v.len().min(MAX_MOD_POOL) as u8);
                    for u in v.iter().take(MAX_MOD_POOL) {
                        write_str(&mut out, u);
                    }
                }
                ClientRequest::MapStatus(have) => out.extend_from_slice(&[5, *have as u8]),
                ClientRequest::DataFingerprint(fp) => {
                    out.push(6);
                    crate::sim_data::encode_wire(&mut out, fp);
                }
            }
        }
        LobbyMsg::Chat(c) => {
            out.push(MSG_CHAT);
            write_str(&mut out, &c.from);
            write_str(&mut out, &c.text);
        }
        LobbyMsg::Start => out.push(MSG_START),
        LobbyMsg::StartAck => out.push(MSG_START_ACK),
        LobbyMsg::Bye { reason } => {
            out.push(MSG_BYE);
            write_str(&mut out, reason);
        }
    }
    out
}

pub fn decode_lobby_msg(d: &[u8]) -> Result<LobbyMsg, String> {
    let mut pos = 0;
    let m = match read_u8(d, &mut pos)? {
        MSG_WELCOME => LobbyMsg::Welcome {
            version: read_u32(d, &mut pos)?,
            peer_id: read_u8(d, &mut pos)?,
            host_name: read_str(d, &mut pos)?,
        },
        // Pre-v22 clients: no install id / password (refused by the version check anyway).
        MSG_HELLO => LobbyMsg::Hello {
            version: read_u32(d, &mut pos)?,
            name: read_str(d, &mut pos)?,
            install: 0,
            password: String::new(),
        },
        MSG_HELLO_V2 => LobbyMsg::Hello {
            version: read_u32(d, &mut pos)?,
            name: read_str(d, &mut pos)?,
            install: read_u64(d, &mut pos)?,
            password: read_str(d, &mut pos)?,
        },
        MSG_STATE => LobbyMsg::State(decode_state(d, &mut pos)?),
        MSG_REQUEST => LobbyMsg::Request(match read_u8(d, &mut pos)? {
            0 => ClientRequest::Ready(read_u8(d, &mut pos)? != 0),
            1 => ClientRequest::Faction(read_u8(d, &mut pos)?),
            2 => ClientRequest::Chat(read_str(d, &mut pos)?),
            3 => ClientRequest::VoteMap(read_str(d, &mut pos)?),
            4 => {
                let n = read_u8(d, &mut pos)? as usize;
                if n > MAX_MOD_POOL {
                    return Err(format!("mod vote lists {n} mods"));
                }
                ClientRequest::VoteMods((0..n).map(|_| read_str(d, &mut pos)).collect::<Result<_, _>>()?)
            }
            5 => ClientRequest::MapStatus(read_u8(d, &mut pos)? != 0),
            6 => ClientRequest::DataFingerprint(crate::sim_data::decode_wire(d, &mut pos)?),
            k => return Err(format!("bad lobby request kind {k}")),
        }),
        MSG_CHAT => LobbyMsg::Chat(ChatLine { from: read_str(d, &mut pos)?, text: read_str(d, &mut pos)? }),
        MSG_START => LobbyMsg::Start,
        MSG_START_ACK => LobbyMsg::StartAck,
        MSG_BYE => LobbyMsg::Bye { reason: read_str(d, &mut pos)? },
        t => return Err(format!("unexpected lobby message type {t}")),
    };
    if pos != d.len() {
        return Err(format!("lobby message has {} trailing bytes", d.len() - pos));
    }
    Ok(m)
}

/// SEB-15 (Phase 44 leftover): a pre-game lobby connection over either transport. The
/// menu lobby used to handshake over TCP only; a UDP host accepts [`UdpChannel`]s and runs
/// the same [`LobbyMsg`] protocol over them, then hands the channels to lockstep at START.
#[derive(Debug)]
pub enum LobbyStream {
    Tcp(TcpStream),
    Udp(UdpChannel),
}

impl LobbyStream {
    /// Another handle on the same connection: the reader thread keeps one, the writer
    /// another. Only one handle may read, but any handle may write or shut it down.
    fn try_clone(&self) -> Result<Self, String> {
        match self {
            LobbyStream::Tcp(s) => s.try_clone().map(LobbyStream::Tcp).map_err(|e| format!("socket clone failed: {e}")),
            LobbyStream::Udp(c) => Ok(LobbyStream::Udp(c.clone())),
        }
    }

    /// The greeting-time socket setup (no delay, short sends, blocking receives).
    fn setup(&mut self) {
        match self {
            LobbyStream::Tcp(s) => {
                let _ = s.set_nodelay(true);
                let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
                let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
            }
            LobbyStream::Udp(c) => c.set_read_timeout(Some(Duration::from_secs(10))),
        }
    }

    fn read_frame(&mut self) -> Result<Vec<u8>, String> {
        match self {
            LobbyStream::Tcp(s) => crate::net::read_frame(s),
            LobbyStream::Udp(c) => c.read_frame(),
        }
    }

    fn write_frame(&mut self, payload: &[u8]) -> Result<(), String> {
        match self {
            LobbyStream::Tcp(s) => crate::net::write_frame(s, payload),
            LobbyStream::Udp(c) => c.write_frame(payload),
        }
    }

    fn set_read_timeout(&mut self, timeout: Option<Duration>) {
        match self {
            LobbyStream::Tcp(s) => {
                let _ = s.set_read_timeout(timeout);
            }
            LobbyStream::Udp(c) => c.set_read_timeout(timeout),
        }
    }

    fn shutdown(&self) {
        match self {
            LobbyStream::Tcp(s) => {
                let _ = s.shutdown(Shutdown::Both);
            }
            LobbyStream::Udp(c) => c.shutdown(),
        }
    }

    fn into_peer_stream(self) -> PeerStream {
        match self {
            LobbyStream::Tcp(s) => PeerStream::Tcp(s),
            LobbyStream::Udp(c) => PeerStream::Udp(c),
        }
    }
}

fn send(stream: &mut LobbyStream, m: &LobbyMsg) -> Result<(), String> {
    stream.write_frame(&encode_lobby_msg(m))
}

/// SEB-15: splits the menu's lobby address into `(udp, addr)`: a `udp://` prefix selects
/// the UDP pre-game handshake ([`NetLobbyHost::bind_udp`]); anything else stays TCP.
pub fn split_lobby_transport(raw: &str) -> (bool, String) {
    let t = raw.trim();
    if t.len() > 6 && t[..6].eq_ignore_ascii_case("udp://") {
        (true, t[6..].to_string())
    } else {
        (false, t.to_string())
    }
}

fn clean_text(t: &str, max: usize) -> String {
    t.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_string()
}

fn push_chat(log: &mut Vec<ChatLine>, line: ChatLine) {
    log.push(line);
    if log.len() > MAX_CHAT {
        log.drain(..log.len() - MAX_CHAT);
    }
}

// ---------------------------------------------------------------------------
// Host
// ---------------------------------------------------------------------------

#[allow(clippy::large_enum_variant)]
enum HostEvent {
    Accepted {
        stream: LobbyStream,
        addr: SocketAddr,
        relayed: bool,
    },
    Frame(u8, LobbyMsg),
    Gone(u8, String),
    Acked(u8),
    /// Phase 85: ladder ratings fetched for these names (`None` = unrated).
    Ratings(Result<Vec<(String, Option<i32>)>, String>),
}

struct HostConn {
    id: u8,
    #[allow(dead_code)]
    addr: SocketAddr,
    relayed: bool,
    stream: LobbyStream,
    joined: bool,
    acked: bool,
}

#[derive(Debug)]
pub enum HostPoll {
    Idle,
    Changed,
    /// Every peer acknowledged START: build the match with [`NetHostLaunch::into_transport`].
    Launch(Box<NetHostLaunch>),
    /// The start barrier failed; the lobby is closed.
    Failed(String),
}

pub struct NetHostLaunch {
    pub state: NetLobbyState,
    /// Phase 85: the mods of the match (`state.mods` resolved, in that order). The host
    /// activates them before loading its catalog.
    pub mods: Vec<Mod>,
    peers: Vec<(u8, LobbyStream)>,
    /// Phase 64: the lobby listener + invite code, kept open for rejoins during the match.
    sources: crate::net::RejoinSources,
    /// Phase 107: `(rendezvous, minimum delay)` registered for the match's broadcasts before
    /// any peer receives the handshake.
    pub broadcast_policy: Option<(String, std::time::Duration)>,
}

impl std::fmt::Debug for NetHostLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetHostLaunch").field("state", &self.state).field("peers", &self.peers).finish()
    }
}

impl NetHostLaunch {
    /// Sends every peer its handshake and returns the host handshake + lockstep transport
    /// (no game mode applied; the menu uses [`Self::into_transport_on`]).
    ///
    /// SEB-45: `progress` carries one [`crate::map_pack::HostSyncProgress`] per peer id the
    /// caller wants serving progress for (the menu passes one per peer; `&[]` stays silent).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn into_transport(
        self,
        starts: &[(String, (i64, i64))],
        progress: &[(u8, crate::map_pack::HostSyncProgress)],
    ) -> Result<(Handshake, LockstepHost), String> {
        let (hs, armies) = self.state.build_handshake(starts)?;
        self.into_transport_with(hs, armies, progress)
    }

    /// Phase 103: [`Self::into_transport`] on `map` with the lobby's game mode applied to the
    /// armies (survival allies the players and appends its wave army after the AI slots).
    pub fn into_transport_on(
        self,
        map: &crate::skirmish::MapContext,
        catalog: &crate::skirmish::Catalog,
        progress: &[(u8, crate::map_pack::HostSyncProgress)],
    ) -> Result<(Handshake, LockstepHost), String> {
        let (mut hs, armies) = self.state.build_handshake(&map.starts)?;
        crate::game_mode::prepare_handshake(&mut hs, catalog, map)?;
        self.into_transport_with(hs, armies, progress)
    }

    /// Phase 70: a co-op lobby's match: `hs` is the operation's handshake
    /// ([`crate::net::coop_handshake`]), the peers keep their seat order.
    pub fn into_coop_transport(
        self,
        hs: Handshake,
        progress: &[(u8, crate::map_pack::HostSyncProgress)],
    ) -> Result<(Handshake, LockstepHost), String> {
        self.state.start_check()?;
        let armies = self.state.peer_armies();
        if armies.len() != hs.player_count {
            return Err(format!("{} players seated, the operation needs {}", armies.len(), hs.player_count));
        }
        self.into_transport_with(hs, armies, progress)
    }

    fn into_transport_with(
        self,
        hs: Handshake,
        armies: Vec<(u8, ArmyId)>,
        progress: &[(u8, crate::map_pack::HostSyncProgress)],
    ) -> Result<(Handshake, LockstepHost), String> {
        if let Some((rv, min)) = &self.broadcast_policy {
            let h = crate::net::encode_handshake(&crate::net::broadcast_handshake(&hs));
            match crate::rendezvous::set_broadcast_policy(rv, &h, *min) {
                Ok(now) => eprintln!("broadcasts of this match are delayed at least {} s", now.as_secs()),
                Err(e) => eprintln!("warning: broadcast delay policy not registered: {e}"),
            }
        }
        let mut streams = Vec::new();
        let mut peers = self.peers;
        // SEB-45: peer-id slots become the army-keyed slots the lockstep serve threads use.
        let mut army_progress = Vec::new();
        for (id, army) in armies {
            if id == HOST_ID {
                continue;
            }
            let i = peers.iter().position(|(p, _)| *p == id).ok_or_else(|| format!("peer {id} has no connection"))?;
            streams.push((army, peers.swap_remove(i).1.into_peer_stream()));
            if let Some((_, slot)) = progress.iter().find(|(p, _)| *p == id) {
                army_progress.push((army, slot.clone()));
            }
        }
        let mut host = LockstepHost::from_lobby_streams(streams, &hs, &self.mods, &army_progress)?;
        host.set_rejoin_sources(self.sources);
        Ok((hs, host))
    }
}

pub struct NetLobbyHost {
    pub state: NetLobbyState,
    pub chat: Vec<ChatLine>,
    pub local_addr: SocketAddr,
    pub invite_code: Option<String>,
    conns: Vec<HostConn>,
    tx: Sender<HostEvent>,
    rx: Receiver<HostEvent>,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    registration: Option<crate::rendezvous::HostRegistration>,
    /// Issue #58: the registration state the last poll saw: online, and how often registered.
    invite_seen: (bool, u64),
    /// Phase 64: second handle on the lobby listener, handed to the match for rejoins.
    spare: Option<TcpListener>,
    /// SEB-15: the UDP mux of a UDP lobby, handed to the match for rejoins (like `spare`).
    udp_mux: Option<Arc<UdpMux>>,
    /// Phase 64: where the invite code's relay tunnels go (lobby first, then the match).
    route: crate::net::ConnRoute,
    next_id: u8,
    starting: Option<Instant>,
    closed: bool,
    /// Phase 85: joining needs this password (`None` = open lobby).
    password: Option<String>,
    /// Phase 85: the host's persistent ban list (name + install id).
    pub bans: BanList,
    /// Phase 85: install id each peer presented in its `Hello`.
    installs: HashMap<u8, u64>,
    /// SEB-42: re-run the rating balance whenever the roster changes.
    auto_balance: bool,
    /// Phase 85: the loaded mods behind `state.mod_pool`.
    mod_sources: Vec<Mod>,
    /// Phase 85: recent chat line times per peer (flood guard).
    chat_times: HashMap<u8, VecDeque<Instant>>,
    /// Phase 85: rendezvous to fetch newcomers' ratings from (set by [`Self::fetch_ratings`]).
    ratings_rv: Option<String>,
    /// Phase 85: the lobby is listed in the rendezvous lobby browser.
    publisher: Option<Sender<Option<LobbyListing>>>,
    last_listing: Option<LobbyListing>,
    /// Phase 85: mods resolved at START for the launch.
    launch_mods: Vec<Mod>,
}

impl NetLobbyHost {
    pub fn bind(addr: &str, state: NetLobbyState) -> Result<Self, String> {
        let listener = TcpListener::bind(addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
        let local_addr = listener.local_addr().map_err(|e| format!("local_addr: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| format!("set_nonblocking: {e}"))?;
        let spare = listener.try_clone().ok();
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (atx, astop) = (tx.clone(), stop.clone());
        let accept = std::thread::spawn(move || {
            while !astop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((s, a)) => {
                        let _ = s.set_nonblocking(false);
                        if atx
                            .send(HostEvent::Accepted { stream: LobbyStream::Tcp(s), addr: a, relayed: false })
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20))
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        let rtx = tx.clone();
        let route = crate::net::ConnRoute::new(move |stream, addr| {
            let _ = rtx.send(HostEvent::Accepted { stream: LobbyStream::Tcp(stream), addr, relayed: true });
        });
        let mut chat = Vec::new();
        push_chat(&mut chat, ChatLine { from: String::new(), text: format!("Lobby open on {local_addr}") });
        Ok(Self {
            state,
            chat,
            local_addr,
            invite_code: None,
            conns: Vec::new(),
            tx,
            rx,
            stop,
            accept: Some(accept),
            registration: None,
            invite_seen: (false, 0),
            spare,
            udp_mux: None,
            route,
            next_id: 1,
            starting: None,
            closed: false,
            password: None,
            bans: BanList::in_memory(),
            installs: HashMap::new(),
            auto_balance: false,
            mod_sources: Vec::new(),
            chat_times: HashMap::new(),
            ratings_rv: None,
            publisher: None,
            last_listing: None,
            launch_mods: Vec::new(),
        })
    }

    /// SEB-15: [`Self::bind`] with the pre-game handshake over reliable-ordered UDP
    /// instead of TCP. Peers join with [`NetLobbyClient::connect_udp`]; at START the UDP
    /// channels become the lockstep links and the mux stays open for rejoins.
    pub fn bind_udp(addr: &str, state: NetLobbyState) -> Result<Self, String> {
        Self::bind_udp_with(addr, state, NetemConfig::default())
    }

    /// SEB-15: [`Self::bind_udp`] with link impairments on the host's socket (tests).
    pub fn bind_udp_with(addr: &str, state: NetLobbyState, netem: NetemConfig) -> Result<Self, String> {
        let mux = UdpMux::bind(addr, netem)?;
        mux.set_accepting(true);
        let local_addr = mux.local_addr();
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (atx, astop) = (tx.clone(), stop.clone());
        let amux = mux.clone();
        let accept = std::thread::spawn(move || {
            while !astop.load(Ordering::Relaxed) {
                match amux.accept(Some(Duration::from_millis(20))) {
                    Ok(ch) => {
                        let addr = ch.peer_addr();
                        if atx.send(HostEvent::Accepted { stream: LobbyStream::Udp(ch), addr, relayed: false }).is_err()
                        {
                            return;
                        }
                    }
                    // The accept timeout doubles as the stop poll; anything else is fatal.
                    Err(e) if e.starts_with("udp accept timed out") => {}
                    Err(_) => return,
                }
            }
        });
        let rtx = tx.clone();
        let route = crate::net::ConnRoute::new(move |stream, addr| {
            let _ = rtx.send(HostEvent::Accepted { stream: LobbyStream::Tcp(stream), addr, relayed: true });
        });
        let mut chat = Vec::new();
        push_chat(&mut chat, ChatLine { from: String::new(), text: format!("Lobby open on udp {local_addr}") });
        Ok(Self {
            state,
            chat,
            local_addr,
            invite_code: None,
            conns: Vec::new(),
            tx,
            rx,
            stop,
            accept: Some(accept),
            registration: None,
            invite_seen: (false, 0),
            spare: None,
            udp_mux: Some(mux),
            route,
            next_id: 1,
            starting: None,
            closed: false,
            password: None,
            bans: BanList::in_memory(),
            installs: HashMap::new(),
            auto_balance: false,
            mod_sources: Vec::new(),
            chat_times: HashMap::new(),
            ratings_rv: None,
            publisher: None,
            last_listing: None,
            launch_mods: Vec::new(),
        })
    }

    /// Registers an invite code with `rendezvous_addr` so friends can join by code with
    /// automatic TCP relay fallback if direct UDP/TCP cannot pierce NAT.
    pub fn register_invite(&mut self, rendezvous_addr: &str, timeout: Duration) -> Result<String, String> {
        let host_name = self.state.peer(HOST_ID).map(|p| p.name.clone()).unwrap_or_default();
        let map_id = self.state.map_id.clone();
        let route = self.route.clone();
        let reg = crate::rendezvous::HostRegistration::register(
            rendezvous_addr,
            self.local_addr,
            &host_name,
            &map_id,
            timeout,
            Box::new(move |stream, addr| route.deliver(stream, addr)),
        )?;
        let code = reg.code.clone();
        self.invite_code = Some(code.clone());
        self.invite_seen = (reg.online(), reg.registrations());
        self.registration = Some(reg);
        push_chat(&mut self.chat, ChatLine { from: String::new(), text: format!("Invite code: {code}") });
        Ok(code)
    }

    /// Whether the invite code is shown but cannot be used: the connection to the server is
    /// lost. It is registered again by itself when the server answers.
    pub fn invite_offline(&self) -> bool {
        self.registration.is_some() && !self.invite_seen.0
    }

    /// Notices a lost or recovered invite code. True when it changed.
    fn poll_invite(&mut self) -> bool {
        let Some(now) = self.registration.as_ref().map(|r| (r.online(), r.registrations())) else {
            return false;
        };
        let before = std::mem::replace(&mut self.invite_seen, now);
        if now.1 != before.1 {
            // A restarted server does not know the listing any more.
            self.last_listing = None;
            self.publish_listing();
        }
        now != before
    }

    #[allow(dead_code)]
    pub fn is_starting(&self) -> bool {
        self.starting.is_some()
    }

    /// Remote address per peer id (for the lobby peer list).
    #[allow(dead_code)]
    pub fn peer_addr(&self, id: u8) -> Option<SocketAddr> {
        self.conns.iter().find(|c| c.id == id).map(|c| c.addr)
    }

    pub fn peer_is_relayed(&self, id: u8) -> Option<bool> {
        self.conns.iter().find(|c| c.id == id).map(|c| c.relayed)
    }

    fn broadcast(&mut self, m: &LobbyMsg) {
        let frame = encode_lobby_msg(m);
        let mut dead = Vec::new();
        for c in self.conns.iter_mut().filter(|c| c.joined) {
            if let Err(e) = c.stream.write_frame(&frame) {
                dead.push((c.id, e));
            }
        }
        for (id, e) in dead {
            let _ = self.tx.send(HostEvent::Gone(id, e));
        }
    }

    fn broadcast_state(&mut self) {
        let m = LobbyMsg::State(self.state.clone());
        self.broadcast(&m);
    }

    fn system(&mut self, text: String) {
        let line = ChatLine { from: String::new(), text };
        push_chat(&mut self.chat, line.clone());
        self.broadcast(&LobbyMsg::Chat(line));
    }

    fn drop_conn(&mut self, id: u8, reason: Option<&str>) {
        if let Some(i) = self.conns.iter().position(|c| c.id == id) {
            let mut c = self.conns.remove(i);
            if let Some(r) = reason {
                let _ = send(&mut c.stream, &LobbyMsg::Bye { reason: r.to_string() });
            }
            c.stream.shutdown();
        }
    }

    /// Applies a host edit (slots, factions, teams, seed, map) and broadcasts it.
    pub fn edit(&mut self, f: impl FnOnce(&mut NetLobbyState) -> Vec<u8>) {
        if self.starting.is_some() || self.closed {
            return;
        }
        let evicted = f(&mut self.state);
        for id in evicted {
            if let Some(p) = self.state.remove_peer(id) {
                self.drop_conn(id, Some("no slot left on the new map"));
                self.system(format!("{} was removed (map too small)", p.name));
            }
        }
        self.broadcast_state();
        self.maybe_auto_balance();
    }

    pub fn send_chat(&mut self, text: &str) {
        let text = clean_text(text, MAX_CHAT_LEN);
        if text.is_empty() || self.starting.is_some() {
            return;
        }
        let from = self.state.peer(HOST_ID).map(|p| p.name.clone()).unwrap_or_default();
        let line = ChatLine { from, text };
        push_chat(&mut self.chat, line.clone());
        self.broadcast(&LobbyMsg::Chat(line));
    }

    pub fn kick(&mut self, id: u8) {
        if id == HOST_ID || self.starting.is_some() {
            return;
        }
        if let Some(p) = self.state.remove_peer(id) {
            self.drop_conn(id, Some("kicked by host"));
            self.installs.remove(&id);
            self.system(format!("{} was kicked", p.name));
            self.broadcast_state();
            self.maybe_auto_balance();
        }
    }

    // ---- Phase 85: moderation, votes, ratings, balance, browser -------------

    /// Sets (or clears with `None` / empty) the lobby password; new joiners must present it.
    pub fn set_password(&mut self, password: Option<&str>) {
        let pw = password.map(|p| clean_text(p, MAX_PASSWORD_LEN)).filter(|p| !p.is_empty());
        self.state.password = pw.is_some();
        self.password = pw;
        self.broadcast_state();
    }

    /// Uses `bans` (usually [`BanList::load_default`]) for this lobby.
    pub fn set_ban_list(&mut self, bans: BanList) {
        self.bans = bans;
    }

    /// Bans a seated peer (name + install id + host-observed IP, persisted) and removes
    /// it from the lobby. An error after the removal means the ban holds for this session only.
    pub fn ban(&mut self, id: u8) -> Result<(), String> {
        if id == HOST_ID {
            return Err("the host cannot ban itself".into());
        }
        if self.starting.is_some() {
            return Err("the game is starting".into());
        }
        let name = self.state.peer(id).map(|p| p.name.clone()).ok_or_else(|| format!("no peer {id}"))?;
        let install = self.installs.get(&id).copied().unwrap_or(0);
        let ip = self.conns.iter().find(|c| c.id == id).map(|c| c.addr.ip());
        // Not saved (#57) still bans for this session: remove the peer, then report the error.
        let saved = self.bans.add(&name, install, ip);
        if self.state.remove_peer(id).is_some() {
            self.drop_conn(id, Some("banned by host"));
            self.installs.remove(&id);
            self.system(format!("{name} was banned"));
            self.broadcast_state();
            self.maybe_auto_balance();
        }
        saved
    }

    /// Lifts the ban on `name`.
    #[cfg_attr(not(test), allow(dead_code))] // the CLI (`farust lobby-bans unban`) edits the file
    pub fn unban(&mut self, name: &str) -> Result<bool, String> {
        self.bans.remove(name)
    }

    /// Host chat moderation: mutes (`on`) / unmutes a peer's lobby chat for everyone.
    pub fn silence(&mut self, id: u8, on: bool) {
        if id == HOST_ID {
            return;
        }
        let Some(p) = self.state.peers.iter_mut().find(|p| p.id == id) else {
            return;
        };
        if p.silenced == on {
            return;
        }
        p.silenced = on;
        let name = p.name.clone();
        self.system(format!("{name} was {} by the host", if on { "muted" } else { "unmuted" }));
        self.broadcast_state();
    }

    /// One system line to a single peer.
    fn tell(&mut self, id: u8, text: &str) {
        if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
            let _ = send(&mut c.stream, &LobbyMsg::Chat(ChatLine { from: String::new(), text: text.to_string() }));
        }
    }

    /// Offers `mods` (deduplicated by uid, at most [`MAX_MOD_POOL`]) for the mod vote; the
    /// host's ballot starts as the pool mods that are already enabled.
    pub fn set_mod_pool(&mut self, mods: Vec<Mod>) {
        let mut pool: Vec<Mod> = Vec::new();
        for m in mods {
            if pool.len() < MAX_MOD_POOL && !pool.iter().any(|p| p.uid == m.uid) {
                pool.push(m);
            }
        }
        self.state.mod_pool = pool.iter().map(Mod::identity).collect();
        let host_yes: Vec<String> =
            self.state.mod_pool.iter().filter(|m| self.state.mods.contains(m)).map(|m| m.uid.clone()).collect();
        self.mod_sources = pool;
        let ids: Vec<u8> = self.state.peers.iter().map(|p| p.id).collect();
        for id in ids {
            let mine = if id == HOST_ID {
                host_yes.clone()
            } else {
                self.state.peer(id).map(|p| p.mod_votes.clone()).unwrap_or_default()
            };
            self.state.set_mod_votes(id, &mine);
        }
        self.broadcast_state();
    }

    /// The host's own map vote (decides ties).
    pub fn vote_map(&mut self, map: &str) {
        self.state.set_map_vote(HOST_ID, map);
        self.broadcast_state();
    }

    /// The host's own mod ballot (decides exact halves).
    pub fn vote_mods(&mut self, uids: &[String]) {
        self.state.set_mod_votes(HOST_ID, uids);
        self.broadcast_state();
    }

    /// Applies the votes: switches to the winning map when `resolve` knows it (`(name,
    /// spots)`; the map votes are cleared then) and enables exactly the passing pool mods
    /// (mods the host enabled outside the pool stay). Returns `(new map id, mods changed)`.
    pub fn apply_votes(&mut self, resolve: impl Fn(&str) -> Option<(String, usize)>) -> (Option<String>, bool) {
        if self.starting.is_some() || self.closed {
            return (None, false);
        }
        let mut new_map = None;
        if self.state.coop.is_none()
            && let Some((winner, votes)) = self.state.map_vote_winner()
            && !winner.eq_ignore_ascii_case(&self.state.map_id)
        {
            match resolve(&winner) {
                Some((name, spots)) => {
                    let id = winner.clone();
                    self.edit(|s| s.set_map(&id, &name, spots));
                    for p in &mut self.state.peers {
                        p.map_vote.clear();
                    }
                    self.system(format!("Map vote: {name} ({winner}) wins with {votes} vote(s)"));
                    new_map = Some(winner);
                }
                None => self.system(format!("Map vote: {winner} is not installed on the host")),
            }
        }
        let tally = self.state.mod_vote_tally();
        let mut mods: Vec<ModIdentity> =
            self.state.mods.iter().filter(|m| !self.state.mod_pool.iter().any(|p| p.uid == m.uid)).cloned().collect();
        mods.extend(self.state.mod_pool.iter().zip(&tally).filter(|(_, (_, ok))| *ok).map(|(m, _)| m.clone()));
        let changed = mods != self.state.mods;
        if changed {
            let names: Vec<String> = mods.iter().map(|m| m.name.clone()).collect();
            self.state.mods = mods;
            self.system(format!(
                "Mod vote: {}",
                if names.is_empty() { "stock game (no mods)".to_string() } else { names.join(", ") }
            ));
        }
        self.broadcast_state();
        (new_map, changed)
    }

    /// Fetches every seated player's ladder rating from `rendezvous` (worker thread; the
    /// result arrives through [`Self::poll`]); later joiners are fetched as they arrive.
    pub fn fetch_ratings(&mut self, rendezvous: &str) {
        self.ratings_rv = Some(rendezvous.to_string());
        let names: Vec<String> = self.state.peers.iter().map(|p| p.name.clone()).collect();
        self.spawn_rating_fetch(names);
    }

    fn spawn_rating_fetch(&self, names: Vec<String>) {
        let Some(rv) = self.ratings_rv.clone() else {
            return;
        };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            for n in names {
                if !crate::rendezvous::valid_name(&n) {
                    out.push((n, None));
                    continue;
                }
                match crate::rendezvous::query_ratings(&rv, None, &n, 2) {
                    Ok(e) => out.push((n, crate::lobby_ii::rating_of(&e))),
                    Err(e) => {
                        let _ = tx.send(HostEvent::Ratings(Err(e)));
                        return;
                    }
                }
            }
            let _ = tx.send(HostEvent::Ratings(Ok(out)));
        });
    }

    /// Splits the seated armies into two teams with the smallest rating-sum gap.
    pub fn balance_teams(&mut self) -> Result<crate::lobby_ii::Balance, String> {
        if self.starting.is_some() || self.closed {
            return Err("the game is starting".into());
        }
        let b = crate::lobby_ii::apply_balance(&mut self.state)?;
        self.system(format!("Teams balanced by rating: T1 {} vs T2 {}", b.sums[0], b.sums[1]));
        self.broadcast_state();
        Ok(b)
    }

    /// SEB-42: re-balances by rating on every roster change (`on`); balancing at once
    /// when enabled so the toggle takes effect visibly.
    pub fn set_auto_balance(&mut self, on: bool) {
        self.auto_balance = on;
        if on && self.starting.is_none() && !self.closed {
            self.maybe_auto_balance();
        }
    }

    /// Whether the roster re-balances itself on join/leave.
    pub fn auto_balance(&self) -> bool {
        self.auto_balance
    }

    /// Re-runs the rating balance after a roster change when enabled; announces and
    /// broadcasts only when a team actually moved (co-op and starting lobbies skip).
    fn maybe_auto_balance(&mut self) {
        if !self.auto_balance || self.starting.is_some() || self.closed || self.state.coop.is_some() {
            return;
        }
        let before: Vec<u8> = self.state.slots.iter().map(|s| s.team).collect();
        match crate::lobby_ii::apply_balance(&mut self.state) {
            Ok(b) if !self.state.slots.iter().map(|s| s.team).eq(before.iter().copied()) => {
                self.system(format!("Teams auto-balanced by rating: T1 {} vs T2 {}", b.sums[0], b.sums[1]));
                self.broadcast_state();
            }
            Ok(_) | Err(_) => {}
        }
    }

    /// The lobby's browser listing.
    pub fn listing(&self) -> LobbyListing {
        let host = self.state.peer(HOST_ID).map(|p| p.name.clone()).unwrap_or_default();
        crate::lobby_ii::listing_of(&self.state, &host, self.password.is_some())
    }

    /// Whether the lobby is listed in the rendezvous lobby browser.
    pub fn is_public(&self) -> bool {
        self.publisher.is_some()
    }

    /// Lists (`true`) / unlists the lobby in the rendezvous browser (needs an invite code).
    /// Updates are published from a worker thread whenever the listing changes.
    pub fn set_public(&mut self, on: bool) -> Result<(), String> {
        if !on {
            if let Some(tx) = self.publisher.take() {
                let _ = tx.send(None);
            }
            self.last_listing = None;
            return Ok(());
        }
        if self.publisher.is_some() {
            return Ok(());
        }
        let handle = self
            .registration
            .as_ref()
            .map(|r| r.listing_handle())
            .ok_or("the lobby needs an invite code to be listed")?;
        let (tx, rx) = mpsc::channel::<Option<LobbyListing>>();
        std::thread::spawn(move || {
            let mut warned = false;
            while let Ok(mut next) = rx.recv() {
                // Coalesce: publish only the newest pending listing.
                while let Ok(n) = rx.try_recv() {
                    next = n;
                }
                let r = match &next {
                    Some(l) => handle.publish(l),
                    None => handle.unpublish(),
                };
                if let Err(e) = r
                    && !warned
                {
                    eprintln!("lobby browser: {e}");
                    warned = true;
                }
            }
        });
        self.publisher = Some(tx);
        self.publish_listing();
        Ok(())
    }

    fn publish_listing(&mut self) {
        if self.publisher.is_none() || self.closed {
            return;
        }
        let l = self.listing();
        if self.last_listing.as_ref() == Some(&l) {
            return;
        }
        if let Some(tx) = &self.publisher
            && tx.send(Some(l.clone())).is_ok()
        {
            self.last_listing = Some(l);
        }
    }

    /// Mods of the match: `state.mods` resolved from the pool, else the enabled mods.
    fn resolve_launch_mods(&self) -> Result<Vec<Mod>, String> {
        if self.state.mods.is_empty() {
            return Ok(Vec::new());
        }
        let mut active: Option<Vec<Mod>> = None;
        let mut out = Vec::with_capacity(self.state.mods.len());
        for want in &self.state.mods {
            if let Some(m) = self.mod_sources.iter().find(|m| m.identity() == *want) {
                out.push(m.clone());
                continue;
            }
            if active.is_none() {
                active = Some(crate::mods::active()?);
            }
            let m = active
                .as_ref()
                .and_then(|a| a.iter().find(|m| m.identity() == *want))
                .ok_or_else(|| format!("mod {want} is not loaded on the host"))?;
            out.push(m.clone());
        }
        Ok(out)
    }

    /// Sends `Start` to every peer; [`Self::poll`] returns `Launch` once all acknowledged.
    pub fn begin_start(&mut self) -> Result<(), String> {
        if self.starting.is_some() {
            return Ok(());
        }
        self.state.start_check()?;
        self.launch_mods = self.resolve_launch_mods()?;
        // Unjoined connections (no Hello yet) are turned away.
        let pending: Vec<u8> = self.conns.iter().filter(|c| !c.joined).map(|c| c.id).collect();
        for id in pending {
            self.drop_conn(id, Some("game is starting"));
        }
        self.system("Game starting...".into());
        self.broadcast(&LobbyMsg::Start);
        self.starting = Some(Instant::now());
        Ok(())
    }

    pub fn poll(&mut self) -> HostPoll {
        if self.closed {
            return HostPoll::Idle;
        }
        let mut changed = self.starting.is_none() && self.poll_invite();
        while let Ok(ev) = self.rx.try_recv() {
            changed = true;
            match ev {
                HostEvent::Accepted { stream: mut s, addr, relayed } => {
                    let full = self.conns.len() + 1 >= self.state.max_players as usize;
                    if self.starting.is_some() || full {
                        let reason = if full { "lobby is full" } else { "game is starting" };
                        let _ = send(&mut s, &LobbyMsg::Bye { reason: reason.into() });
                        s.shutdown();
                        continue;
                    }
                    let id = self.next_id;
                    self.next_id = if self.next_id >= 250 { 1 } else { self.next_id + 1 };
                    s.setup();
                    s.set_read_timeout(None);
                    let host_name = self.state.peer(HOST_ID).map(|p| p.name.clone()).unwrap_or_default();
                    let welcome = LobbyMsg::Welcome { version: PROTOCOL_VERSION, peer_id: id, host_name };
                    let Ok(reader) = s.try_clone() else {
                        continue;
                    };
                    if send(&mut s, &welcome).is_err() {
                        continue;
                    }
                    let tx = self.tx.clone();
                    std::thread::spawn(move || host_reader(id, reader, tx));
                    self.conns.push(HostConn { id, addr, relayed, stream: s, joined: false, acked: false });
                }
                HostEvent::Frame(id, m) => self.on_frame(id, m),
                HostEvent::Gone(id, e) => {
                    let joined = self.conns.iter().any(|c| c.id == id && c.joined);
                    self.drop_conn(id, None);
                    self.installs.remove(&id);
                    self.chat_times.remove(&id);
                    if joined && let Some(p) = self.state.remove_peer(id) {
                        let why = if e.contains("bye") { String::new() } else { format!(" ({e})") };
                        self.system(format!("{} left{why}", p.name));
                        self.broadcast_state();
                        self.maybe_auto_balance();
                    }
                }
                HostEvent::Acked(id) => {
                    if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
                        c.acked = true;
                    }
                }
                HostEvent::Ratings(Ok(list)) => {
                    for (name, r) in list {
                        if let Some(p) = self.state.peers.iter_mut().find(|p| p.name.eq_ignore_ascii_case(&name)) {
                            p.rating = r;
                        }
                    }
                    if self.starting.is_none() {
                        self.broadcast_state();
                        self.maybe_auto_balance();
                    }
                }
                HostEvent::Ratings(Err(e)) => {
                    let line = ChatLine { from: String::new(), text: format!("Ratings unavailable: {e}") };
                    push_chat(&mut self.chat, line);
                }
            }
        }
        if changed && self.starting.is_none() {
            self.publish_listing();
        }
        if let Some(t0) = self.starting {
            let joined: Vec<&HostConn> = self.conns.iter().filter(|c| c.joined).collect();
            if joined.is_empty() {
                self.starting = None;
                self.system("Start cancelled: all players left".into());
                return HostPoll::Changed;
            }
            if joined.iter().all(|c| c.acked) {
                return HostPoll::Launch(Box::new(self.take_launch()));
            }
            if t0.elapsed() > START_TIMEOUT {
                let slow: Vec<String> = joined
                    .iter()
                    .filter(|c| !c.acked)
                    .filter_map(|c| self.state.peer(c.id).map(|p| p.name.clone()))
                    .collect();
                self.close("start timed out");
                return HostPoll::Failed(format!("no start acknowledgement from {}", slow.join(", ")));
            }
        }
        if changed { HostPoll::Changed } else { HostPoll::Idle }
    }

    fn on_frame(&mut self, id: u8, m: LobbyMsg) {
        let joined = self.conns.iter().any(|c| c.id == id && c.joined);
        match m {
            LobbyMsg::Hello { version, name, install, password } if !joined => {
                if version != PROTOCOL_VERSION {
                    self.drop_conn(id, Some(&format!("protocol mismatch: host v{PROTOCOL_VERSION}, you v{version}")));
                    return;
                }
                let name =
                    crate::settings::validate_name(&clean_text(&name, 40)).unwrap_or_else(|_| format!("Player {id}"));
                if let Some(pw) = &self.password
                    && *pw != password
                {
                    self.drop_conn(id, Some("wrong lobby password"));
                    return;
                }
                let peer_ip = self.conns.iter().find(|c| c.id == id).map(|c| c.addr.ip());
                if self.bans.find(&name, install, peer_ip).is_some() {
                    self.drop_conn(id, Some("you are banned from this lobby"));
                    self.system(format!("{name} is banned and was turned away"));
                    return;
                }
                match self.state.add_peer(id, &name) {
                    Ok(_) => {
                        if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
                            c.joined = true;
                        }
                        self.installs.insert(id, install);
                        if let Some(p) = self.state.peer(id) {
                            let n = p.name.clone();
                            self.spawn_rating_fetch(vec![n]);
                        }
                        let shown = self.state.peer(id).map(|p| p.name.clone()).unwrap_or(name);
                        self.broadcast_state();
                        self.maybe_auto_balance();
                        // Catch the newcomer up on recent chat.
                        let recent: Vec<ChatLine> = self.chat.iter().rev().take(20).rev().cloned().collect();
                        if let Some(c) = self.conns.iter_mut().find(|c| c.id == id) {
                            for line in recent {
                                let _ = send(&mut c.stream, &LobbyMsg::Chat(line));
                            }
                        }
                        self.system(format!("{shown} joined"));
                    }
                    Err(e) => self.drop_conn(id, Some(&e)),
                }
            }
            LobbyMsg::Request(r) if joined && self.starting.is_none() => match r {
                ClientRequest::MapStatus(have) => {
                    self.state.set_peer_map_state(id, have);
                    self.broadcast_state();
                }
                ClientRequest::DataFingerprint(fp) => {
                    let diffs = self.state.set_peer_data(id, &fp);
                    if let Some(msg) = crate::sim_data::refusal(&diffs) {
                        let who = self.state.peer(id).map(|p| p.name.clone()).unwrap_or_default();
                        let files: Vec<&str> = diffs.iter().map(crate::sim_data::DataDiff::name).collect();
                        self.system(format!(
                            "{who}'s Forged Alliance data differs from the host's: {}",
                            files.join(", ")
                        ));
                        self.tell(id, &msg);
                    }
                    self.broadcast_state();
                }
                ClientRequest::Ready(b) => {
                    self.state.set_ready(id, b);
                    self.broadcast_state();
                }
                ClientRequest::Faction(f) => {
                    self.state.set_peer_faction(id, f);
                    self.broadcast_state();
                }
                ClientRequest::Chat(t) => {
                    let text = clean_text(&t, MAX_CHAT_LEN);
                    if text.is_empty() {
                        return;
                    }
                    if self.state.peer(id).is_some_and(|p| p.silenced) {
                        self.tell(id, "You are muted by the host");
                        return;
                    }
                    let now = Instant::now();
                    let times = self.chat_times.entry(id).or_default();
                    while times.front().is_some_and(|t| now.duration_since(*t) > CHAT_WINDOW) {
                        times.pop_front();
                    }
                    if times.len() >= CHAT_BURST {
                        self.tell(id, "Slow down: too many chat messages");
                        return;
                    }
                    times.push_back(now);
                    let from = self.state.peer(id).map(|p| p.name.clone()).unwrap_or_default();
                    let line = ChatLine { from, text };
                    push_chat(&mut self.chat, line.clone());
                    self.broadcast(&LobbyMsg::Chat(line));
                }
                ClientRequest::VoteMap(m) => {
                    self.state.set_map_vote(id, &m);
                    self.broadcast_state();
                }
                ClientRequest::VoteMods(v) => {
                    self.state.set_mod_votes(id, &v);
                    self.broadcast_state();
                }
            },
            LobbyMsg::Bye { .. } => {
                let _ = self.tx.send(HostEvent::Gone(id, "bye".into()));
            }
            _ => {}
        }
    }

    fn take_launch(&mut self) -> NetHostLaunch {
        self.stop.store(true, Ordering::Relaxed);
        self.closed = true;
        // Phase 64: the listener and the invite code live on for rejoins during the match.
        self.route.close();
        let registration = self.registration.take();
        let route = registration.as_ref().map(|_| self.route.clone());
        let sources =
            crate::net::RejoinSources { tcp: self.spare.take(), udp: self.udp_mux.take(), registration, route };
        let peers = self.conns.drain(..).filter(|c| c.joined).map(|c| (c.id, c.stream)).collect();
        if let Some(tx) = self.publisher.take() {
            let _ = tx.send(None);
        }
        let mods = std::mem::take(&mut self.launch_mods);
        NetHostLaunch { state: self.state.clone(), mods, peers, sources, broadcast_policy: None }
    }

    /// Closes the lobby, telling every peer why.
    pub fn close(&mut self, reason: &str) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.stop.store(true, Ordering::Relaxed);
        self.publisher = None;
        if let Some(mut r) = self.registration.take() {
            r.close();
        }
        let ids: Vec<u8> = self.conns.iter().map(|c| c.id).collect();
        for id in ids {
            self.drop_conn(id, Some(reason));
        }
    }
}

impl Drop for NetLobbyHost {
    fn drop(&mut self) {
        self.close("host left the lobby");
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
    }
}

fn host_reader(id: u8, mut stream: LobbyStream, tx: Sender<HostEvent>) {
    loop {
        let ev = match stream.read_frame().and_then(|raw| decode_lobby_msg(&raw)) {
            Ok(LobbyMsg::StartAck) => {
                let _ = tx.send(HostEvent::Acked(id));
                return;
            }
            Ok(m @ LobbyMsg::Bye { .. }) => {
                let _ = tx.send(HostEvent::Frame(id, m));
                return;
            }
            Ok(m) => HostEvent::Frame(id, m),
            Err(e) => {
                let _ = tx.send(HostEvent::Gone(id, e));
                return;
            }
        };
        if tx.send(ev).is_err() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

enum ClientEvent {
    Connected { relayed: bool },
    Welcome { peer_id: u8, host_name: String },
    Msg(LobbyMsg),
    Handshake(Handshake, Vec<Mod>),
    Gone(String),
}

/// Phase 85: how a lobby client presents itself and syncs mods.
#[derive(Debug, Clone, Default)]
pub struct ClientOptions {
    /// Lobby password (empty = none).
    pub password: String,
    /// Per-install id for the host's ban list ([`crate::lobby_ii::install_id`]; 0 = none).
    pub install: u64,
    /// Explicit mod sync setup (`None` = process-wide mods, synced mods activated).
    pub mod_sync: Option<LobbyModSync>,
    /// Phase 88: where the host's map is looked up / cached (`None` = the process-wide game
    /// dir and the per-user synced-map cache).
    pub map_sync: Option<crate::map_pack::MapSyncCfg>,
    /// SEB-138: try the host's direct addresses before the relay when joining by invite code
    /// (`false` = relay through the rendezvous server, the default).
    pub direct: bool,
}

#[derive(Default)]
struct Writer {
    stream: Option<LobbyStream>,
    /// Set (under the lock) when `StartAck` was sent: no more lobby frames after it.
    started: bool,
}

// `Launch` is returned once per match; boxing the handshake isn't worth the churn.
#[allow(clippy::large_enum_variant)]
pub enum ClientPoll {
    Idle,
    Changed,
    Launch(Handshake, Box<LockstepClient>),
    Closed(String),
}

pub struct NetLobbyClient {
    pub addr: String,
    pub peer_id: Option<u8>,
    pub host_name: String,
    pub via_relay: Option<bool>,
    pub state: Option<NetLobbyState>,
    pub chat: Vec<ChatLine>,
    pub ready: bool,
    pub starting: bool,
    writer: Arc<Mutex<Writer>>,
    rx: Receiver<ClientEvent>,
    done: bool,
    /// Phase 64: how the match's lockstep client reaches the host again after a drop.
    pub reconnect: crate::net::Reconnect,
    /// Phase 85: the match's mods after the start (host order; synced or found locally).
    pub synced_mods: Vec<Mod>,
    /// Phase 88: map lookup / cache setup (its progress slot is [`Self::map_transfer`]'s).
    maps: crate::map_pack::MapSyncCfg,
    /// Phase 88: `(map id, hash)` last checked locally and the answer sent to the host.
    map_checked: Option<(String, u64)>,
    /// Phase 88: whether this client has the lobby map (`None` = not identified yet).
    pub map_local: Option<bool>,
}

/// Phase 88: `opts` with a map sync setup whose progress slot the client can read.
fn with_map_progress(mut opts: ClientOptions) -> (ClientOptions, crate::map_pack::MapSyncCfg) {
    let mut maps = opts.map_sync.take().unwrap_or_else(crate::map_pack::MapSyncCfg::user_default);
    if maps.progress.is_none() {
        maps.progress = Some(Arc::new(Mutex::new(None)));
    }
    opts.map_sync = Some(maps.clone());
    (opts, maps)
}

fn connect_any(addr: &str, timeout: Duration) -> Result<TcpStream, String> {
    // Phase 274: side-by-side attempts with a short stagger (shared with the
    // rendezvous client), so a dead first address costs 250 ms, not a timeout.
    let addrs: Vec<SocketAddr> = addr.to_socket_addrs().map_err(|e| format!("cannot resolve {addr}: {e}"))?.collect();
    crate::rendezvous::connect_any_happy(&addrs, timeout)
        .map(|(s, _)| s)
        .map_err(|e| format!("cannot connect to {addr}: {e}"))
}

impl NetLobbyClient {
    /// Connects in the background; progress arrives through [`Self::poll`].
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn connect(addr: &str, name: &str) -> Self {
        Self::connect_with(addr, name, ClientOptions::default())
    }

    /// Phase 85: [`Self::connect`] with a password / install id / mod sync setup.
    pub fn connect_with(addr: &str, name: &str, opts: ClientOptions) -> Self {
        let (opts, maps) = with_map_progress(opts);
        let (tx, rx) = mpsc::channel();
        let writer = Arc::new(Mutex::new(Writer::default()));
        let (a, n, w) = (addr.to_string(), name.to_string(), writer.clone());
        std::thread::spawn(move || client_thread(a, n, opts, w, tx));
        Self {
            addr: addr.to_string(),
            peer_id: None,
            host_name: String::new(),
            via_relay: None,
            state: None,
            chat: Vec::new(),
            ready: false,
            starting: false,
            writer,
            rx,
            done: false,
            reconnect: crate::net::Reconnect::Tcp(addr.to_string()),
            synced_mods: Vec::new(),
            maps,
            map_checked: None,
            map_local: None,
        }
    }

    /// SEB-15: [`Self::connect`] against a UDP lobby ([`NetLobbyHost::bind_udp`]).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn connect_udp(addr: &str, name: &str) -> Self {
        Self::connect_udp_with(addr, name, ClientOptions::default())
    }

    /// SEB-15: [`Self::connect_with`] against a UDP lobby ([`NetLobbyHost::bind_udp`]).
    pub fn connect_udp_with(addr: &str, name: &str, opts: ClientOptions) -> Self {
        let (opts, maps) = with_map_progress(opts);
        let (tx, rx) = mpsc::channel();
        let writer = Arc::new(Mutex::new(Writer::default()));
        let (a, n, w) = (addr.to_string(), name.to_string(), writer.clone());
        std::thread::spawn(move || client_thread_udp(a, n, opts, w, tx));
        Self {
            addr: addr.to_string(),
            peer_id: None,
            host_name: String::new(),
            via_relay: None,
            state: None,
            chat: Vec::new(),
            ready: false,
            starting: false,
            writer,
            rx,
            done: false,
            reconnect: crate::net::Reconnect::Udp { addr: addr.to_string(), netem: NetemConfig::default() },
            synced_mods: Vec::new(),
            maps,
            map_checked: None,
            map_local: None,
        }
    }

    /// Connects via a Phase 26 invite code (`XXXX-XXXX`), trying direct TCP first and
    /// falling back automatically to the rendezvous relay tunnel.
    #[allow(dead_code)]
    pub fn connect_code(rendezvous_addr: &str, code: &str, force_relay: bool, name: &str) -> Self {
        Self::connect_code_with(rendezvous_addr, code, force_relay, name, ClientOptions::default())
    }

    /// Phase 85: [`Self::connect_code`] with a password / install id / mod sync setup.
    pub fn connect_code_with(
        rendezvous_addr: &str,
        code: &str,
        force_relay: bool,
        name: &str,
        opts: ClientOptions,
    ) -> Self {
        let (opts, maps) = with_map_progress(opts);
        let (tx, rx) = mpsc::channel();
        let writer = Arc::new(Mutex::new(Writer::default()));
        let rv = rendezvous_addr.to_string();
        let cd = code.to_string();
        let nm = name.to_string();
        let wr = writer.clone();
        let pref = if force_relay
            || !(opts.direct || crate::rendezvous::default_path_pref() == crate::rendezvous::PathPref::Direct)
        {
            crate::rendezvous::PathPref::Relay
        } else {
            crate::rendezvous::PathPref::Direct
        };
        std::thread::spawn(move || {
            match crate::rendezvous::connect_via_code_pref(&rv, &cd, pref, Duration::from_millis(800)) {
                Ok((stream, via)) => {
                    let _ = tx.send(ClientEvent::Connected { relayed: via.is_relayed() });
                    run_client_stream(LobbyStream::Tcp(stream), nm, opts, wr, tx);
                }
                Err(e) => {
                    let _ = tx.send(ClientEvent::Gone(e));
                }
            }
        });
        Self {
            addr: format!("code:{}", crate::rendezvous::normalize_code(code).unwrap_or_else(|| code.to_string())),
            peer_id: None,
            host_name: String::new(),
            via_relay: None,
            state: None,
            chat: Vec::new(),
            ready: false,
            starting: false,
            writer,
            rx,
            done: false,
            reconnect: crate::net::Reconnect::Code {
                rendezvous: rendezvous_addr.to_string(),
                code: code.to_string(),
                relay: force_relay,
                udp: false,
                netem: Default::default(),
            },
            synced_mods: Vec::new(),
            maps,
            map_checked: None,
            map_local: None,
        }
    }

    #[allow(dead_code)]
    pub fn connected(&self) -> bool {
        self.peer_id.is_some()
    }

    fn request(&mut self, r: ClientRequest) {
        if let Ok(mut w) = self.writer.lock()
            && !w.started
            && let Some(s) = w.stream.as_mut()
        {
            let _ = send(s, &LobbyMsg::Request(r));
        }
    }

    /// Phase 88: the map download of the start handshake (progress, then the verified result).
    pub fn map_transfer(&self) -> Option<crate::map_pack::Transfer> {
        self.maps.progress.as_ref().and_then(|p| p.lock().ok().and_then(|g| g.clone()))
    }

    /// Phase 88: checks whether this client has the lobby's map (same id and content hash)
    /// whenever the host changes it, and tells the host.
    fn check_map(&mut self) {
        let Some(st) = &self.state else { return };
        if st.map_hash == 0 {
            self.map_local = None;
            self.map_checked = None;
            return;
        }
        let key = (st.map_id.clone(), st.map_hash);
        if self.map_checked.as_ref() == Some(&key) {
            return;
        }
        let want = crate::map_pack::MapIdentity { id: crate::map_pack::base_id(&key.0).to_string(), hash: key.1 };
        // Phase 102: generated maps count as installed once regenerated with the host's hash.
        let have =
            crate::map_pack::find_or_generate_local_map(&self.maps.game_dir, &self.maps.cache_dir, &want).is_some();
        self.map_local = Some(have);
        self.map_checked = Some(key);
        self.request(ClientRequest::MapStatus(have));
    }

    pub fn set_ready(&mut self, ready: bool) {
        self.ready = ready;
        self.request(ClientRequest::Ready(ready));
    }

    pub fn set_faction(&mut self, faction: u8) {
        self.request(ClientRequest::Faction(faction));
    }

    pub fn send_chat(&mut self, text: &str) {
        let t = clean_text(text, MAX_CHAT_LEN);
        if !t.is_empty() {
            self.request(ClientRequest::Chat(t));
        }
    }

    /// Phase 85: votes for `map_id` (empty = withdraw).
    pub fn vote_map(&mut self, map_id: &str) {
        self.request(ClientRequest::VoteMap(map_id.to_string()));
    }

    /// Phase 85: approves exactly these offered mods (uids).
    pub fn vote_mods(&mut self, uids: &[String]) {
        self.request(ClientRequest::VoteMods(uids.to_vec()));
    }

    /// Phase 85: this client's own entry in the lobby state.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn me(&self) -> Option<&NetPeer> {
        self.state.as_ref().and_then(|s| s.peer(self.peer_id?))
    }

    pub fn leave(&mut self) {
        if let Ok(mut w) = self.writer.lock()
            && let Some(mut s) = w.stream.take()
        {
            if !w.started {
                let _ = send(&mut s, &LobbyMsg::Bye { reason: "left".into() });
            }
            s.shutdown();
        }
        self.done = true;
    }

    pub fn poll(&mut self) -> ClientPoll {
        if self.done {
            return ClientPoll::Idle;
        }
        let mut changed = false;
        while let Ok(ev) = self.rx.try_recv() {
            changed = true;
            match ev {
                ClientEvent::Connected { relayed } => self.via_relay = Some(relayed),
                ClientEvent::Welcome { peer_id, host_name } => {
                    self.peer_id = Some(peer_id);
                    self.host_name = host_name;
                    if self.via_relay.is_none() {
                        self.via_relay = Some(false);
                    }
                }
                ClientEvent::Msg(LobbyMsg::State(s)) => {
                    if let Some(me) = self.peer_id.and_then(|id| s.peer(id)) {
                        self.ready = me.ready;
                    }
                    self.state = Some(s);
                    self.check_map();
                }
                ClientEvent::Msg(LobbyMsg::Chat(c)) => push_chat(&mut self.chat, c),
                ClientEvent::Msg(LobbyMsg::Start) => self.starting = true,
                ClientEvent::Msg(LobbyMsg::Bye { reason }) => {
                    self.leave();
                    return ClientPoll::Closed(reason);
                }
                ClientEvent::Msg(_) => {}
                ClientEvent::Gone(e) => {
                    self.leave();
                    return ClientPoll::Closed(e);
                }
                ClientEvent::Handshake(hs, mods) => {
                    self.synced_mods = mods;
                    let stream = self.writer.lock().ok().and_then(|mut w| {
                        w.started = true;
                        w.stream.take()
                    });
                    self.done = true;
                    return match stream {
                        Some(s) => ClientPoll::Launch(
                            hs.clone(),
                            Box::new(LockstepClient::from_lobby_stream(s.into_peer_stream(), &hs)),
                        ),
                        None => ClientPoll::Closed("connection lost at start".into()),
                    };
                }
            }
        }
        if changed { ClientPoll::Changed } else { ClientPoll::Idle }
    }
}

impl Drop for NetLobbyClient {
    fn drop(&mut self) {
        if !self.done {
            self.leave();
        }
    }
}

fn client_thread(addr: String, name: String, opts: ClientOptions, writer: Arc<Mutex<Writer>>, tx: Sender<ClientEvent>) {
    let stream = match connect_any(&addr, Duration::from_secs(5)) {
        Ok(s) => LobbyStream::Tcp(s),
        Err(e) => {
            let _ = tx.send(ClientEvent::Gone(e));
            return;
        }
    };
    let _ = tx.send(ClientEvent::Connected { relayed: false });
    run_client_stream(stream, name, opts, writer, tx);
}

/// SEB-15: [`client_thread`] against a UDP lobby.
fn client_thread_udp(
    addr: String,
    name: String,
    opts: ClientOptions,
    writer: Arc<Mutex<Writer>>,
    tx: Sender<ClientEvent>,
) {
    let stream = match UdpChannel::connect(&addr, NetemConfig::default(), Duration::from_secs(5)) {
        Ok(c) => LobbyStream::Udp(c),
        Err(e) => {
            let _ = tx.send(ClientEvent::Gone(e));
            return;
        }
    };
    let _ = tx.send(ClientEvent::Connected { relayed: false });
    run_client_stream(stream, name, opts, writer, tx);
}

fn run_client_stream(
    mut stream: LobbyStream,
    name: String,
    opts: ClientOptions,
    writer: Arc<Mutex<Writer>>,
    tx: Sender<ClientEvent>,
) {
    let fail = |tx: &Sender<ClientEvent>, e: String| {
        let _ = tx.send(ClientEvent::Gone(e));
    };
    stream.setup();
    let first = match stream.read_frame() {
        Ok(f) => f,
        Err(e) => return fail(&tx, format!("no greeting from host: {e}")),
    };
    let install = |s: &LobbyStream| -> bool {
        match (s.try_clone(), writer.lock()) {
            (Ok(c), Ok(mut w)) => {
                w.stream = Some(c);
                true
            }
            _ => false,
        }
    };
    // CLI host (`farust host`): the handshake comes first, sync mods & start right away.
    if lobby_is_handshake(&first) {
        if !install(&stream) {
            return fail(&tx, "socket clone failed".into());
        }
        let mut ps = stream.into_peer_stream();
        match lobby_finish_handshake_with(&mut ps, &first, opts.mod_sync.as_ref(), opts.map_sync.as_ref()) {
            Ok((hs, mods)) => {
                let _ = tx.send(ClientEvent::Handshake(hs, mods));
            }
            Err(e) => fail(&tx, e),
        }
        return;
    }
    match decode_lobby_msg(&first) {
        Ok(LobbyMsg::Welcome { version, peer_id, host_name }) => {
            if version != PROTOCOL_VERSION {
                return fail(&tx, format!("protocol mismatch: host v{version}, local v{PROTOCOL_VERSION}"));
            }
            let hello = LobbyMsg::Hello {
                version: PROTOCOL_VERSION,
                name,
                install: opts.install,
                password: opts.password.clone(),
            };
            if let Err(e) = send(&mut stream, &hello) {
                return fail(&tx, e);
            }
            // Phase 157: the host compares this install's FA data with its own.
            let game_dir = opts.map_sync.as_ref().map_or_else(crate::scd::default_game_dir, |m| m.game_dir.clone());
            let fp = LobbyMsg::Request(ClientRequest::DataFingerprint(crate::sim_data::fingerprint(&game_dir)));
            if let Err(e) = send(&mut stream, &fp) {
                return fail(&tx, e);
            }
            if !install(&stream) {
                return fail(&tx, "socket clone failed".into());
            }
            let _ = tx.send(ClientEvent::Welcome { peer_id, host_name });
        }
        Ok(LobbyMsg::Bye { reason }) => return fail(&tx, format!("host refused: {reason}")),
        Ok(other) => return fail(&tx, format!("unexpected greeting {other:?}")),
        Err(e) => return fail(&tx, e),
    }
    let mut ps = stream.into_peer_stream();
    ps.set_read_timeout(None);
    loop {
        let raw = match lobby_read_frame(&mut ps) {
            Ok(r) => r,
            Err(e) => return fail(&tx, format!("connection to host lost: {e}")),
        };
        if lobby_is_handshake(&raw) {
            match lobby_finish_handshake_with(&mut ps, &raw, opts.mod_sync.as_ref(), opts.map_sync.as_ref()) {
                Ok((hs, mods)) => {
                    let _ = tx.send(ClientEvent::Handshake(hs, mods));
                }
                Err(e) => fail(&tx, e),
            }
            return;
        }
        match decode_lobby_msg(&raw) {
            Ok(LobbyMsg::Start) => {
                if let Ok(mut w) = writer.lock() {
                    w.started = true;
                    if let Some(s) = w.stream.as_mut()
                        && let Err(e) = send(s, &LobbyMsg::StartAck)
                    {
                        drop(w);
                        return fail(&tx, e);
                    }
                }
                let _ = tx.send(ClientEvent::Msg(LobbyMsg::Start));
            }
            Ok(m @ LobbyMsg::Bye { .. }) => {
                let _ = tx.send(ClientEvent::Msg(m));
                return;
            }
            Ok(m) => {
                if tx.send(ClientEvent::Msg(m)).is_err() {
                    return;
                }
            }
            Err(e) => return fail(&tx, e),
        }
    }
}

/// `farust join` against a menu-hosted lobby: greets as an always-ready peer, honors the
/// start barrier and returns the lockstep handshake. `first` is the already-read greeting.
/// SEB-15: runs over either transport (TCP `join` or UDP `join --udp`).
pub fn auto_join(stream: &mut PeerStream, first: &[u8]) -> Result<Handshake, String> {
    match decode_lobby_msg(first)? {
        LobbyMsg::Welcome { version, .. } if version == PROTOCOL_VERSION => {}
        LobbyMsg::Welcome { version, .. } => {
            return Err(format!("lockstep protocol mismatch: host v{version}, local v{PROTOCOL_VERSION}"));
        }
        LobbyMsg::Bye { reason } => return Err(format!("host refused: {reason}")),
        other => return Err(format!("unexpected greeting {other:?}")),
    }
    let send_msg = |stream: &mut PeerStream, m: &LobbyMsg| lobby_write_frame(stream, &encode_lobby_msg(m));
    let name = format!("CLI {}", std::process::id() % 1000);
    // Phase 85: a password-protected menu lobby takes `FARUST_LOBBY_PASSWORD`.
    let password = std::env::var("FARUST_LOBBY_PASSWORD").unwrap_or_default();
    send_msg(stream, &LobbyMsg::Hello { version: PROTOCOL_VERSION, name, install: 0, password })?;
    send_msg(stream, &LobbyMsg::Request(ClientRequest::Ready(true)))?;
    println!("joined lobby as a ready CLI peer; waiting for the host to start...");
    stream.set_read_timeout(None);
    loop {
        let raw = lobby_read_frame(stream)?;
        if lobby_is_handshake(&raw) {
            return lobby_finish_handshake(stream, &raw);
        }
        match decode_lobby_msg(&raw)? {
            LobbyMsg::Start => send_msg(stream, &LobbyMsg::StartAck)?,
            LobbyMsg::Bye { reason } => return Err(format!("lobby closed: {reason}")),
            _ => {}
        }
    }
}

/// Phase 95: lobby messages (fuzz target).
pub(crate) fn fuzz_targets() -> Vec<crate::fuzz_net::Target> {
    use crate::fuzz_net::{Outcome, Target};
    let mut st = NetLobbyState::new("SCMP_001", "Burial Mounds", 4, 99, 4, "Host", 2);
    let _ = st.add_peer(7, "Alice");
    st.cycle_kind(2);
    st.set_ready(7, true);
    st.mod_pool =
        vec![crate::mods::ModIdentity { name: "M".into(), uid: "m-uid".into(), version: "1".into(), hash: 5 }];
    st.password = true;
    st.set_map_vote(7, "SCMP_009");
    st.map_pool = vec![PoolMap { id: "SCMP_009".into(), name: "Seton's".into(), armies: 8 }];
    st.coop = Some(CoopLobby {
        op_id: "X1CA_001".into(),
        title: "Black Day".into(),
        difficulty: crate::mission::MissionDifficulty::Hard,
    });
    if let Some(p) = st.peers.get_mut(1) {
        p.rating = Some(-12);
        p.silenced = true;
        p.mod_votes = vec!["m-uid".into()];
        p.map_state = PeerMapState::Missing;
    }
    let msgs = [
        LobbyMsg::Welcome { version: PROTOCOL_VERSION, peer_id: 3, host_name: "Host".into() },
        LobbyMsg::Hello { version: 3, name: "Bob".into(), install: 0xfeed, password: "pw".into() },
        LobbyMsg::Request(ClientRequest::VoteMap("SCMP_007".into())),
        LobbyMsg::Request(ClientRequest::VoteMods(vec!["a".into(), "b".into()])),
        LobbyMsg::State(st),
        LobbyMsg::Request(ClientRequest::Ready(true)),
        LobbyMsg::Request(ClientRequest::Faction(3)),
        LobbyMsg::Request(ClientRequest::Chat("gl hf".into())),
        LobbyMsg::Request(ClientRequest::MapStatus(true)),
        LobbyMsg::Chat(ChatLine { from: String::new(), text: "Alice joined".into() }),
        LobbyMsg::Start,
        LobbyMsg::StartAck,
        LobbyMsg::Bye { reason: "kicked".into() },
    ];
    vec![Target::new("lobby.msg", msgs.iter().map(encode_lobby_msg).collect(), |d| {
        Outcome::encoded(decode_lobby_msg(d), encode_lobby_msg)
    })]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::{TurnPacket, TurnTransport};

    fn starts(n: usize) -> Vec<(String, (i64, i64))> {
        (0..n).map(|i| (format!("ARMY_{}", i + 1), (1000 * i as i64, 500))).collect()
    }

    #[test]
    fn lobby_message_codec_round_trip() {
        let mut st = NetLobbyState::new("SCMP_001", "Burial Mounds", 4, 99, 4, "Host", 2);
        st.add_peer(7, "Alice").unwrap();
        st.cycle_kind(2);
        st.set_ready(7, true);
        // Phase 85 fields.
        st.mod_pool = vec![sync_mod().identity()];
        st.password = true;
        st.set_map_vote(7, "SCMP_009");
        st.set_mod_votes(7, &[sync_mod().uid.clone(), "unknown".into()]);
        assert_eq!(st.peer(7).unwrap().mod_votes, vec![sync_mod().uid.clone()]);
        st.peers[1].rating = Some(-12);
        st.peers[1].silenced = true;
        // Phase 157: differing FA archives per peer.
        st.peers[1].data_diff = vec!["env.scd".into(), "mohodata.scd".into()];
        let msgs = vec![
            LobbyMsg::Request(ClientRequest::DataFingerprint(vec![crate::sim_data::ArchiveHash {
                name: "units.scd".into(),
                hash: 0xabcd,
            }])),
            LobbyMsg::Welcome { version: PROTOCOL_VERSION, peer_id: 3, host_name: "Host".into() },
            LobbyMsg::Hello { version: 3, name: "Bob".into(), install: 0xfeed, password: "pw".into() },
            LobbyMsg::Request(ClientRequest::VoteMap("SCMP_007".into())),
            LobbyMsg::Request(ClientRequest::VoteMods(vec!["a".into(), "b".into()])),
            LobbyMsg::State(st.clone()),
            LobbyMsg::Request(ClientRequest::Ready(true)),
            LobbyMsg::Request(ClientRequest::Faction(3)),
            LobbyMsg::Request(ClientRequest::Chat("gl hf".into())),
            LobbyMsg::Chat(ChatLine { from: String::new(), text: "Alice joined".into() }),
            LobbyMsg::Start,
            LobbyMsg::StartAck,
            LobbyMsg::Bye { reason: "kicked".into() },
        ];
        for m in msgs {
            let enc = encode_lobby_msg(&m);
            assert!(!lobby_is_handshake(&enc));
            assert_eq!(decode_lobby_msg(&enc).unwrap(), m);
            assert!(decode_lobby_msg(&enc[..enc.len() - 1]).is_err() || enc.len() == 1);
            let mut extra = enc.clone();
            extra.push(1);
            assert!(decode_lobby_msg(&extra).is_err());
        }
    }

    /// Phase 157: every client reports its FA data after `Hello`; the host names a peer
    /// whose archives differ (lobby state, chat, START refused) and starts once it matches.
    #[test]
    fn lobby_names_a_peer_with_different_fa_data_and_blocks_the_start() {
        use crate::map_pack::{MapSyncCfg, TempDir};
        use crate::sim_data::tests::sim_install;
        let host_game = TempDir::new("lobby_data_host");
        let kim_game = TempDir::new("lobby_data_kim");
        let pat_game = TempDir::new("lobby_data_pat");
        let caches = TempDir::new("lobby_data_caches");
        for g in [&host_game, &kim_game, &pat_game] {
            sim_install(&g.0);
        }
        crate::install_check::fixtures::zip_with(
            &pat_game.0.join("gamedata").join("env.scd"),
            &["env/fixture.lua", "env/props/extra.bp"],
        );
        let mut st = NetLobbyState::new("LOOP", "Loop", 4, 4242, 3, "Host", 0);
        st.mods.clear();
        st.sim_data = crate::sim_data::fingerprint(&host_game.0);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let opts = |game: &TempDir, who: &str| ClientOptions {
            mod_sync: Some(crate::net::LobbyModSync {
                local: Vec::new(),
                cache_dir: caches.0.join(who).join("mods"),
                search_mods_dir: false,
            }),
            map_sync: Some(MapSyncCfg {
                game_dir: game.0.clone(),
                cache_dir: caches.0.join(who).join("maps"),
                progress: None,
            }),
            ..ClientOptions::default()
        };
        let mut kim = NetLobbyClient::connect_with(&addr, "Kim", opts(&kim_game, "kim"));
        let mut pat = NetLobbyClient::connect_with(&addr, "Pat", opts(&pat_game, "pat"));
        pump(&mut host, &mut [&mut kim, &mut pat], |h, cs| {
            h.state.peers.len() == 3
                && h.state.peers_with_other_data() == vec![("Pat".to_string(), vec!["env.scd".to_string()])]
                && cs.iter().all(|c| {
                    c.state.as_ref().is_some_and(|s| s.peers.len() == 3 && !s.peers_with_other_data().is_empty())
                })
        });
        kim.set_ready(true);
        pat.set_ready(true);
        pump(&mut host, &mut [&mut kim, &mut pat], |h, _| h.state.peers.iter().all(|p| p.ready || p.id == HOST_ID));
        let err = host.state.start_check().unwrap_err();
        assert!(err.contains("Pat") && err.contains("env.scd"), "{err}");
        assert!(host.begin_start().is_err(), "START is refused while Pat's data differs");
        let kim_id = kim.peer_id.unwrap();
        assert!(host.state.peer(kim_id).unwrap().data_diff.is_empty(), "Kim has the host's data");
        // Pat was told which file differs, and every lobby saw the host's line naming Pat.
        pump(&mut host, &mut [&mut kim, &mut pat], |_, cs| {
            cs[1].chat.iter().any(|l| l.text.contains("env.scd differs from the host's"))
                && cs[0].chat.iter().any(|l| l.text.contains("Pat's Forged Alliance data differs"))
        });
        // Pat repairs the install and reports again: the start check passes.
        let fixed = crate::sim_data::fingerprint(&kim_game.0);
        pat.request(ClientRequest::DataFingerprint(fixed));
        pump(&mut host, &mut [&mut kim, &mut pat], |h, _| h.state.start_check().is_ok());
    }

    /// Phase 110 abuse scenario: a client floods the lobby chat. The host relays at most
    /// `CHAT_BURST` lines per window, tells the spammer to slow down, and other peers' chat
    /// still goes through.
    #[test]
    fn lobby_chat_spam_is_throttled_by_the_host() {
        let st = NetLobbyState::new("LOOP", "Loop", 4, 110, 3, "Host", 0);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let mut spam = NetLobbyClient::connect(&addr, "Spam");
        let mut calm = NetLobbyClient::connect(&addr, "Calm");
        pump(&mut host, &mut [&mut spam, &mut calm], |h, cs| {
            h.state.peers.len() == 3 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 3))
        });
        for i in 0..30 {
            spam.send_chat(&format!("buy gold {i}"));
        }
        calm.send_chat("gl hf");
        let from = |c: &NetLobbyClient, who: &str| c.chat.iter().filter(|l| l.from == who).count();
        pump(&mut host, &mut [&mut spam, &mut calm], |_, cs| {
            from(cs[1], "Calm") == 1 && cs[0].chat.iter().any(|l| l.text.contains("Slow down"))
        });
        // Give any stragglers time to arrive: still only the burst got through.
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(300) {
            let _ = host.poll();
            let _ = spam.poll();
            let _ = calm.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(from(&calm, "Spam"), CHAT_BURST, "{:?}", calm.chat);
        assert_eq!(host.chat.iter().filter(|l| l.from == "Spam").count(), CHAT_BURST);
        assert_eq!(from(&calm, "Calm"), 1);
    }

    #[test]
    fn slot_rules_and_handshake_ordering() {
        let mut s = NetLobbyState::new("M", "Map", 4, 5, 3, "Host", 0);
        assert_eq!(s.start_check().unwrap_err(), "waiting for players to join");
        assert_eq!(s.add_peer(4, "Ann").unwrap(), 1);
        assert_eq!(s.add_peer(9, "ann").unwrap(), 2);
        assert_eq!(s.peer(9).unwrap().name, "ann 2");
        assert!(s.add_peer(11, "Late").is_err(), "max_players 3");
        assert!(s.start_check().unwrap_err().contains("not ready"));
        s.set_ready(4, true);
        s.set_ready(9, true);
        // Slot 4 → AI; move Ann (slot 1) to the next non-peer slot (slot 3 = AI, swapped).
        s.cycle_kind(3);
        assert_eq!(s.slots[3].kind, NetSlotKind::Ai);
        s.move_slot(1);
        assert_eq!(s.slots[1].kind, NetSlotKind::Ai);
        assert_eq!(s.slots[3].kind, NetSlotKind::Peer(4));
        s.cycle_faction(3);
        s.start_check().unwrap();
        let (hs, armies) = s.build_handshake(&starts(4)).unwrap();
        // Host army 0, then peers by slot (ann 2 @ slot 2, Ann @ slot 3), then the AI @ slot 1.
        assert_eq!(armies, vec![(HOST_ID, 0), (9, 1), (4, 2)]);
        assert_eq!(hs.player_count, 3);
        let names: Vec<&str> = hs.setups.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["ARMY_1", "ARMY_3", "ARMY_4", "ARMY_2"]);
        assert_eq!(hs.setups[0].team, 0);
        // Leaving frees the slot; shrinking the map evicts peers that no longer fit.
        assert!(s.remove_peer(9).is_some());
        assert_eq!(s.slots[2].kind, NetSlotKind::Open);
        assert!(s.set_map("S", "Small", 2).is_empty(), "Ann moves into a free slot");
        assert_eq!(s.slots[1].kind, NetSlotKind::Peer(4));
        // Everyone on one team is rejected.
        s.slots[1].team = 0;
        assert!(s.start_check().unwrap_err().contains("one team"));
    }

    fn pump(
        host: &mut NetLobbyHost,
        clients: &mut [&mut NetLobbyClient],
        mut done: impl FnMut(&NetLobbyHost, &[&mut NetLobbyClient]) -> bool,
    ) {
        let t0 = Instant::now();
        while !done(host, clients) {
            assert!(t0.elapsed() < Duration::from_secs(10), "lobby pump timed out");
            assert!(!matches!(host.poll(), HostPoll::Launch(_) | HostPoll::Failed(_)));
            for c in clients.iter_mut() {
                assert!(matches!(c.poll(), ClientPoll::Idle | ClientPoll::Changed));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// SEB-42: with auto-balance on, enabling balances at once, a join re-splits the
    /// teams, arrived ratings re-split them again, and a leave re-splits once more.
    #[test]
    fn auto_balance_rebalances_on_toggle_join_ratings_and_leave() {
        let st = NetLobbyState::new("LOOP", "Loop", 4, 4242, 4, "Host", 0);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let mut a = NetLobbyClient::connect(&addr, "Alice");
        pump(&mut host, &mut [&mut a], |h, cs| {
            h.state.peers.len() == 2 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 2))
        });
        for p in host.state.peers.iter_mut() {
            p.rating = Some(if p.name == "Host" { 2000 } else { 1000 });
        }
        for s in host.state.slots.iter_mut() {
            s.team = 0;
        }
        host.set_auto_balance(true);
        assert!(host.auto_balance());
        assert_eq!(crate::lobby_ii::team_rating_sums(&host.state), vec![(0, 2000, 1), (1, 1000, 1)]);
        // Bob joins unrated (default 1500): {Host} vs {Alice, Bob}.
        let mut b = NetLobbyClient::connect(&addr, "Bob");
        pump(&mut host, &mut [&mut a, &mut b], |h, cs| {
            h.state.peers.len() == 3 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 3))
        });
        assert_eq!(crate::lobby_ii::team_rating_sums(&host.state), vec![(0, 2000, 1), (1, 2500, 2)]);
        assert!(b.state.as_ref().unwrap().slots.iter().any(|s| s.team == 1), "clients see the split");
        // Bob's rating lands: {Host} vs {Alice, Bob} at 2000 vs 2900.
        host.tx.send(HostEvent::Ratings(Ok(vec![("Bob".to_string(), Some(1900))]))).unwrap();
        pump(&mut host, &mut [&mut a, &mut b], |h, _| {
            h.state.peer(2).map(|p| p.rating) == Some(Some(1900))
                && crate::lobby_ii::team_rating_sums(&h.state) == vec![(0, 2000, 1), (1, 2900, 2)]
        });
        // Alice leaves: {Host} vs {Bob}.
        a.leave();
        pump(&mut host, &mut [&mut b], |h, cs| {
            h.state.peers.len() == 2 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 2))
        });
        assert_eq!(crate::lobby_ii::team_rating_sums(&host.state), vec![(0, 2000, 1), (1, 1900, 1)]);
        assert!(host.chat.iter().any(|l| l.text.contains("auto-balanced")), "announced");
    }

    #[test]
    fn loopback_host_and_two_clients_ready_start_and_share_setup() {
        let st = NetLobbyState::new("LOOP", "Loop", 4, 4242, 4, "Host", 0);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let mut a = NetLobbyClient::connect(&addr, "Alice");
        let mut b = NetLobbyClient::connect(&addr, "Bob");
        pump(&mut host, &mut [&mut a, &mut b], |h, cs| {
            h.state.peers.len() == 3 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 3))
        });
        let bob = b.peer_id.unwrap();
        assert!(host.state.start_check().is_err(), "nobody ready yet");
        a.set_ready(true);
        b.set_ready(true);
        b.set_faction(2);
        a.send_chat("gl hf");
        host.edit(|s| {
            s.cycle_kind(3); // open → AI
            s.seed = 777;
            Vec::new()
        });
        pump(&mut host, &mut [&mut a, &mut b], |h, cs| {
            h.state.start_check().is_ok()
                && h.state.slot_of(bob).is_some_and(|i| h.state.slots[i].faction == 2)
                && cs.iter().all(|c| {
                    c.state.as_ref() == Some(&h.state) && c.chat.iter().any(|l| l.from == "Alice" && l.text == "gl hf")
                })
        });
        assert_eq!(a.state, b.state);
        assert_eq!(a.state.as_ref(), Some(&host.state));
        assert_eq!(host.state.slots[host.state.slot_of(bob).unwrap()].faction, 2);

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
        assert!(a.poll().is_live() && b.poll().is_live());
        let (hs_host, mut t_host) = launch.into_transport(&starts(4), &[]).unwrap();
        let mut got = Vec::new();
        for c in [&mut a, &mut b] {
            let t0 = Instant::now();
            loop {
                assert!(t0.elapsed() < Duration::from_secs(10));
                match c.poll() {
                    ClientPoll::Launch(hs, t) => {
                        got.push((hs, *t));
                        break;
                    }
                    ClientPoll::Closed(e) => panic!("{e}"),
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        assert_eq!(hs_host.player_count, 3);
        assert_eq!(hs_host.setups.len(), 4, "3 humans + 1 AI");
        assert_eq!(hs_host.seed, 777);
        let mut armies: Vec<ArmyId> = got.iter().map(|(hs, _)| hs.assigned_army).collect();
        armies.sort();
        assert_eq!(armies, vec![1, 2]);
        for (hs, _) in &got {
            let mut same = hs.clone();
            same.assigned_army = 0;
            assert_eq!(same, hs_host, "all peers receive the same match setup");
        }
        // The handed-over streams carry lockstep turns.
        let workers: Vec<_> = got
            .into_iter()
            .map(|(_, mut t)| {
                std::thread::spawn(move || {
                    t.exchange(TurnPacket { turn: 0, hash: 9, commands: vec![], controls: vec![] }).unwrap()
                })
            })
            .collect();
        let hb = t_host.exchange(TurnPacket { turn: 0, hash: 9, commands: vec![], controls: vec![] }).unwrap();
        assert_eq!(hb.hashes.len(), 3);
        for w in workers {
            assert_eq!(w.join().unwrap(), hb);
        }
    }

    #[test]
    fn phase171_two_clients_share_per_slot_ai_levels() {
        let st = NetLobbyState::new("LOOP", "Loop", 4, 99, 4, "Host", 0);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let mut a = NetLobbyClient::connect(&addr, "Alice");
        let mut b = NetLobbyClient::connect(&addr, "Bob");
        pump(&mut host, &mut [&mut a, &mut b], |h, cs| {
            h.state.peers.len() == 3 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 3))
        });
        a.set_ready(true);
        b.set_ready(true);
        host.edit(|s| {
            s.cycle_kind(3); // slot 4 -> AI
            s.cycle_ai(3); // slot 4 AI: Normal -> Hard
            s.apply_team_preset(crate::lobby::TeamPreset::TwoVsTwo);
            for slot in s.slots.iter_mut() {
                slot.faction = 0;
            } // test catalog: keep to registry faction 0
            Vec::new()
        });
        pump(&mut host, &mut [&mut a, &mut b], |h, cs| {
            cs.iter().all(|c| c.state.as_ref() == Some(&h.state)) && h.state.start_check().is_ok()
        });
        // Every peer derives the same per-army levels from the mirrored state.
        let host_levels = host.state.handshake_ai_levels();
        assert_eq!(host_levels.len(), 1);
        assert_eq!(host_levels[0].1, crate::skirmish_ai::Difficulty::Hard);
        for c in [&a, &b] {
            assert_eq!(c.state.as_ref().unwrap().handshake_ai_levels(), host_levels);
        }
        let (hs, _) = host.state.build_handshake(&starts(4)).unwrap();
        assert!(
            hs.setups.iter().all(|s| s.faction < 2),
            "factions: {:?}",
            hs.setups.iter().map(|s| s.faction).collect::<Vec<_>>()
        );
        assert_eq!(hs.setups.iter().map(|s| s.team).collect::<Vec<_>>(), vec![0, 0, 1, 1]);
        // The levels reach the lockstep core's shared AIs (no sim-rules change).
        let w = crate::net::world_from_handshake(
            crate::skirmish::tests::test_catalog(),
            &crate::mission::test_map_context("LOOP"),
            &hs,
        )
        .unwrap();
        let mut core = crate::net::LockstepCore::from_handshake(&w, &hs);
        core.set_ai_levels(&host_levels);
        let ai_army = host_levels[0].0;
        assert_eq!(core.shared_ai_difficulty(ai_army), Some(crate::skirmish_ai::Difficulty::Hard));
    }

    /// Phase 70: a co-op lobby (host picks the operation and difficulty, the partner joins
    /// and picks a faction) starts a lockstep match of the operation that ends in Victory on
    /// one hash.
    #[test]
    fn coop_lobby_starts_the_operation_and_both_peers_win_on_one_hash() {
        use crate::mission::{COOP_TEST_MISSION, MissionDifficulty, source_with_coop, source_with_difficulty};
        use crate::net::tests::{coop_plan, coop_world};
        let op = CoopLobby {
            op_id: "TEST_MAP".into(),
            title: "Co-op Rendezvous".into(),
            difficulty: MissionDifficulty::Hard,
        };
        let st = NetLobbyState::new_coop(op.clone(), "Test", 2, 4242, "Host", 0);
        assert_eq!((st.slots.len(), st.max_players), (2, 2));
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let mut partner = NetLobbyClient::connect(&host.local_addr.to_string(), "Partner");
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut asked = false;
        while !(host.state.start_check().is_ok()
            && host.state.coop_partner_factions() == ["cybran"]
            && partner.state.as_ref() == Some(&host.state))
        {
            assert!(Instant::now() < deadline, "co-op lobby never got ready");
            assert!(matches!(host.poll(), HostPoll::Idle | HostPoll::Changed));
            assert!(partner.poll().is_live());
            if !asked && partner.peer_id.is_some() {
                partner.set_ready(true);
                partner.set_faction(2);
                asked = true;
            }
            std::thread::yield_now();
        }
        assert_eq!(partner.state.as_ref().and_then(|s| s.coop.clone()), Some(op), "the partner sees the operation");
        host.begin_start().unwrap();
        let launch = loop {
            assert!(Instant::now() < deadline);
            match host.poll() {
                HostPoll::Launch(l) => break l,
                HostPoll::Failed(e) => panic!("{e}"),
                _ => std::thread::yield_now(),
            }
        };
        assert_eq!(launch.state.peer_armies(), vec![(HOST_ID, 0), (partner.peer_id.unwrap(), 1)]);
        // The test catalog has no cybran; the partner plays the player's faction here.
        let source = source_with_coop(&source_with_difficulty(COOP_TEST_MISSION, MissionDifficulty::Hard), 2, &[]);
        let map = crate::mission::test_map_context("TEST_MAP");
        let hs =
            crate::net::coop_handshake(&source, &crate::skirmish::tests::test_catalog(), &map, 4242, 6000).unwrap();
        let (hs_host, mut t_host) = launch.into_coop_transport(hs, &[]).unwrap();
        let (hs_p, mut t_p) = loop {
            assert!(Instant::now() < deadline);
            match partner.poll() {
                ClientPoll::Launch(hs, t) => break (hs, *t),
                ClientPoll::Closed(e) => panic!("{e}"),
                _ => std::thread::yield_now(),
            }
        };
        assert_eq!(hs_p.assigned_army, 1);
        assert_eq!(hs_p.mission, hs_host.mission, "the operation travels in the handshake");
        let peer = std::thread::spawn(move || {
            let mut w = coop_world(&hs_p);
            let mut core = crate::net::LockstepCore::from_handshake(&w, &hs_p);
            let h = crate::net::run_headless_scripted(&mut t_p, &mut core, &mut w, 6000, &mut coop_plan(1, 0)).unwrap();
            (h, w.result())
        });
        let mut w = coop_world(&hs_host);
        assert_eq!(w.mission().unwrap().mission.difficulty, MissionDifficulty::Hard);
        let mut core = crate::net::LockstepCore::from_handshake(&w, &hs_host);
        let h = crate::net::run_headless_scripted(&mut t_host, &mut core, &mut w, 6000, &mut coop_plan(0, 0)).unwrap();
        let (hp, rp) = peer.join().unwrap();
        assert_eq!(h, hp, "{h:016x} vs {hp:016x}");
        assert_eq!(
            (w.result(), rp),
            (Some(crate::skirmish::GameResult::Victory(0)), Some(crate::skirmish::GameResult::Victory(0)))
        );
        // A co-op lobby skips the team rules but still needs every seat taken and ready.
        let lone = NetLobbyState::new_coop(
            CoopLobby { op_id: "X".into(), title: "X".into(), difficulty: MissionDifficulty::Easy },
            "X",
            2,
            1,
            "H",
            0,
        );
        assert!(lone.start_check().is_err());
        let mut out = Vec::new();
        encode_state(&mut out, &lone);
        assert_eq!(decode_state(&out, &mut 0).unwrap(), lone);
    }

    #[test]
    fn cli_join_auto_joins_a_menu_lobby() {
        let st = NetLobbyState::new("LOOP", "Loop", 2, 1, 2, "Host", 1);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let cli = std::thread::spawn(move || LockstepClient::connect(&addr).map(|(_, hs)| hs));
        let t0 = Instant::now();
        while host.state.start_check().is_err() {
            assert!(t0.elapsed() < Duration::from_secs(10));
            host.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        host.begin_start().unwrap();
        let launch = loop {
            assert!(t0.elapsed() < Duration::from_secs(10));
            if let HostPoll::Launch(l) = host.poll() {
                break l;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let (hs, _t) = launch.into_transport(&starts(2), &[]).unwrap();
        let cli_hs = cli.join().unwrap().unwrap();
        assert_eq!(cli_hs.assigned_army, 1);
        assert_eq!(cli_hs.setups, hs.setups);
    }

    #[test]
    fn split_lobby_transport_spots_the_udp_prefix() {
        assert_eq!(split_lobby_transport("127.0.0.1:15000"), (false, "127.0.0.1:15000".into()));
        assert_eq!(split_lobby_transport("udp://127.0.0.1:15000"), (true, "127.0.0.1:15000".into()));
        assert_eq!(split_lobby_transport("  UDP://0.0.0.0:15000 "), (true, "0.0.0.0:15000".into()));
        assert_eq!(split_lobby_transport("udp://"), (false, "udp://".into()));
    }

    /// SEB-15: the whole pre-game handshake (join, chat, ready, START barrier) over UDP,
    /// then lockstep turns over the handed-over channels.
    #[test]
    fn udp_lobby_handshake_starts_and_turns_flow_over_the_channels() {
        let st = NetLobbyState::new("LOOP", "Loop", 4, 4242, 4, "Host", 0);
        let mut host = NetLobbyHost::bind_udp("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let mut a = NetLobbyClient::connect_udp(&addr, "Alice");
        let mut b = NetLobbyClient::connect_udp(&addr, "Bob");
        pump(&mut host, &mut [&mut a, &mut b], |h, cs| {
            h.state.peers.len() == 3 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 3))
        });
        a.set_ready(true);
        b.set_ready(true);
        a.send_chat("gl hf");
        pump(&mut host, &mut [&mut a, &mut b], |h, cs| {
            h.state.start_check().is_ok()
                && cs.iter().all(|c| {
                    c.state.as_ref() == Some(&h.state) && c.chat.iter().any(|l| l.from == "Alice" && l.text == "gl hf")
                })
        });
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
        assert!(a.poll().is_live() && b.poll().is_live());
        let (hs_host, mut t_host) = launch.into_transport(&starts(4), &[]).unwrap();
        let mut got = Vec::new();
        for c in [&mut a, &mut b] {
            let t0 = Instant::now();
            loop {
                assert!(t0.elapsed() < Duration::from_secs(10));
                match c.poll() {
                    ClientPoll::Launch(hs, t) => {
                        got.push((hs, *t));
                        break;
                    }
                    ClientPoll::Closed(e) => panic!("{e}"),
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        assert_eq!(hs_host.player_count, 3);
        // The handed-over UDP channels carry lockstep turns: eight turns, one hash.
        let mut clients: Vec<_> = got.into_iter().map(|(_, t)| t).collect();
        for turn in 0..8u64 {
            std::thread::scope(|s| {
                for t in clients.iter_mut() {
                    s.spawn(move || {
                        t.exchange(TurnPacket { turn, hash: 9, commands: vec![], controls: vec![] }).unwrap()
                    });
                }
                let hb = t_host.exchange(TurnPacket { turn, hash: 9, commands: vec![], controls: vec![] }).unwrap();
                assert_eq!(hb.hashes.len(), 3, "turn {turn}");
            });
        }
    }

    /// SEB-15: the same over an impaired link (5% loss, duplicates, reordering).
    #[test]
    fn udp_lobby_handshake_survives_netem() {
        let netem =
            NetemConfig { loss_pct: 5.0, dup_pct: 2.0, reorder_window: 3, delay_ms: 0, jitter_ms: 0, seed: 15_015 };
        let st = NetLobbyState::new("LOOP", "Loop", 2, 1, 2, "Host", 1);
        let mut host = NetLobbyHost::bind_udp_with("127.0.0.1:0", st, netem).unwrap();
        let addr = host.local_addr.to_string();
        let mut a = NetLobbyClient::connect_udp(&addr, "Alice");
        pump(&mut host, &mut [&mut a], |h, cs| {
            h.state.peers.len() == 2 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 2))
        });
        a.set_ready(true);
        pump(&mut host, &mut [&mut a], |h, _| h.state.start_check().is_ok());
        host.begin_start().unwrap();
        let t0 = Instant::now();
        let launch = loop {
            assert!(t0.elapsed() < Duration::from_secs(30));
            match host.poll() {
                HostPoll::Launch(l) => break l,
                HostPoll::Failed(e) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        let (_hs_host, mut t_host) = launch.into_transport(&starts(2), &[]).unwrap();
        let mut t_client = loop {
            assert!(t0.elapsed() < Duration::from_secs(30));
            match a.poll() {
                ClientPoll::Launch(_, t) => break *t,
                ClientPoll::Closed(e) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        let worker = std::thread::spawn(move || {
            for turn in 0..4u64 {
                t_client.exchange(TurnPacket { turn, hash: 7, commands: vec![], controls: vec![] }).unwrap();
            }
        });
        for turn in 0..4u64 {
            let hb = t_host.exchange(TurnPacket { turn, hash: 7, commands: vec![], controls: vec![] }).unwrap();
            assert_eq!(hb.hashes.len(), 2, "turn {turn}");
        }
        worker.join().unwrap();
    }

    /// SEB-15: `farust join --udp` against a UDP menu lobby (the `from_udp` greeting path).
    #[test]
    fn cli_join_udp_auto_joins_a_udp_menu_lobby() {
        let st = NetLobbyState::new("LOOP", "Loop", 2, 1, 2, "Host", 1);
        let mut host = NetLobbyHost::bind_udp("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let cli = std::thread::spawn(move || {
            LockstepClient::connect_udp(&addr, NetemConfig::default(), Duration::from_secs(10)).map(|(_, hs)| hs)
        });
        let t0 = Instant::now();
        while host.state.start_check().is_err() {
            assert!(t0.elapsed() < Duration::from_secs(10));
            host.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        host.begin_start().unwrap();
        let launch = loop {
            assert!(t0.elapsed() < Duration::from_secs(10));
            if let HostPoll::Launch(l) = host.poll() {
                break l;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let (hs, _t) = launch.into_transport(&starts(2), &[]).unwrap();
        let cli_hs = cli.join().unwrap().unwrap();
        assert_eq!(cli_hs.assigned_army, 1);
        assert_eq!(cli_hs.setups, hs.setups);
    }

    impl ClientPoll {
        fn is_live(&self) -> bool {
            matches!(self, ClientPoll::Idle | ClientPoll::Changed)
        }
    }

    #[test]
    fn invite_code_lobby_direct_and_relayed_lockstep_match() {
        use crate::net::{LockstepCore, NetHandle, Reconnect, run_headless, run_headless_with};
        use crate::pathfinding::PathGrid;
        use crate::sim::SCALE;
        use crate::skirmish::Skirmish;
        use crate::skirmish::tests::test_catalog;

        let rv = crate::rendezvous::RendezvousServer::bind("127.0.0.1:0").unwrap();
        let rv_addr = rv.local_addr().to_string();

        for (force_relay, seed) in [(false, 5150u64), (true, 6161u64)] {
            let mut st = NetLobbyState::new("LOOP", "Loop", 4, seed, 3, "Host", 0);
            // Map all 4 slots onto FACTION_TABLE indices < 2 (0=uef, 2=cybran) for test_catalog().
            st.slots[1].faction = 2;
            st.slots[2].faction = 0;
            st.slots[3].faction = 2;
            let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
            let code = host.register_invite(&rv_addr, Duration::from_secs(2)).unwrap();

            let opts = ClientOptions { direct: !force_relay, ..ClientOptions::default() };
            let mut a = NetLobbyClient::connect_code_with(&rv_addr, &code, force_relay, "Alice", opts.clone());
            let mut b = NetLobbyClient::connect_code_with(&rv_addr, &code, force_relay, "Bob", opts);
            pump(&mut host, &mut [&mut a, &mut b], |h, cs| {
                h.state.peers.len() == 3 && cs.iter().all(|c| c.state.as_ref().is_some_and(|s| s.peers.len() == 3))
            });
            assert_eq!(a.via_relay, Some(force_relay));
            assert_eq!(b.via_relay, Some(force_relay));
            let aid = a.peer_id.unwrap();
            assert_eq!(host.peer_is_relayed(aid), Some(force_relay));

            a.set_ready(true);
            b.set_ready(true);
            pump(&mut host, &mut [&mut a, &mut b], |h, _| h.state.start_check().is_ok());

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
            let _ = a.poll();
            let _ = b.poll();
            let map_starts = vec![
                ("ARMY_1".into(), (60 * SCALE, 60 * SCALE)),
                ("ARMY_2".into(), (190 * SCALE, 190 * SCALE)),
                ("ARMY_3".into(), (60 * SCALE, 190 * SCALE)),
                ("ARMY_4".into(), (190 * SCALE, 60 * SCALE)),
            ];
            let (hs_host, mut t_host) = launch.into_transport(&map_starts, &[]).unwrap();
            let mut clients = Vec::new();
            for c in [&mut a, &mut b] {
                let t0 = Instant::now();
                loop {
                    assert!(t0.elapsed() < Duration::from_secs(10));
                    match c.poll() {
                        ClientPoll::Launch(hs, t) => {
                            clients.push((hs, *t));
                            break;
                        }
                        ClientPoll::Closed(e) => panic!("{e}"),
                        _ => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            }
            // Phase 64: the code stays registered for the match's lifetime (rejoins).
            let lookup_after = crate::rendezvous::connect_via_code(&rv_addr, &code, false, Duration::from_millis(500));
            assert!(lookup_after.is_ok(), "the invite code must resolve during the match");
            drop(lookup_after);

            let make_world = |hs: &Handshake| {
                let grid = PathGrid::new(64, 64, 4 * SCALE);
                let mass = vec![(40 * SCALE, 40 * SCALE), (210 * SCALE, 210 * SCALE)];
                Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, &hs.setups, hs.seed).unwrap()
            };

            // Phase 64: army 2 drops at tick 30 and rejoins through the invite code (direct /
            // relayed like its first connection); the menu-lobby host held the turn for it.
            t_host.enable_rejoin(None, &hs_host, Duration::from_secs(20)).unwrap();
            let workers: Vec<_> = clients
                .into_iter()
                .map(|(hs, mut t)| {
                    let target = Reconnect::Code {
                        rendezvous: rv_addr.clone(),
                        code: code.clone(),
                        relay: force_relay,
                        udp: false,
                        netem: Default::default(),
                    };
                    std::thread::spawn(move || {
                        let mut w = make_world(&hs);
                        let mut core = LockstepCore::from_handshake(&w, &hs);
                        if hs.assigned_army != 2 {
                            return run_headless(&mut t, &mut core, &mut w, 60).unwrap();
                        }
                        run_headless_with(&mut t, &mut core, &mut w, 60, &mut |_, w| w.tick() < 30).unwrap();
                        drop(t);
                        let (mut t, hs) =
                            LockstepClient::connect_rejoin_via_retry(&target, 2, Duration::from_secs(30)).unwrap();
                        assert_eq!(hs.join_turn, 12, "turn 10 + input delay 2: the turn the host waits for");
                        let mut w = make_world(&hs);
                        let mut core = LockstepCore::from_handshake(&w, &hs);
                        run_headless(&mut t, &mut core, &mut w, 60).unwrap()
                    })
                })
                .collect();
            let mut w_host = make_world(&hs_host);
            let mut core_host = LockstepCore::from_handshake(&w_host, &hs_host);
            let h_host = run_headless(&mut t_host, &mut core_host, &mut w_host, 60).unwrap();
            let _ = NetHandle::start;
            for w in workers {
                assert_eq!(w.join().unwrap(), h_host, "relay={force_relay} lockstep hash mismatch");
            }
        }
    }

    // ---- Phase 85: Lobby II ---------------------------------------------------

    const SYNC_MOD_INFO: &str = "name = 'Lobby Heavy Tank'\nuid = 'lobby-heavy-tank-v1'\nversion = 1\nauthor = 'Test'\ndescription = 'Boosts UEL0201'\n";
    const SYNC_MOD_BP: &str = "UnitBlueprint { Merge = true, Defense = { MaxHealth = 500 }, Weapon = { { Damage = 85, MaxRadius = 32, RateOfFire = 2.0, MuzzleVelocity = 48, DamageRadius = 2.5 } } }";
    const BASE_TANK_BP: &str = r#"UnitBlueprint {
        Description = 'Light Tank',
        Categories = {'UEF','MOBILE','LAND','TECH1','DIRECTFIRE'},
        Defense = { MaxHealth = 250 },
        Economy = { BuildCostMass = 50, BuildCostEnergy = 250, BuildTime = 200 },
        Intel = { VisionRadius = 20 },
        Physics = { MaxSpeed = 3.5, MotionType = 'RULEUMT_Land' },
        Weapon = { { Label = 'Gun', Damage = 15, MaxRadius = 18, RateOfFire = 0.5, MuzzleVelocity = 25 } },
    }"#;

    fn sync_mod() -> Mod {
        Mod::from_memory(
            SYNC_MOD_INFO,
            vec![("units/UEL0201/UEL0201_unit.bp".into(), SYNC_MOD_BP.into())],
            "lobby-heavy",
        )
    }

    /// The Phase 51 mod-sync test world: UEL0201 from a base blueprint with `mods` applied; army
    /// 0's tank attacks a unit of the first army on another team.
    fn modded_world(hs: &Handshake, mods: &[Mod]) -> crate::skirmish::Skirmish {
        use crate::pathfinding::PathGrid;
        use crate::sim::SCALE;
        use crate::skirmish::{Command, Role, Skirmish, UnitType};
        let mut cat = crate::skirmish::tests::test_catalog();
        let mut roots = std::collections::BTreeMap::new();
        roots.insert("UEL0201".to_string(), crate::blueprint::parse_blueprint(BASE_TANK_BP).unwrap());
        crate::mods::apply(&mut roots, mods).unwrap();
        cat.types.insert("UEL0201".into(), UnitType::from_blueprint("UEL0201", Role::Mobile, &roots["UEL0201"]));
        cat.mods = mods.iter().map(Mod::identity).collect();
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let mut w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &hs.setups, hs.seed).unwrap();
        let enemy = hs.setups.iter().position(|s| s.team != hs.setups[0].team).unwrap() as ArmyId;
        let u0 = w.spawn_unit(0, "UEL0201", (100 * SCALE, 100 * SCALE)).unwrap();
        let u1 = w.spawn_unit(enemy, "RT", (124 * SCALE, 100 * SCALE)).unwrap();
        w.issue(0, Command::Attack { units: vec![u0], target: u1, queue: false });
        w.issue(enemy, Command::Attack { units: vec![u1], target: u0, queue: false });
        w
    }

    fn six_starts() -> Vec<(String, (i64, i64))> {
        use crate::sim::SCALE;
        let spots = [(45, 45), (205, 205), (205, 45), (45, 205), (125, 30), (125, 220)];
        spots.iter().enumerate().map(|(i, &(x, y))| (format!("ARMY_{}", i + 1), (x * SCALE, y * SCALE))).collect()
    }

    fn wait_launch(c: &mut NetLobbyClient) -> (Handshake, LockstepClient) {
        let t0 = Instant::now();
        loop {
            assert!(t0.elapsed() < Duration::from_secs(15), "client never launched");
            match c.poll() {
                ClientPoll::Launch(hs, t) => return (hs, *t),
                ClientPoll::Closed(e) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Phase 85 exit: six players with known ladder ratings meet in a public invite-code lobby
    /// (found through the lobby browser), vote a map and a mod in, the host balances the teams by
    /// rating (the optimal split) and starts; the voted mod is synced to every client that lacks
    /// it, and all six peers play the match on one hash (which the mod changes).
    #[test]
    fn six_player_lobby_balanced_by_rating_votes_a_mod_and_plays_synced() {
        use crate::lobby_ii::{LobbyFilter, balance_two_teams, team_rating_sums};
        use crate::net::{LockstepCore, run_headless};

        let (rv, dir) = crate::rendezvous::test_server("lobby2", |_| {});
        let rv_addr = rv.local_addr().to_string();
        // Known ratings (mu in milli-points): five 2v2 ladder entries, Fir only rated in 1v1.
        let ratings = [("Ash", 2000), ("Birch", 1100), ("Cedar", 1800), ("Dune", 1200), ("Elm", 1500), ("Fir", 1300)];
        let mut store = String::from("FARRT1\n");
        for (n, mu) in ratings {
            let mode = if n == "Fir" { "1v1" } else { "2v2" };
            store.push_str(&format!("r {mode} {n} {} 120000 12 6 6 0\n", mu * 1000));
        }
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ratings.farust-ratings"), store).unwrap();
        let rating = |name: &str| ratings.iter().find(|(n, _)| *n == name).unwrap().1 as i64;

        let mut st = NetLobbyState::new("LOOP", "Loop", 6, 8585, 6, "Ash", 0);
        st.mods.clear();
        for (i, slot) in st.slots.iter_mut().enumerate() {
            slot.faction = if i % 2 == 0 { 0 } else { 2 }; // test catalog: uef + cybran
        }
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let code = host.register_invite(&rv_addr, Duration::from_secs(2)).unwrap();
        host.set_public(true).unwrap();
        host.set_mod_pool(vec![sync_mod()]);
        host.fetch_ratings(&rv_addr);

        // Five clients: Birch already has the mod installed, the others must download it.
        let tmp = std::env::temp_dir().join(format!("farust_lobby2_exit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let names = ["Birch", "Cedar", "Dune", "Elm", "Fir"];
        let mut clients: Vec<NetLobbyClient> = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let opts = ClientOptions {
                    password: String::new(),
                    install: 0x5100 + i as u64,
                    mod_sync: Some(LobbyModSync {
                        local: if *n == "Birch" { vec![sync_mod()] } else { Vec::new() },
                        cache_dir: tmp.join(n),
                        search_mods_dir: false,
                    }),
                    map_sync: None,
                    direct: false,
                };
                NetLobbyClient::connect_code_with(&rv_addr, &code, false, n, opts)
            })
            .collect();
        let pumped = |host: &mut NetLobbyHost,
                      clients: &mut Vec<NetLobbyClient>,
                      what: &str,
                      done: &dyn Fn(&NetLobbyHost, &[NetLobbyClient]) -> bool| {
            let t0 = Instant::now();
            while !done(host, clients) {
                assert!(t0.elapsed() < Duration::from_secs(15), "timed out waiting for: {what}");
                assert!(matches!(host.poll(), HostPoll::Idle | HostPoll::Changed));
                for c in clients.iter_mut() {
                    assert!(c.poll().is_live(), "a client left");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let synced = |h: &NetLobbyHost, cs: &[NetLobbyClient]| cs.iter().all(|c| c.state.as_ref() == Some(&h.state));
        pumped(&mut host, &mut clients, "six seated players with ratings", &|h, cs| {
            h.state.peers.len() == 6 && h.state.peers.iter().all(|p| p.rating.is_some()) && synced(h, cs)
        });
        for p in &host.state.peers {
            assert_eq!(p.rating, Some(rating(&p.name) as i32), "{} rating from the ladder", p.name);
        }

        // The lobby browser lists it (filters: map, free slots, rating range, no password).
        let filter = LobbyFilter {
            map: "loop".into(),
            rating_min: Some(1400),
            rating_max: Some(1600),
            password: crate::lobby_ii::Want::No,
            ..Default::default()
        };
        let t0 = Instant::now();
        let listed = loop {
            let l = crate::rendezvous::query_lobbies(&rv_addr, &filter, 10).unwrap();
            // Ratings arrive asynchronously; wait until the listing carries all six of them.
            let want_avg = (2000 + 1100 + 1800 + 1200 + 1500 + 1300) / 6;
            if l.first().is_some_and(|l| l.players == 6 && l.rating_avg == want_avg) {
                break l[0].clone();
            }
            assert!(t0.elapsed() < Duration::from_secs(10), "lobby never listed: {l:?}");
            let _ = host.poll();
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!((listed.code.as_str(), listed.host_name.as_str(), listed.free), (code.as_str(), "Ash", 0));
        assert_eq!(listed.rating_avg, (2000 + 1100 + 1800 + 1200 + 1500 + 1300) / 6);
        assert!(
            crate::rendezvous::query_lobbies(&rv_addr, &LobbyFilter { min_free: 1, ..Default::default() }, 10)
                .unwrap()
                .is_empty(),
            "a full lobby is filtered out by free slots"
        );

        // Map vote: 3 vs 3 is a tie the host's vote decides (stays), a fourth vote switches.
        let resolve = |id: &str| (id == "LOOP2").then(|| ("Loop Two".to_string(), 6));
        host.vote_map("LOOP");
        for c in clients.iter_mut() {
            let me = c.me().unwrap().name.clone();
            c.vote_map(if ["Birch", "Cedar", "Dune"].contains(&me.as_str()) { "LOOP2" } else { "LOOP" });
        }
        pumped(&mut host, &mut clients, "map votes", &|h, cs| {
            h.state.peers.iter().all(|p| !p.map_vote.is_empty()) && synced(h, cs)
        });
        assert_eq!(host.apply_votes(resolve), (None, false), "a tie goes to the host's map, no mod votes yet");
        assert_eq!(host.state.map_id, "LOOP");
        // Mod vote: three of six approve (exact half, the host votes no) -> stays off.
        let uid = sync_mod().uid.clone();
        for c in clients.iter_mut() {
            let me = c.me().unwrap().name.clone();
            if ["Birch", "Cedar", "Dune"].contains(&me.as_str()) {
                c.vote_mods(std::slice::from_ref(&uid));
            }
            if me == "Fir" {
                c.vote_map("LOOP2");
            }
        }
        pumped(&mut host, &mut clients, "mod votes", &|h, cs| {
            h.state.mod_vote_tally() == vec![(3, false)] && synced(h, cs)
        });
        pumped(&mut host, &mut clients, "Fir's map vote", &|h, cs| {
            h.state.map_vote_winner() == Some(("LOOP2".into(), 4)) && synced(h, cs)
        });
        assert_eq!(host.apply_votes(resolve), (Some("LOOP2".into()), false));
        assert!(host.state.mods.is_empty(), "half the lobby is not a majority without the host");
        assert!(host.state.peers.iter().all(|p| p.map_vote.is_empty()), "map votes reset after a switch");
        // A fourth yes passes it.
        for c in clients.iter_mut() {
            if c.me().unwrap().name == "Elm" {
                c.vote_mods(std::slice::from_ref(&uid));
            }
        }
        pumped(&mut host, &mut clients, "the fourth mod vote", &|h, cs| {
            h.state.mod_vote_tally() == vec![(4, true)] && synced(h, cs)
        });
        assert_eq!(host.apply_votes(resolve), (None, true));
        assert_eq!(host.state.mods, vec![sync_mod().identity()]);
        assert_eq!((host.state.map_id.as_str(), host.state.slots.len()), ("LOOP2", 6), "nobody evicted");

        // Balance by rating: the exhaustive optimum (gap 100 for these six), deterministic.
        let slot_ratings: Vec<i64> = crate::lobby_ii::army_ratings(&host.state).iter().map(|(_, r)| *r).collect();
        assert_eq!(slot_ratings.len(), 6);
        let best = balance_two_teams(&slot_ratings).unwrap();
        let b = host.balance_teams().unwrap();
        assert_eq!(b, best);
        assert_eq!(b.gap(), 100);
        assert_eq!(host.balance_teams().unwrap(), b, "balancing again changes nothing");
        let sums = team_rating_sums(&host.state);
        assert_eq!(sums.iter().map(|(_, s, n)| (*s, *n)).collect::<Vec<_>>(), vec![(b.sums[0], 3), (b.sums[1], 3)]);
        assert_eq!(crate::lobby_ii::mode_label(&host.state), "3v3");

        for c in clients.iter_mut() {
            c.set_ready(true);
        }
        pumped(&mut host, &mut clients, "everyone ready", &|h, cs| h.state.start_check().is_ok() && synced(h, cs));
        for c in &clients {
            assert_eq!(team_rating_sums(c.state.as_ref().unwrap()), sums, "every client shows the team ratings");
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
        assert_eq!(launch.mods.iter().map(Mod::identity).collect::<Vec<_>>(), vec![sync_mod().identity()]);
        let host_mods = launch.mods.clone();
        // Handshakes (with mod sync) are sent per peer, so the clients must read concurrently.
        let starts = six_starts();
        let host_t = std::thread::spawn(move || launch.into_transport(&starts, &[]).unwrap());
        let mut peers = Vec::new();
        for c in clients.iter_mut() {
            let (hs, t) = wait_launch(c);
            assert_eq!(c.synced_mods.iter().map(Mod::identity).collect::<Vec<_>>(), vec![sync_mod().identity()]);
            peers.push((c.me().map(|p| p.name.clone()), hs, t, c.synced_mods.clone()));
        }
        let (hs_host, mut t_host) = host_t.join().unwrap();
        assert_eq!(hs_host.map_id, "LOOP2");
        assert_eq!(hs_host.player_count, 6);
        assert_eq!(hs_host.mods, vec![sync_mod().identity()]);
        // Teams in the handshake follow the balance.
        let team_sum = |t: u8| -> i64 {
            hs_host.setups.iter().zip(&slot_ratings).filter(|(s, _)| s.team == t).map(|(_, r)| *r).sum()
        };
        assert_eq!((team_sum(0), team_sum(1)), (b.sums[0], b.sums[1]));
        // Birch had the mod: nothing downloaded; everyone else got it in their cache.
        for n in names {
            let cached = std::fs::read_dir(tmp.join(n)).map(|d| d.count()).unwrap_or(0);
            assert_eq!(cached > 0, n != "Birch", "{n}: mod cache");
        }

        const TICKS: u64 = 200;
        let workers: Vec<_> = peers
            .into_iter()
            .map(|(_, hs, mut t, mods)| {
                std::thread::spawn(move || {
                    let mut w = modded_world(&hs, &mods);
                    let mut core = LockstepCore::from_handshake(&w, &hs);
                    run_headless(&mut t, &mut core, &mut w, TICKS).unwrap()
                })
            })
            .collect();
        let mut w = modded_world(&hs_host, &host_mods);
        let mut core = LockstepCore::from_handshake(&w, &hs_host);
        let h = run_headless(&mut t_host, &mut core, &mut w, TICKS).unwrap();
        for wk in workers {
            assert_eq!(wk.join().unwrap(), h, "all six peers agree on the final hash");
        }
        let mut stock = modded_world(&hs_host, &[]);
        stock.run(TICKS);
        assert_ne!(stock.state_hash(), h, "the voted mod changes the match");
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn wait_closed(c: &mut NetLobbyClient) -> String {
        let t0 = Instant::now();
        loop {
            assert!(t0.elapsed() < Duration::from_secs(10), "client was never refused");
            match c.poll() {
                ClientPoll::Closed(e) => return e,
                ClientPoll::Launch(..) => panic!("unexpected launch"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Phase 85: kick vs persistent ban (by name and by install id, across a host restart),
    /// lobby password, host chat moderation (mute + flood guard).
    /// #57: a ban that cannot be saved still removes the peer, and the host gets the error.
    #[test]
    fn unsaved_ban_still_removes_the_peer() {
        let dir = std::env::temp_dir().join(format!("farust_lobby2_unsaved_ban_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bans = dir.join("bans.txt");
        let st = NetLobbyState::new("LOOP", "Loop", 4, 1, 4, "Host", 0);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        host.set_ban_list(crate::lobby_ii::BanList::load(&bans).unwrap());
        std::fs::create_dir_all(&bans).unwrap(); // a folder in the file's place: saving fails
        let mut g = NetLobbyClient::connect(&host.local_addr.to_string(), "Griefer");
        pump(&mut host, &mut [&mut g], |h, cs| h.state.peers.len() == 2 && cs[0].peer_id.is_some());
        assert!(host.ban(g.peer_id.unwrap()).is_err());
        assert_eq!(host.state.peers.len(), 1);
        assert!(wait_closed(&mut g).contains("banned"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bans_persist_passwords_gate_and_host_mutes_chat() {
        let dir = std::env::temp_dir().join(format!("farust_lobby2_bans_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bans = dir.join("bans.txt");
        let opts = |install: u64, pw: &str| ClientOptions {
            password: pw.into(),
            install,
            mod_sync: None,
            map_sync: None,
            direct: false,
        };
        let st = NetLobbyState::new("LOOP", "Loop", 4, 1, 4, "Host", 0);
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st.clone()).unwrap();
        host.set_ban_list(crate::lobby_ii::BanList::load(&bans).unwrap());
        let addr = host.local_addr.to_string();
        let mut g = NetLobbyClient::connect_with(&addr, "Griefer", opts(0xbad, ""));
        let mut n = NetLobbyClient::connect_with(&addr, "Nice", opts(0x900d, ""));
        pump(&mut host, &mut [&mut g, &mut n], |h, cs| {
            h.state.peers.len() == 3 && cs.iter().all(|c| c.state.as_ref() == Some(&h.state))
        });
        // Kick: gone, but may come back.
        let gid = g.peer_id.unwrap();
        host.kick(gid);
        assert!(wait_closed(&mut g).contains("kicked"));
        let mut g = NetLobbyClient::connect_with(&addr, "Griefer", opts(0xbad, ""));
        pump(&mut host, &mut [&mut g, &mut n], |h, _| h.state.peers.len() == 3);
        let gid = loop {
            if let Some(id) = g.peer_id {
                break id;
            }
            assert!(g.poll().is_live());
        };

        // Host moderation: a muted peer's chat reaches nobody; the flood guard drops line 6+.
        host.silence(gid, true);
        pump(&mut host, &mut [&mut g, &mut n], |h, cs| cs.iter().all(|c| c.state.as_ref() == Some(&h.state)));
        assert!(n.state.as_ref().unwrap().peer(gid).unwrap().silenced, "everyone sees the mute");
        g.send_chat("buy gold");
        pump(&mut host, &mut [&mut g, &mut n], |_, cs| cs[0].chat.iter().any(|l| l.text.contains("muted by the host")));
        for i in 0..7 {
            n.send_chat(&format!("line {i}"));
        }
        pump(&mut host, &mut [&mut g, &mut n], |_, cs| cs[1].chat.iter().any(|l| l.text.contains("Slow down")));
        assert!(!n.chat.iter().any(|l| l.text == "buy gold") && !host.chat.iter().any(|l| l.text == "buy gold"));
        let delivered = host.chat.iter().filter(|l| l.from == "Nice").count();
        assert_eq!(delivered, 5, "five lines per five seconds");
        host.silence(gid, false);
        g.send_chat("sorry");
        pump(&mut host, &mut [&mut g, &mut n], |_, cs| cs[1].chat.iter().any(|l| l.text == "sorry"));

        // Ban: persisted with name + install id + host-observed IP.
        host.ban(gid).unwrap();
        assert!(wait_closed(&mut g).contains("banned"));
        let saved = crate::lobby_ii::BanList::load(&bans).unwrap();
        assert_eq!(saved.entries.len(), 1);
        assert_eq!((saved.entries[0].name.as_str(), saved.entries[0].install), ("Griefer", 0xbad));
        assert_eq!(saved.entries[0].ip, Some("127.0.0.1".parse().unwrap()));
        // Same name, other install -> refused; other name, same install -> refused;
        // fresh name and install from the same address -> refused by IP (SEB-42: a new
        // key file alone no longer evades the ban).
        for (name, install) in [("Griefer", 1), ("Innocent", 0xbad), ("Mallory", 0x1234)] {
            let mut c = NetLobbyClient::connect_with(&addr, name, opts(install, ""));
            let t0 = Instant::now();
            let why = loop {
                assert!(t0.elapsed() < Duration::from_secs(10));
                let _ = host.poll();
                match c.poll() {
                    ClientPoll::Closed(e) => break e,
                    ClientPoll::Launch(..) => panic!(),
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
            };
            assert!(why.contains("banned"), "{name}: {why}");
        }
        drop(n);
        drop(host);

        // A new host (restart) loads the list; unban lets the name back in. Passwords gate.
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        host.set_ban_list(crate::lobby_ii::BanList::load(&bans).unwrap());
        host.set_password(Some("hunter2"));
        assert!(host.state.password && host.listing().has_password);
        let addr = host.local_addr.to_string();
        let try_join = |host: &mut NetLobbyHost, name: &str, install: u64, pw: &str| -> Result<(), String> {
            let mut c = NetLobbyClient::connect_with(&addr, name, opts(install, pw));
            let t0 = Instant::now();
            loop {
                assert!(t0.elapsed() < Duration::from_secs(10));
                let _ = host.poll();
                match c.poll() {
                    ClientPoll::Closed(e) => return Err(e),
                    ClientPoll::Launch(..) => panic!(),
                    _ if c.state.as_ref().is_some_and(|s| s.peers.iter().any(|p| p.name == name)) => {
                        c.leave();
                        return Ok(());
                    }
                    _ => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        };
        assert!(try_join(&mut host, "Griefer", 0xbad, "hunter2").unwrap_err().contains("banned"));
        assert!(try_join(&mut host, "Friend", 7, "wrong").unwrap_err().contains("password"));
        // SEB-42: the whole loopback interface shares one address, so Friend is refused
        // by IP too until the unban (on the internet this is one player's address, or
        // one NAT's — the documented bluntness of the IP match).
        assert!(try_join(&mut host, "Friend", 7, "hunter2").unwrap_err().contains("banned"));
        assert!(host.unban("griefer").unwrap());
        assert!(crate::lobby_ii::BanList::load(&bans).unwrap().entries.is_empty());
        try_join(&mut host, "Friend", 7, "hunter2").unwrap();
        try_join(&mut host, "Griefer", 0xbad, "hunter2").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 88 exit: the host offers a map only it has (`PACK_88`) in the map vote; both
    /// clients vote it in. Kim has an identical copy, Pat has none — only a different map with
    /// the same id. Pat reports MISSING, the host STARTs, the handshake streams the map to Pat
    /// only (progress reported, hash verified, cached by hash), and all three peers simulate
    /// the match on the map Pat received with one hash every turn.
    #[test]
    fn client_without_the_host_map_receives_it_and_the_match_starts_synced() {
        use crate::map_pack::{MapSyncCfg, TempDir, hash_map_dir, write_test_map};
        use crate::skirmish::MapContext;
        let host_game = TempDir::new("exit_host");
        write_test_map(&host_game.0.join("maps"), "PACK_START", 0);
        let host_map_dir = write_test_map(&host_game.0.join("maps"), "PACK_88", 7);
        let kim_game = TempDir::new("exit_kim");
        write_test_map(&kim_game.0.join("maps"), "PACK_START", 0);
        write_test_map(&kim_game.0.join("maps"), "PACK_88", 7);
        let pat_game = TempDir::new("exit_pat");
        write_test_map(&pat_game.0.join("maps"), "PACK_START", 0);
        let pat_other = write_test_map(&pat_game.0.join("maps"), "PACK_88", 99);
        let caches = TempDir::new("exit_caches");
        let want = hash_map_dir(&host_map_dir).unwrap();
        assert_ne!(hash_map_dir(&pat_other).unwrap().hash, want.hash, "Pat's PACK_88 is another map");

        let identify = |game: &std::path::Path, id: &str| {
            let files = crate::scenario::find_map(game, id).unwrap();
            let d = hash_map_dir(&files.dir).unwrap();
            (d, files.dir)
        };
        let mut st = NetLobbyState::new("PACK_START", "Pack Test PACK_START", 4, 8888, 3, "Host", 0);
        st.mods.clear();
        let (d0, dir0) = identify(&host_game.0, "PACK_START");
        st.set_map_identity(d0.hash, d0.bytes, Some(dir0));
        st.map_pool = vec![PoolMap { id: "PACK_88".into(), name: "Pack Test PACK_88".into(), armies: 4 }];
        let mut host = NetLobbyHost::bind("127.0.0.1:0", st).unwrap();
        let addr = host.local_addr.to_string();
        let progress: crate::map_pack::SyncProgress = Default::default();
        let opts = |game: &TempDir, who: &str, progress: Option<crate::map_pack::SyncProgress>| ClientOptions {
            mod_sync: Some(crate::net::LobbyModSync {
                local: Vec::new(),
                cache_dir: caches.0.join(who).join("mods"),
                search_mods_dir: false,
            }),
            map_sync: Some(MapSyncCfg {
                game_dir: game.0.clone(),
                cache_dir: caches.0.join(who).join("maps"),
                progress,
            }),
            ..ClientOptions::default()
        };
        let mut kim = NetLobbyClient::connect_with(&addr, "Kim", opts(&kim_game, "kim", None));
        let mut pat = NetLobbyClient::connect_with(&addr, "Pat", opts(&pat_game, "pat", Some(progress.clone())));
        pump(&mut host, &mut [&mut kim, &mut pat], |h, cs| {
            h.state.peers.len() == 3
                && h.state.peers.iter().all(|p| p.map_state == PeerMapState::Have)
                && cs.iter().all(|c| c.map_local == Some(true))
        });
        assert_eq!(pat.state.as_ref().unwrap().map_pool[0].id, "PACK_88", "clients see the host's pool");

        // Both clients vote for the pool map; Pat does not have it.
        kim.vote_map("PACK_88");
        pat.vote_map("PACK_88");
        pump(&mut host, &mut [&mut kim, &mut pat], |h, _| {
            h.state.map_vote_winner().is_some_and(|(id, n)| id == "PACK_88" && n == 2)
        });
        let (map, _) = host.apply_votes(|id| (id == "PACK_88").then(|| ("Pack Test PACK_88".to_string(), 4)));
        assert_eq!(map.as_deref(), Some("PACK_88"));
        assert_eq!(host.state.map_hash, 0, "a switched map is unidentified until the host hashes it");
        let (d, dir) = identify(&host_game.0, "PACK_88");
        host.edit(|s| {
            s.set_map_identity(d.hash, d.bytes, Some(dir));
            Vec::new()
        });
        let (kim_id, pat_id) = (kim.peer_id.unwrap(), pat.peer_id.unwrap());
        pump(&mut host, &mut [&mut kim, &mut pat], |h, _| {
            h.state.peer(kim_id).is_some_and(|p| p.map_state == PeerMapState::Have)
                && h.state.peer(pat_id).is_some_and(|p| p.map_state == PeerMapState::Missing)
        });
        assert_eq!(pat.map_local, Some(false));
        assert_eq!(kim.map_local, Some(true));
        assert_eq!(host.state.peers_missing_map(), vec!["Pat".to_string()]);
        assert_eq!(host.state.map_bytes, want.bytes);
        // Pat's lobby view shows the same: Pat downloads at START.
        pump(&mut host, &mut [&mut kim, &mut pat], |h, cs| {
            cs.iter().all(|c| {
                c.state.as_ref()
                    == Some(&{
                        let mut v = h.state.clone();
                        v.map_dir = None;
                        v
                    })
            })
        });

        // The test catalog has two factions (UEF and Cybran).
        kim.set_faction(2);
        pat.set_faction(0);
        kim.set_ready(true);
        pat.set_ready(true);
        pump(&mut host, &mut [&mut kim, &mut pat], |h, _| {
            h.state.start_check().is_ok()
                && h.state
                    .slots
                    .iter()
                    .filter(|s| matches!(s.kind, NetSlotKind::Peer(_)))
                    .all(|s| s.faction == 0 || s.faction == 2)
        });
        host.begin_start().unwrap();
        let t0 = Instant::now();
        let launch = loop {
            assert!(t0.elapsed() < Duration::from_secs(15));
            match host.poll() {
                HostPoll::Launch(l) => break l,
                HostPoll::Failed(e) => panic!("{e}"),
                _ => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        let host_files = crate::scenario::find_map(&host_game.0, "PACK_88").unwrap();
        let map_host = MapContext::load_files(&host_game.0, &host_files).unwrap();
        // SEB-45: one host-side progress slot per peer id.
        let host_slots: Vec<(u8, crate::map_pack::HostSyncProgress)> =
            launch.state.peers.iter().map(|p| (p.id, Arc::new(Mutex::new(None)))).collect();
        let id_of = |name: &str| launch.state.peers.iter().find(|p| p.name == name).unwrap().id;
        let (pat_id, kim_id) = (id_of("Pat"), id_of("Kim"));
        let (hs_host, mut t_host) = launch.into_transport(&map_host.starts, &host_slots).unwrap();
        assert_eq!((hs_host.map_id.as_str(), hs_host.map_hash), ("PACK_88", want.hash));
        let (hs_kim, t_kim) = wait_launch(&mut kim);
        let (hs_pat, t_pat) = wait_launch(&mut pat);
        // SEB-45: the host reported Pat's map send (Kim needed nothing, so no slot write).
        let slot_of = |id| host_slots.iter().find(|(a, _)| *a == id).unwrap().1.lock().unwrap().clone();
        let pat_send = slot_of(pat_id).expect("Pat's send reported");
        assert_eq!(pat_send.what, "map PACK_88");
        assert_eq!(pat_send.finished, Some(Ok(())));
        assert!(pat_send.done == pat_send.total && pat_send.total > 0, "{pat_send:?}");
        assert!(pat_send.label("Pat").contains("MAP PACK_88 SENT TO PAT"), "{}", pat_send.label("Pat"));
        assert_eq!(slot_of(kim_id), None);

        // Pat received the host's folder into the hash-keyed cache; Kim used her own copy.
        let pat_dir = hs_pat.map_dir.clone().unwrap();
        assert_eq!(pat_dir, caches.0.join("pat").join("maps").join(format!("{:016x}", want.hash)).join("PACK_88"));
        assert_eq!(hash_map_dir(&pat_dir).unwrap(), want);
        assert_eq!(hs_kim.map_dir.as_deref(), Some(kim_game.0.join("maps").join("PACK_88").as_path()));
        assert!(!caches.0.join("kim").join("maps").exists(), "nothing downloaded for Kim");
        let t = progress.lock().unwrap().clone().unwrap();
        assert_eq!(t.finished, Some(Ok(())));
        assert!(t.total > want.bytes && t.done == t.total, "{t:?}");
        assert!(t.label().contains("HASH VERIFIED"), "{}", t.label());
        assert!(hash_map_dir(&pat_other).unwrap().hash != want.hash, "Pat's own map is untouched");

        // Every peer builds the world from the map it has, and they stay in sync.
        let ticks = 240;
        let mut peers = Vec::new();
        for (hs, game, t) in [(hs_kim, kim_game.0.clone(), t_kim), (hs_pat, pat_game.0.clone(), t_pat)] {
            let mut t = t;
            peers.push(std::thread::spawn(move || {
                let map = MapContext::load_for_handshake(&game, &hs).unwrap();
                let mut w =
                    crate::net::world_from_handshake(crate::skirmish::tests::test_catalog(), &map, &hs).unwrap();
                let mut core = crate::net::LockstepCore::from_handshake(&w, &hs);
                let h = crate::net::run_headless(&mut t, &mut core, &mut w, ticks).unwrap();
                (h, map.starts.clone(), map.mass_points.clone())
            }));
        }
        let mut w =
            crate::net::world_from_handshake(crate::skirmish::tests::test_catalog(), &map_host, &hs_host).unwrap();
        let mut core = crate::net::LockstepCore::from_handshake(&w, &hs_host);
        let h = crate::net::run_headless(&mut t_host, &mut core, &mut w, ticks).unwrap();
        assert_eq!(w.tick(), ticks);
        for p in peers {
            let (hp, starts, mass) = p.join().unwrap();
            assert_eq!(hp, h, "{hp:016x} vs {h:016x}");
            assert_eq!((starts, mass), (map_host.starts.clone(), map_host.mass_points.clone()));
        }
    }
}
