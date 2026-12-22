//! Phase 83: ranked matchmaking and ratings on the rendezvous server.
//!
//! Flow (all on the existing rendezvous TCP port, new message ids after the Phase 73 ones):
//! 1. A client opens a queue stream with `QueueJoin { mode, name, key, faction }`. The name is
//!    the only identity (no personal data); the first queue under a name binds it to a hash of
//!    the client's random key, later queues must present the same key. The server answers
//!    with `QueueStatus` once a second while the client waits (also the keepalive).
//! 2. The matchmaker pairs players of one mode whose `mu` differ by at most the older
//!    player's window: `base + widen * seconds waited`, capped. The oldest waiting player is
//!    served first and gets the closest ratings; 2v2 teams are the split of the four with
//!    the smallest team `mu` difference. Every seat gets `Matched` with the whole assignment
//!    (match id, its own report ticket, army, team, map, seed, tick limit, all players).
//! 3. Army 0 hosts: it opens an invite-code lockstep host (Phase 26) and sends
//!    `MatchHosted { code }`. The server releases the code to one joiner at a time
//!    (`MatchCode`), each confirming with `MatchJoined { army }` once the host's handshake
//!    gave it its army. Sequential release makes the host's accept order equal the server's
//!    seat order, so the team balance holds without any lockstep wire change.
//! 4. After the match every peer reports `(army, outcome, final tick, final state hash)` on a
//!    one-shot connection with its ticket and waits for the `MatchResult`. Ratings change
//!    only if every seat reported and all reports agree; any disagreement voids the match at
//!    once, and missing reports void it after the report timeout. Voids are logged (stderr and
//!    `matches.log`) and leave every rating untouched.
//!
//! Ratings live per mode in a small text store (`ratings.farust-ratings`, `FARRT1`) next to
//! `matches.log` in the ratings directory, rewritten atomically after every rated match.

use super::*;
use crate::rating::{self, Rating, TeamOutcome};
use std::collections::BTreeMap;
use std::sync::Condvar;

/// Phase 84 opt-in profiles (child module: same framing, store directory and key binding).
#[path = "rendezvous_profile.rs"]
mod profile;
pub(crate) use profile::FactionStat;
pub use profile::{
    GameResult, HistoryEntry, Profile, ProfileChoice, ProfileState, profile_from_bytes, profile_to_bytes,
};

pub(super) const MSG_QUEUE_JOIN: u8 = 29;
const MSG_QUEUE_STATUS: u8 = 30;
const MSG_QUEUE_LEAVE: u8 = 31;
const MSG_MATCHED: u8 = 32;
const MSG_MATCH_HOSTED: u8 = 33;
const MSG_MATCH_CODE: u8 = 34;
const MSG_MATCH_JOINED: u8 = 35;
const MSG_MATCH_REPORT: u8 = 36;
const MSG_MATCH_RESULT: u8 = 37;
const MSG_RATINGS_QUERY: u8 = 38;
const MSG_RATINGS: u8 = 39;
// Phase 84 (profiles): new ids after the Phase 83 ones; 29..=39 keep their meaning.
/// `QueueJoin` with a profile choice (only sent when the choice is not `Keep`).
const MSG_QUEUE_JOIN_V2: u8 = 40;
/// `Report` with the faction key of every army (army order).
const MSG_MATCH_REPORT_V2: u8 = 41;
const MSG_PROFILE_QUERY: u8 = 42;
const MSG_PROFILE: u8 = 43;
const MSG_PROFILE_SET: u8 = 44;
const MSG_PROFILE_STATE: u8 = 45;
const MSG_PROFILE_EXPORT: u8 = 46;
/// Phase 276: `QueueJoin` carrying the player's game version (id 113).
pub(super) const MSG_QUEUE_JOIN_V3: u8 = 113;
/// Phase 276: `Report` carrying the match's game version (id 114).
const MSG_MATCH_REPORT_V3: u8 = 114;
/// SEB-40: `QueueJoinV3` plus the seat's UDP wish (id 116).
pub(super) const MSG_QUEUE_JOIN_V4: u8 = 116;
/// SEB-40: `Matched` plus the match's agreed transport (id 117).
pub(super) const MSG_MATCHED_V2: u8 = 117;
pub(super) const MSG_PROFILE_EXPORT_DATA: u8 = 47;

/// Longest player name (ASCII letters, digits, `_`, `-`, `.`).
pub const MAX_NAME_LEN: usize = 24;
/// Outcome byte of a drawn match.
const OUTCOME_DRAW: u8 = 255;
/// Resolved matches stay answerable (late reporters) this long.
const RESOLVED_RETENTION: Duration = Duration::from_secs(10 * 60);
pub(super) const STORE_FILE: &str = "ratings.farust-ratings";
pub(super) const STORE_MAGIC: &str = "FARRT1";
const LOG_FILE: &str = "matches.log";
/// Longest faction list a report may carry (one key per army).
const MAX_REPORT_FACTIONS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QueueMode {
    OneVsOne,
    TwoVsTwo,
}

impl QueueMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "1v1" | "1" => Some(Self::OneVsOne),
            "2v2" | "2" => Some(Self::TwoVsTwo),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::OneVsOne => "1v1",
            Self::TwoVsTwo => "2v2",
        }
    }
    pub fn players(self) -> usize {
        match self {
            Self::OneVsOne => 2,
            Self::TwoVsTwo => 4,
        }
    }
    pub(super) fn byte(self) -> u8 {
        match self {
            Self::OneVsOne => 1,
            Self::TwoVsTwo => 2,
        }
    }
    pub(super) fn from_byte(b: u8) -> Result<Self, String> {
        match b {
            1 => Ok(Self::OneVsOne),
            2 => Ok(Self::TwoVsTwo),
            other => Err(format!("unknown queue mode {other}")),
        }
    }
}

/// Final result of a ranked match as every peer computes it from its own world.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchOutcome {
    /// The team (0 or 1) won.
    Team(u8),
    Draw,
}

impl MatchOutcome {
    fn byte(self) -> u8 {
        match self {
            Self::Team(t) => t,
            Self::Draw => OUTCOME_DRAW,
        }
    }
    fn from_byte(b: u8) -> Self {
        if b == OUTCOME_DRAW { Self::Draw } else { Self::Team(b) }
    }
    pub fn label(self) -> String {
        match self {
            Self::Team(t) => format!("team {t} won"),
            Self::Draw => "draw".into(),
        }
    }
}

/// One seat of a ranked match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchSeat {
    pub name: String,
    pub army: u8,
    pub team: u8,
    /// Faction index the player asked for (`>= faction count` = random, resolved by the host
    /// from the match seed).
    pub faction: u8,
    pub rating: Rating,
}

/// What the matchmaker hands every seat of a new match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchAssignment {
    pub match_id: u64,
    /// This seat's secret for `MatchJoined` / the result report.
    pub ticket: u64,
    pub mode: QueueMode,
    /// This seat's army (0 = host).
    pub army: u8,
    pub map_id: String,
    pub seed: u64,
    /// Tick limit of the match (the host's handshake must carry it).
    pub ticks: u64,
    /// All seats in army order.
    pub seats: Vec<MatchSeat>,
    /// SEB-40: every seat queued with the UDP wish: the host binds UDP-with-code and the
    /// joiners connect over UDP. `false` for `Matched` v1 (older servers and joins).
    pub udp: bool,
}

impl MatchAssignment {
    pub fn is_host(&self) -> bool {
        self.army == 0
    }
    pub fn me(&self) -> Option<&MatchSeat> {
        self.seats.iter().find(|s| s.army == self.army)
    }
}

/// A peer's end-of-match report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchReport {
    pub army: u8,
    pub outcome: MatchOutcome,
    pub final_tick: u64,
    pub final_hash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RatingUpdate {
    pub name: String,
    pub army: u8,
    pub team: u8,
    pub before: Rating,
    pub after: Rating,
}

/// The server's verdict on a match (identical for every reporter).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchResolution {
    pub match_id: u64,
    pub rated: bool,
    /// Why the match was void (empty when rated) or the agreed outcome.
    pub reason: String,
    pub updates: Vec<RatingUpdate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RatingEntry {
    pub mode: QueueMode,
    pub name: String,
    pub rating: Rating,
    pub games: u32,
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueStatus {
    /// Players waiting in this mode (including this one).
    pub queued: u32,
    /// This player's current rating window (points of `mu`).
    pub window: u32,
    pub waited_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MmMsg {
    QueueJoin {
        mode: QueueMode,
        name: String,
        key: u64,
        faction: u8,
        profile: ProfileChoice,
    },
    QueueStatus(QueueStatus),
    QueueLeave,
    Matched(MatchAssignment),
    MatchHosted {
        match_id: u64,
        ticket: u64,
        code: String,
    },
    MatchCode {
        match_id: u64,
        code: String,
    },
    MatchJoined {
        match_id: u64,
        ticket: u64,
        army: u8,
    },
    /// Phase 276: queue join carrying the player's game version.
    QueueJoinV3 {
        mode: QueueMode,
        name: String,
        key: u64,
        faction: u8,
        profile: ProfileChoice,
        version: GameVersion,
    },
    /// SEB-40: queue join carrying the game version and the seat's transport wish (`udp`).
    /// Only seats with the same wish are matched together.
    QueueJoinV4 {
        mode: QueueMode,
        name: String,
        key: u64,
        faction: u8,
        profile: ProfileChoice,
        version: GameVersion,
        udp: bool,
    },
    /// `factions`: the faction key of every army (empty = a Phase 83 report).
    Report {
        match_id: u64,
        ticket: u64,
        report: MatchReport,
        factions: Vec<String>,
    },
    /// Phase 276: report carrying the match's game version.
    ReportV3 {
        match_id: u64,
        ticket: u64,
        report: MatchReport,
        factions: Vec<String>,
        version: GameVersion,
    },
    Result(MatchResolution),
    RatingsQuery {
        mode: Option<QueueMode>,
        name: String,
        limit: u16,
    },
    Ratings(Vec<RatingEntry>),
    /// Phase 84: the public profile of `name` with at most `history` entries per mode.
    ProfileQuery {
        name: String,
        history: u16,
    },
    Profile(Profile),
    /// Phase 84: opt in / out (authenticated by the name's key).
    ProfileSet {
        name: String,
        key: u64,
        choice: ProfileChoice,
    },
    ProfileState(ProfileState),
    /// Phase 84: everything stored about `name` (authenticated by the name's key).
    ProfileExport {
        name: String,
        key: u64,
    },
    ProfileExportData {
        name: String,
        json: String,
    },
}

fn write_entry(out: &mut Vec<u8>, e: &RatingEntry) {
    out.push(e.mode.byte());
    write_str(out, &e.name);
    write_rating(out, e.rating);
    for v in [e.games, e.wins, e.losses, e.draws] {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn read_entry(data: &[u8], pos: &mut usize) -> Result<RatingEntry, String> {
    Ok(RatingEntry {
        mode: QueueMode::from_byte(read_u8(data, pos)?)?,
        name: read_str(data, pos)?,
        rating: read_rating(data, pos)?,
        games: read_u32(data, pos)?,
        wins: read_u32(data, pos)?,
        losses: read_u32(data, pos)?,
        draws: read_u32(data, pos)?,
    })
}

fn write_rating(out: &mut Vec<u8>, r: Rating) {
    out.extend_from_slice(&r.mu.to_le_bytes());
    out.extend_from_slice(&r.sigma.to_le_bytes());
}

fn read_rating(data: &[u8], pos: &mut usize) -> Result<Rating, String> {
    Ok(Rating { mu: read_u64(data, pos)? as i64, sigma: read_u64(data, pos)? as i64 })
}

fn write_count(out: &mut Vec<u8>, n: usize) {
    out.push(n.min(255) as u8);
}

pub(super) fn encode(out: &mut Vec<u8>, m: &MmMsg) {
    match m {
        MmMsg::QueueJoin { mode, name, key, faction, profile } => {
            let v2 = *profile != ProfileChoice::Keep;
            out.extend([if v2 { MSG_QUEUE_JOIN_V2 } else { MSG_QUEUE_JOIN }, mode.byte()]);
            write_str(out, name);
            out.extend_from_slice(&key.to_le_bytes());
            out.push(*faction);
            if v2 {
                out.push(profile.byte());
            }
        }
        MmMsg::QueueJoinV3 { mode, name, key, faction, profile, version } => {
            out.push(MSG_QUEUE_JOIN_V3);
            out.push(mode.byte());
            write_str(out, name);
            out.extend_from_slice(&key.to_le_bytes());
            out.push(*faction);
            out.push(profile.byte());
            write_game_version(out, *version);
        }
        MmMsg::QueueJoinV4 { mode, name, key, faction, profile, version, udp } => {
            out.push(MSG_QUEUE_JOIN_V4);
            out.push(mode.byte());
            write_str(out, name);
            out.extend_from_slice(&key.to_le_bytes());
            out.push(*faction);
            out.push(profile.byte());
            write_game_version(out, *version);
            out.push(u8::from(*udp));
        }
        MmMsg::ReportV3 { match_id, ticket, report, factions, version } => {
            out.push(MSG_MATCH_REPORT_V3);
            for v in [*match_id, *ticket] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend([report.army, report.outcome.byte()]);
            out.extend_from_slice(&report.final_tick.to_le_bytes());
            out.extend_from_slice(&report.final_hash.to_le_bytes());
            write_count(out, factions.len());
            for f in factions.iter().take(255) {
                write_str(out, f);
            }
            write_game_version(out, *version);
        }
        MmMsg::QueueStatus(s) => {
            out.push(MSG_QUEUE_STATUS);
            for v in [s.queued, s.window, s.waited_ms] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        MmMsg::QueueLeave => out.push(MSG_QUEUE_LEAVE),
        MmMsg::Matched(a) => {
            // A UDP match only ever holds V4 seats, so it may use the v2 id; anything
            // else stays on v1, which every client since Phase 83 decodes.
            out.extend([if a.udp { MSG_MATCHED_V2 } else { MSG_MATCHED }, a.mode.byte(), a.army]);
            for v in [a.match_id, a.ticket] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            write_str(out, &a.map_id);
            out.extend_from_slice(&a.seed.to_le_bytes());
            out.extend_from_slice(&a.ticks.to_le_bytes());
            write_count(out, a.seats.len());
            for s in a.seats.iter().take(255) {
                write_str(out, &s.name);
                out.extend([s.army, s.team, s.faction]);
                write_rating(out, s.rating);
            }
            if a.udp {
                out.push(1);
            }
        }
        MmMsg::MatchHosted { match_id, ticket, code } => {
            out.push(MSG_MATCH_HOSTED);
            out.extend_from_slice(&match_id.to_le_bytes());
            out.extend_from_slice(&ticket.to_le_bytes());
            write_str(out, code);
        }
        MmMsg::MatchCode { match_id, code } => {
            out.push(MSG_MATCH_CODE);
            out.extend_from_slice(&match_id.to_le_bytes());
            write_str(out, code);
        }
        MmMsg::MatchJoined { match_id, ticket, army } => {
            out.push(MSG_MATCH_JOINED);
            out.extend_from_slice(&match_id.to_le_bytes());
            out.extend_from_slice(&ticket.to_le_bytes());
            out.push(*army);
        }
        MmMsg::Report { match_id, ticket, report, factions } => {
            out.push(if factions.is_empty() { MSG_MATCH_REPORT } else { MSG_MATCH_REPORT_V2 });
            for v in [*match_id, *ticket] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend([report.army, report.outcome.byte()]);
            out.extend_from_slice(&report.final_tick.to_le_bytes());
            out.extend_from_slice(&report.final_hash.to_le_bytes());
            if !factions.is_empty() {
                write_count(out, factions.len());
                for f in factions.iter().take(255) {
                    write_str(out, f);
                }
            }
        }
        MmMsg::Result(r) => {
            out.push(MSG_MATCH_RESULT);
            out.extend_from_slice(&r.match_id.to_le_bytes());
            out.push(r.rated as u8);
            write_str(out, &r.reason);
            write_count(out, r.updates.len());
            for u in r.updates.iter().take(255) {
                write_str(out, &u.name);
                out.extend([u.army, u.team]);
                write_rating(out, u.before);
                write_rating(out, u.after);
            }
        }
        MmMsg::RatingsQuery { mode, name, limit } => {
            out.extend([MSG_RATINGS_QUERY, mode.map_or(0, QueueMode::byte)]);
            write_str(out, name);
            write_u16(out, *limit);
        }
        MmMsg::Ratings(entries) => {
            out.push(MSG_RATINGS);
            write_u16(out, entries.len().min(u16::MAX as usize) as u16);
            for e in entries.iter().take(u16::MAX as usize) {
                write_entry(out, e);
            }
        }
        MmMsg::ProfileQuery { name, history } => {
            out.push(MSG_PROFILE_QUERY);
            write_str(out, name);
            write_u16(out, *history);
        }
        MmMsg::Profile(p) => {
            out.push(MSG_PROFILE);
            profile::write_profile(out, p);
        }
        MmMsg::ProfileSet { name, key, choice } => {
            out.push(MSG_PROFILE_SET);
            write_str(out, name);
            out.extend_from_slice(&key.to_le_bytes());
            out.push(choice.byte());
        }
        MmMsg::ProfileState(st) => {
            out.push(MSG_PROFILE_STATE);
            write_str(out, &st.name);
            out.push(st.opted_in as u8);
            out.extend_from_slice(&st.since.to_le_bytes());
            out.extend_from_slice(&st.deleted.to_le_bytes());
        }
        MmMsg::ProfileExport { name, key } => {
            out.push(MSG_PROFILE_EXPORT);
            write_str(out, name);
            out.extend_from_slice(&key.to_le_bytes());
        }
        MmMsg::ProfileExportData { name, json } => {
            out.push(MSG_PROFILE_EXPORT_DATA);
            write_str(out, name);
            write_str(out, json);
        }
    }
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<MmMsg, String> {
    Ok(match id {
        MSG_QUEUE_JOIN | MSG_QUEUE_JOIN_V2 => MmMsg::QueueJoin {
            mode: QueueMode::from_byte(read_u8(data, pos)?)?,
            name: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            faction: read_u8(data, pos)?,
            profile: match id {
                MSG_QUEUE_JOIN_V2 => ProfileChoice::from_byte(read_u8(data, pos)?)?,
                _ => ProfileChoice::Keep,
            },
        },
        MSG_QUEUE_JOIN_V3 => MmMsg::QueueJoinV3 {
            mode: QueueMode::from_byte(read_u8(data, pos)?)?,
            name: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            faction: read_u8(data, pos)?,
            profile: ProfileChoice::from_byte(read_u8(data, pos)?)?,
            version: read_game_version(data, pos)?,
        },
        MSG_QUEUE_JOIN_V4 => MmMsg::QueueJoinV4 {
            mode: QueueMode::from_byte(read_u8(data, pos)?)?,
            name: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            faction: read_u8(data, pos)?,
            profile: ProfileChoice::from_byte(read_u8(data, pos)?)?,
            version: read_game_version(data, pos)?,
            udp: read_u8(data, pos)? != 0,
        },
        MSG_MATCH_REPORT_V3 => {
            let match_id = read_u64(data, pos)?;
            let ticket = read_u64(data, pos)?;
            let report = MatchReport {
                army: read_u8(data, pos)?,
                outcome: MatchOutcome::from_byte(read_u8(data, pos)?),
                final_tick: read_u64(data, pos)?,
                final_hash: read_u64(data, pos)?,
            };
            let n = read_u8(data, pos)? as usize;
            let factions = (0..n).map(|_| read_str(data, pos)).collect::<Result<_, _>>()?;
            MmMsg::ReportV3 { match_id, ticket, report, factions, version: read_game_version(data, pos)? }
        }
        MSG_QUEUE_STATUS => MmMsg::QueueStatus(QueueStatus {
            queued: read_u32(data, pos)?,
            window: read_u32(data, pos)?,
            waited_ms: read_u32(data, pos)?,
        }),
        MSG_QUEUE_LEAVE => MmMsg::QueueLeave,
        MSG_MATCHED | MSG_MATCHED_V2 => {
            let mode = QueueMode::from_byte(read_u8(data, pos)?)?;
            let army = read_u8(data, pos)?;
            let match_id = read_u64(data, pos)?;
            let ticket = read_u64(data, pos)?;
            let map_id = read_str(data, pos)?;
            let seed = read_u64(data, pos)?;
            let ticks = read_u64(data, pos)?;
            let n = read_u8(data, pos)? as usize;
            let mut seats = Vec::with_capacity(n);
            for _ in 0..n {
                seats.push(MatchSeat {
                    name: read_str(data, pos)?,
                    army: read_u8(data, pos)?,
                    team: read_u8(data, pos)?,
                    faction: read_u8(data, pos)?,
                    rating: read_rating(data, pos)?,
                });
            }
            let udp = id == MSG_MATCHED_V2 && read_u8(data, pos)? != 0;
            MmMsg::Matched(MatchAssignment { match_id, ticket, mode, army, map_id, seed, ticks, seats, udp })
        }
        MSG_MATCH_HOSTED => MmMsg::MatchHosted {
            match_id: read_u64(data, pos)?,
            ticket: read_u64(data, pos)?,
            code: read_str(data, pos)?,
        },
        MSG_MATCH_CODE => MmMsg::MatchCode { match_id: read_u64(data, pos)?, code: read_str(data, pos)? },
        MSG_MATCH_JOINED => MmMsg::MatchJoined {
            match_id: read_u64(data, pos)?,
            ticket: read_u64(data, pos)?,
            army: read_u8(data, pos)?,
        },
        MSG_MATCH_REPORT | MSG_MATCH_REPORT_V2 => MmMsg::Report {
            match_id: read_u64(data, pos)?,
            ticket: read_u64(data, pos)?,
            report: MatchReport {
                army: read_u8(data, pos)?,
                outcome: MatchOutcome::from_byte(read_u8(data, pos)?),
                final_tick: read_u64(data, pos)?,
                final_hash: read_u64(data, pos)?,
            },
            factions: match id {
                MSG_MATCH_REPORT_V2 => {
                    let n = read_u8(data, pos)? as usize;
                    (0..n).map(|_| read_str(data, pos)).collect::<Result<_, _>>()?
                }
                _ => Vec::new(),
            },
        },
        MSG_MATCH_RESULT => {
            let match_id = read_u64(data, pos)?;
            let rated = read_u8(data, pos)? != 0;
            let reason = read_str(data, pos)?;
            let n = read_u8(data, pos)? as usize;
            let mut updates = Vec::with_capacity(n);
            for _ in 0..n {
                updates.push(RatingUpdate {
                    name: read_str(data, pos)?,
                    army: read_u8(data, pos)?,
                    team: read_u8(data, pos)?,
                    before: read_rating(data, pos)?,
                    after: read_rating(data, pos)?,
                });
            }
            MmMsg::Result(MatchResolution { match_id, rated, reason, updates })
        }
        MSG_RATINGS_QUERY => MmMsg::RatingsQuery {
            mode: match read_u8(data, pos)? {
                0 => None,
                b => Some(QueueMode::from_byte(b)?),
            },
            name: read_str(data, pos)?,
            limit: read_u16(data, pos)?,
        },
        MSG_RATINGS => {
            let n = read_u16(data, pos)? as usize;
            let mut entries = Vec::with_capacity(crate::replay::bounded_capacity(n, data, *pos, 16));
            for _ in 0..n {
                entries.push(read_entry(data, pos)?);
            }
            MmMsg::Ratings(entries)
        }
        MSG_PROFILE_QUERY => MmMsg::ProfileQuery { name: read_str(data, pos)?, history: read_u16(data, pos)? },
        MSG_PROFILE => MmMsg::Profile(profile::read_profile(data, pos)?),
        MSG_PROFILE_SET => MmMsg::ProfileSet {
            name: read_str(data, pos)?,
            key: read_u64(data, pos)?,
            choice: ProfileChoice::from_byte(read_u8(data, pos)?)?,
        },
        MSG_PROFILE_STATE => MmMsg::ProfileState(ProfileState {
            name: read_str(data, pos)?,
            opted_in: read_u8(data, pos)? != 0,
            since: read_u64(data, pos)?,
            deleted: read_u32(data, pos)?,
        }),
        MSG_PROFILE_EXPORT => MmMsg::ProfileExport { name: read_str(data, pos)?, key: read_u64(data, pos)? },
        MSG_PROFILE_EXPORT_DATA => MmMsg::ProfileExportData { name: read_str(data, pos)?, json: read_str(data, pos)? },
        other => return Err(format!("unknown matchmaking message {other}")),
    })
}

/// A valid ranked name: 1..=24 ASCII letters, digits, `_`, `-` or `.`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

// ---------------------------------------------------------------------------
// Configuration and the rating store
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct MatchmakingConfig {
    /// Where `ratings.farust-ratings` and `matches.log` live.
    pub ratings_dir: PathBuf,
    /// Rating window (points of `mu`) of a player who just queued.
    pub base_window: i64,
    /// Window growth per second of waiting.
    pub widen_per_sec: i64,
    pub max_window: i64,
    pub maps_1v1: Vec<String>,
    pub maps_2v2: Vec<String>,
    /// Tick limit of a ranked match (10 ticks per second of game time).
    pub match_ticks: u64,
    /// The host must register and every seat must join within this (per step).
    pub setup_timeout: Duration,
    /// After the first report, every other seat must report within this.
    pub report_timeout: Duration,
    /// A started match nobody reports for this long is void.
    pub max_match: Duration,
}

impl Default for MatchmakingConfig {
    fn default() -> Self {
        let pool = |m: &[&str]| m.iter().map(|s| s.to_string()).collect();
        Self {
            ratings_dir: default_ratings_dir(),
            base_window: 150,
            widen_per_sec: 15,
            max_window: 800,
            // Stock 512x512 maps (the 256x256 duels end in a Seraphim ACU snipe at 00:13) and
            // 4-player maps.
            maps_1v1: pool(&["SCMP_019", "SCMP_023", "SCMP_007", "SCMP_015"]),
            maps_2v2: pool(&["SCMP_015", "SCMP_017", "SCMP_022", "SCMP_026"]),
            match_ticks: 36_000,
            setup_timeout: Duration::from_secs(90),
            report_timeout: Duration::from_secs(120),
            max_match: Duration::from_secs(4 * 3600),
        }
    }
}

impl MatchmakingConfig {
    fn window(&self, waited: Duration) -> i64 {
        (self.base_window + self.widen_per_sec * waited.as_secs() as i64).min(self.max_window)
    }
    fn pool(&self, mode: QueueMode) -> &[String] {
        match mode {
            QueueMode::OneVsOne => &self.maps_1v1,
            QueueMode::TwoVsTwo => &self.maps_2v2,
        }
    }
}

pub fn default_ratings_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("FARUST_RENDEZVOUS_RATINGS_DIR")
        && !d.is_empty()
    {
        return PathBuf::from(d);
    }
    crate::savegame::data_dir("rendezvous-ratings")
}

#[derive(Debug, Clone)]
struct Stored {
    name: String,
    rating: Rating,
    games: u32,
    wins: u32,
    losses: u32,
    draws: u32,
}

/// Ratings per (mode, lower-case name) plus name -> key-hash bindings; loaded on first use.
struct RatingStore {
    dir: PathBuf,
    loaded: bool,
    keys: BTreeMap<String, KeyBinding>,
    ratings: BTreeMap<(QueueMode, String), Stored>,
    /// Phase 84: opted-in profiles (same directory, saved with the ratings).
    profiles: profile::ProfileStore,
}

/// PBKDF2-HMAC-SHA256 rounds of a stored key binding. The key is 64 random bits, so the rounds
/// are margin on top of an infeasible search, not the protection.
pub(super) const KEY_KDF_ROUNDS: u32 = 4096;

/// What the store keeps for a name: never the key, and (from v2) nothing that inverts to it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum KeyBinding {
    /// Phase 83 binding: `mix64(key ^ C)`. That function is a bijection, so anyone who reads this
    /// value can compute the key. Accepted only so existing stores keep working; the first
    /// successful claim by the key's owner replaces it with a v2 binding.
    Legacy(u64),
    /// `v2$SALT$HASH`: PBKDF2-HMAC-SHA256 of the key under a random per-name salt.
    V2 { salt: [u8; 16], hash: [u8; 32] },
}

pub(super) fn legacy_key_hash(key: u64) -> u64 {
    mix64(key ^ 0x5241_4e4b_4544_3833) // "RANKED83"
}

fn kdf(key: u64, salt: &[u8; 16]) -> [u8; 32] {
    auth::pbkdf2(&auth::key_bytes_64(key), salt, KEY_KDF_ROUNDS)
}

/// What the store knows about a name, for the secure sign-in (launcher plan phase 4b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AuthBinding {
    /// Nobody has claimed the name: the first sign-in enrols a verifier.
    Unbound,
    /// A phase-83 binding (invertible hash): the owner upgrades it once with the old flow.
    Legacy,
    /// The salt and the verifier (`PBKDF2(key, salt)`, the stored hash) of the name's key.
    Bound { salt: [u8; 16], verifier: [u8; 32] },
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

impl KeyBinding {
    fn new(key: u64) -> Self {
        let salt = relay_node::random_bytes::<16>();
        KeyBinding::V2 { salt, hash: kdf(key, &salt) }
    }

    fn verify(&self, key: u64) -> bool {
        match self {
            KeyBinding::Legacy(h) => *h == legacy_key_hash(key),
            KeyBinding::V2 { salt, hash } => relay_node::ct_eq(hash, &kdf(key, salt)),
        }
    }

    fn parse(token: &str) -> Option<Self> {
        match token.strip_prefix("v2$") {
            Some(rest) => {
                let (salt, hash) = rest.split_once('$')?;
                Some(KeyBinding::V2 { salt: unhex(salt)?, hash: unhex(hash)? })
            }
            None => u64::from_str_radix(token, 16).ok().map(KeyBinding::Legacy),
        }
    }

    fn to_token(&self) -> String {
        match self {
            KeyBinding::Legacy(h) => format!("{h:016x}"),
            KeyBinding::V2 { salt, hash } => format!("v2${}${}", hex(salt), hex(hash)),
        }
    }

    /// 64 bits that identify the binding in an export (the first bytes of a v2 hash).
    fn fingerprint(&self) -> u64 {
        match self {
            KeyBinding::Legacy(h) => *h,
            KeyBinding::V2 { hash, .. } => u64::from_be_bytes(hash[..8].try_into().expect("8 bytes")),
        }
    }
}

impl RatingStore {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            loaded: false,
            keys: BTreeMap::new(),
            ratings: BTreeMap::new(),
            profiles: profile::ProfileStore::default(),
        }
    }

    fn load(&mut self) -> Result<(), String> {
        if self.loaded {
            return Ok(());
        }
        let path = self.dir.join(STORE_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut lines = text.lines();
        if let Some(magic) = lines.next()
            && magic.trim() != STORE_MAGIC
        {
            return Err(format!("{} is not a {STORE_MAGIC} rating store", path.display()));
        }
        let bad = |l: &str| format!("bad line in {}: {l}", path.display());
        for line in lines.filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            match f.as_slice() {
                ["k", name, hash] => {
                    let b = KeyBinding::parse(hash).ok_or_else(|| bad(line))?;
                    self.keys.insert(name.to_string(), b);
                }
                ["r", mode, name, nums @ ..] if nums.len() == 6 => {
                    let mode = QueueMode::parse(mode).ok_or_else(|| bad(line))?;
                    let n: Vec<i64> =
                        nums.iter().map(|v| v.parse::<i64>()).collect::<Result<_, _>>().map_err(|_| bad(line))?;
                    if !valid_name(name) {
                        return Err(bad(line));
                    }
                    let c = |i: usize| n[i].clamp(0, u32::MAX as i64) as u32;
                    self.ratings.insert(
                        (mode, name.to_ascii_lowercase()),
                        Stored {
                            name: name.to_string(),
                            rating: Rating { mu: n[0], sigma: n[1] },
                            games: c(2),
                            wins: c(3),
                            losses: c(4),
                            draws: c(5),
                        },
                    );
                }
                _ => return Err(bad(line)),
            }
        }
        self.profiles.load(&self.dir)?;
        self.loaded = true;
        Ok(())
    }

    fn save(&self) -> Result<(), String> {
        let mut out = format!("{STORE_MAGIC}\n");
        for (name, h) in &self.keys {
            out.push_str(&format!("k {name} {}\n", h.to_token()));
        }
        for ((mode, _), s) in &self.ratings {
            out.push_str(&format!(
                "r {} {} {} {} {} {} {} {}\n",
                mode.label(),
                s.name,
                s.rating.mu,
                s.rating.sigma,
                s.games,
                s.wins,
                s.losses,
                s.draws
            ));
        }
        fs::create_dir_all(&self.dir).map_err(|e| format!("cannot create {}: {e}", self.dir.display()))?;
        let path = self.dir.join(STORE_FILE);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, out).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| format!("cannot store {}: {e}", path.display()))?;
        self.profiles.save(&self.dir)
    }

    fn log(&self, line: &str) {
        let _ = fs::create_dir_all(&self.dir);
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(self.dir.join(LOG_FILE)) {
            let _ = writeln!(f, "{ts} {line}");
        }
    }

    /// Binds `name` to `key` on first use; afterwards only that key may queue as `name`.
    fn claim(&mut self, name: &str, key: u64) -> Result<(), String> {
        self.load()?;
        let lower = name.to_ascii_lowercase();
        // Phase 4b: this connection already proved the name's key (the exchange enrolled or
        // checked the binding); no key was sent, so none is compared.
        if auth::is_proven(&lower) && matches!(self.keys.get(&lower), Some(KeyBinding::V2 { .. })) {
            return Ok(());
        }
        match self.keys.get(&lower) {
            Some(b) if b.verify(key) => {
                if matches!(b, KeyBinding::Legacy(_)) {
                    // The owner is here with the key: replace the invertible hash.
                    self.keys.insert(lower, KeyBinding::new(key));
                    self.save()?;
                }
                Ok(())
            }
            Some(_) => Err(format!("name '{name}' is registered to another player key")),
            None => {
                self.keys.insert(lower, KeyBinding::new(key));
                self.save()
            }
        }
    }

    /// The state of `name`'s binding for the secure sign-in.
    fn auth_binding(&mut self, name: &str) -> Result<AuthBinding, String> {
        self.load()?;
        Ok(match self.keys.get(&name.to_ascii_lowercase()) {
            None => AuthBinding::Unbound,
            Some(KeyBinding::Legacy(_)) => AuthBinding::Legacy,
            Some(KeyBinding::V2 { salt, hash }) => AuthBinding::Bound { salt: *salt, verifier: *hash },
        })
    }

    /// First claim of `name` by the secure sign-in (the client's verifier, never its key).
    fn auth_enrol(&mut self, name: &str, salt: [u8; 16], verifier: [u8; 32]) -> Result<(), String> {
        self.load()?;
        let lower = name.to_ascii_lowercase();
        if self.keys.contains_key(&lower) {
            return Err(format!("name '{name}' is already registered"));
        }
        self.keys.insert(lower, KeyBinding::V2 { salt, hash: verifier });
        self.save()
    }

    /// Replaces the binding of `name` (the caller proved the old one).
    fn auth_rekey(&mut self, name: &str, salt: [u8; 16], verifier: [u8; 32]) -> Result<(), String> {
        self.load()?;
        let lower = name.to_ascii_lowercase();
        let Some(KeyBinding::V2 { .. }) = self.keys.get(&lower) else {
            return Err(format!("name '{name}' has no binding to replace"));
        };
        let old = self.keys.insert(lower.clone(), KeyBinding::V2 { salt, hash: verifier });
        if let Err(e) = self.save() {
            // The binding is replaced atomically or not at all.
            if let Some(old) = old {
                self.keys.insert(lower, old);
            }
            return Err(e);
        }
        Ok(())
    }

    /// Phase 84: opt in / out after authenticating `key` for `name` (binds it on first use).
    fn choose_profile(&mut self, name: &str, key: u64, choice: ProfileChoice) -> Result<ProfileState, String> {
        if !valid_name(name) {
            return Err(format!("invalid name '{name}' (1-{MAX_NAME_LEN} letters, digits, '_', '-', '.')"));
        }
        self.claim(name, key)?;
        let st = self.profiles.choose(name, choice);
        if choice != ProfileChoice::Keep {
            self.save()?;
            let what = match choice {
                ProfileChoice::OptOut => format!("opt-out ({} history entries deleted)", st.deleted),
                _ => "opt-in".into(),
            };
            println!("matchmaking: profile {what} for {name}");
        }
        Ok(st)
    }

    /// Phase 84: the public profile of `name` (`None` = not opted in).
    fn public_profile(&mut self, name: &str, history: usize) -> Result<Option<Profile>, String> {
        self.load()?;
        let ratings = self.query(None, name, 1)?;
        Ok(self.profiles.public(name, ratings, history))
    }

    /// Phase 84: everything stored about `name` as JSON (`key` must own the name; a name
    /// nobody registered exports as empty without being bound).
    fn export(&mut self, name: &str, key: u64) -> Result<String, String> {
        if !valid_name(name) {
            return Err(format!("invalid name '{name}'"));
        }
        self.load()?;
        let lower = name.to_ascii_lowercase();
        let binding = self.keys.get(&lower);
        let proven = auth::is_proven(&lower);
        if !proven && binding.is_some_and(|b| !b.verify(key)) {
            return Err(format!("name '{name}' is registered to another player key"));
        }
        let bound = binding.map(KeyBinding::fingerprint);
        let ratings = self.query(None, name, 1)?;
        let log_lines: Vec<String> = fs::read_to_string(self.dir.join(LOG_FILE))
            .unwrap_or_default()
            .lines()
            .filter(|l| profile::log_line_names(l, name))
            .map(str::to_string)
            .collect();
        Ok(profile::export_json(&profile::ExportInput {
            name,
            key_hash: bound,
            ratings: &ratings,
            profile: self.profiles.data(name),
            log_lines: &log_lines,
        }))
    }

    fn rating(&self, mode: QueueMode, name: &str) -> Rating {
        self.ratings.get(&(mode, name.to_ascii_lowercase())).map_or_else(Rating::default, |s| s.rating)
    }

    fn entry(mode: QueueMode, s: &Stored) -> RatingEntry {
        RatingEntry {
            mode,
            name: s.name.clone(),
            rating: s.rating,
            games: s.games,
            wins: s.wins,
            losses: s.losses,
            draws: s.draws,
        }
    }

    fn query(&mut self, mode: Option<QueueMode>, name: &str, limit: usize) -> Result<Vec<RatingEntry>, String> {
        self.load()?;
        let lower = name.to_ascii_lowercase();
        let mut out: Vec<RatingEntry> = self
            .ratings
            .iter()
            .filter(|((m, n), _)| mode.is_none_or(|w| w == *m) && (name.is_empty() || *n == lower))
            .map(|((m, _), s)| Self::entry(*m, s))
            .collect();
        out.sort_by(|a, b| {
            (a.mode, std::cmp::Reverse(a.rating.display()), &a.name).cmp(&(
                b.mode,
                std::cmp::Reverse(b.rating.display()),
                &b.name,
            ))
        });
        if name.is_empty() {
            let mut per_mode: HashMap<QueueMode, usize> = HashMap::new();
            out.retain(|e| {
                let n = per_mode.entry(e.mode).or_default();
                *n += 1;
                *n <= limit
            });
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Matchmaker (server)
// ---------------------------------------------------------------------------

struct Queued {
    conn: u64,
    mode: QueueMode,
    name: String,
    faction: u8,
    rating: Rating,
    since: Instant,
    tx: mpsc::Sender<RvMsg>,
    /// Phase 106: queued as a member of this party (matched only with all members, on one team).
    party: Option<PartyTag>,
    /// Phase 276: only players of the same version are matched together.
    version: GameVersion,
    /// SEB-40: the seat's transport wish (V4 joins; older joins are TCP).
    udp: bool,
}

/// Phase 106: a party queue join (`id` from the social registry, `size` members).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PartyTag {
    pub(super) id: u64,
    pub(super) size: usize,
}

/// Phase 106: what the matcher pairs: a solo player, or a party whose members are all queued.
struct Unit {
    /// Queue indices (queue order).
    idxs: Vec<usize>,
    /// Mean `mu` in points.
    mu: i64,
    /// When the unit became complete (its last member queued).
    since: Instant,
}

/// The matchable units of `mode` in queue order (incomplete parties are skipped).
fn units(queue: &[Queued], mode: QueueMode) -> Vec<Unit> {
    let mut out: Vec<Unit> = Vec::new();
    let mut parties: BTreeMap<u64, usize> = BTreeMap::new();
    for (i, q) in queue.iter().enumerate().filter(|(_, q)| q.mode == mode) {
        match q.party {
            None => out.push(Unit { idxs: vec![i], mu: q.rating.mu_points(), since: q.since }),
            Some(p) => match parties.get(&p.id) {
                Some(&u) => out[u].idxs.push(i),
                None => {
                    parties.insert(p.id, out.len());
                    out.push(Unit { idxs: vec![i], mu: 0, since: q.since });
                }
            },
        }
    }
    for &u in parties.values() {
        let unit = &mut out[u];
        unit.mu = unit.idxs.iter().map(|&i| queue[i].rating.mu_points()).sum::<i64>() / unit.idxs.len() as i64;
        unit.since = unit.idxs.iter().map(|&i| queue[i].since).max().expect("member");
    }
    out.retain(|u| queue[u.idxs[0]].party.is_none_or(|p| u.idxs.len() == p.size));
    out.retain(|u| u.idxs.iter().all(|&i| queue[i].version == queue[u.idxs[0]].version));
    out.retain(|u| u.idxs.iter().all(|&i| queue[i].udp == queue[u.idxs[0]].udp));
    out
}

struct Seat {
    name: String,
    ticket: u64,
    army: u8,
    team: u8,
    faction: u8,
    rating: Rating,
    conn: u64,
    tx: Option<mpsc::Sender<RvMsg>>,
    report: Option<MatchReport>,
}

struct PendingMatch {
    mode: QueueMode,
    /// Phase 276: the version every seat queued with.
    version: GameVersion,
    /// SEB-40: the transport every seat queued with (UDP or TCP).
    udp: bool,
    map_id: String,
    seed: u64,
    seats: Vec<Seat>,
    /// Seats confirmed so far in army order (0 = waiting for the host's code).
    ready: usize,
    code: Option<String>,
    /// Start of the current setup step, or of the running match.
    since: Instant,
    first_report: Option<Instant>,
    resolved: Option<(MatchResolution, Instant)>,
    /// Phase 84: faction key per army from the (agreeing) v2 reports.
    factions: Option<Vec<String>>,
    /// Reports waiting for the setup to complete (see [`Matchmaker::report`]).
    held_reports: u32,
}

impl PendingMatch {
    fn running(&self) -> bool {
        self.ready == self.seats.len()
    }
    fn names(&self) -> String {
        self.seats.iter().map(|s| format!("{}:{}:{}", s.name, s.army, s.team)).collect::<Vec<_>>().join(",")
    }
}

#[derive(Default)]
struct MmInner {
    queue: Vec<Queued>,
    matches: BTreeMap<u64, PendingMatch>,
    next_conn: u64,
}

pub(super) struct Matchmaker {
    cfg: MatchmakingConfig,
    inner: Mutex<MmInner>,
    cond: Condvar,
    store: Mutex<RatingStore>,
    /// Phase 110: matches voided because the reports disagreed, for the moderation queue.
    flags: Mutex<Vec<super::moderation::ResultFlag>>,
}

impl Matchmaker {
    pub(super) fn new(cfg: MatchmakingConfig) -> Self {
        let store = Mutex::new(RatingStore::new(cfg.ratings_dir.clone()));
        Self { cfg, inner: Mutex::new(MmInner::default()), cond: Condvar::new(), store, flags: Mutex::default() }
    }

    /// Phase 113: players waiting in the ranked queue (metrics; a count only).
    pub(super) fn queued(&self) -> usize {
        self.inner.lock().map(|g| g.queue.len()).unwrap_or(0)
    }

    /// Phase 110: hands every result-mismatch flag raised since the last call to `f`, holding
    /// the flag lock throughout (a concurrent caller returns only after they were handled).
    pub(super) fn drain_flags(&self, mut f: impl FnMut(super::moderation::ResultFlag)) {
        let mut g = self.flags.lock().unwrap_or_else(|p| p.into_inner());
        for flag in g.drain(..) {
            f(flag);
        }
    }

    /// Phase 110: voids `match_id` like [`Self::void`] and flags it for the moderators (a
    /// peer claimed a result the others do not share: fake or desynced result). `extra` is a
    /// claim that was refused and so is not stored on its seat.
    fn void_flagged(&self, m: &mut PendingMatch, match_id: u64, reason: String, extra: Option<(&str, MatchReport)>) {
        if m.resolved.is_some() {
            return;
        }
        let claim = |r: &MatchReport| {
            format!("army {} says {} at tick {} hash {:016x}", r.army, r.outcome.label(), r.final_tick, r.final_hash)
        };
        let mut claims: Vec<(String, String)> = m
            .seats
            .iter()
            .map(|s| (s.name.clone(), s.report.as_ref().map_or_else(|| "no report".to_string(), claim)))
            .collect();
        if let Some((name, r)) = extra {
            claims.push((name.to_string(), format!("then {}", claim(&r))));
        }
        self.flags.lock().unwrap_or_else(|p| p.into_inner()).push(super::moderation::ResultFlag {
            match_id,
            reason: reason.clone(),
            claims,
        });
        self.void(m, match_id, reason);
    }

    /// Phase 110: a banned or cleared name leaves the queue at once.
    pub(super) fn drop_queued(&self, name: &str, reason: &str) {
        let inner = self.lock();
        for q in inner.queue.iter().filter(|q| q.name.eq_ignore_ascii_case(name)) {
            let _ = q.tx.send(RvMsg::Error(reason.to_string()));
        }
    }

    /// Phase 110 admin `clear-name`: deletes the name binding, its ratings and its profile.
    /// Returns how many rating lines were deleted.
    pub(super) fn clear_name(&self, name: &str) -> Result<usize, String> {
        let mut st = self.store();
        st.load()?;
        let lower = name.to_ascii_lowercase();
        st.keys.remove(&lower);
        let before = st.ratings.len();
        st.ratings.retain(|(_, n), _| *n != lower);
        let rated = before - st.ratings.len();
        st.profiles.choose(name, ProfileChoice::OptOut);
        st.save()?;
        Ok(rated)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MmInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn store(&self) -> std::sync::MutexGuard<'_, RatingStore> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Phase 87: authenticates `key` for `name` (binding it on first use), as a queue join
    /// does; the mod index uses it for publisher names.
    pub(super) fn claim_name(&self, name: &str, key: u64) -> Result<(), String> {
        self.store().claim(name, key)
    }

    pub(super) fn auth_binding(&self, name: &str) -> Result<AuthBinding, String> {
        self.store().auth_binding(name)
    }

    pub(super) fn auth_enrol(&self, name: &str, salt: [u8; 16], verifier: [u8; 32]) -> Result<(), String> {
        self.store().auth_enrol(name, salt, verifier)
    }

    pub(super) fn auth_rekey(&self, name: &str, salt: [u8; 16], verifier: [u8; 32]) -> Result<(), String> {
        self.store().auth_rekey(name, salt, verifier)
    }

    /// SEB-44: whether `name` has a key binding (queued, published or managed before).
    pub(super) fn name_known(&self, name: &str) -> bool {
        let mut store = self.store();
        store.load().is_ok() && store.keys.contains_key(&name.to_ascii_lowercase())
    }

    #[allow(clippy::too_many_arguments)]
    fn enqueue(
        &self,
        mode: QueueMode,
        name: &str,
        key: u64,
        faction: u8,
        profile: ProfileChoice,
        tx: mpsc::Sender<RvMsg>,
        party: Option<PartyTag>,
        version: GameVersion,
        udp: bool,
    ) -> Result<u64, String> {
        if !valid_name(name) {
            return Err(format!("invalid name '{name}' (1-{MAX_NAME_LEN} letters, digits, '_', '-', '.')"));
        }
        if let Some(p) = party
            && (p.size == 0 || p.size > mode.players() / 2)
        {
            return Err(format!("a party of {} cannot queue {}", p.size, mode.label()));
        }
        let mut inner = self.lock();
        let lower = name.to_ascii_lowercase();
        if inner.queue.iter().any(|q| q.name.eq_ignore_ascii_case(&lower)) {
            return Err(format!("'{name}' is already queued"));
        }
        if inner
            .matches
            .values()
            .any(|m| m.resolved.is_none() && m.seats.iter().any(|s| s.name.eq_ignore_ascii_case(&lower)))
        {
            return Err(format!("'{name}' is still in an unresolved match"));
        }
        let rating = {
            let mut store = self.store();
            store.claim(name, key)?;
            if profile != ProfileChoice::Keep {
                store.choose_profile(name, key, profile)?;
            }
            store.rating(mode, name)
        };
        inner.next_conn += 1;
        let conn = inner.next_conn;
        inner.queue.push(Queued {
            conn,
            mode,
            name: name.to_string(),
            faction,
            rating,
            since: Instant::now(),
            tx,
            party,
            version,
            udp,
        });
        Ok(conn)
    }

    /// Phase 106: drops every queued member of `party` (the party changed or left the queue).
    pub(super) fn cancel_party(&self, party: u64, reason: &str) {
        let mut inner = self.lock();
        inner.queue.retain(|q| {
            let hit = q.party.is_some_and(|p| p.id == party);
            if hit {
                let _ = q.tx.send(RvMsg::Error(reason.to_string()));
            }
            !hit
        });
    }

    fn status(&self, conn: u64) -> Option<QueueStatus> {
        let inner = self.lock();
        let q = inner.queue.iter().find(|q| q.conn == conn)?;
        let waited = q.since.elapsed();
        Some(QueueStatus {
            queued: inner.queue.iter().filter(|o| o.mode == q.mode && o.version == q.version && o.udp == q.udp).count()
                as u32,
            window: self.cfg.window(waited) as u32,
            waited_ms: waited.as_millis().min(u32::MAX as u128) as u32,
        })
    }

    /// Pairs waiting players (oldest first, closest `mu` within the window) into matches.
    /// Phase 106: a queued party is one unit (its mean `mu`, complete once every member
    /// queued); a solo player is a unit of one. The anchor unit takes the closest units that
    /// still fit.
    fn try_match(&self, inner: &mut MmInner, now: Instant) {
        for mode in [QueueMode::OneVsOne, QueueMode::TwoVsTwo] {
            let n = mode.players();
            loop {
                let units = units(&inner.queue, mode);
                if units.iter().map(|u| u.idxs.len()).sum::<usize>() < n {
                    break;
                }
                let mut chosen: Option<Vec<usize>> = None;
                for (ai, a) in units.iter().enumerate() {
                    let wa = self.cfg.window(now.duration_since(a.since));
                    let mut cands: Vec<(i64, Instant, usize, usize)> = units
                        .iter()
                        .enumerate()
                        .filter(|&(bi, _)| bi != ai)
                        .filter(|&(_bi, b)| inner.queue[b.idxs[0]].version == inner.queue[a.idxs[0]].version)
                        .filter(|&(_bi, b)| inner.queue[b.idxs[0]].udp == inner.queue[a.idxs[0]].udp)
                        .filter_map(|(bi, b)| {
                            let diff = (a.mu - b.mu).abs();
                            let wb = self.cfg.window(now.duration_since(b.since));
                            (diff <= wa.max(wb)).then_some((diff, b.since, b.idxs[0], bi))
                        })
                        .collect();
                    cands.sort();
                    let mut group = a.idxs.clone();
                    for c in &cands {
                        if group.len() == n {
                            break;
                        }
                        let u = &units[c.3];
                        if group.len() + u.idxs.len() <= n {
                            group.extend(&u.idxs);
                        }
                    }
                    if group.len() == n {
                        chosen = Some(group);
                        break;
                    }
                }
                let Some(group) = chosen else { break };
                // Take the group out of the queue in pick order (anchor first).
                let conns: Vec<u64> = group.iter().map(|&i| inner.queue[i].conn).collect();
                let (mut picked, rest): (Vec<Queued>, Vec<Queued>) =
                    inner.queue.drain(..).partition(|q| conns.contains(&q.conn));
                inner.queue = rest;
                picked.sort_by_key(|q| conns.iter().position(|&c| c == q.conn));
                self.create_match(inner, mode, picked, now);
            }
        }
    }

    fn create_match(&self, inner: &mut MmInner, mode: QueueMode, players: Vec<Queued>, now: Instant) {
        let players_version = players.first().map_or(GameVersion::LOCAL, |q| q.version);
        let udp = players.first().is_some_and(|q| q.udp);
        // Team split: 1v1 = anchor vs opponent; 2v2 = the split with the smallest mu gap that
        // keeps every party on one team (Phase 106).
        let (team_a, team_b): (Vec<Queued>, Vec<Queued>) = if players.len() == 4 {
            let mu: Vec<i64> = players.iter().map(|p| p.rating.mu).collect();
            let party: Vec<Option<u64>> = players.iter().map(|p| p.party.map(|t| t.id)).collect();
            let keeps = |s: &[usize; 2]| {
                (0..4).all(|i| {
                    (0..4).all(|j| party[i].is_none() || party[i] != party[j] || s.contains(&i) == s.contains(&j))
                })
            };
            let splits = [[0usize, 1], [0, 2], [0, 3]];
            let total: i64 = mu.iter().sum();
            let best = splits
                .iter()
                .filter(|s| keeps(s))
                .min_by_key(|s| (2 * (mu[s[0]] + mu[s[1]]) - total).abs())
                .copied()
                .unwrap_or(splits[0]);
            let (mut a, mut b) = (Vec::new(), Vec::new());
            for (i, p) in players.into_iter().enumerate() {
                if best.contains(&i) { a.push(p) } else { b.push(p) }
            }
            (a, b)
        } else {
            let mut it = players.into_iter();
            (it.next().into_iter().collect(), it.collect())
        };
        let match_id = loop {
            let id = generate_token();
            if id != 0 && !inner.matches.contains_key(&id) {
                break id;
            }
        };
        let seed = mix64(match_id) >> 16;
        let pool = self.cfg.pool(mode);
        let map_id = pool.get((seed % pool.len().max(1) as u64) as usize).cloned().unwrap_or_else(|| "SCMP_001".into());
        // Armies alternate teams: A0 = host (army 0), B0 = 1, A1 = 2, B1 = 3.
        let mut seats = Vec::new();
        let (mut ia, mut ib) = (team_a.into_iter(), team_b.into_iter());
        loop {
            let (a, b) = (ia.next(), ib.next());
            if a.is_none() && b.is_none() {
                break;
            }
            for (q, team) in [(a, 0u8), (b, 1u8)] {
                if let Some(q) = q {
                    let army = seats.len() as u8;
                    seats.push(Seat {
                        name: q.name,
                        ticket: generate_token(),
                        army,
                        team,
                        faction: q.faction,
                        rating: q.rating,
                        conn: q.conn,
                        tx: Some(q.tx),
                        report: None,
                    });
                }
            }
        }
        let m = PendingMatch {
            mode,
            version: players_version,
            udp,
            map_id,
            seed,
            seats,
            ready: 0,
            code: None,
            since: now,
            first_report: None,
            resolved: None,
            factions: None,
            held_reports: 0,
        };
        let public: Vec<MatchSeat> = m
            .seats
            .iter()
            .map(|s| MatchSeat {
                name: s.name.clone(),
                army: s.army,
                team: s.team,
                faction: s.faction,
                rating: s.rating,
            })
            .collect();
        for s in &m.seats {
            let a = MatchAssignment {
                match_id,
                ticket: s.ticket,
                mode,
                army: s.army,
                map_id: m.map_id.clone(),
                seed: m.seed,
                ticks: self.cfg.match_ticks,
                seats: public.clone(),
                udp: m.udp,
            };
            if let Some(tx) = &s.tx {
                let _ = tx.send(RvMsg::Mm(MmMsg::Matched(a)));
            }
        }
        println!(
            "matchmaking: {} match {match_id:016x} on {} seed {} ({}): {}",
            mode.label(),
            m.map_id,
            m.seed,
            if m.udp { "udp" } else { "tcp" },
            m.names()
        );
        inner.matches.insert(match_id, m);
    }

    /// Voids `match_id` (once) and tells every still-connected seat.
    fn void(&self, m: &mut PendingMatch, match_id: u64, reason: String) {
        if m.resolved.is_some() {
            return;
        }
        let line = format!(
            "match={match_id:016x} mode={} map={} seed={} status=void reason=\"{reason}\" players={}",
            m.mode.label(),
            m.map_id,
            m.seed,
            m.names()
        );
        eprintln!("matchmaking: {line}");
        self.store().log(&line);
        for s in &mut m.seats {
            if let Some(tx) = s.tx.take() {
                let _ = tx.send(RvMsg::Error(format!("ranked match void: {reason}")));
            }
        }
        m.resolved = Some((MatchResolution { match_id, rated: false, reason, updates: Vec::new() }, Instant::now()));
        self.cond.notify_all();
    }

    fn rate(&self, m: &mut PendingMatch, match_id: u64, report: MatchReport) {
        let outcome = match report.outcome {
            MatchOutcome::Team(0) => TeamOutcome::AWins,
            MatchOutcome::Team(_) => TeamOutcome::BWins,
            MatchOutcome::Draw => TeamOutcome::Draw,
        };
        let mut store = self.store();
        let before: Vec<Rating> = m.seats.iter().map(|s| store.rating(m.mode, &s.name)).collect();
        let pick = |team: u8| -> Vec<usize> { (0..m.seats.len()).filter(|&i| m.seats[i].team == team).collect() };
        let (ia, ib) = (pick(0), pick(1));
        let (na, nb) = rating::rate(
            &ia.iter().map(|&i| before[i]).collect::<Vec<_>>(),
            &ib.iter().map(|&i| before[i]).collect::<Vec<_>>(),
            outcome,
        );
        let mut after = before.clone();
        for (k, &i) in ia.iter().enumerate() {
            after[i] = na[k];
        }
        for (k, &i) in ib.iter().enumerate() {
            after[i] = nb[k];
        }
        let mut updates = Vec::new();
        for (i, s) in m.seats.iter().enumerate() {
            let e = store.ratings.entry((m.mode, s.name.to_ascii_lowercase())).or_insert_with(|| Stored {
                name: s.name.clone(),
                rating: Rating::default(),
                games: 0,
                wins: 0,
                losses: 0,
                draws: 0,
            });
            e.rating = after[i];
            e.games += 1;
            match report.outcome {
                MatchOutcome::Draw => e.draws += 1,
                MatchOutcome::Team(t) if t == s.team => e.wins += 1,
                MatchOutcome::Team(_) => e.losses += 1,
            }
            updates.push(RatingUpdate {
                name: s.name.clone(),
                army: s.army,
                team: s.team,
                before: before[i],
                after: after[i],
            });
        }
        let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut profiled = 0;
        for (i, s) in m.seats.iter().enumerate() {
            if !store.profiles.opted_in(&s.name) {
                continue;
            }
            let names = |same: bool| -> Vec<String> {
                m.seats
                    .iter()
                    .filter(|o| o.army != s.army && (o.team == s.team) == same)
                    .map(|o| o.name.clone())
                    .collect()
            };
            let faction = match m.factions.as_ref().and_then(|f| f.get(s.army as usize)) {
                Some(f) => f.clone(),
                None if s.faction == u8::MAX => "random".into(),
                None => format!("faction{}", s.faction),
            };
            let entry = HistoryEntry {
                mode: m.mode,
                time,
                match_id,
                result: match report.outcome {
                    MatchOutcome::Draw => GameResult::Draw,
                    MatchOutcome::Team(t) if t == s.team => GameResult::Win,
                    MatchOutcome::Team(_) => GameResult::Loss,
                },
                before: before[i],
                after: after[i],
                team: s.team,
                map_id: profile::token(&m.map_id),
                faction: profile::token(&faction),
                teammates: names(true),
                opponents: names(false),
            };
            profiled += store.profiles.record(&s.name, entry) as usize;
        }
        if let Err(e) = store.save() {
            eprintln!("matchmaking: {e}");
        }
        let line = format!(
            "match={match_id:016x} mode={} map={} seed={} status=rated outcome=\"{}\" tick={} hash={:016x} players={}",
            m.mode.label(),
            m.map_id,
            m.seed,
            report.outcome.label(),
            report.final_tick,
            report.final_hash,
            updates
                .iter()
                .map(|u| format!("{}:{}->{}", u.name, u.before.display(), u.after.display()))
                .collect::<Vec<_>>()
                .join(",")
        );
        store.log(&line);
        drop(store);
        println!("matchmaking: {line} (profiles updated: {profiled})");
        m.resolved =
            Some((MatchResolution { match_id, rated: true, reason: report.outcome.label(), updates }, Instant::now()));
        self.cond.notify_all();
    }

    fn hosted(&self, conn: u64, match_id: u64, ticket: u64, code: String) {
        let mut inner = self.lock();
        let Some(m) = inner.matches.get_mut(&match_id) else { return };
        if m.resolved.is_some() {
            return;
        }
        if m.ready != 0 || m.seats[0].ticket != ticket || m.seats[0].conn != conn || normalize_code(&code).is_none() {
            self.void(m, match_id, format!("bad host registration from {}", m.seats[0].name));
            return;
        }
        m.code = Some(code);
        m.ready = 1;
        m.since = Instant::now();
        self.release_code(m, match_id);
    }

    fn joined(&self, conn: u64, match_id: u64, ticket: u64, army: u8) {
        let mut inner = self.lock();
        let Some(m) = inner.matches.get_mut(&match_id) else { return };
        if m.resolved.is_some() {
            return;
        }
        let Some(k) = m.seats.iter().position(|s| s.ticket == ticket && s.conn == conn) else {
            self.void(m, match_id, "join confirmation with an unknown ticket".into());
            return;
        };
        if k != m.ready || m.code.is_none() {
            let name = m.seats[k].name.clone();
            self.void(m, match_id, format!("{name} joined out of order"));
            return;
        }
        if army != m.seats[k].army {
            let (name, want) = (m.seats[k].name.clone(), m.seats[k].army);
            self.void(m, match_id, format!("{name} got army {army} instead of {want}"));
            return;
        }
        m.ready += 1;
        m.since = Instant::now();
        if m.running() {
            println!("matchmaking: match {match_id:016x} started ({})", m.names());
            // Wakes a report that arrived before this confirmation (see `report`).
            self.cond.notify_all();
        } else {
            self.release_code(m, match_id);
        }
    }

    fn release_code(&self, m: &mut PendingMatch, match_id: u64) {
        let code = m.code.clone().unwrap_or_default();
        let seat = &m.seats[m.ready];
        let sent = seat.tx.as_ref().is_some_and(|tx| tx.send(RvMsg::Mm(MmMsg::MatchCode { match_id, code })).is_ok());
        if !sent {
            let name = seat.name.clone();
            self.void(m, match_id, format!("{name} left before the match started"));
        }
    }

    /// A queue stream closed: leave the queue, or void a match this seat had not joined yet.
    fn disconnected(&self, conn: u64) {
        let mut inner = self.lock();
        inner.queue.retain(|q| q.conn != conn);
        let ids: Vec<u64> = inner
            .matches
            .iter()
            .filter(|(_, m)| m.resolved.is_none() && m.seats.iter().any(|s| s.conn == conn))
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            let m = inner.matches.get_mut(&id).unwrap();
            let k = m.seats.iter().position(|s| s.conn == conn).unwrap();
            m.seats[k].tx = None;
            if k >= m.ready {
                let name = m.seats[k].name.clone();
                self.void(m, id, format!("{name} left before the match started"));
            }
        }
    }

    fn report(
        &self,
        match_id: u64,
        ticket: u64,
        report: MatchReport,
        factions: Vec<String>,
    ) -> Result<MatchResolution, String> {
        let mut inner = self.lock();
        // A report travels on its own connection, the joiners' `MatchJoined` on their queue
        // streams, and each connection has its own server thread: a report can be handled
        // before a join confirmation that was sent earlier (a joiner confirms before it plays
        // its first turn, but nothing orders two connections here). So a report that arrives
        // while the setup is still in progress waits for the match to start; it never counts
        // for a match that does not start (the setup timeout in [`Self::tick`] voids it, and a
        // report still waiting at its own deadline voids it as before).
        let setup_deadline = Instant::now() + self.cfg.setup_timeout;
        let mut held = false;
        while let Some(m) = inner.matches.get_mut(&match_id) {
            if !m.seats.iter().any(|s| s.ticket == ticket) {
                break;
            }
            let now = Instant::now();
            if m.resolved.is_some() || m.running() || now >= setup_deadline {
                if held {
                    m.held_reports -= 1;
                }
                break;
            }
            if !held {
                m.held_reports += 1;
                held = true;
            }
            inner = self.cond.wait_timeout(inner, setup_deadline - now).unwrap_or_else(|p| p.into_inner()).0;
        }
        {
            let Some(m) = inner.matches.get_mut(&match_id) else {
                return Err(format!("unknown ranked match {match_id:016x}"));
            };
            let Some(k) = m.seats.iter().position(|s| s.ticket == ticket) else {
                return Err("report with an unknown ticket".into());
            };
            if m.resolved.is_none() {
                let name = m.seats[k].name.clone();
                if !m.version.known_by_server() {
                    let v = m.version;
                    self.void(m, match_id, format!("server does not know rules v{} / protocol v{}: ranked result not rated — the server build must be updated to judge this version (unranked play is unaffected)", v.rules, v.protocol));
                } else if !m.running() {
                    self.void(m, match_id, format!("{name} reported before the match started"));
                } else if m.seats[k].report.is_some_and(|r| r != report) {
                    let reason = format!("{name} sent two different reports");
                    self.void_flagged(m, match_id, reason, Some((&name, report)));
                } else if report.army != m.seats[k].army {
                    let want = m.seats[k].army;
                    let reason = format!("{name} reported army {} instead of {want}", report.army);
                    self.void_flagged(m, match_id, reason, Some((&name, report)));
                } else if !matches!(report.outcome, MatchOutcome::Team(0 | 1) | MatchOutcome::Draw) {
                    let reason = format!("{name} reported an invalid outcome");
                    self.void_flagged(m, match_id, reason, Some((&name, report)));
                } else if !factions.is_empty()
                    && (factions.len() != m.seats.len() || factions.iter().any(|f| f.is_empty() || f.len() > 32))
                {
                    self.void(m, match_id, format!("{name} reported an invalid faction list"));
                } else if !factions.is_empty() && m.factions.as_ref().is_some_and(|f| *f != factions) {
                    self.void_flagged(m, match_id, format!("reports disagree on the factions ({name})"), None);
                } else {
                    if !factions.is_empty() {
                        m.factions = Some(factions);
                    }
                    m.seats[k].report = Some(report);
                    m.first_report.get_or_insert_with(Instant::now);
                    let reports: Vec<(String, MatchReport)> =
                        m.seats.iter().filter_map(|s| s.report.map(|r| (s.name.clone(), r))).collect();
                    let key = |r: &MatchReport| (r.outcome, r.final_tick, r.final_hash);
                    if let Some((other, r)) = reports.iter().find(|(_, r)| key(r) != key(&report)) {
                        let reason = format!(
                            "reports disagree: {name} says {} at tick {} hash {:016x}, {other} says {} at tick {} hash {:016x}",
                            report.outcome.label(),
                            report.final_tick,
                            report.final_hash,
                            r.outcome.label(),
                            r.final_tick,
                            r.final_hash
                        );
                        // Phase 110: a result only counts when every seat reports the same final
                        // hash; a claim that differs is voided and flagged, never rated.
                        self.void_flagged(m, match_id, reason, None);
                    } else if reports.len() == m.seats.len() {
                        self.rate(m, match_id, report);
                    }
                }
            }
        }
        let deadline = Instant::now() + self.cfg.report_timeout + Duration::from_secs(5);
        loop {
            if let Some((r, _)) = inner.matches.get(&match_id).and_then(|m| m.resolved.as_ref()) {
                return Ok(r.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err("timed out waiting for the other reports".into());
            }
            inner = self.cond.wait_timeout(inner, deadline - now).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    /// Periodic work: matching, setup / report timeouts, retention.
    pub(super) fn tick(&self) {
        let now = Instant::now();
        let mut inner = self.lock();
        self.try_match(&mut inner, now);
        let ids: Vec<u64> = inner.matches.keys().copied().collect();
        for id in ids {
            let m = inner.matches.get_mut(&id).unwrap();
            if let Some((_, at)) = m.resolved {
                if now.duration_since(at) > RESOLVED_RETENTION {
                    inner.matches.remove(&id);
                }
                continue;
            }
            if !m.running() {
                if now.duration_since(m.since) > self.cfg.setup_timeout {
                    let who = &m.seats[m.ready].name;
                    let reason = if m.ready == 0 {
                        format!("host {who} did not open the match in time")
                    } else {
                        format!("{who} did not join in time")
                    };
                    self.void(m, id, reason);
                }
            } else if let Some(first) = m.first_report {
                if now.duration_since(first) > self.cfg.report_timeout {
                    let missing: Vec<&str> =
                        m.seats.iter().filter(|s| s.report.is_none()).map(|s| s.name.as_str()).collect();
                    let reason = format!("missing report from {}", missing.join(", "));
                    self.void(m, id, reason);
                }
            } else if now.duration_since(m.since) > self.cfg.max_match {
                self.void(m, id, "no reports before the match deadline".into());
            }
        }
    }
}

/// Serves one queue stream (first message `QueueJoin`) until the client leaves or the stream
/// closes.
#[allow(clippy::too_many_arguments)]
pub(super) fn serve_queue(
    mut stream: TcpStream,
    mm: &Matchmaker,
    mode: QueueMode,
    name: String,
    key: u64,
    faction: u8,
    profile: ProfileChoice,
    party: Option<PartyTag>,
    version: GameVersion,
    udp: bool,
) {
    let (tx, rx) = mpsc::channel::<RvMsg>();
    let conn = match mm.enqueue(mode, &name, key, faction, profile, tx, party, version, udp) {
        Ok(c) => c,
        Err(e) => {
            let _ = send_msg(&mut stream, &RvMsg::Error(e));
            return;
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let mut last_status: Option<Instant> = None;
    loop {
        if last_status.is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
            && let Some(st) = mm.status(conn)
        {
            if send_msg(&mut stream, &RvMsg::Mm(MmMsg::QueueStatus(st))).is_err() {
                break;
            }
            last_status = Some(Instant::now());
        }
        let mut broken = false;
        while let Ok(m) = rx.try_recv() {
            let end = matches!(m, RvMsg::Error(_));
            if send_msg(&mut stream, &m).is_err() || end {
                broken = true;
                break;
            }
        }
        if broken {
            break;
        }
        match recv_msg(&mut stream) {
            Ok(RvMsg::Mm(MmMsg::QueueLeave)) => break,
            Ok(RvMsg::Mm(MmMsg::MatchHosted { match_id, ticket, code })) => mm.hosted(conn, match_id, ticket, code),
            Ok(RvMsg::Mm(MmMsg::MatchJoined { match_id, ticket, army })) => mm.joined(conn, match_id, ticket, army),
            Ok(RvMsg::Ping) => {
                if send_msg(&mut stream, &RvMsg::Pong).is_err() {
                    break;
                }
            }
            Ok(_) => {}
            Err(e) if e.contains("TimedOut") => {}
            Err(_) => break,
        }
    }
    mm.disconnected(conn);
}

pub(super) fn serve_report(
    mut stream: TcpStream,
    mm: &Matchmaker,
    match_id: u64,
    ticket: u64,
    report: MatchReport,
    factions: Vec<String>,
    flush_flags: impl FnOnce(),
) {
    let res = mm.report(match_id, ticket, report, factions);
    // Phase 110: a mismatch is on the moderation queue before any reporter hears the verdict.
    flush_flags();
    let reply = match res {
        Ok(r) => RvMsg::Mm(MmMsg::Result(r)),
        Err(e) => RvMsg::Error(e),
    };
    let _ = send_msg(&mut stream, &reply);
}

pub(super) fn serve_ratings(mut stream: TcpStream, mm: &Matchmaker, mode: Option<QueueMode>, name: &str, limit: u16) {
    let reply = match mm.store().query(mode, name, limit.clamp(1, 500) as usize) {
        Ok(e) => RvMsg::Mm(MmMsg::Ratings(e)),
        Err(e) => RvMsg::Error(e),
    };
    let _ = send_msg(&mut stream, &reply);
}

/// Start of the error a profile query gets for a name without a public profile.
pub const NO_PUBLIC_PROFILE: &str = "no public profile";

/// Phase 84: one-shot profile requests (query / opt in-out / export).
pub(super) fn serve_profile(mut stream: TcpStream, mm: &Matchmaker, msg: MmMsg) {
    let mut store = mm.store();
    let reply = match msg {
        MmMsg::ProfileQuery { name, history } => match store.public_profile(&name, history.clamp(1, 1000) as usize) {
            Ok(Some(p)) => RvMsg::Mm(MmMsg::Profile(p)),
            Ok(None) => RvMsg::Error(format!("{NO_PUBLIC_PROFILE} for '{name}' (the player has not opted in)")),
            Err(e) => RvMsg::Error(e),
        },
        MmMsg::ProfileSet { name, key, choice } => match store.choose_profile(&name, key, choice) {
            Ok(st) => RvMsg::Mm(MmMsg::ProfileState(st)),
            Err(e) => RvMsg::Error(e),
        },
        MmMsg::ProfileExport { name, key } => match store.export(&name, key) {
            Ok(json) => RvMsg::Mm(MmMsg::ProfileExportData { name, json }),
            Err(e) => RvMsg::Error(e),
        },
        _ => RvMsg::Error("unexpected profile request".into()),
    };
    drop(store);
    let _ = send_msg(&mut stream, &reply);
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// A client's queue stream: wait for a match, then (host) register the code or (joiner)
/// receive it and confirm the army.
pub struct QueueSession {
    stream: TcpStream,
    /// A match that arrived before the queue confirmation (the join completed a pairing and
    /// the server's two replies crossed); [`Self::wait_matched`] hands it out first.
    early: Option<MatchAssignment>,
}

fn wait_for<T>(
    stream: &mut TcpStream,
    timeout: Duration,
    what: &str,
    mut pick: impl FnMut(RvMsg) -> Result<Option<T>, String>,
) -> Result<T, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {what}"));
        }
        match recv_msg(stream) {
            Ok(RvMsg::Error(e)) => return Err(e),
            Ok(m) => {
                if let Some(v) = pick(m)? {
                    return Ok(v);
                }
            }
            Err(e) if e.contains("TimedOut") => {}
            Err(e) => return Err(e),
        }
    }
}

impl QueueSession {
    /// Joins the `mode` queue as `name` (`faction` = index, `None` = random).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn join(
        rendezvous_addr: &str,
        mode: QueueMode,
        name: &str,
        key: u64,
        faction: Option<u8>,
    ) -> Result<(Self, QueueStatus), String> {
        Self::join_with_profile(rendezvous_addr, mode, name, key, faction, ProfileChoice::Keep)
    }

    /// [`Self::join`] that also opts the name in to (or out of) a Phase 84 profile.
    pub fn join_with_profile(
        rendezvous_addr: &str,
        mode: QueueMode,
        name: &str,
        key: u64,
        faction: Option<u8>,
        profile: ProfileChoice,
    ) -> Result<(Self, QueueStatus), String> {
        Self::join_with_profile_udp(rendezvous_addr, mode, name, key, faction, profile, false)
    }

    /// SEB-40: [`Self::join_with_profile`] with the seat's transport wish (`udp`): a V4
    /// join first; a server that does not understand it gets the V3 join instead (TCP
    /// seats only — a UDP seat fails loudly rather than silently playing TCP).
    pub fn join_with_profile_udp(
        rendezvous_addr: &str,
        mode: QueueMode,
        name: &str,
        key: u64,
        faction: Option<u8>,
        profile: ProfileChoice,
        udp: bool,
    ) -> Result<(Self, QueueStatus), String> {
        let v4 = MmMsg::QueueJoinV4 {
            mode,
            name: name.to_string(),
            key,
            faction: faction.unwrap_or(u8::MAX),
            profile,
            version: GameVersion::LOCAL,
            udp,
        };
        match Self::open(rendezvous_addr, name, RvMsg::Mm(v4)) {
            Err(e) if e.contains("unknown rendezvous message") => {
                if udp {
                    return Err(
                        "ranked UDP needs a rendezvous from this build or newer (the server refused the queue join)"
                            .into(),
                    );
                }
                // Phase 276: versioned join first; a pre-276 server answers
                // `unknown rendezvous message` and gets the old join instead.
                let v3 = MmMsg::QueueJoinV3 {
                    mode,
                    name: name.to_string(),
                    key,
                    faction: faction.unwrap_or(u8::MAX),
                    profile,
                    version: GameVersion::LOCAL,
                };
                match Self::open(rendezvous_addr, name, RvMsg::Mm(v3)) {
                    Err(e) if e.contains("unknown rendezvous message") => {
                        let msg = MmMsg::QueueJoin {
                            mode,
                            name: name.to_string(),
                            key,
                            faction: faction.unwrap_or(u8::MAX),
                            profile,
                        };
                        Self::open(rendezvous_addr, name, RvMsg::Mm(msg))
                    }
                    r => r,
                }
            }
            r => r,
        }
    }

    /// Phase 106: joins the `mode` queue as a member of `party` (the leader queued it; every
    /// member joins with its own stream and is matched on one team with the others).
    pub fn join_party(
        rendezvous_addr: &str,
        mode: QueueMode,
        name: &str,
        key: u64,
        faction: Option<u8>,
        party: u64,
    ) -> Result<(Self, QueueStatus), String> {
        let msg = super::social::SoMsg::PartyQueueJoin {
            mode,
            name: name.to_string(),
            key,
            faction: faction.unwrap_or(u8::MAX),
            party,
        };
        Self::open(rendezvous_addr, name, RvMsg::Social(msg))
    }

    /// Phase 276: joins with this build's game version; a pre-276 server
    /// answers `unknown rendezvous message`, and the caller may fall back
    /// to [`Self::join`] (that server only ever served its own build).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn join_versioned(
        rendezvous_addr: &str,
        mode: QueueMode,
        name: &str,
        key: u64,
        faction: Option<u8>,
        version: GameVersion,
    ) -> Result<(Self, QueueStatus), String> {
        let msg = MmMsg::QueueJoinV3 {
            mode,
            name: name.to_string(),
            key,
            faction: faction.unwrap_or(u8::MAX),
            profile: ProfileChoice::Keep,
            version,
        };
        Self::open(rendezvous_addr, name, RvMsg::Mm(msg))
    }

    fn open(rendezvous_addr: &str, name: &str, join: RvMsg) -> Result<(Self, QueueStatus), String> {
        if !valid_name(name) {
            return Err(format!("invalid name '{name}' (1-{MAX_NAME_LEN} letters, digits, '_', '-', '.')"));
        }
        let connect = || {
            let (s, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
            let _ = s.set_nodelay(true);
            let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
            Ok(s)
        };
        let mut stream = auth::send_keyed(rendezvous_addr, &connect, Some(Duration::from_millis(250)), join)?;
        // The join that completes a pairing can be answered with the match before (or instead
        // of) the queue status: keep that match for `wait_matched` instead of failing the join.
        let mut early = None;
        let st = wait_for(&mut stream, Duration::from_secs(5), "the queue confirmation", |m| match m {
            RvMsg::Mm(MmMsg::QueueStatus(s)) => Ok(Some(s)),
            RvMsg::Mm(MmMsg::Matched(a)) => {
                early = Some(a);
                Ok(Some(QueueStatus { queued: 1, window: 0, waited_ms: 0 }))
            }
            other => Err(format!("unexpected queue reply {other:?}")),
        })?;
        Ok((Self { stream, early }, st))
    }

    /// Waits for `Matched`, calling `on_status` for every queue status.
    pub fn wait_matched(
        &mut self,
        timeout: Duration,
        on_status: &mut dyn FnMut(QueueStatus),
    ) -> Result<MatchAssignment, String> {
        if let Some(a) = self.early.take() {
            return Ok(a);
        }
        wait_for(&mut self.stream, timeout, "a match", |m| match m {
            RvMsg::Mm(MmMsg::QueueStatus(s)) => {
                on_status(s);
                Ok(None)
            }
            RvMsg::Mm(MmMsg::Matched(a)) => Ok(Some(a)),
            _ => Ok(None),
        })
    }

    /// Host: the lockstep host is registered under `code`.
    pub fn send_hosted(&mut self, a: &MatchAssignment, code: &str) -> Result<(), String> {
        let msg = MmMsg::MatchHosted { match_id: a.match_id, ticket: a.ticket, code: code.to_string() };
        send_msg(&mut self.stream, &RvMsg::Mm(msg))
    }

    /// Joiner: waits for this seat's turn to connect.
    pub fn wait_code(&mut self, a: &MatchAssignment, timeout: Duration) -> Result<String, String> {
        wait_for(&mut self.stream, timeout, "the match code", |m| match m {
            RvMsg::Mm(MmMsg::MatchCode { match_id, code }) if match_id == a.match_id => Ok(Some(code)),
            _ => Ok(None),
        })
    }

    /// Joiner: the host's handshake assigned `army`.
    pub fn send_joined(&mut self, a: &MatchAssignment, army: u8) -> Result<(), String> {
        let msg = MmMsg::MatchJoined { match_id: a.match_id, ticket: a.ticket, army };
        send_msg(&mut self.stream, &RvMsg::Mm(msg))
    }

    /// Leaves the queue (or closes the stream after the match setup).
    pub fn leave(mut self) {
        let _ = send_msg(&mut self.stream, &RvMsg::Mm(MmMsg::QueueLeave));
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Reports this seat's result and waits (up to `timeout`) for the server's verdict.
#[cfg_attr(not(test), allow(dead_code))]
pub fn report_result(
    rendezvous_addr: &str,
    a: &MatchAssignment,
    report: MatchReport,
    timeout: Duration,
) -> Result<MatchResolution, String> {
    report_result_with_factions(rendezvous_addr, a, report, &[], timeout)
}

/// [`report_result`] that also carries the faction key of every army (army order) for the
/// Phase 84 profiles; every reporter must send the same list.
pub fn report_result_with_factions(
    rendezvous_addr: &str,
    a: &MatchAssignment,
    report: MatchReport,
    factions: &[String],
    timeout: Duration,
) -> Result<MatchResolution, String> {
    if factions.len() > MAX_REPORT_FACTIONS {
        return Err(format!("too many factions in the report ({})", factions.len()));
    }
    let (mut s, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
    let factions = factions.to_vec();
    send_msg(
        &mut s,
        &RvMsg::Mm(MmMsg::ReportV3 {
            match_id: a.match_id,
            ticket: a.ticket,
            report,
            factions: factions.clone(),
            version: GameVersion::LOCAL,
        }),
    )?;
    let r = wait_for(&mut s, timeout, "the match result", |m| match m {
        RvMsg::Mm(MmMsg::Result(r)) => Ok(Some(r)),
        other => Err(format!("unexpected report reply {other:?}")),
    });
    match r {
        Err(e) if e.contains("unknown rendezvous message") => {
            let (mut s2, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
            let _ = s2.set_nodelay(true);
            let _ = s2.set_write_timeout(Some(Duration::from_secs(5)));
            let _ = s2.set_read_timeout(Some(Duration::from_millis(250)));
            send_msg(&mut s2, &RvMsg::Mm(MmMsg::Report { match_id: a.match_id, ticket: a.ticket, report, factions }))?;
            wait_for(&mut s2, timeout, "the match result", |m| match m {
                RvMsg::Mm(MmMsg::Result(r)) => Ok(Some(r)),
                other => Err(format!("unexpected report reply {other:?}")),
            })
        }
        r => r,
    }
}

/// Phase 276: reports a result under an explicit game version (tests and
/// future builds whose version differs from this server build's own).
#[cfg_attr(not(test), allow(dead_code))]
pub fn report_result_versioned(
    rendezvous_addr: &str,
    a: &MatchAssignment,
    report: MatchReport,
    version: GameVersion,
    timeout: Duration,
) -> Result<MatchResolution, String> {
    let (mut s, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
    send_msg(
        &mut s,
        &RvMsg::Mm(MmMsg::ReportV3 { match_id: a.match_id, ticket: a.ticket, report, factions: Vec::new(), version }),
    )?;
    wait_for(&mut s, timeout, "the match result", |m| match m {
        RvMsg::Mm(MmMsg::Result(r)) => Ok(Some(r)),
        other => Err(format!("unexpected report reply {other:?}")),
    })
}

/// Ratings of `name` (empty = the top `limit` per mode), optionally of one mode.
pub fn query_ratings(
    rendezvous_addr: &str,
    mode: Option<QueueMode>,
    name: &str,
    limit: u16,
) -> Result<Vec<RatingEntry>, String> {
    let (mut s, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    send_msg(&mut s, &RvMsg::Mm(MmMsg::RatingsQuery { mode, name: name.to_string(), limit }))?;
    match recv_msg(&mut s)? {
        RvMsg::Mm(MmMsg::Ratings(e)) => Ok(e),
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected ratings reply {other:?}")),
    }
}

fn profile_request(rendezvous_addr: &str, msg: MmMsg) -> Result<MmMsg, String> {
    let connect = || {
        let (s, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
        let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        Ok(s)
    };
    let mut s = auth::send_keyed(rendezvous_addr, &connect, Some(Duration::from_secs(10)), RvMsg::Mm(msg))?;
    match recv_msg(&mut s)? {
        RvMsg::Mm(m) => Ok(m),
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected profile reply {other:?}")),
    }
}

/// Phase 84: the public profile of `name` with at most `history` entries per mode (an
/// error when the name has not opted in).
pub fn query_profile(rendezvous_addr: &str, name: &str, history: u16) -> Result<Profile, String> {
    match profile_request(rendezvous_addr, MmMsg::ProfileQuery { name: name.to_string(), history })? {
        MmMsg::Profile(p) => Ok(p),
        other => Err(format!("unexpected profile reply {other:?}")),
    }
}

/// Phase 84: opts `name` in to / out of a public profile (`key` must own the name; the
/// first use binds it, as a queue join does). Opting out deletes the stored history.
pub fn set_profile(rendezvous_addr: &str, name: &str, key: u64, choice: ProfileChoice) -> Result<ProfileState, String> {
    match profile_request(rendezvous_addr, MmMsg::ProfileSet { name: name.to_string(), key, choice })? {
        MmMsg::ProfileState(st) => Ok(st),
        other => Err(format!("unexpected profile reply {other:?}")),
    }
}

/// Phase 84: everything the server stores about `name`, as JSON (`key` must own the name).
pub fn export_profile(rendezvous_addr: &str, name: &str, key: u64) -> Result<String, String> {
    match profile_request(rendezvous_addr, MmMsg::ProfileExport { name: name.to_string(), key })? {
        MmMsg::ProfileExportData { json, .. } => Ok(json),
        other => Err(format!("unexpected profile reply {other:?}")),
    }
}

/// A loopback rendezvous with matchmaking in a fresh temp ratings dir (short timeouts).
/// Phase 95: one valid message per matchmaking / profile id (fuzz corpus, round-trip tests).
pub(super) fn fuzz_samples() -> Vec<MmMsg> {
    let mut v = Vec::new();
    let r = Rating { mu: 1_234_567, sigma: 321_000 };
    let seat = MatchSeat { name: "Alice".into(), army: 1, team: 1, faction: 255, rating: r };
    v.push(MmMsg::QueueJoin {
        mode: QueueMode::TwoVsTwo,
        name: "Bob_2".into(),
        key: 77,
        faction: 3,
        profile: ProfileChoice::Keep,
    });
    v.push(MmMsg::QueueJoin {
        mode: QueueMode::OneVsOne,
        name: "Bob_2".into(),
        key: 77,
        faction: 255,
        profile: ProfileChoice::OptIn,
    });
    v.push(MmMsg::QueueJoinV3 {
        mode: QueueMode::OneVsOne,
        name: "Bob_2".into(),
        key: 77,
        faction: 1,
        profile: ProfileChoice::Keep,
        version: GameVersion::LOCAL,
    });
    v.push(MmMsg::QueueJoinV4 {
        mode: QueueMode::TwoVsTwo,
        name: "Udp_1".into(),
        key: 78,
        faction: 2,
        profile: ProfileChoice::Keep,
        version: GameVersion::LOCAL,
        udp: true,
    });
    v.push(MmMsg::QueueStatus(QueueStatus { queued: 3, window: 180, waited_ms: 2500 }));
    v.push(MmMsg::QueueLeave);
    v.push(MmMsg::Matched(MatchAssignment {
        match_id: 10,
        ticket: 11,
        mode: QueueMode::TwoVsTwo,
        army: 0,
        map_id: "SCMP_015".into(),
        seed: 6,
        ticks: 300,
        seats: vec![seat.clone()],
        udp: true,
    }));
    v.push(MmMsg::Matched(MatchAssignment {
        match_id: 9,
        ticket: 10,
        mode: QueueMode::OneVsOne,
        army: 1,
        map_id: "SCMP_013".into(),
        seed: 5,
        ticks: 300,
        seats: vec![seat.clone(), MatchSeat { army: 0, team: 0, ..seat }],
        udp: false,
    }));
    v.push(MmMsg::MatchHosted { match_id: 1, ticket: 2, code: "ABCD-EFGH".into() });
    v.push(MmMsg::MatchCode { match_id: 1, code: "ABCD-EFGH".into() });
    v.push(MmMsg::MatchJoined { match_id: 1, ticket: 2, army: 3 });
    let report = MatchReport { army: 2, outcome: MatchOutcome::Draw, final_tick: 300, final_hash: 0xdead };
    v.push(MmMsg::Report { match_id: 1, ticket: 2, report, factions: Vec::new() });
    v.push(MmMsg::ReportV3 { match_id: 1, ticket: 2, report, factions: Vec::new(), version: GameVersion::LOCAL });
    v.push(MmMsg::Report {
        match_id: 1,
        ticket: 2,
        report: MatchReport { outcome: MatchOutcome::Team(1), ..report },
        factions: vec!["uef".into(), "seraphim".into()],
    });
    v.push(MmMsg::Result(MatchResolution {
        match_id: 1,
        rated: true,
        reason: "team 1 won".into(),
        updates: vec![RatingUpdate { name: "A".into(), army: 0, team: 0, before: r, after: Rating::default() }],
    }));
    v.push(MmMsg::RatingsQuery { mode: None, name: String::new(), limit: 10 });
    v.push(MmMsg::RatingsQuery { mode: Some(QueueMode::OneVsOne), name: "x".into(), limit: 1 });
    v.push(MmMsg::Ratings(vec![RatingEntry {
        mode: QueueMode::TwoVsTwo,
        name: "A".into(),
        rating: r,
        games: 4,
        wins: 3,
        losses: 1,
        draws: 0,
    }]));
    v.push(MmMsg::ProfileQuery { name: "Ash".into(), history: 50 });
    v.push(MmMsg::ProfileSet { name: "Ash".into(), key: 5, choice: ProfileChoice::OptOut });
    v.push(MmMsg::ProfileState(ProfileState { name: "Ash".into(), opted_in: true, since: 9, deleted: 2 }));
    v.push(MmMsg::ProfileExport { name: "Ash".into(), key: 5 });
    v.push(MmMsg::ProfileExportData { name: "Ash".into(), json: "{}".into() });
    v.push(MmMsg::Profile(Profile {
        name: "Ash".into(),
        since: 3,
        ratings: vec![RatingEntry {
            mode: QueueMode::OneVsOne,
            name: "Ash".into(),
            rating: r,
            games: 1,
            wins: 1,
            losses: 0,
            draws: 0,
        }],
        factions: vec![FactionStat {
            mode: QueueMode::OneVsOne,
            faction: "uef".into(),
            games: 1,
            wins: 1,
            losses: 0,
            draws: 0,
        }],
        history: vec![HistoryEntry {
            mode: QueueMode::OneVsOne,
            time: 4,
            match_id: 5,
            result: GameResult::Win,
            before: Rating::default(),
            after: r,
            team: 0,
            map_id: "SCMP_019".into(),
            faction: "uef".into(),
            teammates: Vec::new(),
            opponents: vec!["Ben".into()],
        }],
        stored: vec![(QueueMode::OneVsOne, 1)],
    }));
    // Phase 83 ids are unchanged: a Keep join / faction-less report still use 29 / 36.
    v
}

#[cfg(test)]
pub(crate) fn test_server(tag: &str, cfg: impl FnOnce(&mut MatchmakingConfig)) -> (RendezvousServer, PathBuf) {
    // Phase 177: inside the test sandbox (swept by later runs), not loose in the temp folder.
    let dir = crate::platform::test_sandbox().join(format!("farust_mm_{tag}_{}", generate_token()));
    let _ = fs::remove_dir_all(&dir);
    let mut mm = MatchmakingConfig {
        ratings_dir: dir.clone(),
        match_ticks: 300,
        setup_timeout: Duration::from_secs(20),
        report_timeout: Duration::from_secs(20),
        ..MatchmakingConfig::default()
    };
    cfg(&mut mm);
    let replays = ReplayStoreConfig { dir: dir.join("replays"), ..ReplayStoreConfig::default() };
    let mods = super::ModStoreConfig { dir: dir.join("mods"), ..super::ModStoreConfig::default() };
    (RendezvousServer::bind_full("127.0.0.1:0", replays, mm, mods).unwrap(), dir)
}

#[cfg(test)]
impl RendezvousServer {
    /// Phase 106 tests: gives `name` a 2v2/1v1 rating of `mu` points (sigma 100).
    pub(crate) fn seed_rating(&self, mode: QueueMode, name: &str, mu: i64) {
        let mut store = self.state.matchmaker.store();
        store.load().unwrap();
        let s = Stored {
            name: name.into(),
            rating: Rating { mu: mu * 1000, sigma: 100_000 },
            games: 10,
            wins: 5,
            losses: 5,
            draws: 0,
        };
        store.ratings.insert((mode, name.to_ascii_lowercase()), s);
    }

    /// Players waiting in the `mode` queue.
    pub(crate) fn queued(&self, mode: QueueMode) -> usize {
        self.state.matchmaker.lock().queue.iter().filter(|q| q.mode == mode).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(m: MmMsg) {
        let raw = encode_msg(&RvMsg::Mm(m.clone()));
        assert_eq!(decode_msg(&raw).unwrap(), RvMsg::Mm(m));
    }

    #[test]
    fn matchmaking_messages_roundtrip() {
        let r = Rating { mu: 1_234_567, sigma: 321_000 };
        let seat = MatchSeat { name: "Alice".into(), army: 1, team: 1, faction: 255, rating: r };
        roundtrip(MmMsg::QueueJoin {
            mode: QueueMode::TwoVsTwo,
            name: "Bob_2".into(),
            key: 77,
            faction: 3,
            profile: ProfileChoice::Keep,
        });
        roundtrip(MmMsg::QueueJoin {
            mode: QueueMode::OneVsOne,
            name: "Bob_2".into(),
            key: 77,
            faction: 255,
            profile: ProfileChoice::OptIn,
        });
        roundtrip(MmMsg::QueueStatus(QueueStatus { queued: 3, window: 180, waited_ms: 2500 }));
        roundtrip(MmMsg::QueueLeave);
        // SEB-40: the v2 id carries the agreed UDP transport.
        roundtrip(MmMsg::QueueJoinV4 {
            mode: QueueMode::TwoVsTwo,
            name: "Udp_1".into(),
            key: 78,
            faction: 2,
            profile: ProfileChoice::Keep,
            version: GameVersion::LOCAL,
            udp: true,
        });
        roundtrip(MmMsg::Matched(MatchAssignment {
            match_id: 10,
            ticket: 11,
            mode: QueueMode::TwoVsTwo,
            army: 0,
            map_id: "SCMP_015".into(),
            seed: 6,
            ticks: 300,
            seats: vec![seat.clone()],
            udp: true,
        }));
        // SEB-40: TCP matches keep the exact v1 bytes (id 32, no trailing flag); only UDP
        // matches use v2 (id 117), which only V4 seats ever receive.
        let tcp = MatchAssignment {
            match_id: 9,
            ticket: 10,
            mode: QueueMode::OneVsOne,
            army: 1,
            map_id: "SCMP_013".into(),
            seed: 5,
            ticks: 300,
            seats: vec![seat.clone()],
            udp: false,
        };
        let raw = encode_msg(&RvMsg::Mm(MmMsg::Matched(tcp)));
        assert_eq!(raw[2], MSG_MATCHED);
        let mut udp = MatchAssignment {
            match_id: 10,
            ticket: 11,
            mode: QueueMode::OneVsOne,
            army: 0,
            map_id: "SCMP_013".into(),
            seed: 5,
            ticks: 300,
            seats: vec![seat.clone()],
            udp: true,
        };
        let raw = encode_msg(&RvMsg::Mm(MmMsg::Matched(udp.clone())));
        assert_eq!((raw[2], raw[raw.len() - 1]), (MSG_MATCHED_V2, 1));
        udp.udp = false;
        let raw = encode_msg(&RvMsg::Mm(MmMsg::Matched(udp)));
        assert_eq!(raw[2], MSG_MATCHED);
        roundtrip(MmMsg::Matched(MatchAssignment {
            match_id: 9,
            ticket: 10,
            mode: QueueMode::OneVsOne,
            army: 1,
            map_id: "SCMP_013".into(),
            seed: 5,
            ticks: 300,
            seats: vec![seat.clone(), MatchSeat { army: 0, team: 0, ..seat }],
            udp: false,
        }));
        roundtrip(MmMsg::MatchHosted { match_id: 1, ticket: 2, code: "ABCD-EFGH".into() });
        roundtrip(MmMsg::MatchCode { match_id: 1, code: "ABCD-EFGH".into() });
        roundtrip(MmMsg::MatchJoined { match_id: 1, ticket: 2, army: 3 });
        let report = MatchReport { army: 2, outcome: MatchOutcome::Draw, final_tick: 300, final_hash: 0xdead };
        roundtrip(MmMsg::Report { match_id: 1, ticket: 2, report, factions: Vec::new() });
        roundtrip(MmMsg::Report {
            match_id: 1,
            ticket: 2,
            report: MatchReport { outcome: MatchOutcome::Team(1), ..report },
            factions: vec!["uef".into(), "seraphim".into()],
        });
        roundtrip(MmMsg::Result(MatchResolution {
            match_id: 1,
            rated: true,
            reason: "team 1 won".into(),
            updates: vec![RatingUpdate { name: "A".into(), army: 0, team: 0, before: r, after: Rating::default() }],
        }));
        roundtrip(MmMsg::RatingsQuery { mode: None, name: String::new(), limit: 10 });
        roundtrip(MmMsg::RatingsQuery { mode: Some(QueueMode::OneVsOne), name: "x".into(), limit: 1 });
        roundtrip(MmMsg::Ratings(vec![RatingEntry {
            mode: QueueMode::TwoVsTwo,
            name: "A".into(),
            rating: r,
            games: 4,
            wins: 3,
            losses: 1,
            draws: 0,
        }]));
        roundtrip(MmMsg::ProfileQuery { name: "Ash".into(), history: 50 });
        roundtrip(MmMsg::ProfileSet { name: "Ash".into(), key: 5, choice: ProfileChoice::OptOut });
        roundtrip(MmMsg::ProfileState(ProfileState { name: "Ash".into(), opted_in: true, since: 9, deleted: 2 }));
        roundtrip(MmMsg::ProfileExport { name: "Ash".into(), key: 5 });
        roundtrip(MmMsg::ProfileExportData { name: "Ash".into(), json: "{}".into() });
        roundtrip(MmMsg::Profile(Profile {
            name: "Ash".into(),
            since: 3,
            ratings: vec![RatingEntry {
                mode: QueueMode::OneVsOne,
                name: "Ash".into(),
                rating: r,
                games: 1,
                wins: 1,
                losses: 0,
                draws: 0,
            }],
            factions: vec![FactionStat {
                mode: QueueMode::OneVsOne,
                faction: "uef".into(),
                games: 1,
                wins: 1,
                losses: 0,
                draws: 0,
            }],
            history: vec![HistoryEntry {
                mode: QueueMode::OneVsOne,
                time: 4,
                match_id: 5,
                result: GameResult::Win,
                before: Rating::default(),
                after: r,
                team: 0,
                map_id: "SCMP_019".into(),
                faction: "uef".into(),
                teammates: Vec::new(),
                opponents: vec!["Ben".into()],
            }],
            stored: vec![(QueueMode::OneVsOne, 1)],
        }));
        // Phase 83 ids are unchanged: a Keep join / faction-less report still use 29 / 36.
        let keep = MmMsg::QueueJoin {
            mode: QueueMode::OneVsOne,
            name: "A".into(),
            key: 1,
            faction: 0,
            profile: ProfileChoice::Keep,
        };
        assert_eq!(encode_msg(&RvMsg::Mm(keep))[2], MSG_QUEUE_JOIN);
        assert!(valid_name("Some-Player.1_x") && !valid_name("") && !valid_name("a b") && !valid_name(&"x".repeat(25)));
    }

    /// A 1v1 set up at the protocol level (no lockstep): returns both seats' assignments.
    fn setup_1v1(rv: &str, a: &str, b: &str) -> [MatchAssignment; 2] {
        let (mut qa, _) = QueueSession::join(rv, QueueMode::OneVsOne, a, 1, None).unwrap();
        let (mut qb, _) = QueueSession::join(rv, QueueMode::OneVsOne, b, 2, Some(1)).unwrap();
        let ma = qa.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        let mb = qb.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        assert_eq!((ma.match_id, ma.seats.clone()), (mb.match_id, mb.seats.clone()));
        let (host, mut host_q, join, mut join_q) = if ma.is_host() { (ma, qa, mb, qb) } else { (mb, qb, ma, qa) };
        host_q.send_hosted(&host, "ABCD-EFGH").unwrap();
        assert_eq!(join_q.wait_code(&join, Duration::from_secs(5)).unwrap(), "ABCD-EFGH");
        join_q.send_joined(&join, join.army).unwrap();
        join_q.leave();
        host_q.leave();
        [host, join]
    }

    /// Phase 276: two versions share one server without meeting; the same
    /// version matches; an unknown version's ranked result is refused with
    /// the reason, while the match itself was allowed to form.
    #[test]
    fn queue_only_matches_same_version_and_unknown_version_result_is_refused() {
        let (srv, dir) = test_server("v276", |_| {});
        let rv = srv.local_addr().to_string();
        let other = GameVersion { rules: 43, protocol: 34 };
        let (mut qa, _) = QueueSession::join_versioned(&rv, QueueMode::OneVsOne, "OldA", 11, None, other).unwrap();
        let (mut qb, _) =
            QueueSession::join_versioned(&rv, QueueMode::OneVsOne, "NewA", 12, None, GameVersion::LOCAL).unwrap();
        // Different versions: nobody is matched.
        assert!(qa.wait_matched(Duration::from_millis(700), &mut |_| {}).is_err());
        assert!(qb.wait_matched(Duration::from_millis(100), &mut |_| {}).is_err());
        // Same version partners arrive and both pairs match.
        let (mut qc, _) = QueueSession::join_versioned(&rv, QueueMode::OneVsOne, "OldB", 13, None, other).unwrap();
        let ma = qa.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        let mc = qc.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        assert_eq!(ma.match_id, mc.match_id);
        let (mut qd, _) =
            QueueSession::join_versioned(&rv, QueueMode::OneVsOne, "NewB", 14, None, GameVersion::LOCAL).unwrap();
        let mb = qb.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        let md = qd.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        assert_eq!(mb.match_id, md.match_id);
        assert_ne!(ma.match_id, mb.match_id);
        // Finish the unknown-version match setup, then report it.
        let (host, mut host_q, join, mut join_q) = if ma.is_host() { (ma, qa, mc, qc) } else { (mc, qc, ma, qa) };
        host_q.send_hosted(&host, "ABCD-EFGH").unwrap();
        assert_eq!(join_q.wait_code(&join, Duration::from_secs(5)).unwrap(), "ABCD-EFGH");
        join_q.send_joined(&join, join.army).unwrap();
        join_q.leave();
        host_q.leave();
        qb.leave();
        qd.leave();
        let rep = |army| MatchReport { army, outcome: MatchOutcome::Team(0), final_tick: 300, final_hash: 0x777 };
        let (rv2, h, j) = (rv.clone(), host.clone(), join.clone());
        let th = std::thread::spawn(move || {
            report_result_versioned(&rv2, &h, rep(0), other, Duration::from_secs(10)).unwrap()
        });
        let res_join = report_result_versioned(&rv, &j, rep(1), other, Duration::from_secs(10)).unwrap();
        let res_host = th.join().unwrap();
        assert_eq!(res_host, res_join);
        assert!(!res_host.rated && res_host.reason.contains("does not know rules v43"), "{res_host:?}");
        assert!(query_ratings(&rv, None, "OldA", 10).unwrap().is_empty(), "an unknown version rates nobody");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// SEB-40: TCP and UDP seats share one queue without meeting; same-transport pairs
    /// match, and only the UDP pair's assignment carries the v2 transport flag.
    #[test]
    fn queue_only_matches_same_transport() {
        let (srv, dir) = test_server("udp-match", |_| {});
        let rv = srv.local_addr().to_string();
        let join = |name: &str, key: u64, udp: bool| {
            QueueSession::join_with_profile_udp(&rv, QueueMode::OneVsOne, name, key, None, ProfileChoice::Keep, udp)
                .unwrap()
        };
        let (mut qt, _) = join("TcpA", 21, false);
        let (mut qu, _) = join("UdpA", 22, true);
        // Different transports: nobody is matched.
        assert!(qt.wait_matched(Duration::from_millis(700), &mut |_| {}).is_err());
        assert!(qu.wait_matched(Duration::from_millis(100), &mut |_| {}).is_err());
        // Same-transport partners arrive and both pairs match.
        let (mut qu2, _) = join("UdpB", 23, true);
        let ma = qu.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        let mb = qu2.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        assert_eq!(ma.match_id, mb.match_id);
        assert!(ma.udp && mb.udp, "the UDP pair agrees on UDP");
        let (mut qt2, _) = join("TcpB", 24, false);
        let mc = qt.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        let md = qt2.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        assert_eq!(mc.match_id, md.match_id);
        assert_ne!(ma.match_id, mc.match_id);
        assert!(!mc.udp && !md.udp, "the TCP pair stays TCP");
        qt.leave();
        qt2.leave();
        qu.leave();
        qu2.leave();
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    fn report_both(rv: &str, seats: &[MatchAssignment; 2], reports: [MatchReport; 2]) -> Vec<MatchResolution> {
        let hs: Vec<_> = seats
            .iter()
            .zip(reports)
            .map(|(a, r)| {
                let (rv, a) = (rv.to_string(), a.clone());
                std::thread::spawn(move || report_result(&rv, &a, r, Duration::from_secs(10)).unwrap())
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    }

    #[test]
    fn mismatching_or_missing_reports_void_and_agreeing_reports_rate() {
        let (srv, dir) = test_server("void", |c| c.report_timeout = Duration::from_millis(600));
        let rv = srv.local_addr().to_string();
        let rep = |army, hash| MatchReport { army, outcome: MatchOutcome::Team(0), final_tick: 300, final_hash: hash };

        // 1. The two peers end on different state hashes: void, ratings untouched.
        let m = setup_1v1(&rv, "Ann", "Ben");
        let res = report_both(&rv, &m, [rep(0, 0xaaaa), rep(1, 0xbbbb)]);
        assert_eq!(res[0], res[1], "both peers get the same verdict");
        assert!(!res[0].rated && res[0].reason.contains("disagree"), "{res:?}");
        assert!(query_ratings(&rv, None, "Ann", 10).unwrap().is_empty(), "a void match rates nobody");

        // 2. Same hash but the loser claims the win: void.
        let m = setup_1v1(&rv, "Ann", "Ben");
        let mut claim = rep(1, 0xcccc);
        claim.outcome = MatchOutcome::Team(1);
        let res = report_both(&rv, &m, [rep(0, 0xcccc), claim]);
        assert!(!res[0].rated && res[0] == res[1], "{res:?}");

        // 3. Only one peer reports: void after the report timeout.
        let m = setup_1v1(&rv, "Ann", "Ben");
        let lone = report_result(&rv, &m[0], rep(0, 0xdddd), Duration::from_secs(10)).unwrap();
        assert!(!lone.rated && lone.reason.contains("missing report from"), "{lone:?}");

        // 4. A stranger's ticket is rejected; agreeing reports rate the match.
        let m = setup_1v1(&rv, "Ann", "Ben");
        let mut forged = m[1].clone();
        forged.ticket ^= 1;
        assert!(report_result(&rv, &forged, rep(1, 1), Duration::from_secs(2)).is_err());
        let res = report_both(&rv, &m, [rep(0, 0xeeee), rep(1, 0xeeee)]);
        assert!(res[0].rated && res[0] == res[1], "{res:?}");
        let host_name = &m[0].seats[0].name;
        let ratings = query_ratings(&rv, Some(QueueMode::OneVsOne), "", 10).unwrap();
        assert_eq!(ratings.len(), 2);
        assert_eq!(&ratings[0].name, host_name, "team 0 (the host) won and leads the ladder");
        assert_eq!((ratings[0].wins, ratings[1].losses, ratings[0].games), (1, 1, 1));

        // The match log has three voids and one rated match.
        let log = fs::read_to_string(dir.join(LOG_FILE)).unwrap();
        assert_eq!(log.matches("status=void").count(), 3, "{log}");
        assert_eq!(log.matches("status=rated").count(), 1, "{log}");
        // Phase 110: every stored line is a declared record (the privacy notice lists them).
        assert_log_declared(&log);
        let store = fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        let seen = super::super::assert_lines_declared(STORE_FILE, store.strip_prefix("FARRT1\n").unwrap());
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), vec!["k", "r"]);
        // Phase 110: the two disagreeing reports were flagged for the moderators; the lone
        // reporter (missing report) was not.
        let flags = srv.state.moderation.reports(true);
        assert_eq!(flags.len(), 2, "{flags:?}");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A report can reach the server (own connection) before a joiner's `MatchJoined` (queue
    /// stream): it is held until the setup completes and then counts, the joiner's own report
    /// as well as the host's; a match whose setup never completes still rates nobody.
    #[test]
    fn a_report_overtaking_the_join_confirmation_waits_for_the_match_start() {
        let (srv, dir) = test_server("early", |_| {});
        check_early_reports(&srv);
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
        // The joiner never confirms: the setup times out (3 s leaves the matching and the host's
        // registration room on a loaded machine).
        let (srv, dir) = test_server("early_void", |c| c.setup_timeout = Duration::from_secs(3));
        check_report_before_a_start_that_never_comes(&srv);
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Both seats queued, matched, the host registered and the joiner holding the code.
    fn seat_up(rv: &str, a: &str, b: &str) -> (MatchAssignment, QueueSession, MatchAssignment, QueueSession) {
        let (mut qa, _) = QueueSession::join(rv, QueueMode::OneVsOne, a, 1, None).unwrap();
        let (mut qb, _) = QueueSession::join(rv, QueueMode::OneVsOne, b, 2, Some(1)).unwrap();
        let ma = qa.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        let mb = qb.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap();
        let (host, mut host_q, join, mut join_q) = if ma.is_host() { (ma, qa, mb, qb) } else { (mb, qb, ma, qa) };
        host_q.send_hosted(&host, "ABCD-EFGH").unwrap();
        assert_eq!(join_q.wait_code(&join, Duration::from_secs(5)).unwrap(), "ABCD-EFGH");
        (host, host_q, join, join_q)
    }

    fn early_rep(army: u8) -> MatchReport {
        MatchReport { army, outcome: MatchOutcome::Team(0), final_tick: 300, final_hash: 0x5a5a }
    }

    /// Waits (no fixed sleep) until `n` reports of `match_id` are held on the server.
    fn wait_held(srv: &RendezvousServer, match_id: u64, n: u32) {
        let held = || srv.state.matchmaker.lock().matches.get(&match_id).map_or(0, |m| m.held_reports);
        let t0 = Instant::now();
        while held() != n {
            assert!(t0.elapsed() < Duration::from_secs(20), "{} of {n} early reports reached the server", held());
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn check_early_reports(srv: &RendezvousServer) {
        let rv = srv.local_addr().to_string();
        let spawn_report = |a: &MatchAssignment, r: MatchReport| {
            let (rv, a) = (rv.clone(), a.clone());
            std::thread::spawn(move || report_result(&rv, &a, r, Duration::from_secs(20)).unwrap())
        };
        // Both reports arrive before the joiner's confirmation is handled.
        let (host, host_q, join, mut join_q) = seat_up(&rv, "Ann", "Ben");
        let early = [spawn_report(&host, early_rep(0)), spawn_report(&join, early_rep(1))];
        wait_held(srv, host.match_id, 2);
        join_q.send_joined(&join, join.army).unwrap();
        join_q.leave();
        host_q.leave();
        let [a, b] = early.map(|h| h.join().unwrap());
        assert!(a.rated && a == b, "{a:?} / {b:?}");
        wait_held(srv, host.match_id, 0);
    }

    fn check_report_before_a_start_that_never_comes(srv: &RendezvousServer) {
        let rv = srv.local_addr().to_string();
        let (_host, host_q, join, join_q) = seat_up(&rv, "Cid", "Dee");
        let res = report_result(&rv, &join, early_rep(1), Duration::from_secs(20)).unwrap();
        assert!(!res.rated, "{res:?}");
        assert!(
            res.reason.ends_with("did not join in time") || res.reason.ends_with("reported before the match started"),
            "{res:?}"
        );
        assert!(query_ratings(&rv, None, "Cid", 10).unwrap().is_empty(), "a match that never started rates nobody");
        join_q.leave();
        host_q.leave();
    }

    /// `matches.log` lines: `TIME key=value ...` with the keys declared for their status.
    fn assert_log_declared(log: &str) {
        for line in log.lines() {
            let (time, mut rest) = line.split_once(' ').unwrap();
            assert!(time.parse::<u64>().is_ok(), "{line}");
            let mut keys = vec!["time".to_string()];
            let mut status = String::new();
            while !rest.is_empty() {
                let (k, v) = rest.split_once('=').unwrap_or_else(|| panic!("{line}"));
                let (value, tail) = match v.strip_prefix('"') {
                    Some(q) => {
                        let end = q.find('"').unwrap();
                        (&q[..end], q[end + 1..].trim_start())
                    }
                    None => v.split_once(' ').unwrap_or((v, "")),
                };
                if k == "status" {
                    status = value.to_string();
                }
                keys.push(k.to_string());
                rest = tail;
            }
            let r = super::super::STORED_RECORDS
                .iter()
                .find(|r| r.file == LOG_FILE && r.tag == status)
                .unwrap_or_else(|| panic!("undeclared match log status '{status}': {line}"));
            assert_eq!(keys, r.fields, "{line}");
        }
    }

    /// Phase 110 abuse scenario: one client claims a win with a different final hash. The
    /// result is not rated (both players keep their ratings), and the match is flagged for
    /// the moderators with both claims; an honest rematch rates normally.
    #[test]
    fn fake_ranked_result_with_another_hash_is_flagged_not_rated() {
        let (srv, dir) = test_server("fake", |_| {});
        let rv = srv.local_addr().to_string();
        let honest = |army| MatchReport { army, outcome: MatchOutcome::Team(1), final_tick: 300, final_hash: 0x1111 };
        let m = setup_1v1(&rv, "Honest", "Cheater");
        let (h, c) = if m[0].me().unwrap().name == "Honest" { (0, 1) } else { (1, 0) };
        let cheater_team = m[c].me().unwrap().team;
        // The honest peer's world: team 1 won at tick 300, hash 0x1111. The cheater claims its
        // own team won, with the hash of a world it doctored.
        let mut reports = [honest(m[0].army), honest(m[1].army)];
        reports[h].outcome = MatchOutcome::Team(1 - cheater_team);
        reports[c] = MatchReport {
            army: m[c].army,
            outcome: MatchOutcome::Team(cheater_team),
            final_tick: 300,
            final_hash: 0x6666,
        };
        let res = report_both(&rv, &m, reports);
        assert!(!res[0].rated && res[0] == res[1], "{res:?}");
        assert!(res[0].updates.is_empty());
        assert!(query_ratings(&rv, None, "", 10).unwrap().is_empty(), "nobody was rated");
        let flags: Vec<_> = srv
            .state
            .moderation
            .reports(false)
            .into_iter()
            .filter(|r| r.draft.category == super::super::ReportCategory::ResultMismatch)
            .collect();
        assert_eq!(flags.len(), 1, "{flags:?}");
        let f = &flags[0];
        assert_eq!(f.draft.match_id, m[0].match_id);
        assert_eq!(f.reporter, "-");
        assert!(
            f.draft.chat.iter().any(|l| l.starts_with("Cheater: ") && l.contains("hash 0000000000006666")),
            "{f:?}"
        );
        assert!(f.draft.chat.iter().any(|l| l.starts_with("Honest: ") && l.contains("hash 0000000000001111")), "{f:?}");
        assert!(f.draft.note.contains("Honest") && f.draft.note.contains("Cheater"), "{f:?}");
        // The operator sees it in the report list.
        let tok = super::super::read_admin_token(&dir).unwrap();
        let lines = super::super::admin_request(&rv, &tok, super::super::AdminCmd::Reports { all: false }).unwrap();
        assert!(
            lines.iter().any(|l| l.contains("server -> ") && l.contains("result-mismatch (post-game)")),
            "{lines:?}"
        );
        // An agreeing rematch is rated.
        let m = setup_1v1(&rv, "Honest", "Cheater");
        let res = report_both(&rv, &m, [honest(m[0].army), honest(m[1].army)]);
        assert!(res[0].rated, "{res:?}");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    fn report_both_factions(
        rv: &str,
        seats: &[MatchAssignment; 2],
        reports: [MatchReport; 2],
        factions: [&[&str]; 2],
    ) -> Vec<MatchResolution> {
        let hs: Vec<_> = seats
            .iter()
            .zip(reports)
            .zip(factions)
            .map(|((a, r), f)| {
                let (rv, a) = (rv.to_string(), a.clone());
                let f: Vec<String> = f.iter().map(|s| s.to_string()).collect();
                std::thread::spawn(move || {
                    report_result_with_factions(&rv, &a, r, &f, Duration::from_secs(10)).unwrap()
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    }

    /// Phase 84 privacy rules: profiles only exist after an opt-in with the name's key, only
    /// rated games are recorded, the export (key only) holds everything stored, opting out
    /// deletes the history, and both survive a restart.
    #[test]
    fn profiles_are_opt_in_key_bound_exportable_and_deleted_on_opt_out() {
        let (srv, dir) = test_server("profile", |c| c.base_window = 1000);
        let rv = srv.local_addr().to_string();
        let rep = |army, hash| MatchReport { army, outcome: MatchOutcome::Team(0), final_tick: 300, final_hash: hash };
        // setup_1v1 binds Ann to key 1 and Ben to key 2.
        let m = setup_1v1(&rv, "Ann", "Ben");
        let res = report_both_factions(&rv, &m, [rep(0, 7), rep(1, 7)], [&["aeon", "uef"], &["aeon", "uef"]]);
        assert!(res[0].rated);
        assert!(query_profile(&rv, "Ann", 10).unwrap_err().starts_with(NO_PUBLIC_PROFILE), "no profile before opt-in");

        // Opt-in needs the key the name is bound to.
        assert!(set_profile(&rv, "Ann", 99, ProfileChoice::OptIn).unwrap_err().contains("another player key"));
        assert!(set_profile(&rv, "bad name", 1, ProfileChoice::OptIn).is_err());
        let st = set_profile(&rv, "ann", 1, ProfileChoice::OptIn).unwrap();
        assert!(st.opted_in && st.since > 0 && st.deleted == 0);
        let p = query_profile(&rv, "Ann", 10).unwrap();
        assert!(p.history.is_empty() && p.factions.is_empty(), "games before the opt-in are not recorded");
        assert_eq!(p.ratings.len(), 1, "the ladder rating is shown");

        // A void match is not recorded; a rated one is (with the reported faction).
        let m = setup_1v1(&rv, "Ann", "Ben");
        let res = report_both(&rv, &m, [rep(0, 8), rep(1, 9)]);
        assert!(!res[0].rated);
        let m = setup_1v1(&rv, "Ann", "Ben");
        let ann_army = m.iter().find(|a| a.me().unwrap().name == "Ann").unwrap().army as usize;
        let res =
            report_both_factions(&rv, &m, [rep(0, 5), rep(1, 5)], [&["cybran", "seraphim"], &["cybran", "seraphim"]]);
        assert!(res[0].rated);
        let p = query_profile(&rv, "Ann", 10).unwrap();
        assert_eq!(p.history.len(), 1);
        let h = &p.history[0];
        assert_eq!(h.faction, ["cybran", "seraphim"][ann_army]);
        assert_eq!(
            (h.opponents.clone(), h.result),
            (vec!["Ben".to_string()], if ann_army == 0 { GameResult::Win } else { GameResult::Loss })
        );
        assert_eq!(p.factions.len(), 1);
        assert_eq!(p.factions[0].games, 1);

        // Peers that disagree on the factions void the match.
        let m = setup_1v1(&rv, "Ann", "Ben");
        let res = report_both_factions(&rv, &m, [rep(0, 6), rep(1, 6)], [&["uef", "aeon"], &["aeon", "aeon"]]);
        assert!(!res[0].rated && res[0].reason.contains("factions"), "{res:?}");
        assert_eq!(query_profile(&rv, "Ann", 10).unwrap().history.len(), 1);

        // Export: key only; holds the binding, ratings, profile and Ann's log lines.
        assert!(export_profile(&rv, "Ann", 2).unwrap_err().contains("another player key"));
        let json = export_profile(&rv, "Ann", 1).unwrap();
        assert!(json.contains("\"format\": \"farust-profile-export-1\"") && json.contains("\"key_binding\": \""));
        assert_eq!(json.matches("\"match_id\"").count(), 1, "{json}");
        assert_eq!(json.matches("status=").count(), 4, "every logged match of Ann: {json}");
        assert!(json.contains("\"opponents\": [\"Ben\"]") && !json.contains("\"key\": 1"));
        let nobody = export_profile(&rv, "Nobody", 3).unwrap();
        assert!(nobody.contains("\"key_binding\": null") && nobody.contains("\"profile\": null"));
        assert!(set_profile(&rv, "Nobody", 4, ProfileChoice::Keep).is_ok(), "export did not bind the name to key 3");

        // The profile survives a restart; opting out deletes it (the ladder rating stays).
        drop(srv);
        let srv = RendezvousServer::bind_with_config(
            "127.0.0.1:0",
            ReplayStoreConfig { dir: dir.join("replays"), ..ReplayStoreConfig::default() },
            MatchmakingConfig { ratings_dir: dir.clone(), ..MatchmakingConfig::default() },
        )
        .unwrap();
        let rv = srv.local_addr().to_string();
        assert_eq!(query_profile(&rv, "Ann", 10).unwrap(), p);
        let st = set_profile(&rv, "Ann", 1, ProfileChoice::OptOut).unwrap();
        assert!(!st.opted_in && st.deleted == 1);
        assert!(query_profile(&rv, "Ann", 10).unwrap_err().starts_with(NO_PUBLIC_PROFILE));
        assert_eq!(query_ratings(&rv, None, "Ann", 10).unwrap().len(), 1);
        let store = fs::read_to_string(dir.join(profile::PROFILE_FILE)).unwrap();
        assert!(!store.to_ascii_lowercase().contains("ann"), "nothing about Ann left: {store}");
        assert!(!export_profile(&rv, "Ann", 1).unwrap().contains("\"history\""));
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_store_caps_history_and_roundtrips() {
        let dir = std::env::temp_dir().join(format!("farust_pf_{}_{}", std::process::id(), generate_token()));
        let mut store = profile::ProfileStore::default();
        store.choose("Zed", ProfileChoice::OptIn);
        let entry = |i: u64, mode| HistoryEntry {
            mode,
            time: 1_700_000_000 + i,
            match_id: i,
            result: if i.is_multiple_of(2) { GameResult::Win } else { GameResult::Draw },
            before: Rating::default(),
            after: Rating { mu: 1_600_000 + i as i64, sigma: 400_000 },
            team: 1,
            map_id: profile::token("SCMP 019"),
            faction: profile::token(""),
            teammates: vec!["Mate".into()],
            opponents: vec!["A".into(), "B".into()],
        };
        for i in 0..(profile::MAX_HISTORY_PER_MODE as u64 + 5) {
            store.record("zed", entry(i, QueueMode::TwoVsTwo));
        }
        store.record("Zed", entry(9999, QueueMode::OneVsOne));
        assert!(!store.record("Other", entry(1, QueueMode::OneVsOne)), "not opted in");
        let p = store.public("ZED", Vec::new(), 3).unwrap();
        assert_eq!(p.history.len(), 4, "last 3 per mode");
        assert_eq!(
            p.stored,
            vec![(QueueMode::OneVsOne, 1), (QueueMode::TwoVsTwo, profile::MAX_HISTORY_PER_MODE as u32)]
        );
        assert_eq!(p.history[0].map_id, "SCMP_019");
        assert_eq!(p.history[0].faction, "-");
        let fac = p.factions.iter().find(|f| f.mode == QueueMode::TwoVsTwo).unwrap();
        assert_eq!(fac.games, profile::MAX_HISTORY_PER_MODE as u32 + 5, "stats keep counting past the history cap");
        store.save(&dir).unwrap();
        let text = fs::read_to_string(dir.join("profiles.farust-profiles")).unwrap();
        let seen =
            super::super::assert_lines_declared("profiles.farust-profiles", text.strip_prefix("FARPF1\n").unwrap());
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), vec!["f", "h", "p"]);
        let mut back = profile::ProfileStore::default();
        back.load(&dir).unwrap();
        assert_eq!(back.public("zed", Vec::new(), 2000), store.public("zed", Vec::new(), 2000));
        assert_eq!(profile_from_bytes(&profile_to_bytes(&p)).unwrap(), p);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn queue_rejects_name_theft_duplicates_and_far_ratings_until_the_window_widens() {
        let (srv, dir) = test_server("queue", |c| {
            c.base_window = 50;
            c.widen_per_sec = 400;
        });
        let rv = srv.local_addr().to_string();
        let (q1, _) = QueueSession::join(&rv, QueueMode::OneVsOne, "Cara", 11, None).unwrap();
        assert!(QueueSession::join(&rv, QueueMode::TwoVsTwo, "cara", 11, None).is_err(), "already queued");
        assert!(QueueSession::join(&rv, QueueMode::OneVsOne, "Dan Smith", 1, None).is_err(), "invalid name");
        q1.leave();
        // Wait for the server to handle the leave (no fixed sleep), so the refusal below is the
        // key check and not "already queued".
        let t0 = Instant::now();
        while srv.queued(QueueMode::OneVsOne) != 0 {
            assert!(t0.elapsed() < Duration::from_secs(20), "the leave never reached the server");
            std::thread::sleep(Duration::from_millis(2));
        }
        let e = QueueSession::join(&rv, QueueMode::OneVsOne, "CARA", 12, None).err().expect("wrong key for the name");
        assert!(e.contains("another player key"), "{e}");

        // A strong and a new player: too far apart at first, matched once the window widened.
        {
            let mm = &srv.state.matchmaker;
            let mut store = mm.store();
            store.load().unwrap();
            let strong = Stored {
                name: "Pro".into(),
                rating: Rating { mu: 2_300_000, sigma: 80_000 },
                games: 50,
                wins: 40,
                losses: 10,
                draws: 0,
            };
            store.ratings.insert((QueueMode::OneVsOne, "pro".into()), strong);
        }
        let t0 = Instant::now();
        let (mut qp, _) = QueueSession::join(&rv, QueueMode::OneVsOne, "Pro", 5, None).unwrap();
        let (mut qn, _) = QueueSession::join(&rv, QueueMode::OneVsOne, "Newbie", 6, None).unwrap();
        let mut windows = Vec::new();
        let a = qn.wait_matched(Duration::from_secs(10), &mut |s| windows.push(s.window)).unwrap();
        let waited = t0.elapsed();
        assert!(waited >= Duration::from_secs(1), "matched only after the window grew past 800 ({waited:?})");
        assert!(windows.windows(2).all(|w| w[0] <= w[1]), "{windows:?}");
        assert_eq!(qp.wait_matched(Duration::from_secs(5), &mut |_| {}).unwrap().match_id, a.match_id);
        drop((qp, qn));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Inverse of splitmix64's finalizer (what `mix64` is), to show what a stored hash gives away.
    fn unmix64(mut x: u64) -> u64 {
        fn inv_mul(a: u64) -> u64 {
            let mut inv = a; // Newton: correct to 5 bits, doubles per step
            for _ in 0..6 {
                inv = inv.wrapping_mul(2u64.wrapping_sub(a.wrapping_mul(inv)));
            }
            inv
        }
        x ^= x >> 31 ^ x >> 62;
        x = x.wrapping_mul(inv_mul(0x94D0_49BB_1331_11EB));
        x ^= x >> 27 ^ x >> 54;
        x = x.wrapping_mul(inv_mul(0xBF58_476D_1CE4_E5B9));
        x ^= x >> 30 ^ x >> 60;
        x.wrapping_sub(0x9E37_79B9_7F4A_7C15)
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("farust_keybind_{tag}_{}_{}", std::process::id(), generate_token()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn stored_key_hash_is_not_reversible() {
        // The old binding was: anyone holding the store could compute every key.
        let key = 0x1234_5678_9abc_def1u64;
        assert_eq!(unmix64(legacy_key_hash(key)) ^ 0x5241_4e4b_4544_3833, key, "the Phase 83 hash inverts");

        let dir = scratch_dir("rev");
        let mut st = RatingStore::new(dir.clone());
        st.claim("Ash", key).unwrap();
        st.claim("Birch", key).unwrap();
        let text = fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("k ")).collect();
        assert_eq!(lines.len(), 2, "{text}");
        for l in &lines {
            let tok = l.split_whitespace().nth(2).unwrap();
            assert!(tok.starts_with("v2$"), "{l}");
            // No 64-bit word of the salt or the hash inverts to the key (the old inversion), and
            // the key itself is not in the file.
            let hexs: Vec<&str> = tok.trim_start_matches("v2$").split('$').collect();
            for h in hexs {
                for w in h.as_bytes().chunks(16).filter(|c| c.len() == 16) {
                    let v = u64::from_str_radix(std::str::from_utf8(w).unwrap(), 16).unwrap();
                    assert_ne!(unmix64(v) ^ 0x5241_4e4b_4544_3833, key, "{l}");
                    assert_ne!(v, key, "{l}");
                }
            }
        }
        assert!(!text.contains(&format!("{key:016x}")), "{text}");
        // Salted: the same key under two names stores different values.
        let toks: Vec<&str> = lines.iter().map(|l| l.split_whitespace().nth(2).unwrap()).collect();
        assert_ne!(toks[0], toks[1]);
        // And it still authenticates: right key accepted (also after a reload), wrong one refused.
        let mut again = RatingStore::new(dir.clone());
        again.claim("ash", key).unwrap();
        assert!(again.claim("Ash", key ^ 1).unwrap_err().contains("another player key"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_legacy_binding_still_works_and_is_upgraded_on_first_use() {
        let key = 0x0123_4567_89ab_cdefu64;
        let dir = scratch_dir("legacy");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(STORE_FILE), format!("{STORE_MAGIC}\nk ash {:016x}\n", legacy_key_hash(key))).unwrap();
        let mut st = RatingStore::new(dir.clone());
        assert!(st.claim("Ash", key ^ 2).is_err(), "a wrong key is refused against a legacy binding");
        assert!(fs::read_to_string(dir.join(STORE_FILE)).unwrap().contains(&format!("{:016x}", legacy_key_hash(key))));
        st.claim("Ash", key).unwrap();
        let text = fs::read_to_string(dir.join(STORE_FILE)).unwrap();
        assert!(text.contains("k ash v2$"), "{text}");
        assert!(!text.contains(&format!("{:016x}", legacy_key_hash(key))), "{text}");
        let _ = fs::remove_dir_all(&dir);
    }
}
