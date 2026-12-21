//! Phase 1 of `docs/LAUNCHER-PLAN.md`: the match spec and the match result, two versioned TOML
//! files that the launcher and `farust match` (phase 2) exchange.
//!
//! The launcher writes a **spec** (what to play), starts `farust match --spec FILE --result FILE`
//! and reads the **result** (how the match ended). Both are one TOML document in the subset that
//! [`crate::content_pack::parse_toml`] reads. Unknown keys are an error that names the key. A spec
//! whose `protocol` is not this binary's [`PROTOCOL_VERSION`] is refused before anything runs.
//!
//! Spec, format 1:
//!
//! ```toml
//! format = 1
//! protocol = 37
//! role = "host"                      # host | join
//! map = "SCMP_001"
//! seed = 42
//! ticks = 1800                       # headless tick limit (a joiner takes the host's limit)
//! mods = ["farust-content@1.0.0"]    # uid@req; "uid" alone accepts any version
//! mode = "hill"                      # optional: game mode id (`--mode`)
//! victory = "annihilation"           # optional (`--victory`)
//! unit_cap = 0                       # optional (`--unit-cap`)
//! replay = "/path/match.frrep"       # optional; the match runner refuses it until replays are recorded
//! window = false                     # optional: true opens the match window (`--play`); result is `quit`
//!
//! [endpoint]
//! kind = "address"                   # none | address | code
//! address = "127.0.0.1:15000"        # kind = "address": the host binds it, a joiner connects to it
//! # kind = "code": code = "ABCD1234", rendezvous = "host:port" (joiners use the relay, D6)
//!
//! [[army]]                           # one per army; army 0 is the first
//! spot = 1                           # start spot on the map, 1-based (as `--armies`)
//! faction = "uef"
//!
//! [[player]]                         # the human players: armies 0..N, in order
//! name = "Commander"
//! army = 0
//! team = 0                           # optional; defaults to the army number
//! ```
//!
//! Result, format 1:
//!
//! ```toml
//! format = 1
//! protocol = 37
//! status = "finished"                # finished | killed | error | quit
//! final_hash = "35db8f2bd7a6faf2"    # optional: absent when the match never ran
//! ticks = 1800
//! exit_reason = "tick limit reached at tick 1800"
//!
//! [[outcome]]                        # one per army
//! army = 0
//! result = "unfinished"              # victory | defeat | draw | unfinished
//! ```

use std::path::Path;

use crate::content_pack::{TomlTable, TomlValue, parse_toml, toml_quote};
use crate::mod_index::VersionReq;
use crate::net::PROTOCOL_VERSION;

/// Spec file format this build reads and writes.
pub const SPEC_FORMAT: u32 = 1;
/// Result file format this build reads and writes.
pub const RESULT_FORMAT: u32 = 1;
/// Human seats per match (the host refuses other counts).
pub const MIN_PLAYERS: usize = 2;
pub const MAX_PLAYERS: usize = 8;
/// Armies per match (humans plus AI).
pub const MAX_ARMIES: usize = 8;

const SPEC_TOP_KEYS: &[&str] =
    &["format", "protocol", "role", "map", "seed", "ticks", "mods", "mode", "victory", "unit_cap", "replay", "window"];
const ENDPOINT_KEYS: &[&str] = &["kind", "address", "code", "rendezvous"];
const ARMY_KEYS: &[&str] = &["spot", "faction"];
const PLAYER_KEYS: &[&str] = &["name", "army", "team"];
const RESULT_TOP_KEYS: &[&str] = &["format", "protocol", "status", "final_hash", "ticks", "exit_reason"];
const OUTCOME_KEYS: &[&str] = &["army", "result"];

// ---------------------------------------------------------------------------
// Spec
// ---------------------------------------------------------------------------

/// Which side of the match this runner plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Opens the match and waits for the human players.
    Host,
    /// Joins a running host.
    Join,
}

impl Role {
    pub fn key(self) -> &'static str {
        match self {
            Role::Host => "host",
            Role::Join => "join",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "host" => Some(Role::Host),
            "join" => Some(Role::Join),
            _ => None,
        }
    }
}

/// Where the players meet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// No network endpoint. A match runner cannot play without one; the field exists so the
    /// launcher can write a spec before it knows the endpoint.
    None,
    /// Direct TCP: the host binds `ADDR:PORT`, a joiner connects to it.
    Address(String),
    /// Invite code on a rendezvous server. Joiners connect through the relay (D6).
    Code { code: String, rendezvous: String },
}

/// One army: the start spot it takes on the map and its faction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmySpec {
    /// Start spot on the map, 1-based.
    pub spot: u32,
    /// Faction key (`uef`, `cybran`, `aeon`, `seraphim`, …).
    pub faction: String,
}

/// A human player and the army they control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerSpec {
    pub name: String,
    /// Army number, 0-based. Players are armies `0..players.len()`.
    pub army: u32,
    pub team: u32,
}

/// A required mod: `uid@req`. An empty `req` accepts any version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModSpec {
    pub uid: String,
    pub req: String,
}

impl ModSpec {
    /// Parses `uid@req` or a bare `uid`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let (uid, req) = match s.split_once('@') {
            Some((u, r)) => (u, r),
            None => (s, ""),
        };
        let spec = ModSpec { uid: uid.to_string(), req: req.trim().to_string() };
        spec.validate()?;
        Ok(spec)
    }

    fn validate(&self) -> Result<(), String> {
        if !crate::mod_index::valid_uid(&self.uid) {
            return Err(format!("mod uid '{}' is not valid (letters, digits, _ . -; at most 64)", self.uid));
        }
        VersionReq::parse(&self.req).map_err(|e| format!("mod {}: {e}", self.uid))?;
        Ok(())
    }

    /// `uid@req`, or the bare `uid` when any version is accepted.
    pub fn to_spec_string(&self) -> String {
        if self.req.is_empty() { self.uid.clone() } else { format!("{}@{}", self.uid, self.req) }
    }
}

/// One match, as the launcher describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchSpec {
    pub role: Role,
    pub map: String,
    /// Lockstep seed. Must fit an `i64` (TOML integers).
    pub seed: u64,
    /// Headless tick limit.
    pub ticks: u64,
    pub mods: Vec<ModSpec>,
    /// Game mode id (`--mode`), if any.
    pub mode: Option<String>,
    /// Victory condition id (`--victory`), if any.
    pub victory: Option<String>,
    /// Unit cap (`--unit-cap`), if any.
    pub unit_cap: Option<u32>,
    pub endpoint: Endpoint,
    pub armies: Vec<ArmySpec>,
    pub players: Vec<PlayerSpec>,
    /// Where the replay goes, if one is wanted.
    pub replay: Option<String>,
    /// Open the match window (`--play`). The runner then has no tick limit and no final hash:
    /// the player ends the match and the result says `quit`.
    pub window: bool,
}

impl MatchSpec {
    /// Parses and validates a spec. Refuses an unknown key (naming it), a format or protocol this
    /// build does not speak, and any value out of range.
    pub fn parse(text: &str) -> Result<Self, String> {
        let tables = parse_toml(text).map_err(|e| format!("match spec: {e}"))?;
        let (top, endpoint, armies, players) = split_sections(&tables)?;

        let format = req_int(top, "format", "match spec")?;
        if format != i64::from(SPEC_FORMAT) {
            return Err(format!(
                "match spec format {format} is not supported (this farust reads format {SPEC_FORMAT})"
            ));
        }
        let protocol = req_int(top, "protocol", "match spec")?;
        check_protocol(protocol)?;
        check_keys(top, SPEC_TOP_KEYS, "match spec")?;

        let role_s = req_str(top, "role", "match spec")?;
        let role = Role::parse(&role_s).ok_or(format!("match spec: role '{role_s}' must be \"host\" or \"join\""))?;
        let map = req_str(top, "map", "match spec")?;
        let seed = req_u64(top, "seed", "match spec")?;
        let ticks = req_u64(top, "ticks", "match spec")?;
        let mods = match top.get("mods") {
            None => Vec::new(),
            Some(TomlValue::Arr(items)) => items
                .iter()
                .map(|v| match v.as_str() {
                    Some(s) => ModSpec::parse(s),
                    None => Err("match spec: 'mods' must be a list of \"uid@req\" strings".to_string()),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("match spec: 'mods' must be a list of \"uid@req\" strings".into()),
        };
        let mode = opt_str(top, "mode", "match spec")?;
        let victory = opt_str(top, "victory", "match spec")?;
        let unit_cap = match opt_u64(top, "unit_cap", "match spec")? {
            Some(n) => Some(u32::try_from(n).map_err(|_| "match spec: 'unit_cap' is out of range".to_string())?),
            None => None,
        };
        let replay = opt_str(top, "replay", "match spec")?;
        let window = match top.get("window") {
            None => false,
            Some(TomlValue::Bool(b)) => *b,
            Some(_) => return Err("match spec: 'window' must be true or false".into()),
        };

        let endpoint = parse_endpoint(endpoint)?;

        let mut army_specs = Vec::new();
        for t in armies {
            check_keys(t, ARMY_KEYS, "match spec [[army]]")?;
            let spot = req_u64(t, "spot", "match spec [[army]]")?;
            let spot = u32::try_from(spot).map_err(|_| "match spec: army 'spot' is out of range".to_string())?;
            let faction = req_str(t, "faction", "match spec [[army]]")?;
            army_specs.push(ArmySpec { spot, faction });
        }

        let mut player_specs = Vec::new();
        for t in players {
            check_keys(t, PLAYER_KEYS, "match spec [[player]]")?;
            let name = req_str(t, "name", "match spec [[player]]")?;
            let army = req_u64(t, "army", "match spec [[player]]")?;
            let army = u32::try_from(army).map_err(|_| "match spec: player 'army' is out of range".to_string())?;
            let team = match opt_u64(t, "team", "match spec [[player]]")? {
                Some(n) => u32::try_from(n).map_err(|_| "match spec: player 'team' is out of range".to_string())?,
                None => army,
            };
            player_specs.push(PlayerSpec { name, army, team });
        }

        let spec = MatchSpec {
            role,
            map,
            seed,
            ticks,
            mods,
            mode,
            victory,
            unit_cap,
            endpoint,
            armies: army_specs,
            players: player_specs,
            replay,
            window,
        };
        spec.validate()?;
        Ok(spec)
    }

    /// Checks every rule a parsed spec must meet. Called by [`MatchSpec::parse`] and
    /// [`MatchSpec::to_toml`], so a file that is written is one that parses back.
    pub fn validate(&self) -> Result<(), String> {
        if self.map.trim().is_empty() {
            return Err("match spec: 'map' is empty".into());
        }
        if self.seed > i64::MAX as u64 {
            return Err("match spec: 'seed' must fit a 63-bit integer".into());
        }
        if self.ticks == 0 {
            return Err("match spec: 'ticks' must be at least 1".into());
        }
        for m in &self.mods {
            m.validate()?;
        }
        if self.mode.as_deref() == Some("") || self.victory.as_deref() == Some("") {
            return Err("match spec: 'mode' and 'victory' must not be empty when given".into());
        }
        if let Some(r) = &self.replay
            && r.is_empty()
        {
            return Err("match spec: 'replay' must not be empty when given".into());
        }
        match &self.endpoint {
            Endpoint::None => {
                let who = if self.role == Role::Host { "a host" } else { "a joiner" };
                return Err(format!("match spec: {who} needs an endpoint (address or code)"));
            }
            Endpoint::Address(a) => {
                if !a.contains(':') {
                    return Err(format!("match spec: endpoint address '{a}' must be ADDR:PORT"));
                }
            }
            Endpoint::Code { code, rendezvous } => {
                if code.trim().is_empty() || rendezvous.trim().is_empty() {
                    return Err("match spec: endpoint kind 'code' needs 'code' and 'rendezvous'".into());
                }
            }
        }
        if !(MIN_PLAYERS..=MAX_PLAYERS).contains(&self.players.len()) {
            return Err(format!(
                "match spec: {} players; a match needs {MIN_PLAYERS} to {MAX_PLAYERS}",
                self.players.len()
            ));
        }
        if !(self.players.len()..=MAX_ARMIES).contains(&self.armies.len()) {
            return Err(format!(
                "match spec: {} armies; need at least one per player (the players) and at most {MAX_ARMIES}",
                self.armies.len()
            ));
        }
        for (k, p) in self.players.iter().enumerate() {
            if p.name.trim().is_empty() {
                return Err(format!("match spec: player {k} has an empty name"));
            }
            if p.army as usize != k {
                return Err(format!(
                    "match spec: player '{}' is army {} but must be army {k}: players are armies 0..{}, in order",
                    p.name,
                    p.army,
                    self.players.len()
                ));
            }
        }
        for (i, a) in self.armies.iter().enumerate() {
            if a.spot == 0 {
                return Err(format!("match spec: army {i} has spot 0 (spots start at 1)"));
            }
            if a.faction.trim().is_empty() {
                return Err(format!("match spec: army {i} has no faction"));
            }
            if self.armies[..i].iter().any(|b| b.spot == a.spot) {
                return Err(format!("match spec: start spot {} is used by two armies", a.spot));
            }
        }
        Ok(())
    }

    /// The spec as TOML. Refuses a spec that would not parse back. The launcher writes specs
    /// (phase 3); the runner only reads them.
    #[allow(dead_code)]
    pub fn to_toml(&self) -> Result<String, String> {
        self.validate()?;
        let mut o = String::new();
        o.push_str("# Frontier Rift match spec (see src/match_spec.rs)\n");
        o.push_str(&format!("format = {SPEC_FORMAT}\n"));
        o.push_str(&format!("protocol = {PROTOCOL_VERSION}\n"));
        o.push_str(&format!("role = {}\n", toml_quote(self.role.key())));
        o.push_str(&format!("map = {}\n", toml_quote(&self.map)));
        o.push_str(&format!("seed = {}\n", self.seed));
        o.push_str(&format!("ticks = {}\n", self.ticks));
        let mods: Vec<String> = self.mods.iter().map(|m| toml_quote(&m.to_spec_string())).collect();
        o.push_str(&format!("mods = [{}]\n", mods.join(", ")));
        if let Some(m) = &self.mode {
            o.push_str(&format!("mode = {}\n", toml_quote(m)));
        }
        if let Some(v) = &self.victory {
            o.push_str(&format!("victory = {}\n", toml_quote(v)));
        }
        if let Some(c) = self.unit_cap {
            o.push_str(&format!("unit_cap = {c}\n"));
        }
        if let Some(r) = &self.replay {
            o.push_str(&format!("replay = {}\n", toml_quote(r)));
        }
        if self.window {
            o.push_str("window = true\n");
        }
        o.push('\n');
        match &self.endpoint {
            Endpoint::None => o.push_str("[endpoint]\nkind = \"none\"\n"),
            Endpoint::Address(a) => {
                o.push_str(&format!("[endpoint]\nkind = \"address\"\naddress = {}\n", toml_quote(a)));
            }
            Endpoint::Code { code, rendezvous } => {
                o.push_str(&format!(
                    "[endpoint]\nkind = \"code\"\ncode = {}\nrendezvous = {}\n",
                    toml_quote(code),
                    toml_quote(rendezvous)
                ));
            }
        }
        for a in &self.armies {
            o.push_str(&format!("\n[[army]]\nspot = {}\nfaction = {}\n", a.spot, toml_quote(&a.faction)));
        }
        for p in &self.players {
            o.push_str(&format!(
                "\n[[player]]\nname = {}\narmy = {}\nteam = {}\n",
                toml_quote(&p.name),
                p.army,
                p.team
            ));
        }
        Ok(o)
    }

    /// Reads and validates a spec file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("cannot read match spec {}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

fn parse_endpoint(t: Option<&TomlTable>) -> Result<Endpoint, String> {
    let Some(t) = t else { return Ok(Endpoint::None) };
    check_keys(t, ENDPOINT_KEYS, "match spec [endpoint]")?;
    let kind = req_str(t, "kind", "match spec [endpoint]")?;
    let reject = |keys: &[&str]| -> Result<(), String> {
        for k in keys {
            if t.get(k).is_some() {
                return Err(format!("match spec [endpoint]: key '{k}' does not belong to kind = \"{kind}\""));
            }
        }
        Ok(())
    };
    match kind.as_str() {
        "none" => {
            reject(&["address", "code", "rendezvous"])?;
            Ok(Endpoint::None)
        }
        "address" => {
            reject(&["code", "rendezvous"])?;
            Ok(Endpoint::Address(req_str(t, "address", "match spec [endpoint]")?))
        }
        "code" => {
            reject(&["address"])?;
            Ok(Endpoint::Code {
                code: req_str(t, "code", "match spec [endpoint]")?,
                rendezvous: req_str(t, "rendezvous", "match spec [endpoint]")?,
            })
        }
        other => Err(format!("match spec: endpoint kind '{other}' must be none, address or code")),
    }
}

/// The top-level table, `[endpoint]` (if any), the `[[army]]` tables and the `[[player]]` tables.
type Sections<'a> = (&'a TomlTable, Option<&'a TomlTable>, Vec<&'a TomlTable>, Vec<&'a TomlTable>);

/// Splits the parsed tables into the top level, `[endpoint]`, `[[army]]` and `[[player]]`.
/// Any other table is an error that names it.
fn split_sections(tables: &[TomlTable]) -> Result<Sections<'_>, String> {
    let top = tables.first().ok_or("match spec: empty file")?;
    let mut endpoint = None;
    let mut armies = Vec::new();
    let mut players = Vec::new();
    for t in &tables[1..] {
        match (t.header.as_str(), t.array) {
            ("endpoint", false) => endpoint = Some(t),
            ("army", true) => armies.push(t),
            ("player", true) => players.push(t),
            (h, true) => return Err(format!("match spec: unknown table [[{h}]]")),
            (h, false) => return Err(format!("match spec: unknown table [{h}]")),
        }
    }
    if armies.len() < MIN_PLAYERS {
        return Err(format!("match spec: {} [[army]] tables; need at least {MIN_PLAYERS}", armies.len()));
    }
    if players.is_empty() {
        return Err("match spec: no [[player]] table".into());
    }
    Ok((top, endpoint, armies, players))
}

fn check_protocol(protocol: i64) -> Result<(), String> {
    if protocol == i64::from(PROTOCOL_VERSION) {
        return Ok(());
    }
    Err(format!(
        "match spec is for lockstep protocol v{protocol}, but this farust speaks protocol v{PROTOCOL_VERSION}: \
         the launcher and the match runner must come from the same build"
    ))
}

fn check_keys(t: &TomlTable, allowed: &[&str], what: &str) -> Result<(), String> {
    for (k, _) in &t.entries {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("unknown key '{k}' in {what} (allowed: {})", allowed.join(", ")));
        }
    }
    Ok(())
}

fn req_str(t: &TomlTable, key: &str, what: &str) -> Result<String, String> {
    opt_str(t, key, what)?.ok_or_else(|| format!("{what}: missing key '{key}'"))
}

fn opt_str(t: &TomlTable, key: &str, what: &str) -> Result<Option<String>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(v) => {
            v.as_str().map(|s| Some(s.to_string())).ok_or_else(|| format!("{what}: key '{key}' must be a string"))
        }
    }
}

fn req_int(t: &TomlTable, key: &str, what: &str) -> Result<i64, String> {
    match t.get(key) {
        None => Err(format!("{what}: missing key '{key}'")),
        Some(TomlValue::Int(i)) => Ok(*i),
        Some(_) => Err(format!("{what}: key '{key}' must be an integer")),
    }
}

fn req_u64(t: &TomlTable, key: &str, what: &str) -> Result<u64, String> {
    opt_u64(t, key, what)?.ok_or_else(|| format!("{what}: missing key '{key}'"))
}

fn opt_u64(t: &TomlTable, key: &str, what: &str) -> Result<Option<u64>, String> {
    match t.get(key) {
        None => Ok(None),
        Some(TomlValue::Int(i)) if *i >= 0 => Ok(Some(*i as u64)),
        Some(_) => Err(format!("{what}: key '{key}' must be an integer of 0 or more")),
    }
}

// ---------------------------------------------------------------------------
// Result
// ---------------------------------------------------------------------------

/// How a `farust match` run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// The match ran to its end (victory, draw or tick limit).
    Finished,
    /// Written by the launcher when the runner is gone and left no result (a started marker
    /// without a result file). The runner itself never writes this.
    Killed,
    /// The match could not run or stopped with an error; `exit_reason` says why.
    Error,
    /// The player closed the match window before the match ended (spec `window = true`).
    Quit,
}

impl Status {
    pub fn key(self) -> &'static str {
        match self {
            Status::Finished => "finished",
            Status::Killed => "killed",
            Status::Error => "error",
            Status::Quit => "quit",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "finished" => Some(Status::Finished),
            "killed" => Some(Status::Killed),
            "error" => Some(Status::Error),
            "quit" => Some(Status::Quit),
            _ => None,
        }
    }
}

/// One army's result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Victory,
    Defeat,
    Draw,
    /// The match ended without a result for this army (tick limit, error, quit).
    Unfinished,
}

impl Outcome {
    pub fn key(self) -> &'static str {
        match self {
            Outcome::Victory => "victory",
            Outcome::Defeat => "defeat",
            Outcome::Draw => "draw",
            Outcome::Unfinished => "unfinished",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "victory" => Some(Outcome::Victory),
            "defeat" => Some(Outcome::Defeat),
            "draw" => Some(Outcome::Draw),
            "unfinished" => Some(Outcome::Unfinished),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArmyOutcome {
    /// Army number, 0-based.
    pub army: u32,
    pub outcome: Outcome,
}

/// What a match runner reports when it is done (or gave up).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchResult {
    /// Lockstep protocol of the binary that wrote the result.
    pub protocol: u32,
    pub status: Status,
    /// Final state hash; `None` when the match never ran.
    pub final_hash: Option<u64>,
    /// Ticks simulated.
    pub ticks: u64,
    pub outcomes: Vec<ArmyOutcome>,
    pub exit_reason: String,
}

impl MatchResult {
    /// A result for a run that did not get to play: no hash, no outcomes.
    pub fn failed(status: Status, exit_reason: impl Into<String>) -> Self {
        MatchResult {
            protocol: PROTOCOL_VERSION,
            status,
            final_hash: None,
            ticks: 0,
            outcomes: Vec::new(),
            exit_reason: exit_reason.into(),
        }
    }

    /// Parses a result file. The launcher reads results (phase 3); the runner reads its own back.
    pub fn parse(text: &str) -> Result<Self, String> {
        let tables = parse_toml(text).map_err(|e| format!("match result: {e}"))?;
        let top = tables.first().ok_or("match result: empty file")?;
        let mut outcomes = Vec::new();
        for t in &tables[1..] {
            match (t.header.as_str(), t.array) {
                ("outcome", true) => {
                    check_keys(t, OUTCOME_KEYS, "match result [[outcome]]")?;
                    let army = req_u64(t, "army", "match result [[outcome]]")?;
                    let army =
                        u32::try_from(army).map_err(|_| "match result: outcome 'army' is out of range".to_string())?;
                    let r = req_str(t, "result", "match result [[outcome]]")?;
                    let outcome = Outcome::parse(&r)
                        .ok_or(format!("match result: outcome '{r}' must be victory, defeat, draw or unfinished"))?;
                    outcomes.push(ArmyOutcome { army, outcome });
                }
                (h, true) => return Err(format!("match result: unknown table [[{h}]]")),
                (h, false) => return Err(format!("match result: unknown table [{h}]")),
            }
        }

        let format = req_int(top, "format", "match result")?;
        if format != i64::from(RESULT_FORMAT) {
            return Err(format!(
                "match result format {format} is not supported (this farust reads format {RESULT_FORMAT})"
            ));
        }
        check_keys(top, RESULT_TOP_KEYS, "match result")?;
        let protocol = req_u64(top, "protocol", "match result")?;
        let protocol = u32::try_from(protocol).map_err(|_| "match result: 'protocol' is out of range".to_string())?;
        let status_s = req_str(top, "status", "match result")?;
        let status = Status::parse(&status_s)
            .ok_or(format!("match result: status '{status_s}' must be finished, killed, error or quit"))?;
        let final_hash = match opt_str(top, "final_hash", "match result")? {
            None => None,
            Some(h) => Some(
                u64::from_str_radix(&h, 16)
                    .ok()
                    .filter(|_| !h.is_empty() && h.len() <= 16)
                    .ok_or(format!("match result: final_hash '{h}' must be 1 to 16 hex digits"))?,
            ),
        };
        let ticks = req_u64(top, "ticks", "match result")?;
        let exit_reason = req_str(top, "exit_reason", "match result")?;
        Ok(MatchResult { protocol, status, final_hash, ticks, outcomes, exit_reason })
    }

    /// The result as TOML.
    pub fn to_toml(&self) -> String {
        let mut o = String::new();
        o.push_str("# Frontier Rift match result (see src/match_spec.rs)\n");
        o.push_str(&format!("format = {RESULT_FORMAT}\n"));
        o.push_str(&format!("protocol = {}\n", self.protocol));
        o.push_str(&format!("status = {}\n", toml_quote(self.status.key())));
        if let Some(h) = self.final_hash {
            o.push_str(&format!("final_hash = \"{h:016x}\"\n"));
        }
        o.push_str(&format!("ticks = {}\n", self.ticks));
        o.push_str(&format!("exit_reason = {}\n", toml_quote(&self.exit_reason)));
        for a in &self.outcomes {
            o.push_str(&format!("\n[[outcome]]\narmy = {}\nresult = {}\n", a.army, toml_quote(a.outcome.key())));
        }
        o
    }

    /// Reads a result file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("cannot read match result {}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Writes the result next to `path` and renames it into place, so a reader never sees half a
    /// file.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp);
        std::fs::write(&tmp, self.to_toml())
            .map_err(|e| format!("cannot write match result {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, path).map_err(|e| format!("cannot move match result into {}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> MatchSpec {
        MatchSpec {
            role: Role::Host,
            map: "SCMP_001".into(),
            seed: 42,
            ticks: 1800,
            mods: vec![ModSpec::parse("farust-content@1.0.0").unwrap(), ModSpec::parse("some_mod").unwrap()],
            mode: Some("hill".into()),
            victory: Some("annihilation".into()),
            unit_cap: Some(200),
            endpoint: Endpoint::Address("127.0.0.1:15000".into()),
            armies: vec![
                ArmySpec { spot: 1, faction: "uef".into() },
                ArmySpec { spot: 2, faction: "cybran".into() },
                ArmySpec { spot: 3, faction: "aeon".into() },
            ],
            players: vec![
                PlayerSpec { name: "Commander \"A\"".into(), army: 0, team: 0 },
                PlayerSpec { name: "Bob\\Ross".into(), army: 1, team: 1 },
            ],
            replay: None,
            window: true,
        }
    }

    fn sample_result() -> MatchResult {
        MatchResult {
            protocol: PROTOCOL_VERSION,
            status: Status::Finished,
            final_hash: Some(0x35db_8f2b_d7a6_faf2),
            ticks: 1800,
            outcomes: vec![
                ArmyOutcome { army: 0, outcome: Outcome::Victory },
                ArmyOutcome { army: 1, outcome: Outcome::Defeat },
                ArmyOutcome { army: 2, outcome: Outcome::Unfinished },
            ],
            exit_reason: "victory for army 0 at tick 1800 (\"quick\" match)".into(),
        }
    }

    #[test]
    fn match_spec_round_trip() {
        let spec = sample_spec();
        let text = spec.to_toml().unwrap();
        let back = MatchSpec::parse(&text).unwrap();
        assert_eq!(back, spec);
        // Writing the parsed spec again gives the same text.
        assert_eq!(back.to_toml().unwrap(), text);
    }

    #[test]
    fn match_spec_round_trip_code_endpoint_and_defaults() {
        let mut spec = sample_spec();
        spec.role = Role::Join;
        spec.endpoint = Endpoint::Code { code: "ABCD1234".into(), rendezvous: "127.0.0.1:15050".into() };
        spec.mods.clear();
        spec.mode = None;
        spec.victory = None;
        spec.unit_cap = None;
        spec.replay = Some("/tmp/x.frrep".into());
        let back = MatchSpec::parse(&spec.to_toml().unwrap()).unwrap();
        assert_eq!(back, spec);
        // Team defaults to the army number when the file leaves it out.
        let text = &format!(
            "format = 1\nprotocol = {PROTOCOL_VERSION}\nrole = \"host\"\nmap = \"M\"\nseed = 1\nticks = 10\n\
                    [endpoint]\nkind = \"address\"\naddress = \"127.0.0.1:1\"\n\
                    [[army]]\nspot = 1\nfaction = \"uef\"\n[[army]]\nspot = 2\nfaction = \"uef\"\n\
                    [[player]]\nname = \"a\"\narmy = 0\n[[player]]\nname = \"b\"\narmy = 1\nteam = 0\n"
        );
        let s = MatchSpec::parse(text).unwrap();
        assert_eq!(s.players[0].team, 0);
        assert_eq!(s.players[1].team, 0);
        assert!(s.mods.is_empty());
    }

    #[test]
    fn match_result_round_trip() {
        let r = sample_result();
        let text = r.to_toml();
        assert!(text.contains("final_hash = \"35db8f2bd7a6faf2\""));
        assert_eq!(MatchResult::parse(&text).unwrap(), r);
        // A failed run has no hash and no outcomes.
        let f = MatchResult::failed(Status::Error, "install: missing server data");
        let text = f.to_toml();
        assert!(!text.contains("final_hash"));
        assert_eq!(MatchResult::parse(&text).unwrap(), f);
        for s in [Status::Killed, Status::Quit] {
            let r = MatchResult::failed(s, "x");
            assert_eq!(MatchResult::parse(&r.to_toml()).unwrap().status, s);
        }
    }

    #[test]
    fn match_files_round_trip_through_disk() {
        let dir = std::env::temp_dir().join(format!("farust-match-spec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let spec_path = dir.join("spec.toml");
        let result_path = dir.join("result.toml");
        let spec = sample_spec();
        std::fs::write(&spec_path, spec.to_toml().unwrap()).unwrap();
        assert_eq!(MatchSpec::load(&spec_path).unwrap(), spec);
        let r = sample_result();
        r.save(&result_path).unwrap();
        assert!(!dir.join("result.toml.tmp").exists());
        assert_eq!(MatchResult::load(&result_path).unwrap(), r);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn match_spec_unknown_key_is_refused_by_name() {
        let base = sample_spec().to_toml().unwrap();
        let cases = [
            base.replacen("ticks = 1800\n", "ticks = 1800\nticks_per_turn = 3\n", 1),
            base.replacen("kind = \"address\"\n", "kind = \"address\"\nport = 9\n", 1),
            base.replacen("spot = 2\n", "spot = 2\ncolour = \"red\"\n", 1),
            base.replacen("team = 1\n", "team = 1\nsecret = true\n", 1),
        ];
        let names = ["ticks_per_turn", "port", "colour", "secret"];
        for (text, name) in cases.iter().zip(names) {
            let err = MatchSpec::parse(text).unwrap_err();
            assert!(err.contains(&format!("'{name}'")), "{err}");
        }
    }

    #[test]
    fn match_result_unknown_key_is_refused_by_name() {
        let base = sample_result().to_toml();
        let err = MatchResult::parse(&base.replacen("ticks = 1800\n", "ticks = 1800\nwinner = 0\n", 1)).unwrap_err();
        assert!(err.contains("'winner'"), "{err}");
        let err = MatchResult::parse(&base.replacen("result = \"victory\"\n", "result = \"victory\"\nxp = 9\n", 1))
            .unwrap_err();
        assert!(err.contains("'xp'"), "{err}");
    }

    #[test]
    fn match_spec_protocol_mismatch_is_refused() {
        let text = sample_spec().to_toml().unwrap();
        let other = PROTOCOL_VERSION + 1;
        let bad = text.replacen(&format!("protocol = {PROTOCOL_VERSION}\n"), &format!("protocol = {other}\n"), 1);
        let err = MatchSpec::parse(&bad).unwrap_err();
        assert!(err.contains(&format!("v{other}")), "{err}");
        assert!(err.contains(&format!("v{PROTOCOL_VERSION}")), "{err}");
        assert!(err.contains("same build"), "{err}");
    }

    #[test]
    fn match_spec_format_mismatch_is_refused() {
        let text = sample_spec().to_toml().unwrap().replacen("format = 1\n", "format = 2\n", 1);
        let err = MatchSpec::parse(&text).unwrap_err();
        assert!(err.contains("format 2"), "{err}");
    }

    #[test]
    fn match_spec_rejects_bad_players_and_endpoints() {
        let mut spec = sample_spec();
        spec.players[1].army = 2;
        assert!(spec.to_toml().unwrap_err().contains("players are armies 0..2"));
        let mut spec = sample_spec();
        spec.endpoint = Endpoint::None;
        assert!(spec.to_toml().unwrap_err().contains("needs an endpoint"));
        let mut spec = sample_spec();
        spec.armies[2].spot = 1;
        assert!(spec.to_toml().unwrap_err().contains("used by two armies"));
        let mut spec = sample_spec();
        spec.seed = u64::MAX;
        assert!(spec.to_toml().unwrap_err().contains("seed"));
        let text = sample_spec().to_toml().unwrap().replacen("kind = \"address\"", "kind = \"code\"", 1);
        assert!(MatchSpec::parse(&text).unwrap_err().contains("'address' does not belong"));
    }
}
