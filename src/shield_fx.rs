//! Phase 220: shields drawn the way FA draws them, from FA's data (render only).
//!
//! FA (`lua/shield.lua`, `lua/sim/Unit.lua`, `effects/mesh.fx`, the unit blueprints) against
//! what farust drew before:
//! - **Bubble.** `Shield:CreateShieldMesh` draws `Defense.Shield.Mesh` (FA's `Sphere01`,
//!   radius 0.5) at draw scale `ShieldSize` and parent offset `(0, ShieldVerticalOffset, 0)`
//!   from the owner's origin: a sphere of radius `ShieldSize / 2` whose centre sits
//!   `ShieldVerticalOffset` (−1 … −50 m) below the unit. The mesh blueprint names one of four
//!   techniques (`ShieldUEF`, `ShieldAeon`, `ShieldCybran`, `ShieldSeraphim`) with the
//!   faction's textures; [`SHIELD_FA_WGSL`] ports their medium-fidelity passes. Before: one
//!   Fresnel sphere tinted by the army colour, centred on the ground.
//! - **Impacts.** `Shield:CreateImpactEffect` places `ImpactMesh` (`ShieldSection01`, Cybran
//!   `ShieldSection01b`) at the shield centre, scaled `ShieldSize`, turned to face the hit
//!   (`OrientFromDir(-vector)`), and the `ImpactEffects` emitters at the hit point. The
//!   section's shader fades it out (`ShieldImpact`: ticks 2 → 7, `CybranShieldImpact`: ticks
//!   6 → 12.7). Each hit has its own section. Before: one ripple ring per shield in the dome
//!   shader (the last hit only, 0.7 s).
//! - **Down / recharge.** `DamageRechargeState` and `EnergyDrainRechargeState` call
//!   `RemoveShield`: no mesh until the charge-up ends; then `OnState` creates the mesh again at
//!   once (no fade: FA's "turn-on look" is the mesh popping back with the `ShieldOn` cue and
//!   the generator's effects re-created). Before: drawn while the stalled shield kept health.
//! - **Personal shields.** `UnitShield` (`OwnerShieldMesh`) swaps the owner's mesh for one
//!   drawn with `PhaseShield`: the unit as usual plus a translucent shell pushed 0.05 m out
//!   along the normals ([`PHASE_SHELL_WGSL`]). No bubble, no impact mesh; the impact emitters
//!   last 1 s. Before: a bubble around the unit.
//! - **Under construction.** `Unit:OnStopBeingBuilt` creates the shield; a unit being built
//!   has none. farust has no half-built unit in the sim (a construction is a ghost of the
//!   builder's job), so nothing to draw: already right (test).
//!
//! `FARUST_SHIELD_FX=0` restores the pre-Phase-220 look. Content factions (no `Mesh` key)
//! keep the procedural look ([`ShieldLook::Procedural`]). Randomness (the shader clock phase
//! of each bubble) comes from the unit id, never from the sim RNG.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use crate::blueprint::Value;
use crate::dds_decode::RgbaImage;
use crate::viewer::GpuUnitInstance;

/// `FARUST_SHIELD_FX=0` draws the pre-Phase-220 shields.
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_SHIELD_FX").map_or(true, |v| v.trim() != "0"))
}

/// FA's tick: mesh shader `time` and `material.x` count ticks (the impact fades end at
/// tick 7 / 12.7 while the Lua keeps the entity 5 s; see the module notes).
pub const TICKS_PER_SEC: f32 = 10.0;
/// `Shield:CreateImpactEffect` keeps the section 5 s (`WaitSeconds(5)`).
pub const IMPACT_ENTITY_SECS: f32 = 5.0;
/// `UnitShield:CreateImpactEffect` keeps the emitter carrier 1 s.
pub const PERSONAL_IMPACT_SECS: f32 = 1.0;
/// `PositionNormalOffsetVS(0.05)`: the phase shell sits 0.05 world units out.
pub const PHASE_NORMAL_OFFSET: f32 = 0.05;
/// Budget (not FA's): live impact sections per shield and in all; the oldest go first.
pub const MAX_IMPACTS_PER_SHIELD: usize = 6;
pub const MAX_IMPACTS: usize = 160;
/// Budget (not FA's): impact sections spawned per shield per frame.
pub const MAX_NEW_IMPACTS_PER_FRAME: usize = 3;

/// The bubble technique named by `Defense.Shield.Mesh`'s mesh blueprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShieldLook {
    /// No FA mesh (content factions): the procedural army-tinted sphere.
    Procedural = 0,
    Uef = 1,
    Aeon = 2,
    Cybran = 3,
    Seraphim = 4,
}

impl ShieldLook {
    /// FA mesh blueprint → technique (`effects/entities/*/…_mesh.bp`).
    pub fn from_mesh(mesh: &str) -> Option<Self> {
        let m = mesh.replace('\\', "/").to_ascii_lowercase();
        let file = m.rsplit('/').next().unwrap_or("");
        match file {
            "shield01_mesh" => Some(Self::Uef),
            "aeonshield01_mesh" => Some(Self::Aeon),
            "cybranshield01_mesh" => Some(Self::Cybran),
            "seraphimshield01_mesh" => Some(Self::Seraphim),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Procedural => "procedural",
            Self::Uef => "ShieldUEF",
            Self::Aeon => "ShieldAeon",
            Self::Cybran => "ShieldCybran",
            Self::Seraphim => "ShieldSeraphim",
        }
    }

    /// `ShieldSeraphim` blends `SrcAlpha, One`; the others `SrcAlpha, InvSrcAlpha`.
    pub fn additive(self) -> bool {
        self == Self::Seraphim
    }

    /// `ShieldCybran` draws two passes (the second pushed out along the normals).
    pub fn passes(self) -> usize {
        if self == Self::Cybran { 2 } else { 1 }
    }
}

/// The impact section named by `Defense.Shield.ImpactMesh`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImpactLook {
    /// No section (personal shields, content factions, a missing key).
    None = 0,
    /// `ShieldSection01_mesh`: `ShieldImpact`, `SrcAlpha, One`, fade ticks 2 → 7.
    Section = 1,
    /// `ShieldSection01b_mesh`: `CybranShieldImpact`, `SrcAlpha, InvSrcAlpha`, fade 6 → 12.7.
    CybranSection = 2,
}

impl ImpactLook {
    pub fn from_mesh(mesh: &str) -> Option<Self> {
        let m = mesh.replace('\\', "/").to_ascii_lowercase();
        match m.rsplit('/').next().unwrap_or("") {
            "shieldsection01_mesh" => Some(Self::Section),
            "shieldsection01b_mesh" => Some(Self::CybranSection),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Section => "ShieldImpact",
            Self::CybranSection => "CybranShieldImpact",
        }
    }

    /// `(fadeTime, fadeMul)` of the technique (`ShieldImpactPS( 2.0, 0.2 )`,
    /// `CybranShieldImpactPS( 6.0, 0.15, 4.5 )`).
    pub fn fade(self) -> (f32, f32) {
        match self {
            Self::None => (0.0, 1.0),
            Self::Section => (2.0, 0.2),
            Self::CybranSection => (6.0, 0.15),
        }
    }

    /// Seconds the section is visible: its alpha reaches zero at `fadeTime + 1 / fadeMul`
    /// ticks, well inside the 5 s the Lua keeps the entity.
    pub fn visible_secs(self) -> f32 {
        let (t, m) = self.fade();
        if self == Self::None { 0.0 } else { ((t + 1.0 / m) / TICKS_PER_SEC).min(IMPACT_ENTITY_SECS) }
    }
}

/// One shield a unit type can raise: `Defense.Shield` or a shield enhancement.
#[derive(Debug, Clone, PartialEq)]
pub struct ShieldVisual {
    /// `Defense.Shield` or `Enhancements.<name>`.
    pub source: String,
    pub look: ShieldLook,
    /// The FA mesh key names a technique this module does not know (gate row "unknown").
    pub unknown_mesh: Option<String>,
    pub impact: ImpactLook,
    pub impact_fx: String,
    /// `ShieldSize`: the bubble's diameter (FA default 10).
    pub size: f32,
    /// `ShieldVerticalOffset` (FA default −1 in `Unit:CreateShield`).
    pub v_offset: f32,
    /// `OwnerShieldMesh`: a `UnitShield` drawn on the owner's own mesh (no bubble).
    pub on_mesh: bool,
    /// `ShieldMaxHealth` in sim milli-units (matches `Unit::shield_max_hp`).
    pub max_hp: i64,
}

impl ShieldVisual {
    fn from_table(source: &str, s: &Value) -> Option<Self> {
        let max = s.get_f64("ShieldMaxHealth").unwrap_or(0.0);
        if max <= 0.0 {
            return None;
        }
        let mesh = s.get_str("Mesh").unwrap_or("");
        let look = ShieldLook::from_mesh(mesh);
        let on_mesh = s.get_str("OwnerShieldMesh").is_some_and(|m| !m.is_empty());
        Some(Self {
            source: source.to_string(),
            look: look.unwrap_or(ShieldLook::Procedural),
            unknown_mesh: (!mesh.is_empty() && look.is_none()).then(|| mesh.to_string()),
            impact: s.get_str("ImpactMesh").and_then(ImpactLook::from_mesh).unwrap_or(ImpactLook::None),
            impact_fx: s.get_str("ImpactEffects").unwrap_or("").to_string(),
            size: s.get_f64("ShieldSize").unwrap_or(10.0) as f32,
            v_offset: s.get_f64("ShieldVerticalOffset").unwrap_or(-1.0) as f32,
            on_mesh,
            max_hp: (max * crate::sim::SCALE as f64).round() as i64,
        })
    }

    /// FA draws something for this shield (content factions without a mesh key keep the
    /// procedural look).
    pub fn is_fa(&self) -> bool {
        self.look != ShieldLook::Procedural || self.on_mesh
    }

    /// Bubble `(centre, radius)` for an owner whose origin (FA bone −1) is `origin`.
    pub fn bubble(&self, origin: [f32; 3]) -> ([f32; 3], f32) {
        ([origin[0], origin[1] + self.v_offset, origin[2]], self.size * 0.5)
    }
}

/// Every shield `bp` can raise: `Defense.Shield` first, then each shield enhancement.
pub fn visuals_from_bp(bp: &Value) -> Vec<ShieldVisual> {
    let mut out = Vec::new();
    if let Some(v) =
        bp.get("Defense").and_then(|d| d.get("Shield")).and_then(|s| ShieldVisual::from_table("Defense.Shield", s))
    {
        out.push(v);
    }
    if let Some(e) = bp.get("Enhancements") {
        for (name, t) in e.keyed_tables() {
            if let Some(v) = ShieldVisual::from_table(&format!("Enhancements.{name}"), t) {
                out.push(v);
            }
        }
    }
    out
}

/// The visual of a live shield: the one whose `ShieldMaxHealth` the unit carries (each FA unit's
/// shields differ in health), else the blueprint's own.
pub fn pick(visuals: &[ShieldVisual], max_hp: i64) -> Option<&ShieldVisual> {
    visuals.iter().find(|v| v.max_hp == max_hp).or_else(|| visuals.first())
}

/// Shader clock phase of a bubble, from its unit id (FA's `material.x` counts from the shield
/// entity's creation; never the sim RNG).
pub fn clock_seed(unit_id: u32) -> f32 {
    let h = unit_id.wrapping_mul(0x9E37_79B9) ^ (unit_id >> 7);
    (h % 4096) as f32
}

/// `time - material.x` in ticks, wrapped so f32 keeps sub-tick precision.
pub fn material_ticks(t_secs: f32, seed: f32) -> f32 {
    (t_secs * TICKS_PER_SEC + seed).rem_euclid(65_536.0)
}

/// Whether FA draws the bubble mesh now: switched on, not in a recharge state, with health.
pub fn mesh_up(u: &crate::skirmish::Unit) -> bool {
    u.shield_on && u.shield_hp > 0 && u.shield_recharge_cd == 0 && u.shield_radius > 0
}

// -------------------------------------------------------------------------------------------
// Frame state: impact sections and this frame's instances.
// -------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Impact {
    owner: u32,
    born: f32,
    centre: [f32; 3],
    size: f32,
    dir: [f32; 3],
    look: ImpactLook,
}

/// Per-battlefield shield state kept by the renderer between frames.
#[derive(Debug, Default)]
pub struct FrameState {
    impacts: Vec<Impact>,
    /// Bubbles drawn alpha-blended (`ShieldUEF`, `ShieldAeon`, `ShieldCybran`).
    pub bubbles_alpha: Vec<GpuUnitInstance>,
    /// Bubbles drawn additively (`ShieldSeraphim`).
    pub bubbles_add: Vec<GpuUnitInstance>,
    /// `ShieldImpact` sections (additive).
    pub impacts_add: Vec<GpuUnitInstance>,
    /// `CybranShieldImpact` sections (alpha-blended).
    pub impacts_alpha: Vec<GpuUnitInstance>,
    /// Units whose personal shield is drawn on their own mesh this frame.
    pub phase_units: Vec<u32>,
    /// Sections spawned since the battlefield opened (stats / tests).
    pub spawned: u64,
}

impl FrameState {
    pub fn clear_frame(&mut self) {
        self.bubbles_alpha.clear();
        self.bubbles_add.clear();
        self.impacts_add.clear();
        self.impacts_alpha.clear();
        self.phase_units.clear();
    }

    pub fn live_impacts(&self) -> usize {
        self.impacts.len()
    }

    /// A hit on `owner`'s bubble `(centre, radius)` from `dir` (unit vector centre → hit).
    pub fn add_impact(&mut self, owner: u32, centre: [f32; 3], radius: f32, dir: [f32; 3], look: ImpactLook, t: f32) {
        if look == ImpactLook::None {
            return;
        }
        let mine = self.impacts.iter().filter(|i| i.owner == owner).count();
        if mine >= MAX_IMPACTS_PER_SHIELD
            && let Some(k) = self.impacts.iter().position(|i| i.owner == owner)
        {
            self.impacts.remove(k);
        }
        if self.impacts.len() >= MAX_IMPACTS {
            self.impacts.remove(0);
        }
        self.impacts.push(Impact { owner, born: t, centre, size: radius * 2.0, dir, look });
        self.spawned += 1;
    }

    /// Drops faded sections and builds this frame's section instances.
    pub fn build_impacts(&mut self, t: f32) {
        self.impacts.retain(|i| {
            let age = t - i.born;
            (0.0..i.look.visible_secs()).contains(&age) || age < 0.0
        });
        for i in &self.impacts {
            let age_ticks = ((t - i.born) * TICKS_PER_SEC).max(0.0);
            let cybran = matches!(i.look, ImpactLook::CybranSection);
            let inst = impact_instance(i.centre, i.size, i.dir, age_ticks, i.owner, cybran);
            match i.look {
                ImpactLook::Section => self.impacts_add.push(inst),
                ImpactLook::CybranSection => self.impacts_alpha.push(inst),
                ImpactLook::None => {}
            }
        }
    }

    /// Queues a bubble of `look` at `(centre, radius)`; `hp` = shield health fraction
    /// (`PARAM_FRACTIONHEALTH`), `mat` = `material.x` ticks.
    pub fn push_bubble(&mut self, look: ShieldLook, centre: [f32; 3], radius: f32, hp: f32, mat: f32) {
        for pass in 0..look.passes() {
            // FA's `Sphere01` has radius 0.5: draw scale `ShieldSize` = 2 r.
            let inst = GpuUnitInstance::from_pos_yaw_scale(
                centre,
                0.0,
                0.0,
                radius * 2.0,
                [1.0; 4],
                [hp, look as u8 as f32, pass as f32, mat],
            );
            if look.additive() { self.bubbles_add.push(inst) } else { self.bubbles_alpha.push(inst) }
        }
    }
}

/// Orthonormal basis with `+z` along `dir` (`OrientFromDir`).
pub fn basis_from_dir(dir: [f32; 3]) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let z = norm(dir);
    let up = if z[1].abs() > 0.95 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let x = norm(cross(up, z));
    let y = cross(z, x);
    (x, y, z)
}

fn impact_instance(
    centre: [f32; 3],
    size: f32,
    dir: [f32; 3],
    age_ticks: f32,
    owner: u32,
    cybran: bool,
) -> GpuUnitInstance {
    let (x, y, z) = basis_from_dir(dir);
    let look = if cybran { 1.0 } else { 0.0 };
    GpuUnitInstance::from_basis(centre, x, y, z, [size; 3], [1.0; 4], [age_ticks, look, 0.0, clock_seed(owner)])
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

// -------------------------------------------------------------------------------------------
// FA assets: textures and meshes from `effects.scd`.
// -------------------------------------------------------------------------------------------

/// Texture array layers (all 256 × 256; `PhaseShieldLookup` is box-filtered from 512).
pub const LAYER_PATHS: [&str; 14] = [
    "effects/entities/shield01/shield01_albedo.dds",
    "effects/entities/shield01/shield01_secondary.dds",
    "effects/entities/shield01/shield01_specular.dds",
    "effects/entities/aeonshield01/aeonshield01_albedo.dds",
    "effects/entities/aeonshield01/aeonshield01_normals.dds",
    "effects/entities/aeonshield01/aeonshield01_specular.dds",
    "effects/entities/cybranshield01/cybranshield01_albedo.dds",
    "effects/entities/cybranshield01/cybranshield01_specular.dds",
    "effects/entities/seraphimshield01/seraphimshield01_normals3.dds",
    "effects/entities/seraphimshield01/seraphimshield01_specular2.dds",
    "effects/entities/shieldsection01/shieldsection01_albedo.dds",
    "effects/entities/shieldsection01/shieldsection01_normals.dds",
    "effects/entities/shieldsection01/shieldsection01b_normals.dds",
    "effects/entities/phaseshield/phaseshieldlookup.dds",
];
pub const SPHERE_MESH: &str = "effects/entities/sphere01/sphere01_lod0.scm";
pub const SECTION_MESH: &str = "effects/entities/spheresection01/spheresection01_lod0.scm";
pub const TEX_SIZE: u32 = 256;

/// A mesh with FA's tangent frame (`GpuVertex.color.xyz` carries the tangent).
#[derive(Debug, Clone, Default)]
pub struct ShieldMesh {
    pub vertices: Vec<crate::scene::GpuVertex>,
    pub indices: Vec<u32>,
}

/// The FA shield art, loaded once per battlefield.
#[derive(Debug, Clone, Default)]
pub struct ShieldAssets {
    /// One mip chain per layer (level 0 = 256 × 256).
    pub layers: Vec<Vec<RgbaImage>>,
    pub sphere: ShieldMesh,
    pub section: ShieldMesh,
}

impl ShieldAssets {
    /// Every texture and both meshes, or `None` (no install, or something missing).
    pub fn load(game_dir: &Path) -> Option<Self> {
        let scd = crate::scd::gamedata_dir(game_dir).join("effects.scd");
        let lc = |p: &str| p.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase();
        let files: BTreeMap<String, Vec<u8>> = crate::scd::read_scd_matching(&scd, |n| {
            let n = lc(n);
            LAYER_PATHS.contains(&n.as_str()) || n == SPHERE_MESH || n == SECTION_MESH
        })
        .ok()?
        .into_iter()
        .map(|(k, b)| (lc(&k), b))
        .collect();
        let mut layers = Vec::with_capacity(LAYER_PATHS.len());
        for p in LAYER_PATHS {
            let img = crate::dds_decode::decode_dds_rgba8(files.get(p)?).ok()?;
            layers.push(mip_chain(fit_square(img, TEX_SIZE)));
        }
        let mesh = |p: &str| -> Option<ShieldMesh> {
            let scm = crate::scm::ScmMesh::parse(files.get(p)?).ok()?;
            if scm.vertices.is_empty() || scm.indices.is_empty() {
                return None;
            }
            Some(ShieldMesh {
                vertices: scm
                    .vertices
                    .iter()
                    .map(|v| crate::scene::GpuVertex {
                        position: v.position,
                        normal: norm(v.normal),
                        uv: v.uv0,
                        color: [v.tangent[0], v.tangent[1], v.tangent[2], 0.0],
                    })
                    .collect(),
                indices: scm.indices.iter().map(|&i| u32::from(i)).collect(),
            })
        };
        Some(Self { layers, sphere: mesh(SPHERE_MESH)?, section: mesh(SECTION_MESH)? })
    }
}

/// Box-filters (or repeats) `img` to `size` × `size`.
fn fit_square(img: RgbaImage, size: u32) -> RgbaImage {
    if img.width == size && img.height == size {
        return img;
    }
    let (w, h) = (img.width.max(1), img.height.max(1));
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            // Average the source texels this destination texel covers (at least one).
            let (x0, x1) = (x * w / size, ((x + 1) * w / size).max(x * w / size + 1));
            let (y0, y1) = (y * h / size, ((y + 1) * h / size).max(y * h / size + 1));
            let mut acc = [0u32; 4];
            let mut n = 0u32;
            for sy in y0..y1.min(h) {
                for sx in x0..x1.min(w) {
                    let i = ((sy * w + sx) * 4) as usize;
                    for c in 0..4 {
                        acc[c] += u32::from(img.pixels.get(i + c).copied().unwrap_or(0));
                    }
                    n += 1;
                }
            }
            let o = ((y * size + x) * 4) as usize;
            for c in 0..4 {
                out[o + c] = (acc[c] / n.max(1)) as u8;
            }
        }
    }
    RgbaImage { width: size, height: size, pixels: out }
}

fn mip_chain(base: RgbaImage) -> Vec<RgbaImage> {
    let mut out = vec![base];
    while let Some(last) = out.last()
        && last.width > 1
    {
        let s = last.width / 2;
        let next = fit_square(last.clone(), s);
        out.push(next);
    }
    out
}

// -------------------------------------------------------------------------------------------
// Shaders.
// -------------------------------------------------------------------------------------------

/// Bubbles and impact sections: FA's `ShieldUEF` / `ShieldAeon` / `ShieldCybran` /
/// `ShieldSeraphim` (medium fidelity) and `ShieldImpact` / `CybranShieldImpact`, ported from
/// `effects/mesh.fx`. FA computes in display (gamma) space; the result goes back to linear for
/// the HDR target. Textures are sampled as stored (no sRGB decode), like FA's D3D9 path.
pub const SHIELD_FA_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    shadow_view_proj: mat4x4<f32>,
    eye_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    ambient_color: vec4<f32>,
    fog_color: vec4<f32>,
    fog_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(1) @binding(0) var t_sh: texture_2d_array<f32>;
@group(1) @binding(1) var s_sh: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) row0: vec4<f32>,
    @location(5) row1: vec4<f32>,
    @location(6) row2: vec4<f32>,
    @location(7) team_color: vec4<f32>,
    @location(8) flags: vec4<f32>,
    @location(9) extra: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) flags: vec4<f32>,
};

fn world_of(in: VsIn, p: vec3<f32>) -> vec3<f32> {
    let q = vec4<f32>(p, 1.0);
    return vec3<f32>(dot(in.row0, q), dot(in.row1, q), dot(in.row2, q));
}

fn dir_of(in: VsIn, d: vec3<f32>) -> vec3<f32> {
    return normalize(vec3<f32>(dot(in.row0.xyz, d), dot(in.row1.xyz, d), dot(in.row2.xyz, d)));
}

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var p = in.position;
    // `ShieldPositionNormalOffsetVS( 0.01, … )`: the second Cybran pass sits 0.01 out.
    if (in.flags.y > 2.5 && in.flags.y < 3.5 && in.flags.z > 0.5) {
        let s = length(in.row0.xyz);
        p = p + in.normal * (0.01 / max(s, 1e-4));
    }
    let wp = world_of(in, p);
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(wp, 1.0);
    out.world_pos = wp;
    out.normal = dir_of(in, in.normal);
    out.tangent = dir_of(in, in.color.xyz + vec3<f32>(1e-5, 0.0, 0.0));
    out.uv = in.uv;
    out.flags = in.flags;
    return out;
}

fn tex(uv: vec2<f32>, layer: i32) -> vec4<f32> {
    return textureSample(t_sh, s_sh, uv, layer);
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

// `ComputeNormal`: DXT5 normal map (x in g, y in a), into the binormal / tangent / normal frame.
fn fa_normal(uv: vec2<f32>, layer: i32, bn: vec3<f32>, tn: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let s = tex(uv, layer);
    var m = vec3<f32>(s.g * 2.0 - 1.0, s.a * 2.0 - 1.0, 0.0);
    m.z = sqrt(max(1.0 - m.x * m.x - m.y * m.y, 0.0));
    return normalize(m.x * bn + m.y * tn + m.z * n);
}

// Stand-in for FA's environment cube (`environmentSampler`, not loaded here): sky from the
// map's fog colour towards a pale zenith.
fn environment(r: vec3<f32>) -> vec3<f32> {
    let k = clamp(r.y * 0.5 + 0.5, 0.0, 1.0);
    return mix(u.fog_color.rgb * 0.8, vec3<f32>(0.78, 0.82, 0.88), k);
}

const PI: f32 = 3.14;

// ShieldPS (UEF), `FourUVTexShiftScaleVS( 1, 3, 32, 6, 0,0, 0.0003,0.005, -0.001,-0.005, -0.0003,-0.0008 )`.
fn shield_uef(uv: vec2<f32>, t: f32, hp: f32, time: f32) -> vec4<f32> {
    let tc0 = vec4<f32>(uv * 1.0, uv * 3.0) + vec4<f32>(0.0, 0.0, 0.0003, 0.005) * t;
    let tc1 = vec4<f32>(uv * 32.0, uv * 6.0) + vec4<f32>(-0.001, -0.005, -0.0003, -0.0008) * t;
    let color_mask = tex(tc0.xy, 0);
    let albedo = tex(tc0.zw, 0);
    let ns = tex(tc1.xy, 1);
    var normal = vec3<f32>(ns.g * 2.0 - 1.0, ns.a * 2.0 - 1.0, ns.a * 2.0 - 1.0);
    normal.z = sqrt(max(1.0 - normal.x * normal.x - normal.y * normal.y, 0.0));
    let specular = tex(tc1.zw, 2).rgb;
    // mul( albedo.rgr, normal.rgb ): row vector times a 3-vector = dot product.
    let d = dot(albedo.rgr, normal);
    var color = vec4<f32>(vec3<f32>(d) + vec3<f32>(0.0, 0.0, 0.25), 1.0);
    let pulse = sin(fract(0.01 * time) * PI);
    if (specular.g <= albedo.r) {
        if (specular.b >= albedo.g) {
            color.a = select(mix(0.05, 0.0, pulse), 0.12, color.b >= normal.b);
        } else {
            color.a = select(mix(0.01, 0.1, pulse), 0.2, normal.b >= albedo.r);
        }
    } else {
        if (specular.r >= albedo.r) {
            color.a = select(0.1, 0.025, specular.b >= albedo.r);
        } else {
            color.a = select(mix(0.37, 0.46, pulse), 0.02, specular.g >= albedo.g);
        }
    }
    color = vec4<f32>(color.rgb + vec3<f32>(0.0, 0.0, 0.15), color.a);
    var mod1 = mix(vec4<f32>(0.5, 0.0, 0.0, 0.05), color, 0.5);
    mod1 = mix(color, mod1 + color, sin(fract(0.06 * time) * PI));
    color = mix(mod1, color, hp);
    color = color + vec4<f32>(color_mask.b * 0.95);
    color.a = color.a * color_mask.a;
    return color;
}

// ShieldCybranPS(0.17); P0 `FourUVTexShiftScaleVS( 1,1,2,1, -0.01,0, -0.002,0, 0,0.0012, 0.001,-0.0015 )`,
// P1 `ShieldPositionNormalOffsetVS( 0.01, 1,1,4,1, 0.01,0, -0.002,0, 0,0.0012, 0.001,-0.003 )`.
fn shield_cybran(uv: vec2<f32>, t: f32, hp: f32, pass_id: f32) -> vec4<f32> {
    var s = vec4<f32>(1.0, 1.0, 2.0, 1.0);
    var sh0 = vec4<f32>(-0.01, 0.0, -0.002, 0.0);
    var sh1 = vec4<f32>(0.0, 0.0012, 0.001, -0.0015);
    if (pass_id > 0.5) {
        s = vec4<f32>(1.0, 1.0, 4.0, 1.0);
        sh0 = vec4<f32>(0.01, 0.0, -0.002, 0.0);
        sh1 = vec4<f32>(0.0, 0.0012, 0.001, -0.003);
    }
    let tc0 = vec4<f32>(uv * s.x, uv * s.y) + sh0 * t;
    let tc1 = vec4<f32>(uv * s.z, uv * s.w) + sh1 * t;
    let albedo = tex(tc0.xy, 6);
    let albedo2 = tex(tc0.zw, 6);
    let specular = tex(tc1.xy, 7).rgb;
    let specular2 = tex(tc1.zw, 7).rgb;
    let color2 = vec3<f32>(albedo2.b * specular2.g * 3.0);
    let color3 = vec3<f32>(specular2.g * albedo.a);
    let color4 = vec3<f32>(((albedo2.g - specular2.b) * specular.b) * albedo.a);
    var fc = vec3<f32>(0.05, 0.0, 0.3) + color4 - color2 * color3;
    var mod1 = mix(vec3<f32>(0.2, 0.0, 0.0), fc, 0.5);
    mod1 = mix(fc, (mod1 - fc) + (color4 + mod1), sin(fract(0.06 * t) * PI));
    fc = mix(mod1, fc, hp);
    fc = fc + vec3<f32>((albedo.r + albedo2.r) * 0.1);
    fc = fc - vec3<f32>(1.0 - albedo.a);
    let clradd = fc.r + fc.g + fc.b;
    if (clradd < 0.1) {
        fc = vec3<f32>(0.15, 0.15, 0.3);
    } else if (clradd < 0.2) {
        fc = vec3<f32>(specular.b);
    }
    fc = fc + (albedo.r + albedo2.r) * vec3<f32>(0.0, 0.0, 0.3);
    let alpha = 0.17 + (albedo.r + albedo2.r) * 0.2;
    return vec4<f32>(fc, alpha);
}

// ShieldAeonPS, `ShieldNormalVS( 1,12,8,3, 0,0, 0,0.032, 0.012,-0.032, 0,0.0012 )`.
fn shield_aeon(in: VsOut, t: f32, hp: f32, time: f32) -> vec4<f32> {
    let uv = in.uv;
    let tc0 = vec4<f32>(uv * 1.0, uv * 12.0) + vec4<f32>(0.0, 0.0, 0.0, 0.032) * t;
    let tc1 = vec4<f32>(uv * 8.0, uv * 3.0) + vec4<f32>(0.012, -0.032, 0.0, 0.0012) * t;
    let n0 = normalize(in.normal);
    let tn = normalize(in.tangent - n0 * dot(in.tangent, n0));
    let bn = cross(n0, tn);
    let albedo = tex(tc0.xy, 3);
    let specular = tex(tc0.zw, 5).rgb;
    let specular2 = tex(tc1.xy, 5).rgb;
    let normal = fa_normal(tc1.zw * 4.0, 4, bn, tn, n0);
    let view = normalize(in.world_pos - u.eye_pos.xyz);
    let phong = clamp(dot(reflect(-view, normal), view), 0.0, 1.0) * 0.6;
    let env = environment(reflect(-view, normal));
    let band = albedo.b * 0.5;
    let c1 = vec3<f32>(phong) + env - albedo.ggg;
    let c2 = specular.rrr * mix(0.6, 1.3, sin(fract(0.015 * time) * PI));
    let c3 = specular2.rrr * mix(2.0, 2.2, sin(fract(0.0045 * time) * PI));
    var fc = (c1 * c2) * c3;
    let c4 = (fc * normal) * 0.65 + fc;
    fc = c4 * env * albedo.a;
    let mod1 = mix(vec3<f32>(0.7, 0.3, 0.3), fc, 0.9);
    let alpha = 0.707 * ((env.r + env.g + env.b) * 0.25) + band;
    return vec4<f32>(mix(mod1, fc, hp), alpha);
}

// ShieldSeraphimPS, `ShieldNormalVS(5,1,1,11, -0.00153,-0.0159, 0,0, 0.003,-0.0045, -0.005,-0.045 )`.
fn shield_seraphim(in: VsOut, t: f32) -> vec4<f32> {
    let uv = in.uv;
    let tc0 = vec4<f32>(uv * 5.0, uv * 1.0) + vec4<f32>(-0.00153, -0.0159, 0.0, 0.0) * t;
    let tc1 = vec4<f32>(uv * 1.0, uv * 11.0) + vec4<f32>(0.003, -0.0045, -0.005, -0.045) * t;
    let n0 = normalize(in.normal);
    let tn = normalize(in.tangent - n0 * dot(in.tangent, n0));
    let bn = cross(n0, tn);
    let normal_pixel = tex(tc1.zw, 8);
    let normal = fa_normal(tc1.zw, 8, bn, tn, n0);
    let uvaddress = tex(tc1.xy, 8);
    let specular = tex(tc0.xy + uvaddress.rb * 0.1, 9);
    var m = abs(normal_pixel.g - 0.5);
    let max_brightness = 0.453;
    let dp = abs(cos(normal.y));
    let channel = max_brightness - clamp(1.0 - dp, 0.0, max_brightness);
    let tt = abs(n0.y);
    let cutoff = 0.753;
    let view = normalize(in.world_pos - u.eye_pos.xyz);
    let dp2 = abs(dot(view, normal));
    if (tt < cutoff) {
        m = 1.0;
    } else {
        m = 1.0 - 0.7 * (tt - cutoff) / (1.0 - cutoff);
    }
    let alpha = m * (dp2 * 0.3 + channel) * 1.75;
    let k = dp * dp;
    return vec4<f32>(0.425 * k * specular.r, 0.76274 * k * specular.g, 1.0 * k * specular.b, alpha);
}

@fragment
fn fs_bubble(in: VsOut) -> @location(0) vec4<f32> {
    let look = i32(in.flags.y + 0.5);
    let hp = clamp(in.flags.x, 0.0, 1.0);
    let t = in.flags.w;
    // FA's `time` (ticks) for the global pulses.
    let time = u.eye_pos.w * 10.0;
    // `Rasterizer_Cull_CW` (Aeon, Cybran, Seraphim): the outer surface only.
    let outward = dot(in.normal, u.eye_pos.xyz - in.world_pos) >= 0.0;
    var c = vec4<f32>(0.0);
    if (look == 1) {
        c = shield_uef(in.uv, t, hp, time);
    } else if (look == 2) {
        if (!outward) { discard; }
        c = shield_aeon(in, t, hp, time);
    } else if (look == 3) {
        if (!outward) { discard; }
        c = shield_cybran(in.uv, t, hp, in.flags.z);
    } else {
        if (!outward) { discard; }
        c = shield_seraphim(in, t);
    }
    return vec4<f32>(to_linear(c.rgb), clamp(c.a, 0.0, 1.0));
}

// `ShieldImpactVS( -0.003, -0.1, -0.085, -0.15, 0.25, 0, 0, 0.0, 2.0 )` + `ShieldImpactPS( 2.0, 0.2 )`;
// `ShieldImpactVS( 0, 0, 0, 0, 1, -0.003, -0.06, -0.01, 1 )` + `CybranShieldImpactPS( 6.0, 0.15, 4.5 )`.
// flags.x = ticks since the hit, flags.w = the entity's `material.x` seed.
// One scrolled UV set at a time (`which` 0 = albedo, 1 = normal, 2 = mask): returning
// `array<vec2<f32>, 3>` miscompiles in naga's HLSL backend (FXC X3017 on DX12), so the
// three sets are computed by separate calls instead.
fn impact_uv(uv: vec2<f32>, m: f32, x0: f32, yb: f32, ye: f32, y0: f32, s1: f32, x1: f32, y1: f32, x2: f32, fade: f32, which: u32) -> vec2<f32> {
    if (which == 0u) {
        var a = uv;
        a.x = a.x + x0 * m;
        a.y = a.y + y0 + mix(yb, ye, m / fade) * m;
        return a;
    } else if (which == 1u) {
        var b = uv * s1;
        b.x = b.x + x1 * m;
        b.y = b.y + y1 * m;
        return b;
    } else {
        var c = uv;
        c.x = c.x + fract(x2 * m);
        return c;
    }
}

@fragment
fn fs_impact(in: VsOut) -> @location(0) vec4<f32> {
    let m = in.flags.x;
    let cybran = in.flags.y > 0.5;
    if (!cybran) {
        let tc0 = impact_uv(in.uv, m, -0.003, -0.1, -0.085, -0.15, 0.25, 0.0, 0.0, 0.0, 2.0, 0u);
        let tc1 = impact_uv(in.uv, m, -0.003, -0.1, -0.085, -0.15, 0.25, 0.0, 0.0, 0.0, 2.0, 1u);
        let tc2 = impact_uv(in.uv, m, -0.003, -0.1, -0.085, -0.15, 0.25, 0.0, 0.0, 0.0, 2.0, 2u);
        let fade = clamp(1.0 - (m - 2.0) * 0.2, 0.0, 1.0);
        let albedo = tex(tc0, 10);
        let normal = tex(tc1, 11);
        let mask = tex(tc2, 11).a;
        let color = vec3<f32>(0.0, 0.0, 0.5) + vec3<f32>(normal.r);
        let alpha = mask * albedo.g * (normal.r + normal.g) * fade;
        return vec4<f32>(to_linear(color), clamp(alpha, 0.0, 1.0));
    }
    let tc0 = impact_uv(in.uv, m, 0.0, 0.0, 0.0, 0.0, 1.0, -0.003, -0.06, -0.01, 1.0, 0u);
    let tc1 = impact_uv(in.uv, m, 0.0, 0.0, 0.0, 0.0, 1.0, -0.003, -0.06, -0.01, 1.0, 1u);
    let tc2 = impact_uv(in.uv, m, 0.0, 0.0, 0.0, 0.0, 1.0, -0.003, -0.06, -0.01, 1.0, 2u);
    let fade = clamp(1.0 - (m - 6.0) * 0.15, 0.0, 1.0);
    let c0 = tex(tc0, 12);
    let c1 = tex(tc1, 12);
    let c2 = tex(tc2, 12);
    let color = c1.rrr + vec3<f32>(c0.g);
    let alpha = c1.b * c2.r * 4.5 * fade * c0.a;
    return vec4<f32>(to_linear(color), clamp(alpha, 0.0, 1.0));
}
"#;

/// FA's `PhaseShield` / `SeraphimPersonalShield` second pass: the owner's own (skinned) mesh,
/// pushed `0.05` out along its normals (`PositionNormalOffsetVS(0.05)`), drawn with
/// `PhaseShieldPS` over `PhaseShieldLookup`. Bind groups 0–2 are the unit pass's.
pub const PHASE_SHELL_WGSL: &str = r#"
struct Uniforms {
    view_proj: mat4x4<f32>,
    shadow_view_proj: mat4x4<f32>,
    eye_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    ambient_color: vec4<f32>,
    fog_color: vec4<f32>,
    fog_params: vec4<f32>,
    shadow_params: vec4<f32>,
    unit_light: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(2) @binding(0) var<storage, read> bone_mats: array<mat4x4<f32>>;
@group(3) @binding(0) var t_sh: texture_2d_array<f32>;
@group(3) @binding(1) var s_sh: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) row0: vec4<f32>,
    @location(5) row1: vec4<f32>,
    @location(6) row2: vec4<f32>,
    @location(7) team_color: vec4<f32>,
    @location(8) flags: vec4<f32>,
    @location(9) extra: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_phase(in: VsIn) -> VsOut {
    var lpos = in.position;
    var lnrm = in.normal;
    if (in.extra.x >= 0.5) {
        let base_i = u32(in.extra.x - 0.75);
        let bone_off = u32(max(in.color.w, 0.0) + 0.5);
        let bm = bone_mats[base_i + bone_off];
        lpos = (bm * vec4<f32>(in.position, 1.0)).xyz;
        lnrm = (bm * vec4<f32>(in.normal, 0.0)).xyz;
    }
    let s = max(length(vec3<f32>(in.row0.x, in.row1.x, in.row2.x)), 1e-4);
    let ln = lnrm / max(length(lnrm), 1e-5);
    lpos = lpos + ln * (0.05 / s);
    let p = vec4<f32>(lpos, 1.0);
    let wp = vec3<f32>(dot(in.row0, p), dot(in.row1, p), dot(in.row2, p));
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(wp, 1.0);
    out.uv = in.uv;
    return out;
}

@fragment
fn fs_phase(in: VsOut) -> @location(0) vec4<f32> {
    let m = u.eye_pos.w * 10.0;
    var tc1 = in.uv * 0.5;
    tc1.x = tc1.x + 0.005 * m;
    tc1.y = tc1.y + 0.02 * m;
    let lookup = textureSample(t_sh, s_sh, tc1, 13);
    var tc2 = in.uv * 4.0;
    tc2.y = tc2.y + 0.008 * m;
    tc2.x = tc2.x - 0.008 * m;
    let lookup2 = textureSample(t_sh, s_sh, tc2, 13);
    var tc3 = in.uv * 0.01;
    tc3.x = tc3.x - 0.0018 * m;
    let lookup3 = textureSample(t_sh, s_sh, tc3, 13);
    let electricity = lookup.r * lookup2.b;
    let base = vec4<f32>(0.5, 0.5, 1.0, 1.0);
    let glow = vec4<f32>(lookup3.ggg, min(lookup3.g, 0.65) + electricity);
    let c = (base + vec4<f32>(electricity)) * glow;
    return vec4<f32>(pow(max(c.rgb, vec3<f32>(0.0)), vec3<f32>(2.2)), clamp(c.a, 0.0, 1.0));
}
"#;

// -------------------------------------------------------------------------------------------
// GPU side.
// -------------------------------------------------------------------------------------------

type MeshBufs = (wgpu::Buffer, wgpu::Buffer, u32);

/// Pipelines, the FA texture array and this frame's instance buffers.
pub(crate) struct ShieldGpu {
    tex_bgl: wgpu::BindGroupLayout,
    tex_bg: Option<wgpu::BindGroup>,
    bubble_pl: wgpu::PipelineLayout,
    phase_pl: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    phase_module: wgpu::ShaderModule,
    pipes: Option<Pipes>,
    sample_count: u32,
    sphere: Option<MeshBufs>,
    section: Option<MeshBufs>,
    /// bubbles alpha, bubbles additive, impacts additive, impacts alpha.
    inst: [Option<(wgpu::Buffer, u32)>; 4],
}

struct Pipes {
    bubble_alpha: wgpu::RenderPipeline,
    bubble_add: wgpu::RenderPipeline,
    impact_add: wgpu::RenderPipeline,
    impact_alpha: wgpu::RenderPipeline,
    phase: wgpu::RenderPipeline,
}

/// `SrcAlpha, InvSrcAlpha` on colour; the destination alpha (the water pass's mask) is kept.
const BLEND_ALPHA: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};
/// `SrcAlpha, One`.
const BLEND_ADD: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::One,
        operation: wgpu::BlendOperation::Add,
    },
};

impl ShieldGpu {
    /// `unit_bgls` = the unit pass's groups 0–2 (material, shadow, bones).
    pub(crate) fn new(
        device: &wgpu::Device,
        uniform_bgl: &wgpu::BindGroupLayout,
        unit_bgls: [&wgpu::BindGroupLayout; 3],
    ) -> Self {
        let tex_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shield_fx_tex_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let bubble_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shield_fx_pl"),
            bind_group_layouts: &[uniform_bgl, &tex_bgl],
            push_constant_ranges: &[],
        });
        let phase_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shield_fx_phase_pl"),
            bind_group_layouts: &[unit_bgls[0], unit_bgls[1], unit_bgls[2], &tex_bgl],
            push_constant_ranges: &[],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shield_fx_shader"),
            source: wgpu::ShaderSource::Wgsl(SHIELD_FA_WGSL.into()),
        });
        let phase_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shield_fx_phase_shader"),
            source: wgpu::ShaderSource::Wgsl(PHASE_SHELL_WGSL.into()),
        });
        Self {
            tex_bgl,
            tex_bg: None,
            bubble_pl,
            phase_pl,
            module,
            phase_module,
            pipes: None,
            sample_count: 0,
            sphere: None,
            section: None,
            inst: [None, None, None, None],
        }
    }

    /// The FA art is on the GPU (else FA bubbles fall back to the procedural look).
    pub(crate) fn has_assets(&self) -> bool {
        self.tex_bg.is_some() && self.sphere.is_some() && self.section.is_some()
    }

    pub(crate) fn upload_assets(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, a: &ShieldAssets) {
        use wgpu::util::DeviceExt;
        let mips = a.layers.first().map_or(1, Vec::len) as u32;
        let n = a.layers.len().max(1) as u32;
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shield_fx_tex"),
            size: wgpu::Extent3d { width: TEX_SIZE, height: TEX_SIZE, depth_or_array_layers: n },
            mip_level_count: mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (layer, chain) in a.layers.iter().enumerate() {
            for (level, img) in chain.iter().enumerate().take(mips as usize) {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &tex,
                        mip_level: level as u32,
                        origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &img.pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(img.width * 4),
                        rows_per_image: Some(img.height),
                    },
                    wgpu::Extent3d { width: img.width, height: img.height, depth_or_array_layers: 1 },
                );
            }
        }
        let view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shield_fx_sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        self.tex_bg = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shield_fx_tex_bg"),
            layout: &self.tex_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        }));
        let mesh = |m: &ShieldMesh, label: &str| -> MeshBufs {
            let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(&m.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(label),
                contents: bytemuck::cast_slice(&m.indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            (vb, ib, m.indices.len() as u32)
        };
        self.sphere = Some(mesh(&a.sphere, "shield_fx_sphere"));
        self.section = Some(mesh(&a.section, "shield_fx_section"));
    }

    /// (Re)builds the pipelines for `sample_count` (the scene's MSAA).
    pub(crate) fn ensure_pipelines(&mut self, device: &wgpu::Device, sample_count: u32) {
        if self.pipes.is_some() && self.sample_count == sample_count {
            return;
        }
        let msaa = wgpu::MultisampleState { count: sample_count, mask: !0, alpha_to_coverage_enabled: false };
        let depth = wgpu::DepthStencilState {
            format: crate::viewer::DEPTH_FORMAT,
            depth_write_enabled: false,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        };
        let make = |label: &str,
                    layout: &wgpu::PipelineLayout,
                    module: &wgpu::ShaderModule,
                    vs: &str,
                    fs: &str,
                    blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs),
                    buffers: &[crate::viewer::gpu_vertex_layout(), crate::viewer::gpu_instance_layout()],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: crate::viewer::HDR_FORMAT,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(depth.clone()),
                multisample: msaa,
                multiview: None,
                cache: None,
            })
        };
        self.pipes = Some(Pipes {
            bubble_alpha: make(
                "shield_fx_bubble_alpha",
                &self.bubble_pl,
                &self.module,
                "vs_main",
                "fs_bubble",
                BLEND_ALPHA,
            ),
            bubble_add: make("shield_fx_bubble_add", &self.bubble_pl, &self.module, "vs_main", "fs_bubble", BLEND_ADD),
            impact_add: make("shield_fx_impact_add", &self.bubble_pl, &self.module, "vs_main", "fs_impact", BLEND_ADD),
            impact_alpha: make(
                "shield_fx_impact_alpha",
                &self.bubble_pl,
                &self.module,
                "vs_main",
                "fs_impact",
                BLEND_ALPHA,
            ),
            phase: make("shield_fx_phase", &self.phase_pl, &self.phase_module, "vs_phase", "fs_phase", BLEND_ALPHA),
        });
        self.sample_count = sample_count;
    }

    /// This frame's bubble and section instances.
    pub(crate) fn set_instances(&mut self, device: &wgpu::Device, f: &FrameState) {
        use wgpu::util::DeviceExt;
        let lists: [&[GpuUnitInstance]; 4] = [&f.bubbles_alpha, &f.bubbles_add, &f.impacts_add, &f.impacts_alpha];
        for (slot, list) in self.inst.iter_mut().zip(lists) {
            *slot = (!list.is_empty()).then(|| {
                let b = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("shield_fx_inst"),
                    contents: bytemuck::cast_slice(list),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (b, list.len() as u32)
            });
        }
    }

    /// Bubbles then impact sections (after the procedural domes).
    pub(crate) fn draw<'a>(
        &'a self,
        rpass: &mut wgpu::RenderPass<'a>,
        uniform_bg: &'a wgpu::BindGroup,
        stats: &mut dyn FnMut(u32, u32),
    ) {
        let (Some(p), Some(bg)) = (&self.pipes, &self.tex_bg) else { return };
        let order: [(usize, &wgpu::RenderPipeline, &Option<MeshBufs>); 4] = [
            (0, &p.bubble_alpha, &self.sphere),
            (1, &p.bubble_add, &self.sphere),
            (3, &p.impact_alpha, &self.section),
            (2, &p.impact_add, &self.section),
        ];
        for (slot, pipe, mesh) in order {
            let (Some((ib_inst, n)), Some((vb, ib, idx))) = (&self.inst[slot], mesh) else { continue };
            rpass.set_pipeline(pipe);
            rpass.set_bind_group(0, uniform_bg, &[]);
            rpass.set_bind_group(1, bg, &[]);
            rpass.set_vertex_buffer(0, vb.slice(..));
            rpass.set_vertex_buffer(1, ib_inst.slice(..));
            rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            stats(*idx, *n);
            rpass.draw_indexed(0..*idx, 0, 0..*n);
        }
    }

    /// The phase-shell pipeline and texture bind group (group 3), when ready.
    pub(crate) fn phase(&self) -> Option<(&wgpu::RenderPipeline, &wgpu::BindGroup)> {
        Some((&self.pipes.as_ref()?.phase, self.tex_bg.as_ref()?))
    }
}

// -------------------------------------------------------------------------------------------
// Parity gate: `farust shield-fx parity [GAME_DIR] [--check]`.
// -------------------------------------------------------------------------------------------

/// One gate row: a shield of one FA unit against what farust draws for it.
#[derive(Debug, Clone)]
pub struct Row {
    pub unit: String,
    pub v: ShieldVisual,
    /// The pre-Phase-220 drawing of this shield (one line).
    pub before: String,
    /// What is drawn now (one line).
    pub now: String,
    /// `None` = right; otherwise what is wrong.
    pub verdict: Option<String>,
}

/// Faction of an FA unit id (second letter), for the table.
pub fn fa_faction(unit: &str) -> &'static str {
    match unit.as_bytes().get(1).map(u8::to_ascii_uppercase) {
        Some(b'E') => "UEF",
        Some(b'A') => "Aeon",
        Some(b'R') => "Cybran",
        Some(b'S') => "Seraphim",
        _ => "?",
    }
}

/// What the pre-Phase-220 renderer drew (`render_prep` shield code at the branch base).
pub fn before_of(v: &ShieldVisual, personal_bp: bool) -> String {
    // The sim's radius: blueprint shields at least 3 m; enhancement shields at least 1.5 m, the
    // personal ones (no or a small `ShieldSize`) 1.5 m.
    let r = if v.source == "Defense.Shield" {
        (v.size * 0.5).max(3.0)
    } else if v.on_mesh {
        1.5
    } else {
        (v.size * 0.5).max(1.5)
    };
    let shape = if personal_bp && v.source == "Defense.Shield" {
        format!("bubble r>={r:.1} m around the unit")
    } else {
        format!("bubble r {r:.1} m centred on the ground")
    };
    format!("{shape}, army-tinted Fresnel, one ripple 0.7 s, drawn while drain-recharging")
}

/// What is drawn now for `v` (the renderer's own functions).
pub fn now_of(v: &ShieldVisual) -> String {
    if v.on_mesh {
        return format!(
            "PhaseShield shell on the unit's mesh (+{PHASE_NORMAL_OFFSET} m), no bubble, impact emitters {PERSONAL_IMPACT_SECS} s"
        );
    }
    let (c, r) = v.bubble([0.0; 3]);
    format!(
        "{} bubble r {:.2} m, centre {:+.1} m, {} section {:.2} s, hidden while recharging",
        v.look.name(),
        r,
        c[1],
        v.impact.name(),
        v.impact.visible_secs()
    )
}

/// Judges one shield of FA unit `unit` (raw blueprint table `t`) against [`now_of`].
pub fn verdict(t: &Value, v: &ShieldVisual) -> Option<String> {
    let mesh = t.get_str("Mesh").unwrap_or("");
    let owner = t.get_str("OwnerShieldMesh").unwrap_or("");
    if !owner.is_empty() {
        return (!v.on_mesh).then(|| "OwnerShieldMesh not drawn on the unit".to_string());
    }
    if let Some(m) = &v.unknown_mesh {
        return Some(format!("unknown shield mesh {m}"));
    }
    if mesh.is_empty() {
        return Some("FA shield without Mesh or OwnerShieldMesh".into());
    }
    let want_r = t.get_f64("ShieldSize").unwrap_or(10.0) as f32 * 0.5;
    let want_off = t.get_f64("ShieldVerticalOffset").unwrap_or(-1.0) as f32;
    let (c, r) = v.bubble([0.0; 3]);
    if (r - want_r).abs() > 1e-3 || (c[1] - want_off).abs() > 1e-3 {
        return Some(format!("bubble r {r} centre {} (FA r {want_r} centre {want_off})", c[1]));
    }
    let want_impact = t.get_str("ImpactMesh").and_then(ImpactLook::from_mesh).unwrap_or(ImpactLook::None);
    if v.impact != want_impact {
        return Some(format!("impact {} (FA {})", v.impact.name(), want_impact.name()));
    }
    if want_impact != ImpactLook::None && !(0.5..=IMPACT_ENTITY_SECS).contains(&v.impact.visible_secs()) {
        return Some("impact lifetime".into());
    }
    None
}

/// The gate rows for every FA unit that can raise a shield.
pub fn parity(game_dir: &Path) -> Result<Vec<Row>, String> {
    let units_scd = crate::scd::gamedata_dir(game_dir).join("units.scd");
    let raw = crate::scd::read_scd_matching(&units_scd, |n| n.to_ascii_lowercase().ends_with("_unit.bp"))
        .map_err(|e| format!("{}: {e}", units_scd.display()))?;
    let mut rows = Vec::new();
    for (path, bytes) in raw {
        let text = String::from_utf8_lossy(&bytes);
        if !text.contains("ShieldMaxHealth") {
            continue;
        }
        let unit = crate::blueprint::unit_id_from_path(&path).to_ascii_uppercase();
        let Ok(bp) = crate::blueprint::parse_blueprint(&text) else { continue };
        let personal_bp =
            bp.get("Defense").and_then(|d| d.get("Shield")).and_then(|s| s.get_bool("PersonalShield")).unwrap_or(false);
        for v in visuals_from_bp(&bp) {
            let table = if v.source == "Defense.Shield" {
                bp.get("Defense").and_then(|d| d.get("Shield"))
            } else {
                bp.get("Enhancements").and_then(|e| e.get(v.source.trim_start_matches("Enhancements.")))
            };
            let Some(table) = table else { continue };
            rows.push(Row {
                unit: unit.clone(),
                before: before_of(&v, personal_bp),
                now: now_of(&v),
                verdict: verdict(table, &v),
                v,
            });
        }
    }
    rows.sort_by(|a, b| (fa_faction(&a.unit), &a.unit, &a.v.source).cmp(&(fa_faction(&b.unit), &b.unit, &b.v.source)));
    Ok(rows)
}

pub fn format_rows(rows: &[Row]) -> String {
    let mut s = String::from(
        "faction | unit | shield | FA (Size / offset / mesh / impact / owner mesh) | before | now | verdict\n",
    );
    for r in rows {
        let v = &r.v;
        s.push_str(&format!(
            "{} | {} | {} | {} / {} / {} / {} / {} | {} | {} | {}\n",
            fa_faction(&r.unit),
            r.unit,
            v.source,
            v.size,
            v.v_offset,
            v.look.name(),
            v.impact.name(),
            if v.on_mesh { "yes" } else { "no" },
            r.before,
            r.now,
            r.verdict.as_deref().unwrap_or("right"),
        ));
    }
    let wrong = rows.iter().filter(|r| r.verdict.is_some()).count();
    s.push_str(&format!("rows {} right {} wrong {wrong}\n", rows.len(), rows.len() - wrong));
    s
}

pub fn cmd(args: &[String]) -> Result<(), String> {
    let sub = args.get(2).map(String::as_str).unwrap_or("");
    let rest: Vec<String> = args.iter().skip(3).cloned().collect();
    let flag = |k: &str| rest.iter().position(|a| a == k).and_then(|i| rest.get(i + 1)).cloned();
    let game_dir = rest
        .iter()
        .enumerate()
        .find(|(i, a)| !a.starts_with("--") && (*i == 0 || !rest[i - 1].starts_with("--")))
        .map(|(_, a)| std::path::PathBuf::from(a))
        .unwrap_or_else(crate::scd::default_game_dir);
    match sub {
        "parity" => {
            let rows = parity(&game_dir)?;
            print!("{}", format_rows(&rows));
            let wrong = rows.iter().filter(|r| r.verdict.is_some()).count();
            if rest.iter().any(|a| a == "--check") && (wrong > 0 || rows.is_empty()) {
                return Err(format!("shield-fx parity: {wrong} wrong of {} rows", rows.len()));
            }
            Ok(())
        }
        "snapshot" => crate::shield_fx_bench::snapshot_cmd(&game_dir, &flag),
        "bench" => crate::shield_fx_bench::bench_cmd(&game_dir, &flag, rest.iter().any(|a| a == "--quick")),
        _ => Err("usage: farust shield-fx parity [GAME_DIR] [--check] | snapshot [GAME_DIR] [--out DIR] \
                  [--size WxH] | bench [GAME_DIR] [--frames N] [--size WxH]"
            .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bp(text: &str) -> Value {
        crate::blueprint::parse_blueprint(text).unwrap()
    }

    #[test]
    fn shield_shaders_parse_and_validate() {
        for (name, src) in [("bubble", SHIELD_FA_WGSL), ("phase", PHASE_SHELL_WGSL)] {
            let module =
                wgpu::naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(src)));
            wgpu::naga::valid::Validator::new(
                wgpu::naga::valid::ValidationFlags::all(),
                wgpu::naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    #[test]
    fn visuals_read_mesh_offset_impact_and_owner_mesh() {
        let b = bp(r#"UnitBlueprint {
            Defense = { Shield = {
                ImpactEffects = 'CybranShieldHit01',
                ImpactMesh = '/effects/entities/ShieldSection01/ShieldSection01b_mesh',
                Mesh = '/effects/entities/CybranShield01/CybranShield01_mesh',
                ShieldMaxHealth = 4000, ShieldSize = 18, ShieldVerticalOffset = -3,
            } },
            Enhancements = {
                Shield = { OwnerShieldMesh = '/units/x/x_phaseshield_mesh', PersonalShield = true,
                           ShieldMaxHealth = 24000, ShieldSize = 3 },
                Other = { BuildTime = 5 },
            },
        }"#);
        let v = visuals_from_bp(&b);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].look, ShieldLook::Cybran);
        assert_eq!(v[0].impact, ImpactLook::CybranSection);
        assert_eq!(v[0].bubble([1.0, 10.0, 2.0]), ([1.0, 7.0, 2.0], 9.0));
        assert!(!v[0].on_mesh && v[0].is_fa());
        assert_eq!(v[1].source, "Enhancements.Shield");
        assert!(v[1].on_mesh && v[1].is_fa());
        assert_eq!(pick(&v, 24_000 * crate::sim::SCALE).unwrap().source, "Enhancements.Shield");
        assert_eq!(pick(&v, 1).unwrap().source, "Defense.Shield");
        // Content shields (no mesh key) keep the procedural look.
        let c =
            visuals_from_bp(&bp("UnitBlueprint { Defense = { Shield = { ShieldMaxHealth = 9, ShieldSize = 22 } } }"));
        assert_eq!(c[0].look, ShieldLook::Procedural);
        assert!(!c[0].is_fa() && c[0].unknown_mesh.is_none());
    }

    #[test]
    fn impact_sections_fade_on_fa_ticks_and_respect_the_budget() {
        assert!((ImpactLook::Section.visible_secs() - 0.7).abs() < 1e-5);
        assert!((ImpactLook::CybranSection.visible_secs() - (6.0 + 1.0 / 0.15) / 10.0).abs() < 1e-5);
        let mut f = FrameState::default();
        for k in 0..20 {
            f.add_impact(7, [0.0; 3], 10.0, [1.0, 0.0, 0.0], ImpactLook::Section, k as f32 * 0.01);
        }
        assert_eq!(f.live_impacts(), MAX_IMPACTS_PER_SHIELD);
        f.add_impact(8, [0.0; 3], 10.0, [0.0, 1.0, 0.0], ImpactLook::CybranSection, 0.2);
        f.build_impacts(0.3);
        assert_eq!(f.impacts_add.len(), MAX_IMPACTS_PER_SHIELD);
        assert_eq!(f.impacts_alpha.len(), 1);
        // The section faces the hit: its +z column is the hit direction, scaled to `ShieldSize`.
        let i = f.impacts_alpha[0];
        assert!((i.row1[2] - 20.0).abs() < 1e-4 && i.row0[2].abs() < 1e-4);
        f.clear_frame();
        f.build_impacts(0.95);
        assert!(f.impacts_add.is_empty(), "ShieldImpact is gone after 0.7 s");
        assert_eq!(f.impacts_alpha.len(), 1, "CybranShieldImpact lasts 1.27 s");
        for k in 0..400u32 {
            f.add_impact(100 + k, [0.0; 3], 1.0, [1.0, 0.0, 0.0], ImpactLook::Section, 1.0);
        }
        assert_eq!(f.live_impacts(), MAX_IMPACTS);
        f.add_impact(1, [0.0; 3], 1.0, [1.0, 0.0, 0.0], ImpactLook::None, 1.0);
        assert_eq!(f.live_impacts(), MAX_IMPACTS);
    }

    #[test]
    fn bubbles_sort_by_blend_and_cybran_draws_two_passes() {
        let mut f = FrameState::default();
        f.push_bubble(ShieldLook::Uef, [0.0; 3], 13.0, 1.0, 5.0);
        f.push_bubble(ShieldLook::Cybran, [0.0; 3], 9.0, 0.5, 5.0);
        f.push_bubble(ShieldLook::Seraphim, [0.0; 3], 14.0, 1.0, 5.0);
        assert_eq!(f.bubbles_alpha.len(), 3);
        assert_eq!(f.bubbles_add.len(), 1);
        // Sphere01 has radius 0.5: the draw scale is the diameter.
        assert!((f.bubbles_alpha[0].row0[0] - 26.0).abs() < 1e-5);
        assert_eq!(f.bubbles_alpha[2].flags, [0.5, 3.0, 1.0, 5.0]);
    }

    #[test]
    fn clock_seed_is_stable_and_spread() {
        assert_eq!(clock_seed(42), clock_seed(42));
        let distinct: std::collections::BTreeSet<u32> = (1..50u32).map(|i| clock_seed(i) as u32).collect();
        assert!(distinct.len() > 40);
        assert!(material_ticks(1.0e6, 4095.0) < 65_536.0);
    }

    #[test]
    fn basis_faces_the_hit() {
        for d in [[0.0, 1.0, 0.0], [0.3, -0.2, 0.9], [-1.0, 0.0, 0.0]] {
            let (x, y, z) = basis_from_dir(d);
            let dn = norm(d);
            assert!((z[0] - dn[0]).abs() < 1e-5 && (z[1] - dn[1]).abs() < 1e-5);
            let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            assert!(dot(x, y).abs() < 1e-5 && dot(x, z).abs() < 1e-5 && (dot(y, y) - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn mip_chain_halves_to_one_texel() {
        let img = RgbaImage { width: 512, height: 512, pixels: vec![200; 512 * 512 * 4] };
        let c = mip_chain(fit_square(img, TEX_SIZE));
        assert_eq!(c.len(), 9);
        assert_eq!((c[0].width, c[8].width), (256, 1));
        assert!(c.iter().all(|m| m.pixels.iter().all(|&p| p == 200)));
    }

    /// The gate: every FA shield (blueprints and enhancements) is drawn by its FA data.
    #[test]
    fn fa_shields_are_drawn_by_fa_data() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let rows = parity(&game_dir).unwrap();
        let wrong: Vec<String> =
            rows.iter().filter_map(|r| r.verdict.as_ref().map(|w| format!("{} {}: {w}", r.unit, r.v.source))).collect();
        assert!(wrong.is_empty(), "{wrong:#?}");
        assert!(rows.len() >= 30, "{} rows", rows.len());
        let row = |u: &str, s: &str| {
            rows.iter().find(|r| r.unit == u && r.v.source == s).unwrap_or_else(|| panic!("{u} {s}"))
        };
        let uef = row("UEB4202", "Defense.Shield");
        assert_eq!((uef.v.look, uef.v.size, uef.v.v_offset), (ShieldLook::Uef, 26.0, -3.0));
        assert_eq!(row("URB4207", "Defense.Shield").v.impact, ImpactLook::CybranSection);
        assert_eq!(row("XSB4301", "Defense.Shield").v.look, ShieldLook::Seraphim);
        assert_eq!(row("UAB4301", "Defense.Shield").v.look, ShieldLook::Aeon);
        // The shield boat: a 60 m sphere 50 m down, a 10 m cap above the water.
        assert_eq!(row("XES0205", "Defense.Shield").v.bubble([0.0; 3]), ([0.0, -50.0, 0.0], 60.0));
        for (u, s) in
            [("UEL0001", "Enhancements.Shield"), ("UAL0001", "Enhancements.ShieldHeavy"), ("UAL0202", "Defense.Shield")]
        {
            assert!(row(u, s).v.on_mesh, "{u} {s}");
        }
        assert!(!row("UEL0001", "Enhancements.ShieldGeneratorField").v.on_mesh);
        // Assets load (textures, sphere and section meshes).
        let a = ShieldAssets::load(&game_dir).expect("FA shield art");
        assert_eq!(a.layers.len(), LAYER_PATHS.len());
        let span = |m: &ShieldMesh| {
            m.vertices
                .iter()
                .map(|v| v.position[0].abs().max(v.position[1].abs()).max(v.position[2].abs()))
                .fold(0.0, f32::max)
        };
        assert!((span(&a.sphere) - 0.5).abs() < 0.02, "Sphere01 radius {}", span(&a.sphere));
        // The section is a cap on +z.
        let zs: f32 = a.section.vertices.iter().map(|v| v.position[2]).sum::<f32>() / a.section.vertices.len() as f32;
        assert!(zs > 0.2, "SphereSection01 mean z {zs}");
    }
}
