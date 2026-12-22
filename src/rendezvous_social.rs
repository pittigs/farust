//! Phase 106: friends, parties and presence on the rendezvous server.
//!
//! A client that wants friends opens one long-lived **social session** (`SocialHello`) under
//! its ranked name, authenticated by the same per-install key that binds the name for the
//! Phase 83 queue. Friends are opt-in: a name only exists for friend requests after its owner
//! opted in (the first `SocialHello` with `opt_in`), and opting out deletes every stored line
//! that names it. Everything is keyed by the display name only.
//!
//! - **Friends** are mutual: `AddFriend(X)` sends a request, or accepts X's pending request.
//!   `RemoveFriend(X)` unfriends, declines or cancels. Stored on disk.
//! - **Presence** (menu / lobby / queue / playing / watching / appear offline) is set by the
//!   client, only shown to friends, and held in memory while the session is open.
//! - **Parties** (in memory, at most [`MAX_PARTY`] players): the leader invites an online friend
//!   by name, the friend accepts. The leader queues the party (`PartyQueue(2v2)`); every
//!   member's client then opens its own queue stream with `PartyQueueJoin`, and the matchmaker
//!   only matches the party when all members are queued, and always on one team.
//! - **Game invites without codes**: a lobby host invites a friend by name; the server looks up
//!   the host's registered invite code and hands it to the friend's client, which joins with it
//!   (the player never types or sees a code).
//!
//! Wire: message ids `60..=66` after Phase 87's (`1..=59` unchanged). The session carries its
//! own version ([`SOCIAL_VERSION`]) in `SocialHello`, ahead of a length-prefixed body, so a
//! server can always read the version and answer a client it does not speak with a clean
//! `SocialRefused { server_version, reason }` (the encoding of `SocialRefused` is frozen across
//! versions). A server that predates this phase answers id 60 with `unknown rendezvous
//! message`, which the client reports as "this rendezvous does not support friends".
//!
//! Stored fields (`social.farust-social`, `FARSO1`, next to the ratings): see
//! `docs/RENDEZVOUS-DATA.md`.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Condvar;
use std::sync::atomic::AtomicU32;

pub(super) const MSG_SOCIAL_HELLO: u8 = 60;
const MSG_SOCIAL_WELCOME: u8 = 61;
const MSG_SOCIAL_REFUSED: u8 = 62;
const MSG_SOCIAL_REQUEST: u8 = 63;
const MSG_SOCIAL_DONE: u8 = 64;
const MSG_SOCIAL_STATE: u8 = 65;
pub(super) const MSG_PARTY_QUEUE_JOIN: u8 = 66;

/// Version of the social session protocol (bumped on any change to messages 61, 63–66 or
/// the hello body; 60's version prefix and 62 never change).
pub const SOCIAL_VERSION: u16 = 1;
/// Most friends per player.
pub const MAX_FRIENDS: usize = 200;
/// Most pending friend requests a player may have open (sent or received).
pub const MAX_PENDING: usize = 50;
/// Largest party (a 2v2 team).
pub const MAX_PARTY: usize = 2;
/// Most game invites a player holds (oldest dropped).
const MAX_GAME_INVITES: usize = 20;
/// Party and game invites expire after this.
const INVITE_TTL: Duration = Duration::from_secs(10 * 60);
/// A session that sent nothing (not even a ping) for this long is closed.
const SESSION_IDLE: Duration = Duration::from_secs(60);
/// Client keepalive interval.
const CLIENT_PING: Duration = Duration::from_secs(10);
const STORE_FILE: &str = "social.farust-social";
const STORE_MAGIC: &str = "FARSO1";
/// Start of the error a friend request to an unknown or not-opted-in name gets (the same
/// text for both, so requests cannot probe which names exist).
pub const NOT_ACCEPTING: &str = "no player named";
/// Start of the refusal a session gets for a name that has not opted in to friends.
pub const NOT_OPTED_IN: &str = "not opted in to friends";

/// What a player is doing, as shown to their friends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash, PartialOrd, Ord)]
pub enum Presence {
    /// Not connected, or "appear offline".
    #[default]
    Offline,
    Menu,
    Lobby,
    Queue,
    Playing,
    Watching,
}

impl Presence {
    pub const ALL: [Presence; 6] = [Self::Offline, Self::Menu, Self::Lobby, Self::Queue, Self::Playing, Self::Watching];

    fn byte(self) -> u8 {
        Self::ALL.iter().position(|&p| p == self).unwrap_or(0) as u8
    }
    fn from_byte(b: u8) -> Result<Self, String> {
        Self::ALL.get(b as usize).copied().ok_or_else(|| format!("unknown presence {b}"))
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Menu => "in menu",
            Self::Lobby => "in lobby",
            Self::Queue => "in queue",
            Self::Playing => "playing",
            Self::Watching => "watching",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "offline" | "invisible" => Some(Self::Offline),
            "menu" | "online" => Some(Self::Menu),
            "lobby" => Some(Self::Lobby),
            "queue" => Some(Self::Queue),
            "playing" | "game" => Some(Self::Playing),
            "watching" | "watch" => Some(Self::Watching),
            _ => None,
        }
    }
    pub fn online(self) -> bool {
        self != Self::Offline
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Friend {
    pub name: String,
    pub presence: Presence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartyInfo {
    pub id: u64,
    pub leader: String,
    /// Leader first.
    pub members: Vec<String>,
    /// Set while the party is queued (every member's client then joins this queue).
    pub queue: Option<QueueMode>,
}

/// The server log line of an opt-out; `name` as the player typed it.
fn opted_out_line(name: &str) -> String {
    format!("social: {name} opted out of friends (stored lines deleted)")
}

/// A friend's invite into their lobby (the menu client joins with the code itself; the CLI prints it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameInvite {
    pub from: String,
    pub code: String,
    pub host_name: String,
    pub map_id: String,
    pub age_secs: u32,
}

/// Everything a session shows its player (pushed after every change that touches them).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SocialState {
    pub name: String,
    /// Online friends first, then by name.
    pub friends: Vec<Friend>,
    /// Friend requests received / sent, by name.
    pub incoming: Vec<String>,
    pub outgoing: Vec<String>,
    pub party: Option<PartyInfo>,
    /// Leaders whose party invite is open.
    pub party_invites: Vec<String>,
    pub game_invites: Vec<GameInvite>,
}

impl SocialState {
    pub fn friend(&self, name: &str) -> Option<&Friend> {
        self.friends.iter().find(|f| f.name.eq_ignore_ascii_case(name))
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_friend(&self, name: &str) -> bool {
        self.friend(name).is_some()
    }
}

/// One request inside a social session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SocialReq {
    SetPresence(Presence),
    /// Sends a friend request, or accepts the named player's pending request.
    AddFriend(String),
    /// Unfriends, declines a received request or cancels a sent one.
    RemoveFriend(String),
    /// Leader (or a player without a party): invite an online friend.
    PartyInvite(String),
    /// Accept / decline the party invite of this leader.
    PartyAccept(String),
    PartyDecline(String),
    PartyLeave,
    /// Leader: queue the whole party.
    PartyQueue(QueueMode),
    PartyUnqueue,
    /// Invite a friend into the lobby registered under `code` (this client's own lobby).
    GameInvite {
        to: String,
        code: String,
    },
    /// Drop a received game invite (after joining, or to ignore it).
    DismissInvite(String),
    /// Delete every stored line naming this player and close the session.
    OptOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SoMsg {
    /// Opens a session. `body` is version-specific ([`HelloBody`] for v1), so a server can
    /// always read `version` and refuse cleanly.
    Hello {
        version: u16,
        body: Vec<u8>,
    },
    Welcome {
        version: u16,
    },
    /// The session is refused or ended by the server (frozen encoding).
    Refused {
        server_version: u16,
        reason: String,
    },
    Request {
        seq: u32,
        req: SocialReq,
    },
    /// Answer to `Request { seq }` (empty error = done); the state it caused came first.
    Done {
        seq: u32,
        error: String,
    },
    State(SocialState),
    /// A queue stream like `QueueJoin`, for a member of a queued party.
    PartyQueueJoin {
        mode: QueueMode,
        name: String,
        key: u64,
        faction: u8,
        party: u64,
    },
}

/// The v1 hello body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HelloBody {
    pub(super) name: String,
    pub(super) key: u64,
    pub(super) presence: Presence,
    /// Opt in (records the name as accepting friends) if not opted in yet.
    pub(super) opt_in: bool,
}

impl HelloBody {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, &self.name);
        out.extend_from_slice(&self.key.to_le_bytes());
        out.extend([self.presence.byte(), self.opt_in as u8]);
        out
    }
    pub(super) fn decode(data: &[u8]) -> Result<Self, String> {
        let mut pos = 0;
        let b = Self {
            name: read_str(data, &mut pos)?,
            key: read_u64(data, &mut pos)?,
            presence: Presence::from_byte(read_u8(data, &mut pos)?)?,
            opt_in: read_u8(data, &mut pos)? != 0,
        };
        if pos != data.len() {
            return Err("trailing bytes in social hello".into());
        }
        Ok(b)
    }
}

// ---------------------------------------------------------------------------
// Codec
// ---------------------------------------------------------------------------

fn write_names(out: &mut Vec<u8>, names: &[String]) {
    let n = names.len().min(u16::MAX as usize);
    write_u16(out, n as u16);
    for s in &names[..n] {
        write_str(out, s);
    }
}

fn read_count(data: &[u8], pos: &mut usize, max: usize, what: &str) -> Result<usize, String> {
    let n = read_u16(data, pos)? as usize;
    if n > max {
        return Err(format!("{what} list of {n} entries (max {max})"));
    }
    Ok(n)
}

fn read_names(data: &[u8], pos: &mut usize, max: usize, what: &str) -> Result<Vec<String>, String> {
    let n = read_count(data, pos, max, what)?;
    (0..n).map(|_| read_str(data, pos)).collect()
}

fn write_mode(out: &mut Vec<u8>, m: Option<QueueMode>) {
    out.push(m.map_or(0, QueueMode::byte));
}

fn read_mode(data: &[u8], pos: &mut usize) -> Result<Option<QueueMode>, String> {
    match read_u8(data, pos)? {
        0 => Ok(None),
        b => QueueMode::from_byte(b).map(Some),
    }
}

fn write_state(out: &mut Vec<u8>, s: &SocialState) {
    write_str(out, &s.name);
    write_u16(out, s.friends.len().min(MAX_FRIENDS) as u16);
    for f in s.friends.iter().take(MAX_FRIENDS) {
        write_str(out, &f.name);
        out.push(f.presence.byte());
    }
    write_names(out, &s.incoming);
    write_names(out, &s.outgoing);
    match &s.party {
        Some(p) => {
            out.push(1);
            out.extend_from_slice(&p.id.to_le_bytes());
            write_str(out, &p.leader);
            write_names(out, &p.members);
            write_mode(out, p.queue);
        }
        None => out.push(0),
    }
    write_names(out, &s.party_invites);
    write_u16(out, s.game_invites.len().min(MAX_GAME_INVITES) as u16);
    for g in s.game_invites.iter().take(MAX_GAME_INVITES) {
        for v in [&g.from, &g.code, &g.host_name, &g.map_id] {
            write_str(out, v);
        }
        out.extend_from_slice(&g.age_secs.to_le_bytes());
    }
}

fn read_state(data: &[u8], pos: &mut usize) -> Result<SocialState, String> {
    let name = read_str(data, pos)?;
    let n = read_count(data, pos, MAX_FRIENDS, "friend")?;
    let friends = (0..n)
        .map(|_| Ok(Friend { name: read_str(data, pos)?, presence: Presence::from_byte(read_u8(data, pos)?)? }))
        .collect::<Result<Vec<_>, String>>()?;
    let incoming = read_names(data, pos, MAX_PENDING, "incoming request")?;
    let outgoing = read_names(data, pos, MAX_PENDING, "outgoing request")?;
    let party = match read_u8(data, pos)? {
        0 => None,
        _ => Some(PartyInfo {
            id: read_u64(data, pos)?,
            leader: read_str(data, pos)?,
            members: read_names(data, pos, MAX_PARTY, "party member")?,
            queue: read_mode(data, pos)?,
        }),
    };
    let party_invites = read_names(data, pos, MAX_FRIENDS, "party invite")?;
    let n = read_count(data, pos, MAX_GAME_INVITES, "game invite")?;
    let game_invites = (0..n)
        .map(|_| {
            Ok(GameInvite {
                from: read_str(data, pos)?,
                code: read_str(data, pos)?,
                host_name: read_str(data, pos)?,
                map_id: read_str(data, pos)?,
                age_secs: read_u32(data, pos)?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(SocialState { name, friends, incoming, outgoing, party, party_invites, game_invites })
}

fn write_req(out: &mut Vec<u8>, r: &SocialReq) {
    match r {
        SocialReq::SetPresence(p) => out.extend([1, p.byte()]),
        SocialReq::AddFriend(n) => {
            out.push(2);
            write_str(out, n);
        }
        SocialReq::RemoveFriend(n) => {
            out.push(3);
            write_str(out, n);
        }
        SocialReq::PartyInvite(n) => {
            out.push(4);
            write_str(out, n);
        }
        SocialReq::PartyAccept(n) => {
            out.push(5);
            write_str(out, n);
        }
        SocialReq::PartyDecline(n) => {
            out.push(6);
            write_str(out, n);
        }
        SocialReq::PartyLeave => out.push(7),
        SocialReq::PartyQueue(m) => out.extend([8, m.byte()]),
        SocialReq::PartyUnqueue => out.push(9),
        SocialReq::GameInvite { to, code } => {
            out.push(10);
            write_str(out, to);
            write_str(out, code);
        }
        SocialReq::DismissInvite(code) => {
            out.push(11);
            write_str(out, code);
        }
        SocialReq::OptOut => out.push(12),
    }
}

fn read_req(data: &[u8], pos: &mut usize) -> Result<SocialReq, String> {
    Ok(match read_u8(data, pos)? {
        1 => SocialReq::SetPresence(Presence::from_byte(read_u8(data, pos)?)?),
        2 => SocialReq::AddFriend(read_str(data, pos)?),
        3 => SocialReq::RemoveFriend(read_str(data, pos)?),
        4 => SocialReq::PartyInvite(read_str(data, pos)?),
        5 => SocialReq::PartyAccept(read_str(data, pos)?),
        6 => SocialReq::PartyDecline(read_str(data, pos)?),
        7 => SocialReq::PartyLeave,
        8 => SocialReq::PartyQueue(QueueMode::from_byte(read_u8(data, pos)?)?),
        9 => SocialReq::PartyUnqueue,
        10 => SocialReq::GameInvite { to: read_str(data, pos)?, code: read_str(data, pos)? },
        11 => SocialReq::DismissInvite(read_str(data, pos)?),
        12 => SocialReq::OptOut,
        other => return Err(format!("unknown social request {other}")),
    })
}

pub(super) fn encode(out: &mut Vec<u8>, m: &SoMsg) {
    match m {
        SoMsg::Hello { version, body } => {
            out.push(MSG_SOCIAL_HELLO);
            write_u16(out, *version);
            write_blob(out, body);
        }
        SoMsg::Welcome { version } => {
            out.push(MSG_SOCIAL_WELCOME);
            write_u16(out, *version);
        }
        SoMsg::Refused { server_version, reason } => {
            out.push(MSG_SOCIAL_REFUSED);
            write_u16(out, *server_version);
            write_str(out, reason);
        }
        SoMsg::Request { seq, req } => {
            out.push(MSG_SOCIAL_REQUEST);
            out.extend_from_slice(&seq.to_le_bytes());
            write_req(out, req);
        }
        SoMsg::Done { seq, error } => {
            out.push(MSG_SOCIAL_DONE);
            out.extend_from_slice(&seq.to_le_bytes());
            write_str(out, error);
        }
        SoMsg::State(s) => {
            out.push(MSG_SOCIAL_STATE);
            write_state(out, s);
        }
        SoMsg::PartyQueueJoin { mode, name, key, faction, party } => {
            out.extend([MSG_PARTY_QUEUE_JOIN, mode.byte()]);
            write_str(out, name);
            out.extend_from_slice(&key.to_le_bytes());
            out.push(*faction);
            out.extend_from_slice(&party.to_le_bytes());
        }
    }
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<SoMsg, String> {
    Ok(match id {
        MSG_SOCIAL_HELLO => {
            SoMsg::Hello { version: read_u16(data, pos)?, body: read_blob(data, pos, "social hello body")? }
        }
        MSG_SOCIAL_WELCOME => SoMsg::Welcome { version: read_u16(data, pos)? },
        MSG_SOCIAL_REFUSED => SoMsg::Refused { server_version: read_u16(data, pos)?, reason: read_str(data, pos)? },
        MSG_SOCIAL_REQUEST => SoMsg::Request { seq: read_u32(data, pos)?, req: read_req(data, pos)? },
        MSG_SOCIAL_DONE => SoMsg::Done { seq: read_u32(data, pos)?, error: read_str(data, pos)? },
        MSG_SOCIAL_STATE => SoMsg::State(read_state(data, pos)?),
        MSG_PARTY_QUEUE_JOIN => SoMsg::PartyQueueJoin {
            mode: QueueMode::from_byte(read_u8(data, pos)?)?,
            name: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            faction: read_u8(data, pos)?,
            party: read_u64(data, pos)?,
        },
        other => return Err(format!("unknown social message {other}")),
    })
}

// ---------------------------------------------------------------------------
// Store (opt-ins, friendships, pending requests) and live state
// ---------------------------------------------------------------------------

fn lower(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Ordered pair of lower-case names (a friendship is stored once).
fn pair(a: &str, b: &str) -> (String, String) {
    if a <= b { (a.to_string(), b.to_string()) } else { (b.to_string(), a.to_string()) }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Store {
    /// lower-case name -> display name of every opted-in player.
    opted: BTreeMap<String, String>,
    friends: BTreeSet<(String, String)>,
    /// (from, to) pending friend requests.
    requests: BTreeSet<(String, String)>,
}

impl Store {
    fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(STORE_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(STORE_MAGIC) {
            return Err(format!("{} is not a {STORE_MAGIC} social store", path.display()));
        }
        let bad = |l: &str| format!("bad line in {}: {l}", path.display());
        let mut s = Self::default();
        for line in lines.filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if !f[1..].iter().all(|n| valid_name(n)) {
                return Err(bad(line));
            }
            match f.as_slice() {
                ["o", name] => {
                    s.opted.insert(lower(name), name.to_string());
                }
                ["f", a, b] => {
                    s.friends.insert(pair(&lower(a), &lower(b)));
                }
                ["r", from, to] => {
                    s.requests.insert((lower(from), lower(to)));
                }
                _ => return Err(bad(line)),
            }
        }
        Ok(s)
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        let mut out = format!("{STORE_MAGIC}\n");
        for name in self.opted.values() {
            out.push_str(&format!("o {name}\n"));
        }
        for (a, b) in &self.friends {
            out.push_str(&format!("f {a} {b}\n"));
        }
        for (a, b) in &self.requests {
            out.push_str(&format!("r {a} {b}\n"));
        }
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let path = dir.join(STORE_FILE);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, out).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| format!("cannot store {}: {e}", path.display()))
    }

    fn display<'a>(&'a self, l: &'a str) -> &'a str {
        self.opted.get(l).map_or(l, String::as_str)
    }

    fn friends_of(&self, l: &str) -> Vec<String> {
        self.friends
            .iter()
            .filter_map(|(a, b)| {
                if a == l {
                    Some(b.clone())
                } else if b == l {
                    Some(a.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    fn are_friends(&self, a: &str, b: &str) -> bool {
        self.friends.contains(&pair(a, b))
    }
}

struct Session {
    id: u64,
    tx: mpsc::Sender<RvMsg>,
    presence: Presence,
}

struct Party {
    leader: String,
    members: Vec<String>,
    queue: Option<QueueMode>,
}

struct PartyInv {
    to: String,
    leader: String,
    party: u64,
    at: Instant,
}

struct GameInv {
    to: String,
    from: String,
    code: String,
    host_name: String,
    map_id: String,
    at: Instant,
}

#[derive(Default)]
struct Inner {
    loaded: bool,
    store: Store,
    sessions: HashMap<String, Session>,
    parties: BTreeMap<u64, Party>,
    party_of: HashMap<String, u64>,
    party_invites: Vec<PartyInv>,
    game_invites: Vec<GameInv>,
    next_session: u64,
}

/// Effects of a change the caller applies after releasing the social lock.
#[derive(Default)]
pub(super) struct Effects {
    /// Parties whose queue streams must be cancelled in the matchmaker.
    cancel: Vec<u64>,
    /// Close the session after answering (opt-out).
    close: bool,
}

pub(super) struct Social {
    dir: PathBuf,
    inner: Mutex<Inner>,
}

impl Social {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self { dir, inner: Mutex::new(Inner::default()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !g.loaded {
            match Store::load(&self.dir) {
                Ok(s) => g.store = s,
                Err(e) => eprintln!("social: {e} (starting empty, the file is left untouched until a change)"),
            }
            g.loaded = true;
        }
        g
    }

    fn save(&self, inner: &Inner) -> Result<(), String> {
        inner.store.save(&self.dir)
    }

    fn snapshot(inner: &mut Inner, l: &str) -> SocialState {
        let now = Instant::now();
        inner.party_invites.retain(|i| now.duration_since(i.at) < INVITE_TTL);
        inner.game_invites.retain(|i| now.duration_since(i.at) < INVITE_TTL);
        let st = &inner.store;
        let presence = |n: &str| inner.sessions.get(n).map_or(Presence::Offline, |s| s.presence);
        let mut friends: Vec<Friend> = st
            .friends_of(l)
            .iter()
            .map(|f| Friend { name: st.display(f).to_string(), presence: presence(f) })
            .collect();
        friends.sort_by(|a, b| {
            (!a.presence.online(), a.name.to_ascii_lowercase())
                .cmp(&(!b.presence.online(), b.name.to_ascii_lowercase()))
        });
        let incoming = st.requests.iter().filter(|(_, to)| to == l).map(|(f, _)| st.display(f).to_string()).collect();
        let outgoing = st.requests.iter().filter(|(f, _)| f == l).map(|(_, t)| st.display(t).to_string()).collect();
        let party = inner.party_of.get(l).and_then(|id| {
            inner.parties.get(id).map(|p| PartyInfo {
                id: *id,
                leader: st.display(&p.leader).to_string(),
                members: p.members.iter().map(|m| st.display(m).to_string()).collect(),
                queue: p.queue,
            })
        });
        let party_invites =
            inner.party_invites.iter().filter(|i| i.to == l).map(|i| st.display(&i.leader).to_string()).collect();
        let game_invites = inner
            .game_invites
            .iter()
            .filter(|i| i.to == l)
            .map(|i| GameInvite {
                from: st.display(&i.from).to_string(),
                code: i.code.clone(),
                host_name: i.host_name.clone(),
                map_id: i.map_id.clone(),
                age_secs: now.duration_since(i.at).as_secs().min(u32::MAX as u64) as u32,
            })
            .collect();
        SocialState { name: st.display(l).to_string(), friends, incoming, outgoing, party, party_invites, game_invites }
    }

    /// Pushes a fresh state to every listed name that has a session.
    fn notify<'a>(inner: &mut Inner, names: impl IntoIterator<Item = &'a String>) {
        let mut seen = BTreeSet::new();
        for n in names {
            if !seen.insert(n.clone()) || !inner.sessions.contains_key(n) {
                continue;
            }
            let st = Self::snapshot(inner, n);
            if let Some(s) = inner.sessions.get(n) {
                let _ = s.tx.send(RvMsg::Social(SoMsg::State(st)));
            }
        }
    }

    /// The player plus every friend (whose lists show the player's presence).
    fn with_friends(inner: &Inner, l: &str) -> Vec<String> {
        let mut v = inner.store.friends_of(l);
        v.push(l.to_string());
        v
    }

    fn sign_in(&self, name: &str, opt_in: bool, presence: Presence, tx: mpsc::Sender<RvMsg>) -> Result<u64, String> {
        let mut inner = self.lock();
        let l = lower(name);
        if !inner.store.opted.contains_key(&l) {
            if !opt_in {
                return Err(format!(
                    "{NOT_OPTED_IN}: '{name}' has not opted in (opt in to make the name findable for friend requests)"
                ));
            }
            inner.store.opted.insert(l.clone(), name.to_string());
            self.save(&inner)?;
            println!("social: {name} opted in to friends");
        }
        inner.next_session += 1;
        let id = inner.next_session;
        if let Some(old) = inner.sessions.insert(l.clone(), Session { id, tx, presence }) {
            let _ = old.tx.send(RvMsg::Social(SoMsg::Refused {
                server_version: SOCIAL_VERSION,
                reason: "signed in from another client".into(),
            }));
        }
        let names = Self::with_friends(&inner, &l);
        Self::notify(&mut inner, &names);
        Ok(id)
    }

    /// Session `id` of `l` ended: offline for friends, leaves any party.
    fn sign_out(&self, l: &str, id: u64) -> Effects {
        let mut inner = self.lock();
        let mut fx = Effects::default();
        if inner.sessions.get(l).is_none_or(|s| s.id != id) {
            return fx;
        }
        inner.sessions.remove(l);
        let mut touched = Self::leave_party(&mut inner, l, &mut fx);
        touched.extend(Self::with_friends(&inner, l));
        Self::notify(&mut inner, &touched);
        fx
    }

    /// Removes `l` from its party (disbanding it when the leader leaves or one member is
    /// left without invites); returns the names to notify.
    fn leave_party(inner: &mut Inner, l: &str, fx: &mut Effects) -> Vec<String> {
        let Some(id) = inner.party_of.remove(l) else { return Vec::new() };
        let Some(p) = inner.parties.get_mut(&id) else { return Vec::new() };
        let mut touched = p.members.clone();
        touched.push(l.to_string());
        p.members.retain(|m| m != l);
        if p.queue.take().is_some() {
            fx.cancel.push(id);
        }
        let open_invites = inner.party_invites.iter().any(|i| i.party == id);
        if p.leader == l || p.members.is_empty() || (p.members.len() == 1 && !open_invites) {
            for m in std::mem::take(&mut p.members) {
                inner.party_of.remove(&m);
            }
            inner.parties.remove(&id);
            inner.party_invites.retain(|i| {
                if i.party == id {
                    touched.push(i.to.clone());
                }
                i.party != id
            });
        }
        touched
    }

    /// Applies one request of `l`'s session.
    fn handle(&self, l: &str, req: SocialReq, room: Option<(String, String, String)>) -> (Result<(), String>, Effects) {
        let mut inner = self.lock();
        let mut fx = Effects::default();
        let res = self.apply(&mut inner, l, req, room, &mut fx);
        (res, fx)
    }

    fn apply(
        &self,
        inner: &mut Inner,
        l: &str,
        req: SocialReq,
        room: Option<(String, String, String)>,
        fx: &mut Effects,
    ) -> Result<(), String> {
        let check = |n: &str| -> Result<String, String> {
            if !valid_name(n) {
                return Err(format!("invalid name '{n}'"));
            }
            Ok(lower(n))
        };
        match req {
            SocialReq::SetPresence(p) => {
                if let Some(s) = inner.sessions.get_mut(l) {
                    s.presence = p;
                }
                let names = Self::with_friends(inner, l);
                Self::notify(inner, &names);
            }
            SocialReq::AddFriend(name) => {
                let t = check(&name)?;
                if t == l {
                    return Err("you cannot befriend yourself".into());
                }
                if !inner.store.opted.contains_key(&t) {
                    return Err(format!("{NOT_ACCEPTING} '{name}' accepts friend requests"));
                }
                let st = &mut inner.store;
                if st.are_friends(l, &t) {
                    return Err(format!("'{}' is already your friend", st.display(&t)));
                }
                if st.requests.contains(&(t.clone(), l.to_string())) {
                    if st.friends_of(l).len() >= MAX_FRIENDS || st.friends_of(&t).len() >= MAX_FRIENDS {
                        return Err(format!("friend list full (max {MAX_FRIENDS})"));
                    }
                    st.requests.remove(&(t.clone(), l.to_string()));
                    st.friends.insert(pair(l, &t));
                } else if !st.requests.contains(&(l.to_string(), t.clone())) {
                    let open = |f: &dyn Fn(&(String, String)) -> bool| st.requests.iter().filter(|r| f(r)).count();
                    if open(&|r| r.0 == l) >= MAX_PENDING {
                        return Err(format!("too many open friend requests (max {MAX_PENDING})"));
                    }
                    if open(&|r| r.1 == t) >= MAX_PENDING {
                        return Err(format!("'{}' has too many pending friend requests", st.display(&t)));
                    }
                    st.requests.insert((l.to_string(), t.clone()));
                } else {
                    return Ok(());
                }
                self.save(inner)?;
                Self::notify(inner, &[l.to_string(), t]);
            }
            SocialReq::RemoveFriend(name) => {
                let t = check(&name)?;
                let st = &mut inner.store;
                let a = st.friends.remove(&pair(l, &t));
                let b = st.requests.remove(&(l.to_string(), t.clone()));
                let c = st.requests.remove(&(t.clone(), l.to_string()));
                if !(a || b || c) {
                    return Err(format!("'{name}' is not on your friends list"));
                }
                inner.game_invites.retain(|i| !((i.to == l && i.from == t) || (i.to == t && i.from == l)));
                inner.party_invites.retain(|i| !((i.to == l && i.leader == t) || (i.to == t && i.leader == l)));
                self.save(inner)?;
                Self::notify(inner, &[l.to_string(), t]);
            }
            SocialReq::PartyInvite(name) => {
                let t = check(&name)?;
                if !inner.store.are_friends(l, &t) {
                    return Err(format!("'{name}' is not your friend"));
                }
                if !inner.sessions.get(&t).is_some_and(|s| s.presence.online()) {
                    return Err(format!("'{}' is offline", inner.store.display(&t)));
                }
                let id = match inner.party_of.get(l) {
                    Some(&id) => {
                        let p = &inner.parties[&id];
                        if p.leader != l {
                            return Err("only the party leader can invite".into());
                        }
                        if p.queue.is_some() {
                            return Err("the party is queued (unqueue first)".into());
                        }
                        if p.members.contains(&t) {
                            return Err(format!("'{}' is already in your party", inner.store.display(&t)));
                        }
                        if p.members.len() >= MAX_PARTY {
                            return Err(format!("the party is full (max {MAX_PARTY})"));
                        }
                        id
                    }
                    None => {
                        let id = loop {
                            let id = generate_token();
                            if !inner.parties.contains_key(&id) {
                                break id;
                            }
                        };
                        inner
                            .parties
                            .insert(id, Party { leader: l.to_string(), members: vec![l.to_string()], queue: None });
                        inner.party_of.insert(l.to_string(), id);
                        id
                    }
                };
                inner.party_invites.retain(|i| !(i.to == t && i.party == id));
                inner.party_invites.push(PartyInv {
                    to: t.clone(),
                    leader: l.to_string(),
                    party: id,
                    at: Instant::now(),
                });
                Self::notify(inner, &[l.to_string(), t]);
            }
            SocialReq::PartyAccept(leader) => {
                let ld = check(&leader)?;
                let now = Instant::now();
                let Some(k) = inner
                    .party_invites
                    .iter()
                    .position(|i| i.to == l && i.leader == ld && now.duration_since(i.at) < INVITE_TTL)
                else {
                    return Err(format!("no party invite from '{leader}'"));
                };
                let id = inner.party_invites[k].party;
                let Some(p) = inner.parties.get(&id) else {
                    inner.party_invites.remove(k);
                    return Err("that party no longer exists".into());
                };
                if p.members.len() >= MAX_PARTY {
                    return Err(format!("the party is full (max {MAX_PARTY})"));
                }
                if p.queue.is_some() {
                    return Err("the party is queued; ask the leader to unqueue".into());
                }
                let mut touched = Vec::new();
                if let Some(&own) = inner.party_of.get(l) {
                    if inner.parties.get(&own).is_some_and(|o| o.members.len() > 1) {
                        return Err("leave your current party first".into());
                    }
                    touched = Self::leave_party(inner, l, fx);
                }
                inner.party_invites.retain(|i| !(i.to == l && i.party == id));
                let p = inner.parties.get_mut(&id).expect("party");
                p.members.push(l.to_string());
                touched.extend(p.members.iter().cloned());
                inner.party_of.insert(l.to_string(), id);
                Self::notify(inner, &touched);
            }
            SocialReq::PartyDecline(leader) => {
                let ld = check(&leader)?;
                let before = inner.party_invites.len();
                let ids: Vec<u64> =
                    inner.party_invites.iter().filter(|i| i.to == l && i.leader == ld).map(|i| i.party).collect();
                inner.party_invites.retain(|i| !(i.to == l && i.leader == ld));
                if inner.party_invites.len() == before {
                    return Err(format!("no party invite from '{leader}'"));
                }
                let mut touched = vec![l.to_string(), ld.clone()];
                // A leader left alone without open invites has no party any more.
                for id in ids {
                    if inner.parties.get(&id).is_some_and(|p| p.members.len() == 1)
                        && !inner.party_invites.iter().any(|i| i.party == id)
                    {
                        touched.extend(Self::leave_party(inner, &ld, fx));
                    }
                }
                Self::notify(inner, &touched);
            }
            SocialReq::PartyLeave => {
                if !inner.party_of.contains_key(l) {
                    return Err("you are not in a party".into());
                }
                let touched = Self::leave_party(inner, l, fx);
                Self::notify(inner, &touched);
            }
            SocialReq::PartyQueue(mode) => {
                let Some(&id) = inner.party_of.get(l) else { return Err("you are not in a party".into()) };
                let p = &inner.parties[&id];
                if p.leader != l {
                    return Err("only the party leader can queue the party".into());
                }
                if p.members.len() < 2 {
                    return Err("the party has no other member yet".into());
                }
                if p.members.len() > mode.players() / 2 {
                    return Err(format!(
                        "a party of {} cannot queue {} (parties queue for team modes: 2v2)",
                        p.members.len(),
                        mode.label()
                    ));
                }
                if let Some(off) = p.members.iter().find(|m| !inner.sessions.contains_key(*m)) {
                    return Err(format!("'{}' is offline", inner.store.display(off)));
                }
                let members = p.members.clone();
                inner.parties.get_mut(&id).expect("party").queue = Some(mode);
                let shown: Vec<&str> = members.iter().map(|m| inner.store.display(m)).collect();
                println!("social: party {id:016x} ({}) queues {}", shown.join(", "), mode.label());
                Self::notify(inner, &members);
            }
            SocialReq::PartyUnqueue => {
                let Some(&id) = inner.party_of.get(l) else { return Err("you are not in a party".into()) };
                let p = inner.parties.get_mut(&id).expect("party");
                if p.queue.take().is_none() {
                    return Err("the party is not queued".into());
                }
                fx.cancel.push(id);
                let members = p.members.clone();
                Self::notify(inner, &members);
            }
            SocialReq::GameInvite { to, code } => {
                let t = check(&to)?;
                if !inner.store.are_friends(l, &t) {
                    return Err(format!("'{to}' is not your friend"));
                }
                let Some((code, host_name, map_id)) = room else {
                    return Err(format!("no open lobby under code '{code}'"));
                };
                inner.game_invites.retain(|i| !(i.to == t && i.from == l && i.code == code));
                let mine: Vec<usize> =
                    (0..inner.game_invites.len()).filter(|&k| inner.game_invites[k].to == t).collect();
                if mine.len() >= MAX_GAME_INVITES {
                    inner.game_invites.remove(mine[0]);
                }
                inner.game_invites.push(GameInv {
                    to: t.clone(),
                    from: l.to_string(),
                    code,
                    host_name,
                    map_id,
                    at: Instant::now(),
                });
                Self::notify(inner, &[l.to_string(), t]);
            }
            SocialReq::DismissInvite(code) => {
                inner.game_invites.retain(|i| !(i.to == l && i.code.eq_ignore_ascii_case(&code)));
                Self::notify(inner, &[l.to_string()]);
            }
            SocialReq::OptOut => {
                let mut touched = Self::leave_party(inner, l, fx);
                touched.extend(inner.store.friends_of(l));
                // Log the name as the player typed it (the keys are lowercase).
                let shown = inner.store.display(l).to_string();
                let st = &mut inner.store;
                touched.extend(
                    st.requests.iter().filter(|r| r.0 == l || r.1 == l).flat_map(|r| [r.0.clone(), r.1.clone()]),
                );
                st.opted.remove(l);
                st.friends.retain(|(a, b)| a != l && b != l);
                st.requests.retain(|(a, b)| a != l && b != l);
                inner.party_invites.retain(|i| i.to != l && i.leader != l);
                inner.game_invites.retain(|i| i.to != l && i.from != l);
                self.save(inner)?;
                println!("{}", opted_out_line(&shown));
                touched.retain(|n| n != l);
                Self::notify(inner, &touched);
                fx.close = true;
            }
        }
        Ok(())
    }

    /// Phase 110: `a` blocked `b`: ends their friendship, requests and invites both ways, and
    /// `a` leaves a party they share.
    pub(super) fn sever(&self, a: &str, b: &str) -> Effects {
        let mut inner = self.lock();
        let mut fx = Effects::default();
        let st = &mut inner.store;
        let changed = st.friends.remove(&pair(a, b))
            | st.requests.remove(&(a.to_string(), b.to_string()))
            | st.requests.remove(&(b.to_string(), a.to_string()));
        if changed && let Err(e) = self.save(&inner) {
            eprintln!("social: {e}");
        }
        let between = |x: &str, y: &str| (x == a && y == b) || (x == b && y == a);
        inner.game_invites.retain(|i| !between(&i.to, &i.from));
        inner.party_invites.retain(|i| !between(&i.to, &i.leader));
        let mut touched = vec![a.to_string(), b.to_string()];
        if inner.party_of.get(a).is_some_and(|p| inner.party_of.get(b) == Some(p)) {
            touched.extend(Self::leave_party(&mut inner, a, &mut fx));
        }
        Self::notify(&mut inner, &touched);
        fx
    }

    /// Phase 110: closes `l`'s session (ban / cleared name) with `reason`.
    pub(super) fn kick(&self, l: &str, reason: &str) {
        let inner = self.lock();
        if let Some(s) = inner.sessions.get(l) {
            let _ = s.tx.send(RvMsg::Social(SoMsg::Refused { server_version: SOCIAL_VERSION, reason: reason.into() }));
        }
    }

    /// Phase 110 admin `clear-name`: deletes every line naming `l` (as an opt-out does).
    pub(super) fn forget(&self, l: &str) -> Effects {
        let mut inner = self.lock();
        let mut fx = Effects::default();
        if let Err(e) = self.apply(&mut inner, l, SocialReq::OptOut, None, &mut fx) {
            eprintln!("social: {e}");
        }
        fx.close = false;
        fx
    }

    /// Size of `party` when `l` may join its queue for `mode`.
    fn party_for_queue(&self, l: &str, party: u64, mode: QueueMode) -> Result<usize, String> {
        let inner = self.lock();
        let p = inner.parties.get(&party).ok_or("that party no longer exists")?;
        if !p.members.iter().any(|m| m == l) {
            return Err("you are not a member of that party".into());
        }
        if p.queue != Some(mode) {
            return Err(format!("the party leader has not queued the party for {}", mode.label()));
        }
        Ok(p.members.len())
    }

    /// A member's queue stream ended (matched, left or failed): the party is no longer queued.
    fn queue_ended(&self, party: u64) -> bool {
        let mut inner = self.lock();
        let Some(p) = inner.parties.get_mut(&party) else { return false };
        if p.queue.take().is_none() {
            return false;
        }
        let members = p.members.clone();
        Self::notify(&mut inner, &members);
        true
    }
}

// ---------------------------------------------------------------------------
// Server side
// ---------------------------------------------------------------------------

pub(super) fn serve(stream: TcpStream, state: &ServerState, msg: SoMsg) {
    match msg {
        SoMsg::Hello { version, body } => serve_session(stream, state, version, &body),
        SoMsg::PartyQueueJoin { mode, name, key, faction, party } => {
            serve_party_queue(stream, state, mode, name, key, faction, party)
        }
        _ => {
            let mut stream = stream;
            let _ = send_msg(&mut stream, &RvMsg::Error("unexpected initial social message".into()));
        }
    }
}

fn refuse(stream: &mut TcpStream, reason: String) {
    let _ = send_msg(stream, &RvMsg::Social(SoMsg::Refused { server_version: SOCIAL_VERSION, reason }));
}

fn serve_session(mut stream: TcpStream, state: &ServerState, version: u16, body: &[u8]) {
    if version != SOCIAL_VERSION {
        let side = if version > SOCIAL_VERSION { "this rendezvous is older" } else { "your farust is older" };
        refuse(
            &mut stream,
            format!(
                "friends protocol mismatch: client v{version}, rendezvous v{SOCIAL_VERSION} ({side}; update it to use friends)"
            ),
        );
        return;
    }
    let hello = match HelloBody::decode(body) {
        Ok(h) => h,
        Err(e) => return refuse(&mut stream, format!("bad social hello: {e}")),
    };
    if !valid_name(&hello.name) {
        return refuse(&mut stream, format!("invalid name '{}'", hello.name));
    }
    // Phase 110: banned / cleared names cannot sign in.
    if let Err(e) =
        state.moderation.check_name(&hello.name).and_then(|()| state.matchmaker.claim_name(&hello.name, hello.key))
    {
        return refuse(&mut stream, e);
    }
    let (tx, rx) = mpsc::channel::<RvMsg>();
    let l = lower(&hello.name);
    let id = match state.social.sign_in(&hello.name, hello.opt_in, hello.presence, tx.clone()) {
        Ok(id) => id,
        Err(e) => return refuse(&mut stream, e),
    };
    if send_msg(&mut stream, &RvMsg::Social(SoMsg::Welcome { version: SOCIAL_VERSION })).is_err() {
        let fx = state.social.sign_out(&l, id);
        apply_effects(state, fx);
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut last_heard = Instant::now();
    'session: loop {
        while let Ok(m) = rx.try_recv() {
            let end = matches!(m, RvMsg::Social(SoMsg::Refused { .. }) | RvMsg::Error(_));
            if send_msg(&mut stream, &m).is_err() || end {
                break 'session;
            }
        }
        match recv_msg(&mut stream) {
            Ok(RvMsg::Social(SoMsg::Request { seq, req })) => {
                last_heard = Instant::now();
                let room = match &req {
                    SocialReq::GameInvite { code, .. } => normalize_code(code).and_then(|c| {
                        let rooms = state.rooms.lock().unwrap_or_else(|p| p.into_inner());
                        rooms.get(&c).map(|r| (c.clone(), r.host_name.clone(), r.map_id.clone()))
                    }),
                    _ => None,
                };
                let (res, fx) = match moderate(state, &l, &req) {
                    Ok(()) => state.social.handle(&l, req, room),
                    Err(e) => (Err(e), Effects::default()),
                };
                let close = fx.close;
                apply_effects(state, fx);
                let error = res.err().unwrap_or_default();
                let _ = tx.send(RvMsg::Social(SoMsg::Done { seq, error }));
                if close {
                    while let Ok(m) = rx.try_recv() {
                        let _ = send_msg(&mut stream, &m);
                    }
                    refuse(&mut stream, "opted out of friends: everything stored about the name was deleted".into());
                    break;
                }
            }
            Ok(RvMsg::Ping) => {
                last_heard = Instant::now();
                if send_msg(&mut stream, &RvMsg::Pong).is_err() {
                    break;
                }
            }
            Ok(_) => last_heard = Instant::now(),
            Err(e) if e.contains("TimedOut") => {
                if last_heard.elapsed() > SESSION_IDLE {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let fx = state.social.sign_out(&l, id);
    apply_effects(state, fx);
}

/// Phase 110: rate limits and blocks in front of a session request (`l` = the sender).
fn moderate(state: &ServerState, l: &str, req: &SocialReq) -> Result<(), String> {
    let md = &state.moderation;
    match req {
        SocialReq::AddFriend(t) => {
            md.limit(super::moderation::Action::FriendRequest, l)?;
            if md.blocks(l, t) {
                return Err(format!("you blocked '{t}' (unblock them first)"));
            }
            if md.blocks(t, l) {
                // Same answer as an unknown or not-opted-in name: a block is not revealed.
                return Err(format!("{NOT_ACCEPTING} '{t}' accepts friend requests"));
            }
        }
        SocialReq::PartyInvite(t) | SocialReq::GameInvite { to: t, .. } => {
            md.limit(super::moderation::Action::Invite, l)?;
            if md.blocks(l, t) || md.blocks(t, l) {
                return Err(format!("'{t}' is not your friend"));
            }
        }
        SocialReq::PartyAccept(t) if md.blocks(l, t) || md.blocks(t, l) => {
            return Err(format!("no party invite from '{t}'"));
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn apply_effects(state: &ServerState, fx: Effects) {
    for id in fx.cancel {
        state.matchmaker.cancel_party(id, "the party queue was cancelled (party changed or unqueued)");
    }
}

fn serve_party_queue(
    mut stream: TcpStream,
    state: &ServerState,
    mode: QueueMode,
    name: String,
    key: u64,
    faction: u8,
    party: u64,
) {
    if !valid_name(&name) {
        let _ = send_msg(&mut stream, &RvMsg::Error(format!("invalid name '{name}'")));
        return;
    }
    if let Err(e) = state.admit(&name, super::moderation::Action::QueueJoin) {
        let _ = send_msg(&mut stream, &RvMsg::Error(e));
        return;
    }
    if let Err(e) = state.matchmaker.claim_name(&name, key) {
        let _ = send_msg(&mut stream, &RvMsg::Error(e));
        return;
    }
    let size = match state.social.party_for_queue(&lower(&name), party, mode) {
        Ok(n) => n,
        Err(e) => {
            let _ = send_msg(&mut stream, &RvMsg::Error(e));
            return;
        }
    };
    matchmaking::serve_queue(
        stream,
        &state.matchmaker,
        mode,
        name,
        key,
        faction,
        ProfileChoice::Keep,
        Some(matchmaking::PartyTag { id: party, size }),
        GameVersion::LOCAL,
        // SEB-40: parties queue TCP-only for now (no transport wish on the party join).
        false,
    );
    if state.social.queue_ended(party) {
        state.matchmaker.cancel_party(party, "a party member left the queue");
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Shared {
    state: Option<SocialState>,
    closed: Option<String>,
    done: HashMap<u32, String>,
}

/// A live social session: the server's pushes land in [`Self::state`]; requests go out at
/// once ([`Self::send`]) or wait for their answer ([`Self::request`]).
pub struct SocialClient {
    pub rendezvous: String,
    pub name: String,
    writer: Arc<Mutex<TcpStream>>,
    shared: Arc<(Mutex<Shared>, Condvar)>,
    seq: AtomicU32,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

impl SocialClient {
    /// Signs in as `name` (`opt_in` = record the name as accepting friends if it is not yet).
    pub fn connect(rendezvous: &str, name: &str, key: u64, presence: Presence, opt_in: bool) -> Result<Self, String> {
        let body = HelloBody { name: name.to_string(), key, presence, opt_in }.encode();
        Self::connect_raw(rendezvous, name, SOCIAL_VERSION, body)
    }

    fn connect_raw(rendezvous: &str, name: &str, version: u16, body: Vec<u8>) -> Result<Self, String> {
        if !valid_name(name) {
            return Err(format!("invalid name '{name}' (1-24 letters, digits, '_', '-', '.')"));
        }
        let connect = || {
            let (s, _) = connect_with_timeout(rendezvous, Duration::from_secs(4))?;
            let _ = s.set_nodelay(true);
            let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
            Ok(s)
        };
        let mut stream = auth::send_keyed(
            rendezvous,
            &connect,
            Some(Duration::from_secs(5)),
            RvMsg::Social(SoMsg::Hello { version, body }),
        )?;
        match recv_msg(&mut stream) {
            Ok(RvMsg::Social(SoMsg::Welcome { .. })) => {}
            Ok(RvMsg::Social(SoMsg::Refused { reason, .. })) => return Err(reason),
            Ok(RvMsg::Error(e)) if e.starts_with("unknown rendezvous message") => {
                return Err(format!(
                    "the rendezvous at {rendezvous} does not support friends & parties (it predates them; friends protocol v{SOCIAL_VERSION} needed)"
                ));
            }
            Ok(RvMsg::Error(e)) => return Err(e),
            Ok(other) => return Err(format!("unexpected social reply {other:?}")),
            Err(e) if e.contains("rendezvous protocol mismatch") => {
                return Err(format!("the rendezvous at {rendezvous} speaks another protocol: {e}"));
            }
            Err(e) => return Err(format!("social sign-in on {rendezvous}: {e}")),
        }
        let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
        let reader_stream = stream.try_clone().map_err(|e| format!("clone social stream: {e}"))?;
        let writer = Arc::new(Mutex::new(stream));
        let shared: Arc<(Mutex<Shared>, Condvar)> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let (writer, shared, stop) = (writer.clone(), shared.clone(), stop.clone());
            std::thread::spawn(move || read_loop(reader_stream, writer, shared, stop))
        };
        Ok(Self {
            rendezvous: rendezvous.to_string(),
            name: name.to_string(),
            writer,
            shared,
            seq: AtomicU32::new(1),
            stop,
            reader: Some(reader),
        })
    }

    fn shared(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The latest state the server pushed.
    pub fn state(&self) -> Option<SocialState> {
        self.shared().state.clone()
    }

    /// Why the session ended (`None` while it is open).
    pub fn closed(&self) -> Option<String> {
        self.shared().closed.clone()
    }

    /// Sends `req` without waiting; its answer shows up in [`Self::take_done`].
    pub fn send(&self, req: SocialReq) -> Result<u32, String> {
        if let Some(e) = self.closed() {
            return Err(e);
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut w = self.writer.lock().unwrap_or_else(|p| p.into_inner());
        send_msg(&mut w, &RvMsg::Social(SoMsg::Request { seq, req }))?;
        Ok(seq)
    }

    /// Answers that arrived for [`Self::send`] requests: `(seq, error)` (empty = done).
    pub fn take_done(&self) -> Vec<(u32, String)> {
        let mut v: Vec<(u32, String)> = self.shared().done.drain().collect();
        v.sort();
        v
    }

    /// Sends `req` and waits for its answer (the state it caused is already in place).
    pub fn request(&self, req: SocialReq) -> Result<(), String> {
        let seq = self.send(req)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let (lock, cv) = &*self.shared;
        let mut g = lock.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(err) = g.done.remove(&seq) {
                return if err.is_empty() { Ok(()) } else { Err(err) };
            }
            if let Some(e) = &g.closed {
                return Err(e.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("timed out waiting for the rendezvous".into());
            }
            g = cv.wait_timeout(g, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    /// Waits until the pushed state satisfies `pred`.
    pub fn wait_until(
        &self,
        timeout: Duration,
        what: &str,
        pred: impl Fn(&SocialState) -> bool,
    ) -> Result<SocialState, String> {
        let deadline = Instant::now() + timeout;
        let (lock, cv) = &*self.shared;
        let mut g = lock.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(s) = &g.state
                && pred(s)
            {
                return Ok(s.clone());
            }
            if let Some(e) = &g.closed {
                return Err(format!("social session closed while waiting for {what}: {e}"));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!("timed out waiting for {what}"));
            }
            g = cv
                .wait_timeout(g, (deadline - now).min(Duration::from_millis(500)))
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    pub fn set_presence(&self, p: Presence) -> Result<(), String> {
        self.request(SocialReq::SetPresence(p))
    }
    pub fn add_friend(&self, name: &str) -> Result<(), String> {
        self.request(SocialReq::AddFriend(name.to_string()))
    }
    pub fn remove_friend(&self, name: &str) -> Result<(), String> {
        self.request(SocialReq::RemoveFriend(name.to_string()))
    }
    pub fn party_invite(&self, name: &str) -> Result<(), String> {
        self.request(SocialReq::PartyInvite(name.to_string()))
    }
    pub fn party_accept(&self, leader: &str) -> Result<(), String> {
        self.request(SocialReq::PartyAccept(leader.to_string()))
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn party_leave(&self) -> Result<(), String> {
        self.request(SocialReq::PartyLeave)
    }
    pub fn party_queue(&self, mode: QueueMode) -> Result<(), String> {
        self.request(SocialReq::PartyQueue(mode))
    }
    pub fn game_invite(&self, to: &str, code: &str) -> Result<(), String> {
        self.request(SocialReq::GameInvite { to: to.to_string(), code: code.to_string() })
    }
    pub fn opt_out(&self) -> Result<(), String> {
        self.request(SocialReq::OptOut)
    }
}

impl Drop for SocialClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Ok(w) = self.writer.lock() {
            let _ = w.shutdown(Shutdown::Both);
        }
        if let Some(h) = self.reader.take() {
            let _ = h.join();
        }
    }
}

fn read_loop(
    mut stream: TcpStream,
    writer: Arc<Mutex<TcpStream>>,
    shared: Arc<(Mutex<Shared>, Condvar)>,
    stop: Arc<AtomicBool>,
) {
    let mut last_ping = Instant::now();
    let closed = loop {
        if stop.load(Ordering::Relaxed) {
            break "session closed".to_string();
        }
        if last_ping.elapsed() >= CLIENT_PING {
            last_ping = Instant::now();
            let mut w = writer.lock().unwrap_or_else(|p| p.into_inner());
            if let Err(e) = send_msg(&mut w, &RvMsg::Ping) {
                break format!("connection to the rendezvous lost: {e}");
            }
        }
        let msg = match recv_msg(&mut stream) {
            Ok(m) => m,
            Err(e) if e.contains("TimedOut") => continue,
            Err(e) => break format!("connection to the rendezvous lost: {e}"),
        };
        let (lock, cv) = &*shared;
        let mut g = lock.lock().unwrap_or_else(|p| p.into_inner());
        match msg {
            RvMsg::Social(SoMsg::State(s)) => g.state = Some(s),
            RvMsg::Social(SoMsg::Done { seq, error }) => {
                g.done.insert(seq, error);
            }
            RvMsg::Social(SoMsg::Refused { reason, .. }) => break reason,
            RvMsg::Error(e) => break e,
            _ => {}
        }
        cv.notify_all();
    };
    let (lock, cv) = &*shared;
    lock.lock().unwrap_or_else(|p| p.into_inner()).closed = Some(closed);
    cv.notify_all();
}

/// One valid message for every social id (60–66).
pub(super) fn fuzz_samples() -> Vec<SoMsg> {
    let body = HelloBody { name: "Ash".into(), key: 7, presence: Presence::Menu, opt_in: true }.encode();
    vec![
        SoMsg::Hello { version: SOCIAL_VERSION, body },
        SoMsg::Welcome { version: SOCIAL_VERSION },
        SoMsg::Refused { server_version: SOCIAL_VERSION, reason: "nope".into() },
        SoMsg::Request { seq: 3, req: SocialReq::GameInvite { to: "Birch".into(), code: "ABCD-EFGH".into() } },
        SoMsg::Done { seq: 3, error: String::new() },
        SoMsg::State(sample_state()),
        SoMsg::PartyQueueJoin { mode: QueueMode::TwoVsTwo, name: "Ash".into(), key: 7, faction: 255, party: 99 },
    ]
}

fn sample_state() -> SocialState {
    SocialState {
        name: "Ash".into(),
        friends: vec![
            Friend { name: "Birch".into(), presence: Presence::Lobby },
            Friend { name: "Cedar".into(), presence: Presence::Offline },
        ],
        incoming: vec!["Dune".into()],
        outgoing: vec!["Elm".into()],
        party: Some(PartyInfo {
            id: 42,
            leader: "Ash".into(),
            members: vec!["Ash".into(), "Birch".into()],
            queue: Some(QueueMode::TwoVsTwo),
        }),
        party_invites: vec!["Fir".into()],
        game_invites: vec![GameInvite {
            from: "Birch".into(),
            code: "ABCD-EFGH".into(),
            host_name: "Birch".into(),
            map_id: "SCMP_009".into(),
            age_secs: 12,
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(m: SoMsg) {
        let raw = encode_msg(&RvMsg::Social(m.clone()));
        assert_eq!(decode_msg(&raw).unwrap(), RvMsg::Social(m));
    }

    #[test]
    fn social_messages_roundtrip() {
        for m in fuzz_samples() {
            roundtrip(m);
        }
        let reqs = [
            SocialReq::SetPresence(Presence::Watching),
            SocialReq::AddFriend("Birch".into()),
            SocialReq::RemoveFriend("Birch".into()),
            SocialReq::PartyInvite("Birch".into()),
            SocialReq::PartyAccept("Ash".into()),
            SocialReq::PartyDecline("Ash".into()),
            SocialReq::PartyLeave,
            SocialReq::PartyQueue(QueueMode::TwoVsTwo),
            SocialReq::PartyUnqueue,
            SocialReq::DismissInvite("ABCD-EFGH".into()),
            SocialReq::OptOut,
        ];
        for (seq, req) in reqs.into_iter().enumerate() {
            roundtrip(SoMsg::Request { seq: seq as u32, req });
        }
        roundtrip(SoMsg::State(SocialState::default()));
        for p in Presence::ALL {
            assert_eq!(Presence::from_byte(p.byte()), Ok(p));
            assert_eq!(Presence::parse(&p.label().replace("in ", "")), Some(p), "{p:?}");
        }
        let hello = HelloBody { name: "Ash".into(), key: 1, presence: Presence::Lobby, opt_in: false };
        assert_eq!(HelloBody::decode(&hello.encode()), Ok(hello));
        // An unknown hello version still decodes (the server reads the version, then refuses).
        let raw = encode_msg(&RvMsg::Social(SoMsg::Hello { version: 999, body: vec![1, 2, 3] }));
        assert!(matches!(decode_msg(&raw), Ok(RvMsg::Social(SoMsg::Hello { version: 999, .. }))));
        // The frozen refusal layout: id, u16 version, string.
        let raw = encode_msg(&RvMsg::Social(SoMsg::Refused { server_version: 1, reason: "x".into() }));
        assert_eq!(&raw[2..5], &[MSG_SOCIAL_REFUSED, 1, 0]);
    }

    /// The server log names a player as typed, not by the lowercase key.
    #[test]
    fn the_opt_out_log_line_keeps_the_typed_name() {
        let mut s = Store::default();
        s.opted.insert("dave".into(), "DaVe".into());
        assert_eq!(opted_out_line(s.display("dave")), "social: DaVe opted out of friends (stored lines deleted)");
    }

    #[test]
    fn social_store_roundtrips_and_rejects_garbage() {
        let dir = std::env::temp_dir().join(format!("farust_social_store_{}_{}", std::process::id(), generate_token()));
        let mut s = Store::default();
        s.opted.insert("ash".into(), "Ash".into());
        s.opted.insert("birch".into(), "Birch".into());
        s.friends.insert(pair("birch", "ash"));
        s.requests.insert(("ash".into(), "cedar".into()));
        s.save(&dir).unwrap();
        assert_eq!(Store::load(&dir).unwrap(), s);
        let text = fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        assert_eq!(text, "FARSO1\no Ash\no Birch\nf ash birch\nr ash cedar\n");
        let seen = super::super::assert_lines_declared(STORE_FILE, text.strip_prefix("FARSO1\n").unwrap());
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), vec!["f", "o", "r"]);
        fs::write(dir.join(STORE_FILE), "FARSO1\nf ash ../etc\n").unwrap();
        assert!(Store::load(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    fn connect(rv: &str, name: &str, opt_in: bool) -> Result<SocialClient, String> {
        SocialClient::connect(rv, name, crate::ranked::tests::test_key(name), Presence::Menu, opt_in)
    }

    /// Friends are opt-in and mutual, key-bound, persisted, and opting out deletes them.
    #[test]
    fn friends_are_opt_in_mutual_key_bound_and_deleted_on_opt_out() {
        let (srv, dir) = test_server("social_friends", |_| {});
        let rv = srv.local_addr().to_string();
        let err = connect(&rv, "Ash", false).err().unwrap();
        assert!(err.starts_with(NOT_OPTED_IN), "{err}");
        let ash = connect(&rv, "Ash", true).unwrap();
        // The name is bound to Ash's key (shared with the ranked queue).
        let stolen = SocialClient::connect(&rv, "ash", 12345, Presence::Menu, true).err().unwrap();
        assert!(stolen.contains("another player key"), "{stolen}");
        // Requests to unknown and to not-opted-in names get the same answer.
        let e1 = ash.add_friend("Nobody").unwrap_err();
        // Lurker has a ranked name but never opted in to friends.
        let (q, _) = crate::rendezvous::QueueSession::join(&rv, QueueMode::OneVsOne, "Lurker", 9, None).unwrap();
        q.leave();
        let e2 = ash.add_friend("Lurker").unwrap_err();
        assert!(e1.starts_with(NOT_ACCEPTING) && e2.starts_with(NOT_ACCEPTING), "{e1} / {e2}");
        assert_eq!(e1.replace("Nobody", "X"), e2.replace("Lurker", "X"));
        assert!(ash.add_friend("ash").is_err(), "no self-friendship");

        let birch = connect(&rv, "Birch", true).unwrap();
        ash.add_friend("birch").unwrap();
        let s = ash.state().unwrap();
        assert_eq!((s.outgoing.clone(), s.friends.len()), (vec!["Birch".to_string()], 0));
        let s = birch.wait_until(Duration::from_secs(5), "the request", |s| !s.incoming.is_empty()).unwrap();
        assert_eq!(s.incoming, vec!["Ash".to_string()]);
        birch.add_friend("Ash").unwrap();
        let s = ash.wait_until(Duration::from_secs(5), "the friendship", |s| s.is_friend("Birch")).unwrap();
        assert_eq!(s.friend("birch").unwrap().presence, Presence::Menu);
        assert!(s.outgoing.is_empty() && birch.state().unwrap().incoming.is_empty());
        // Presence: only friends see it, and it goes offline with the session.
        birch.set_presence(Presence::Watching).unwrap();
        ash.wait_until(Duration::from_secs(5), "watching", |s| {
            s.friend("Birch").unwrap().presence == Presence::Watching
        })
        .unwrap();
        drop(birch);
        ash.wait_until(Duration::from_secs(5), "offline", |s| s.friend("Birch").unwrap().presence == Presence::Offline)
            .unwrap();

        // Persisted across a restart (same ratings dir); presence is not.
        drop(ash);
        drop(srv);
        let srv = RendezvousServer::bind_with_config(
            "127.0.0.1:0",
            ReplayStoreConfig { dir: dir.join("replays"), ..Default::default() },
            MatchmakingConfig { ratings_dir: dir.clone(), ..Default::default() },
        )
        .unwrap();
        let rv = srv.local_addr().to_string();
        let ash = connect(&rv, "Ash", false).unwrap();
        let s = ash.wait_until(Duration::from_secs(5), "state", |_| true).unwrap();
        assert_eq!(s.friends, vec![Friend { name: "Birch".into(), presence: Presence::Offline }]);
        // Opt-out deletes every line naming Ash and ends the session.
        ash.opt_out().unwrap();
        ash.wait_until(Duration::from_secs(5), "close", |_| false).unwrap_err();
        assert!(ash.closed().unwrap().contains("opted out"));
        let text = fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        assert!(!text.to_ascii_lowercase().contains("ash"), "{text}");
        assert_eq!(text, "FARSO1\no Birch\n");
        let birch = connect(&rv, "Birch", false).unwrap();
        assert!(birch.add_friend("Ash").unwrap_err().starts_with(NOT_ACCEPTING));
        drop((ash, birch, srv));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Mismatched versions are refused with a clear message on both sides; an old server
    /// (no social ids) is reported as such.
    #[test]
    fn mismatched_social_versions_are_refused_cleanly() {
        let (srv, dir) = test_server("social_version", |_| {});
        let rv = srv.local_addr().to_string();
        let body = HelloBody { name: "Ash".into(), key: 1, presence: Presence::Menu, opt_in: true }.encode();
        let e = SocialClient::connect_raw(&rv, "Ash", SOCIAL_VERSION + 1, body).err().unwrap();
        assert!(e.contains("friends protocol mismatch") && e.contains("this rendezvous is older"), "{e}");
        let e = SocialClient::connect_raw(&rv, "Ash", 0, vec![0xff; 3]).err().unwrap();
        assert!(e.contains("client v0") && e.contains("your farust is older"), "{e}");
        let e = SocialClient::connect_raw(&rv, "Ash", SOCIAL_VERSION, vec![1, 2]).err().unwrap();
        assert!(e.starts_with("bad social hello"), "{e}");
        // A pre-Phase-106 server answers id 60 with "unknown rendezvous message".
        let old = TcpListener::bind("127.0.0.1:0").unwrap();
        let old_addr = old.local_addr().unwrap().to_string();
        let h = std::thread::spawn(move || {
            // Phase 4b: the client first tries the secure sign-in (an old server does not know
            // it either), then falls back to the plain hello on a new connection.
            let (mut s, _) = old.accept().unwrap();
            let raw = rv_read_frame_from(&mut s).unwrap();
            assert_eq!(raw[2], auth::MSG_AUTH_HELLO);
            send_msg(&mut s, &RvMsg::Error(format!("unknown rendezvous message {}", raw[2]))).unwrap();
            let (mut s, _) = old.accept().unwrap();
            let raw = rv_read_frame_from(&mut s).unwrap();
            assert_eq!(raw[2], MSG_SOCIAL_HELLO);
            send_msg(&mut s, &RvMsg::Error(format!("unknown rendezvous message {}", raw[2]))).unwrap();
        });
        let e = connect(&old_addr, "Ash", true).err().unwrap();
        assert!(e.contains("does not support friends"), "{e}");
        h.join().unwrap();
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Parties need friendship and an online friend; game invites carry the lobby's code.
    #[test]
    fn parties_and_game_invites_follow_the_rules() {
        let (srv, dir) = test_server("social_party", |_| {});
        let rv = srv.local_addr().to_string();
        let names = ["Ash", "Birch", "Cedar"];
        let cs: Vec<SocialClient> = names.iter().map(|n| connect(&rv, n, true).unwrap()).collect();
        let (ash, birch, cedar) = (&cs[0], &cs[1], &cs[2]);
        assert!(ash.party_invite("Birch").unwrap_err().contains("not your friend"));
        ash.add_friend("Birch").unwrap();
        birch.add_friend("Ash").unwrap();
        ash.add_friend("Cedar").unwrap();
        cedar.add_friend("Ash").unwrap();
        cedar.set_presence(Presence::Offline).unwrap();
        assert!(ash.party_invite("Cedar").unwrap_err().contains("offline"), "appear-offline friends cannot be invited");
        cedar.set_presence(Presence::Menu).unwrap();
        assert!(ash.party_queue(QueueMode::TwoVsTwo).unwrap_err().contains("not in a party"));
        ash.party_invite("Birch").unwrap();
        ash.party_invite("Cedar").unwrap();
        let s = ash.state().unwrap();
        let p = s.party.clone().unwrap();
        assert_eq!((p.leader.as_str(), p.members.len()), ("Ash", 1));
        assert!(ash.party_queue(QueueMode::TwoVsTwo).unwrap_err().contains("no other member"));
        birch.wait_until(Duration::from_secs(5), "invite", |s| s.party_invites == ["Ash"]).unwrap();
        birch.party_accept("Ash").unwrap();
        let s = birch.state().unwrap();
        assert_eq!(s.party.as_ref().unwrap().members, ["Ash", "Birch"]);
        // Full: Cedar's open invite cannot be used; Birch cannot invite (not the leader).
        assert!(cedar.party_accept("Ash").unwrap_err().contains("full"));
        assert!(birch.party_invite("Ash").unwrap_err().contains("leader"));
        assert!(ash.party_queue(QueueMode::OneVsOne).unwrap_err().contains("cannot queue 1v1"));
        ash.party_queue(QueueMode::TwoVsTwo).unwrap();
        birch.wait_until(Duration::from_secs(5), "queued", |s| s.party.as_ref().unwrap().queue.is_some()).unwrap();
        // Leaving a queued party unqueues it; Cedar's invite is still open, so Ash keeps a
        // one-member party.
        birch.party_leave().unwrap();
        let s = ash
            .wait_until(Duration::from_secs(5), "leave", |s| s.party.as_ref().is_some_and(|p| p.members.len() == 1))
            .unwrap();
        assert_eq!(s.party.unwrap().queue, None);
        assert!(birch.state().unwrap().party.is_none());
        cedar.party_accept("Ash").unwrap();
        ash.party_leave().unwrap();
        cedar.wait_until(Duration::from_secs(5), "disband", |s| s.party.is_none()).unwrap();

        // Game invites: only friends, only for a registered lobby; the friend gets its code.
        assert!(ash.game_invite("Birch", "ABCD-EFGH").unwrap_err().contains("no open lobby"));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let reg = HostRegistration::register(
            &rv,
            listener.local_addr().unwrap(),
            "Ash",
            "SCMP_009",
            Duration::from_secs(2),
            Box::new(|_, _| {}),
        )
        .unwrap();
        assert!(birch.game_invite("Cedar", &reg.code).unwrap_err().contains("not your friend"));
        ash.game_invite("Birch", &reg.code).unwrap();
        let s = birch.wait_until(Duration::from_secs(5), "game invite", |s| !s.game_invites.is_empty()).unwrap();
        let g = &s.game_invites[0];
        assert_eq!((g.from.as_str(), g.code.as_str(), g.map_id.as_str()), ("Ash", reg.code.as_str(), "SCMP_009"));
        birch.request(SocialReq::DismissInvite(reg.code.clone())).unwrap();
        assert!(birch.state().unwrap().game_invites.is_empty());
        // Unfriending drops invites both ways.
        ash.game_invite("Birch", &reg.code).unwrap();
        birch.wait_until(Duration::from_secs(5), "game invite", |s| !s.game_invites.is_empty()).unwrap();
        birch.remove_friend("Ash").unwrap();
        let s = birch.state().unwrap();
        assert!(s.game_invites.is_empty() && !s.is_friend("Ash"));
        drop(reg);
        drop(cs);
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Launcher plan phase 4 exit test: two installs (each with its own random key file) add each
    /// other, one invites the other to its lobby, the friend joins through the invite's code, and
    /// a third install that takes the same name is refused.
    #[test]
    fn two_installs_befriend_invite_and_join_and_the_name_cannot_be_taken() {
        use std::io::{Read, Write};
        let (srv, dir) = test_server("social_launcher_gate", |_| {});
        let rv = srv.local_addr().to_string();
        let keys = std::env::temp_dir().join(format!("farust_gate_keys_{}_{}", std::process::id(), generate_token()));
        let install_key = |n: &str| crate::ranked::tests::fresh_install_key(&keys.join(n));
        let (key_a, key_b, key_x) = (install_key("a"), install_key("b"), install_key("x"));
        assert!(key_a != key_b && key_b != key_x && key_a != key_x, "installs get different keys");

        let ash = SocialClient::connect(&rv, "Ash", key_a, Presence::Menu, true).unwrap();
        let birch = SocialClient::connect(&rv, "Birch", key_b, Presence::Menu, true).unwrap();
        ash.add_friend("Birch").unwrap();
        birch.wait_until(Duration::from_secs(5), "the request", |s| s.incoming == ["Ash"]).unwrap();
        birch.add_friend("Ash").unwrap();
        ash.wait_until(Duration::from_secs(5), "the friendship", |s| s.is_friend("Birch")).unwrap();

        // The impostor: another install, the same name (any case), also for friends and for the queue.
        for name in ["Ash", "ASH", "ash"] {
            let e = SocialClient::connect(&rv, name, key_x, Presence::Menu, true).err().unwrap();
            assert!(e.contains("another player key"), "{e}");
        }
        match QueueSession::join(&rv, QueueMode::OneVsOne, "Birch", key_a, None) {
            Ok(_) => panic!("a second install must not queue as Birch"),
            Err(e) => assert!(e.contains("another player key"), "{e}"),
        }
        // The real owner still gets in (a new session replaces the old one).
        let ash = SocialClient::connect(&rv, "ash", key_a, Presence::Menu, true).unwrap();

        // Ash opens a lobby and invites Birch; Birch joins through the invite.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let reg = HostRegistration::register(
            &rv,
            listener.local_addr().unwrap(),
            "Ash",
            "SCMP_001",
            Duration::from_secs(2),
            Box::new(|_, _| {}),
        )
        .unwrap();
        ash.game_invite("Birch", &reg.code).unwrap();
        let s = birch.wait_until(Duration::from_secs(5), "game invite", |s| !s.game_invites.is_empty()).unwrap();
        let invite = s.game_invites[0].clone();
        assert_eq!((invite.from.as_str(), invite.code.as_str()), ("Ash", reg.code.as_str()));
        let (mut joined, _via) = crate::rendezvous::connect_via_code_pref(
            &rv,
            &invite.code,
            crate::rendezvous::PathPref::Direct,
            Duration::from_secs(2),
        )
        .unwrap();
        let (mut host_side, _) = listener.accept().unwrap();
        host_side.write_all(b"hi").unwrap();
        let mut buf = [0u8; 2];
        joined.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"hi");
        drop((ash, birch, reg, srv));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&keys);
    }
}
