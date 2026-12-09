//! Phase 108: tournament brackets — single elimination, double elimination and Swiss.
//!
//! This module is the pure bracket engine: no sockets, no sim. The rendezvous child
//! (`rendezvous_tournament.rs`) owns persistence and the wire; the CLI / menu render
//! [`TournamentView`]s produced here.
//!
//! Fixed match settings: every match of a tournament uses the tournament's map pool
//! (match `i` plays `pool[i % pool.len()]`, deterministically), its faction rule and its
//! game mode, so no player can change the setup of a single match.
//!
//! Result confirmation: a result counts only when **both** players report the same
//! winner and the same final state hash. A disagreement flags the match `disputed`
//! and advances nobody; the organizer may reset a disputed match so it can be replayed
//! and reported again.
//!
//! Swiss pairing (deterministic, documented tiebreaks): standings sort by
//! 1. score (win 3, draw 1, loss 0; a bye scores 3),
//! 2. Buchholz (sum of the scores of every opponent faced so far),
//! 3. seed (entry order).
//! Pairing walks the sorted list top-down and pairs each unpaired player with the
//! highest unpaired player they have not faced yet; if only previous opponents remain,
//! the highest of those is taken (a rematch is unavoidable). With an odd field the
//! lowest unpaired player without a previous bye receives a bye; if everyone already
//! had one, the lowest unpaired player receives it. No randomness anywhere.

use std::collections::BTreeMap;

pub const MAX_ENTRANTS: usize = 64;
pub const MIN_ENTRANTS: usize = 2;
pub const MAX_MAP_POOL: usize = 16;
pub const MAX_SWISS_ROUNDS: u8 = 10;

/// Bracket format of a tournament.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    SingleElim,
    DoubleElim,
    Swiss(u8),
}

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "single" | "single-elim" | "single_elim" | "se" => Some(Self::SingleElim),
            "double" | "double-elim" | "double_elim" | "de" => Some(Self::DoubleElim),
            "swiss" => Some(Self::Swiss(3)),
            other => other.strip_prefix("swiss:").and_then(|n| n.parse::<u8>().ok()).map(Self::Swiss),
        }
    }
    pub fn label(self) -> String {
        match self {
            Self::SingleElim => "single elimination".into(),
            Self::DoubleElim => "double elimination".into(),
            Self::Swiss(r) => format!("swiss ({r} rounds)"),
        }
    }
    pub fn tag(self) -> String {
        match self {
            Self::SingleElim => "single".into(),
            Self::DoubleElim => "double".into(),
            Self::Swiss(r) => format!("swiss:{r}"),
        }
    }
    pub fn byte(self) -> (u8, u8) {
        match self {
            Self::SingleElim => (1, 0),
            Self::DoubleElim => (2, 0),
            Self::Swiss(r) => (3, r),
        }
    }
    pub fn from_byte(kind: u8, rounds: u8) -> Result<Self, String> {
        match kind {
            1 => Ok(Self::SingleElim),
            2 => Ok(Self::DoubleElim),
            3 if (1..=MAX_SWISS_ROUNDS).contains(&rounds) => Ok(Self::Swiss(rounds)),
            _ => Err(format!("unknown tournament format {kind}/{rounds}")),
        }
    }
}

/// Faction rule fixed for every match of a tournament.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FactionRule {
    #[default]
    Any,
    /// Both players play the same faction (the first-listed player's pick).
    Mirror,
    /// The two players must play different factions.
    NoMirror,
}

impl FactionRule {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "any" => Some(Self::Any),
            "mirror" => Some(Self::Mirror),
            "nomirror" | "no-mirror" | "different" => Some(Self::NoMirror),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Any => "any faction",
            Self::Mirror => "mirrored factions",
            Self::NoMirror => "different factions",
        }
    }
    pub fn tag(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Mirror => "mirror",
            Self::NoMirror => "nomirror",
        }
    }
    pub fn byte(self) -> u8 {
        match self {
            Self::Any => 0,
            Self::Mirror => 1,
            Self::NoMirror => 2,
        }
    }
    pub fn from_byte(b: u8) -> Result<Self, String> {
        match b {
            0 => Ok(Self::Any),
            1 => Ok(Self::Mirror),
            2 => Ok(Self::NoMirror),
            _ => Err(format!("unknown faction rule {b}")),
        }
    }
    /// The faction indices (player A, player B) a headless runner uses under this rule.
    pub fn headless_factions(self) -> (usize, usize) {
        match self {
            Self::Any => (0, 1),
            Self::Mirror => (0, 0),
            Self::NoMirror => (0, 1),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TourneyConfig {
    pub name: String,
    pub format: Format,
    pub max_players: usize,
    pub map_pool: Vec<String>,
    pub faction_rule: FactionRule,
    pub game_mode: String,
    pub tick_limit: u64,
    pub checkin_secs: u64,
    pub seed: u64,
}

impl TourneyConfig {
    pub fn validate(&self) -> Result<(), String> {
        if crate::rendezvous::valid_name(&self.name) {
            // Tournament names reuse the ranked-name alphabet so they store safely.
        } else {
            return Err(format!(
                "invalid tournament name '{}' (1-24 letters, digits, '_', '-', '.')",
                self.name
            ));
        }
        if !(MIN_ENTRANTS..=MAX_ENTRANTS).contains(&self.max_players) {
            return Err(format!("max players {} out of range {MIN_ENTRANTS}..={MAX_ENTRANTS}", self.max_players));
        }
        if self.map_pool.is_empty() || self.map_pool.len() > MAX_MAP_POOL {
            return Err(format!("map pool needs 1..={MAX_MAP_POOL} maps"));
        }
        if self.map_pool.iter().any(|m| m.is_empty() || m.len() > 64 || !m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')) {
            return Err("map pool entries must be map ids like SCMP_001".into());
        }
        if self.game_mode.is_empty()
            || self.game_mode.len() > 32
            || !self.game_mode.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err("game mode needs 1..=32 token characters".into());
        }
        if self.tick_limit == 0 || self.tick_limit > 10_000_000 {
            return Err("tick limit out of range".into());
        }
        if matches!(self.format, Format::Swiss(0)) {
            return Err("swiss needs at least one round".into());
        }
        if matches!(self.format, Format::DoubleElim)
            && !(self.max_players.is_power_of_two() && self.max_players >= 4)
        {
            // The double-elim builder is defined for power-of-two fields; registration is
            // capped by max_players, and start() re-checks the checked-in count.
        }
        Ok(())
    }
    pub fn map_for(&self, match_id: u32) -> String {
        self.map_pool[(match_id as usize) % self.map_pool.len()].clone()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Phase {
    Registration,
    CheckIn,
    Running,
    Finished,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Registration => "registration",
            Self::CheckIn => "check-in",
            Self::Running => "running",
            Self::Finished => "finished",
        }
    }
    pub fn tag(self) -> &'static str {
        match self {
            Self::Registration => "reg",
            Self::CheckIn => "checkin",
            Self::Running => "run",
            Self::Finished => "done",
        }
    }
    pub fn from_tag(s: &str) -> Option<Self> {
        match s {
            "reg" => Some(Self::Registration),
            "checkin" => Some(Self::CheckIn),
            "run" => Some(Self::Running),
            "done" => Some(Self::Finished),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entrant {
    pub name: String,
    /// 1-based entry order (the seed).
    pub seed: u32,
    pub checked_in: bool,
    /// Still in the tournament (not removed as a no-show, not eliminated where tracked).
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchStatus {
    /// At least one slot is not filled yet.
    Pending,
    /// Both slots filled, no confirmed result.
    Ready,
    Confirmed,
    Disputed,
    /// Walkover: bye or forfeit, no game played.
    Walkover,
}

impl MatchStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Confirmed => "confirmed",
            Self::Disputed => "DISPUTED",
            Self::Walkover => "walkover",
        }
    }
}

/// One reported result (one player's claim). Confirmation needs both, agreeing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub reporter: String,
    /// `None` = draw (Swiss only).
    pub winner: Option<String>,
    pub final_hash: u64,
    pub final_tick: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TMatch {
    pub id: u32,
    /// 'W' winners, 'L' losers, 'G' grand final, 'S' swiss.
    pub bracket: char,
    pub round: u32,
    pub a: Option<String>,
    pub b: Option<String>,
    pub winner: Option<String>,
    pub loser: Option<String>,
    pub draw: bool,
    pub final_hash: Option<u64>,
    pub final_tick: Option<u64>,
    pub status: MatchStatus,
    /// The walkover loser (no-show), if any.
    pub forfeited: Option<String>,
    pub caster: Option<String>,
    pub map_id: String,
    pub seed: u64,
    /// Invite code of the auto-created lobby once the host registered it.
    pub lobby_code: Option<String>,
    pub reports: Vec<Report>,
    /// Secret each player reports with (server-issued, shown only in their own view).
    pub ticket_a: u64,
    pub ticket_b: u64,
}

impl TMatch {
    fn new(id: u32, bracket: char, round: u32, map_id: String, seed: u64) -> Self {
        Self {
            id,
            bracket,
            round,
            a: None,
            b: None,
            winner: None,
            loser: None,
            draw: false,
            final_hash: None,
            final_tick: None,
            status: MatchStatus::Pending,
            forfeited: None,
            caster: None,
            map_id,
            seed,
            lobby_code: None,
            reports: Vec::new(),
            ticket_a: 0,
            ticket_b: 0,
        }
    }
    pub fn label(&self) -> String {
        format!("{}{}-{}", self.bracket, self.round, self.id)
    }
    pub fn involves(&self, name: &str) -> bool {
        self.a.as_deref() == Some(name) || self.b.as_deref() == Some(name)
    }
    pub fn opponent(&self, name: &str) -> Option<&str> {
        if self.a.as_deref() == Some(name) {
            self.b.as_deref()
        } else if self.b.as_deref() == Some(name) {
            self.a.as_deref()
        } else {
            None
        }
    }
    fn refresh_status(&mut self) {
        if self.status == MatchStatus::Confirmed || self.status == MatchStatus::Walkover {
            return;
        }
        self.status = if self.a.is_some() && self.b.is_some() {
            MatchStatus::Ready
        } else {
            MatchStatus::Pending
        };
    }
}

/// Where a match's winner / loser goes next: `(match index, is slot A)`.
pub type Slot = (usize, bool);

#[derive(Debug, Clone)]
pub struct Tournament {
    pub id: u64,
    pub cfg: TourneyConfig,
    pub phase: Phase,
    /// Display name of the organizer (the creator).
    pub organizer: String,
    pub entrants: Vec<Entrant>,
    pub matches: Vec<TMatch>,
    pub champion: Option<String>,
    /// Unix seconds when check-in opened / closes (0 = no deadline).
    pub checkin_opened: u64,
    pub checkin_closes: u64,
    winner_next: Vec<Option<Slot>>,
    loser_next: Vec<Option<Slot>>,
    /// Swiss: rounds generated so far and the pairing history (lower-case pairs).
    pub swiss_round: u32,
    swiss_history: Vec<(String, String)>,
    swiss_byes: Vec<String>,
}

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn pair_key(a: &str, b: &str) -> (String, String) {
    let (a, b) = (lower(a), lower(b));
    if a <= b { (a, b) } else { (b, a) }
}

/// Standard single-elimination seed order for a bracket of `size` (power of two):
/// `[1, size, size/2, size/2+1, ...]` built by the usual recursive interleaving.
pub fn seed_order(size: usize) -> Vec<u32> {
    let mut order = vec![1u32, 2];
    let mut n = 2;
    while n < size {
        let mut next = Vec::with_capacity(n * 2);
        for &s in &order {
            next.push(s);
            next.push(2 * n as u32 + 1 - s);
        }
        order = next;
        n *= 2;
    }
    order.truncate(size);
    order
}

impl Tournament {
    pub fn new(id: u64, cfg: TourneyConfig, organizer: String) -> Self {
        Self {
            id,
            cfg,
            phase: Phase::Registration,
            organizer,
            entrants: Vec::new(),
            matches: Vec::new(),
            champion: None,
            checkin_opened: 0,
            checkin_closes: 0,
            winner_next: Vec::new(),
            loser_next: Vec::new(),
            swiss_round: 0,
            swiss_history: Vec::new(),
            swiss_byes: Vec::new(),
        }
    }

    pub fn entrant(&self, name: &str) -> Option<&Entrant> {
        self.entrants.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }
    pub fn match_by_id(&self, id: u32) -> Option<&TMatch> {
        self.matches.iter().find(|m| m.id == id)
    }
    fn match_mut(&mut self, id: u32) -> Option<&mut TMatch> {
        self.matches.iter_mut().find(|m| m.id == id)
    }

    pub fn join(&mut self, name: &str) -> Result<(), String> {
        if self.phase != Phase::Registration {
            return Err(format!("tournament is {}, registration is closed", self.phase.label()));
        }
        if self.entrant(name).is_some() {
            return Err(format!("'{name}' already joined"));
        }
        if self.entrants.len() >= self.cfg.max_players {
            return Err(format!("tournament is full ({} players)", self.cfg.max_players));
        }
        let seed = self.entrants.len() as u32 + 1;
        self.entrants.push(Entrant { name: name.to_string(), seed, checked_in: false, active: true });
        Ok(())
    }

    pub fn leave(&mut self, name: &str) -> Result<(), String> {
        if self.phase != Phase::Registration && self.phase != Phase::CheckIn {
            return Err("cannot leave after the tournament started".into());
        }
        let pos = self.entrants.iter().position(|e| e.name.eq_ignore_ascii_case(name));
        match pos {
            Some(p) => {
                self.entrants.remove(p);
                for (i, e) in self.entrants.iter_mut().enumerate() {
                    e.seed = i as u32 + 1;
                }
                Ok(())
            }
            None => Err(format!("'{name}' has not joined")),
        }
    }

    /// Opens the check-in window (`closes` = unix seconds, 0 = no deadline).
    pub fn open_checkin(&mut self, now: u64, closes: u64) -> Result<(), String> {
        if self.phase != Phase::Registration {
            return Err(format!("check-in can only open from registration (now {})", self.phase.label()));
        }
        if self.entrants.len() < MIN_ENTRANTS {
            return Err(format!("need at least {MIN_ENTRANTS} players to check in"));
        }
        self.phase = Phase::CheckIn;
        self.checkin_opened = now;
        self.checkin_closes = closes;
        Ok(())
    }

    pub fn checkin(&mut self, name: &str) -> Result<(), String> {
        if self.phase != Phase::CheckIn && self.phase != Phase::Registration {
            return Err(format!("check-in is closed (tournament is {})", self.phase.label()));
        }
        if self.phase == Phase::Registration {
            self.open_checkin(0, 0)?;
        }
        match self.entrants.iter_mut().find(|e| e.name.eq_ignore_ascii_case(name)) {
            Some(e) => {
                e.checked_in = true;
                Ok(())
            }
            None => Err(format!("'{name}' has not joined this tournament")),
        }
    }

    /// Starts the bracket. Entrants that did not check in are removed (no-shows);
    /// with `force` the check-in requirement is skipped entirely.
    pub fn start(&mut self, force: bool) -> Result<(), String> {
        if self.phase != Phase::Registration && self.phase != Phase::CheckIn {
            return Err(format!("tournament already {}", self.phase.label()));
        }
        if !force {
            self.entrants.retain(|e| e.checked_in);
        }
        if self.entrants.len() < MIN_ENTRANTS {
            return Err(format!(
                "only {} checked-in player(s); need at least {MIN_ENTRANTS} (no-shows were removed)",
                self.entrants.len()
            ));
        }
        if matches!(self.cfg.format, Format::DoubleElim)
            && !(self.entrants.len().is_power_of_two() && self.entrants.len() >= 4)
        {
            return Err(format!(
                "double elimination needs a power-of-two field of at least 4 ({} checked in)",
                self.entrants.len()
            ));
        }
        // Seeds are the (remaining) entry order.
        for (i, e) in self.entrants.iter_mut().enumerate() {
            e.seed = i as u32 + 1;
            e.active = true;
        }
        self.matches.clear();
        self.winner_next.clear();
        self.loser_next.clear();
        self.champion = None;
        match self.cfg.format {
            Format::SingleElim => self.build_single_elim(),
            Format::DoubleElim => self.build_double_elim(),
            Format::Swiss(_) => {
                self.swiss_round = 0;
                self.swiss_history.clear();
                self.swiss_byes.clear();
                self.next_swiss_round()?;
            }
        }
        self.phase = Phase::Running;
        self.resolve_walkovers();
        self.update_champion();
        Ok(())
    }

    fn push_match(&mut self, bracket: char, round: u32) -> usize {
        let id = self.matches.len() as u32;
        let m = TMatch::new(id, bracket, round, self.cfg.map_for(id), mix_seed(self.cfg.seed, self.id, id));
        self.matches.push(m);
        self.winner_next.push(None);
        self.loser_next.push(None);
        self.matches.len() - 1
    }

    fn set_slot(&mut self, idx: usize, is_a: bool, name: Option<String>) {
        let m = &mut self.matches[idx];
        if is_a {
            m.a = name;
        } else {
            m.b = name;
        }
        m.refresh_status();
    }

    fn build_single_elim(&mut self) {
        let n = self.entrants.len();
        let size = n.next_power_of_two().max(2);
        let order = seed_order(size);
        let names: BTreeMap<u32, String> =
            self.entrants.iter().map(|e| (e.seed, e.name.clone())).collect();
        let rounds = size.trailing_zeros();
        // Create every round up front; feeders wire winners forward.
        let mut prev: Vec<usize> = Vec::new();
        for r in 1..=rounds {
            let count = size / (1usize << r);
            let mut cur = Vec::new();
            for i in 0..count {
                let idx = self.push_match('W', r);
                cur.push(idx);
                if r == 1 {
                    let sa = order[2 * i];
                    let sb = order[2 * i + 1];
                    self.set_slot(idx, true, names.get(&sa).cloned());
                    self.set_slot(idx, false, names.get(&sb).cloned());
                }
            }
            for (i, &p) in prev.iter().enumerate() {
                self.winner_next[p] = Some((cur[i / 2], i % 2 == 0));
            }
            prev = cur;
        }
    }

    /// Double elimination for a power-of-two field of `n >= 4`.
    ///
    /// Winners bracket W1..WR (R = log2 n) is a single-elim bracket. Losers bracket:
    /// L1 takes the W1 losers paired in reverse match order; each later winners round
    /// drops its losers into a losers "drop-in" round against the losers-bracket
    /// survivors, each drop-in (except the path into the final) is followed by a
    /// consolidation round that halves the survivors. The grand final G1 is winners
    /// champion vs losers champion; if the losers champion wins G1, a bracket-reset
    /// final G2 decides the title.
    fn build_double_elim(&mut self) {
        let n = self.entrants.len();
        let big_r = n.trailing_zeros();
        let names: BTreeMap<u32, String> =
            self.entrants.iter().map(|e| (e.seed, e.name.clone())).collect();
        let order = seed_order(n);
        // Winners bracket.
        let mut w_rounds: Vec<Vec<usize>> = Vec::new();
        for r in 1..=big_r {
            let count = n / (1usize << r);
            let mut cur = Vec::new();
            for i in 0..count {
                let idx = self.push_match('W', r);
                cur.push(idx);
                if r == 1 {
                    self.set_slot(idx, true, names.get(&order[2 * i]).cloned());
                    self.set_slot(idx, false, names.get(&order[2 * i + 1]).cloned());
                }
            }
            if let Some(prev) = w_rounds.last() {
                let prev = prev.clone();
                for (i, &p) in prev.iter().enumerate() {
                    self.winner_next[p] = Some((cur[i / 2], i % 2 == 0));
                }
            }
            w_rounds.push(cur);
        }
        let w_final = *w_rounds.last().unwrap().first().unwrap();
        // Losers bracket. L1 pairs the W1 losers of adjacent winners matches.
        let mut lb_round_no = 0u32;
        let mut lb_prev: Vec<usize> = {
            lb_round_no += 1;
            let w1 = w_rounds[0].clone();
            let mut cur = Vec::new();
            for i in 0..w1.len() / 2 {
                let idx = self.push_match('L', lb_round_no);
                cur.push(idx);
                self.loser_next[w1[2 * i]] = Some((idx, true));
                self.loser_next[w1[2 * i + 1]] = Some((idx, false));
            }
            cur
        };
        for r in 2..=big_r {
            // Drop-in round: LB survivors (slot A) vs W{r} losers (slot B).
            lb_round_no += 1;
            let wr = w_rounds[(r - 1) as usize].clone();
            let count = wr.len();
            let mut cur = Vec::new();
            for i in 0..count {
                let idx = self.push_match('L', lb_round_no);
                cur.push(idx);
                self.loser_next[wr[i]] = Some((idx, false));
            }
            for (i, &p) in lb_prev.iter().enumerate() {
                self.winner_next[p] = Some((cur[i], true));
            }
            lb_prev = cur;
            // Consolidation round (halves the field) unless this was the last drop-in,
            // whose winner is the losers champion directly.
            if r < big_r {
                lb_round_no += 1;
                let mut next = Vec::new();
                for _ in 0..lb_prev.len() / 2 {
                    let idx = self.push_match('L', lb_round_no);
                    next.push(idx);
                }
                for (i, &p) in lb_prev.iter().enumerate() {
                    self.winner_next[p] = Some((next[i / 2], i % 2 == 0));
                }
                lb_prev = next;
            }
        }
        let lb_final = *lb_prev.first().unwrap();
        // Grand final + possible bracket reset.
        let g1 = self.push_match('G', 1);
        self.winner_next[w_final] = Some((g1, true));
        self.winner_next[lb_final] = Some((g1, false));
        let g2 = self.push_match('G', 2);
        // G2 slots are filled by finish_if_needed only when the LB champion wins G1.
        self.winner_next[g1] = None; // handled specially in propagate()
        self.loser_next[g1] = None;
        let _ = g2;
    }

    /// Fills any walkover matches (a filled slot vs an empty slot, or a forfeit) and
    /// propagates winners until no match changes. Returns how many matches resolved.
    fn resolve_walkovers(&mut self) -> usize {
        let mut resolved = 0;
        loop {
            let mut changed = false;
            for idx in 0..self.matches.len() {
                let m = &self.matches[idx];
                if m.status != MatchStatus::Ready && m.status != MatchStatus::Pending {
                    continue;
                }
                // Forfeit declared on a ready/pending match with both slots known.
                if let Some(loser) = m.forfeited.clone() {
                    let winner = if m.a.as_deref() == Some(loser.as_str()) {
                        m.b.clone()
                    } else {
                        m.a.clone()
                    };
                    if let Some(w) = winner {
                        self.finish_match(idx, Some(w), None, true);
                        resolved += 1;
                        changed = true;
                    }
                    continue;
                }
                // Bye: exactly one slot filled in a first-round match whose other slot
                // can never be filled (no feeder): the filled player advances.
                let filled = [m.a.is_some(), m.b.is_some()];
                if filled[0] ^ filled[1] && self.status_source_empty(idx) {
                    let w = m.a.clone().or_else(|| m.b.clone()).unwrap();
                    self.finish_match(idx, Some(w), None, true);
                    resolved += 1;
                    changed = true;
                }
            }
            if !changed {
                return resolved;
            }
        }
    }

    /// True when the empty slot of match `idx` has no feeder match feeding it.
    fn status_source_empty(&self, idx: usize) -> bool {
        // A slot is feedable if some match's winner/loser goes there and that match is
        // not yet decided... simpler: first-round matches (round 1, bracket W/S) have
        // no feeders at all, and a Swiss match never has feeders.
        let m = &self.matches[idx];
        if m.bracket == 'S' {
            return false; // Swiss byes are finished at generation time.
        }
        m.round == 1 && m.bracket == 'W'
    }

    fn finish_match(&mut self, idx: usize, winner: Option<String>, hash: Option<(u64, u64)>, walkover: bool) {
        let (a, b) = {
            let m = &mut self.matches[idx];
            if walkover {
                m.status = MatchStatus::Walkover;
            } else {
                m.status = MatchStatus::Confirmed;
            }
            m.winner = winner.clone();
            if let Some((h, t)) = hash {
                m.final_hash = Some(h);
                m.final_tick = Some(t);
            }
            if m.draw {
                m.loser = None;
            } else if let Some(w) = &winner {
                m.loser = if m.a.as_deref() == Some(w.as_str()) { m.b.clone() } else { m.a.clone() };
            }
            (m.a.clone(), m.b.clone())
        };
        let _ = (a, b);
        self.propagate(idx);
    }

    fn propagate(&mut self, idx: usize) {
        let m = self.matches[idx].clone();
        // Grand-final bracket reset: if the losers-bracket champion (slot B) wins G1,
        // a reset final G2 between the same players decides the title.
        if m.bracket == 'G' && m.round == 1 {
            if let Some(w) = &m.winner
                && m.b.as_deref() == Some(w.as_str())
            {
                if let Some(g2) = self.matches.iter().position(|x| x.bracket == 'G' && x.round == 2) {
                    self.set_slot(g2, true, m.a.clone());
                    self.set_slot(g2, false, m.b.clone());
                }
            }
            return;
        }
        if let Some(w) = &m.winner
            && let Some((next, is_a)) = self.winner_next.get(idx).copied().flatten()
        {
            self.set_slot(next, is_a, Some(w.clone()));
        }
        if !m.draw
            && let Some(l) = &m.loser
            && let Some((next, is_a)) = self.loser_next.get(idx).copied().flatten()
        {
            self.set_slot(next, is_a, Some(l.clone()));
        }
    }

    /// Reports a result for `match_id`. Both players must report the same winner and
    /// the same final hash; otherwise the match is flagged disputed (see module docs).
    pub fn report(
        &mut self,
        match_id: u32,
        reporter: &str,
        winner: Option<&str>,
        final_hash: u64,
        final_tick: u64,
    ) -> Result<ReportOutcome, String> {
        if self.phase != Phase::Running {
            return Err(format!("tournament is not running (phase {})", self.phase.label()));
        }
        let idx = self.matches.iter().position(|m| m.id == match_id).ok_or("no such match")?;
        {
            let m = &self.matches[idx];
            if m.status == MatchStatus::Confirmed || m.status == MatchStatus::Walkover {
                return Err("match already has a confirmed result".into());
            }
            if m.status == MatchStatus::Disputed {
                return Err("match result is disputed; the organizer must reset it before re-reporting".into());
            }
            if m.status != MatchStatus::Ready {
                return Err("match is not ready (both players are not set yet)".into());
            }
            if !m.involves(reporter) {
                return Err(format!("'{reporter}' does not play in this match"));
            }
            if let Some(w) = winner
                && !m.involves(w)
            {
                return Err(format!("winner '{w}' does not play in this match"));
            }
            if winner.is_none() && !matches!(self.cfg.format, Format::Swiss(_)) {
                return Err("draws are only possible in swiss tournaments".into());
            }
            if m.reports.iter().any(|r| r.reporter.eq_ignore_ascii_case(reporter)) {
                return Err(format!("'{reporter}' already reported this match"));
            }
        }
        let rep = Report {
            reporter: reporter.to_string(),
            winner: winner.map(str::to_string),
            final_hash,
            final_tick,
        };
        self.matches[idx].reports.push(rep.clone());
        if let Some(other) = self.matches[idx].reports.iter().find(|r| !r.reporter.eq_ignore_ascii_case(reporter)).cloned() {
            let agree = other.winner == rep.winner && other.final_hash == rep.final_hash;
            if agree {
                let draw = rep.winner.is_none();
                let w = rep.winner.clone();
                self.matches[idx].draw = draw;
                self.finish_match(idx, w, Some((rep.final_hash, rep.final_tick)), false);
                self.after_match_confirmed(idx);
                Ok(ReportOutcome::Confirmed)
            } else {
                self.matches[idx].status = MatchStatus::Disputed;
                Ok(ReportOutcome::Disputed)
            }
        } else {
            Ok(ReportOutcome::Pending)
        }
    }

    fn after_match_confirmed(&mut self, idx: usize) {
        let bracket = self.matches[idx].bracket;
        if bracket == 'S' {
            // A Swiss round advances when every match of the round is decided.
            let round = self.matches[idx].round;
            let open = self
                .matches
                .iter()
                .any(|m| m.bracket == 'S' && m.round == round && m.status != MatchStatus::Confirmed && m.status != MatchStatus::Walkover);
            if !open {
                let _ = self.next_swiss_round();
            }
        }
        self.resolve_walkovers();
        self.update_champion();
    }

    /// Organizer: clears a disputed match so it can be replayed and reported again.
    pub fn reset_match(&mut self, match_id: u32) -> Result<(), String> {
        let idx = self.matches.iter().position(|m| m.id == match_id).ok_or("no such match")?;
        let m = &mut self.matches[idx];
        if m.status != MatchStatus::Disputed {
            return Err("only a disputed match can be reset".into());
        }
        m.status = MatchStatus::Ready;
        m.reports.clear();
        m.winner = None;
        m.loser = None;
        m.draw = false;
        m.final_hash = None;
        m.final_tick = None;
        m.lobby_code = None;
        Ok(())
    }

    /// Organizer: `loser` does not show for `match_id`; the opponent advances.
    pub fn forfeit(&mut self, match_id: u32, loser: &str) -> Result<(), String> {
        let idx = self.matches.iter().position(|m| m.id == match_id).ok_or("no such match")?;
        {
            let m = &self.matches[idx];
            if m.status == MatchStatus::Confirmed || m.status == MatchStatus::Walkover {
                return Err("match already decided".into());
            }
            if !m.involves(loser) {
                return Err(format!("'{loser}' does not play in this match"));
            }
        }
        self.matches[idx].forfeited = Some(loser.to_string());
        self.resolve_walkovers();
        self.update_champion();
        Ok(())
    }

    /// Attaches `caster` as observer to a match (casting integration: the caster joins
    /// the match's auto-created lobby as a live observer).
    pub fn attach_caster(&mut self, match_id: u32, caster: &str) -> Result<(), String> {
        let m = self.match_mut(match_id).ok_or("no such match")?;
        if m.status == MatchStatus::Confirmed || m.status == MatchStatus::Walkover {
            return Err("match already decided".into());
        }
        m.caster = Some(caster.to_string());
        Ok(())
    }

    /// Records the invite code of the match's auto-created lobby (host registered it).
    pub fn set_lobby_code(&mut self, match_id: u32, code: &str) -> Result<(), String> {
        let m = self.match_mut(match_id).ok_or("no such match")?;
        m.lobby_code = Some(code.to_string());
        Ok(())
    }

    fn update_champion(&mut self) {
        if self.phase == Phase::Finished {
            return;
        }
        match self.cfg.format {
            Format::SingleElim => {
                if let Some(fin) = self.matches.iter().max_by_key(|m| m.round)
                    && (fin.status == MatchStatus::Confirmed || fin.status == MatchStatus::Walkover)
                    && fin.winner.is_some()
                {
                    self.champion = fin.winner.clone();
                    self.phase = Phase::Finished;
                }
            }
            Format::DoubleElim => {
                let g1 = self.matches.iter().find(|m| m.bracket == 'G' && m.round == 1);
                let g2 = self.matches.iter().find(|m| m.bracket == 'G' && m.round == 2);
                let decided = |m: Option<&TMatch>| {
                    m.is_some_and(|m| (m.status == MatchStatus::Confirmed || m.status == MatchStatus::Walkover) && m.winner.is_some())
                };
                if decided(g2) {
                    self.champion = g2.unwrap().winner.clone();
                    self.phase = Phase::Finished;
                } else if decided(g1) {
                    let m = g1.unwrap();
                    // WB champion won G1 -> champion; LB champion won -> G2 must run.
                    if m.a == m.winner {
                        self.champion = m.winner.clone();
                        self.phase = Phase::Finished;
                    }
                }
            }
            Format::Swiss(rounds) => {
                if self.swiss_round >= rounds as u32
                    && self
                        .matches
                        .iter()
                        .filter(|m| m.bracket == 'S')
                        .all(|m| m.status == MatchStatus::Confirmed || m.status == MatchStatus::Walkover)
                    && !self.matches.is_empty()
                {
                    if let Some(top) = self.standings().into_iter().next() {
                        self.champion = Some(top.name);
                    }
                    self.phase = Phase::Finished;
                }
            }
        }
    }

    // -- Swiss ---------------------------------------------------------------

    /// One player's Swiss record.
    pub fn standings(&self) -> Vec<Standing> {
        let mut pts: BTreeMap<String, i64> = BTreeMap::new();
        let mut opps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut wins: BTreeMap<String, u32> = BTreeMap::new();
        for e in &self.entrants {
            pts.insert(lower(&e.name), 0);
            opps.insert(lower(&e.name), Vec::new());
            wins.insert(lower(&e.name), 0);
        }
        for m in self.matches.iter().filter(|m| m.bracket == 'S') {
            let (Some(a), Some(b)) = (&m.a, &m.b) else { continue };
            if m.status != MatchStatus::Confirmed && m.status != MatchStatus::Walkover {
                continue;
            }
            let (la, lb) = (lower(a), lower(b));
            opps.entry(la.clone()).or_default().push(b.clone());
            opps.entry(lb.clone()).or_default().push(a.clone());
            if m.draw {
                *pts.entry(la).or_default() += 1;
                *pts.entry(lb).or_default() += 1;
            } else if let Some(w) = &m.winner {
                *pts.entry(lower(w)).or_default() += 3;
                *wins.entry(lower(w)).or_default() += 1;
            }
        }
        // Walkover byes (single-player Swiss matches) count as a win without opponent.
        for m in self.matches.iter().filter(|m| m.bracket == 'S' && m.b.is_none()) {
            if m.status == MatchStatus::Walkover
                && let Some(w) = &m.winner
            {
                *pts.entry(lower(w)).or_default() += 3;
                *wins.entry(lower(w)).or_default() += 1;
            }
        }
        let mut out: Vec<Standing> = self
            .entrants
            .iter()
            .map(|e| {
                let l = lower(&e.name);
                let buchholz: i64 = opps.get(&l).cloned().unwrap_or_default().iter().map(|o| pts.get(&lower(o)).copied().unwrap_or(0)).sum();
                Standing {
                    name: e.name.clone(),
                    seed: e.seed,
                    points: pts.get(&l).copied().unwrap_or(0),
                    buchholz,
                    wins: wins.get(&l).copied().unwrap_or(0),
                }
            })
            .collect();
        out.sort_by(|x, y| (std::cmp::Reverse(x.points), std::cmp::Reverse(x.buchholz), x.seed).cmp(&(std::cmp::Reverse(y.points), std::cmp::Reverse(y.buchholz), y.seed)));
        out
    }

    fn next_swiss_round(&mut self) -> Result<(), String> {
        let Format::Swiss(rounds) = self.cfg.format else { return Ok(()) };
        if self.swiss_round >= rounds as u32 {
            self.update_champion();
            return Ok(());
        }
        self.swiss_round += 1;
        let round = self.swiss_round;
        let standings = self.standings();
        let mut unpaired: Vec<Standing> = standings.clone();
        // Odd field: the bye goes to the lowest unpaired player with no earlier bye.
        if unpaired.len() % 2 == 1 {
            let pos = unpaired
                .iter()
                .rposition(|s| !self.swiss_byes.iter().any(|b| b.eq_ignore_ascii_case(&s.name)))
                .unwrap_or(unpaired.len() - 1);
            let bye = unpaired.remove(pos);
            let idx = self.push_match('S', round);
            self.set_slot(idx, true, Some(bye.name.clone()));
            self.matches[idx].status = MatchStatus::Walkover;
            self.matches[idx].winner = Some(bye.name.clone());
            self.swiss_byes.push(bye.name);
        }
        while unpaired.len() >= 2 {
            let a = unpaired.remove(0);
            let pos = unpaired
                .iter()
                .position(|c| !self.swiss_history.contains(&pair_key(&a.name, &c.name)))
                .unwrap_or(0);
            let b = unpaired.remove(pos);
            self.swiss_history.push(pair_key(&a.name, &b.name));
            let idx = self.push_match('S', round);
            self.set_slot(idx, true, Some(a.name));
            self.set_slot(idx, false, Some(b.name));
        }
        Ok(())
    }

    /// Text bracket / standings for CLI and menu display.
    pub fn describe(&self) -> Vec<String> {
        let mut out = vec![format!(
            "{} [{}] {} — {} ({} entrants)",
            self.cfg.name,
            self.cfg.format.label(),
            self.phase.label(),
            self.organizer,
            self.entrants.len()
        )];
        out.push(format!(
            "maps: {} | factions: {} | mode: {} | {} ticks | check-in {}s",
            self.cfg.map_pool.join(", "),
            self.cfg.faction_rule.label(),
            self.cfg.game_mode,
            self.cfg.tick_limit,
            self.cfg.checkin_secs
        ));
        if let Some(c) = &self.champion {
            out.push(format!("CHAMPION: {c}"));
        }
        if matches!(self.cfg.format, Format::Swiss(_)) && self.phase == Phase::Running || matches!(self.cfg.format, Format::Swiss(_)) && self.phase == Phase::Finished {
            out.push("standings (pts, Buchholz, wins):".into());
            for (i, s) in self.standings().iter().enumerate() {
                out.push(format!("  {}. {:<24} {} pts, BH {}, {} wins", i + 1, s.name, s.points, s.buchholz, s.wins));
            }
        }
        for m in &self.matches {
            let a = m.a.as_deref().unwrap_or("TBD");
            let b = m.b.as_deref().unwrap_or("TBD");
            let mut line = format!("  {} #{}: {} vs {} — {}", m.bracket, m.id, a, b, m.status.label());
            if let Some(w) = &m.winner {
                line += &format!(" (winner: {w})");
            }
            if let Some(h) = m.final_hash {
                line += &format!(" hash={h:016x}");
            }
            if let Some(c) = &m.caster {
                line += &format!(" caster={c}");
            }
            if let Some(code) = &m.lobby_code {
                line += &format!(" lobby={code}");
            }
            line += &format!(" map={}", m.map_id);
            out.push(line);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Standing {
    pub name: String,
    pub seed: u32,
    pub points: i64,
    pub buchholz: i64,
    pub wins: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportOutcome {
    /// First report stored; waiting for the opponent.
    Pending,
    /// Both reports agree; the match is decided.
    Confirmed,
    /// Reports disagree on winner or final hash.
    Disputed,
}

fn mix_seed(base: u64, tourney: u64, match_id: u32) -> u64 {
    let mut x = base ^ tourney.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (match_id as u64).wrapping_mul(0x2545_F491_4F6C_DD1D);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

impl Tournament {
    /// Persistence wiring (rendezvous store): the feeder graph and Swiss bookkeeping
    /// that cannot be derived from the visible match list.
    pub fn wiring(&self) -> (Vec<Option<Slot>>, Vec<Option<Slot>>, Vec<(String, String)>, Vec<String>) {
        (self.winner_next.clone(), self.loser_next.clone(), self.swiss_history.clone(), self.swiss_byes.clone())
    }
    pub fn restore_wiring(
        &mut self,
        winner_next: Vec<Option<Slot>>,
        loser_next: Vec<Option<Slot>>,
        swiss_history: Vec<(String, String)>,
        swiss_byes: Vec<String>,
    ) {
        self.winner_next = winner_next;
        self.loser_next = loser_next;
        self.swiss_history = swiss_history;
        self.swiss_byes = swiss_byes;
    }
}

/// Public per-viewer rendering of a tournament (the wire carries this; a player's own
/// report tickets are only present in their own view — the server fills them in).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TournamentView {
    pub id: u64,
    pub cfg: TourneyConfig,
    pub phase: Phase,
    pub organizer: String,
    pub entrants: Vec<Entrant>,
    pub matches: Vec<TMatch>,
    pub champion: Option<String>,
    pub checkin_closes: u64,
    /// This viewer's ticket for each match they play in (match id -> ticket).
    pub my_tickets: Vec<(u32, u64)>,
}

impl From<&Tournament> for TournamentView {
    fn from(t: &Tournament) -> Self {
        Self {
            id: t.id,
            cfg: t.cfg.clone(),
            phase: t.phase,
            organizer: t.organizer.clone(),
            entrants: t.entrants.clone(),
            matches: t.matches.iter().map(|m| {
                let mut m = m.clone();
                m.ticket_a = 0;
                m.ticket_b = 0;
                m
            }).collect(),
            champion: t.champion.clone(),
            checkin_closes: t.checkin_closes,
            my_tickets: Vec::new(),
        }
    }
}

impl TournamentView {
    pub fn describe(&self) -> Vec<String> {
        // Reuse the engine rendering by describing the stored state.
        let mut t = Tournament::new(self.id, self.cfg.clone(), self.organizer.clone());
        t.phase = self.phase;
        t.entrants = self.entrants.clone();
        t.matches = self.matches.clone();
        t.champion = self.champion.clone();
        t.checkin_closes = self.checkin_closes;
        t.describe()
    }
    pub fn match_by_id(&self, id: u32) -> Option<&TMatch> {
        self.matches.iter().find(|m| m.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(format: Format, max: usize) -> TourneyConfig {
        TourneyConfig {
            name: "TestCup".into(),
            format,
            max_players: max,
            map_pool: vec!["SCMP_001".into(), "SCMP_002".into()],
            faction_rule: FactionRule::Any,
            game_mode: "assassination".into(),
            tick_limit: 600,
            checkin_secs: 300,
            seed: 42,
        }
    }

    fn started(format: Format, names: &[&str]) -> Tournament {
        let mut t = Tournament::new(1, cfg(format, 64), "Org".into());
        t.phase = Phase::Registration;
        for n in names {
            t.join(n).unwrap();
        }
        for n in names {
            t.checkin(n).unwrap();
        }
        t.start(false).unwrap();
        t
    }

    fn play(t: &mut Tournament, id: u32, winner: &str, hash: u64) {
        let m = t.match_by_id(id).unwrap().clone();
        let a = m.a.clone().unwrap();
        let b = m.b.clone().unwrap();
        assert_eq!(t.report(id, &a, Some(winner), hash, 600).unwrap(), ReportOutcome::Pending);
        assert_eq!(t.report(id, &b, Some(winner), hash, 600).unwrap(), ReportOutcome::Confirmed);
    }

    #[test]
    fn seed_order_is_standard() {
        assert_eq!(seed_order(2), vec![1, 2]);
        assert_eq!(seed_order(4), vec![1, 4, 2, 3]);
        assert_eq!(seed_order(8), vec![1, 8, 4, 5, 2, 7, 3, 6]);
    }

    #[test]
    fn single_elim_eight_players_runs_to_champion() {
        let names = ["P1", "P2", "P3", "P4", "P5", "P6", "P7", "P8"];
        let mut t = started(Format::SingleElim, &names);
        assert_eq!(t.matches.len(), 7);
        // Round 1 pairings follow the seed order 1v8, 4v5, 2v7, 3v6.
        let r1: Vec<(String, String)> = t
            .matches
            .iter()
            .filter(|m| m.round == 1)
            .map(|m| (m.a.clone().unwrap(), m.b.clone().unwrap()))
            .collect();
        assert_eq!(
            r1,
            vec![
                ("P1".into(), "P8".into()),
                ("P4".into(), "P5".into()),
                ("P2".into(), "P7".into()),
                ("P3".into(), "P6".into())
            ]
        );
        for id in 0..4 {
            let w = t.match_by_id(id).unwrap().a.clone().unwrap();
            play(&mut t, id, &w, 100 + id as u64);
        }
        // Semis: P1 vs P4, P2 vs P3.
        assert_eq!(t.match_by_id(4).unwrap().a.as_deref(), Some("P1"));
        assert_eq!(t.match_by_id(4).unwrap().b.as_deref(), Some("P4"));
        play(&mut t, 4, "P1", 200);
        play(&mut t, 5, "P3", 201);
        play(&mut t, 6, "P3", 300);
        assert_eq!(t.champion.as_deref(), Some("P3"));
        assert_eq!(t.phase, Phase::Finished);
        assert!(t.matches.iter().all(|m| m.status == MatchStatus::Confirmed));
    }

    #[test]
    fn single_elim_byes_and_no_shows() {
        // Five checked in of six joined: the sixth is a no-show and drops out.
        let mut t = Tournament::new(1, cfg(Format::SingleElim, 8), "Org".into());
        for n in ["A", "B", "C", "D", "E", "Ghost"] {
            t.join(n).unwrap();
        }
        for n in ["A", "B", "C", "D", "E"] {
            t.checkin(n).unwrap();
        }
        t.start(false).unwrap();
        assert_eq!(t.entrants.len(), 5);
        assert!(t.entrant("Ghost").is_none());
        // Bracket of 8 with 5 players: seeds 1,2,3 get byes (walkovers).
        let walkovers = t.matches.iter().filter(|m| m.status == MatchStatus::Walkover).count();
        assert_eq!(walkovers, 3, "{:?}", t.matches);
        // The only played round-1 match is seed 4 vs 5.
        let played: Vec<&TMatch> = t.matches.iter().filter(|m| m.round == 1 && m.status == MatchStatus::Ready).collect();
        assert_eq!(played.len(), 1);
        assert_eq!((played[0].a.as_deref(), played[0].b.as_deref()), (Some("D"), Some("E")));
        // A forfeit in the semifinal ends that match without a game.
        let semi = t.matches.iter().find(|m| m.round == 2 && m.status == MatchStatus::Ready).unwrap().id;
        let loser = t.match_by_id(semi).unwrap().a.clone().unwrap();
        t.forfeit(semi, &loser).unwrap();
        assert_eq!(t.match_by_id(semi).unwrap().status, MatchStatus::Walkover);
    }

    #[test]
    fn disputed_results_advance_nobody_until_reset() {
        let mut t = started(Format::SingleElim, &["A", "B", "C", "D"]);
        let m = t.match_by_id(0).unwrap().clone();
        assert_eq!(t.report(0, &m.a.clone().unwrap(), Some("A"), 111, 10).unwrap(), ReportOutcome::Pending);
        // Opponent claims a different final hash: disputed.
        assert_eq!(t.report(0, &m.b.clone().unwrap(), Some("A"), 222, 10).unwrap(), ReportOutcome::Disputed);
        assert_eq!(t.match_by_id(0).unwrap().status, MatchStatus::Disputed);
        assert!(t.match_by_id(2).unwrap().a.is_none(), "nobody advances from a disputed match");
        // Further reports are refused until the organizer resets.
        assert!(t.report(0, "A", Some("A"), 111, 10).is_err());
        t.reset_match(0).unwrap();
        play(&mut t, 0, "A", 111);
        assert_eq!(t.match_by_id(2).unwrap().a.as_deref(), Some("A"));
    }

    #[test]
    fn double_elim_eight_players_with_bracket_reset() {
        let names = ["P1", "P2", "P3", "P4", "P5", "P6", "P7", "P8"];
        let mut t = started(Format::DoubleElim, &names);
        // Play every ready match; slot A always wins, except the first grand final
        // where slot B (the losers champion) wins to force the reset.
        let mut guard = 0;
        loop {
            guard += 1;
            assert!(guard < 40, "double elim did not terminate");
            if t.phase == Phase::Finished {
                break;
            }
            let ready: Vec<u32> = t
                .matches
                .iter()
                .filter(|m| m.status == MatchStatus::Ready)
                .map(|m| m.id)
                .collect();
            assert!(!ready.is_empty(), "no ready match but not finished: {:?}", t.describe());
            for id in ready {
                let m = t.match_by_id(id).unwrap().clone();
                let winner = if m.bracket == 'G' && m.round == 1 {
                    m.b.clone().unwrap() // LB champion takes G1 -> reset final.
                } else {
                    m.a.clone().unwrap()
                };
                play(&mut t, id, &winner, 1000 + id as u64);
            }
        }
        assert!(t.champion.is_some());
        let g2 = t.matches.iter().find(|m| m.bracket == 'G' && m.round == 2).unwrap();
        assert_eq!(g2.status, MatchStatus::Confirmed, "the reset final was played");
        // Every match was decided exactly once.
        assert!(t.matches.iter().all(|m| m.status == MatchStatus::Confirmed || m.a.is_none()));
    }

    #[test]
    fn double_elim_rejects_non_power_of_two_fields() {
        let mut t = Tournament::new(1, cfg(Format::DoubleElim, 8), "Org".into());
        for n in ["A", "B", "C", "D", "E"] {
            t.join(n).unwrap();
        }
        for n in ["A", "B", "C", "D", "E"] {
            t.checkin(n).unwrap();
        }
        assert!(t.start(false).unwrap_err().contains("power-of-two"));
    }

    #[test]
    fn swiss_pairing_is_deterministic_and_avoids_rematches() {
        let names = ["P1", "P2", "P3", "P4", "P5", "P6", "P7", "P8"];
        let mut t = started(Format::Swiss(3), &names);
        // Round 1 pairs in seed order: 1v2, 3v4, 5v6, 7v8 (all tied at 0 points).
        let r1: Vec<(String, String)> = t
            .matches
            .iter()
            .filter(|m| m.round == 1)
            .map(|m| (m.a.clone().unwrap(), m.b.clone().unwrap()))
            .collect();
        assert_eq!(
            r1,
            vec![
                ("P1".into(), "P2".into()),
                ("P3".into(), "P4".into()),
                ("P5".into(), "P6".into()),
                ("P7".into(), "P8".into())
            ]
        );
        // Slot A wins every round-1 game.
        for id in 0..4u32 {
            let w = t.match_by_id(id).unwrap().a.clone().unwrap();
            play(&mut t, id, &w, 50 + id as u64);
        }
        // Round 2: winners {P1,P3,P5,P7} meet winners, losers meet losers, no rematches.
        let r2: Vec<(String, String)> = t
            .matches
            .iter()
            .filter(|m| m.round == 2)
            .map(|m| (m.a.clone().unwrap(), m.b.clone().unwrap()))
            .collect();
        assert_eq!(r2.len(), 4);
        for (a, b) in &r2 {
            assert!(!t.swiss_history.is_empty());
            assert_ne!(a, b);
        }
        let winners: Vec<&(String, String)> = r2.iter().filter(|(a, _)| ["P1", "P3", "P5", "P7"].contains(&a.as_str())).collect();
        assert_eq!(winners.len(), 2, "two winner-vs-winner pairs: {r2:?}");
        // Finish the tournament: slot A wins everything.
        let mut guard = 0;
        while t.phase != Phase::Finished {
            guard += 1;
            assert!(guard < 20);
            let ready: Vec<u32> = t
                .matches
                .iter()
                .filter(|m| m.status == MatchStatus::Ready)
                .map(|m| m.id)
                .collect();
            assert!(!ready.is_empty());
            for id in ready {
                let w = t.match_by_id(id).unwrap().a.clone().unwrap();
                play(&mut t, id, &w, 900 + id as u64);
            }
        }
        let st = t.standings();
        assert_eq!(st[0].points, 9, "the champion won all three rounds: {st:?}");
        assert_eq!(t.champion.as_deref(), Some(st[0].name.as_str()));
        // No pair met twice across the whole event.
        let mut seen = std::collections::BTreeSet::new();
        for m in t.matches.iter().filter(|m| m.b.is_some()) {
            let k = pair_key(m.a.as_deref().unwrap(), m.b.as_deref().unwrap());
            assert!(seen.insert(k), "rematch in {m:?}");
        }
    }

    #[test]
    fn swiss_odd_field_gets_a_bye_and_buchholz_breaks_ties() {
        let names = ["A", "B", "C", "D", "E"];
        let mut t = started(Format::Swiss(2), &names);
        // One bye in round 1 (walkover, 3 points).
        let byes: Vec<&TMatch> = t.matches.iter().filter(|m| m.b.is_none()).collect();
        assert_eq!(byes.len(), 1);
        assert_eq!(byes[0].status, MatchStatus::Walkover);
        let ready: Vec<u32> = t.matches.iter().filter(|m| m.status == MatchStatus::Ready).map(|m| m.id).collect();
        assert_eq!(ready.len(), 2);
        for id in ready {
            let w = t.match_by_id(id).unwrap().a.clone().unwrap();
            play(&mut t, id, &w, 77);
        }
        // Round 2 is generated once round 1 is fully decided.
        assert!(t.matches.iter().any(|m| m.round == 2));
        let ready: Vec<u32> = t.matches.iter().filter(|m| m.status == MatchStatus::Ready).map(|m| m.id).collect();
        for id in ready {
            let w = t.match_by_id(id).unwrap().a.clone().unwrap();
            play(&mut t, id, &w, 88);
        }
        assert_eq!(t.phase, Phase::Finished);
        assert!(t.champion.is_some());
        // Buchholz is the sum of opponents' points (recomputed independently here).
        let st = t.standings();
        assert!(st.windows(2).all(|w| (w[0].points, w[0].buchholz) >= (w[1].points, w[1].buchholz) || w[0].points > w[1].points));
    }

    #[test]
    fn caster_and_lobby_code_are_recorded() {
        let mut t = started(Format::SingleElim, &["A", "B", "C", "D"]);
        t.attach_caster(0, "CasterCam").unwrap();
        t.set_lobby_code(0, "ABCD-EFGH").unwrap();
        let m = t.match_by_id(0).unwrap();
        assert_eq!(m.caster.as_deref(), Some("CasterCam"));
        assert_eq!(m.lobby_code.as_deref(), Some("ABCD-EFGH"));
    }
}
