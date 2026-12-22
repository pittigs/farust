//! Phase 108: tournaments on the rendezvous server.
//!
//! A tournament is created by an organizer under their ranked name (authenticated by
//! the same per-install key as the Phase 83 queue), players join and check in, and the
//! organizer (or the check-in deadline) starts the bracket built by
//! [`crate::tournament`]. Every ready match is an **auto-created lobby**: the server
//! fixes its map (from the tournament's pool), seed, tick limit, faction rule and game
//! mode; the first-listed player hosts a normal invite-code lockstep lobby and tells
//! the server the code (`Hosted`), the opponent (and an attached caster, as a live
//! observer) joins with it. Results count only when both players report the same
//! winner with the same final state hash; a disagreement flags the match disputed.
//!
//! Wire: message ids `80..=89` (Phase 106 used `60..=66`; `70..=79` and `90..=99` are
//! reserved for parallel work). Like Phase 106, the hello carries
//! [`TOURNAMENT_VERSION`] ahead of a length-prefixed body, and a version mismatch is
//! answered with the frozen `TourneyRefused` encoding. A pre-108 rendezvous answers
//! id 80 with `unknown rendezvous message`, which clients report as "this rendezvous
//! does not support tournaments". Ids 87–89 are reserved for later tournament messages
//! and are never sent by this version.
//!
//! Stored fields (`tournaments.farust-tournaments`, `FARTO1`, next to the ratings):
//! see `docs/RENDEZVOUS-DATA.md`.

use super::*;
use crate::tournament::{
    Entrant, FactionRule, Format, MatchStatus, Phase, ReportOutcome, TMatch, Tournament, TournamentView, TourneyConfig,
};
use std::collections::BTreeMap;

pub(super) const MSG_TOURN_HELLO: u8 = 80;
const MSG_TOURN_WELCOME: u8 = 81;
const MSG_TOURN_REFUSED: u8 = 82;
const MSG_TOURN_REQUEST: u8 = 83;
const MSG_TOURN_DONE: u8 = 84;
const MSG_TOURN_REPORT: u8 = 85;
const MSG_TOURN_REPORT_RESULT: u8 = 86;
// 87..=89 reserved (never sent by TOURNAMENT_VERSION 1).

pub const TOURNAMENT_VERSION: u16 = 1;
const STORE_FILE: &str = "tournaments.farust-tournaments";
const STORE_MAGIC: &str = "FARTO1";
const MAX_TOURNAMENTS: usize = 256;
const MAX_MATCHES_WIRE: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TourneyReq {
    Create(TourneyConfig),
    Join(u64),
    Leave(u64),
    CheckIn(u64),
    OpenCheckIn(u64),
    Start { tourney: u64, force: bool },
    Status(u64),
    List,
    Hosted { tourney: u64, match_id: u32, code: String },
    AttachCaster { tourney: u64, match_id: u32, caster: String },
    ResetMatch { tourney: u64, match_id: u32 },
    Forfeit { tourney: u64, match_id: u32, loser: String },
    Sweep(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ToMsg {
    Hello {
        version: u16,
        body: Vec<u8>,
    },
    Welcome {
        version: u16,
    },
    Refused {
        server_version: u16,
        reason: String,
    },
    Request {
        seq: u32,
        req: TourneyReq,
    },
    /// `blob` is an encoded [`TournamentView`] (Status/Create/...) or an encoded view
    /// list (`List`), empty on error.
    Done {
        seq: u32,
        error: String,
        tourney: u64,
        blob: Vec<u8>,
    },
    Report {
        tourney: u64,
        match_id: u32,
        ticket: u64,
        winner: Option<String>,
        final_hash: u64,
        final_tick: u64,
    },
    ReportResult {
        outcome: u8,
        error: String,
        blob: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HelloBody {
    pub(super) name: String,
    pub(super) key: u64,
}

impl HelloBody {
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        write_str(&mut out, &self.name);
        out.extend_from_slice(&self.key.to_le_bytes());
        out
    }
    pub(super) fn decode(data: &[u8]) -> Result<Self, String> {
        let mut pos = 0;
        let b = Self { name: read_str(data, &mut pos)?, key: read_u64(data, &mut pos)? };
        if pos != data.len() {
            return Err("trailing bytes in tournament hello".into());
        }
        Ok(b)
    }
}

// ---------------------------------------------------------------------------
// Codec
// ---------------------------------------------------------------------------

fn write_cfg(out: &mut Vec<u8>, c: &TourneyConfig) {
    write_str(out, &c.name);
    let (k, r) = c.format.byte();
    out.extend([k, r]);
    write_u16(out, c.max_players.min(u16::MAX as usize) as u16);
    write_u16(out, c.map_pool.len().min(u16::MAX as usize) as u16);
    for m in &c.map_pool {
        write_str(out, m);
    }
    out.push(c.faction_rule.byte());
    write_str(out, &c.game_mode);
    out.extend_from_slice(&c.tick_limit.to_le_bytes());
    out.extend_from_slice(&c.checkin_secs.to_le_bytes());
    out.extend_from_slice(&c.seed.to_le_bytes());
}

fn read_cfg(data: &[u8], pos: &mut usize) -> Result<TourneyConfig, String> {
    let name = read_str(data, pos)?;
    let format = Format::from_byte(read_u8(data, pos)?, read_u8(data, pos)?)?;
    let max_players = read_u16(data, pos)? as usize;
    let n = read_u16(data, pos)? as usize;
    if n > crate::tournament::MAX_MAP_POOL {
        return Err("map pool too large".into());
    }
    let mut map_pool = Vec::with_capacity(n);
    for _ in 0..n {
        map_pool.push(read_str(data, pos)?);
    }
    let faction_rule = FactionRule::from_byte(read_u8(data, pos)?)?;
    let game_mode = read_str(data, pos)?;
    let tick_limit = read_u64(data, pos)?;
    let checkin_secs = read_u64(data, pos)?;
    let seed = read_u64(data, pos)?;
    Ok(TourneyConfig { name, format, max_players, map_pool, faction_rule, game_mode, tick_limit, checkin_secs, seed })
}

fn write_opt_str(out: &mut Vec<u8>, s: &Option<String>) {
    match s {
        Some(v) => {
            out.push(1);
            write_str(out, v);
        }
        None => out.push(0),
    }
}

fn read_opt_str(data: &[u8], pos: &mut usize) -> Result<Option<String>, String> {
    match read_u8(data, pos)? {
        0 => Ok(None),
        _ => Ok(Some(read_str(data, pos)?)),
    }
}

fn status_byte(s: MatchStatus) -> u8 {
    match s {
        MatchStatus::Pending => 0,
        MatchStatus::Ready => 1,
        MatchStatus::Confirmed => 2,
        MatchStatus::Disputed => 3,
        MatchStatus::Walkover => 4,
    }
}

fn status_from_byte(b: u8) -> Result<MatchStatus, String> {
    match b {
        0 => Ok(MatchStatus::Pending),
        1 => Ok(MatchStatus::Ready),
        2 => Ok(MatchStatus::Confirmed),
        3 => Ok(MatchStatus::Disputed),
        4 => Ok(MatchStatus::Walkover),
        _ => Err(format!("unknown match status {b}")),
    }
}

fn phase_byte(p: Phase) -> u8 {
    match p {
        Phase::Registration => 0,
        Phase::CheckIn => 1,
        Phase::Running => 2,
        Phase::Finished => 3,
    }
}

fn phase_from_byte(b: u8) -> Result<Phase, String> {
    match b {
        0 => Ok(Phase::Registration),
        1 => Ok(Phase::CheckIn),
        2 => Ok(Phase::Running),
        3 => Ok(Phase::Finished),
        _ => Err(format!("unknown tournament phase {b}")),
    }
}

fn write_view(out: &mut Vec<u8>, v: &TournamentView) {
    out.extend_from_slice(&v.id.to_le_bytes());
    write_cfg(out, &v.cfg);
    out.push(phase_byte(v.phase));
    write_str(out, &v.organizer);
    out.extend_from_slice(&v.checkin_closes.to_le_bytes());
    write_opt_str(out, &v.champion);
    write_u16(out, v.entrants.len().min(u16::MAX as usize) as u16);
    for e in &v.entrants {
        write_str(out, &e.name);
        out.extend_from_slice(&e.seed.to_le_bytes());
        out.extend([e.checked_in as u8, e.active as u8]);
    }
    write_u16(out, v.matches.len().min(MAX_MATCHES_WIRE) as u16);
    for m in v.matches.iter().take(MAX_MATCHES_WIRE) {
        out.extend_from_slice(&m.id.to_le_bytes());
        out.push(m.bracket as u8);
        out.extend_from_slice(&m.round.to_le_bytes());
        write_opt_str(out, &m.a);
        write_opt_str(out, &m.b);
        write_opt_str(out, &m.winner);
        write_opt_str(out, &m.loser);
        out.push(m.draw as u8);
        match (m.final_hash, m.final_tick) {
            (Some(h), Some(t)) => {
                out.push(1);
                out.extend_from_slice(&h.to_le_bytes());
                out.extend_from_slice(&t.to_le_bytes());
            }
            _ => out.push(0),
        }
        out.push(status_byte(m.status));
        write_opt_str(out, &m.forfeited);
        write_opt_str(out, &m.caster);
        write_str(out, &m.map_id);
        out.extend_from_slice(&m.seed.to_le_bytes());
        write_opt_str(out, &m.lobby_code);
        write_u16(out, m.reports.len().min(u16::MAX as usize) as u16);
        for r in &m.reports {
            write_str(out, &r.reporter);
            write_opt_str(out, &r.winner);
            out.extend_from_slice(&r.final_hash.to_le_bytes());
            out.extend_from_slice(&r.final_tick.to_le_bytes());
        }
    }
    write_u16(out, v.my_tickets.len().min(u16::MAX as usize) as u16);
    for (id, ticket) in &v.my_tickets {
        out.extend_from_slice(&id.to_le_bytes());
        out.extend_from_slice(&ticket.to_le_bytes());
    }
}

fn read_view(data: &[u8], pos: &mut usize) -> Result<TournamentView, String> {
    let id = read_u64(data, pos)?;
    let cfg = read_cfg(data, pos)?;
    let phase = phase_from_byte(read_u8(data, pos)?)?;
    let organizer = read_str(data, pos)?;
    let checkin_closes = read_u64(data, pos)?;
    let champion = read_opt_str(data, pos)?;
    let n = read_u16(data, pos)? as usize;
    if n > crate::tournament::MAX_ENTRANTS {
        return Err("too many entrants".into());
    }
    let mut entrants = Vec::with_capacity(n);
    for _ in 0..n {
        entrants.push(Entrant {
            name: read_str(data, pos)?,
            seed: read_u32(data, pos)?,
            checked_in: read_u8(data, pos)? != 0,
            active: read_u8(data, pos)? != 0,
        });
    }
    let nm = read_u16(data, pos)? as usize;
    if nm > MAX_MATCHES_WIRE {
        return Err("too many matches".into());
    }
    let mut matches = Vec::with_capacity(nm);
    for _ in 0..nm {
        let mid = read_u32(data, pos)?;
        let bracket = read_u8(data, pos)? as char;
        let round = read_u32(data, pos)?;
        let a = read_opt_str(data, pos)?;
        let b = read_opt_str(data, pos)?;
        let winner = read_opt_str(data, pos)?;
        let loser = read_opt_str(data, pos)?;
        let draw = read_u8(data, pos)? != 0;
        let (final_hash, final_tick) = if read_u8(data, pos)? != 0 {
            (Some(read_u64(data, pos)?), Some(read_u64(data, pos)?))
        } else {
            (None, None)
        };
        let status = status_from_byte(read_u8(data, pos)?)?;
        let forfeited = read_opt_str(data, pos)?;
        let caster = read_opt_str(data, pos)?;
        let map_id = read_str(data, pos)?;
        let seed = read_u64(data, pos)?;
        let lobby_code = read_opt_str(data, pos)?;
        let nr = read_u16(data, pos)? as usize;
        let mut reports = Vec::with_capacity(nr.min(4));
        for _ in 0..nr {
            reports.push(crate::tournament::Report {
                reporter: read_str(data, pos)?,
                winner: read_opt_str(data, pos)?,
                final_hash: read_u64(data, pos)?,
                final_tick: read_u64(data, pos)?,
            });
        }
        matches.push(TMatch {
            id: mid,
            bracket,
            round,
            a,
            b,
            winner,
            loser,
            draw,
            final_hash,
            final_tick,
            status,
            forfeited,
            caster,
            map_id,
            seed,
            lobby_code,
            reports,
            ticket_a: 0,
            ticket_b: 0,
        });
    }
    let nt = read_u16(data, pos)? as usize;
    let mut my_tickets = Vec::with_capacity(nt.min(64));
    for _ in 0..nt {
        my_tickets.push((read_u32(data, pos)?, read_u64(data, pos)?));
    }
    Ok(TournamentView { id, cfg, phase, organizer, entrants, matches, champion, checkin_closes, my_tickets })
}

pub fn view_to_bytes(v: &TournamentView) -> Vec<u8> {
    let mut out = Vec::new();
    write_view(&mut out, v);
    out
}

pub fn view_from_bytes(data: &[u8]) -> Result<TournamentView, String> {
    let mut pos = 0;
    let v = read_view(data, &mut pos)?;
    if pos != data.len() {
        return Err("trailing bytes in tournament view".into());
    }
    Ok(v)
}

fn views_to_bytes(vs: &[TournamentView]) -> Vec<u8> {
    let mut out = Vec::new();
    write_u16(&mut out, vs.len().min(u16::MAX as usize) as u16);
    for v in vs {
        let b = view_to_bytes(v);
        write_blob(&mut out, &b);
    }
    out
}

fn views_from_bytes(data: &[u8]) -> Result<Vec<TournamentView>, String> {
    let mut pos = 0;
    let n = read_u16(data, &mut pos)? as usize;
    if n > MAX_TOURNAMENTS {
        return Err("too many tournaments".into());
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let blob = read_blob(data, &mut pos, "tournament view")?;
        out.push(view_from_bytes(&blob)?);
    }
    if pos != data.len() {
        return Err("trailing bytes in tournament list".into());
    }
    Ok(out)
}

fn write_req(out: &mut Vec<u8>, r: &TourneyReq) {
    match r {
        TourneyReq::Create(c) => {
            out.push(1);
            write_cfg(out, c);
        }
        TourneyReq::Join(t) => {
            out.push(2);
            out.extend_from_slice(&t.to_le_bytes());
        }
        TourneyReq::Leave(t) => {
            out.push(3);
            out.extend_from_slice(&t.to_le_bytes());
        }
        TourneyReq::CheckIn(t) => {
            out.push(4);
            out.extend_from_slice(&t.to_le_bytes());
        }
        TourneyReq::OpenCheckIn(t) => {
            out.push(5);
            out.extend_from_slice(&t.to_le_bytes());
        }
        TourneyReq::Start { tourney, force } => {
            out.push(6);
            out.extend_from_slice(&tourney.to_le_bytes());
            out.push(*force as u8);
        }
        TourneyReq::Status(t) => {
            out.push(7);
            out.extend_from_slice(&t.to_le_bytes());
        }
        TourneyReq::List => out.push(8),
        TourneyReq::Hosted { tourney, match_id, code } => {
            out.push(9);
            out.extend_from_slice(&tourney.to_le_bytes());
            out.extend_from_slice(&match_id.to_le_bytes());
            write_str(out, code);
        }
        TourneyReq::AttachCaster { tourney, match_id, caster } => {
            out.push(10);
            out.extend_from_slice(&tourney.to_le_bytes());
            out.extend_from_slice(&match_id.to_le_bytes());
            write_str(out, caster);
        }
        TourneyReq::ResetMatch { tourney, match_id } => {
            out.push(11);
            out.extend_from_slice(&tourney.to_le_bytes());
            out.extend_from_slice(&match_id.to_le_bytes());
        }
        TourneyReq::Forfeit { tourney, match_id, loser } => {
            out.push(12);
            out.extend_from_slice(&tourney.to_le_bytes());
            out.extend_from_slice(&match_id.to_le_bytes());
            write_str(out, loser);
        }
        TourneyReq::Sweep(t) => {
            out.push(13);
            out.extend_from_slice(&t.to_le_bytes());
        }
    }
}

fn read_req(data: &[u8], pos: &mut usize) -> Result<TourneyReq, String> {
    Ok(match read_u8(data, pos)? {
        1 => TourneyReq::Create(read_cfg(data, pos)?),
        2 => TourneyReq::Join(read_u64(data, pos)?),
        3 => TourneyReq::Leave(read_u64(data, pos)?),
        4 => TourneyReq::CheckIn(read_u64(data, pos)?),
        5 => TourneyReq::OpenCheckIn(read_u64(data, pos)?),
        6 => TourneyReq::Start { tourney: read_u64(data, pos)?, force: read_u8(data, pos)? != 0 },
        7 => TourneyReq::Status(read_u64(data, pos)?),
        8 => TourneyReq::List,
        9 => TourneyReq::Hosted {
            tourney: read_u64(data, pos)?,
            match_id: read_u32(data, pos)?,
            code: read_str(data, pos)?,
        },
        10 => TourneyReq::AttachCaster {
            tourney: read_u64(data, pos)?,
            match_id: read_u32(data, pos)?,
            caster: read_str(data, pos)?,
        },
        11 => TourneyReq::ResetMatch { tourney: read_u64(data, pos)?, match_id: read_u32(data, pos)? },
        12 => TourneyReq::Forfeit {
            tourney: read_u64(data, pos)?,
            match_id: read_u32(data, pos)?,
            loser: read_str(data, pos)?,
        },
        13 => TourneyReq::Sweep(read_u64(data, pos)?),
        other => return Err(format!("unknown tournament request {other}")),
    })
}

pub(super) fn encode(out: &mut Vec<u8>, m: &ToMsg) {
    match m {
        ToMsg::Hello { version, body } => {
            out.push(MSG_TOURN_HELLO);
            write_u16(out, *version);
            write_blob(out, body);
        }
        ToMsg::Welcome { version } => {
            out.push(MSG_TOURN_WELCOME);
            write_u16(out, *version);
        }
        ToMsg::Refused { server_version, reason } => {
            out.push(MSG_TOURN_REFUSED);
            write_u16(out, *server_version);
            write_str(out, reason);
        }
        ToMsg::Request { seq, req } => {
            out.push(MSG_TOURN_REQUEST);
            out.extend_from_slice(&seq.to_le_bytes());
            write_req(out, req);
        }
        ToMsg::Done { seq, error, tourney, blob } => {
            out.push(MSG_TOURN_DONE);
            out.extend_from_slice(&seq.to_le_bytes());
            write_str(out, error);
            out.extend_from_slice(&tourney.to_le_bytes());
            write_blob(out, blob);
        }
        ToMsg::Report { tourney, match_id, ticket, winner, final_hash, final_tick } => {
            out.push(MSG_TOURN_REPORT);
            out.extend_from_slice(&tourney.to_le_bytes());
            out.extend_from_slice(&match_id.to_le_bytes());
            out.extend_from_slice(&ticket.to_le_bytes());
            write_opt_str(out, winner);
            out.extend_from_slice(&final_hash.to_le_bytes());
            out.extend_from_slice(&final_tick.to_le_bytes());
        }
        ToMsg::ReportResult { outcome, error, blob } => {
            out.push(MSG_TOURN_REPORT_RESULT);
            out.push(*outcome);
            write_str(out, error);
            write_blob(out, blob);
        }
    }
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<ToMsg, String> {
    Ok(match id {
        MSG_TOURN_HELLO => {
            ToMsg::Hello { version: read_u16(data, pos)?, body: read_blob(data, pos, "tournament hello body")? }
        }
        MSG_TOURN_WELCOME => ToMsg::Welcome { version: read_u16(data, pos)? },
        MSG_TOURN_REFUSED => ToMsg::Refused { server_version: read_u16(data, pos)?, reason: read_str(data, pos)? },
        MSG_TOURN_REQUEST => ToMsg::Request { seq: read_u32(data, pos)?, req: read_req(data, pos)? },
        MSG_TOURN_DONE => ToMsg::Done {
            seq: read_u32(data, pos)?,
            error: read_str(data, pos)?,
            tourney: read_u64(data, pos)?,
            blob: read_blob(data, pos, "tournament done")?,
        },
        MSG_TOURN_REPORT => ToMsg::Report {
            tourney: read_u64(data, pos)?,
            match_id: read_u32(data, pos)?,
            ticket: read_u64(data, pos)?,
            winner: read_opt_str(data, pos)?,
            final_hash: read_u64(data, pos)?,
            final_tick: read_u64(data, pos)?,
        },
        MSG_TOURN_REPORT_RESULT => ToMsg::ReportResult {
            outcome: read_u8(data, pos)?,
            error: read_str(data, pos)?,
            blob: read_blob(data, pos, "tournament report result")?,
        },
        other => return Err(format!("unknown tournament message {other}")),
    })
}

// ---------------------------------------------------------------------------
// Store and server state
// ---------------------------------------------------------------------------

fn opt_token(s: &Option<String>) -> String {
    s.clone().unwrap_or_else(|| "-".into())
}

fn parse_opt(tok: &str) -> Option<String> {
    if tok == "-" { None } else { Some(tok.to_string()) }
}

fn status_tag(s: MatchStatus) -> &'static str {
    match s {
        MatchStatus::Pending => "pend",
        MatchStatus::Ready => "ready",
        MatchStatus::Confirmed => "conf",
        MatchStatus::Disputed => "disp",
        MatchStatus::Walkover => "walk",
    }
}

fn status_from_tag(s: &str) -> Option<MatchStatus> {
    match s {
        "pend" => Some(MatchStatus::Pending),
        "ready" => Some(MatchStatus::Ready),
        "conf" => Some(MatchStatus::Confirmed),
        "disp" => Some(MatchStatus::Disputed),
        "walk" => Some(MatchStatus::Walkover),
        _ => None,
    }
}

fn slot_token(s: &Option<crate::tournament::Slot>) -> String {
    match s {
        Some((i, a)) => format!("{i}.{}", if *a { "a" } else { "b" }),
        None => "-".into(),
    }
}

fn parse_slot(tok: &str) -> Option<crate::tournament::Slot> {
    if tok == "-" {
        return None;
    }
    let (i, s) = tok.split_once('.')?;
    Some((i.parse().ok()?, s == "a"))
}

#[derive(Default)]
struct TInner {
    loaded: bool,
    tourneys: BTreeMap<u64, Tournament>,
    next_id: u64,
}

pub(super) struct Tournaments {
    dir: PathBuf,
    inner: Mutex<TInner>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Tournaments {
    pub(super) fn new(dir: PathBuf) -> Self {
        Self { dir, inner: Mutex::new(TInner::default()) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TInner> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !g.loaded {
            match self.load(&mut g) {
                Ok(()) => {}
                Err(e) => eprintln!("tournaments: {e} (starting empty, the file is left untouched until a change)"),
            }
            g.loaded = true;
        }
        g
    }

    fn load(&self, g: &mut TInner) -> Result<(), String> {
        let path = self.dir.join(STORE_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut lines = text.lines();
        if lines.next().map(str::trim) != Some(STORE_MAGIC) {
            return Err(format!("{} is not a {STORE_MAGIC} tournament store", path.display()));
        }
        let bad = |l: &str| format!("bad line in {}: {l}", path.display());
        // Two passes: headers first, then the per-tournament detail lines.
        let raw: Vec<String> = lines.filter(|l| !l.trim().is_empty()).map(str::to_string).collect();
        for line in &raw {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.first() == Some(&"t") {
                // t ID ORGANIZER PHASE CHAMPION|- SWISSROUND OPENED CLOSES
                if f.len() != 8 {
                    return Err(bad(line));
                }
                let id: u64 = f[1].parse().map_err(|_| bad(line))?;
                let phase = Phase::from_tag(f[3]).ok_or_else(|| bad(line))?;
                let swiss_round: u32 = f[5].parse().map_err(|_| bad(line))?;
                let opened: u64 = f[6].parse().map_err(|_| bad(line))?;
                let closes: u64 = f[7].parse().map_err(|_| bad(line))?;
                let cfg = TourneyConfig {
                    name: String::new(),
                    format: Format::SingleElim,
                    max_players: 64,
                    map_pool: vec!["SCMP_001".into()],
                    faction_rule: FactionRule::Any,
                    game_mode: "assassination".into(),
                    tick_limit: 600,
                    checkin_secs: 0,
                    seed: 0,
                };
                let mut t = Tournament::new(id, cfg, f[2].to_string());
                t.phase = phase;
                t.champion = parse_opt(f[4]);
                t.swiss_round = swiss_round;
                t.checkin_opened = opened;
                t.checkin_closes = closes;
                g.tourneys.insert(id, t);
                g.next_id = g.next_id.max(id);
            }
        }
        for line in &raw {
            let f: Vec<&str> = line.split_whitespace().collect();
            match f.as_slice() {
                ["t", ..] => {}
                ["c", id, name, kind, rounds, maxp, ticks, checkin, seed, faction, mode, pool] => {
                    let id: u64 = id.parse().map_err(|_| bad(line))?;
                    let t = g.tourneys.get_mut(&id).ok_or_else(|| bad(line))?;
                    t.cfg = TourneyConfig {
                        name: name.to_string(),
                        format: Format::from_byte(
                            kind.parse().map_err(|_| bad(line))?,
                            rounds.parse().map_err(|_| bad(line))?,
                        )
                        .map_err(|_| bad(line))?,
                        max_players: maxp.parse().map_err(|_| bad(line))?,
                        map_pool: pool.split(',').map(str::to_string).collect(),
                        faction_rule: FactionRule::from_byte(faction.parse().map_err(|_| bad(line))?)
                            .map_err(|_| bad(line))?,
                        game_mode: mode.to_string(),
                        tick_limit: ticks.parse().map_err(|_| bad(line))?,
                        checkin_secs: checkin.parse().map_err(|_| bad(line))?,
                        seed: seed.parse().map_err(|_| bad(line))?,
                    };
                }
                ["p", id, seed, checked, active, name] => {
                    let id: u64 = id.parse().map_err(|_| bad(line))?;
                    let t = g.tourneys.get_mut(&id).ok_or_else(|| bad(line))?;
                    t.entrants.push(Entrant {
                        name: name.to_string(),
                        seed: seed.parse().map_err(|_| bad(line))?,
                        checked_in: *checked == "1",
                        active: *active == "1",
                    });
                }
                ["m", rest @ ..] if rest.len() == 18 => {
                    // m ID MID BRACKET ROUND STATUS A B WINNER HASH TICK DRAW FORFEIT CASTER MAP SEED LOBBY TA TB
                    let id: u64 = rest[0].parse().map_err(|_| bad(line))?;
                    let t = g.tourneys.get_mut(&id).ok_or_else(|| bad(line))?;
                    let hash_tick = if rest[8] == "-" {
                        (None, None)
                    } else {
                        (
                            Some(u64::from_str_radix(rest[8], 16).map_err(|_| bad(line))?),
                            Some(rest[9].parse().map_err(|_| bad(line))?),
                        )
                    };
                    t.matches.push(TMatch {
                        id: rest[1].parse().map_err(|_| bad(line))?,
                        bracket: rest[2].chars().next().ok_or_else(|| bad(line))?,
                        round: rest[3].parse().map_err(|_| bad(line))?,
                        a: parse_opt(rest[5]),
                        b: parse_opt(rest[6]),
                        winner: parse_opt(rest[7]),
                        loser: None,
                        draw: rest[10] == "1",
                        final_hash: hash_tick.0,
                        final_tick: hash_tick.1,
                        status: status_from_tag(rest[4]).ok_or_else(|| bad(line))?,
                        forfeited: parse_opt(rest[11]),
                        caster: parse_opt(rest[12]),
                        map_id: rest[13].to_string(),
                        seed: rest[14].parse().map_err(|_| bad(line))?,
                        lobby_code: parse_opt(rest[15]),
                        reports: Vec::new(),
                        ticket_a: rest[16].parse().map_err(|_| bad(line))?,
                        ticket_b: rest[17].parse().map_err(|_| bad(line))?,
                    });
                }
                ["r", id, mid, reporter, winner, hash, tick] => {
                    let id: u64 = id.parse().map_err(|_| bad(line))?;
                    let mid: u32 = mid.parse().map_err(|_| bad(line))?;
                    let t = g.tourneys.get_mut(&id).ok_or_else(|| bad(line))?;
                    let m = t.matches.iter_mut().find(|m| m.id == mid).ok_or_else(|| bad(line))?;
                    m.reports.push(crate::tournament::Report {
                        reporter: reporter.to_string(),
                        winner: parse_opt(winner),
                        final_hash: u64::from_str_radix(hash, 16).map_err(|_| bad(line))?,
                        final_tick: tick.parse().map_err(|_| bad(line))?,
                    });
                }
                ["n", id, idx, wnext, lnext] => {
                    let id: u64 = id.parse().map_err(|_| bad(line))?;
                    let idx: usize = idx.parse().map_err(|_| bad(line))?;
                    let t = g.tourneys.get_mut(&id).ok_or_else(|| bad(line))?;
                    let (mut w, mut l, h, b) = t.wiring();
                    if w.len() <= idx {
                        w.resize(idx + 1, None);
                        l.resize(idx + 1, None);
                    }
                    w[idx] = parse_slot(wnext);
                    l[idx] = parse_slot(lnext);
                    t.restore_wiring(w, l, h, b);
                }
                ["h", id, pa, pb] => {
                    let id: u64 = id.parse().map_err(|_| bad(line))?;
                    let t = g.tourneys.get_mut(&id).ok_or_else(|| bad(line))?;
                    let (w, l, mut h, byes) = t.wiring();
                    h.push((pa.to_string(), pb.to_string()));
                    t.restore_wiring(w, l, h, byes);
                }
                ["y", id, name] => {
                    let id: u64 = id.parse().map_err(|_| bad(line))?;
                    let t = g.tourneys.get_mut(&id).ok_or_else(|| bad(line))?;
                    let (w, l, h, mut b) = t.wiring();
                    b.push(name.to_string());
                    t.restore_wiring(w, l, h, b);
                }
                _ => return Err(bad(line)),
            }
        }
        // Losers are derivable (the non-winner of a decided match).
        for t in g.tourneys.values_mut() {
            for m in &mut t.matches {
                if !m.draw && m.winner.is_some() {
                    m.loser = if m.a == m.winner { m.b.clone() } else { m.a.clone() };
                }
            }
        }
        Ok(())
    }

    fn save(&self, g: &TInner) -> Result<(), String> {
        let mut out = format!("{STORE_MAGIC}\n");
        for (id, t) in &g.tourneys {
            out.push_str(&format!(
                "t {} {} {} {} {} {} {}\n",
                id,
                t.organizer,
                t.phase.tag(),
                opt_token(&t.champion),
                t.swiss_round,
                t.checkin_opened,
                t.checkin_closes
            ));
            let (kind, rounds) = t.cfg.format.byte();
            out.push_str(&format!(
                "c {} {} {} {} {} {} {} {} {} {} {}\n",
                id,
                t.cfg.name,
                kind,
                rounds,
                t.cfg.max_players,
                t.cfg.tick_limit,
                t.cfg.checkin_secs,
                t.cfg.seed,
                t.cfg.faction_rule.byte(),
                t.cfg.game_mode,
                t.cfg.map_pool.join(",")
            ));
            for e in &t.entrants {
                out.push_str(&format!("p {} {} {} {} {}\n", id, e.seed, e.checked_in as u8, e.active as u8, e.name));
            }
            for m in &t.matches {
                out.push_str(&format!(
                    "m {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}\n",
                    id,
                    m.id,
                    m.bracket,
                    m.round,
                    status_tag(m.status),
                    opt_token(&m.a),
                    opt_token(&m.b),
                    opt_token(&m.winner),
                    m.final_hash.map_or("-".into(), |h| format!("{h:016x}")),
                    m.final_tick.map_or("-".into(), |v| v.to_string()),
                    m.draw as u8,
                    opt_token(&m.forfeited),
                    opt_token(&m.caster),
                    m.map_id,
                    m.seed,
                    opt_token(&m.lobby_code),
                    m.ticket_a,
                    m.ticket_b
                ));
                for r in &m.reports {
                    out.push_str(&format!(
                        "r {} {} {} {} {:016x} {}\n",
                        id,
                        m.id,
                        r.reporter,
                        opt_token(&r.winner),
                        r.final_hash,
                        r.final_tick
                    ));
                }
            }
            let (w, l, hist, byes) = t.wiring();
            for (i, (wn, ln)) in w.iter().zip(l.iter()).enumerate() {
                if wn.is_some() || ln.is_some() {
                    out.push_str(&format!("n {} {} {} {}\n", id, i, slot_token(wn), slot_token(ln)));
                }
            }
            for (a, b) in &hist {
                out.push_str(&format!("h {} {} {}\n", id, a, b));
            }
            for b in &byes {
                out.push_str(&format!("y {} {}\n", id, b));
            }
        }
        fs::create_dir_all(&self.dir).map_err(|e| format!("cannot create {}: {e}", self.dir.display()))?;
        let path = self.dir.join(STORE_FILE);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, out).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| format!("cannot store {}: {e}", path.display()))
    }

    /// Issues report tickets for every ready match that has none yet.
    fn prepare(t: &mut Tournament) {
        for m in &mut t.matches {
            if m.a.is_some() && m.b.is_some() && m.ticket_a == 0 {
                m.ticket_a = generate_token();
                m.ticket_b = generate_token();
            }
        }
    }

    /// Starts tournaments whose check-in deadline passed. Returns true if any changed.
    fn sweep_all(g: &mut TInner) -> bool {
        let now = now_secs();
        let mut changed = false;
        for t in g.tourneys.values_mut() {
            if t.phase == Phase::CheckIn && t.checkin_closes != 0 && now > t.checkin_closes {
                t.checkin_closes = 0; // do not retry every request
                match t.start(false) {
                    Ok(()) => {
                        Self::prepare(t);
                        println!("tournaments: '{}' auto-started after check-in closed", t.cfg.name);
                    }
                    Err(e) => eprintln!("tournaments: auto-start of '{}' failed: {e}", t.cfg.name),
                }
                changed = true;
            }
        }
        changed
    }

    /// The view for `viewer` (empty = anonymous): their own tickets are included,
    /// lobby codes only for the organizer, the two players and the caster.
    fn view_for(t: &Tournament, viewer: &str) -> TournamentView {
        let mut v = TournamentView::from(t);
        let sees_code = |m: &TMatch| {
            viewer.eq_ignore_ascii_case(&v.organizer)
                || m.involves(viewer)
                || m.caster.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(viewer))
        };
        for (i, m) in v.matches.iter_mut().enumerate() {
            let src = &t.matches[i];
            if m.involves(viewer) {
                let ticket = if m.a.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(viewer)) {
                    src.ticket_a
                } else {
                    src.ticket_b
                };
                if ticket != 0 {
                    v.my_tickets.push((m.id, ticket));
                }
            }
            if !sees_code(src) {
                m.lobby_code = None;
            }
        }
        v
    }

    fn apply(&self, g: &mut TInner, actor: &str, req: &TourneyReq) -> Result<(u64, Vec<u8>), String> {
        let org = |t: &Tournament| -> Result<(), String> {
            if actor.eq_ignore_ascii_case(&t.organizer) {
                Ok(())
            } else {
                Err(format!("only the organizer ({}) can do that", t.organizer))
            }
        };
        fn get(g: &TInner, id: u64) -> Result<&Tournament, String> {
            g.tourneys.get(&id).ok_or_else(|| format!("no tournament {id} (see farust tournament status)"))
        }
        fn get_mut(g: &mut TInner, id: u64) -> Result<&mut Tournament, String> {
            g.tourneys.get_mut(&id).ok_or_else(|| format!("no tournament {id} (see farust tournament status)"))
        }
        match req {
            TourneyReq::Create(cfg) => {
                cfg.validate()?;
                if g.tourneys.len() >= MAX_TOURNAMENTS {
                    return Err(format!("too many tournaments (max {MAX_TOURNAMENTS})"));
                }
                if g.tourneys.values().any(|t| t.cfg.name.eq_ignore_ascii_case(&cfg.name) && t.phase != Phase::Finished)
                {
                    return Err(format!("an unfinished tournament named '{}' already exists", cfg.name));
                }
                g.next_id += 1;
                let id = loop {
                    let id = mix64(g.next_id ^ generate_token());
                    if !g.tourneys.contains_key(&id) {
                        break id;
                    }
                };
                let mut t = Tournament::new(id, cfg.clone(), actor.to_string());
                t.join(actor)?; // the organizer plays in their own tournament
                g.tourneys.insert(id, t);
                println!("tournaments: {actor} created '{}' ({}) as {id:016x}", cfg.name, cfg.format.label());
                Ok((id, view_to_bytes(&Self::view_for(&g.tourneys[&id], actor))))
            }
            TourneyReq::List => {
                let vs: Vec<TournamentView> = g.tourneys.values().map(|t| Self::view_for(t, actor)).collect();
                Ok((0, views_to_bytes(&vs)))
            }
            TourneyReq::Status(id) => {
                let t = get(g, *id)?;
                Ok((*id, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::Sweep(id) => {
                let t = get_mut(g, *id)?;
                org(t)?;
                if t.phase == Phase::CheckIn {
                    match t.start(false) {
                        Ok(()) => Self::prepare(t),
                        Err(e) => return Err(e),
                    }
                }
                let t = get(g, *id)?;
                Ok((*id, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::Join(id) => {
                let t = get_mut(g, *id)?;
                t.join(actor)?;
                Ok((*id, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::Leave(id) => {
                let t = get_mut(g, *id)?;
                t.leave(actor)?;
                Ok((*id, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::CheckIn(id) => {
                let t = get_mut(g, *id)?;
                t.checkin(actor)?;
                Ok((*id, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::OpenCheckIn(id) => {
                let t = get_mut(g, *id)?;
                org(t)?;
                let closes = if t.cfg.checkin_secs == 0 { 0 } else { now_secs() + t.cfg.checkin_secs };
                t.open_checkin(now_secs(), closes)?;
                Ok((*id, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::Start { tourney, force } => {
                let t = get_mut(g, *tourney)?;
                org(t)?;
                t.start(*force)?;
                Self::prepare(t);
                println!("tournaments: '{}' started with {} players", t.cfg.name, t.entrants.len());
                Ok((*tourney, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::Hosted { tourney, match_id, code } => {
                if normalize_code(code).is_none() {
                    return Err(format!("invalid invite code '{code}'"));
                }
                let t = get_mut(g, *tourney)?;
                let m = t.match_by_id(*match_id).ok_or("no such match")?;
                if !m.involves(actor) {
                    return Err("only a player of this match can register its lobby".into());
                }
                t.set_lobby_code(*match_id, code)?;
                Ok((*tourney, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::AttachCaster { tourney, match_id, caster } => {
                if !valid_name(caster) {
                    return Err(format!("invalid caster name '{caster}'"));
                }
                let t = get_mut(g, *tourney)?;
                t.attach_caster(*match_id, caster)?;
                Ok((*tourney, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::ResetMatch { tourney, match_id } => {
                let t = get_mut(g, *tourney)?;
                org(t)?;
                t.reset_match(*match_id)?;
                Self::prepare(t);
                Ok((*tourney, view_to_bytes(&Self::view_for(t, actor))))
            }
            TourneyReq::Forfeit { tourney, match_id, loser } => {
                let t = get_mut(g, *tourney)?;
                org(t)?;
                t.forfeit(*match_id, loser)?;
                Self::prepare(t);
                Ok((*tourney, view_to_bytes(&Self::view_for(t, actor))))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn report(
        &self,
        g: &mut TInner,
        actor: &str,
        tourney: u64,
        match_id: u32,
        ticket: u64,
        winner: Option<String>,
        hash: u64,
        tick: u64,
    ) -> Result<(ReportOutcome, Vec<u8>), String> {
        let t = g.tourneys.get_mut(&tourney).ok_or_else(|| format!("no tournament {tourney}"))?;
        {
            let m = t.match_by_id(match_id).ok_or("no such match")?;
            let want = if m.a.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(actor)) {
                m.ticket_a
            } else if m.b.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(actor)) {
                m.ticket_b
            } else {
                return Err(format!("'{actor}' does not play in this match"));
            };
            if ticket == 0 || ticket != want {
                return Err("bad report ticket for this match (use your own tournament status)".into());
            }
        }
        let outcome = t.report(match_id, actor, winner.as_deref(), hash, tick)?;
        Self::prepare(t);
        if t.phase == Phase::Finished {
            println!("tournaments: '{}' finished, champion {:?}", t.cfg.name, t.champion);
        }
        Ok((outcome, view_to_bytes(&Self::view_for(t, actor))))
    }
}

/// Serves one tournament connection: `Hello`, then one `Request` or `Report`.
pub(super) fn serve(mut stream: TcpStream, state: &Arc<ServerState>, first: ToMsg) {
    let ToMsg::Hello { version, body } = first else { return };
    if version != TOURNAMENT_VERSION {
        let reason = if version < TOURNAMENT_VERSION {
            format!(
                "tournament protocol mismatch: client v{version}, rendezvous v{TOURNAMENT_VERSION} (the client is older; update it)"
            )
        } else {
            format!(
                "tournament protocol mismatch: client v{version}, rendezvous v{TOURNAMENT_VERSION} (the rendezvous is older; update it)"
            )
        };
        let _ = send_msg(&mut stream, &RvMsg::Tourney(ToMsg::Refused { server_version: TOURNAMENT_VERSION, reason }));
        return;
    }
    let hello = match HelloBody::decode(&body) {
        Ok(h) => h,
        Err(e) => {
            let _ = send_msg(
                &mut stream,
                &RvMsg::Tourney(ToMsg::Refused {
                    server_version: TOURNAMENT_VERSION,
                    reason: format!("bad tournament hello: {e}"),
                }),
            );
            return;
        }
    };
    let anonymous = hello.name.is_empty();
    if !anonymous {
        if !valid_name(&hello.name) {
            let _ = send_msg(
                &mut stream,
                &RvMsg::Tourney(ToMsg::Refused {
                    server_version: TOURNAMENT_VERSION,
                    reason: format!("invalid name '{}' (1-24 letters, digits, '_', '-', '.')", hello.name),
                }),
            );
            return;
        }
        if let Err(e) = state.matchmaker.claim_name(&hello.name, hello.key) {
            let _ = send_msg(
                &mut stream,
                &RvMsg::Tourney(ToMsg::Refused { server_version: TOURNAMENT_VERSION, reason: e }),
            );
            return;
        }
    }
    if send_msg(&mut stream, &RvMsg::Tourney(ToMsg::Welcome { version: TOURNAMENT_VERSION })).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let second = match recv_msg(&mut stream) {
        Ok(RvMsg::Tourney(m)) => m,
        Ok(RvMsg::Error(e)) => {
            let _ = send_msg(&mut stream, &RvMsg::Error(e));
            return;
        }
        Ok(_) => {
            let _ = send_msg(&mut stream, &RvMsg::Error("unexpected tournament message".into()));
            return;
        }
        Err(_) => return,
    };
    let actor = hello.name.clone();
    match second {
        ToMsg::Request { seq, req } => {
            if anonymous && !matches!(req, TourneyReq::List | TourneyReq::Status(_)) {
                let _ = send_msg(
                    &mut stream,
                    &RvMsg::Tourney(ToMsg::Done {
                        seq,
                        error: "sign in with --name to change tournaments".into(),
                        tourney: 0,
                        blob: Vec::new(),
                    }),
                );
                return;
            }
            let (tourney, error, blob) = {
                let mut g = state.tournaments.lock();
                let changed = Tournaments::sweep_all(&mut g);
                if changed {
                    let _ = state.tournaments.save(&g);
                }
                match state.tournaments.apply(&mut g, &actor, &req) {
                    Ok((id, blob)) => {
                        if let Err(e) = state.tournaments.save(&g) {
                            (id, e, blob)
                        } else {
                            (id, String::new(), blob)
                        }
                    }
                    Err(e) => (0, e, Vec::new()),
                }
            };
            let _ = send_msg(&mut stream, &RvMsg::Tourney(ToMsg::Done { seq, error, tourney, blob }));
        }
        ToMsg::Report { tourney, match_id, ticket, winner, final_hash, final_tick } => {
            if anonymous {
                let _ = send_msg(
                    &mut stream,
                    &RvMsg::Tourney(ToMsg::ReportResult {
                        outcome: 255,
                        error: "sign in with --name to report".into(),
                        blob: Vec::new(),
                    }),
                );
                return;
            }
            let (outcome, error, blob) = {
                let mut g = state.tournaments.lock();
                let _ = Tournaments::sweep_all(&mut g);
                match state
                    .tournaments
                    .report(&mut g, &actor, tourney, match_id, ticket, winner, final_hash, final_tick)
                {
                    Ok((o, blob)) => {
                        let code = match o {
                            ReportOutcome::Pending => 0,
                            ReportOutcome::Confirmed => 1,
                            ReportOutcome::Disputed => 2,
                        };
                        if let Err(e) = state.tournaments.save(&g) {
                            (255, e, blob)
                        } else {
                            (code, String::new(), blob)
                        }
                    }
                    Err(e) => (255, e, Vec::new()),
                }
            };
            let _ = send_msg(&mut stream, &RvMsg::Tourney(ToMsg::ReportResult { outcome, error, blob }));
        }
        _ => {
            let _ = send_msg(&mut stream, &RvMsg::Error("unexpected tournament message".into()));
        }
    }
}

// ---------------------------------------------------------------------------
// Client (one-shot request/response per call, like the profile queries)
// ---------------------------------------------------------------------------

fn hello_stream(rendezvous_addr: &str, name: &str, key: u64) -> Result<TcpStream, String> {
    if !name.is_empty() && !valid_name(name) {
        return Err(format!("invalid name '{name}' (1-24 letters, digits, '_', '-', '.')"));
    }
    let connect = || {
        let (s, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
        let _ = s.set_nodelay(true);
        let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
        Ok(s)
    };
    let body = HelloBody { name: name.to_string(), key }.encode();
    let mut s = auth::send_keyed(
        rendezvous_addr,
        &connect,
        Some(Duration::from_secs(10)),
        RvMsg::Tourney(ToMsg::Hello { version: TOURNAMENT_VERSION, body }),
    )?;
    match recv_msg(&mut s)? {
        RvMsg::Tourney(ToMsg::Welcome { .. }) => Ok(s),
        RvMsg::Tourney(ToMsg::Refused { server_version, reason }) => Err(format!(
            "tournament protocol mismatch: client v{TOURNAMENT_VERSION}, rendezvous v{server_version} ({reason})"
        )),
        RvMsg::Error(e) if e.contains("unknown rendezvous message") => {
            Err("this rendezvous does not support tournaments (update the rendezvous)".into())
        }
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected tournament reply {other:?}")),
    }
}

/// One tournament request; returns `(tournament id, view blob)`.
pub fn tourney_call(rendezvous_addr: &str, name: &str, key: u64, req: TourneyReq) -> Result<(u64, Vec<u8>), String> {
    let mut s = hello_stream(rendezvous_addr, name, key)?;
    send_msg(&mut s, &RvMsg::Tourney(ToMsg::Request { seq: 1, req }))?;
    match recv_msg(&mut s)? {
        RvMsg::Tourney(ToMsg::Done { error, tourney, blob, .. }) => {
            if error.is_empty() {
                Ok((tourney, blob))
            } else {
                Err(error)
            }
        }
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected tournament reply {other:?}")),
    }
}

pub fn tournament_create(
    rendezvous_addr: &str,
    name: &str,
    key: u64,
    cfg: TourneyConfig,
) -> Result<TournamentView, String> {
    let (_, blob) = tourney_call(rendezvous_addr, name, key, TourneyReq::Create(cfg))?;
    view_from_bytes(&blob)
}

pub fn tournament_list(rendezvous_addr: &str) -> Result<Vec<TournamentView>, String> {
    let (_, blob) = tourney_call(rendezvous_addr, "", 0, TourneyReq::List)?;
    views_from_bytes(&blob)
}

pub fn tournament_list_as(rendezvous_addr: &str, name: &str, key: u64) -> Result<Vec<TournamentView>, String> {
    let (_, blob) = tourney_call(rendezvous_addr, name, key, TourneyReq::List)?;
    views_from_bytes(&blob)
}

pub fn tournament_status(rendezvous_addr: &str, name: &str, key: u64, tourney: u64) -> Result<TournamentView, String> {
    let (_, blob) = tourney_call(rendezvous_addr, name, key, TourneyReq::Status(tourney))?;
    view_from_bytes(&blob)
}

/// Phase 95: one valid message per tournament id (80–86; 87–89 reserved).
pub(super) fn fuzz_samples() -> Vec<ToMsg> {
    let cfg = TourneyConfig {
        name: "FuzzCup".into(),
        format: Format::Swiss(3),
        max_players: 8,
        map_pool: vec!["SCMP_001".into()],
        faction_rule: FactionRule::NoMirror,
        game_mode: "assassination".into(),
        tick_limit: 600,
        checkin_secs: 60,
        seed: 5,
    };
    let view = TournamentView {
        id: 9,
        cfg: cfg.clone(),
        phase: Phase::Running,
        organizer: "Ann".into(),
        entrants: vec![Entrant { name: "Ann".into(), seed: 1, checked_in: true, active: true }],
        matches: Vec::new(),
        champion: None,
        checkin_closes: 0,
        my_tickets: vec![(3, 77)],
    };
    vec![
        ToMsg::Hello { version: TOURNAMENT_VERSION, body: HelloBody { name: "Ann".into(), key: 7 }.encode() },
        ToMsg::Welcome { version: TOURNAMENT_VERSION },
        ToMsg::Refused { server_version: TOURNAMENT_VERSION, reason: "mismatch".into() },
        ToMsg::Request { seq: 1, req: TourneyReq::Create(cfg) },
        ToMsg::Request { seq: 2, req: TourneyReq::List },
        ToMsg::Request { seq: 3, req: TourneyReq::Start { tourney: 9, force: true } },
        ToMsg::Done { seq: 1, error: String::new(), tourney: 9, blob: view_to_bytes(&view) },
        ToMsg::Report {
            tourney: 9,
            match_id: 3,
            ticket: 77,
            winner: Some("Ann".into()),
            final_hash: 0xdead,
            final_tick: 600,
        },
        ToMsg::ReportResult { outcome: 1, error: String::new(), blob: view_to_bytes(&view) },
    ]
}

/// Reports one match result; returns the outcome and the updated view.
#[allow(clippy::too_many_arguments)]
pub fn tournament_report(
    rendezvous_addr: &str,
    name: &str,
    key: u64,
    tourney: u64,
    match_id: u32,
    ticket: u64,
    winner: Option<&str>,
    final_hash: u64,
    final_tick: u64,
) -> Result<(ReportOutcome, TournamentView), String> {
    let mut s = hello_stream(rendezvous_addr, name, key)?;
    send_msg(
        &mut s,
        &RvMsg::Tourney(ToMsg::Report {
            tourney,
            match_id,
            ticket,
            winner: winner.map(str::to_string),
            final_hash,
            final_tick,
        }),
    )?;
    match recv_msg(&mut s)? {
        RvMsg::Tourney(ToMsg::ReportResult { outcome, error, blob }) => {
            if !error.is_empty() {
                return Err(error);
            }
            let o = match outcome {
                0 => ReportOutcome::Pending,
                1 => ReportOutcome::Confirmed,
                2 => ReportOutcome::Disputed,
                _ => return Err("bad report outcome from the rendezvous".into()),
            };
            Ok((o, view_from_bytes(&blob)?))
        }
        RvMsg::Error(e) => Err(e),
        other => Err(format!("unexpected tournament report reply {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::Handshake;
    use crate::pathfinding::PathGrid;
    use crate::sim::SCALE;
    use crate::skirmish::Skirmish;
    use crate::skirmish::tests::test_catalog;
    use crate::tournament_cmd::{run_headless_loop, spectate_tourney_match};

    fn key(name: &str) -> u64 {
        crate::ranked::tests::test_key(name)
    }

    fn starts() -> Vec<(String, (i64, i64))> {
        [(45, 45), (205, 205), (205, 45), (45, 205)]
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| (format!("ARMY_{}", i + 1), (x * SCALE, y * SCALE)))
            .collect()
    }

    fn world(hs: &Handshake) -> Result<Skirmish, String> {
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        // Each start's extractor at its own distance: the bracket's mirror matches are
        // decided at the tick limit by materiel, and two identical AIs on a symmetric map
        // build alike (Phase 204: generators flush against the factory left every match a
        // draw at any limit). The second and fourth starts walk 16 m further to their mass.
        let mass = hs
            .setups
            .iter()
            .enumerate()
            .map(|(i, s)| (s.start.0 - (5 + 16 * (i as i64 % 2)) * SCALE, s.start.1 - 5 * SCALE))
            .collect();
        Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, &hs.setups, hs.seed)
    }

    fn cup_cfg() -> TourneyConfig {
        TourneyConfig {
            name: "TestCup".into(),
            format: Format::SingleElim,
            max_players: 8,
            map_pool: vec!["SCMP_001".into()],
            faction_rule: FactionRule::Any,
            game_mode: "assassination".into(),
            // The bracket's mirror matches are decided at the limit by materiel, i.e. by which
            // commander finishes its first building a tick earlier. Phase 190 (rules 39:
            // builders step off their site first) made both commanders build alike, so 240
            // ticks left every match a draw (single elimination has no draws); at 300 ticks
            // one side is ahead.
            tick_limit: 300,
            checkin_secs: 600,
            seed: 7,
        }
    }

    fn setup_started(rv: &str, names: &[&str]) -> u64 {
        let org = names[0];
        let v = tournament_create(rv, org, key(org), cup_cfg()).unwrap();
        for n in &names[1..] {
            tourney_call(rv, n, key(n), TourneyReq::Join(v.id)).unwrap();
        }
        tourney_call(rv, org, key(org), TourneyReq::OpenCheckIn(v.id)).unwrap();
        for n in names {
            tourney_call(rv, n, key(n), TourneyReq::CheckIn(v.id)).unwrap();
        }
        let v = crate::rendezvous::view_from_bytes(
            &tourney_call(rv, org, key(org), TourneyReq::Start { tourney: v.id, force: false }).unwrap().1,
        )
        .unwrap();
        assert_eq!(v.phase, Phase::Running);
        v.id
    }

    #[test]
    fn view_codec_round_trips() {
        let (srv, dir) = test_server("tourn_codec", |_| {});
        let rv = srv.local_addr().to_string();
        let id = setup_started(&rv, &["Ann", "Bob", "Cid", "Dee"]);
        let v = tournament_status(&rv, "Ann", key("Ann"), id).unwrap();
        let back = view_from_bytes(&view_to_bytes(&v)).unwrap();
        assert_eq!(v, back);
        // Another player's view carries only their own ticket.
        let vb = tournament_status(&rv, "Bob", key("Bob"), id).unwrap();
        assert!(vb.my_tickets.iter().all(|(m, _)| vb.match_by_id(*m).unwrap().involves("Bob")));
        // Anonymous listing hides lobby codes and tickets.
        let anon = tournament_list(&rv).unwrap();
        assert_eq!(anon.len(), 1);
        assert!(anon[0].my_tickets.is_empty());
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mismatched_versions_are_refused_cleanly() {
        let (srv, dir) = test_server("tourn_ver", |_| {});
        let rv = srv.local_addr().to_string();
        let (mut s, _) = connect_with_timeout(&rv, Duration::from_secs(4)).unwrap();
        let body = HelloBody { name: "Ann".into(), key: 1 }.encode();
        send_msg(&mut s, &RvMsg::Tourney(ToMsg::Hello { version: TOURNAMENT_VERSION + 1, body })).unwrap();
        match recv_msg(&mut s).unwrap() {
            RvMsg::Tourney(ToMsg::Refused { server_version, reason }) => {
                assert_eq!(server_version, TOURNAMENT_VERSION);
                assert!(reason.contains("older"), "{reason}");
            }
            other => panic!("expected refusal, got {other:?}"),
        }
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn disputed_reports_flag_and_reset_and_state_persists() {
        let (srv, dir) = test_server("tourn_disp", |_| {});
        let rv = srv.local_addr().to_string();
        let id = setup_started(&rv, &["Ann", "Bob", "Cid", "Dee"]);
        let va = tournament_status(&rv, "Ann", key("Ann"), id).unwrap();
        let m0 = va.matches.iter().find(|m| m.involves("Ann") && m.status == MatchStatus::Ready).unwrap().clone();
        let opp = m0.opponent("Ann").unwrap().to_string();
        let ticket_a = va.my_tickets.iter().find(|(m, _)| *m == m0.id).unwrap().1;
        let (o1, _) = tournament_report(&rv, "Ann", key("Ann"), id, m0.id, ticket_a, Some("Ann"), 0x1111, 240).unwrap();
        assert_eq!(o1, ReportOutcome::Pending);
        let vo = tournament_status(&rv, &opp, key(&opp), id).unwrap();
        let ticket_o = vo.my_tickets.iter().find(|(m, _)| *m == m0.id).unwrap().1;
        let (o2, v2) = tournament_report(&rv, &opp, key(&opp), id, m0.id, ticket_o, Some("Ann"), 0x2222, 240).unwrap();
        assert_eq!(o2, ReportOutcome::Disputed, "different final hashes must dispute");
        assert_eq!(v2.match_by_id(m0.id).unwrap().status, MatchStatus::Disputed);
        // A third report is refused while disputed; the organizer resets, then the
        // agreeing pair confirms.
        assert!(tournament_report(&rv, "Ann", key("Ann"), id, m0.id, ticket_a, Some("Ann"), 0x1111, 240).is_err());
        tourney_call(&rv, "Ann", key("Ann"), TourneyReq::ResetMatch { tourney: id, match_id: m0.id }).unwrap();
        let (o3, _) = tournament_report(&rv, "Ann", key("Ann"), id, m0.id, ticket_a, Some("Ann"), 0x1111, 240).unwrap();
        assert_eq!(o3, ReportOutcome::Pending);
        let (o4, v4) = tournament_report(&rv, &opp, key(&opp), id, m0.id, ticket_o, Some("Ann"), 0x1111, 240).unwrap();
        assert_eq!(o4, ReportOutcome::Confirmed);
        assert_eq!(v4.match_by_id(m0.id).unwrap().final_hash, Some(0x1111));
        drop(srv);
        // Restart on the same ratings dir: the confirmed match survives.
        let mm = MatchmakingConfig { ratings_dir: dir.clone(), ..MatchmakingConfig::default() };
        let replays = ReplayStoreConfig { dir: dir.join("replays"), ..ReplayStoreConfig::default() };
        let mods = ModStoreConfig { dir: dir.join("mods"), ..ModStoreConfig::default() };
        let srv2 = RendezvousServer::bind_full("127.0.0.1:0", replays, mm, mods).unwrap();
        let rv2 = srv2.local_addr().to_string();
        let v = tournament_status(&rv2, "Ann", key("Ann"), id).unwrap();
        assert_eq!(v.match_by_id(m0.id).unwrap().status, MatchStatus::Confirmed);
        assert_eq!(v.match_by_id(m0.id).unwrap().final_hash, Some(0x1111));
        drop(srv2);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Phase 108 exit: an 8-player single-elimination bracket of headless AI clients
    /// on localhost against a local rendezvous runs to a champion; every result is
    /// confirmed by matching final hashes from both players, and the final is
    /// spectated by an attached caster whose hash agrees too.
    #[test]
    fn eight_player_headless_bracket_runs_to_a_champion() {
        let t0 = std::time::Instant::now();
        let (srv, dir) = test_server("tourn_exit", |c| {
            c.match_ticks = 240;
        });
        let rv = srv.local_addr().to_string();
        let names: Vec<String> = (1..=8).map(|i| format!("P{i}")).collect();
        let id = setup_started(&rv, &names.iter().map(String::as_str).collect::<Vec<_>>());
        // Casting: attach a caster to the final (match 6) before it becomes ready.
        tourney_call(
            &rv,
            "P1",
            key("P1"),
            TourneyReq::AttachCaster { tourney: id, match_id: 6, caster: "CasterCam".into() },
        )
        .unwrap();

        let caster = {
            let rv = rv.clone();
            std::thread::spawn(move || {
                // Wait for the final to be ready, then spectate it as an observer.
                let deadline = std::time::Instant::now() + Duration::from_secs(240);
                loop {
                    let v = tournament_status(&rv, "CasterCam", key("CasterCam"), id).unwrap();
                    if let Some(m) = v.match_by_id(6)
                        && m.status == MatchStatus::Ready
                    {
                        return spectate_tourney_match(
                            &rv,
                            "CasterCam",
                            key("CasterCam"),
                            &v,
                            6,
                            &world,
                            Duration::from_secs(120),
                        )
                        .unwrap();
                    }
                    assert!(std::time::Instant::now() < deadline, "final never became ready");
                    std::thread::sleep(Duration::from_millis(200));
                }
            })
        };
        let players: Vec<_> = names
            .iter()
            .map(|n| {
                let (rv, name) = (rv.clone(), n.clone());
                std::thread::spawn(move || {
                    run_headless_loop(
                        &rv,
                        &name,
                        key(&name),
                        id,
                        None,
                        Duration::from_secs(240),
                        "127.0.0.1:0",
                        &world,
                        &|_| Ok(starts()),
                        2,
                    )
                })
            })
            .collect();
        let mut finals = Vec::new();
        for p in players {
            finals.push(p.join().unwrap().unwrap());
        }
        let caster_hash = caster.join().unwrap();
        let elapsed = t0.elapsed();
        let v = &finals[0];
        assert_eq!(v.phase, Phase::Finished, "{}", v.describe().join("\n"));
        let champion = v.champion.clone().expect("a champion");
        assert!(names.contains(&champion), "{champion}");
        assert!(finals.iter().all(|f| f.champion.as_ref() == Some(&champion)), "every client sees the same champion");
        assert_eq!(v.matches.len(), 7);
        for m in &v.matches {
            assert_eq!(m.status, MatchStatus::Confirmed, "match {} not confirmed", m.id);
            assert!(m.final_hash.is_some(), "match {} has no final hash", m.id);
            assert_eq!(m.reports.len(), 2, "match {} needs both reports", m.id);
            assert_eq!(m.reports[0].final_hash, m.reports[1].final_hash, "match {} hashes disagree", m.id);
            assert_eq!(m.reports[0].winner, m.reports[1].winner, "match {} winners disagree", m.id);
        }
        let fin = v.match_by_id(6).unwrap();
        assert_eq!(fin.caster.as_deref(), Some("CasterCam"), "the final keeps its caster");
        assert_eq!(caster_hash, fin.final_hash.unwrap(), "the caster ends on the confirmed hash");
        println!("phase108 exit: 8-player bracket champion {champion} in {elapsed:.1?}");
        drop(srv);
        let _ = fs::remove_dir_all(&dir);
    }
}
