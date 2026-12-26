//! Phase 207: strategic nukes (and commander death nukes, which FA builds from the same
//! controllers) drawn as FA stages them, not as one burst.
//!
//! FA does not draw a nuke with one effect template. The missile's `OnImpact` spawns an effect
//! controller (a `NullShell` projectile) whose script forks threads that create, over the next
//! seconds, light particles, emitters at the controller, effect projectiles that carry emitters
//! outward / upward, scaled meshes, decals and camera shakes:
//!
//! | faction | missile → controller |
//! |---|---|
//! | UEF | `TIFMissileNuke01` → `UEFNukeEffectController01` (ACU: `TIFMissileNukeCDR`, same controller) |
//! | Aeon | `AIFQuantumWarhead01` → `AIFQuantumWarhead02` (ACU death weapon: `AIFQuantumWarhead02`) |
//! | Cybran | `CIFEMPFluxWarhead01` → `CIFEMPFluxWarhead02` (ACU death weapon: `CIFEMPFluxWarhead02`) |
//! | Seraphim | `SIFInainoStrategicMissile01` → `InainoEffectController01` (ACU death weapon: same) |
//!
//! [`stages`] lists each controller's stages with the script's own times, sizes and emitters
//! (each [`Stage`] names its source). [`NukeSequence`] plays them: FA emitters are emitted tick by
//! tick from their own `EmitRateCurve` over their own `Lifetime` (thinned to a per-stage particle
//! cap), in FA units ([`VfxSystem::spawn_emitter_fa_metric`]); FA's mesh stages (the UEF fireball
//! dome, the Cybran plume spheres, the Aeon distortion sphere) and `CreateLightParticle` lights are
//! drawn as procedural particles sized from the mesh bounds × the script's scale curve.
//! Render and audio only: nothing here feeds the sim.

use crate::effects::{ColorRamp, EffectLibrary};
use crate::vfx::{Particle, VfxSystem, hash_signed};

/// Every FA emitter a nuke / intercept stage names (compiled into
/// [`EffectLibrary::nuke_fa`]).
pub const FA_EMITTERS: &[&str] = &[
    // UEF (`EffectTemplates.lua` TNukeRings01, TNukeHeadEffects01–03, TNukeBaseEffects02,
    // TNukeGroundConvectionEffects01, TNukeFlavorPlume01; UEFNukeShockwave01 / 02 FxTrails).
    "nuke_concussion_ring_01",
    "nuke_concussion_ring_02",
    "nuke_blanket_smoke_01",
    "nuke_blanket_smoke_02",
    "nuke_plume_01",
    "nuke_head_smoke_03",
    "nuke_head_smoke_04",
    "nuke_head_fire_01",
    "nuke_base05",
    "nuke_mist_01",
    "nuke_smoke_trail01",
    // Aeon (`AIFQuantumWarhead02`: NormalEffects, CloudFlareEffects01, the closing ring).
    "quantum_warhead_01",
    "quantum_warhead_02",
    "quantum_warhead_04",
    "quantum_warhead_ring_01",
    // Cybran (`CIFEMPFluxWarhead02` PlumeEffects / NormalEffects, `CIFEMPFluxWarhead03`).
    "empfluxwarhead_concussion_ring_01",
    "empfluxwarhead_concussion_ring_02",
    "empfluxwarhead_01",
    "empfluxwarhead_02",
    "empfluxwarhead_03",
    "empfluxwarhead_04",
    "empfluxwarhead_fallout_01",
    // Seraphim (`EffectTemplates.lua` SIFInainoHit01 / 02, SIFInainoDetonate01,
    // SIFInainoPlumeFxTrails01–03, SIFInainoHitRingProjectileFxTrails01).
    "seraphim_inaino_hit_01",
    "seraphim_inaino_hit_02",
    "seraphim_inaino_hit_03",
    "seraphim_inaino_hit_04",
    "seraphim_inaino_hit_05",
    "seraphim_inaino_hit_06",
    "seraphim_inaino_hit_07",
    "seraphim_inaino_hit_08",
    "seraphim_inaino_concussion_01",
    "seraphim_inaino_concussion_02",
    "seraphim_inaino_concussion_03",
    "seraphim_inaino_concussion_04",
    "seraphim_inaino_explode_01",
    "seraphim_inaino_explode_02",
    "seraphim_inaino_explode_03",
    "seraphim_inaino_explode_04",
    "seraphim_inaino_explode_05",
    "seraphim_inaino_explode_06",
    "seraphim_inaino_explode_07",
    "seraphim_inaino_explode_08",
    "seraphim_inaino_plume_fxtrails_01",
    "seraphim_inaino_plume_fxtrails_02",
    "seraphim_inaino_plume_fxtrails_03",
    "seraphim_inaino_plume_fxtrails_04",
    "seraphim_inaino_plume_fxtrails_05",
    "seraphim_inaino_plume_fxtrails_06",
    "seraphim_inaino_hitring_fxtrails_01",
    "seraphim_inaino_hitring_fxtrails_02",
    // Anti-nuke interceptor hits (FxImpactProjectile): TMissileHit01 (UEF ×5, Cybran),
    // ASaintImpact01 (Aeon), SKhuAntiNukeHit (Seraphim).
    "terran_missile_hit_01",
    "terran_missile_hit_02",
    "terran_missile_hit_03",
    "terran_missile_hit_04",
    "flash_03",
    "saint_launch_01",
    "saint_launch_02",
    "seraphim_khu_anti_nuke_hit_01",
    "seraphim_khu_anti_nuke_hit_02",
    "seraphim_khu_anti_nuke_hit_03",
    "seraphim_khu_anti_nuke_hit_04",
    "seraphim_khu_anti_nuke_hit_05",
    "seraphim_khu_anti_nuke_hit_06",
    "seraphim_khu_anti_nuke_hit_07",
    "seraphim_khu_anti_nuke_hit_08",
    "seraphim_khu_anti_nuke_hit_09",
];

/// Ramps of the controllers' `CreateLightParticle` calls (`textures/particles/<name>.dds`).
pub const FA_LIGHT_RAMPS: &[&str] =
    &["ramp_red_02", "ramp_fire_06", "ramp_nuke_04", "ramp_quantum_warhead_flash_01", "ramp_red_09", "ramp_white_07"];

/// Whose nuke look a strategic missile / commander death gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NukeLook {
    Uef,
    Aeon,
    Cybran,
    Seraphim,
    /// Content factions (their own art style, procedural; see [`content_stages`]).
    Bloom,
    Lattice,
    Rustborn,
}

impl NukeLook {
    pub const ALL: [NukeLook; 7] = [
        NukeLook::Uef,
        NukeLook::Aeon,
        NukeLook::Cybran,
        NukeLook::Seraphim,
        NukeLook::Bloom,
        NukeLook::Lattice,
        NukeLook::Rustborn,
    ];

    pub fn key(self) -> &'static str {
        match self {
            NukeLook::Uef => "uef",
            NukeLook::Aeon => "aeon",
            NukeLook::Cybran => "cybran",
            NukeLook::Seraphim => "seraphim",
            NukeLook::Bloom => "bloom",
            NukeLook::Lattice => "lattice",
            NukeLook::Rustborn => "rustborn",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.key().eq_ignore_ascii_case(key.trim()))
    }

    #[cfg(test)]
    pub fn is_fa(self) -> bool {
        matches!(self, NukeLook::Uef | NukeLook::Aeon | NukeLook::Cybran | NukeLook::Seraphim)
    }

    /// The look of `army`'s nukes: its faction key, else the faction's FA effect style, else UEF.
    pub fn of_army(world: &crate::skirmish::Skirmish, army: crate::skirmish::ArmyId) -> Self {
        world
            .faction(army)
            .and_then(|f| Self::from_key(&f.key).or_else(|| Self::from_key(f.effects_key())))
            .unwrap_or(NukeLook::Uef)
    }
}

/// FA `ShakeCamera(radius, maxShakeEpicenter, minShakeAtRadius, interval)` at `pos`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shake {
    pub pos: [f32; 3],
    pub radius: f32,
    pub max: f32,
    pub min: f32,
    pub secs: f32,
}

impl Shake {
    /// FA's falloff: `max` at the epicenter, `min` at `radius`, nothing beyond.
    pub fn strength_at(&self, xz: [f32; 2]) -> f32 {
        let d = (xz[0] - self.pos[0]).hypot(xz[1] - self.pos[2]);
        if d > self.radius {
            return 0.0;
        }
        self.max + (self.min - self.max) * (d / self.radius.max(1e-3))
    }
}

/// FA's ground mark of a nuke (`CreateDecal(pos, heading, texture, '', type, sizeX, sizeZ,
/// lod, duration = 0 (permanent), army)`); `size` is the decal's full width in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecalSpec {
    pub texture: &'static str,
    pub size: f32,
    pub at: f32,
}

/// FA's decals per look (content looks: a plain scorch of the damage diameter).
pub fn decals(look: NukeLook) -> &'static [DecalSpec] {
    match look {
        // UEFNukeEffectController01 EffectThread, after WaitSeconds(0.25) + (0.55).
        NukeLook::Uef => &[
            DecalSpec { texture: "crater01", size: 50.0, at: 0.8 },
            DecalSpec { texture: "nuke_scorch_003", size: 60.0, at: 0.8 },
        ],
        // AIFQuantumWarhead02 ShakeAndBurnMe, after WaitSeconds(0.5).
        NukeLook::Aeon => &[DecalSpec { texture: "crater01", size: 50.0, at: 0.5 }],
        // CIFEMPFluxWarhead02 ForceThread, after WaitSeconds(0.5).
        NukeLook::Cybran => &[DecalSpec { texture: "nuke_scorch_001", size: 28.0, at: 0.5 }],
        // InainoEffectController01 MainBlast, after WaitSeconds(5).
        NukeLook::Seraphim => &[DecalSpec { texture: "scorch_012", size: 80.0, at: 5.0 }],
        NukeLook::Bloom | NukeLook::Rustborn => &[DecalSpec { texture: "nuke_scorch_001", size: 52.0, at: 0.5 }],
        NukeLook::Lattice => &[DecalSpec { texture: "nuke_scorch_001", size: 40.0, at: 0.3 }],
    }
}

/// Camera shakes per look (FA `ShakeCamera` calls; times after impact).
pub fn shakes(look: NukeLook) -> &'static [(f32, f32, f32, f32, f32)] {
    // (at, radius, max, min, secs)
    match look {
        // UEFNukeEffectController01 / TIFMissileNuke01 call no ShakeCamera.
        NukeLook::Uef => &[],
        // AIFQuantumWarhead02 ShakeAndBurnMe.
        NukeLook::Aeon => &[(0.0, 75.0, 3.0, 0.0, 10.0), (0.5, 105.0, 10.0, 0.0, 2.0), (2.5, 75.0, 1.0, 0.0, 15.0)],
        // CIFEMPFluxWarhead02 CreateNuclearExplosion.
        NukeLook::Cybran => &[(0.0, 75.0, 3.0, 0.0, 20.0)],
        // InainoEffectController01 MainBlast.
        NukeLook::Seraphim => &[(5.0, 55.0, 10.0, 0.0, 2.5)],
        NukeLook::Bloom | NukeLook::Rustborn => &[(0.0, 70.0, 4.0, 0.0, 3.0)],
        NukeLook::Lattice => &[(0.0, 70.0, 3.0, 0.0, 2.0)],
    }
}

/// FA effect projectiles carrying a stage's emitters: `n` of them around a ring of radius `r`
/// at height `y`, heading outward (`out`) and up (`up`, relative), at `speed` m/s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Carriers {
    pub n: u32,
    pub r: f32,
    pub y: f32,
    pub out: f32,
    pub up: f32,
    /// `up` gets a random extra in `0..up_rand` per carrier (FA `RandomFloat`).
    pub up_rand: f32,
    pub speed: f32,
    /// `speed` gets a random extra in `0..speed_rand` per carrier.
    pub speed_rand: f32,
    /// Acceleration along the heading (m/s², stops at zero speed).
    pub accel: f32,
    /// At `switch_at` s (carrier time): new speed along the heading (or straight up when
    /// `switch_up`), new accel and a ballistic (vertical) acceleration.
    pub switch_at: f32,
    pub switch_speed: Option<f32>,
    pub switch_up: bool,
    pub switch_accel: f32,
    /// Ballistic (vertical) acceleration before and after the switch (m/s²).
    pub ballistic: f32,
    pub switch_ballistic: f32,
    /// Carrier lifetime (s): its emitters stop with it.
    pub life: f32,
    /// Seconds between carrier births (FA loops that `WaitSeconds` between spawns).
    pub stagger: f32,
    /// Seconds after birth before the carried emitters start.
    pub emit_delay: f32,
}

impl Carriers {
    pub const ONE: Carriers = Carriers {
        n: 1,
        r: 0.0,
        y: 0.0,
        out: 0.0,
        up: 0.0,
        up_rand: 0.0,
        speed: 0.0,
        speed_rand: 0.0,
        accel: 0.0,
        switch_at: f32::INFINITY,
        switch_speed: None,
        switch_up: false,
        switch_accel: 0.0,
        ballistic: 0.0,
        switch_ballistic: 0.0,
        life: 60.0,
        stagger: 0.0,
        emit_delay: 0.0,
    };
}

/// A procedural particle group: FA's mesh stages and light particles, and the content looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Puffs {
    pub n: u32,
    /// Spawn ring radius (m) and height range.
    pub ring: f32,
    pub y: (f32, f32),
    pub v_out: f32,
    pub v_up: f32,
    pub accel_up: f32,
    /// Full width (m) at birth and death.
    pub size: (f32, f32),
    pub life: (f32, f32),
    pub c0: [f32; 4],
    pub c1: [f32; 4],
    /// `vfx` mode: 0 additive glow, 1 smoke, 2 shockwave ring.
    pub mode: f32,
    pub flat: bool,
}

/// What one stage draws.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// FA `CreateLightParticle(entity, -1, army, size, lifetime_ticks, texture, ramp)`: an
    /// additive glow of radius `radius` m (camera-facing when `billboard`, else flat on the
    /// ground) for `life` s, coloured by `ramp` (FA's ramp texture when loaded, else `rgb`).
    Light { radius: f32, life: f32, ramp: &'static str, rgb: [f32; 3], alpha: f32, billboard: bool },
    /// FA emitters (by bare name), scaled by `scale`, at height `y` over the impact, or carried
    /// by `carriers`; at most `cap` particles per emitter over its whole run.
    Emit { names: &'static [&'static str], scale: f32, y: f32, cap: u32, carriers: Option<Carriers> },
    /// Procedural particles.
    Proc(Puffs),
}

/// One timed stage of a nuke look.
#[derive(Debug, Clone, PartialEq)]
pub struct Stage {
    /// Seconds after impact (FA: the script's `WaitSeconds` sum).
    pub at: f32,
    pub kind: Kind,
    /// Where the numbers come from.
    pub src: &'static str,
}

fn emit(at: f32, names: &'static [&'static str], scale: f32, y: f32, cap: u32, src: &'static str) -> Stage {
    Stage { at, kind: Kind::Emit { names, scale, y, cap, carriers: None }, src }
}

fn carried(at: f32, names: &'static [&'static str], scale: f32, cap: u32, c: Carriers, src: &'static str) -> Stage {
    Stage { at, kind: Kind::Emit { names, scale, y: 0.0, cap, carriers: Some(c) }, src }
}

fn light(
    at: f32,
    radius: f32,
    ticks: f32,
    ramp: &'static str,
    rgb: [f32; 3],
    billboard: bool,
    src: &'static str,
) -> Stage {
    let alpha = if radius > 120.0 { 0.32 } else { 0.85 };
    Stage { at, kind: Kind::Light { radius, life: ticks / 10.0, ramp, rgb, alpha, billboard }, src }
}

fn puffs(at: f32, p: Puffs, src: &'static str) -> Stage {
    Stage { at, kind: Kind::Proc(p), src }
}

const P: Puffs = Puffs {
    n: 1,
    ring: 0.0,
    y: (0.0, 0.0),
    v_out: 0.0,
    v_up: 0.0,
    accel_up: 0.0,
    size: (1.0, 1.0),
    life: (1.0, 1.0),
    c0: [1.0; 4],
    c1: [1.0, 1.0, 1.0, 0.0],
    mode: 0.0,
    flat: false,
};

/// The stages of `look`'s strategic nuke (FA factions: their controller scripts).
pub fn stages(look: NukeLook) -> Vec<Stage> {
    let mut s = match look {
        NukeLook::Uef => uef_stages(),
        NukeLook::Aeon => aeon_stages(),
        NukeLook::Cybran => cybran_stages(),
        NukeLook::Seraphim => seraphim_stages(),
        _ => content_stages(look),
    };
    // The sequence fires stages in list order as its age passes them.
    s.sort_by(|a, b| a.at.total_cmp(&b.at));
    s
}

fn uef_stages() -> Vec<Stage> {
    // The thread waits 0.25 s after the first light, then 0.55 s, then 0.1 s, then 8.9 s.
    let t1 = 0.25;
    let t2 = t1 + 0.55;
    let t3 = t2 + 0.1 + 8.9;
    let shock1 = Carriers { n: 12, r: 8.0, y: 1.5, out: 1.0, speed: 5.0, accel: -0.5, life: 30.0, ..Carriers::ONE };
    let shock2 = Carriers {
        n: 32,
        r: 8.0,
        y: 2.5,
        out: 1.0,
        speed: 7.0,
        switch_at: 3.0,
        switch_accel: -0.45,
        life: 30.0,
        ..Carriers::ONE
    };
    let head = Carriers {
        n: 10,
        r: 10.0,
        y: -5.0,
        out: 1.0,
        speed: 1.0,
        switch_at: 1.0,
        switch_speed: Some(3.0),
        switch_up: true,
        switch_ballistic: -0.05,
        life: 33.0,
        ..Carriers::ONE
    };
    let flavor = Carriers {
        n: 8,
        out: 1.0,
        up: 0.2,
        up_rand: 0.8,
        speed: 3.4 + 0.6 * 2.0,
        speed_rand: 0.6 * 3.0,
        switch_at: 3.0,
        switch_speed: Some(2.0),
        switch_ballistic: -0.15,
        life: 30.0,
        ..Carriers::ONE
    };
    let plume = Carriers {
        y: 1.0,
        switch_at: 4.0,
        switch_speed: Some(3.0),
        switch_up: true,
        life: 20.0,
        emit_delay: 4.0,
        ..Carriers::ONE
    };
    let base = Carriers { n: 8, r: 2.0, y: 2.5, out: 1.0, speed: 12.0, speed_rand: 6.0, life: 125.0, ..Carriers::ONE };
    vec![
        light(
            0.0,
            35.0,
            4.0,
            "ramp_red_02",
            [1.0, 0.35, 0.2],
            true,
            "CreateLightParticle 35, 4 ticks, glow_02 / ramp_red_02",
        ),
        light(
            t1,
            80.0,
            20.0,
            "ramp_fire_06",
            [1.0, 0.7, 0.35],
            true,
            "CreateLightParticle 80, 20 ticks, glow_03 / ramp_fire_06",
        ),
        // UEFNukeEffect01: Sphere01 (radius 0.5) × UniformScale 17, 5 m below the ground,
        // scale + 0.30 × 17 / s for 4 s (dome radius 8.5 → 18.7 m), then it rises at 3 m/s
        // (ballistic −0.5), flattens and shrinks (−0.1 × 17 / s from 9 s).
        puffs(
            t1,
            Puffs {
                n: 14,
                ring: 7.0,
                y: (0.0, 9.0),
                v_out: 2.6,
                v_up: 0.25,
                size: (17.0, 30.0),
                life: (4.0, 4.6),
                c0: [1.0, 0.86, 0.55, 0.95],
                c1: [1.0, 0.45, 0.10, 0.55],
                ..P
            },
            "UEFNukeEffect01 fireball dome (Sphere01 × 17, +0.30 × 17/s for 4 s)",
        ),
        puffs(
            t1 + 4.0,
            Puffs {
                n: 14,
                ring: 12.0,
                y: (2.0, 13.0),
                v_out: -0.3,
                v_up: 2.0,
                accel_up: -0.15,
                size: (30.0, 8.0),
                life: (14.0, 20.0),
                c0: [1.0, 0.55, 0.18, 0.85],
                c1: [0.25, 0.12, 0.06, 0.0],
                ..P
            },
            "UEFNukeEffect01 after 4 s: rises 3 m/s (ballistic −0.5), flattens, shrinks from 9 s",
        ),
        emit(
            t1,
            &["nuke_concussion_ring_01", "nuke_concussion_ring_02"],
            1.0,
            0.0,
            8,
            "TNukeRings01 at the controller",
        ),
        carried(
            t1,
            &["nuke_blanket_smoke_02"],
            1.0,
            180,
            shock1,
            "CreateInitialFireballSmokeRing: 12 × UEFNukeShockwave01",
        ),
        carried(
            t1,
            &["nuke_blanket_smoke_01"],
            0.5,
            240,
            shock2,
            "CreateOuterRingWaveSmokeRing: 32 × UEFNukeShockwave02",
        ),
        carried(
            t1,
            &["nuke_head_fire_01"],
            1.0,
            140,
            head,
            "CreateHeadConvectionSpinners: 10 × UEFNukeEffect03 (TNukeHeadEffects03)",
        ),
        carried(
            t1,
            &["nuke_head_smoke_03", "nuke_head_smoke_04"],
            1.0,
            110,
            Carriers { emit_delay: 6.0, ..head },
            "UEFNukeEffect03 after 6 s (TNukeHeadEffects02)",
        ),
        carried(t1, &["nuke_smoke_trail01"], 1.0, 120, flavor, "CreateFlavorPlumes: 8 × UEFNukeFlavorPlume01"),
        carried(t1, &["nuke_plume_01"], 1.0, 160, plume, "UEFNukeEffect02: TNukeHeadEffects01 after 4 s, rising 3 m/s"),
        light(
            t2,
            300.0,
            250.0,
            "ramp_nuke_04",
            [1.0, 0.62, 0.3],
            false,
            "CreateLightParticle 300, 250 ticks, glow_03 / ramp_nuke_04",
        ),
        emit(
            t3,
            &["nuke_mist_01"],
            1.0,
            0.0,
            240,
            "CreateGroundPlumeConvectionEffects: TNukeGroundConvectionEffects01",
        ),
        carried(
            t3,
            &["nuke_base05"],
            1.0,
            200,
            base,
            "CreateGroundPlumeConvectionEffects: 8 × UEFNukeEffect05 (TNukeBaseEffects02)",
        ),
    ]
}

fn aeon_stages() -> Vec<Stage> {
    // InnerCloudFlares: 50 flares (CloudFlareEffects01) at 4 m around the controller, one
    // every RandomFloat(0.05, 0.15) s (mean 0.1 s), a small light every 11th; then a light
    // and the closing ring.
    let flares = Carriers { n: 50, r: 4.0, y: 2.0, out: 1.0, life: 0.5, stagger: 0.1, ..Carriers::ONE };
    let end = 50.0 * 0.1;
    let mut v = vec![
        light(
            0.0,
            200.0,
            200.0,
            "ramp_quantum_warhead_flash_01",
            [0.75, 1.0, 0.8],
            false,
            "CreateLightParticle 200, 200 ticks, beam_white_01 / ramp_quantum_warhead_flash_01",
        ),
        light(
            0.0,
            40.0,
            6.0,
            "ramp_quantum_warhead_flash_01",
            [0.85, 1.0, 0.9],
            true,
            "first flash of the quantum warhead (billboard part of the same light)",
        ),
        emit(0.0, &["quantum_warhead_01"], 1.0, 0.0, 12, "NormalEffects quantum_warhead_01"),
        carried(
            0.0,
            &["quantum_warhead_02", "quantum_warhead_04"],
            1.0,
            400,
            flares,
            "InnerCloudFlares: 50 × CloudFlareEffects01",
        ),
        // QuantumWarheadEffect01: mesh radius 28.5 × UniformScale 0.15 (4.3 m), scale velocity
        // 0.123 × 0.15 / s for 17 s (13.2 m); TMeshQuantumNuke shimmer; lifetime 25 s.
        puffs(
            0.0,
            Puffs {
                size: (8.6, 26.4),
                life: (17.0, 17.0),
                y: (3.0, 3.0),
                c0: [0.75, 1.0, 0.85, 0.55],
                c1: [0.55, 0.95, 0.75, 0.0],
                mode: 2.0,
                ..P
            },
            "QuantumWarheadEffect01 distortion sphere (4.3 → 13.2 m over 17 s)",
        ),
        puffs(
            0.0,
            Puffs {
                size: (7.0, 22.0),
                life: (17.0, 17.0),
                y: (3.0, 3.0),
                c0: [0.55, 0.95, 0.7, 0.35],
                c1: [0.2, 0.5, 0.35, 0.0],
                ..P
            },
            "QuantumWarheadEffect01 glow core",
        ),
        light(
            end,
            13.0,
            3.0,
            "ramp_quantum_warhead_flash_01",
            [0.85, 1.0, 0.9],
            true,
            "InnerCloudFlares closing light 13, 3 ticks",
        ),
        emit(end, &["quantum_warhead_ring_01"], 1.0, 0.0, 8, "InnerCloudFlares: quantum_warhead_ring_01"),
    ];
    for k in [0.0, 1.1, 2.2, 3.3, 4.4] {
        v.push(light(
            k,
            13.0,
            3.0,
            "ramp_quantum_warhead_flash_01",
            [0.85, 1.0, 0.9],
            true,
            "InnerCloudFlares: light 13, 3 ticks every 11th flare",
        ));
    }
    v
}

fn cybran_stages() -> Vec<Stage> {
    // PlumeVelocityThread × PlumeVelocityScale 0.1: 0.535 m/s, 2.3 m/s after 0.5 s, 4.5 m/s
    // after 1 s, 2.7 m/s after 2.3 s (≈ 66 m up at 24 s); the carried plume emitters follow.
    let plume = Carriers { speed: 2.75, up: 1.0, life: 26.0, ..Carriers::ONE };
    let star = Carriers {
        n: 5,
        out: 1.0,
        up: -0.5,
        up_rand: 1.8,
        speed: 2.4,
        speed_rand: 3.0,
        accel: 0.0,
        ballistic: 1.0,
        switch_at: 3.0,
        switch_speed: Some(2.0),
        switch_accel: 0.0,
        switch_ballistic: -0.15,
        life: 20.0,
        ..Carriers::ONE
    };
    let mut v = vec![
        light(
            0.0,
            200.0,
            200.0,
            "ramp_red_09",
            [1.0, 0.25, 0.2],
            false,
            "CreateLightParticle 200, 200 ticks, beam_white_01 / ramp_red_09",
        ),
        light(
            0.0,
            40.0,
            6.0,
            "ramp_red_09",
            [1.0, 0.45, 0.4],
            true,
            "first flash of the EMP flux warhead (billboard part of the same light)",
        ),
        carried(
            0.0,
            &["empfluxwarhead_concussion_ring_02", "empfluxwarhead_01", "empfluxwarhead_02", "empfluxwarhead_03"],
            1.0,
            160,
            plume,
            "EmitterEffectsThread: PlumeEffects attached to plume 1",
        ),
        emit(0.0, &["empfluxwarhead_concussion_ring_01", "empfluxwarhead_fallout_01"], 1.0, 0.0, 160, "NormalEffects"),
        carried(0.0, &["empfluxwarhead_04"], 1.0, 120, star, "StarCloudDispersal: 5 × CIFEMPFluxWarhead03"),
    ];
    // EMPFluxWarheadEffect01..03: Sphere01 (radius 0.5) × UniformScale 6.229 / 5.929 / 5.429,
    // SetScale(0.229 ×) growing to ≈ 1.62 × over 24 s (PlumeThread); TMeshOuterCloud with
    // Plume02_Glow; lifetime 26 s.
    for (k, s) in [6.229f32, 5.929, 5.429].into_iter().enumerate() {
        v.push(puffs(
            0.0,
            Puffs {
                y: (k as f32 * 1.5, k as f32 * 1.5),
                v_up: 2.75,
                size: (s * 0.229, s * 1.62),
                life: (24.0, 24.0),
                c0: [1.0, 0.35, 0.25, 0.85],
                c1: [0.55, 0.08, 0.1, 0.0],
                ..P
            },
            "EMPFluxWarheadEffect01..03 plume sphere",
        ));
    }
    v
}

fn seraphim_stages() -> Vec<Stage> {
    let fingers_ground = Carriers { n: 5, r: 1.0, y: 2.0, out: 1.0, speed: 15.0, life: 1.65, ..Carriers::ONE };
    let fingers_in = Carriers {
        n: 5,
        r: 25.0,
        y: 2.0,
        out: -1.0,
        up: 2.0,
        speed: 20.0,
        ballistic: -5.0,
        life: 3.0,
        ..Carriers::ONE
    };
    let plume = Carriers { y: 3.0, up: 1.0, speed: 10.0, accel: -0.35, life: 5.35, ..Carriers::ONE };
    let ring = Carriers { n: 16, r: 30.0, y: 1.0, out: 1.0, speed: 10.0, accel: -0.35, life: 12.0, ..Carriers::ONE };
    const H1: &[&str] = &[
        "seraphim_inaino_hit_03",
        "seraphim_inaino_hit_07",
        "seraphim_inaino_hit_08",
        "seraphim_inaino_concussion_04",
    ];
    const H2: &[&str] = &[
        "seraphim_inaino_hit_01",
        "seraphim_inaino_hit_02",
        "seraphim_inaino_hit_03",
        "seraphim_inaino_hit_04",
        "seraphim_inaino_hit_05",
        "seraphim_inaino_hit_06",
    ];
    const DET: &[&str] = &[
        "seraphim_inaino_explode_01",
        "seraphim_inaino_concussion_01",
        "seraphim_inaino_concussion_02",
        "seraphim_inaino_concussion_03",
        "seraphim_inaino_explode_02",
        "seraphim_inaino_explode_03",
        "seraphim_inaino_explode_04",
        "seraphim_inaino_explode_05",
        "seraphim_inaino_explode_06",
        "seraphim_inaino_explode_07",
        "seraphim_inaino_explode_08",
    ];
    vec![
        emit(0.0, H1, 1.0, 0.0, 60, "CreateInitialHit: SIFInainoHit01"),
        carried(
            0.0,
            &["seraphim_inaino_plume_fxtrails_03", "seraphim_inaino_plume_fxtrails_04"],
            1.0,
            60,
            fingers_ground,
            "CreateGroundFingers: 5 × SIFInainoStrategicMissileEffect02",
        ),
        carried(
            1.75,
            &["seraphim_inaino_plume_fxtrails_01", "seraphim_inaino_plume_fxtrails_02"],
            1.0,
            90,
            fingers_in,
            "CreateInitialFingers: 5 × SIFInainoStrategicMissileEffect01",
        ),
        emit(2.0, H2, 1.0, 0.0, 90, "CreateInitialBuildup: SIFInainoHit02"),
        light(
            5.0,
            160.0,
            14.0,
            "ramp_white_07",
            [0.85, 0.95, 1.0],
            true,
            "MainBlast: CreateLightParticle 160, 14 ticks, flare_lens_add_03 / ramp_white_07",
        ),
        emit(5.0, DET, 1.0, 0.0, 90, "MainBlast: SIFInainoDetonate01"),
        carried(
            5.3,
            &["seraphim_inaino_plume_fxtrails_05", "seraphim_inaino_plume_fxtrails_06"],
            1.0,
            140,
            plume,
            "MainBlast: SIFInainoStrategicMissileEffect04 plume",
        ),
        carried(
            5.3,
            &["seraphim_inaino_hitring_fxtrails_01", "seraphim_inaino_hitring_fxtrails_02"],
            1.0,
            220,
            ring,
            "MainBlast: 16 × SIFInainoStrategicMissileEffect03 ring",
        ),
    ]
}

/// Content factions' strategic weapons (Bloom Rot Seed, Lattice Cascade EMP, Rustborn Dirty
/// Bomb): procedural, in each faction's colours, sized to their damage radius (26 / 40 / 26 m).
pub fn content_stages(look: NukeLook) -> Vec<Stage> {
    const S: &str = "content look (procedural; owner look check)";
    let flash = |rgb: [f32; 3], r: f32| light(0.0, r, 6.0, "", rgb, true, S);
    let ring = |at: f32, r1: f32, life: f32, c: [f32; 4]| {
        puffs(
            at,
            Puffs {
                size: (4.0, 2.0 * r1),
                life: (life, life),
                y: (0.4, 0.4),
                c0: c,
                c1: [c[0], c[1], c[2], 0.0],
                mode: 2.0,
                flat: true,
                ..P
            },
            S,
        )
    };
    match look {
        NukeLook::Bloom => vec![
            flash([0.85, 1.0, 0.45], 45.0),
            ring(0.0, 30.0, 1.6, [0.75, 1.0, 0.35, 0.9]),
            light(0.1, 120.0, 60.0, "", [0.55, 0.85, 0.25], false, S),
            // Spore burst: bright motes thrown up and out.
            puffs(
                0.0,
                Puffs {
                    n: 40,
                    ring: 3.0,
                    y: (0.5, 4.0),
                    v_out: 9.0,
                    v_up: 11.0,
                    accel_up: -4.0,
                    size: (2.2, 0.6),
                    life: (2.0, 3.5),
                    c0: [0.9, 1.0, 0.5, 1.0],
                    c1: [0.5, 0.8, 0.2, 0.0],
                    ..P
                },
                S,
            ),
            // Rot cloud: a purple-brown dome that settles and lingers.
            puffs(
                0.15,
                Puffs {
                    n: 22,
                    ring: 9.0,
                    y: (1.0, 10.0),
                    v_out: 2.2,
                    v_up: 1.0,
                    size: (14.0, 30.0),
                    life: (10.0, 16.0),
                    c0: [0.36, 0.22, 0.32, 0.8],
                    c1: [0.18, 0.14, 0.12, 0.0],
                    mode: 1.0,
                    ..P
                },
                S,
            ),
            puffs(
                0.6,
                Puffs {
                    n: 18,
                    ring: 20.0,
                    y: (0.5, 3.0),
                    v_out: 1.2,
                    v_up: 0.3,
                    size: (10.0, 22.0),
                    life: (12.0, 18.0),
                    c0: [0.5, 0.62, 0.22, 0.55],
                    c1: [0.3, 0.35, 0.15, 0.0],
                    mode: 1.0,
                    ..P
                },
                S,
            ),
        ],
        NukeLook::Lattice => vec![
            flash([0.75, 0.95, 1.0], 55.0),
            ring(0.0, 40.0, 1.2, [0.55, 0.9, 1.0, 1.0]),
            ring(0.35, 40.0, 1.6, [0.75, 0.95, 1.0, 0.8]),
            ring(0.8, 40.0, 2.2, [0.45, 0.8, 1.0, 0.6]),
            light(0.0, 150.0, 30.0, "", [0.5, 0.8, 1.0], false, S),
            // Light pillar: a stack of thin glows.
            puffs(
                0.0,
                Puffs {
                    n: 16,
                    y: (0.0, 60.0),
                    size: (5.0, 2.0),
                    life: (1.6, 2.4),
                    c0: [0.8, 0.95, 1.0, 1.0],
                    c1: [0.4, 0.7, 1.0, 0.0],
                    ..P
                },
                S,
            ),
            // Crystal glints thrown out.
            puffs(
                0.05,
                Puffs {
                    n: 30,
                    ring: 4.0,
                    y: (1.0, 8.0),
                    v_out: 16.0,
                    v_up: 6.0,
                    accel_up: -3.0,
                    size: (1.6, 0.4),
                    life: (1.2, 2.2),
                    c0: [0.9, 1.0, 1.0, 1.0],
                    c1: [0.4, 0.75, 1.0, 0.0],
                    ..P
                },
                S,
            ),
            puffs(
                0.3,
                Puffs {
                    n: 10,
                    ring: 14.0,
                    y: (0.5, 2.0),
                    v_out: 1.0,
                    size: (8.0, 16.0),
                    life: (4.0, 6.0),
                    c0: [0.55, 0.62, 0.7, 0.4],
                    c1: [0.4, 0.45, 0.5, 0.0],
                    mode: 1.0,
                    ..P
                },
                S,
            ),
        ],
        _ => vec![
            flash([1.0, 0.72, 0.35], 45.0),
            ring(0.0, 30.0, 1.5, [1.0, 0.7, 0.35, 0.9]),
            light(0.1, 120.0, 80.0, "", [1.0, 0.55, 0.2], false, S),
            // Dirty fireball, stem and a brown cap with a toxic green cast.
            puffs(
                0.0,
                Puffs {
                    n: 12,
                    ring: 5.0,
                    y: (0.0, 7.0),
                    v_out: 2.0,
                    v_up: 1.5,
                    size: (12.0, 22.0),
                    life: (2.6, 3.4),
                    c0: [1.0, 0.75, 0.35, 0.95],
                    c1: [0.9, 0.35, 0.1, 0.0],
                    ..P
                },
                S,
            ),
            puffs(
                0.4,
                Puffs {
                    n: 12,
                    ring: 2.0,
                    y: (2.0, 18.0),
                    v_up: 3.5,
                    accel_up: -0.1,
                    size: (6.0, 12.0),
                    life: (8.0, 11.0),
                    c0: [0.4, 0.3, 0.22, 0.85],
                    c1: [0.2, 0.17, 0.14, 0.0],
                    mode: 1.0,
                    ..P
                },
                S,
            ),
            puffs(
                1.0,
                Puffs {
                    n: 18,
                    ring: 8.0,
                    y: (18.0, 24.0),
                    v_out: 1.6,
                    v_up: 1.2,
                    size: (12.0, 26.0),
                    life: (10.0, 15.0),
                    c0: [0.36, 0.33, 0.2, 0.8],
                    c1: [0.2, 0.22, 0.14, 0.0],
                    mode: 1.0,
                    ..P
                },
                S,
            ),
            puffs(
                0.5,
                Puffs {
                    n: 14,
                    ring: 10.0,
                    y: (0.5, 2.5),
                    v_out: 4.0,
                    v_up: 0.2,
                    size: (9.0, 20.0),
                    life: (9.0, 14.0),
                    c0: [0.42, 0.5, 0.2, 0.55],
                    c1: [0.25, 0.28, 0.14, 0.0],
                    mode: 1.0,
                    ..P
                },
                S,
            ),
        ],
    }
}

/// FA's anti-nuke interceptor hit (`FxImpactProjectile` of the defender's anti-nuke
/// projectile) for the defending faction `def`.
pub fn intercept_stages(def: NukeLook) -> Vec<Stage> {
    match def {
        // TAntiNukeInterceptorProjectile: TMissileHit01, FxProjectileHitScale 5.
        NukeLook::Uef => vec![emit(
            0.0,
            &["terran_missile_hit_01", "terran_missile_hit_02", "terran_missile_hit_03", "terran_missile_hit_04"],
            5.0,
            0.0,
            30,
            "TAntiNukeInterceptorProjectile: TMissileHit01 × 5",
        )],
        // ASaintAntiNuke: ASaintImpact01.
        NukeLook::Aeon => vec![emit(
            0.0,
            &["flash_03", "saint_launch_01", "saint_launch_02"],
            1.0,
            0.0,
            40,
            "ASaintAntiNuke: ASaintImpact01",
        )],
        // CAADissidentProjectile: TMissileHit01.
        NukeLook::Cybran => vec![emit(
            0.0,
            &["terran_missile_hit_01", "terran_missile_hit_02", "terran_missile_hit_03", "terran_missile_hit_04"],
            1.0,
            0.0,
            30,
            "CAADissidentProjectile: TMissileHit01",
        )],
        NukeLook::Seraphim => vec![emit(
            0.0,
            &[
                "seraphim_khu_anti_nuke_hit_01",
                "seraphim_khu_anti_nuke_hit_02",
                "seraphim_khu_anti_nuke_hit_03",
                "seraphim_khu_anti_nuke_hit_04",
                "seraphim_khu_anti_nuke_hit_05",
                "seraphim_khu_anti_nuke_hit_06",
                "seraphim_khu_anti_nuke_hit_07",
                "seraphim_khu_anti_nuke_hit_08",
                "seraphim_khu_anti_nuke_hit_09",
            ],
            1.0,
            0.0,
            30,
            "SIFHuAntiNuke01: SKhuAntiNukeHit",
        )],
        _ => vec![puffs(
            0.0,
            Puffs {
                n: 6,
                ring: 1.5,
                v_out: 6.0,
                size: (6.0, 14.0),
                life: (0.6, 1.0),
                c0: [1.0, 0.9, 0.7, 1.0],
                c1: [1.0, 0.45, 0.15, 0.0],
                ..P
            },
            "content interceptor hit (procedural)",
        )],
    }
}

/// One running FA emitter (on the controller or on a carrier).
#[derive(Debug, Clone)]
struct Running {
    name: &'static str,
    scale: f32,
    pos: [f32; 3],
    dir: [f32; 3],
    speed: f32,
    accel: f32,
    vy: f32,
    ballistic: f32,
    switched: bool,
    c: Option<Carriers>,
    /// Sequence age at the carrier's birth / the emitter's start.
    born: f32,
    start: f32,
    /// Emitter ticks emitted so far and the tick limit.
    tick: u32,
    end_tick: u32,
    acc: f32,
    thin: f32,
}

/// Burst-class slots from which a nuke draws at its full per-stage caps (the GPU pool has
/// 53,248; below this the caps shrink in proportion, see [`NukeSequence::advance`]).
const BURST_FULL_LOOK: f32 = 3000.0;

/// A playing nuke: fires its [`stages`] as its age passes their times.
#[derive(Debug, Clone)]
pub struct NukeSequence {
    pub pos: [f32; 3],
    pub age: f32,
    stages: Vec<Stage>,
    next: usize,
    running: Vec<Running>,
    seed: u32,
    /// `(stage index, age when fired)` (tests and the strip report).
    pub fired: Vec<(usize, f32)>,
    /// Shakes not yet handed out.
    shakes: Vec<(f32, Shake)>,
}

impl NukeSequence {
    pub fn impact(pos: [f32; 3], look: NukeLook) -> Self {
        let shakes = shakes(look)
            .iter()
            .map(|&(at, radius, max, min, secs)| (at, Shake { pos, radius, max, min, secs }))
            .collect();
        Self::with_stages(pos, look, stages(look), shakes)
    }

    /// The defender `def`'s interceptor burst where a nuke was shot down.
    pub fn intercept(pos: [f32; 3], def: NukeLook) -> Self {
        Self::with_stages(pos, def, intercept_stages(def), Vec::new())
    }

    fn with_stages(pos: [f32; 3], look: NukeLook, stages: Vec<Stage>, shakes: Vec<(f32, Shake)>) -> Self {
        let seed = (pos[0].to_bits() ^ pos[2].to_bits().rotate_left(13)).wrapping_mul(0x9E37_79B9);
        let _ = look;
        Self { pos, age: 0.0, stages, next: 0, running: Vec::new(), seed, fired: Vec::new(), shakes }
    }

    #[cfg(test)]
    pub fn stage_list(&self) -> &[Stage] {
        &self.stages
    }

    /// `true` while stages are pending or emitters still run.
    pub fn alive(&self) -> bool {
        self.next < self.stages.len() || !self.running.is_empty() || !self.shakes.is_empty()
    }

    /// Shakes whose time has come (taken).
    pub fn take_shakes(&mut self) -> Vec<Shake> {
        let age = self.age;
        let (due, keep): (Vec<_>, Vec<_>) = self.shakes.drain(..).partition(|(at, _)| *at <= age);
        self.shakes = keep;
        due.into_iter().map(|(_, s)| s).collect()
    }

    fn rnd(&mut self, i: u32) -> f32 {
        self.seed = self.seed.wrapping_add(0x6D2B_79F5);
        hash_signed(self.seed, i) * 0.5 + 0.5
    }

    /// Advances by `dt` seconds, firing due stages into `vfx`.
    pub fn advance(&mut self, dt: f32, vfx: &mut VfxSystem, lib: &EffectLibrary) {
        let dt = dt.clamp(0.0, 0.5);
        self.age += dt;
        while self.next < self.stages.len() && self.stages[self.next].at <= self.age + 1e-4 {
            let i = self.next;
            self.next += 1;
            self.fired.push((i, self.age));
            let st = self.stages[i].clone();
            self.fire(&st, vfx, lib);
        }
        self.run_emitters(dt, vfx, lib);
    }

    fn fire(&mut self, st: &Stage, vfx: &mut VfxSystem, lib: &EffectLibrary) {
        let pos = self.pos;
        match st.kind {
            Kind::Light { radius, life, ramp, rgb, alpha, billboard } => {
                let r = lib.nuke_ramps.get(ramp).copied();
                let ramp = r.unwrap_or(ColorRamp {
                    stops: [
                        [rgb[0], rgb[1], rgb[2], 1.0],
                        [rgb[0], rgb[1], rgb[2], 0.7],
                        [rgb[0] * 0.8, rgb[1] * 0.7, rgb[2] * 0.6, 0.35],
                        [rgb[0] * 0.5, rgb[1] * 0.4, rgb[2] * 0.3, 0.0],
                    ],
                });
                let mut ground = Particle::from_two_colors(
                    [pos[0], pos[1] + 0.3, pos[2]],
                    [0.0; 3],
                    0.0,
                    radius * 1.4,
                    radius * 2.0,
                    [1.0; 4],
                    [1.0; 4],
                    life.max(0.1),
                    0.0,
                );
                ground.flat = true;
                ground.ramp = scale_alpha(ramp, alpha);
                vfx.push_nuke(ground);
                if billboard {
                    let w = (radius * 2.0).min(140.0);
                    let mut b = Particle::from_two_colors(
                        [pos[0], pos[1] + (radius * 0.2).min(12.0), pos[2]],
                        [0.0; 3],
                        0.0,
                        w * 0.6,
                        w,
                        [1.0; 4],
                        [1.0; 4],
                        life.max(0.1),
                        0.0,
                    );
                    b.ramp = scale_alpha(ramp, alpha.min(0.9));
                    vfx.push_nuke(b);
                }
            }
            Kind::Proc(p) => {
                for k in 0..p.n {
                    let a = (k as f32 + self.rnd(k)) / p.n.max(1) as f32 * std::f32::consts::TAU;
                    let (s, c) = a.sin_cos();
                    let rr = p.ring * (0.4 + 0.6 * self.rnd(k + 7));
                    let y = p.y.0 + (p.y.1 - p.y.0) * self.rnd(k + 11);
                    let life = p.life.0 + (p.life.1 - p.life.0) * self.rnd(k + 13);
                    let mut q = Particle::from_two_colors(
                        [pos[0] + c * rr, pos[1] + y, pos[2] + s * rr],
                        [c * p.v_out, p.v_up, s * p.v_out],
                        p.accel_up,
                        p.size.0,
                        p.size.1,
                        p.c0,
                        p.c1,
                        life,
                        p.mode,
                    );
                    q.flat = p.flat;
                    vfx.push_nuke(q);
                }
            }
            Kind::Emit { names, scale, y, cap, carriers } => {
                let c = carriers.unwrap_or(Carriers::ONE);
                for &name in names {
                    let Some(em) = lib.nuke_emitter(name) else { continue };
                    let per_tick = |t: u32| em.bp.emit_rate.eval(emit_x(&em.bp, t)).0.max(0.0);
                    let end_tick = emitter_end_tick(&em.bp, c.life - c.emit_delay);
                    let expected: f32 = (0..end_tick).map(per_tick).sum::<f32>() * c.n as f32;
                    // A small pool (CPU fallback 1,536 burst slots, low-end budget scale)
                    // thins every emitter so two nukes keep within about 2/3 of the class.
                    let room = (vfx.burst_budget() as f32 / BURST_FULL_LOOK).min(1.0);
                    let cap = cap as f32 * room;
                    let thin = if expected > cap { cap / expected } else { 1.0 };
                    for k in 0..c.n {
                        let a = if c.n == 1 {
                            0.0
                        } else {
                            (k as f32 + 0.3 * self.rnd(k)) / c.n as f32 * std::f32::consts::TAU
                        };
                        let (s, co) = a.sin_cos();
                        let up = c.up + c.up_rand * self.rnd(k + 3);
                        let dir = normalize([s * c.out, up, co * c.out]);
                        let speed = c.speed + c.speed_rand * self.rnd(k + 5);
                        let born = self.age + c.stagger * k as f32;
                        self.running.push(Running {
                            name,
                            scale,
                            pos: [pos[0] + s * c.r, pos[1] + c.y + y, pos[2] + co * c.r],
                            dir,
                            speed,
                            accel: c.accel,
                            vy: 0.0,
                            ballistic: 0.0,
                            switched: false,
                            c: Some(c),
                            born,
                            start: born + c.emit_delay,
                            tick: 0,
                            end_tick,
                            acc: 0.0,
                            thin,
                        });
                    }
                }
            }
        }
    }

    fn run_emitters(&mut self, dt: f32, vfx: &mut VfxSystem, lib: &EffectLibrary) {
        let age = self.age;
        for r in &mut self.running {
            let Some(c) = r.c else { continue };
            let t = age - r.born;
            if t < 0.0 {
                continue;
            }
            // Carrier motion (FA SetVelocity / SetAcceleration / SetBallisticAcceleration).
            if !r.switched && t >= c.switch_at {
                r.switched = true;
                if let Some(v) = c.switch_speed {
                    if c.switch_up {
                        r.dir = [0.0, 1.0, 0.0];
                    }
                    r.speed = v;
                }
                r.accel = c.switch_accel;
                r.ballistic = c.switch_ballistic;
            } else if !r.switched {
                r.ballistic = c.ballistic;
            }
            let step = dt.min(t);
            r.speed = (r.speed + r.accel * step).max(0.0);
            r.vy += r.ballistic * step;
            r.pos[0] += r.dir[0] * r.speed * step;
            r.pos[1] += (r.dir[1] * r.speed + r.vy) * step;
            r.pos[2] += r.dir[2] * r.speed * step;
            if age < r.start || age > r.born + c.life {
                continue;
            }
            let Some(em) = lib.nuke_emitter(r.name) else { continue };
            let due = (((age - r.start) * 10.0).floor() as u32 + 1).min(r.end_tick);
            while r.tick < due {
                let x = emit_x(&em.bp, r.tick);
                r.acc += em.bp.emit_rate.eval(x).0.max(0.0) * r.thin;
                let n = r.acc.floor();
                r.acc -= n;
                if n >= 1.0 {
                    // The carried emitters spawn where the carrier is; their particles do not take its
                    // velocity (world-space FA emitters).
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
        self.running.retain(|r| {
            let life = r.c.map_or(0.0, |c| c.life);
            r.tick < r.end_tick && age <= r.born + life
        });
    }
}

/// Curve x of emitter tick `t` (curves repeat every `Repeattime` ticks).
fn emit_x(bp: &crate::effects::EmitterBp, t: u32) -> f32 {
    let rep = bp.repeat_time;
    if rep > 0.0 { (t as f32) % rep.max(1.0) } else { t as f32 }
}

/// Ticks an emitter runs: its `Lifetime` (≤ 0: as long as the carrier, `carrier_secs`).
fn emitter_end_tick(bp: &crate::effects::EmitterBp, carrier_secs: f32) -> u32 {
    let life = if bp.lifetime > 0.0 { bp.lifetime } else { carrier_secs.max(0.0) * 10.0 };
    (life.ceil() as u32).clamp(1, 1200)
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-5 { [v[0] / l, v[1] / l, v[2] / l] } else { [0.0, 0.0, 0.0] }
}

fn scale_alpha(mut r: ColorRamp, a: f32) -> ColorRamp {
    for s in &mut r.stops {
        s[3] *= a;
    }
    r
}

/// Whether the Phase 207 staged nukes are on (`FARUST_NUKE_FX=0`: the Phase 144 burst, for
/// before / after evidence only).
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_NUKE_FX").map_or(true, |v| v.trim() != "0"))
}

/// Peak live particles (all classes) of `look`'s nuke, `n` at once 60 m apart, played for
/// `secs` on the CPU pool with GPU budgets (what the live view holds).
pub fn peak_particles(lib: &EffectLibrary, look: NukeLook, n: usize, secs: f32) -> (usize, u64) {
    let mut vfx = VfxSystem::with_backend(false, crate::vfx::PoolBudgets::GPU);
    let mut seqs: Vec<NukeSequence> = (0..n).map(|k| NukeSequence::impact([k as f32 * 60.0, 0.0, 0.0], look)).collect();
    let mut peak = 0usize;
    let mut t = 0.0;
    while t < secs {
        for s in &mut seqs {
            s.advance(0.1, &mut vfx, lib);
        }
        vfx.step(0.1);
        peak = peak.max(vfx.active_count());
        t += 0.1;
    }
    (peak, vfx.stats().evicted)
}

fn read_rgba(p: &std::path::Path) -> Result<(u32, u32, Vec<u8>), String> {
    let f = std::fs::File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(f));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut r = dec.read_info().map_err(|e| format!("{}: {e}", p.display()))?;
    let mut buf = vec![0; r.output_buffer_size().ok_or_else(|| format!("{}: image too large", p.display()))?];
    let info = r.next_frame(&mut buf).map_err(|e| format!("{}: {e}", p.display()))?;
    buf.truncate(info.buffer_size());
    let px = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect(),
        _ => return Err(format!("{}: unexpected colour type", p.display())),
    };
    Ok((info.width, info.height, px))
}

/// `(changed, bright)` pixels of `img` against the pre-impact `reference`: any channel more
/// than 24 levels off, and luma ≥ 200.
pub fn coverage(reference: &[u8], img: &[u8]) -> (usize, usize) {
    let mut changed = 0;
    let mut bright = 0;
    for (a, b) in reference.as_chunks::<4>().0.iter().zip(img.as_chunks::<4>().0.iter()) {
        if (0..3).any(|c| a[c].abs_diff(b[c]) > 24) {
            changed += 1;
        }
        let l = 0.2126 * f32::from(b[0]) + 0.7152 * f32::from(b[1]) + 0.0722 * f32::from(b[2]);
        if l >= 200.0 {
            bright += 1;
        }
    }
    (changed, bright)
}

/// `farust nuke-fx budget [GAME_DIR]`: peak live particles and evictions of one and of two
/// simultaneous nukes per look (and an interception), over 40 s on the GPU budgets.
fn budget_cmd(args: &[String]) -> Result<(), String> {
    let game_dir = args
        .get(3)
        .filter(|a| !a.starts_with("--"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::scd::default_game_dir);
    let lib = crate::effects::load_effect_library(&game_dir, &[]);
    let missing: Vec<&str> = FA_EMITTERS.iter().copied().filter(|n| lib.nuke_emitter(n).is_none()).collect();
    let untextured: Vec<String> = FA_EMITTERS
        .iter()
        .filter_map(|n| {
            lib.nuke_emitter(n)
                .filter(|e| !e.has_texture || e.tex_layer == 0)
                .map(|e| format!("{n} ({})", e.bp.texture))
        })
        .collect();
    println!(
        "FA emitters: {} listed, {} not loaded {missing:?}, {} without a texture layer {untextured:?}",
        FA_EMITTERS.len(),
        missing.len(),
        untextured.len()
    );
    println!(
        "look      | one nuke peak | two nukes peak | evicted (two) | burst budget {}",
        crate::vfx::PoolBudgets::GPU.0[0]
    );
    for look in NukeLook::ALL {
        let (one, _) = peak_particles(&lib, look, 1, 40.0);
        let (two, ev) = peak_particles(&lib, look, 2, 40.0);
        println!("{:<9} | {one:>13} | {two:>14} | {ev:>13} |", look.key());
    }
    Ok(())
}

/// `farust nuke-fx snapshot [GAME_DIR] [--faction F] [--two] [--distances 80,700] [--pitch P]
/// [--size WxH] [--map ID] [--out DIR] [--tag T]`: a strategic missile of faction F lands on a
/// few enemy structures in the middle of the map; frames (the real renderer) just before the
/// impact and at 0 / 1 / 3 / 6 / 12 s after it, per camera distance, side by side, with pixel
/// coverage against the pre-impact frame. `FARUST_NUKE_FX=0` renders the Phase 144 burst.
pub fn cmd(args: &[String]) -> Result<(), String> {
    use crate::sim::SCALE;
    if args.get(2).map(String::as_str) == Some("budget") {
        return budget_cmd(args);
    }
    if args.get(2).map(String::as_str) != Some("snapshot") {
        return Err("usage: farust nuke-fx snapshot [GAME_DIR] [--faction F] [--two] [--distances 80,700] \
                    [--pitch P] [--size WxH] [--map ID] [--out DIR] [--tag T] | nuke-fx budget [GAME_DIR]"
            .into());
    }
    // Every snapshot builds its own GPU resources, so a compute particle pool would only hold
    // the spawns since the previous snapshot (the 700 m camera saw none). The CPU pool lives in
    // the shared renderer and keeps every particle between cameras; it gets the compute pool's
    // budgets, so the frames show what the GPU path draws.
    // SAFETY: set before any thread of this command starts; the CLI reads it on this thread.
    unsafe {
        std::env::set_var("FARUST_PARTICLES", "cpu");
        std::env::set_var("FARUST_CPU_PARTICLES", "131072");
    }
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let game_dir = args
        .iter()
        .skip(3)
        .enumerate()
        .find(|(i, a)| !a.starts_with("--") && !args[3 + i - 1].starts_with("--"))
        .map(|(_, a)| std::path::PathBuf::from(a))
        .unwrap_or_else(crate::scd::default_game_dir);
    let look = flag("--faction")
        .map(|f| NukeLook::from_key(&f).ok_or_else(|| format!("unknown faction {f}")))
        .transpose()?
        .unwrap_or(NukeLook::Uef);
    let two = args.iter().any(|a| a == "--two");
    let distances: Vec<f32> = flag("--distances")
        .unwrap_or_else(|| "80,700".into())
        .split(',')
        .filter_map(|d| d.trim().parse().ok())
        .collect();
    let pitch = flag("--pitch").and_then(|d| d.parse::<f32>().ok()).unwrap_or(0.95);
    let size = flag("--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((960, 600));
    let out = std::path::PathBuf::from(flag("--out").unwrap_or_else(|| "nuke-fx".into()));
    let tag = flag("--tag").unwrap_or_else(|| if enabled() { "after".into() } else { "before".into() });
    let map_id = flag("--map").unwrap_or_else(|| "SCMP_001".into());
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let cat = crate::skirmish::Catalog::load(&game_dir)?;
    let map = crate::skirmish::MapContext::load(&game_dir, &map_id)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), &cat);
    let fi = cat.faction_index(look.key()).ok_or_else(|| format!("faction {} not loaded", look.key()))?;
    let fe = cat.faction_index("uef").unwrap_or(0);
    let mut w = crate::skirmish::Skirmish::on_map(cat.clone(), &map, &[(0, fi), (1, fe)], 7)?;
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    let centre = (map.size.0 / 2, map.size.1 / 2);
    for (k, (dx, dz)) in [(-14, -10), (12, -12), (-10, 14), (16, 10), (0, -24), (26, 0)].into_iter().enumerate() {
        let _ = w.spawn_unit(
            1,
            if k % 2 == 0 { "UEB1101" } else { "UEB1102" },
            (centre.0 + dx * SCALE, centre.1 + dz * SCALE),
        );
    }
    w.rebuild_spatial();
    let from = (centre.0 - 160 * SCALE, centre.1 - 40 * SCALE);
    let mut nukes = vec![w.bench_spawn_nuke(0, from, centre)];
    if two {
        nukes.push(w.bench_spawn_nuke(0, from, (centre.0 + 60 * SCALE, centre.1)));
    }
    let interp = crate::interp::RenderInterp::default();
    let scmap = &map.scmap;
    // One decal tracker follows the whole flight (a fresh session's tracker would never see
    // the missile land, so the frames would miss the permanent marks).
    let decals = std::cell::RefCell::new(crate::decals::DecalTracker::default());
    let snap = |w: &crate::skirmish::Skirmish, dist: f32, path: &std::path::Path| -> Result<(), String> {
        let mut s = crate::play::PlaySession::new(w.clone(), 0, false, 1);
        *s.decals.borrow_mut() = decals.borrow().clone();
        s.ais.clear();
        s.selected.clear();
        s.fog_of_war = false;
        let aspect = size.0 as f32 / size.1 as f32;
        let mut cam = crate::play::initial_army_camera(&s.world, scmap, 0, aspect);
        let (cx, cz) = (centre.0 as f32 / SCALE as f32 + if two { 30.0 } else { 0.0 }, centre.1 as f32 / SCALE as f32);
        cam.target = [cx, crate::play::sample_terrain_y(scmap, cx, cz), cz];
        cam.distance = dist;
        cam.pitch = pitch;
        cam.yaw = 0.0;
        cam.min_distance = cam.min_distance.min(dist);
        cam.max_distance = cam.max_distance.max(dist);
        crate::play::render_skirmish_snapshot_fixed(
            Some(&game_dir),
            &s,
            &map,
            &meshes,
            size.0,
            size.1,
            path,
            Some(cam),
            Some(1.0),
        )
        .map(|_| ())
    };
    let tick_living = |w: &crate::skirmish::Skirmish| {
        let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
        meshes.living.begin_frame(w, &alive, &interp, scmap, None, 1.0);
    };
    // Fly until the first missile is 3 ticks from landing, then the reference frames.
    let mut impact = None;
    let mut refs: Vec<std::path::PathBuf> = Vec::new();
    let mut frames: Vec<Vec<std::path::PathBuf>> = vec![Vec::new(); distances.len()];
    let shots = [1u64, 10, 30, 60, 120];
    let mut peak = 0usize;
    for _ in 0..1200 {
        w.step();
        tick_living(&w);
        decals.borrow_mut().observe(&w);
        peak = peak.max(meshes.living.vfx_live());
        let live = |w: &crate::skirmish::Skirmish, id: u32| w.projectiles().any(|p| p.id == id);
        if impact.is_none() {
            if let Some(p) = w.projectiles().find(|p| p.id == nukes[0])
                && p.total_ticks.saturating_sub(p.ticks_lived) == 3
                && refs.is_empty()
            {
                for (i, &d) in distances.iter().enumerate() {
                    let path = out.join(format!("{}_{tag}_d{}_ref.png", look.key(), d as u32));
                    snap(&w, d, &path)?;
                    refs.push(path.clone());
                    frames[i].push(path);
                }
            }
            if !live(&w, nukes[0]) {
                impact = Some(w.tick());
            }
        }
        let Some(t0) = impact else { continue };
        let since = w.tick() - t0 + 1;
        if shots.contains(&since) {
            for (i, &d) in distances.iter().enumerate() {
                let path = out.join(format!("{}_{tag}_d{}_t{since:03}.png", look.key(), d as u32));
                snap(&w, d, &path)?;
                frames[i].push(path);
            }
        }
        if since >= 120 {
            break;
        }
    }
    println!(
        "nuke-fx snapshot {} ({tag}{}): impact tick {:?}, peak live particles {peak}",
        look.key(),
        if two { ", two nukes" } else { "" },
        impact
    );
    println!("distance | frame | changed px | bright px (of {} px)", size.0 * size.1);
    for (i, &d) in distances.iter().enumerate() {
        let (_, _, reference) = read_rgba(&refs[i])?;
        for (k, f) in frames[i].iter().enumerate().skip(1) {
            let (_, _, img) = read_rgba(f)?;
            let (c, b) = coverage(&reference, &img);
            println!("{d:>6} m | {:>5.1} s | {c:>10} | {b:>9}", (shots[k - 1] - 1) as f32 / 10.0);
        }
        let strip = out.join(format!("{}_{tag}_d{}.png", look.key(), d as u32));
        crate::weapon_fire::compose(&frames[i], &strip)?;
        for p in &frames[i] {
            let _ = std::fs::remove_file(p);
        }
        println!("{}", strip.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_times_follow_fa_scripts() {
        let at = |look: NukeLook, src: &str| {
            stages(look).iter().find(|s| s.src.contains(src)).map(|s| s.at).unwrap_or(f32::NAN)
        };
        // UEFNukeEffectController01: light, WaitSeconds(0.25), light + dome + rings, (0.55) big
        // light + decals, (0.1 + 8.9) ground convection.
        assert_eq!(at(NukeLook::Uef, "35, 4 ticks"), 0.0);
        assert_eq!(at(NukeLook::Uef, "80, 20 ticks"), 0.25);
        assert_eq!(at(NukeLook::Uef, "TNukeRings01"), 0.25);
        assert!((at(NukeLook::Uef, "300, 250 ticks") - 0.8).abs() < 1e-5);
        assert!((at(NukeLook::Uef, "TNukeGroundConvectionEffects01") - 9.8).abs() < 1e-4);
        // InainoEffectController01: buildup at 2 s, inward fingers at 1.75 s, main blast at 5 s.
        assert_eq!(at(NukeLook::Seraphim, "SIFInainoHit02"), 2.0);
        assert_eq!(at(NukeLook::Seraphim, "CreateInitialFingers"), 1.75);
        assert_eq!(at(NukeLook::Seraphim, "SIFInainoDetonate01"), 5.0);
        assert_eq!(at(NukeLook::Seraphim, "flare_lens_add_03"), 5.0);
        // AIFQuantumWarhead02: flash at 0, closing ring after the 50 flares (~5 s).
        assert_eq!(at(NukeLook::Aeon, "beam_white_01"), 0.0);
        assert!((at(NukeLook::Aeon, "quantum_warhead_ring_01") - 5.0).abs() < 1e-4);
        assert_eq!(at(NukeLook::Cybran, "ramp_red_09"), 0.0);
        for look in NukeLook::ALL {
            let s = stages(look);
            assert!(s.windows(2).all(|w| w[0].at <= w[1].at), "{look:?} stages sorted by time");
        }
    }

    #[test]
    fn sequence_fires_every_stage_at_its_time() {
        let lib = EffectLibrary::default();
        for look in NukeLook::ALL {
            let mut vfx = VfxSystem::new();
            let mut seq = NukeSequence::impact([0.0, 0.0, 0.0], look);
            let n = seq.stage_list().len();
            let mut t = 0.0;
            while t < 14.0 {
                seq.advance(0.05, &mut vfx, &lib);
                vfx.step(0.05);
                t += 0.05;
            }
            assert_eq!(seq.fired.len(), n, "{look:?}: every stage fired");
            for &(i, when) in &seq.fired {
                let at = seq.stage_list()[i].at;
                assert!(when >= at - 1e-4 && when <= at + 0.051, "{look:?} stage {i} at {at} fired at {when}");
            }
        }
    }

    #[test]
    fn shakes_follow_fa_and_fall_off_with_distance() {
        assert!(shakes(NukeLook::Uef).is_empty(), "the UEF controller calls no ShakeCamera");
        assert_eq!(shakes(NukeLook::Cybran), &[(0.0, 75.0, 3.0, 0.0, 20.0)]);
        let s = Shake { pos: [0.0; 3], radius: 75.0, max: 3.0, min: 0.0, secs: 20.0 };
        assert_eq!(s.strength_at([0.0, 0.0]), 3.0);
        assert!((s.strength_at([37.5, 0.0]) - 1.5).abs() < 1e-5);
        assert_eq!(s.strength_at([80.0, 0.0]), 0.0);
        let mut seq = NukeSequence::impact([0.0; 3], NukeLook::Seraphim);
        assert!(seq.take_shakes().is_empty(), "Seraphim shakes at the main blast, not at impact");
        let mut vfx = VfxSystem::new();
        for _ in 0..52 {
            seq.advance(0.1, &mut vfx, &EffectLibrary::default());
        }
        assert_eq!(seq.take_shakes().len(), 1);
    }

    /// Two simultaneous nukes of every look stay inside the burst class: no eviction on the
    /// GPU budgets, and even the CPU fallback's burst class (1,536) holds them.
    #[test]
    fn phase207_two_nukes_stay_within_the_particle_budget_on_fa_data() {
        let g = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&g).join("effects.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let lib = crate::effects::load_effect_library(&g, &[]);
        assert!(lib.nuke_emitter("nuke_concussion_ring_01").is_some(), "FA nuke emitters load");
        for look in NukeLook::ALL {
            let (one, _) = peak_particles(&lib, look, 1, 40.0);
            let (two, evicted) = peak_particles(&lib, look, 2, 40.0);
            assert!(one > 0, "{look:?} draws something");
            assert_eq!(evicted, 0, "{look:?}: two nukes evict nothing");
            assert!(two < crate::vfx::PoolBudgets::GPU.0[0] as usize / 8, "{look:?}: {two} particles");
            // The CPU fallback (1,536 burst slots) thins the stages: two nukes fit too.
            let mut cpu = VfxSystem::with_backend(false, crate::vfx::PoolBudgets::CPU);
            let mut seqs = [NukeSequence::impact([0.0; 3], look), NukeSequence::impact([60.0, 0.0, 0.0], look)];
            let mut peak = 0;
            for _ in 0..400 {
                for q in &mut seqs {
                    q.advance(0.1, &mut cpu, &lib);
                }
                cpu.step(0.1);
                peak = peak.max(cpu.active_count());
            }
            assert_eq!(cpu.stats().evicted, 0, "{look:?}: CPU fallback evicts nothing");
            assert!(peak <= 1100, "{look:?}: {peak} particles on the CPU fallback");
        }
    }

    #[test]
    fn content_looks_and_lookup() {
        assert_eq!(NukeLook::from_key("Seraphim"), Some(NukeLook::Seraphim));
        assert_eq!(NukeLook::from_key("rustborn"), Some(NukeLook::Rustborn));
        assert_eq!(NukeLook::from_key("nope"), None);
        for look in [NukeLook::Bloom, NukeLook::Lattice, NukeLook::Rustborn] {
            assert!(!look.is_fa());
            assert!(stages(look).len() >= 5, "{look:?} has a flash, a ring and smoke");
        }
    }
}
