//! Phase 116: modder tools — `farust mod check DIR` (static checks of a blueprint / ability
//! mod) and `farust mod sandbox DIR UNIT` (a headless test match that shows what a unit's
//! abilities do). Neither changes the simulation: the sandbox drives a normal [`Skirmish`]
//! through ordinary commands and only refills its test army's storage.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::blueprint::Value;
use crate::mods::Mod;
use crate::pathfinding::PathGrid;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmySetup, BuffAffect, Catalog, Command, Role, Skirmish, UnitId, UnitType};

/// Enhancement keys the engine reads (anything else in an enhancement table is ignored).
pub const KNOWN_ENH_KEYS: &[&str] = &[
    "Slot",
    "Name",
    "Prerequisite",
    "RemoveEnhancements",
    "BuildCostMass",
    "BuildCostEnergy",
    "BuildTime",
    "Buffs",
    "Aura",
    "Auras",
    "NewHealth",
    "NewRegenRate",
    "NewBuildRate",
    "NewVisionRadius",
    "NewOmniRadius",
    "NewMaxRadius",
    "NewRateOfFire",
    "NewDamageRadius",
    "ZephyrDamageMod",
    "NewDamageMod",
    "AdditionalDamage",
    "ProductionPerSecondMass",
    "ProductionPerSecondEnergy",
    "ShieldMaxHealth",
    "ShieldSize",
    "ShieldRegenRate",
    "ShieldRegenStartTime",
    "ShieldRechargeTime",
    "ShieldEnergyDrainRechargeTime",
    "PersonalShield",
    "PassOverkillDamage",
    "MaintenanceConsumptionPerSecondEnergy",
    "MaintenanceActive",
    "CommandCaps",
    "RadarStealth",
    "Cloak",
    "RadarStealthFieldRadius",
    "CloakFieldRadius",
    "NewJammerRadius",
    "BuildableCategoryAdds",
    "Radius",
    "RegenPerSecond",
    "RegenCeiling",
    "RegenFloor",
    "MaxHealthFactor",
    "NewBiomassRadius",
    "NewRootReach",
    "NewBuildRange",
    "SporeCloudRadius",
    "NewHoldCap",
    "NewReclaimMultPct",
    "NewFieldRadius",
    "AddFieldSupply",
    "NewResidualSeconds",
    "TeleportNeedsField",
    "TeleportCooldown",
    "DroneSpawner",
];

const KNOWN_AURA_KEYS: &[&str] = &["Radius", "Period", "Categories", "Allies", "IncludeSelf", "Buffs"];
const KNOWN_BUFF_KEYS: &[&str] = &["Name", "BuffType", "Stacks", "Duration", "Affects", "DisplayName", "Description"];
const KNOWN_AFFECT_KEYS: &[&str] = &["Add", "Mult", "Ceil", "Floor", "Weapons"];

/// Result of [`check_mod`].
#[derive(Debug, Default)]
pub struct CheckReport {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

fn keyed(v: &Value) -> Vec<&str> {
    match v {
        Value::Table { entries, .. } => entries.iter().filter_map(|e| e.key.as_deref()).collect(),
        _ => Vec::new(),
    }
}

/// Levenshtein distance (short ASCII keys).
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) =
        (a.to_ascii_lowercase().chars().collect(), b.to_ascii_lowercase().chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            cur[j + 1] = (prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

fn suggest<'a>(key: &str, known: &[&'a str]) -> Option<&'a str> {
    known.iter().copied().filter(|k| edit_distance(key, k) <= 2).min_by_key(|k| edit_distance(key, k))
}

/// Context of one check: what the mod defines.
struct Ctx<'a> {
    rep: &'a mut CheckReport,
    /// The mod's `BuffBlueprint`s by name.
    buffs: &'a BTreeMap<String, Value>,
}

impl Ctx<'_> {
    fn unknown_keys(&mut self, at: &str, v: &Value, known: &[&str], ignored_ok: bool) {
        let mut ignored = Vec::new();
        for key in keyed(v) {
            if known.contains(&key) {
                continue;
            }
            match suggest(key, known) {
                Some(s) => self.rep.warnings.push(format!("{at}: unknown key '{key}' (did you mean '{s}'?)")),
                None if ignored_ok => ignored.push(key.to_string()),
                None => self.rep.warnings.push(format!("{at}: unknown key '{key}' is ignored by the engine")),
            }
        }
        if !ignored.is_empty() {
            self.rep
                .notes
                .push(format!("{at}: ignored by the engine (display / FA script keys): {}", ignored.join(", ")));
        }
    }

    /// An inline buff table or a `BuffBlueprint`; `labels` = weapon labels of the owning unit
    /// (`None` for a buff file: checked where it is used).
    fn buff_table(&mut self, at: &str, v: &Value, labels: Option<&BTreeSet<String>>) {
        self.unknown_keys(at, v, KNOWN_BUFF_KEYS, false);
        if let Some(s) = v.get_str("Stacks")
            && !matches!(s.to_ascii_uppercase().as_str(), "REPLACE" | "IGNORE" | "ALWAYS" | "STACKS")
        {
            self.rep.warnings.push(format!("{at}: Stacks '{s}' is not REPLACE / IGNORE / ALWAYS (treated as REPLACE)"));
        }
        let Some(aff) = v.get("Affects") else {
            self.rep.warnings.push(format!("{at}: no Affects — the buff does nothing"));
            return;
        };
        for (name, a) in aff.keyed_tables() {
            let Some(affect) = BuffAffect::parse(name) else {
                let all: Vec<&str> = BuffAffect::ALL.iter().map(|a| a.key()).collect();
                let hint = suggest(name, &all).map(|s| format!(" (did you mean '{s}'?)")).unwrap_or_default();
                self.rep.warnings.push(format!("{at}: affect '{name}' is not modelled and is ignored{hint}"));
                continue;
            };
            self.unknown_keys(&format!("{at}.Affects.{name}"), a, KNOWN_AFFECT_KEYS, false);
            self.weapon_filter(&format!("{at}.Affects.{name}"), affect, a, labels);
        }
    }

    /// The `Weapons` filter of one affect entry; `labels` = weapon labels of the unit the buff
    /// lands on (`None`: unknown, e.g. aura receivers or a buff file on its own).
    fn weapon_filter(&mut self, at: &str, affect: BuffAffect, a: &Value, labels: Option<&BTreeSet<String>>) {
        let mut weapons = a.get("Weapons").map(Value::string_list).unwrap_or_default();
        if let Some(w) = a.get_str("Weapons") {
            weapons.push(w.to_string());
        }
        if !weapons.is_empty() && !affect.is_weapon() {
            self.rep.warnings.push(format!("{at}: Weapons only applies to weapon affects"));
        }
        if let Some(labels) = labels {
            for w in weapons.iter().filter(|w| !labels.contains(*w)) {
                self.rep.warnings.push(format!("{at}: no weapon labelled '{w}' on this unit"));
            }
        }
    }

    /// Checks a `Buffs = { 'Name', { inline }, .. }` list (entries in order) and returns every
    /// resolved buff table with a label for messages. Named buffs are checked against `labels`
    /// here (their file was checked on its own); inline ones fully.
    fn buff_refs(&mut self, at: &str, v: Option<&Value>, labels: Option<&BTreeSet<String>>) -> Vec<(String, Value)> {
        let Some(v) = v else { return Vec::new() };
        let items: Vec<&Value> = match v {
            Value::Table { entries, .. } => entries.iter().filter(|e| e.key.is_none()).map(|e| &e.value).collect(),
            other => vec![other],
        };
        let mut out = Vec::new();
        for (i, item) in items.into_iter().enumerate() {
            match item {
                Value::Str(n) => match self.buffs.get(n).cloned() {
                    None => self.rep.errors.push(format!(
                        "{at}[{i}]: buff '{n}' is not defined (add a `BuffBlueprint {{ Name = '{n}', .. }}` file under units/)"
                    )),
                    Some(b) => {
                        let bat = format!("{at}[{i}] ('{n}')");
                        if let Some(aff) = b.get("Affects") {
                            for (name, a) in aff.keyed_tables() {
                                // The file itself was checked already: only the labels here.
                                if let (Some(_), Some(labels)) = (BuffAffect::parse(name), labels) {
                                    let mut ws = a.get("Weapons").map(Value::string_list).unwrap_or_default();
                                    ws.extend(a.get_str("Weapons").map(str::to_string));
                                    for w in ws.iter().filter(|w| !labels.contains(*w)) {
                                        self.rep.warnings.push(format!(
                                            "{bat}.Affects.{name}: no weapon labelled '{w}' on this unit"
                                        ));
                                    }
                                }
                            }
                        }
                        out.push((bat, b));
                    }
                },
                t @ Value::Table { .. } => {
                    let bat = format!("{at}[{i}]");
                    self.buff_table(&bat, t, labels);
                    out.push((bat, t.clone()));
                }
                other => self.rep.errors.push(format!("{at}[{i}]: expected a buff name or table, got {other:?}")),
            }
        }
        out
    }

    fn auras(&mut self, at: &str, v: &Value) {
        let mut list: Vec<(String, &Value)> = Vec::new();
        if let Some(a) = v.get("Aura") {
            list.push((format!("{at}.Aura"), a));
        }
        if let Some(a) = v.get("Auras") {
            for (i, t) in a.table_list().into_iter().enumerate() {
                list.push((format!("{at}.Auras[{i}]"), t));
            }
        }
        for (where_, a) in list {
            self.unknown_keys(&where_, a, KNOWN_AURA_KEYS, false);
            // Aura buffs land on other units: their weapon labels are unknown here.
            let buffs = self.buff_refs(&format!("{where_}.Buffs"), a.get("Buffs"), None);
            if a.get_f64("Radius").unwrap_or(0.0) <= 0.0 || buffs.is_empty() {
                self.rep.errors.push(format!("{where_}: an aura needs Radius > 0 and Buffs — this one is ignored"));
            }
            let period = a.get_f64("Period").unwrap_or(5.0);
            for (bat, b) in &buffs {
                let d = b.get_f64("Duration").unwrap_or(-1.0);
                if d > 0.0 && d < period {
                    self.rep.warnings.push(format!(
                        "{bat}: the buff lasts {d} s but {where_} re-applies it only every {period} s (it flickers)"
                    ));
                }
            }
        }
    }

    fn unit(&mut self, id: &str, root: &Value) {
        let at = id.to_string();
        let weapons = root.get("Weapon").map(Value::table_list).unwrap_or_default();
        let labels: BTreeSet<String> = weapons.iter().filter_map(|w| w.get_str("Label").map(str::to_string)).collect();
        self.auras(&at, root);
        let enh = root.get("Enhancements");
        let enh_names: BTreeSet<String> = enh
            .map(|e| e.keyed_tables().into_iter().map(|(n, _)| n.to_string()).filter(|n| n != "Slots").collect())
            .unwrap_or_default();
        for (i, w) in weapons.iter().enumerate() {
            let wat = format!("{at}.Weapon[{}]", w.get_str("Label").map_or(i.to_string(), str::to_string));
            if let Some(e) = w.get_str("EnabledByEnhancement")
                && !enh_names.contains(e)
            {
                self.rep.errors.push(format!("{wat}: EnabledByEnhancement '{e}' is not an enhancement of {id}"));
            }
            if w.get_bool("ManualFire") == Some(true)
                && w.get_bool("CountedProjectile") == Some(true)
                && w.get_f64("Damage").unwrap_or(0.0) <= 0.0
                && w.get_f64("NukeInnerRingDamage").unwrap_or(0.0) <= 0.0
            {
                self.rep.errors.push(format!("{wat}: a missile launcher needs Damage > 0"));
            }
        }
        let Some(enh) = enh else { return };
        let slots: BTreeSet<String> =
            enh.get("Slots").map(|s| keyed(s).into_iter().map(str::to_string).collect()).unwrap_or_default();
        for (name, e) in enh.keyed_tables() {
            if name == "Slots" {
                continue;
            }
            let eat = format!("{at}.Enhancements.{name}");
            self.unknown_keys(&eat, e, KNOWN_ENH_KEYS, true);
            let slot = e.get_str("Slot").unwrap_or("Back");
            if !slots.is_empty() && !slots.contains(slot) {
                self.rep.warnings.push(format!("{eat}: Slot '{slot}' is not in Enhancements.Slots"));
            }
            if let Some(p) = e.get_str("Prerequisite").filter(|p| !p.is_empty())
                && !enh_names.contains(p)
            {
                self.rep.errors.push(format!("{eat}: Prerequisite '{p}' is not an enhancement of {id}"));
            }
            for r in e.get("RemoveEnhancements").map(Value::string_list).unwrap_or_default() {
                if !enh_names.contains(&r) {
                    self.rep.warnings.push(format!("{eat}: RemoveEnhancements names unknown '{r}'"));
                }
            }
            if e.get_f64("BuildTime").unwrap_or(0.0) <= 0.0 {
                self.rep.warnings.push(format!("{eat}: no BuildTime (installs almost instantly)"));
            }
            self.buff_refs(&format!("{eat}.Buffs"), e.get("Buffs"), Some(&labels));
            self.auras(&eat, e);
            let caps_teleport = e.get("CommandCaps").and_then(|c| c.get_bool("RULEUCC_Teleport")).unwrap_or(false);
            if caps_teleport || name == "Teleporter" {
                let econ = root.get("Economy");
                let has_mods = ["TeleportEnergyMod", "TeleportMassMod", "TeleportTimeMod"]
                    .iter()
                    .any(|k| econ.and_then(|x| x.get_f64(k)).is_some());
                if !has_mods {
                    self.rep.notes.push(format!(
                        "{eat}: teleport uses FA's default cost (Economy.TeleportEnergyMod / TeleportMassMod / TeleportTimeMod = 0.01)"
                    ));
                }
            }
        }
    }
}

/// Static checks of a mod folder. With `game_dir` holding FA data, the mod is also loaded into
/// the real catalog (merge targets, roster) — `None` or a missing install skips that part.
pub fn check_mod(dir: &Path, game_dir: Option<&Path>) -> Result<CheckReport, String> {
    let m = Mod::load_dir(dir)?;
    let mut rep = CheckReport::default();
    rep.notes.push(format!("mod {} — {} blueprint file(s)", m.identity(), m.files.len()));
    if !dir.join("mod_info.lua").is_file() {
        rep.warnings.push("no mod_info.lua: the folder name is used as name and uid, version 1".into());
    }
    if let Err(e) = crate::mod_index::manifest(&m) {
        rep.errors.push(format!("mod_info.lua: {e}"));
    }
    if !crate::mod_index::valid_uid(&m.uid) {
        rep.errors.push(format!("mod_info.lua: uid '{}' cannot be published (a-z 0-9 . _ -, 1–64 characters)", m.uid));
    }
    if m.author.is_empty() || m.description.is_empty() {
        rep.warnings.push("mod_info.lua: author / description missing (shown in the mod manager and the index)".into());
    }
    // Parse every file on its own, so one bad file does not hide the others.
    let mut units: Vec<(String, Value)> = Vec::new();
    let mut buffs: BTreeMap<String, (String, Value)> = BTreeMap::new();
    for (path, text) in &m.files {
        match crate::blueprint::parse_any_blueprint(text) {
            Err(e) => rep.errors.push(format!("{path}: {e}")),
            Ok((Some(c), root)) if c == "BuffBlueprint" => match root.get_str("Name").filter(|s| !s.is_empty()) {
                None => rep.errors.push(format!("{path}: BuffBlueprint without a Name")),
                Some(n) => {
                    if let Some((other, _)) = buffs.get(n) {
                        rep.warnings
                            .push(format!("{path}: buff '{n}' is also defined in {other} (the later file wins)"));
                    }
                    buffs.insert(n.to_string(), (path.clone(), root.clone()));
                }
            },
            Ok((Some(c), _)) if c == "FactionBlueprint" => {
                rep.notes.push(format!("{path}: faction definition (check it with `farust faction check`)"))
            }
            Ok((_, root)) => {
                let id = root
                    .get_str("BlueprintId")
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::blueprint::unit_id_from_path(path))
                    .to_ascii_uppercase();
                units.push((id, root));
            }
        }
    }
    let named: BTreeMap<String, Value> = buffs.iter().map(|(n, (_, v))| (n.clone(), v.clone())).collect();
    let mut ctx = Ctx { rep: &mut rep, buffs: &named };
    for (n, (path, root)) in &buffs {
        ctx.buff_table(&format!("{path} ({n})"), root, None);
    }
    for (id, root) in &units {
        ctx.unit(id, root);
    }
    rep.notes.push(format!("{} unit blueprint(s), {} buff(s)", units.len(), buffs.len()));
    if let Some(gd) = game_dir
        && crate::scd::gamedata_dir(gd).join("units.scd").is_file()
        && rep.errors.is_empty()
    {
        match Catalog::load_with_mods(gd, std::slice::from_ref(&m)) {
            Err(e) => rep.errors.push(format!("loading the mod on the FA catalog: {e}")),
            Ok(cat) => {
                for (id, root) in &units {
                    if root.get_bool("Merge") == Some(true) {
                        rep.notes.push(format!("{id}: merged into the FA blueprint"));
                    } else if cat.get(id).is_some() {
                        rep.notes.push(format!("{id}: playable (in the roster)"));
                    } else {
                        rep.warnings.push(format!(
                            "{id}: nothing can build it (no matching BUILTBY… category + faction category) — only missions and `mod sandbox` can spawn it"
                        ));
                    }
                }
            }
        }
    } else if game_dir.is_some() {
        rep.notes.push(if rep.errors.is_empty() {
            "no Forged Alliance data found: catalog checks (merge targets, roster) skipped".into()
        } else {
            "catalog checks (merge targets, roster) run once the errors above are fixed".into()
        });
    }
    Ok(rep)
}

// ---------------------------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------------------------

/// Options of a sandbox run.
#[derive(Debug, Clone)]
pub struct SandboxOpts {
    pub unit: String,
    pub enhance: Vec<String>,
    /// `(type, count)` of own units around the test unit.
    pub with: Vec<(String, u32)>,
    /// `(type, count)` of enemy units `distance` away.
    pub vs: Vec<(String, u32)>,
    pub distance: i64,
    pub seconds: u64,
    pub every: u64,
    /// Teleport target (world units) once every enhancement is installed.
    pub teleport: Option<(i64, i64)>,
    /// Fire stored missiles at the nearest enemy.
    pub launch: bool,
    pub seed: u64,
}

impl Default for SandboxOpts {
    fn default() -> Self {
        Self {
            unit: String::new(),
            enhance: Vec::new(),
            with: Vec::new(),
            vs: Vec::new(),
            distance: 30,
            seconds: 60,
            every: 5,
            teleport: None,
            launch: false,
            seed: 1,
        }
    }
}

/// What a sandbox run ended with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxResult {
    pub installed: Vec<String>,
    pub teleported: bool,
    pub missiles_fired: u32,
    pub enemies_left: usize,
    pub enemies_total: usize,
    pub unit_alive: bool,
    /// Distinct buff names seen on own units (test unit and `with` units).
    pub buffs_seen: BTreeSet<String>,
    pub hash: u64,
    pub ticks: u64,
}

fn parse_group(s: &str) -> Result<(String, u32), String> {
    let (ty, n) = match s.rsplit_once('x') {
        Some((t, n)) if !t.is_empty() && n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => {
            (t, n.parse::<u32>().map_err(|_| format!("bad count in '{s}'"))?)
        }
        _ => (s, 1),
    };
    if !(1..=50).contains(&n) {
        return Err(format!("'{s}': count must be 1..50"));
    }
    Ok((ty.to_ascii_uppercase(), n))
}

/// `TYPE[xN][,TYPE[xN]..]`.
pub fn parse_groups(s: &str) -> Result<Vec<(String, u32)>, String> {
    s.split(',').filter(|p| !p.trim().is_empty()).map(|p| parse_group(p.trim())).collect()
}

/// Adds the mod's unit `id` to `cat` when it is not on any roster (a unit only missions spawn).
pub fn ensure_unit(cat: &mut Catalog, m: &Mod, id: &str) -> Result<(), String> {
    if cat.get(id).is_some() {
        return Ok(());
    }
    let roots = m.blueprints()?;
    let root = roots
        .iter()
        .find(|(rid, _)| rid.eq_ignore_ascii_case(id))
        .map(|(_, r)| r)
        .ok_or_else(|| format!("unit '{id}' is neither in the catalog nor a blueprint of mod '{}'", m.name))?;
    let cats = root.get("Categories").map(Value::string_list).unwrap_or_default();
    if cats.iter().any(|c| c.eq_ignore_ascii_case("STRUCTURE")) {
        return Err(format!(
            "structure '{id}' is not on any roster: give it the BUILTBY… and faction categories (see the ability guide)"
        ));
    }
    cat.types.insert(id.to_string(), UnitType::from_blueprint(id, Role::Mobile, root));
    Ok(())
}

fn fmt_world(v: i64) -> String {
    let w = v as f64 / SCALE as f64;
    let t = format!("{w:.2}");
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Weapon labels of a live unit, in `Unit::weapons` order (base weapons, then the installed
/// enhancement weapons in blueprint order).
fn weapon_labels(t: &UnitType, installed: &[String]) -> Vec<String> {
    let mut v: Vec<String> = t.weapons.iter().map(|w| w.label.clone()).collect();
    v.extend(t.ext.enh_weapons.iter().filter(|(e, _)| installed.contains(e)).map(|(_, w)| w.label.clone()));
    v
}

/// One status line; `fired` = fire cycles counted per weapon index (test unit only).
fn describe_unit(w: &Skirmish, id: UnitId, fired: Option<&[u32]>) -> String {
    let Some(u) = w.unit(id) else { return "destroyed".into() };
    let t = w.catalog().get(&u.type_id);
    let installed: Vec<String> = u.enh.installed.iter().map(|(_, n)| n.clone()).collect();
    let labels = t.map(|t| weapon_labels(t, &installed)).unwrap_or_default();
    let mut s = format!("hp {}/{}", fmt_world(u.hp), fmt_world(u.max_hp));
    if u.shield_max_hp > 0 {
        s += &format!(" shield {}/{}", fmt_world(u.shield_hp), fmt_world(u.shield_max_hp));
    }
    if u.enh.regen_per_tick != 0 {
        s += &format!(" regen {}/s", fmt_world(u.enh.regen_per_tick * TICK_HZ as i64));
    }
    s += &format!(" speed {} vision {}", fmt_world(u.speed * TICK_HZ as i64), fmt_world(u.vision_radius));
    let upkeep = u.enh.upkeep_per_tick + if u.shield_max_hp > 0 { u.shield_upkeep } else { 0 };
    if upkeep > 0 {
        s += &format!(" upkeep {} E/s", fmt_world(upkeep * TICK_HZ as i64));
    }
    let ws: Vec<String> = u
        .weapons
        .iter()
        .enumerate()
        .map(|(i, wp)| {
            let label = labels.get(i).cloned().unwrap_or_else(|| format!("#{i}"));
            let range = (wp.range_sq as f64).sqrt() as i64;
            let rof = if wp.reset > 0 { TICK_HZ as f64 / wp.reset as f64 } else { 0.0 };
            let mut d = format!("{label} dmg {} rng {} {rof:.2}/s", fmt_world(wp.damage), fmt_world(range));
            if let Some(n) = fired.and_then(|f| f.get(i)) {
                d += &format!(" fired {n}");
            }
            d
        })
        .collect();
    if !ws.is_empty() {
        s += &format!(" | {}", ws.join(", "));
    }
    let buffs: BTreeSet<&str> = u.buffs.iter().map(|b| b.def.name.as_str()).collect();
    if !buffs.is_empty() {
        s += &format!(" | buffs {}", buffs.into_iter().collect::<Vec<_>>().join(","));
    }
    let mut flags = Vec::new();
    if u.cloaked {
        flags.push("cloaked".to_string());
    }
    if u.radar_stealth {
        flags.push("radar-stealth".into());
    }
    if u.teleport_progress > 0 {
        flags.push(format!("teleport charging {} ticks", u.teleport_progress));
    }
    if u.enh.missile.is_some() || u.silo_missiles > 0 {
        flags.push(format!("missiles {}", u.silo_missiles));
    }
    if u.stunned > 0 {
        flags.push("stunned".into());
    }
    if !flags.is_empty() {
        s += &format!(" | {}", flags.join(", "));
    }
    s
}

/// Runs the sandbox on `cat` (which must contain the unit and every group type).
pub fn run_sandbox(cat: Catalog, o: &SandboxOpts, out: &mut dyn FnMut(String)) -> Result<SandboxResult, String> {
    let u = SCALE;
    let size = 512;
    for ty in std::iter::once(&o.unit).chain(o.with.iter().map(|(t, _)| t)).chain(o.vs.iter().map(|(t, _)| t)) {
        if cat.get(ty).is_none() {
            return Err(format!("unknown unit type '{ty}' (not in the catalog)"));
        }
    }
    let spec = cat.get(&o.unit).unwrap();
    for e in &o.enhance {
        if spec.ext.enhancements.iter().all(|x| &x.name != e) {
            let names: Vec<&str> = spec.ext.enhancements.iter().map(|x| x.name.as_str()).collect();
            return Err(format!("{} has no enhancement '{e}' (it has: {})", o.unit, names.join(", ")));
        }
    }
    let setups = [
        ArmySetup { name: "ARMY_1".into(), faction: 0, start: (20 * u, 20 * u), team: 0 },
        ArmySetup { name: "ARMY_2".into(), faction: 1.min(cat.factions.len() - 1), start: (490 * u, 490 * u), team: 1 },
    ];
    let mut w = Skirmish::new(cat, PathGrid::new(128, 128, 4 * u), (size * u, size * u), vec![], &setups, o.seed)?;
    let fill = |w: &mut Skirmish| {
        let a = &mut w.armies_mut()[0];
        a.mass_cap = a.mass_cap.max(1_000_000 * u);
        a.energy_cap = a.energy_cap.max(10_000_000 * u);
        a.mass = a.mass_cap;
        a.energy = a.energy_cap;
    };
    fill(&mut w);
    let home = (200 * u, 256 * u);
    let hero = w.spawn_unit(0, &o.unit, home).ok_or_else(|| format!("cannot spawn {}", o.unit))?;
    let mut allies = Vec::new();
    let mut k = 0i64;
    for (ty, n) in &o.with {
        for _ in 0..*n {
            let (dx, dz) = ((k % 5 - 2) * 4, -8 - (k / 5) * 4);
            allies.push(w.spawn_unit(0, ty, (home.0 + dx * u, home.1 + dz * u)).ok_or(format!("cannot spawn {ty}"))?);
            k += 1;
        }
    }
    let mut enemies = Vec::new();
    let mut k = 0i64;
    for (ty, n) in &o.vs {
        for _ in 0..*n {
            let (dx, dz) = ((k / 5) * 4, (k % 5 - 2) * 4);
            let at = (home.0 + (o.distance + dx) * u, home.1 + dz * u);
            enemies.push(w.spawn_unit(1, ty, at).ok_or(format!("cannot spawn {ty}"))?);
            k += 1;
        }
    }
    if !enemies.is_empty() {
        // The enemies come to the test unit (attack-move); own units hold position.
        w.apply_command_direct(1, Command::AttackMove { units: enemies.clone(), x: home.0, y: home.1, queue: false });
    }
    out(format!(
        "sandbox: {} for army 0 at {},{} (unlimited mass / energy){}{}",
        o.unit,
        fmt_world(home.0),
        fmt_world(home.1),
        if allies.is_empty() { String::new() } else { format!(", {} own unit(s) around it", allies.len()) },
        if enemies.is_empty() {
            String::new()
        } else {
            format!(", {} enemy unit(s) attack-moving in from {} to the east", enemies.len(), o.distance)
        }
    ));
    out(format!("t=0s  {}", describe_unit(&w, hero, None)));
    let mut queue: std::collections::VecDeque<String> = o.enhance.iter().cloned().collect();
    let mut pending: Option<String> = None;
    let mut installed = Vec::new();
    let mut teleport_sent = false;
    let mut teleported = false;
    let mut fired = 0u32;
    let mut shots: Vec<u32> = Vec::new();
    let mut cooldowns: Vec<u32> = Vec::new();
    let mut buffs_seen = BTreeSet::new();
    let total = o.seconds * TICK_HZ;
    let every = o.every.max(1) * TICK_HZ;
    let now = |w: &Skirmish| format!("{:.1}", w.tick() as f64 / TICK_HZ as f64);
    while w.tick() < total {
        fill(&mut w);
        let Some(h) = w.unit(hero) else {
            out(format!("t={}s  {} destroyed", now(&w), o.unit));
            break;
        };
        let (hpos, missiles) = ((h.pos.x, h.pos.y), h.silo_missiles);
        if pending.is_none()
            && let Some(next) = queue.pop_front()
        {
            if !w.apply_command_direct(0, Command::Enhance { unit: hero, name: next.clone() }) {
                return Err(format!("the engine refused enhancement '{next}' (prerequisite / slot?)"));
            }
            out(format!("t={}s  installing {next}", now(&w)));
            pending = Some(next);
        }
        if let Some((x, z)) = o.teleport
            && !teleport_sent
            && pending.is_none()
            && queue.is_empty()
        {
            let ok = w.apply_command_direct(0, Command::Teleport { units: vec![hero], x: x * u, y: z * u });
            out(format!(
                "t={}s  teleport to {x},{z}: {}",
                now(&w),
                if ok { "charging" } else { "refused (the unit cannot teleport / out of range)" }
            ));
            teleport_sent = true;
        }
        if o.launch && missiles > 0 {
            let target = enemies.iter().filter_map(|e| w.unit(*e)).map(|e| (e.pos.x, e.pos.y)).next();
            if let Some((x, y)) = target
                && w.apply_command_direct(0, Command::LaunchMissile { unit: hero, x, y })
            {
                fired += 1;
                out(format!("t={}s  missile launched", now(&w)));
            }
        }
        for id in std::iter::once(hero).chain(allies.iter().copied()) {
            if let Some(x) = w.unit(id) {
                buffs_seen.extend(x.buffs.iter().map(|b| b.def.name.clone()));
            }
        }
        w.step();
        // Events of this tick first, then the periodic status line.
        if let Some(h) = w.unit(hero) {
            // A weapon's cooldown jumps up when it fires: count fire cycles per weapon.
            shots.resize(h.weapons.len(), 0);
            cooldowns.resize(h.weapons.len(), 0);
            for (k, wp) in h.weapons.iter().enumerate() {
                if wp.cooldown > cooldowns[k] {
                    shots[k] += 1;
                }
                cooldowns[k] = wp.cooldown;
            }
            let have = h.enh.installed.iter().any(|(_, n)| Some(n) == pending.as_ref());
            if have && let Some(p) = pending.take() {
                out(format!("t={}s  installed {p}: {}", now(&w), describe_unit(&w, hero, None)));
                installed.push(p);
            }
            if teleport_sent
                && !teleported
                && let Some((x, z)) = o.teleport
                && (h.pos.x - x * u).abs() <= 2 * u
                && (h.pos.y - z * u).abs() <= 2 * u
                && (hpos.0 - x * u).abs() > 2 * u
            {
                out(format!("t={}s  arrived at {x},{z}", now(&w)));
                teleported = true;
            }
        }
        if w.tick() % every == 0 {
            let mut line = format!("t={}s  {}", w.tick() / TICK_HZ, describe_unit(&w, hero, Some(&shots)));
            if !allies.is_empty() {
                let live: Vec<_> = allies.iter().filter_map(|a| w.unit(*a)).collect();
                let buffed = live.iter().filter(|a| !a.buffs.is_empty()).count();
                let names: BTreeSet<&str> =
                    live.iter().flat_map(|a| a.buffs.iter().map(|b| b.def.name.as_str())).collect();
                line += &format!(
                    "\n        own: {}/{} alive, {buffed} buffed{}",
                    live.len(),
                    allies.len(),
                    if names.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", names.into_iter().collect::<Vec<_>>().join(","))
                    }
                );
                if let Some(a) = live.first() {
                    line += &format!(" — e.g. {}", describe_unit(&w, a.id, None));
                }
            }
            if !enemies.is_empty() {
                let live: Vec<_> = enemies.iter().filter_map(|e| w.unit(*e)).collect();
                let hp: i64 = live.iter().map(|e| e.hp).sum();
                line += &format!("\n        enemy: {}/{} alive, hp {}", live.len(), enemies.len(), fmt_world(hp));
            }
            out(line);
        }
    }
    let enemies_left = enemies.iter().filter(|e| w.unit(**e).is_some()).count();
    let r = SandboxResult {
        installed,
        teleported,
        missiles_fired: fired,
        enemies_left,
        enemies_total: enemies.len(),
        unit_alive: w.unit(hero).is_some(),
        buffs_seen,
        hash: w.state_hash(),
        ticks: w.tick(),
    };
    out(format!(
        "end at {}s: {} {}, enhancements installed: [{}], teleported: {}, missiles fired: {}, enemies left: {}/{}, buffs seen: [{}], state hash {:016x}",
        r.ticks / TICK_HZ,
        o.unit,
        if r.unit_alive { "alive" } else { "destroyed" },
        r.installed.join(", "),
        r.teleported,
        r.missiles_fired,
        r.enemies_left,
        r.enemies_total,
        r.buffs_seen.iter().cloned().collect::<Vec<_>>().join(", "),
        r.hash
    ));
    Ok(r)
}

fn game_dir_arg(args: &[String], skip: usize) -> PathBuf {
    let mut skip_next = false;
    for a in args.iter().skip(skip) {
        if skip_next {
            skip_next = false;
            continue;
        }
        if a.starts_with("--") {
            skip_next = !matches!(a.as_str(), "--launch");
            continue;
        }
        return PathBuf::from(a);
    }
    crate::scd::default_game_dir()
}

/// `farust mod check DIR [GAME_DIR]`.
pub fn cmd_check(args: &[String]) -> Result<(), String> {
    let dir = args.get(3).filter(|a| !a.starts_with("--")).ok_or("usage: farust mod check DIR [GAME_DIR]")?;
    let gd = game_dir_arg(args, 4);
    let rep = check_mod(Path::new(dir), Some(&gd))?;
    for n in &rep.notes {
        println!("  note: {n}");
    }
    for w in &rep.warnings {
        println!("  warning: {w}");
    }
    for e in &rep.errors {
        println!("  ERROR: {e}");
    }
    println!("{} error(s), {} warning(s)", rep.errors.len(), rep.warnings.len());
    if rep.errors.is_empty() { Ok(()) } else { Err(format!("{} error(s) in {dir}", rep.errors.len())) }
}

/// `farust mod sandbox DIR UNIT [GAME_DIR] [--enhance A,B] [--with T[xN],..] [--vs T[xN],..]
/// [--distance D] [--seconds S] [--every S] [--teleport X,Z] [--launch] [--seed S]`.
pub fn cmd_sandbox(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust mod sandbox DIR UNIT [GAME_DIR] [--enhance A,B] [--with TYPE[xN],..] [--vs TYPE[xN],..] [--distance D] [--seconds S] [--every S] [--teleport X,Z] [--launch] [--seed S]";
    let pos: Vec<&String> = {
        let mut v = Vec::new();
        let mut i = 3;
        while i < args.len() {
            if args[i].starts_with("--") {
                i += if args[i] == "--launch" { 1 } else { 2 };
                continue;
            }
            v.push(&args[i]);
            i += 1;
        }
        v
    };
    let dir = pos.first().ok_or(usage)?;
    let unit = pos.get(1).ok_or(usage)?.to_ascii_uppercase();
    let gd = pos.get(2).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let m = Mod::load_dir(Path::new(dir.as_str()))?;
    let mut cat = Catalog::load_with_mods(&gd, std::slice::from_ref(&m))
        .map_err(|e| format!("{e}\n(the sandbox needs a Forged Alliance install: `farust platform`)"))?;
    ensure_unit(&mut cat, &m, &unit)?;
    let num = |k: &str| -> Result<Option<i64>, String> {
        crate::flag_str(args, k).map(|v| v.parse::<i64>().map_err(|_| format!("{k}: bad number '{v}'"))).transpose()
    };
    let mut o = SandboxOpts { unit, ..SandboxOpts::default() };
    if let Some(e) = crate::flag_str(args, "--enhance") {
        o.enhance = e.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect();
    }
    if let Some(g) = crate::flag_str(args, "--with") {
        o.with = parse_groups(g)?;
    }
    if let Some(g) = crate::flag_str(args, "--vs") {
        o.vs = parse_groups(g)?;
    }
    if let Some(v) = num("--distance")? {
        o.distance = v.clamp(5, 250);
    }
    if let Some(v) = num("--seconds")? {
        o.seconds = v.clamp(1, 3600) as u64;
    }
    if let Some(v) = num("--every")? {
        o.every = v.clamp(1, 600) as u64;
    }
    if let Some(v) = num("--seed")? {
        o.seed = v as u64;
    }
    if let Some(t) = crate::flag_str(args, "--teleport") {
        let (x, z) = t.split_once(',').ok_or("--teleport X,Z")?;
        let p = |s: &str| s.trim().parse::<i64>().map_err(|_| format!("--teleport: bad coordinate '{s}'"));
        o.teleport = Some((p(x)?, p(z)?));
    }
    o.launch = crate::has_flag(args, "--launch");
    run_sandbox(cat, &o, &mut |l| println!("{l}"))?;
    Ok(())
}

#[cfg(test)]
#[path = "mod_sdk_tests.rs"]
mod tests;
