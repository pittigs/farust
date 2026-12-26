//! Phase 85: Lobby II — the pure rules behind the menu lobby's new features.
//!
//! * **Team balance by rating**: every army of the lobby (seated peers and AI slots) gets a
//!   rating (a peer's Phase 83 `mu` from the rendezvous, else [`DEFAULT_LOBBY_RATING`]; AI
//!   slots [`AI_RATING`]); [`balance_two_teams`] tries every split into two teams whose sizes
//!   differ by at most one (exhaustive, up to 8 armies = 128 candidate splits) and keeps the one
//!   with the smallest rating-sum gap. Ties go to the lowest bit mask, the first army always
//!   lands on team 1 (T1), so the result is deterministic.
//! * **Map / mod votes**: every peer may vote for one map and approve any of the host's
//!   offered mods ([`tally_map`], [`tally_mods`]); the host applies the result. A map tie goes
//!   to the host's vote, then the current map, then the smallest map id; a mod needs a strict
//!   majority of the seated players, an exact half is decided by the host's own vote.
//! * **Moderation**: a per-host persistent [`BanList`] (name and per-install id, see
//!   [`install_id`]) and a client-side persistent [`MuteList`].
//! * **Lobby browser**: the public [`LobbyListing`] a host publishes on the rendezvous and the
//!   [`LobbyFilter`] the browser (and the server) match it against.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use crate::net_lobby::{NetLobbyState, NetSlotKind};
use crate::rendezvous::{QueueMode, RatingEntry};

/// Rating (points of `mu`) of a player without a ladder entry: the Phase 83 default.
pub const DEFAULT_LOBBY_RATING: i32 = (crate::rating::DEFAULT_MU / 1000) as i32;
/// Rating an AI slot counts with when teams are balanced.
pub const AI_RATING: i32 = DEFAULT_LOBBY_RATING;
/// Longest string field of a listing (names, map ids, mod names).
pub const MAX_LISTING_STR: usize = 64;
/// Most mod names a listing carries.
pub const MAX_LISTING_MODS: usize = 16;

// ---------------------------------------------------------------------------
// Ratings & team balance
// ---------------------------------------------------------------------------

/// The lobby rating of a player from their ladder entries (`mu` in points of the mode with
/// more rated games; 2v2 wins a tie, since lobby games are team games). `None` = unrated.
pub fn rating_of(entries: &[RatingEntry]) -> Option<i32> {
    entries
        .iter()
        .max_by_key(|e| (e.games, e.mode == QueueMode::TwoVsTwo))
        .map(|e| e.rating.mu_points().clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}

/// A two-team split: `team_of[i]` is 0 or 1 for army `i`, `sums` the teams' rating sums.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Balance {
    pub team_of: Vec<u8>,
    pub sums: [i64; 2],
}

impl Balance {
    pub fn gap(&self) -> i64 {
        (self.sums[0] - self.sums[1]).abs()
    }
}

/// The best split of `ratings` (2..=8 armies) into two teams of sizes differing by at most
/// one: smallest rating-sum gap; ties go to the lowest mask (bit `i` = army `i` on team 0;
/// army 0 is always on team 0).
pub fn balance_two_teams(ratings: &[i64]) -> Option<Balance> {
    let n = ratings.len();
    if !(2..=8).contains(&n) {
        return None;
    }
    let total: i64 = ratings.iter().sum();
    let mut best: Option<(i64, u32)> = None;
    for mask in 0u32..(1 << n) {
        if mask & 1 == 0 {
            continue;
        }
        let size = mask.count_ones() as usize;
        if size != n / 2 && size != n.div_ceil(2) {
            continue;
        }
        let a: i64 = (0..n).filter(|i| mask & (1 << i) != 0).map(|i| ratings[i]).sum();
        let gap = (2 * a - total).abs();
        if best.is_none_or(|(g, _)| gap < g) {
            best = Some((gap, mask));
        }
    }
    let (_, mask) = best?;
    let team_of: Vec<u8> = (0..n).map(|i| if mask & (1 << i) != 0 { 0 } else { 1 }).collect();
    let a: i64 = (0..n).filter(|&i| team_of[i] == 0).map(|i| ratings[i]).sum();
    Some(Balance { team_of, sums: [a, total - a] })
}

/// The rating every army of `state` counts with, in slot order: `(slot index, rating)`.
pub fn army_ratings(state: &NetLobbyState) -> Vec<(usize, i64)> {
    state
        .slots
        .iter()
        .enumerate()
        .filter_map(|(i, s)| match s.kind {
            NetSlotKind::Peer(id) => {
                Some((i, state.peer(id).and_then(|p| p.rating).unwrap_or(DEFAULT_LOBBY_RATING) as i64))
            }
            NetSlotKind::Ai => Some((i, AI_RATING as i64)),
            _ => None,
        })
        .collect()
}

/// Rating sum per team of the seated armies, `(team, sum, armies)` by team.
pub fn team_rating_sums(state: &NetLobbyState) -> Vec<(u8, i64, usize)> {
    let mut out: Vec<(u8, i64, usize)> = Vec::new();
    for (slot, r) in army_ratings(state) {
        let t = state.slots[slot].team;
        match out.iter_mut().find(|(team, _, _)| *team == t) {
            Some(e) => {
                e.1 += r;
                e.2 += 1;
            }
            None => out.push((t, r, 1)),
        }
    }
    out.sort();
    out
}

/// Applies the best two-team split to `state` (team 0 / 1 on the seated armies' slots).
pub fn apply_balance(state: &mut NetLobbyState) -> Result<Balance, String> {
    if state.coop.is_some() {
        return Err("a co-op lobby has one team".into());
    }
    let armies = army_ratings(state);
    let ratings: Vec<i64> = armies.iter().map(|(_, r)| *r).collect();
    let b = balance_two_teams(&ratings).ok_or_else(|| format!("cannot balance {} armies", armies.len()))?;
    for ((slot, _), t) in armies.iter().zip(&b.team_of) {
        state.slots[*slot].team = *t;
    }
    Ok(b)
}

// ---------------------------------------------------------------------------
// Votes
// ---------------------------------------------------------------------------

/// Votes per map, most votes first (ties by map id).
pub fn map_vote_counts<'a>(votes: impl IntoIterator<Item = &'a str>) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for v in votes.into_iter().filter(|v| !v.is_empty()) {
        match out.iter_mut().find(|(m, _)| m.eq_ignore_ascii_case(v)) {
            Some(e) => e.1 += 1,
            None => out.push((v.to_string(), 1)),
        }
    }
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

/// The map vote's winner among `votes` (`(is_host, map id)`; empty = no vote): most votes;
/// a tie goes to the host's vote, then `current`, then the smallest id. `None` = no votes.
pub fn tally_map(votes: &[(bool, &str)], current: &str) -> Option<(String, usize)> {
    let counts = map_vote_counts(votes.iter().map(|(_, v)| *v));
    let top = counts.first()?.1;
    let tied: Vec<&(String, usize)> = counts.iter().filter(|(_, c)| *c == top).collect();
    let host = votes.iter().find(|(h, v)| *h && !v.is_empty()).map(|(_, v)| *v);
    let pick = host
        .and_then(|h| tied.iter().find(|(m, _)| m.eq_ignore_ascii_case(h)))
        .or_else(|| tied.iter().find(|(m, _)| m.eq_ignore_ascii_case(current)))
        .unwrap_or(&tied[0]);
    Some((pick.0.clone(), pick.1))
}

/// Which of the offered mods (`pool` uids) the vote enables: `ballots` holds every seated
/// player's approved uids (`(is_host, uids)`); a mod needs more than half of the ballots, an
/// exact half is decided by the host's ballot.
pub fn tally_mods(pool: &[String], ballots: &[(bool, &[String])]) -> Vec<bool> {
    let voters = ballots.len();
    pool.iter()
        .map(|uid| {
            let yes = ballots.iter().filter(|(_, b)| b.iter().any(|u| u == uid)).count();
            let host_yes = ballots.iter().any(|(h, b)| *h && b.iter().any(|u| u == uid));
            2 * yes > voters || (2 * yes == voters && yes > 0 && host_yes)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Ban & mute lists
// ---------------------------------------------------------------------------

/// Per-install id a lobby client presents: a domain-separated hash of the Phase 83 install
/// key (`<data>/matchmaking/player.key`), so the key itself never leaves the machine and the
/// id differs from the rendezvous name binding.
pub fn install_id() -> u64 {
    crate::ranked::client_key().map(install_id_from_key).unwrap_or(0)
}

pub fn install_id_from_key(key: u64) -> u64 {
    let mut x = key ^ 0x6c6f_6262_795f_6964; // "lobby_id"
    for _ in 0..2 {
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        x ^= x >> 31;
    }
    x | 1
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BanEntry {
    pub name: String,
    /// Install id of the banned client (0 = unknown, ban by name only).
    pub install: u64,
    /// Unix seconds of the ban.
    pub when: u64,
    /// SEB-42: the banned client's host-observed IP (`None` = not recorded): a new key
    /// file changes the self-reported install id, but not the address the ban was seen at.
    pub ip: Option<IpAddr>,
}

const BAN_MAGIC: &str = "FARBAN1";
const MUTE_MAGIC: &str = "FARMUTE1";

/// A host's persistent ban list: a joiner is refused when its name (case-insensitive) or
/// its install id matches an entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BanList {
    path: Option<PathBuf>,
    pub entries: Vec<BanEntry>,
    /// The file exists but could not be loaded: keep a copy before writing over it (#57).
    broken: bool,
}

/// Default location of the ban and mute lists.
pub fn default_list_dir() -> PathBuf {
    crate::savegame::data_dir("lobby")
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Writes a list back; a file that could not be loaded is copied aside first, else it stays.
fn write_list(path: &Path, broken: &mut bool, text: &str) -> Result<(), String> {
    if *broken && path.exists() {
        crate::safe_file::keep_copy(path)?;
    }
    crate::safe_file::write(path, text.as_bytes())?;
    *broken = false;
    Ok(())
}

fn read_list(path: &Path, magic: &str) -> Result<Vec<String>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut lines = text.lines();
    if lines.next().is_some_and(|m| m.trim() != magic) {
        return Err(format!("{} is not a {magic} list", path.display()));
    }
    Ok(lines.filter(|l| !l.trim().is_empty()).map(str::to_string).collect())
}

impl BanList {
    /// A list that lives only in memory (tests, CLI hosts).
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Loads `path` (missing = empty); [`Self::add`] / [`Self::remove`] write it back.
    /// Pre-SEB-42 lines (`ban <install> <when> <name>`) load with no IP.
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut entries = Vec::new();
        for line in read_list(path, BAN_MAGIC)? {
            // Names may hold spaces, so the optional address is parsed off the right.
            let parts: Vec<&str> = line.split_whitespace().collect();
            let bad = || format!("bad line in {}: {line}", path.display());
            if parts.len() < 4 || parts[0] != "ban" {
                return Err(bad());
            }
            let ip: Option<IpAddr> = parts.last().and_then(|s| s.parse().ok());
            let name_end = if ip.is_some() { parts.len() - 1 } else { parts.len() };
            if name_end < 4 {
                return Err(bad());
            }
            entries.push(BanEntry {
                name: parts[3..name_end].join(" "),
                install: u64::from_str_radix(parts[1], 16).map_err(|_| bad())?,
                when: parts[2].parse().map_err(|_| bad())?,
                ip,
            });
        }
        Ok(Self { path: Some(path.to_path_buf()), entries, broken: false })
    }

    /// The default list (`<data>/lobby/bans.txt`); a broken file starts empty (logged) and is
    /// copied aside before the first change replaces it.
    #[cfg_attr(test, allow(dead_code))] // the menu host loads it outside tests
    pub fn load_default() -> Self {
        let path = default_list_dir().join("bans.txt");
        Self::load(&path).unwrap_or_else(|e| {
            eprintln!("lobby bans: {e}");
            Self { path: Some(path), entries: Vec::new(), broken: true }
        })
    }

    fn save(&mut self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut out = format!("{BAN_MAGIC}\n");
        for e in &self.entries {
            match e.ip {
                Some(ip) => out.push_str(&format!("ban {:016x} {} {} {ip}\n", e.install, e.when, e.name)),
                None => out.push_str(&format!("ban {:016x} {} {}\n", e.install, e.when, e.name)),
            }
        }
        write_list(path, &mut self.broken, &out)
    }

    /// The entry refusing a joiner called `name` with install id `install` (0 = unknown)
    /// from `ip`: a name, install-id or address match refuses.
    pub fn find(&self, name: &str, install: u64, ip: Option<IpAddr>) -> Option<&BanEntry> {
        self.entries.iter().find(|e| {
            e.name.eq_ignore_ascii_case(name.trim())
                || (install != 0 && e.install == install)
                || ip.is_some_and(|a| e.ip == Some(a))
        })
    }

    /// Bans `name` (and `install` when known); replaces an entry of the same name.
    pub fn add(&mut self, name: &str, install: u64, ip: Option<IpAddr>) -> Result<(), String> {
        let name: String = name.trim().chars().filter(|c| !c.is_control()).take(40).collect();
        if name.is_empty() {
            return Err("cannot ban an empty name".into());
        }
        self.entries.retain(|e| !e.name.eq_ignore_ascii_case(&name));
        self.entries.push(BanEntry { name, install, when: now_secs(), ip });
        self.save()
    }

    /// Lifts the ban on `name`; `false` when it was not banned.
    pub fn remove(&mut self, name: &str) -> Result<bool, String> {
        let before = self.entries.len();
        self.entries.retain(|e| !e.name.eq_ignore_ascii_case(name.trim()));
        if self.entries.len() == before {
            return Ok(false);
        }
        self.save().map(|_| true)
    }
}

/// Client-side mute list: chat lines from these names are hidden on this machine only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MuteList {
    path: Option<PathBuf>,
    names: Vec<String>,
    /// The file exists but could not be loaded: keep a copy before writing over it (#57).
    broken: bool,
}

impl MuteList {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let mut names: Vec<String> =
            read_list(path, MUTE_MAGIC)?.iter().map(|l| l.trim().to_ascii_lowercase()).collect();
        names.sort();
        names.dedup();
        Ok(Self { path: Some(path.to_path_buf()), names, broken: false })
    }

    /// The default list (`<data>/lobby/mutes.txt`); a broken file starts empty (logged).
    pub fn load_default() -> Self {
        let path = default_list_dir().join("mutes.txt");
        Self::load(&path).unwrap_or_else(|e| {
            eprintln!("lobby mutes: {e}");
            Self { path: Some(path), names: Vec::new(), broken: true }
        })
    }

    pub fn is_muted(&self, name: &str) -> bool {
        !name.is_empty() && self.names.iter().any(|n| n.eq_ignore_ascii_case(name.trim()))
    }

    /// Mutes / unmutes `name` and saves; returns the new state.
    pub fn toggle(&mut self, name: &str) -> Result<bool, String> {
        let key = name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err("cannot mute an empty name".into());
        }
        let muted = match self.names.iter().position(|n| *n == key) {
            Some(i) => {
                self.names.remove(i);
                false
            }
            None => {
                self.names.push(key);
                self.names.sort();
                true
            }
        };
        if let Some(path) = &self.path {
            let mut out = format!("{MUTE_MAGIC}\n");
            for n in &self.names {
                out.push_str(n);
                out.push('\n');
            }
            write_list(path, &mut self.broken, &out)?;
        }
        Ok(muted)
    }

    /// The lines of `chat` this player sees (system lines are never hidden).
    /// Phase 110: players on the account block list are hidden like muted ones.
    pub fn visible<'a>(&self, chat: &'a [crate::net_lobby::ChatLine]) -> Vec<&'a crate::net_lobby::ChatLine> {
        chat.iter()
            .filter(|l| l.from.is_empty() || !(self.is_muted(&l.from) || crate::chat_filter::is_blocked(&l.from)))
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Lobby browser listing & filters
// ---------------------------------------------------------------------------

/// What a public lobby shows in the browser (published by the host on the rendezvous; the
/// server fills `code` and `age_secs`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LobbyListing {
    /// Invite code to join with.
    pub code: String,
    pub host_name: String,
    pub map_id: String,
    pub map_name: String,
    /// `1v1`, `3v3`, `2v2v2`, `ffa` or `coop` (see [`mode_label`]).
    pub mode: String,
    /// Seated human players.
    pub players: u8,
    pub max_players: u8,
    /// Open slots a newcomer can take.
    pub free: u8,
    /// Names of the mods the match runs with.
    pub mods: Vec<String>,
    pub has_password: bool,
    /// Average / lowest / highest rating of the seated players (unrated count as 1500).
    pub rating_avg: i32,
    pub rating_min: i32,
    pub rating_max: i32,
    /// Seconds since the listing was published (server side).
    pub age_secs: u32,
    /// Phase 276: the host's rules version (0 = a pre-276 listing; the server
    /// treats it as its own build's version).
    pub rules: u32,
    /// Phase 276: the host's lockstep protocol version (0 = as `rules`).
    pub protocol: u32,
}

/// Tri-state filter value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Want {
    #[default]
    Any,
    No,
    Yes,
}

impl Want {
    pub fn byte(self) -> u8 {
        match self {
            Self::Any => 0,
            Self::No => 1,
            Self::Yes => 2,
        }
    }
    pub fn from_byte(b: u8) -> Self {
        match b {
            1 => Self::No,
            2 => Self::Yes,
            _ => Self::Any,
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "any" | "" => Some(Self::Any),
            "no" | "none" | "off" | "without" => Some(Self::No),
            "yes" | "on" | "with" => Some(Self::Yes),
            _ => None,
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Any => Self::No,
            Self::No => Self::Yes,
            Self::Yes => Self::Any,
        }
    }
    fn ok(self, v: bool) -> bool {
        match self {
            Self::Any => true,
            Self::No => !v,
            Self::Yes => v,
        }
    }
}

/// Browser filters (all must match; empty / `Any` / `None` fields match everything).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LobbyFilter {
    /// Substring of the map id or name (case-insensitive).
    pub map: String,
    /// Exact mode label (`3v3`, `ffa`, ...; case-insensitive).
    pub mode: String,
    /// At least this many open slots.
    pub min_free: u8,
    /// The lobby's average rating must lie in this range.
    pub rating_min: Option<i32>,
    pub rating_max: Option<i32>,
    /// With / without mods.
    pub mods: Want,
    /// Substring of a mod name the lobby must run (case-insensitive).
    pub mod_name: String,
    pub password: Want,
    /// Substring of the host name (case-insensitive).
    pub host: String,
}

fn contains_ci(hay: &str, needle: &str) -> bool {
    needle.is_empty() || hay.to_ascii_lowercase().contains(&needle.trim().to_ascii_lowercase())
}

impl LobbyFilter {
    pub fn matches(&self, l: &LobbyListing) -> bool {
        (contains_ci(&l.map_id, &self.map) || contains_ci(&l.map_name, &self.map))
            && (self.mode.trim().is_empty() || l.mode.eq_ignore_ascii_case(self.mode.trim()))
            && l.free >= self.min_free
            && self.rating_min.is_none_or(|r| l.rating_avg >= r)
            && self.rating_max.is_none_or(|r| l.rating_avg <= r)
            && self.mods.ok(!l.mods.is_empty())
            && (self.mod_name.trim().is_empty() || l.mods.iter().any(|m| contains_ci(m, &self.mod_name)))
            && self.password.ok(l.has_password)
            && contains_ci(&l.host_name, &self.host)
    }

    /// `farust lobbies` flags: `--map M --mode 3v3 --free N --rating MIN-MAX --mods any|no|yes|NAME
    /// --password any|no|yes --host NAME`.
    pub fn from_args(args: &[String]) -> Result<Self, String> {
        let mut f = Self { map: crate::flag_str(args, "--map").unwrap_or("").to_string(), ..Self::default() };
        f.mode = crate::flag_str(args, "--mode").unwrap_or("").to_string();
        f.host = crate::flag_str(args, "--host").unwrap_or("").to_string();
        f.min_free = crate::flag_usize(args, "--free").unwrap_or(0).min(8) as u8;
        if let Some(r) = crate::flag_str(args, "--rating") {
            let (lo, hi) = r.split_once('-').ok_or_else(|| format!("--rating wants MIN-MAX, got '{r}'"))?;
            let p = |s: &str| -> Result<Option<i32>, String> {
                if s.trim().is_empty() {
                    Ok(None)
                } else {
                    s.trim().parse().map(Some).map_err(|_| format!("bad rating '{s}'"))
                }
            };
            (f.rating_min, f.rating_max) = (p(lo)?, p(hi)?);
        }
        if let Some(m) = crate::flag_str(args, "--mods") {
            match Want::parse(m) {
                Some(w) => f.mods = w,
                None => f.mod_name = m.to_string(),
            }
        }
        if let Some(p) = crate::flag_str(args, "--password") {
            f.password = Want::parse(p).ok_or_else(|| format!("--password wants any|no|yes, got '{p}'"))?;
        }
        Ok(f)
    }
}

/// The mode label of a lobby from its open / occupied slots' teams: `coop`, `1v1`, `ffa`
/// (everyone on an own team, more than two), else the team sizes (`3v3`, `2v2v2`, `4v3`).
pub fn mode_label(state: &NetLobbyState) -> String {
    if state.coop.is_some() {
        return "coop".into();
    }
    let mut sizes: Vec<(u8, usize)> = Vec::new();
    for s in state.slots.iter().filter(|s| s.kind != NetSlotKind::Closed) {
        match sizes.iter_mut().find(|(t, _)| *t == s.team) {
            Some(e) => e.1 += 1,
            None => sizes.push((s.team, 1)),
        }
    }
    let mut n: Vec<usize> = sizes.into_iter().map(|(_, c)| c).collect();
    n.sort_by(|a, b| b.cmp(a));
    if n.iter().all(|c| *c == 1) && n.len() != 2 {
        return "ffa".into();
    }
    n.iter().map(usize::to_string).collect::<Vec<_>>().join("v")
}

fn clip(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MAX_LISTING_STR).collect()
}

/// The listing of a lobby (the server fills `code` / `age_secs`).
pub fn listing_of(state: &NetLobbyState, host_name: &str, has_password: bool) -> LobbyListing {
    let seated: Vec<i64> = state
        .slots
        .iter()
        .filter_map(|s| match s.kind {
            NetSlotKind::Peer(id) => Some(state.peer(id).and_then(|p| p.rating).unwrap_or(DEFAULT_LOBBY_RATING) as i64),
            _ => None,
        })
        .collect();
    let avg =
        if seated.is_empty() { DEFAULT_LOBBY_RATING as i64 } else { seated.iter().sum::<i64>() / seated.len() as i64 };
    let max_players = state.max_players.min(state.slots.iter().filter(|s| s.kind != NetSlotKind::Closed).count() as u8);
    let open = state.slots.iter().filter(|s| s.kind == NetSlotKind::Open).count();
    let free = open.min((max_players as usize).saturating_sub(state.peers.len())) as u8;
    LobbyListing {
        code: String::new(),
        host_name: clip(host_name),
        map_id: clip(&state.map_id),
        map_name: clip(&state.map_name),
        mode: mode_label(state),
        players: state.peers.len().min(255) as u8,
        max_players,
        free,
        mods: state.mods.iter().take(MAX_LISTING_MODS).map(|m| clip(&m.name)).collect(),
        has_password,
        rating_avg: avg as i32,
        rating_min: seated.iter().copied().min().unwrap_or(avg) as i32,
        rating_max: seated.iter().copied().max().unwrap_or(avg) as i32,
        age_secs: 0,
        rules: crate::skirmish::RULES_VERSION,
        protocol: crate::net::PROTOCOL_VERSION,
    }
}

/// `farust lobby-bans [list | unban NAME | ban NAME]`: the menu host's persistent ban list.
pub fn cmd_lobby_bans(args: &[String]) -> Result<(), String> {
    let mut bans = BanList::load(&default_list_dir().join("bans.txt"))?;
    match (args.get(2).map(String::as_str), args.get(3)) {
        (None | Some("list"), _) => {
            if bans.entries.is_empty() {
                println!("no banned players");
            }
            for e in &bans.entries {
                let install = if e.install == 0 { "-".to_string() } else { format!("{:016x}", e.install) };
                let ip = e.ip.map(|a| format!(" ip {a}")).unwrap_or_default();
                println!("  {:<24} install {install}{ip}  since {}", e.name, e.when);
            }
            Ok(())
        }
        (Some("unban"), Some(name)) => {
            if bans.remove(name)? {
                println!("unbanned {name}");
            } else {
                println!("{name} was not banned");
            }
            Ok(())
        }
        (Some("ban"), Some(name)) => {
            bans.add(name, 0, None)?;
            println!("banned {name} (by name)");
            Ok(())
        }
        _ => Err("usage: farust lobby-bans [list | unban NAME | ban NAME]".into()),
    }
}

/// `farust lobbies [--rendezvous ADDR] [filters...]`: the public lobby browser.
pub fn cmd_lobbies(args: &[String]) -> Result<(), String> {
    let rv = crate::flag_str(args, "--rendezvous")
        .map(str::to_string)
        .unwrap_or_else(|| crate::settings::effective_rendezvous(None));
    let filter = LobbyFilter::from_args(args)?;
    let list = crate::rendezvous::query_lobbies(&rv, &filter, 100)?;
    if list.is_empty() {
        println!("no public lobbies on {rv} match");
        return Ok(());
    }
    println!("{} public lobbies on {rv}: code host map mode players free rating mods", list.len());
    for l in &list {
        println!(
            "  {} {:<16} {:<24} {:<6} {}/{} {} {} ({}-{}){} {}",
            l.code,
            l.host_name,
            format!("{} ({})", l.map_name, l.map_id),
            l.mode,
            l.players,
            l.max_players,
            l.free,
            l.rating_avg,
            l.rating_min,
            l.rating_max,
            if l.has_password { " [password]" } else { "" },
            if l.mods.is_empty() { "stock".to_string() } else { l.mods.join(", ") },
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net_lobby::ChatLine;
    use crate::rating::Rating;

    /// #57: a list that could not be loaded is copied aside before it is replaced; if that is
    /// not possible the change reports an error and the file stays.
    #[test]
    fn broken_lists_are_kept_before_they_are_replaced() {
        let dir = std::env::temp_dir().join(format!("farust-broken-lists-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bans.txt")).unwrap(); // unreadable: a folder
        let mut bans = BanList { path: Some(dir.join("bans.txt")), entries: Vec::new(), broken: true };
        assert!(bans.add("Griefer", 0, None).is_err(), "the host learns that the ban is not saved");
        assert!(bans.find("Griefer", 0, None).is_some(), "it still holds for this session");
        std::fs::remove_dir(dir.join("bans.txt")).unwrap();
        std::fs::write(dir.join("bans.txt"), "garbage").unwrap();
        bans.add("Second", 0, None).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("bans.txt.bak")).unwrap(), "garbage");
        assert_eq!(BanList::load(&dir.join("bans.txt")).unwrap().entries.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn brute_gap(r: &[i64]) -> i64 {
        let n = r.len();
        let total: i64 = r.iter().sum();
        (0u32..1 << n)
            .filter(|m| {
                let s = m.count_ones() as usize;
                s == n / 2 || s == n.div_ceil(2)
            })
            .map(|m| (2 * (0..n).filter(|i| m & (1 << i) != 0).map(|i| r[i]).sum::<i64>() - total).abs())
            .min()
            .unwrap()
    }

    #[test]
    fn balance_finds_the_optimal_split_deterministically() {
        // Six players (total 8900): no 3 + 3 split reaches 4450 each; the best gap is 100
        // (e.g. 2000 + 1300 + 1100 = 4400 vs 4500).
        let r = [2000, 1800, 1500, 1300, 1200, 1100];
        let b = balance_two_teams(&r).unwrap();
        assert_eq!(b.gap(), brute_gap(&r));
        assert_eq!(b.gap(), 100, "{b:?}");
        assert_eq!(b.team_of.iter().filter(|t| **t == 0).count(), 3);
        assert_eq!(b.team_of[0], 0, "army 0 is always on T1");
        assert_eq!(balance_two_teams(&r), Some(b.clone()), "deterministic");
        // Lowest mask among the tied optimal splits.
        let total: i64 = r.iter().sum();
        let lowest = (0u32..64)
            .filter(|m| m & 1 == 1 && m.count_ones() == 3)
            .find(|m| (2 * (0..6).filter(|i| m & (1 << i) != 0).map(|i| r[i]).sum::<i64>() - total).abs() == 100)
            .unwrap();
        let got: u32 = (0..6).filter(|&i| b.team_of[i] == 0).map(|i| 1 << i).sum();
        assert_eq!(got, lowest);
        // Pseudo-random sizes 2..=8 against brute force; odd sizes split n/2 + 1.
        let mut x = 12345u64;
        for n in 2..=8usize {
            for _ in 0..40 {
                let r: Vec<i64> = (0..n)
                    .map(|_| {
                        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        800 + (x >> 33) as i64 % 1400
                    })
                    .collect();
                let b = balance_two_teams(&r).unwrap();
                assert_eq!(b.gap(), brute_gap(&r), "{r:?}");
                let a = b.team_of.iter().filter(|t| **t == 0).count();
                assert!(a == n / 2 || a == n.div_ceil(2));
                assert_eq!(b.sums[0] + b.sums[1], r.iter().sum::<i64>());
            }
        }
        assert!(balance_two_teams(&[1500]).is_none());
        assert!(balance_two_teams(&[1500; 9]).is_none());
    }

    #[test]
    fn rating_of_prefers_the_mode_with_more_games() {
        let e = |mode, mu: i64, games| RatingEntry {
            mode,
            name: "A".into(),
            rating: Rating { mu: mu * 1000, sigma: 100_000 },
            games,
            wins: 0,
            losses: 0,
            draws: 0,
        };
        assert_eq!(rating_of(&[]), None);
        assert_eq!(rating_of(&[e(QueueMode::OneVsOne, 1700, 3)]), Some(1700));
        assert_eq!(rating_of(&[e(QueueMode::OneVsOne, 1700, 3), e(QueueMode::TwoVsTwo, 1600, 5)]), Some(1600));
        assert_eq!(rating_of(&[e(QueueMode::OneVsOne, 1700, 5), e(QueueMode::TwoVsTwo, 1600, 5)]), Some(1600));
        assert_eq!(rating_of(&[e(QueueMode::OneVsOne, 1700, 6), e(QueueMode::TwoVsTwo, 1600, 5)]), Some(1700));
    }

    #[test]
    fn vote_tallies_follow_majority_and_host_tie_breaks() {
        // Map: clear majority.
        let v = [(true, "A"), (false, "B"), (false, "B"), (false, "")];
        assert_eq!(tally_map(&v, "A"), Some(("B".into(), 2)));
        // Tie: host's vote wins.
        let v = [(true, "C"), (false, "B"), (false, "C"), (false, "B")];
        assert_eq!(tally_map(&v, "B"), Some(("C".into(), 2)));
        // Tie without a host vote: current map, then smallest id.
        let v = [(true, ""), (false, "D"), (false, "B")];
        assert_eq!(tally_map(&v, "D"), Some(("D".into(), 1)));
        assert_eq!(tally_map(&v, "Z"), Some(("B".into(), 1)));
        assert_eq!(tally_map(&[(true, ""), (false, "")], "A"), None);
        assert_eq!(map_vote_counts(["b", "B", "a"]), vec![("b".to_string(), 2), ("a".to_string(), 1)]);
        // Mods: strict majority; an exact half needs the host's yes.
        let pool: Vec<String> = ["m1", "m2", "m3", "m4"].iter().map(|s| s.to_string()).collect();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        let (h, a, b, c) = (s(&["m1", "m3"]), s(&["m1", "m2"]), s(&["m2", "m3", "m1"]), s(&[]));
        let ballots = [(true, &h[..]), (false, &a[..]), (false, &b[..]), (false, &c[..])];
        // m1: 3/4 yes; m2: 2/4 without host -> no; m3: 2/4 with host -> yes; m4: 0.
        assert_eq!(tally_mods(&pool, &ballots), vec![true, false, true, false]);
        assert_eq!(tally_mods(&pool, &[]), vec![false; 4]);
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("farust_lobby_ii_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn ban_and_mute_lists_persist() {
        let dir = tmp("lists");
        let bans_path = dir.join("bans.txt");
        let mut bans = BanList::load(&bans_path).unwrap();
        assert!(bans.entries.is_empty());
        bans.add("Griefer", 0xabc, None).unwrap();
        bans.add("Spammer Two", 0, None).unwrap();
        bans.add("griefer", 0xdef, Some("203.0.113.7".parse().unwrap())).unwrap(); // same name replaces
        let again = BanList::load(&bans_path).unwrap();
        assert_eq!(again.entries.len(), 2);
        assert!(again.find("GRIEFER", 0, None).is_some());
        assert!(again.find("Renamed", 0xdef, None).is_some(), "install id matches under another name");
        assert!(again.find("Renamed", 0xabc, None).is_none(), "old install id replaced");
        assert!(again.find("spammer two", 7, None).is_some());
        assert!(again.find("Nobody", 0, None).is_none(), "install 0 never matches");
        // SEB-42: the recorded IP matches under another name and install id.
        let ip = "203.0.113.7".parse().unwrap();
        assert!(again.find("Renamed", 0x1234, Some(ip)).is_some(), "IP matches a fresh identity");
        assert!(again.find("Renamed", 0x1234, Some("198.51.100.9".parse().unwrap())).is_none());
        assert!(again.find("Renamed", 0x1234, None).is_none(), "no address, no IP match");
        // A pre-SEB-42 file (no address column) loads with no IP recorded.
        std::fs::write(&bans_path, "FARBAN1\nban 0000000000000abc 1700000000 Griefer\n").unwrap();
        let old = BanList::load(&bans_path).unwrap();
        assert_eq!(old.entries.len(), 1);
        assert_eq!(old.entries[0].ip, None);
        assert!(old.find("Griefer", 0, Some(ip)).is_some(), "the name still matches");
        let mut again = again;
        assert!(again.remove("Spammer Two").unwrap());
        assert!(!again.remove("Spammer Two").unwrap());
        assert_eq!(BanList::load(&bans_path).unwrap().entries.len(), 1);
        std::fs::write(&bans_path, "nope\n").unwrap();
        assert!(BanList::load(&bans_path).is_err());

        let mutes_path = dir.join("mutes.txt");
        let mut m = MuteList::load(&mutes_path).unwrap();
        assert!(m.toggle("Loud").unwrap());
        assert!(m.toggle("Other").unwrap());
        assert!(!m.toggle("other").unwrap());
        let m = MuteList::load(&mutes_path).unwrap();
        assert!(m.is_muted("LOUD") && !m.is_muted("Other"));
        let chat = vec![
            ChatLine { from: "Loud".into(), text: "spam".into() },
            ChatLine { from: String::new(), text: "Loud joined".into() },
            ChatLine { from: "Nice".into(), text: "hi".into() },
        ];
        let vis: Vec<&str> = m.visible(&chat).iter().map(|l| l.text.as_str()).collect();
        assert_eq!(vis, vec!["Loud joined", "hi"]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_ne!(install_id_from_key(1), install_id_from_key(2));
        assert_ne!(install_id_from_key(5), 5);
    }

    #[test]
    fn filters_match_listings() {
        let l = LobbyListing {
            code: "ABCD-EFGH".into(),
            host_name: "Ash".into(),
            map_id: "SCMP_015".into(),
            map_name: "Fields of Isis".into(),
            mode: "3v3".into(),
            players: 4,
            max_players: 6,
            free: 2,
            mods: vec!["Heavy Strikers".into()],
            has_password: false,
            rating_avg: 1620,
            rating_min: 1400,
            rating_max: 1900,
            age_secs: 3,
            rules: 0,
            protocol: 0,
        };
        let any = LobbyFilter::default();
        assert!(any.matches(&l));
        let f = |g: fn(&mut LobbyFilter)| {
            let mut f = LobbyFilter::default();
            g(&mut f);
            f.matches(&l)
        };
        assert!(f(|f| f.map = "isis".into()));
        assert!(f(|f| f.map = "scmp_015".into()));
        assert!(!f(|f| f.map = "SCMP_016".into()));
        assert!(f(|f| f.mode = "3V3".into()));
        assert!(!f(|f| f.mode = "2v2".into()));
        assert!(f(|f| f.min_free = 2));
        assert!(!f(|f| f.min_free = 3));
        assert!(f(|f| (f.rating_min, f.rating_max) = (Some(1600), Some(1700))));
        assert!(!f(|f| f.rating_min = Some(1700)));
        assert!(!f(|f| f.rating_max = Some(1500)));
        assert!(f(|f| f.mods = Want::Yes));
        assert!(!f(|f| f.mods = Want::No));
        assert!(f(|f| f.mod_name = "strikers".into()));
        assert!(!f(|f| f.mod_name = "tanks".into()));
        assert!(f(|f| f.password = Want::No));
        assert!(!f(|f| f.password = Want::Yes));
        assert!(f(|f| f.host = "as".into()));
        assert!(!f(|f| f.host = "birch".into()));
        let args: Vec<String> = [
            "farust",
            "lobbies",
            "--map",
            "isis",
            "--free",
            "1",
            "--rating",
            "1500-",
            "--mods",
            "heavy",
            "--password",
            "no",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let parsed = LobbyFilter::from_args(&args).unwrap();
        assert_eq!((parsed.min_free, parsed.rating_min, parsed.rating_max), (1, Some(1500), None));
        assert_eq!((parsed.mod_name.as_str(), parsed.password), ("heavy", Want::No));
        assert!(parsed.matches(&l));
    }

    #[test]
    fn mode_labels_and_listing_of_a_state() {
        let mut st = NetLobbyState::new("M", "Map", 6, 1, 6, "Host", 0);
        for (i, s) in st.slots.iter_mut().enumerate() {
            s.team = (i % 2) as u8;
        }
        assert_eq!(mode_label(&st), "3v3");
        st.slots[5].kind = NetSlotKind::Closed;
        assert_eq!(mode_label(&st), "3v2");
        for (i, s) in st.slots.iter_mut().enumerate() {
            s.team = i as u8;
        }
        assert_eq!(mode_label(&st), "ffa");
        let st2 = NetLobbyState::new("M", "Map", 2, 1, 2, "Host", 0);
        assert_eq!(mode_label(&st2), "1v1");
        st.add_peer(3, "Birch").unwrap();
        st.peers[0].rating = Some(1700);
        st.peers[1].rating = Some(1300);
        let l = listing_of(&st, "Host", true);
        assert_eq!((l.players, l.max_players, l.free), (2, 5, 3));
        assert_eq!((l.rating_avg, l.rating_min, l.rating_max), (1500, 1300, 1700));
        assert!(l.has_password && l.mods.is_empty());
        // Balancing a 4-army lobby with an AI slot.
        let mut st = NetLobbyState::new("M", "Map", 4, 1, 4, "Host", 0);
        st.add_peer(1, "A").unwrap();
        st.add_peer(2, "B").unwrap();
        st.cycle_kind(3);
        st.peers[0].rating = Some(2100);
        st.peers[1].rating = Some(1500);
        st.peers[2].rating = Some(1000);
        let b = apply_balance(&mut st).unwrap();
        // 2100 + 1000 = 3100 vs 1500 + AI 1500 = 3000.
        assert_eq!(b.gap(), 100);
        assert_eq!(team_rating_sums(&st), vec![(0, 3100, 2), (1, 3000, 2)]);
    }
}
