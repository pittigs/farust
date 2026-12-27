//! Phase 21 match persistence: auto-recorded replays, save games and fast re-simulating loads.
//!
//! A *save* is a replay of the match so far plus a little session metadata:
//!
//! ```text
//! .farust-save  = "FARSAV1\0" | u32 version | u8 human_army | u8 flags | u32 speed
//!                 | u32 n_ai_events × (u64 tick, u8 army, u8 enabled)
//!                 | v2: u32 n_ai_profiles × (u8 army, str difficulty, str personality)
//!                 | v4: u32 n_ai_strengths × (u8 army, u16 permille)
//!                 | str label
//!                 | u32 replay_len | FARPL1 replay (final_tick = save tick, final_hash = state hash)
//! ```
//!
//! Phase 156: version 2 adds each AI's difficulty and personality (`ai_profiles`); version 1
//! saves load with the mission's own AI roster for mission saves and `normal` otherwise.
//!
//! SEB-93 (version 4): a Nemesis AI resumes with its model. The model snapshot, bandit plan,
//! seed and micro policy already ride in the embedded replay header (`nemesis`); version 4 adds
//! the strength slider (`ai_strengths`, only AIs below 100 %), and loading rebuilds each
//! Nemesis army exactly as the menu set it up (`nemesis::session::equip`). Version 1-3 saves
//! of a Nemesis match resume it as before (header model if present, strength 100 %).
//!
//! The embedded replay goes through the regular `replay.rs` codec, so every [`Command`]
//! variant (including ones added later) round-trips. Loading rebuilds the tick-0 world from
//! the replay header and re-simulates the recorded command stream in time slices
//! ([`LoadJob`], same idea as the replay seek), verifies the state hash and then hands control
//! back to the player. AI opponents are *resumed*, not restarted: every AI that was active in
//! the original match (`ai_events`) runs as a shadow during the re-simulation — its decisions
//! are discarded because the recorded stream is authoritative, but its internal state evolves
//! exactly as it did originally, so the continued match is identical to never having saved.
//!
//! Plain `.farust-replay` files load too (every army was AI from tick 0, e.g. `skirmish
//! --record`); the player takes over army 0 at the replay's final tick.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::play::PlaySession;
use crate::replay::{
    CHECKPOINT_INTERVAL, REPLAY_MAGIC, Replay, ReplayRecorder, read_str, read_u8, read_u32, read_u64, write_str,
};
use crate::skirmish::{ArmyId, ArmySetup, Catalog, Command, MapContext, Skirmish};
use crate::skirmish_ai::{Difficulty, Personality, ScriptedAi};

pub const SAVE_MAGIC: &[u8; 8] = b"FARSAV1\0";
/// v3 (Phase 197): the embedded replay is v11 (economy-rank option in the header);
/// the save header itself is unchanged and v1/v2 saves stay readable.
/// v4 (SEB-93): adds the Nemesis strength per AI after the profiles; v1-v3 saves stay readable.
pub const SAVE_VERSION: u32 = 4;
pub const SAVE_EXT: &str = "farust-save";
pub const REPLAY_EXT: &str = "farust-replay";
pub const QUICKSAVE_FILE: &str = "quicksave.farust-save";

const FLAG_SPECTATE: u8 = 1;
const FLAG_FOG: u8 = 2;
const FLAG_FROM_NET: u8 = 4;

// ---------------------------------------------------------------------------
// Output locations
// ---------------------------------------------------------------------------

/// Directory for `kind` (`saves`, `replays`, `desyncs`): `$FARUST_DATA_DIR/<kind>` if set,
/// else `fa-unpack/<kind>` when `./fa-unpack` exists, else `$XDG_DATA_HOME/farust/<kind>`
/// (`~/.local/share/farust/<kind>`).
pub fn data_dir(kind: &str) -> PathBuf {
    if let Some(d) = std::env::var_os("FARUST_DATA_DIR") {
        return PathBuf::from(d).join(kind);
    }
    // Phase 177: never the checkout's `fa-unpack/` in test builds (the sandboxed data home).
    let local = Path::new("fa-unpack");
    if !cfg!(test) && local.is_dir() {
        return local.join(kind);
    }
    crate::platform::data_home().join("farust").join(kind)
}

/// `--no-record` on the command line, `FARUST_NO_RECORD` in the environment or the Phase 93
/// `record_replays=false` setting disables writing the automatic match replay. Saves still
/// work (they use the in-memory record).
pub fn recording_disabled() -> bool {
    !crate::settings::record_replays()
}

/// UTC wall-clock stamp `YYYYMMDD-HHMMSS` for file names.
pub fn utc_stamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let rem = secs % 86_400;
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rem / 3600, rem / 60 % 60, rem % 60)
}

/// Days since 1970-01-01 → proleptic Gregorian `(year, month, day)`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe as i64 + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn fmt_clock(tick: u64) -> String {
    let s = tick / crate::sim::TICK_HZ;
    format!("{:02}M{:02}S", s / 60, s % 60)
}

/// Setup list of `world` as it goes into replay headers.
pub fn setups_of(world: &Skirmish) -> Vec<ArmySetup> {
    world
        .armies()
        .iter()
        .map(|a| ArmySetup { name: a.name.clone(), faction: a.faction, start: a.start, team: a.team })
        .collect()
}

/// Tick-0 world for a replay header on `map` (the same construction `replay verify` uses).
pub fn origin_world(catalog: Catalog, map: &MapContext, replay: &Replay) -> Result<Skirmish, String> {
    replay.header.build_world(catalog, map, "this save")
}

// ---------------------------------------------------------------------------
// In-memory match record
// ---------------------------------------------------------------------------

/// Every command that entered the simulation (human, AI, network), keyed by the tick it was
/// applied on, plus periodic hash checkpoints and AI-control changes.
#[derive(Debug, Clone, Default)]
pub struct MatchRecorder {
    pub commands: Vec<(u64, ArmyId, Command)>,
    pub checkpoints: Vec<(u64, u64)>,
    /// `(tick, army, enabled)`: initial AIs at tick 0, `F1` toggles, network takeovers.
    pub ai_events: Vec<(u64, ArmyId, bool)>,
    /// Set for networked matches (other humans become AI when the save is loaded).
    pub from_net: bool,
    /// Where the automatic replay is written (fixed on the first write).
    pub replay_path: Option<PathBuf>,
    /// `(tick, commands)` at the last automatic replay write (avoids rewriting unchanged files).
    pub written: Option<(u64, usize)>,
    /// Phase 134: Nemesis setups of the match's AI armies, copied into the replay header.
    pub nemesis: Vec<crate::replay::NemesisEntry>,
}

impl MatchRecorder {
    /// Records everything queued for the next step (`world.pending_view()`, issue order) as
    /// applied on tick `world.tick()`. Returns the per-army command counts.
    pub fn record_pending(&mut self, world: &Skirmish) -> Vec<(ArmyId, u32)> {
        let tick = world.tick();
        let mut counts: Vec<(ArmyId, u32)> = Vec::new();
        for (army, cmd) in world.pending_view() {
            self.commands.push((tick, *army, cmd.clone()));
            bump(&mut counts, *army);
        }
        counts
    }

    /// Hash checkpoint every [`CHECKPOINT_INTERVAL`] ticks (call after each step).
    pub fn after_step(&mut self, world: &Skirmish) {
        let t = world.tick();
        if Self::is_checkpoint_tick(t) && self.checkpoints.last().is_none_or(|c| c.0 < t) {
            self.checkpoints.push((t, world.state_hash()));
        }
    }

    /// Issue #39: ticks [`Self::after_step`] hashes (the sim worker hashes them off the frame
    /// thread and hands the result to [`Self::push_checkpoint`]).
    pub fn is_checkpoint_tick(t: u64) -> bool {
        t > 0 && t.is_multiple_of(CHECKPOINT_INTERVAL)
    }

    /// [`Self::after_step`] with the hash of tick `t` computed elsewhere.
    pub fn push_checkpoint(&mut self, t: u64, hash: u64) {
        if Self::is_checkpoint_tick(t) && self.checkpoints.last().is_none_or(|c| c.0 < t) {
            self.checkpoints.push((t, hash));
        }
    }

    pub fn ai_event(&mut self, tick: u64, army: ArmyId, enabled: bool) {
        self.ai_events.push((tick, army, enabled));
    }

    /// Replay of the match up to the current state of `world` (generic `replay.rs` codec).
    pub fn to_replay(&self, map_id: &str, world: &Skirmish) -> Replay {
        // Phase 103: options, mission and game mode as the world runs them.
        let mut rec = ReplayRecorder::for_world(map_id, world);
        rec.set_nemesis(self.nemesis.clone());
        let now = world.tick();
        for (tick, army, cmd) in self.commands.iter().filter(|c| c.0 < now) {
            rec.record(*tick, *army, cmd);
        }
        for &(tick, hash) in self.checkpoints.iter().filter(|c| c.0 <= now) {
            rec.maybe_checkpoint(tick, hash);
        }
        rec.finish(now, world.state_hash())
    }
}

pub(crate) fn bump(counts: &mut Vec<(ArmyId, u32)>, army: ArmyId) {
    match counts.iter_mut().find(|(a, _)| *a == army) {
        Some((_, n)) => *n += 1,
        None => counts.push((army, 1)),
    }
}

// ---------------------------------------------------------------------------
// Save file
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct SaveGame {
    /// Commands up to the save tick; `final_tick` = save tick, `final_hash` = state hash.
    pub replay: Replay,
    pub human_army: ArmyId,
    pub spectate: bool,
    pub fog_of_war: bool,
    pub from_net: bool,
    pub speed: u32,
    pub ai_events: Vec<(u64, ArmyId, bool)>,
    /// Phase 156: difficulty and personality of each AI army (save v2). Shadows and resumed
    /// AIs are rebuilt with these; armies not listed play `normal` / `balanced`.
    pub ai_profiles: Vec<AiProfile>,
    /// SEB-93 (save v4): the Nemesis strength slider per AI army in permille, only below 1000.
    pub ai_strengths: Vec<(ArmyId, u16)>,
    pub label: String,
}

/// Phase 156: one AI army's profile as saved.
pub type AiProfile = (ArmyId, Difficulty, Personality);

/// Phase 156: the profiles of `ais`, by army.
pub fn ai_profiles(ais: &[ScriptedAi]) -> Vec<AiProfile> {
    let mut v: Vec<AiProfile> = ais.iter().map(|a| (a.army, a.difficulty, a.personality())).collect();
    v.sort_by_key(|p| p.0);
    v
}

/// SEB-93: the strength (permille, below 1000) of each AI that plays below full strength.
pub fn ai_strengths(ais: &[ScriptedAi]) -> Vec<(ArmyId, u16)> {
    let mut v: Vec<(ArmyId, u16)> =
        ais.iter().filter_map(|a| a.strength_permille().map(|s| (a.army, s.clamp(0, 999) as u16))).collect();
    v.sort_by_key(|p| p.0);
    v
}

/// What a resumed AI is rebuilt from: the saved profiles, the replay header's Nemesis entries
/// and the saved strengths.
#[derive(Debug, Clone, Default)]
struct AiRoster {
    profiles: Vec<AiProfile>,
    nemesis: Vec<crate::replay::NemesisEntry>,
    strengths: Vec<(ArmyId, u16)>,
}

impl AiRoster {
    fn of(save: &SaveGame) -> Self {
        Self {
            profiles: save.ai_profiles.clone(),
            nemesis: save.replay.header.nemesis.clone(),
            strengths: save.ai_strengths.clone(),
        }
    }

    /// Phase 156: the AI for `army` with its saved profile (`normal` / `balanced` when unknown).
    /// SEB-93: a Nemesis army is set up as the menu did (model, plan, seed, micro policy and
    /// strength; no entry = the base portfolio), so the resumed game plays the same opponent.
    fn ai(&self, army: ArmyId) -> ScriptedAi {
        match self.profiles.iter().find(|p| p.0 == army) {
            Some(&(_, Difficulty::Nemesis, _)) => {
                let pct = self.strengths.iter().find(|s| s.0 == army).map_or(100, |s| (s.1 / 10).min(100) as u8);
                let entry = self.nemesis.iter().find(|e| e.army == army);
                let setup = entry.and_then(|e| {
                    let model = crate::nemesis::PlayerModel::from_bytes(&e.model).ok()?;
                    Some(crate::nemesis::session::Setup {
                        army,
                        model,
                        plan: e.plan.clone(),
                        seed: e.seed,
                        context: e.context.clone(),
                    })
                });
                let ai = crate::nemesis::session::equip(army, setup.as_ref(), pct);
                match (entry.and_then(|e| crate::nemesis::micro::from_blob(&e.model)), setup) {
                    (Some(row), Some(_)) => ai.with_micro(row.params),
                    _ => ai,
                }
            }
            Some(&(_, d, p)) => ScriptedAi::with_personality(army, d, p),
            None => ScriptedAi::new(army),
        }
    }
}

impl SaveGame {
    pub fn tick(&self) -> u64 {
        self.replay.final_tick
    }

    pub fn hash(&self) -> u64 {
        self.replay.final_hash
    }

    pub fn map_id(&self) -> &str {
        &self.replay.header.map_id
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let rep = self.replay.to_bytes();
        let mut out = Vec::with_capacity(rep.len() + 64 + self.ai_events.len() * 10);
        out.extend_from_slice(SAVE_MAGIC);
        out.extend_from_slice(&SAVE_VERSION.to_le_bytes());
        out.push(self.human_army);
        let mut flags = 0u8;
        if self.spectate {
            flags |= FLAG_SPECTATE;
        }
        if self.fog_of_war {
            flags |= FLAG_FOG;
        }
        if self.from_net {
            flags |= FLAG_FROM_NET;
        }
        out.push(flags);
        out.extend_from_slice(&self.speed.to_le_bytes());
        out.extend_from_slice(&(self.ai_events.len() as u32).to_le_bytes());
        for &(tick, army, on) in &self.ai_events {
            out.extend_from_slice(&tick.to_le_bytes());
            out.push(army);
            out.push(u8::from(on));
        }
        out.extend_from_slice(&(self.ai_profiles.len() as u32).to_le_bytes());
        for &(army, d, p) in &self.ai_profiles {
            out.push(army);
            write_str(&mut out, d.name());
            write_str(&mut out, p.name());
        }
        out.extend_from_slice(&(self.ai_strengths.len() as u32).to_le_bytes());
        for &(army, permille) in &self.ai_strengths {
            out.push(army);
            out.extend_from_slice(&permille.to_le_bytes());
        }
        write_str(&mut out, &self.label);
        out.extend_from_slice(&(rep.len() as u32).to_le_bytes());
        out.extend_from_slice(&rep);
        out
    }

    /// Decodes a `.farust-save`, or wraps a plain `FARPL1` replay as a save at its final tick.
    pub fn from_bytes(data: &[u8]) -> Result<Self, String> {
        if data.len() >= 8 && &data[0..8] == REPLAY_MAGIC {
            let replay = Replay::from_bytes(data)?;
            // `skirmish --record` style: every army was AI from tick 0; take over army 0.
            let ai_events = (0..replay.header.setups.len() as ArmyId).map(|a| (0, a, true)).collect();
            let label = format!("REPLAY {} {}", replay.header.map_id, fmt_clock(replay.final_tick));
            return Ok(Self {
                replay,
                human_army: 0,
                spectate: false,
                fog_of_war: false,
                from_net: false,
                speed: 1,
                ai_events,
                ai_profiles: Vec::new(),
                ai_strengths: Vec::new(),
                label,
            });
        }
        if data.len() < 12 || &data[0..8] != SAVE_MAGIC {
            return Err("not a FARust save (expected FARSAV1 or FARPL1 magic)".to_string());
        }
        let mut pos = 8;
        let ver = read_u32(data, &mut pos)?;
        if !(1..=SAVE_VERSION).contains(&ver) {
            return Err(format!("unsupported save version {ver}"));
        }
        let human_army = read_u8(data, &mut pos)?;
        let flags = read_u8(data, &mut pos)?;
        let speed = read_u32(data, &mut pos)?.clamp(1, 8);
        let n = read_u32(data, &mut pos)? as usize;
        if n > 100_000 {
            return Err(format!("save lists {n} AI events"));
        }
        let mut ai_events = Vec::with_capacity(crate::replay::bounded_capacity(n, data, pos, 10));
        for _ in 0..n {
            let tick = read_u64(data, &mut pos)?;
            let army = read_u8(data, &mut pos)?;
            let on = read_u8(data, &mut pos)? != 0;
            ai_events.push((tick, army, on));
        }
        let mut ai_profiles = Vec::new();
        if ver >= 2 {
            let n = read_u32(data, &mut pos)? as usize;
            if n > 256 {
                return Err(format!("save lists {n} AI profiles"));
            }
            for _ in 0..n {
                let army = read_u8(data, &mut pos)?;
                let d: Difficulty = read_str(data, &mut pos)?.parse()?;
                let p = Personality::parse(&read_str(data, &mut pos)?)?;
                ai_profiles.push((army, d, p));
            }
        }
        let mut ai_strengths = Vec::new();
        if ver >= 4 {
            let n = read_u32(data, &mut pos)? as usize;
            if n > 256 {
                return Err(format!("save lists {n} AI strengths"));
            }
            for _ in 0..n {
                let army = read_u8(data, &mut pos)?;
                let lo = read_u8(data, &mut pos)?;
                let hi = read_u8(data, &mut pos)?;
                ai_strengths.push((army, u16::from_le_bytes([lo, hi]).min(999)));
            }
        }
        let label = read_str(data, &mut pos)?;
        let len = read_u32(data, &mut pos)? as usize;
        let end = pos
            .checked_add(len)
            .filter(|&e| e == data.len())
            .ok_or_else(|| "save replay payload truncated or followed by garbage".to_string())?;
        let replay = Replay::from_bytes(&data[pos..end])?;
        if usize::from(human_army) >= replay.header.setups.len() {
            return Err(format!("save human army {human_army} out of range"));
        }
        Ok(Self {
            replay,
            human_army,
            spectate: flags & FLAG_SPECTATE != 0,
            fog_of_war: flags & FLAG_FOG != 0,
            from_net: flags & FLAG_FROM_NET != 0,
            speed,
            ai_events,
            ai_profiles,
            ai_strengths,
            label,
        })
    }

    /// Replaces `path` only once the new save is complete on disk (#55).
    pub fn write(&self, path: &Path) -> Result<(), String> {
        crate::safe_file::write(path, &self.to_bytes())
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        let bytes = crate::replay::read_record_file(path)?;
        Self::from_bytes(&bytes)
    }

    /// Phase 156: a save without AI profiles (version 1, or a plain replay) of a mission: the
    /// mission's scripted armies (`ai none`) never had an AI, and its AI armies play the
    /// mission's difficulty and personality. Version 1 saves listed every non-human army as AI.
    fn adopt_mission_roster(&mut self, src: &str) -> Result<(), String> {
        let m = crate::mission::Mission::parse(src)?;
        self.ai_profiles = ai_profiles(&crate::mission::ai_armies(&m, None)?);
        let scripted: Vec<ArmyId> =
            m.armies.iter().filter(|d| d.control == crate::mission::Control::None).map(|d| d.index as ArmyId).collect();
        self.ai_events.retain(|e| !scripted.contains(&e.1));
        Ok(())
    }

    /// Builds the (still loading) session: tick-0 `origin` world + a [`LoadJob`] that
    /// re-simulates to the save tick. Pump it with [`PlaySession::pump_load`].
    pub fn into_session(mut self, origin: Skirmish) -> Result<PlaySession, String> {
        if self.ai_profiles.is_empty()
            && let Some(src) = self.replay.header.mission.clone()
        {
            self.adopt_mission_roster(&src)?;
        }
        if origin.tick() != 0 {
            return Err("load origin must be a tick-0 world".to_string());
        }
        if origin.seed() != self.replay.header.seed || origin.armies().len() != self.replay.header.setups.len() {
            return Err("load origin does not match the save header".to_string());
        }
        let mut s = PlaySession::new(origin, self.human_army, self.spectate, self.speed);
        s.ais.clear();
        s.fog_of_war = self.fog_of_war;
        s.selected.clear();
        let mut rec = MatchRecorder {
            commands: self
                .replay
                .commands
                .iter()
                .filter(|c| c.tick < self.replay.final_tick)
                .map(|c| (c.tick, c.army, c.command.clone()))
                .collect(),
            checkpoints: self.replay.checkpoints.iter().map(|c| (c.tick, c.hash)).collect(),
            ai_events: self.ai_events.clone(),
            from_net: self.from_net,
            replay_path: None,
            written: None,
            nemesis: self.replay.header.nemesis.clone(),
        };
        rec.checkpoints.retain(|c| c.0 <= self.replay.final_tick);
        s.status_banner = format!("LOADING {}", self.label);
        s.load = Some(Box::new(LoadJob::new(&self, rec.commands.clone())));
        s.recorder = Some(rec);
        // Phase 104: a loaded game is counted from its replay when it ends.
        s.achievements = None;
        Ok(s)
    }
}

/// One entry of the in-game "Load game" list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveEntry {
    pub path: PathBuf,
    pub label: String,
    pub map_id: String,
    pub tick: u64,
    pub modified: u64,
}

/// Saves in [`data_dir`]`("saves")` for `map_id` (all maps when `None`), newest first.
pub fn list_saves(map_id: Option<&str>, limit: usize) -> Vec<SaveEntry> {
    let dir = data_dir("saves");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out: Vec<SaveEntry> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == SAVE_EXT))
        .filter_map(|path| {
            let modified = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let save = SaveGame::read(&path).ok()?;
            if map_id.is_some_and(|m| !m.eq_ignore_ascii_case(save.map_id())) {
                return None;
            }
            let name = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            Some(SaveEntry {
                label: format!("{} {}", name, fmt_clock(save.tick())),
                map_id: save.map_id().to_string(),
                tick: save.tick(),
                modified,
                path,
            })
        })
        .collect();
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.path.cmp(&b.path)));
    out.truncate(limit);
    out
}

// ---------------------------------------------------------------------------
// Load job (time-sliced deterministic re-simulation)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct LoadJob {
    pub target_tick: u64,
    pub expected_hash: u64,
    commands: Vec<(u64, ArmyId, Command)>,
    cursor: usize,
    ai_events: Vec<(u64, ArmyId, bool)>,
    ai_cursor: usize,
    /// AIs re-living the match (decisions discarded; state resumes after the load).
    pub shadows: Vec<ScriptedAi>,
    pub human_army: ArmyId,
    pub spectate: bool,
    pub from_net: bool,
    pub started: Instant,
    /// Phase 156: the saved AI profiles (shadows and resumed AIs use them).
    roster: AiRoster,
}

/// Outcome of a finished load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadResult {
    pub tick: u64,
    pub hash: u64,
    pub expected_hash: u64,
    pub millis: u64,
}

impl LoadResult {
    pub fn verified(&self) -> bool {
        self.hash == self.expected_hash
    }
}

impl LoadJob {
    fn new(save: &SaveGame, commands: Vec<(u64, ArmyId, Command)>) -> Self {
        let mut ai_events = save.ai_events.clone();
        // Stable by tick: same-tick toggles keep their recorded order.
        ai_events.sort_by_key(|e| e.0);
        Self {
            target_tick: save.tick(),
            expected_hash: save.hash(),
            commands,
            cursor: 0,
            ai_events,
            ai_cursor: 0,
            shadows: Vec::new(),
            human_army: save.human_army,
            spectate: save.spectate,
            from_net: save.from_net,
            started: Instant::now(),
            roster: AiRoster::of(save),
        }
    }

    fn apply_ai_events(&mut self, upto: u64) {
        while let Some(&(tick, army, on)) = self.ai_events.get(self.ai_cursor) {
            if tick > upto {
                break;
            }
            self.ai_cursor += 1;
            if on {
                if !self.shadows.iter().any(|a| a.army == army) {
                    self.shadows.push(self.roster.ai(army));
                    self.shadows.sort_by_key(|a| a.army);
                }
            } else {
                self.shadows.retain(|a| a.army != army);
            }
        }
    }

    pub fn done(&self, world: &Skirmish) -> bool {
        world.tick() >= self.target_tick || world.result().is_some()
    }

    /// One re-simulated tick. Returns the per-army command counts (for the score sampler).
    pub fn step(&mut self, world: &mut Skirmish) -> Vec<(ArmyId, u32)> {
        let t = world.tick();
        self.apply_ai_events(t);
        for ai in &mut self.shadows {
            // State-only: the recorded stream below is authoritative.
            let _ = ai.decide(world);
        }
        while self.cursor < self.commands.len() && self.commands[self.cursor].0 < t {
            self.cursor += 1;
        }
        let mut counts = Vec::new();
        while self.cursor < self.commands.len() && self.commands[self.cursor].0 == t {
            let (_, army, ref cmd) = self.commands[self.cursor];
            world.issue(army, cmd.clone());
            bump(&mut counts, army);
            self.cursor += 1;
        }
        world.step();
        counts
    }

    /// The AI roster to resume with once the world reached the save tick.
    pub fn resumed_ais(&mut self, world: &Skirmish) -> Vec<ScriptedAi> {
        self.apply_ai_events(world.tick());
        let mut ais = std::mem::take(&mut self.shadows);
        if !self.spectate {
            ais.retain(|a| a.army != self.human_army);
        }
        if self.from_net {
            // Other humans of a networked match continue as fresh AI opponents.
            for a in world.armies() {
                if a.id != self.human_army && !a.defeated && !ais.iter().any(|x| x.army == a.id) {
                    ais.push(self.roster.ai(a.id));
                }
            }
        }
        ais.sort_by_key(|a| a.army);
        ais
    }
}

// ---------------------------------------------------------------------------
// PlaySession integration
// ---------------------------------------------------------------------------

/// Player-facing text for an automatic replay that could not be written.
pub(crate) fn replay_not_saved_text(e: &str) -> String {
    crate::loc::tr("ui.play.replay_not_saved", "REPLAY NOT SAVED: {e}").replace("{e}", e)
}

impl PlaySession {
    pub fn loading(&self) -> bool {
        self.load.is_some()
    }

    /// `(current_tick, target_tick)` while a save is being loaded.
    pub fn load_progress(&self) -> Option<(u64, u64)> {
        self.load.as_ref().map(|j| (self.world.tick(), j.target_tick))
    }

    /// Advances a pending load within `budget`; returns `Some(result)` when it finished.
    pub fn pump_load(&mut self, budget: Duration) -> Option<LoadResult> {
        let mut job = self.load.take()?;
        let t0 = Instant::now();
        let mut n = 0u32;
        while !job.done(&self.world) {
            let counts = job.step(&mut self.world);
            self.stats.observe(&self.world, &counts);
            n += 1;
            if n.is_multiple_of(32) && t0.elapsed() >= budget {
                break;
            }
        }
        let _ = self.world.drain_events();
        let _ = self.world.drain_audio_events();
        self.interp.borrow_mut().reset();
        if !job.done(&self.world) {
            self.load = Some(job);
            return None;
        }
        self.ais = job.resumed_ais(&self.world);
        self.selected.clear();
        if !self.spectate
            && let Some(acu) = self.world.commander_of(self.human_army)
        {
            self.selected.push(acu.id);
        }
        let res = LoadResult {
            tick: self.world.tick(),
            hash: self.world.state_hash(),
            expected_hash: job.expected_hash,
            millis: job.started.elapsed().as_millis() as u64,
        };
        self.status_banner = if res.verified() {
            format!("LOADED {} - HASH OK", crate::controls::fmt_ticks(res.tick))
        } else {
            format!("LOADED {} - HASH MISMATCH {:016X}", crate::controls::fmt_ticks(res.tick), res.hash)
        };
        Some(res)
    }

    /// Runs a pending load to completion (headless / snapshot use).
    pub fn finish_load_blocking(&mut self) -> Option<LoadResult> {
        loop {
            self.load.as_ref()?;
            if let Some(r) = self.pump_load(Duration::from_secs(3600)) {
                return Some(r);
            }
        }
    }

    /// Snapshot of the match as a save (commands so far, current tick & hash).
    pub fn build_save(&self, map_id: &str, map_name: &str) -> Result<SaveGame, String> {
        if self.is_replay() {
            return Err("cannot save while watching a replay".to_string());
        }
        if self.loading() {
            return Err("cannot save while a load is in progress".to_string());
        }
        let rec = self.recorder.as_ref().ok_or_else(|| "this session is not recorded".to_string())?;
        Ok(SaveGame {
            replay: rec.to_replay(map_id, &self.world),
            human_army: self.human_army,
            spectate: self.spectate,
            fog_of_war: self.fog_of_war,
            from_net: rec.from_net,
            speed: self.speed,
            ai_events: rec.ai_events.clone(),
            ai_profiles: ai_profiles(&self.ais),
            ai_strengths: ai_strengths(&self.ais),
            label: format!("{} {}", map_name.to_uppercase(), fmt_clock(self.world.tick())),
        })
    }

    /// Writes a save to `path`.
    pub fn save_game(&self, map_id: &str, map_name: &str, path: &Path) -> Result<SaveGame, String> {
        let save = self.build_save(map_id, map_name)?;
        save.write(path)?;
        Ok(save)
    }

    /// Writes (or refreshes) the automatic replay of this match. Returns the path when a
    /// file was written; `None` when recording is off, nothing happened, or it is unchanged.
    pub fn write_auto_replay(&mut self, map_id: &str) -> Result<Option<PathBuf>, String> {
        if !self.auto_record || self.is_replay() || self.loading() || self.world.tick() == 0 {
            return Ok(None);
        }
        let tick = self.world.tick();
        let Some(rec) = self.recorder.as_mut() else {
            return Ok(None);
        };
        if rec.written == Some((tick, rec.commands.len())) {
            return Ok(None);
        }
        let path = rec
            .replay_path
            .get_or_insert_with(|| {
                data_dir("replays").join(format!("{}-{}.{REPLAY_EXT}", utc_stamp(), map_id.to_lowercase()))
            })
            .clone();
        let n = rec.commands.len();
        let replay = self.match_replay(map_id).ok_or("this session is not recorded")?;
        replay.save(&path)?;
        if let Some(rec) = self.recorder.as_mut() {
            rec.written = Some((tick, n));
        }
        Ok(Some(path))
    }

    /// [`Self::write_auto_replay`] for the callers that cannot do anything about an error but
    /// tell the player: in the chat line and the banner, or, when the window is `closing`, on
    /// the console.
    pub fn keep_auto_replay(&mut self, map_id: &str, closing: bool) {
        if let Err(e) = self.write_auto_replay(map_id) {
            let msg = replay_not_saved_text(&e);
            if closing {
                eprintln!("{msg}");
            } else {
                self.status_banner = msg.clone();
                self.chat.system(&msg);
            }
        }
    }

    /// Phase 104: the session kind this match counts as.
    pub fn session_kind(&self) -> crate::replay::SessionKind {
        if self.net.is_some() {
            crate::replay::SessionKind::Multiplayer
        } else {
            crate::replay::SessionKind::for_mission(self.world.mission_source().as_deref())
        }
    }

    /// Phase 104: the match replay so far, with its session kind and the player's army.
    pub fn match_replay(&self, map_id: &str) -> Option<Replay> {
        let rec = self.recorder.as_ref()?;
        let mut replay = rec.to_replay(map_id, &self.world);
        replay.header.session = self.session_kind();
        replay.header.perspective = (!self.spectate).then_some(self.human_army);
        Some(replay)
    }

    /// Phase 137: a match the local player played against the Nemesis level, handed to the
    /// menu's between-match learning step: the replay so far, the player's army and the
    /// result from Nemesis's side (`None` = left unfinished). `None` for replays, spectated
    /// and loaded-in-progress sessions and matches without a Nemesis AI.
    pub fn nemesis_handoff(&self, map_id: &str) -> Option<(Replay, ArmyId, Option<crate::nemesis::bandit::Outcome>)> {
        use crate::nemesis::bandit::Outcome;
        if self.is_replay() || self.loading() || self.spectate || self.world.tick() == 0 {
            return None;
        }
        if !self.ais.iter().any(|a| a.difficulty == Difficulty::Nemesis) {
            return None;
        }
        let rep = self.match_replay(map_id)?;
        let team = |a: ArmyId| self.world.armies().iter().find(|x| x.id == a).map(|x| x.team);
        let outcome = self.world.result().map(|r| match r {
            crate::skirmish::GameResult::Draw => Outcome::Draw,
            crate::skirmish::GameResult::Victory(w) if team(w) == team(self.human_army) => Outcome::Loss,
            crate::skirmish::GameResult::Victory(_) => Outcome::Win,
        });
        Some((rep, self.human_army, outcome))
    }

    /// Phase 104: counts the finished (or abandoned) match once: its facts go into the profile's
    /// achievement ledger (new unlocks become HUD toasts) and a challenge result into the
    /// profile's best medals. Games without a live tracker are evaluated from their replay.
    pub fn finish_achievements(&mut self, map: &crate::skirmish::MapContext) {
        if self.achievements_done || self.is_replay() || self.loading() || self.spectate || self.world.tick() == 0 {
            return;
        }
        self.achievements_done = true;
        let Some(replay) = self.match_replay(&map.map_id) else {
            return;
        };
        let kind = self.session_kind();
        let facts = match self.achievements.as_mut() {
            Some(t) => {
                t.kind = kind;
                Ok(t.finish(&self.world, &map.map_id))
            }
            None => crate::achievements::facts_from_replay(
                &replay,
                self.world.catalog().clone(),
                map,
                Some(self.human_army),
                None,
            ),
        };
        let profile = crate::challenge::current_profile();
        if let Some(ch) = self.challenge.clone() {
            let won = crate::challenge::won(&self.world, self.human_army);
            let score = crate::challenge::score(&self.world, ch.metric(), self.human_army);
            let path = crate::challenge::progress_path(&profile);
            // An unreadable file is never replaced by an empty one (#57): the result screen says why.
            let (mut prog, unreadable) = match crate::challenge::Progress::load_for_update(&path) {
                Ok(p) => (p, None),
                Err(e) => (Default::default(), Some(e)),
            };
            let previous = prog.best(ch.id()).cloned().unwrap_or_default();
            let improved = prog.record(&ch, won, score) && unreadable.is_none();
            let saved = match unreadable {
                Some(e) => Err(e),
                None if cfg!(test) => Ok(()),
                None => prog.save(&path),
            };
            self.challenge_result = Some(crate::challenge::MatchResult {
                id: ch.id().to_string(),
                finished: self.world.result().is_some(),
                won,
                score,
                medal: ch.medal_for(won, score),
                previous,
                improved,
                saved: saved.err(),
            });
        }
        let facts = match facts {
            Ok(f) => f,
            Err(e) => {
                self.chat.system(&format!("ACHIEVEMENTS: GAME NOT COUNTED ({e})").to_uppercase());
                return;
            }
        };
        let defs = crate::achievements::definitions();
        let path = crate::achievements::ledger_path(&profile);
        let mut ledger = match crate::achievements::Ledger::load_for_update(&path) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("achievements: {e}");
                self.chat.system(&format!("ACHIEVEMENTS: GAME NOT COUNTED ({e})").to_uppercase());
                return;
            }
        };
        let new = ledger.record(&crate::achievements::replay_digest(&replay), facts, &defs);
        if !cfg!(test)
            && let Err(e) = ledger.save(&path)
        {
            eprintln!("achievements: {e}");
            self.chat.system(&format!("ACHIEVEMENTS: GAME NOT COUNTED ({e})").to_uppercase());
            return;
        }
        for id in new {
            if let Some(d) = defs.iter().find(|d| d.id == id) {
                self.toasts.push(crate::achievements::Toast::new(d));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::tests::test_world;

    #[test]
    fn civil_dates_and_stamp_shape() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
        assert_eq!(civil_from_days(20_513), (2026, 3, 1));
        let s = utc_stamp();
        assert_eq!(s.len(), 15);
        assert_eq!(&s[8..9], "-");
    }

    fn run(s: &mut PlaySession, upto: u64) {
        while s.world.tick() < upto && s.world.result().is_none() {
            s.step_sim();
        }
    }

    /// Issue #66: an automatic replay that cannot be written is not dropped silently.
    #[test]
    fn a_failed_auto_replay_is_shown() {
        let mut s = PlaySession::new(test_world(4242), 0, true, 1);
        s.auto_record = true;
        run(&mut s, 20);
        let dir = std::env::temp_dir().join(format!("farust-replay-fail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // The parent of the replay's folder is a file, so the write fails on every system.
        let blocker = dir.join("not-a-folder");
        std::fs::write(&blocker, b"x").unwrap();
        s.recorder.as_mut().unwrap().replay_path = Some(blocker.join("sub").join("a.farust-replay"));
        let lines = s.chat.lines.len();
        s.keep_auto_replay("TEST", true);
        assert_eq!(s.chat.lines.len(), lines, "a closing window prints to the console");
        s.keep_auto_replay("TEST", false);
        assert_eq!(s.chat.lines.len(), lines + 1);
        assert!(s.status_banner.contains("REPLAY"), "{}", s.status_banner);
        // The next attempt works and says nothing.
        s.recorder.as_mut().unwrap().replay_path = Some(dir.join("a.farust-replay"));
        s.keep_auto_replay("TEST", false);
        assert_eq!(s.chat.lines.len(), lines + 1);
        assert!(dir.join("a.farust-replay").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Save at a mid-game tick, reload by re-simulation, verify the hash, then continue both
    /// the original and the loaded match: AIs resume with identical state, so hashes stay equal.
    #[test]
    fn save_load_reaches_identical_hash_and_resumes_ais() {
        let mut orig = PlaySession::new(test_world(4242), 0, true, 1);
        run(&mut orig, 420);
        // F1 toggles mid-game are part of the AI log.
        orig.toggle_spectate();
        run(&mut orig, 470);
        orig.toggle_spectate();
        run(&mut orig, 650);
        assert_eq!(orig.world.tick(), 650);
        let save = orig.build_save("TEST", "Test").unwrap();
        assert_eq!(save.tick(), 650);
        assert_eq!(save.hash(), orig.world.state_hash());
        assert!(!save.replay.commands.is_empty());

        let decoded = SaveGame::from_bytes(&save.to_bytes()).unwrap();
        assert_eq!(decoded.replay, save.replay);
        assert_eq!(decoded.ai_events, save.ai_events);
        assert!(decoded.spectate);

        let mut loaded = decoded.into_session(test_world(4242)).unwrap();
        assert!(loaded.loading());
        // Time-sliced like the GUI: tiny budgets still make progress.
        let mut slices = 0;
        let res = loop {
            slices += 1;
            if let Some(r) = loaded.pump_load(Duration::from_micros(1)) {
                break r;
            }
            assert!(loaded.load_progress().is_some_and(|(c, t)| c < t));
        };
        assert!(slices > 1, "load should take several slices");
        assert!(res.verified(), "{res:?}");
        assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
        assert_eq!(loaded.ais, orig.ais, "AI state resumes exactly");
        assert_eq!(loaded.stats.totals.len(), orig.stats.totals.len());
        assert_eq!(loaded.stats.totals[0].mass_collected, orig.stats.totals[0].mass_collected);

        run(&mut orig, 1100);
        run(&mut loaded, 1100);
        assert_eq!(loaded.world.tick(), orig.world.tick());
        assert_eq!(loaded.world.state_hash(), orig.world.state_hash());

        // The re-saved match still verifies as a replay from tick 0.
        let again = loaded.build_save("TEST", "Test").unwrap();
        assert_eq!(again.hash(), orig.world.state_hash());
        assert_eq!(again.replay.commands.len(), orig.build_save("TEST", "Test").unwrap().replay.commands.len());
    }

    /// Phase 195: a save carries team-share settings and totals. Saves are replays, the
    /// `SetShare` commands are in the command stream and the percentages are in the state
    /// hash, so no save-format change is needed: loading re-simulates to the same shares.
    /// Phase 260's gifts and asks are commands too (save format unchanged, v3).
    #[test]
    fn save_load_restores_team_shares() {
        use crate::sim::SCALE;
        use crate::skirmish::team_share::SHARE_ENERGY;
        let setups = [
            ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (80 * SCALE, 50 * SCALE), team: 0 },
            ArmySetup { name: "C".into(), faction: 0, start: (200 * SCALE, 200 * SCALE), team: 1 },
        ];
        let mk = || {
            let mass = vec![(40 * SCALE, 40 * SCALE), (210 * SCALE, 210 * SCALE)];
            let grid = crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE);
            let cat = crate::skirmish::tests::test_catalog();
            Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), mass, &setups, 31).unwrap()
        };
        let mut orig = PlaySession::new(mk(), 0, false, 1);
        run(&mut orig, 30);
        orig.world.issue(0, Command::SetShare { to: 1, resource: SHARE_ENERGY, pct: 35 });
        // Phase 260: an open ask and a one-off gift travel the same way (B's storage is full
        // here, so the gift is rejected in both runs alike; B is an AI and may answer the ask).
        orig.world.issue(0, Command::Ask { resource: 0, amount: 50 * SCALE });
        run(&mut orig, 10);
        orig.world.issue(0, Command::Gift { to: 1, mass: 20 * SCALE, energy: 30 * SCALE });
        run(&mut orig, 190);
        assert_eq!(orig.world.team_shares().pct_of(0, 1, SHARE_ENERGY), 35);
        assert!(orig.world.team_shares().ask_log.iter().any(|c| c.army == 0 && c.resource == 0));
        let save = orig.build_save("TEST", "Test").unwrap();
        assert!(save.replay.commands.iter().any(|c| matches!(c.command, Command::SetShare { pct: 35, .. })));
        assert!(save.replay.commands.iter().any(|c| matches!(c.command, Command::Gift { to: 1, .. })));
        assert!(save.replay.commands.iter().any(|c| matches!(c.command, Command::Ask { resource: 0, .. })));
        let decoded = SaveGame::from_bytes(&save.to_bytes()).unwrap();
        let mut loaded = decoded.into_session(mk()).unwrap();
        let res = loop {
            if let Some(r) = loaded.pump_load(Duration::from_millis(50)) {
                break r;
            }
        };
        assert!(res.verified(), "{res:?}");
        assert_eq!(loaded.world.team_shares(), orig.world.team_shares());
        assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
    }

    #[test]
    fn plain_replay_loads_and_hands_army_zero_to_the_player() {
        let mut orig = PlaySession::new(test_world(77), 0, true, 1);
        run(&mut orig, 300);
        let rep = orig.recorder.as_ref().unwrap().to_replay("TEST", &orig.world);
        let save = SaveGame::from_bytes(&rep.to_bytes()).unwrap();
        assert_eq!(save.tick(), 300);
        let mut s = save.into_session(test_world(77)).unwrap();
        let res = s.finish_load_blocking().unwrap();
        assert!(res.verified());
        assert!(!s.spectate);
        assert_eq!(s.ais.iter().map(|a| a.army).collect::<Vec<_>>(), vec![1]);
        assert_eq!(s.ais[0], orig.ais[1]);
    }

    /// Phase 156: the save carries each AI's difficulty and personality; the loaded match
    /// resumes the same AIs (the lobby's `hard`, not `normal`) and plays on identically.
    #[test]
    fn save_load_keeps_ai_difficulty_and_personality() {
        use crate::skirmish_ai::{Difficulty, Personality};
        let mut orig = PlaySession::new(test_world(4243), 0, false, 1);
        orig.set_ais(vec![ScriptedAi::with_personality(1, Difficulty::Hard, Personality::Rush)]);
        run(&mut orig, 500);
        let save = orig.build_save("TEST", "Test").unwrap();
        assert_eq!(save.ai_profiles, vec![(1, Difficulty::Hard, Personality::Rush)]);
        let decoded = SaveGame::from_bytes(&save.to_bytes()).unwrap();
        assert_eq!(decoded.ai_profiles, save.ai_profiles);
        let mut loaded = decoded.into_session(test_world(4243)).unwrap();
        assert!(loaded.finish_load_blocking().unwrap().verified());
        assert_eq!(loaded.ais, orig.ais, "same AI, same state");
        run(&mut orig, 900);
        run(&mut loaded, 900);
        assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
    }

    /// SEB-39 (Phase 82 leftover "saves resume as normal"): an adaptive AI is saved as
    /// `adaptive` and its controller is rebuilt by the load's re-simulation — the loaded
    /// match resumes at the level the AI had reached (not at `normal`'s fixed profile, not at
    /// the start level) and both runs keep adapting identically.
    #[test]
    fn save_load_resumes_the_adaptive_ai_where_it_was() {
        use crate::skirmish_ai::{Difficulty, Personality};
        let mut orig = PlaySession::new(test_world(4245), 0, false, 1);
        orig.set_ais(vec![ScriptedAi::with_difficulty(1, Difficulty::Adaptive)]);
        run(&mut orig, 1800);
        let before = orig.ais[0].adaptive_status().expect("adaptive controller");
        let evals = orig.ais[0].adaptive_history().len();
        assert!(evals >= 5, "several evaluations before the save");
        let save = orig.build_save("TEST", "Test").unwrap();
        assert_eq!(save.ai_profiles, vec![(1, Difficulty::Adaptive, Personality::Balanced)]);
        let decoded = SaveGame::from_bytes(&save.to_bytes()).unwrap();
        let mut loaded = decoded.into_session(test_world(4245)).unwrap();
        assert!(loaded.finish_load_blocking().unwrap().verified());
        assert_eq!(loaded.ais, orig.ais, "same adaptive AI, same controller state");
        assert_eq!(loaded.ais[0].adaptive_status(), Some(before));
        assert_eq!(loaded.ais[0].adaptive_history(), orig.ais[0].adaptive_history());
        run(&mut orig, 2700);
        run(&mut loaded, 2700);
        assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
        assert_eq!(loaded.ais[0].adaptive_status(), orig.ais[0].adaptive_status());
        assert!(loaded.ais[0].adaptive_history().len() > evals, "the loaded AI keeps adapting");
    }

    /// SEB-93: a Nemesis match resumes from its save with the same opponent: the model, the
    /// plan, the seed and the strength slider survive the round trip (file bytes included),
    /// the reloaded AI equals the original and both play on to the same hash.
    fn nemesis_save_round_trip(strength: u8, with_model: bool) {
        use crate::nemesis::session::{Setup, entries, equip};
        use crate::skirmish_ai::Difficulty;
        let facts: Vec<_> = (0..3).map(|i| crate::nemesis::tests::fake_facts(&format!("g{i}"), &["a", "b"])).collect();
        let model = crate::nemesis::build_model("tester", &facts);
        let plan = crate::skirmish_ai::strategy_names()[0].to_string();
        let setup = with_model.then(|| Setup { army: 1, model, plan, seed: 77, context: "ctx".into() });
        let mut orig = PlaySession::new(test_world(4247), 0, false, 1);
        orig.set_ais(vec![equip(1, setup.as_ref(), strength)]);
        if let (Some(rec), Some(s)) = (orig.recorder.as_mut(), &setup) {
            rec.nemesis = entries(std::slice::from_ref(s));
        }
        run(&mut orig, 500);
        let save = orig.build_save("TEST", "Test").unwrap();
        assert_eq!(save.ai_profiles[0].1, Difficulty::Nemesis);
        assert_eq!(save.replay.header.nemesis.len(), usize::from(with_model));
        let decoded = SaveGame::from_bytes(&save.to_bytes()).unwrap();
        assert_eq!(decoded.ai_strengths, save.ai_strengths);
        assert_eq!(decoded.ai_strengths.len(), usize::from(strength < 100));
        assert_eq!(decoded.replay.header.nemesis, save.replay.header.nemesis);
        let mut loaded = decoded.into_session(test_world(4247)).unwrap();
        assert!(loaded.finish_load_blocking().unwrap().verified());
        assert_eq!(loaded.ais, orig.ais, "same Nemesis AI, same state");
        assert_eq!(loaded.ais[0].strength_permille(), orig.ais[0].strength_permille());
        assert_eq!(loaded.ais[0].nemesis_seed(), orig.ais[0].nemesis_seed());
        assert_eq!(loaded.recorder.as_ref().unwrap().nemesis, save.replay.header.nemesis, "a re-save keeps the model");
        run(&mut orig, 900);
        run(&mut loaded, 900);
        assert_eq!(loaded.world.state_hash(), orig.world.state_hash());
    }

    #[test]
    fn nemesis_save_keeps_model_plan_and_seed() {
        nemesis_save_round_trip(100, true);
    }

    #[test]
    fn nemesis_save_keeps_strength_slider() {
        nemesis_save_round_trip(60, true);
    }

    #[test]
    fn nemesis_save_without_model_resumes_the_base_portfolio() {
        nemesis_save_round_trip(100, false);
        nemesis_save_round_trip(40, false);
    }

    /// SEB-93: version 3 saves (no strengths) still load, with the strength at 100 %.
    #[test]
    fn version_3_saves_still_load_without_strengths() {
        let mut orig = PlaySession::new(test_world(4248), 0, false, 1);
        orig.set_ais(vec![ScriptedAi::with_personality(1, Difficulty::Hard, Personality::Rush)]);
        run(&mut orig, 200);
        let save = orig.build_save("TEST", "Test").unwrap();
        let v4 = save.to_bytes();
        // Rebuild the v3 layout: version 3, no strengths block (an empty one is 4 bytes).
        let mut v3 = Vec::new();
        v3.extend_from_slice(SAVE_MAGIC);
        v3.extend_from_slice(&3u32.to_le_bytes());
        let mut pos = 12;
        let head_end = {
            let _ = read_u8(&v4, &mut pos).unwrap();
            let _ = read_u8(&v4, &mut pos).unwrap();
            let _ = read_u32(&v4, &mut pos).unwrap();
            let n = read_u32(&v4, &mut pos).unwrap() as usize;
            pos += n * 10;
            let n = read_u32(&v4, &mut pos).unwrap() as usize;
            for _ in 0..n {
                let _ = read_u8(&v4, &mut pos).unwrap();
                let _ = read_str(&v4, &mut pos).unwrap();
                let _ = read_str(&v4, &mut pos).unwrap();
            }
            pos
        };
        v3.extend_from_slice(&v4[12..head_end]);
        v3.extend_from_slice(&v4[head_end + 4..]);
        let old = SaveGame::from_bytes(&v3).unwrap();
        assert!(old.ai_strengths.is_empty());
        assert_eq!(old.ai_profiles, save.ai_profiles);
        let mut s = old.into_session(test_world(4248)).unwrap();
        assert!(s.finish_load_blocking().unwrap().verified());
        assert_eq!(s.ais, orig.ais);
    }

    /// Phase 156: version 1 saves (no AI profiles) still load, AIs as `normal`.
    #[test]
    fn version_1_saves_still_load() {
        let mut orig = PlaySession::new(test_world(4244), 0, false, 1);
        run(&mut orig, 200);
        let save = orig.build_save("TEST", "Test").unwrap();
        let rep = save.replay.to_bytes();
        let mut v1 = Vec::new();
        v1.extend_from_slice(SAVE_MAGIC);
        v1.extend_from_slice(&1u32.to_le_bytes());
        v1.push(save.human_army);
        v1.push(0);
        v1.extend_from_slice(&1u32.to_le_bytes());
        v1.extend_from_slice(&(save.ai_events.len() as u32).to_le_bytes());
        for &(tick, army, on) in &save.ai_events {
            v1.extend_from_slice(&tick.to_le_bytes());
            v1.push(army);
            v1.push(u8::from(on));
        }
        write_str(&mut v1, &save.label);
        v1.extend_from_slice(&(rep.len() as u32).to_le_bytes());
        v1.extend_from_slice(&rep);
        let old = SaveGame::from_bytes(&v1).unwrap();
        assert!(old.ai_profiles.is_empty());
        assert_eq!(old.ai_events, save.ai_events);
        let mut s = old.into_session(test_world(4244)).unwrap();
        assert!(s.finish_load_blocking().unwrap().verified());
        assert_eq!(s.ais, orig.ais);
    }

    /// Phase 156 (found by `farust playthrough`): a mission's scripted `ai none` army stays
    /// scripted after loading — before, every non-human army came back as a `normal` AI — and
    /// the mission's AI army keeps its difficulty. Version 1 mission saves are repaired.
    #[test]
    fn mission_saves_keep_scripted_armies_scripted() {
        use crate::skirmish_ai::Difficulty;
        let src = "mission \"Roster\"\nmap TEST_MAP\nvictory sandbox\n\
                   army 0 faction red team 0 human at 40,40\n\
                   army 1 faction blue team 1 ai none at 210,210 no_acu\n\
                   army 2 faction blue team 1 ai hard at 210,40\n\
                   start 1 BT x2 at 220,220\n";
        let map = crate::mission::test_map_context("TEST_MAP");
        let m = crate::mission::Mission::parse(src).unwrap();
        let world = || crate::mission::build_world(&m, crate::skirmish::tests::test_catalog(), &map, 5).unwrap();
        let mut orig = PlaySession::new(world(), 0, false, 1);
        orig.set_ais(crate::mission::ai_armies(&m, None).unwrap());
        run(&mut orig, 300);
        let save = orig.build_save("TEST_MAP", "Test").unwrap();
        assert_eq!(save.ai_profiles.iter().map(|p| (p.0, p.1)).collect::<Vec<_>>(), vec![(2, Difficulty::Hard)]);
        let mut loaded = SaveGame::from_bytes(&save.to_bytes()).unwrap().into_session(world()).unwrap();
        assert!(loaded.finish_load_blocking().unwrap().verified());
        assert_eq!(loaded.ais, orig.ais);
        run(&mut orig, 700);
        run(&mut loaded, 700);
        assert_eq!(loaded.world.state_hash(), orig.world.state_hash());

        // A version 1 save of the same match listed armies 1 and 2 as `normal` AIs.
        let mut old = save.clone();
        old.ai_profiles.clear();
        old.ai_events = vec![(0, 1, true), (0, 2, true)];
        let mut repaired = old.into_session(world()).unwrap();
        assert!(repaired.finish_load_blocking().unwrap().verified());
        assert_eq!(super::ai_profiles(&repaired.ais), save.ai_profiles);
    }

    #[test]
    fn corrupt_saves_are_rejected() {
        let mut orig = PlaySession::new(test_world(5), 0, true, 1);
        run(&mut orig, 40);
        let bytes = orig.build_save("TEST", "Test").unwrap().to_bytes();
        assert!(SaveGame::from_bytes(&bytes[..bytes.len() - 3]).is_err());
        let mut extra = bytes.clone();
        extra.push(1);
        assert!(SaveGame::from_bytes(&extra).is_err());
        assert!(SaveGame::from_bytes(b"NOTASAVE0000").is_err());
    }

    /// Phase 277: files written by the build before the income option (commit 3a4666d4, replay
    /// header v11, `test_world(4242)`, `tests/fixtures/compat/`) read as multipliers 1 / 1 and
    /// re-simulate to the hash that build recorded.
    /// The two recorded hashes were re-pinned for rules 52 (smooth movement) and 62 (#90), patching the 8 hash bytes
    /// in place: the file format stays the old one, only the sim behind the hash moved. Generated by a scratch test in that build:
    /// `run(650)` then `build_save`, `run(1000)` then `match_replay`.
    #[test]
    fn phase277_files_from_before_the_income_option_load_unchanged() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/compat");
        for (file, tick, hash) in [
            ("old_v11_650.farust-save", 650u64, 0xda61_95e0_e43d_5b9fu64),
            ("old_v11_1000.farust-replay", 1000, 0xe677_6f4e_927e_fc7a),
        ] {
            let data = std::fs::read(dir.join(file)).unwrap();
            let save = SaveGame::from_bytes(&data).unwrap();
            let o = &save.replay.header.options;
            assert_eq!((o.mass_income_mult, o.energy_income_mult), (1, 1), "{file}");
            assert_eq!(save.tick(), tick, "{file}");
            assert_eq!(save.hash(), hash, "{file}");
            let mut loaded = save.into_session(test_world(4242)).unwrap();
            let res = loaded.finish_load_blocking().unwrap();
            assert!(res.verified(), "{file}: {res:?}");
            assert_eq!(loaded.world.state_hash(), hash, "{file}");
        }
    }
}
