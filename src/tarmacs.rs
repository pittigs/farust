//! Phase 219: FA's tarmac pads under structures (render only, no sim state).
//!
//! What FA does (read from the install, `lua.scd`; the measured table is in `docs/PLAN.md`,
//! Phase 219):
//! - `defaultunits.lua` `StructureUnit.CreateTarmac(albedo, normal, glow, orientation,
//!   specTarmac, lifeTime)`: only on the `Land` layer; the entry is `Display.Tarmacs[Random(1,
//!   n)]` unless one is handed in; the heading is `Orientations[Random(1, m)] × 0.01745` (0 when
//!   the list is empty); one `CreateDecal(position, heading, Albedo .. suffix, '', 'Albedo',
//!   Width, Length, FadeOut, lifeTime or 0, army, 0)`, plus an `'Alpha Normals'` decal of
//!   `Normal .. suffix` and a `'Glow'` decal of `Glow .. suffix` when the entry names them. The
//!   suffix is `tarmacs.lua` `GetTarmacType(faction, GetTerrainType(x, z).Name)` with the faction
//!   from the *unit id* (`e a r s` → 1–4); only the Seraphim table names suffixes.
//! - When: `Unit.OnStartBuild` — the moment a builder starts a `Physics.FlattenSkirt` unit
//!   that has no pad yet — so the pad lies under the whole build. An in-place upgrade inherits
//!   the old structure's entry and heading (`OnStartBuild` runs before `UpgradingState`
//!   destroys the old pad), so the pad does not change across upgrades. Map-placed units get
//!   theirs on creation (`ScenarioUtilities.lua`, `aibrain.lua`).
//! - Seraphim structures (not upgrades) run `CreateSeraphimBuildBaseThread`, which calls
//!   `CreateTarmac(true, true, true, false, false)` a second time at completion: a second pad
//!   with a fresh entry / heading roll on top of the first.
//! - `OnFailedToBeBuilt`: the pad is destroyed. `OnKilled`: all pads destroyed and one created
//!   again with the stored entry and heading and `lifeTime = DeathLifetime or 300` (seconds).
//!   `RemoveWhenDead` (false on every FA unit) would put the decals in the unit's trash.
//!
//! farust: [`PadTracker`] observes the world (build jobs and structures) and keeps one pad per
//! structure position; FA's two `Random` calls become a hash of the position and type, so every
//! peer and every replay draws the same pad without touching the sim RNG. The albedo is drawn
//! through the existing decal pipeline; FA's normal / glow decals are not (no decal path for
//! them exists in farust; see the Phase 219 open points).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::blueprint::Value;
use crate::scene::GpuVertex;
use crate::scmap::ScMap;
use crate::skirmish::Skirmish;

/// FA resolves a decal's relative texture name under this folder of `env.scd`.
pub const DECAL_DIR: &str = "env/common/decals/";
/// `currentBP.DeathLifetime or 300` (seconds).
pub const DEFAULT_DEATH_LIFETIME: f32 = 300.0;
/// FA's degrees-to-radians constant in `CreateTarmac` (`0.01745 * orient`).
pub const DEG_TO_RAD: f32 = 0.01745;
/// Half width of the camera-distance fade around an entry's `FadeOut` (as a fraction), the
/// same band the unit LOD switches use ([`crate::gpu_cull::LOD_BAND`]).
pub const FADE_BAND: f32 = 0.1;
/// Max pads left behind by dead structures (× the low-end budget scale, at least 16).
pub const DEAD_BUDGET: usize = 256;
/// The decal shader draws `texture alpha × 0.90 × vertex alpha` (shared with the map decals and
/// pinned by `shadows_off_uses_the_pre_phase_shaders`); pads pass `1 / 0.9` to draw FA's alpha.
pub const ALPHA_COMPENSATION: f32 = 1.0 / 0.9;
/// Pads lie under the dynamic marks (`decals::geometry` lifts those by 0.06 + 0.01 × kind).
const LIFT: f32 = 0.05;
/// Terrain-draped grid step of a pad (map units).
const GRID_STEP: f32 = 1.6;

/// Pads are drawn (`FARUST_TARMACS=0` turns them off, for before / after shots).
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_TARMACS").map_or(true, |v| v.trim() != "0"))
}

/// One `Display.Tarmacs` entry of a unit blueprint.
#[derive(Debug, Clone, PartialEq)]
pub struct TarmacBp {
    /// `Albedo` as written (e.g. `Tarmacs/Tar12x_01_albedo`).
    pub albedo: String,
    pub normal: Option<String>,
    pub glow: Option<String>,
    /// `Width` (decal size X) and `Length` (size Z), map units.
    pub width: f32,
    pub length: f32,
    /// `FadeOut`: the decal's LOD distance.
    pub fade_out: f32,
    /// `Orientations` in degrees (empty: heading 0).
    pub orientations: Vec<f32>,
    pub remove_when_dead: bool,
    /// `DeathLifetime or 300`, seconds.
    pub death_lifetime: f32,
}

/// The extractor: a unit blueprint's `Display.Tarmacs` entries, as FA would use them. Every FA
/// call site gates `CreateTarmac` on `Physics.FlattenSkirt`, so a blueprint without it has none;
/// entries without an albedo (`Albedo = ' '` on the XSC80xx civilian props, none on XRC2201)
/// draw nothing and are left out.
pub fn parse_tarmacs(bp: &Value) -> Vec<TarmacBp> {
    let flatten = bp.get("Physics").and_then(|p| p.get_bool("FlattenSkirt")) == Some(true);
    let Some(list) = bp.get("Display").and_then(|d| d.get("Tarmacs")).filter(|_| flatten) else {
        return Vec::new();
    };
    let name = |e: &Value, k: &str| e.get_str(k).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let num = |e: &Value, k: &str| e.get_f64(k).filter(|v| v.is_finite()).map(|v| v as f32);
    list.table_list()
        .into_iter()
        .filter_map(|e| {
            let albedo = name(e, "Albedo")?;
            let width = num(e, "Width").filter(|v| *v > 0.0)?;
            let length = num(e, "Length").filter(|v| *v > 0.0)?;
            let orientations = match e.get("Orientations") {
                Some(Value::Table { entries, .. }) => entries
                    .iter()
                    .filter(|x| x.key.is_none())
                    .filter_map(|x| match x.value {
                        Value::Number(n) if n.is_finite() => Some(n as f32),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some(TarmacBp {
                albedo,
                normal: name(e, "Normal"),
                glow: name(e, "Glow"),
                width,
                length,
                fade_out: num(e, "FadeOut").filter(|v| *v > 0.0).unwrap_or(0.0),
                orientations,
                remove_when_dead: e.get_bool("RemoveWhenDead").unwrap_or(false),
                death_lifetime: num(e, "DeathLifetime").filter(|v| *v > 0.0).unwrap_or(DEFAULT_DEATH_LIFETIME),
            })
        })
        .collect()
}

/// `CreateTarmac`'s faction: `{e=1, a=2, r=3, s=4}[string.sub(id, 2, 2)]` (FA ids are lower case).
pub fn faction_index(unit_id: &str) -> Option<usize> {
    match unit_id.as_bytes().get(1).map(u8::to_ascii_lowercase) {
        Some(b'e') => Some(1),
        Some(b'a') => Some(2),
        Some(b'r') => Some(3),
        Some(b's') => Some(4),
        _ => None,
    }
}

/// `lua/tarmacs.lua` `TarmacTable`: per faction (1–4) the terrain type name → suffix overrides.
pub fn parse_overrides(src: &str) -> BTreeMap<usize, BTreeMap<String, String>> {
    use crate::structure_idle::{Tok, close_of, tokenize};
    let t = tokenize(src);
    let mut out = BTreeMap::new();
    let Some(start) =
        t.windows(3).position(|w| w[0].is_id("TarmacTable") && w[1].is_sym("=") && w[2].is_sym("{")).map(|p| p + 2)
    else {
        return out;
    };
    let end = close_of(&t, start);
    let mut k = start + 1;
    while k < end {
        // `[N] = { Name = 'suffix', ... }`
        if let (Tok::Sym("["), Some(Tok::Num(n)), Some(Tok::Sym("]")), Some(Tok::Sym("=")), Some(Tok::Sym("{"))) =
            (&t[k], t.get(k + 1), t.get(k + 2), t.get(k + 3), t.get(k + 4))
        {
            let open = k + 4;
            let close = close_of(&t, open);
            let mut m = BTreeMap::new();
            let mut j = open + 1;
            while j + 2 < close + 1 {
                if let (Tok::Id(name), Some(Tok::Sym("=")), Some(Tok::Str(s))) = (&t[j], t.get(j + 1), t.get(j + 2)) {
                    m.insert(name.clone(), s.clone());
                    j += 3;
                } else {
                    j += 1;
                }
            }
            out.insert(*n as usize, m);
            k = close + 1;
        } else {
            k += 1;
        }
    }
    out
}

/// `lua/TerrainTypes.lua`: `TypeCode` → `Name` of every terrain type table.
pub fn parse_terrain_names(src: &str) -> BTreeMap<u8, String> {
    use crate::structure_idle::{Tok, tokenize};
    let t = tokenize(src);
    let mut out = BTreeMap::new();
    let mut depth = 0i32;
    // The last `Name = '…'` at each depth, paired with the `TypeCode` of the same table.
    let mut names: BTreeMap<i32, String> = BTreeMap::new();
    for (i, tok) in t.iter().enumerate() {
        match tok {
            Tok::Sym("{") => depth += 1,
            Tok::Sym("}") => {
                names.remove(&depth);
                depth -= 1;
            }
            Tok::Id(k) if t.get(i + 1).is_some_and(|x| x.is_sym("=")) => match (k.as_str(), t.get(i + 2)) {
                ("Name", Some(Tok::Str(s))) => {
                    names.insert(depth, s.clone());
                }
                ("TypeCode", Some(Tok::Num(n))) if (0.0..=255.0).contains(n) => {
                    if let Some(name) = names.get(&depth) {
                        out.insert(*n as u8, name.clone());
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    out
}

/// The texture an entry draws for `suffix`: `DECAL_DIR` + `albedo .. suffix` + `.dds`, lower case.
pub fn texture_path(albedo: &str, suffix: &str) -> String {
    let rel = format!("{albedo}{suffix}").replace('\\', "/");
    format!("{DECAL_DIR}{}.dds", rel.trim_start_matches('/').to_ascii_lowercase())
}

fn mix64(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The stand-in for FA's two `Random` rolls: a hash of the structure's position (sim units),
/// its type and the layer (`0` first pad, `1` the Seraphim completion pad). Same on every peer
/// and every replay; never touches the sim RNG.
pub fn roll_key(x: i64, y: i64, unit_type: &str, layer: u64) -> u64 {
    let mut h = mix64((x as u64) ^ mix64((y as u64).wrapping_add(0x9e37_79b9_7f4a_7c15)));
    for b in unit_type.bytes() {
        h = mix64(h ^ u64::from(b.to_ascii_uppercase()));
    }
    mix64(h ^ layer.wrapping_mul(0x2545_f491_4f6c_dd1d))
}

/// `(entry index, heading in radians)` for `key` over `entries` (FA: `Random(1, n)` for the
/// entry, then `Orientations[Random(1, m)] × 0.01745`, 0 without orientations).
pub fn choose(key: u64, entries: &[TarmacBp]) -> Option<(usize, f32)> {
    if entries.is_empty() {
        return None;
    }
    let e = (key % entries.len() as u64) as usize;
    let o = &entries[e].orientations;
    let yaw = if o.is_empty() { 0.0 } else { o[(mix64(key) % o.len() as u64) as usize] * DEG_TO_RAD };
    Some((e, yaw))
}

/// FA's tarmac data of one install: the blueprints' entries plus the terrain-variant tables.
#[derive(Debug, Clone, Default)]
pub struct TarmacRules {
    /// Upper-case unit id → its entries (only units that have any).
    pub book: BTreeMap<String, Arc<[TarmacBp]>>,
    /// `tarmacs.lua`: faction (1–4) → terrain name → suffix.
    pub overrides: BTreeMap<usize, BTreeMap<String, String>>,
    /// `TerrainTypes.lua`: type code → name.
    pub terrain_names: BTreeMap<u8, String>,
    /// The install's `gamedata` folder (textures are decoded from its `env.scd`).
    pub gamedata: Option<PathBuf>,
}

impl TarmacRules {
    /// Reads `tarmacs.lua` and `TerrainTypes.lua` from `lua.scd` for the entries in `book`.
    pub fn load(game_dir: &Path, book: BTreeMap<String, Arc<[TarmacBp]>>) -> Self {
        let gamedata = crate::scd::gamedata_dir(game_dir);
        let files = crate::scd::read_scd_matching(&gamedata.join("lua.scd"), |n| {
            let l = crate::effects::norm_asset_path(n);
            l == "lua/tarmacs.lua" || l == "lua/terraintypes.lua"
        })
        .unwrap_or_default();
        let mut rules = Self { book, gamedata: Some(gamedata), ..Self::default() };
        for (name, bytes) in files {
            let text = String::from_utf8_lossy(&bytes);
            match crate::effects::norm_asset_path(&name).as_str() {
                "lua/tarmacs.lua" => rules.overrides = parse_overrides(&text),
                "lua/terraintypes.lua" => rules.terrain_names = parse_terrain_names(&text),
                _ => {}
            }
        }
        rules
    }

    pub fn entries(&self, unit_type: &str) -> &[TarmacBp] {
        // Catalog ids are upper case already; only others pay for the copy (every unit, every tick).
        let hit = match self.book.get(unit_type) {
            Some(e) => Some(e),
            None if unit_type.bytes().any(|b| b.is_ascii_lowercase()) => self.book.get(&unit_type.to_ascii_uppercase()),
            None => None,
        };
        hit.map_or(&[], |e| e)
    }

    /// `GetTarmacType(faction, GetTerrainType(x, z).Name)` for a unit of `unit_type` on a cell of
    /// terrain type `code` ('' when nothing overrides it).
    pub fn suffix(&self, unit_type: &str, code: Option<u8>) -> &str {
        let (Some(f), Some(name)) = (faction_index(unit_type), code.and_then(|c| self.terrain_names.get(&c))) else {
            return "";
        };
        self.overrides.get(&f).and_then(|m| m.get(name)).map_or("", String::as_str)
    }

    /// Every texture a structure of the `factions` (`CreateTarmac` indices, empty = all) could
    /// draw on `scmap`: each entry's albedo with every suffix its faction maps one of the map's
    /// terrain types to (and the bare albedo).
    pub fn textures_for_map(&self, scmap: &ScMap, factions: &BTreeSet<usize>) -> BTreeSet<String> {
        let codes = scmap.terrain_type_codes();
        let mut out = BTreeSet::new();
        for (id, entries) in &self.book {
            if !factions.is_empty() && !faction_index(id).is_some_and(|f| factions.contains(&f)) {
                continue;
            }
            let mut suffixes: BTreeSet<&str> = codes.iter().map(|&c| self.suffix(id, Some(c))).collect();
            suffixes.insert("");
            for e in entries.iter() {
                for s in &suffixes {
                    out.insert(texture_path(&e.albedo, s));
                }
            }
        }
        out
    }
}

/// One pad as drawn: centre, half sizes (X = `Width`, Z = `Length`), heading, texture.
#[derive(Debug, Clone, PartialEq)]
pub struct Pad {
    pub x: f32,
    pub z: f32,
    pub half_w: f32,
    pub half_l: f32,
    pub yaw: f32,
    /// The entry's `Albedo` (before the terrain suffix).
    pub albedo: String,
    /// Texture path ([`texture_path`] with the cell's suffix); set by [`PadTracker::resolve`].
    pub texture: String,
    /// Ground height at the centre (set by [`PadTracker::resolve`]; the camera fade origin).
    pub y: f32,
    pub fade_out: f32,
}

#[derive(Debug, Clone)]
struct LivePad {
    unit_type: String,
    entry: TarmacBp,
    /// The first pad, plus the Seraphim completion pad.
    layers: Vec<Pad>,
    /// The structure exists (else only its build site).
    built: bool,
    /// An in-place upgrade was seen on this pad (FA's upgraded structure keeps one pad).
    upgraded: bool,
    /// `false`: not on land (FA's `GetCurrentLayer() != 'Land'`) — nothing drawn.
    on_land: Option<bool>,
}

#[derive(Debug, Clone)]
struct DeadPad {
    pad: Pad,
    died: u64,
    life_ticks: u64,
}

/// Pads of the structures in view of [`crate::decals::DecalTracker`] (presentation only).
#[derive(Debug, Clone, Default)]
pub struct PadTracker {
    rules: Option<Arc<TarmacRules>>,
    /// Structure position (sim units) → pad.
    live: BTreeMap<(i64, i64), LivePad>,
    dead: VecDeque<DeadPad>,
    last_tick: u64,
    /// Bumped whenever the set of pads or their life alpha changes.
    pub revision: u64,
}

impl PadTracker {
    pub fn rules(&self) -> Option<&Arc<TarmacRules>> {
        self.rules.as_ref()
    }

    /// Hands in the install's tarmac data (no-op when the same rules are already set).
    pub fn set_rules(&mut self, rules: Arc<TarmacRules>) {
        if self.rules.as_ref().is_some_and(|r| Arc::ptr_eq(r, &rules)) {
            return;
        }
        self.rules = Some(rules);
        self.reset();
    }

    /// Forgets every pad (replay seek, quickload) but keeps the rules.
    pub fn reset(&mut self) {
        self.live.clear();
        self.dead.clear();
        self.last_tick = 0;
        self.revision += 1;
    }

    pub fn live_len(&self) -> usize {
        self.live.values().filter(|p| p.on_land != Some(false)).map(|p| p.layers.len()).sum()
    }

    pub fn dead_len(&self) -> usize {
        self.dead.len()
    }

    /// Catches up with `w` at `tick`.
    pub fn observe(&mut self, w: &Skirmish, tick: u64) {
        let Some(rules) = self.rules.clone() else { return };
        if !enabled() {
            return;
        }
        self.last_tick = tick;
        let s = crate::sim::SCALE as f32;
        let mut changed = false;

        // Build sites (FA: `Unit.OnStartBuild`) and in-place upgrades; finished structures with a
        // pad. One pass over the live units (the two maps keep their own unit order).
        let mut sites: BTreeMap<(i64, i64), (&str, bool)> = BTreeMap::new();
        let mut built: BTreeMap<(i64, i64), &str> = BTreeMap::new();
        // Units of one type come in runs, so the last type's pad test is reused.
        let mut pad_memo: Option<(&str, bool)> = None;
        for u in w.units() {
            if let Some(job) = u.build.as_ref()
                && !rules.entries(&job.unit_type).is_empty()
            {
                let upgrade = matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Upgrade(_)));
                sites.entry((job.x, job.y)).or_insert((job.unit_type.as_str(), upgrade));
            }
            let has_pad = match pad_memo {
                Some((t, has)) if t == u.type_id.as_str() => has,
                _ => {
                    let has = !rules.entries(&u.type_id).is_empty();
                    pad_memo = Some((u.type_id.as_str(), has));
                    has
                }
            };
            if has_pad {
                built.insert((u.pos.x, u.pos.y), u.type_id.as_str());
            }
        }

        let new_pad = |key: (i64, i64), ty: &str, layer: u64| -> Option<(TarmacBp, Pad)> {
            let entries = rules.entries(ty);
            let (e, yaw) = choose(roll_key(key.0, key.1, ty, layer), entries)?;
            let entry = entries[e].clone();
            let pad = Pad {
                x: key.0 as f32 / s,
                z: key.1 as f32 / s,
                half_w: entry.width * 0.5,
                half_l: entry.length * 0.5,
                yaw,
                albedo: entry.albedo.clone(),
                texture: String::new(),
                y: 0.0,
                fade_out: entry.fade_out,
            };
            Some((entry, pad))
        };
        let seraphim = |ty: &str| faction_index(ty) == Some(4);

        // Sites first: a new site gets its pad at once; an upgrade keeps the structure's pad.
        for (&key, &(ty, upgrade)) in &sites {
            match self.live.get_mut(&key) {
                Some(p) => {
                    if upgrade && !p.upgraded {
                        // `UpgradingState` → `DestroyTarmac` of the old unit: the Seraphim
                        // completion pad goes, the inherited one stays.
                        p.upgraded = true;
                        p.layers.truncate(1);
                        changed = true;
                    }
                }
                None => {
                    if let Some((entry, pad)) = new_pad(key, ty, 0) {
                        self.live.insert(
                            key,
                            LivePad {
                                unit_type: ty.to_string(),
                                entry,
                                layers: vec![pad],
                                built: false,
                                upgraded: upgrade,
                                on_land: None,
                            },
                        );
                        changed = true;
                    }
                }
            }
        }
        // Structures: a finished site, or one first seen complete (map-placed, spawned, or seen
        // after a replay seek).
        for (&key, &ty) in &built {
            match self.live.get_mut(&key) {
                Some(p) => {
                    if !p.built {
                        p.built = true;
                        if seraphim(ty) && !p.upgraded && p.layers.len() == 1 {
                            // `CreateSeraphimBuildBaseThread` → a second `CreateTarmac` roll.
                            if let Some((_, pad)) = new_pad(key, ty, 1) {
                                p.layers.push(pad);
                            }
                        }
                        changed = true;
                    }
                }
                None => {
                    if let Some((entry, pad)) = new_pad(key, ty, 0) {
                        let mut layers = vec![pad];
                        if seraphim(ty)
                            && let Some((_, second)) = new_pad(key, ty, 1)
                        {
                            layers.push(second);
                        }
                        self.live.insert(
                            key,
                            LivePad {
                                unit_type: ty.to_string(),
                                entry,
                                layers,
                                built: true,
                                upgraded: false,
                                on_land: None,
                            },
                        );
                        changed = true;
                    }
                }
            }
        }
        // Gone: a site that did not become a structure failed (`OnFailedToBeBuilt`: the pad
        // goes); a structure that vanished was killed (`OnKilled`: one pad stays for
        // `DeathLifetime`, none with `RemoveWhenDead`).
        let gone: Vec<(i64, i64)> =
            self.live.keys().filter(|k| !sites.contains_key(k) && !built.contains_key(k)).copied().collect();
        for key in gone {
            let Some(p) = self.live.remove(&key) else { continue };
            changed = true;
            if !p.built || p.entry.remove_when_dead || p.on_land == Some(false) {
                continue;
            }
            let life_ticks = (p.entry.death_lifetime * crate::sim::TICK_HZ as f32).round().max(1.0) as u64;
            if let Some(first) = p.layers.into_iter().next() {
                self.dead.push_back(DeadPad { pad: first, died: tick, life_ticks });
            }
        }
        let cap = {
            let sc = crate::low_end::fx_scale();
            if sc >= 1.0 { DEAD_BUDGET } else { ((DEAD_BUDGET as f32 * sc) as usize).max(16) }
        };
        while self.dead.len() > cap {
            self.dead.pop_front();
            changed = true;
        }
        let before = self.dead.len();
        self.dead.retain(|d| tick.saturating_sub(d.died) < d.life_ticks);
        changed |= self.dead.len() != before;
        // Dead pads fade every few ticks.
        if changed || (!self.dead.is_empty() && tick.is_multiple_of(5)) {
            self.revision += 1;
        }
    }

    /// Resolves new pads against the map: FA's land-layer check and the terrain-variant texture.
    pub fn resolve(&mut self, scmap: &ScMap) {
        let Some(rules) = self.rules.clone() else { return };
        let mut changed = false;
        for p in self.live.values_mut().filter(|p| p.on_land.is_none()) {
            let (x, z) = (p.layers[0].x, p.layers[0].z);
            let ground = crate::scene::sample_scmap_height(scmap, x, z);
            p.on_land = Some(!(scmap.water.has_water && ground < scmap.water.elevation));
            let suffix = rules.suffix(&p.unit_type, scmap.terrain_type_at(x, z));
            for l in &mut p.layers {
                // Each layer keeps its own entry's albedo; the suffix is the cell's.
                l.texture = texture_path(&l.albedo, suffix);
                l.y = ground;
            }
            changed = true;
        }
        if changed {
            self.revision += 1;
        }
    }

    /// Every pad drawn now with its alpha before the camera fade: live ones at 1, dead ones
    /// fading over their `DeathLifetime` like the other timed marks (`(1 − age)^0.7`).
    pub fn pads(&self) -> Vec<(&Pad, f32)> {
        let live =
            self.live.values().filter(|p| p.on_land == Some(true)).flat_map(|p| p.layers.iter().map(|l| (l, 1.0)));
        let dead = self.dead.iter().map(|d| {
            let age = self.last_tick.saturating_sub(d.died) as f32 / d.life_ticks.max(1) as f32;
            (&d.pad, (1.0 - age).clamp(0.0, 1.0).powf(0.7))
        });
        live.chain(dead).collect()
    }
}

/// Camera-distance fade of a pad: 1 inside `FadeOut × (1 − band)`, 0 beyond `FadeOut × (1 +
/// band)` (FA's `lodParam`; `0` = never faded).
pub fn distance_fade(fade_out: f32, dist: f32) -> f32 {
    if fade_out <= 0.0 {
        return 1.0;
    }
    let (a, b) = (fade_out * (1.0 - FADE_BAND), fade_out * (1.0 + FADE_BAND));
    ((b - dist) / (b - a)).clamp(0.0, 1.0)
}

fn eye_distance(p: &Pad, eye: [f32; 3]) -> f32 {
    ((p.x - eye[0]).powi(2) + (p.y - eye[1]).powi(2) + (p.z - eye[2]).powi(2)).sqrt()
}

/// Quantised fades (16 steps) of `pads` seen from `eye`: geometry only needs rebuilding when
/// this changes.
pub fn fade_signature(pads: &[(&Pad, f32)], eye: [f32; 3]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for (p, _) in pads {
        let q = (distance_fade(p.fade_out, eye_distance(p, eye)) * 16.0).round() as u64;
        h = (h ^ q).wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Terrain-draped quads of `pads` grouped by texture (in `textures` order), alpha = life ×
/// camera fade × [`ALPHA_COMPENSATION`].
pub fn geometry(
    pads: &[(&Pad, f32)],
    textures: &[String],
    scmap: &ScMap,
    eye: [f32; 3],
) -> Vec<(Vec<GpuVertex>, Vec<u32>)> {
    let mut out: Vec<(Vec<GpuVertex>, Vec<u32>)> = vec![(Vec::new(), Vec::new()); textures.len()];
    let index: BTreeMap<&str, usize> = textures.iter().enumerate().map(|(i, t)| (t.as_str(), i)).collect();
    for (p, life) in pads {
        let Some(&ti) = index.get(p.texture.as_str()) else { continue };
        let alpha = life * distance_fade(p.fade_out, eye_distance(p, eye)) * ALPHA_COMPENSATION;
        if alpha <= 0.0 {
            continue;
        }
        let (v, idx) = &mut out[ti];
        let (sx, sz) = (p.half_w * 2.0, p.half_l * 2.0);
        let nx = ((sx / GRID_STEP).ceil() as u32).clamp(2, 16);
        let nz = ((sz / GRID_STEP).ceil() as u32).clamp(2, 16);
        let (sy, cy) = p.yaw.sin_cos();
        let Ok(base) = u32::try_from(v.len()) else { break };
        for iz in 0..=nz {
            let vv = iz as f32 / nz as f32;
            let lz = (vv - 0.5) * sz;
            for ix in 0..=nx {
                let u = ix as f32 / nx as f32;
                let lx = (u - 0.5) * sx;
                let wx = p.x + lx * cy + lz * sy;
                let wz = p.z - lx * sy + lz * cy;
                v.push(GpuVertex {
                    position: [wx, crate::scene::sample_scmap_height(scmap, wx, wz) + LIFT, wz],
                    normal: crate::scene::sample_scmap_normal(scmap, wx, wz),
                    uv: [u, vv],
                    color: [1.0, 1.0, 1.0, alpha],
                });
            }
        }
        let row = nx + 1;
        for iz in 0..nz {
            for ix in 0..nx {
                let c00 = base + iz * row + ix;
                idx.extend_from_slice(&[c00, c00 + row, c00 + 1, c00 + 1, c00 + row, c00 + row + 1]);
            }
        }
    }
    out
}

/// A tarmac texture path with its decoded image (`None` = missing in the install).
pub(crate) type DecodedTexture = (String, Option<crate::viewer::MippedRgba>);

/// Decodes `paths` from the install's `env.scd` and builds their mip chains on up to `threads`
/// threads (`None` = missing).
pub(crate) fn decode_textures(rules: &TarmacRules, paths: &[String], threads: usize) -> Vec<DecodedTexture> {
    let Some(gamedata) = rules.gamedata.as_deref() else {
        return paths.iter().map(|p| (p.clone(), None)).collect();
    };
    // One pass over the archive (each `read_scd_file_ci` re-reads its directory), then the
    // decodes and mip chains in parallel.
    let wanted: BTreeSet<&str> = paths.iter().map(String::as_str).collect();
    let files: BTreeMap<String, Vec<u8>> = crate::scd::read_scd_matching(&gamedata.join("env.scd"), |n| {
        wanted.contains(crate::effects::norm_asset_path(n).as_str())
    })
    .unwrap_or_default()
    .into_iter()
    .map(|(n, b)| (crate::effects::norm_asset_path(&n), b))
    .collect();
    let images = crate::jobs::par_map_ordered(paths, threads, |_, p| {
        let img = crate::dds_decode::decode_dds_rgba8(files.get(p)?).ok()?;
        Some(crate::viewer::MippedRgba::new(&img))
    });
    paths.iter().cloned().zip(images).collect()
}

/// Issue #50: textures a pad needs first in the middle of a match, decoded on a thread of their
/// own (one archive pass took 400 ms on the frame thread once). The pad shows as soon as its
/// texture is here.
#[derive(Default)]
pub(crate) struct LateTextures {
    running: Option<(Vec<String>, std::sync::mpsc::Receiver<Vec<DecodedTexture>>)>,
    ready: VecDeque<DecodedTexture>,
}

impl LateTextures {
    /// Asks for `missing`; a request made while another one runs is picked up by a later call.
    pub(crate) fn request(&mut self, rules: &Arc<TarmacRules>, missing: Vec<String>) {
        let rules = Arc::clone(rules);
        // One thread: nobody waits for it, and the frame and the sim keep their cores.
        self.request_with(missing, move |paths| decode_textures(&rules, paths, 1));
    }

    fn request_with(
        &mut self,
        mut missing: Vec<String>,
        decode: impl FnOnce(&[String]) -> Vec<DecodedTexture> + Send + 'static,
    ) {
        missing.retain(|p| !self.ready.iter().any(|(r, _)| r == p));
        if self.running.is_some() || missing.is_empty() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let paths = missing.clone();
        let spawned = std::thread::Builder::new().name("tarmac-decode".into()).spawn(move || {
            // The match may have ended meanwhile; then nobody listens.
            let _ = tx.send(decode(&paths));
        });
        // Without a thread the sender is gone, and `take_ready` files the paths as missing.
        if let Err(e) = spawned {
            eprintln!("[tarmacs] cannot start the decode thread: {e}");
        }
        self.running = Some((missing, rx));
    }

    /// The next finished texture (one per call, so a frame uploads at most one).
    pub(crate) fn take_ready(&mut self) -> Option<DecodedTexture> {
        use std::sync::mpsc::TryRecvError;
        if let Some((paths, rx)) = self.running.take() {
            match rx.try_recv() {
                Ok(done) => self.ready.extend(done),
                Err(TryRecvError::Empty) => self.running = Some((paths, rx)),
                // The decoder died: no pad with these textures, and no new try every frame.
                Err(TryRecvError::Disconnected) => self.ready.extend(paths.into_iter().map(|p| (p, None))),
            }
        }
        self.ready.pop_front()
    }

    /// A texture is on its way or waits for its upload (the caller keeps drawing frames).
    pub(crate) fn pending(&self) -> bool {
        self.running.is_some() || !self.ready.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;
    use crate::skirmish::Command;

    /// Polls like the frame loop does until a texture is there (at most 10 s).
    fn wait_ready(late: &mut LateTextures) -> DecodedTexture {
        for _ in 0..10_000 {
            if let Some(t) = late.take_ready() {
                return t;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("no texture after 10 s");
    }

    #[test]
    fn late_textures_never_block_and_come_one_at_a_time() {
        let mut late = LateTextures::default();
        assert!(!late.pending() && late.take_ready().is_none());
        let (go, gate) = std::sync::mpsc::channel::<()>();
        let none = |paths: &[String]| paths.iter().map(|p| (p.clone(), None)).collect::<Vec<_>>();
        late.request_with(vec!["a".into(), "b".into()], move |p| {
            gate.recv().expect("released");
            none(p)
        });
        // The decode is held back: the caller gets nothing, but is not held up either.
        assert!(late.take_ready().is_none() && late.pending());
        // Asked again while it runs (every frame does): no second decode.
        late.request_with(vec!["a".into(), "b".into(), "c".into()], |_| panic!("second decode"));
        go.send(()).expect("decoder waits");
        assert_eq!(wait_ready(&mut late).0, "a");
        // `b` is decoded and only waits for its upload: not asked for again.
        late.request_with(vec!["b".into()], |_| panic!("decoded twice"));
        assert_eq!(late.take_ready().map(|t| t.0).as_deref(), Some("b"));
        assert!(!late.pending());
        late.request_with(vec!["c".into()], none);
        assert_eq!(wait_ready(&mut late).0, "c");
    }

    #[test]
    fn a_dead_decoder_files_its_textures_as_missing() {
        let mut late = LateTextures::default();
        late.request_with(vec!["a".into()], |_| std::panic::resume_unwind(Box::new(())));
        let (path, img) = wait_ready(&mut late);
        assert!(path == "a" && img.is_none() && !late.pending());
    }

    const BP: &str = r#"UnitBlueprint {
        Display = {
            Tarmacs = {
                {
                    Albedo = 'Tarmacs/Tar8x_seraphim_01_albedo',
                    DeathLifetime = 200,
                    FadeOut = 150,
                    Length = 12.8,
                    Normal = 'Tarmacs/Tar8x_seraphim_01_normals',
                    Orientations = { 0, 90, 180, 270 },
                    RemoveWhenDead = false,
                    Width = 12,
                },
                { Albedo = ' ', FadeOut = 150, Length = 12.8, Width = 12.8 },
                { Albedo = 'Tarmacs/Tar6x_01_albedo', Length = 6.4, Width = 6.4, Orientations = {} },
            },
        },
        Physics = { FlattenSkirt = true },
    }"#;

    fn entry(albedo: &str, size: f32, death: f32) -> TarmacBp {
        TarmacBp {
            albedo: albedo.into(),
            normal: None,
            glow: None,
            width: size,
            length: size,
            fade_out: 150.0,
            orientations: vec![0.0, 90.0, 180.0, 270.0],
            remove_when_dead: false,
            death_lifetime: death,
        }
    }

    #[test]
    fn phase219_extractor_reads_display_tarmacs_like_create_tarmac() {
        let bp = crate::blueprint::parse_blueprint(BP).unwrap();
        let t = parse_tarmacs(&bp);
        assert_eq!(t.len(), 2, "the blank albedo entry draws nothing: {t:?}");
        assert_eq!(t[0].albedo, "Tarmacs/Tar8x_seraphim_01_albedo");
        assert_eq!(t[0].normal.as_deref(), Some("Tarmacs/Tar8x_seraphim_01_normals"));
        assert_eq!((t[0].width, t[0].length, t[0].fade_out), (12.0, 12.8, 150.0));
        assert_eq!(t[0].orientations, vec![0.0, 90.0, 180.0, 270.0]);
        assert_eq!(t[0].death_lifetime, 200.0);
        assert!(t[1].orientations.is_empty());
        assert_eq!(t[1].death_lifetime, DEFAULT_DEATH_LIFETIME, "`DeathLifetime or 300`");
        assert_eq!(t[1].fade_out, 0.0);
        // Every FA call site gates CreateTarmac on Physics.FlattenSkirt.
        let mobile =
            crate::blueprint::parse_blueprint(&BP.replace("FlattenSkirt = true", "FlattenSkirt = false")).unwrap();
        assert!(parse_tarmacs(&mobile).is_empty());
        // The display info carries them (render_prep's per-type assets).
        assert_eq!(crate::scene::parse_unit_display_info(&bp).tarmacs, t);
    }

    #[test]
    fn phase219_terrain_variants_follow_tarmacs_lua() {
        // Same shape as FA's `lua/tarmacs.lua` and `lua/TerrainTypes.lua` (own sample text).
        let tarmacs = r#"
            # header comment
            local TarmacTable = {
                --UEF
                [1] = { },
                [2] = { },
                [3] = { },
                [4] = { Dirt01 = '', Dirt07 = '_Desert', Snowy01 = '_Tundra', },
            }
            function GetTarmacType(factionIdx, terrainType, tarmacLayer)
                return TarmacTable[factionIdx][terrainType] or ''
            end"#;
        let types = r#"
            Types = {
                { Name = 'Default', TypeCode = 1, FXIdle = { Land = { Name = 'x' } } },
                { Name = 'Dirt01', Description = 'd', TypeCode = 2 },
                { Name = 'Dirt07', TypeCode = 7, Bumpiness = 0 },
                { Name = 'Snowy01', TypeCode = 200 },
            }"#;
        let rules = TarmacRules {
            overrides: parse_overrides(tarmacs),
            terrain_names: parse_terrain_names(types),
            ..TarmacRules::default()
        };
        assert_eq!(rules.overrides.len(), 4);
        assert_eq!(rules.terrain_names.get(&7).map(String::as_str), Some("Dirt07"));
        assert_eq!(rules.terrain_names.get(&1).map(String::as_str), Some("Default"), "nested Name is not the type's");
        assert_eq!(rules.suffix("XSB1101", Some(7)), "_Desert");
        assert_eq!(rules.suffix("xsb1101", Some(200)), "_Tundra");
        assert_eq!(rules.suffix("XSB1101", Some(2)), "");
        assert_eq!(rules.suffix("UEB1101", Some(7)), "", "only the Seraphim table names suffixes");
        assert_eq!(rules.suffix("XSB1101", None), "");
        assert_eq!(rules.suffix("XSB1101", Some(99)), "", "unknown codes keep the base texture");
        assert_eq!(
            texture_path("Tarmacs/Tar12x_seraphim_01_albedo", "_Desert"),
            "env/common/decals/tarmacs/tar12x_seraphim_01_albedo_desert.dds"
        );
        assert_eq!(faction_index("UEB0101"), Some(1));
        assert_eq!(faction_index("uab0101"), Some(2));
        assert_eq!(faction_index("URB0101"), Some(3));
        assert_eq!(faction_index("XSB0101"), Some(4));
        assert_eq!(faction_index("OPE6001"), None);
    }

    #[test]
    fn phase219_choice_is_a_stable_hash_over_fa_orientations() {
        let entries = vec![entry("Tarmacs/Tar8x_01_albedo", 12.8, 300.0)];
        let mut seen = BTreeSet::new();
        for i in 0..64i64 {
            let k = roll_key(i * 7 * SCALE, 40 * SCALE, "UEB0101", 0);
            let (e, yaw) = choose(k, &entries).unwrap();
            assert_eq!(e, 0);
            assert_eq!(choose(k, &entries), Some((e, yaw)), "same key, same pad");
            let q = (yaw / (90.0 * DEG_TO_RAD)).round();
            assert!((yaw - q * 90.0 * DEG_TO_RAD).abs() < 1e-5, "a quarter turn of FA's constant: {yaw}");
            seen.insert(q as i32);
        }
        assert_eq!(seen.len(), 4, "every orientation is drawn: {seen:?}");
        assert_ne!(roll_key(0, 0, "XSB0101", 0), roll_key(0, 0, "XSB0101", 1), "the Seraphim second roll differs");
        assert_eq!(roll_key(5, 6, "ueb0101", 0), roll_key(5, 6, "UEB0101", 0), "ids compare case-blind");
        let mut fixed = entries.clone();
        fixed[0].orientations.clear();
        assert_eq!(choose(3, &fixed).unwrap().1, 0.0, "no orientations: heading 0");
        let two = vec![entry("a", 6.4, 300.0), entry("b", 8.0, 300.0)];
        let picks: BTreeSet<usize> = (0..32u64).map(|k| choose(mix64(k), &two).unwrap().0).collect();
        assert_eq!(picks.len(), 2, "FA's Random(1, n) over the entries");
        assert_eq!(distance_fade(150.0, 100.0), 1.0);
        assert_eq!(distance_fade(150.0, 200.0), 0.0);
        assert!((distance_fade(150.0, 150.0) - 0.5).abs() < 1e-6);
        assert_eq!(distance_fade(0.0, 1e6), 1.0);
    }

    fn rules() -> Arc<TarmacRules> {
        let book = [
            ("RP", entry("Tarmacs/Tar8x_01_albedo", 8.0, 30.0)),
            ("RF", entry("Tarmacs/Tar12x_01_albedo", 12.8, 300.0)),
            ("RF2", entry("Tarmacs/Tar12x_cybran_01_albedo", 12.8, 300.0)),
            // Second id letter `s`: FA's faction 4 (Seraphim) for `CreateTarmac`.
            ("RSH", entry("Tarmacs/Tar6x_seraphim_01_albedo", 6.4, 300.0)),
        ]
        .into_iter()
        .map(|(id, e)| (id.to_string(), Arc::from(vec![e])))
        .collect();
        Arc::new(TarmacRules { book, ..TarmacRules::default() })
    }

    fn step(w: &mut Skirmish, t: &mut PadTracker, n: usize) {
        for _ in 0..n {
            w.step();
            t.observe(w, w.tick());
        }
    }

    #[test]
    fn phase219_pad_lies_from_build_start_and_stays_after_death_for_its_lifetime() {
        let mut w = crate::skirmish::tests::test_world(3);
        let mut t = PadTracker::default();
        t.set_rules(rules());
        let eng = w.spawn_unit(0, "RENG", (60 * SCALE, 60 * SCALE)).unwrap();
        let site = w.snap_build_pos("RP", 66 * SCALE, 60 * SCALE);
        w.issue(0, Command::Build { builder: eng, unit_type: "RP".into(), x: site.0, y: site.1, queue: false });
        let mut started = None;
        for _ in 0..600 {
            let (m, e) = w.army(0).map_or((0, 0), |a| (a.mass_cap, a.energy_cap));
            w.bench_set_resources(0, m, e);
            step(&mut w, &mut t, 1);
            let building = w.units().any(|u| u.build.is_some());
            if building && started.is_none() {
                started = Some(t.live.get(&site).cloned().expect("pad at build start"));
                assert!(!started.as_ref().unwrap().built);
                assert!(w.units().all(|u| u.type_id != "RP"), "the structure is not finished yet");
            }
            if w.units().any(|u| u.type_id == "RP") {
                break;
            }
        }
        let first = started.expect("the build started");
        let done = t.live.get(&site).expect("the pad stays at completion");
        assert!(done.built);
        assert_eq!(done.layers, first.layers, "same pad from build start to completion");
        assert_eq!(t.live_len(), 1, "no second layer outside the Seraphim thread");
        let rp = w.units().find(|u| u.type_id == "RP").unwrap().id;
        w.script_kill_unit(rp, None, None);
        step(&mut w, &mut t, 1);
        assert_eq!((t.live_len(), t.dead_len()), (0, 1), "OnKilled: one pad left behind");
        assert_eq!(t.dead[0].pad.yaw, first.layers[0].yaw, "the stored heading");
        assert_eq!(t.dead[0].life_ticks, 30 * crate::sim::TICK_HZ, "DeathLifetime");
        step(&mut w, &mut t, 150);
        let alpha = t.pads().iter().map(|p| p.1).next().unwrap();
        assert!(alpha > 0.0 && alpha < 1.0, "fading: {alpha}");
        step(&mut w, &mut t, 151);
        assert_eq!(t.dead_len(), 0, "gone after DeathLifetime");
    }

    #[test]
    fn phase219_failed_builds_upgrades_and_seraphim_second_roll() {
        let mut w = crate::skirmish::tests::test_world(4);
        let mut t = PadTracker::default();
        t.set_rules(rules());
        // A cancelled build: OnFailedToBeBuilt destroys the pad, nothing is left behind.
        let eng = w.spawn_unit(0, "RENG", (60 * SCALE, 60 * SCALE)).unwrap();
        let site = w.snap_build_pos("RF", 70 * SCALE, 60 * SCALE);
        w.issue(0, Command::Build { builder: eng, unit_type: "RF".into(), x: site.0, y: site.1, queue: false });
        for _ in 0..200 {
            step(&mut w, &mut t, 1);
            if t.live.contains_key(&site) {
                break;
            }
        }
        assert!(t.live.contains_key(&site), "pad at build start");
        w.issue(0, Command::Stop { units: vec![eng] });
        step(&mut w, &mut t, 2);
        assert!(w.units().all(|u| u.build.is_none()), "the stop cancelled the job");
        assert_eq!((t.live_len(), t.dead_len()), (0, 0), "a failed build leaves no pad");
        // An in-place upgrade keeps the old structure's pad (OnStartBuild inherits it).
        let fac = w.spawn_unit(0, "RF", (100 * SCALE, 100 * SCALE)).unwrap();
        let key = w.unit(fac).map(|u| (u.pos.x, u.pos.y)).unwrap();
        step(&mut w, &mut t, 1);
        let before = t.live.get(&key).unwrap().layers.clone();
        w.issue(0, Command::Upgrade { unit: fac, target_type: "RF2".into() });
        for _ in 0..3000 {
            let (m, e) = w.army(0).map_or((0, 0), |a| (a.mass_cap, a.energy_cap));
            w.bench_set_resources(0, m, e);
            step(&mut w, &mut t, 1);
            if w.unit(fac).is_some_and(|u| u.type_id == "RF2") {
                break;
            }
        }
        assert_eq!(w.unit(fac).map(|u| u.type_id.as_str()), Some("RF2"), "upgrade finished");
        step(&mut w, &mut t, 1);
        assert_eq!(t.live.get(&key).unwrap().layers, before, "the upgraded structure keeps its pad");
        // A Seraphim structure gets CreateSeraphimBuildBaseThread's second roll on top.
        w.spawn_unit(0, "RSH", (140 * SCALE, 100 * SCALE)).unwrap();
        step(&mut w, &mut t, 1);
        let sh = t.live.values().find(|p| p.unit_type == "RSH").unwrap();
        assert_eq!(sh.layers.len(), 2);
        assert_eq!(sh.layers[0].albedo, sh.layers[1].albedo);
        // A backward jump (replay seek) forgets the pads but keeps the rules.
        t.reset();
        assert_eq!(t.live_len(), 0);
        t.observe(&w, w.tick());
        assert!(t.live_len() >= 3, "pads come back from the world");
    }

    /// The real install: every FA structure with a pad resolves, its textures (with the
    /// Seraphim terrain variants of the stock maps) are in `env.scd`, and the stock maps'
    /// terrain grids hold known terrain type codes.
    #[test]
    fn phase219_install_tarmacs_resolve_against_fa_data() {
        let game_dir = crate::scd::default_game_dir();
        let gd = crate::scd::gamedata_dir(&game_dir);
        if !gd.join("units.scd").is_file() || !gd.join("env.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let files =
            crate::scd::read_scd_matching(&gd.join("units.scd"), |n| n.to_ascii_lowercase().ends_with("_unit.bp"))
                .unwrap_or_default();
        let mut book = BTreeMap::new();
        for (name, bytes) in &files {
            let Ok(bp) = crate::blueprint::parse_blueprint(&String::from_utf8_lossy(bytes)) else { continue };
            let t = parse_tarmacs(&bp);
            if !t.is_empty() {
                let id = crate::blueprint::unit_id_from_path(name).to_ascii_uppercase();
                book.insert(id, Arc::from(t));
            }
        }
        // 211 FlattenSkirt units declare a drawable pad (the 9 empty civilian ones and the
        // mobile OPE6001 have none).
        assert!(book.len() >= 200, "units with pads: {}", book.len());
        assert!(book.contains_key("UEB0101") && book.contains_key("XSB1101") && !book.contains_key("OPE6001"));
        let rules = TarmacRules::load(&game_dir, book);
        assert_eq!(rules.overrides.get(&4).and_then(|m| m.get("Dirt07")).map(String::as_str), Some("_Desert"));
        assert!(rules.terrain_names.len() > 40, "terrain types: {}", rules.terrain_names.len());
        let mut wanted = BTreeSet::new();
        for map_id in ["SCMP_001", "SCMP_009", "SCMP_016", "SCMP_026"] {
            let Ok(map) = crate::skirmish::MapContext::load(&game_dir, map_id) else { continue };
            let codes = map.scmap.terrain_type_codes();
            assert!(!codes.is_empty(), "{map_id}: terrain grid read");
            assert!(codes.iter().all(|c| rules.terrain_names.contains_key(c)), "{map_id}: unknown codes in {codes:?}");
            let tex = rules.textures_for_map(&map.scmap, &BTreeSet::new());
            let names: Vec<&str> =
                codes.iter().filter_map(|c| rules.terrain_names.get(c).map(String::as_str)).collect();
            eprintln!("{map_id}: terrain types {names:?} -> {} pad textures", tex.len());
            wanted.extend(tex);
        }
        assert!(wanted.len() >= 12, "{wanted:?}");
        eprintln!("{} units with pads, {} textures: {wanted:?}", rules.book.len(), wanted.len());
        for p in &wanted {
            assert!(crate::scd::read_scd_file_ci(&gd.join("env.scd"), p).is_ok(), "texture missing in env.scd: {p}");
        }
    }
}
