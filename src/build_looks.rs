//! Phase 202: FA's own build looks for the Seraphim and the Aeon (render only, no sim state).
//!
//! What FA does (read from the install; `lua/EffectUtilities.lua`, `lua/defaultunits.lua`,
//! `lua/system/Blueprints.lua` in `mohodata.scd`, `effects/mesh.fx` in `effects.scd`):
//! - Every unit being built is drawn with its faction's *build mesh*: `ExtractBuildMeshBlueprint`
//!   copies the mesh blueprint with `ShaderName = FactionName .. 'Build'`. There is no cut line in
//!   the Aeon or Seraphim build shaders:
//!   - `SeraphimBuildVS` scales the mesh about its origin by `0.25 + 0.75 × fraction`;
//!     `SeraphimBuildPS` draws it alpha-blended at `max(fraction, 0.25)`, lit only by the ambient
//!     fill (`sunAmbient + (1 - sunAmbient) × shadowFill`) plus the Seraphim falloff ramp and the
//!     environment reflection, with its texture coordinates swimming by up to 0.03 × (10 - 10 ×
//!     fraction) (`SeraphimBuildSpecular.dds`, scrolling 0.005 / s), still from 90 %.
//!   - `AeonBuildVS` scales the mesh by `max(fraction, 0.75)`; `AeonBuildPS` draws it opaque at
//!     0.6 × the unit light with the army colour faded in from 90 %, and `AeonBuildOverlayPS`
//!     lays a moving grey liquid-metal mask over it (`AeonBuildSpecular.dds`, lerped 75 % to
//!     grey 0.5, alpha = 2 × its red) that fades out from 95 %.
//! - `CreateSeraphimBuildBaseThread` (a Seraphim structure, not an upgrade): the
//!   `SeraphimBuildEffect01` entity (a projectile **without a mesh**: only an emitter anchor) at
//!   the unit, `seraphim_being_built_ambient_01` on it and `_02 … _05` on the unit; every 0.5 s
//!   all five are scaled to `1 + GetFootPrintSize() × 0.65 × fraction`; at completion a
//!   `glow_02` light particle of `footprint × 7` (8 ticks, `ramp_blue_22`), the base goes 0.5 s
//!   later. No slider. (`CreateSeraphimExperimentalBuildBaseThread`, used only by `XSA0402`: the
//!   same with `ScaleEmitter(2)` and `2 + …`, a `footprint × 4` glow.)
//! - `CreateSeraphimFactoryBuildingEffects` (a Seraphim factory producing): the same base 0.05
//!   below the build bone (no emitter on it), `_02 … _05` on the unit once per build bone and per
//!   `SeraphimBuildBeams01` beam (2), unscaled, and a slider that puts the unit `MeshExtentsY`
//!   *above* the bone at once (`SetGoal(0, sy, 0)`, speed -1) and lowers it at 0.05 / s; from
//!   80 % it snaps home at 2 / s.
//! - `CreateAeonBuildBaseThread` / `CreateAeonFactoryBuildingEffects`: the mercury pool
//!   ([`crate::aeon_pool`]) with `aeon_being_built_ambient_01` (structures) or `_02` (factories,
//!   both with their X / Z position spread set to `sx × 1.5` / `sz × 1.5`) and `_03`
//!   (`ScaleEmitter((sx + sz) × 0.3)`) on the pool, and a slider that sinks the unit
//!   `MeshExtentsY` *below* its position at once (structures after the pool's 0.1 s) and raises
//!   it at 0.05 / s; factories snap up at 2 / s from 80 %.
//! - Builder side (Seraphim): `seraphim_build_01` at each build bone, the beams end at the
//!   unit's origin (`AttachBeamEntityToEntity(builder, bone, unitBeingBuilt, -1, …)`).
//!
//! UEF, Cybran and the content factions' `ConstructionStyle` looks are not touched here.
//! `FARUST_BUILD_LOOKS=0` restores the Phase 191 looks (before / after shots).

use std::collections::BTreeMap;

/// The FA build looks are drawn (`FARUST_BUILD_LOOKS=0` turns them off, for before / after
/// shots).
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_BUILD_LOOKS").map_or(true, |v| v.trim() != "0"))
}

/// The two FA build shaders this module draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// `SeraphimBuild` (grows from 25 %, translucent).
    Seraphim,
    /// `AeonBuild` + `AeonBuildOverlay` (grows from 75 %, liquid-metal overlay).
    Aeon,
}

impl Look {
    /// The look of a ghost of shader family `fam` (UEF, Cybran and content: none).
    pub fn of(fam: crate::scene::ShaderFamily) -> Option<Look> {
        match fam {
            crate::scene::ShaderFamily::Seraphim => Some(Look::Seraphim),
            crate::scene::ShaderFamily::Aeon => Some(Look::Aeon),
            _ => None,
        }
    }

    /// The vertex-shader scale of the mesh at build `fraction` (about the mesh origin).
    pub fn mesh_scale(self, fraction: f32) -> f32 {
        let f = fraction.clamp(0.0, 1.0);
        match self {
            // `SeraphimBuildVS`: `position *= 0.25 + (material.y * 0.75)`.
            Look::Seraphim => 0.25 + 0.75 * f,
            // `AeonBuildVS`: `position *= max(material.y, 0.75)`.
            Look::Aeon => f.max(0.75),
        }
    }
}

/// `SeraphimBuildPS` alpha: `max(material.y, 0.25)`.
#[cfg_attr(not(test), allow(dead_code))]
pub fn seraphim_alpha(fraction: f32) -> f32 {
    fraction.clamp(0.0, 1.0).max(0.25)
}

/// Which of FA's build-effect threads a build job runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Thread {
    /// `CreateSeraphimBuildBaseThread`.
    SeraphimStructure,
    /// `CreateSeraphimExperimentalBuildBaseThread` (`XSA0402` only).
    SeraphimExperimental,
    /// `CreateSeraphimFactoryBuildingEffects`.
    SeraphimFactory,
    /// `CreateAeonBuildBaseThread`.
    AeonStructure,
    /// `CreateAeonFactoryBuildingEffects`.
    AeonFactory,
}

/// FA's experimental that starts its own Seraphim build base (`XSA0402_script.lua`).
const SERAPHIM_EXPERIMENTAL_BASE: &str = "XSA0402";
/// FA's Aeon quantum gate builds without the factory effects (`AQuantumGateUnit`).
const AEON_QUANTUM_GATE: &str = "UAB0304";

fn faction(id: &str) -> crate::effects::Faction {
    crate::effects::Faction::from_unit_id(id)
}

/// The FA thread of a build job (`builder` builds `built`): same rules as
/// [`crate::aeon_pool::pool_kind`] for the Aeon; Seraphim factories other than static ones and
/// engineers building mobile units run none.
pub fn thread_of(
    builder: &str,
    fixed_factory: bool,
    upgrading: bool,
    built: &str,
    built_is_structure: bool,
) -> Option<Thread> {
    use crate::effects::Faction::{Aeon, Seraphim};
    if upgrading {
        return None;
    }
    if fixed_factory {
        return match faction(builder) {
            Seraphim => Some(Thread::SeraphimFactory),
            Aeon if !builder.eq_ignore_ascii_case(AEON_QUANTUM_GATE) => Some(Thread::AeonFactory),
            _ => None,
        };
    }
    match faction(built) {
        Seraphim if built_is_structure => Some(Thread::SeraphimStructure),
        Seraphim if built.eq_ignore_ascii_case(SERAPHIM_EXPERIMENTAL_BASE) => Some(Thread::SeraphimExperimental),
        Aeon if built_is_structure => Some(Thread::AeonStructure),
        _ => None,
    }
}

/// `CreateSlider(…):SetSpeed(.05)`: the rise / fall after the snap down / up (FA world units / s).
pub const SLIDER_SPEED: f32 = 0.05;
/// `slider:SetSpeed(2)` once the factory build reaches 80 % (or the structure completes).
pub const SLIDER_SNAP_SPEED: f32 = 2.0;
/// The factory threads start their snap at `GetFractionComplete() >= 0.8`.
pub const FACTORY_SNAP_AT: f32 = 0.8;
/// `CreateAeonBuildBaseThread` starts after `WaitSeconds(0.1)`.
pub const STRUCTURE_DELAY: f32 = 0.1;

impl Thread {
    /// `+1`: the slider lifts the unit (Seraphim factories); `-1`: it sinks it (Aeon); `0`: none.
    fn slider_dir(self) -> f32 {
        match self {
            Thread::SeraphimFactory => 1.0,
            Thread::AeonStructure | Thread::AeonFactory => -1.0,
            Thread::SeraphimStructure | Thread::SeraphimExperimental => 0.0,
        }
    }

    /// Seconds after the build start the thread waits before its slider / base (0.1 for the
    /// structure threads, none for the factory threads).
    pub fn delay(self) -> f32 {
        match self {
            Thread::SeraphimFactory | Thread::AeonFactory => 0.0,
            _ => STRUCTURE_DELAY,
        }
    }

    /// The factory threads snap home from 80 %; the structure threads only at completion.
    pub fn snap_at(self) -> Option<f32> {
        matches!(self, Thread::SeraphimFactory | Thread::AeonFactory).then_some(FACTORY_SNAP_AT)
    }

    /// The slider offset (FA world units, `+` up) `elapsed` seconds after the build started,
    /// for a unit of `MeshExtentsY` = `sy`; `snap` = seconds after the start at which the snap
    /// (speed 2) began.
    pub fn slider(self, sy: f32, elapsed: f32, snap: Option<f32>) -> f32 {
        let dir = self.slider_dir();
        let e = elapsed - self.delay();
        if dir == 0.0 || e < 0.0 {
            return 0.0;
        }
        // `SetGoal(0, ±sy, 0)`, `SetSpeed(-1)`: there at once; then `SetGoal(0, 0, 0)` at 0.05 / s.
        let at = |t: f32| (sy - SLIDER_SPEED * t.max(0.0)).max(0.0);
        let mag = match snap.map(|s| s - self.delay()) {
            Some(s) if e > s => (at(s) - SLIDER_SNAP_SPEED * (e - s)).max(0.0),
            _ => at(e),
        };
        dir * mag
    }
}

/// FA's `sx`, `sy`, `sz` of the unit being built: `Physics.MeshExtentsX/Y/Z`, else
/// `Footprint.SizeX/Z × mul` (0.5 in the structure threads, 1 in the factory threads) and
/// `sy = sx + sz`.
pub fn extents(thread: Thread, mesh_extents: [Option<f32>; 3], footprint: [f32; 2]) -> [f32; 3] {
    let mul = if thread.snap_at().is_some() { 1.0 } else { 0.5 };
    let sx = mesh_extents[0].unwrap_or(footprint[0] * mul);
    let sz = mesh_extents[2].unwrap_or(footprint[1] * mul);
    [sx, mesh_extents[1].unwrap_or(sx + sz), sz]
}

/// Seconds a builder has worked on `project` at its own rate (a build first seen part-way: a
/// loaded game, a snapshot, a seek). Work units are `BuildTime × TICK_HZ`, one builder adds
/// `build_rate` per tick.
pub fn estimated_elapsed(project: &crate::economy::ConstructionProject) -> f32 {
    project.progress as f32 / project.build_rate.max(1) as f32 / crate::sim::TICK_HZ as f32
}

// ---------------------------------------------------------------------------------------------
// Emitters
// ---------------------------------------------------------------------------------------------

/// Where an ambient emitter is attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Anchor {
    /// The build base entity (Seraphim: at the unit; Aeon: the pool).
    Base,
    /// The unit being built (bone -1: its origin).
    Unit,
}

/// How FA scales an ambient emitter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    /// `ScaleEmitter(base + GetFootPrintSize() × 0.65 × fraction)` every 0.5 s.
    Footprint { base: f32 },
    /// Unscaled, its X / Z start position spread set to `sx × 1.5` / `sz × 1.5`.
    PoolSpread,
    /// `ScaleEmitter((sx + sz) × 0.3)`.
    PoolSize,
    /// Unscaled.
    One,
}

/// One FA being-built ambient emitter of a thread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ambient {
    pub path: &'static str,
    pub anchor: Anchor,
    pub scale: Scale,
}

const fn amb(path: &'static str, anchor: Anchor, scale: Scale) -> Ambient {
    Ambient { path, anchor, scale }
}

const SER_01: &str = "/effects/emitters/seraphim_being_built_ambient_01_emit.bp";
const SER_02: &str = "/effects/emitters/seraphim_being_built_ambient_02_emit.bp";
const SER_03: &str = "/effects/emitters/seraphim_being_built_ambient_03_emit.bp";
const SER_04: &str = "/effects/emitters/seraphim_being_built_ambient_04_emit.bp";
const SER_05: &str = "/effects/emitters/seraphim_being_built_ambient_05_emit.bp";
const AEON_01: &str = "/effects/emitters/aeon_being_built_ambient_01_emit.bp";
const AEON_02: &str = "/effects/emitters/aeon_being_built_ambient_02_emit.bp";
const AEON_03: &str = "/effects/emitters/aeon_being_built_ambient_03_emit.bp";
/// `CreateSeraphimUnitEngineerBuildingEffects` / the factory thread: at each build bone.
pub const SERAPHIM_BUILDER: &str = "/effects/emitters/seraphim_build_01_emit.bp";

const FP1: Scale = Scale::Footprint { base: 1.0 };
const FP2: Scale = Scale::Footprint { base: 2.0 };
const SER_STRUCTURE: [Ambient; 5] = [
    amb(SER_02, Anchor::Unit, FP1),
    amb(SER_03, Anchor::Unit, FP1),
    amb(SER_04, Anchor::Unit, FP1),
    amb(SER_05, Anchor::Unit, FP1),
    amb(SER_01, Anchor::Base, FP1),
];
const SER_EXPERIMENTAL: [Ambient; 5] = [
    amb(SER_02, Anchor::Unit, FP2),
    amb(SER_03, Anchor::Unit, FP2),
    amb(SER_04, Anchor::Unit, FP2),
    amb(SER_05, Anchor::Unit, FP2),
    amb(SER_01, Anchor::Base, FP2),
];
const SER_FACTORY: [Ambient; 4] = [
    amb(SER_02, Anchor::Unit, Scale::One),
    amb(SER_03, Anchor::Unit, Scale::One),
    amb(SER_04, Anchor::Unit, Scale::One),
    amb(SER_05, Anchor::Unit, Scale::One),
];
const AEON_STRUCTURE: [Ambient; 2] =
    [amb(AEON_01, Anchor::Base, Scale::PoolSpread), amb(AEON_03, Anchor::Base, Scale::PoolSize)];
const AEON_FACTORY: [Ambient; 2] =
    [amb(AEON_02, Anchor::Base, Scale::PoolSpread), amb(AEON_03, Anchor::Base, Scale::PoolSize)];

impl Thread {
    /// The being-built ambient emitters of the thread, in FA's creation order.
    pub fn ambients(self) -> &'static [Ambient] {
        match self {
            Thread::SeraphimStructure => &SER_STRUCTURE,
            Thread::SeraphimExperimental => &SER_EXPERIMENTAL,
            Thread::SeraphimFactory => &SER_FACTORY,
            Thread::AeonStructure => &AEON_STRUCTURE,
            Thread::AeonFactory => &AEON_FACTORY,
        }
    }

    /// How many times FA creates each emitter: the Seraphim factory creates `_02 … _05` once per
    /// build bone and per `SeraphimBuildBeams01` beam (2).
    pub fn copies(self, build_bones: usize) -> usize {
        match self {
            Thread::SeraphimFactory => build_bones.max(1) * 2,
            _ => 1,
        }
    }

    /// The emitters stop: the Aeon factory pool is destroyed 0.5 s after its 80 % snap.
    pub fn emits_at(self, fraction: f32, since_snap: Option<f32>) -> bool {
        match self {
            Thread::AeonFactory => {
                fraction < FACTORY_SNAP_AT || since_snap.is_none_or(|s| s < crate::aeon_pool::SHRINK_SECS)
            }
            _ => true,
        }
    }
}

/// `ScaleEmitter` of `a` for a unit of footprint `footprint` (`GetFootPrintSize()`), extents
/// `sx` / `sz`, at `fraction` (polled every 0.5 s in FA: `polled` = the fraction FA last read).
pub fn emitter_scale(a: &Ambient, footprint: f32, sx: f32, sz: f32, polled: f32) -> f32 {
    match a.scale {
        Scale::Footprint { base } => base + footprint * 0.65 * polled.clamp(0.0, 1.0),
        Scale::PoolSize => (sx + sz) * 0.3,
        Scale::PoolSpread | Scale::One => 1.0,
    }
}

/// Every emitter blueprint this module spawns (compiled with the effect library).
pub fn emitter_paths() -> Vec<String> {
    let mut v: Vec<String> = [SER_01, SER_02, SER_03, SER_04, SER_05, AEON_01, AEON_02, AEON_03, SERAPHIM_BUILDER]
        .iter()
        .map(|s| s.to_string())
        .collect();
    v.sort();
    v
}

/// Particles per second FA emits for `em` (`EmitRate` per tick × 10), capped at
/// [`MAX_EMIT_PER_SEC`] per emitter copy (ten builds on screen stay inside the particle budget).
pub fn emit_per_sec(em: &crate::effects::CompiledEmitter) -> f32 {
    (em.bp.emit_rate.mid_y().max(0.0) * crate::effects::MOHO_TICK_HZ).min(MAX_EMIT_PER_SEC)
}

/// Cap of [`emit_per_sec`] (FA's `seraphim_being_built_ambient_04` emits 30 / s).
pub const MAX_EMIT_PER_SEC: f32 = 12.0;

/// `CreateLightParticle(unit, -1, army, GetFootPrintSize() × 7, 8, 'glow_02', 'ramp_blue_22')`:
/// size factor, lifetime (8 ticks) and the ramp's colour (`ramp_blue_22`: 159 / 174 / 241).
pub const FLASH_SIZE: f32 = 7.0;
pub const FLASH_SIZE_EXPERIMENTAL: f32 = 4.0;
pub const FLASH_SECS: f32 = 0.8;
pub const FLASH_RGB: [f32; 3] = [159.0 / 255.0, 174.0 / 255.0, 241.0 / 255.0];

// ---------------------------------------------------------------------------------------------
// Per build site clock
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SiteState {
    born: f32,
    snap: Option<f32>,
    seen: u64,
    fraction: f32,
    flash: Option<([f32; 3], f32)>,
}

/// One build site this frame: seconds since its thread started, and since its snap began.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SiteTime {
    pub elapsed: f32,
    pub snap: Option<f32>,
}

/// Per build site, the time since FA's thread started (the sliders run on time, not progress).
#[derive(Debug, Clone, Default)]
pub struct SiteClock {
    sites: BTreeMap<(i64, i64, String), SiteState>,
}

impl SiteClock {
    /// Records the build at `site` this frame. A build first seen part-way is given the time
    /// its builder would have needed (`estimated`), so a loaded game or a snapshot shows the
    /// slider where it would be. `flash` = where and how large FA's completion flash goes.
    #[allow(clippy::too_many_arguments)]
    pub fn observe(
        &mut self,
        site: (i64, i64, &str),
        thread: Thread,
        fraction: f32,
        estimated: f32,
        now: f32,
        frame: u64,
        flash: Option<([f32; 3], f32)>,
    ) -> SiteTime {
        let key = (site.0, site.1, site.2.to_string());
        let st = self.sites.entry(key).or_insert_with(|| {
            let est = if fraction >= 0.05 { estimated.max(0.0) } else { 0.0 };
            // Joined after a factory snap: the snap began when the build passed 80 %.
            let snap = thread
                .snap_at()
                .filter(|&s| fraction >= s)
                .map(|s| now - est * (1.0 - s / fraction.max(1e-3)) - SLIDER_SNAP_SPEED.recip());
            SiteState { born: now - est, snap, seen: frame, fraction, flash }
        });
        if now < st.born {
            // Time ran backwards (replay seek): start over.
            st.born = now;
            st.snap = None;
        }
        st.seen = frame;
        st.fraction = fraction;
        st.flash = flash;
        if st.snap.is_none() && thread.snap_at().is_some_and(|s| fraction >= s) {
            st.snap = Some(now);
        }
        SiteTime { elapsed: now - st.born, snap: st.snap.map(|s| s - st.born) }
    }

    /// Forgets the sites not observed this frame; returns the completion flashes `(pos, size)`
    /// of those that ended complete (FA flashes only at completion, not on a cancel).
    pub fn sweep(&mut self, frame: u64) -> Vec<([f32; 3], f32)> {
        let mut out = Vec::new();
        self.sites.retain(|_, st| {
            if st.seen == frame {
                return true;
            }
            if st.fraction >= 0.95
                && let Some(f) = st.flash
            {
                out.push(f);
            }
            false
        });
        out
    }

    /// Sites tracked.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.sites.len()
    }
}

// ---------------------------------------------------------------------------------------------
// Shader
// ---------------------------------------------------------------------------------------------

/// `falloff_seraphim_lookup.dds` (`LookupName` of every Seraphim build mesh), the row the
/// army-less rows 160–511 share, sampled at u = 0, 32, …, 480, 511 (`NdotV` axis): sRGB / 255
/// and alpha. FA picks one 16-row band per army; farust has no per-army band (none is
/// documented), so all armies use this shared row.
pub const SERAPHIM_FALLOFF_ROW: [[u8; 4]; 17] = [
    [255, 255, 255, 255],
    [206, 255, 250, 255],
    [168, 238, 164, 255],
    [199, 224, 105, 241],
    [179, 202, 65, 158],
    [100, 115, 34, 34],
    [40, 44, 15, 144],
    [8, 7, 2, 255],
    [8, 5, 0, 255],
    [8, 5, 0, 216],
    [33, 10, 3, 78],
    [55, 17, 8, 175],
    [72, 26, 12, 175],
    [90, 40, 19, 175],
    [112, 65, 29, 149],
    [143, 109, 49, 73],
    [219, 227, 97, 2],
];

/// Mean channels of FA's build masks (`textures/effects/*BuildSpecular.dds`, 0..1): the
/// procedural masks below keep these means and ranges (the textures are not bound here).
pub const SERAPHIM_MASK_MEAN: [f32; 2] = [94.2 / 255.0, 71.2 / 255.0];
pub const AEON_MASK_MEAN: [f32; 2] = [123.6 / 255.0, 91.3 / 255.0];
/// `AeonBuildPS` adds `spec.r × environment` to the light; farust binds no unit environment cube,
/// so the mean of FA's `textures/environment/DefaultEnvCube.dds` (gamma, grey of 98 / 105 / 122)
/// stands in.
pub const DEFAULT_ENV_G: f32 = 0.41;

fn falloff_wgsl() -> String {
    let rows: Vec<String> = SERAPHIM_FALLOFF_ROW
        .iter()
        .map(|c| {
            format!(
                "vec4<f32>({:.4}, {:.4}, {:.4}, {:.4})",
                f32::from(c[0]) / 255.0,
                f32::from(c[1]) / 255.0,
                f32::from(c[2]) / 255.0,
                f32::from(c[3]) / 255.0
            )
        })
        .collect();
    format!("array<vec4<f32>, 17>(\n        {}\n    )", rows.join(",\n        "))
}

/// WGSL functions of the two FA build shaders (inserted before `vs_main`).
const BUILD_WGSL: &str = r#"
// Phase 202 (build_looks.rs): FA's `SeraphimBuild` and `AeonBuild` mesh shaders.
fn fa_is_seraphim_ghost(extra: vec4<f32>) -> bool {
    return extra.w > 0.01 && extra.w < 0.99 && extra.z < -3.5 && extra.z > -4.5;
}

// Smooth periodic mask in [0, 1] (stands in for FA's `*BuildSpecular.dds`; continuous, so it
// never speckles).
fn fa_build_mask(p: vec2<f32>, seed: f32) -> f32 {
    let a = sin(6.2832 * (p.x * 2.0 + p.y * 1.3) + seed);
    let b = sin(6.2832 * (-p.x * 1.6 + p.y * 2.4) + 1.7 * seed + 0.9);
    let c = sin(6.2832 * (p.x * 3.7 - p.y * 0.8) + 2.3 * seed + 2.1);
    return clamp(0.5 + 0.24 * a + 0.16 * b + 0.10 * c, 0.0, 1.0);
}

// `SeraphimBuildPS`: the texture coordinates swim by `tex2D(secondary, (uv + (0, 0.005 t)) * 0.5)
// * 0.03`, lerped to 0 between 90 % and 100 % (and stronger below 90 %: `lerp(a, 0, (p - 0.9) * 10)`).
fn fa_build_uv_shift(extra: vec4<f32>, uv: vec2<f32>, t: f32) -> vec2<f32> {
    if (!fa_is_seraphim_ghost(extra)) {
        return vec2<f32>(0.0, 0.0);
    }
    let tc = (uv + vec2<f32>(0.0, 0.005 * t)) * 0.5;
    let r = clamp(SER_MASK_R + 0.9 * (fa_build_mask(tc, 0.0) - 0.5), 0.0, 1.0);
    let b = clamp(SER_MASK_B + 0.8 * (fa_build_mask(tc, 3.1) - 0.5), 0.0, 1.0);
    return vec2<f32>(r, b) * (0.03 * (1.0 - (extra.w - 0.9) * 10.0));
}

// `SeraphimBuildPS` colour (linear): `diffuse * (sunAmbient + (1 - sunAmbient) * shadowFill)
// + env * spec.r * falloff.a + falloff.rgb * diffuse.a`. farust's Seraphim albedo already holds
// the falloff and environment terms at their facing value (Phase 140: `+ 0.85 a + 0.10 spec.r`,
// linear); the albedo-alpha mask is taken back out of it and the falloff ramp re-applied by
// view angle.
fn fa_seraphim_build(base_lin: vec3<f32>, spec_r: f32, n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    var ramp = FA_SER_FALLOFF;
    let ndv = pow(1.0 - clamp(dot(n, v), 0.0, 1.0), 0.6);
    let x = clamp(ndv, 0.0, 1.0) * 16.0;
    let i = u32(min(floor(x), 15.0));
    let fo = mix(ramp[i], ramp[i + 1u], x - f32(i));
    let fo_lin = pow(fo.rgb, vec3<f32>(2.2));
    let lo = min(base_lin.r, min(base_lin.g, base_lin.b));
    let mask_a = clamp((lo - 0.10 * spec_r) / 0.85, 0.0, 1.0);
    let diffuse = max(base_lin - vec3<f32>(0.85 * mask_a + 0.10 * spec_r), vec3<f32>(0.0));
    let fill_g = u.unit_light.rgb + (vec3<f32>(1.0) - u.unit_light.rgb) * u.ambient_color.rgb;
    let fill = pow(max(fill_g, vec3<f32>(0.0)), vec3<f32>(2.2));
    return diffuse * fill + vec3<f32>(0.10 * spec_r * fo.a) + fo_lin * mask_a;
}

// `AeonBuildPS` + `AeonBuildOverlayPS` (gamma space like FA, returned linear): the body at
// 0.6 x the unit light with the army colour faded in from 90 %, under a moving grey liquid-metal
// mask (alpha = 2 x its red) that fades out from 95 %.
fn fa_aeon_build(tex: vec4<f32>, spec_r: f32, use_tex: f32, team: vec3<f32>, team_k: f32, n: vec3<f32>,
                 l: vec3<f32>, v: vec3<f32>, pre_light: vec3<f32>, uv: vec2<f32>, p: f32, t: f32) -> vec3<f32> {
    let tk = select(0.0, (p - 0.9) * 10.0, p >= 0.9);
    let body_tex = mix(tex.rgb, team * tk, clamp(tex.a * team_k, 0.0, 1.0));
    let body = mix(team * tk, body_tex, use_tex);
    let light = 0.6 * u.sun_dir.w * pre_light + u.ambient_color.rgb * (vec3<f32>(1.0) - pre_light);
    let body_g = pow(max(body, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2)) * max(light + vec3<f32>(ENV_G * spec_r), vec3<f32>(0.0));
    let c1 = uv * 2.0 + vec2<f32>(-0.002, 0.00324) * t;
    let c2 = uv * 2.0 + vec2<f32>(0.0, -0.00324) * t;
    let m1r = clamp(AEON_MASK_R + 1.0 * (fa_build_mask(c1 * 3.0, 0.4) - 0.5), 0.0, 1.0);
    let m1g = clamp(AEON_MASK_G + 0.5 * (fa_build_mask(c1 * 3.0, 2.2) - 0.5), 0.0, 1.0);
    let m2r = clamp(AEON_MASK_R + 1.0 * (fa_build_mask(c2 * 3.0, 4.1) - 0.5), 0.0, 1.0);
    let m2g = clamp(AEON_MASK_G + 0.5 * (fa_build_mask(c2 * 3.0, 5.3) - 0.5), 0.0, 1.0);
    let raw = m1r - m2g + m1g * m2r;
    let grey = mix(raw, 0.5, 0.75);
    let ndl = clamp(dot(l, n), 0.0, 1.0);
    let refl = normalize(2.0 * ndl * n - l);
    let spec = pow(clamp(dot(refl, v), 0.0, 1.0), 8.0);
    let over = vec3<f32>(grey * ndl + spec);
    let fade = select(1.0, 1.0 - (p - 0.95) * 20.0, p >= 0.95);
    let a = clamp(over.r * 2.0 * fade, 0.0, 1.0);
    let col_g = mix(body_g, over, a);
    return pow(max(col_g, vec3<f32>(0.0)), vec3<f32>(2.2));
}
"#;

fn build_wgsl() -> String {
    BUILD_WGSL
        .replace("SER_MASK_R", &format!("{:.4}", SERAPHIM_MASK_MEAN[0]))
        .replace("SER_MASK_B", &format!("{:.4}", SERAPHIM_MASK_MEAN[1]))
        .replace("AEON_MASK_R", &format!("{:.4}", AEON_MASK_MEAN[0]))
        .replace("AEON_MASK_G", &format!("{:.4}", AEON_MASK_MEAN[1]))
        .replace("FA_SER_FALLOFF", &falloff_wgsl())
        .replace("ENV_G", &format!("{DEFAULT_ENV_G:.4}"))
}

/// The fragment branch: Aeon and Seraphim ghosts (`extra.z` = -3 / -4) leave the cut look; the
/// Seraphim one returns its own alpha (drawn by the translucent ghost pass only).
const BRANCH_WGSL: &str = "    if (in.extra.w > 0.01 && in.extra.w < 0.99 && in.extra.z < -2.5 && in.extra.z > -4.5) {
        // Phase 202: FA's `SeraphimBuild` / `AeonBuild`, grown from the bottom: nothing above the
        // progress slice is drawn, a bright seam marks it (all four FA factions share the slice).
        let bh = max(in.extra.y, 0.25);
        let bcut = in.extra.w * bh;
        if (in.local_y > bcut) {
            discard;
        }
        let bseam = 1.0 - smoothstep(0.0, 0.05 * bh, bcut - in.local_y);
        if (in.extra.z < -3.5) {
            var sc = fa_seraphim_build(base_rgb, sg.r * use_tex, n, v) + vec3<f32>(1.0, 0.95, 0.75) * (bseam * 1.5);
            let sdist = length(u.eye_pos.xyz - in.world_pos);
            let sfog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
            let sfog_end = max(u.fog_params.y + 800.0, sfog_start + 1800.0);
            sc = mix(sc, u.fog_color.rgb, clamp((sdist - sfog_start) / (sfog_end - sfog_start), 0.0, 0.35));
            return vec4<f32>(sc, max(in.extra.w, 0.25));
        }
        lit = fa_aeon_build(tex, sg.r * use_tex, use_tex, in.team_color.rgb, in.flags.w, n, l, v, pre_light, \
in.uv, in.extra.w, u.eye_pos.w) + emissive
            + vec3<f32>(1.0, 0.80, 0.35) * (bseam * 1.4);
    } else ";

/// Phase 202: the scene instanced shader with FA's Aeon / Seraphim build shaders. Applied after
/// [`crate::construction_style::construction_variant`]; UEF (`extra.z` = -1), Cybran (-2) and
/// the content styles (-5 … -7) take exactly the branches they took before, and every other
/// instance samples its textures at `in.uv + 0` (unchanged).
pub(crate) fn build_look_variant(src: &str) -> String {
    fn once(src: &str, from: &str, to: &str, what: &str) -> String {
        assert_eq!(src.matches(from).count(), 1, "Phase 202 variant: '{what}' must occur exactly once");
        src.replacen(from, to, 1)
    }
    let s = once(src, "@vertex\nfn vs_main(", &format!("{}\n@vertex\nfn vs_main(", build_wgsl()), "vs_main");
    let s = once(
        &s,
        "    let tex = textureSample(t_albedo, s_albedo, in.uv);\n    let sg = textureSample(t_spec_glow, s_albedo, in.uv);\n",
        "    let build_uv = in.uv + fa_build_uv_shift(in.extra, in.uv, u.eye_pos.w);\n    \
         let tex = textureSample(t_albedo, s_albedo, build_uv);\n    \
         let sg = textureSample(t_spec_glow, s_albedo, build_uv);\n",
        "fs samples",
    );
    once(
        &s,
        "    if (in.extra.w > 0.01 && in.extra.w < 0.99 && in.extra.z < -4.5) {\n",
        &format!("{BRANCH_WGSL}if (in.extra.w > 0.01 && in.extra.w < 0.99 && in.extra.z < -4.5) {{\n"),
        "fs content branch",
    )
}

// ---------------------------------------------------------------------------------------------
// `farust build-looks snapshot`: before / after evidence
// ---------------------------------------------------------------------------------------------

/// `farust build-looks snapshot [GAME_DIR] [--out DIR] [--factions a,b] [--scenes s,t]
/// [--progress 10,50,90] [--zoom 8,play] [--map M] [--size WxH] [--tag NAME] [--content] [--frames]`:
/// a T1 power generator and a land factory going up (engineer) and a T1 tank leaving a land
/// factory, at each progress, at an 8 m camera and the start-of-match play zoom. Writes
/// `build_<faction>_<scene>_<zoom>_<tag>.png` strips (`FARUST_BUILD_LOOKS=0`: the before look).
pub fn cmd(args: &[String]) -> Result<(), String> {
    use crate::sim::{SCALE, TICK_HZ};
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if args.get(2).map(String::as_str) != Some("snapshot") {
        return Err("usage: farust build-looks snapshot [GAME_DIR] [--out DIR] [--factions a,b] [--scenes \
                    pgen,landfactory,factory_tank] [--progress 10,50,90] [--zoom 8,play] [--map M] [--size WxH] \
                    [--tag NAME] [--content] [--frames]"
            .into());
    }
    let list = |k: &str, d: &str| -> Vec<String> {
        flag(k)
            .unwrap_or_else(|| d.into())
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    };
    let game_dir = (3..args.len())
        .find(|&i| !args[i].starts_with("--") && !args[i - 1].starts_with("--"))
        .map(|i| std::path::PathBuf::from(&args[i]))
        .unwrap_or_else(crate::scd::default_game_dir);
    let out = std::path::PathBuf::from(flag("--out").unwrap_or_else(|| "docs/phase202".into()));
    let map_id = flag("--map").unwrap_or_else(|| "SCMP_001".into());
    let size = flag("--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((960, 600));
    let factions = list("--factions", "seraphim,aeon");
    let scenes = list("--scenes", "pgen,landfactory,factory_tank");
    let zooms = list("--zoom", "8,play");
    let steps: Vec<u32> = list("--progress", "10,50,90")
        .iter()
        .map(|v| v.parse::<u32>().map_err(|_| format!("bad progress {v}")))
        .collect::<Result<_, _>>()?;
    let tag = flag("--tag").unwrap_or_else(|| if enabled() { "after".into() } else { "before".into() });
    let keep_frames = args.iter().any(|a| a == "--frames");
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    // `--content`: the bundled content package too (the content factions' looks, for the
    // unchanged-proof against `FARUST_BUILD_LOOKS=0`).
    let cat = if args.iter().any(|a| a == "--content") {
        let content = crate::faction::default_content_dir().ok_or("no content package found")?;
        crate::skirmish::Catalog::load_with_mods(&game_dir, &[crate::mods::Mod::load_dir(&content)?])?
    } else {
        crate::skirmish::Catalog::load(&game_dir)?
    };
    let map = crate::skirmish::MapContext::load(&game_dir, &map_id)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), &cat);
    for key in &factions {
        let fi = cat.faction_index(key).ok_or_else(|| format!("no faction {key}"))?;
        for scene in &scenes {
            for zoom in &zooms {
                let mut frames = Vec::new();
                for &pct in &steps {
                    let mut w = crate::skirmish::Skirmish::on_map(cat.clone(), &map, &[(0, fi), (1, fi)], 7)?;
                    let f = w.faction(0).cloned().ok_or("faction")?;
                    let ap = w.commander_of(0).ok_or("ACU")?.pos;
                    let focus = match scene.as_str() {
                        "pgen" | "landfactory" => {
                            let target = if scene == "pgen" { f.generator.clone() } else { f.factory.clone() };
                            let site = w.snap_build_pos(&target, ap.x + 16 * SCALE, ap.y + 6 * SCALE);
                            let eng = w
                                .spawn_unit(0, &f.engineer, (site.0 - 4 * SCALE, site.1 + 4 * SCALE))
                                .ok_or("cannot spawn engineer")?;
                            w.issue(
                                0,
                                crate::skirmish::Command::Build {
                                    builder: eng,
                                    unit_type: target,
                                    x: site.0,
                                    y: site.1,
                                    queue: false,
                                },
                            );
                            site
                        }
                        "factory_tank" => {
                            let fpos = w.snap_build_pos(&f.factory, ap.x + 20 * SCALE, ap.y + 4 * SCALE);
                            let fac = w.spawn_unit(0, &f.factory, fpos).ok_or("cannot spawn factory")?;
                            let tank = f
                                .land_units
                                .iter()
                                .find(|u| {
                                    ["UAL0201", "XSL0201", "UEL0201", "URL0107"]
                                        .iter()
                                        .any(|t| u.eq_ignore_ascii_case(t))
                                })
                                .or(f.land_units.first())
                                .cloned()
                                .ok_or("no land unit")?;
                            w.issue(0, crate::skirmish::Command::Produce { factory: fac, unit_type: tank, count: 1 });
                            fpos
                        }
                        other => return Err(format!("unknown scene {other}")),
                    };
                    let goal = pct as f32 / 100.0;
                    for _ in 0..300 * TICK_HZ {
                        let (m, e) = w.army(0).map_or((0, 0), |a| (a.mass_cap, a.energy_cap));
                        w.bench_set_resources(0, m, e);
                        w.step();
                        let done = w
                            .units()
                            .filter(|u| u.alive && u.army == 0)
                            .filter_map(|u| u.build.as_ref())
                            .map(|j| j.progress_permille() as f32 / 1000.0)
                            .fold(0.0f32, f32::max);
                        if done >= goal {
                            break;
                        }
                    }
                    let mut s = crate::play::PlaySession::new(w, 0, false, 1);
                    s.ais.clear();
                    s.selected = Vec::new();
                    let aspect = size.0 as f32 / size.1 as f32;
                    let mut cam = crate::play::initial_army_camera(&s.world, &map.scmap, 0, aspect);
                    let (cx, cz) = (focus.0 as f32 / SCALE as f32, focus.1 as f32 / SCALE as f32);
                    cam.target = [cx, crate::play::sample_terrain_y(&map.scmap, cx, cz), cz];
                    if let Ok(d) = zoom.parse::<f32>() {
                        cam.distance = d;
                        cam.min_distance = cam.min_distance.min(d);
                        cam.max_distance = cam.max_distance.max(d);
                    }
                    let path = out.join(format!("build_{key}_{scene}_{zoom}_{tag}_{pct:03}.png"));
                    crate::play::render_skirmish_snapshot(
                        Some(&game_dir),
                        &s,
                        &map,
                        &meshes,
                        size.0,
                        size.1,
                        &path,
                        Some(cam),
                    )?;
                    frames.push(path);
                }
                let strip = out.join(format!("build_{key}_{scene}_{zoom}_{tag}.png"));
                let crop = if zoom == "play" { 0.3 } else { 0.6 };
                crate::construction_style::compose_strip(&frames, &steps, &strip, crop)?;
                if !keep_frames {
                    for p in &frames {
                        let _ = std::fs::remove_file(p);
                    }
                }
                println!("{}", strip.display());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::ShaderFamily;

    #[test]
    fn looks_follow_fa_build_shaders() {
        assert_eq!(Look::of(ShaderFamily::Seraphim), Some(Look::Seraphim));
        assert_eq!(Look::of(ShaderFamily::Aeon), Some(Look::Aeon));
        assert_eq!(Look::of(ShaderFamily::Unit), None);
        assert_eq!(Look::of(ShaderFamily::Insect), None);
        // `SeraphimBuildVS`: 0.25 → 1; `AeonBuildVS`: max(f, 0.75).
        assert_eq!(Look::Seraphim.mesh_scale(0.0), 0.25);
        assert!((Look::Seraphim.mesh_scale(0.5) - 0.625).abs() < 1e-6);
        assert_eq!(Look::Seraphim.mesh_scale(1.0), 1.0);
        assert_eq!(Look::Aeon.mesh_scale(0.1), 0.75);
        assert_eq!(Look::Aeon.mesh_scale(0.9), 0.9);
        assert_eq!(seraphim_alpha(0.1), 0.25);
        assert_eq!(seraphim_alpha(0.9), 0.9);
    }

    #[test]
    fn threads_follow_fa_classes() {
        assert_eq!(thread_of("XSL0105", false, false, "XSB1101", true), Some(Thread::SeraphimStructure));
        assert_eq!(thread_of("XSB0101", true, false, "XSL0201", false), Some(Thread::SeraphimFactory));
        assert_eq!(thread_of("XSL0105", false, false, "XSA0402", false), Some(Thread::SeraphimExperimental));
        assert_eq!(thread_of("XSL0105", false, false, "XSL0401", false), None, "engineer-built mobile: shader only");
        assert_eq!(thread_of("UAL0105", false, false, "UAB1101", true), Some(Thread::AeonStructure));
        assert_eq!(thread_of("UAB0101", true, false, "UAL0201", false), Some(Thread::AeonFactory));
        assert_eq!(thread_of("UAB0304", true, false, "UAL0301", false), None);
        assert_eq!(thread_of("XSB1101", false, true, "XSB1201", true), None, "upgrades run none");
        assert_eq!(thread_of("UEL0105", false, false, "UEB1101", true), None);
        assert_eq!(thread_of("URB0101", true, false, "URL0107", false), None);
        assert_eq!(thread_of("bloom_arborist", false, false, "bloom_sun_spire", true), None);
        // The Aeon threads agree with the Phase 159 pool.
        for (b, ff, built, st) in [("UAL0105", false, "UAB1101", true), ("UAB0101", true, "UAL0201", false)] {
            assert_eq!(
                thread_of(b, ff, false, built, st).is_some(),
                crate::aeon_pool::pool_kind(b, ff, false, built, st).is_some()
            );
        }
    }

    #[test]
    fn sliders_run_at_fa_speeds() {
        // Aeon structure, sy 0.75: waits 0.1 s, then at -0.75, rising 0.05 / s.
        let t = Thread::AeonStructure;
        assert_eq!(t.slider(0.75, 0.05, None), 0.0);
        assert!((t.slider(0.75, 0.1, None) + 0.75).abs() < 1e-6);
        assert!((t.slider(0.75, 10.1, None) + 0.25).abs() < 1e-5);
        assert_eq!(t.slider(0.75, 30.0, None), 0.0);
        // Aeon factory, sy 0.5: from the start; snapped up at 2 / s from the 80 % moment (4 s).
        let f = Thread::AeonFactory;
        assert!((f.slider(0.5, 0.0, None) + 0.5).abs() < 1e-6);
        assert!((f.slider(0.5, 4.0, Some(4.0)) + 0.3).abs() < 1e-5);
        assert!((f.slider(0.5, 4.1, Some(4.0)) + 0.1).abs() < 1e-5);
        assert_eq!(f.slider(0.5, 4.2, Some(4.0)), 0.0);
        // Seraphim factory: lifted, then lowered.
        let s = Thread::SeraphimFactory;
        assert!((s.slider(0.5, 2.0, None) - 0.4).abs() < 1e-5);
        // Seraphim structures have no slider.
        assert_eq!(Thread::SeraphimStructure.slider(1.0, 3.0, None), 0.0);
    }

    #[test]
    fn emitters_follow_fa_threads() {
        let ser = Thread::SeraphimStructure.ambients();
        assert_eq!(ser.len(), 5);
        assert_eq!(ser.iter().filter(|a| a.anchor == Anchor::Base).count(), 1);
        // `1 + footprint × 0.65 × fraction`: T1 generator footprint 1 at 50 % → 1.325.
        assert!((emitter_scale(&ser[0], 1.0, 1.0, 1.0, 0.5) - 1.325).abs() < 1e-6);
        assert!((emitter_scale(&Thread::SeraphimExperimental.ambients()[0], 10.0, 1.0, 1.0, 0.0) - 2.0).abs() < 1e-6);
        assert_eq!(Thread::SeraphimFactory.ambients().len(), 4);
        assert_eq!(Thread::SeraphimFactory.copies(1), 2);
        let aeon = Thread::AeonStructure.ambients();
        assert!(aeon[0].path.ends_with("aeon_being_built_ambient_01_emit.bp"));
        assert!(Thread::AeonFactory.ambients()[0].path.ends_with("aeon_being_built_ambient_02_emit.bp"));
        // `(sx + sz) × 0.3`: land factory 4.5 / 4.5 → 2.7.
        assert!((emitter_scale(&aeon[1], 5.0, 4.5, 4.5, 0.3) - 2.7).abs() < 1e-5);
        assert!(Thread::AeonFactory.emits_at(0.85, Some(0.2)));
        assert!(!Thread::AeonFactory.emits_at(0.85, Some(0.6)));
        assert_eq!(emitter_paths().len(), 9);
    }

    #[test]
    fn site_clock_times_threads_and_flashes_at_completion() {
        let mut c = SiteClock::default();
        let site = (1, 2, "XSB1101");
        let flash = Some(([1.0, 0.0, 2.0], 7.0));
        let t0 = c.observe(site, Thread::SeraphimStructure, 0.0, 0.0, 10.0, 1, flash);
        assert_eq!(t0.elapsed, 0.0);
        let t1 = c.observe(site, Thread::SeraphimStructure, 0.5, 99.0, 12.5, 2, flash);
        assert!((t1.elapsed - 2.5).abs() < 1e-6, "the estimate only seeds a new site");
        c.observe(site, Thread::SeraphimStructure, 0.98, 0.0, 13.0, 3, flash);
        assert!(c.sweep(3).is_empty());
        assert_eq!(c.sweep(4), vec![([1.0, 0.0, 2.0], 7.0)]);
        assert_eq!(c.len(), 0);
        // A cancelled build (gone below 95 %) does not flash.
        c.observe(site, Thread::SeraphimStructure, 0.4, 0.0, 20.0, 5, flash);
        assert!(c.sweep(6).is_empty());
        // Seen part-way: seeded with the builder's own time; a factory past 80 % has snapped.
        let t = c.observe((0, 0, "UAL0201"), Thread::AeonFactory, 0.9, 9.0, 50.0, 7, None);
        assert!((t.elapsed - 9.0).abs() < 1e-5);
        let snap = t.snap.expect("snapped");
        assert!(snap < 9.0 && Thread::AeonFactory.slider(0.5, t.elapsed, t.snap) == 0.0, "{snap}");
        // A factory build crossing 80 % starts its snap then.
        let t = c.observe((5, 5, "XSL0201"), Thread::SeraphimFactory, 0.01, 1.0, 60.0, 8, None);
        assert!(t.snap.is_none());
        let t = c.observe((5, 5, "XSL0201"), Thread::SeraphimFactory, 0.81, 1.0, 64.0, 9, None);
        assert_eq!(t.snap, Some(4.0));
    }

    #[test]
    fn variant_keeps_other_branches_and_validates() {
        for on in [false, true] {
            let (_, i, _) = crate::viewer::shadow_variant_sources(on);
            let base = crate::construction_style::construction_variant(&crate::content_look::rim_variant(
                &crate::mesh_lod::dither_variant(&i),
            ));
            let s = build_look_variant(&base);
            // The FA cut branch (UEF / Cybran) and the content branch are still there verbatim.
            let fa = base.find("        // Construction build-up:").unwrap();
            let fa_end = base[fa..].find("    let dist = length").unwrap() + fa;
            assert!(s.contains(&base[fa..fa_end]));
            assert!(s.contains("let cl = construction_look("));
            assert!(s.find("fn fa_seraphim_build(").unwrap() < s.find("fn vs_main(").unwrap());
            let module = wgpu::naga::front::wgsl::parse_str(&s).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&s)));
            wgpu::naga::valid::Validator::new(
                wgpu::naga::valid::ValidationFlags::all(),
                wgpu::naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}"));
            // The water reflection variant still applies on top.
            assert!(crate::water::reflection_variant(&s, 3).contains("fa_aeon_build"));
        }
    }

    #[test]
    fn falloff_row_is_white_facing_and_dark_mid_angle() {
        assert_eq!(SERAPHIM_FALLOFF_ROW[0], [255, 255, 255, 255]);
        assert!(SERAPHIM_FALLOFF_ROW[8].iter().take(3).all(|&c| c < 10));
        assert!(falloff_wgsl().contains("array<vec4<f32>, 17>"));
    }
}
