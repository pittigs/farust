//! Phase 15/20 skirmish lobby: map list with minimap previews and start spots, slots
//! (you / AI / open) with faction and team, seed, START.
//!
//! The pure state lives here ([`LobbyState`], [`LobbyLaunch`], [`build_match`]); the
//! screen is drawn with the shared [`crate::ui_kit`] and hosted by the front-end shell
//! ([`crate::menu`]), which owns the single winit event loop and hands over to the game
//! on START. `farust play --lobby` opens the shell directly on this screen.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::dds_decode::{RgbaImage, decode_dds_rgba8, resize_rgba_bilinear};
use crate::loc::tr;
use crate::play::{PlaySession, UnitMeshCache};
use crate::scenario;
use crate::scmap::ScMap;
use crate::skirmish::{ArmyId, ArmySetup, Catalog, MapContext};
use crate::ui_kit::{Align, Canvas, Frame, Rect, WState, body, bold, theme, title};

/// The FA factions in lobby order (the persisted default-faction setting indexes these).
pub const FACTIONS: [&str; 4] = crate::settings::FACTION_KEYS;
const MAX_SLOTS: usize = 8;
pub const ROW_H: f32 = 28.0;
const SLOT_H: f32 = 30.0;
/// Phase 176: top of the first slot row in the slots panel (header strip, preset row, column
/// headers above it).
const SLOT_ROWS_Y: f32 = 74.0;
/// Phase 102: height of the RANDOM MAP block under the map list.
const RANDOM_H: f32 = 96.0;

// ---------------------------------------------------------------------------
// Pure lobby state
// ---------------------------------------------------------------------------

/// Phase 171: land/water class of a map (from its `.scmap` water level vs terrain).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Terrain {
    #[default]
    Land,
    Water,
    Mixed,
}

/// Phase 171: extra map-browser metadata (kept in one sub-struct so fixtures stay short).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapMeta {
    pub description: String,
    /// `stock`, `fa-user`, `farust`, `env`, `mod`, `synced` or `generated`.
    pub source: String,
    pub mass: usize,
    pub hydro: usize,
    pub terrain: Terrain,
    /// Unix seconds the map was last played (0 = never; from settings recents).
    pub last_played: u64,
}

#[derive(Debug, Clone)]
pub struct LobbyMap {
    pub id: String,
    pub name: String,
    pub size: (u32, u32),
    pub armies: usize,
    pub meta: MapMeta,
}

impl LobbyMap {
    #[cfg_attr(not(test), allow(dead_code))] // used by lobby/menu test fixtures
    pub fn stub(id: &str, name: &str, size: (u32, u32), armies: usize) -> Self {
        Self { id: id.into(), name: name.into(), size, armies, meta: MapMeta::default() }
    }
    pub fn km(&self) -> u32 {
        self.size.0 * 5 / 256
    }
    pub fn is_generated(&self) -> bool {
        self.meta.source == "generated" || crate::mapgen::Spec::from_map_id(&self.id).is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotKind {
    Human,
    Ai,
    Open,
    /// Phase 171: spot exists on the map but is closed (not in the match).
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub kind: SlotKind,
    pub faction: usize,
    pub team: u8,
    /// Phase 171: index into `Difficulty::ALL` for AI slots (per-slot AI level).
    pub ai: u8,
    /// Phase 171: army colour index 0..8, unique among active slots.
    pub color: u8,
    /// Phase 191: the slot names a faction this game does not have (a saved or received
    /// setup from a session with another mod set): index into [`LobbyState::unavailable`].
    /// Shown on the slot; START stays off until the faction is available or changed.
    pub missing: Option<u8>,
}

/// Phase 171: team presets shared by skirmish, MP lobby and tournament setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamPreset {
    OneVsOne,
    TwoVsTwo,
    ThreeVsThree,
    FourVsFour,
    Ffa,
    MeAiVsAi,
}

impl TeamPreset {
    pub const ALL: [TeamPreset; 6] =
        [Self::OneVsOne, Self::TwoVsTwo, Self::ThreeVsThree, Self::FourVsFour, Self::Ffa, Self::MeAiVsAi];
    pub fn key(self) -> &'static str {
        match self {
            Self::OneVsOne => "1v1",
            Self::TwoVsTwo => "2v2",
            Self::ThreeVsThree => "3v3",
            Self::FourVsFour => "4v4",
            Self::Ffa => "ffa",
            Self::MeAiVsAi => "meai",
        }
    }
    /// Team per active-slot position for `n` active slots (`None` = preset does not fit).
    pub fn teams(self, n: usize) -> Option<Vec<u8>> {
        match self {
            Self::Ffa => Some((0..n).map(|i| i as u8).collect()),
            Self::MeAiVsAi if n >= 3 => Some((0..n).map(|i| u8::from(i >= 2)).collect()),
            Self::OneVsOne if n == 2 => Some(vec![0, 1]),
            Self::TwoVsTwo if n == 4 => Some(vec![0, 0, 1, 1]),
            Self::ThreeVsThree if n == 6 => Some(vec![0, 0, 0, 1, 1, 1]),
            Self::FourVsFour if n == 8 => Some(vec![0, 0, 0, 0, 1, 1, 1, 1]),
            _ => None,
        }
    }
}

/// Phase 171: first colour not used by another slot.
pub fn next_free_color(slots: &[Slot], except: usize, cur: u8) -> u8 {
    for step in 1..=8u8 {
        let c = (cur + step) % 8;
        if slots
            .iter()
            .enumerate()
            .all(|(i, s)| i == except || s.color != c || s.kind == SlotKind::Open || s.kind == SlotKind::Closed)
        {
            return c;
        }
    }
    cur
}

/// Phase 171: deterministic faction randomisation (seeded, no sim RNG).
pub fn random_factions(n_slots: usize, n_factions: usize, seed: u64) -> Vec<usize> {
    let mut x = seed ^ 0x0171_5eed;
    (0..n_slots)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n_factions.max(1) as u64) as usize
        })
        .collect()
}

/// Phase 171: map-browser sort orders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MapSort {
    #[default]
    Name,
    Size,
    Players,
    Recent,
}

#[derive(Debug, Clone)]
pub struct MapPreview {
    pub image: Option<RgbaImage>,
    /// Start spots normalized to `0..1` map coordinates, in `ARMY_n` order.
    pub starts: Vec<(f32, f32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LobbyAction {
    SelectMap(usize),
    CycleKind(usize),
    CycleFaction(usize),
    CycleTeam(usize),
    /// Phase 171: per-slot AI level, colour, close/open, drag, presets.
    CycleAi(usize),
    CycleColor(usize),
    ToggleClosed(usize),
    MoveSlot(usize, usize),
    ApplyPreset(TeamPreset),
    RandomizeFactions,
    /// Phase 171: map browser.
    ToggleGrid,
    ToggleFavourite,
    CycleFilterPlayers,
    CycleFilterSize,
    CycleFilterTerrain,
    CycleFilterSource,
    ToggleFavOnly,
    CycleSort,
    FocusSearch,
    GenerateCard,
    SeedDown,
    SeedUp,
    SeedRandom,
    Start,
    Back,
    /// Phase 102: random map seed / size / players / style, and GENERATE.
    GenSeedDown,
    GenSeedUp,
    GenSeedRandom,
    GenCycleSize,
    GenCyclePlayers,
    GenCycleStyle,
    GenerateMap,
}

/// Phase 102: the skirmish lobby's random map settings.
#[derive(Debug, Clone)]
pub struct RandomMapCfg {
    pub seed: u64,
    pub size: u32,
    pub players: u8,
    pub style: crate::mapgen::Style,
    /// Where GENERATE writes the map folder (`$XDG_DATA_HOME/farust/maps`).
    pub out_dir: PathBuf,
}

impl Default for RandomMapCfg {
    fn default() -> Self {
        Self {
            seed: 1,
            size: 512,
            players: 2,
            style: crate::mapgen::Style::Land,
            out_dir: crate::scenario::farust_maps_dir(),
        }
    }
}

impl RandomMapCfg {
    pub fn spec(&self) -> Result<crate::mapgen::Spec, String> {
        let mut s = crate::mapgen::Spec::new(self.seed, self.size, self.players)?;
        s.style = self.style;
        Ok(s)
    }
}

fn time_seed() -> u64 {
    let t =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    (t ^ (t >> 29)).wrapping_mul(0x9E37_79B9_7F4A_7C15) % 1_000_000
}

/// Everything needed to start the match chosen in the lobby.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LobbyLaunch {
    pub map_id: String,
    pub seed: u64,
    /// `(start spot, faction key, team)` per active slot, in army order.
    pub armies: Vec<(usize, String, u8)>,
    /// Phase 171: `Difficulty::ALL` index per army in `armies` (human entry ignored).
    /// Empty = caller falls back to its global level. This is how per-slot AI reaches
    /// `ScriptedAi::with_difficulty` without touching sim rules.
    pub ai_levels: Vec<u8>,
    /// Army index controlled by the local human (`None` = spectate all-AI).
    pub human: Option<ArmyId>,
}

impl LobbyLaunch {
    /// Difficulty of army `i` (fallback when `ai_levels` is short).
    pub fn ai_for(&self, army: usize, fallback: crate::skirmish_ai::Difficulty) -> crate::skirmish_ai::Difficulty {
        self.ai_levels
            .get(army)
            .map(|i| crate::skirmish_ai::Difficulty::ALL[(*i as usize) % crate::skirmish_ai::Difficulty::ALL.len()])
            .unwrap_or(fallback)
    }
}

/// Phase 191: the faction keys the pre-191 `v1` setup form indexed: the FA four in lobby
/// order, then the bundled content package's factions in their `LobbyOrder` (the only mod
/// factions a v1 setup could hold in practice). An index past this list cannot be recovered
/// and becomes `#<index>` (shown as a missing faction).
pub const LEGACY_FACTION_ORDER: [&str; 7] = ["uef", "aeon", "cybran", "seraphim", "bloom", "lattice", "rustborn"];

/// Phase 191: the key a `v1` faction index stood for (see [`LEGACY_FACTION_ORDER`]).
pub fn legacy_faction_key(index: usize) -> String {
    LEGACY_FACTION_ORDER.get(index).map_or_else(|| format!("#{index}"), |k| (*k).to_string())
}

/// Phase 171: a named/saved setup (map + slots + seed) stored in settings.
/// Settings API: `Settings.last_skirmish` holds the last setup and
/// `Settings.skirmish_presets` holds `name=encoded;...`; both use this encoding:
/// `v2|map|seed|kind:faction:team:ai:color,...` (kind h/a/o/c; Phase 191: `faction` is the
/// faction key, e.g. `bloom`). The Phase 171 `v1` form stored the faction's index in the
/// lobby list, which depends on the enabled mods; it is still read
/// ([`LEGACY_FACTION_ORDER`]) and settings schema 20 rewrites it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSetup {
    pub map_id: String,
    pub seed: u64,
    /// Slot kind, team, AI and colour (`faction` / `missing` are not stored: see `factions`).
    pub slots: Vec<Slot>,
    /// Phase 191: faction key per slot.
    pub factions: Vec<String>,
}

/// A faction key as stored in a setup (no separators of the encoding).
fn clean_key(k: &str) -> String {
    k.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '#'))
        .collect::<String>()
        .to_ascii_lowercase()
}

impl SavedSetup {
    pub fn encode(&self) -> String {
        let slots: Vec<String> = self
            .slots
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let k = match s.kind {
                    SlotKind::Human => "h",
                    SlotKind::Ai => "a",
                    SlotKind::Open => "o",
                    SlotKind::Closed => "c",
                };
                let f = self.factions.get(i).map(|f| clean_key(f)).unwrap_or_else(|| FACTIONS[0].into());
                format!("{k}:{f}:{}:{}:{}", s.team, s.ai, s.color)
            })
            .collect();
        format!("v2|{}|{}|{}", self.map_id.replace('|', ""), self.seed, slots.join(","))
    }

    /// Reads the `v2` (faction keys) and the Phase 171 `v1` (faction indices) form.
    pub fn decode(text: &str) -> Option<Self> {
        let mut p = text.trim().split('|');
        let legacy = match p.next()? {
            "v1" => true,
            "v2" => false,
            _ => return None,
        };
        let map_id = p.next()?.to_string();
        let seed: u64 = p.next()?.parse().ok()?;
        let raw = p.next().unwrap_or("");
        let mut slots = Vec::new();
        let mut factions = Vec::new();
        if !raw.is_empty() {
            for part in raw.split(',') {
                let f: Vec<&str> = part.split(':').collect();
                if f.len() != 5 {
                    return None;
                }
                let kind = match f[0] {
                    "h" => SlotKind::Human,
                    "a" => SlotKind::Ai,
                    "c" => SlotKind::Closed,
                    _ => SlotKind::Open,
                };
                let key = if legacy { legacy_faction_key(f[1].parse().ok()?) } else { clean_key(f[1]) };
                if key.is_empty() {
                    return None;
                }
                factions.push(key);
                slots.push(Slot {
                    kind,
                    faction: 0,
                    team: f[2].parse().ok()?,
                    ai: f[3].parse().ok()?,
                    color: f[4].parse().ok()?,
                    missing: None,
                });
            }
        }
        Some(Self { map_id, seed, slots, factions })
    }

    /// Phase 191: `text` in the `v2` form (a `v1` setup rewritten with
    /// [`LEGACY_FACTION_ORDER`]); `None` when it is not a setup.
    pub fn upgrade_text(text: &str) -> Option<String> {
        Self::decode(text).map(|s| s.encode())
    }
}

/// Installed skirmish maps (with `_save.lua`, `.scmap` and at least 2 armies).
pub fn scan_maps(game_dir: &Path) -> Result<Vec<LobbyMap>, String> {
    let maps = scan_maps_where(game_dir, |_| true)?;
    if maps.is_empty() {
        return Err(format!("no skirmish maps found under {}", game_dir.display()));
    }
    Ok(maps)
}

/// Phase 88: the non-stock skirmish maps (user folders, mods, synced) a lobby host offers for
/// the map vote.
pub fn pool_maps(game_dir: &Path) -> Vec<LobbyMap> {
    scan_maps_where(game_dir, |f| f.source != scenario::MapSource::Stock).unwrap_or_default()
}

fn scan_maps_where(game_dir: &Path, keep: impl Fn(&scenario::MapFiles) -> bool) -> Result<Vec<LobbyMap>, String> {
    let mut maps = Vec::new();
    for files in scenario::list_maps(game_dir)?.into_iter().filter(|f| keep(f)) {
        let Ok(meta) = scenario::parse_scenario_file(&files.scenario_path, &files.id) else {
            continue;
        };
        if files.save_path.is_none()
            || files.scmap_path.is_none()
            || meta.armies.len() < 2
            || !meta.scenario_type.eq_ignore_ascii_case("skirmish")
        {
            continue;
        }
        let (mass, hydro) = files
            .save_path
            .as_deref()
            .and_then(|p| scenario::parse_save_markers_file(p, &meta.armies).ok())
            .map(|m| (m.mass_points.len(), m.hydro_points.len()))
            .unwrap_or((0, 0));
        let terrain = if hydro > 0 && mass > 0 {
            Terrain::Mixed
        } else if hydro > 0 {
            Terrain::Water
        } else {
            Terrain::Land
        };
        let source = if crate::mapgen::Spec::from_map_id(&files.id).is_some() {
            "generated".to_string()
        } else {
            files.source.label().to_string()
        };
        maps.push(LobbyMap {
            id: files.id,
            name: meta.name,
            size: meta.size,
            armies: meta.armies.len(),
            meta: MapMeta { description: meta.description.clone(), source, mass, hydro, terrain, last_played: 0 },
        });
    }
    Ok(maps)
}

pub struct LobbyState {
    pub maps: Vec<LobbyMap>,
    pub selected: usize,
    pub scroll: usize,
    pub slots: Vec<Slot>,
    pub seed: u64,
    pub status: String,
    /// Phase 168: `status` is an error (drawn red); replaces the old `starts_with("Cannot")`
    /// check, which broke once the status line was translated.
    pub status_err: bool,
    /// Shown on the human slot.
    pub player_name: String,
    /// Faction given to the human slot when slots are created.
    pub default_faction: usize,
    /// Phase 122: selectable `(key, name)` factions — the FA four in [`FACTIONS`] order, then
    /// the enabled mods' factions. Slot faction indices point here.
    pub factions: Vec<(String, String)>,
    /// Map list rows visible at the last layout (scroll clamping).
    pub visible_rows: usize,
    /// Phase 171: map browser state.
    pub search: String,
    pub grid_view: bool,
    /// Filter indices: players 0=any,1=2,2=4,3=6,4=8; size 0=any,1=small,2=med,3=large;
    /// terrain 0=any,1=land,2=water,3=mixed; source 0=any,1=stock,2=mod/user,3=generated.
    pub filter_players: u8,
    pub filter_size: u8,
    pub filter_terrain: u8,
    pub filter_source: u8,
    pub fav_only: bool,
    pub sort: MapSort,
    pub favourites: std::collections::HashSet<String>,
    previews: HashMap<String, MapPreview>,
    game_dir: PathBuf,
    /// Phase 102: random map generator settings.
    pub random: RandomMapCfg,
    /// Phase 191: faction keys named by a restored setup that this game does not have
    /// ([`Slot::missing`] indexes this list).
    pub unavailable: Vec<String>,
}

impl LobbyState {
    #[allow(dead_code)]
    pub fn new(game_dir: &Path, initial_map: &str, seed: u64) -> Result<Self, String> {
        Ok(Self::with_maps(game_dir, scan_maps(game_dir)?, initial_map, seed, "You", 0))
    }

    pub fn with_maps(
        game_dir: &Path,
        maps: Vec<LobbyMap>,
        initial_map: &str,
        seed: u64,
        player_name: &str,
        default_faction: usize,
    ) -> Self {
        let selected = maps.iter().position(|m| m.id.eq_ignore_ascii_case(initial_map)).unwrap_or(0);
        let mut s = Self {
            maps,
            selected: 0,
            scroll: 0,
            slots: Vec::new(),
            seed,
            status: tr("ui.lobby.hint2", "Pick a map, set slots and teams - Enter starts - Esc goes back"),
            status_err: false,
            player_name: player_name.to_string(),
            default_faction: default_faction % FACTIONS.len(),
            factions: crate::faction::active_lobby_entries(),
            visible_rows: 20,
            search: String::new(),
            grid_view: false,
            filter_players: 0,
            filter_size: 0,
            filter_terrain: 0,
            filter_source: 0,
            fav_only: false,
            sort: MapSort::Name,
            favourites: Default::default(),
            previews: HashMap::new(),
            game_dir: game_dir.to_path_buf(),
            random: RandomMapCfg::default(),
            unavailable: Vec::new(),
        };
        if !s.maps.is_empty() {
            s.select_map(selected);
        }
        s.ensure_visible();
        s
    }

    pub fn map(&self) -> &LobbyMap {
        &self.maps[self.selected]
    }

    /// Selects a map and resizes the slot table to its start spots (keeps existing slots).
    pub fn select_map(&mut self, idx: usize) {
        self.selected = idx.min(self.maps.len() - 1);
        let n = self.maps[self.selected].armies.min(MAX_SLOTS);
        while self.slots.len() < n {
            let i = self.slots.len();
            self.slots.push(Slot {
                kind: match i {
                    0 => SlotKind::Human,
                    1 => SlotKind::Ai,
                    _ => SlotKind::Open,
                },
                faction: if i == 0 { self.default_faction } else { i % FACTIONS.len() },
                team: i as u8,
                ai: 1, // Normal
                color: i as u8 % 8,
                missing: None,
            });
        }
        self.slots.truncate(n);
        let id = self.maps[self.selected].id.clone();
        if !self.previews.contains_key(&id) {
            let p = load_preview(&self.game_dir, &id);
            self.previews.insert(id, p);
        }
    }

    pub fn preview(&self) -> Option<&MapPreview> {
        self.previews.get(&self.map().id)
    }

    pub fn apply(&mut self, action: LobbyAction) -> Option<LobbyLaunch> {
        match action {
            LobbyAction::SelectMap(i) => {
                self.select_map(i);
                self.ensure_visible();
            }
            LobbyAction::CycleKind(i) => {
                let next = match self.slots[i].kind {
                    SlotKind::Open | SlotKind::Closed => SlotKind::Ai,
                    SlotKind::Ai => SlotKind::Human,
                    SlotKind::Human => SlotKind::Open,
                };
                if next == SlotKind::Human {
                    for s in &mut self.slots {
                        if s.kind == SlotKind::Human {
                            s.kind = SlotKind::Ai;
                        }
                    }
                }
                self.slots[i].kind = next;
            }
            LobbyAction::CycleFaction(i) => {
                // Phase 191: a slot whose faction was missing starts over at the first one.
                if self.slots[i].missing.take().is_some() {
                    self.slots[i].faction = 0;
                } else {
                    self.slots[i].faction = (self.slots[i].faction + 1) % self.factions.len().max(1);
                }
                self.refresh_missing_notice();
            }
            LobbyAction::CycleTeam(i) => {
                let n = self.slots.len() as u8;
                self.slots[i].team = (self.slots[i].team + 1) % n.max(2);
            }
            LobbyAction::CycleAi(i) => {
                if i < self.slots.len() {
                    self.slots[i].ai = (self.slots[i].ai + 1) % crate::skirmish_ai::Difficulty::ALL.len() as u8;
                }
            }
            LobbyAction::CycleColor(i) => {
                if i < self.slots.len() {
                    let c = next_free_color(&self.slots, i, self.slots[i].color);
                    self.slots[i].color = c;
                }
            }
            LobbyAction::ToggleClosed(i) => {
                if i < self.slots.len() {
                    self.slots[i].kind = match self.slots[i].kind {
                        SlotKind::Closed => SlotKind::Open,
                        SlotKind::Human => SlotKind::Human,
                        _ => SlotKind::Closed,
                    };
                }
            }
            LobbyAction::MoveSlot(from, to) => self.move_slot(from, to),
            LobbyAction::ApplyPreset(p) => {
                let active: Vec<usize> = (0..self.slots.len())
                    .filter(|&i| !matches!(self.slots[i].kind, SlotKind::Open | SlotKind::Closed))
                    .collect();
                if let Some(teams) = p.teams(active.len()) {
                    for (pos, &i) in active.iter().enumerate() {
                        self.slots[i].team = teams[pos];
                    }
                    // Presets seat the needed AIs: MeAiVsAi needs slot1 AI ally.
                    if p == TeamPreset::MeAiVsAi {
                        for &i in active.iter().skip(1) {
                            if self.slots[i].kind == SlotKind::Open {
                                self.slots[i].kind = SlotKind::Ai;
                            }
                        }
                    }
                }
            }
            LobbyAction::RandomizeFactions => {
                let f =
                    random_factions(self.slots.len(), self.factions.len().max(1), self.seed ^ (self.selected as u64));
                for (i, s) in self.slots.iter_mut().enumerate() {
                    s.faction = f[i];
                    s.missing = None;
                }
                self.refresh_missing_notice();
            }
            LobbyAction::ToggleGrid => self.grid_view = !self.grid_view,
            LobbyAction::ToggleFavourite => {
                let id = self.map().id.clone();
                if !self.favourites.insert(id.clone()) {
                    self.favourites.remove(&id);
                }
            }
            LobbyAction::CycleFilterPlayers => self.filter_players = (self.filter_players + 1) % 5,
            LobbyAction::CycleFilterSize => self.filter_size = (self.filter_size + 1) % 4,
            LobbyAction::CycleFilterTerrain => self.filter_terrain = (self.filter_terrain + 1) % 4,
            LobbyAction::CycleFilterSource => self.filter_source = (self.filter_source + 1) % 4,
            LobbyAction::ToggleFavOnly => self.fav_only = !self.fav_only,
            LobbyAction::CycleSort => {
                self.sort = match self.sort {
                    MapSort::Name => MapSort::Size,
                    MapSort::Size => MapSort::Players,
                    MapSort::Players => MapSort::Recent,
                    MapSort::Recent => MapSort::Name,
                }
            }
            LobbyAction::FocusSearch | LobbyAction::GenerateCard => {}
            LobbyAction::SeedDown => self.seed = self.seed.wrapping_sub(1),
            LobbyAction::SeedUp => self.seed = self.seed.wrapping_add(1),
            LobbyAction::SeedRandom => self.seed = time_seed(),
            LobbyAction::GenSeedDown => self.random.seed = self.random.seed.wrapping_sub(1),
            LobbyAction::GenSeedUp => self.random.seed = self.random.seed.wrapping_add(1),
            LobbyAction::GenSeedRandom => self.random.seed = time_seed(),
            LobbyAction::GenCycleSize => {
                let i = crate::mapgen::SIZES.iter().position(|&s| s == self.random.size).unwrap_or(0);
                self.random.size = crate::mapgen::SIZES[(i + 1) % crate::mapgen::SIZES.len()];
            }
            LobbyAction::GenCyclePlayers => {
                let p = self.random.players + 1;
                self.random.players = if p > crate::mapgen::MAX_PLAYERS { crate::mapgen::MIN_PLAYERS } else { p };
            }
            LobbyAction::GenCycleStyle => {
                let all = crate::mapgen::Style::ALL;
                let i = all.iter().position(|&s| s == self.random.style).unwrap_or(0);
                self.random.style = all[(i + 1) % all.len()];
            }
            LobbyAction::GenerateMap => {
                if let Err(e) = self.generate_random_map() {
                    self.status = tr("ui.lobby.cannot_generate", "Cannot generate: {e}").replace("{e}", &e);
                    self.status_err = true;
                }
            }
            LobbyAction::Start => match self.launch() {
                Ok(l) => return Some(l),
                Err(e) => {
                    self.status = tr("ui.lobby.cannot_start", "Cannot start: {e}").replace("{e}", &e);
                    self.status_err = true;
                }
            },
            LobbyAction::Back => {}
        }
        None
    }

    /// Phase 102: generates the random map of [`Self::random`] into its folder, lists and selects
    /// it (two-team maps put the first half of the spots on team 1, the rest on team 2).
    pub fn generate_random_map(&mut self) -> Result<(), String> {
        let spec = self.random.spec()?;
        let g = crate::mapgen::generate(&spec, crate::jobs::default_thread_count().min(8))?;
        std::fs::create_dir_all(&self.random.out_dir)
            .map_err(|e| format!("cannot create {}: {e}", self.random.out_dir.display()))?;
        g.write_to(&self.random.out_dir)?;
        let idx = match self.maps.iter().position(|m| m.id.eq_ignore_ascii_case(&g.id)) {
            Some(i) => i,
            None => {
                self.maps.push(LobbyMap {
                    id: g.id.clone(),
                    name: spec.display_name(),
                    size: (spec.size, spec.size),
                    armies: spec.players as usize,
                    meta: Default::default(),
                });
                self.maps.len() - 1
            }
        };
        self.previews.remove(&g.id);
        self.select_map(idx);
        if spec.teams == 2 {
            let half = self.slots.len() / 2;
            for (i, s) in self.slots.iter_mut().enumerate() {
                s.team = u8::from(i >= half);
            }
        }
        self.ensure_visible();
        self.status = tr("ui.lobby.generated", "Generated {id} (hash #{hash}) - peers regenerate it from the seed")
            .replace("{id}", &g.id)
            .replace("{hash}", &format!("{:016x}", g.hash));
        self.status_err = false;
        Ok(())
    }

    /// Phase 171: drag a player between slots (swaps the two slots' occupants).
    pub fn move_slot(&mut self, from: usize, to: usize) {
        if from < self.slots.len() && to < self.slots.len() && from != to {
            self.slots.swap(from, to);
        }
    }

    /// Phase 171: maps passing search + filters, in sort order (indices into `maps`).
    pub fn visible_maps(&self) -> Vec<usize> {
        let q = self.search.trim().to_ascii_lowercase();
        let mut out: Vec<usize> = (0..self.maps.len())
            .filter(|&i| {
                let m = &self.maps[i];
                if !q.is_empty() && !m.name.to_ascii_lowercase().contains(&q) && !m.id.to_ascii_lowercase().contains(&q)
                {
                    return false;
                }
                if self.fav_only && !self.favourites.contains(&m.id) {
                    return false;
                }
                if self.filter_players > 0 && m.armies != [2, 4, 6, 8][(self.filter_players - 1) as usize] {
                    return false;
                }
                let km = m.km();
                if (self.filter_size == 1 && km > 10)
                    || (self.filter_size == 2 && !(10..=20).contains(&km))
                    || (self.filter_size == 3 && km <= 20)
                {
                    return false;
                }
                if self.filter_terrain > 0 {
                    let want = [Terrain::Land, Terrain::Water, Terrain::Mixed][(self.filter_terrain - 1) as usize];
                    if m.meta.terrain != want {
                        return false;
                    }
                }
                match self.filter_source {
                    1 if m.meta.source != "stock" => return false,
                    2 if m.meta.source == "stock" || m.is_generated() => return false,
                    3 if !m.is_generated() => return false,
                    _ => {}
                }
                true
            })
            .collect();
        match self.sort {
            MapSort::Name => out.sort_by(|&a, &b| self.maps[a].name.cmp(&self.maps[b].name)),
            MapSort::Size => out.sort_by_key(|&a| self.maps[a].size),
            MapSort::Players => out.sort_by_key(|&a| self.maps[a].armies),
            MapSort::Recent => out.sort_by_key(|&a| std::cmp::Reverse(self.maps[a].meta.last_played)),
        }
        out
    }

    /// Phase 171: current setup for settings (`last_skirmish` / presets / Rematch).
    /// Phase 191: factions by key (a still-missing faction keeps its key).
    pub fn saved_setup(&self) -> SavedSetup {
        let factions = self.slots.iter().map(|s| self.slot_faction_key(s)).collect();
        let slots = self.slots.iter().map(|s| Slot { faction: 0, missing: None, ..*s }).collect();
        SavedSetup { map_id: self.map().id.clone(), seed: self.seed, slots, factions }
    }

    /// Phase 191: the faction key slot `s` stands for (its missing key, else its list entry).
    pub fn slot_faction_key(&self, s: &Slot) -> String {
        if let Some(k) = s.missing.and_then(|m| self.unavailable.get(usize::from(m))) {
            return k.clone();
        }
        self.factions.get(s.faction).map(|(k, _)| k.clone()).unwrap_or_else(|| FACTIONS[0].into())
    }

    /// Phase 191: points slot `i` at faction `key`; an unavailable key marks the slot missing
    /// (never silently another faction).
    fn set_slot_faction_key(&mut self, i: usize, key: &str) {
        if let Some(idx) = self.factions.iter().position(|(k, _)| k.eq_ignore_ascii_case(key)) {
            self.slots[i].faction = idx;
            self.slots[i].missing = None;
        } else {
            let m = match self.unavailable.iter().position(|k| k.eq_ignore_ascii_case(key)) {
                Some(m) => m,
                None => {
                    self.unavailable.push(key.to_ascii_lowercase());
                    self.unavailable.len() - 1
                }
            };
            self.slots[i].faction = 0;
            self.slots[i].missing = Some(m.min(u8::MAX as usize) as u8);
        }
    }

    /// Phase 171: restore a saved setup (map selected if present, slots resized to it).
    /// Phase 191: factions are matched by key; a faction this game does not have marks its
    /// slot missing and sets the notice ([`Self::missing_notice`]).
    pub fn apply_saved(&mut self, s: &SavedSetup) {
        if let Some(i) = self.maps.iter().position(|m| m.id.eq_ignore_ascii_case(&s.map_id)) {
            self.select_map(i);
        }
        self.seed = s.seed;
        for (i, slot) in s.slots.iter().enumerate() {
            if i < self.slots.len() {
                self.slots[i] = Slot { faction: 0, missing: None, ..*slot };
                let key = s.factions.get(i).cloned().unwrap_or_else(|| FACTIONS[0].into());
                self.set_slot_faction_key(i, &key);
            }
        }
        self.refresh_missing_notice();
    }

    /// Phase 191: re-reads the selectable factions (e.g. after the content package was
    /// enabled) keeping every slot's faction by key; missing factions that are available now
    /// are resolved.
    pub fn refresh_factions(&mut self, entries: Vec<(String, String)>) {
        if entries.is_empty() {
            return;
        }
        let keys: Vec<String> = self.slots.iter().map(|s| self.slot_faction_key(s)).collect();
        self.factions = entries;
        for (i, k) in keys.iter().enumerate() {
            self.set_slot_faction_key(i, k);
        }
        self.refresh_missing_notice();
    }

    /// Phase 191: the keys of the missing factions of the slots that play (in slot order).
    pub fn missing_factions(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for s in self.slots.iter().filter(|s| !matches!(s.kind, SlotKind::Open | SlotKind::Closed)) {
            if let Some(k) = s.missing.and_then(|m| self.unavailable.get(usize::from(m)))
                && !out.contains(k)
            {
                out.push(k.clone());
            }
        }
        out
    }

    /// Phase 191: the one-line notice for the missing factions (`None` when all are there).
    pub fn missing_notice(&self) -> Option<String> {
        let missing = self.missing_factions();
        let (_, package) = missing_faction_label(missing.first()?);
        let names = missing.iter().map(|k| missing_faction_label(k).0).collect::<Vec<_>>().join(", ");
        Some(
            tr(
                "ui.lobby.missing_faction",
                "Missing faction: {f} - enable {p} (FACTIONS > SELECT FOR SKIRMISH, or MODS) or pick another faction",
            )
            .replace("{f}", &names)
            .replace("{p}", &package),
        )
    }

    /// Shows [`Self::missing_notice`] in the status line, or clears a stale one.
    fn refresh_missing_notice(&mut self) {
        let prefix = tr("ui.lobby.missing_faction", "Missing faction: {f}");
        let prefix = prefix.split("{f}").next().unwrap_or("").to_string();
        match self.missing_notice() {
            Some(n) => {
                self.status = n;
                self.status_err = true;
            }
            None if self.status_err && !prefix.is_empty() && self.status.starts_with(&prefix) => {
                self.status = tr("ui.lobby.hint2", "Pick a map, set slots and teams - Enter starts - Esc goes back");
                self.status_err = false;
            }
            None => {}
        }
    }

    pub fn launch(&self) -> Result<LobbyLaunch, String> {
        let mut armies = Vec::new();
        let mut ai_levels = Vec::new();
        let mut human = None;
        for (spot, s) in self.slots.iter().enumerate() {
            if matches!(s.kind, SlotKind::Open | SlotKind::Closed) {
                continue;
            }
            if s.kind == SlotKind::Human {
                human = Some(armies.len() as ArmyId);
            }
            // Phase 191: never another faction in place of a missing one.
            if s.missing.is_some() {
                return Err(self.missing_notice().unwrap_or_else(|| self.slot_faction_key(s)));
            }
            let Some((key, _)) = self.factions.get(s.faction) else {
                return Err(
                    tr("ui.lobby.err_no_faction", "slot {n} has no faction").replace("{n}", &(spot + 1).to_string())
                );
            };
            armies.push((spot, key.clone(), s.team));
            ai_levels.push(s.ai);
        }
        if armies.len() < 2 {
            return Err(tr("ui.lobby.err_two_armies", "need at least 2 armies (human or AI)"));
        }
        let first_team = armies[0].2;
        if armies.iter().all(|a| a.2 == first_team) {
            return Err(tr("ui.lobby.err_one_team", "all armies are on one team"));
        }
        Ok(LobbyLaunch { map_id: self.map().id.clone(), seed: self.seed, armies, ai_levels, human })
    }

    pub fn scroll_by(&mut self, delta: i32) {
        let max = self.maps.len().saturating_sub(self.visible_rows);
        self.scroll = (self.scroll as i64 + delta as i64).clamp(0, max as i64) as usize;
    }

    pub fn ensure_visible(&mut self) {
        // Phase 171: scroll is an offset into the visible (filtered/sorted) list.
        let rows = self.visible_rows.max(1);
        let vis = self.visible_maps();
        let Some(pos) = vis.iter().position(|&i| i == self.selected) else { return };
        if pos < self.scroll {
            self.scroll = pos;
        } else if pos >= self.scroll + rows {
            self.scroll = pos + 1 - rows;
        }
        let max = vis.len().saturating_sub(rows);
        if self.scroll > max {
            self.scroll = max;
        }
    }

    /// #111: takes over a fresh scan of the map folders; the selected map, the slots and the
    /// recently played times stay.
    pub fn replace_maps(&mut self, mut maps: Vec<LobbyMap>) {
        if maps.is_empty() {
            return;
        }
        for m in &mut maps {
            if let Some(old) = self.maps.iter().find(|o| o.id == m.id) {
                m.meta.last_played = old.meta.last_played;
            }
        }
        let id = self.map().id.clone();
        self.maps = maps;
        self.previews.clear();
        self.select_map(self.maps.iter().position(|m| m.id == id).unwrap_or(0));
        self.ensure_visible();
    }

    /// Keyboard navigation of the map list (steps within the visible browser order).
    pub fn select_relative(&mut self, delta: i64) {
        let vis = self.visible_maps();
        if vis.is_empty() {
            return;
        }
        let pos = vis.iter().position(|&i| i == self.selected).unwrap_or(0) as i64;
        let next = (pos + delta).clamp(0, vis.len() as i64 - 1) as usize;
        self.apply(LobbyAction::SelectMap(vis[next]));
    }
}

/// Minimap (scmap preview DDS, heightmap fallback) plus normalized start spots.
pub(crate) fn load_preview(game_dir: &Path, map_id: &str) -> MapPreview {
    let mut out = MapPreview { image: None, starts: Vec::new() };
    let Ok(files) = scenario::find_map(game_dir, map_id) else {
        return out;
    };
    let Some(scmap) = files.scmap_path.as_deref().and_then(|p| ScMap::parse_file(p).ok()) else {
        return out;
    };
    out.image = decode_dds_rgba8(&scmap.preview_dds)
        .ok()
        .or_else(|| heightmap_image(&scmap))
        .map(|img| resize_rgba_bilinear(&img, 256, 256));
    if let (Ok(meta), Some(save)) =
        (scenario::parse_scenario_file(&files.scenario_path, &files.id), files.save_path.as_deref())
        && let Ok(markers) = scenario::parse_save_markers_file(save, &meta.armies)
    {
        let (mw, mh) = (scmap.map_width.max(1.0), scmap.map_height.max(1.0));
        out.starts = markers.start_spots.iter().map(|m| (m.position[0] / mw, m.position[2] / mh)).collect();
    }
    out
}

fn heightmap_image(scmap: &ScMap) -> Option<RgbaImage> {
    let (w, h) = (scmap.heightmap_width.max(1), scmap.heightmap_height.max(1));
    let (lo, hi) = scmap.heightmap.iter().fold((u16::MAX, 0u16), |(lo, hi), &v| (lo.min(v), hi.max(v)));
    if scmap.heightmap.len() < (w * h) as usize || hi <= lo {
        return None;
    }
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for &v in &scmap.heightmap[..(w * h) as usize] {
        let t = (v - lo) as f32 / (hi - lo) as f32;
        let g = (40.0 + t * 200.0) as u8;
        pixels.extend_from_slice(&[g / 2, g, g / 3, 255]);
    }
    Some(RgbaImage { width: w, height: h, pixels })
}

// ---------------------------------------------------------------------------
// Layout & drawing (shared UI kit)
// ---------------------------------------------------------------------------

pub fn preview_image_name(map_id: &str) -> String {
    format!("preview:{map_id}")
}

struct LobbyLayout {
    list: Rect,
    list_inner: Rect,
    preview: Rect,
    info: Rect,
    slots: Rect,
    widgets: Vec<(Rect, LobbyAction)>,
}

/// Phase 90: below this info-block height the map details collapse into one line (the menu
/// places its option cyclers at [`info_options_top`]).
pub const INFO_FULL_H: f32 = 274.0;

/// Top of the option cyclers inside an info block at `info_y` of height `info_h`.
pub fn info_options_top(info_y: f32, info_h: f32) -> f32 {
    if info_h >= INFO_FULL_H { info_y + 142.0 } else { info_y + 64.0 }
}

fn layout(state: &LobbyState, w: f32, h: f32) -> LobbyLayout {
    let f = Frame::new(w, h);
    let c = f.content;
    let list = Rect::new(c.x, c.y, (c.w * 0.32).clamp(300.0, 430.0), c.h);
    let list_inner = Rect::new(list.x + 10.0, list.y + 132.0, list.w - 20.0, list.h - 142.0 - RANDOM_H);
    let rows = ((list_inner.h / ROW_H).floor() as usize).max(3);
    let mut widgets = Vec::new();
    // Phase 171: browser toolbar (search, grid toggle, filters, sort, favourites).
    let tw = list_inner.w / 4.0;
    widgets.push((Rect::new(list_inner.x, list.y + 26.0, list_inner.w, 24.0), LobbyAction::FocusSearch));
    widgets.push((Rect::new(list_inner.x, list.y + 54.0, list_inner.w * 0.24, 24.0), LobbyAction::ToggleGrid));
    widgets.push((
        Rect::new(list_inner.x + list_inner.w * 0.25, list.y + 54.0, list_inner.w * 0.25, 24.0),
        LobbyAction::ToggleFavourite,
    ));
    widgets.push((
        Rect::new(list_inner.x + list_inner.w * 0.51, list.y + 54.0, list_inner.w * 0.25, 24.0),
        LobbyAction::ToggleFavOnly,
    ));
    widgets.push((
        Rect::new(list_inner.x + list_inner.w * 0.77, list.y + 54.0, list_inner.w * 0.23, 24.0),
        LobbyAction::CycleSort,
    ));
    let filter_widths = [0.27f32, 0.21, 0.26, 0.26];
    let mut fx = list_inner.x;
    for (k, a) in [
        LobbyAction::CycleFilterPlayers,
        LobbyAction::CycleFilterSize,
        LobbyAction::CycleFilterTerrain,
        LobbyAction::CycleFilterSource,
    ]
    .iter()
    .enumerate()
    {
        let fw = list_inner.w * filter_widths[k];
        widgets.push((Rect::new(fx, list_inner.y - 50.0, fw - 4.0, 24.0), *a));
        fx += fw;
    }
    let _ = tw;
    let vis = state.visible_maps();
    if state.grid_view {
        let cols = 3usize;
        let cw = list_inner.w / cols as f32;
        for (r, &idx) in vis.iter().skip(state.scroll).take(rows * cols).enumerate() {
            let (cx, cy) = ((r % cols) as f32, (r / cols) as f32);
            widgets.push((
                Rect::new(list_inner.x + cx * cw, list_inner.y + 22.0 + cy * 64.0, cw - 4.0, 60.0),
                LobbyAction::SelectMap(idx),
            ));
        }
        widgets
            .push((Rect::new(list_inner.x, list_inner.bottom() - 28.0, list_inner.w, 26.0), LobbyAction::GenerateCard));
    } else {
        for r in 0..rows {
            let Some(&idx) = vis.get(state.scroll + r) else { break };
            widgets.push((
                Rect::new(list_inner.x, list_inner.y + r as f32 * ROW_H, list_inner.w, ROW_H - 2.0),
                LobbyAction::SelectMap(idx),
            ));
        }
    }
    // Phase 102: RANDOM MAP block (seed row, size / players / style / generate row).
    let gx = list_inner.x;
    let gw = list_inner.w;
    let ry = list.bottom() - RANDOM_H + 22.0;
    widgets.push((Rect::new(gx + gw * 0.40, ry, gw * 0.12, 28.0), LobbyAction::GenSeedDown));
    widgets.push((Rect::new(gx + gw * 0.53, ry, gw * 0.12, 28.0), LobbyAction::GenSeedUp));
    widgets.push((Rect::new(gx + gw * 0.66, ry, gw * 0.34, 28.0), LobbyAction::GenSeedRandom));
    let ry2 = ry + 34.0;
    widgets.push((Rect::new(gx, ry2, gw * 0.22, 28.0), LobbyAction::GenCycleSize));
    widgets.push((Rect::new(gx + gw * 0.23, ry2, gw * 0.15, 28.0), LobbyAction::GenCyclePlayers));
    widgets.push((Rect::new(gx + gw * 0.39, ry2, gw * 0.26, 28.0), LobbyAction::GenCycleStyle));
    widgets.push((Rect::new(gx + gw * 0.66, ry2, gw * 0.34, 28.0), LobbyAction::GenerateMap));
    let rx = list.right() + 20.0;
    let rw = c.right() - rx;
    // Phase 176: 22 px more for the column headers below the preset row (they were under it).
    let slots_h = 92.0 + state.slots.len() as f32 * SLOT_H;
    let size = (c.h - slots_h - 20.0 - 24.0).min(rw * 0.5).clamp(120.0, 360.0);
    let preview = Rect::new(rx + 12.0, c.y + 12.0, size, size);
    let info = Rect::new(preview.right() + 20.0, preview.y, (c.right() - preview.right() - 32.0).max(100.0), size);
    let slots = Rect::new(rx, (c.bottom() - slots_h).max(preview.bottom() + 24.0), rw, slots_h);
    let cols = slot_columns(slots);
    for i in 0..state.slots.len() {
        let y = slots.y + SLOT_ROWS_Y + i as f32 * SLOT_H;
        widgets.push((Rect::new(cols[0], y, cols[1] - cols[0] - 6.0, SLOT_H - 4.0), LobbyAction::CycleKind(i)));
        widgets.push((Rect::new(cols[1], y, cols[2] - cols[1] - 6.0, SLOT_H - 4.0), LobbyAction::CycleFaction(i)));
        widgets.push((Rect::new(cols[2], y, cols[3] - cols[2] - 6.0, SLOT_H - 4.0), LobbyAction::CycleTeam(i)));
        widgets.push((Rect::new(cols[3], y, cols[4] - cols[3] - 6.0, SLOT_H - 4.0), LobbyAction::CycleAi(i)));
        widgets.push((Rect::new(cols[4], y, cols[5] - cols[4] - 6.0, SLOT_H - 4.0), LobbyAction::CycleColor(i)));
        widgets.push((Rect::new(cols[5], y, (cols[6] - cols[5]) * 0.62, SLOT_H - 4.0), LobbyAction::ToggleClosed(i)));
        let nxt = (i + 1) % state.slots.len().max(1);
        widgets.push((
            Rect::new(cols[5] + (cols[6] - cols[5]) * 0.65, y, (cols[6] - cols[5]) * 0.35, SLOT_H - 4.0),
            LobbyAction::MoveSlot(i, nxt),
        ));
    }
    // Phase 171: preset / randomize row above the slots.
    let py = slots.y + 26.0;
    let pw = (slots.w - 28.0) / 9.3;
    // Phase 176: the short `N VS N` presets give room to FREE FOR ALL and RANDOMISE.
    let widths = [1.0f32, 1.0, 1.0, 1.0, 1.6, 1.6];
    let mut px = slots.x + 14.0;
    for (k, p) in TeamPreset::ALL.iter().enumerate() {
        widgets.push((Rect::new(px, py, pw * widths[k] - 4.0, 24.0), LobbyAction::ApplyPreset(*p)));
        px += pw * widths[k];
    }
    widgets.push((Rect::new(px, py, pw * 2.1 - 4.0, 24.0), LobbyAction::RandomizeFactions));
    let sy = info.bottom() - 34.0;
    widgets.push((Rect::new(info.x + 120.0, sy, 34.0, 30.0), LobbyAction::SeedDown));
    widgets.push((Rect::new(info.x + 158.0, sy, 34.0, 30.0), LobbyAction::SeedUp));
    widgets.push((Rect::new(info.x + 196.0, sy, 90.0, 30.0), LobbyAction::SeedRandom));
    widgets.push((f.footer_button(0, false, 160.0), LobbyAction::Back));
    widgets.push((f.footer_button(0, true, 220.0), LobbyAction::Start));
    LobbyLayout { list, list_inner, preview, info, slots, widgets }
}

/// Column x positions: player, faction, team, end.
fn slot_columns(slots: Rect) -> [f32; 7] {
    let x0 = slots.x + 70.0;
    let w = slots.right() - 14.0 - x0;
    [x0, x0 + w * 0.24, x0 + w * 0.40, x0 + w * 0.58, x0 + w * 0.74, x0 + w * 0.88, x0 + w]
}

/// Visible map-list rows for a window size (keeps scrolling consistent with drawing).
pub fn visible_rows(state: &LobbyState, w: f32, h: f32) -> usize {
    let lay = layout(state, w, h);
    ((lay.list_inner.h / ROW_H).floor() as usize).max(3)
}

/// Phase 170: teams a slot's team field offers.
pub fn team_count(state: &LobbyState) -> usize {
    state.slots.len().max(2)
}

/// Phase 170: the values of a lobby field drawn as a dropdown, in the order its action
/// steps through them, and the current one (`None`: not a dropdown field).
pub fn dropdown_items(state: &LobbyState, a: LobbyAction) -> Option<(Vec<String>, usize)> {
    match a {
        LobbyAction::CycleFaction(i) => {
            let items: Vec<String> = state.factions.iter().map(|(_, n)| n.clone()).collect();
            (!items.is_empty()).then(|| (items, state.slots.get(i).map_or(0, |s| s.faction)))
        }
        LobbyAction::CycleTeam(i) if team_count(state) > 3 => Some((
            (1..=team_count(state)).map(|n| tr("ui.lobby.team", "Team {n}").replace("{n}", &n.to_string())).collect(),
            state.slots.get(i).map_or(0, |s| usize::from(s.team)),
        )),
        LobbyAction::GenCyclePlayers => Some((
            (crate::mapgen::MIN_PLAYERS..=crate::mapgen::MAX_PLAYERS).map(|n| format!("{n}P")).collect(),
            usize::from(state.random.players.saturating_sub(crate::mapgen::MIN_PLAYERS)),
        )),
        LobbyAction::GenCycleStyle => {
            let all = crate::mapgen::Style::ALL;
            Some((
                all.iter().map(|s| s.label()).collect(),
                all.iter().position(|s| *s == state.random.style).unwrap_or(0),
            ))
        }
        _ => None,
    }
}

pub fn widgets(state: &LobbyState, w: f32, h: f32) -> Vec<(Rect, LobbyAction)> {
    layout(state, w, h).widgets
}

pub fn draw(c: &mut Canvas, state: &LobbyState) {
    let (w, h) = (c.w, c.h);
    let lay = layout(state, w, h);
    let f = Frame::new(w, h);
    c.chrome(
        &f,
        &tr("ui.skirmish", "SKIRMISH"),
        &tr("ui.lobby.maps_installed", "{n} maps installed").replace("{n}", &state.maps.len().to_string()),
    );

    // Map list
    c.titled_panel(lay.list, &tr("ui.lobby.select_map", "SELECT MAP"));
    let li = lay.list_inner;
    c.text(li.x + 6.0, li.y - 22.0, bold(13.0), &tr("ui.lobby.col_name", "NAME"), theme::DIM);
    c.text(li.right() - 96.0, li.y - 22.0, bold(13.0), &tr("ui.lobby.col_spots", "SPOTS"), theme::DIM);
    c.text(li.right() - 40.0, li.y - 22.0, bold(13.0), &tr("ui.lobby.col_size", "SIZE"), theme::DIM);
    for (r, a) in &lay.widgets {
        let LobbyAction::SelectMap(idx) = *a else {
            continue;
        };
        let m = &state.maps[idx];
        let sel = idx == state.selected;
        let hov = c.is_hover(*r);
        c.list_row(*r, sel, hov);
        let col = if sel {
            theme::TEXT
        } else if hov {
            [0.78, 0.84, 0.88, 1.0]
        } else {
            theme::DIM
        };
        // Phase 171 (U-14): shrink before shortening, so long map names stay readable.
        let (nsty, name) = c.fonts.fit_shrink(body(15.0), &m.name, r.w - 96.0, 8.0);
        c.text_in(Rect::new(r.x + 8.0, r.y, r.w, r.h), nsty, &name, col, Align::Left);
        c.text_in(Rect::new(r.right() - 96.0, r.y, 30.0, r.h), body(15.0), &m.armies.to_string(), col, Align::Center);
        c.text_in(
            Rect::new(r.right() - 50.0, r.y, 44.0, r.h),
            body(15.0),
            &format!("{}km", m.size.0 * 5 / 256),
            col,
            Align::Right,
        );
    }
    // Phase 102: random map block.
    let gy = lay.list.bottom() - RANDOM_H;
    c.rect(Rect::new(li.x, gy, li.w, 1.0), [0.2, 0.28, 0.34, 1.0]);
    c.text(li.x + 2.0, gy + 2.0, bold(13.0), &tr("ui.lobby.random_map", "RANDOM MAP"), theme::GOLD);
    c.text_in(
        Rect::new(li.x + 2.0, gy + 22.0, li.w * 0.38, 28.0),
        bold(14.0),
        &tr("ui.lobby.seed", "SEED {n}").replace("{n}", &state.random.seed.to_string()),
        theme::TEXT,
        Align::Left,
    );
    if state.maps.len() > state.visible_rows {
        let track = Rect::new(lay.list.right() - 6.0, li.y, 3.0, li.h);
        c.rect(track, [0.15, 0.2, 0.24, 1.0]);
        let frac = state.visible_rows as f32 / state.maps.len() as f32;
        let off = state.scroll as f32 / state.maps.len() as f32;
        c.rect(Rect::new(track.x, track.y + off * track.h, 3.0, (frac * track.h).max(12.0)), theme::ACCENT);
    }

    // Preview + start spots
    let rp = Rect::new(
        lay.preview.x - 12.0,
        lay.preview.y - 12.0,
        lay.slots.right() - lay.preview.x + 12.0,
        lay.preview.h + 24.0,
    );
    c.panel(rp);
    let p = lay.preview;
    c.rect(p.inset(-2.0), [0.2, 0.28, 0.34, 1.0]);
    let img = preview_image_name(&state.map().id);
    if !c.image(&img, p, [1.0; 4]) {
        c.rect(p, [0.06, 0.08, 0.07, 1.0]);
        c.text_in(p, bold(16.0), &tr("ui.lobby.no_preview", "NO PREVIEW"), theme::DIM, Align::Center);
    }
    if let Some(pv) = state.preview() {
        for (i, &(sx, sy)) in pv.starts.iter().enumerate() {
            let cx = p.x + sx.clamp(0.0, 1.0) * p.w;
            let cy = p.y + sy.clamp(0.0, 1.0) * p.h;
            let slot = state.slots.get(i);
            let open = slot.is_none_or(|s| s.kind == SlotKind::Open);
            let col = if open {
                [0.55, 0.55, 0.55, 0.9]
            } else {
                theme::slot_color(slot.map_or(i as u8 % 8, |s| s.color) as usize)
            };
            c.rect(Rect::new(cx - 9.0, cy - 9.0, 18.0, 18.0), [0.0, 0.0, 0.0, 0.85]);
            c.rect(Rect::new(cx - 7.0, cy - 7.0, 14.0, 14.0), col);
            c.text_in(
                Rect::new(cx - 9.0, cy - 9.0, 18.0, 18.0),
                bold(12.0),
                &format!("{}", i + 1),
                [0.0, 0.0, 0.0, 1.0],
                Align::Center,
            );
        }
    }
    let m = state.map();
    let ix = lay.info.x;
    let iy = lay.info.y;
    let name = c.fonts.fit(title(26.0), &m.name.to_uppercase(), lay.info.w);
    c.text(ix, iy, title(26.0), &name, theme::GOLD);
    let active = state.slots.iter().filter(|s| s.kind != SlotKind::Open).count();
    if lay.info.h < INFO_FULL_H {
        // Phase 90: short info block (720 logical px, 8 slots): one summary line, so the menu's
        // AI / victory / unit-cap cyclers below it keep their room.
        let line = tr("ui.lobby.summary", "{id}  -  {km} km  -  {spots} spots  -  {active} in match")
            .replace("{id}", &m.id)
            .replace("{km}", &(m.size.0 * 5 / 256).to_string())
            .replace("{spots}", &m.armies.to_string())
            .replace("{active}", &active.to_string());
        let line = c.fonts.fit(body(14.0), &line, lay.info.w);
        c.text(ix, iy + 38.0, body(14.0), &line, theme::DIM);
    }
    if lay.info.h >= INFO_FULL_H {
        c.text(ix, iy + 40.0, body(15.0), &m.id, theme::DIM);
    }
    for (k, line) in [
        tr("ui.lobby.map_size", "Map size: {km} km ({w}x{h})")
            .replace("{km}", &(m.size.0 * 5 / 256).to_string())
            .replace("{w}", &m.size.0.to_string())
            .replace("{h}", &m.size.1.to_string()),
        tr("ui.lobby.spots_active", "Start spots: {n} - in match: {a}")
            .replace("{n}", &m.armies.to_string())
            .replace("{a}", &active.to_string()),
        tr("ui.lobby.markers", "Mass: {m}  Hydro: {h}")
            .replace("{m}", &m.meta.mass.to_string())
            .replace("{h}", &m.meta.hydro.to_string()),
        if m.meta.description.is_empty() { m.meta.source.clone() } else { m.meta.description.clone() },
    ]
    .iter()
    .enumerate()
    {
        if lay.info.h >= INFO_FULL_H {
            // Phase 171: five compact lines end above the option cyclers (info_options_top).
            let line = c.fonts.fit(body(14.0), line, lay.info.w);
            c.text(ix, iy + 66.0 + k as f32 * 19.0, body(14.0), &line, theme::TEXT);
        }
    }
    c.text_in(
        Rect::new(ix, lay.info.bottom() - 34.0, 110.0, 30.0),
        bold(14.0),
        &tr("ui.lobby.seed", "SEED {n}").replace("{n}", &state.seed.to_string()),
        theme::TEXT,
        Align::Left,
    );

    // Slots
    let _ = c.titled_panel(lay.slots, &tr("ui.lobby.players", "PLAYERS"));
    let cols = slot_columns(lay.slots);
    let hy = lay.slots.y + SLOT_ROWS_Y - 20.0;
    c.text(lay.slots.x + 16.0, hy, bold(13.0), &tr("ui.lobby.col_spot", "SPOT"), theme::DIM);
    c.text(cols[0], hy, bold(13.0), &tr("ui.lobby.col_player", "PLAYER"), theme::DIM);
    c.text(cols[1], hy, bold(13.0), &tr("ui.lobby.col_faction", "FACTION"), theme::DIM);
    c.text(cols[2], hy, bold(13.0), &tr("ui.lobby.col_team", "TEAM"), theme::DIM);
    c.text(cols[3], hy, bold(13.0), &tr("ui.lobby.col_ai", "AI LEVEL"), theme::DIM);
    c.text(cols[4], hy, bold(13.0), &tr("ui.lobby.col_color", "COLOUR"), theme::DIM);
    c.text(cols[5], hy, bold(13.0), &tr("ui.lobby.col_open", "OPEN"), theme::DIM);
    for i in 0..state.slots.len() {
        let y = lay.slots.y + SLOT_ROWS_Y + i as f32 * SLOT_H;
        c.rect(Rect::new(lay.slots.x + 16.0, y + 5.0, 16.0, 16.0), theme::slot_color(state.slots[i].color as usize));
        c.text_in(
            Rect::new(lay.slots.x + 38.0, y, 24.0, SLOT_H - 4.0),
            bold(15.0),
            &format!("{}", i + 1),
            theme::TEXT,
            Align::Left,
        );
    }
    for (r, a) in &lay.widgets {
        let hover = c.is_hover(*r);
        let st = WState { hover, ..Default::default() };
        match *a {
            LobbyAction::CycleKind(i) => {
                let label = match state.slots[i].kind {
                    SlotKind::Human => state.player_name.clone(),
                    SlotKind::Ai => tr("ui.lobby.ai_scripted", "AI: Scripted"),
                    SlotKind::Open => tr("ui.lobby.open", "Open"),
                    SlotKind::Closed => tr("ui.lobby.closed", "Closed"),
                };
                c.cycler(
                    *r,
                    &label,
                    3,
                    WState { disabled: matches!(state.slots[i].kind, SlotKind::Open | SlotKind::Closed), ..st },
                );
            }
            LobbyAction::CycleFaction(i) => {
                let s = state.slots[i];
                if let Some(key) = s.missing.and_then(|m| state.unavailable.get(usize::from(m))) {
                    // Phase 191: the saved faction, marked, instead of a silent substitute.
                    let lbl =
                        tr("ui.lobby.faction_missing", "{f} (missing)").replace("{f}", &missing_faction_label(key).0);
                    c.dropdown(*r, &lbl, false, WState { disabled: s.kind == SlotKind::Open, ..st });
                    c.outline(*r, 2.0, theme::bad());
                } else {
                    let lbl = state
                        .factions
                        .get(s.faction)
                        .map(|(_, n)| n.clone())
                        .unwrap_or_else(|| faction_label(s.faction));
                    c.dropdown(*r, &lbl, false, WState { disabled: s.kind == SlotKind::Open, ..st });
                }
            }
            LobbyAction::CycleTeam(i) => {
                let s = state.slots[i];
                let team = tr("ui.lobby.team", "Team {n}").replace("{n}", &(s.team + 1).to_string());
                let st = WState { disabled: s.kind == SlotKind::Open, ..st };
                c.dropdown(*r, &team, false, st);
            }
            LobbyAction::CycleAi(i) => {
                let s = state.slots[i];
                let d =
                    crate::skirmish_ai::Difficulty::ALL[(s.ai as usize) % crate::skirmish_ai::Difficulty::ALL.len()];
                let lbl = match d {
                    crate::skirmish_ai::Difficulty::Easy => tr("ui.ai_level.easy", "Easy"),
                    crate::skirmish_ai::Difficulty::Normal => tr("ui.ai_level.normal", "Normal"),
                    crate::skirmish_ai::Difficulty::Hard => tr("ui.ai_level.hard", "Hard"),
                    crate::skirmish_ai::Difficulty::Adaptive => tr("ui.ai_level.adaptive", "Adaptive"),
                    crate::skirmish_ai::Difficulty::Legacy => tr("ui.ai_level.legacy", "Legacy"),
                    crate::skirmish_ai::Difficulty::Nemesis => tr("ui.ai_level.nemesis", "Nemesis"),
                    crate::skirmish_ai::Difficulty::Fortress => tr("ui.ai_level.fortress", "Fortress"),
                    other => other.name().to_string(),
                };
                c.dropdown(*r, &lbl, false, WState { disabled: s.kind != SlotKind::Ai, ..st });
            }
            LobbyAction::CycleColor(i) => c.button(*r, &format!("C{}", state.slots[i].color + 1), st),
            LobbyAction::ToggleClosed(i) => {
                let closed = state.slots[i].kind == SlotKind::Closed;
                c.button(*r, if closed { "+" } else { "X" }, WState { active: closed, ..st })
            }
            LobbyAction::MoveSlot(_, _) => c.button(*r, "", st),
            LobbyAction::ApplyPreset(p) => {
                let lbl = match p {
                    TeamPreset::OneVsOne => tr("ui.lobby.preset_1v1", "1 VS 1"),
                    TeamPreset::TwoVsTwo => tr("ui.lobby.preset_2v2", "2 VS 2"),
                    TeamPreset::ThreeVsThree => tr("ui.lobby.preset_3v3", "3 VS 3"),
                    TeamPreset::FourVsFour => tr("ui.lobby.preset_4v4", "4 VS 4"),
                    TeamPreset::Ffa => tr("ui.lobby.preset_ffa", "FREE FOR ALL"),
                    TeamPreset::MeAiVsAi => tr("ui.lobby.preset_meai", "ME+AI VS AI"),
                };
                c.button(*r, &lbl, st)
            }
            LobbyAction::RandomizeFactions => c.button(*r, &tr("ui.lobby.random_factions", "RANDOMISE"), st),
            LobbyAction::ToggleGrid => c.button(
                *r,
                &if state.grid_view { tr("ui.lobby.list_view", "LIST") } else { tr("ui.lobby.grid_view", "GRID") },
                WState { active: state.grid_view, ..st },
            ),
            LobbyAction::ToggleFavourite => c.button(
                *r,
                &tr("ui.lobby.favourite", "FAV"),
                WState { active: state.favourites.contains(&state.map().id), ..st },
            ),
            LobbyAction::ToggleFavOnly => {
                c.button(*r, &tr("ui.lobby.favourites", "FAVOURITES"), WState { active: state.fav_only, ..st })
            }
            LobbyAction::CycleSort => c.button(*r, &tr("ui.lobby.sort", "SORT"), st),
            LobbyAction::FocusSearch => {} // the menu draws its search field on this rect
            LobbyAction::GenerateCard => {
                c.button(*r, &tr("ui.lobby.generate_card", "Generate..."), WState { primary: true, ..st })
            }
            LobbyAction::CycleFilterPlayers => c.button(*r, &tr("ui.lobby.filter_players", "Players"), st),
            LobbyAction::CycleFilterSize => c.button(*r, &tr("ui.lobby.filter_size", "Size"), st),
            LobbyAction::CycleFilterTerrain => c.button(*r, &tr("ui.lobby.filter_terrain", "Land/Water"), st),
            LobbyAction::CycleFilterSource => c.button(*r, &tr("ui.lobby.filter_source", "Source"), st),
            LobbyAction::SeedDown => c.button(*r, "-", st),
            LobbyAction::SeedUp => c.button(*r, "+", st),
            LobbyAction::SeedRandom => c.button(*r, &tr("ui.lobby.random", "RANDOM"), st),
            LobbyAction::Start => {
                // Phase 191: off while a playing slot's faction is missing.
                let disabled = !state.missing_factions().is_empty();
                c.button(*r, &tr("ui.lobby.start_game", "START GAME"), WState { primary: true, disabled, ..st })
            }
            LobbyAction::Back => c.button(*r, &tr("ui.back", "BACK"), st),
            LobbyAction::GenSeedDown => c.button(*r, "-", st),
            LobbyAction::GenSeedUp => c.button(*r, "+", st),
            LobbyAction::GenSeedRandom => c.button(*r, &tr("ui.lobby.random", "RANDOM"), st),
            LobbyAction::GenCycleSize => {
                c.cycler(*r, &format!("{}KM", state.random.size * 5 / 256), crate::mapgen::SIZES.len(), st)
            }
            LobbyAction::GenCyclePlayers => c.dropdown(*r, &format!("{}P", state.random.players), false, st),
            LobbyAction::GenCycleStyle => c.dropdown(*r, &state.random.style.label(), false, st),
            LobbyAction::GenerateMap => {
                c.button(*r, &tr("ui.lobby.generate", "GENERATE"), WState { primary: true, ..st })
            }
            LobbyAction::SelectMap(_) => {}
        }
    }
    // Phase 176: BACK, FACTIONS and EDIT MAP sit left of the status (three 160 px buttons).
    c.footer_status_between(&f, 516.0, 230.0, &state.status, if state.status_err { theme::bad() } else { theme::DIM });
}

/// Phase 191: `(display name, package)` of a faction key this game may not have loaded: the
/// name and mod from the bundled / installed faction definitions when known, else the key.
pub fn missing_faction_label(key: &str) -> (String, String) {
    if let Some(i) = key.strip_prefix('#') {
        return (
            tr("ui.lobby.faction_unknown", "faction #{n} of an older save").replace("{n}", i),
            tr("ui.lobby.its_mod", "its mod"),
        );
    }
    let defs = if cfg!(test) { Vec::new() } else { crate::faction::presentation_registry() };
    if let Some(d) = defs.iter().find(|d| d.key.eq_ignore_ascii_case(key)) {
        let pkg = match &d.source {
            crate::faction::FactionSource::Mod { name, .. } => name.clone(),
            crate::faction::FactionSource::BuiltIn => tr("ui.lobby.its_mod", "its mod"),
        };
        return (d.name.clone(), pkg);
    }
    // The bundled factions by key (tests and a missing package folder).
    let name = match key {
        "bloom" => "Verdant Bloom".to_string(),
        "lattice" => "The Lattice".to_string(),
        "rustborn" => "Rustborn Salvage Fleets".to_string(),
        k => k.to_string(),
    };
    let pkg = if LEGACY_FACTION_ORDER[4..].contains(&key) {
        "farust-content".to_string()
    } else {
        tr("ui.lobby.its_mod", "its mod")
    };
    (name, pkg)
}

/// Display name of lobby faction index `i` (the FA four in [`FACTIONS`] order, then the
/// enabled mods' factions; wraps).
pub fn faction_label(i: usize) -> String {
    let e = crate::faction::cached_lobby_entries();
    e.get(i % e.len().max(1)).map(|(_, n)| n.clone()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Match construction
// ---------------------------------------------------------------------------

/// Builds the world, session and meshes for a lobby launch.
pub fn build_match(
    game_dir: &Path,
    launch: &LobbyLaunch,
    options: crate::skirmish::GameOptions,
    mode: Option<&crate::game_mode::GameMode>,
) -> Result<(PlaySession, MapContext, UnitMeshCache), String> {
    let mut catalog = Catalog::load(game_dir)?;
    if launch.armies.iter().any(|(_, key, _)| catalog.faction_index(key).is_none()) {
        let mods = crate::faction::mods_with_content(None);
        if !mods.is_empty() {
            catalog = Catalog::load_with_mods(game_dir, &mods)?;
        }
    }
    let meshes = UnitMeshCache::load(Some(game_dir), &catalog);
    let map = MapContext::load(game_dir, &launch.map_id)?;
    let setups = launch
        .armies
        .iter()
        .map(|(spot, key, team)| {
            let (spot, team) = (*spot, *team);
            let (name, start) =
                map.starts.get(spot).cloned().ok_or_else(|| format!("start spot {} out of range", spot + 1))?;
            let faction = catalog.faction_index(key).ok_or_else(|| format!("unknown faction '{key}'"))?;
            Ok(ArmySetup { name, faction, start, team })
        })
        .collect::<Result<Vec<_>, String>>()?;
    // Phase 103: options and game mode (which may ally the armies and add a wave army).
    let world = crate::game_mode::build_world(catalog, &map, setups, launch.seed, options, mode)?;
    let session = PlaySession::new(world, launch.human.unwrap_or(0), launch.human.is_none(), 1);
    Ok((session, map, meshes))
}

/// `farust play --lobby`: the front-end shell opened on the skirmish screen.
pub fn run_lobby(
    game_dir: &Path,
    initial_map: &str,
    seed: u64,
    width: u32,
    height: u32,
    snapshot: Option<&Path>,
    autostart: bool,
) -> Result<(), String> {
    crate::menu::run(
        game_dir,
        crate::menu::MenuOptions {
            screen: crate::menu::ScreenId::Skirmish,
            size: Some((width, height)),
            snapshot: snapshot.map(Path::to_path_buf),
            initial_map: Some(initial_map.to_string()),
            seed: Some(seed),
            autostart,
            ..Default::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn state() -> LobbyState {
        let maps = vec![
            LobbyMap { id: "A".into(), name: "Alpha".into(), size: (256, 256), armies: 2, meta: Default::default() },
            LobbyMap { id: "B".into(), name: "Beta".into(), size: (512, 512), armies: 4, meta: Default::default() },
        ];
        let mut s = LobbyState::with_maps(Path::new("/nonexistent"), maps, "A", 7, "Tester", 0);
        s.previews.insert("A".into(), MapPreview { image: None, starts: vec![] });
        s.previews.insert("B".into(), MapPreview { image: None, starts: vec![(0.2, 0.2)] });
        s
    }

    #[test]
    fn slots_follow_map_and_launch_builds_army_list() {
        let mut s = state();
        s.select_map(0);
        assert_eq!(s.slots.len(), 2);
        s.apply(LobbyAction::SelectMap(1));
        assert_eq!(s.slots.len(), 4);
        // Spot 3 becomes AI, then human (previous human demoted to AI).
        s.apply(LobbyAction::CycleKind(2));
        s.apply(LobbyAction::CycleKind(2));
        assert_eq!(s.slots[2].kind, SlotKind::Human);
        assert_eq!(s.slots[0].kind, SlotKind::Ai);
        s.apply(LobbyAction::CycleFaction(2));
        let l = s.apply(LobbyAction::Start).expect("launch");
        assert_eq!(l.map_id, "B");
        assert_eq!(l.armies, vec![(0, "uef".into(), 0), (1, "aeon".into(), 1), (2, "seraphim".into(), 2)]);
        assert_eq!(l.human, Some(2));
        // All on one team is rejected.
        s.apply(LobbyAction::CycleTeam(0));
        s.apply(LobbyAction::CycleTeam(2));
        s.apply(LobbyAction::CycleTeam(2));
        s.apply(LobbyAction::CycleTeam(2));
        assert!(s.launch().is_err());
    }

    #[test]
    fn random_map_generates_lists_and_selects_it() {
        let root = crate::map_pack::TempDir::new("lobby_gen");
        let mut s = state();
        s.random.out_dir = root.0.clone();
        s.apply(LobbyAction::GenCycleSize); // 10 km -> 20 km
        s.apply(LobbyAction::GenCycleSize); // -> 5 km
        for _ in 0..2 {
            s.apply(LobbyAction::GenCyclePlayers); // 2 -> 4
        }
        s.apply(LobbyAction::GenSeedUp);
        s.apply(LobbyAction::GenerateMap);
        assert!(!s.status_err, "{}", s.status);
        let id = "RMG1_S2_5KM_4P_LAND_W2_R1_T2";
        assert_eq!(s.map().id, id);
        assert!(root.0.join(id).join(format!("{id}.scmap")).is_file());
        assert_eq!(s.slots.len(), 4);
        assert_eq!(s.slots.iter().map(|x| x.team).collect::<Vec<_>>(), vec![0, 0, 1, 1]);
        // Generating again keeps one entry.
        let n = s.maps.len();
        s.apply(LobbyAction::GenerateMap);
        assert_eq!(s.maps.len(), n);
        let ws = widgets(&s, 1280.0, 800.0);
        assert!(ws.iter().any(|(_, a)| *a == LobbyAction::GenerateMap));
    }

    #[test]
    fn default_faction_applies_to_the_human_slot() {
        let maps = vec![LobbyMap {
            id: "A".into(),
            name: "Alpha".into(),
            size: (256, 256),
            armies: 2,
            meta: Default::default(),
        }];
        let s = LobbyState::with_maps(Path::new("/nonexistent"), maps, "A", 1, "Me", 2);
        assert_eq!(FACTIONS[s.slots[0].faction], "cybran");
        assert_eq!(s.slots[0].kind, SlotKind::Human);
    }

    #[test]
    fn phase171_scripted_2v2_in_twelve_inputs() {
        let maps = vec![
            LobbyMap::stub("A", "Alpha", (256, 256), 2),
            LobbyMap::stub("B4", "Beta Four", (512, 512), 4),
            LobbyMap::stub("C4", "Gamma Four", (512, 512), 4),
        ];
        let mut s = LobbyState::with_maps(Path::new("/nonexistent"), maps, "A", 7, "Tester", 0);
        s.previews.insert("B4".into(), MapPreview { image: None, starts: vec![] });
        s.previews.insert("C4".into(), MapPreview { image: None, starts: vec![] });
        let mut inputs = 0usize;
        let mut act = |s: &mut LobbyState, a: LobbyAction| {
            inputs += 1;
            s.apply(a)
        };
        act(&mut s, LobbyAction::CycleFilterPlayers);
        act(&mut s, LobbyAction::CycleFilterPlayers); // filter: 4 players
        assert!(s.visible_maps().iter().all(|&i| s.maps[i].armies == 4));
        let pick = s.visible_maps()[0];
        act(&mut s, LobbyAction::SelectMap(pick));
        act(&mut s, LobbyAction::CycleKind(2)); // slot 3: Open -> AI (ally)
        act(&mut s, LobbyAction::CycleKind(3)); // slot 4: Open -> AI
        act(&mut s, LobbyAction::ApplyPreset(TeamPreset::TwoVsTwo));
        act(&mut s, LobbyAction::CycleAi(2)); // ally AI: Normal -> Hard
        act(&mut s, LobbyAction::CycleAi(3));
        act(&mut s, LobbyAction::CycleAi(3)); // enemy slot 4 -> Adaptive (differs)
        assert!(inputs <= 9, "{inputs}");
        let launch = s.apply(LobbyAction::Start).expect("launch");
        inputs += 1;
        assert!(inputs <= 12, "{inputs} inputs");
        assert_eq!(launch.armies.len(), 4);
        assert_eq!(launch.armies.iter().map(|a| a.2).collect::<Vec<_>>(), vec![0, 0, 1, 1]);
        assert_eq!(launch.human, Some(0));
        assert_ne!(launch.ai_levels[2], launch.ai_levels[3]);
        assert_eq!(launch.ai_for(2, crate::skirmish_ai::Difficulty::Normal), crate::skirmish_ai::Difficulty::Hard);
        // ScenarioInfo equivalent: spots and teams are exactly the launch armies.
        assert_eq!(launch.armies.iter().map(|a| a.0).collect::<Vec<_>>(), vec![0, 1, 2, 3]);
    }

    #[test]
    fn phase171_slots_colour_drag_close_and_presets() {
        let mut s = state();
        s.select_map(1);
        s.apply(LobbyAction::CycleKind(2));
        s.apply(LobbyAction::CycleKind(3));
        s.apply(LobbyAction::CycleColor(0));
        let cols: Vec<u8> = s.slots.iter().map(|x| x.color).collect();
        let mut uniq = cols.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), cols.len(), "no duplicate colours: {cols:?}");
        s.move_slot(0, 3);
        assert_eq!(s.slots[3].kind, SlotKind::Human);
        s.apply(LobbyAction::ToggleClosed(1));
        assert_eq!(s.slots[1].kind, SlotKind::Closed);
        assert!(
            s.launch().is_err()
                || s.slots.iter().filter(|x| !matches!(x.kind, SlotKind::Open | SlotKind::Closed)).count() >= 2
        );
        s.apply(LobbyAction::RandomizeFactions);
        let saved = s.saved_setup();
        let enc = saved.encode();
        assert_eq!(SavedSetup::decode(&enc), Some(saved));
        let mut s2 = state();
        s2.apply_saved(&SavedSetup::decode(&enc).unwrap());
        assert_eq!(s2.slots[3].kind, SlotKind::Human);
        assert_eq!(TeamPreset::TwoVsTwo.teams(4), Some(vec![0, 0, 1, 1]));
        assert_eq!(TeamPreset::MeAiVsAi.teams(3), Some(vec![0, 0, 1]));
        assert_eq!(TeamPreset::Ffa.teams(3), Some(vec![0, 1, 2]));
    }

    /// Phase 191: the owner's setup (seven factions by v1 index, content package not enabled)
    /// no longer turns the content factions into UEF: the slots are marked, START refuses with
    /// a notice naming them, and enabling the package resolves them by key.
    #[test]
    fn phase191_missing_faction_is_marked_never_substituted() {
        let owner = "v1|B|64087|h:0:0:1:0,a:4:1:1:1,a:5:0:1:2,a:6:1:1:3";
        let saved = SavedSetup::decode(owner).unwrap();
        assert_eq!(saved.factions, vec!["uef", "bloom", "lattice", "rustborn"]);
        // v2 round trip, and the upgrade used by settings schema 20.
        let enc = saved.encode();
        assert_eq!(enc, "v2|B|64087|h:uef:0:1:0,a:bloom:1:1:1,a:lattice:0:1:2,a:rustborn:1:1:3");
        assert_eq!(SavedSetup::decode(&enc), Some(saved.clone()));
        assert_eq!(SavedSetup::upgrade_text(owner).as_deref(), Some(enc.as_str()));
        assert_eq!(legacy_faction_key(12), "#12");

        // FA-only game: the three content slots are missing, nothing became UEF.
        let mut s = state();
        assert_eq!(s.factions.len(), 4, "FA factions only in tests");
        s.apply_saved(&saved);
        assert_eq!(s.slots.len(), 4);
        assert_eq!(s.slots[0].missing, None);
        assert!(s.slots[1..].iter().all(|x| x.missing.is_some()));
        assert_eq!(s.missing_factions(), vec!["bloom", "lattice", "rustborn"]);
        assert!(
            s.status_err && s.status.contains("Verdant Bloom") && s.status.contains("farust-content"),
            "{}",
            s.status
        );
        let err = s.apply(LobbyAction::Start);
        assert!(err.is_none(), "START must not launch");
        assert!(s.launch().unwrap_err().contains("Verdant Bloom"));
        // Saving keeps the missing keys (the setup survives a session without the package).
        assert_eq!(s.saved_setup().factions, saved.factions);
        // Drawing marks the slots and keeps START (disabled) on screen.
        let fonts = crate::ui_kit::Fonts::fallback();
        let store = crate::ui_kit::ImageStore::default();
        let mut c = Canvas::new(1280.0, 800.0, &fonts, &store, None);
        draw(&mut c, &s);

        // Picking another faction for a slot clears its mark; a closed slot does not count.
        s.apply(LobbyAction::CycleFaction(1));
        assert_eq!(s.slots[1].missing, None);
        assert_eq!(s.factions[s.slots[1].faction].0, "uef");
        s.slots[3].kind = SlotKind::Closed;
        assert_eq!(s.missing_factions(), vec!["lattice"]);

        // The package enabled (Faction Select): the slots resolve by key.
        let mut entries = s.factions.clone();
        for (k, n) in [("bloom", "Verdant Bloom"), ("lattice", "The Lattice"), ("rustborn", "Rustborn Salvage Fleets")]
        {
            entries.push((k.into(), n.into()));
        }
        s.slots[3].kind = SlotKind::Ai;
        s.refresh_factions(entries);
        assert!(s.slots.iter().all(|x| x.missing.is_none()));
        assert!(!s.status_err, "notice cleared: {}", s.status);
        let l = s.launch().expect("launch");
        let keys: Vec<&str> = l.armies.iter().map(|a| a.1.as_str()).collect();
        assert_eq!(keys, vec!["uef", "uef", "lattice", "rustborn"]);
    }

    #[test]
    fn phase191_out_of_range_index_is_an_error_not_uef() {
        let mut s = state();
        s.slots[1].faction = 99;
        assert!(s.launch().is_err());
    }

    #[test]
    fn phase171_browser_search_sort_favourites() {
        let mut s = state();
        s.search = "beta".into();
        assert_eq!(s.visible_maps(), vec![1]);
        s.search.clear();
        s.favourites.insert("B".into());
        s.fav_only = true;
        assert_eq!(s.visible_maps(), vec![1]);
        s.fav_only = false;
        s.sort = MapSort::Players;
        assert_eq!(s.visible_maps()[0], 0);
    }

    #[test]
    fn layout_hit_tests_widgets() {
        let mut s = state();
        s.select_map(1);
        let ws = widgets(&s, 1280.0, 800.0);
        assert!(ws.iter().any(|(_, a)| *a == LobbyAction::Start));
        assert!(ws.iter().any(|(_, a)| *a == LobbyAction::CycleTeam(3)));
        for (r, a) in &ws {
            let (x, y) = r.center();
            assert_eq!(crate::ui_kit::hit_test(&ws, x, y), Some(*a), "{a:?} at {r:?}");
            assert!(r.right() <= 1280.0 && r.bottom() <= 800.0, "{a:?} off-screen {r:?}");
        }
        let fonts = crate::ui_kit::Fonts::fallback();
        let store = crate::ui_kit::ImageStore::default();
        let mut c = Canvas::new(1280.0, 800.0, &fonts, &store, Some((30.0, 100.0)));
        draw(&mut c, &s);
        assert!(c.batches.iter().map(|b| b.idx.len()).sum::<usize>() > 600);
    }
}
