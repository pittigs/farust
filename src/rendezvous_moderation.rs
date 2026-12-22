//! Phase 110: moderation and safety on the rendezvous server.
//!
//! - **Reports**: a signed-in player (ranked name + per-install key, as for the queue) reports
//!   another name with a category, where it happened (lobby / game / post-game / friends) and
//!   optional evidence references: a ranked match id, a shared replay code, a short chat
//!   excerpt and a note. Stored for moderators ([`REPORT_RETENTION`]), never shown to the
//!   reported player.
//! - **Blocks** (per account): a blocked name cannot send you friend requests, party or game
//!   invites; blocking ends a friendship, pending requests and invites both ways. Clients hide
//!   the lobby and in-game chat of names on their block list ([`crate::chat_filter`]).
//! - **Rate limits** ([`Action`]): lobby creation (per address), friend requests, invites,
//!   queue joins and report submissions (per name), all in memory. Lobby chat is limited by the
//!   lobby host (`net_lobby`), in-game chat by the lockstep host ([`crate::chat::ChatThrottle`]).
//! - **Bans** (with expiry) and **cleared names**: a banned name cannot queue, sign in to
//!   friends, publish mods or file reports; a cleared name lost everything stored about it and
//!   cannot be claimed again.
//! - **Fake ranked results**: reports that disagree (outcome, tick or final hash) void the
//!   match as before (Phase 83) and are now also **flagged**: the server files a
//!   [`ReportCategory::ResultMismatch`] report with every seat's claim for the moderators.
//! - **Admin tools** (`farust rendezvous admin ...`): list / resolve reports, ban / unban with
//!   expiry, remove a lobby, clear a name and read the audit log. Admin requests carry the
//!   token from `admin.token` in the ratings directory and are only accepted from loopback.
//!
//! Wire: ids `90..=94` (Phases 107/108 own `70..=89`). Requests carry [`MODERATION_VERSION`]
//! ahead of a length-prefixed body, so any server reads the version and answers a mismatch
//! with `ModRefused { server_version, reason }` (frozen encoding). A pre-110 server answers id
//! 90 with `unknown rendezvous message`, which the client reports as "does not support
//! reports & blocks".
//!
//! Stored fields: [`STORED_RECORDS`] (checked against `docs/PRIVACY.md` by a test).

use super::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) const MSG_MOD_REQUEST: u8 = 90;
const MSG_MOD_REPLY: u8 = 91;
const MSG_MOD_REFUSED: u8 = 92;
const MSG_ADMIN_REQUEST: u8 = 93;
pub(super) const MSG_ADMIN_REPLY: u8 = 94;

/// Version of the moderation request bodies (bumped on any change to 90/91/93/94 bodies;
/// the version prefix and 92 never change).
pub const MODERATION_VERSION: u16 = 1;
/// Start of every rate-limit refusal.
pub const RATE_LIMITED: &str = "rate limit";
/// Start of the refusal a banned name gets.
pub const BANNED: &str = "banned";
/// Reporter shown for reports the server files itself (result mismatches).
pub const SERVER_REPORTER: &str = "-";
/// Reports are deleted this long after they were filed (resolved or not).
pub const REPORT_RETENTION: Duration = Duration::from_secs(180 * 24 * 3600);
/// Audit log lines are deleted after this.
pub const AUDIT_RETENTION: Duration = Duration::from_secs(365 * 24 * 3600);
/// Most blocks per player.
pub const MAX_BLOCKS: usize = 500;
/// Chat excerpt attached to a report: lines and characters per line.
pub const MAX_EXCERPT_LINES: usize = 20;
pub const MAX_EXCERPT_CHARS: usize = 200;
/// Longest report note / ban reason.
pub const MAX_NOTE_CHARS: usize = 500;
const MAX_REPLAY_REF: usize = 64;
const STORE_FILE: &str = "moderation.farust-mod";
const STORE_MAGIC: &str = "FARMD1";
const AUDIT_FILE: &str = "moderation-audit.log";
const TOKEN_FILE: &str = "admin.token";
/// Most lines one admin reply carries.
const MAX_ADMIN_LINES: usize = 5000;

// ---------------------------------------------------------------------------
// Stored record registry (the privacy notice is checked against it)
// ---------------------------------------------------------------------------

/// One kind of line a rendezvous store writes to disk: `file`, the line `tag` (first token;
/// for `matches.log` the `status=` value) and the field names in line order.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))]
pub struct StoredRecord {
    pub file: &'static str,
    pub tag: &'static str,
    pub fields: &'static [&'static str],
}

#[cfg_attr(not(test), allow(dead_code))]
const fn rec(file: &'static str, tag: &'static str, fields: &'static [&'static str]) -> StoredRecord {
    StoredRecord { file, tag, fields }
}

/// Every record type the rendezvous persists (all stores of Phases 47/83/84/87/106/110).
/// `docs/PRIVACY.md` must list each one (file, tag and every field on one table row); each
/// store's tests check that what it writes matches its entries here.
#[cfg_attr(not(test), allow(dead_code))]
pub const STORED_RECORDS: &[StoredRecord] = &[
    // Phase 83 ratings and name bindings.
    rec("ratings.farust-ratings", "k", &["name", "key_hash"]),
    rec("ratings.farust-ratings", "r", &["mode", "name", "mu", "sigma", "games", "wins", "losses", "draws"]),
    // Phase 83 match log (`TIME key=value ...`).
    rec("matches.log", "void", &["time", "match", "mode", "map", "seed", "status", "reason", "players"]),
    rec(
        "matches.log",
        "rated",
        &["time", "match", "mode", "map", "seed", "status", "outcome", "tick", "hash", "players"],
    ),
    // Phase 84 opt-in profiles.
    rec("profiles.farust-profiles", "p", &["name", "since"]),
    rec(
        "profiles.farust-profiles",
        "h",
        &[
            "name",
            "mode",
            "time",
            "match_id",
            "result",
            "mu_before",
            "sigma_before",
            "mu_after",
            "sigma_after",
            "team",
            "map",
            "faction",
            "teammates",
            "opponents",
        ],
    ),
    rec("profiles.farust-profiles", "f", &["name", "mode", "faction", "games", "wins", "losses", "draws"]),
    // Phase 87 mod index.
    rec("index.farust-mods", "e", &["sha256", "publisher", "published_at", "downloads"]),
    // SEB-44: a yanked (hidden, kept) index entry.
    rec("index.farust-mods", "y", &["sha256", "publisher", "published_at", "downloads"]),
    // Phase 106 friends.
    rec("social.farust-social", "o", &["name"]),
    rec("social.farust-social", "f", &["name_a", "name_b"]),
    rec("social.farust-social", "r", &["from", "to"]),
    // Phase 110 moderation.
    rec(STORE_FILE, "i", &["next_report_id"]),
    rec(STORE_FILE, "b", &["blocker", "blocked"]),
    rec(STORE_FILE, "n", &["name", "since", "until", "reason"]),
    rec(STORE_FILE, "x", &["name", "since"]),
    rec(
        STORE_FILE,
        "p",
        &[
            "id",
            "time",
            "reporter",
            "target",
            "category",
            "context",
            "match_id",
            "replay",
            "note",
            "chat",
            "status",
            "resolution",
        ],
    ),
    rec(AUDIT_FILE, "audit", &["time", "action", "details"]),
    rec(TOKEN_FILE, "token", &["admin_token"]),
];

/// Checks that every line of `text` (one store file, magic line already removed) is a
/// declared record of `file` with the declared number of fields (test helper for the stores).
#[cfg(test)]
pub(crate) fn assert_lines_declared(file: &str, text: &str) -> BTreeSet<&'static str> {
    let mut seen = BTreeSet::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let r = STORED_RECORDS
            .iter()
            .find(|r| r.file == file && r.tag == tokens[0])
            .unwrap_or_else(|| panic!("{file}: undeclared record line '{line}' (add it to STORED_RECORDS)"));
        assert_eq!(tokens.len() - 1, r.fields.len(), "{file}: '{line}' does not match {:?}", r.fields);
        seen.insert(r.tag);
    }
    seen
}

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReportCategory {
    Harassment,
    Cheating,
    OffensiveName,
    Spam,
    /// Intentional feeding, AFK, team sabotage.
    Griefing,
    Other,
    /// Filed by the server: ranked reports disagreed (outcome / tick / final hash).
    ResultMismatch,
}

impl ReportCategory {
    pub const ALL: [Self; 7] = [
        Self::Harassment,
        Self::Cheating,
        Self::OffensiveName,
        Self::Spam,
        Self::Griefing,
        Self::Other,
        Self::ResultMismatch,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Harassment => "harassment",
            Self::Cheating => "cheating",
            Self::OffensiveName => "offensive-name",
            Self::Spam => "spam",
            Self::Griefing => "griefing",
            Self::Other => "other",
            Self::ResultMismatch => "result-mismatch",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.label().eq_ignore_ascii_case(s.trim()))
    }
    /// Players may file every category except the server's own result flags.
    pub fn player_may_file(self) -> bool {
        self != Self::ResultMismatch
    }
    fn byte(self) -> u8 {
        Self::ALL.iter().position(|&c| c == self).unwrap_or(0) as u8
    }
    fn from_byte(b: u8) -> Result<Self, String> {
        Self::ALL.get(b as usize).copied().ok_or_else(|| format!("unknown report category {b}"))
    }
}

/// Where the reported behaviour happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReportContext {
    Lobby,
    Game,
    PostGame,
    Friends,
    Other,
}

impl ReportContext {
    pub const ALL: [Self; 5] = [Self::Lobby, Self::Game, Self::PostGame, Self::Friends, Self::Other];
    pub fn label(self) -> &'static str {
        match self {
            Self::Lobby => "lobby",
            Self::Game => "game",
            Self::PostGame => "post-game",
            Self::Friends => "friends",
            Self::Other => "other",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.label().eq_ignore_ascii_case(s.trim()))
    }
    fn byte(self) -> u8 {
        Self::ALL.iter().position(|&c| c == self).unwrap_or(0) as u8
    }
    fn from_byte(b: u8) -> Result<Self, String> {
        Self::ALL.get(b as usize).copied().ok_or_else(|| format!("unknown report context {b}"))
    }
}

/// What a player submits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportDraft {
    pub target: String,
    pub category: ReportCategory,
    pub context: ReportContext,
    /// Ranked match id (0 = none).
    pub match_id: u64,
    /// Shared replay code or clip link (empty = none).
    pub replay: String,
    /// Chat excerpt (most recent lines, `name: text`).
    pub chat: Vec<String>,
    pub note: String,
}

impl ReportDraft {
    pub fn new(target: &str, category: ReportCategory, context: ReportContext) -> Self {
        Self {
            target: target.to_string(),
            category,
            context,
            match_id: 0,
            replay: String::new(),
            chat: Vec::new(),
            note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportStatus {
    Open,
    Resolved,
}

/// A stored report (what moderators see).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub id: u64,
    /// Unix seconds.
    pub time: u64,
    /// Reporter name, or [`SERVER_REPORTER`].
    pub reporter: String,
    pub draft: ReportDraft,
    pub status: ReportStatus,
    pub resolution: String,
}

/// A player's moderation request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModReq {
    Report(ReportDraft),
    Block(String),
    Unblock(String),
    /// The caller's block list.
    Blocks,
}

/// An operator command (`farust rendezvous admin ...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminCmd {
    /// Reports, newest first (`all` = include resolved).
    Reports {
        all: bool,
    },
    Resolve {
        id: u64,
        note: String,
    },
    /// `secs` 0 = permanent.
    Ban {
        name: String,
        secs: u64,
        reason: String,
    },
    Unban {
        name: String,
    },
    Bans,
    RemoveLobby {
        code: String,
    },
    /// Deletes everything stored about the name and reserves it.
    ClearName {
        name: String,
    },
    Audit {
        limit: u32,
    },
}

/// Server-side rate-limited actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    /// Invite-code registration (a new lobby), per client address.
    LobbyCreate,
    FriendRequest,
    /// Party and game invites.
    Invite,
    QueueJoin,
    /// Phase 274: queue joins counted per address (fresh names must not
    /// bypass the per-name limit; the allowance is venue-sized).
    QueueJoinIp,
    Report,
    // Phase 274: one action per remaining first-message class, keyed by address.
    Lookup,
    ServerInfo,
    RelayRequest,
    Punch,
    ReplayUpload,
    ReplayDownload,
    ModPublish,
    ModQuery,
    RatingsQuery,
    ProfileAccess,
    LobbyQuery,
    LobbyPublish,
    BroadcastOpen,
    BroadcastQuery,
    TournamentAccess,
    SocialHello,
    GenericQuery,
    /// Launcher plan phase 4b: secure sign-in attempts, and the failed ones, per address.
    AuthAttempt,
    AuthFail,
}

impl Action {
    /// `(max, per)`: at most `max` actions within any `per` window.
    pub fn limit(self) -> (usize, Duration) {
        match self {
            Self::LobbyCreate => (10, Duration::from_secs(60)),
            Self::FriendRequest => (20, Duration::from_secs(600)),
            Self::Invite => (30, Duration::from_secs(600)),
            Self::QueueJoin => (12, Duration::from_secs(60)),
            Self::QueueJoinIp => (600, Duration::from_secs(60)),
            Self::Report => (10, Duration::from_secs(3600)),
            // Phase 274 defaults (per address per minute): far above normal
            // play (a client polls or looks up a few times a minute), far
            // below connection-speed floods.
            Self::Lookup => (1200, Duration::from_secs(60)),
            Self::ServerInfo => (1200, Duration::from_secs(60)),
            Self::RelayRequest => (300, Duration::from_secs(60)),
            Self::Punch => (1200, Duration::from_secs(60)),
            Self::ReplayUpload => (30, Duration::from_secs(60)),
            Self::ReplayDownload => (300, Duration::from_secs(60)),
            Self::ModPublish => (20, Duration::from_secs(60)),
            Self::ModQuery => (600, Duration::from_secs(60)),
            Self::RatingsQuery => (600, Duration::from_secs(60)),
            Self::ProfileAccess => (300, Duration::from_secs(60)),
            Self::LobbyQuery => (600, Duration::from_secs(60)),
            Self::LobbyPublish => (300, Duration::from_secs(60)),
            Self::BroadcastOpen => (60, Duration::from_secs(60)),
            Self::BroadcastQuery => (600, Duration::from_secs(60)),
            Self::TournamentAccess => (300, Duration::from_secs(60)),
            Self::SocialHello => (300, Duration::from_secs(60)),
            Self::GenericQuery => (600, Duration::from_secs(60)),
            Self::AuthAttempt => (600, Duration::from_secs(60)),
            Self::AuthFail => (30, Duration::from_secs(60)),
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::LobbyCreate => "lobbies created",
            Self::FriendRequest => "friend requests",
            Self::Invite => "invites",
            Self::QueueJoin => "queue joins",
            Self::QueueJoinIp => "queue joins from this address",
            Self::Report => "reports",
            Self::Lookup => "invite lookups",
            Self::ServerInfo => "server-info queries",
            Self::RelayRequest => "relay requests",
            Self::Punch => "hole-punch requests",
            Self::ReplayUpload => "replay uploads",
            Self::ReplayDownload => "replay downloads",
            Self::ModPublish => "mod publishes",
            Self::ModQuery => "mod queries",
            Self::RatingsQuery => "ratings queries",
            Self::ProfileAccess => "profile requests",
            Self::LobbyQuery => "lobby queries",
            Self::LobbyPublish => "lobby publishes",
            Self::BroadcastOpen => "broadcast opens",
            Self::BroadcastQuery => "broadcast queries",
            Self::TournamentAccess => "tournament requests",
            Self::SocialHello => "friend sessions",
            Self::GenericQuery => "server requests",
            Self::AuthAttempt => "sign-in attempts",
            Self::AuthFail => "failed sign-ins",
        }
    }
}

// ---------------------------------------------------------------------------
// Wire
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MoMsg {
    /// A player request: `body` is version-specific ([`RequestBody`] for v1).
    Request { version: u16, body: Vec<u8> },
    /// Answer to `Request` ([`ReplyBody`] for v1).
    Reply { version: u16, body: Vec<u8> },
    /// Version mismatch or unreadable body (frozen encoding).
    Refused { server_version: u16, reason: String },
    /// An operator request ([`AdminBody`] for v1).
    Admin { version: u16, body: Vec<u8> },
    /// Answer to `Admin` ([`AdminReplyBody`] for v1).
    AdminReply { version: u16, body: Vec<u8> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RequestBody {
    pub(super) name: String,
    pub(super) key: u64,
    pub(super) req: ModReq,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct ReplyBody {
    /// Empty = done.
    pub(super) error: String,
    /// Id of a filed report.
    pub(super) id: u64,
    /// The block list (after a block / unblock / list).
    pub(super) names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AdminBody {
    pub(super) token: String,
    pub(super) cmd: AdminCmd,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct AdminReplyBody {
    pub(super) error: String,
    pub(super) lines: Vec<String>,
}

fn write_list(out: &mut Vec<u8>, v: &[String]) {
    let n = v.len().min(u16::MAX as usize);
    write_u16(out, n as u16);
    for s in &v[..n] {
        write_str(out, s);
    }
}

fn read_list(data: &[u8], pos: &mut usize, max: usize, what: &str) -> Result<Vec<String>, String> {
    let n = read_u16(data, pos)? as usize;
    if n > max {
        return Err(format!("{what} list of {n} entries (max {max})"));
    }
    (0..n).map(|_| read_str(data, pos)).collect()
}

fn finish<T>(v: T, data: &[u8], pos: usize, what: &str) -> Result<T, String> {
    if pos != data.len() {
        return Err(format!("trailing bytes in {what}"));
    }
    Ok(v)
}

impl RequestBody {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, &self.name);
        out.extend_from_slice(&self.key.to_le_bytes());
        match &self.req {
            ModReq::Report(d) => {
                out.extend([1, d.category.byte(), d.context.byte()]);
                write_str(&mut out, &d.target);
                out.extend_from_slice(&d.match_id.to_le_bytes());
                write_str(&mut out, &d.replay);
                write_list(&mut out, &d.chat);
                write_str(&mut out, &d.note);
            }
            ModReq::Block(n) => {
                out.push(2);
                write_str(&mut out, n);
            }
            ModReq::Unblock(n) => {
                out.push(3);
                write_str(&mut out, n);
            }
            ModReq::Blocks => out.push(4),
        }
        out
    }
    pub(super) fn decode(data: &[u8]) -> Result<Self, String> {
        let mut pos = 0;
        let name = read_str(data, &mut pos)?;
        let key = read_u64(data, &mut pos)?;
        let req = match read_u8(data, &mut pos)? {
            1 => {
                let category = ReportCategory::from_byte(read_u8(data, &mut pos)?)?;
                let context = ReportContext::from_byte(read_u8(data, &mut pos)?)?;
                ModReq::Report(ReportDraft {
                    category,
                    context,
                    target: read_str(data, &mut pos)?,
                    match_id: read_u64(data, &mut pos)?,
                    replay: read_str(data, &mut pos)?,
                    chat: read_list(data, &mut pos, MAX_EXCERPT_LINES, "chat excerpt")?,
                    note: read_str(data, &mut pos)?,
                })
            }
            2 => ModReq::Block(read_str(data, &mut pos)?),
            3 => ModReq::Unblock(read_str(data, &mut pos)?),
            4 => ModReq::Blocks,
            other => return Err(format!("unknown moderation request {other}")),
        };
        finish(Self { name, key, req }, data, pos, "moderation request")
    }
}

impl ReplyBody {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, &self.error);
        out.extend_from_slice(&self.id.to_le_bytes());
        write_list(&mut out, &self.names);
        out
    }
    pub(super) fn decode(data: &[u8]) -> Result<Self, String> {
        let mut pos = 0;
        let v = Self {
            error: read_str(data, &mut pos)?,
            id: read_u64(data, &mut pos)?,
            names: read_list(data, &mut pos, MAX_BLOCKS, "block")?,
        };
        finish(v, data, pos, "moderation reply")
    }
}

impl AdminBody {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, &self.token);
        match &self.cmd {
            AdminCmd::Reports { all } => out.extend([1, *all as u8]),
            AdminCmd::Resolve { id, note } => {
                out.push(2);
                out.extend_from_slice(&id.to_le_bytes());
                write_str(&mut out, note);
            }
            AdminCmd::Ban { name, secs, reason } => {
                out.push(3);
                write_str(&mut out, name);
                out.extend_from_slice(&secs.to_le_bytes());
                write_str(&mut out, reason);
            }
            AdminCmd::Unban { name } => {
                out.push(4);
                write_str(&mut out, name);
            }
            AdminCmd::Bans => out.push(5),
            AdminCmd::RemoveLobby { code } => {
                out.push(6);
                write_str(&mut out, code);
            }
            AdminCmd::ClearName { name } => {
                out.push(7);
                write_str(&mut out, name);
            }
            AdminCmd::Audit { limit } => {
                out.push(8);
                out.extend_from_slice(&limit.to_le_bytes());
            }
        }
        out
    }
    pub(super) fn decode(data: &[u8]) -> Result<Self, String> {
        let mut pos = 0;
        let token = read_str(data, &mut pos)?;
        let cmd = match read_u8(data, &mut pos)? {
            1 => AdminCmd::Reports { all: read_u8(data, &mut pos)? != 0 },
            2 => AdminCmd::Resolve { id: read_u64(data, &mut pos)?, note: read_str(data, &mut pos)? },
            3 => AdminCmd::Ban {
                name: read_str(data, &mut pos)?,
                secs: read_u64(data, &mut pos)?,
                reason: read_str(data, &mut pos)?,
            },
            4 => AdminCmd::Unban { name: read_str(data, &mut pos)? },
            5 => AdminCmd::Bans,
            6 => AdminCmd::RemoveLobby { code: read_str(data, &mut pos)? },
            7 => AdminCmd::ClearName { name: read_str(data, &mut pos)? },
            8 => AdminCmd::Audit { limit: read_u32(data, &mut pos)? },
            other => return Err(format!("unknown admin command {other}")),
        };
        finish(Self { token, cmd }, data, pos, "admin request")
    }
}

impl AdminReplyBody {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, &self.error);
        write_list(&mut out, &self.lines);
        out
    }
    pub(super) fn decode(data: &[u8]) -> Result<Self, String> {
        let mut pos = 0;
        let v = Self { error: read_str(data, &mut pos)?, lines: read_list(data, &mut pos, MAX_ADMIN_LINES, "admin")? };
        finish(v, data, pos, "admin reply")
    }
}

pub(super) fn encode(out: &mut Vec<u8>, m: &MoMsg) {
    let (id, version, body) = match m {
        MoMsg::Request { version, body } => (MSG_MOD_REQUEST, version, body),
        MoMsg::Reply { version, body } => (MSG_MOD_REPLY, version, body),
        MoMsg::Admin { version, body } => (MSG_ADMIN_REQUEST, version, body),
        MoMsg::AdminReply { version, body } => (MSG_ADMIN_REPLY, version, body),
        MoMsg::Refused { server_version, reason } => {
            out.push(MSG_MOD_REFUSED);
            write_u16(out, *server_version);
            write_str(out, reason);
            return;
        }
    };
    out.push(id);
    write_u16(out, *version);
    write_blob(out, body);
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<MoMsg, String> {
    Ok(match id {
        MSG_MOD_REQUEST => {
            MoMsg::Request { version: read_u16(data, pos)?, body: read_blob(data, pos, "moderation request")? }
        }
        MSG_MOD_REPLY => {
            MoMsg::Reply { version: read_u16(data, pos)?, body: read_blob(data, pos, "moderation reply")? }
        }
        MSG_MOD_REFUSED => MoMsg::Refused { server_version: read_u16(data, pos)?, reason: read_str(data, pos)? },
        MSG_ADMIN_REQUEST => {
            MoMsg::Admin { version: read_u16(data, pos)?, body: read_blob(data, pos, "admin request")? }
        }
        MSG_ADMIN_REPLY => {
            MoMsg::AdminReply { version: read_u16(data, pos)?, body: read_blob(data, pos, "admin reply")? }
        }
        other => return Err(format!("unknown moderation message {other}")),
    })
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

fn lower(name: &str) -> String {
    name.to_ascii_lowercase()
}

pub(super) fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Free text as one whitespace-free token (`%XX` for `%`, whitespace and control
/// characters; `-` = empty).
fn esc(s: &str) -> String {
    if s.is_empty() {
        return "-".into();
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '%' || c == '-' && s.len() == 1 || c.is_whitespace() || c.is_control() {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn unesc(s: &str) -> Result<String, String> {
    if s == "-" {
        return Ok(String::new());
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3).ok_or("truncated escape")?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| "bad escape")?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "escaped text is not UTF-8".into())
}

/// Printable single-line text, at most `max` characters.
fn clean(s: &str, max: usize) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(max).collect::<String>().trim().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Ban {
    name: String,
    since: u64,
    /// Unix seconds; 0 = permanent.
    until: u64,
    reason: String,
}

impl Ban {
    fn active(&self, now: u64) -> bool {
        self.until == 0 || now < self.until
    }
    fn describe(&self, now: u64) -> String {
        let when = if self.until == 0 {
            "permanently".to_string()
        } else {
            format!("for {} more", human_secs(self.until.saturating_sub(now)))
        };
        let why = if self.reason.is_empty() { String::new() } else { format!(": {}", self.reason) };
        format!("{BANNED}: '{}' is banned {when}{why}", self.name)
    }
}

pub(super) fn human_secs(s: u64) -> String {
    match s {
        0..=119 => format!("{s} s"),
        120..=7199 => format!("{} min", s / 60),
        7200..=172_799 => format!("{} h", s / 3600),
        _ => format!("{} days", s / 86_400),
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Store {
    /// (blocker, blocked), lower-case.
    blocks: BTreeSet<(String, String)>,
    /// lower-case name -> ban.
    bans: BTreeMap<String, Ban>,
    /// lower-case name -> (display name, cleared at).
    cleared: BTreeMap<String, (String, u64)>,
    reports: BTreeMap<u64, Report>,
    next_id: u64,
}

impl Store {
    fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(STORE_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self { next_id: 1, ..Self::default() }),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(STORE_MAGIC) {
            return Err(format!("{} is not a {STORE_MAGIC} moderation store", path.display()));
        }
        let bad = |l: &str| format!("bad line in {}: {l}", path.display());
        let num = |v: &str, l: &str| v.parse::<u64>().map_err(|_| bad(l));
        let name = |v: &str, l: &str| if valid_name(v) { Ok(v.to_string()) } else { Err(bad(l)) };
        let mut s = Self { next_id: 1, ..Self::default() };
        for line in lines.filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            match f.as_slice() {
                ["i", n] => s.next_id = num(n, line)?.max(1),
                ["b", a, b] => {
                    s.blocks.insert((lower(&name(a, line)?), lower(&name(b, line)?)));
                }
                ["n", n, since, until, reason] => {
                    let n = name(n, line)?;
                    let ban = Ban {
                        name: n.clone(),
                        since: num(since, line)?,
                        until: num(until, line)?,
                        reason: unesc(reason).map_err(|_| bad(line))?,
                    };
                    s.bans.insert(lower(&n), ban);
                }
                ["x", n, since] => {
                    let n = name(n, line)?;
                    s.cleared.insert(lower(&n), (n, num(since, line)?));
                }
                ["p", id, time, reporter, target, cat, ctx, mid, replay, note, chat, status, resolution] => {
                    let reporter =
                        if *reporter == SERVER_REPORTER { reporter.to_string() } else { name(reporter, line)? };
                    let chat = unesc(chat).map_err(|_| bad(line))?;
                    let r = Report {
                        id: num(id, line)?,
                        time: num(time, line)?,
                        reporter,
                        draft: ReportDraft {
                            target: name(target, line)?,
                            category: ReportCategory::parse(cat).ok_or_else(|| bad(line))?,
                            context: ReportContext::parse(ctx).ok_or_else(|| bad(line))?,
                            match_id: u64::from_str_radix(mid, 16).map_err(|_| bad(line))?,
                            replay: unesc(replay).map_err(|_| bad(line))?,
                            chat: if chat.is_empty() {
                                Vec::new()
                            } else {
                                chat.split('\n').map(str::to_string).collect()
                            },
                            note: unesc(note).map_err(|_| bad(line))?,
                        },
                        status: match *status {
                            "open" => ReportStatus::Open,
                            "resolved" => ReportStatus::Resolved,
                            _ => return Err(bad(line)),
                        },
                        resolution: unesc(resolution).map_err(|_| bad(line))?,
                    };
                    s.next_id = s.next_id.max(r.id + 1);
                    s.reports.insert(r.id, r);
                }
                _ => return Err(bad(line)),
            }
        }
        Ok(s)
    }

    fn render(&self) -> String {
        let mut out = format!("{STORE_MAGIC}\ni {}\n", self.next_id);
        for (a, b) in &self.blocks {
            out.push_str(&format!("b {a} {b}\n"));
        }
        for b in self.bans.values() {
            out.push_str(&format!("n {} {} {} {}\n", b.name, b.since, b.until, esc(&b.reason)));
        }
        for (n, since) in self.cleared.values() {
            out.push_str(&format!("x {n} {since}\n"));
        }
        for r in self.reports.values() {
            let d = &r.draft;
            out.push_str(&format!(
                "p {} {} {} {} {} {} {:016x} {} {} {} {} {}\n",
                r.id,
                r.time,
                r.reporter,
                d.target,
                d.category.label(),
                d.context.label(),
                d.match_id,
                esc(&d.replay),
                esc(&d.note),
                esc(&d.chat.join("\n")),
                match r.status {
                    ReportStatus::Open => "open",
                    ReportStatus::Resolved => "resolved",
                },
                esc(&r.resolution)
            ));
        }
        out
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let path = dir.join(STORE_FILE);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, self.render()).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| format!("cannot store {}: {e}", path.display()))
    }

    /// Drops expired bans and reports past [`REPORT_RETENTION`]; true when anything changed.
    fn purge(&mut self, now: u64) -> bool {
        let (nb, nr) = (self.bans.len(), self.reports.len());
        self.bans.retain(|_, b| b.active(now));
        let keep = REPORT_RETENTION.as_secs();
        self.reports.retain(|_, r| now.saturating_sub(r.time) < keep);
        nb != self.bans.len() || nr != self.reports.len()
    }

    fn blocks_of(&self, l: &str) -> Vec<String> {
        self.blocks.iter().filter(|(a, _)| a == l).map(|(_, b)| b.clone()).collect()
    }
}

// ---------------------------------------------------------------------------
// Rate limits
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Limiter {
    hits: HashMap<(Action, String), VecDeque<Instant>>,
    last_prune: Option<Instant>,
    /// Phase 113: operator override of the per-address lobby limit (`--lobbies-per-ip-per-min`).
    lobby_max: Option<usize>,
}

impl Limiter {
    /// Records one `action` by `who` unless that exceeds its limit.
    fn hit(&mut self, action: Action, who: &str, now: Instant) -> Result<(), String> {
        let (mut max, per) = action.limit();
        if action == Action::LobbyCreate
            && let Some(m) = self.lobby_max
        {
            max = m;
        }
        if self.last_prune.is_none_or(|t| now.duration_since(t) > Duration::from_secs(60)) {
            self.hits.retain(|(a, _), q| q.back().is_some_and(|t| now.duration_since(*t) < a.limit().1));
            self.last_prune = Some(now);
        }
        let q = self.hits.entry((action, lower(who))).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= per) {
            q.pop_front();
        }
        if q.len() >= max {
            let wait = q.front().map_or(per, |t| per.saturating_sub(now.duration_since(*t)));
            return Err(format!(
                "{RATE_LIMITED}: too many {} (max {max} per {}); try again in {}",
                action.label(),
                human_secs(per.as_secs()),
                human_secs(wait.as_secs().max(1))
            ));
        }
        q.push_back(now);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Server state
// ---------------------------------------------------------------------------

/// A ranked match the server voided because the reports disagreed (from the matchmaker).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResultFlag {
    pub(super) match_id: u64,
    pub(super) reason: String,
    /// Every seat's name and claim (`None` = did not report).
    pub(super) claims: Vec<(String, String)>,
}

#[derive(Default)]
struct Inner {
    loaded: bool,
    store: Store,
}

pub(super) struct Moderation {
    dir: PathBuf,
    inner: Mutex<Inner>,
    limiter: Mutex<Limiter>,
    token: Mutex<Option<String>>,
}

impl Moderation {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self { dir, inner: Mutex::default(), limiter: Mutex::default(), token: Mutex::default() }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !g.loaded {
            match Store::load(&self.dir) {
                Ok(s) => g.store = s,
                Err(e) => eprintln!("moderation: {e} (starting empty, the file is left untouched until a change)"),
            }
            g.loaded = true;
            if g.store.purge(now_secs()) {
                let _ = g.store.save(&self.dir);
            }
            prune_audit(&self.dir);
        }
        g
    }

    fn save(&self, inner: &mut Inner) -> Result<(), String> {
        inner.store.purge(now_secs());
        inner.store.save(&self.dir)
    }

    /// Appends one line to the audit log (admin actions and automatic flags).
    fn audit(&self, action: &str, details: &str) {
        let _ = fs::create_dir_all(&self.dir);
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(self.dir.join(AUDIT_FILE)) {
            let _ = writeln!(f, "{} {action} {}", now_secs(), esc(details));
        }
    }

    /// The admin token (`admin.token` in the store directory, created on first use).
    pub(super) fn admin_token(&self) -> Result<String, String> {
        let mut g = self.token.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(t) = g.as_ref() {
            return Ok(t.clone());
        }
        let path = self.dir.join(TOKEN_FILE);
        let t = match fs::read_to_string(&path) {
            Ok(t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => {
                let t = format!("{:016x}{:016x}", generate_token(), generate_token());
                fs::create_dir_all(&self.dir).map_err(|e| format!("cannot create {}: {e}", self.dir.display()))?;
                fs::write(&path, format!("{t}\n")).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
                }
                t
            }
        };
        *g = Some(t.clone());
        Ok(t)
    }

    pub(super) fn token_path(&self) -> PathBuf {
        self.dir.join(TOKEN_FILE)
    }

    /// Phase 113: the operator supplied the admin token (environment or secret file); it is
    /// used as is and never written to `admin.token`.
    pub(super) fn preset_admin_token(&self, token: String) {
        *self.token.lock().unwrap_or_else(|p| p.into_inner()) = Some(token);
    }

    /// Phase 113: lobbies one address may create per minute (default 10).
    pub(super) fn set_lobby_limit(&self, per_min: usize) {
        self.limiter.lock().unwrap_or_else(|p| p.into_inner()).lobby_max = Some(per_min.max(1));
    }

    /// Refuses a banned or cleared name.
    pub(super) fn check_name(&self, name: &str) -> Result<(), String> {
        let g = self.lock();
        let l = lower(name);
        if let Some((n, _)) = g.store.cleared.get(&l) {
            return Err(format!("the name '{n}' was cleared by a moderator and cannot be used; pick another name"));
        }
        match g.store.bans.get(&l) {
            Some(b) if b.active(now_secs()) => Err(b.describe(now_secs())),
            _ => Ok(()),
        }
    }

    /// Counts one rate-limited `action` by `who` (a name or an address).
    pub(super) fn limit(&self, action: Action, who: &str) -> Result<(), String> {
        self.limiter.lock().unwrap_or_else(|p| p.into_inner()).hit(action, who, Instant::now())
    }

    /// Whether `blocker` blocked `blocked` (lower-case or display names).
    pub(super) fn blocks(&self, blocker: &str, blocked: &str) -> bool {
        self.lock().store.blocks.contains(&(lower(blocker), lower(blocked)))
    }

    fn block(&self, l: &str, target: &str) -> Result<Vec<String>, String> {
        if !valid_name(target) {
            return Err(format!("invalid name '{target}'"));
        }
        let t = lower(target);
        if t == l {
            return Err("you cannot block yourself".into());
        }
        let mut g = self.lock();
        if !g.store.blocks.contains(&(l.to_string(), t.clone())) {
            if g.store.blocks_of(l).len() >= MAX_BLOCKS {
                return Err(format!("block list full (max {MAX_BLOCKS})"));
            }
            g.store.blocks.insert((l.to_string(), t));
            self.save(&mut g)?;
        }
        Ok(g.store.blocks_of(l))
    }

    fn unblock(&self, l: &str, target: &str) -> Result<Vec<String>, String> {
        let mut g = self.lock();
        if !g.store.blocks.remove(&(l.to_string(), lower(target))) {
            return Err(format!("'{target}' is not on your block list"));
        }
        self.save(&mut g)?;
        Ok(g.store.blocks_of(l))
    }

    fn file_report(&self, reporter: &str, mut d: ReportDraft) -> Result<u64, String> {
        if !valid_name(&d.target) {
            return Err(format!("invalid name '{}'", d.target));
        }
        if d.target.eq_ignore_ascii_case(reporter) {
            return Err("you cannot report yourself".into());
        }
        if !d.category.player_may_file() {
            return Err(format!("players cannot file '{}' reports", d.category.label()));
        }
        d.replay = clean(&d.replay, MAX_REPLAY_REF);
        if d.replay.chars().any(char::is_whitespace) {
            return Err("the replay reference must be a replay code or clip link".into());
        }
        d.note = clean(&d.note, MAX_NOTE_CHARS);
        d.chat = d.chat.iter().take(MAX_EXCERPT_LINES).map(|l| clean(l, MAX_EXCERPT_CHARS)).collect();
        let mut g = self.lock();
        let (r, t) = (lower(reporter), lower(&d.target));
        let dup = g
            .store
            .reports
            .values()
            .any(|p| p.status == ReportStatus::Open && lower(&p.reporter) == r && lower(&p.draft.target) == t);
        if dup {
            return Err(format!("you already have an open report on '{}'", d.target));
        }
        let id = g.store.next_id;
        g.store.next_id += 1;
        println!(
            "moderation: report #{id} by {reporter} on {} ({}, {})",
            d.target,
            d.category.label(),
            d.context.label()
        );
        g.store.reports.insert(
            id,
            Report {
                id,
                time: now_secs(),
                reporter: reporter.to_string(),
                draft: d,
                status: ReportStatus::Open,
                resolution: String::new(),
            },
        );
        self.save(&mut g)?;
        Ok(id)
    }

    /// Files a server report for a voided ranked match whose reports disagreed.
    pub(super) fn flag_result(&self, f: ResultFlag) {
        let mut g = self.lock();
        let id = g.store.next_id;
        g.store.next_id += 1;
        let target = f.claims.first().map(|c| c.0.clone()).unwrap_or_else(|| "unknown".into());
        let names: Vec<&str> = f.claims.iter().map(|c| c.0.as_str()).collect();
        let draft = ReportDraft {
            target,
            category: ReportCategory::ResultMismatch,
            context: ReportContext::PostGame,
            match_id: f.match_id,
            replay: String::new(),
            chat: f.claims.iter().map(|(n, c)| clean(&format!("{n}: {c}"), MAX_EXCERPT_CHARS)).collect(),
            note: clean(&format!("players {}: {}", names.join(", "), f.reason), MAX_NOTE_CHARS),
        };
        g.store.reports.insert(
            id,
            Report {
                id,
                time: now_secs(),
                reporter: SERVER_REPORTER.into(),
                draft,
                status: ReportStatus::Open,
                resolution: String::new(),
            },
        );
        if let Err(e) = self.save(&mut g) {
            eprintln!("moderation: {e}");
        }
        drop(g);
        eprintln!("moderation: flagged ranked match {:016x} as report #{id}: {}", f.match_id, f.reason);
        self.audit("flag", &format!("report #{id} match {:016x}: {}", f.match_id, f.reason));
    }

    /// Reports (newest first) — for tests and the admin listing.
    pub(super) fn reports(&self, all: bool) -> Vec<Report> {
        let g = self.lock();
        let mut v: Vec<Report> =
            g.store.reports.values().filter(|r| all || r.status == ReportStatus::Open).cloned().collect();
        v.reverse();
        v
    }
}

/// Drops audit lines older than [`AUDIT_RETENTION`].
fn prune_audit(dir: &Path) {
    let path = dir.join(AUDIT_FILE);
    let Ok(text) = fs::read_to_string(&path) else { return };
    let cutoff = now_secs().saturating_sub(AUDIT_RETENTION.as_secs());
    let keep: Vec<&str> = text
        .lines()
        .filter(|l| l.split_whitespace().next().and_then(|t| t.parse::<u64>().ok()).is_some_and(|t| t >= cutoff))
        .collect();
    if keep.len() != text.lines().count() {
        let mut out = keep.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = fs::write(&path, out);
    }
}

fn describe_report(r: &Report, now: u64) -> Vec<String> {
    let d = &r.draft;
    let status = match r.status {
        ReportStatus::Open => "open",
        ReportStatus::Resolved => "resolved",
    };
    let mut head = format!(
        "#{} [{status}] {} ago  {} -> {}  {} ({})",
        r.id,
        human_secs(now.saturating_sub(r.time)),
        if r.reporter == SERVER_REPORTER { "server" } else { r.reporter.as_str() },
        d.target,
        d.category.label(),
        d.context.label()
    );
    if d.match_id != 0 {
        head.push_str(&format!("  match={:016x}", d.match_id));
    }
    if !d.replay.is_empty() {
        head.push_str(&format!("  replay={}", d.replay));
    }
    let mut out = vec![head];
    if !d.note.is_empty() {
        out.push(format!("    note: {}", d.note));
    }
    out.extend(d.chat.iter().map(|l| format!("    > {l}")));
    if !r.resolution.is_empty() {
        out.push(format!("    resolution: {}", r.resolution));
    }
    out
}

// ---------------------------------------------------------------------------
// Server side
// ---------------------------------------------------------------------------

fn refuse(stream: &mut TcpStream, reason: String) {
    let _ = send_msg(stream, &RvMsg::Moderation(MoMsg::Refused { server_version: MODERATION_VERSION, reason }));
}

fn version_refusal(version: u16) -> String {
    let side = if version > MODERATION_VERSION { "this rendezvous is older" } else { "your farust is older" };
    format!("moderation protocol mismatch: client v{version}, rendezvous v{MODERATION_VERSION} ({side}; update it)")
}

pub(super) fn serve(mut stream: TcpStream, peer: SocketAddr, state: &ServerState, msg: MoMsg) {
    match msg {
        MoMsg::Request { version, body } => {
            if version != MODERATION_VERSION {
                return refuse(&mut stream, version_refusal(version));
            }
            let req = match RequestBody::decode(&body) {
                Ok(r) => r,
                Err(e) => return refuse(&mut stream, format!("bad moderation request: {e}")),
            };
            let reply = serve_request(state, req);
            let _ = send_msg(
                &mut stream,
                &RvMsg::Moderation(MoMsg::Reply { version: MODERATION_VERSION, body: reply.encode() }),
            );
        }
        MoMsg::Admin { version, body } => {
            if version != MODERATION_VERSION {
                return refuse(&mut stream, version_refusal(version));
            }
            let req = match AdminBody::decode(&body) {
                Ok(r) => r,
                Err(e) => return refuse(&mut stream, format!("bad admin request: {e}")),
            };
            let reply = match serve_admin(state, peer, req) {
                Ok(lines) => AdminReplyBody { error: String::new(), lines },
                Err(error) => AdminReplyBody { error, lines: Vec::new() },
            };
            let _ = send_msg(
                &mut stream,
                &RvMsg::Moderation(MoMsg::AdminReply { version: MODERATION_VERSION, body: reply.encode() }),
            );
        }
        _ => {
            let _ = send_msg(&mut stream, &RvMsg::Error("unexpected initial moderation message".into()));
        }
    }
}

fn serve_request(state: &ServerState, b: RequestBody) -> ReplyBody {
    let run = || -> Result<ReplyBody, String> {
        if !valid_name(&b.name) {
            return Err(format!("invalid name '{}'", b.name));
        }
        let md = &state.moderation;
        let l = lower(&b.name);
        match b.req {
            ModReq::Report(d) => {
                md.check_name(&b.name)?;
                state.matchmaker.claim_name(&b.name, b.key)?;
                md.limit(Action::Report, &l)?;
                let id = md.file_report(&b.name, d)?;
                Ok(ReplyBody { id, ..ReplyBody::default() })
            }
            ModReq::Block(t) => {
                state.matchmaker.claim_name(&b.name, b.key)?;
                let names = md.block(&l, &t)?;
                let fx = state.social.sever(&l, &lower(&t));
                social::apply_effects(state, fx);
                Ok(ReplyBody { names, ..ReplyBody::default() })
            }
            ModReq::Unblock(t) => {
                state.matchmaker.claim_name(&b.name, b.key)?;
                Ok(ReplyBody { names: md.unblock(&l, &t)?, ..ReplyBody::default() })
            }
            ModReq::Blocks => {
                state.matchmaker.claim_name(&b.name, b.key)?;
                Ok(ReplyBody { names: md.lock().store.blocks_of(&l), ..ReplyBody::default() })
            }
        }
    };
    run().unwrap_or_else(|error| ReplyBody { error, ..ReplyBody::default() })
}

fn serve_admin(state: &ServerState, peer: SocketAddr, b: AdminBody) -> Result<Vec<String>, String> {
    if !peer.ip().is_loopback() {
        return Err("admin requests are only accepted from the server machine (loopback)".into());
    }
    let md = &state.moderation;
    let want = md.admin_token()?;
    if b.token != want {
        return Err("wrong admin token".into());
    }
    let now = now_secs();
    let out = match b.cmd {
        AdminCmd::Reports { all } => {
            let reports = md.reports(all);
            let mut out = vec![format!("{} report(s){}", reports.len(), if all { "" } else { " open" })];
            for r in &reports {
                out.extend(describe_report(r, now));
            }
            out
        }
        AdminCmd::Resolve { id, note } => {
            let mut g = md.lock();
            let r = g.store.reports.get_mut(&id).ok_or_else(|| format!("no report #{id}"))?;
            r.status = ReportStatus::Resolved;
            r.resolution = clean(&note, MAX_NOTE_CHARS);
            md.save(&mut g)?;
            drop(g);
            md.audit("resolve", &format!("report #{id}: {note}"));
            vec![format!("report #{id} resolved")]
        }
        AdminCmd::Ban { name, secs, reason } => {
            if !valid_name(&name) {
                return Err(format!("invalid name '{name}'"));
            }
            let ban = Ban {
                name: name.clone(),
                since: now,
                until: if secs == 0 { 0 } else { now.saturating_add(secs) },
                reason: clean(&reason, MAX_NOTE_CHARS),
            };
            let text = ban.describe(now);
            let mut g = md.lock();
            g.store.bans.insert(lower(&name), ban);
            md.save(&mut g)?;
            drop(g);
            // Ends what the name has open right now.
            state.social.kick(&lower(&name), &text);
            state.matchmaker.drop_queued(&name, &text);
            let span = if secs == 0 { "permanent".to_string() } else { human_secs(secs) };
            md.audit("ban", &format!("{name} ({span}): {reason}"));
            vec![text]
        }
        AdminCmd::Unban { name } => {
            let mut g = md.lock();
            if g.store.bans.remove(&lower(&name)).is_none() {
                return Err(format!("'{name}' is not banned"));
            }
            md.save(&mut g)?;
            drop(g);
            md.audit("unban", &name);
            vec![format!("'{name}' unbanned")]
        }
        AdminCmd::Bans => {
            let g = md.lock();
            let mut out = vec![format!("{} ban(s)", g.store.bans.len())];
            out.extend(g.store.bans.values().map(|b| b.describe(now)));
            out.extend(g.store.cleared.values().map(|(n, _)| format!("cleared name: {n}")));
            out
        }
        AdminCmd::RemoveLobby { code } => {
            let norm = normalize_code(&code).ok_or_else(|| format!("invalid invite code '{code}'"))?;
            let room = state.rooms.lock().unwrap_or_else(|p| p.into_inner()).remove(&norm);
            let Some(room) = room else { return Err(format!("no lobby registered under {norm}")) };
            if let Ok(mut w) = room.ctrl_writer.lock() {
                let _ = send_msg(&mut w, &RvMsg::Error("this lobby was removed by a moderator".into()));
                let _ = w.shutdown(Shutdown::Both);
            }
            md.audit("remove-lobby", &format!("{norm} (host {}, map {})", room.host_name, room.map_id));
            vec![format!("lobby {norm} of {} removed", room.host_name)]
        }
        AdminCmd::ClearName { name } => {
            if !valid_name(&name) {
                return Err(format!("invalid name '{name}'"));
            }
            let l = lower(&name);
            let mut g = md.lock();
            g.store.cleared.insert(l.clone(), (name.clone(), now));
            let before = g.store.blocks.len();
            g.store.blocks.retain(|(a, b)| *a != l && *b != l);
            let blocks = before - g.store.blocks.len();
            md.save(&mut g)?;
            drop(g);
            let text = format!("the name '{name}' was cleared by a moderator");
            state.social.kick(&l, &text);
            state.matchmaker.drop_queued(&name, &text);
            let social = state.social.forget(&l);
            social::apply_effects(state, social);
            let rated = state.matchmaker.clear_name(&name)?;
            md.audit("clear-name", &name);
            vec![format!(
                "'{name}' cleared: name binding, {rated} rating line(s), profile, friends and {blocks} block line(s) deleted; the name is reserved"
            )]
        }
        AdminCmd::Audit { limit } => {
            let text = fs::read_to_string(md.dir.join(AUDIT_FILE)).unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let n = (limit as usize).clamp(1, MAX_ADMIN_LINES);
            lines[lines.len().saturating_sub(n)..]
                .iter()
                .map(|l| {
                    let mut it = l.splitn(3, ' ');
                    let (t, a, d) = (it.next().unwrap_or(""), it.next().unwrap_or(""), it.next().unwrap_or(""));
                    let ago = t.parse::<u64>().map_or_else(|_| "?".into(), |t| human_secs(now.saturating_sub(t)));
                    format!("{ago} ago  {a}  {}", unesc(d).unwrap_or_else(|_| d.to_string()))
                })
                .collect()
        }
    };
    Ok(out)
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

fn round_trip(rendezvous: &str, msg: MoMsg) -> Result<MoMsg, String> {
    let connect = || {
        let (s, _) = connect_with_timeout(rendezvous, Duration::from_secs(4))?;
        let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        Ok(s)
    };
    let mut stream = auth::send_keyed(rendezvous, &connect, Some(Duration::from_secs(10)), RvMsg::Moderation(msg))?;
    match recv_msg(&mut stream) {
        Ok(RvMsg::Moderation(MoMsg::Refused { reason, .. })) => Err(reason),
        Ok(RvMsg::Moderation(m)) => Ok(m),
        Ok(RvMsg::Error(e)) if e.starts_with("unknown rendezvous message") => Err(format!(
            "the rendezvous at {rendezvous} does not support reports & blocks (it predates them; moderation protocol v{MODERATION_VERSION} needed)"
        )),
        Ok(RvMsg::Error(e)) => Err(e),
        Ok(other) => Err(format!("unexpected moderation reply {other:?}")),
        Err(e) => Err(format!("moderation request to {rendezvous}: {e}")),
    }
}

fn request(rendezvous: &str, name: &str, key: u64, req: ModReq) -> Result<ReplyBody, String> {
    if !valid_name(name) {
        return Err(format!("invalid name '{name}' (1-24 letters, digits, '_', '-', '.')"));
    }
    let body = RequestBody { name: name.to_string(), key, req }.encode();
    match round_trip(rendezvous, MoMsg::Request { version: MODERATION_VERSION, body })? {
        MoMsg::Reply { body, .. } => {
            let r = ReplyBody::decode(&body)?;
            if r.error.is_empty() { Ok(r) } else { Err(r.error) }
        }
        other => Err(format!("unexpected moderation reply {other:?}")),
    }
}

/// Files a report as `name` (authenticated by `key`); returns the report id.
pub fn submit_report(rendezvous: &str, name: &str, key: u64, draft: ReportDraft) -> Result<u64, String> {
    Ok(request(rendezvous, name, key, ModReq::Report(draft))?.id)
}

/// Blocks `target` for `name`; returns the block list.
pub fn block_player(rendezvous: &str, name: &str, key: u64, target: &str) -> Result<Vec<String>, String> {
    Ok(request(rendezvous, name, key, ModReq::Block(target.to_string()))?.names)
}

pub fn unblock_player(rendezvous: &str, name: &str, key: u64, target: &str) -> Result<Vec<String>, String> {
    Ok(request(rendezvous, name, key, ModReq::Unblock(target.to_string()))?.names)
}

pub fn list_blocks(rendezvous: &str, name: &str, key: u64) -> Result<Vec<String>, String> {
    Ok(request(rendezvous, name, key, ModReq::Blocks)?.names)
}

/// Runs one operator command; returns the reply lines.
pub fn admin_request(rendezvous: &str, token: &str, cmd: AdminCmd) -> Result<Vec<String>, String> {
    let body = AdminBody { token: token.trim().to_string(), cmd }.encode();
    match round_trip(rendezvous, MoMsg::Admin { version: MODERATION_VERSION, body })? {
        MoMsg::AdminReply { body, .. } => {
            let r = AdminReplyBody::decode(&body)?;
            if r.error.is_empty() { Ok(r.lines) } else { Err(r.error) }
        }
        other => Err(format!("unexpected admin reply {other:?}")),
    }
}

/// Reads the admin token the server created in its ratings directory.
pub fn read_admin_token(ratings_dir: &Path) -> Result<String, String> {
    let path = ratings_dir.join(TOKEN_FILE);
    fs::read_to_string(&path).map(|t| t.trim().to_string()).map_err(|e| {
        format!("cannot read the admin token {}: {e} (start the rendezvous once to create it)", path.display())
    })
}

pub(super) fn fuzz_samples() -> Vec<MoMsg> {
    let mut d = ReportDraft::new("Birch", ReportCategory::Harassment, ReportContext::Lobby);
    d.chat = vec!["Birch: gg ez".into()];
    d.replay = "RPL-ABCD".into();
    let req = RequestBody { name: "Ash".into(), key: 7, req: ModReq::Report(d) };
    let admin =
        AdminBody { token: "t".into(), cmd: AdminCmd::Ban { name: "Birch".into(), secs: 60, reason: "x".into() } };
    vec![
        MoMsg::Request { version: MODERATION_VERSION, body: req.encode() },
        MoMsg::Reply {
            version: MODERATION_VERSION,
            body: ReplyBody { names: vec!["birch".into()], ..ReplyBody::default() }.encode(),
        },
        MoMsg::Refused { server_version: MODERATION_VERSION, reason: "old".into() },
        MoMsg::Admin { version: MODERATION_VERSION, body: admin.encode() },
        MoMsg::AdminReply {
            version: MODERATION_VERSION,
            body: AdminReplyBody { error: String::new(), lines: vec!["ok".into()] }.encode(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::super::social::NOT_ACCEPTING;
    use super::*;
    use crate::ranked::tests::test_key;

    fn roundtrip(m: MoMsg) {
        let raw = encode_msg(&RvMsg::Moderation(m.clone()));
        assert_eq!(decode_msg(&raw).unwrap(), RvMsg::Moderation(m));
    }

    fn social(rv: &str, name: &str) -> SocialClient {
        SocialClient::connect(rv, name, test_key(name), Presence::Menu, true).unwrap()
    }

    fn token(dir: &Path) -> String {
        read_admin_token(dir).unwrap()
    }

    #[test]
    fn moderation_messages_and_store_roundtrip() {
        for m in fuzz_samples() {
            roundtrip(m);
        }
        let mut d = ReportDraft::new("Birch", ReportCategory::Spam, ReportContext::PostGame);
        d.match_id = 0xabc;
        d.chat = vec!["Birch: buy gold %20 at\tsite".into(), "Ash: stop".into()];
        d.note = "spams - every game".into();
        for req in [ModReq::Report(d.clone()), ModReq::Block("X".into()), ModReq::Unblock("X".into()), ModReq::Blocks] {
            let b = RequestBody { name: "Ash".into(), key: 9, req };
            assert_eq!(RequestBody::decode(&b.encode()), Ok(b));
        }
        for cmd in [
            AdminCmd::Reports { all: true },
            AdminCmd::Resolve { id: 4, note: "warned".into() },
            AdminCmd::Ban { name: "Birch".into(), secs: 0, reason: String::new() },
            AdminCmd::Unban { name: "Birch".into() },
            AdminCmd::Bans,
            AdminCmd::RemoveLobby { code: "ABCD-EFGH".into() },
            AdminCmd::ClearName { name: "Birch".into() },
            AdminCmd::Audit { limit: 10 },
        ] {
            let b = AdminBody { token: "t".into(), cmd };
            assert_eq!(AdminBody::decode(&b.encode()), Ok(b));
        }
        for c in ReportCategory::ALL {
            assert_eq!(ReportCategory::from_byte(c.byte()), Ok(c));
            assert_eq!(ReportCategory::parse(c.label()), Some(c));
        }
        assert!(RequestBody::decode(&[1, 2]).is_err());
        // An unknown version still decodes (the server reads it, then refuses).
        let raw = encode_msg(&RvMsg::Moderation(MoMsg::Request { version: 99, body: vec![7] }));
        assert!(matches!(decode_msg(&raw), Ok(RvMsg::Moderation(MoMsg::Request { version: 99, .. }))));

        for s in ["", "-", "a b%c\nd\t", "plain", "ünï cödé"] {
            let e = esc(s);
            assert!(!e.is_empty() && !e.contains(char::is_whitespace), "{e:?}");
            assert_eq!(unesc(&e).unwrap(), s);
        }

        let dir = std::env::temp_dir().join(format!("farust_mod_store_{}_{}", std::process::id(), generate_token()));
        let now = now_secs();
        let mut s = Store { next_id: 3, ..Store::default() };
        s.blocks.insert(("ash".into(), "birch".into()));
        s.bans.insert("cedar".into(), Ban { name: "Cedar".into(), since: now, until: 0, reason: "cheating x".into() });
        s.cleared.insert("dune".into(), ("Dune".into(), now));
        let report = |id, status, d: ReportDraft| Report {
            id,
            time: now,
            reporter: "Ash".into(),
            draft: d,
            status,
            resolution: if status == ReportStatus::Resolved { "warned".into() } else { String::new() },
        };
        s.reports.insert(1, report(1, ReportStatus::Open, d.clone()));
        s.reports.insert(
            2,
            report(2, ReportStatus::Resolved, ReportDraft::new("Elm", ReportCategory::Other, ReportContext::Lobby)),
        );
        s.save(&dir).unwrap();
        assert_eq!(Store::load(&dir).unwrap(), s);
        let text = fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        let body = text.strip_prefix("FARMD1\n").unwrap();
        let seen = assert_lines_declared(STORE_FILE, body);
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), vec!["b", "i", "n", "p", "x"]);
        // Retention: expired bans and reports past the retention go.
        s.bans.get_mut("cedar").unwrap().until = now - 1;
        s.reports.get_mut(&2).unwrap().time = now - REPORT_RETENTION.as_secs() - 1;
        assert!(s.purge(now));
        assert!(s.bans.is_empty() && s.reports.len() == 1);
        fs::write(dir.join(STORE_FILE), "FARMD1\nb ash ../x\n").unwrap();
        assert!(Store::load(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Abuse scenario: one account sends friend requests to every name it can think of. The
    /// server refuses past the limit; nobody's request list fills up.
    #[test]
    fn friend_request_flood_is_rate_limited() {
        let (srv, dir) = test_server("modfriend", |_| {});
        let rv = srv.local_addr().to_string();
        let (max, _) = Action::FriendRequest.limit();
        let victim = social(&rv, "Victim");
        let spam = social(&rv, "Spammer");
        let mut limited = 0;
        for i in 0..max + 5 {
            let target = if i == 0 { "Victim".to_string() } else { format!("Nobody{i}") };
            match spam.add_friend(&target) {
                Ok(()) => assert_eq!(i, 0, "only the real name accepts requests"),
                Err(e) if e.starts_with(RATE_LIMITED) => {
                    assert!(i >= max, "limited after {i} requests: {e}");
                    limited += 1;
                }
                Err(e) => assert!(e.starts_with(NOT_ACCEPTING) && i < max, "{i}: {e}"),
            }
        }
        assert_eq!(limited, 5, "every request past {max} is refused");
        let st = victim.wait_until(Duration::from_secs(5), "the request", |s| !s.incoming.is_empty()).unwrap();
        assert_eq!(st.incoming, vec!["Spammer".to_string()], "one request per pair, nothing more");
        // Another player is not affected by the spammer's limit.
        let other = social(&rv, "Other");
        other.add_friend("Victim").unwrap();
        drop((srv, victim, spam, other));
        let _ = fs::remove_dir_all(&dir);
    }

    fn register(rv: &str) -> Result<TcpStream, String> {
        let (mut s, _) = connect_with_timeout(rv, Duration::from_secs(2))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let reg = RvMsg::Register {
            code: generate_code(),
            token: generate_token(),
            listen_port: 15999,
            local_addrs: Vec::new(),
            host_name: "Flood".into(),
            map_id: "SCMP_001".into(),
        };
        send_msg(&mut s, &reg)?;
        match recv_msg(&mut s)? {
            RvMsg::Registered { .. } => Ok(s),
            RvMsg::Error(e) => Err(e),
            other => Err(format!("{other:?}")),
        }
    }

    /// Abuse scenario: one address registers lobby after lobby (each would show up in the
    /// browser). Past the limit the rendezvous refuses new lobbies from that address.
    #[test]
    fn lobby_flood_is_rate_limited() {
        let (srv, dir) = test_server("modlobby", |_| {});
        let rv = srv.local_addr().to_string();
        let (max, _) = Action::LobbyCreate.limit();
        let mut open = Vec::new();
        let mut refused = Vec::new();
        for _ in 0..max + 4 {
            match register(&rv) {
                Ok(s) => open.push(s),
                Err(e) => refused.push(e),
            }
        }
        assert_eq!(open.len(), max);
        assert_eq!(refused.len(), 4);
        assert!(refused.iter().all(|e| e.starts_with(RATE_LIMITED) && e.contains("lobbies created")), "{refused:?}");
        assert_eq!(srv.state.rooms.lock().unwrap().len(), max, "the flood never reached the lobby list");
        drop(open);
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Abuse scenario: a blocked player tries to befriend, party-invite and game-invite the
    /// player who blocked them, and to talk in their lobby chat. Nothing reaches them.
    #[test]
    fn blocked_player_cannot_befriend_invite_or_be_heard() {
        let (srv, dir) = test_server("modblock", |_| {});
        let rv = srv.local_addr().to_string();
        let ash = social(&rv, "Ash");
        let birch = social(&rv, "Birch");
        ash.add_friend("Birch").unwrap();
        birch.add_friend("Ash").unwrap();
        birch.wait_until(Duration::from_secs(5), "friends", |s| s.is_friend("Ash")).unwrap();

        // Birch blocks Ash: the friendship ends at once (both sides see it).
        assert_eq!(block_player(&rv, "Birch", test_key("Birch"), "Ash").unwrap(), vec!["ash".to_string()]);
        birch.wait_until(Duration::from_secs(5), "unfriended", |s| s.friends.is_empty()).unwrap();
        ash.wait_until(Duration::from_secs(5), "unfriended", |s| s.friends.is_empty()).unwrap();
        // A wrong key cannot read or change someone's blocks.
        assert!(list_blocks(&rv, "Birch", 12345).is_err());

        // Friend request: the same answer as an unknown name (the block is not revealed).
        let e = ash.add_friend("Birch").unwrap_err();
        assert!(e.starts_with(NOT_ACCEPTING), "{e}");
        let unknown = ash.add_friend("NoSuchName").unwrap_err();
        assert_eq!(e.replace("Birch", "X"), unknown.replace("NoSuchName", "X"));
        // Invites into a party or a lobby.
        assert!(ash.party_invite("Birch").unwrap_err().contains("not your friend"));
        let lobby = register(&rv).unwrap();
        let code = srv.state.rooms.lock().unwrap().keys().next().unwrap().clone();
        assert!(ash.game_invite("Birch", &code).unwrap_err().contains("not your friend"));
        // The blocker cannot befriend them either until they unblock.
        assert!(birch.add_friend("Ash").unwrap_err().contains("you blocked"));
        std::thread::sleep(Duration::from_millis(200));
        let st = birch.state().unwrap();
        assert!(st.incoming.is_empty() && st.party_invites.is_empty() && st.game_invites.is_empty(), "{st:?}");

        // Lobby / in-game chat: the client hides the blocked name's lines (MuteList::visible
        // is what the lobby draws; in-game chat checks the same list).
        crate::chat_filter::test_set_blocked_in_memory(&["Blockee110"]);
        let line = |from: &str| crate::net_lobby::ChatLine { from: from.into(), text: "hi".into() };
        let log = vec![line("Blockee110"), line("Friend110"), line("")];
        let shown = crate::lobby_ii::MuteList::in_memory().visible(&log);
        assert_eq!(shown.iter().map(|l| l.from.as_str()).collect::<Vec<_>>(), vec!["Friend110", ""]);
        crate::chat_filter::test_set_blocked_in_memory(&[]);

        // Unblock: requests work again.
        assert!(unblock_player(&rv, "Birch", test_key("Birch"), "Ash").unwrap().is_empty());
        ash.add_friend("Birch").unwrap();
        birch.wait_until(Duration::from_secs(5), "the request", |s| s.incoming == ["Ash"]).unwrap();
        drop((lobby, ash, birch, srv));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_bans_and_admin_tools_with_audit() {
        let (srv, dir) = test_server("modadmin", |_| {});
        let rv = srv.local_addr().to_string();
        let tok = token(&dir);
        assert_eq!(srv.admin_token_path(), dir.join(TOKEN_FILE));
        assert!(admin_request(&rv, "wrong", AdminCmd::Bans).unwrap_err().contains("wrong admin token"));

        // Reports: filed with evidence, duplicates and self-reports refused, flood limited.
        let mut d = ReportDraft::new("Birch", ReportCategory::Harassment, ReportContext::Lobby);
        d.chat = vec!["Birch: uninstall".into()];
        d.replay = "farust://clip/ABCD-EFGH?from=60".into();
        let id = submit_report(&rv, "Ash", test_key("Ash"), d.clone()).unwrap();
        assert!(submit_report(&rv, "Ash", test_key("Ash"), d.clone()).unwrap_err().contains("already"));
        assert!(submit_report(&rv, "Ash", 999, d.clone()).unwrap_err().contains("another player key"));
        let own = ReportDraft::new("Ash", ReportCategory::Spam, ReportContext::Game);
        assert!(submit_report(&rv, "Ash", test_key("Ash"), own).unwrap_err().contains("yourself"));
        let fake = ReportDraft::new("Birch", ReportCategory::ResultMismatch, ReportContext::Game);
        assert!(submit_report(&rv, "Cedar", test_key("Cedar"), fake).is_err(), "players cannot file server flags");
        let (max, _) = Action::Report.limit();
        let mut limited = None;
        for i in 0..max + 1 {
            let r = ReportDraft::new(&format!("Target{i}"), ReportCategory::Spam, ReportContext::Game);
            if let Err(e) = submit_report(&rv, "Flooder", test_key("Flooder"), r) {
                limited = Some((i, e));
                break;
            }
        }
        let (i, e) = limited.expect("report flood limited");
        assert!(i == max && e.starts_with(RATE_LIMITED), "{i}: {e}");
        let lines = admin_request(&rv, &tok, AdminCmd::Reports { all: false }).unwrap();
        assert_eq!(lines[0], format!("{} report(s) open", max + 1));
        assert!(
            lines
                .iter()
                .any(|l| l.contains(&format!("#{id} [open]")) && l.contains("Ash -> Birch  harassment (lobby)"))
        );
        assert!(lines.iter().any(|l| l == "    > Birch: uninstall"), "{lines:?}");
        admin_request(&rv, &tok, AdminCmd::Resolve { id, note: "warned".into() }).unwrap();
        let open = admin_request(&rv, &tok, AdminCmd::Reports { all: false }).unwrap();
        assert!(!open.iter().any(|l| l.starts_with(&format!("#{id} "))));

        // Ban with expiry: sign-in, queue, reports and mod publishing are refused, the open
        // session is closed; after the expiry everything works again.
        let birch = social(&rv, "Birch");
        let out =
            admin_request(&rv, &tok, AdminCmd::Ban { name: "Birch".into(), secs: 2, reason: "harassment".into() })
                .unwrap();
        assert!(out[0].starts_with(BANNED) && out[0].contains("harassment"), "{out:?}");
        let closed = birch.wait_until(Duration::from_secs(5), "kick", |_| false).unwrap_err();
        assert!(closed.contains(BANNED), "{closed}");
        let e = SocialClient::connect(&rv, "Birch", test_key("Birch"), Presence::Menu, true).err().unwrap();
        assert!(e.starts_with(BANNED), "{e}");
        let e = QueueSession::join(&rv, QueueMode::OneVsOne, "birch", test_key("Birch"), None).err().unwrap();
        assert!(e.starts_with(BANNED), "{e}");
        let r = ReportDraft::new("Ash", ReportCategory::Spam, ReportContext::Game);
        assert!(submit_report(&rv, "Birch", test_key("Birch"), r).unwrap_err().starts_with(BANNED));
        assert!(admin_request(&rv, &tok, AdminCmd::Bans).unwrap().iter().any(|l| l.contains("'Birch' is banned for")));
        std::thread::sleep(Duration::from_millis(2100));
        drop(SocialClient::connect(&rv, "Birch", test_key("Birch"), Presence::Menu, true).unwrap());
        // Permanent ban + unban.
        admin_request(&rv, &tok, AdminCmd::Ban { name: "Cedar".into(), secs: 0, reason: String::new() }).unwrap();
        assert!(
            SocialClient::connect(&rv, "Cedar", test_key("Cedar"), Presence::Menu, true)
                .err()
                .unwrap()
                .contains("permanently")
        );
        admin_request(&rv, &tok, AdminCmd::Unban { name: "cedar".into() }).unwrap();
        drop(social(&rv, "Cedar"));

        // Remove a lobby: its code stops resolving and the host's control stream is closed.
        let mut host = register(&rv).unwrap();
        let code = srv.state.rooms.lock().unwrap().keys().next().unwrap().clone();
        admin_request(&rv, &tok, AdminCmd::RemoveLobby { code: code.clone() }).unwrap();
        assert!(connect_via_code(&rv, &code, false, Duration::from_millis(300)).unwrap_err().contains("unknown"));
        assert!(matches!(recv_msg(&mut host), Ok(RvMsg::Error(e)) if e.contains("removed by a moderator")));

        // Clear a name: binding, friends, blocks gone; the name cannot be claimed again.
        let dune = social(&rv, "Dune");
        let elm = social(&rv, "Elm");
        dune.add_friend("Elm").unwrap();
        elm.add_friend("Dune").unwrap();
        block_player(&rv, "Elm", test_key("Elm"), "Dune").unwrap();
        let out = admin_request(&rv, &tok, AdminCmd::ClearName { name: "Dune".into() }).unwrap();
        assert!(out[0].contains("cleared") && out[0].contains("1 block line"), "{out:?}");
        assert!(dune.wait_until(Duration::from_secs(5), "kick", |_| false).unwrap_err().contains("cleared"));
        assert!(list_blocks(&rv, "Elm", test_key("Elm")).unwrap().is_empty());
        let e = SocialClient::connect(&rv, "Dune", 4242, Presence::Menu, true).err().unwrap();
        assert!(e.contains("cleared by a moderator"), "{e}");
        let social_file = fs::read_to_string(dir.join("social.farust-social")).unwrap();
        assert!(!social_file.to_ascii_lowercase().contains("dune"), "{social_file}");
        let ratings = fs::read_to_string(dir.join("ratings.farust-ratings")).unwrap();
        assert!(!ratings.contains("dune"), "{ratings}");

        // The audit log names every operator action, in order.
        let audit = admin_request(&rv, &tok, AdminCmd::Audit { limit: 100 }).unwrap();
        let actions: Vec<&str> = audit.iter().map(|l| l.split("  ").nth(1).unwrap_or("")).collect();
        assert_eq!(actions, vec!["resolve", "ban", "ban", "unban", "remove-lobby", "clear-name"], "{audit:?}");
        let raw = fs::read_to_string(dir.join(AUDIT_FILE)).unwrap();
        for l in raw.lines() {
            assert_eq!(l.split_whitespace().count(), 3, "audit line = time action details: {l}");
        }
        drop((dune, elm, srv));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Abuse scenario: queue join / leave spam (to fish for a favourable match) is limited.
    #[test]
    fn queue_join_flood_is_rate_limited() {
        let (srv, dir) = test_server("modqueue", |_| {});
        let rv = srv.local_addr().to_string();
        let (max, _) = Action::QueueJoin.limit();
        for i in 0..max {
            let (q, _) = QueueSession::join(&rv, QueueMode::OneVsOne, "Hopper", test_key("Hopper"), None)
                .unwrap_or_else(|e| panic!("join {i}: {e}"));
            q.leave();
            // The leave travels on the old connection, the next join on a new one: wait until
            // the server has handled the leave (else the join is refused as a duplicate).
            let t0 = Instant::now();
            while srv.queued(QueueMode::OneVsOne) != 0 {
                assert!(t0.elapsed() < Duration::from_secs(20), "leave {i} never reached the server");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let e = QueueSession::join(&rv, QueueMode::OneVsOne, "Hopper", test_key("Hopper"), None).err().unwrap();
        assert!(e.starts_with(RATE_LIMITED) && e.contains("queue joins"), "{e}");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The privacy notice lists every record the rendezvous stores: each declared record has a
    /// table row in `docs/PRIVACY.md` naming its file, its tag and every field.
    #[test]
    fn privacy_notice_lists_every_stored_field() {
        let doc = include_str!("../docs/PRIVACY.md");
        let data = include_str!("../docs/RENDEZVOUS-DATA.md");
        for text in [doc, data] {
            for r in STORED_RECORDS {
                let row = text.lines().find(|l| {
                    l.starts_with('|') && l.contains(&format!("`{}`", r.file)) && l.contains(&format!("`{}`", r.tag))
                });
                let row = row.unwrap_or_else(|| panic!("no row for {} `{}` in the notice", r.file, r.tag));
                for f in r.fields {
                    assert!(row.contains(&format!("`{f}`")), "{} `{}`: field `{f}` missing in: {row}", r.file, r.tag);
                }
            }
        }
        let files: BTreeSet<&str> = STORED_RECORDS.iter().map(|r| r.file).collect();
        assert_eq!(files.len(), 8, "{files:?}");
    }
}
