//! Phase 9 deterministic command-stream replays and checkpoint verification.
//!
//! Compact little-endian binary `.farust-replay` format storing initial setup,
//! every [`Command`] keyed by `(tick, army)`, periodic FNV-1a64 checkpoints,
//! and the final tick hash for bit-exact verification.
//!
//! Versions: v1 (no teams), v2 (+ team per army), v3 (Phase 18: + [`GameOptions`]
//! victory condition and unit cap after the army table), v4 (Phase 24: + enabled mod
//! identities after the options). All four are readable; v1-v3 mean "no mods".
//! v5 (Phase 29) adds the sim rules version, v6 (Phase 48) the mission script, v7 (Phase 96)
//! the recording build's identity (legacy playback, see [`crate::legacy`]), v8 (Phase 103)
//! the share condition after the unit cap, the game mode source after the build, and up to
//! 16 armies. v9 (Phase 104) adds session kind + perspective; v10 (Phase 134) adds the
//! per-army Nemesis setups. All versions are readable; pre-v10 files mean "no Nemesis".

use std::fs;
use std::path::Path;

use crate::mods::ModIdentity;
use crate::skirmish::{
    ArmyId, ArmySetup, Catalog, Command, GameOptions, MapContext, RULES_VERSION, Skirmish, UnitId, VictoryCondition,
};

pub const REPLAY_MAGIC: &[u8; 8] = b"FARPL1\0\0";
pub const REPLAY_VERSION_V1: u32 = 1;
pub const REPLAY_VERSION_V2: u32 = 2;
pub const REPLAY_VERSION_V3: u32 = 3;
pub const REPLAY_VERSION_V4: u32 = 4;
/// Phase 24: header carries the enabled mods' identities (v4).
/// Phase 29: header carries the sim [`RULES_VERSION`] (v5; older files are rules 1).
pub const REPLAY_VERSION_V5: u32 = 5;
/// Phase 48: header carries the mission script text, if any (v6).
pub const REPLAY_VERSION_V6: u32 = 6;
/// Phase 96: header carries the recording build's identity (v7; empty for older files).
pub const REPLAY_VERSION_V7: u32 = 7;
/// Phase 103: share condition + game mode source, up to 16 armies (v8).
/// Phase 103: share condition, game mode source, up to 16 armies.
pub const REPLAY_VERSION_V8: u32 = 8;
/// Phase 104: session kind + perspective army (achievements are recomputed from replays).
pub const REPLAY_VERSION_V9: u32 = 9;
/// Phase 134: per-army Nemesis setup (model snapshot + bandit plan + seed).
/// Phase 197: header carries the economy-rank option after the share condition (v11;
/// older files mean ranks off).
pub const REPLAY_VERSION_V11: u32 = 11;
/// Phase 277: header carries the mass and energy income multipliers after the economy-rank
/// option (v12; older files mean 1 / 1).
pub const REPLAY_VERSION: u32 = 12;
pub const CHECKPOINT_INTERVAL: u64 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayHeader {
    pub map_id: String,
    pub seed: u64,
    pub setups: Vec<ArmySetup>,
    /// Phase 18 game options (defaults when reading v1/v2 files).
    pub options: GameOptions,
    /// Phase 24: mods the match was played with (empty = stock content).
    pub mods: Vec<ModIdentity>,
    /// Phase 29: sim rules generation the match was recorded under.
    pub rules: u32,
    /// Phase 48: mission script the match ran (re-parsed on playback).
    pub mission: Option<String>,
    /// Phase 96: build that recorded it ([`crate::crash::build_id`]; empty before header v7).
    pub build: String,
    /// Phase 103: game mode source with rules (KOTH / survival / mod modes), if any.
    pub mode: Option<String>,
    /// Phase 104: what kind of session recorded it (header v9; `Unknown` before).
    pub session: SessionKind,
    /// Phase 104: the recording player's army (`None` for spectators / headless runs).
    pub perspective: Option<ArmyId>,
    /// Phase 134: Nemesis setups of the match's AI armies (header v10; empty
    /// before). Match setup only — the sim never reads it; it lets a Nemesis
    /// game be reconstructed (predictor + bandit pick) without the local
    /// `<data>/nemesis/` files.
    pub nemesis: Vec<NemesisEntry>,
}

/// Phase 134: one army's Nemesis match setup, recorded in the replay header:
/// the full player-model snapshot blob the predictor started from
/// (`PlayerModel::to_bytes`), the bandit-chosen plan, the bandit seed that
/// produced the pick, and the bandit context key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NemesisEntry {
    pub army: ArmyId,
    pub plan: String,
    pub seed: u64,
    pub context: String,
    pub model: Vec<u8>,
}

/// Phase 104: the session a replay was recorded in (never read by the sim; achievements use it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum SessionKind {
    #[default]
    Unknown,
    Skirmish,
    Multiplayer,
    /// A mission: a campaign operation, the tutorial or a custom mission.
    Campaign,
    Challenge,
}

impl SessionKind {
    pub const ALL: [SessionKind; 5] = [
        SessionKind::Unknown,
        SessionKind::Skirmish,
        SessionKind::Multiplayer,
        SessionKind::Campaign,
        SessionKind::Challenge,
    ];

    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_code(c: u8) -> Option<Self> {
        Self::ALL.get(c as usize).copied()
    }

    pub fn key(self) -> &'static str {
        match self {
            SessionKind::Unknown => "unknown",
            SessionKind::Skirmish => "skirmish",
            SessionKind::Multiplayer => "multiplayer",
            SessionKind::Campaign => "campaign",
            SessionKind::Challenge => "challenge",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == s)
    }

    /// The kind a local (non-network) session running `mission` source is.
    pub fn for_mission(mission: Option<&str>) -> Self {
        match mission {
            None => SessionKind::Skirmish,
            Some(src) => match crate::mission::Mission::parse(src) {
                Ok(m) if m.challenge.is_some() => SessionKind::Challenge,
                _ => SessionKind::Campaign,
            },
        }
    }
}

impl ReplayHeader {
    /// Phase 29: re-simulating under different sim rules would silently diverge.
    pub fn check_rules(&self, what: &str) -> Result<(), String> {
        if self.rules == RULES_VERSION {
            Ok(())
        } else {
            Err(format!(
                "{what} was recorded with sim rules v{} but this build simulates rules v{RULES_VERSION}",
                self.rules
            ))
        }
    }

    /// The tick-0 world this header describes (map, mods and rules checked; options and
    /// mission installed), as [`Replay::verify`] and `farust desync-bisect` re-simulate it.
    pub fn build_world(&self, mut catalog: Catalog, map: &MapContext, what: &str) -> Result<Skirmish, String> {
        if !map.map_id.eq_ignore_ascii_case(&self.map_id) {
            return Err(format!("{what}: map '{}' does not match loaded map '{}'", self.map_id, map.map_id));
        }
        crate::mods::check_match(&self.mods, &catalog.mods, what)?;
        self.check_rules(what)?;
        let use_map_script =
            self.mission.is_none() && self.mode.is_none() && crate::map_script::map_has_custom_script(map);
        if use_map_script {
            crate::map_script::preload_map_unit_types(map, &mut catalog);
        }
        let mut world =
            Skirmish::new(catalog, map.grid.clone(), map.size, map.mass_points.clone(), &self.setups, self.seed)?;
        world.attach_map(map);
        world.set_options(self.options);
        self.apply_mission(&mut world, map)?;
        crate::game_mode::install_source(self.mode.as_deref(), &mut world, Some(map))?;
        if use_map_script {
            crate::map_script::MapScriptRuntime::install_for_world(
                &mut world,
                map,
                &std::collections::BTreeMap::new(),
            )?;
        }
        Ok(world)
    }

    /// Phase 48/49: installs the recorded mission script (if any) into a fresh world.
    pub fn apply_mission(&self, world: &mut Skirmish, map: &MapContext) -> Result<(), String> {
        if let Some(src) = &self.mission {
            crate::mission::Mission::parse(src)?.install(world, map)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayCommand {
    pub tick: u64,
    pub army: ArmyId,
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashCheckpoint {
    pub tick: u64,
    pub hash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    pub header: ReplayHeader,
    pub commands: Vec<ReplayCommand>,
    pub checkpoints: Vec<HashCheckpoint>,
    pub final_tick: u64,
    pub final_hash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub map_id: String,
    pub ticks: u64,
    pub commands: usize,
    pub checkpoints_verified: usize,
    pub final_hash: u64,
}

pub struct ReplayRecorder {
    header: ReplayHeader,
    commands: Vec<ReplayCommand>,
    checkpoints: Vec<HashCheckpoint>,
}

impl ReplayRecorder {
    pub fn new(map_id: &str, seed: u64, setups: Vec<ArmySetup>) -> Self {
        Self {
            header: ReplayHeader {
                map_id: map_id.to_string(),
                seed,
                setups,
                options: GameOptions::default(),
                mods: crate::mods::active_identities(),
                rules: RULES_VERSION,
                mission: None,
                build: crate::crash::build_id(),
                mode: None,
                session: SessionKind::Unknown,
                perspective: None,
                nemesis: Vec::new(),
            },
            commands: Vec::new(),
            checkpoints: Vec::new(),
        }
    }

    /// The header recorded so far (e.g. to build the matching tick-0 world).
    pub fn header(&self) -> &ReplayHeader {
        &self.header
    }

    /// Phase 48: record the mission script the world runs.
    pub fn set_mission(&mut self, mission: Option<String>) {
        self.header.mission = mission;
    }

    /// Phase 18: record the game options the world was created with.
    pub fn set_options(&mut self, options: GameOptions) {
        self.header.options = options;
    }

    /// Phase 103: record the game mode source the world runs.
    pub fn set_mode(&mut self, mode: Option<String>) {
        self.header.mode = mode;
    }

    /// Phase 104: record the session kind and the recording player's army.
    pub fn set_session(&mut self, session: SessionKind, perspective: Option<ArmyId>) {
        self.header.session = session;
        self.header.perspective = perspective;
    }

    /// Phase 134: record the Nemesis setups the match's AIs play with.
    pub fn set_nemesis(&mut self, nemesis: Vec<NemesisEntry>) {
        self.header.nemesis = nemesis;
    }

    /// Phase 103: a recorder for `world` at tick 0 — its armies, mods, options, mission and mode.
    pub fn for_world(map_id: &str, world: &Skirmish) -> Self {
        let mut rec = Self::new(map_id, world.seed(), crate::savegame::setups_of(world));
        rec.header.mods = world.catalog().mods.clone();
        rec.set_options(world.options());
        rec.set_mission(world.mission_source());
        rec.set_mode(world.mode_source());
        rec
    }

    pub fn record(&mut self, tick: u64, army: ArmyId, command: &Command) {
        self.commands.push(ReplayCommand { tick, army, command: command.clone() });
    }

    pub fn maybe_checkpoint(&mut self, tick: u64, hash: u64) {
        if tick > 0 && tick.is_multiple_of(CHECKPOINT_INTERVAL) {
            self.checkpoints.push(HashCheckpoint { tick, hash });
        }
    }

    pub fn finish(self, final_tick: u64, final_hash: u64) -> Replay {
        Replay { header: self.header, commands: self.commands, checkpoints: self.checkpoints, final_tick, final_hash }
    }
}

// ---------------------------------------------------------------------------
// Binary codec (shared with net.rs for lockstep Command serialization)
// ---------------------------------------------------------------------------

pub(crate) fn write_str(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

pub(crate) fn read_str(data: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = read_u32(data, pos)? as usize;
    let end = pos
        .checked_add(len)
        .filter(|&e| e <= data.len())
        .ok_or_else(|| "truncated string in replay/net stream".to_string())?;
    let s = std::str::from_utf8(&data[*pos..end])
        .map_err(|_| "invalid UTF-8 in replay/net stream".to_string())?
        .to_string();
    *pos = end;
    Ok(s)
}

/// Phase 95: largest replay / save / vault index file loaded into memory (a two-hour
/// eight-player match records a few MB).
pub const MAX_RECORD_FILE_BYTES: u64 = 256 * 1024 * 1024;

/// Phase 95: reads a replay-like file, refusing (with a message) files over
/// [`MAX_RECORD_FILE_BYTES`] instead of loading an arbitrarily large file into memory.
pub fn read_record_file(path: &Path) -> Result<Vec<u8>, String> {
    let len = fs::metadata(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?.len();
    if len > MAX_RECORD_FILE_BYTES {
        return Err(format!(
            "{} is {} MiB, more than any replay or save ({} MiB limit) - not a farust file?",
            path.display(),
            len >> 20,
            MAX_RECORD_FILE_BYTES >> 20
        ));
    }
    fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))
}

/// Phase 95: capacity for `n` decoded items of at least `min_item_bytes` encoded bytes each:
/// never more than the rest of `data` can hold, so a corrupt count cannot reserve memory the
/// input does not back.
pub(crate) fn bounded_capacity(n: usize, data: &[u8], pos: usize, min_item_bytes: usize) -> usize {
    n.min(data.len().saturating_sub(pos) / min_item_bytes.max(1))
}

pub(crate) fn read_u8(data: &[u8], pos: &mut usize) -> Result<u8, String> {
    let b = *data.get(*pos).ok_or_else(|| "unexpected EOF (u8)".to_string())?;
    *pos += 1;
    Ok(b)
}

pub(crate) fn read_u32(data: &[u8], pos: &mut usize) -> Result<u32, String> {
    let end = pos.checked_add(4).filter(|&e| e <= data.len()).ok_or_else(|| "unexpected EOF (u32)".to_string())?;
    let v = u32::from_le_bytes(data[*pos..end].try_into().unwrap());
    *pos = end;
    Ok(v)
}

pub(crate) fn read_u64(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let end = pos.checked_add(8).filter(|&e| e <= data.len()).ok_or_else(|| "unexpected EOF (u64)".to_string())?;
    let v = u64::from_le_bytes(data[*pos..end].try_into().unwrap());
    *pos = end;
    Ok(v)
}

pub(crate) fn read_i64(data: &[u8], pos: &mut usize) -> Result<i64, String> {
    let end = pos.checked_add(8).filter(|&e| e <= data.len()).ok_or_else(|| "unexpected EOF (i64)".to_string())?;
    let v = i64::from_le_bytes(data[*pos..end].try_into().unwrap());
    *pos = end;
    Ok(v)
}

fn write_ids(out: &mut Vec<u8>, ids: &[UnitId]) {
    out.extend_from_slice(&(ids.len() as u32).to_le_bytes());
    for &id in ids {
        out.extend_from_slice(&id.to_le_bytes());
    }
}

fn read_ids(data: &[u8], pos: &mut usize) -> Result<Vec<UnitId>, String> {
    let n = read_u32(data, pos)? as usize;
    if *pos + n * 4 > data.len() {
        return Err("unit list truncated".to_string());
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(read_u32(data, pos)?);
    }
    Ok(out)
}

pub(crate) fn encode_command(out: &mut Vec<u8>, cmd: &Command) {
    match cmd {
        Command::Move { units, x, y, queue } => {
            out.push(0);
            write_ids(out, units);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::AttackMove { units, x, y, queue } => {
            out.push(1);
            write_ids(out, units);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Attack { units, target, queue } => {
            out.push(2);
            write_ids(out, units);
            out.extend_from_slice(&target.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Stop { units } => {
            out.push(3);
            write_ids(out, units);
        }
        Command::Build { builder, unit_type, x, y, queue } => {
            out.push(4);
            out.extend_from_slice(&builder.to_le_bytes());
            write_str(out, unit_type);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Produce { factory, unit_type, count } => {
            out.push(5);
            out.extend_from_slice(&factory.to_le_bytes());
            write_str(out, unit_type);
            out.extend_from_slice(&count.to_le_bytes());
        }
        Command::Rally { factory, x, y } => {
            out.push(6);
            out.extend_from_slice(&factory.to_le_bytes());
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        Command::Reclaim { units, x, y, queue } => {
            out.push(7);
            write_ids(out, units);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Repair { units, target, queue } => {
            out.push(8);
            write_ids(out, units);
            out.extend_from_slice(&target.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Assist { units, target, queue } => {
            out.push(9);
            write_ids(out, units);
            out.extend_from_slice(&target.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Overcharge { unit, target } => {
            out.push(10);
            out.extend_from_slice(&unit.to_le_bytes());
            out.extend_from_slice(&target.to_le_bytes());
        }
        Command::Upgrade { unit, target_type } => {
            out.push(11);
            out.extend_from_slice(&unit.to_le_bytes());
            write_str(out, target_type);
        }
        Command::LaunchMissile { unit, x, y } => {
            out.push(12);
            out.extend_from_slice(&unit.to_le_bytes());
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        Command::FormationMove { units, x, y, facing_mrad, spacing, queue } => {
            out.push(13);
            write_ids(out, units);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.extend_from_slice(&facing_mrad.to_le_bytes());
            out.extend_from_slice(&spacing.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Patrol { units, x, y, queue } => {
            out.push(14);
            write_ids(out, units);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::ToggleShield { units, enabled } => {
            out.push(15);
            write_ids(out, units);
            out.push(u8::from(*enabled));
        }
        Command::Load { units, transport, queue } => {
            out.push(16);
            write_ids(out, units);
            out.extend_from_slice(&transport.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Unload { transports, x, y, queue } => {
            out.push(17);
            write_ids(out, transports);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Dock { units, staging, queue } => {
            out.push(21);
            write_ids(out, units);
            out.extend_from_slice(&staging.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::SetAutoRefuel { units, enabled } => {
            out.push(22);
            write_ids(out, units);
            out.push(u8::from(*enabled));
        }
        Command::SetFireState { units, state } => {
            out.push(23);
            write_ids(out, units);
            out.push(state.code());
        }
        Command::AttackGround { units, x, y, queue } => {
            out.push(24);
            write_ids(out, units);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::Guard { units, target, queue } => {
            out.push(25);
            write_ids(out, units);
            out.extend_from_slice(&target.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::SetBuildPaused { units, paused } => {
            out.push(26);
            write_ids(out, units);
            out.push(u8::from(*paused));
        }
        Command::GiveUnits { units, to } => {
            out.push(30);
            write_ids(out, units);
            out.push(*to);
        }
        Command::Ping { kind, x, y } => {
            out.push(29);
            out.push(*kind);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        Command::MoveWaypoint { units, index, x, y } => {
            out.push(27);
            write_ids(out, units);
            out.extend_from_slice(&index.to_le_bytes());
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        Command::Ferry { transports, from, to, queue } => {
            out.push(28);
            write_ids(out, transports);
            for v in [from.0, from.1, to.0, to.1] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.push(u8::from(*queue));
        }
        Command::Mutate { units, branch } => {
            out.push(32);
            write_ids(out, units);
            out.push(*branch);
        }
        Command::Deploy { units, deployed } => {
            out.push(33);
            write_ids(out, units);
            out.push(u8::from(*deployed));
        }
        Command::SwapHardpoint { units, option } => {
            out.push(34);
            write_ids(out, units);
            out.push(*option);
        }
        Command::ScrapUnit { units } => {
            out.push(35);
            write_ids(out, units);
        }
        Command::GateTransit { units, from_gate, to_gate, queue } => {
            out.push(36);
            write_ids(out, units);
            out.extend_from_slice(&from_gate.to_le_bytes());
            out.extend_from_slice(&to_gate.to_le_bytes());
            out.push(u8::from(*queue));
        }
        Command::TetherNode { unit, target } => {
            out.push(37);
            out.extend_from_slice(&unit.to_le_bytes());
            out.extend_from_slice(&target.to_le_bytes());
        }
        Command::Teleport { units, x, y } => {
            out.push(31);
            write_ids(out, units);
            out.extend_from_slice(&x.to_le_bytes());
            out.extend_from_slice(&y.to_le_bytes());
        }
        Command::Enhance { unit, name } => {
            out.push(18);
            out.extend_from_slice(&unit.to_le_bytes());
            write_str(out, name);
        }
        Command::SetRepeat { factories, enabled } => {
            out.push(19);
            write_ids(out, factories);
            out.push(u8::from(*enabled));
        }
        Command::CancelProduce { factory, unit_type, count } => {
            out.push(20);
            out.extend_from_slice(&factory.to_le_bytes());
            write_str(out, unit_type);
            out.extend_from_slice(&count.to_le_bytes());
        }
        // Phase 195 (rules 37): team resource share.
        Command::SetShare { to, resource, pct } => {
            out.extend_from_slice(&[38, *to, *resource, *pct]);
        }
        // Phase 260 (rules 43): one-off gift and ask.
        Command::Gift { to, mass, energy } => {
            out.extend_from_slice(&[39, *to]);
            out.extend_from_slice(&mass.to_le_bytes());
            out.extend_from_slice(&energy.to_le_bytes());
        }
        Command::Ask { resource, amount } => {
            out.extend_from_slice(&[40, *resource]);
            out.extend_from_slice(&amount.to_le_bytes());
        }
        // SEB-56 (Phase 100 leftover): production toggle. Tag allocated; the
        // command is sim-side only so far (no UI/AI issues it, protocol stays
        // v35) — wiring it up is the owner's decision.
        Command::ToggleProduction { units, enabled } => {
            out.push(41);
            write_ids(out, units);
            out.push(u8::from(*enabled));
        }
        // SEB-7 (Phase 31 leftover): capture. Same deal: tag allocated, sim-side
        // only, protocol stays v35 until the owner wires it up.
        Command::Capture { units, target, queue } => {
            out.push(42);
            write_ids(out, units);
            out.extend_from_slice(&target.to_le_bytes());
            out.push(u8::from(*queue));
        }
    }
}

pub(crate) fn decode_command(data: &[u8], pos: &mut usize) -> Result<Command, String> {
    match read_u8(data, pos)? {
        0 => Ok(Command::Move {
            units: read_ids(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        1 => Ok(Command::AttackMove {
            units: read_ids(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        2 => Ok(Command::Attack {
            units: read_ids(data, pos)?,
            target: read_u32(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        3 => Ok(Command::Stop { units: read_ids(data, pos)? }),
        4 => Ok(Command::Build {
            builder: read_u32(data, pos)?,
            unit_type: read_str(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        5 => Ok(Command::Produce {
            factory: read_u32(data, pos)?,
            unit_type: read_str(data, pos)?,
            count: read_u32(data, pos)?,
        }),
        6 => Ok(Command::Rally { factory: read_u32(data, pos)?, x: read_i64(data, pos)?, y: read_i64(data, pos)? }),
        7 => Ok(Command::Reclaim {
            units: read_ids(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        8 => Ok(Command::Repair {
            units: read_ids(data, pos)?,
            target: read_u32(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        9 => Ok(Command::Assist {
            units: read_ids(data, pos)?,
            target: read_u32(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        10 => Ok(Command::Overcharge { unit: read_u32(data, pos)?, target: read_u32(data, pos)? }),
        11 => Ok(Command::Upgrade { unit: read_u32(data, pos)?, target_type: read_str(data, pos)? }),
        12 => {
            Ok(Command::LaunchMissile { unit: read_u32(data, pos)?, x: read_i64(data, pos)?, y: read_i64(data, pos)? })
        }
        13 => Ok(Command::FormationMove {
            units: read_ids(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
            facing_mrad: read_i64(data, pos)?,
            spacing: read_i64(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        14 => Ok(Command::Patrol {
            units: read_ids(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        15 => Ok(Command::ToggleShield { units: read_ids(data, pos)?, enabled: read_u8(data, pos)? != 0 }),
        16 => Ok(Command::Load {
            units: read_ids(data, pos)?,
            transport: read_u32(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        17 => Ok(Command::Unload {
            transports: read_ids(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        21 => Ok(Command::Dock {
            units: read_ids(data, pos)?,
            staging: read_u32(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        22 => Ok(Command::SetAutoRefuel { units: read_ids(data, pos)?, enabled: read_u8(data, pos)? != 0 }),
        23 => {
            let units = read_ids(data, pos)?;
            let code = read_u8(data, pos)?;
            let state =
                crate::skirmish::FireState::from_code(code).ok_or_else(|| format!("unknown fire state {code}"))?;
            Ok(Command::SetFireState { units, state })
        }
        24 => Ok(Command::AttackGround {
            units: read_ids(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        25 => Ok(Command::Guard {
            units: read_ids(data, pos)?,
            target: read_u32(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        26 => Ok(Command::SetBuildPaused { units: read_ids(data, pos)?, paused: read_u8(data, pos)? != 0 }),
        30 => Ok(Command::GiveUnits { units: read_ids(data, pos)?, to: read_u8(data, pos)? }),
        29 => Ok(Command::Ping { kind: read_u8(data, pos)?, x: read_i64(data, pos)?, y: read_i64(data, pos)? }),
        27 => Ok(Command::MoveWaypoint {
            units: read_ids(data, pos)?,
            index: read_u32(data, pos)?,
            x: read_i64(data, pos)?,
            y: read_i64(data, pos)?,
        }),
        28 => {
            let transports = read_ids(data, pos)?;
            let from = (read_i64(data, pos)?, read_i64(data, pos)?);
            let to = (read_i64(data, pos)?, read_i64(data, pos)?);
            Ok(Command::Ferry { transports, from, to, queue: read_u8(data, pos)? != 0 })
        }
        32 => Ok(Command::Mutate { units: read_ids(data, pos)?, branch: read_u8(data, pos)? }),
        33 => Ok(Command::Deploy { units: read_ids(data, pos)?, deployed: read_u8(data, pos)? != 0 }),
        34 => Ok(Command::SwapHardpoint { units: read_ids(data, pos)?, option: read_u8(data, pos)? }),
        35 => Ok(Command::ScrapUnit { units: read_ids(data, pos)? }),
        36 => Ok(Command::GateTransit {
            units: read_ids(data, pos)?,
            from_gate: read_u32(data, pos)?,
            to_gate: read_u32(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        37 => Ok(Command::TetherNode { unit: read_u32(data, pos)?, target: read_u32(data, pos)? }),
        38 => {
            Ok(Command::SetShare { to: read_u8(data, pos)?, resource: read_u8(data, pos)?, pct: read_u8(data, pos)? })
        }
        39 => Ok(Command::Gift { to: read_u8(data, pos)?, mass: read_i64(data, pos)?, energy: read_i64(data, pos)? }),
        40 => Ok(Command::Ask { resource: read_u8(data, pos)?, amount: read_i64(data, pos)? }),
        41 => Ok(Command::ToggleProduction { units: read_ids(data, pos)?, enabled: read_u8(data, pos)? != 0 }),
        42 => Ok(Command::Capture {
            units: read_ids(data, pos)?,
            target: read_u32(data, pos)?,
            queue: read_u8(data, pos)? != 0,
        }),
        31 => Ok(Command::Teleport { units: read_ids(data, pos)?, x: read_i64(data, pos)?, y: read_i64(data, pos)? }),
        18 => Ok(Command::Enhance { unit: read_u32(data, pos)?, name: read_str(data, pos)? }),
        19 => Ok(Command::SetRepeat { factories: read_ids(data, pos)?, enabled: read_u8(data, pos)? != 0 }),
        20 => Ok(Command::CancelProduce {
            factory: read_u32(data, pos)?,
            unit_type: read_str(data, pos)?,
            count: read_u32(data, pos)?,
        }),
        t => Err(format!("unknown command tag {t}")),
    }
}

impl Replay {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.commands.len() * 24 + 128);
        out.extend_from_slice(REPLAY_MAGIC);
        out.extend_from_slice(&REPLAY_VERSION.to_le_bytes());
        write_str(&mut out, &self.header.map_id);
        out.extend_from_slice(&self.header.seed.to_le_bytes());
        out.extend_from_slice(&(self.header.setups.len() as u32).to_le_bytes());
        for s in &self.header.setups {
            write_str(&mut out, &s.name);
            out.extend_from_slice(&(s.faction as u32).to_le_bytes());
            out.extend_from_slice(&s.start.0.to_le_bytes());
            out.extend_from_slice(&s.start.1.to_le_bytes());
            out.push(s.team);
        }
        out.push(self.header.options.victory.code());
        out.extend_from_slice(&self.header.options.unit_cap.to_le_bytes());
        out.push(self.header.options.share.code());
        out.push(self.header.options.eco_ranks as u8);
        out.push(self.header.options.mass_income_mult);
        out.push(self.header.options.energy_income_mult);
        crate::mods::encode_identities(&mut out, &self.header.mods);
        out.extend_from_slice(&self.header.rules.to_le_bytes());
        match &self.header.mission {
            Some(src) => {
                out.push(1);
                write_str(&mut out, src);
            }
            None => out.push(0),
        }
        write_str(&mut out, &self.header.build);
        match &self.header.mode {
            Some(src) => {
                out.push(1);
                write_str(&mut out, src);
            }
            None => out.push(0),
        }
        out.push(self.header.session.code());
        out.push(self.header.perspective.unwrap_or(u8::MAX));
        out.extend_from_slice(&(self.header.nemesis.len() as u32).to_le_bytes());
        for n in &self.header.nemesis {
            out.push(n.army);
            write_str(&mut out, &n.plan);
            out.extend_from_slice(&n.seed.to_le_bytes());
            write_str(&mut out, &n.context);
            out.extend_from_slice(&(n.model.len() as u32).to_le_bytes());
            out.extend_from_slice(&n.model);
        }
        out.extend_from_slice(&(self.commands.len() as u32).to_le_bytes());
        for c in &self.commands {
            out.extend_from_slice(&c.tick.to_le_bytes());
            out.push(c.army);
            encode_command(&mut out, &c.command);
        }
        out.extend_from_slice(&(self.checkpoints.len() as u32).to_le_bytes());
        for cp in &self.checkpoints {
            out.extend_from_slice(&cp.tick.to_le_bytes());
            out.extend_from_slice(&cp.hash.to_le_bytes());
        }
        out.extend_from_slice(&self.final_tick.to_le_bytes());
        out.extend_from_slice(&self.final_hash.to_le_bytes());
        out
    }

    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        if data.len() < 12 || &data[0..8] != REPLAY_MAGIC {
            return Err("invalid replay magic (expected FARPL1)".to_string());
        }
        let mut pos = 8;
        let ver = read_u32(data, &mut pos)?;
        if !(REPLAY_VERSION_V1..=REPLAY_VERSION).contains(&ver) {
            return Err(format!("unsupported replay version {ver}"));
        }
        let map_id = read_str(data, &mut pos)?;
        let seed = read_u64(data, &mut pos)?;
        let n_armies = read_u32(data, &mut pos)? as usize;
        let max_armies = if ver >= REPLAY_VERSION_V8 { crate::skirmish::MAX_ARMIES } else { 8 };
        if !(2..=max_armies).contains(&n_armies) {
            return Err(format!("invalid replay army count {n_armies}"));
        }
        let mut setups = Vec::with_capacity(n_armies);
        for i in 0..n_armies {
            let name = read_str(data, &mut pos)?;
            let faction = read_u32(data, &mut pos)? as usize;
            let sx = read_i64(data, &mut pos)?;
            let sy = read_i64(data, &mut pos)?;
            let team = if ver >= REPLAY_VERSION_V2 { read_u8(data, &mut pos)? } else { i as u8 };
            setups.push(ArmySetup { name, faction, start: (sx, sy), team });
        }
        let options = if ver >= REPLAY_VERSION_V3 {
            let code = read_u8(data, &mut pos)?;
            let victory =
                VictoryCondition::from_code(code).ok_or_else(|| format!("unknown victory condition {code}"))?;
            let unit_cap = read_u32(data, &mut pos)?;
            let share = if ver >= REPLAY_VERSION_V8 {
                let c = read_u8(data, &mut pos)?;
                crate::skirmish::ShareCondition::from_code(c).ok_or_else(|| format!("unknown share condition {c}"))?
            } else {
                crate::skirmish::ShareCondition::default()
            };
            let eco_ranks = if ver >= REPLAY_VERSION_V11 { read_u8(data, &mut pos)? != 0 } else { false };
            let (mass_income_mult, energy_income_mult) = if ver >= REPLAY_VERSION {
                let (m, e) = (read_u8(data, &mut pos)?, read_u8(data, &mut pos)?);
                let range = crate::skirmish::INCOME_MULT_MIN..=crate::skirmish::INCOME_MULT_MAX;
                if !range.contains(&m) || !range.contains(&e) {
                    return Err(format!("replay income multiplier {m}/{e} out of range"));
                }
                (m, e)
            } else {
                (1, 1)
            };
            GameOptions { victory, unit_cap, share, eco_ranks, mass_income_mult, energy_income_mult }
        } else {
            GameOptions::default()
        };
        let mods = if ver >= REPLAY_VERSION_V4 { crate::mods::decode_identities(data, &mut pos)? } else { Vec::new() };
        let rules = if ver >= REPLAY_VERSION_V5 { read_u32(data, &mut pos)? } else { 1 };
        let mission = if ver >= REPLAY_VERSION_V6 && read_u8(data, &mut pos)? != 0 {
            Some(read_str(data, &mut pos)?)
        } else {
            None
        };
        let build = if ver >= REPLAY_VERSION_V7 { read_str(data, &mut pos)? } else { String::new() };
        let mode = if ver >= REPLAY_VERSION_V8 && read_u8(data, &mut pos)? != 0 {
            Some(read_str(data, &mut pos)?)
        } else {
            None
        };
        let (session, perspective) = if ver >= REPLAY_VERSION_V9 {
            let c = read_u8(data, &mut pos)?;
            let session = SessionKind::from_code(c).ok_or_else(|| format!("unknown session kind {c}"))?;
            let p = read_u8(data, &mut pos)?;
            if p != u8::MAX && usize::from(p) >= n_armies {
                return Err(format!("replay perspective army {p} out of range"));
            }
            (session, (p != u8::MAX).then_some(p))
        } else {
            (SessionKind::Unknown, None)
        };
        let nemesis = if ver >= REPLAY_VERSION_V11 {
            let n = read_u32(data, &mut pos)? as usize;
            if n > n_armies {
                return Err(format!("invalid replay nemesis count {n}"));
            }
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                let army = read_u8(data, &mut pos)?;
                if usize::from(army) >= n_armies {
                    return Err(format!("replay nemesis army {army} out of range"));
                }
                let plan = read_str(data, &mut pos)?;
                let seed = read_u64(data, &mut pos)?;
                let context = read_str(data, &mut pos)?;
                let mlen = read_u32(data, &mut pos)? as usize;
                let end = pos
                    .checked_add(mlen)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| "truncated nemesis model in replay".to_string())?;
                let model = data[pos..end].to_vec();
                pos = end;
                out.push(NemesisEntry { army, plan, seed, context, model });
            }
            out
        } else {
            Vec::new()
        };
        let n_cmds = read_u32(data, &mut pos)? as usize;
        let mut commands = Vec::with_capacity(bounded_capacity(n_cmds, data, pos, 14));
        for _ in 0..n_cmds {
            let tick = read_u64(data, &mut pos)?;
            let army = read_u8(data, &mut pos)?;
            let command = decode_command(data, &mut pos)?;
            commands.push(ReplayCommand { tick, army, command });
        }
        let n_cps = read_u32(data, &mut pos)? as usize;
        let mut checkpoints = Vec::with_capacity(bounded_capacity(n_cps, data, pos, 16));
        for _ in 0..n_cps {
            let tick = read_u64(data, &mut pos)?;
            let hash = read_u64(data, &mut pos)?;
            checkpoints.push(HashCheckpoint { tick, hash });
        }
        let final_tick = read_u64(data, &mut pos)?;
        let final_hash = read_u64(data, &mut pos)?;
        Ok(Replay {
            header: ReplayHeader {
                map_id,
                seed,
                setups,
                options,
                mods,
                rules,
                mission,
                build,
                mode,
                session,
                perspective,
                nemesis,
            },
            commands,
            checkpoints,
            final_tick,
            final_hash,
        })
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        fs::write(path, self.to_bytes()).map_err(|e| format!("failed to write {}: {e}", path.display()))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = read_record_file(path)?;
        Self::from_bytes(&bytes)
    }

    /// Reconstructs `Skirmish` purely from header + command stream (NO AI!), steps to
    /// `final_tick`, and validates every hash checkpoint and the final state hash.
    pub fn verify(&self, catalog: Catalog, map: &MapContext) -> Result<VerifyReport, String> {
        self.resimulate(catalog, map, None, &mut |_| {}).map(|(_, r)| r)
    }

    /// Phase 104: [`Replay::verify`] that also hands the world to `observe` at tick 0 and after
    /// every step (read-only — achievements and challenge scores are computed from it) and
    /// returns the final world. `pool` runs the sim multi-threaded (same result by design).
    pub fn resimulate(
        &self,
        catalog: Catalog,
        map: &MapContext,
        pool: Option<std::sync::Arc<crate::jobs::WorkerPool>>,
        observe: &mut dyn FnMut(&Skirmish),
    ) -> Result<(Skirmish, VerifyReport), String> {
        let mut world = self.header.build_world(catalog, map, "this replay")?;
        if pool.is_some() {
            world.set_worker_pool(pool);
        }
        observe(&world);

        let mut cmd_idx = 0usize;
        let mut cp_idx = 0usize;
        while world.tick() < self.final_tick && world.result().is_none() {
            let cur_tick = world.tick();
            while cmd_idx < self.commands.len() && self.commands[cmd_idx].tick == cur_tick {
                let rc = &self.commands[cmd_idx];
                world.issue(rc.army, rc.command.clone());
                cmd_idx += 1;
            }
            world.step();
            observe(&world);
            while cp_idx < self.checkpoints.len() && self.checkpoints[cp_idx].tick == world.tick() {
                let cp = &self.checkpoints[cp_idx];
                let got = world.state_hash();
                if got != cp.hash {
                    return Err(format!(
                        "replay checkpoint desync at tick {}: expected {:016x}, got {:016x}",
                        cp.tick, cp.hash, got
                    ));
                }
                cp_idx += 1;
            }
        }

        let got_final = world.state_hash();
        if world.tick() != self.final_tick || got_final != self.final_hash {
            return Err(format!(
                "replay final mismatch: expected tick={} hash={:016x}, got tick={} hash={:016x}",
                self.final_tick,
                self.final_hash,
                world.tick(),
                got_final
            ));
        }

        let report = VerifyReport {
            map_id: self.header.map_id.clone(),
            ticks: world.tick(),
            commands: self.commands.len(),
            checkpoints_verified: cp_idx,
            final_hash: got_final,
        };
        Ok((world, report))
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn rules_version_round_trips_and_mismatch_is_refused() {
        let setups = (0..2).map(|i| ArmySetup { name: format!("A{i}"), faction: 0, start: (0, 0), team: i }).collect();
        let mut rec = ReplayRecorder::new("SCMP_001", 3, setups);
        rec.header.rules = 1;
        let r =
            Replay { header: rec.header.clone(), commands: vec![], checkpoints: vec![], final_tick: 0, final_hash: 0 };
        let back = Replay::from_bytes(&r.to_bytes()).unwrap();
        assert_eq!(back.header.rules, 1);
        let err = back.header.check_rules("this replay").unwrap_err();
        assert!(err.contains("rules v1") && err.contains(&format!("v{RULES_VERSION}")), "{err}");
        assert!(ReplayRecorder::new("X", 1, vec![]).header.check_rules("x").is_ok());
    }

    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::scmap::{ScMap, WaterInfo};
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_catalog;
    use crate::skirmish_ai::ScriptedAi;

    fn dummy_map_ctx() -> MapContext {
        MapContext {
            map_id: "TEST_MAP".into(),
            map_name: "Test".into(),
            scmap: ScMap {
                version_major: 2,
                version_minor: 60,
                map_width: 256.0,
                map_height: 256.0,
                preview_dds: vec![],
                heightmap_width: 8,
                heightmap_height: 8,
                height_scale: 0.01,
                heightmap: vec![1000; 81],
                terrain_shader: String::new(),
                background_path: String::new(),
                sky_cubemap_path: String::new(),
                cubemaps: vec![],
                lighting: crate::scmap::ScMapLighting::default(),
                water: WaterInfo { has_water: true, elevation: 10.0, elevation_deep: 8.0, elevation_abyss: 2.0 },
                unknown1: 0,
                unknown2: 0,
                unknown3: 0,
                unknown4: 0,
                post_heightmap_byte: 0,
                shader_raw: Vec::new(),
                background_raw: Vec::new(),
                sky_raw: Vec::new(),
                cubemaps_raw: Vec::new(),
                tail_bytes: Vec::new(),
                terrain_textures: None,
            },
            grid: PathGrid::new(64, 64, 4 * SCALE),
            naval_grid: PathGrid::new(64, 64, 4 * SCALE),
            amphib_grid: PathGrid::new(64, 64, 4 * SCALE),
            size: (256 * SCALE, 256 * SCALE),
            starts: vec![("ARMY_1".into(), (50 * SCALE, 50 * SCALE)), ("ARMY_2".into(), (200 * SCALE, 200 * SCALE))],
            mass_points: vec![(40 * SCALE, 40 * SCALE), (210 * SCALE, 210 * SCALE)],
            hydro_points: vec![],
            has_water: false,
            props: Vec::new(),
            markers: Default::default(),
            areas: Default::default(),
            script_info: None,
        }
    }

    #[test]
    fn command_codec_roundtrips_all_variants() {
        let all = [
            Command::Move { units: vec![1, 2], x: 1000, y: 2000, queue: true },
            Command::AttackMove { units: vec![3], x: 3000, y: 4000, queue: false },
            Command::Attack { units: vec![4], target: 99, queue: false },
            Command::Stop { units: vec![5, 6] },
            Command::Build { builder: 1, unit_type: "UEB0101".into(), x: 5000, y: 6000, queue: true },
            Command::Produce { factory: 7, unit_type: "UEL0201".into(), count: 5 },
            Command::Rally { factory: 7, x: 7000, y: 8000 },
            Command::Reclaim { units: vec![8], x: 9000, y: 10000, queue: false },
            Command::Repair { units: vec![8], target: 1, queue: true },
            Command::Assist { units: vec![8], target: 7, queue: false },
            Command::Overcharge { unit: 1, target: 99 },
            Command::Upgrade { unit: 7, target_type: "UEB0201".into() },
            Command::LaunchMissile { unit: 9, x: 12000, y: 13000 },
            Command::FormationMove {
                units: vec![1, 2],
                x: 4000,
                y: 5000,
                facing_mrad: 785,
                spacing: 3000,
                queue: false,
            },
            Command::Patrol { units: vec![3, 4], x: 6000, y: 7000, queue: true },
            Command::ToggleShield { units: vec![10], enabled: true },
            Command::CancelProduce { factory: 7, unit_type: "UEL0201".into(), count: 2 },
            Command::Load { units: vec![1, 2], transport: 3, queue: false },
            Command::Unload { transports: vec![3], x: 100, y: 200, queue: true },
            Command::Enhance { unit: 1, name: "Shield".into() },
            Command::Teleport { units: vec![1, 4], x: 51_000, y: -7 },
            Command::Mutate { units: vec![2, 5], branch: 1 },
            Command::GateTransit { units: vec![4, 8], from_gate: 20, to_gate: 21, queue: true },
            Command::TetherNode { unit: 30, target: 31 },
            Command::Deploy { units: vec![3, 6], deployed: true },
            Command::SwapHardpoint { units: vec![4], option: 2 },
            Command::ScrapUnit { units: vec![9] },
            Command::SetRepeat { factories: vec![7], enabled: true },
            Command::Dock { units: vec![11, 12], staging: 40, queue: true },
            Command::SetAutoRefuel { units: vec![11], enabled: false },
            Command::SetFireState { units: vec![1, 2], state: crate::skirmish::FireState::HoldFire },
            Command::SetFireState { units: vec![3], state: crate::skirmish::FireState::ReturnFire },
            Command::AttackGround { units: vec![4], x: -5, y: 9_000, queue: true },
            Command::Guard { units: vec![5, 6], target: 7, queue: false },
            Command::SetBuildPaused { units: vec![8], paused: true },
            Command::MoveWaypoint { units: vec![1, 9], index: 2, x: 777, y: -3 },
            Command::Ferry { transports: vec![30], from: (1_000, 2_000), to: (-5, 90_000), queue: true },
            Command::Ping { kind: 2, x: 4_000, y: -7 },
            Command::GiveUnits { units: vec![5, 9, 12], to: 3 },
            Command::SetShare { to: 2, resource: 1, pct: 25 },
            Command::SetShare { to: 0, resource: 0, pct: 100 },
            Command::Gift { to: 3, mass: 1_500_000, energy: 0 },
            Command::ToggleProduction { units: vec![11, 12], enabled: false },
            Command::Capture { units: vec![3], target: 7, queue: true },
            Command::Ask { resource: 1, amount: 2_500_000 },
            Command::Ask { resource: 0, amount: 0 },
        ];
        let mut buf = Vec::new();
        for c in &all {
            encode_command(&mut buf, c);
        }
        let mut pos = 0;
        for c in &all {
            let dec = decode_command(&buf, &mut pos).expect("decode command");
            assert_eq!(&dec, c);
        }
        assert_eq!(pos, buf.len());
    }

    /// Phase 277: the income multipliers round-trip through the header; out-of-range values
    /// are refused.
    #[test]
    fn income_multipliers_roundtrip_in_the_replay_header() {
        let setups = (0..2).map(|i| ArmySetup { name: format!("A{i}"), faction: 0, start: (0, 0), team: i }).collect();
        let mut rec = ReplayRecorder::new("SCMP_001", 3, setups);
        rec.header.options.mass_income_mult = 2;
        rec.header.options.energy_income_mult = 4;
        let r =
            Replay { header: rec.header.clone(), commands: vec![], checkpoints: vec![], final_tick: 0, final_hash: 0 };
        let bytes = r.to_bytes();
        let back = Replay::from_bytes(&bytes).unwrap();
        assert_eq!((back.header.options.mass_income_mult, back.header.options.energy_income_mult), (2, 4));
        assert_eq!(back.header, r.header);
        let mut bad = r.clone();
        bad.header.options.mass_income_mult = 5;
        assert!(Replay::from_bytes(&bad.to_bytes()).is_err());
    }

    #[test]
    fn nemesis_header_v10_roundtrips_and_v9_stays_readable() {
        let setups = (0..2).map(|i| ArmySetup { name: format!("A{i}"), faction: 0, start: (0, 0), team: i }).collect();
        let mut rec = ReplayRecorder::new("SCMP_001", 3, setups);
        rec.set_nemesis(vec![NemesisEntry {
            army: 1,
            plan: "raid-heavy".into(),
            seed: 0x1345,
            context: "c0:t1:a2".into(),
            model: b"FARNEM1\nprofile Tester\nend\n".to_vec(),
        }]);
        let r =
            Replay { header: rec.header.clone(), commands: vec![], checkpoints: vec![], final_tick: 0, final_hash: 0 };
        let bytes = r.to_bytes();
        assert_eq!(&bytes[8..12], &REPLAY_VERSION.to_le_bytes(), "new replays are header v10");
        let back = Replay::from_bytes(&bytes).unwrap();
        assert_eq!(back.header.nemesis, r.header.nemesis, "snapshot + plan + seed + context round-trip");

        // The same replay encoded as header v9 (no nemesis section) still parses.
        let mut v9 = Vec::new();
        v9.extend_from_slice(REPLAY_MAGIC);
        v9.extend_from_slice(&REPLAY_VERSION_V9.to_le_bytes());
        write_str(&mut v9, &r.header.map_id);
        v9.extend_from_slice(&r.header.seed.to_le_bytes());
        v9.extend_from_slice(&(r.header.setups.len() as u32).to_le_bytes());
        for s in &r.header.setups {
            write_str(&mut v9, &s.name);
            v9.extend_from_slice(&(s.faction as u32).to_le_bytes());
            v9.extend_from_slice(&s.start.0.to_le_bytes());
            v9.extend_from_slice(&s.start.1.to_le_bytes());
            v9.push(s.team);
        }
        v9.push(r.header.options.victory.code());
        v9.extend_from_slice(&r.header.options.unit_cap.to_le_bytes());
        v9.push(r.header.options.share.code());
        crate::mods::encode_identities(&mut v9, &r.header.mods);
        v9.extend_from_slice(&r.header.rules.to_le_bytes());
        v9.push(0);
        write_str(&mut v9, &r.header.build);
        v9.push(0);
        v9.push(r.header.session.code());
        v9.push(r.header.perspective.unwrap_or(u8::MAX));
        v9.extend_from_slice(&0u32.to_le_bytes());
        v9.extend_from_slice(&0u32.to_le_bytes());
        v9.extend_from_slice(&0u64.to_le_bytes());
        v9.extend_from_slice(&0u64.to_le_bytes());
        let old = Replay::from_bytes(&v9).unwrap();
        assert!(old.header.nemesis.is_empty(), "v9 means no Nemesis setup");
        assert_eq!(old.header.map_id, r.header.map_id);
        assert_eq!(old.header.rules, r.header.rules);
    }

    #[test]
    fn record_save_load_verify_and_detect_corruption() {
        let map = dummy_map_ctx();
        let setups = vec![
            ArmySetup { name: "ARMY_1".into(), faction: 0, start: map.starts[0].1, team: 0 },
            ArmySetup { name: "ARMY_2".into(), faction: 1, start: map.starts[1].1, team: 1 },
        ];
        let mut world =
            Skirmish::new(test_catalog(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, 42).unwrap();
        let mut ais = [ScriptedAi::new(0), ScriptedAi::new(1)];
        let mut rec = ReplayRecorder::new(&map.map_id, 42, setups);

        for _ in 0..950 {
            if world.result().is_some() {
                break;
            }
            for ai in &mut ais {
                for cmd in ai.decide(&world) {
                    rec.record(world.tick(), ai.army, &cmd);
                    world.issue(ai.army, cmd);
                }
            }
            world.step();
            rec.maybe_checkpoint(world.tick(), world.state_hash());
        }
        let replay = rec.finish(world.tick(), world.state_hash());
        let bytes = replay.to_bytes();
        let decoded = Replay::from_bytes(&bytes).expect("decode replay");

        let report = decoded.verify(test_catalog(), &map).expect("verify replay");
        assert_eq!(report.final_hash, replay.final_hash);
        assert!(report.checkpoints_verified >= 3);

        // Corrupt a checkpoint and confirm desync error is raised
        let mut bad = decoded.clone();
        bad.checkpoints[1].hash ^= 0xDEAD_BEEF;
        let err = bad.verify(test_catalog(), &map).expect_err("corrupt checkpoint must fail");
        assert!(err.contains("desync"));
    }
}
