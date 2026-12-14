//! Phase 217: deaths and wrecks by FA's data and death scripts (presentation only).
//!
//! What FA does when a unit dies, read from the install (`lua/sim/Unit.lua` `OnKilled` /
//! `DeathThread` / `ChooseAnimBlock` / `PlayAnimationThread` / `CreateWreckage`,
//! `lua/defaultunits.lua` `StructureUnit` / `AirUnit` / `SeaUnit` / `SubUnit`,
//! `lua/defaultexplosions.lua`, `lua/EffectTemplates.lua` and the experimentals' unit scripts),
//! turned into a [`DeathPlan`]: timed events the renderer plays through a [`DeathRun`].
//!
//! - **Size class.** `CreateScalableUnitExplosion` picks `ExplosionEffectsSml01` /
//!   `Med01` / `Lrg01` by `GetAverageBoundingXZRadius`, which FA computes as
//!   `(bp.SizeX or 0 + bp.SizeZ or 0) * 0.5`. Lua's precedence makes that `SizeX * 0.5`
//!   whenever `SizeX` is set (and `GetAverageBoundingXYZRadius` is `SizeX * 0.333`); farust
//!   follows the code as it runs, not as it reads ([`xz_radius`], [`xyz_radius`]).
//! - **Timing.** `DeathThread` waits `Random(DestructionExplosionWaitDelayMin, Max)` (0–0.5 s;
//!   air units 0), explodes, waits for the death clip (started by `OnKilled`), explodes again
//!   (`PlayEndAnimDestructionEffects`, not ships), then swaps in the wreck. Structures with an
//!   XZ radius of 1 or more first run `CreateTimedStuctureUnitExplosion`. Ships run their
//!   `ExplosionThread` / `SinkingThread` and are destroyed 5 s after the clip; the four
//!   scripted experimentals (Monkeylord, Megalith, Galactic Colossus, Ythotha) have their own
//!   `DeathThread`.
//! - **Randomness.** FA rolls `Random()` in the sim; farust rolls a hash of the unit id
//!   ([`Draw`]), so every peer and every replay draws the same death and the sim RNG is never
//!   touched.
//!
//! The sim is not changed here: wreck mass, wreck layers, death weapons and crash damage stay
//! as the rules have them (the differences are listed in `docs/PLAN.md`, Phase 217).

use crate::effects::EffectLibrary;
use crate::vfx::{Particle, VfxSystem};

// ---------------------------------------------------------------------------------------------
// Blueprint side
// ---------------------------------------------------------------------------------------------

/// FA's unit base class as far as dying goes (from `Categories` and `Physics.MotionType`;
/// checked against the unit scripts' base classes on the install, see the tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DeathClass {
    /// `MobileUnit` / `WalkingLandUnit` / hover and amphibious land units.
    #[default]
    Mobile,
    /// `StructureUnit` and its subclasses (`STRUCTURE` category).
    Structure,
    /// `AirUnit` (`RULEUMT_Air`).
    Air,
    /// `SeaUnit` (`NAVAL` on the water or `RULEUMT_AmphibiousFloating`).
    Sea,
    /// `SubUnit` (`RULEUMT_SurfacingSub`).
    Sub,
    /// A commander (`COMMAND`): `MobileUnit`, death weapon, `DeathThreadDestructionWaitTime` 2.
    Commander,
}

/// Experimentals whose unit script replaces FA's death thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Script {
    #[default]
    None,
    /// URL0402 Monkeylord: `DeathThread` with fire plumes, dust ring, bone explosions (4.7 s).
    Monkeylord,
    /// XRL0403 Megalith: the Monkeylord's thread with its own bones and shake (4.7 s).
    Megalith,
    /// UAL0401 Galactic Colossus: bone explosions over 6 s, then the clip.
    Colossus,
    /// XSL0401 Ythotha: bone explosions over ~5.5 s, the clip, then the energy being's spawn.
    Ythotha,
    /// UAA0310 CZAR / XSA0402 Ahwassa: `OnAnimTerrainCollision` explosions (scale 5) where the
    /// falling hull touches the ground.
    CrashBones,
}

impl Script {
    pub fn of(unit_id: &str) -> Self {
        match unit_id.to_ascii_uppercase().as_str() {
            "URL0402" => Self::Monkeylord,
            "XRL0403" => Self::Megalith,
            "UAL0401" => Self::Colossus,
            "XSL0401" => Self::Ythotha,
            "UAA0310" | "XSA0402" => Self::CrashBones,
            _ => Self::None,
        }
    }
}

/// FA layers (`GetCurrentLayer`), as bits of [`DeathBp::wreck_layers`].
pub mod layer {
    pub const LAND: u8 = 1;
    pub const WATER: u8 = 2;
    pub const SEABED: u8 = 4;
    pub const SUB: u8 = 8;
    pub const AIR: u8 = 16;
}

/// The death-relevant blueprint fields of one unit type.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DeathBp {
    /// `SizeX`, `SizeY`, `SizeZ` (FA world units; 0 when absent).
    pub size: [f32; 3],
    pub class: DeathClass,
    /// `Wreckage.Blueprint` is set.
    pub wreck: bool,
    /// `Wreckage.WreckageLayers` (bits of [`layer`]).
    pub wreck_layers: u8,
    pub script: Script,
}

/// Reads [`DeathBp`] from a parsed unit blueprint.
pub fn parse_death_bp(unit_id: &str, bp: &crate::blueprint::Value) -> DeathBp {
    let f = |k: &str| bp.get_f64(k).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0) as f32;
    let cats: Vec<String> = bp.get("Categories").map(|c| c.string_list()).unwrap_or_default();
    let has = |c: &str| cats.iter().any(|x| x.eq_ignore_ascii_case(c));
    let motion = bp.get("Physics").and_then(|p| p.get_str("MotionType")).unwrap_or("");
    let class = if has("COMMAND") {
        DeathClass::Commander
    } else if has("STRUCTURE") {
        DeathClass::Structure
    } else if motion == "RULEUMT_Air" && !has("POD") {
        // Pods (XEA3204) are `ConstructionUnit`s in FA: no `AirUnit` fall.
        DeathClass::Air
    } else if motion == "RULEUMT_SurfacingSub" {
        DeathClass::Sub
    } else if motion == "RULEUMT_Water" || (motion == "RULEUMT_AmphibiousFloating" && has("NAVAL")) {
        DeathClass::Sea
    } else {
        DeathClass::Mobile
    };
    let wr = bp.get("Wreckage");
    let wreck = wr.and_then(|w| w.get_str("Blueprint")).is_some_and(|s| !s.trim().is_empty());
    let mut wreck_layers = 0u8;
    if let Some(l) = wr.and_then(|w| w.get("WreckageLayers")) {
        for (k, bit) in [
            ("Land", layer::LAND),
            ("Water", layer::WATER),
            ("Seabed", layer::SEABED),
            ("Sub", layer::SUB),
            ("Air", layer::AIR),
        ] {
            if l.get_bool(k) == Some(true) {
                wreck_layers |= bit;
            }
        }
    }
    DeathBp { size: [f("SizeX"), f("SizeY"), f("SizeZ")], class, wreck, wreck_layers, script: Script::of(unit_id) }
}

/// One `Display.AnimationDeath` entry's choice data (aligned with the loaded clips).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimChoice {
    pub weight: f32,
    pub rate_min: f32,
    pub rate_max: f32,
}

/// Per type, as the renderer keeps it: the blueprint fields plus the death clips that loaded.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DeathSpec {
    pub bp: DeathBp,
    /// One entry per loaded death clip, in blueprint order.
    pub anims: Vec<AnimChoice>,
}

impl DeathSpec {
    /// The blueprint size, or one derived from the sim's collision radius (content units
    /// without `SizeX`).
    pub fn size(&self, radius: f32) -> [f32; 3] {
        size_or_radius(self.bp.size, radius)
    }
}

/// `size` with its missing axes derived from a collision radius (m).
pub fn size_or_radius(size: [f32; 3], radius: f32) -> [f32; 3] {
    let d = (radius * 2.0).max(0.2);
    let [x, y, z] = size;
    let x = if x > 0.0 {
        x
    } else if z > 0.0 {
        z
    } else {
        d
    };
    [x, if y > 0.0 { y } else { d * 0.6 }, if z > 0.0 { z } else { x }]
}

// ---------------------------------------------------------------------------------------------
// FA's numbers
// ---------------------------------------------------------------------------------------------

/// `GetAverageBoundingXZRadius` as it runs: `SizeX * 0.5` (see the module docs).
pub fn xz_radius(size: [f32; 3]) -> f32 {
    if size[0] > 0.0 { size[0] * 0.5 } else { size[2] * 0.5 }
}

/// `GetAverageBoundingXYZRadius` as it runs: `SizeX * 0.333`.
pub fn xyz_radius(size: [f32; 3]) -> f32 {
    if size[0] > 0.0 { size[0] * 0.333 } else { (size[1] + size[2]) * 0.333 }
}

/// `_CreateScalableUnitExplosion`'s base table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeClass {
    Small,
    Medium,
    Large,
}

impl SizeClass {
    /// `scale < 0.5` small, `> 4` large, else medium.
    pub fn of(xz: f32) -> Self {
        if xz < 0.5 {
            Self::Small
        } else if xz > 4.0 {
            Self::Large
        } else {
            Self::Medium
        }
    }
    pub fn template(self) -> &'static str {
        match self {
            Self::Small => "ExplosionEffectsSml01",
            Self::Medium => "ExplosionEffectsMed01",
            Self::Large => "ExplosionEffectsLrg01",
        }
    }
    pub fn emitters(self) -> &'static [&'static str] {
        match self {
            Self::Small => EXPLOSION_SML01,
            Self::Medium => EXPLOSION_MED01,
            Self::Large => EXPLOSION_LRG01,
        }
    }
}

/// `EffectTemplates.lua`, resolved (`TableCat` expanded) on the install.
pub const EXPLOSION_SML01: &[&str] = &[
    "destruction_explosion_fire_shadow_02",
    "flare_01",
    "fire_cloud_05",
    "fire_cloud_04",
    "destruction_explosion_debris_07",
    "destruction_explosion_debris_08",
    "destruction_explosion_debris_09",
];
pub const EXPLOSION_MED01: &[&str] = &[
    "destruction_explosion_fire_shadow_01",
    "destruction_explosion_smoke_04",
    "fire_cloud_06",
    "explosion_fire_sparks_01",
    "destruction_explosion_debris_10",
    "destruction_explosion_debris_11",
    "destruction_explosion_debris_12",
];
pub const EXPLOSION_LRG01: &[&str] = &[
    "destruction_explosion_fire_shadow_01",
    "destruction_explosion_smoke_03",
    "destruction_explosion_smoke_07",
    "destruction_explosion_debris_01",
    "destruction_explosion_debris_02",
    "destruction_explosion_debris_03",
];
/// `DefaultHitExplosion01` (structure timed explosions, `CreateDefaultHitExplosionOffset`).
pub const HIT_EXPLOSION01: &[&str] =
    &["fire_cloud_06", "explosion_fire_sparks_01", "flash_01", "flare_01", "destruction_explosion_smoke_02"];
/// `FireCloudMed01` (`CreateDefaultHitExplosion` / `AtBone`).
pub const FIRE_CLOUD_MED01: &[&str] = &["fire_cloud_06", "explosion_fire_sparks_01"];
pub const WATER_SPLASH01: &[&str] = &["water_splash_ripples_ring_01", "water_splash_plume_01"];
pub const WATER_IMPACT: &[&str] =
    &["destruction_water_splash_ripples_01", "destruction_water_splash_wash_01", "destruction_water_splash_plume_01"];
/// `DefaultWreckageEffectsSml01` / `Med01` (the same four plumes).
pub const WRECK_SMOKE: &[&str] = &[
    "destruction_explosion_smoke_08",
    "destruction_explosion_smoke_06",
    "destruction_explosion_smoke_05",
    "destruction_explosion_smoke_11",
];
/// `DefaultWreckageEffectsLrg01`.
pub const WRECK_SMOKE_LRG: &[&str] = &[
    "destruction_explosion_smoke_08",
    "destruction_explosion_smoke_06",
    "destruction_explosion_smoke_05",
    "destruction_explosion_smoke_06",
    "destruction_explosion_smoke_05",
    "destruction_explosion_smoke_06",
    "destruction_explosion_smoke_05",
    "destruction_explosion_smoke_11",
];
pub const EXPLOSION_DEBRIS_LRG01: &[&str] =
    &["destruction_explosion_debris_01", "destruction_explosion_debris_02", "destruction_explosion_debris_03"];
pub const DAMAGE_FIRE_SMOKE01: &[&str] =
    &["destruction_damaged_smoke_01", "destruction_damaged_fire_01", "destruction_damaged_fire_distort_01"];
pub const FOOTFALL01: &[&str] = &["tt_dirt02_footfall01_01", "tt_dirt02_footfall01_02"];
const DEBRIS_TRAIL: &str = "destruction_explosion_debris_trail_01";
const DEBRIS_LAND: &[&str] = &["dirtchunks_01", "dust_cloud_05"];
const SEA_HIT: &[&str] = &["destruction_underwater_explosion_flash_01", "destruction_underwater_explosion_splash_01"];
const SUB_FIRST: &[&str] = &[
    "destruction_underwater_explosion_flash_01",
    "destruction_underwater_explosion_splash_02",
    "destruction_underwater_explosion_surface_ripples_01",
];
const SINK_RIPPLES: &str = "destruction_water_sinking_ripples_01";
const SINK_WASH: &str = "destruction_water_sinking_wash_01";
const SINK_UNDER_WASH: &str = "destruction_underwater_sinking_wash_01";
const SPIDER_RING: &[&str] = &["destruction_explosion_concussion_ring_03", "explosion_fire_sparks_02"];
const FIRE_PLUME: &str = "destruction_explosion_fire_plume_02";
const DUST_BLANKET: &str = "terran_bomber_dust_blanket_01";
const OTHUY_SPAWN: &[&str] =
    &["seraphim_othuy_spawn_01", "seraphim_othuy_spawn_02", "seraphim_othuy_spawn_03", "seraphim_othuy_spawn_04"];

/// Every FA emitter a death plays (bare names; compiled into the effect library next to the
/// Phase 207 nuke emitters, see [`EffectLibrary::nuke_emitter`]).
pub const FA_EMITTERS: &[&str] = &[
    "destruction_explosion_fire_shadow_02",
    "flare_01",
    "fire_cloud_05",
    "fire_cloud_04",
    "destruction_explosion_debris_07",
    "destruction_explosion_debris_08",
    "destruction_explosion_debris_09",
    "destruction_explosion_fire_shadow_01",
    "destruction_explosion_smoke_04",
    "fire_cloud_06",
    "explosion_fire_sparks_01",
    "destruction_explosion_debris_10",
    "destruction_explosion_debris_11",
    "destruction_explosion_debris_12",
    "destruction_explosion_smoke_03",
    "destruction_explosion_smoke_07",
    "destruction_explosion_debris_01",
    "destruction_explosion_debris_02",
    "destruction_explosion_debris_03",
    "flash_01",
    "destruction_explosion_smoke_02",
    "water_splash_ripples_ring_01",
    "water_splash_plume_01",
    "destruction_water_splash_ripples_01",
    "destruction_water_splash_wash_01",
    "destruction_water_splash_plume_01",
    "destruction_explosion_smoke_08",
    "destruction_explosion_smoke_06",
    "destruction_explosion_smoke_05",
    "destruction_explosion_smoke_11",
    "destruction_damaged_smoke_01",
    "destruction_damaged_fire_01",
    "destruction_damaged_fire_distort_01",
    "tt_dirt02_footfall01_01",
    "tt_dirt02_footfall01_02",
    "destruction_explosion_debris_trail_01",
    "dirtchunks_01",
    "dust_cloud_05",
    "destruction_underwater_explosion_flash_01",
    "destruction_underwater_explosion_splash_01",
    "destruction_underwater_explosion_splash_02",
    "destruction_underwater_explosion_surface_ripples_01",
    "destruction_water_sinking_ripples_01",
    "destruction_water_sinking_wash_01",
    "destruction_underwater_sinking_wash_01",
    "destruction_explosion_concussion_ring_03",
    "explosion_fire_sparks_02",
    "destruction_explosion_fire_plume_02",
    "terran_bomber_dust_blanket_01",
    "seraphim_othuy_spawn_01",
    "seraphim_othuy_spawn_02",
    "seraphim_othuy_spawn_03",
    "seraphim_othuy_spawn_04",
];

/// A death scorch as [`crate::decals::DecalTracker`] stamps it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScorchMark {
    /// Seconds after the kill (FA's first scalable explosion).
    pub delay: f32,
    /// Full width (m).
    pub width: f32,
    /// `scorch_00N_albedo`, `N - 1`.
    pub texture: usize,
    pub heading: f32,
    /// FA's rolled lifetime (s); the decal kinds use the mean, 450 s.
    pub life: f32,
}

/// FA scorch on the `Land` layer: `CreateScorchMarkDecal` (`scale > 1.2`, width `scale × 3`)
/// or `CreateScorchMarkSplat` (width `scale × 4`), heading `Random(0, 2π)`, one of ten
/// `scorch_00N_albedo` textures, lifetime `Random(300, 600)` s. The delay replays the death's
/// own timing draws ([`plan`]), so the mark lands with the explosion.
pub fn scorch_mark(unit_id: u32, size: [f32; 3], structure: bool) -> ScorchMark {
    let mut t = Draw::new(unit_id ^ TIMING_SALT);
    let delay = first_explosion_at(&mut t, size, structure, |_| ());
    let xz = xz_radius(size);
    let mut d = Draw::new(unit_id ^ SCORCH_SALT);
    let width = if xz > 1.2 { xz * 3.0 } else { xz * 4.0 };
    let heading = d.range(0.0, std::f32::consts::TAU);
    let texture = d.int(1, 10) as usize - 1;
    let life = d.range(300.0, 600.0);
    ScorchMark { delay, width, texture, heading, life }
}

const TIMING_SALT: u32 = 0x7151_0217;
const SCORCH_SALT: u32 = 0x5C0E_C217;

/// `DeathThread`'s wait (`Random(0, 0.5)`) and, for a structure with an XZ radius of 1 or
/// more, `CreateTimedStuctureUnitExplosion` + 0.5 s: when the scalable explosion goes off.
/// `hit` gets each timed explosion's `(time, offset)`.
fn first_explosion_at(t: &mut Draw, size: [f32; 3], structure: bool, mut hit: impl FnMut((f32, [f32; 3]))) -> f32 {
    let mut at = t.range(0.0, 0.5);
    if structure && xz_radius(size) >= 1.0 {
        let n = (xyz_radius(size) * t.int(2, 5) as f32).floor() as u32;
        for _ in 0..=n {
            let o = random_offset(size, 1.2, t);
            hit((at, o));
            at += t.range(0.2, 0.7);
        }
        at += 0.5;
    }
    at
}

/// `CreateDebrisProjectiles`: `GetRandomInt(1 + volume × 5, volume × 10)` chunks
/// (`volume` = the XYZ radius); FA's `GetRandomInt` floors `Random() × (b − a + 1) + a`.
pub fn debris_count(xyz: f32, d: &mut Draw) -> u32 {
    let (a, b) = (1.0 + xyz * 5.0, xyz * 10.0);
    (d.unit() * (b - a + 1.0) + a).floor().max(0.0) as u32
}

/// `Unit:ChooseAnimBlock`: `num = Random(0, totWeight)`, then the first entry with
/// `num < 1 + Σ weights so far`. Index into `anims`.
pub fn choose_anim(anims: &[AnimChoice], d: &mut Draw) -> Option<usize> {
    if anims.is_empty() {
        return None;
    }
    let tot: f32 = anims.iter().map(|a| a.weight.max(0.0)).sum();
    let num = if tot.fract() == 0.0 { d.int(0, tot as i64) as f32 } else { d.range(0.0, tot) };
    let mut val = 1.0;
    for (i, a) in anims.iter().enumerate() {
        val += a.weight.max(0.0);
        if num < val {
            return Some(i);
        }
    }
    None
}

/// `PlayAnimationThread`'s rate: `Random(RateMin × 10, RateMax × 10) / 10` when both are set,
/// else 1. Moho's `Random(a, b)` gives an integer when both bounds are whole numbers.
pub fn anim_rate(a: &AnimChoice, d: &mut Draw) -> f32 {
    let (lo, hi) = (a.rate_min * 10.0, a.rate_max * 10.0);
    let r = if lo.fract() == 0.0 && hi.fract() == 0.0 { d.int(lo as i64, hi as i64) as f32 } else { d.range(lo, hi) };
    (r / 10.0).max(0.01)
}

/// Deterministic draws for one death (FA's `Random()` calls, keyed by the unit id).
#[derive(Clone, Debug)]
pub struct Draw(u64);

impl Draw {
    pub fn new(unit_id: u32) -> Self {
        Self(u64::from(unit_id) ^ 0x217D_EA7D_5EED_0217)
    }
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// `[0, 1)`.
    pub fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.unit()
    }
    /// Inclusive integer `[a, b]`.
    pub fn int(&mut self, a: i64, b: i64) -> i64 {
        if b <= a {
            return a;
        }
        a + (self.next() % (b - a + 1) as u64) as i64
    }
}

// ---------------------------------------------------------------------------------------------
// Plan
// ---------------------------------------------------------------------------------------------

/// One timed thing a death does.
#[derive(Clone, Debug, PartialEq)]
pub enum Ev {
    /// `CreateScalableUnitExplosion`: the size-class emitters (+ the water splash on
    /// `Water`), a light flash `Random(6, 10) × scale`, debris chunks and a camera shake.
    /// The `Land` scorch is stamped by [`crate::decals::DecalTracker`] (same draws).
    Scalable,
    /// `CreateDefaultHitExplosion(AtBone)`: flash at half `scale` + `FireCloudMed01`.
    Hit { at: [f32; 3], scale: f32 },
    /// `CreateDefaultHitExplosionOffset`: `DefaultHitExplosion01` (no flash).
    HitOffset { at: [f32; 3] },
    /// Plain emitters at a point (`CreateEmitterAtEntity` / `CreateAttachedEmitter`).
    Emit { names: &'static [&'static str], at: [f32; 3], scale: f32 },
    /// `CreateLightParticle`: radius (m) and life (s).
    Flash { at: [f32; 3], radius: f32, secs: f32 },
    /// `CreateDebrisProjectiles` with `n` chunks.
    Debris { n: u32 },
    /// `ShakeCamera(radius, max, min, secs)`.
    Shake { radius: f32, max: f32, min: f32, secs: f32 },
    /// `CreateWreckageEffects`: smoke plumes on the fresh wreck.
    WreckSmoke,
    /// An aircraft that fell into the water: `DefaultProjectileWaterImpact`.
    WaterImpact,
}

impl Ev {
    /// Short name for the audit and the parity table.
    pub fn tag(&self) -> &'static str {
        match self {
            Ev::Scalable => "explosion",
            Ev::Hit { .. } => "hit",
            Ev::HitOffset { .. } => "hit-offset",
            Ev::Emit { .. } => "emit",
            Ev::Flash { .. } => "flash",
            Ev::Debris { .. } => "debris",
            Ev::Shake { .. } => "shake",
            Ev::WreckSmoke => "wreck-smoke",
            Ev::WaterImpact => "water-impact",
        }
    }
}

/// Where and how a unit died, as the renderer saw it.
#[derive(Clone, Debug)]
pub struct DeathCtx {
    pub unit_id: u32,
    /// Unit origin (FA `GetPosition`: the ground / water contact point for surface units).
    pub pos: [f32; 3],
    pub yaw: f32,
    /// FA layer at death (one bit of [`layer`]).
    pub layer: u8,
    /// Sim collision radius (m), for content units without `SizeX`.
    pub radius: f32,
    /// Death clip lengths at rate 1 (s), one per [`DeathSpec::anims`] entry.
    pub clip_secs: Vec<f32>,
    /// Named bones in world space (bind pose under the last drawn instance).
    pub bones: Vec<(String, [f32; 3])>,
    /// Render scale of the unit (world size of 1 FA unit; 1 = FA metric).
    pub scale: f32,
}

impl DeathCtx {
    fn bone(&self, name: &str) -> Option<[f32; 3]> {
        self.bones.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|b| b.1)
    }
    fn bone_or(&self, name: &str, d: &mut Draw, size: [f32; 3]) -> [f32; 3] {
        self.bone(name).unwrap_or_else(|| self.offset(random_offset(size, 1.0, d)))
    }
    fn random_bone(&self, d: &mut Draw, size: [f32; 3]) -> [f32; 3] {
        if self.bones.is_empty() {
            return self.offset(random_offset(size, 1.0, d));
        }
        let i = d.int(0, self.bones.len() as i64 - 1) as usize;
        self.bones[i].1
    }
    /// Unit-local offset (FA: x right, y up, z forward) to world.
    fn offset(&self, o: [f32; 3]) -> [f32; 3] {
        let (s, c) = self.yaw.sin_cos();
        let k = self.scale;
        [self.pos[0] + (o[0] * c + o[2] * s) * k, self.pos[1] + o[1] * k, self.pos[2] + (-o[0] * s + o[2] * c) * k]
    }
}

/// `GetRandomOffset(sx, sy, sz, scalar)`: x, z centred, y from the ground up.
fn random_offset(size: [f32; 3], k: f32, d: &mut Draw) -> [f32; 3] {
    let (sx, sy, sz) = (size[0] * k, size[1] * k, size[2] * k);
    [d.unit() * sx - sx * 0.5, d.unit() * sy, d.unit() * sz - sz * 0.5]
}

/// A death's timeline (seconds after the kill).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DeathPlan {
    pub events: Vec<(f32, Ev)>,
    /// The death clip and its FA rate, if one plays.
    pub clip: Option<(usize, f32)>,
    /// When the wreck takes the unit's place (FA `CreateWreckage`), or the unit is removed.
    pub wreck_at: f32,
    /// How long the unit mesh stays (`Destroy` after `DeathThreadDestructionWaitTime`).
    pub hold: f32,
    /// FA leaves a wreck on this layer (`WreckageLayers` and a wreck blueprint).
    pub fa_wreck: bool,
    /// The death plays FA's sinking threads (ships / subs on the water).
    pub sinks: bool,
    /// An aircraft that died in the air: the rest happens when it hits the ground
    /// ([`impact_plan`]).
    pub falls: bool,
}

/// What FA does from the kill on. `spec` is the type's data, `ctx` where it died.
pub fn plan(spec: &DeathSpec, ctx: &DeathCtx) -> DeathPlan {
    let mut d = Draw::new(ctx.unit_id);
    let size = spec.size(ctx.radius);
    let (xz, xyz) = (xz_radius(size), xyz_radius(size));
    let bp = &spec.bp;
    let mut p = DeathPlan {
        fa_wreck: bp.wreck && bp.wreck_layers & ctx.layer != 0 && !matches!(bp.class, DeathClass::Commander),
        ..DeathPlan::default()
    };
    // The first draw is always the clip (OnKilled forks PlayAnimationThread before DeathThread).
    let airborne = bp.class == DeathClass::Air && ctx.layer == layer::AIR;
    let clip = if airborne { None } else { choose_anim(&spec.anims, &mut d) };
    let clip_end = clip
        .and_then(|i| {
            let rate = anim_rate(&spec.anims[i], &mut d);
            p.clip = Some((i, rate));
            ctx.clip_secs.get(i).map(|s| s / rate)
        })
        .unwrap_or(0.0);
    if airborne {
        // AirUnit.OnKilled's falling branch: CreateUnitAirDestructionEffects, then the fall.
        p.events.push((0.0, Ev::Hit { at: ctx.pos, scale: xz }));
        p.events.push((0.0, Ev::Debris { n: debris_count(xyz, &mut d) }));
        p.falls = true;
        return p;
    }
    match bp.script {
        Script::Monkeylord | Script::Megalith => return spider_plan(p, spec, ctx, &mut d, size, clip_end),
        Script::Colossus | Script::Ythotha => return walker_plan(p, spec, ctx, &mut d, size, clip_end),
        _ => {}
    }
    let structure = bp.class == DeathClass::Structure;
    let sea_layer = ctx.layer & (layer::WATER | layer::SEABED | layer::SUB) != 0;
    let sinks = match bp.class {
        DeathClass::Sea => sea_layer,
        DeathClass::Sub => sea_layer && !spec.anims.is_empty(),
        _ => false,
    };
    p.sinks = sinks;
    if sinks {
        sink_threads(&mut p, spec, ctx, &mut d, size);
    }
    // CreateTimedStuctureUnitExplosion (shake over 0.45 s per explosion), then 0.5 s, then the
    // scalable explosion. Air units have no wait (`DestructionExplosionWaitDelayMax = 0`).
    let mut td = Draw::new(ctx.unit_id ^ TIMING_SALT);
    let mut hits = Vec::new();
    let mut t = first_explosion_at(&mut td, size, structure, |h| hits.push(h));
    if bp.class == DeathClass::Air {
        t = 0.0;
    }
    if let Some(&(t0, _)) = hits.first() {
        let n = hits.len().saturating_sub(1) as f32;
        p.events.push((t0, Ev::Shake { radius: 30.0, max: 1.0, min: 0.0, secs: 0.45 * n }));
    }
    for (at, o) in hits {
        p.events.push((at, Ev::HitOffset { at: ctx.offset(o) }));
    }
    p.events.push((t, Ev::Scalable));
    let end_fx = !matches!(bp.class, DeathClass::Sea);
    if clip.is_some() {
        t = t.max(clip_end);
        if end_fx {
            p.events.push((t, Ev::Scalable));
        }
    }
    p.wreck_at = t;
    if p.fa_wreck {
        p.events.push((t, Ev::WreckSmoke));
    }
    let wait_after = match bp.class {
        DeathClass::Sea => 5.0,
        DeathClass::Sub => 10.0,
        DeathClass::Commander => 2.0,
        _ => 0.0,
    };
    p.hold = t + if p.fa_wreck { 0.0 } else { wait_after };
    p.events.sort_by(|a, b| a.0.total_cmp(&b.0));
    p
}

/// What happens when a falling aircraft reaches the ground (`AirUnit.OnImpact`).
pub fn impact_plan(spec: &DeathSpec, ctx: &DeathCtx) -> DeathPlan {
    let mut d = Draw::new(ctx.unit_id ^ 0x5EA5_1DE5);
    let size = spec.size(ctx.radius);
    let mut p = DeathPlan::default();
    if ctx.layer & layer::WATER != 0 {
        p.events.push((0.0, Ev::WaterImpact));
        return p;
    }
    if spec.bp.script == Script::CrashBones {
        // OnAnimTerrainCollision on the watched bones: DefaultHitExplosion at scale 5 + debris.
        let n = ctx.bones.len().clamp(2, 8);
        for k in 0..n {
            let at = ctx.bones.get(k).map(|b| b.1).unwrap_or_else(|| ctx.offset(random_offset(size, 1.0, &mut d)));
            p.events.push((0.1 * k as f32, Ev::Hit { at, scale: 5.0 }));
        }
        p.events.push((0.0, Ev::Debris { n: debris_count(xyz_radius(size), &mut d) }));
    }
    p.fa_wreck = spec.bp.wreck && spec.bp.wreck_layers & layer::LAND != 0;
    p.events.push((0.0, Ev::Scalable));
    if p.fa_wreck {
        p.events.push((0.0, Ev::WreckSmoke));
    }
    p
}

/// `SeaUnit.ExplosionThread` / `SinkingThread` (and `SubUnit`'s), until the hull is removed.
fn sink_threads(p: &mut DeathPlan, spec: &DeathSpec, ctx: &DeathCtx, d: &mut Draw, size: [f32; 3]) {
    let vol = (size[0] * size[1] * size[2]).max(0.01);
    let rs = |d: &mut Draw| d.range(vol / 2.0, vol * 2.0) / (vol * 2.0);
    let horizon = 30.0;
    if spec.bp.class == DeathClass::Sub {
        let t = ((vol - 1.5) / (15.0 - 1.5)).clamp(0.0, 1.0);
        let s0 = 1.0 + t * 2.0;
        p.events.push((0.0, Ev::Emit { names: SUB_FIRST, at: ctx.pos, scale: s0 }));
        let (mut tt, mut dd) = (0.0, 0.0);
        while tt < horizon {
            let at = ctx.offset(random_offset(size, 1.0, d));
            let s = rs(d);
            p.events.push((tt, Ev::Emit { names: SEA_HIT, at, scale: s }));
            dd += 1.0;
            tt += (d.int(30, 70) as f32 / 10.0 + dd) / 10.0;
        }
        return;
    }
    let above = d.int(6, 20);
    let mut tt = 0.0;
    let mut i = above;
    while tt < horizon {
        if i > 0 {
            let at = ctx.random_bone(d, size);
            p.events.push((tt, Ev::Hit { at, scale: 1.0 }));
        }
        i -= 1;
        let at = ctx.random_bone(d, size);
        let s = rs(d);
        p.events.push((tt, Ev::Emit { names: SEA_HIT, at, scale: s }));
        tt += d.range(0.4, 1.0);
    }
    for k in 0..(horizon as u32) {
        let t = k as f32;
        if k < 8 {
            let s = rs(d);
            p.events
                .push((t, Ev::Emit { names: &[SINK_RIPPLES], at: ctx.offset(random_offset(size, 1.0, d)), scale: s }));
            p.events.push((t, Ev::Emit { names: &[SINK_WASH], at: ctx.offset(random_offset(size, 1.0, d)), scale: s }));
        }
        let s = rs(d);
        p.events
            .push((t, Ev::Emit { names: &[SINK_UNDER_WASH], at: ctx.offset(random_offset(size, 1.0, d)), scale: s }));
    }
}

/// URL0402 / XRL0403 `DeathThread` (no scalable explosion; the wreck at its end, 4.7 s).
fn spider_plan(
    mut p: DeathPlan,
    spec: &DeathSpec,
    ctx: &DeathCtx,
    d: &mut Draw,
    size: [f32; 3],
    _clip_end: f32,
) -> DeathPlan {
    let mega = spec.bp.script == Script::Megalith;
    let (turret, muzzle, proj, flash_bone) = if mega {
        ("Right_Turret", "Left_Turret_Barrel", "Flare_Muzzle03", "Right_Turret_Barrel")
    } else {
        ("Center_Turret", "Left_Turret_Muzzle", "Left_Projectile01", "Center_Turret")
    };
    let root = ctx.pos;
    let b = |name: &str, d: &mut Draw| ctx.bone_or(name, d, size);
    let ev = &mut p.events;
    let at = b(flash_bone, d);
    ev.push((0.0, Ev::Flash { at, radius: d.range(6.0, 10.0) * 4.5, secs: d.range(1.05, 1.45) }));
    ev.push((0.0, Ev::Emit { names: SPIDER_RING, at: root, scale: 1.0 }));
    let legs = ["Right_Leg01_B01", "Right_Leg03_B01", "Left_Leg03_B01"];
    let at = b(turret, d);
    ev.push((0.0, Ev::Emit { names: &[FIRE_PLUME], at, scale: 1.0 }));
    for l in legs {
        let at = b(l, d);
        ev.push((0.0, Ev::Emit { names: &[FIRE_PLUME], at, scale: 1.0 }));
    }
    for _ in 0..3 {
        ev.push((0.0, Ev::Emit { names: EXPLOSION_DEBRIS_LRG01, at: root, scale: 1.0 }));
    }
    let at = b(turret, d);
    ev.push((1.0, Ev::Hit { at, scale: 1.5 }));
    ev.push((1.0, Ev::Emit { names: DAMAGE_FIRE_SMOKE01, at, scale: 1.5 }));
    for l in legs {
        let at = b(l, d);
        ev.push((2.0, Ev::Emit { names: &[FIRE_PLUME], at, scale: 1.0 }));
    }
    // CreateDeathExplosionDustRing: 18 dust projectiles in a ring.
    for k in 0..18 {
        let a = k as f32 / 18.0 * std::f32::consts::TAU;
        let at = ctx.offset([a.sin() * 2.0, 1.5, a.cos() * 2.0 + if mega { 0.0 } else { 4.0 }]);
        ev.push((2.3, Ev::Emit { names: &[DUST_BLANKET], at, scale: 1.0 }));
    }
    ev.push((
        2.7,
        if mega {
            Ev::Shake { radius: 40.0, max: 4.0, min: 1.0, secs: 3.8 }
        } else {
            Ev::Shake { radius: 50.0, max: 5.0, min: 0.0, secs: 1.0 }
        },
    ));
    let at = b(muzzle, d);
    ev.push((2.7, Ev::Hit { at, scale: 1.0 }));
    ev.push((2.7, Ev::Emit { names: FOOTFALL01, at, scale: 2.0 }));
    ev.push((2.7, Ev::Emit { names: FOOTFALL01, at, scale: 2.0 }));
    for _ in 0..2 {
        ev.push((2.7, Ev::Emit { names: EXPLOSION_DEBRIS_LRG01, at: root, scale: 1.0 }));
    }
    let (n1, n2) = if mega { (2, 2) } else { (3, 3) };
    let leg = |side: &str, d: &mut Draw| format!("{side}_Leg0{}_B0{}", d.int(1, n1), d.int(1, n2));
    let at = b(turret, d);
    ev.push((3.2, Ev::Hit { at, scale: 2.0 }));
    let l = leg("Right", d);
    let at = b(&l, d);
    ev.push((3.2, Ev::Hit { at, scale: 0.25 }));
    let at = b(proj, d);
    ev.push((3.2, Ev::Hit { at, scale: 2.0 }));
    ev.push((3.2, Ev::Emit { names: &[FIRE_PLUME], at, scale: 1.0 }));
    let l = leg("Left", d);
    let at = b(&l, d);
    ev.push((3.7, Ev::Hit { at, scale: 0.25 }));
    let at = b(muzzle, d);
    ev.push((4.2, Ev::Hit { at, scale: 1.0 }));
    ev.push((4.2, Ev::Emit { names: EXPLOSION_DEBRIS_LRG01, at: root, scale: 1.0 }));
    let l = leg("Right", d);
    let at = b(&l, d);
    ev.push((4.2, Ev::Hit { at, scale: 0.25 }));
    let l = leg("Left", d);
    let at = b(&l, d);
    ev.push((4.7, Ev::Hit { at, scale: 0.25 }));
    let at = b(proj, d);
    ev.push((4.7, Ev::Hit { at, scale: 2.0 }));
    p.wreck_at = 4.7;
    p.hold = 4.7;
    if p.fa_wreck {
        ev.push((4.7, Ev::WreckSmoke));
    }
    p.events.sort_by(|a, b| a.0.total_cmp(&b.0));
    p
}

/// UAL0401 / XSL0401 `DeathThread`: bone explosions, the clip, the wreck (the Ythotha's
/// energy being spawns its effects; the being itself is a sim unit farust does not spawn).
fn walker_plan(
    mut p: DeathPlan,
    spec: &DeathSpec,
    ctx: &DeathCtx,
    d: &mut Draw,
    size: [f32; 3],
    clip_end: f32,
) -> DeathPlan {
    let b = |name: &str, d: &mut Draw| ctx.bone_or(name, d, size);
    let xyz = xyz_radius(size);
    let mut t;
    if spec.bp.script == Script::Colossus {
        let at = b("Torso", d);
        p.events.push((0.0, Ev::Hit { at, scale: 4.0 }));
        p.events.push((0.0, Ev::Debris { n: debris_count(xyz, d) }));
        for (tt, bone) in [
            (2.0, "Right_Leg_B02"),
            (2.1, "Right_Leg_B01"),
            (2.2, "Left_Arm_B02"),
            (2.5, "Right_Arm_B01"),
            (2.5, "Right_Leg_B01"),
        ] {
            let at = b(bone, d);
            p.events.push((tt, Ev::Hit { at, scale: 1.0 }));
        }
        t = 6.0;
    } else {
        let big = ["Torso", "Head", "pelvis"][d.int(0, 2) as usize];
        let at = b(big, d);
        p.events.push((0.0, Ev::Hit { at, scale: 4.0 }));
        p.events.push((0.0, Ev::Debris { n: debris_count(xyz, d) }));
        let bones = [
            "Right_Arm_B07",
            "Right_Arm_B03",
            "Left_Arm_B10",
            "Left_Arm_B07",
            "Chest_B01",
            "Chest_B03",
            "Right_Leg_B01",
            "Right_Leg_B02",
            "Right_Leg_B03",
            "Left_Leg_B17",
            "Left_Leg_B14",
            "Left_Leg_B15",
        ];
        t = 2.0;
        for _ in 0..d.int(4, 6) {
            let at = b(bones[d.int(0, bones.len() as i64 - 1) as usize], d);
            p.events.push((t, Ev::Hit { at, scale: 1.0 }));
            t += d.int(1, 3) as f32 / 10.0;
        }
        t += 3.5;
    }
    let at = b("Torso", d);
    p.events.push((t, Ev::Hit { at, scale: 5.0 }));
    t = t.max(clip_end);
    p.wreck_at = t;
    p.hold = t;
    if p.fa_wreck {
        p.events.push((t, Ev::WreckSmoke));
    }
    if spec.bp.script == Script::Ythotha {
        p.events.push((t, Ev::Emit { names: OTHUY_SPAWN, at: ctx.pos, scale: 1.0 }));
    }
    p.events.sort_by(|a, b| a.0.total_cmp(&b.0));
    p
}

// ---------------------------------------------------------------------------------------------
// Runner
// ---------------------------------------------------------------------------------------------

/// One audited event (`death-fx parity`, tests).
#[derive(Clone, Debug, PartialEq)]
pub struct Fired {
    pub unit: u32,
    pub at: f32,
    pub tag: &'static str,
    /// The FA emitters spawned (bare names), the size class for explosions.
    pub detail: String,
}

thread_local! {
    static AUDIT: std::cell::RefCell<Option<Vec<Fired>>> = const { std::cell::RefCell::new(None) };
}

/// Starts (or stops) recording fired death events on this thread.
pub fn set_audit(on: bool) {
    AUDIT.with(|a| *a.borrow_mut() = on.then(Vec::new));
}

/// The events fired since the last call (empty when the audit is off).
pub fn take_audit() -> Vec<Fired> {
    AUDIT.with(|a| a.borrow_mut().as_mut().map(std::mem::take).unwrap_or_default())
}

fn audit(f: impl FnOnce() -> Fired) {
    AUDIT.with(|a| {
        if let Some(v) = a.borrow_mut().as_mut() {
            v.push(f());
        }
    });
}

/// An FA emitter running for its `Lifetime` ticks at its `EmitRateCurve`.
#[derive(Clone, Debug)]
struct Running {
    name: &'static str,
    pos: [f32; 3],
    scale: f32,
    start: f32,
    tick: u32,
    end_tick: u32,
    acc: f32,
    thin: f32,
}

/// A debris chunk (`DebrisMisc04`: speed 5.5 ± 6, up 0.75 ± 0.5, gravity) with its smoke trail.
#[derive(Clone, Debug)]
struct Chunk {
    pos: [f32; 3],
    vel: [f32; 3],
    ground: f32,
    trail: f32,
    landed: bool,
}

/// Emitted particles per death at most (the pool evicts old bursts beyond its budget; this
/// keeps one large death from taking a whole small pool).
const DEATH_PARTICLE_CAP: f32 = 900.0;
/// Burst-class slots from which a death draws at its full caps (see the nuke runner).
const BURST_FULL_LOOK: f32 = 3000.0;

/// A playing death: fires its plan's events as its age passes their times.
#[derive(Clone, Debug)]
pub struct DeathRun {
    pub unit: u32,
    pub pos: [f32; 3],
    /// FA layer the explosions use (`Water` adds the splash).
    pub layer: u8,
    pub age: f32,
    size: [f32; 3],
    scale: f32,
    events: Vec<(f32, Ev)>,
    next: usize,
    running: Vec<Running>,
    chunks: Vec<Chunk>,
    draw: Draw,
    /// Shakes not yet handed out.
    pub shakes: Vec<crate::nuke_fx::Shake>,
}

impl DeathRun {
    pub fn new(plan: &DeathPlan, spec: &DeathSpec, ctx: &DeathCtx) -> Self {
        audit(|| Fired {
            unit: ctx.unit_id,
            at: 0.0,
            tag: "plan",
            detail: format!(
                "class={:?} layer={} wreck={:.3} hold={:.3} falls={} sinks={} clip={}",
                spec.bp.class,
                ctx.layer,
                plan.wreck_at,
                plan.hold,
                plan.falls,
                plan.sinks,
                plan.clip.map_or("-".to_string(), |(i, r)| format!("{i}@{r:.3}")),
            ),
        });
        Self {
            unit: ctx.unit_id,
            pos: ctx.pos,
            layer: ctx.layer,
            age: 0.0,
            size: spec.size(ctx.radius),
            scale: ctx.scale,
            events: plan.events.clone(),
            next: 0,
            running: Vec::new(),
            chunks: Vec::new(),
            draw: Draw::new(ctx.unit_id ^ 0xF1E1_D217),
            shakes: Vec::new(),
        }
    }

    pub fn alive(&self) -> bool {
        self.next < self.events.len() || !self.running.is_empty() || !self.chunks.is_empty()
    }

    /// Advances by `dt` seconds (sim-paced), spawning due events into `vfx`.
    pub fn advance(&mut self, dt: f32, ground: &dyn Fn(f32, f32) -> f32, vfx: &mut VfxSystem, lib: &EffectLibrary) {
        let dt = dt.clamp(0.0, 0.5);
        self.age += dt;
        while self.next < self.events.len() && self.events[self.next].0 <= self.age + 1e-4 {
            let ev = self.events[self.next].1.clone();
            let at = self.events[self.next].0;
            self.next += 1;
            self.fire(at, &ev, ground, vfx, lib);
        }
        self.run_emitters(vfx, lib);
        self.run_chunks(dt, vfx, lib);
    }

    fn start(&mut self, names: &'static [&'static str], pos: [f32; 3], scale: f32, lib: &EffectLibrary, at: f32) {
        for &name in names {
            let Some(em) = lib.nuke_emitter(name) else {
                let unit = self.unit;
                audit(|| Fired { unit, at, tag: "missing", detail: name.to_string() });
                continue;
            };
            self.start_one(name, em, pos, scale, at, None);
        }
    }

    fn start_one(
        &mut self,
        name: &'static str,
        em: &crate::effects::CompiledEmitter,
        pos: [f32; 3],
        scale: f32,
        at: f32,
        life_ticks: Option<f32>,
    ) {
        let life = life_ticks.unwrap_or(if em.bp.lifetime > 0.0 { em.bp.lifetime } else { 10.0 });
        let end_tick = (life.ceil() as u32).clamp(1, 1200);
        self.running.push(Running { name, pos, scale, start: at, tick: 0, end_tick, acc: 0.0, thin: 1.0 });
    }

    fn fire(&mut self, at: f32, ev: &Ev, ground: &dyn Fn(f32, f32) -> f32, vfx: &mut VfxSystem, lib: &EffectLibrary) {
        let unit = self.unit;
        let k = self.scale;
        let xz = xz_radius(self.size);
        let xyz = xyz_radius(self.size);
        let mut detail = String::new();
        match *ev {
            Ev::Scalable => {
                let class = SizeClass::of(xz);
                self.start(class.emitters(), self.pos, k, lib, at);
                detail.push_str(class.template());
                if self.layer == layer::WATER {
                    let env = if xz < 0.5 { WATER_SPLASH01 } else { WATER_IMPACT };
                    self.start(env, self.pos, k, lib, at);
                    detail.push_str(if xz < 0.5 { "+WaterSplash01" } else { "+DefaultProjectileWaterImpact" });
                }
                let r = self.draw.range(6.0, 10.0) * xz * k;
                let life = self.draw.range(10.5, 14.5) / 10.0;
                light(vfx, self.pos, r, life);
                let n = debris_count(xyz, &mut self.draw);
                self.debris(n, ground);
                let (lmod, mmul) = if class == SizeClass::Large { (1.0, 0.25) } else { (0.0, 1.0) };
                self.shakes.push(crate::nuke_fx::Shake {
                    pos: self.pos,
                    radius: 30.0 * xz * k,
                    max: xz * mmul,
                    min: 0.0,
                    secs: 0.5 + lmod,
                });
                detail.push_str(&format!(" debris {n} flash {r:.1}"));
            }
            Ev::Hit { at: p, scale } => {
                let r = self.draw.range(6.0, 10.0) * scale * 0.5 * k;
                let life = self.draw.range(10.5, 14.5) / 10.0;
                light(vfx, p, r, life);
                self.start(FIRE_CLOUD_MED01, p, k, lib, at);
                detail = format!("FireCloudMed01 scale {scale:.2}");
            }
            Ev::HitOffset { at: p } => {
                self.start(HIT_EXPLOSION01, p, k, lib, at);
                detail.push_str("DefaultHitExplosion01");
            }
            Ev::Emit { names, at: p, scale } => {
                self.start(names, p, scale * k, lib, at);
                detail = names.join("+");
            }
            Ev::Flash { at: p, radius, secs } => {
                light(vfx, p, radius * k, secs);
                detail = format!("{radius:.1}");
            }
            Ev::Debris { n } => {
                self.debris(n, ground);
                detail = n.to_string();
            }
            Ev::Shake { radius, max, min, secs } => {
                self.shakes.push(crate::nuke_fx::Shake { pos: self.pos, radius: radius * k, max, min, secs });
            }
            Ev::WreckSmoke => {
                // CreateWreckageEffects: by XYZ radius 1 / 2 random plumes or the large table
                // at random offsets; ScaleEmittersParam LIFETIME 100–1000 ticks, ScaleEmitter
                // 0.25–1.
                let (names, pick): (&'static [&'static str], usize) = if xyz < 0.5 {
                    (WRECK_SMOKE, 1)
                } else if xyz > 1.5 {
                    (WRECK_SMOKE_LRG, WRECK_SMOKE_LRG.len())
                } else {
                    (WRECK_SMOKE, 2)
                };
                for j in 0..pick {
                    let name = if pick == names.len() { names[j] } else { names[self.draw.int(0, 3) as usize] };
                    let Some(em) = lib.nuke_emitter(name) else { continue };
                    let off = if pick == names.len() {
                        [self.draw.range(-0.5, 0.5) * self.size[0], 0.0, self.draw.range(-0.5, 0.5) * self.size[2]]
                    } else {
                        [0.0; 3]
                    };
                    let p = [self.pos[0] + off[0] * k, self.pos[1], self.pos[2] + off[2] * k];
                    let life = self.draw.range(100.0, 1000.0);
                    let s = self.draw.range(0.25, 1.0) * k;
                    self.start_one(name, em, p, s, at, Some(life));
                    detail.push_str(name);
                    detail.push(' ');
                }
            }
            Ev::WaterImpact => {
                self.start(WATER_IMPACT, self.pos, k, lib, at);
                detail.push_str("DefaultProjectileWaterImpact");
            }
        }
        let tag = ev.tag();
        audit(|| Fired { unit, at, tag, detail });
    }

    fn debris(&mut self, n: u32, ground: &dyn Fn(f32, f32) -> f32) {
        let k = self.scale;
        for _ in 0..n.min(24) {
            let o = random_offset(self.size, 1.0, &mut self.draw);
            let dir = random_offset(self.size, 10.0, &mut self.draw);
            let pos = [self.pos[0] + o[0] * k, self.pos[1] + o[1] * k, self.pos[2] + o[2] * k];
            let l = (dir[0] * dir[0] + (dir[1] + 4.5).powi(2) + dir[2] * dir[2]).sqrt().max(1e-3);
            let speed = (5.5 + self.draw.range(-6.0, 6.0)).abs().clamp(1.0, 24.0) * k;
            let vel = [dir[0] / l * speed, (dir[1] + 4.5) / l * speed, dir[2] / l * speed];
            self.chunks.push(Chunk { pos, vel, ground: ground(pos[0], pos[2]), trail: 0.0, landed: false });
        }
    }

    fn run_emitters(&mut self, vfx: &mut VfxSystem, lib: &EffectLibrary) {
        let age = self.age;
        let room = (vfx.burst_budget() as f32 / BURST_FULL_LOOK).min(1.0);
        for r in &mut self.running {
            if age < r.start {
                continue;
            }
            let Some(em) = lib.nuke_emitter(r.name) else {
                r.tick = r.end_tick;
                continue;
            };
            if r.tick == 0 {
                let expected: f32 = (0..r.end_tick).map(|t| em.bp.emit_rate.eval(emit_x(&em.bp, t)).0.max(0.0)).sum();
                let cap = DEATH_PARTICLE_CAP * room;
                r.thin = if expected > cap { cap / expected } else { 1.0 };
            }
            let due = (((age - r.start) * 10.0).floor() as u32 + 1).min(r.end_tick);
            while r.tick < due {
                let x = emit_x(&em.bp, r.tick);
                r.acc += em.bp.emit_rate.eval(x).0.max(0.0) * r.thin;
                let n = r.acc.floor();
                r.acc -= n;
                if n >= 1.0 {
                    vfx.spawn_emitter_fa_metric(
                        em,
                        r.pos,
                        [0.0; 3],
                        x,
                        r.scale,
                        n as usize,
                        None,
                        lib.sprite_edge(em.tex_layer),
                    );
                }
                r.tick += 1;
            }
        }
        self.running.retain(|r| r.tick < r.end_tick);
    }

    fn run_chunks(&mut self, dt: f32, vfx: &mut VfxSystem, lib: &EffectLibrary) {
        if self.chunks.is_empty() || dt <= 0.0 {
            return;
        }
        let trail = lib.nuke_emitter(DEBRIS_TRAIL);
        let mut landed = Vec::new();
        for c in &mut self.chunks {
            c.vel[1] -= 9.8 * dt;
            for i in 0..3 {
                c.pos[i] += c.vel[i] * dt;
            }
            c.trail += dt;
            if let Some(em) = trail
                && c.trail >= 0.1
            {
                c.trail = 0.0;
                vfx.spawn_emitter_fa_metric(
                    em,
                    c.pos,
                    [0.0; 3],
                    0.0,
                    self.scale,
                    1,
                    None,
                    lib.sprite_edge(em.tex_layer),
                );
            }
            if c.pos[1] <= c.ground && c.vel[1] < 0.0 {
                c.landed = true;
                landed.push([c.pos[0], c.ground, c.pos[2]]);
            }
        }
        self.chunks.retain(|c| !c.landed);
        for p in landed {
            let at = self.age;
            self.start(DEBRIS_LAND, p, self.scale * 0.5, lib, at);
        }
    }
}

/// Curve x of emitter tick `t` (curves repeat every `Repeattime` ticks).
fn emit_x(bp: &crate::effects::EmitterBp, t: u32) -> f32 {
    let rep = bp.repeat_time;
    if rep > 0.0 { (t as f32) % rep.max(1.0) } else { t as f32 }
}

/// `CreateLightParticle(.., size, lifetime, 'glow_03', 'ramp_flare_02')`: a warm additive
/// ground light of radius `r` (m) for `secs`.
fn light(vfx: &mut VfxSystem, pos: [f32; 3], r: f32, secs: f32) {
    if r <= 0.05 {
        return;
    }
    // A large light is a faint wash over the ground, not a solid disc.
    let a = 0.5 * (4.0 / (4.0 + r)).sqrt();
    let mut q = Particle::from_two_colors(
        [pos[0], pos[1] + 0.25, pos[2]],
        [0.0; 3],
        0.0,
        // `size` is the lit radius; the quad's size is its half-extent, the glow fades out
        // towards the rim.
        r * 0.55,
        r * 0.75,
        [1.0, 0.62, 0.28, a],
        [0.85, 0.3, 0.06, 0.0],
        secs.max(0.1),
        0.0,
    );
    q.flat = true;
    vfx.push_nuke(q);
}

/// Whether the Phase 217 deaths are on (`FARUST_DEATH_FX=0`: the Phase 144 look, for before /
/// after evidence only).
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_DEATH_FX").map_or(true, |v| v.trim() != "0"))
}

pub mod parity;

#[cfg(test)]
mod tests;
