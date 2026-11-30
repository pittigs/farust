//! Phase 84: opt-in player profiles on the rendezvous (rating history and faction stats).
//!
//! A profile exists only for a name whose owner opted in, with the per-install key that
//! the name is bound to (Phase 83 `claim`), either on a queue join or with `ProfileSet`.
//! From then on every *rated* match of that name appends one [`HistoryEntry`] per mode
//! (time, match id, rating before/after, result, team, map, faction, team mates and
//! opponents by name) and bumps the per-mode [`FactionStat`]. Nothing else is recorded:
//! the name is the only identity, no address, no key (only the Phase 83 key hash binding).
//! Opting out deletes the history and faction stats at once; the ladder rating stays (it is
//! public Phase 83 data). `ProfileExport`, authenticated with the key, returns everything
//! the server stores about the name as JSON (binding hash, ratings, profile, the
//! `matches.log` lines that name it).
//!
//! Store: `profiles.farust-profiles` (`FARPF1` text) next to the rating store, rewritten
//! atomically with it.

use super::*;

const PROFILE_FILE: &str = "profiles.farust-profiles";
const PROFILE_MAGIC: &str = "FARPF1";
/// Oldest history entries are dropped beyond this many per player and mode.
pub const MAX_HISTORY_PER_MODE: usize = 1000;
/// Longest faction / map token stored in a profile.
const MAX_TOKEN_LEN: usize = 32;

/// What a queue join or `ProfileSet` does to the name's profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileChoice {
    /// Leave the profile as it is (Phase 83 behaviour).
    #[default]
    Keep,
    /// Start (or keep) recording history and faction stats.
    OptIn,
    /// Stop recording and delete the stored history and faction stats.
    OptOut,
}

impl ProfileChoice {
    pub(super) fn byte(self) -> u8 {
        match self {
            Self::Keep => 0,
            Self::OptIn => 1,
            Self::OptOut => 2,
        }
    }
    pub(super) fn from_byte(b: u8) -> Result<Self, String> {
        match b {
            0 => Ok(Self::Keep),
            1 => Ok(Self::OptIn),
            2 => Ok(Self::OptOut),
            other => Err(format!("unknown profile choice {other}")),
        }
    }
}

/// A player's result in one rated match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GameResult {
    Win,
    Loss,
    Draw,
}

impl GameResult {
    pub fn letter(self) -> char {
        match self {
            Self::Win => 'W',
            Self::Loss => 'L',
            Self::Draw => 'D',
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Win => "win",
            Self::Loss => "loss",
            Self::Draw => "draw",
        }
    }
    fn from_letter(c: &str) -> Option<Self> {
        match c {
            "W" => Some(Self::Win),
            "L" => Some(Self::Loss),
            "D" => Some(Self::Draw),
            _ => None,
        }
    }
    fn byte(self) -> u8 {
        self.letter() as u8
    }
    fn from_byte(b: u8) -> Result<Self, String> {
        Self::from_letter(&(b as char).to_string()).ok_or_else(|| format!("unknown game result {b}"))
    }
}

/// One rated match in a player's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub mode: QueueMode,
    /// Unix seconds (server clock) when the match was rated.
    pub time: u64,
    pub match_id: u64,
    pub result: GameResult,
    pub before: Rating,
    pub after: Rating,
    pub team: u8,
    pub map_id: String,
    /// Faction key the player played (`uef`, `aeon`, ...; `random` / `faction3` when the
    /// reports carried no faction list).
    pub faction: String,
    pub teammates: Vec<String>,
    pub opponents: Vec<String>,
}

/// Games per faction in one mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactionStat {
    pub mode: QueueMode,
    pub faction: String,
    pub games: u32,
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
}

/// A public (opted-in) profile as the server sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    /// Unix seconds of the opt-in.
    pub since: u64,
    /// Current ladder ratings per mode.
    pub ratings: Vec<RatingEntry>,
    pub factions: Vec<FactionStat>,
    /// Oldest first; at most the requested number of entries per mode.
    pub history: Vec<HistoryEntry>,
    /// Stored history entries per mode (before the request's limit).
    pub stored: Vec<(QueueMode, u32)>,
}

impl Profile {
    /// History of `mode`, oldest first.
    pub fn history_of(&self, mode: QueueMode) -> impl Iterator<Item = &HistoryEntry> {
        self.history.iter().filter(move |h| h.mode == mode)
    }
    pub fn rating_of(&self, mode: QueueMode) -> Option<&RatingEntry> {
        self.ratings.iter().find(|r| r.mode == mode)
    }
}

/// Reply to `ProfileSet`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileState {
    pub name: String,
    pub opted_in: bool,
    pub since: u64,
    /// History entries deleted by this request (opt-out).
    pub deleted: u32,
}

// ---------------------------------------------------------------------------
// Codec
// ---------------------------------------------------------------------------

fn write_names(out: &mut Vec<u8>, names: &[String]) {
    out.push(names.len().min(255) as u8);
    for n in names.iter().take(255) {
        write_str(out, n);
    }
}

fn read_names(data: &[u8], pos: &mut usize) -> Result<Vec<String>, String> {
    let n = read_u8(data, pos)? as usize;
    (0..n).map(|_| read_str(data, pos)).collect()
}

pub(super) fn write_profile(out: &mut Vec<u8>, p: &Profile) {
    write_str(out, &p.name);
    out.extend_from_slice(&p.since.to_le_bytes());
    write_u16(out, p.ratings.len().min(u16::MAX as usize) as u16);
    for e in p.ratings.iter().take(u16::MAX as usize) {
        write_entry(out, e);
    }
    write_u16(out, p.factions.len().min(u16::MAX as usize) as u16);
    for f in p.factions.iter().take(u16::MAX as usize) {
        out.push(f.mode.byte());
        write_str(out, &f.faction);
        for v in [f.games, f.wins, f.losses, f.draws] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    write_u16(out, p.history.len().min(u16::MAX as usize) as u16);
    for h in p.history.iter().take(u16::MAX as usize) {
        out.extend([h.mode.byte(), h.result.byte(), h.team]);
        out.extend_from_slice(&h.time.to_le_bytes());
        out.extend_from_slice(&h.match_id.to_le_bytes());
        write_rating(out, h.before);
        write_rating(out, h.after);
        write_str(out, &h.map_id);
        write_str(out, &h.faction);
        write_names(out, &h.teammates);
        write_names(out, &h.opponents);
    }
    out.push(p.stored.len().min(255) as u8);
    for (m, n) in p.stored.iter().take(255) {
        out.push(m.byte());
        out.extend_from_slice(&n.to_le_bytes());
    }
}

pub(super) fn read_profile(data: &[u8], pos: &mut usize) -> Result<Profile, String> {
    let name = read_str(data, pos)?;
    let since = read_u64(data, pos)?;
    let n = read_u16(data, pos)? as usize;
    let ratings = (0..n).map(|_| read_entry(data, pos)).collect::<Result<Vec<_>, _>>()?;
    let n = read_u16(data, pos)? as usize;
    let mut factions = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        factions.push(FactionStat {
            mode: QueueMode::from_byte(read_u8(data, pos)?)?,
            faction: read_str(data, pos)?,
            games: read_u32(data, pos)?,
            wins: read_u32(data, pos)?,
            losses: read_u32(data, pos)?,
            draws: read_u32(data, pos)?,
        });
    }
    let n = read_u16(data, pos)? as usize;
    let mut history = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        let mode = QueueMode::from_byte(read_u8(data, pos)?)?;
        let result = GameResult::from_byte(read_u8(data, pos)?)?;
        let team = read_u8(data, pos)?;
        history.push(HistoryEntry {
            mode,
            result,
            team,
            time: read_u64(data, pos)?,
            match_id: read_u64(data, pos)?,
            before: read_rating(data, pos)?,
            after: read_rating(data, pos)?,
            map_id: read_str(data, pos)?,
            faction: read_str(data, pos)?,
            teammates: read_names(data, pos)?,
            opponents: read_names(data, pos)?,
        });
    }
    let n = read_u8(data, pos)? as usize;
    let mut stored = Vec::with_capacity(n);
    for _ in 0..n {
        stored.push((QueueMode::from_byte(read_u8(data, pos)?)?, read_u32(data, pos)?));
    }
    Ok(Profile { name, since, ratings, factions, history, stored })
}

/// A profile as bytes (the menu's offline cache); [`profile_from_bytes`] reads it back.
pub fn profile_to_bytes(p: &Profile) -> Vec<u8> {
    let mut out = PROFILE_MAGIC.as_bytes().to_vec();
    write_profile(&mut out, p);
    out
}

pub fn profile_from_bytes(data: &[u8]) -> Result<Profile, String> {
    let magic = PROFILE_MAGIC.as_bytes();
    if !data.starts_with(magic) {
        return Err("not a cached farust profile".into());
    }
    let mut pos = magic.len();
    let p = read_profile(data, &mut pos)?;
    if pos != data.len() {
        return Err("trailing bytes in cached profile".into());
    }
    Ok(p)
}

/// A faction / map token as stored: ASCII letters, digits, `_`, `-`, `.`, at most 32
/// characters (anything else becomes `_`), `-` when empty.
pub(super) fn token(s: &str) -> String {
    let t: String = s
        .chars()
        .take(MAX_TOKEN_LEN)
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') { c } else { '_' })
        .collect();
    if t.is_empty() { "-".into() } else { t }
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Counts {
    games: u32,
    wins: u32,
    losses: u32,
    draws: u32,
}

#[derive(Debug, Clone)]
pub(super) struct ProfileData {
    name: String,
    since: u64,
    history: Vec<HistoryEntry>,
    factions: BTreeMap<(QueueMode, String), Counts>,
}

impl ProfileData {
    fn history_len(&self, mode: QueueMode) -> usize {
        self.history.iter().filter(|h| h.mode == mode).count()
    }
}

/// Opted-in profiles by lower-case name.
#[derive(Default)]
pub(super) struct ProfileStore {
    profiles: BTreeMap<String, ProfileData>,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn join_names(names: &[String]) -> String {
    if names.is_empty() { "-".into() } else { names.join(",") }
}

fn split_names(s: &str) -> Vec<String> {
    if s == "-" { Vec::new() } else { s.split(',').map(str::to_string).collect() }
}

impl ProfileStore {
    pub(super) fn load(&mut self, dir: &Path) -> Result<(), String> {
        let path = dir.join(PROFILE_FILE);
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        let mut lines = text.lines();
        if let Some(magic) = lines.next()
            && magic.trim() != PROFILE_MAGIC
        {
            return Err(format!("{} is not a {PROFILE_MAGIC} profile store", path.display()));
        }
        let bad = |l: &str| format!("bad line in {}: {l}", path.display());
        let num = |v: &str, l: &str| v.parse::<i64>().map_err(|_| bad(l));
        for line in lines.filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = line.split_whitespace().collect();
            match f.as_slice() {
                ["p", name, since] if valid_name(name) => {
                    self.profiles.insert(
                        name.to_ascii_lowercase(),
                        ProfileData {
                            name: name.to_string(),
                            since: num(since, line)? as u64,
                            history: Vec::new(),
                            factions: BTreeMap::new(),
                        },
                    );
                }
                ["h", name, mode, time, id, result, bm, bs, am, as_, team, map, faction, mates, opps] => {
                    let p = self.profiles.get_mut(&name.to_ascii_lowercase()).ok_or_else(|| bad(line))?;
                    p.history.push(HistoryEntry {
                        mode: QueueMode::parse(mode).ok_or_else(|| bad(line))?,
                        time: num(time, line)? as u64,
                        match_id: u64::from_str_radix(id, 16).map_err(|_| bad(line))?,
                        result: GameResult::from_letter(result).ok_or_else(|| bad(line))?,
                        before: Rating { mu: num(bm, line)?, sigma: num(bs, line)? },
                        after: Rating { mu: num(am, line)?, sigma: num(as_, line)? },
                        team: num(team, line)?.clamp(0, 255) as u8,
                        map_id: map.to_string(),
                        faction: faction.to_string(),
                        teammates: split_names(mates),
                        opponents: split_names(opps),
                    });
                }
                ["f", name, mode, faction, g, w, l, d] => {
                    let p = self.profiles.get_mut(&name.to_ascii_lowercase()).ok_or_else(|| bad(line))?;
                    let c = |v: &str| num(v, line).map(|n| n.clamp(0, u32::MAX as i64) as u32);
                    p.factions.insert(
                        (QueueMode::parse(mode).ok_or_else(|| bad(line))?, faction.to_string()),
                        Counts { games: c(g)?, wins: c(w)?, losses: c(l)?, draws: c(d)? },
                    );
                }
                _ => return Err(bad(line)),
            }
        }
        Ok(())
    }

    pub(super) fn save(&self, dir: &Path) -> Result<(), String> {
        let mut out = format!("{PROFILE_MAGIC}\n");
        for p in self.profiles.values() {
            out.push_str(&format!("p {} {}\n", p.name, p.since));
            for h in &p.history {
                out.push_str(&format!(
                    "h {} {} {} {:016x} {} {} {} {} {} {} {} {} {} {}\n",
                    p.name,
                    h.mode.label(),
                    h.time,
                    h.match_id,
                    h.result.letter(),
                    h.before.mu,
                    h.before.sigma,
                    h.after.mu,
                    h.after.sigma,
                    h.team,
                    h.map_id,
                    h.faction,
                    join_names(&h.teammates),
                    join_names(&h.opponents)
                ));
            }
            for ((mode, faction), c) in &p.factions {
                out.push_str(&format!(
                    "f {} {} {faction} {} {} {} {}\n",
                    p.name,
                    mode.label(),
                    c.games,
                    c.wins,
                    c.losses,
                    c.draws
                ));
            }
        }
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let path = dir.join(PROFILE_FILE);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, out).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        fs::rename(&tmp, &path).map_err(|e| format!("cannot store {}: {e}", path.display()))
    }

    pub(super) fn opted_in(&self, name: &str) -> bool {
        self.profiles.contains_key(&name.to_ascii_lowercase())
    }

    /// Applies an (already key-authenticated) choice; returns the new state.
    pub(super) fn choose(&mut self, name: &str, choice: ProfileChoice) -> ProfileState {
        let lower = name.to_ascii_lowercase();
        let mut deleted = 0;
        match choice {
            ProfileChoice::Keep => {}
            ProfileChoice::OptIn => {
                let p = self.profiles.entry(lower.clone()).or_insert_with(|| ProfileData {
                    name: name.to_string(),
                    since: now_secs(),
                    history: Vec::new(),
                    factions: BTreeMap::new(),
                });
                p.name = name.to_string();
            }
            ProfileChoice::OptOut => {
                if let Some(p) = self.profiles.remove(&lower) {
                    deleted = p.history.len() as u32;
                }
            }
        }
        let p = self.profiles.get(&lower);
        ProfileState {
            name: name.to_string(),
            opted_in: p.is_some(),
            since: p.map_or(0, |p| p.since),
            deleted,
        }
    }

    /// Records one rated match for `name` if it opted in.
    pub(super) fn record(&mut self, name: &str, entry: HistoryEntry) -> bool {
        let Some(p) = self.profiles.get_mut(&name.to_ascii_lowercase()) else {
            return false;
        };
        let c = p.factions.entry((entry.mode, entry.faction.clone())).or_default();
        c.games += 1;
        match entry.result {
            GameResult::Win => c.wins += 1,
            GameResult::Loss => c.losses += 1,
            GameResult::Draw => c.draws += 1,
        }
        let mode = entry.mode;
        p.history.push(entry);
        while p.history_len(mode) > MAX_HISTORY_PER_MODE {
            let first = p.history.iter().position(|h| h.mode == mode).unwrap();
            p.history.remove(first);
        }
        true
    }

    /// The public profile of `name` (history: the last `limit` entries per mode), or `None`
    /// when the name has not opted in.
    pub(super) fn public(&self, name: &str, ratings: Vec<RatingEntry>, limit: usize) -> Option<Profile> {
        let p = self.profiles.get(&name.to_ascii_lowercase())?;
        let modes = [QueueMode::OneVsOne, QueueMode::TwoVsTwo];
        let mut keep = vec![false; p.history.len()];
        for mode in modes {
            let idx: Vec<usize> = (0..p.history.len()).filter(|&i| p.history[i].mode == mode).collect();
            for &i in idx.iter().skip(idx.len().saturating_sub(limit)) {
                keep[i] = true;
            }
        }
        Some(Profile {
            name: p.name.clone(),
            since: p.since,
            ratings,
            factions: p
                .factions
                .iter()
                .map(|((mode, faction), c)| FactionStat {
                    mode: *mode,
                    faction: faction.clone(),
                    games: c.games,
                    wins: c.wins,
                    losses: c.losses,
                    draws: c.draws,
                })
                .collect(),
            history: p.history.iter().zip(&keep).filter(|(_, k)| **k).map(|(h, _)| h.clone()).collect(),
            stored: modes
                .into_iter()
                .map(|m| (m, p.history_len(m) as u32))
                .filter(|&(_, n)| n > 0)
                .collect(),
        })
    }
}

// ---------------------------------------------------------------------------
// Export (JSON)
// ---------------------------------------------------------------------------

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_names(names: &[String]) -> String {
    format!("[{}]", names.iter().map(|n| json_str(n)).collect::<Vec<_>>().join(", "))
}

fn json_rating(r: Rating) -> String {
    format!(
        "{{\"mu\": {}, \"sigma\": {}, \"mu_points\": {}, \"display\": {}}}",
        r.mu,
        r.sigma,
        r.mu_points(),
        r.display()
    )
}

/// `true` when a `matches.log` line names `name` among its players.
pub(super) fn log_line_names(line: &str, name: &str) -> bool {
    let Some(players) = line.split(" players=").nth(1) else { return false };
    players.split(',').any(|p| p.split(':').next().is_some_and(|n| n.eq_ignore_ascii_case(name)))
}

/// Everything stored about `name`, as JSON.
pub(super) struct ExportInput<'a> {
    pub name: &'a str,
    pub key_hash: Option<u64>,
    pub ratings: &'a [RatingEntry],
    pub profile: Option<&'a ProfileData>,
    pub log_lines: &'a [String],
}

impl ProfileStore {
    pub(super) fn data(&self, name: &str) -> Option<&ProfileData> {
        self.profiles.get(&name.to_ascii_lowercase())
    }
}

pub(super) fn export_json(e: &ExportInput) -> String {
    let mut o = String::from("{\n");
    o.push_str("  \"format\": \"farust-profile-export-1\",\n");
    o.push_str(&format!("  \"name\": {},\n", json_str(e.name)));
    o.push_str(&format!("  \"exported_at\": {},\n", now_secs()));
    o.push_str(&format!(
        "  \"key_binding\": {},\n",
        e.key_hash.map_or("null".to_string(), |h| json_str(&format!("{h:016x}")))
    ));
    let ratings: Vec<String> = e
        .ratings
        .iter()
        .map(|r| {
            format!(
                "    {{\"mode\": {}, \"rating\": {}, \"games\": {}, \"wins\": {}, \"losses\": {}, \"draws\": {}}}",
                json_str(r.mode.label()),
                json_rating(r.rating),
                r.games,
                r.wins,
                r.losses,
                r.draws
            )
        })
        .collect();
    o.push_str(&format!("  \"ratings\": [\n{}\n  ],\n", ratings.join(",\n")));
    match e.profile {
        None => o.push_str("  \"profile\": null,\n"),
        Some(p) => {
            o.push_str("  \"profile\": {\n");
            o.push_str(&format!("    \"opted_in\": true,\n    \"since\": {},\n", p.since));
            let fs: Vec<String> = p
                .factions
                .iter()
                .map(|((m, f), c)| {
                    format!(
                        "      {{\"mode\": {}, \"faction\": {}, \"games\": {}, \"wins\": {}, \"losses\": {}, \"draws\": {}}}",
                        json_str(m.label()),
                        json_str(f),
                        c.games,
                        c.wins,
                        c.losses,
                        c.draws
                    )
                })
                .collect();
            o.push_str(&format!("    \"faction_stats\": [\n{}\n    ],\n", fs.join(",\n")));
            let hs: Vec<String> = p
                .history
                .iter()
                .map(|h| {
                    format!(
                        "      {{\"mode\": {}, \"time\": {}, \"match_id\": \"{:016x}\", \"result\": {}, \"before\": {}, \"after\": {}, \"team\": {}, \"map\": {}, \"faction\": {}, \"teammates\": {}, \"opponents\": {}}}",
                        json_str(h.mode.label()),
                        h.time,
                        h.match_id,
                        json_str(h.result.label()),
                        json_rating(h.before),
                        json_rating(h.after),
                        h.team,
                        json_str(&h.map_id),
                        json_str(&h.faction),
                        json_names(&h.teammates),
                        json_names(&h.opponents)
                    )
                })
                .collect();
            o.push_str(&format!("    \"history\": [\n{}\n    ]\n  }},\n", hs.join(",\n")));
        }
    }
    let logs: Vec<String> = e.log_lines.iter().map(|l| format!("    {}", json_str(l))).collect();
    o.push_str(&format!("  \"match_log\": [\n{}\n  ]\n}}\n", logs.join(",\n")));
    o
}
