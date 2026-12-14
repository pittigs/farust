//! Phase 221: Forged Alliance blueprint `Audio` tables, read from the install.
//!
//! FA plays almost every unit, weapon and projectile sound from a blueprint `Audio` table
//! (`Sound { Bank = 'UELWeapon', Cue = 'UEL0201_Cannon_Sgl' }`), keyed by the moment the
//! scripts play it:
//! - unit (`lua/sim/Unit.lua`, `defaultunits.lua`, `defaultexplosions.lua`):
//!   `StartMove*` / `AmbientMove*` / `StopMove*` on the horizontal motion events (first
//!   matching layer variant, else the plain key), `Construct` / `ConstructLoop` /
//!   `ConstructStop`, `DoneBeingBuilt` + `ActiveLoop`, `Killed` (or `HoverKilledOnWater`,
//!   `AmphibiousFloatingKilledOnLand`), `Destroyed`, `DeathExplosion`, `UISelection`
//!   (`lua/ui/game/selection.lua`), `ShieldOn` / `ShieldOff`, `Load` / `Unload`, ...
//! - weapon (`lua/sim/defaultweapons.lua`, `lua/sim/weapon.lua`): `Fire` (or
//!   `FireUnderWater` on the water layer), `BeamStart` / `BeamLoop` / `BeamStop`,
//!   `BarrelStart` / `BarrelLoop` / `BarrelStop`, `MuzzleChargeStart`, `ChargeStart`,
//!   `Unpack`;
//! - projectile (`lua/sim/Projectile.lua`): `Impact<TargetType>` else `Impact`, and
//!   `ExistLoop` while it flies.
//!
//! This module only reads the tables and answers "which cue does FA play here" with the
//! same precedence rules as those scripts. [`crate::audio_play`] plays them; the coverage
//! report ([`crate::audio_coverage`]) checks both against the install. Presentation only:
//! nothing here reads or touches the simulation.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use crate::blueprint::Value;
use crate::effects::norm_asset_path;

/// One `Sound { Bank, Cue }` entry (content packages: `bank = "content"`, `cue` = the WAV
/// file stem, which is the cue name the content audio is indexed under).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoundRef {
    pub bank: String,
    pub cue: String,
}

/// A blueprint `Audio` table: key (`Fire`, `StartMove`, ...) -> sound.
pub type AudioKeys = BTreeMap<String, SoundRef>;

fn sound_of(v: &Value) -> Option<SoundRef> {
    match v {
        Value::Table { .. } => {
            let cue = v.get_str("Cue")?.trim();
            (!cue.is_empty()).then(|| SoundRef { bank: v.get_str("Bank").unwrap_or("").to_string(), cue: cue.into() })
        }
        // Phase 128 content blueprints: `fire = 'factions/x/audio/weapons/x_fire.wav'`.
        Value::Str(path) => {
            let stem = path.rsplit(['/', '\\']).next()?.rsplit_once('.').map(|(s, _)| s)?;
            (!stem.is_empty()).then(|| SoundRef { bank: "content".into(), cue: stem.to_string() })
        }
        _ => None,
    }
}

/// Keyed sounds of an `Audio = { ... }` table.
pub fn audio_keys(audio: Option<&Value>) -> AudioKeys {
    let mut out = AudioKeys::new();
    if let Some(Value::Table { entries, .. }) = audio {
        for e in entries {
            if let (Some(k), Some(s)) = (e.key.as_deref(), sound_of(&e.value)) {
                out.insert(k.to_string(), s);
            }
        }
    }
    out
}

/// FA's unit layers as the sound scripts test them (`GetCurrentLayer()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum FaLayer {
    #[default]
    Land,
    Seabed,
    Water,
    Sub,
    Air,
}

/// FA projectile impact target types (`Projectile.OnImpact(targetType)`); the sound key is
/// `Impact<name>`, falling back to `Impact`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImpactTarget {
    Terrain,
    Water,
    Unit,
    UnitAir,
    Shield,
}

impl ImpactTarget {
    pub const fn key(self) -> &'static str {
        match self {
            ImpactTarget::Terrain => "ImpactTerrain",
            ImpactTarget::Water => "ImpactWater",
            ImpactTarget::Unit => "ImpactUnit",
            ImpactTarget::UnitAir => "ImpactUnitAir",
            ImpactTarget::Shield => "ImpactShield",
        }
    }
}

/// One blueprint weapon's sound data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WeaponAudio {
    /// Index in the blueprint `Weapon` list (`WeaponType::bp_slot`).
    pub slot: u8,
    pub label: String,
    pub category: String,
    pub keys: AudioKeys,
    /// Normalised `ProjectileId` path.
    pub projectile: Option<String>,
    /// `BeamType` set: an FA collision-beam weapon.
    pub collision_beam: bool,
    /// `BeamLifetime` (s); 0 = continuous while firing.
    pub beam_lifetime: f32,
    /// `MuzzleChargeDelay` (s): `MuzzleChargeStart` plays only when this is above 0.
    pub muzzle_charge_delay: f32,
    /// `RateOfFire` (shots per second).
    pub rate_of_fire: f32,
    /// `DamageRadius` (m) and `Damage`, and `RangeCategory = 'UWRC_AntiAir'` (the Phase 150
    /// cue model sized impacts by them).
    pub damage_radius: f32,
    pub damage: f32,
    pub anti_air: bool,
    /// A missile / strategic-missile weapon (`Missile` / `Nuke` in the label or
    /// `NukeInnerRingDamage`): the sim launches it through the silo path.
    pub missile: bool,
    pub nuke: bool,
    pub dummy: bool,
}

impl WeaponAudio {
    pub fn cue(&self, key: &str) -> Option<&str> {
        self.keys.get(key).map(|s| s.cue.as_str())
    }

    /// FA `DefaultProjectileWeapon.CreateProjectileAtMuzzle` / `OnFire`: `FireUnderWater`
    /// when the unit is on the water layer and the weapon has one, else `Fire`.
    pub fn fire(&self, layer: FaLayer) -> Option<&str> {
        if layer == FaLayer::Water
            && let Some(c) = self.cue("FireUnderWater")
        {
            return Some(c);
        }
        self.cue("Fire")
    }

    /// Whether FA runs this weapon through `DefaultBeamWeapon` (beam sounds apply).
    pub fn is_beam(&self) -> bool {
        self.collision_beam || self.keys.contains_key("BeamStart") || self.keys.contains_key("BeamLoop")
    }

    /// Ticks a beam stays on after one shot: `ceil(BeamLifetime × 10)`, or for a continuous
    /// beam the weapon's reload (`reset_ticks`) plus [`BEAM_RETARGET_TICKS`] (FA holds it while
    /// the weapon fires; the sim's shot-to-shot gap when the target changes must not cut it).
    pub fn beam_window_ticks(&self, reset_ticks: u32) -> u32 {
        if self.beam_lifetime > 0.0 {
            ((self.beam_lifetime * 10.0).ceil() as u32).max(1)
        } else {
            reset_ticks.max(1) + BEAM_RETARGET_TICKS
        }
    }
}

/// A continuous beam bridges a retarget this long (0.6 s; farust's choice, FA keeps the beam
/// entity alive across targets).
pub const BEAM_RETARGET_TICKS: u32 = 6;

/// One unit blueprint's sound data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnitAudio {
    pub keys: AudioKeys,
    pub weapons: Vec<WeaponAudio>,
    /// `Physics.MotionType` (`RULEUMT_Hover`, `RULEUMT_AmphibiousFloating`, ...).
    pub motion_type: String,
    pub structure: bool,
    pub submersible: bool,
    /// Blueprint `SizeX` (FA's death-explosion count reads it).
    pub size_x: f32,
}

impl UnitAudio {
    /// `StructureUnit.CreateDestructionEffects` → `CreateTimedStuctureUnitExplosion`: how many
    /// times a dying structure plays `DeathExplosion` for the random draw `k` (2..=5). FA's
    /// `GetAverageBoundingXZRadius` is `(SizeX or 0 + SizeZ or 0) * 0.5`, which Lua reads as
    /// `SizeX * 0.5` (likewise the XYZ radius `SizeX * 0.333`); the loop `for i = 0, n` runs
    /// `n + 1` times. Mobile units and structures with `SizeX < 2` play it never.
    pub fn death_explosions(&self, k: u32) -> u32 {
        if !self.structure || self.size_x * 0.5 < 1.0 || self.cue("DeathExplosion").is_none() {
            return 0;
        }
        (self.size_x * 0.333 * k as f32).floor() as u32 + 1
    }

    pub fn cue(&self, key: &str) -> Option<&str> {
        self.keys.get(key).map(|s| s.cue.as_str())
    }

    pub fn weapon(&self, slot: u8) -> Option<&WeaponAudio> {
        self.weapons.iter().find(|w| w.slot == slot)
    }

    /// `Unit.OnMotionHorzEventChange` start: the layer's `StartMove<Layer>` (Sub uses its
    /// ambient call, Seabed has none), else `StartMove`.
    pub fn start_move(&self, layer: FaLayer) -> Option<&str> {
        let specific = match layer {
            FaLayer::Water => Some("StartMoveWater"),
            FaLayer::Sub => Some("StartMoveSub"),
            FaLayer::Land => Some("StartMoveLand"),
            FaLayer::Air => Some("StartMoveAir"),
            FaLayer::Seabed => None,
        };
        specific.and_then(|k| self.cue(k)).or_else(|| self.cue("StartMove"))
    }

    /// The ambient movement loop: `AmbientMoveWater` on Water / Seabed, `AmbientMoveSub`,
    /// `AmbientMoveLand`, else `AmbientMove` (FA has no Air variant).
    pub fn ambient_move(&self, layer: FaLayer) -> Option<&str> {
        let specific = match layer {
            FaLayer::Water | FaLayer::Seabed => Some("AmbientMoveWater"),
            FaLayer::Sub => Some("AmbientMoveSub"),
            FaLayer::Land => Some("AmbientMoveLand"),
            FaLayer::Air => None,
        };
        specific.and_then(|k| self.cue(k)).or_else(|| self.cue("AmbientMove"))
    }

    /// The motion stop: `StopMove<Layer>` (no Seabed variant), else `StopMove`.
    pub fn stop_move(&self, layer: FaLayer) -> Option<&str> {
        let specific = match layer {
            FaLayer::Water => Some("StopMoveWater"),
            FaLayer::Sub => Some("StopMoveSub"),
            FaLayer::Land => Some("StopMoveLand"),
            FaLayer::Air => Some("StopMoveAir"),
            FaLayer::Seabed => None,
        };
        specific.and_then(|k| self.cue(k)).or_else(|| self.cue("StopMove"))
    }

    /// `Unit.OnKilled`: `HoverKilledOnWater` for a hover unit dying on water (then the rest
    /// still runs), `AmphibiousFloatingKilledOnLand` for a floating amphibian on land, else
    /// `Killed`.
    pub fn killed(&self, layer: FaLayer) -> Vec<&str> {
        let mut out = Vec::new();
        if layer == FaLayer::Water
            && self.motion_type.eq_ignore_ascii_case("RULEUMT_Hover")
            && let Some(c) = self.cue("HoverKilledOnWater")
        {
            out.push(c);
        }
        if layer == FaLayer::Land && self.motion_type.eq_ignore_ascii_case("RULEUMT_AmphibiousFloating") {
            out.extend(self.cue("AmphibiousFloatingKilledOnLand"));
        } else {
            out.extend(self.cue("Killed"));
        }
        out
    }

    /// `Unit.OnLayerChange`: `TransitionLand` into Land, `TransitionWater` into Water /
    /// Seabed.
    pub fn transition(&self, new_layer: FaLayer) -> Option<&str> {
        match new_layer {
            FaLayer::Land => self.cue("TransitionLand"),
            FaLayer::Water | FaLayer::Seabed => self.cue("TransitionWater"),
            _ => None,
        }
    }
}

/// `Projectile.OnImpact`: `Impact<TargetType>` if the blueprint has it, else `Impact`.
pub fn impact_cue(keys: &AudioKeys, target: ImpactTarget) -> Option<&str> {
    keys.get(target.key()).or_else(|| keys.get("Impact")).map(|s| s.cue.as_str())
}

/// Every unit's and projectile's `Audio` data of an install (plus content blueprints when
/// built from mod-applied roots).
#[derive(Debug, Clone, Default)]
pub struct BpAudio {
    pub units: HashMap<String, UnitAudio>,
    /// Normalised projectile blueprint path -> keys.
    pub projectiles: HashMap<String, AudioKeys>,
}

impl BpAudio {
    /// Reads `units.scd` and `projectiles.scd` of `game_dir` (FA blueprints only).
    pub fn load(game_dir: &Path) -> Result<Self, String> {
        let roots = crate::skirmish::Catalog::read_blueprints(game_dir)?;
        let mut out = Self::from_unit_roots(&roots);
        out.load_projectiles(game_dir)?;
        Ok(out)
    }

    /// The unit half from parsed blueprint roots (keys: upper-case unit ids).
    pub fn from_unit_roots(roots: &BTreeMap<String, Value>) -> Self {
        let units = roots.iter().map(|(id, root)| (id.to_ascii_uppercase(), unit_audio(root))).collect();
        Self { units, projectiles: HashMap::new() }
    }

    /// Adds the `Audio` tables of every `*_proj.bp` in `projectiles.scd`.
    pub fn load_projectiles(&mut self, game_dir: &Path) -> Result<(), String> {
        let scd = crate::scd::gamedata_dir(game_dir).join("projectiles.scd");
        let files = crate::scd::read_scd_matching(&scd, |n| n.to_ascii_lowercase().ends_with("_proj.bp"))
            .map_err(|e| format!("cannot read {}: {e}", scd.display()))?;
        for (name, bytes) in files {
            let text = String::from_utf8_lossy(&bytes);
            let Ok((_, root)) = crate::blueprint::parse_any_blueprint(&text) else { continue };
            let keys = audio_keys(root.get("Audio"));
            self.projectiles.insert(norm_asset_path(&name), keys);
        }
        Ok(())
    }

    pub fn unit(&self, id: &str) -> Option<&UnitAudio> {
        self.units.get(id).or_else(|| self.units.get(&id.to_ascii_uppercase()))
    }

    pub fn weapon(&self, id: &str, slot: u8) -> Option<&WeaponAudio> {
        self.unit(id)?.weapon(slot)
    }

    pub fn projectile(&self, path: &str) -> Option<&AudioKeys> {
        self.projectiles.get(path)
    }

    /// The weapon a silo / manual missile launch of `id` fires: its first missile weapon
    /// (strategic when `nuke`) that has a `Fire` sound.
    pub fn missile_weapon(&self, id: &str, nuke: bool) -> Option<&WeaponAudio> {
        let u = self.unit(id)?;
        u.weapons
            .iter()
            .filter(|w| w.missile && w.keys.contains_key("Fire"))
            .find(|w| w.nuke == nuke)
            .or_else(|| u.weapons.iter().find(|w| w.missile && w.keys.contains_key("Fire")))
    }

    /// The projectile keys of a unit's weapon.
    pub fn weapon_projectile(&self, id: &str, slot: u8) -> Option<&AudioKeys> {
        self.projectile(self.weapon(id, slot)?.projectile.as_deref()?)
    }
}

/// Sound data of one unit blueprint root.
pub fn unit_audio(root: &Value) -> UnitAudio {
    let cats: Vec<String> = root.get("Categories").map(Value::string_list).unwrap_or_default();
    let has = |c: &str| cats.iter().any(|x| x.eq_ignore_ascii_case(c));
    let weapons = root
        .get("Weapon")
        .map(Value::table_list)
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(slot, w)| WeaponAudio {
            slot: u8::try_from(slot).unwrap_or(u8::MAX),
            label: w.get_str("Label").unwrap_or("").to_string(),
            category: w.get_str("WeaponCategory").unwrap_or("").to_string(),
            keys: audio_keys(w.get("Audio")),
            projectile: w.get_str("ProjectileId").map(norm_asset_path).filter(|p| !p.is_empty()),
            collision_beam: w.get_str("BeamType").is_some_and(|b| !b.trim().is_empty()),
            beam_lifetime: w.get_f64("BeamLifetime").unwrap_or(0.0).max(0.0) as f32,
            muzzle_charge_delay: w.get_f64("MuzzleChargeDelay").unwrap_or(0.0).max(0.0) as f32,
            rate_of_fire: w.get_f64("RateOfFire").unwrap_or(1.0).max(0.0) as f32,
            damage_radius: w.get_f64("DamageRadius").unwrap_or(0.0).max(0.0) as f32,
            damage: w.get_f64("Damage").unwrap_or(0.0).max(0.0) as f32,
            anti_air: w.get_str("RangeCategory") == Some("UWRC_AntiAir"),
            missile: {
                let l = w.get_str("Label").unwrap_or("");
                l.contains("Missile") || l.contains("Nuke") || w.get("NukeInnerRingDamage").is_some()
            },
            nuke: w.get_str("Label").unwrap_or("").contains("Nuke") || w.get("NukeInnerRingDamage").is_some(),
            dummy: w.get_bool("DummyWeapon").unwrap_or(false),
        })
        .collect();
    UnitAudio {
        keys: audio_keys(root.get("Audio")),
        weapons,
        motion_type: root.get("Physics").and_then(|p| p.get_str("MotionType")).unwrap_or("").to_string(),
        structure: has("STRUCTURE"),
        submersible: has("SUBMERSIBLE"),
        size_x: root.get_f64("SizeX").unwrap_or(0.0).max(0.0) as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bp(text: &str) -> Value {
        crate::blueprint::parse_any_blueprint(text).expect("parse").1
    }

    const TANK: &str = r#"UnitBlueprint {
        Audio = {
            AmbientMove = Sound { Bank = 'UEL', Cue = 'UEL0201_Move_Loop', LodCutoff = 'UnitMove_LodCutoff' },
            StartMove = Sound { Bank = 'UEL', Cue = 'UEL0201_Move_Start' },
            StopMove = Sound { Bank = 'UEL', Cue = 'UEL0201_Move_Stop' },
            AmbientMoveWater = Sound { Bank = 'UEL', Cue = 'UEL0201_Move_Water' },
            Killed = Sound { Bank = 'UELDestroy', Cue = 'UEL_Destroy_Med_Land' },
            HoverKilledOnWater = Sound { Bank = 'Explosions', Cue = 'Expl_Water_Lrg_01' },
        },
        Categories = { 'MOBILE', 'LAND' },
        Physics = { MotionType = 'RULEUMT_Hover' },
        Weapon = {
            { Label = 'MainGun', Audio = { Fire = Sound { Bank = 'UELWeapon', Cue = 'UEL0201_Cannon_Sgl' } },
              ProjectileId = '/projectiles/TDFGauss01/TDFGauss01_proj.bp' },
            { Label = 'Beam', BeamType = 'X', BeamLifetime = 0.6,
              Audio = { BeamStart = Sound { Bank = 'A', Cue = 'B_Start' }, BeamLoop = Sound { Bank = 'A', Cue = 'B_Loop' },
                        Fire = Sound { Bank = 'A', Cue = 'Over' }, FireUnderWater = Sound { Bank = 'A', Cue = 'Under' } } },
        },
    }"#;

    #[test]
    fn structure_death_explosions_follow_fa_lua() {
        let mut u = UnitAudio { structure: true, size_x: 6.0, ..UnitAudio::default() };
        assert_eq!(u.death_explosions(5), 0, "no DeathExplosion key");
        u.keys.insert("DeathExplosion".into(), SoundRef { bank: "B".into(), cue: "X".into() });
        assert_eq!(u.death_explosions(2), 4); // floor(6 x 0.333 x 2) + 1
        assert_eq!(u.death_explosions(5), 10);
        u.size_x = 1.5;
        assert_eq!(u.death_explosions(5), 0, "SizeX x 0.5 < 1");
        u.size_x = 6.0;
        u.structure = false;
        assert_eq!(u.death_explosions(5), 0, "mobile units never");
    }

    #[test]
    fn unit_and_weapon_keys_follow_fa_precedence() {
        let u = unit_audio(&bp(TANK));
        assert_eq!(u.start_move(FaLayer::Land), Some("UEL0201_Move_Start"), "no StartMoveLand: plain key");
        assert_eq!(u.ambient_move(FaLayer::Land), Some("UEL0201_Move_Loop"));
        assert_eq!(u.ambient_move(FaLayer::Seabed), Some("UEL0201_Move_Water"), "Seabed plays the Water loop");
        assert_eq!(u.stop_move(FaLayer::Water), Some("UEL0201_Move_Stop"));
        assert_eq!(u.killed(FaLayer::Water), vec!["Expl_Water_Lrg_01", "UEL_Destroy_Med_Land"]);
        assert_eq!(u.killed(FaLayer::Land), vec!["UEL_Destroy_Med_Land"]);
        let gun = u.weapon(0).unwrap();
        assert_eq!(gun.fire(FaLayer::Land), Some("UEL0201_Cannon_Sgl"));
        assert_eq!(gun.projectile.as_deref(), Some("projectiles/tdfgauss01/tdfgauss01_proj.bp"));
        assert!(!gun.is_beam());
        let beam = u.weapon(1).unwrap();
        assert!(beam.is_beam());
        assert_eq!(beam.fire(FaLayer::Water), Some("Under"));
        assert_eq!(beam.fire(FaLayer::Sub), Some("Over"));
        assert_eq!(beam.beam_window_ticks(30), 6);
    }

    #[test]
    fn impact_key_falls_back_to_impact() {
        let p = bp(r#"ProjectileBlueprint { Audio = {
            Impact = Sound { Bank = 'Impacts', Cue = 'UEF_Expl_Med_Impact' },
            ImpactTerrain = Sound { Bank = 'Impacts', Cue = 'Impact_Land_Gen_UEF' },
            ImpactWater = Sound { Bank = 'Impacts', Cue = 'Impact_Water_Splash_UEF' } } }"#);
        let k = audio_keys(p.get("Audio"));
        assert_eq!(impact_cue(&k, ImpactTarget::Unit), Some("UEF_Expl_Med_Impact"));
        assert_eq!(impact_cue(&k, ImpactTarget::Terrain), Some("Impact_Land_Gen_UEF"));
        assert_eq!(impact_cue(&k, ImpactTarget::Water), Some("Impact_Water_Splash_UEF"));
        assert_eq!(impact_cue(&k, ImpactTarget::Shield), Some("UEF_Expl_Med_Impact"));
    }

    #[test]
    fn content_wav_paths_become_their_stem_cue() {
        let p = bp(r#"UnitBlueprint { Audio = { fire = 'factions/bloom/audio/weapons/bloom_gnat_fire.wav' } }"#);
        let k = audio_keys(p.get("Audio"));
        assert_eq!(k["fire"], SoundRef { bank: "content".into(), cue: "bloom_gnat_fire".into() });
    }
}
