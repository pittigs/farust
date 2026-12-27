//! GPU (`wgpu`) scene renderer supporting both interactive windows (`winit`) and
//! headless offscreen PNG snapshots.
//!
//! Renders real Forged Alliance assets:
//! - 6-face skybox cubemap (`SkyCube_*.dds`) + atmospheric fog
//! - Per-pixel multi-stratum terrain splatting (10 albedo + 9 tangent-normal strata + tm0/tm1)
//! - Cascaded PCF shadow maps for terrain, props and units (`crate::shadows`, quality from `ShadowQuality`)
//! - Hardware-instanced `.scm` props (alpha-cutout pines, rocks, logs) and `_LOD0` units/wrecks
//! - Depth-faded transparent water surface with animated dual-layer wave normals + sky reflections
//! - Layered 2D HUD (minimap, unit icon atlas, bitmap font labels)

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::camera::OrbitCamera;
use crate::dds_decode::{RgbaImage, SpecGlowMap};
use crate::scene::{GpuVertex, LoadedScene, TerrainSplatData, WaterGpuData};
use crate::scmap::ScMapLighting;
use crate::settings::{AaMode, ShadowQuality, WaterQuality};
use crate::vfx::VfxVertex;

pub(crate) const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
pub(crate) const BLOOM_MIPS: usize = 5;

/// Phase 263: whether the adapter can filter the LDR target format (the
/// only capability the panel backdrop blur needs beyond device creation).
pub(crate) fn panel_blur_supported(adapter: &wgpu::Adapter, format: wgpu::TextureFormat) -> bool {
    adapter.get_texture_format_features(format).flags.contains(wgpu::TextureFormatFeatureFlags::FILTERABLE)
}

/// Returns whether the adapter supports 4x MSAA + resolve on the `Rgba16Float` HDR target.
pub(crate) fn hdr_msaa4_supported(adapter: &wgpu::Adapter) -> bool {
    let flags = adapter.get_texture_format_features(HDR_FORMAT).flags;
    flags.contains(
        wgpu::TextureFormatFeatureFlags::MULTISAMPLE_X4 | wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE,
    )
}

/// Resolves the requested [`AaMode`] against device capabilities (`Msaa4` falls back to `Fxaa`
/// when `Rgba16Float` 4x MSAA is unsupported; `Fxaa` and `Off` always work).
pub fn resolve_aa_mode(requested: AaMode, msaa4_supported: bool) -> AaMode {
    match requested {
        AaMode::Msaa4 if !msaa4_supported => AaMode::Fxaa,
        other => other,
    }
}

/// Computes downsampled bloom mip dimensions starting at half-resolution (`width/2 x height/2`),
/// halving until `max_mips` levels or `1x1` is reached.
pub fn bloom_mip_sizes(width: u32, height: u32, max_mips: usize) -> Vec<(u32, u32)> {
    if max_mips == 0 {
        return Vec::new();
    }
    let mut w = (width.max(1) / 2).max(1);
    let mut h = (height.max(1) / 2).max(1);
    let mut out = Vec::with_capacity(max_mips);
    for _ in 0..max_mips {
        out.push((w, h));
        if w == 1 && h == 1 {
            break;
        }
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    out
}

/// Maps `.scmap` `LightingMultiplier` (typically `1.0..1.8`, default `1.4`) to linear HDR exposure
/// calibrated for the Narkowicz ACES filmic curve.
pub fn exposure_from_lighting(lighting_multiplier: f32) -> f32 {
    let m = if lighting_multiplier.is_finite() && lighting_multiplier > 0.1 { lighting_multiplier } else { 1.4 };
    (0.95 * (m / 1.4).powf(0.45)).clamp(0.60, 1.45)
}

/// Maps `.scmap` `Bloom` (typically `0.0..0.12`, default `0.08`) to bloom composite weight.
pub fn bloom_strength_from_map(map_bloom: f32, enabled: bool) -> f32 {
    if !enabled || !map_bloom.is_finite() || map_bloom <= 0.0 {
        return 0.0;
    }
    (map_bloom * 3.5).clamp(0.0, 0.70)
}

/// Narkowicz ACES filmic tonemap operator (matches `aces_tonemap` in `TONEMAP_SHADER_WGSL`).
pub fn aces_tonemap_scalar(x: f32) -> f32 {
    let v = if x.is_finite() { x.max(0.0) } else { 0.0 };
    ((v * (2.51 * v + 0.03)) / (v * (2.43 * v + 0.59) + 0.14)).clamp(0.0, 1.0)
}

/// CPU mirror of the tonemap + relative gamma curve (`gamma` in `0.8..1.4`, `1.0` = neutral).
pub fn tonemap_rgb(hdr: [f32; 3], exposure: f32, gamma: f32) -> [f32; 3] {
    let exp = if exposure.is_finite() { exposure.max(0.0) } else { 1.0 };
    let inv_gamma = 1.0 / gamma.clamp(0.8, 1.4);
    [
        aces_tonemap_scalar(hdr[0] * exp).powf(inv_gamma),
        aces_tonemap_scalar(hdr[1] * exp).powf(inv_gamma),
        aces_tonemap_scalar(hdr[2] * exp).powf(inv_gamma),
    ]
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct PostUniforms {
    /// `[exposure, bloom_strength, inv_gamma, direct_encode_srgb]`
    params0: [f32; 4],
    /// `[bloom_threshold, bloom_knee, fxaa_decode_srgb, 0.0]`
    params1: [f32; 4],
}

fn make_post_uniforms(lighting: &ScMapLighting, bloom_enabled: bool, gamma: f32, target_is_srgb: bool) -> PostUniforms {
    let exposure = exposure_from_lighting(lighting.lighting_multiplier);
    let bloom_strength = bloom_strength_from_map(lighting.bloom, bloom_enabled);
    let inv_gamma = 1.0 / gamma.clamp(0.8, 1.4);
    PostUniforms {
        params0: [exposure, bloom_strength, inv_gamma, if target_is_srgb { 0.0 } else { 1.0 }],
        params1: [0.95, 0.35, if target_is_srgb { 1.0 } else { 0.0 }, 0.0],
    }
}

/// `[texel, enabled, 0, 0]` for [`Uniforms::shadow_params`]. Only the pre-Phase-75 shaders
/// used by `Off` read it, so `Off` keeps its old value `[1, 0, 0, 0]` (PCF returns fully lit);
/// the cascaded shaders read their own [`crate::shadows::CsmUniform`].
#[cfg(test)]
fn shadow_uniform_params(quality: ShadowQuality) -> [f32; 4] {
    shadow_uniform_params_for(crate::shadows::CascadeConfig::for_quality(quality))
}

/// Phase 94: [`shadow_uniform_params`] of an explicit cascade layout.
fn shadow_uniform_params_for(cfg: Option<crate::shadows::CascadeConfig>) -> [f32; 4] {
    match cfg {
        Some(cfg) => [1.0 / cfg.tile as f32, 1.0, 0.0, 0.0],
        None => [1.0, 0.0, 0.0, 0.0],
    }
}

/// `FARUST_FIXED_TIME=<seconds>` pins the shader clock (water waves, shield bands) so snapshots
/// of two builds or settings can be compared byte for byte.
fn fixed_shader_time() -> Option<f32> {
    static T: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var("FARUST_FIXED_TIME").ok().and_then(|v| v.trim().parse().ok()))
}

/// Phase 75: terrain / instanced / decal shader sources of a shadow mode. `Off` is the
/// pre-Phase-75 text (pinned by `shadows::PRE_PHASE_FINGERPRINTS`), `on` its cascaded variant.
pub(crate) fn shadow_variant_sources(
    enabled: bool,
) -> (std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>) {
    use std::borrow::Cow;
    if enabled {
        (
            Cow::Owned(crate::shadows::terrain_variant(TERRAIN_SHADER_WGSL)),
            Cow::Owned(crate::shadows::instanced_variant(INSTANCED_SHADER_WGSL)),
            Cow::Owned(crate::shadows::decal_variant(DECAL_SHADER_WGSL)),
        )
    } else {
        (Cow::Borrowed(TERRAIN_SHADER_WGSL), Cow::Borrowed(INSTANCED_SHADER_WGSL), Cow::Borrowed(DECAL_SHADER_WGSL))
    }
}

/// Phase 77: the sources the scene pipelines are built from: [`shadow_variant_sources`] with
/// the LOD dither cross-fade ([`crate::mesh_lod::dither_variant`]) injected into the instanced
/// shader. Instances without a fade (`fade == 0`) skip the test, so their pixels are unchanged.
pub(crate) fn scene_variant_sources(
    enabled: bool,
) -> (std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>, std::borrow::Cow<'static, str>) {
    let (t, i, d) = shadow_variant_sources(enabled);
    // Phase 188: content-unit rim light and tread UV scroll on top of the dither.
    // Phase 191: the content factions' construction looks on top of both.
    let i = crate::content_look::rim_variant(&crate::mesh_lod::dither_variant(&i));
    let i = crate::construction_style::construction_variant(&i);
    // SEB-24: the translucent placement ghost look.
    let i = crate::build_ghosts::placement_ghost_variant(&i);
    // Phase 202: FA's Seraphim / Aeon build shaders (`FARUST_BUILD_LOOKS=0`: the Phase 191 look).
    let i = if crate::build_looks::enabled() { crate::build_looks::build_look_variant(&i) } else { i };
    (t, std::borrow::Cow::Owned(i), d)
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    shadow_view_proj: [[f32; 4]; 4],
    eye_pos: [f32; 4],       // xyz + w=time_sec
    sun_dir: [f32; 4],       // xyz + w=lighting_multiplier
    sun_color: [f32; 4],     // rgb + w=water_elevation
    ambient_color: [f32; 4], // rgb + w=map_width
    fog_color: [f32; 4],     // rgb + w=map_height
    fog_params: [f32; 4],    // fog_start, fog_end, water_deep, water_abyss
    shadow_params: [f32; 4], // PCF texel, shadows-enabled flag, unused, unused
    /// Phase 140: rgb = the map's `SunAmbience` (FA `ComputeLight`), w = unit rim strength
    /// (`unit_outline` setting, 0 = off). Only the instanced shader declares it.
    unit_light: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct TerrainParamsUniform {
    alb_scales_0: [f32; 4],
    alb_scales_1: [f32; 4],
    alb_scales_2: [f32; 4], // 8, 9, unused, unused
    norm_scales_0: [f32; 4],
    norm_scales_1: [f32; 4],
    norm_scales_2: [f32; 4], // 8, unused, unused, unused
    /// Phase 146: the map's `SpecularColor` (`effects/terrain.fx` specular terms).
    specular: [f32; 4],
    /// Phase 146: x = technique (0 = `TTerrainXP` 8 strata, 1 = `TTerrain` 4 strata).
    terrain_extra: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct WaterParamsUniform {
    surface_color: [f32; 4],
    fresnel: [f32; 4], // bias, power, lerp0, lerp1
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct GpuUnitInstance {
    pub row0: [f32; 4],       // [m00, m01, m02, tx]
    pub row1: [f32; 4],       // [m10, m11, m12, ty]
    pub row2: [f32; 4],       // [m20, m21, m22, tz]
    pub team_color: [f32; 4], // rgb = team/tint color, a = spec strength
    pub flags: [f32; 4],      // x = use_tex, y = alpha_cutout, z = wreck_char, w = team_mask_strength
    pub extra: [f32; 4], // x = bone_base+1 (0=static), y = template height (build clip), z = vet_glow, w = build_progress
    /// Phase 77: dither keep range `[x, 1 - y)` of the screen-space noise (zero = opaque; the
    /// culler writes it per emitted LOD instance), z = fade class (1 = follows the mesh → icon
    /// fade), w = Phase 188 content rim weight (`0` = no rim; the culler keeps it).
    pub fade: [f32; 4],
}

impl GpuUnitInstance {
    pub fn from_pos_yaw_scale(
        pos: [f32; 3],
        yaw: f32,
        pitch: f32,
        scale: f32,
        team_color: [f32; 4],
        flags: [f32; 4],
    ) -> Self {
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        Self {
            row0: [scale * cy, scale * sy * sp, scale * sy * cp, pos[0]],
            row1: [0.0, scale * cp, -scale * sp, pos[1]],
            row2: [-scale * sy, scale * cy * sp, scale * cy * cp, pos[2]],
            team_color,
            flags,
            extra: [0.0; 4],
            fade: [0.0; 4],
        }
    }

    pub fn from_basis(
        pos: [f32; 3],
        rx: [f32; 3],
        ry: [f32; 3],
        rz: [f32; 3],
        scale: [f32; 3],
        team_color: [f32; 4],
        flags: [f32; 4],
    ) -> Self {
        Self {
            row0: [rx[0] * scale[0], ry[0] * scale[1], rz[0] * scale[2], pos[0]],
            row1: [rx[1] * scale[0], ry[1] * scale[1], rz[1] * scale[2], pos[1]],
            row2: [rx[2] * scale[0], ry[2] * scale[1], rz[2] * scale[2], pos[2]],
            team_color,
            flags,
            extra: [0.0; 4],
            fade: [0.0; 4],
        }
    }

    pub fn with_extra(mut self, extra: [f32; 4]) -> Self {
        self.extra = extra;
        self
    }

    /// Phase 77: marks the instance as following the mesh → strategic-icon fade.
    pub fn icon_faded(mut self) -> Self {
        self.fade[2] = crate::gpu_cull::FADE_CLASS_ICON;
        self
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(crate) struct HudVertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

pub(crate) struct GpuMeshTemplate {
    pub vertex_buf: wgpu::Buffer,
    pub index_buf: wgpu::Buffer,
    pub index_count: u32,
    pub bind_group: wgpu::BindGroup,
    /// Phase 77: alpha-tested material (tree cards) — shadow casters need the alpha test.
    pub alpha_cutout: bool,
}

pub(crate) const SHADER_WGSL: &str = r#"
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
@group(0) @binding(1) var t_albedo: texture_2d<f32>;
@group(0) @binding(2) var s_albedo: sampler;
@group(0) @binding(3) var t_spec_glow: texture_2d<f32>;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    out.normal = in.normal;
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let tex = textureSample(t_albedo, s_albedo, in.uv);
    let sg = textureSample(t_spec_glow, s_albedo, in.uv);
    let base_rgb = tex.rgb * in.color.rgb;
    let spec_strength = tex.a * in.color.a;

    var n = normalize(in.normal);
    if (!front_facing) {
        n = -n;
    }

    let l = normalize(u.sun_dir.xyz);
    let v = normalize(u.eye_pos.xyz - in.world_pos);
    let h = normalize(l + v);

    // Phase 146: FA's `ComputeLight` in gamma space (effects/mesh.fx), the same
    // model as the splat terrain and the instanced units; no shadow map is bound
    // on this fallback path, as before.
    let ndotl = max(dot(n, l), 0.0);
    let pre = u.sun_color.rgb * ndotl + u.unit_light.rgb;
    let light = u.sun_dir.w * pre + u.ambient_color.rgb * (vec3<f32>(1.0) - pre);
    let base_g = pow(max(base_rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    let spec = pow(max(dot(n, h), 0.0), 36.0) * spec_strength * (0.20 + 0.80 * ndotl);
    let emissive = base_rgb * (sg.g * 3.2);
    var lit = pow(base_g * max(light, vec3<f32>(0.0)), vec3<f32>(2.2)) + vec3<f32>(spec) + emissive;

    let dist = length(u.eye_pos.xyz - in.world_pos);
    let fog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
    let fog_end = max(u.fog_params.y + 800.0, fog_start + 1800.0);
    let fog_t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 0.35);
    lit = mix(lit, u.fog_color.rgb, fog_t);
    return vec4<f32>(lit, 1.0);
}
"#;

pub(crate) const SKY_SHADER_WGSL: &str = r#"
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

// Phase 153: FA's sky dome (`effects/sky.fx`, see `crate::atmosphere`).
struct SkyDome {
    horizon: vec4<f32>,
    zenith: vec4<f32>,
    dome: vec4<f32>,
    bands: vec4<f32>,
    cirrus_color: vec4<f32>,
    cirrus_freq: array<vec4<f32>, 4>,
    cirrus_dir: array<vec4<f32>, 4>,
    lookup: array<vec4<f32>, 32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(1) @binding(0) var t_sky: texture_cube<f32>;
@group(1) @binding(1) var s_sky: sampler;
@group(1) @binding(2) var<uniform> sd: SkyDome;
@group(1) @binding(3) var t_cirrus: texture_2d<f32>;
@group(1) @binding(4) var s_wrap: sampler;

struct VsIn {
    @location(0) dir: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) dir: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    let world_p = u.eye_pos.xyz + in.dir * 400.0;
    let clip = u.view_proj * vec4<f32>(world_p, 1.0);
    out.clip_pos = vec4<f32>(clip.x, clip.y, clip.w * 0.99995, clip.w);
    out.dir = in.dir;
    return out;
}

fn horizon_lookup(tv: f32) -> f32 {
    let x = clamp(tv, 0.0, 1.0) * 127.0;
    let i = u32(floor(x));
    let j = min(i + 1u, 127u);
    let a = sd.lookup[i / 4u][i % 4u];
    let b = sd.lookup[j / 4u][j % 4u];
    return mix(a, b, x - floor(x));
}

// `computeCirrusCoord`: the dome point rotated into the layer's wind and scrolled along it.
fn cirrus_coord(time: f32, p: vec2<f32>, k: u32) -> vec2<f32> {
    let d = sd.cirrus_dir[k].xy;
    let r = vec2<f32>(p.x * d.x + p.y * d.y, p.x * d.y - p.y * d.x);
    return sd.cirrus_freq[k].xy * (r - time * sd.cirrus_freq[k].z * d);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let d = normalize(in.dir);
    if (sd.horizon.w < 0.5) {
        let sky = textureSample(t_sky, s_sky, d).rgb;
        let horizon = smoothstep(-0.04, 0.20, d.y);
        let col = mix(u.fog_color.rgb, sky, horizon);
        return vec4<f32>(col, 1.0);
    }
    // `AtmospherePS`: where the view ray meets the dome sphere, how far between horizon and
    // zenith height that point lies, through the horizon lookup ramp.
    let oc = u.eye_pos.xyz - sd.dome.xyz;
    let b = dot(oc, d);
    let c = dot(oc, oc) - sd.dome.w * sd.dome.w;
    let t_hit = max(-b + sqrt(max(b * b - c, 0.0)), 0.0);
    let hit = u.eye_pos.xyz + d * t_hit;
    let tv = clamp((hit.y - sd.bands.x) / max(sd.bands.y - sd.bands.x, 1e-3), 0.0, 1.0);
    let t = horizon_lookup(tv);
    var col = mix(sd.horizon.rgb, sd.zenith.rgb, 1.0 - t);
    // `CirrusPS`: four layers, one texture channel each, multiplied.
    if (sd.zenith.w > 0.0) {
        let time = u.eye_pos.w * sd.bands.z;
        let c0 = textureSample(t_cirrus, s_wrap, cirrus_coord(time, hit.xz, 0u)).r;
        let c1 = textureSample(t_cirrus, s_wrap, cirrus_coord(time, hit.xz, 1u)).g;
        let c2 = textureSample(t_cirrus, s_wrap, cirrus_coord(time, hit.xz, 2u)).b;
        let c3 = textureSample(t_cirrus, s_wrap, cirrus_coord(time, hit.xz, 3u)).a;
        // Near the horizon the dome sphere stretches the layers into streaks (FA's coarse
        // 16 x 6 dome hides that under per-vertex coordinates): fade them out there.
        let a = clamp(sd.zenith.w * c0 * c1 * c2 * c3, 0.0, 1.0) * smoothstep(0.10, 0.45, d.y);
        col = mix(col, sd.cirrus_color.rgb, a);
    }
    // FA's colours are display (gamma) values: back to linear like the terrain.
    return vec4<f32>(pow(max(col, vec3<f32>(0.0)), vec3<f32>(2.2)), 1.0);
}
"#;

const TERRAIN_SHADER_WGSL: &str = r#"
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

struct TerrainParams {
    alb_scales_0: vec4<f32>,
    alb_scales_1: vec4<f32>,
    alb_scales_2: vec4<f32>,
    norm_scales_0: vec4<f32>,
    norm_scales_1: vec4<f32>,
    norm_scales_2: vec4<f32>,
    specular: vec4<f32>,
    terrain_extra: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var<uniform> tp: TerrainParams;
@group(0) @binding(2) var t_tm0: texture_2d<f32>;
@group(0) @binding(3) var t_tm1: texture_2d<f32>;
@group(0) @binding(4) var t_alb: texture_2d_array<f32>;
@group(0) @binding(5) var t_norm: texture_2d_array<f32>;
@group(0) @binding(6) var s_clamp: sampler;
@group(0) @binding(7) var s_repeat: sampler;
@group(0) @binding(8) var t_fow: texture_2d<f32>;

@group(1) @binding(0) var t_shadow: texture_depth_2d;
@group(1) @binding(1) var s_shadow: sampler_comparison;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    out.normal = in.normal;
    out.uv = in.uv;
    return out;
}

fn sample_shadow_pcf(world_pos: vec3<f32>) -> f32 {
    let sc = u.shadow_view_proj * vec4<f32>(world_pos, 1.0);
    let ndc = sc.xyz / sc.w;
    let suv = vec2<f32>(ndc.x * 0.5 + 0.5, ndc.y * -0.5 + 0.5);
    let depth_ref = clamp(ndc.z - 0.0018, 0.0, 1.0);
    let step = u.shadow_params.x;

    var sum = 0.0;
    if (u.shadow_params.y < 0.5) {
        return 1.0;
    }
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(-step, -step), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(0.0, -step), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(step, -step), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(-step, 0.0), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv, depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(step, 0.0), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(-step, step), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(0.0, step), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(step, step), depth_ref);
    let pcf = sum / 9.0;

    let inside = suv.x >= 0.01 && suv.x <= 0.99 && suv.y >= 0.01 && suv.y <= 0.99 && ndc.z > 0.0 && ndc.z < 1.0;
    return select(1.0, pcf, inside);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let b0 = textureSample(t_tm0, s_clamp, in.uv);
    let b1 = textureSample(t_tm1, s_clamp, in.uv);
    // Phase 146: FA's albedo weights are `saturate(mask * 2 - 1)` (`TerrainPS` /
    // `TerrainAlbedoXP` in effects/terrain.fx); the stored texturemap values span
    // 0..1 with most texels at 0, so the raw value over-blends every upper stratum.
    // FA's normals passes (`TerrainNormalsPS` / `TerrainNormalsXP`) use the raw
    // mask instead, so the `tnm` blends below take `b0` / `b1` unmodified.
    let m0 = clamp(b0 * 2.0 - vec4<f32>(1.0), vec4<f32>(0.0), vec4<f32>(1.0));
    let m1 = clamp(b1 * 2.0 - vec4<f32>(1.0), vec4<f32>(0.0), vec4<f32>(1.0));
    // `TTerrain` / `TTerrainGlow` blend the lower layer + strata 0..3 only,
    // `TTerrainXP` adds strata 4..7 (terrain_extra.x: 1 = base technique).
    let base_tech = tp.terrain_extra.x > 0.5;
    let xp_w = select(0.0, 1.0, !base_tech);

    // One tile spans `scale` world units (effects/terrain.fx:
    // `position * TerrainScale * <Layer>Tile` with the `.scmap` scale as tile size).
    // Samples stay unconditional with literal layer indices: implicit derivatives
    // are undefined inside data-dependent branches.
    var alb = textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_0.x, 0.05), 0);
    var tnm = textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_0.x, 0.05), 0) * 2.0 - vec4<f32>(1.0);
    alb = mix(alb, textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_0.y, 0.05), 1), m0.x * select(0.0, 1.0, tp.alb_scales_0.y > 0.05));
    tnm = mix(tnm, textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_0.y, 0.05), 1) * 2.0 - vec4<f32>(1.0), b0.x * select(0.0, 1.0, tp.norm_scales_0.y > 0.05));
    alb = mix(alb, textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_0.z, 0.05), 2), m0.y * select(0.0, 1.0, tp.alb_scales_0.z > 0.05));
    tnm = mix(tnm, textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_0.z, 0.05), 2) * 2.0 - vec4<f32>(1.0), b0.y * select(0.0, 1.0, tp.norm_scales_0.z > 0.05));
    alb = mix(alb, textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_0.w, 0.05), 3), m0.z * select(0.0, 1.0, tp.alb_scales_0.w > 0.05));
    tnm = mix(tnm, textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_0.w, 0.05), 3) * 2.0 - vec4<f32>(1.0), b0.z * select(0.0, 1.0, tp.norm_scales_0.w > 0.05));
    alb = mix(alb, textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_1.x, 0.05), 4), m0.w * select(0.0, 1.0, tp.alb_scales_1.x > 0.05));
    tnm = mix(tnm, textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_1.x, 0.05), 4) * 2.0 - vec4<f32>(1.0), b0.w * select(0.0, 1.0, tp.norm_scales_1.x > 0.05));
    alb = mix(alb, textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_1.y, 0.05), 5), m1.x * xp_w * select(0.0, 1.0, tp.alb_scales_1.y > 0.05));
    tnm = mix(tnm, textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_1.y, 0.05), 5) * 2.0 - vec4<f32>(1.0), b1.x * xp_w * select(0.0, 1.0, tp.norm_scales_1.y > 0.05));
    alb = mix(alb, textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_1.z, 0.05), 6), m1.y * xp_w * select(0.0, 1.0, tp.alb_scales_1.z > 0.05));
    tnm = mix(tnm, textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_1.z, 0.05), 6) * 2.0 - vec4<f32>(1.0), b1.y * xp_w * select(0.0, 1.0, tp.norm_scales_1.z > 0.05));
    alb = mix(alb, textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_1.w, 0.05), 7), m1.z * xp_w * select(0.0, 1.0, tp.alb_scales_1.w > 0.05));
    tnm = mix(tnm, textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_1.w, 0.05), 7) * 2.0 - vec4<f32>(1.0), b1.z * xp_w * select(0.0, 1.0, tp.norm_scales_1.w > 0.05));
    alb = mix(alb, textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_2.x, 0.05), 8), m1.w * xp_w * select(0.0, 1.0, tp.alb_scales_2.x > 0.05));
    tnm = mix(tnm, textureSample(t_norm, s_repeat, in.world_pos.xz / max(tp.norm_scales_2.x, 0.05), 8) * 2.0 - vec4<f32>(1.0), b1.w * xp_w * select(0.0, 1.0, tp.norm_scales_2.x > 0.05));
    // FA's upper layer: `lerp(albedo.rgb, upper.rgb, upper.a)` at its own scale.
    let up = textureSample(t_alb, s_repeat, in.world_pos.xz / max(tp.alb_scales_2.y, 0.05), 9);
    alb = vec4<f32>(mix(alb.rgb, up.rgb, up.a * select(0.0, 1.0, tp.alb_scales_2.y > 0.05)), alb.a);

    // Blended tangent-space stratum normal over the geometric normal (FA blends the
    // same way in `TerrainNormalsPS` / `TerrainNormalsXP` and normalises).
    let g_n = normalize(in.normal);
    var tang = vec3<f32>(1.0, 0.0, 0.0);
    if (abs(g_n.x) > 0.9) {
        tang = vec3<f32>(0.0, 0.0, 1.0);
    }
    let t = normalize(tang - g_n * dot(g_n, tang));
    let b = normalize(cross(g_n, t));
    let tn = normalize(tnm.xyz);
    let n = normalize(t * tn.x + b * tn.y + g_n * tn.z);

    let l = normalize(u.sun_dir.xyz);
    let ndotl = max(dot(n, l), 0.0);
    let shadow = sample_shadow_pcf(in.world_pos);
    let view_dir = normalize(in.world_pos - u.eye_pos.xyz);
    // Phase 146: FA's terrain light in gamma space, exactly the unit shader's shape
    // (`CalculateLighting` in effects/terrain.fx = `ComputeLight` in effects/mesh.fx):
    // light = LightingMultiplier * (SunColor * N.L * shadow + SunAmbience + specular)
    //         + ShadowFillColor * (1 - that), on gamma albedo, back to linear after.
    // The light is clamped at 0 before the pow (FA's D3D9 target clamped on write;
    // the unit shader clamps the same way). The strata array is uploaded as plain
    // Unorm, so `alb.rgb` already is FA's gamma albedo (FA filtered its DXT
    // textures in gamma space; an sRGB upload would filter in linear and brighten
    // every speckled stratum).
    let alb_g = max(alb.rgb, vec3<f32>(0.0));
    var lit_g: vec3<f32>;
    if (base_tech) {
        // `CalculateLighting`: specular = pow(saturate(dot(R, viewDir)), 80) *
        // SpecularColor.x * (1 - albedo.a), inside the light.
        let r = l - 2.0 * dot(l, n) * n;
        let spec = pow(clamp(dot(r, view_dir), 0.0, 1.0), 80.0) * tp.specular.x * (1.0 - alb.a);
        let pre = u.sun_color.rgb * (ndotl * shadow) + u.unit_light.rgb + vec3<f32>(spec);
        let light = u.sun_dir.w * pre + u.ambient_color.rgb * (vec3<f32>(1.0) - pre);
        lit_g = alb_g * max(light, vec3<f32>(0.0));
    } else {
        // `TerrainAlbedoXP`: specular = pow(saturate(dot(reflect(viewDir, n), Sun)), 80)
        // * albedo.a * SpecularColor.a * SpecularColor.rgb, added to the albedo.
        let r = reflect(view_dir, n);
        let spec = pow(clamp(dot(r, l), 0.0, 1.0), 80.0) * alb.a * tp.specular.w * tp.specular.rgb;
        let pre = u.sun_color.rgb * (ndotl * shadow) + u.unit_light.rgb;
        let light = u.sun_dir.w * pre + u.ambient_color.rgb * (vec3<f32>(1.0) - pre);
        lit_g = max(light, vec3<f32>(0.0)) * (alb_g + spec);
    }
    var lit = pow(max(lit_g, vec3<f32>(0.0)), vec3<f32>(2.2));

    // Seabed tint under water (FA lerps towards its `WaterRamp` by depth; here the
    // same depth-normalised darkening by the map's elevation / abyss levels).
    let depth_m = max(u.sun_color.w - in.world_pos.y, 0.0);
    let depth_range = max(u.sun_color.w - u.fog_params.w, 1.0);
    let wet = clamp(depth_m / depth_range * 1.4, 0.0, 0.8);
    lit = mix(lit, lit * vec3<f32>(0.45, 0.60, 0.70), wet);

    let fow = textureSample(t_fow, s_clamp, in.uv).r;
    lit = lit * mix(0.32, 1.0, fow);

    let dist = length(u.eye_pos.xyz - in.world_pos);
    let fog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
    let fog_end = max(u.fog_params.y + 800.0, fog_start + 1800.0);
    let fog_t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 0.35);
    lit = mix(lit, u.fog_color.rgb, fog_t);
    return vec4<f32>(lit, 1.0);
}
"#;

pub(crate) const WATER_SHADER_WGSL: &str = r#"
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

struct WaterParams {
    surface_color: vec4<f32>,
    fresnel: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var<uniform> wp: WaterParams;
@group(0) @binding(2) var t_waves: texture_2d<f32>;
@group(0) @binding(3) var t_ramp: texture_2d<f32>;
@group(0) @binding(4) var s_repeat: sampler;
@group(0) @binding(5) var s_clamp: sampler;

@group(1) @binding(0) var t_sky: texture_cube<f32>;
@group(1) @binding(1) var s_sky: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>, // color.x = seabed depth in meters
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) depth_m: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    out.depth_m = in.color.x;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let time = u.eye_pos.w;
    let n1 = textureSample(t_waves, s_repeat, in.world_pos.xz * 0.018 + vec2<f32>(time * 0.012, time * 0.007)).xyz * 2.0 - vec3<f32>(1.0);
    let n2 = textureSample(t_waves, s_repeat, in.world_pos.xz * 0.032 - vec2<f32>(time * 0.009, -time * 0.011)).xyz * 2.0 - vec3<f32>(1.0);
    let n_wave = normalize(vec3<f32>((n1.x + n2.x) * 0.075, 1.0, (n1.y + n2.y) * 0.075));

    let v = normalize(u.eye_pos.xyz - in.world_pos);
    let refl = reflect(-v, n_wave);
    let sky_refl = textureSample(t_sky, s_sky, refl).rgb;

    let max_depth = max(u.sun_color.w - u.fog_params.w, 6.0);
    let ramp_u = clamp(in.depth_m / max_depth, 0.0, 1.0);
    let ramp_col = textureSample(t_ramp, s_clamp, vec2<f32>(ramp_u, 0.5)).rgb;
    let body_col = mix(ramp_col * 0.72, wp.surface_color.rgb + vec3<f32>(0.01, 0.06, 0.12), 0.45);

    let ndotv = max(dot(n_wave, v), 0.0);
    let fresnel = clamp(wp.fresnel.x * 0.7 + pow(1.0 - ndotv, max(wp.fresnel.y, 1.8)) * 0.65, 0.06, 0.78);
    var col = mix(body_col, sky_refl, fresnel);

    let l = normalize(u.sun_dir.xyz);
    let h = normalize(l + v);
    let spec = pow(max(dot(n_wave, h), 0.0), 180.0) * 0.85;
    col += u.sun_color.rgb * spec;

    // Subtle animated shoreline foam where water is very shallow
    let shore_mask = (1.0 - smoothstep(0.05, 0.90, in.depth_m)) * clamp((n1.x + n2.y) * 0.30 + 0.60, 0.0, 1.0);
    col = mix(col, vec3<f32>(0.72, 0.80, 0.88), shore_mask * 0.25);

    let dist = length(u.eye_pos.xyz - in.world_pos);
    let fog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
    let fog_end = max(u.fog_params.y + 800.0, fog_start + 1800.0);
    let fog_t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 0.35);
    col = mix(col, u.fog_color.rgb, fog_t);

    let alpha = clamp(smoothstep(0.0, 1.35, in.depth_m) * 0.84 + fresnel * 0.14, 0.0, 0.92);
    return vec4<f32>(col, alpha);
}
"#;

const INSTANCED_SHADER_WGSL: &str = r#"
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
@group(0) @binding(1) var t_albedo: texture_2d<f32>;
@group(0) @binding(2) var s_albedo: sampler;
@group(0) @binding(3) var t_spec_glow: texture_2d<f32>;

@group(1) @binding(0) var t_shadow: texture_depth_2d;
@group(1) @binding(1) var s_shadow: sampler_comparison;
@group(2) @binding(0) var<storage, read> bone_mats: array<mat4x4<f32>>;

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
    @location(2) uv: vec2<f32>,
    @location(3) team_color: vec4<f32>,
    @location(4) flags: vec4<f32>,
    @location(5) extra: vec4<f32>,
    @location(6) local_y: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var lpos = in.position;
    var lnrm = in.normal;
    if (in.extra.x >= 0.5) {
        let base_i = u32(in.extra.x - 0.75);
        let bone_off = u32(max(in.color.w, 0.0) + 0.5);
        let bm = bone_mats[base_i + bone_off];
        lpos = (bm * vec4<f32>(in.position, 1.0)).xyz;
        lnrm = (bm * vec4<f32>(in.normal, 0.0)).xyz;
    }
    let p = vec4<f32>(lpos, 1.0);
    let world_p = vec3<f32>(dot(in.row0, p), dot(in.row1, p), dot(in.row2, p));
    let world_n = normalize(vec3<f32>(
        dot(in.row0.xyz, lnrm),
        dot(in.row1.xyz, lnrm),
        dot(in.row2.xyz, lnrm)
    ));
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(world_p, 1.0);
    out.world_pos = world_p;
    out.normal = world_n;
    out.uv = in.uv;
    out.team_color = in.team_color;
    out.flags = in.flags;
    out.extra = in.extra;
    out.local_y = lpos.y;
    return out;
}

fn sample_shadow_pcf(world_pos: vec3<f32>) -> f32 {
    let sc = u.shadow_view_proj * vec4<f32>(world_pos, 1.0);
    let ndc = sc.xyz / sc.w;
    let suv = vec2<f32>(ndc.x * 0.5 + 0.5, ndc.y * -0.5 + 0.5);
    let depth_ref = clamp(ndc.z - 0.0018, 0.0, 1.0);
    let step = u.shadow_params.x;

    var sum = 0.0;
    if (u.shadow_params.y < 0.5) {
        return 1.0;
    }
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(-step, 0.0), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(step, 0.0), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv, depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(0.0, -step), depth_ref);
    sum += textureSampleCompare(t_shadow, s_shadow, suv + vec2<f32>(0.0, step), depth_ref);
    let pcf = sum / 5.0;
    let inside = suv.x >= 0.01 && suv.x <= 0.99 && suv.y >= 0.01 && suv.y <= 0.99 && ndc.z > 0.0 && ndc.z < 1.0;
    return select(1.0, pcf, inside);
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let tex = textureSample(t_albedo, s_albedo, in.uv);
    let sg = textureSample(t_spec_glow, s_albedo, in.uv);
    let shadow = sample_shadow_pcf(in.world_pos);
    if (in.flags.y > 0.5 && tex.a < 0.35) {
        discard;
    }
    let use_tex = clamp(in.flags.x, 0.0, 1.0);
    let tex_rgb = mix(tex.rgb, in.team_color.rgb, clamp(tex.a * in.flags.w, 0.0, 1.0));
    var base_rgb = mix(in.team_color.rgb, tex_rgb, use_tex);

    if (in.flags.z > 1.5) {
        // Fog memory ("last seen" structures, flags.z = 2): desaturated and dimmed, not charred.
        let luma = dot(base_rgb, vec3<f32>(0.299, 0.587, 0.114));
        base_rgb = mix(base_rgb, vec3<f32>(luma), 0.6) * 0.7;
    } else if (in.flags.z > 0.5) {
        let luma = dot(base_rgb, vec3<f32>(0.299, 0.587, 0.114));
        base_rgb = vec3<f32>(luma * 0.28, luma * 0.25, luma * 0.24);
    }

    var n = normalize(in.normal);
    if (!front_facing) {
        n = -n;
    }
    let l = normalize(u.sun_dir.xyz);
    let v = normalize(u.eye_pos.xyz - in.world_pos);
    let h = normalize(l + v);
    // Phase 140: FA's `ComputeLight` (effects/mesh.fx) with the map's own lighting data:
    // LightingMultiplier * (SunColor * N.L * shadow + SunAmbience) + ShadowFillColor * (1 - that).
    let ndotl = max(dot(n, l), 0.0);
    // `flags.y = -1`: FA's `Insect` shader (Cybran) doubles the sun term.
    let sun_k = select(1.0, 2.0, in.flags.y < -0.5);
    let pre_light = u.sun_color.rgb * (ndotl * shadow * sun_k) + u.unit_light.rgb;
    let light = u.sun_dir.w * pre_light + u.ambient_color.rgb * (vec3<f32>(1.0) - pre_light);
    let spec_mod = mix(1.0, 0.35 + 1.15 * sg.r, use_tex);
    let spec = pow(max(dot(n, h), 0.0), 32.0) * in.team_color.a * spec_mod * (0.25 + 0.75 * ndotl) * shadow;
    let glow_mask = sg.g * use_tex * select(1.0, 0.0, in.flags.z > 0.5);
    let emissive = base_rgb * (glow_mask * 3.2);
    // FA lights on gamma-space values (D3D9, no sRGB textures): pixel = albedo * light + the
    // additive terms. Evaluated the same way here and taken back to linear light; in linear
    // space the same numbers flatten the lit / shadowed contrast (FA's fill 0.54 is 0.26 in
    // linear, its lit 1.9 is 4.1).
    let base_g = pow(max(base_rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    var lit_g = base_g * max(light, vec3<f32>(0.0));
    if (in.flags.y < -0.5) {
        // FA `Insect` sheen: textures/engine/insectlookup.dds (flat along the reflection axis,
        // rising steeply with N.L) times SpecTeam.g, outside the team mask.
        let team_mask = clamp(tex.a * in.flags.w, 0.0, 1.0);
        let aniso = min(0.58 * pow(ndotl / 0.88, 6.0), 1.0) * shadow * sg.r * use_tex * (1.0 - team_mask);
        lit_g = lit_g + vec3<f32>(1.0, 0.71, 0.72) * aniso;
    }
    var lit = pow(lit_g, vec3<f32>(2.2)) + vec3<f32>(spec) + emissive;

    // Phase 140: optional team-coloured rim (`unit_outline`) on team-masked meshes (units and
    // construction ghosts; props and wrecks have no team mask).
    if (u.unit_light.w > 0.0 && in.flags.w > 0.5 && in.flags.z < 0.5) {
        // Silhouette rim plus a faint team-coloured lift of the whole hull (at the start-of-match
        // zoom a unit is ~10 px tall, so a rim alone covers only a few pixels).
        let rim = pow(clamp(1.0 - max(dot(n, v), 0.0), 0.0, 1.0), 1.5) * u.unit_light.w;
        lit = lit + in.team_color.rgb * (rim * 1.6 + 0.18 * u.unit_light.w) + vec3<f32>(rim * 0.25);
    }

    if (in.extra.z > 0.01) {
        let rim = pow(clamp(1.0 - max(dot(n, v), 0.0), 0.0, 1.0), 2.2);
        lit = lit + vec3<f32>(1.0, 0.84, 0.28) * (rim * in.extra.z * 0.75);
    }
    if (in.extra.w > 0.01 && in.extra.w < 0.99) {
        // Construction build-up: geometry above `progress * height` (template units) is cut away.
        // Each faction builds its own way (`extra.z` = -1 - family, set by render_prep):
        //   UEF (0)      cyan scan seam over a crisp cut and a fine nano-lattice,
        //   Cybran (1)   hot red seam, the cut edge jitters and the built part reads as scanlines,
        //   Aeon (2)     amber liquid: a dithered, dissolving edge with a gold glow ahead of it,
        //   Seraphim (3) white-gold radiance with a slow pulse climbing the hull.
        let h = max(in.extra.y, 0.25);
        let p = in.extra.w;
        let fam = select(0.0, -in.extra.z - 1.0, in.extra.z < -0.5);
        let wn = fract(sin(dot(in.world_pos.xz, vec2<f32>(12.9898, 78.233))) * 43758.5453);
        var cut = p * h;
        if (fam > 0.5 && fam < 1.5) {
            cut = cut + (wn - 0.5) * 0.10 * h;
        }
        if (fam > 1.5 && fam < 2.5) {
            cut = cut + (wn - 0.5) * 0.16 * h;
        }
        if (in.local_y > cut) {
            discard;
        }
        let edge = cut - in.local_y;
        if (fam > 1.5 && fam < 2.5) {
            let glow = (1.0 - smoothstep(0.0, 0.22 * h, edge)) * step(0.0, edge);
            let body = smoothstep(0.0, 0.05 * h, edge);
            lit = mix(lit, vec3<f32>(0.80, 0.55, 0.14), 0.35 * body) + vec3<f32>(1.0, 0.80, 0.35) * glow * 1.5;
        } else if (fam > 0.5 && fam < 1.5) {
            let seam = 1.0 - smoothstep(0.0, 0.04 * h, edge);
            let lines = step(0.5, fract(in.local_y * 22.0 / h));
            lit = mix(lit, vec3<f32>(0.85, 0.12, 0.06), 0.25 + 0.20 * lines) + vec3<f32>(1.0, 0.45, 0.15) * seam * 1.7;
        } else if (fam > 2.5) {
            let seam = 1.0 - smoothstep(0.0, 0.05 * h, edge);
            let pulse = 0.5 + 0.5 * sin(u.eye_pos.w * 3.0 - in.local_y * 9.0 / h);
            let sheen = (0.12 + 0.10 * pulse) * (1.0 - smoothstep(0.0, 0.4 * h, edge));
            lit = mix(lit, vec3<f32>(1.0, 0.96, 0.82), 0.22) + vec3<f32>(1.0, 0.95, 0.75) * (seam * 1.9 + sheen);
        } else {
            // The built part keeps its own materials (a light nano tint); the slice edge glows.
            let seam = 1.0 - smoothstep(0.0, 0.06 * h, edge);
            let lattice = 0.5 + 0.5 * sin(in.local_y * 40.0 / h);
            lit = mix(lit, vec3<f32>(0.25, 0.85, 1.0), 0.10 + 0.06 * lattice) + vec3<f32>(0.55, 0.95, 1.0) * seam * 1.8;
        }
    }

    let dist = length(u.eye_pos.xyz - in.world_pos);
    let fog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
    let fog_end = max(u.fog_params.y + 800.0, fog_start + 1800.0);
    let fog_t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 0.35);
    lit = mix(lit, u.fog_color.rgb, fog_t);
    return vec4<f32>(lit, 1.0);
}
"#;

pub(crate) const HUD_SHADER_WGSL: &str = r#"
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

@group(0) @binding(0) var<uniform> _u: Uniforms;
@group(0) @binding(1) var t_hud: texture_2d<f32>;
@group(0) @binding(2) var s_hud: sampler;

struct VsIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = vec4<f32>(in.pos, 0.0, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let tex = textureSample(t_hud, s_hud, in.uv);
    return tex * in.color;
}

// Phase 263: a panel fill over the blurred backdrop. `t_hud` is the blur
// chain (target size / 4); the tint is the vertex colour, mixed at its alpha.
@fragment
fn fs_panel_blur(in: VsOut) -> @location(0) vec4<f32> {
    let dims = max(vec2<f32>(textureDimensions(t_hud)), vec2<f32>(1.0));
    let uv = clamp(in.clip_pos.xy / (dims * 4.0), vec2<f32>(0.0), vec2<f32>(1.0));
    let blurred = textureSample(t_hud, s_hud, uv).rgb;
    return vec4<f32>(mix(blurred, in.color.rgb, in.color.a), 1.0);
}

// Phase 141: FA strategic icons are greyscale; mid-grey stands for the army colour. Overlay
// blend in display (gamma) space like FA's D3D9 path: black stays black, white stays white,
// 0x80 becomes exactly the army colour (`in.color.rgb`, which the other HUD elements output
// as is); the result goes back to the linear value the (sRGB) target expects.
@fragment
fn fs_strat_icon(in: VsOut) -> @location(0) vec4<f32> {
    let tex = textureSample(t_hud, s_hud, in.uv);
    let g = vec3<f32>(1.0 / 2.2);
    let t = pow(clamp(tex.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), g);
    let c = pow(clamp(in.color.rgb, vec3<f32>(0.0), vec3<f32>(1.0)), g);
    let lo = 2.0 * t * c;
    let hi = vec3<f32>(1.0) - 2.0 * (vec3<f32>(1.0) - t) * (vec3<f32>(1.0) - c);
    let rgb = pow(select(hi, lo, t < vec3<f32>(0.5)), vec3<f32>(2.2));
    return vec4<f32>(rgb, tex.a * in.color.a);
}
"#;

const DECAL_SHADER_WGSL: &str = r#"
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
@group(0) @binding(1) var t_albedo: texture_2d<f32>;
@group(0) @binding(2) var s_albedo: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    out.normal = in.normal;
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // A map decal carries its FA LOD cutoff (m from the eye) as a negative alpha; it fades out
    // over the cutoff's +-10 % band (the props' hide band, `gpu_cull::LOD_BAND`). Its mips are
    // sampled one level sharper, so sparse decals (flowers, pebbles) keep their near look while
    // the far view no longer shimmers. Dynamic decals and tarmacs keep their 0..1 alpha.
    let map_decal = in.color.a < 0.0;
    let tex = textureSampleBias(t_albedo, s_albedo, in.uv, select(0.0, -1.0, map_decal));
    if (tex.a < 0.04) {
        discard;
    }
    let dist = length(u.eye_pos.xyz - in.world_pos);
    var opacity = in.color.a;
    if (map_decal) {
        let cutoff = -opacity;
        opacity = 1.0 - smoothstep(cutoff * 0.9, cutoff * 1.1, dist);
        if (opacity <= 0.0) {
            discard;
        }
    }
    let n = normalize(in.normal);
    let l = normalize(u.sun_dir.xyz);
    let ndotl = max(dot(n, l), 0.0);
    // Phase 146: same FA light as the terrain (decals drape on it): gamma-space
    // `ComputeLight` with the map's lighting; the CSM variant adds the shadow term.
    let shadow = 1.0;
    let pre = u.sun_color.rgb * (ndotl * shadow) + u.unit_light.rgb;
    let light = u.sun_dir.w * pre + u.ambient_color.rgb * (vec3<f32>(1.0) - pre);
    let base_g = pow(max(tex.rgb * in.color.rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    var lit = pow(base_g * max(light, vec3<f32>(0.0)), vec3<f32>(2.2));

    let fog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
    let fog_end = max(u.fog_params.y + 800.0, fog_start + 1800.0);
    let fog_t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 0.35);
    lit = mix(lit, u.fog_color.rgb, fog_t);
    return vec4<f32>(lit, tex.a * 0.90 * opacity);
}
"#;

pub(crate) const SHIELD_SHADER_WGSL: &str = r#"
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
    @location(2) team_color: vec4<f32>,
    @location(3) local_pos: vec3<f32>,
    @location(4) flags: vec4<f32>,
    @location(5) extra: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let p = vec4<f32>(in.position, 1.0);
    let world_p = vec3<f32>(dot(in.row0, p), dot(in.row1, p), dot(in.row2, p));
    let world_n = normalize(vec3<f32>(
        dot(in.row0.xyz, in.normal),
        dot(in.row1.xyz, in.normal),
        dot(in.row2.xyz, in.normal)
    ));
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(world_p, 1.0);
    out.world_pos = world_p;
    out.normal = world_n;
    out.team_color = in.team_color;
    out.local_pos = in.position;
    out.flags = in.flags;
    out.extra = in.extra;
    return out;
}

// Instance: team_color = faction tint (a = overall opacity), flags = (hp ratio, hit intensity,
// personal, _), extra = (impact direction xyz in world axes, seconds since impact).
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let v = normalize(u.eye_pos.xyz - in.world_pos);
    let fresnel = pow(clamp(1.0 - abs(dot(n, v)), 0.0, 1.0), 2.4);
    let lp = normalize(in.local_pos);
    let t = u.eye_pos.w;
    let bands = 0.5 + 0.5 * sin(lp.y * 22.0 - t * 2.4) * sin(atan2(lp.z, lp.x) * 11.0 + t * 0.6);
    let hp = clamp(in.flags.x, 0.0, 1.0);
    var col = in.team_color.rgb * (0.55 + 1.15 * fresnel) * (0.84 + 0.16 * bands);
    var alpha = 0.05 + 0.48 * fresnel + 0.05 * bands * mix(1.6, 1.0, hp);
    let k = in.flags.y;
    if (k > 0.001) {
        let ang = acos(clamp(dot(lp, normalize(in.extra.xyz)), -1.0, 1.0));
        let front = in.extra.w * 2.6;
        let ring = exp(-pow((ang - front) * 8.0, 2.0)) * k;
        let spot = exp(-ang * ang * 16.0) * k;
        col = col + vec3<f32>(0.85, 0.95, 1.0) * (ring * 1.3 + spot * 1.6);
        alpha = alpha + ring * 0.5 + spot * 0.55 + k * 0.10;
    }
    alpha = alpha * in.team_color.a;
    return vec4<f32>(col, clamp(alpha, 0.0, 0.92));
}
"#;

pub(crate) const VFX_SHADER_WGSL: &str = r#"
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
@group(0) @binding(1) var t_vfx: texture_2d_array<f32>;
@group(0) @binding(2) var s_vfx_clamp: sampler;
@group(0) @binding(3) var s_vfx_repeat: sampler;
// Follow-up to Phase 217: sprite layers 256.. live in a second array page (an adapter only
// guarantees 256 layers per array).
@group(0) @binding(4) var t_vfx_hi: texture_2d_array<f32>;
// The same two pages again, sampled only with the repeat sampler: GLSL pairs each texture with
// one sampler (combined image samplers), so a page read through both samplers would not
// translate for wgpu's GL backend. Bindings 5 / 6 hold the views of 1 / 4.
@group(0) @binding(5) var t_vfx_rep: texture_2d_array<f32>;
@group(0) @binding(6) var t_vfx_hi_rep: texture_2d_array<f32>;

fn vfx_sample_clamp(uv: vec2<f32>, layer: u32) -> vec4<f32> {
    if (layer >= 256u) {
        return textureSampleLevel(t_vfx_hi, s_vfx_clamp, uv, i32(layer - 256u), 0.0);
    }
    return textureSampleLevel(t_vfx, s_vfx_clamp, uv, i32(layer), 0.0);
}

fn vfx_sample_repeat(uv: vec2<f32>, layer: u32) -> vec4<f32> {
    if (layer >= 256u) {
        return textureSampleLevel(t_vfx_hi_rep, s_vfx_repeat, uv, i32(layer - 256u), 0.0);
    }
    return textureSampleLevel(t_vfx_rep, s_vfx_repeat, uv, i32(layer), 0.0);
}

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) mode: f32,
    @location(4) tex_layer: u32,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) mode: f32,
    @location(3) @interpolate(flat) tex_layer: u32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.position, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    out.mode = in.mode;
    out.tex_layer = in.tex_layer;
    return out;
}

// Phase 78: one compute-pool particle quad per instance (`gpu_particles::GpuBillboard`), six
// vertices each, corners as in `VfxSystem::build_billboards_into`.
struct ParticleIn {
    @builtin(vertex_index) vi: u32,
    @location(0) center: vec3<f32>,
    @location(1) mode: f32,
    @location(2) axis_r: vec3<f32>,
    @location(3) tex_layer: u32,
    @location(4) axis_u: vec3<f32>,
    @location(5) color: vec4<f32>,
    @location(6) uv: vec4<f32>,
};

@vertex
fn vs_particle(in: ParticleIn) -> VsOut {
    var corners = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    let c = corners[in.vi % 6u];
    let sx = select(-1.0, 1.0, c == 1u || c == 2u);
    let sy = select(-1.0, 1.0, c >= 2u);
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.center + in.axis_r * sx + in.axis_u * sy, 1.0);
    out.uv = vec2<f32>(select(in.uv.x, in.uv.z, sx > 0.0), select(in.uv.y, in.uv.w, sy > 0.0));
    out.color = in.color;
    out.mode = in.mode;
    out.tex_layer = in.tex_layer;
    return out;
}

// Uses premultiplied alpha blending (ONE, ONE_MINUS_SRC_ALPHA):
// - Alpha-blended particles return vec4(rgb * a, a)
// - Additive particles return vec4(rgb * a, 0.0)
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Phase 207: mode 10 = additive sprite masked by its alpha (FA's `SrcAlpha, One` blend;
    // sprites whose shape is only in alpha, e.g. white RGB + ring alpha).
    if (in.mode >= 9.5) {
        let tex = vfx_sample_clamp(in.uv, in.tex_layer);
        let a = tex.a * in.color.a;
        let out_rgb = tex.rgb * in.color.rgb * a * 1.85;
        if (max(out_rgb.r, max(out_rgb.g, out_rgb.b)) < 0.004) {
            discard;
        }
        return vec4<f32>(out_rgb, 0.0);
    }
    // Phase 181: procedural soft-profile ribbons (mode 8 = additive tracer/laser/beam,
    // mode 9 = alpha smoke/contrail ribbon). U is across width [0..1], V is along length [0..1].
    if (in.mode >= 7.5) {
        let u_dist = abs(in.uv.x * 2.0 - 1.0);
        let edge = 1.0 - smoothstep(0.70, 1.0, u_dist);
        if (in.mode >= 8.5) {
            let prof = exp(-u_dist * u_dist * 2.6) * edge;
            let a = clamp(prof * in.color.a, 0.0, 1.0);
            if (a < 0.008) {
                discard;
            }
            return vec4<f32>(in.color.rgb * a, a);
        }
        let core = exp(-u_dist * u_dist * 5.5);
        let halo = exp(-u_dist * u_dist * 1.9) * 0.45;
        let tip = 1.0 - smoothstep(0.92, 1.0, in.uv.y);
        let prof = (core + halo) * edge * mix(0.35, 1.0, tip);
        let a = prof * in.color.a;
        if (a < 0.004) {
            discard;
        }
        let hot = mix(in.color.rgb, vec3<f32>(1.0, 0.99, 0.96), clamp(core * 0.55, 0.0, 0.55));
        return vec4<f32>(hot * a * 1.85, 0.0);
    }

    if (in.mode >= 3.5) {
        var tex: vec4<f32>;
        if (in.mode >= 5.5) {
            tex = vfx_sample_repeat(in.uv, in.tex_layer);
        } else {
            tex = vfx_sample_clamp(in.uv, in.tex_layer);
        }
        let is_add = (in.mode >= 4.5 && in.mode < 5.5) || (in.mode >= 6.5);
        let rgb = tex.rgb * in.color.rgb;
        if (is_add) {
            let a = max(tex.a, max(tex.r, max(tex.g, tex.b))) * in.color.a;
            let out_rgb = rgb * a * 1.85;
            if (max(out_rgb.r, max(out_rgb.g, out_rgb.b)) < 0.004) {
                discard;
            }
            return vec4<f32>(out_rgb, 0.0);
        } else {
            let a = clamp(tex.a * in.color.a, 0.0, 1.0);
            if (a < 0.01) {
                discard;
            }
            return vec4<f32>(rgb * a, a);
        }
    }

    let centered = in.uv * 2.0 - vec2<f32>(1.0, 1.0);
    let d = length(centered);
    var mask = 0.0;
    var is_add = false;
    if (in.mode >= 2.5) {
        mask = (1.0 - smoothstep(0.55, 1.0, d)) * (0.45 + 0.55 * smoothstep(0.15, 0.8, d));
    } else if (in.mode >= 1.5) {
        let ring = exp(-pow((d - 0.78) * 7.5, 2.0));
        mask = ring * (1.0 - smoothstep(0.90, 1.0, d));
        is_add = true;
    } else if (in.mode >= 0.5) {
        mask = exp(-d * d * 3.0) * (1.0 - smoothstep(0.65, 1.0, d));
    } else {
        mask = pow(clamp(1.0 - d, 0.0, 1.0), 1.5);
        is_add = true;
    }
    let a = mask * in.color.a;
    if (a < 0.01) {
        discard;
    }
    if (is_add) {
        return vec4<f32>(in.color.rgb * a * 1.55, 0.0);
    }
    return vec4<f32>(in.color.rgb * a, a);
}
"#;

pub(crate) const BLOOM_SHADER_WGSL: &str = r#"
struct PostUniforms {
    params0: vec4<f32>,
    params1: vec4<f32>,
};

@group(0) @binding(0) var<uniform> p: PostUniforms;
@group(0) @binding(1) var t_src: texture_2d<f32>;
@group(0) @binding(2) var s_lin: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32(i32(vid & 1u) * 4 - 1);
    let y = f32(i32((vid >> 1u) & 1u) * 4 - 1);
    var out: VsOut;
    out.clip_pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return out;
}

fn karis_weight(c: vec3<f32>) -> f32 {
    let luma = dot(max(c, vec3<f32>(0.0)), vec3<f32>(0.2126, 0.7152, 0.0722));
    return 1.0 / (1.0 + luma);
}

fn bright_extract(c: vec3<f32>, threshold: f32, knee: f32) -> vec3<f32> {
    let clamped = min(max(c, vec3<f32>(0.0)), vec3<f32>(12.0));
    let br = max(clamped.r, max(clamped.g, clamped.b));
    let soft = clamp(br - threshold + knee, 0.0, 2.0 * knee);
    let soft_term = (soft * soft) / max(4.0 * knee, 1e-5);
    let contrib = max(soft_term, br - threshold) / max(br, 1e-5);
    return clamped * max(contrib, 0.0);
}

@fragment
fn fs_bright(in: VsOut) -> @location(0) vec4<f32> {
    let dims = max(vec2<f32>(textureDimensions(t_src)), vec2<f32>(1.0));
    let tx = 1.0 / dims;
    let c0 = textureSample(t_src, s_lin, in.uv + vec2<f32>(-0.5, -0.5) * tx).rgb;
    let c1 = textureSample(t_src, s_lin, in.uv + vec2<f32>( 0.5, -0.5) * tx).rgb;
    let c2 = textureSample(t_src, s_lin, in.uv + vec2<f32>(-0.5,  0.5) * tx).rgb;
    let c3 = textureSample(t_src, s_lin, in.uv + vec2<f32>( 0.5,  0.5) * tx).rgb;
    let w0 = karis_weight(c0);
    let w1 = karis_weight(c1);
    let w2 = karis_weight(c2);
    let w3 = karis_weight(c3);
    let avg = (c0 * w0 + c1 * w1 + c2 * w2 + c3 * w3) / max(w0 + w1 + w2 + w3, 1e-5);
    return vec4<f32>(bright_extract(avg, p.params1.x, p.params1.y), 1.0);
}

// 13-tap Jimenez downsample filter (eliminates fireflies & ringing across mip steps).
@fragment
fn fs_downsample(in: VsOut) -> @location(0) vec4<f32> {
    let dims = max(vec2<f32>(textureDimensions(t_src)), vec2<f32>(1.0));
    let tx = 1.0 / dims;
    let uv = in.uv;
    let a = textureSample(t_src, s_lin, uv + vec2<f32>(-2.0, -2.0) * tx).rgb;
    let b = textureSample(t_src, s_lin, uv + vec2<f32>( 0.0, -2.0) * tx).rgb;
    let c = textureSample(t_src, s_lin, uv + vec2<f32>( 2.0, -2.0) * tx).rgb;
    let d = textureSample(t_src, s_lin, uv + vec2<f32>(-1.0, -1.0) * tx).rgb;
    let e = textureSample(t_src, s_lin, uv + vec2<f32>( 1.0, -1.0) * tx).rgb;
    let f = textureSample(t_src, s_lin, uv + vec2<f32>(-2.0,  0.0) * tx).rgb;
    let g = textureSample(t_src, s_lin, uv).rgb;
    let h = textureSample(t_src, s_lin, uv + vec2<f32>( 2.0,  0.0) * tx).rgb;
    let i = textureSample(t_src, s_lin, uv + vec2<f32>(-1.0,  1.0) * tx).rgb;
    let j = textureSample(t_src, s_lin, uv + vec2<f32>( 1.0,  1.0) * tx).rgb;
    let k = textureSample(t_src, s_lin, uv + vec2<f32>(-2.0,  2.0) * tx).rgb;
    let l = textureSample(t_src, s_lin, uv + vec2<f32>( 0.0,  2.0) * tx).rgb;
    let m = textureSample(t_src, s_lin, uv + vec2<f32>( 2.0,  2.0) * tx).rgb;

    var out_c = g * 0.125;
    out_c += (a + c + k + m) * 0.03125;
    out_c += (b + f + h + l) * 0.0625;
    out_c += (d + e + i + j) * 0.125;
    return vec4<f32>(max(out_c, vec3<f32>(0.0)), 1.0);
}

// 9-tap 3x3 tent filter upsample (additively blended onto the previous mip level).
@fragment
fn fs_upsample(in: VsOut) -> @location(0) vec4<f32> {
    let dims = max(vec2<f32>(textureDimensions(t_src)), vec2<f32>(1.0));
    let tx = 1.0 / dims;
    let uv = in.uv;
    let a = textureSample(t_src, s_lin, uv + vec2<f32>(-1.0, -1.0) * tx).rgb;
    let b = textureSample(t_src, s_lin, uv + vec2<f32>( 0.0, -1.0) * tx).rgb;
    let c = textureSample(t_src, s_lin, uv + vec2<f32>( 1.0, -1.0) * tx).rgb;
    let d = textureSample(t_src, s_lin, uv + vec2<f32>(-1.0,  0.0) * tx).rgb;
    let e = textureSample(t_src, s_lin, uv).rgb;
    let f = textureSample(t_src, s_lin, uv + vec2<f32>( 1.0,  0.0) * tx).rgb;
    let g = textureSample(t_src, s_lin, uv + vec2<f32>(-1.0,  1.0) * tx).rgb;
    let h = textureSample(t_src, s_lin, uv + vec2<f32>( 0.0,  1.0) * tx).rgb;
    let i = textureSample(t_src, s_lin, uv + vec2<f32>( 1.0,  1.0) * tx).rgb;
    let out_c = (a + c + g + i + (b + d + f + h) * 2.0 + e * 4.0) * (1.0 / 16.0);
    return vec4<f32>(max(out_c, vec3<f32>(0.0)), 1.0);
}
"#;

pub(crate) const TONEMAP_SHADER_WGSL: &str = r#"
struct PostUniforms {
    params0: vec4<f32>, // exposure, bloom_strength, inv_gamma, direct_encode_srgb
    params1: vec4<f32>, // threshold, knee, fxaa_decode_srgb, 0
};

@group(0) @binding(0) var<uniform> p: PostUniforms;
@group(0) @binding(1) var t_hdr: texture_2d<f32>;
@group(0) @binding(2) var t_bloom: texture_2d<f32>;
@group(0) @binding(3) var s_lin: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32(i32(vid & 1u) * 4 - 1);
    let y = f32(i32((vid >> 1u) & 1u) * 4 - 1);
    var out: VsOut;
    out.clip_pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return out;
}

fn aces_tonemap(x: vec3<f32>) -> vec3<f32> {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb_ch(c: f32) -> f32 {
    if (c <= 0.0031308) {
        return c * 12.92;
    }
    return 1.055 * pow(c, 1.0 / 2.4) - 0.055;
}

fn linear_to_srgb(v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(linear_to_srgb_ch(v.r), linear_to_srgb_ch(v.g), linear_to_srgb_ch(v.b));
}

fn tonemap_core(uv: vec2<f32>) -> vec3<f32> {
    var hdr = max(textureSample(t_hdr, s_lin, uv).rgb, vec3<f32>(0.0));
    if (p.params0.y > 0.0) {
        hdr += max(textureSample(t_bloom, s_lin, uv).rgb, vec3<f32>(0.0)) * p.params0.y;
    }
    let mapped = aces_tonemap(hdr * p.params0.x);
    return pow(clamp(mapped, vec3<f32>(0.0), vec3<f32>(1.0)), vec3<f32>(p.params0.z));
}

@fragment
fn fs_tonemap_direct(in: VsOut) -> @location(0) vec4<f32> {
    var col = tonemap_core(in.uv);
    if (p.params0.w > 0.5) {
        col = linear_to_srgb(col);
    }
    return vec4<f32>(col, 1.0);
}

@fragment
fn fs_tonemap_fxaa_prep(in: VsOut) -> @location(0) vec4<f32> {
    let srgb = linear_to_srgb(tonemap_core(in.uv));
    let luma = dot(srgb, vec3<f32>(0.299, 0.587, 0.114));
    return vec4<f32>(srgb, luma);
}
"#;

pub(crate) const FXAA_SHADER_WGSL: &str = r#"
struct PostUniforms {
    params0: vec4<f32>,
    params1: vec4<f32>, // z = 1.0 when target_format is sRGB (convert sRGB -> linear)
};

@group(0) @binding(0) var<uniform> p: PostUniforms;
@group(0) @binding(1) var t_ldr: texture_2d<f32>;
@group(0) @binding(2) var s_lin: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32(i32(vid & 1u) * 4 - 1);
    let y = f32(i32((vid >> 1u) & 1u) * 4 - 1);
    var out: VsOut;
    out.clip_pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return out;
}

fn srgb_to_linear_ch(c: f32) -> f32 {
    if (c <= 0.04045) {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn srgb_to_linear(v: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(srgb_to_linear_ch(v.r), srgb_to_linear_ch(v.g), srgb_to_linear_ch(v.b));
}

@fragment
fn fs_fxaa(in: VsOut) -> @location(0) vec4<f32> {
    let dims = max(vec2<f32>(textureDimensions(t_ldr)), vec2<f32>(1.0));
    let tx = 1.0 / dims;
    let uv = in.uv;

    let c_m = textureSampleLevel(t_ldr, s_lin, uv, 0.0);
    let l_m = c_m.a;
    let l_n = textureSampleLevel(t_ldr, s_lin, uv + vec2<f32>( 0.0, -tx.y), 0.0).a;
    let l_s = textureSampleLevel(t_ldr, s_lin, uv + vec2<f32>( 0.0,  tx.y), 0.0).a;
    let l_w = textureSampleLevel(t_ldr, s_lin, uv + vec2<f32>(-tx.x,  0.0), 0.0).a;
    let l_e = textureSampleLevel(t_ldr, s_lin, uv + vec2<f32>( tx.x,  0.0), 0.0).a;

    let l_min = min(l_m, min(min(l_n, l_s), min(l_w, l_e)));
    let l_max = max(l_m, max(max(l_n, l_s), max(l_w, l_e)));
    let l_range = l_max - l_min;

    var out_srgb = c_m.rgb;
    if (l_range >= max(0.0312, l_max * 0.125)) {
        let l_nw = textureSampleLevel(t_ldr, s_lin, uv + vec2<f32>(-tx.x, -tx.y), 0.0).a;
        let l_ne = textureSampleLevel(t_ldr, s_lin, uv + vec2<f32>( tx.x, -tx.y), 0.0).a;
        let l_sw = textureSampleLevel(t_ldr, s_lin, uv + vec2<f32>(-tx.x,  tx.y), 0.0).a;
        let l_se = textureSampleLevel(t_ldr, s_lin, uv + vec2<f32>( tx.x,  tx.y), 0.0).a;

        let l_ns = l_n + l_s;
        let l_we = l_w + l_e;
        let sub_avg = (2.0 * (l_ns + l_we) + (l_nw + l_ne + l_sw + l_se)) * (1.0 / 12.0);
        let sub_c = clamp(abs(sub_avg - l_m) / l_range, 0.0, 1.0);
        let sub_s = (-2.0 * sub_c + 3.0) * sub_c * sub_c;
        let sub_blend = sub_s * sub_s * 0.75;

        let edge_h = abs(-2.0 * l_w + l_nw + l_sw)
            + abs(-2.0 * l_m + l_n + l_s) * 2.0
            + abs(-2.0 * l_e + l_ne + l_se);
        let edge_v = abs(-2.0 * l_n + l_nw + l_ne)
            + abs(-2.0 * l_m + l_w + l_e) * 2.0
            + abs(-2.0 * l_s + l_sw + l_se);
        let is_horiz = edge_h >= edge_v;

        let l1 = select(l_w, l_n, is_horiz);
        let l2 = select(l_e, l_s, is_horiz);
        let g1 = abs(l1 - l_m);
        let g2 = abs(l2 - l_m);
        let step_len = select(tx.x, tx.y, is_horiz);
        let neg_side = g1 >= g2;
        let signed_step = select(step_len, -step_len, neg_side);
        let l_edge = 0.5 * (select(l2, l1, neg_side) + l_m);
        let grad_thresh = 0.25 * max(g1, g2);

        var cur_uv = uv;
        if (is_horiz) {
            cur_uv.y += signed_step * 0.5;
        } else {
            cur_uv.x += signed_step * 0.5;
        }
        let step_tan = select(vec2<f32>(0.0, tx.y), vec2<f32>(tx.x, 0.0), is_horiz);

        var uv1 = cur_uv - step_tan;
        var uv2 = cur_uv + step_tan;
        var d1 = textureSampleLevel(t_ldr, s_lin, uv1, 0.0).a - l_edge;
        var d2 = textureSampleLevel(t_ldr, s_lin, uv2, 0.0).a - l_edge;
        var r1 = abs(d1) >= grad_thresh;
        var r2 = abs(d2) >= grad_thresh;
        for (var i = 0; i < 8; i = i + 1) {
            if (r1 && r2) {
                break;
            }
            if (!r1) {
                uv1 -= step_tan * 1.5;
                d1 = textureSampleLevel(t_ldr, s_lin, uv1, 0.0).a - l_edge;
                r1 = abs(d1) >= grad_thresh;
            }
            if (!r2) {
                uv2 += step_tan * 1.5;
                d2 = textureSampleLevel(t_ldr, s_lin, uv2, 0.0).a - l_edge;
                r2 = abs(d2) >= grad_thresh;
            }
        }
        let dist1 = select(uv.y - uv1.y, uv.x - uv1.x, is_horiz);
        let dist2 = select(uv2.y - uv.y, uv2.x - uv.x, is_horiz);
        let near1 = dist1 < dist2;
        let dist_near = min(dist1, dist2);
        let span = max(dist1 + dist2, 1e-5);
        let l_center_lt = l_m < l_edge;
        let good_span = select((d2 < 0.0) != l_center_lt, (d1 < 0.0) != l_center_lt, near1);
        let edge_blend = select(0.0, 0.5 - dist_near / span, good_span);
        let final_blend = max(sub_blend, edge_blend);

        var sample_uv = uv;
        if (is_horiz) {
            sample_uv.y += signed_step * final_blend;
        } else {
            sample_uv.x += signed_step * final_blend;
        }
        out_srgb = textureSampleLevel(t_ldr, s_lin, sample_uv, 0.0).rgb;
    }

    let out_col = select(out_srgb, srgb_to_linear(out_srgb), p.params1.z > 0.5);
    return vec4<f32>(out_col, 1.0);
}
"#;

/// Phase 263: panel backdrop blur. Downsample the tonemapped scene to
/// quarter resolution, then a separable 9-tap Gaussian (sigma from
/// `panel_blur::sigma_chain_px`); the HUD panel entry tints the result.
pub(crate) const PANEL_BLUR_SHADER_WGSL: &str = r#"
struct PostUniforms {
    params0: vec4<f32>,
    params1: vec4<f32>,
};

@group(0) @binding(0) var<uniform> p: PostUniforms;
@group(0) @binding(1) var t_src: texture_2d<f32>;
@group(0) @binding(2) var s_lin: sampler;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32(i32(vid & 1u) * 4 - 1);
    let y = f32(i32((vid >> 1u) & 1u) * 4 - 1);
    var out: VsOut;
    out.clip_pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return out;
}

@fragment
fn fs_copy(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(t_src, s_lin, in.uv);
}

@fragment
fn fs_down(in: VsOut) -> @location(0) vec4<f32> {
    let dims = max(vec2<f32>(textureDimensions(t_src)), vec2<f32>(1.0));
    let tx = 1.0 / dims;
    var c = textureSample(t_src, s_lin, in.uv + vec2<f32>(-0.5, -0.5) * tx).rgb;
    c += textureSample(t_src, s_lin, in.uv + vec2<f32>(0.5, -0.5) * tx).rgb;
    c += textureSample(t_src, s_lin, in.uv + vec2<f32>(-0.5, 0.5) * tx).rgb;
    c += textureSample(t_src, s_lin, in.uv + vec2<f32>(0.5, 0.5) * tx).rgb;
    return vec4<f32>(c * 0.25, 1.0);
}

fn gauss(uv: vec2<f32>, dir: vec2<f32>) -> vec3<f32> {
    let dims = max(vec2<f32>(textureDimensions(t_src)), vec2<f32>(1.0));
    let step = dir / dims;
    var c = textureSample(t_src, s_lin, uv).rgb * 0.227027;
    c += textureSample(t_src, s_lin, uv + step * 1.3846153).rgb * 0.3162162;
    c += textureSample(t_src, s_lin, uv - step * 1.3846153).rgb * 0.3162162;
    c += textureSample(t_src, s_lin, uv + step * 3.2307692).rgb * 0.0702703;
    c += textureSample(t_src, s_lin, uv - step * 3.2307692).rgb * 0.0702703;
    return c;
}

@fragment
fn fs_blur_h(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(gauss(in.uv, vec2<f32>(1.0, 0.0)), 1.0);
}

@fragment
fn fs_blur_v(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(gauss(in.uv, vec2<f32>(0.0, 1.0)), 1.0);
}
"#;

/// Owned offscreen HDR, depth, bloom mip chain, and optional FXAA LDR render targets.
struct PostTargets {
    width: u32,
    height: u32,
    hdr_msaa_view: Option<wgpu::TextureView>,
    hdr_resolve_view: wgpu::TextureView,
    /// The resolved HDR texture (Phase 76: copied for the water refraction).
    hdr_resolve_tex: wgpu::Texture,
    depth_view: wgpu::TextureView,
    bloom_views: Vec<wgpu::TextureView>,
    /// Bind group 0 = `hdr_resolve` (for bright pass), `1..` = `bloom_views[i - 1]` (for down/upsample).
    bloom_src_bgs: Vec<wgpu::BindGroup>,
    tonemap_bg: wgpu::BindGroup,
    /// Present when `active_aa == AaMode::Fxaa`: `(ldr_srgb_luma_view, fxaa_sample_bg)`.
    fxaa: Option<(wgpu::TextureView, wgpu::BindGroup)>,
    /// Phase 263: LDR scene copy + quarter-res blur ping-pong and their bind
    /// groups `(down, blur_h, blur_v, copy)` plus the HUD panel bind group.
    blur: BlurTargets,
}

/// Phase 263 targets (always allocated; the passes run only when a blur
/// panel is drawn, so the cost is the texture memory alone).
struct BlurTargets {
    ldr_view: wgpu::TextureView,
    blur_a_view: wgpu::TextureView,
    blur_b_view: wgpu::TextureView,
    down_bg: wgpu::BindGroup,
    blur_h_bg: wgpu::BindGroup,
    blur_v_bg: wgpu::BindGroup,
    copy_bg: wgpu::BindGroup,
    panel_bg: wgpu::BindGroup,
}

/// 3D HDR scene pipelines whose `multisample.count` depends on `AaMode` (`1` or `4`).
struct ScenePipelines {
    pipeline: wgpu::RenderPipeline,
    decal_pipeline: wgpu::RenderPipeline,
    sky_pipeline: wgpu::RenderPipeline,
    terrain_pipeline: wgpu::RenderPipeline,
    water_pipeline: wgpu::RenderPipeline,
    instanced_pipeline: wgpu::RenderPipeline,
    /// Phase 202: translucent construction ghosts (FA `SeraphimBuild`): a depth-only pass of the
    /// instanced shader, then the colour pass alpha-blended on that depth (only the nearest
    /// surface blends, as FA's `SeraphimBuildDepth` pre-pass does).
    ghost_depth_pipeline: wgpu::RenderPipeline,
    ghost_pipeline: wgpu::RenderPipeline,
    shield_pipeline: wgpu::RenderPipeline,
    vfx_pipeline: wgpu::RenderPipeline,
    /// Phase 78: compute-pool particle quads (`vs_particle`, instanced, indirect).
    vfx_particle_pipeline: wgpu::RenderPipeline,
}

/// Phase 62: grow-only reusable GPU vertex/index buffer pair (avoids per-frame buffer alloc/free).
struct DynamicMeshBuf {
    vb: wgpu::Buffer,
    vb_cap: u64,
    ib: wgpu::Buffer,
    ib_cap: u64,
    index_count: u32,
    /// Phase 74: `(first_index, index_count, base_vertex)` per uploaded segment.
    ranges: Vec<(u32, u32, i32)>,
}

impl DynamicMeshBuf {
    fn upload<V: bytemuck::Pod>(
        slot: &mut Option<Self>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[V],
        indices: &[u32],
        label: &'static str,
    ) {
        if vertices.is_empty() || indices.is_empty() {
            if let Some(buf) = slot.as_mut() {
                buf.index_count = 0;
            }
            return;
        }
        let vbytes: &[u8] = bytemuck::cast_slice(vertices);
        let ibytes: &[u8] = bytemuck::cast_slice(indices);
        let vneed = vbytes.len() as u64;
        let ineed = ibytes.len() as u64;
        if let Some(buf) = slot.as_mut() {
            if vneed > buf.vb_cap {
                let cap = vneed.next_power_of_two().max(4096);
                buf.vb = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: cap,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                buf.vb_cap = cap;
            }
            if ineed > buf.ib_cap {
                let cap = ineed.next_power_of_two().max(2048);
                buf.ib = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: cap,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                buf.ib_cap = cap;
            }
            queue.write_buffer(&buf.vb, 0, vbytes);
            queue.write_buffer(&buf.ib, 0, ibytes);
            buf.index_count = indices.len() as u32;
            buf.ranges.clear();
            buf.ranges.push((0, indices.len() as u32, 0));
        } else {
            let vcap = vneed.next_power_of_two().max(4096);
            let icap = ineed.next_power_of_two().max(2048);
            let vb = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: vcap,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let ib = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: icap,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&vb, 0, vbytes);
            queue.write_buffer(&ib, 0, ibytes);
            *slot = Some(Self {
                vb,
                vb_cap: vcap,
                ib,
                ib_cap: icap,
                index_count: indices.len() as u32,
                ranges: vec![(0, indices.len() as u32, 0)],
            });
        }
    }

    /// Phase 74: uploads consecutive `(vertices, local indices)` segments without merging them
    /// on the CPU; each segment is drawn with its own `base_vertex`.
    fn upload_segments<V: bytemuck::Pod>(
        slot: &mut Option<Self>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        segs: &[(&[V], &[u32])],
        label: &'static str,
        pool: Option<&crate::jobs::WorkerPool>,
    ) {
        let vsize = std::mem::size_of::<V>() as u64;
        let vtotal: u64 = segs.iter().map(|(v, _)| v.len() as u64).sum();
        let itotal: u64 = segs.iter().map(|(_, i)| i.len() as u64).sum();
        if vtotal == 0 || itotal == 0 {
            if let Some(buf) = slot.as_mut() {
                buf.index_count = 0;
                buf.ranges.clear();
            }
            return;
        }
        let vneed = vtotal * vsize;
        let ineed = itotal * 4;
        let make = |size: u64, usage: wgpu::BufferUsages| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage: usage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let buf = slot.get_or_insert_with(|| Self {
            vb: make(4096, wgpu::BufferUsages::VERTEX),
            vb_cap: 4096,
            ib: make(2048, wgpu::BufferUsages::INDEX),
            ib_cap: 2048,
            index_count: 0,
            ranges: Vec::new(),
        });
        if vneed > buf.vb_cap {
            buf.vb_cap = vneed.next_power_of_two().max(4096);
            buf.vb = make(buf.vb_cap, wgpu::BufferUsages::VERTEX);
        }
        if ineed > buf.ib_cap {
            buf.ib_cap = ineed.next_power_of_two().max(2048);
            buf.ib = make(buf.ib_cap, wgpu::BufferUsages::INDEX);
        }
        buf.ranges.clear();
        let (mut voff, mut ioff) = (0u64, 0u64);
        let mut vparts: Vec<&[u8]> = Vec::with_capacity(segs.len());
        let mut iparts: Vec<&[u8]> = Vec::with_capacity(segs.len());
        for (v, i) in segs {
            if v.is_empty() || i.is_empty() {
                continue;
            }
            vparts.push(bytemuck::cast_slice(v));
            iparts.push(bytemuck::cast_slice(i));
            buf.ranges.push((ioff as u32, i.len() as u32, voff as i32));
            voff += v.len() as u64;
            ioff += i.len() as u64;
        }
        crate::gpu_cull::write_segments(queue, &buf.vb, 0, &vparts, pool);
        crate::gpu_cull::write_segments(queue, &buf.ib, 0, &iparts, pool);
        buf.index_count = ioff as u32;
    }

    #[inline]
    fn active(&self) -> Option<(&wgpu::Buffer, &wgpu::Buffer, u32)> {
        (self.index_count > 0).then_some((&self.vb, &self.ib, self.index_count))
    }
}

/// One CPU-path unit batch: template vertex / index buffers, index count, material, instance
/// buffer and instance count.
type UnitBatchGpu = (wgpu::Buffer, wgpu::Buffer, u32, wgpu::BindGroup, wgpu::Buffer, u32);

pub(crate) struct GpuSceneResources {
    scene_pipes: ScenePipelines,
    /// Phase 75: cascaded shadow-map caster pipelines + per-cascade matrices.
    casters: crate::shadows::CasterPipelines,
    hud_pipeline: wgpu::RenderPipeline,
    /// Phase 141: strategic icons (FA overlay tint, nearest sampling).
    strat_icon_pipeline: wgpu::RenderPipeline,
    bright_pipeline: wgpu::RenderPipeline,
    downsample_pipeline: wgpu::RenderPipeline,
    upsample_pipeline: wgpu::RenderPipeline,
    tonemap_direct_pipeline: wgpu::RenderPipeline,
    tonemap_fxaa_prep_pipeline: wgpu::RenderPipeline,
    fxaa_pipeline: wgpu::RenderPipeline,
    /// Phase 263: panel backdrop-blur pipelines.
    blur_down_pipeline: wgpu::RenderPipeline,
    blur_h_pipeline: wgpu::RenderPipeline,
    blur_v_pipeline: wgpu::RenderPipeline,
    ldr_copy_pipeline: wgpu::RenderPipeline,
    panel_blur_pipeline: wgpu::RenderPipeline,
    target_format: wgpu::TextureFormat,

    /// Saved layouts/shaders so switching `AaMode` (`1` <-> `4` MSAA) rebuilds only 3D pipelines.
    mat_pl: wgpu::PipelineLayout,
    decal_pl: wgpu::PipelineLayout,
    /// Decal layout of the cascaded variant (adds the shadow group).
    decal_shadow_pl: wgpu::PipelineLayout,
    sky_pl: wgpu::PipelineLayout,
    terrain_pl: wgpu::PipelineLayout,
    water_pl: wgpu::PipelineLayout,
    inst_pl: wgpu::PipelineLayout,
    uniform_only_pl: wgpu::PipelineLayout,
    vfx_pl: wgpu::PipelineLayout,
    scene_shader: wgpu::ShaderModule,
    decal_shader: wgpu::ShaderModule,
    sky_shader: wgpu::ShaderModule,
    terrain_shader: wgpu::ShaderModule,
    water_shader: wgpu::ShaderModule,
    inst_shader: wgpu::ShaderModule,
    shield_shader: wgpu::ShaderModule,
    vfx_shader: wgpu::ShaderModule,

    /// 3-entry layout (uniform, albedo, sampler) for decals & HUD.
    bind_group_layout: wgpu::BindGroupLayout,
    /// 4-entry layout (uniform, albedo, sampler, linear Rg8Unorm spec+glow) for units/props/scene.
    mat_bgl: wgpu::BindGroupLayout,
    default_spec_glow_view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    overlay_mat_bind_group: wgpu::BindGroup,
    overlay_bind_group: wgpu::BindGroup,
    minimap_bind_group: wgpu::BindGroup,
    hud_icons_bind_group: wgpu::BindGroup,
    hud_font_bind_group: wgpu::BindGroup,
    /// U-35: the HUD's fallback glyph cache texture and the `(fonts, generation)` it holds.
    hud_glyph_bind_group: wgpu::BindGroup,
    hud_glyph_key: Option<(usize, u64)>,
    strat_icons_bind_group: wgpu::BindGroup,
    uniform_only_bg: wgpu::BindGroup,
    vfx_bgl: wgpu::BindGroupLayout,
    vfx_bind_group: wgpu::BindGroup,
    /// Phase 191: the FA effect texture array was uploaded into these resources (a renderer
    /// sharing a unit cache with an earlier one still needs its own upload).
    vfx_array_set: bool,
    /// Phase 191: the strategic icon atlas was uploaded into these resources.
    strat_icons_set: bool,

    post_single_bgl: wgpu::BindGroupLayout,
    tonemap_bgl: wgpu::BindGroupLayout,
    post_uniform_buf: wgpu::Buffer,
    post: PostTargets,
    target_is_srgb: bool,
    msaa4_supported: bool,
    bloom_enabled: bool,
    active_aa: AaMode,
    gamma: f32,
    bloom_strength: f32,

    bone_bgl: wgpu::BindGroupLayout,
    bone_buf: wgpu::Buffer,
    bone_buf_cap: usize,
    bone_bind_group: wgpu::BindGroup,

    fow_tex: wgpu::Texture,

    shadow_view: wgpu::TextureView,
    shadow_bind_group: wgpu::BindGroup,
    shadow_bgl: wgpu::BindGroupLayout,
    /// Active quality; `Off` skips the shadow pass and renders with the pre-Phase-75 shaders.
    shadow_quality: ShadowQuality,
    /// Cascade layout of `shadow_quality` (`None` = off).
    csm_cfg: Option<crate::shadows::CascadeConfig>,
    /// Receiver uniform ([`crate::shadows::CsmUniform`], `@group(1) @binding(2)`).
    csm_buf: wgpu::Buffer,
    /// Caster / receiver box (terrain + headroom); `None` = no shadows can be fitted.
    shadow_bounds: Option<crate::shadows::ShadowBounds>,
    /// Cascades fitted by the last [`Self::update_camera`].
    cascades: crate::shadows::ShadowCascades,
    /// Terrain indices re-ordered into XZ chunks for per-cascade caster culling.
    terrain_chunks: Option<(wgpu::Buffer, Vec<crate::shadows::TerrainChunk>)>,
    /// CPU cull path: per-cascade unit instance batches (`None` = cast `unit_batches` into
    /// every cascade, e.g. callers that set batches directly).
    shadow_unit_batches: Option<Vec<Vec<UnitBatchGpu>>>,
    /// Cached [`shadow_uniform_params`] output, written into uniforms each frame.
    shadow_params: [f32; 4],
    sky_vb: wgpu::Buffer,
    sky_bind_group: Option<wgpu::BindGroup>,
    sky_fallback_bg: wgpu::BindGroup,

    sampler_clamp: wgpu::Sampler,
    sampler_repeat: wgpu::Sampler,
    uniform_buf: wgpu::Buffer,

    vertex_buf: wgpu::Buffer,
    index_buf: wgpu::Buffer,
    index_count: u32,
    terrain_bind_group: Option<wgpu::BindGroup>,

    water_draw: Option<(wgpu::Buffer, wgpu::Buffer, u32, wgpu::BindGroup)>,
    /// Phase 76: active water quality, its GPU path (`None` when off or the map is dry), the
    /// CPU-side water data to (re)build it from, and the terrain layout its pipelines use.
    water_quality: WaterQuality,
    water2: Option<crate::water::WaterGpu>,
    water_src: Option<Box<WaterSource>>,
    terrain_bgl: wgpu::BindGroupLayout,
    /// Whether the last [`Self::update_camera`] saw water (reflection pass + split main pass).
    water_visible: bool,
    /// Phase 76 wake ribbons and the tracker revision they were built from.
    wake_mesh: Option<DynamicMeshBuf>,
    pub wake_rev: u64,
    /// Phase 153: this frame's shoreline wave sprites.
    shore_mesh: Option<DynamicMeshBuf>,
    /// Phase 153: contact-shadow blobs (shadows off only; [`crate::contact_shadows`]).
    contact_mesh: Option<DynamicMeshBuf>,
    /// Construction sites / build grids: overlay lines that really alpha-blend (the plain
    /// overlay pipeline reads vertex alpha as specular strength), drawn with the decal pipeline
    /// and a white texel.
    soft_overlay: Option<DynamicMeshBuf>,
    soft_overlay_bg: wgpu::BindGroup,
    shore_scratch: Vec<crate::shore_waves::WaveSprite>,
    /// Phase 76: reflection view of the last unit upload: GPU cull view index, or CPU batches.
    refl_cull_view: Option<u32>,
    refl_unit_batches: Option<Vec<UnitBatchGpu>>,
    /// Shadow cascade views in the last GPU cull upload (views `1..=n`).
    cull_shadow_views: u32,
    decal_batches: Vec<(wgpu::Buffer, wgpu::Buffer, u32, wgpu::BindGroup)>,
    /// Phase 41: dynamic decal textures (bind groups) and geometry per kind, plus the
    /// tracker revision the geometry was built from.
    dyn_decal_bgs: Vec<Option<wgpu::BindGroup>>,
    dyn_decal_geo: Vec<Option<(wgpu::Buffer, wgpu::Buffer, u32)>>,
    /// Per decal kind: the tracker's `kind_rev` last uploaded.
    pub dyn_decal_rev: [u64; crate::decals::KINDS],
    /// Phase 219: FA's tarmac pads — texture paths, their bind groups (`None`: not in the
    /// install), the geometry per texture, and the (pad revision, camera fade) last uploaded.
    tarmac_textures: Vec<String>,
    tarmac_bgs: Vec<Option<wgpu::BindGroup>>,
    tarmac_geo: Vec<Option<(wgpu::Buffer, wgpu::Buffer, u32)>>,
    pub tarmac_key: (u64, u64),
    /// The map's pad textures were loaded (once per match).
    pub tarmac_preloaded: bool,
    /// Issue #50: the match window's late tarmac textures (`None`: decoded in the frame, so an
    /// offscreen picture has every pad).
    pub(crate) tarmac_late: Option<crate::tarmacs::LateTextures>,
    /// Phase 153: [`crate::tree_fx::TreeFx::revision`] of the uploaded felled trees.
    pub trees_rev: u64,
    static_overlay: Option<(wgpu::Buffer, wgpu::Buffer, u32)>,
    /// Phase 77: props as LOD-chained cull records (GPU indirect or per-view CPU batches).
    props: PropDraw,
    /// Phase 77: kept fraction of icon-faded meshes this frame (`< 1` = mesh → icon fade:
    /// unit shadow casters take the dithering caster pipeline).
    unit_mesh_fade: f32,
    device: wgpu::Device,
    /// Eye of the last [`Self::update_camera`] (prop LOD distances).
    last_eye: [f32; 3],
    unit_batches: Vec<UnitBatchGpu>,
    /// Phase 202: translucent construction ghosts (FA `SeraphimBuild`), drawn after the units.
    ghost_batches: Vec<UnitBatchGpu>,
    /// Phase 220: FA's `PhaseShield` shells (personal shields on the owner's mesh).
    phase_batches: Vec<UnitBatchGpu>,
    /// Phase 220: FA shield bubbles and impact sections ([`crate::shield_fx`]).
    shield_fx: crate::shield_fx::ShieldGpu,
    /// Phase 74: compute-shader frustum + LOD culling into indirect draws (`None` = CPU
    /// fallback through `unit_batches`), and whether this frame's units went through it.
    unit_cull: Option<crate::gpu_cull::GpuCuller>,
    unit_cull_active: bool,
    /// Phase 78: compute particle pool (`None` = CPU fallback through `vfx_draw`) and the
    /// counters of the pool that fed it last.
    particles: Option<crate::gpu_particles::GpuParticlePool>,
    particle_stats: crate::vfx::PoolStats,
    /// Adapter supports non-zero `base_vertex` (segmented dynamic overlay uploads).
    base_vertex_ok: bool,
    shield_mesh: (wgpu::Buffer, wgpu::Buffer, u32),
    shield_instances: Option<(wgpu::Buffer, u32)>,
    vfx_draw: Option<DynamicMeshBuf>,
    dynamic: Option<DynamicMeshBuf>,

    hud_strat_icons: Option<(wgpu::Buffer, wgpu::Buffer, u32)>,
    hud_minimap: Option<DynamicMeshBuf>,
    hud_bg: Option<DynamicMeshBuf>,
    /// Phase 263: panel fills drawn over the blurred backdrop.
    hud_blur: Option<DynamicMeshBuf>,
    hud_icons: Option<DynamicMeshBuf>,
    hud_text: Option<DynamicMeshBuf>,
    hud_ttf: Option<DynamicMeshBuf>,
    /// U-35: HUD glyphs from the fallback font chain (drawn after `hud_ttf`).
    hud_glyph: Option<DynamicMeshBuf>,
    /// Phase 74: minimap dot layers (uploaded when their ids change) and where they are drawn
    /// inside the foreground pass: `(fg index position, first index, count, base vertex)`.
    hud_dots: Option<DynamicMeshBuf>,
    hud_dot_ids: Vec<u64>,
    hud_dot_draws: Vec<(u32, u32, u32, i32)>,

    lighting: ScMapLighting,
    map_size: [f32; 2],
    water_levels: [f32; 3],
    last_view_proj: [[f32; 4]; 4],
    /// Phase 194: the scene uniforms of the last [`GpuSceneResources::update_camera`]; every
    /// [`GpuSceneResources::encode_draw`] rewrites them with the current shader clock
    /// (`eye_pos.w`), so water, wakes, sky cirrus and shields animate with a fixed camera.
    last_uniforms: Uniforms,
    start_time: Instant,
    /// Pinned shader clock (tests; `FARUST_FIXED_TIME` does the same from the environment).
    fixed_time: Option<f32>,
    queue: wgpu::Queue,
    /// Counters of the last [`GpuSceneResources::encode_draw`] call.
    draw_stats: std::cell::Cell<DrawStats>,
    /// Optional render-pass timestamp queries (needs `Features::TIMESTAMP_QUERY`).
    gpu_timer: Option<GpuTimer>,
    /// Phase 94: low-end profile, window size, current 3D render scale and its controller,
    /// frame counter of the half-rate passes, whether the cached shadow atlas / reflection
    /// image can be reused, and cascades fitted on a frame that skipped the shadow pass.
    low_end: crate::low_end::RenderProfile,
    out_size: (u32, u32),
    render_scale: f32,
    governor: crate::low_end::FrameGovernor,
    frame_no: u64,
    shadow_valid: bool,
    refl_valid: bool,
    pending_cascades: Option<crate::shadows::ShadowCascades>,
    /// Phase 188: ground darkness map of the terrain (content-unit rim light).
    ground_luma: Option<std::sync::Arc<crate::content_look::GroundLuma>>,
}

/// Phase 76: what the water path is (re)built from: the map's water data, its water ramp and
/// the sky cubemap faces (fallback when the map's water cubemap is missing).
type WaterSource = (crate::scene::WaterExtData, RgbaImage, Option<[RgbaImage; 6]>);

/// Per-frame draw counters (for `bench-render` and the F10 overlay).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DrawStats {
    pub draw_calls: u32,
    pub instances: u64,
    pub triangles: u64,
    /// Unit/wreck/projectile instanced batches in the main pass.
    pub unit_batches: u32,
    pub unit_instances: u64,
    /// Phase 74: GPU-culled indirect unit draws (their instance / triangle counts live on the
    /// GPU and are not in `instances` / `triangles`) and the records they were culled from.
    pub indirect_draws: u32,
    pub cull_candidates: u64,
    /// Phase 75: cascades rendered and caster draws issued into them (all kinds).
    pub shadow_cascades: u32,
    pub shadow_draws: u32,
    /// Phase 76: draws issued into the water reflection pass (0 = no pass this frame).
    pub reflection_draws: u32,
}

impl DrawStats {
    #[inline]
    fn add(&mut self, index_count: u32, instances: u32) {
        self.draw_calls += 1;
        self.instances += u64::from(instances);
        self.triangles += u64::from(index_count / 3) * u64::from(instances);
    }
}

/// Render-pass GPU timing via timestamp queries:
/// `[shadow begin, shadow end, scene begin, scene end, post begin, post end, reflection begin,
/// reflection end]`.
/// One readback is in flight at a time; frames encoded while it is pending are not timed.
pub(crate) struct GpuTimer {
    query_set: wgpu::QuerySet,
    resolve_buf: wgpu::Buffer,
    readback: wgpu::Buffer,
    period_ns: f32,
    /// 0 = idle, 1 = written this frame (awaiting map request), 2 = map requested, 3 = mapped.
    state: Arc<std::sync::atomic::AtomicU8>,
    shadow_written: std::cell::Cell<bool>,
    /// Phase 76: the water reflection pass wrote queries 6 / 7 this frame.
    refl_written: std::cell::Cell<bool>,
    /// Phase 78: the particle compute pass wrote queries 8 / 9 this frame.
    particles_written: std::cell::Cell<bool>,
    last_particles_ms: std::cell::Cell<f64>,
    last_ms: std::cell::Cell<Option<(f64, f64)>>,
    /// Phase 76: reflection pass GPU time of the last timed frame (part of `last_ms.1`).
    last_refl_ms: std::cell::Cell<f64>,
    /// Phase 94: whole-frame GPU time (see [`gpu_frame_span_ms`]): from the start of
    /// the frame's first pass (query 10, culling included) to the end of the post / HUD
    /// pass (query 5); on Metal (query 10 unwritten) from the earliest written pass begin.
    last_span_ms: std::cell::Cell<f64>,
}

impl GpuTimer {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("gpu_timer_qs"),
            ty: wgpu::QueryType::Timestamp,
            count: 11,
        });
        let resolve_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu_timer_resolve"),
            size: 96,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu_timer_readback"),
            size: 96,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Some(Self {
            query_set,
            resolve_buf,
            readback,
            period_ns: queue.get_timestamp_period(),
            state: Arc::new(std::sync::atomic::AtomicU8::new(0)),
            shadow_written: std::cell::Cell::new(false),
            refl_written: std::cell::Cell::new(false),
            particles_written: std::cell::Cell::new(false),
            last_particles_ms: std::cell::Cell::new(0.0),
            last_ms: std::cell::Cell::new(None),
            last_refl_ms: std::cell::Cell::new(0.0),
            last_span_ms: std::cell::Cell::new(0.0),
        })
    }

    fn idle(&self) -> bool {
        self.state.load(std::sync::atomic::Ordering::Acquire) == 0
    }
}

/// Whole-frame GPU time (ms) from one resolved timestamp readback (SEB-119).
///
/// Query layout: 0/1 shadow, 2/3 scene, 4/5 post, 6/7 reflection, 8/9 particles, 10 frame
/// start. The span runs from the earliest written begin sample to the latest written end
/// sample. Scene (2/3) and post (4/5) always run on a timed frame; the other pairs only
/// when their pass ran (their slots otherwise hold an older frame's samples). Query 10
/// (the empty frame-start pass) is earliest where the backend writes it, so this equals
/// `ts[5] − ts[10]` there; Metal never writes a timestamp for the empty pass (it resolves
/// to 0), so a zero there means "no sample" and the earliest real pass begin is used —
/// without this the span was the GPU timestamp counter uptime (~1e7 "ms" on macOS).
/// Returns 0 when no begin sample was written.
pub(crate) fn gpu_frame_span_ms(
    ts: &[u64; 11],
    shadow_written: bool,
    refl_written: bool,
    particles_written: bool,
    period_ns: f32,
) -> f64 {
    let mut start = u64::MAX;
    for b in [ts[10], ts[2], ts[4]]
        .into_iter()
        .chain(shadow_written.then_some(ts[0]))
        .chain(refl_written.then_some(ts[6]))
        .chain(particles_written.then_some(ts[8]))
    {
        if b != 0 {
            start = start.min(b);
        }
    }
    if start == u64::MAX {
        return 0.0;
    }
    let mut end = 0u64;
    for e in [ts[3], ts[5]]
        .into_iter()
        .chain(shadow_written.then_some(ts[1]))
        .chain(refl_written.then_some(ts[7]))
        .chain(particles_written.then_some(ts[9]))
    {
        end = end.max(e);
    }
    end.saturating_sub(start) as f64 * f64::from(period_ns) / 1e6
}

/// The GPU frame time to report and to drive dynamic resolution with (SEB-119): the
/// whole-frame span when the timer produced one, else the shadow + main sum (a timer
/// hiccup leaves the span at 0 while the per-pass sum still has data). Never `max`: on
/// Metal the per-pass windows overlap (stage-boundary sampling), so their sum exceeds the
/// true span.
pub(crate) fn gpu_frame_ms(span_ms: f64, shadow_main_sum_ms: f64) -> f64 {
    if span_ms > 0.0 { span_ms } else { shadow_main_sum_ms }
}

#[cfg(test)]
mod gpu_timer_tests {
    use super::{gpu_frame_ms, gpu_frame_span_ms};

    /// Query 10 written and earliest (Vulkan): the span is `ts[5] − ts[10]`, as before.
    #[test]
    fn span_uses_frame_start_query_when_written() {
        // shadow 1..3, scene 4..10, post 11..13, frame start 0.5 (ms in ticks, period 1).
        let ts = [1_000_000, 3_000_000, 4_000_000, 10_000_000, 11_000_000, 13_000_000, 0, 0, 0, 0, 500_000];
        assert!((gpu_frame_span_ms(&ts, true, false, false, 1.0) - 12.5).abs() < 1e-9);
        // Intel period (83.333 ns) scales the same tick delta.
        let intel = gpu_frame_span_ms(&ts, true, false, false, 83.333);
        assert!((intel - 12.5 * f64::from(83.333f32)).abs() < 1e-6, "{intel}");
    }

    /// SEB-119 repro: Metal never writes query 10 (resolves to 0), so the span must run
    /// from the earliest real pass begin — not from 0 (which reported the ~1e7 ms GPU
    /// uptime). Captured on an M2: shadow 2.7, scene 38.6, post 38.5, refl 5.2 ms.
    #[test]
    fn span_ignores_unwritten_frame_start_query() {
        let ts = [
            10291562674458,
            10291565391208,
            10291564113625,
            10291602669083,
            10291564712666,
            10291603236000,
            10291564036291,
            10291569281291,
            10291563061875,
            10291563857416,
            0,
        ];
        let span = gpu_frame_span_ms(&ts, true, true, true, 1.0);
        let expect = (10291603236000u64 - 10291562674458u64) as f64 / 1e6;
        assert!((span - expect).abs() < 1e-9, "span={span} expect={expect}");
        assert!(span > 40.0 && span < 41.0, "span={span}");
    }

    /// Passes that did not run this frame are skipped even when their slots hold stale
    /// nonzero samples from an older frame.
    #[test]
    fn span_skips_unwritten_passes() {
        let ts = [
            9_000_000, // stale shadow begin (shadows off this frame)
            9_500_000, // stale shadow end
            4_000_000, 10_000_000, 11_000_000, 13_000_000, 0, 0, 0, 0, 0, // Metal: no frame-start sample
        ];
        assert!((gpu_frame_span_ms(&ts, false, false, false, 1.0) - 9.0).abs() < 1e-9);
    }

    #[test]
    fn span_without_samples_is_zero() {
        assert_eq!(gpu_frame_span_ms(&[0; 11], true, true, true, 1.0), 0.0);
        // Inverted (end before begin) saturates to 0 rather than wrapping.
        let mut ts = [0u64; 11];
        ts[2] = 10_000_000;
        ts[3] = 9_000_000;
        ts[4] = 11_000_000;
        ts[5] = 9_500_000;
        assert_eq!(gpu_frame_span_ms(&ts, false, false, false, 1.0), 0.0);
    }

    /// The span wins whenever the timer produced one (on Metal the per-pass sum
    /// double-counts overlapping windows); the sum is only a hiccup fallback.
    #[test]
    fn frame_time_prefers_span_over_sum() {
        assert_eq!(gpu_frame_ms(40.6, 85.0), 40.6);
        assert_eq!(gpu_frame_ms(0.0, 9.5), 9.5);
        assert_eq!(gpu_frame_ms(0.0, 0.0), 0.0);
    }
}

fn upload_spec_glow_2d(device: &wgpu::Device, queue: &wgpu::Queue, sg: &SpecGlowMap, label: &str) -> wgpu::TextureView {
    let size = wgpu::Extent3d { width: sg.width.max(1), height: sg.height.max(1), depth_or_array_layers: 1 };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rg8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &sg.pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(2 * size.width),
            rows_per_image: Some(size.height),
        },
        size,
    );
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

fn upload_texture_2d(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    img: &RgbaImage,
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    let size = wgpu::Extent3d { width: img.width.max(1), height: img.height.max(1), depth_or_array_layers: 1 };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &img.pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * size.width),
            rows_per_image: Some(size.height),
        },
        size,
    );
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

/// Phase 219: an RGBA8 image (capped to the low-end texture size) with its full box-filtered
/// mip chain, built off the frame thread ([`crate::tarmacs::decode_textures`]).
pub(crate) struct MippedRgba {
    pub base: RgbaImage,
    pub mips: Vec<(Vec<u8>, u32, u32)>,
}

impl MippedRgba {
    pub(crate) fn new(img: &RgbaImage) -> Self {
        let base = capped_rgba(img).into_owned();
        let (w, h) = (base.width.max(1), base.height.max(1));
        let mips = rgba_mip_chain(&base.pixels, w, h, mip_level_count(w, h));
        Self { base, mips }
    }

    /// [`Self::new`] for blended decals: each level's colour is the alpha-weighted mean of the
    /// four texels above, so the (arbitrary) colour of transparent texels does not bleed into
    /// the visible ones (a plain box filter greyed sparse decals such as flowers and pebbles).
    pub(crate) fn new_decal(img: &RgbaImage) -> Self {
        let base = capped_rgba(img).into_owned();
        let (w, h) = (base.width.max(1), base.height.max(1));
        let mips = rgba_mip_chain_weighted(&base.pixels, w, h, mip_level_count(w, h));
        Self { base, mips }
    }
}

/// Phase 219: a 2D texture with its mip chain (tarmac pads are 1024² and seen from up to
/// ~165 m, where a single level aliases and reads the whole image).
fn upload_texture_2d_mipped(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    img: &MippedRgba,
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    let (w, h) = (img.base.width.max(1), img.base.height.max(1));
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1 + img.mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let write = |level: u32, pixels: &[u8], lw: u32, lh: u32| {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: level,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * lw), rows_per_image: Some(lh) },
            wgpu::Extent3d { width: lw, height: lh, depth_or_array_layers: 1 },
        );
    };
    write(0, &img.base.pixels, w, h);
    for (k, (pixels, lw, lh)) in img.mips.iter().enumerate() {
        write(k as u32 + 1, pixels, *lw, *lh);
    }
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

fn upload_texture_2d_array(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layers: &[RgbaImage],
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    let w = layers.first().map(|i| i.width).unwrap_or(1).max(1);
    let h = layers.first().map(|i| i.height).unwrap_or(1).max(1);
    let count = layers.len().max(1) as u32;
    // Phase 178: a full mip chain. The terrain samples up to 21 array layers per pixel with
    // implicit derivatives; without mips every distant pixel read the full-size level, which
    // thrashed the texture cache (on an Adreno X1-85 the main pass cost ~2.7x more per pixel
    // zoomed out than up close). Box-filtered in the stored (gamma) values, like FA's DDS mips.
    let levels = mip_level_count(w, h);
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: count },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let chains: Vec<Vec<(Vec<u8>, u32, u32)>> = std::thread::scope(|sc| {
        let jobs: Vec<_> =
            layers.iter().map(|img| sc.spawn(move || rgba_mip_chain(&img.pixels, w, h, levels))).collect();
        jobs.into_iter().map(|j| j.join().unwrap_or_default()).collect()
    });
    for (idx, img) in layers.iter().enumerate() {
        let write = |level: u32, pixels: &[u8], lw: u32, lh: u32| {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: level,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: idx as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                pixels,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * lw), rows_per_image: Some(lh) },
                wgpu::Extent3d { width: lw, height: lh, depth_or_array_layers: 1 },
            );
        };
        write(0, &img.pixels, w, h);
        for (k, (pixels, lw, lh)) in chains.get(idx).map(|c| c.as_slice()).unwrap_or(&[]).iter().enumerate() {
            write(k as u32 + 1, pixels, *lw, *lh);
        }
    }
    tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        array_layer_count: Some(count),
        ..Default::default()
    })
}

/// Phase 178: mip levels of a full chain down to 1x1.
fn mip_level_count(w: u32, h: u32) -> u32 {
    32 - w.max(h).max(1).leading_zeros()
}

/// Phase 178: levels 1..`levels` of an RGBA8 image (level 0 excluded), each a 2x2 box filter of
/// the one above (odd edges clamp); sizes follow wgpu's `max(1, size >> level)`.
fn rgba_mip_chain(pixels: &[u8], w: u32, h: u32, levels: u32) -> Vec<(Vec<u8>, u32, u32)> {
    let mut out: Vec<(Vec<u8>, u32, u32)> = Vec::with_capacity(levels.saturating_sub(1) as usize);
    if pixels.len() < (w as usize) * (h as usize) * 4 {
        return out;
    }
    for _ in 1..levels {
        let (src, sw, sh) = match out.last() {
            Some((p, lw, lh)) => (p.as_slice(), *lw, *lh),
            None => (pixels, w, h),
        };
        let (nw, nh) = ((sw / 2).max(1), (sh / 2).max(1));
        let mut dst = vec![0u8; nw as usize * nh as usize * 4];
        let row = sw as usize * 4;
        for y in 0..nh as usize {
            let y0 = (2 * y).min(sh as usize - 1) * row;
            let y1 = (2 * y + 1).min(sh as usize - 1) * row;
            for x in 0..nw as usize {
                let x0 = (2 * x).min(sw as usize - 1) * 4;
                let x1 = (2 * x + 1).min(sw as usize - 1) * 4;
                let d = (y * nw as usize + x) * 4;
                for c in 0..4 {
                    let sum = u32::from(src[y0 + x0 + c])
                        + u32::from(src[y0 + x1 + c])
                        + u32::from(src[y1 + x0 + c])
                        + u32::from(src[y1 + x1 + c]);
                    dst[d + c] = ((sum + 2) / 4) as u8;
                }
            }
        }
        out.push((dst, nw, nh));
    }
    out
}

/// [`rgba_mip_chain`] with alpha-weighted colour (alpha itself is the plain mean): see
/// [`MippedRgba::new_decal`].
fn rgba_mip_chain_weighted(pixels: &[u8], w: u32, h: u32, levels: u32) -> Vec<(Vec<u8>, u32, u32)> {
    let mut out: Vec<(Vec<u8>, u32, u32)> = Vec::with_capacity(levels.saturating_sub(1) as usize);
    if pixels.len() < (w as usize) * (h as usize) * 4 {
        return out;
    }
    for _ in 1..levels {
        let (src, sw, sh) = match out.last() {
            Some((p, lw, lh)) => (p.as_slice(), *lw, *lh),
            None => (pixels, w, h),
        };
        let (nw, nh) = ((sw / 2).max(1), (sh / 2).max(1));
        let mut dst = vec![0u8; nw as usize * nh as usize * 4];
        let row = sw as usize * 4;
        for y in 0..nh as usize {
            let y0 = (2 * y).min(sh as usize - 1) * row;
            let y1 = (2 * y + 1).min(sh as usize - 1) * row;
            for x in 0..nw as usize {
                let x0 = (2 * x).min(sw as usize - 1) * 4;
                let x1 = (2 * x + 1).min(sw as usize - 1) * 4;
                let d = (y * nw as usize + x) * 4;
                let quad = [y0 + x0, y0 + x1, y1 + x0, y1 + x1];
                let a_sum: u32 = quad.iter().map(|&o| u32::from(src[o + 3])).sum();
                for c in 0..3 {
                    let weighted: u32 = quad.iter().map(|&o| u32::from(src[o + c]) * u32::from(src[o + 3])).sum();
                    dst[d + c] = match (weighted + a_sum / 2).checked_div(a_sum) {
                        Some(v) => v as u8,
                        None => ((quad.iter().map(|&o| u32::from(src[o + c])).sum::<u32>() + 2) / 4) as u8,
                    };
                }
                dst[d + 3] = ((a_sum + 2) / 4) as u8;
            }
        }
        out.push((dst, nw, nh));
    }
    out
}

#[cfg(test)]
mod mip_tests {
    use super::{mip_level_count, rgba_mip_chain, rgba_mip_chain_weighted};

    #[test]
    fn decal_mips_keep_the_colour_of_the_visible_texels() {
        // 2x2: one opaque white texel, three transparent black ones.
        let px = [255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let m = rgba_mip_chain_weighted(&px, 2, 2, 2);
        assert_eq!(m[0].0, vec![255, 255, 255, 64]);
        // The plain box filter greys it.
        assert_eq!(rgba_mip_chain(&px, 2, 2, 2)[0].0, vec![64, 64, 64, 64]);
        // Fully transparent: the plain mean.
        let clear = [10, 20, 30, 0, 30, 40, 50, 0, 10, 20, 30, 0, 30, 40, 50, 0];
        assert_eq!(rgba_mip_chain_weighted(&clear, 2, 2, 2)[0].0, vec![20, 30, 40, 0]);
    }

    #[test]
    fn mip_chain_sizes_and_box_filter() {
        assert_eq!(mip_level_count(1, 1), 1);
        assert_eq!(mip_level_count(512, 512), 10);
        assert_eq!(mip_level_count(1024, 256), 11);
        assert_eq!(mip_level_count(5, 3), 3);
        // 4x2: left half 0, right half 200 -> 2x1 [0, 200] -> 1x1 [100].
        let mut px = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                let v = if x < 2 { 0 } else { 200 };
                px.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let chain = rgba_mip_chain(&px, 4, 2, mip_level_count(4, 2));
        assert_eq!(chain.len(), 2);
        assert_eq!((chain[0].1, chain[0].2), (2, 1));
        assert_eq!(&chain[0].0[..], &[0, 0, 0, 255, 200, 200, 200, 255]);
        assert_eq!((chain[1].1, chain[1].2), (1, 1));
        assert_eq!(&chain[1].0[..], &[100, 100, 100, 255]);
        // Odd sizes clamp at the edge and stop at 1x1.
        let odd = rgba_mip_chain(&[9u8; 5 * 3 * 4], 5, 3, mip_level_count(5, 3));
        assert_eq!(odd.iter().map(|l| (l.1, l.2)).collect::<Vec<_>>(), vec![(2, 1), (1, 1)]);
        assert!(odd.iter().all(|l| l.0.iter().all(|&b| b == 9)));
    }
}

fn upload_cubemap(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    faces: &[RgbaImage; 6],
    label: &str,
) -> wgpu::TextureView {
    let w = faces[0].width.max(1);
    let h = faces[0].height.max(1);
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 6 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (face_idx, img) in faces.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: face_idx as u32 },
                aspect: wgpu::TextureAspect::All,
            },
            &img.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * img.width.max(1)),
                rows_per_image: Some(img.height.max(1)),
            },
            wgpu::Extent3d { width: img.width.max(1), height: img.height.max(1), depth_or_array_layers: 1 },
        );
    }
    tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::Cube),
        array_layer_count: Some(6),
        ..Default::default()
    })
}

/// Phase 94: `img` box-filtered down to the low-end texture cap (material, terrain and decal
/// textures only; HUD atlases stay full size).
fn capped_rgba(img: &RgbaImage) -> std::borrow::Cow<'_, RgbaImage> {
    let max = crate::low_end::RenderProfile::current().max_texture();
    let out = match crate::low_end::limit_pixels(&img.pixels, img.width, img.height, 4, max) {
        Some((pixels, width, height)) => std::borrow::Cow::Owned(RgbaImage { width, height, pixels }),
        None => std::borrow::Cow::Borrowed(img),
    };
    crate::low_end::note_texture(img.pixels.len(), out.pixels.len());
    out
}

fn capped_spec_glow(sg: &SpecGlowMap) -> std::borrow::Cow<'_, SpecGlowMap> {
    let max = crate::low_end::RenderProfile::current().max_texture();
    let out = match crate::low_end::limit_pixels(&sg.pixels, sg.width, sg.height, 2, max) {
        Some((pixels, width, height)) => std::borrow::Cow::Owned(SpecGlowMap { width, height, pixels }),
        None => std::borrow::Cow::Borrowed(sg),
    };
    crate::low_end::note_texture(sg.pixels.len(), out.pixels.len());
    out
}

fn create_rgba_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    img: &RgbaImage,
    label: &str,
) -> wgpu::BindGroup {
    let view = upload_texture_2d(device, queue, img, wgpu::TextureFormat::Rgba8UnormSrgb, label);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

/// [`create_rgba_bind_group`] with the image's full mip chain.
fn create_rgba_bind_group_mipped(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    img: &MippedRgba,
    label: &str,
) -> wgpu::BindGroup {
    let view = upload_texture_2d_mipped(device, queue, img, wgpu::TextureFormat::Rgba8UnormSrgb, label);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn create_material_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    img: &RgbaImage,
    spec_glow: Option<&SpecGlowMap>,
    default_spec_glow_view: &wgpu::TextureView,
    label: &str,
) -> wgpu::BindGroup {
    let view = upload_texture_2d(device, queue, &capped_rgba(img), wgpu::TextureFormat::Rgba8UnormSrgb, label);
    let owned_sg = spec_glow.map(|sg| upload_spec_glow_2d(device, queue, &capped_spec_glow(sg), label));
    let sg_view = owned_sg.as_ref().unwrap_or(default_spec_glow_view);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(sg_view) },
        ],
    })
}

fn create_post_single_bg(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    post_buf: &wgpu::Buffer,
    src_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: post_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src_view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

#[allow(clippy::too_many_arguments)]
fn create_post_targets(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    aa: AaMode,
    post_single_bgl: &wgpu::BindGroupLayout,
    tonemap_bgl: &wgpu::BindGroupLayout,
    post_buf: &wgpu::Buffer,
    sampler_clamp: &wgpu::Sampler,
    target_format: wgpu::TextureFormat,
    hud_bgl: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
) -> PostTargets {
    let w = width.max(1);
    let h = height.max(1);
    let sample_count = aa.sample_count();

    let hdr_msaa_view = (sample_count > 1).then(|| {
        create_attachment(device, w, h, HDR_FORMAT, sample_count, wgpu::TextureUsages::RENDER_ATTACHMENT, "hdr_msaa").1
    });
    let (hdr_resolve_tex, hdr_resolve_view) = create_attachment(
        device,
        w,
        h,
        HDR_FORMAT,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        "hdr_resolve",
    );
    let (_, depth_view) = create_attachment(
        device,
        w,
        h,
        DEPTH_FORMAT,
        sample_count,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
        "hdr_depth",
    );

    let mip_sizes = bloom_mip_sizes(w, h, BLOOM_MIPS);
    let mut bloom_views = Vec::with_capacity(mip_sizes.len());
    for (idx, &(mw, mh)) in mip_sizes.iter().enumerate() {
        let (_, v) = create_attachment(
            device,
            mw,
            mh,
            HDR_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            &format!("bloom_mip_{idx}"),
        );
        bloom_views.push(v);
    }

    let mut bloom_src_bgs = Vec::with_capacity(bloom_views.len() + 1);
    bloom_src_bgs.push(create_post_single_bg(
        device,
        post_single_bgl,
        post_buf,
        &hdr_resolve_view,
        sampler_clamp,
        "bloom_src_hdr",
    ));
    for (idx, v) in bloom_views.iter().enumerate() {
        bloom_src_bgs.push(create_post_single_bg(
            device,
            post_single_bgl,
            post_buf,
            v,
            sampler_clamp,
            &format!("bloom_src_mip_{idx}"),
        ));
    }

    let tonemap_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tonemap_bg"),
        layout: tonemap_bgl,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: post_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&hdr_resolve_view) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&bloom_views[0]) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler_clamp) },
        ],
    });

    let fxaa = (aa == AaMode::Fxaa).then(|| {
        let (_, ldr_view) = create_attachment(
            device,
            w,
            h,
            wgpu::TextureFormat::Rgba8Unorm,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            "ldr_fxaa",
        );
        let bg = create_post_single_bg(device, post_single_bgl, post_buf, &ldr_view, sampler_clamp, "fxaa_bg");
        (ldr_view, bg)
    });

    // Phase 263: LDR scene copy + quarter-resolution blur ping-pong.
    let (_, ldr_view) = create_attachment(
        device,
        w,
        h,
        target_format,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        "panel_blur_ldr",
    );
    let (bw, bh) = crate::panel_blur::chain_size(w, h);
    let (_, blur_a_view) = create_attachment(
        device,
        bw,
        bh,
        target_format,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        "panel_blur_a",
    );
    let (_, blur_b_view) = create_attachment(
        device,
        bw,
        bh,
        target_format,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        "panel_blur_b",
    );
    let blur = BlurTargets {
        down_bg: create_post_single_bg(
            device,
            post_single_bgl,
            post_buf,
            &ldr_view,
            sampler_clamp,
            "panel_blur_down_bg",
        ),
        blur_h_bg: create_post_single_bg(
            device,
            post_single_bgl,
            post_buf,
            &blur_a_view,
            sampler_clamp,
            "panel_blur_h_bg",
        ),
        blur_v_bg: create_post_single_bg(
            device,
            post_single_bgl,
            post_buf,
            &blur_b_view,
            sampler_clamp,
            "panel_blur_v_bg",
        ),
        copy_bg: create_post_single_bg(
            device,
            post_single_bgl,
            post_buf,
            &ldr_view,
            sampler_clamp,
            "panel_blur_copy_bg",
        ),
        panel_bg: device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("panel_blur_panel_bg"),
            layout: hud_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&blur_a_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler_clamp) },
            ],
        }),
        ldr_view,
        blur_a_view,
        blur_b_view,
    };

    PostTargets {
        width: w,
        height: h,
        hdr_msaa_view,
        hdr_resolve_view,
        hdr_resolve_tex,
        depth_view,
        bloom_views,
        bloom_src_bgs,
        tonemap_bg,
        fxaa,
        blur,
    }
}

#[allow(clippy::too_many_arguments)]
fn create_vfx_array_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    sampler_clamp: &wgpu::Sampler,
    sampler_repeat: &wgpu::Sampler,
    width: u32,
    height: u32,
    layers: &[RgbaImage],
) -> wgpu::BindGroup {
    let w = width.max(1);
    let h = height.max(1);
    // Follow-up to Phase 217: two pages of at most `VFX_TEX_PAGE_LAYERS` layers each (the
    // second holds one unused layer while the first has room).
    let page = crate::effects::VFX_TEX_PAGE_LAYERS;
    let (lo, hi) = layers.split_at(layers.len().min(page));
    let hi = &hi[..hi.len().min(page)];
    let view_lo = create_vfx_array_page(device, queue, w, h, lo);
    let view_hi = create_vfx_array_page(device, queue, w, h, hi);
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("vfx_array_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view_lo) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler_clamp) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler_repeat) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&view_hi) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&view_lo) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&view_hi) },
        ],
    })
}

/// A fragment-stage `texture_2d_array<f32>` entry of the VFX bind group layout (a sprite page).
fn vfx_page_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            multisampled: false,
            view_dimension: wgpu::TextureViewDimension::D2Array,
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
        },
        count: None,
    }
}

/// One VFX sprite array page holding `layers` (at least one layer; a layer of the wrong size
/// uploads white).
fn create_vfx_array_page(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    w: u32,
    h: u32,
    layers: &[RgbaImage],
) -> wgpu::TextureView {
    let layer_count = layers.len().max(1) as u32;
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("vfx_tex_array"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: layer_count },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let expected = (w as usize) * (h as usize) * 4;
    let fallback_pixels = vec![255u8; expected];
    for (i, img) in layers.iter().enumerate() {
        let data = if img.width == w && img.height == h && img.pixels.len() == expected {
            img.pixels.as_slice()
        } else {
            fallback_pixels.as_slice()
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: i as u32 },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
    tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

fn sky_cube_vertices() -> Vec<[f32; 3]> {
    let p = 1.0_f32;
    vec![
        // +Z
        [-p, -p, p],
        [p, -p, p],
        [p, p, p],
        [-p, -p, p],
        [p, p, p],
        [-p, p, p],
        // -Z
        [p, -p, -p],
        [-p, -p, -p],
        [-p, p, -p],
        [p, -p, -p],
        [-p, p, -p],
        [p, p, -p],
        // +X
        [p, -p, p],
        [p, -p, -p],
        [p, p, -p],
        [p, -p, p],
        [p, p, -p],
        [p, p, p],
        // -X
        [-p, -p, -p],
        [-p, -p, p],
        [-p, p, p],
        [-p, -p, -p],
        [-p, p, p],
        [-p, p, -p],
        // +Y
        [-p, p, p],
        [p, p, p],
        [p, p, -p],
        [-p, p, p],
        [p, p, -p],
        [-p, p, -p],
        // -Y
        [-p, -p, -p],
        [p, -p, -p],
        [p, -p, p],
        [-p, -p, -p],
        [p, -p, p],
        [-p, -p, p],
    ]
}

/// Uploads `batches` into `out`, recycling `out`'s previous instance buffers (largest first)
/// instead of allocating new ones every frame; contents go through `queue.write_buffer`.
fn fill_unit_batches(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    out: &mut Vec<UnitBatchGpu>,
    batches: Vec<(&GpuMeshTemplate, &[GpuUnitInstance])>,
) {
    let mut free: Vec<wgpu::Buffer> = out.drain(..).map(|b| b.4).collect();
    free.sort_by_key(|b| std::cmp::Reverse(b.size()));
    for (tpl, instances) in batches {
        if instances.is_empty() || tpl.index_count == 0 {
            continue;
        }
        let bytes: &[u8] = bytemuck::cast_slice(instances);
        let need = bytes.len() as u64;
        let inst_buf = match free.iter().rposition(|b| b.size() >= need) {
            Some(i) => {
                let b = free.swap_remove(i);
                free.sort_by_key(|b| std::cmp::Reverse(b.size()));
                queue.write_buffer(&b, 0, bytes);
                b
            }
            None => {
                let cap = need.next_power_of_two().max(4096);
                let b = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("unit_inst_buf"),
                    size: cap,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                queue.write_buffer(&b, 0, bytes);
                b
            }
        };
        out.push((
            tpl.vertex_buf.clone(),
            tpl.index_buf.clone(),
            tpl.index_count,
            tpl.bind_group.clone(),
            inst_buf,
            instances.len() as u32,
        ));
    }
}

/// Phase 77: the map's props as static LOD-chained cull records (FA `Display.Mesh.LODs`: LOD
/// switches and the last `LODCutoff` as hide distance), culled every frame with the unit
/// culler's predicate: one GPU dispatch + indirect draws when GPU culling is on, otherwise the
/// CPU fallback per view (chunk AABB prefilter, then the exact per-record test).
pub(crate) struct PropDraw {
    templates: std::collections::BTreeMap<String, GpuMeshTemplate>,
    list: crate::gpu_cull::UnitDrawList,
    /// Record ranges (one per scene prop batch) with an AABB holding all their cull spheres.
    chunks: Vec<(std::ops::Range<usize>, [f32; 3], [f32; 3])>,
    gpu: Option<crate::gpu_cull::GpuCuller>,
    gpu_uploaded: bool,
    /// CPU path: per view (main, cascades, reflection) the batches and their alpha-test flags.
    cpu: Vec<(Vec<UnitBatchGpu>, Vec<bool>)>,
    /// Views the last cull used (bit pattern digest; the CPU path re-culls only on change).
    cpu_key: u64,
    /// Shadow cascade views `1..=n` and the reflection view index of the last cull.
    shadow_views: u32,
    refl_view: Option<u32>,
    /// Phase 153: the map's trees (for [`crate::tree_fx`]), their record index and LOD0
    /// template per prop key, the records hidden while felled (with their LOD chain), and
    /// this frame's posed felled trees (drawn uncull'd in every view).
    pub(crate) tree_sites: std::sync::Arc<crate::tree_fx::TreeSites>,
    tree_records: std::collections::HashMap<(u32, u32), (usize, String)>,
    felled_hidden: std::collections::BTreeMap<usize, [u32; 4]>,
    felled_bufs: Vec<UnitBatchGpu>,
    felled_cut: Vec<bool>,
    /// Phase 154: every prop's record as built; reclaimed props become dead slots in
    /// `list.records` (same indices and chunks), see [`hide_reclaimed_records`].
    all_records: Vec<crate::gpu_cull::CullRecord>,
    /// Phase 154: the reclaimed props of the last [`PropDraw::hide`] (a felled tree that was
    /// reclaimed meanwhile stays hidden when its felled pose ends).
    gone: std::collections::HashSet<(u32, u32)>,
}

/// The `.scmap` position bits a reclaimed prop is known by (`Skirmish::props_gone`).
fn prop_key(inst: &GpuUnitInstance) -> (u32, u32) {
    (inst.row0[3].to_bits(), inst.row2[3].to_bits())
}

/// Phase 154: `records[i]` = `all[i]`, or a dead slot when that prop is in `gone`; slots
/// for which `felled(i)` holds are left as they are (Phase 153 hides felled trees itself and
/// restores them through [`restored_lod`]). Returns whether anything changed. Replaces
/// rebuilding every prop template, material and the culler from cloned batches (100–150 ms
/// per reclaimed prop on SCMP_015).
pub(crate) fn hide_reclaimed_records(
    all: &[crate::gpu_cull::CullRecord],
    records: &mut [crate::gpu_cull::CullRecord],
    gone: &std::collections::HashSet<(u32, u32)>,
    felled: impl Fn(usize) -> bool,
) -> bool {
    let mut changed = false;
    for (i, (r, a)) in records.iter_mut().zip(all).enumerate() {
        if felled(i) {
            continue;
        }
        let want = if gone.contains(&prop_key(&a.inst)) { crate::gpu_cull::DEAD_RECORD } else { *a };
        if r.lod != want.lod {
            *r = want;
            changed = true;
        }
    }
    changed
}

/// Phase 153 + 154: the LOD chain a felled tree gets back when its felled pose ends: the
/// saved one, unless the tree was reclaimed meanwhile (then it stays a dead slot).
pub(crate) fn restored_lod(
    saved: [u32; 4],
    inst: &GpuUnitInstance,
    gone: &std::collections::HashSet<(u32, u32)>,
) -> [u32; 4] {
    if gone.contains(&prop_key(inst)) { crate::gpu_cull::DEAD_RECORD.lod } else { saved }
}

/// Material inputs of prop templates (shared by scene creation and live prop edits).
struct PropMaterialCtx<'a> {
    mat_bgl: &'a wgpu::BindGroupLayout,
    uniform_buf: &'a wgpu::Buffer,
    sampler: &'a wgpu::Sampler,
    default_spec_glow_view: &'a wgpu::TextureView,
    fallback: &'a wgpu::BindGroup,
}

impl PropDraw {
    fn empty() -> Self {
        Self {
            templates: Default::default(),
            list: Default::default(),
            chunks: Vec::new(),
            gpu: None,
            gpu_uploaded: false,
            cpu: Vec::new(),
            cpu_key: 0,
            shadow_views: 0,
            refl_view: None,
            tree_sites: Default::default(),
            tree_records: Default::default(),
            felled_hidden: Default::default(),
            felled_bufs: Vec::new(),
            felled_cut: Vec::new(),
            all_records: Vec::new(),
            gone: Default::default(),
        }
    }

    /// Phase 154: hides the props in `gone` (and shows the others again: a replay seek back
    /// restores them). Templates, chunks and the GPU culler stay; only the records change.
    fn hide(&mut self, gone: &std::collections::HashSet<(u32, u32)>) -> bool {
        let felled = &self.felled_hidden;
        let changed =
            hide_reclaimed_records(&self.all_records, &mut self.list.records, gone, |i| felled.contains_key(&i));
        self.gone.clone_from(gone);
        if changed {
            self.gpu_uploaded = false;
            self.cpu_key = 0;
        }
        changed
    }

    /// One template per (prop blueprint, LOD level) and one record per prop instance.
    fn build(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        ctx: &PropMaterialCtx<'_>,
        batches: &[crate::scene::PropMeshBatch],
    ) -> Self {
        use crate::gpu_cull::{LodChain, NEVER};
        let mut out = Self::empty();
        let mut tpl = |key: String, v: &[GpuVertex], i: &[u32], albedo: Option<&RgbaImage>, cutout: bool| {
            if !out.templates.contains_key(&key) {
                let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(&key),
                    contents: bytemuck::cast_slice(v),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(&key),
                    contents: bytemuck::cast_slice(i),
                    usage: wgpu::BufferUsages::INDEX,
                });
                let bind_group = match albedo {
                    Some(img) => create_material_bind_group(
                        device,
                        queue,
                        ctx.mat_bgl,
                        ctx.uniform_buf,
                        ctx.sampler,
                        img,
                        None,
                        ctx.default_spec_glow_view,
                        &key,
                    ),
                    None => ctx.fallback.clone(),
                };
                out.templates.insert(
                    key.clone(),
                    GpuMeshTemplate {
                        vertex_buf,
                        index_buf,
                        index_count: i.len() as u32,
                        bind_group,
                        alpha_cutout: cutout,
                    },
                );
            }
            key
        };
        let mut keyed: Vec<(Vec<(String, f32)>, &crate::scene::PropMeshBatch)> = Vec::new();
        for pb in batches {
            if pb.instances.is_empty() || pb.indices.is_empty() {
                continue;
            }
            let base = if pb.mesh_key.is_empty() { pb.label.clone() } else { pb.mesh_key.clone() };
            let cut = |c: f32| if c > 0.0 { c } else { NEVER };
            let mut levels = vec![(
                tpl(format!("{base}#lod0"), &pb.vertices, &pb.indices, pb.albedo.as_ref(), pb.alpha_cutout),
                cut(pb.lod0_cutoff),
            )];
            for (k, l) in pb.lods.iter().enumerate() {
                if l.indices.is_empty() {
                    break;
                }
                let key =
                    tpl(format!("{base}#lod{}", k + 1), &l.vertices, &l.indices, l.albedo.as_ref(), l.alpha_cutout);
                levels.push((key, cut(l.cutoff)));
            }
            keyed.push((levels, pb));
        }
        let mut tree_sites = Vec::new();
        for (levels, pb) in keyed {
            let is_tree = crate::tree_fx::is_tree_prop(if pb.mesh_key.is_empty() { &pb.label } else { &pb.mesh_key });
            let lv: Vec<(u32, f32)> = levels.iter().map(|(k, c)| (out.list.batch(k), *c)).collect();
            let chain = LodChain::new(&lv);
            // Mesh-local bounds of LOD0 (coarser levels lie inside them).
            let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
            for v in &pb.vertices {
                for k in 0..3 {
                    lo[k] = lo[k].min(v.position[k]);
                    hi[k] = hi[k].max(v.position[k]);
                }
            }
            let c: [f32; 3] = std::array::from_fn(|k| (lo[k] + hi[k]) * 0.5);
            let r_local = ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt() * 0.5;
            let start = out.list.records.len();
            let (mut alo, mut ahi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
            for inst in &pb.instances {
                let rows = [inst.row0, inst.row1, inst.row2];
                let wc: [f32; 3] =
                    std::array::from_fn(|k| rows[k][0] * c[0] + rows[k][1] * c[1] + rows[k][2] * c[2] + rows[k][3]);
                let col = |j: usize| (rows[0][j].powi(2) + rows[1][j].powi(2) + rows[2][j].powi(2)).sqrt();
                let r = r_local * col(0).max(col(1)).max(col(2)) + 0.05;
                let pad = r * 1.01 + 0.01;
                for k in 0..3 {
                    alo[k] = alo[k].min(wc[k] - pad);
                    ahi[k] = ahi[k].max(wc[k] + pad);
                }
                if is_tree {
                    let key = (inst.row0[3].to_bits(), inst.row2[3].to_bits());
                    out.tree_records.insert(key, (out.list.records.len(), levels[0].0.clone()));
                    tree_sites.push(crate::tree_fx::TreeSite {
                        x: inst.row0[3],
                        y: inst.row1[3],
                        z: inst.row2[3],
                        key,
                        height: (hi[1] * col(1)).max(0.5),
                    });
                }
                out.list.records.push(crate::gpu_cull::make_record(*inst, wc, r, chain));
            }
            out.chunks.push((start..out.list.records.len(), alo, ahi));
        }
        out.tree_sites = std::sync::Arc::new(crate::tree_fx::TreeSites::new(tree_sites));
        out.all_records = out.list.records.clone();
        out
    }

    /// Phase 153: hides the static records of `poses`' trees (restoring trees no longer
    /// listed) and uploads their posed copies. `poses`: (prop key, fall direction, tilt, char).
    fn set_felled(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, poses: &[crate::tree_fx::TreePose]) {
        let mut hidden = std::collections::BTreeSet::new();
        let mut by_tpl: std::collections::BTreeMap<&str, Vec<GpuUnitInstance>> = Default::default();
        for (key, dir, angle, char_amt) in poses {
            let Some((idx, tpl)) = self.tree_records.get(key) else { continue };
            let saved = self.felled_hidden.get(idx).copied();
            let rec = &self.list.records[*idx];
            let mut inst = rec.inst;
            let rows = crate::tree_fx::fell_rows([inst.row0, inst.row1, inst.row2], *dir, *angle);
            [inst.row0, inst.row1, inst.row2] = rows;
            inst.flags[2] = inst.flags[2].max(*char_amt);
            inst.fade = [0.0; 4];
            by_tpl.entry(tpl.as_str()).or_default().push(inst);
            hidden.insert(*idx);
            if saved.is_none() {
                self.felled_hidden.insert(*idx, rec.lod);
            }
        }
        let mut changed = false;
        for &idx in &hidden {
            if self.list.records[idx].lod[0] != crate::gpu_cull::DEAD_BATCH {
                self.list.records[idx].lod[0] = crate::gpu_cull::DEAD_BATCH;
                changed = true;
            }
        }
        let restore: Vec<usize> = self.felled_hidden.keys().filter(|i| !hidden.contains(i)).copied().collect();
        for idx in restore {
            if let Some(lod) = self.felled_hidden.remove(&idx) {
                let r = &mut self.list.records[idx];
                r.lod = restored_lod(lod, &r.inst, &self.gone);
                changed = true;
            }
        }
        if changed {
            self.gpu_uploaded = false;
            self.cpu_key = 0;
        }
        let mut batches = Vec::new();
        let mut cut = Vec::new();
        for (k, insts) in &by_tpl {
            if let Some(t) = self.templates.get(*k).filter(|t| t.index_count > 0) {
                batches.push((t, insts.as_slice()));
                cut.push(t.alpha_cutout);
            }
        }
        fill_unit_batches(device, queue, &mut self.felled_bufs, batches);
        self.felled_cut = cut;
    }

    fn is_empty(&self) -> bool {
        self.list.records.is_empty()
    }

    /// Culls the props for this frame's views (`views[0]` = main, LOD eye).
    fn cull(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        views: &[crate::gpu_cull::CullView],
        shadow_views: u32,
        refl_view: Option<u32>,
    ) {
        self.shadow_views = shadow_views;
        self.refl_view = refl_view;
        if self.list.records.is_empty() || views.is_empty() {
            return;
        }
        if let Some(g) = self.gpu.as_mut() {
            if !self.gpu_uploaded {
                let templates = &self.templates;
                g.upload_records(device, queue, &self.list, |k| templates.get(k), None);
                self.gpu_uploaded = true;
            }
            g.set_views(device, queue, &views[0], &views[1..]);
            return;
        }
        let mut key = 0xcbf2_9ce4_8422_2325u64;
        for v in views {
            let words = v.planes.iter().flatten().chain(&v.eye).chain([&v.lod_scale, &v.mesh_fade]);
            for w in words {
                key = (key ^ u64::from(w.to_bits())).wrapping_mul(0x0000_0100_0000_01b3);
            }
            key = (key ^ u64::from(v.crossfade)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        if key == self.cpu_key && self.cpu.len() == views.len() {
            return;
        }
        self.cpu_key = key;
        self.cpu.resize_with(views.len(), Default::default);
        for (v, view) in views.iter().enumerate() {
            let mut per_batch: Vec<Vec<GpuUnitInstance>> = vec![Vec::new(); self.list.keys.len()];
            for (range, lo, hi) in &self.chunks {
                if aabb_in_frustum(&view.planes, *lo, *hi) {
                    self.list.cpu_cull_into(view, range.clone(), &mut per_batch);
                }
            }
            let mut batches = Vec::new();
            let mut cutout = Vec::new();
            for (b, insts) in per_batch.iter().enumerate() {
                if let Some(t) =
                    self.templates.get(&self.list.keys[b]).filter(|t| t.index_count > 0 && !insts.is_empty())
                {
                    batches.push((t, insts.as_slice()));
                    cutout.push(t.alpha_cutout);
                }
            }
            let (bufs, flags) = &mut self.cpu[v];
            fill_unit_batches(device, queue, bufs, batches);
            *flags = cutout;
        }
    }

    /// Switches the GPU path on (`Some`) or off.
    fn set_gpu(&mut self, device: Option<&wgpu::Device>) {
        self.gpu = device.map(crate::gpu_cull::GpuCuller::new);
        self.gpu_uploaded = false;
        self.cpu_key = 0;
        self.cpu.clear();
    }

    fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(g) = &self.gpu {
            g.encode(encoder);
        }
    }

    /// Draws view `v` (`0` = main view) with the material bound at `mat_group`. `pipeline(cutout)`
    /// is set before the first draw of each alpha-test kind when given (shadow casters).
    fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        v: u32,
        mat_group: u32,
        only_cutout: Option<bool>,
        st: &mut DrawStats,
    ) {
        self.draw_culled(pass, v, mat_group, only_cutout, st);
        // Phase 153: felled / burning trees, every view (a handful, never culled).
        for ((vb, ib, idx_n, bg, inst_b, inst_n), &cut) in self.felled_bufs.iter().zip(&self.felled_cut) {
            if only_cutout.is_some_and(|c| c != cut) {
                continue;
            }
            pass.set_bind_group(mat_group, bg, &[]);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_vertex_buffer(1, inst_b.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            st.add(*idx_n, *inst_n);
            pass.draw_indexed(0..*idx_n, 0, 0..*inst_n);
        }
    }

    fn draw_culled(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        v: u32,
        mat_group: u32,
        only_cutout: Option<bool>,
        st: &mut DrawStats,
    ) {
        if let Some(g) = &self.gpu {
            if v >= g.views() {
                return;
            }
            for d in g.draws.iter().filter(|d| only_cutout.is_none_or(|c| c == d.alpha_cutout)) {
                pass.set_bind_group(mat_group, &d.bind_group, &[]);
                st.add(0, 0);
                st.indirect_draws += 1;
                g.draw_view(pass, d, v);
            }
            return;
        }
        let Some((bufs, flags)) = self.cpu.get(v as usize) else {
            return;
        };
        for ((vb, ib, idx_n, bg, inst_b, inst_n), &cut) in bufs.iter().zip(flags) {
            if only_cutout.is_some_and(|c| c != cut) {
                continue;
            }
            pass.set_bind_group(mat_group, bg, &[]);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_vertex_buffer(1, inst_b.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            st.add(*idx_n, *inst_n);
            pass.draw_indexed(0..*idx_n, 0, 0..*inst_n);
        }
    }

    /// Any draw of the given alpha-test kind in view `v`.
    fn has_kind(&self, v: u32, cutout: bool) -> bool {
        if self.felled_cut.contains(&cutout) {
            return true;
        }
        match &self.gpu {
            Some(g) => v < g.views() && g.draws.iter().any(|d| d.alpha_cutout == cutout),
            None => self.cpu.get(v as usize).is_some_and(|(_, f)| f.contains(&cutout)),
        }
    }

    /// Prop instances per LOD level visible in the main view (CPU path only; `None` on GPU).
    #[allow(dead_code)] // bench statistics
    pub(crate) fn templates_count(&self) -> usize {
        self.templates.len()
    }
}

/// Builds a shadow-map render target (`width × height`: the cascade atlas, or a 1-texel
/// placeholder when `Off`) plus its sampling bind group with the CSM uniform.
fn create_shadow_target(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    (width, height): (u32, u32),
    csm_buf: &wgpu::Buffer,
) -> (wgpu::TextureView, wgpu::BindGroup) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shadow_map_tex"),
        size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("shadow_cmp_sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        compare: Some(wgpu::CompareFunction::LessEqual),
        ..Default::default()
    });
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("shadow_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            wgpu::BindGroupEntry { binding: 2, resource: csm_buf.as_entire_binding() },
        ],
    });
    (view, bg)
}

/// Terrain caster index buffer in 16 × 16 XZ chunks (see [`crate::shadows::chunk_terrain`]).
fn terrain_shadow_chunks(
    device: &wgpu::Device,
    vertices: &[GpuVertex],
    indices: &[u32],
) -> Option<(wgpu::Buffer, Vec<crate::shadows::TerrainChunk>)> {
    if vertices.is_empty() || indices.len() < 3 {
        return None;
    }
    let pos: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
    let (idx, chunks) = crate::shadows::chunk_terrain(&pos, indices, 16);
    let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("terrain_shadow_ib"),
        contents: bytemuck::cast_slice(&idx),
        usage: wgpu::BufferUsages::INDEX,
    });
    Some((buf, chunks))
}

/// Shadow target size of a quality (`(1, 1)` placeholder when off).
#[cfg(test)]
fn shadow_target_size(quality: ShadowQuality) -> (u32, u32) {
    crate::shadows::CascadeConfig::for_quality(quality).map_or((1, 1), |c| c.atlas_size())
}

/// Phase 94: the cascade layout of `quality` under a low-end profile (smaller tiles).
fn cascade_cfg(quality: ShadowQuality, p: &crate::low_end::RenderProfile) -> Option<crate::shadows::CascadeConfig> {
    crate::shadows::CascadeConfig::for_quality(quality).map(|mut c| {
        c.tile = p.shadow_tile(c.tile);
        c
    })
}

pub(crate) fn gpu_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: &[wgpu::VertexAttribute] = &[
        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x3 },
        wgpu::VertexAttribute { offset: 12, shader_location: 1, format: wgpu::VertexFormat::Float32x3 },
        wgpu::VertexAttribute { offset: 24, shader_location: 2, format: wgpu::VertexFormat::Float32x2 },
        wgpu::VertexAttribute { offset: 32, shader_location: 3, format: wgpu::VertexFormat::Float32x4 },
    ];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<GpuVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: ATTRS,
    }
}

pub(crate) fn gpu_instance_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: &[wgpu::VertexAttribute] = &[
        wgpu::VertexAttribute { offset: 0, shader_location: 4, format: wgpu::VertexFormat::Float32x4 },
        wgpu::VertexAttribute { offset: 16, shader_location: 5, format: wgpu::VertexFormat::Float32x4 },
        wgpu::VertexAttribute { offset: 32, shader_location: 6, format: wgpu::VertexFormat::Float32x4 },
        wgpu::VertexAttribute { offset: 48, shader_location: 7, format: wgpu::VertexFormat::Float32x4 },
        wgpu::VertexAttribute { offset: 64, shader_location: 8, format: wgpu::VertexFormat::Float32x4 },
        wgpu::VertexAttribute { offset: 80, shader_location: 9, format: wgpu::VertexFormat::Float32x4 },
        wgpu::VertexAttribute { offset: 96, shader_location: 10, format: wgpu::VertexFormat::Float32x4 },
    ];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<GpuUnitInstance>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: ATTRS,
    }
}

fn vfx_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: &[wgpu::VertexAttribute] = &[
        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x3 },
        wgpu::VertexAttribute { offset: 12, shader_location: 1, format: wgpu::VertexFormat::Float32x2 },
        wgpu::VertexAttribute { offset: 20, shader_location: 2, format: wgpu::VertexFormat::Float32x4 },
        wgpu::VertexAttribute { offset: 36, shader_location: 3, format: wgpu::VertexFormat::Float32 },
        wgpu::VertexAttribute { offset: 40, shader_location: 4, format: wgpu::VertexFormat::Uint32 },
    ];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<VfxVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: ATTRS,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_scene_pipelines(
    device: &wgpu::Device,
    sample_count: u32,
    mat_pl: &wgpu::PipelineLayout,
    decal_pl: &wgpu::PipelineLayout,
    sky_pl: &wgpu::PipelineLayout,
    terrain_pl: &wgpu::PipelineLayout,
    water_pl: &wgpu::PipelineLayout,
    inst_pl: &wgpu::PipelineLayout,
    uniform_only_pl: &wgpu::PipelineLayout,
    vfx_pl: &wgpu::PipelineLayout,
    scene_shader: &wgpu::ShaderModule,
    decal_shader: &wgpu::ShaderModule,
    sky_shader: &wgpu::ShaderModule,
    terrain_shader: &wgpu::ShaderModule,
    water_shader: &wgpu::ShaderModule,
    inst_shader: &wgpu::ShaderModule,
    shield_shader: &wgpu::ShaderModule,
    vfx_shader: &wgpu::ShaderModule,
) -> ScenePipelines {
    let vertex_layout = gpu_vertex_layout();
    let instance_layout = gpu_instance_layout();
    let vfx_layout = vfx_vertex_layout();
    let msaa = wgpu::MultisampleState { count: sample_count, mask: !0, alpha_to_coverage_enabled: false };

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene_pipeline"),
        layout: Some(mat_pl),
        vertex: wgpu::VertexState {
            module: scene_shader,
            entry_point: Some("vs_main"),
            buffers: std::slice::from_ref(&vertex_layout),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: scene_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::REPLACE),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: true,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    let decal_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("decal_pipeline"),
        layout: Some(decal_pl),
        vertex: wgpu::VertexState {
            module: decal_shader,
            entry_point: Some("vs_main"),
            buffers: std::slice::from_ref(&vertex_layout),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: decal_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: false,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState { constant: -2, slope_scale: -1.0, clamp: 0.0 },
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    let sky_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("sky_pipeline"),
        layout: Some(sky_pl),
        vertex: wgpu::VertexState {
            module: sky_shader,
            entry_point: Some("vs_main"),
            buffers: &[wgpu::VertexBufferLayout {
                array_stride: 12,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &[wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                }],
            }],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: sky_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: false,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    let terrain_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("terrain_pipeline"),
        layout: Some(terrain_pl),
        vertex: wgpu::VertexState {
            module: terrain_shader,
            entry_point: Some("vs_main"),
            buffers: std::slice::from_ref(&vertex_layout),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: terrain_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::REPLACE),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: true,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    let water_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("water_pipeline"),
        layout: Some(water_pl),
        vertex: wgpu::VertexState {
            module: water_shader,
            entry_point: Some("vs_main"),
            buffers: std::slice::from_ref(&vertex_layout),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: water_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: false,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    let instanced_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("instanced_pipeline"),
        layout: Some(inst_pl),
        vertex: wgpu::VertexState {
            module: inst_shader,
            entry_point: Some("vs_main"),
            buffers: &[vertex_layout.clone(), instance_layout.clone()],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: inst_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::REPLACE),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: true,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    // Phase 202: the translucent ghost passes (same shader, layout and buffers as the units).
    let ghost_pass =
        |label: &str, blend: Option<wgpu::BlendState>, write_mask: wgpu::ColorWrites, depth_write: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(inst_pl),
                vertex: wgpu::VertexState {
                    module: inst_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[vertex_layout.clone(), instance_layout.clone()],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: inst_shader,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState { format: HDR_FORMAT, blend, write_mask })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: depth_write,
                    depth_compare: wgpu::CompareFunction::LessEqual,
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState::default(),
                }),
                multisample: msaa,
                multiview: None,
                cache: None,
            })
        };
    let ghost_depth_pipeline = ghost_pass("ghost_depth_pipeline", None, wgpu::ColorWrites::empty(), true);
    // Colour blended over the scene; the destination alpha (the water pass's refraction mask)
    // is kept.
    let ghost_blend = wgpu::BlendState {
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
    let ghost_pipeline = ghost_pass("ghost_pipeline", Some(ghost_blend), wgpu::ColorWrites::ALL, false);

    let shield_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("shield_pipeline"),
        layout: Some(uniform_only_pl),
        vertex: wgpu::VertexState {
            module: shield_shader,
            entry_point: Some("vs_main"),
            buffers: &[vertex_layout, instance_layout],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shield_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: false,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    let vfx_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("vfx_pipeline"),
        layout: Some(vfx_pl),
        vertex: wgpu::VertexState {
            module: vfx_shader,
            entry_point: Some("vs_main"),
            buffers: &[vfx_layout],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: vfx_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: false,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    let vfx_particle_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("vfx_particle_pipeline"),
        layout: Some(vfx_pl),
        vertex: wgpu::VertexState {
            module: vfx_shader,
            entry_point: Some("vs_particle"),
            buffers: &[crate::gpu_particles::billboard_instance_layout()],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: vfx_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: HDR_FORMAT,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: false,
            depth_compare: wgpu::CompareFunction::LessEqual,
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: msaa,
        multiview: None,
        cache: None,
    });

    ScenePipelines {
        pipeline,
        decal_pipeline,
        sky_pipeline,
        terrain_pipeline,
        water_pipeline,
        instanced_pipeline,
        ghost_depth_pipeline,
        ghost_pipeline,
        shield_pipeline,
        vfx_pipeline,
        vfx_particle_pipeline,
    }
}

fn create_fullscreen_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    frag_entry: &str,
    format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_fullscreen"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(frag_entry),
            targets: &[Some(wgpu::ColorTargetState { format, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    })
}

impl GpuSceneResources {
    /// Phase 188: the terrain's ground darkness map (`None` without splat data).
    pub(crate) fn ground_luma(&self) -> Option<std::sync::Arc<crate::content_look::GroundLuma>> {
        self.ground_luma.clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &LoadedScene,
        target_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        msaa4_supported: bool,
        camera: &OrbitCamera,
    ) -> Self {
        let q = crate::settings::shadow_quality();
        Self::new_with_shadows(device, queue, scene, target_format, width, height, msaa4_supported, camera, q)
    }

    /// [`Self::new`] with an explicit shadow quality instead of the settings' one.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_shadows(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &LoadedScene,
        target_format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        msaa4_supported: bool,
        camera: &OrbitCamera,
        shadow_quality: ShadowQuality,
    ) -> Self {
        // Phase 94: the 3D targets are created at the profile's render scale.
        let low_end = crate::low_end::RenderProfile::current();
        let out_size = (width.max(1), height.max(1));
        let render_scale = crate::low_end::quantize_scale(low_end.initial_scale());
        let (width, height) = crate::low_end::scaled_size(out_size, render_scale);
        let lighting = scene.terrain_splat.as_ref().map(|t| t.lighting.clone()).unwrap_or_default();
        let map_size = scene.terrain_splat.as_ref().map(|t| t.map_size).unwrap_or([1024.0, 1024.0]);
        let water_levels = scene
            .terrain_splat
            .as_ref()
            .map(|t| [t.water_elevation, t.water_deep, t.water_abyss])
            .unwrap_or([-1000.0, -1000.0, -1000.0]);
        let start_time = Instant::now();
        let shadow_params = shadow_uniform_params_for(cascade_cfg(shadow_quality, &low_end));
        let (bloom_enabled, req_aa, gamma) = crate::settings::render_post();
        let active_aa = resolve_aa_mode(req_aa, msaa4_supported);
        let sample_count = active_aa.sample_count();
        let target_is_srgb = target_format.is_srgb();
        let post_uniforms = make_post_uniforms(&lighting, bloom_enabled, gamma, target_is_srgb);
        let bloom_strength = post_uniforms.params0[1];
        let post_uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("post_uniforms"),
            contents: bytemuck::bytes_of(&post_uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let uniforms = make_uniforms(camera, &lighting, map_size, water_levels, 0.0, shadow_params);
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene_uniforms"),
            contents: bytemuck::bytes_of(&uniforms),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let sampler_clamp = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene_sampler_clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let sampler_repeat = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene_sampler_repeat"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let mat_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mat_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
            ],
        });

        let default_spec_glow_view = upload_spec_glow_2d(
            device,
            queue,
            &SpecGlowMap { width: 1, height: 1, pixels: vec![128, 0] },
            "default_spec_glow",
        );

        let uniform_only_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("uniform_only_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let uniform_only_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("uniform_only_bg"),
            layout: &uniform_only_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() }],
        });

        // Shadow map (Depth32Float atlas + comparison sampler + CSM uniform, sized from settings).
        let shadows_enabled = shadow_quality.enabled();
        let csm_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("csm_uniform"),
            size: std::mem::size_of::<crate::shadows::CsmUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shadow_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Depth,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let (shadow_view, shadow_bind_group) = create_shadow_target(
            device,
            &shadow_bgl,
            cascade_cfg(shadow_quality, &low_end).map_or((1, 1), |c| c.atlas_size()),
            &csm_buf,
        );
        let shadow_bounds = crate::shadows::ShadowBounds::from_points(
            scene
                .vertices
                .iter()
                .map(|v| &v.position)
                .chain(scene.prop_batches.iter().flat_map(|b| [&b.bounds_min, &b.bounds_max])),
        );
        let (terrain_src, inst_src, decal_src) = scene_variant_sources(shadows_enabled);

        let white_img = RgbaImage { width: 1, height: 1, pixels: vec![255, 255, 255, 255] };
        let soft_overlay_bg = create_rgba_bind_group(
            device,
            queue,
            &bind_group_layout,
            &uniform_buf,
            &sampler_clamp,
            &RgbaImage { width: 1, height: 1, pixels: vec![255; 4] },
            "soft_overlay_white",
        );
        let bind_group = create_material_bind_group(
            device,
            queue,
            &mat_bgl,
            &uniform_buf,
            &sampler_clamp,
            &scene.albedo,
            scene.spec_glow.as_ref(),
            &default_spec_glow_view,
            "scene_bg",
        );
        let overlay_mat_bind_group = create_material_bind_group(
            device,
            queue,
            &mat_bgl,
            &uniform_buf,
            &sampler_clamp,
            &white_img,
            None,
            &default_spec_glow_view,
            "overlay_mat_bg",
        );
        let overlay_bind_group = create_rgba_bind_group(
            device,
            queue,
            &bind_group_layout,
            &uniform_buf,
            &sampler_clamp,
            &white_img,
            "overlay_bg",
        );
        let minimap_bind_group = create_rgba_bind_group(
            device,
            queue,
            &bind_group_layout,
            &uniform_buf,
            &sampler_clamp,
            &white_img,
            "minimap_bg",
        );
        let hud_icons_bind_group = create_rgba_bind_group(
            device,
            queue,
            &bind_group_layout,
            &uniform_buf,
            &sampler_clamp,
            &white_img,
            "hud_icons_bg",
        );
        let hud_font_bind_group = create_rgba_bind_group(
            device,
            queue,
            &bind_group_layout,
            &uniform_buf,
            &sampler_clamp,
            &white_img,
            "hud_font_bg",
        );
        let hud_glyph_bind_group = create_rgba_bind_group(
            device,
            queue,
            &bind_group_layout,
            &uniform_buf,
            &sampler_clamp,
            &white_img,
            "hud_glyph_bg",
        );
        let strat_icons_bind_group = create_rgba_bind_group(
            device,
            queue,
            &bind_group_layout,
            &uniform_buf,
            &sampler_clamp,
            &white_img,
            "strat_icons_bg",
        );

        let bone_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bone_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let identity_mat: [[f32; 4]; 4] =
            [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
        let bone_buf_cap = 256usize;
        let init_bones = vec![identity_mat; bone_buf_cap];
        let bone_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("bone_palette_buf"),
            contents: bytemuck::cast_slice(&init_bones),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        let bone_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("bone_bg"),
            layout: &bone_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: bone_buf.as_entire_binding() }],
        });

        let fow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("fow_mask_tex"),
            size: wgpu::Extent3d { width: 128, height: 128, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let full_vis = vec![255u8; 128 * 128 * 4];
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &fow_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &full_vis,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(128 * 4), rows_per_image: Some(128) },
            wgpu::Extent3d { width: 128, height: 128, depth_or_array_layers: 1 },
        );
        let fow_view = fow_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let vertex_layout = gpu_vertex_layout();
        let instance_layout = gpu_instance_layout();
        let hud_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<HudVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 8, shader_location: 1, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 16, shader_location: 2, format: wgpu::VertexFormat::Float32x4 },
            ],
        };

        let mat_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mat_pl"),
            bind_group_layouts: &[&mat_bgl],
            push_constant_ranges: &[],
        });
        let decal_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("decal_pl"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });
        let scene_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_scene_shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_WGSL.into()),
        });
        let decal_shadow_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("decal_shadow_pl"),
            bind_group_layouts: &[&bind_group_layout, &shadow_bgl],
            push_constant_ranges: &[],
        });
        let decal_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_decal_shader"),
            source: wgpu::ShaderSource::Wgsl(decal_src),
        });

        // Phase 75: cascaded shadow casters (depth-only, skinned instances / alpha-tested props / terrain).
        let casters = crate::shadows::CasterPipelines::new(
            device,
            &bone_bgl,
            &mat_bgl,
            vertex_layout,
            instance_layout,
            DEPTH_FORMAT,
        );

        // Skybox resources
        let sky_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sky_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::Cube,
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
                // Phase 153: sky dome uniform, cirrus texture, wrapping sampler.
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sky_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sky_pl"),
            bind_group_layouts: &[&uniform_only_bgl, &sky_bgl],
            push_constant_ranges: &[],
        });
        let sky_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_sky_shader"),
            source: wgpu::ShaderSource::Wgsl(SKY_SHADER_WGSL.into()),
        });
        let sky_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sky_vb"),
            contents: bytemuck::cast_slice(&sky_cube_vertices()),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let fallback_face = RgbaImage {
            width: 1,
            height: 1,
            pixels: vec![
                (lighting.fog_color[0].clamp(0.0, 1.0) * 255.0) as u8,
                (lighting.fog_color[1].clamp(0.0, 1.0) * 255.0) as u8,
                (lighting.fog_color[2].clamp(0.0, 1.0) * 255.0) as u8,
                255,
            ],
        };
        let fallback_sky_view = upload_cubemap(
            device,
            queue,
            &[
                fallback_face.clone(),
                fallback_face.clone(),
                fallback_face.clone(),
                fallback_face.clone(),
                fallback_face.clone(),
                fallback_face,
            ],
            "sky_fallback",
        );
        // Phase 153: the map's sky dome (FA `sky.fx`); off = the cubemap sky as before.
        let dome_uniform =
            scene.sky_dome.as_ref().map_or_else(crate::atmosphere::SkyDomeUniform::disabled, |d| d.uniform);
        let sky_dome_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sky_dome_uniform"),
            contents: bytemuck::bytes_of(&dome_uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let sky_dome_off_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("sky_dome_off_uniform"),
            contents: bytemuck::bytes_of(&crate::atmosphere::SkyDomeUniform::disabled()),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let cirrus_view = match scene.sky_dome.as_ref().and_then(|d| d.cirrus.as_ref()) {
            Some(img) => crate::water::upload_layers_mipped(
                device,
                queue,
                std::slice::from_ref(img),
                wgpu::TextureFormat::Rgba8Unorm,
                wgpu::TextureViewDimension::D2,
                "sky_cirrus",
            ),
            None => upload_texture_2d(
                device,
                queue,
                &RgbaImage { width: 1, height: 1, pixels: vec![0, 0, 0, 0] },
                wgpu::TextureFormat::Rgba8Unorm,
                "sky_cirrus_none",
            ),
        };
        let sky_bg_with = |label: &str, cube: &wgpu::TextureView, dome: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &sky_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(cube) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler_clamp) },
                    wgpu::BindGroupEntry { binding: 2, resource: dome.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&cirrus_view) },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(&sampler_repeat) },
                ],
            })
        };
        let sky_fallback_bg = sky_bg_with("sky_fallback_bg", &fallback_sky_view, &sky_dome_off_buf);
        let sky_bind_group = match scene.sky_cube.as_ref() {
            Some(faces) => {
                let sky_view = upload_cubemap(device, queue, faces, "sky_cubemap");
                Some(sky_bg_with("sky_cubemap_bg", &sky_view, &sky_dome_buf))
            }
            None if dome_uniform.enabled() => Some(sky_bg_with("sky_dome_bg", &fallback_sky_view, &sky_dome_buf)),
            None => None,
        };

        // Terrain splat pipeline
        let terrain_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("terrain_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
            ],
        });
        let terrain_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("terrain_pl"),
            bind_group_layouts: &[&terrain_bgl, &shadow_bgl],
            push_constant_ranges: &[],
        });
        let terrain_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_terrain_shader"),
            source: wgpu::ShaderSource::Wgsl(terrain_src),
        });
        let terrain_bind_group = scene.terrain_splat.as_ref().map(|ts| {
            upload_terrain_bind_group(
                device,
                queue,
                &terrain_bgl,
                &uniform_buf,
                &sampler_clamp,
                &sampler_repeat,
                &fow_view,
                ts,
            )
        });

        // Water pipeline
        let water_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let water_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("water_pl"),
            bind_group_layouts: &[&water_bgl, &sky_bgl],
            push_constant_ranges: &[],
        });
        let water_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_water_shader"),
            source: wgpu::ShaderSource::Wgsl(WATER_SHADER_WGSL.into()),
        });
        let water_draw = scene.water.as_ref().and_then(|wd| {
            if wd.vertices.is_empty() || wd.indices.is_empty() {
                return None;
            }
            Some(upload_water_draw(device, queue, &water_bgl, &uniform_buf, &sampler_repeat, &sampler_clamp, wd))
        });

        // Instanced props & units layouts/shaders
        let inst_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("inst_pl"),
            bind_group_layouts: &[&mat_bgl, &shadow_bgl, &bone_bgl],
            push_constant_ranges: &[],
        });
        let inst_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_instanced_shader"),
            source: wgpu::ShaderSource::Wgsl(inst_src),
        });

        // Translucent bubble-shield layout/shader
        let uniform_only_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("uniform_only_pl"),
            bind_group_layouts: &[&uniform_only_bgl],
            push_constant_ranges: &[],
        });
        let shield_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_shield_shader"),
            source: wgpu::ShaderSource::Wgsl(SHIELD_SHADER_WGSL.into()),
        });

        // GPU billboard particle VFX resources (supports procedural + FA texture_2d_array sprites/beams)
        let vfx_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("vfx_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                vfx_page_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // Follow-up to Phase 217: the second sprite array page (layers 256..).
                vfx_page_entry(4),
                // Both pages again for the repeat sampler (one sampler per texture binding, so
                // the shader translates to GLSL).
                vfx_page_entry(5),
                vfx_page_entry(6),
            ],
        });
        let vfx_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vfx_pl"),
            bind_group_layouts: &[&vfx_bgl],
            push_constant_ranges: &[],
        });
        let vfx_placeholder = RgbaImage { width: 2, height: 2, pixels: vec![255u8; 2 * 2 * 4] };
        let vfx_bind_group = create_vfx_array_bind_group(
            device,
            queue,
            &vfx_bgl,
            &uniform_buf,
            &sampler_clamp,
            &sampler_repeat,
            2,
            2,
            std::slice::from_ref(&vfx_placeholder),
        );
        let vfx_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_vfx_shader"),
            source: wgpu::ShaderSource::Wgsl(VFX_SHADER_WGSL.into()),
        });

        let scene_pipes = build_scene_pipelines(
            device,
            sample_count,
            &mat_pl,
            if shadows_enabled { &decal_shadow_pl } else { &decal_pl },
            &sky_pl,
            &terrain_pl,
            &water_pl,
            &inst_pl,
            &uniform_only_pl,
            &vfx_pl,
            &scene_shader,
            &decal_shader,
            &sky_shader,
            &terrain_shader,
            &water_shader,
            &inst_shader,
            &shield_shader,
            &vfx_shader,
        );

        let shield_fx = crate::shield_fx::ShieldGpu::new(device, &uniform_only_bgl, [&mat_bgl, &shadow_bgl, &bone_bgl]);

        // Post-processing pipelines: bright-pass -> bloom mip chain -> ACES tonemap (+ gamma) -> optional FXAA
        let post_single_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post_single_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let tonemap_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tonemap_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let post_single_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post_single_pl"),
            bind_group_layouts: &[&post_single_bgl],
            push_constant_ranges: &[],
        });
        let tonemap_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("tonemap_pl"),
            bind_group_layouts: &[&tonemap_bgl],
            push_constant_ranges: &[],
        });
        let bloom_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_bloom_shader"),
            source: wgpu::ShaderSource::Wgsl(BLOOM_SHADER_WGSL.into()),
        });
        let tonemap_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_tonemap_shader"),
            source: wgpu::ShaderSource::Wgsl(TONEMAP_SHADER_WGSL.into()),
        });
        let fxaa_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_fxaa_shader"),
            source: wgpu::ShaderSource::Wgsl(FXAA_SHADER_WGSL.into()),
        });

        let additive_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::OVER,
        };
        let bright_pipeline = create_fullscreen_pipeline(
            device,
            "bloom_bright_pipeline",
            &post_single_pl,
            &bloom_shader,
            "fs_bright",
            HDR_FORMAT,
            wgpu::BlendState::REPLACE,
        );
        let downsample_pipeline = create_fullscreen_pipeline(
            device,
            "bloom_downsample_pipeline",
            &post_single_pl,
            &bloom_shader,
            "fs_downsample",
            HDR_FORMAT,
            wgpu::BlendState::REPLACE,
        );
        let upsample_pipeline = create_fullscreen_pipeline(
            device,
            "bloom_upsample_pipeline",
            &post_single_pl,
            &bloom_shader,
            "fs_upsample",
            HDR_FORMAT,
            additive_blend,
        );
        let tonemap_direct_pipeline = create_fullscreen_pipeline(
            device,
            "tonemap_direct_pipeline",
            &tonemap_pl,
            &tonemap_shader,
            "fs_tonemap_direct",
            target_format,
            wgpu::BlendState::REPLACE,
        );
        let tonemap_fxaa_prep_pipeline = create_fullscreen_pipeline(
            device,
            "tonemap_fxaa_prep_pipeline",
            &tonemap_pl,
            &tonemap_shader,
            "fs_tonemap_fxaa_prep",
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::BlendState::REPLACE,
        );
        let fxaa_pipeline = create_fullscreen_pipeline(
            device,
            "fxaa_pipeline",
            &post_single_pl,
            &fxaa_shader,
            "fs_fxaa",
            target_format,
            wgpu::BlendState::REPLACE,
        );
        // Phase 263: panel backdrop-blur fullscreen pipelines.
        let panel_blur_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_panel_blur_shader"),
            source: wgpu::ShaderSource::Wgsl(PANEL_BLUR_SHADER_WGSL.into()),
        });
        let blur_down_pipeline = create_fullscreen_pipeline(
            device,
            "panel_blur_down_pipeline",
            &post_single_pl,
            &panel_blur_shader,
            "fs_down",
            target_format,
            wgpu::BlendState::REPLACE,
        );
        let blur_h_pipeline = create_fullscreen_pipeline(
            device,
            "panel_blur_h_pipeline",
            &post_single_pl,
            &panel_blur_shader,
            "fs_blur_h",
            target_format,
            wgpu::BlendState::REPLACE,
        );
        let blur_v_pipeline = create_fullscreen_pipeline(
            device,
            "panel_blur_v_pipeline",
            &post_single_pl,
            &panel_blur_shader,
            "fs_blur_v",
            target_format,
            wgpu::BlendState::REPLACE,
        );
        let ldr_copy_pipeline = create_fullscreen_pipeline(
            device,
            "panel_blur_copy_pipeline",
            &post_single_pl,
            &panel_blur_shader,
            "fs_copy",
            target_format,
            wgpu::BlendState::REPLACE,
        );

        let post = create_post_targets(
            device,
            width,
            height,
            active_aa,
            &post_single_bgl,
            &tonemap_bgl,
            &post_uniform_buf,
            &sampler_clamp,
            target_format,
            &bind_group_layout,
            &uniform_buf,
        );

        // LDR 2D HUD pipeline (composited on top of tonemapped/anti-aliased output, 1x, no depth)
        let hud_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_hud_shader"),
            source: wgpu::ShaderSource::Wgsl(HUD_SHADER_WGSL.into()),
        });
        let hud_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("hud_pipeline"),
            layout: Some(&decal_pl),
            vertex: wgpu::VertexState {
                module: &hud_shader,
                entry_point: Some("vs_main"),
                buffers: std::slice::from_ref(&hud_vertex_layout),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &hud_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        // Phase 263: panel fills over the blurred backdrop (tints replace).
        let panel_blur_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("panel_blur_pipeline"),
            layout: Some(&decal_pl),
            vertex: wgpu::VertexState {
                module: &hud_shader,
                entry_point: Some("vs_main"),
                buffers: std::slice::from_ref(&hud_vertex_layout),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &hud_shader,
                entry_point: Some("fs_panel_blur"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let strat_icon_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("strat_icon_pipeline"),
            layout: Some(&decal_pl),
            vertex: wgpu::VertexState {
                module: &hud_shader,
                entry_point: Some("vs_main"),
                buffers: &[hud_vertex_layout],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &hud_shader,
                entry_point: Some("fs_strat_icon"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("vertex_buf"),
            contents: bytemuck::cast_slice(&scene.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("index_buf"),
            contents: bytemuck::cast_slice(&scene.indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let static_overlay = if !scene.overlay_vertices.is_empty() && !scene.overlay_indices.is_empty() {
            let ov_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("static_overlay_vb"),
                contents: bytemuck::cast_slice(&scene.overlay_vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ov_ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("static_overlay_ib"),
                contents: bytemuck::cast_slice(&scene.overlay_indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            Some((ov_vb, ov_ib, scene.overlay_indices.len() as u32))
        } else {
            None
        };

        // Upload terrain decals
        let mut decal_batches = Vec::with_capacity(scene.decal_batches.len());
        for db in &scene.decal_batches {
            if db.vertices.is_empty() || db.indices.is_empty() {
                continue;
            }
            let Some(ref img) = db.albedo else {
                continue;
            };
            let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(&db.label),
                contents: bytemuck::cast_slice(&db.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(&db.label),
                contents: bytemuck::cast_slice(&db.indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            // Mipped: from afar a decal covers a few pixels, and its single full-size level
            // shimmered and speckled.
            let bg = create_rgba_bind_group_mipped(
                device,
                queue,
                &bind_group_layout,
                &uniform_buf,
                &sampler_clamp,
                &MippedRgba::new_decal(img),
                &db.label,
            );
            decal_batches.push((vb, ib, db.indices.len() as u32, bg));
        }

        // Phase 77: static environment props as LOD-chained cull records.
        let props = PropDraw::build(
            device,
            queue,
            &PropMaterialCtx {
                mat_bgl: &mat_bgl,
                uniform_buf: &uniform_buf,
                sampler: &sampler_repeat,
                default_spec_glow_view: &default_spec_glow_view,
                fallback: &overlay_mat_bind_group,
            },
            &scene.prop_batches,
        );

        let (sh_verts, sh_indices) = build_shield_hemisphere_mesh();
        let sh_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("shield_dome_vb"),
            contents: bytemuck::cast_slice(&sh_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let sh_ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("shield_dome_ib"),
            contents: bytemuck::cast_slice(&sh_indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let shield_mesh = (sh_vb, sh_ib, sh_indices.len() as u32);

        let mut resources = Self {
            ground_luma: scene
                .terrain_splat
                .as_ref()
                .and_then(crate::content_look::GroundLuma::from_splat)
                .map(std::sync::Arc::new),
            scene_pipes,
            casters,
            hud_pipeline,
            strat_icon_pipeline,
            bright_pipeline,
            downsample_pipeline,
            upsample_pipeline,
            tonemap_direct_pipeline,
            tonemap_fxaa_prep_pipeline,
            fxaa_pipeline,
            blur_down_pipeline,
            blur_h_pipeline,
            blur_v_pipeline,
            ldr_copy_pipeline,
            panel_blur_pipeline,
            target_format,
            mat_pl,
            decal_pl,
            decal_shadow_pl,
            sky_pl,
            terrain_pl,
            water_pl,
            inst_pl,
            uniform_only_pl,
            vfx_pl,
            scene_shader,
            decal_shader,
            sky_shader,
            terrain_shader,
            water_shader,
            inst_shader,
            shield_shader,
            vfx_shader,
            bind_group_layout,
            mat_bgl,
            default_spec_glow_view,
            bind_group,
            overlay_mat_bind_group,
            overlay_bind_group,
            minimap_bind_group,
            hud_icons_bind_group,
            hud_font_bind_group,
            hud_glyph_bind_group,
            hud_glyph_key: None,
            strat_icons_bind_group,
            uniform_only_bg,
            vfx_bgl,
            vfx_bind_group,
            vfx_array_set: false,
            strat_icons_set: false,
            post_single_bgl,
            tonemap_bgl,
            post_uniform_buf,
            post,
            target_is_srgb,
            msaa4_supported,
            bloom_enabled,
            active_aa,
            gamma,
            bloom_strength,
            bone_bgl,
            bone_buf,
            bone_buf_cap,
            bone_bind_group,
            fow_tex,
            shadow_view,
            shadow_bind_group,
            shadow_bgl,
            shadow_quality,
            csm_cfg: cascade_cfg(shadow_quality, &low_end),
            csm_buf,
            shadow_bounds,
            cascades: crate::shadows::ShadowCascades::EMPTY,
            terrain_chunks: terrain_shadow_chunks(device, &scene.vertices, &scene.indices),
            shadow_unit_batches: None,
            shadow_params,
            sky_vb,
            sky_bind_group,
            sky_fallback_bg,
            sampler_clamp,
            sampler_repeat,
            uniform_buf,
            vertex_buf,
            index_buf,
            index_count: scene.indices.len() as u32,
            terrain_bind_group,
            water_draw,
            water_quality: WaterQuality::Off,
            water2: None,
            water_src: scene.water.as_ref().filter(|w| !w.indices.is_empty()).map(|w| {
                let sky = if w.ext.water_cube.is_none() { scene.sky_cube.clone() } else { None };
                Box::new((w.ext.clone(), w.water_ramp.clone(), sky))
            }),
            terrain_bgl,
            water_visible: false,
            wake_mesh: None,
            wake_rev: u64::MAX,
            shore_mesh: None,
            contact_mesh: None,
            soft_overlay: None,
            soft_overlay_bg,
            shore_scratch: Vec::new(),
            refl_cull_view: None,
            refl_unit_batches: None,
            cull_shadow_views: 0,
            decal_batches,
            dyn_decal_bgs: Vec::new(),
            dyn_decal_geo: Vec::new(),
            tarmac_textures: Vec::new(),
            tarmac_bgs: Vec::new(),
            tarmac_geo: Vec::new(),
            tarmac_key: (u64::MAX, 0),
            tarmac_preloaded: false,
            tarmac_late: None,
            dyn_decal_rev: [u64::MAX; crate::decals::KINDS],
            trees_rev: u64::MAX,
            static_overlay,
            props,
            unit_mesh_fade: 1.0,
            device: device.clone(),
            last_eye: camera.eye_position(),
            unit_batches: Vec::new(),
            ghost_batches: Vec::new(),
            phase_batches: Vec::new(),
            shield_fx,
            unit_cull: None,
            unit_cull_active: false,
            particles: None,
            particle_stats: crate::vfx::PoolStats::default(),
            base_vertex_ok: false,
            shield_mesh,
            shield_instances: None,
            vfx_draw: None,
            dynamic: None,
            hud_strat_icons: None,
            hud_minimap: None,
            hud_bg: None,
            hud_blur: None,
            hud_icons: None,
            hud_text: None,
            hud_ttf: None,
            hud_glyph: None,
            hud_dots: None,
            hud_dot_ids: Vec::new(),
            hud_dot_draws: Vec::new(),
            lighting,
            map_size,
            water_levels,
            last_view_proj: uniforms.view_proj,
            last_uniforms: uniforms,
            start_time,
            fixed_time: None,
            queue: queue.clone(),
            draw_stats: std::cell::Cell::new(DrawStats::default()),
            gpu_timer: None,
            governor: crate::low_end::FrameGovernor::new(&low_end),
            low_end,
            out_size,
            render_scale,
            frame_no: 0,
            shadow_valid: false,
            refl_valid: false,
            pending_cascades: None,
        };
        resources.set_water_quality(device, crate::settings::water_quality());
        // Snapshot paths encode right after construction: fit the cascades for `camera` now.
        resources.refresh_cascades(queue, camera);
        resources.refresh_water(queue, &uniforms);
        resources
    }

    /// Counters recorded by the last [`Self::encode_draw`].
    pub(crate) fn draw_stats(&self) -> DrawStats {
        self.draw_stats.get()
    }

    /// Phase 74: enables GPU-driven unit culling when the adapter has compute shaders and
    /// indirect execution (and `FARUST_CULL` does not force the CPU path). Returns whether the
    /// GPU path is on.
    /// Also records whether the adapter supports non-zero `base_vertex` draws.
    /// Phase 78: also turns on the compute particle pool when supported (`FARUST_PARTICLES`).
    pub(crate) fn enable_gpu_culling(&mut self, adapter: &wgpu::Adapter, device: &wgpu::Device) -> bool {
        self.base_vertex_ok = adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::BASE_VERTEX);
        self.set_gpu_particles(
            device,
            crate::gpu_particles::gpu_particles_requested() && crate::gpu_particles::supported(adapter),
        );
        self.set_gpu_culling(
            device,
            crate::gpu_cull::gpu_cull_requested() && crate::gpu_cull::CullSupport::of(adapter).gpu,
        )
    }

    /// Phase 109: configures deterministic offline rendering — disables the GPU unit/prop
    /// culling path (its compute pass compacts instances with `atomicAdd`, so instance order
    /// and thus blend order of overlapping transparent draws can differ between runs) and the
    /// compute particle pool, using the CPU culling / particle fallbacks instead.
    pub(crate) fn enable_deterministic_mode(&mut self, device: &wgpu::Device) {
        self.set_gpu_particles(device, false);
        self.set_gpu_culling(device, false);
    }

    /// Phase 78: switches between the compute particle pool (`on`, caller checked support) and
    /// the CPU fallback. Returns whether the pool is on (Phase 177: off when the one-time
    /// self-test failed on this device).
    pub(crate) fn set_gpu_particles(&mut self, device: &wgpu::Device, on: bool) -> bool {
        if on && self.particles.is_none() {
            // Phase 177: a one-time compaction self-test; CPU particles if this driver miscounts.
            let mut pool = crate::gpu_particles::GpuParticlePool::new(device, &self.queue);
            if crate::gpu_particles::self_test_passes(&mut pool, device) {
                self.particles = Some(pool);
            }
        } else if !on {
            self.particles = None;
        }
        self.particles.is_some()
    }

    pub(crate) fn gpu_particles_active(&self) -> bool {
        self.particles.is_some()
    }

    /// Phase 78: this frame's spawns and camera for the compute pool (no-op on the CPU path).
    pub(crate) fn upload_particles(
        &mut self,
        device: &wgpu::Device,
        frame: crate::gpu_particles::GpuParticleFrame,
        cam_right: [f32; 3],
        cam_up: [f32; 3],
        planes: &[[f32; 4]; 6],
    ) {
        if let Some(p) = self.particles.as_mut() {
            p.upload(device, frame, cam_right, cam_up, planes);
        }
    }

    pub(crate) fn set_particle_stats(&mut self, stats: crate::vfx::PoolStats) {
        self.particle_stats = stats;
    }

    pub(crate) fn particle_stats(&self) -> crate::vfx::PoolStats {
        self.particle_stats
    }

    /// Switches between the GPU culling path (`on`, caller checked support) and the CPU fallback.
    pub(crate) fn set_gpu_culling(&mut self, device: &wgpu::Device, on: bool) -> bool {
        if on && self.unit_cull.is_none() {
            self.unit_cull = Some(crate::gpu_cull::GpuCuller::new(device));
            self.props.set_gpu(Some(device));
        } else if !on {
            self.unit_cull = None;
            self.unit_cull_active = false;
            if self.props.gpu.is_some() {
                self.props.set_gpu(None);
            }
        }
        let queue = self.queue.clone();
        self.cull_props(&queue, self.last_eye);
        self.unit_cull.is_some()
    }

    /// Phase 77: culls the props for the current camera, cascades and water reflection (main
    /// view = LOD eye; shadows coarser + hard switch; reflection only with `reflect_props`).
    fn cull_props(&mut self, queue: &wgpu::Queue, eye: [f32; 3]) {
        if self.props.is_empty() {
            return;
        }
        let mut views =
            vec![crate::gpu_cull::CullView::new(&self.last_view_proj, eye).with_lod(crate::mesh_lod::lod_bias(), true)];
        if self.csm_cfg.is_some() {
            views.extend(self.cascades.view_proj[..self.cascades.count].iter().map(|vp| {
                crate::gpu_cull::CullView::new(vp, eye)
                    .with_lod(crate::mesh_lod::SHADOW_LOD_SCALE * crate::mesh_lod::lod_bias(), false)
            }));
        }
        let shadow_views = views.len() as u32 - 1;
        let mut refl_view = None;
        if self.water_visible
            && let Some(w) = self.water2.as_ref().filter(|w| w.cfg.reflect_props)
        {
            refl_view = Some(views.len() as u32);
            views.push(
                crate::water::reflection_cull_view(&self.last_view_proj, eye, w.elevation)
                    .with_lod(crate::mesh_lod::REFLECTION_LOD_SCALE * crate::mesh_lod::lod_bias(), true),
            );
        }
        let device = self.device.clone();
        self.props.cull(&device, queue, &views, shadow_views, refl_view);
    }

    /// Phase 74: this frame's unit / wreck / projectile instances. With GPU culling the records
    /// go to the compute pass as they are; otherwise they are culled here on the CPU (same
    /// predicate) into classic instanced batches.
    /// Phase 75: `shadow` are the shadow cascades' cull views ([`Self::shadow_cull_views`]),
    /// culled with the same predicate (GPU: same dispatch; CPU: one pass per cascade).
    /// Phase 76: `reflection` ([`Self::reflection_cull_view`]) is culled the same way, as the view
    /// after the cascades (GPU) or into its own batches (CPU).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn set_unit_draw_list(
        &mut self,
        device: &wgpu::Device,
        list: &crate::gpu_cull::UnitDrawList,
        templates: &std::collections::BTreeMap<String, GpuMeshTemplate>,
        view: &crate::gpu_cull::CullView,
        shadow: &[crate::gpu_cull::CullView],
        reflection: Option<&crate::gpu_cull::CullView>,
        pool: Option<&crate::jobs::WorkerPool>,
    ) {
        self.set_ghost_batches(device, list, templates);
        self.set_phase_batches(device, list, templates);
        if let Some(c) = self.unit_cull.as_mut() {
            let shadow = &shadow[..shadow.len().min(crate::shadows::MAX_CASCADES)];
            self.cull_shadow_views = shadow.len() as u32;
            self.refl_cull_view = reflection.map(|_| 1 + shadow.len() as u32);
            match reflection {
                Some(r) => {
                    let mut extra = shadow.to_vec();
                    extra.push(*r);
                    c.upload(device, &self.queue, list, view, &extra, |k| templates.get(k), pool);
                }
                None => c.upload(device, &self.queue, list, view, shadow, |k| templates.get(k), pool),
            }
            self.unit_cull_active = true;
            // Release the CPU-path instance buffers' draw entries (buffers are recycled).
            self.unit_batches.clear();
            if let Some(per) = self.shadow_unit_batches.as_mut() {
                per.iter_mut().for_each(Vec::clear);
            }
            if let Some(b) = self.refl_unit_batches.as_mut() {
                b.clear();
            }
            return;
        }
        self.unit_cull_active = false;
        self.refl_cull_view = None;
        let batches_of = |per_batch: &[Vec<GpuUnitInstance>]| -> Vec<(usize, usize)> {
            list.keys
                .iter()
                .zip(per_batch)
                .enumerate()
                .filter(|(_, (k, _))| templates.contains_key(k.as_str()))
                .map(|(b, (_, insts))| (b, insts.len()))
                .collect()
        };
        let per_batch = list.cpu_cull(view);
        let main: Vec<(&GpuMeshTemplate, &[GpuUnitInstance])> = batches_of(&per_batch)
            .into_iter()
            .map(|(b, _)| (&templates[&list.keys[b]], per_batch[b].as_slice()))
            .collect();
        self.set_unit_batches(device, main);
        let mut per_cascade = self.shadow_unit_batches.take().unwrap_or_default();
        per_cascade.resize_with(shadow.len(), Vec::new);
        for (k, sv) in shadow.iter().enumerate() {
            let per_batch = list.cpu_cull(sv);
            let batches: Vec<(&GpuMeshTemplate, &[GpuUnitInstance])> = batches_of(&per_batch)
                .into_iter()
                .map(|(b, _)| (&templates[&list.keys[b]], per_batch[b].as_slice()))
                .collect();
            fill_unit_batches(device, &self.queue, &mut per_cascade[k], batches);
        }
        self.shadow_unit_batches = Some(per_cascade);
        let mut refl = self.refl_unit_batches.take().unwrap_or_default();
        match reflection {
            Some(rv) => {
                let per_batch = list.cpu_cull(rv);
                let batches: Vec<(&GpuMeshTemplate, &[GpuUnitInstance])> = batches_of(&per_batch)
                    .into_iter()
                    .map(|(b, _)| (&templates[&list.keys[b]], per_batch[b].as_slice()))
                    .collect();
                fill_unit_batches(device, &self.queue, &mut refl, batches);
            }
            None => refl.clear(),
        }
        self.refl_unit_batches = Some(refl);
    }

    /// Phase 202: uploads `list`'s translucent construction ghosts, one batch per template, in
    /// list order (sorted by template so equal meshes share a draw).
    fn set_ghost_batches(
        &mut self,
        device: &wgpu::Device,
        list: &crate::gpu_cull::UnitDrawList,
        templates: &std::collections::BTreeMap<String, GpuMeshTemplate>,
    ) {
        if list.translucent.is_empty() && self.ghost_batches.is_empty() {
            return;
        }
        let mut per: std::collections::BTreeMap<u32, Vec<GpuUnitInstance>> = std::collections::BTreeMap::new();
        for (b, inst) in &list.translucent {
            per.entry(*b).or_default().push(*inst);
        }
        let batches: Vec<(&GpuMeshTemplate, &[GpuUnitInstance])> = per
            .iter()
            .filter_map(|(b, insts)| {
                let key = list.keys.get(*b as usize)?;
                Some((templates.get(key)?, insts.as_slice()))
            })
            .collect();
        fill_unit_batches(device, &self.queue, &mut self.ghost_batches, batches);
    }

    /// Phase 220: uploads `list`'s `PhaseShield` shells, one batch per template.
    fn set_phase_batches(
        &mut self,
        device: &wgpu::Device,
        list: &crate::gpu_cull::UnitDrawList,
        templates: &std::collections::BTreeMap<String, GpuMeshTemplate>,
    ) {
        if list.phase_shell.is_empty() {
            self.phase_batches.clear();
            return;
        }
        let mut per: std::collections::BTreeMap<u32, Vec<GpuUnitInstance>> = std::collections::BTreeMap::new();
        for (b, inst) in list.phase_shell_instances() {
            per.entry(b).or_default().push(inst);
        }
        let batches: Vec<(&GpuMeshTemplate, &[GpuUnitInstance])> = per
            .iter()
            .filter_map(|(b, insts)| {
                let key = list.keys.get(*b as usize)?;
                Some((templates.get(key)?, insts.as_slice()))
            })
            .collect();
        fill_unit_batches(device, &self.queue, &mut self.phase_batches, batches);
    }

    /// Phase 220: this frame's FA shield bubbles and impact sections; uploads the FA art the
    /// first time it is given.
    pub(crate) fn set_shield_fx(
        &mut self,
        device: &wgpu::Device,
        f: &crate::shield_fx::FrameState,
        assets: Option<&crate::shield_fx::ShieldAssets>,
    ) {
        if let Some(a) = assets
            && !self.shield_fx.has_assets()
        {
            let queue = self.queue.clone();
            self.shield_fx.upload_assets(device, &queue, a);
        }
        if self.shield_fx.has_assets() {
            self.shield_fx.ensure_pipelines(device, self.active_aa.sample_count());
        }
        self.shield_fx.set_instances(device, f);
    }

    /// Phase 75: cull views of this frame's shadow cascades for `camera` (empty when shadows
    /// are off or nothing is visible). LOD selection stays on the camera eye.
    pub(crate) fn shadow_cull_views(&self, camera: &OrbitCamera) -> Vec<crate::gpu_cull::CullView> {
        let c = self.fit_cascades(camera);
        let eye = crate::mesh_lod::lod_eye(camera);
        // Phase 77: casters use coarser LODs, switched hard (depth-only pass, no dither).
        c.view_proj[..c.count]
            .iter()
            .map(|vp| {
                crate::gpu_cull::CullView::new(vp, eye)
                    .with_lod(crate::mesh_lod::SHADOW_LOD_SCALE * crate::mesh_lod::lod_bias(), false)
            })
            .collect()
    }

    /// Fits this frame's cascades to `camera` and uploads them (nothing when shadows are off).
    fn refresh_cascades(&mut self, queue: &wgpu::Queue, camera: &OrbitCamera) {
        if self.csm_cfg.is_some() {
            let c = self.fit_cascades(camera);
            // Phase 94: with half-rate shadows the receivers keep the matrices the cached atlas
            // was rendered with; the new fit is applied by the next frame that renders it.
            if self.low_end.half_rate() && self.shadow_valid {
                self.pending_cascades = Some(c);
            } else {
                self.apply_cascades(queue, c);
            }
        }
    }

    fn apply_cascades(&mut self, queue: &wgpu::Queue, c: crate::shadows::ShadowCascades) {
        if let Some(cfg) = self.csm_cfg {
            self.cascades = c;
            let u = crate::shadows::CsmUniform::new(&self.cascades, &cfg);
            queue.write_buffer(&self.csm_buf, 0, bytemuck::bytes_of(&u));
            self.casters.write(queue, &self.cascades);
        }
    }

    /// Phase 94: which of the cached passes this frame renders: `(shadows, reflection)`.
    /// Without half-rate updates both, every frame; else shadows on even and the reflection on
    /// odd frames, and either one at once when its cached image is not valid.
    pub(crate) fn half_rate_due(&self) -> (bool, bool) {
        if !self.low_end.half_rate() {
            return (true, true);
        }
        let even = self.frame_no.is_multiple_of(2);
        (even || !self.shadow_valid, !even || !self.refl_valid)
    }

    /// Phase 94: the low-end profile the renderer was built with.
    #[allow(dead_code)] // bench output
    pub(crate) fn low_end_profile(&self) -> crate::low_end::RenderProfile {
        self.low_end
    }

    /// Phase 94: current 3D render scale (1 = native).
    #[allow(dead_code)] // bench output
    pub(crate) fn render_scale(&self) -> f32 {
        self.render_scale
    }

    /// Phase 94: render scale / budget scale of every frame the governor saw.
    #[allow(dead_code)] // bench output
    pub(crate) fn governor_history(&self) -> &[(f32, f32)] {
        &self.governor.history
    }

    /// Phase 94: sets the 3D render scale (quantised; the HDR / depth / bloom targets are
    /// rebuilt at the new size, the HUD stays at the window size). Returns whether it changed.
    pub(crate) fn set_render_scale(&mut self, device: &wgpu::Device, scale: f32) -> bool {
        let scale = crate::low_end::quantize_scale(scale);
        if (scale - self.render_scale).abs() < 1e-4 {
            return false;
        }
        self.render_scale = scale;
        let (w, h) = crate::low_end::scaled_size(self.out_size, scale);
        self.rebuild_targets(device, w, h);
        true
    }

    /// Phase 94: feeds one frame's CPU and GPU time (ms) to the low-end governor (dynamic
    /// resolution, particle / decal budgets). No-op for the stock profile.
    pub(crate) fn low_end_frame(&mut self, device: &wgpu::Device, cpu_ms: f64, gpu_ms: f64) {
        if !self.governor.active() {
            return;
        }
        let target = crate::low_end::FrameGovernor::target_ms(crate::low_end::battery_cap_now(&self.low_end));
        if let Some(s) = self.governor.frame(cpu_ms as f32, gpu_ms as f32, target) {
            self.set_render_scale(device, s);
        }
    }

    /// Fits the active quality's cascades to `camera` (empty when off).
    fn fit_cascades(&self, camera: &OrbitCamera) -> crate::shadows::ShadowCascades {
        match (&self.csm_cfg, &self.shadow_bounds) {
            (Some(cfg), Some(b)) => {
                let sd = norm3_or(self.lighting.sun_direction, [0.46, 0.71, 0.53]);
                crate::shadows::compute_cascades(camera, sd, b, cfg)
            }
            _ => crate::shadows::ShadowCascades::EMPTY,
        }
    }

    /// Active shadow quality.
    #[allow(dead_code)] // bench output and tests
    pub(crate) fn shadow_quality(&self) -> ShadowQuality {
        self.shadow_quality
    }

    /// Blocking readback of the last GPU cull (`None` on the CPU path): sorted
    /// `(record, batch)` visible set and per-batch counts.
    #[allow(dead_code)] // bench statistics and tests
    pub(crate) fn read_gpu_cull(&self, device: &wgpu::Device) -> Option<crate::gpu_cull::CullReadback> {
        let c = self.unit_cull.as_ref().filter(|_| self.unit_cull_active)?;
        Some(c.read_visible(device, &self.queue))
    }

    /// Enables render-pass timestamp queries when the device has `TIMESTAMP_QUERY`.
    /// Returns whether GPU timing is active.
    pub(crate) fn enable_gpu_timer(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) -> bool {
        if self.gpu_timer.is_none() {
            self.gpu_timer = GpuTimer::new(device, queue);
        }
        self.gpu_timer.is_some()
    }

    /// Call right after `queue.submit` of a frame encoded with [`Self::encode_draw`]: requests
    /// the timestamp readback when this frame wrote queries.
    pub(crate) fn gpu_timer_after_submit(&self) {
        let Some(t) = &self.gpu_timer else {
            return;
        };
        use std::sync::atomic::Ordering;
        if t.state.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            let st = Arc::clone(&t.state);
            t.readback.slice(..).map_async(wgpu::MapMode::Read, move |res| {
                st.store(if res.is_ok() { 3 } else { 0 }, Ordering::Release);
            });
        }
    }

    /// Collects a finished timestamp readback (after a `device.poll`). Returns
    /// `(shadow_ms, main_ms)` of the most recent timed frame and feeds the profiler.
    pub(crate) fn poll_gpu_timer(&self) -> Option<(f64, f64)> {
        let t = self.gpu_timer.as_ref()?;
        use std::sync::atomic::Ordering;
        if t.state.load(Ordering::Acquire) == 3 {
            let ts: [u64; 11] = {
                let data = t.readback.slice(..).get_mapped_range();
                let mut ts = [0u64; 11];
                for (i, &c) in data.as_chunks::<8>().0.iter().take(11).enumerate() {
                    ts[i] = u64::from_le_bytes(c);
                }
                ts
            };
            t.readback.unmap();
            let ms = |a: u64, b: u64| b.saturating_sub(a) as f64 * f64::from(t.period_ns) / 1e6;
            let shadow = if t.shadow_written.get() { ms(ts[0], ts[1]) } else { 0.0 };
            let refl = if t.refl_written.get() { ms(ts[6], ts[7]) } else { 0.0 };
            let scene = ms(ts[2], ts[3]);
            let post = ms(ts[4], ts[5]);
            t.last_ms.set(Some((shadow, refl + scene + post)));
            t.last_refl_ms.set(refl);
            let particles = if t.particles_written.get() { ms(ts[8], ts[9]) } else { 0.0 };
            t.last_particles_ms.set(particles);
            t.last_span_ms.set(gpu_frame_span_ms(
                &ts,
                t.shadow_written.get(),
                t.refl_written.get(),
                t.particles_written.get(),
                t.period_ns,
            ));
            crate::profiler::record_ms("gpu.particles_compute", particles);
            crate::profiler::record_ms("gpu.reflection_pass", refl);
            crate::profiler::record_ms("gpu.shadow_pass", shadow);
            crate::profiler::record_ms("gpu.main_pass", scene);
            crate::profiler::record_ms("gpu.post_pass", post);
            t.state.store(0, Ordering::Release);
        }
        t.last_ms.get()
    }

    /// Pins the shader clock (water waves, shield bands) for byte-comparable renders.
    #[allow(dead_code)] // tests
    pub(crate) fn set_fixed_time(&mut self, t: Option<f32>) {
        self.fixed_time = t;
    }

    /// Phase 78: particle compute pass GPU time of the last timed frame (0 without the pool;
    /// not part of `poll_gpu_timer`'s main time).
    #[allow(dead_code)] // bench output
    pub(crate) fn last_particles_gpu_ms(&self) -> f64 {
        self.gpu_timer.as_ref().map_or(0.0, |t| t.last_particles_ms.get())
    }

    /// Phase 94: whole-frame GPU time of the last timed frame (see
    /// [`gpu_frame_span_ms`]; 0 without a timer).
    pub(crate) fn last_gpu_frame_ms(&self) -> f64 {
        self.gpu_timer.as_ref().map_or(0.0, |t| t.last_span_ms.get())
    }

    /// Phase 76: water reflection pass GPU time of the last timed frame (0 without one).
    #[allow(dead_code)] // bench output
    pub(crate) fn last_reflection_gpu_ms(&self) -> f64 {
        self.gpu_timer.as_ref().map_or(0.0, |t| t.last_refl_ms.get())
    }

    /// Cloned handle of the queue these resources were created with (render-glue uploads).
    pub(crate) fn queue(&self) -> wgpu::Queue {
        self.queue.clone()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_mesh_template(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[GpuVertex],
        indices: &[u32],
        albedo: Option<&RgbaImage>,
        spec_glow: Option<&SpecGlowMap>,
        label: &str,
    ) -> GpuMeshTemplate {
        let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let bind_group = match albedo {
            Some(img) => create_material_bind_group(
                device,
                queue,
                &self.mat_bgl,
                &self.uniform_buf,
                &self.sampler_repeat,
                img,
                spec_glow,
                &self.default_spec_glow_view,
                label,
            ),
            None => self.overlay_mat_bind_group.clone(),
        };
        GpuMeshTemplate { vertex_buf, index_buf, index_count: indices.len() as u32, bind_group, alpha_cutout: false }
    }

    pub(crate) fn set_unit_batches(
        &mut self,
        device: &wgpu::Device,
        batches: Vec<(&GpuMeshTemplate, &[GpuUnitInstance])>,
    ) {
        // Batches set directly (not through a draw list) cast into every cascade.
        self.shadow_unit_batches = None;
        fill_unit_batches(device, &self.queue, &mut self.unit_batches, batches);
    }

    pub(crate) fn set_minimap_texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, img: &RgbaImage) {
        self.minimap_bind_group = create_rgba_bind_group(
            device,
            queue,
            &self.bind_group_layout,
            &self.uniform_buf,
            &self.sampler_clamp,
            img,
            "minimap_tex",
        );
    }

    pub(crate) fn set_hud_icons_texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, img: &RgbaImage) {
        self.hud_icons_bind_group = create_rgba_bind_group(
            device,
            queue,
            &self.bind_group_layout,
            &self.uniform_buf,
            &self.sampler_clamp,
            img,
            "hud_icons_tex",
        );
    }

    pub(crate) fn set_hud_font_texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, img: &RgbaImage) {
        self.hud_font_bind_group = create_rgba_bind_group(
            device,
            queue,
            &self.bind_group_layout,
            &self.uniform_buf,
            &self.sampler_clamp,
            img,
            "hud_font_tex",
        );
    }

    /// Phase 263: panel fills drawn over the blurred backdrop.
    pub(crate) fn set_hud_blur(&mut self, device: &wgpu::Device, verts: &[HudVertex], indices: &[u32]) {
        DynamicMeshBuf::upload(&mut self.hud_blur, device, &self.queue, verts, indices, "hud_blur");
    }

    pub(crate) fn set_hud_ttf(&mut self, device: &wgpu::Device, verts: &[HudVertex], indices: &[u32]) {
        DynamicMeshBuf::upload(&mut self.hud_ttf, device, &self.queue, verts, indices, "hud_ttf");
    }

    /// U-35: the HUD's fallback-font glyphs (textured with [`Self::sync_hud_glyph_texture`]).
    pub(crate) fn set_hud_glyphs(&mut self, device: &wgpu::Device, verts: &[HudVertex], indices: &[u32]) {
        DynamicMeshBuf::upload(&mut self.hud_glyph, device, &self.queue, verts, indices, "hud_glyph");
    }

    /// U-35: uploads `fonts`' fallback glyph cache when it changed since the last upload.
    pub(crate) fn sync_hud_glyph_texture(
        &mut self,
        device: &wgpu::Device,
        fonts: &std::sync::Arc<crate::ui_kit::Fonts>,
    ) {
        let id = std::sync::Arc::as_ptr(fonts) as usize;
        let have = self.hud_glyph_key;
        let Some(Some((generation, img))) = fonts
            .with_glyph_cache(|img, generation| (have != Some((id, generation))).then(|| (generation, img.clone())))
        else {
            return;
        };
        self.hud_glyph_bind_group = create_rgba_bind_group(
            device,
            &self.queue,
            &self.bind_group_layout,
            &self.uniform_buf,
            &self.sampler_clamp,
            &img,
            "hud_glyph_tex",
        );
        self.hud_glyph_key = Some((id, generation));
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn set_hud(
        &mut self,
        device: &wgpu::Device,
        minimap_v: &[HudVertex],
        minimap_i: &[u32],
        bg_v: &[HudVertex],
        bg_i: &[u32],
        icons_v: &[HudVertex],
        icons_i: &[u32],
        text_v: &[HudVertex],
        text_i: &[u32],
    ) {
        DynamicMeshBuf::upload(&mut self.hud_minimap, device, &self.queue, minimap_v, minimap_i, "hud_minimap");
        DynamicMeshBuf::upload(&mut self.hud_bg, device, &self.queue, bg_v, bg_i, "hud_bg");
        DynamicMeshBuf::upload(&mut self.hud_icons, device, &self.queue, icons_v, icons_i, "hud_icons");
        DynamicMeshBuf::upload(&mut self.hud_text, device, &self.queue, text_v, text_i, "hud_text");
        self.hud_dot_draws.clear();
    }

    /// Phase 74: this frame's minimap dot layers (`(foreground index position, layer)`, after
    /// [`Self::set_hud`]). Layers are re-uploaded only when the set of layer ids changes.
    pub(crate) fn set_hud_dots(&mut self, device: &wgpu::Device, dots: &[(u32, Arc<crate::hud::DotMesh>)]) {
        self.hud_dot_draws.clear();
        let mut uniq: Vec<&crate::hud::DotMesh> = Vec::new();
        for (_, m) in dots {
            if !m.i.is_empty() && !uniq.iter().any(|u| u.id == m.id) {
                uniq.push(m);
            }
        }
        if uniq.is_empty() {
            return;
        }
        let ids: Vec<u64> = uniq.iter().map(|m| m.id).collect();
        if ids != self.hud_dot_ids || self.hud_dots.is_none() {
            let segs: Vec<(&[HudVertex], &[u32])> = uniq.iter().map(|m| (m.v.as_slice(), m.i.as_slice())).collect();
            if self.base_vertex_ok || segs.len() <= 1 {
                DynamicMeshBuf::upload_segments(&mut self.hud_dots, device, &self.queue, &segs, "hud_dots", None);
            } else {
                let mut v = Vec::new();
                let mut i = Vec::new();
                let mut ranges = Vec::new();
                for (sv, si) in &segs {
                    let base = v.len() as u32;
                    ranges.push((i.len() as u32, si.len() as u32, 0));
                    v.extend_from_slice(sv);
                    i.extend(si.iter().map(|&x| x + base));
                }
                DynamicMeshBuf::upload(&mut self.hud_dots, device, &self.queue, &v, &i, "hud_dots");
                if let Some(b) = self.hud_dots.as_mut() {
                    b.ranges = ranges;
                }
            }
            self.hud_dot_ids = ids;
        }
        let Some(buf) = self.hud_dots.as_ref() else {
            return;
        };
        for (pos, m) in dots {
            if let Some(k) = self.hud_dot_ids.iter().position(|&id| id == m.id)
                && let Some(&(first, n, base)) = buf.ranges.get(k)
            {
                self.hud_dot_draws.push((*pos, first, n, base));
            }
        }
    }

    /// Replaces the main terrain vertex/index buffers after live heightmap edits.
    pub(crate) fn update_terrain_mesh(&mut self, device: &wgpu::Device, vertices: &[GpuVertex], indices: &[u32]) {
        if vertices.is_empty() || indices.is_empty() {
            self.index_count = 0;
            return;
        }
        self.vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene_vb_edited"),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene_ib_edited"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        self.index_count = indices.len() as u32;
        self.terrain_chunks = terrain_shadow_chunks(device, vertices, indices);
    }

    /// Replaces the static 3D overlay (marker beacons / legacy water quad).
    pub(crate) fn update_static_overlay(&mut self, device: &wgpu::Device, vertices: &[GpuVertex], indices: &[u32]) {
        if vertices.is_empty() || indices.is_empty() {
            self.static_overlay = None;
            return;
        }
        let ov_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("static_overlay_vb_edited"),
            contents: bytemuck::cast_slice(vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ov_ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("static_overlay_ib_edited"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        self.static_overlay = Some((ov_vb, ov_ib, indices.len() as u32));
    }

    /// Replaces the static prop batches after placing or deleting props in the map editor.
    /// Phase 41: textures for the dynamic decal kinds (missing ones are never drawn).
    pub(crate) fn set_dynamic_decal_textures(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        images: &[Option<RgbaImage>],
    ) {
        self.dyn_decal_bgs = images
            .iter()
            .enumerate()
            .map(|(k, img)| {
                img.as_ref().map(|img| {
                    // Mipped like the map decals (far marks shimmered on one level).
                    create_rgba_bind_group_mipped(
                        device,
                        queue,
                        &self.bind_group_layout,
                        &self.uniform_buf,
                        &self.sampler_clamp,
                        &MippedRgba::new_decal(img),
                        &format!("dyn_decal_{k}"),
                    )
                })
            })
            .collect();
        self.dyn_decal_geo = (0..images.len()).map(|_| None).collect();
        self.dyn_decal_rev = [u64::MAX; crate::decals::KINDS];
    }

    /// Issue #50: decode late tarmac textures off the frame thread from now on.
    pub(crate) fn load_late_tarmacs_in_background(&mut self) {
        self.tarmac_late = Some(crate::tarmacs::LateTextures::default());
    }

    /// Issue #50: a late tarmac texture is on its way (needs further frames to show).
    pub(crate) fn tarmac_pending(&self) -> bool {
        self.tarmac_late.as_ref().is_some_and(crate::tarmacs::LateTextures::pending)
    }

    /// Phase 219: the tarmac texture paths uploaded so far (in bind-group order).
    pub(crate) fn tarmac_textures(&self) -> &[String] {
        &self.tarmac_textures
    }

    /// Phase 219: adds tarmac textures (`None`: missing in the install, nothing drawn).
    pub(crate) fn add_tarmac_textures(&mut self, device: &wgpu::Device, textures: Vec<(String, Option<MippedRgba>)>) {
        for (path, img) in textures {
            let label = format!("tarmac_{}", self.tarmac_bgs.len());
            let bg = img.as_ref().map(|img| {
                let view =
                    upload_texture_2d_mipped(device, &self.queue, img, wgpu::TextureFormat::Rgba8UnormSrgb, &label);
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(&label),
                    layout: &self.bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: self.uniform_buf.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.sampler_clamp),
                        },
                    ],
                })
            });
            self.tarmac_textures.push(path);
            self.tarmac_bgs.push(bg);
            self.tarmac_geo.push(None);
        }
        self.tarmac_key = (u64::MAX, 0);
    }

    /// Phase 219: replaces the tarmac geometry (one mesh per texture, in texture order).
    pub(crate) fn set_tarmac_geometry(
        &mut self,
        device: &wgpu::Device,
        meshes: &[(Vec<crate::scene::GpuVertex>, Vec<u32>)],
    ) {
        for (slot, (vertices, indices)) in self.tarmac_geo.iter_mut().zip(meshes) {
            *slot = (!indices.is_empty()).then(|| {
                let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("tarmac_vb"),
                    contents: bytemuck::cast_slice(vertices),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("tarmac_ib"),
                    contents: bytemuck::cast_slice(indices),
                    usage: wgpu::BufferUsages::INDEX,
                });
                (vb, ib, indices.len() as u32)
            });
        }
    }

    /// Phase 41: replaces the geometry of dynamic decal `kind`.
    pub(crate) fn set_dynamic_decals(
        &mut self,
        device: &wgpu::Device,
        kind: usize,
        vertices: &[crate::scene::GpuVertex],
        indices: &[u32],
    ) {
        let Some(slot) = self.dyn_decal_geo.get_mut(kind) else { return };
        *slot = (!indices.is_empty()).then(|| {
            let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("dyn_decal_vb"),
                contents: bytemuck::cast_slice(vertices),
                usage: wgpu::BufferUsages::VERTEX,
            });
            let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("dyn_decal_ib"),
                contents: bytemuck::cast_slice(indices),
                usage: wgpu::BufferUsages::INDEX,
            });
            (vb, ib, indices.len() as u32)
        });
    }

    pub(crate) fn update_prop_batches(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        prop_batches: &[crate::scene::PropMeshBatch],
    ) {
        let gpu = self.props.gpu.is_some();
        self.props = PropDraw::build(
            device,
            queue,
            &PropMaterialCtx {
                mat_bgl: &self.mat_bgl,
                uniform_buf: &self.uniform_buf,
                sampler: &self.sampler_repeat,
                default_spec_glow_view: &self.default_spec_glow_view,
                fallback: &self.overlay_mat_bind_group,
            },
            prop_batches,
        );
        if gpu {
            self.props.set_gpu(Some(device));
        }
        // Phase 153: the rebuilt props stand again; the next frame re-poses the felled trees.
        self.trees_rev = u64::MAX;
        self.cull_props(queue, self.last_eye);
    }

    /// Phase 154: hides reclaimed props (`Skirmish::props_gone`) without rebuilding the
    /// prop templates (see [`hide_reclaimed_records`]).
    pub(crate) fn hide_reclaimed_props(&mut self, queue: &wgpu::Queue, gone: &[(u32, u32)]) {
        let set: std::collections::HashSet<(u32, u32)> = gone.iter().copied().collect();
        if self.props.hide(&set) {
            self.cull_props(queue, self.last_eye);
        }
    }

    /// Replace the per-frame dynamic geometry (reusing grow-only GPU buffers).
    pub(crate) fn set_dynamic(&mut self, device: &wgpu::Device, vertices: &[GpuVertex], indices: &[u32]) {
        DynamicMeshBuf::upload(&mut self.dynamic, device, &self.queue, vertices, indices, "dyn_buf");
    }

    /// Phase 74: the dynamic overlay mesh as segments (local indices per segment).
    pub(crate) fn set_dynamic_segments(
        &mut self,
        device: &wgpu::Device,
        segs: &[(&[GpuVertex], &[u32])],
        pool: Option<&crate::jobs::WorkerPool>,
    ) {
        if self.base_vertex_ok || segs.len() <= 1 {
            DynamicMeshBuf::upload_segments(&mut self.dynamic, device, &self.queue, segs, "dyn_buf", pool);
            return;
        }
        // No `DownlevelFlags::BASE_VERTEX`: merge on the CPU with offset indices.
        let mut v = Vec::with_capacity(segs.iter().map(|s| s.0.len()).sum());
        let mut i = Vec::with_capacity(segs.iter().map(|s| s.1.len()).sum());
        for (sv, si) in segs {
            let base = v.len() as u32;
            v.extend_from_slice(sv);
            i.extend(si.iter().map(|&x| x + base));
        }
        DynamicMeshBuf::upload(&mut self.dynamic, device, &self.queue, &v, &i, "dyn_buf");
    }

    pub(crate) fn set_bone_palette(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, mats: &[[[f32; 4]; 4]]) {
        if mats.is_empty() {
            return;
        }
        if mats.len() > self.bone_buf_cap {
            let new_cap = mats.len().next_power_of_two().max(256);
            let mut padded = Vec::with_capacity(new_cap);
            padded.extend_from_slice(mats);
            let id_m: [[f32; 4]; 4] =
                [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
            padded.resize(new_cap, id_m);
            let new_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("bone_palette_buf"),
                contents: bytemuck::cast_slice(&padded),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            });
            self.bone_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bone_bg"),
                layout: &self.bone_bgl,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: new_buf.as_entire_binding() }],
            });
            self.bone_buf = new_buf;
            self.bone_buf_cap = new_cap;
        } else {
            queue.write_buffer(&self.bone_buf, 0, bytemuck::cast_slice(mats));
        }
    }

    /// Phase 74: uploads a palette of `total` matrices that `fill` writes in place: straight
    /// into the queue's staging buffer (one write, no intermediate vector), or into a vector
    /// when the buffer has to grow (or the staging view is not matrix-aligned).
    pub(crate) fn set_bone_palette_with(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        total: usize,
        fill: impl FnOnce(&mut [[[f32; 4]; 4]]),
    ) {
        const ZERO: [[f32; 4]; 4] = [[0.0; 4]; 4];
        if total == 0 {
            return;
        }
        if total > self.bone_buf_cap {
            let mut mats = vec![ZERO; total];
            fill(&mut mats);
            self.set_bone_palette(device, queue, &mats);
            return;
        }
        let Some(size) = wgpu::BufferSize::new((total * std::mem::size_of::<[[f32; 4]; 4]>()) as u64) else {
            return;
        };
        let Some(mut view) = queue.write_buffer_with(&self.bone_buf, 0, size) else {
            return;
        };
        match bytemuck::try_cast_slice_mut::<u8, [[f32; 4]; 4]>(&mut view) {
            Ok(dst) => fill(dst),
            Err(_) => {
                let mut mats = vec![ZERO; total];
                fill(&mut mats);
                view.copy_from_slice(bytemuck::cast_slice(&mats));
            }
        }
    }

    pub(crate) fn update_fow_texture(&self, queue: &wgpu::Queue, rgba_128x128: &[u8]) {
        if rgba_128x128.len() != 128 * 128 * 4 {
            return;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.fow_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba_128x128,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(128 * 4), rows_per_image: Some(128) },
            wgpu::Extent3d { width: 128, height: 128, depth_or_array_layers: 1 },
        );
    }

    pub(crate) fn set_shield_instances(&mut self, device: &wgpu::Device, instances: &[GpuUnitInstance]) {
        if instances.is_empty() {
            self.shield_instances = None;
            return;
        }
        let inst_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("shield_inst_buf"),
            contents: bytemuck::cast_slice(instances),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.shield_instances = Some((inst_buf, instances.len() as u32));
    }

    pub(crate) fn set_vfx_texture_array(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        layers: &[RgbaImage],
    ) {
        if layers.is_empty() || width == 0 || height == 0 {
            return;
        }
        self.vfx_bind_group = create_vfx_array_bind_group(
            device,
            queue,
            &self.vfx_bgl,
            &self.uniform_buf,
            &self.sampler_clamp,
            &self.sampler_repeat,
            width,
            height,
            layers,
        );
        self.vfx_array_set = true;
    }

    pub(crate) fn has_vfx_texture_array(&self) -> bool {
        self.vfx_array_set
    }

    #[allow(dead_code)] // the living battlefield uploads segments
    pub(crate) fn set_vfx(&mut self, device: &wgpu::Device, vertices: &[VfxVertex], indices: &[u32]) {
        self.set_vfx_segments(device, &[(vertices, indices)], None);
    }

    /// Phase 74: this frame's VFX geometry as consecutive segments with local indices (drawn in
    /// order, one `base_vertex` range each; merged on the CPU without `BASE_VERTEX`), uploaded
    /// into persistent buffers instead of two fresh buffers per frame.
    pub(crate) fn set_vfx_segments(
        &mut self,
        device: &wgpu::Device,
        segs: &[(&[VfxVertex], &[u32])],
        pool: Option<&crate::jobs::WorkerPool>,
    ) {
        if self.base_vertex_ok || segs.len() <= 1 {
            DynamicMeshBuf::upload_segments(&mut self.vfx_draw, device, &self.queue, segs, "vfx_buf", pool);
            return;
        }
        let mut v = Vec::with_capacity(segs.iter().map(|s| s.0.len()).sum());
        let mut i = Vec::with_capacity(segs.iter().map(|s| s.1.len()).sum());
        for (sv, si) in segs {
            let base = v.len() as u32;
            v.extend_from_slice(sv);
            i.extend(si.iter().map(|&x| x + base));
        }
        DynamicMeshBuf::upload(&mut self.vfx_draw, device, &self.queue, &v, &i, "vfx_buf");
    }

    pub(crate) fn set_strategic_icons_texture(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, img: &RgbaImage) {
        // Phase 141: FA's icons are pixel art drawn 1:1 (or at whole-pixel scales): nearest.
        let nearest = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("strat_icons_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        self.strat_icons_bind_group = create_rgba_bind_group(
            device,
            queue,
            &self.bind_group_layout,
            &self.uniform_buf,
            &nearest,
            img,
            "strat_icons_tex",
        );
        self.strat_icons_set = true;
    }

    pub(crate) fn has_strategic_icons_texture(&self) -> bool {
        self.strat_icons_set
    }

    pub(crate) fn set_hud_strategic_icons(&mut self, device: &wgpu::Device, verts: &[HudVertex], indices: &[u32]) {
        if verts.is_empty() || indices.is_empty() {
            self.hud_strat_icons = None;
            return;
        }
        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("hud_strat_icons_vb"),
            contents: bytemuck::cast_slice(verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("hud_strat_icons_ib"),
            contents: bytemuck::cast_slice(indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        self.hud_strat_icons = Some((vb, ib, indices.len() as u32));
    }

    /// Applies a new shadow quality: rebuilds the shadow target, and the terrain / instanced /
    /// decal pipelines when shadows turn on or off (`Off` renders with the pre-Phase-75
    /// shaders). Returns `true` when anything changed; call [`Self::update_camera`] afterwards
    /// so the new cascades reach the GPU.
    pub(crate) fn set_shadow_quality(&mut self, device: &wgpu::Device, quality: ShadowQuality) -> bool {
        if quality == self.shadow_quality {
            return false;
        }
        let was_enabled = self.shadow_quality.enabled();
        let cfg = cascade_cfg(quality, &self.low_end);
        let (view, bg) =
            create_shadow_target(device, &self.shadow_bgl, cfg.map_or((1, 1), |c| c.atlas_size()), &self.csm_buf);
        self.shadow_view = view;
        self.shadow_bind_group = bg;
        self.shadow_quality = quality;
        self.csm_cfg = cfg;
        self.shadow_params = shadow_uniform_params_for(cfg);
        self.cascades = crate::shadows::ShadowCascades::EMPTY;
        self.shadow_valid = false;
        self.pending_cascades = None;
        if quality.enabled() != was_enabled {
            let (terrain_src, inst_src, decal_src) = scene_variant_sources(quality.enabled());
            let module = |label: &str, src| {
                device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(label),
                    source: wgpu::ShaderSource::Wgsl(src),
                })
            };
            self.terrain_shader = module("farust_terrain_shader", terrain_src);
            self.inst_shader = module("farust_instanced_shader", inst_src);
            self.decal_shader = module("farust_decal_shader", decal_src);
            self.rebuild_scene_pipelines(device);
        }
        true
    }

    /// Phase 76: switches the water path (`off` = the pre-Phase-76 water, nothing else built).
    /// Returns whether anything changed.
    pub(crate) fn set_water_quality(&mut self, device: &wgpu::Device, quality: WaterQuality) -> bool {
        if quality == self.water_quality {
            return false;
        }
        self.water_quality = quality;
        self.water2 = None;
        self.water_visible = false;
        let cfg = crate::water::WaterConfig::for_quality(quality).map(|mut c| {
            c.reflection_scale = self.low_end.reflection_scale(c.reflection_scale);
            c
        });
        self.refl_valid = false;
        if let (Some(cfg), Some(src)) = (cfg, self.water_src.as_ref()) {
            let (terrain_src, inst_src, _) = scene_variant_sources(self.shadow_quality.enabled());
            let ctx = self.water_ctx(device, &terrain_src, &inst_src);
            let shared = crate::water::WaterShared {
                uniform_buf: &self.uniform_buf,
                sampler_repeat: &self.sampler_repeat,
                sampler_clamp: &self.sampler_clamp,
            };
            let (ext, ramp, sky) = &**src;
            self.water2 = Some(crate::water::WaterGpu::new(
                &ctx,
                &self.queue,
                &shared,
                cfg,
                ext,
                ramp,
                sky.as_ref(),
                (self.post.width, self.post.height),
            ));
        }
        true
    }

    /// Active water quality.
    #[allow(dead_code)] // bench output and tests
    pub(crate) fn water_quality(&self) -> WaterQuality {
        self.water_quality
    }

    /// Whether the Phase 76 water path runs for this map (quality on and the map has water).
    /// Phase 194: water animated by the shader clock is on screen (Water II in the view, or the
    /// pre-Phase-76 water, which is drawn whenever the map has water).
    pub(crate) fn surface_animating(&self) -> bool {
        self.water_draw.is_some() && (self.water2.is_none() || self.water_visible)
    }

    pub(crate) fn water2_active(&self) -> bool {
        self.water2.is_some() && self.water_draw.is_some()
    }

    fn water_ctx<'a>(
        &'a self,
        device: &'a wgpu::Device,
        terrain_src: &'a str,
        inst_src: &'a str,
    ) -> crate::water::WaterBuildCtx<'a> {
        crate::water::WaterBuildCtx {
            device,
            sample_count: self.active_aa.sample_count(),
            terrain_bgl: &self.terrain_bgl,
            shadow_bgl: &self.shadow_bgl,
            mat_bgl: &self.mat_bgl,
            bone_bgl: &self.bone_bgl,
            inst_pl: &self.inst_pl,
            terrain_src,
            inst_src,
            inst_shader: &self.inst_shader,
        }
    }

    /// Phase 76: the reflection's cull view for `camera` (`None` when the water path is off or
    /// no water is in view).
    pub(crate) fn reflection_cull_view(&self, camera: &OrbitCamera) -> Option<crate::gpu_cull::CullView> {
        let w = self.water2.as_ref().filter(|_| self.water_draw.is_some())?;
        let vp = camera.view_proj_matrix();
        let (lo, hi) = w.wet_bounds?;
        aabb_in_frustum(&extract_frustum_planes(&vp), lo, hi).then(|| {
            crate::water::reflection_cull_view(&vp, crate::mesh_lod::lod_eye(camera), w.elevation)
                .with_lod(crate::mesh_lod::REFLECTION_LOD_SCALE * crate::mesh_lod::lod_bias(), true)
        })
    }

    /// Phase 77: this frame's mesh → icon fade (`1` = meshes fully drawn); `< 1` switches unit
    /// shadow casters to the dithering caster pipeline.
    pub(crate) fn set_unit_mesh_fade(&mut self, g: f32) {
        self.unit_mesh_fade = g;
    }

    /// Phase 76: per-frame water state from this frame's main uniforms: mirrored-camera
    /// uniforms for the reflection pass, water-in-view flag and the water shader's frame data.
    fn refresh_water(&mut self, queue: &wgpu::Queue, uniforms: &Uniforms) {
        let shadows = self.shadow_quality.enabled() && self.cascades.count > 0;
        let visible = self.water_draw.is_some()
            && self
                .water2
                .as_ref()
                .and_then(|w| w.wet_bounds)
                .is_some_and(|(lo, hi)| aabb_in_frustum(&extract_frustum_planes(&uniforms.view_proj), lo, hi));
        self.water_visible = visible;
        if let Some(w) = self.water2.as_mut() {
            w.write_params(queue, shadows);
            if visible {
                let mut ru = *uniforms;
                ru.view_proj = crate::water::reflection_view_proj(&uniforms.view_proj, w.elevation);
                ru.eye_pos[1] = 2.0 * w.elevation - uniforms.eye_pos[1];
                queue.write_buffer(&w.refl_uniform_buf, 0, bytemuck::bytes_of(&ru));
            }
        }
    }

    /// Phase 153: emits this frame's shoreline wave sprites around the camera target (water
    /// quality `low` / `high` only; budget per quality × the low-end effect scale).
    pub(crate) fn update_shore_waves(&mut self, device: &wgpu::Device, camera: &OrbitCamera) {
        let Some(shore) = self.water2.as_ref().and_then(|w| w.shore.as_ref()) else {
            return;
        };
        let t = self.shader_time();
        let budget = crate::shore_waves::BUDGET[usize::from(self.water_quality == WaterQuality::High)];
        let cap = (budget as f32 * crate::low_end::fx_scale().min(1.0)) as usize;
        let focus = [camera.target[0], camera.target[2]];
        let ticks = f64::from(t) * crate::sim::TICK_HZ as f64;
        shore.waves.emit(ticks, focus, camera.distance, cap, &mut self.shore_scratch);
        let (v, i) = crate::shore_waves::geometry(&self.shore_scratch);
        DynamicMeshBuf::upload(&mut self.shore_mesh, device, &self.queue, &v, &i, "shore_waves");
    }

    /// This frame's alpha-blended site overlays (empty clears them).
    pub(crate) fn set_soft_overlay(&mut self, device: &wgpu::Device, vertices: &[GpuVertex], indices: &[u32]) {
        DynamicMeshBuf::upload(&mut self.soft_overlay, device, &self.queue, vertices, indices, "soft_overlay");
    }

    /// Phase 153: this frame's contact-shadow blobs (empty clears them).
    pub(crate) fn set_contact_shadows(&mut self, device: &wgpu::Device, vertices: &[GpuVertex], indices: &[u32]) {
        DynamicMeshBuf::upload(&mut self.contact_mesh, device, &self.queue, vertices, indices, "contact_shadows");
    }

    /// Phase 153: the map's trees ([`crate::tree_fx::TreeFx::observe`] input).
    pub(crate) fn tree_sites(&self) -> std::sync::Arc<crate::tree_fx::TreeSites> {
        std::sync::Arc::clone(&self.props.tree_sites)
    }

    /// Phase 153: poses the felled trees (see [`crate::tree_fx::TreeFx::poses`]).
    pub(crate) fn set_felled_trees(&mut self, device: &wgpu::Device, poses: &[crate::tree_fx::TreePose]) {
        let queue = self.queue.clone();
        self.props.set_felled(device, &queue, poses);
        self.cull_props(&queue, self.last_eye);
    }

    /// Phase 76: this frame's wake ribbons (see [`crate::water::WakeTracker::geometry`]).
    pub(crate) fn set_wakes(&mut self, device: &wgpu::Device, vertices: &[GpuVertex], indices: &[u32]) {
        DynamicMeshBuf::upload(&mut self.wake_mesh, device, &self.queue, vertices, indices, "water_wakes");
    }

    /// Rebuilds the 3-D scene pipelines for the current sample count and shadow mode.
    fn rebuild_scene_pipelines(&mut self, device: &wgpu::Device) {
        self.scene_pipes = build_scene_pipelines(
            device,
            self.active_aa.sample_count(),
            &self.mat_pl,
            if self.shadow_quality.enabled() { &self.decal_shadow_pl } else { &self.decal_pl },
            &self.sky_pl,
            &self.terrain_pl,
            &self.water_pl,
            &self.inst_pl,
            &self.uniform_only_pl,
            &self.vfx_pl,
            &self.scene_shader,
            &self.decal_shader,
            &self.sky_shader,
            &self.terrain_shader,
            &self.water_shader,
            &self.inst_shader,
            &self.shield_shader,
            &self.vfx_shader,
        );
        if let Some(w) = &self.water2 {
            let (terrain_src, inst_src, _) = scene_variant_sources(self.shadow_quality.enabled());
            let ctx = self.water_ctx(device, &terrain_src, &inst_src);
            let pipes = crate::water::WaterGpu::build_pipelines_for(&ctx, w);
            if let Some(w) = self.water2.as_mut() {
                w.pipes = pipes;
            }
        }
    }

    /// Resizes the internal HDR, depth, bloom mip chain, and optional FXAA targets.
    pub(crate) fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        self.out_size = (width.max(1), height.max(1));
        let (w, h) = crate::low_end::scaled_size(self.out_size, self.render_scale);
        self.rebuild_targets(device, w, h);
    }

    /// Rebuilds the 3D targets at `w`×`h` (no-op when unchanged).
    fn rebuild_targets(&mut self, device: &wgpu::Device, w: u32, h: u32) {
        if self.post.width == w && self.post.height == h {
            return;
        }
        self.refl_valid = false;
        self.post = create_post_targets(
            device,
            w,
            h,
            self.active_aa,
            &self.post_single_bgl,
            &self.tonemap_bgl,
            &self.post_uniform_buf,
            &self.sampler_clamp,
            self.target_format,
            &self.bind_group_layout,
            &self.uniform_buf,
        );
        if let Some(wg) = self.water2.as_mut() {
            let shared = crate::water::WaterShared {
                uniform_buf: &self.uniform_buf,
                sampler_repeat: &self.sampler_repeat,
                sampler_clamp: &self.sampler_clamp,
            };
            wg.resize(device, &shared, (w, h));
        }
    }

    /// Applies any changed Phase 42 render settings (`bloom`, `aa`, `gamma`) from the lock-free
    /// atomic cache. Rebuilds 3D scene pipelines only when MSAA sample count changes (`1` <-> `4`).
    pub(crate) fn sync_render_settings(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let (bloom_enabled, req_aa, gamma) = crate::settings::render_post();
        let next_aa = resolve_aa_mode(req_aa, self.msaa4_supported);

        if bloom_enabled != self.bloom_enabled || (gamma - self.gamma).abs() > 1e-4 {
            self.bloom_enabled = bloom_enabled;
            self.gamma = gamma;
            let pu = make_post_uniforms(&self.lighting, bloom_enabled, gamma, self.target_is_srgb);
            self.bloom_strength = pu.params0[1];
            queue.write_buffer(&self.post_uniform_buf, 0, bytemuck::bytes_of(&pu));
        }

        if next_aa != self.active_aa {
            let old_samples = self.active_aa.sample_count();
            let new_samples = next_aa.sample_count();
            self.active_aa = next_aa;
            if old_samples != new_samples {
                self.rebuild_scene_pipelines(device);
            }
            self.post = create_post_targets(
                device,
                self.post.width,
                self.post.height,
                next_aa,
                &self.post_single_bgl,
                &self.tonemap_bgl,
                &self.post_uniform_buf,
                &self.sampler_clamp,
                self.target_format,
                &self.bind_group_layout,
                &self.uniform_buf,
            );
        }
    }

    /// Shader clock (seconds): the pinned time (tests, clip renders, `FARUST_FIXED_TIME`) or
    /// wall-clock seconds since the renderer was built. It never depends on the camera or on
    /// the sim, so water keeps moving while the game is paused or at speed 0.
    pub(crate) fn shader_time(&self) -> f32 {
        self.fixed_time.or_else(fixed_shader_time).unwrap_or_else(|| self.start_time.elapsed().as_secs_f32())
    }

    /// Issue #50: draws the current frame once off screen and waits for the GPU. The first submit
    /// carries every texture and mesh upload the load queued (about 150 ms on an M2); without
    /// this it lands in the first visible frame, while the match clock already runs. Not timed:
    /// the dynamic resolution would take it for a slow frame.
    pub(crate) fn warm_up(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, clear_color: [f64; 4]) {
        let timer = self.gpu_timer.take();
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("warm_up_target"),
            size: wgpu::Extent3d { width: self.out_size.0, height: self.out_size.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("warm_up") });
        self.encode_draw(&mut enc, &view, clear_color);
        queue.submit(Some(enc.finish()));
        device.poll(wgpu::Maintain::Wait);
        self.gpu_timer = timer;
    }

    /// Phase 194: rewrites the scene uniforms (and the mirrored ones of the water reflection)
    /// with the current shader clock. Before this the clock was only written by
    /// [`Self::update_camera`], which the play loop calls when the camera moves: the water,
    /// wakes, shore foam, sky cirrus and shield bands stood still unless the player scrolled.
    pub(crate) fn refresh_shader_time(&mut self, queue: &wgpu::Queue) {
        let t = self.shader_time();
        if self.last_uniforms.eye_pos[3].to_bits() == t.to_bits() {
            return;
        }
        self.last_uniforms.eye_pos[3] = t;
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&self.last_uniforms));
        if self.water_visible
            && let Some(w) = self.water2.as_ref()
        {
            let mut ru = self.last_uniforms;
            ru.view_proj = crate::water::reflection_view_proj(&ru.view_proj, w.elevation);
            ru.eye_pos[1] = 2.0 * w.elevation - ru.eye_pos[1];
            queue.write_buffer(&w.refl_uniform_buf, 0, bytemuck::bytes_of(&ru));
        }
    }

    /// Phase 194: the shader clock the last encoded frame used (tests).
    #[cfg(test)]
    pub(crate) fn frame_shader_time(&self) -> f32 {
        self.last_uniforms.eye_pos[3]
    }

    pub(crate) fn update_camera(&mut self, queue: &wgpu::Queue, camera: &OrbitCamera) {
        let t = self.shader_time();
        let uniforms = make_uniforms(camera, &self.lighting, self.map_size, self.water_levels, t, self.shadow_params);
        self.last_uniforms = uniforms;
        self.last_view_proj = uniforms.view_proj;
        self.last_eye = crate::mesh_lod::lod_eye(camera);
        queue.write_buffer(&self.uniform_buf, 0, bytemuck::bytes_of(&uniforms));
        self.refresh_cascades(queue, camera);
        self.refresh_water(queue, &uniforms);
        self.cull_props(queue, self.last_eye);
    }

    /// Phase 75: renders every cascade into its atlas tile in one depth pass. Casters: the
    /// terrain mesh, prop chunks whose bounds touch the cascade, and units culled per cascade
    /// (GPU views `1..`, the CPU fallback's per-cascade batches, or `unit_batches` as set).
    fn encode_shadow_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        cfg: &crate::shadows::CascadeConfig,
        gpu_cull: Option<&crate::gpu_cull::GpuCuller>,
        timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
        st: &mut DrawStats,
    ) {
        let mut spass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("csm_shadow_pass"),
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.shadow_view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            }),
            timestamp_writes: timestamps,
            occlusion_query_set: None,
        });
        let draws_before = st.draw_calls;
        let terrain = self.terrain_bind_group.is_some() && self.index_count > 0;
        for k in 0..self.cascades.count.min(cfg.count) {
            let (x, y) = cfg.tile_origin(k);
            spass.set_viewport(x as f32, y as f32, cfg.tile as f32, cfg.tile as f32, 0.0, 1.0);
            spass.set_scissor_rect(x, y, cfg.tile, cfg.tile);
            let off = [(k as u64 * crate::shadows::CASTER_STRIDE) as u32];
            let planes = extract_frustum_planes(&self.cascades.view_proj[k]);
            if let Some((ib, chunks)) = self.terrain_chunks.as_ref().filter(|_| terrain) {
                spass.set_pipeline(&self.casters.terrain);
                spass.set_bind_group(0, &self.casters.bind_group, &off);
                spass.set_vertex_buffer(0, self.vertex_buf.slice(..));
                spass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                // Chunks inside the cascade's light frustum; adjacent ranges merged into one draw.
                let mut run: Option<(u32, u32)> = None;
                for &(first, n, bmin, bmax) in chunks {
                    if !aabb_in_frustum(&planes, bmin, bmax) {
                        continue;
                    }
                    run = match run {
                        Some((a, e)) if e == first => Some((a, first + n)),
                        Some((a, e)) => {
                            st.add(e - a, 1);
                            spass.draw_indexed(a..e, 0, 0..1);
                            Some((first, first + n))
                        }
                        None => Some((first, first + n)),
                    };
                }
                if let Some((a, e)) = run {
                    st.add(e - a, 1);
                    spass.draw_indexed(a..e, 0, 0..1);
                }
            }
            // Props (Phase 77: LOD-culled per cascade, view `k + 1`): depth-only first, then the
            // alpha-tested ones (tree cards, foliage).
            if (k as u32) < self.props.shadow_views {
                let pv = k as u32 + 1;
                for cutout in [false, true] {
                    if !self.props.has_kind(pv, cutout) {
                        continue;
                    }
                    spass.set_pipeline(if cutout { &self.casters.inst_cutout } else { &self.casters.inst_opaque });
                    spass.set_bind_group(0, &self.casters.bind_group, &off);
                    spass.set_bind_group(1, &self.bone_bind_group, &[]);
                    self.props.draw(&mut spass, pv, 2, Some(cutout), st);
                }
            }
            // Phase 77: while meshes fade into icons, unit casters dither out with them.
            spass.set_pipeline(if self.unit_mesh_fade < 1.0 {
                &self.casters.inst_cutout
            } else {
                &self.casters.inst_opaque
            });
            spass.set_bind_group(0, &self.casters.bind_group, &off);
            spass.set_bind_group(1, &self.bone_bind_group, &[]);
            if let Some(c) = gpu_cull {
                // View `k + 1` is cascade `k`; an upload without shadow views casts the main view's set.
                let v = if (k as u32) < self.cull_shadow_views { k as u32 + 1 } else { 0 };
                for d in &c.draws {
                    spass.set_bind_group(2, &d.bind_group, &[]);
                    st.add(0, 0);
                    c.draw_view(&mut spass, d, v);
                }
            }
            let cpu_batches = match &self.shadow_unit_batches {
                Some(per) => per.get(k).map_or(&[][..], Vec::as_slice),
                None => self.unit_batches.as_slice(),
            };
            for (vb, ib, idx_n, bg, inst_b, inst_n) in cpu_batches {
                spass.set_bind_group(2, bg, &[]);
                spass.set_vertex_buffer(0, vb.slice(..));
                spass.set_vertex_buffer(1, inst_b.slice(..));
                spass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                st.add(*idx_n, *inst_n);
                spass.draw_indexed(0..*idx_n, 0, 0..*inst_n);
            }
            st.shadow_cascades += 1;
        }
        st.shadow_draws = st.draw_calls - draws_before;
    }

    /// Phase 76: the water reflection pass — terrain (chunks inside the mirrored frustum),
    /// props (`high`) and units (the reflection cull view: GPU indirect or CPU batches) drawn
    /// with the mirrored camera into the reflection target; alpha 0 where nothing was drawn.
    fn encode_reflection_pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        w: &crate::water::WaterGpu,
        gpu_cull: Option<&crate::gpu_cull::GpuCuller>,
        timestamps: Option<wgpu::RenderPassTimestampWrites<'_>>,
        st: &mut DrawStats,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("water_reflection_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &w.targets.refl_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &w.targets.refl_depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: timestamps,
            occlusion_query_set: None,
        });
        let draws_before = st.draw_calls;
        let mut planes = extract_frustum_planes(&crate::water::reflection_view_proj(&self.last_view_proj, w.elevation));
        planes[4] = [0.0, 1.0, 0.0, -w.elevation];
        if let Some(t_bg) = self.terrain_bind_group.as_ref().filter(|_| self.index_count > 0) {
            pass.set_pipeline(&w.pipes.terrain_refl);
            pass.set_bind_group(0, t_bg, &[]);
            pass.set_bind_group(1, &self.shadow_bind_group, &[]);
            pass.set_bind_group(2, &w.refl_bg, &[]);
            pass.set_vertex_buffer(0, self.vertex_buf.slice(..));
            match self.terrain_chunks.as_ref() {
                Some((ib, chunks)) => {
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    let mut run: Option<(u32, u32)> = None;
                    for &(first, n, bmin, bmax) in chunks {
                        if !aabb_in_frustum(&planes, bmin, bmax) {
                            continue;
                        }
                        run = match run {
                            Some((a, e)) if e == first => Some((a, first + n)),
                            Some((a, e)) => {
                                st.add(e - a, 1);
                                pass.draw_indexed(a..e, 0, 0..1);
                                Some((first, first + n))
                            }
                            None => Some((first, first + n)),
                        };
                    }
                    if let Some((a, e)) = run {
                        st.add(e - a, 1);
                        pass.draw_indexed(a..e, 0, 0..1);
                    }
                }
                None => {
                    pass.set_index_buffer(self.index_buf.slice(..), wgpu::IndexFormat::Uint32);
                    st.add(self.index_count, 1);
                    pass.draw_indexed(0..self.index_count, 0, 0..1);
                }
            }
        }
        pass.set_pipeline(&w.pipes.inst_refl);
        pass.set_bind_group(1, &self.shadow_bind_group, &[]);
        pass.set_bind_group(2, &self.bone_bind_group, &[]);
        pass.set_bind_group(3, &w.refl_bg, &[]);
        // Phase 77: props through their LOD cull (the reflection view exists with `reflect_props`).
        if let Some(v) = self.props.refl_view.filter(|_| w.cfg.reflect_props) {
            self.props.draw(&mut pass, v, 0, None, st);
        }
        if let (Some(c), Some(v)) = (gpu_cull, self.refl_cull_view.filter(|&v| v < gpu_cull.map_or(0, |c| c.views()))) {
            for d in &c.draws {
                pass.set_bind_group(0, &d.bind_group, &[]);
                st.add(0, 0);
                c.draw_view(&mut pass, d, v);
            }
        }
        for (vb, ib, idx_n, bg, inst_b, inst_n) in self.refl_unit_batches.iter().flatten() {
            pass.set_bind_group(0, bg, &[]);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.set_vertex_buffer(1, inst_b.slice(..));
            pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            st.add(*idx_n, *inst_n);
            pass.draw_indexed(0..*idx_n, 0, 0..*inst_n);
        }
        // At least 1: the pass ran (and cleared the target) even with nothing above the water.
        st.reflection_draws = (st.draw_calls - draws_before).max(1);
    }

    pub(crate) fn encode_draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        clear_color: [f64; 4],
    ) {
        // Phase 194: the shader clock advances every frame, not only on camera moves.
        let queue = self.queue.clone();
        self.refresh_shader_time(&queue);
        // Phase 94: half-rate shadow / reflection passes.
        let (shadow_due, refl_due) = self.half_rate_due();
        if shadow_due && let Some(c) = self.pending_cascades.take() {
            self.apply_cascades(&queue, c);
        }
        self.frame_no += 1;
        let shadow_runs = shadow_due && self.csm_cfg.is_some() && self.cascades.count > 0;
        if shadow_runs {
            self.shadow_valid = true;
        }
        let refl_runs = refl_due && self.water2.is_some() && self.water_visible && self.water_draw.is_some();
        if refl_runs {
            self.refl_valid = true;
        } else if !self.water_visible {
            // Out of view: the next time water shows, render its reflection at once.
            self.refl_valid = false;
        }
        self.encode_frame(encoder, target_view, clear_color, shadow_runs, refl_runs);
    }

    fn encode_frame(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        clear_color: [f64; 4],
        shadow_runs: bool,
        refl_runs: bool,
    ) {
        let mut st = DrawStats::default();
        let timer = self.gpu_timer.as_ref().filter(|t| t.idle());
        let shadow_ts = timer.map(|t| wgpu::RenderPassTimestampWrites {
            query_set: &t.query_set,
            beginning_of_pass_write_index: Some(0),
            end_of_pass_write_index: Some(1),
        });
        let main_ts = timer.map(|t| wgpu::RenderPassTimestampWrites {
            query_set: &t.query_set,
            beginning_of_pass_write_index: Some(2),
            end_of_pass_write_index: Some(3),
        });
        if let Some(t) = timer {
            t.shadow_written.set(false);
            t.refl_written.set(false);
            t.particles_written.set(false);
            // Phase 94: frame-start timestamp (query 10) in an empty pass before everything.
            drop(encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("gpu_timer_frame_start"),
                timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                    query_set: &t.query_set,
                    beginning_of_pass_write_index: Some(10),
                    end_of_pass_write_index: None,
                }),
            }));
        }
        let gpu_cull = self.unit_cull.as_ref().filter(|_| self.unit_cull_active);
        if let Some(c) = gpu_cull {
            c.encode(encoder);
        }
        self.props.encode(encoder);
        if let Some(p) = &self.particles {
            p.encode(
                encoder,
                timer.map(|t| wgpu::ComputePassTimestampWrites {
                    query_set: &t.query_set,
                    beginning_of_pass_write_index: Some(8),
                    end_of_pass_write_index: Some(9),
                }),
            );
            if let Some(t) = timer {
                t.particles_written.set(true);
            }
        }
        let has_units = !self.unit_batches.is_empty() || gpu_cull.is_some_and(|c| !c.draws.is_empty());

        // Pass 1 (Phase 75): cascaded shadow atlas — terrain, props and units per cascade tile,
        // skipped when shadows are off (or nothing visible lies inside the scene bounds).
        if let Some(cfg) = self.csm_cfg.filter(|_| self.cascades.count > 0 && shadow_runs) {
            self.encode_shadow_pass(encoder, &cfg, gpu_cull, shadow_ts, &mut st);
            if let Some(t) = timer {
                t.shadow_written.set(true);
            }
        }

        // Pass 1b (Phase 76): water reflection, only while water is in view.
        let water = self.water2.as_ref().filter(|_| self.water_visible && self.water_draw.is_some());
        if let Some(w) = water.filter(|_| refl_runs) {
            let refl_ts = timer.map(|t| wgpu::RenderPassTimestampWrites {
                query_set: &t.query_set,
                beginning_of_pass_write_index: Some(6),
                end_of_pass_write_index: Some(7),
            });
            self.encode_reflection_pass(encoder, w, gpu_cull, refl_ts, &mut st);
            if let Some(t) = timer {
                t.refl_written.set(true);
            }
        }

        // Pass 2: Main 3D HDR Scene Pass (Rgba16Float, MSAA4 or 1x). Phase 76: with water in
        // view it is split after the opaque geometry (2a), the resolved image is copied for the
        // refraction, and 2b continues on the stored colour + depth.
        let (hdr_color_view, hdr_resolve_target) = match &self.post.hdr_msaa_view {
            Some(msaa_v) => (msaa_v, Some(&self.post.hdr_resolve_view)),
            None => (&self.post.hdr_resolve_view, None),
        };
        let final_color_store =
            if hdr_resolve_target.is_some() { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store };
        let main_ts_part = |begin: bool, end: bool| {
            timer.map(|t| wgpu::RenderPassTimestampWrites {
                query_set: &t.query_set,
                beginning_of_pass_write_index: begin.then_some(2),
                end_of_pass_write_index: end.then_some(3),
            })
        };
        let main_ts_a = if water.is_some() { main_ts_part(true, false) } else { main_ts };
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("hdr_scene_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: hdr_color_view,
                resolve_target: hdr_resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: clear_color[0],
                        g: clear_color[1],
                        b: clear_color[2],
                        a: clear_color[3],
                    }),
                    store: if water.is_some() { wgpu::StoreOp::Store } else { final_color_store },
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.post.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: if water.is_some() { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard },
                }),
                stencil_ops: None,
            }),
            timestamp_writes: main_ts_a,
            occlusion_query_set: None,
        });

        // Skybox cube (only when loaded)
        if let Some(ref sky_bg) = self.sky_bind_group {
            rpass.set_pipeline(&self.scene_pipes.sky_pipeline);
            rpass.set_bind_group(0, &self.uniform_only_bg, &[]);
            rpass.set_bind_group(1, sky_bg, &[]);
            rpass.set_vertex_buffer(0, self.sky_vb.slice(..));
            st.add(36, 1);
            rpass.draw(0..36, 0..1);
        }

        // Terrain (multi-stratum splatting + FoW + shadow map, or single-texture fallback)
        if self.index_count > 0 {
            if let Some(ref t_bg) = self.terrain_bind_group {
                rpass.set_pipeline(&self.scene_pipes.terrain_pipeline);
                rpass.set_bind_group(0, t_bg, &[]);
                rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            } else {
                rpass.set_pipeline(&self.scene_pipes.pipeline);
                rpass.set_bind_group(0, &self.bind_group, &[]);
            }
            rpass.set_vertex_buffer(0, self.vertex_buf.slice(..));
            rpass.set_index_buffer(self.index_buf.slice(..), wgpu::IndexFormat::Uint32);
            {
                st.add(self.index_count, 1);
                rpass.draw_indexed(0..self.index_count, 0, 0..1);
            }
        }

        // Terrain Decals (draped albedo craters, scorch marks, roads)
        if !self.decal_batches.is_empty() {
            rpass.set_pipeline(&self.scene_pipes.decal_pipeline);
            if self.shadow_quality.enabled() {
                rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            }
            for (vb, ib, idx_n, bg) in &self.decal_batches {
                rpass.set_bind_group(0, bg, &[]);
                rpass.set_vertex_buffer(0, vb.slice(..));
                rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                {
                    st.add(*idx_n, 1);
                    rpass.draw_indexed(0..*idx_n, 0, 0..1);
                }
            }
        }
        // Phase 219: FA's tarmac pads, over the map decals and under the contact shadows and
        // the dynamic marks.
        if self.tarmac_geo.iter().any(Option::is_some) {
            rpass.set_pipeline(&self.scene_pipes.decal_pipeline);
            if self.shadow_quality.enabled() {
                rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            }
            for (geo, bg) in self.tarmac_geo.iter().zip(&self.tarmac_bgs) {
                if let (Some((vb, ib, n)), Some(bg)) = (geo, bg) {
                    rpass.set_bind_group(0, bg, &[]);
                    rpass.set_vertex_buffer(0, vb.slice(..));
                    rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    st.add(*n, 1);
                    rpass.draw_indexed(0..*n, 0, 0..1);
                }
            }
        }
        // Phase 153: contact shadows (shadows off only) under the dynamic marks, with the
        // footprint kind's soft `scorch_mark` texture.
        if let (Some((vb, ib, n)), Some(Some(bg))) = (
            self.contact_mesh.as_ref().and_then(DynamicMeshBuf::active),
            self.dyn_decal_bgs.get(crate::decals::FOOTPRINT),
        ) {
            rpass.set_pipeline(&self.scene_pipes.decal_pipeline);
            if self.shadow_quality.enabled() {
                rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            }
            rpass.set_bind_group(0, bg, &[]);
            rpass.set_vertex_buffer(0, vb.slice(..));
            rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            st.add(n, 1);
            rpass.draw_indexed(0..n, 0, 0..1);
        }
        // Phase 41: dynamic marks (footprints, treads, craters, scorch) over the map decals.
        if self.dyn_decal_geo.iter().any(Option::is_some) {
            rpass.set_pipeline(&self.scene_pipes.decal_pipeline);
            if self.shadow_quality.enabled() {
                rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            }
            // Phase 207: the permanent nuke marks first (under craters, scorches and treads).
            for k in (crate::decals::NUKE_BASE..crate::decals::KINDS).chain([3usize, 2, 1, 0]) {
                if let (Some(Some((vb, ib, n))), Some(Some(bg))) =
                    (self.dyn_decal_geo.get(k), self.dyn_decal_bgs.get(k))
                {
                    rpass.set_bind_group(0, bg, &[]);
                    rpass.set_vertex_buffer(0, vb.slice(..));
                    rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    {
                        st.add(*n, 1);
                        rpass.draw_indexed(0..*n, 0, 0..1);
                    }
                }
            }
        }

        // Instanced Props (frustum-culled 8x8 XZ chunks) + Units & Wrecks (GPU skinned + SpecGlow)
        if !self.props.is_empty() || has_units {
            match water {
                // Phase 76: props / units carry alpha 0 into the refraction copy.
                Some(w) => rpass.set_pipeline(&w.pipes.inst_masked),
                None => rpass.set_pipeline(&self.scene_pipes.instanced_pipeline),
            }
            rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            rpass.set_bind_group(2, &self.bone_bind_group, &[]);
            // Phase 77: props through their LOD cull (main view).
            self.props.draw(&mut rpass, 0, 0, None, &mut st);
            for (vb, ib, idx_n, bg, inst_b, inst_n) in &self.unit_batches {
                st.unit_batches += 1;
                st.unit_instances += u64::from(*inst_n);
                rpass.set_bind_group(0, bg, &[]);
                rpass.set_vertex_buffer(0, vb.slice(..));
                rpass.set_vertex_buffer(1, inst_b.slice(..));
                rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                {
                    st.add(*idx_n, *inst_n);
                    rpass.draw_indexed(0..*idx_n, 0, 0..*inst_n);
                }
            }
            if let Some(c) = gpu_cull {
                for d in &c.draws {
                    st.unit_batches += 1;
                    st.indirect_draws += 1;
                    rpass.set_bind_group(0, &d.bind_group, &[]);
                    st.add(0, 0);
                    c.draw(&mut rpass, d);
                }
                st.cull_candidates = u64::from(c.candidates());
            }
        }
        // Phase 202: translucent construction ghosts (FA `SeraphimBuild`): depth first, then
        // the colour blended on the nearest surface.
        if !self.ghost_batches.is_empty() {
            rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            rpass.set_bind_group(2, &self.bone_bind_group, &[]);
            for pipe in [&self.scene_pipes.ghost_depth_pipeline, &self.scene_pipes.ghost_pipeline] {
                rpass.set_pipeline(pipe);
                for (vb, ib, idx_n, bg, inst_b, inst_n) in &self.ghost_batches {
                    st.unit_batches += 1;
                    rpass.set_bind_group(0, bg, &[]);
                    rpass.set_vertex_buffer(0, vb.slice(..));
                    rpass.set_vertex_buffer(1, inst_b.slice(..));
                    rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    st.add(*idx_n, *inst_n);
                    rpass.draw_indexed(0..*idx_n, 0, 0..*inst_n);
                }
            }
        }
        // Phase 220: FA `PhaseShield` shells over the units that carry a personal shield.
        if !self.phase_batches.is_empty()
            && let Some((pipe, tex_bg)) = self.shield_fx.phase()
        {
            rpass.set_pipeline(pipe);
            rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            rpass.set_bind_group(2, &self.bone_bind_group, &[]);
            rpass.set_bind_group(3, tex_bg, &[]);
            for (vb, ib, idx_n, bg, inst_b, inst_n) in &self.phase_batches {
                st.unit_batches += 1;
                rpass.set_bind_group(0, bg, &[]);
                rpass.set_vertex_buffer(0, vb.slice(..));
                rpass.set_vertex_buffer(1, inst_b.slice(..));
                rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                st.add(*idx_n, *inst_n);
                rpass.draw_indexed(0..*idx_n, 0, 0..*inst_n);
            }
        }

        // Phase 76: end 2a, copy the resolved opaque scene, continue in 2b; water + wakes.
        if let Some(w) = water {
            drop(rpass);
            let (tw, th) = w.targets.size;
            encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.post.hdr_resolve_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &w.targets.refr_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::Extent3d {
                    width: tw.min(self.post.width),
                    height: th.min(self.post.height),
                    depth_or_array_layers: 1,
                },
            );
            let main_ts_b = main_ts_part(false, true);
            rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("hdr_scene_pass_water"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: hdr_color_view,
                    resolve_target: hdr_resolve_target,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: final_color_store },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.post.depth_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: main_ts_b,
                occlusion_query_set: None,
            });
            if let Some((wvb, wib, wn, _)) = &self.water_draw {
                rpass.set_pipeline(&w.pipes.water);
                rpass.set_bind_group(0, &w.targets.water_bg, &[]);
                rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
                rpass.set_vertex_buffer(0, wvb.slice(..));
                rpass.set_index_buffer(wib.slice(..), wgpu::IndexFormat::Uint32);
                st.add(*wn, 1);
                rpass.draw_indexed(0..*wn, 0, 0..1);
            }
            // Phase 153: shoreline waves on the water, under the wakes.
            if let (Some(sg), Some((vb, ib, n))) =
                (w.shore.as_ref(), self.shore_mesh.as_ref().and_then(DynamicMeshBuf::active))
            {
                rpass.set_pipeline(&w.pipes.shore);
                rpass.set_bind_group(0, &sg.bg, &[]);
                rpass.set_vertex_buffer(0, vb.slice(..));
                rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                st.add(n, 1);
                rpass.draw_indexed(0..n, 0, 0..1);
            }
            if let Some((vb, ib, n)) = self.wake_mesh.as_ref().and_then(DynamicMeshBuf::active) {
                rpass.set_pipeline(&w.pipes.wake);
                rpass.set_bind_group(0, &w.wake_bg, &[]);
                rpass.set_vertex_buffer(0, vb.slice(..));
                rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                st.add(n, 1);
                rpass.draw_indexed(0..n, 0, 0..1);
            }
        }

        // Transparent Water Surface with Wave Normals & Sky Reflections
        if let Some((wvb, wib, wn, wbg)) = self.water_draw.as_ref().filter(|_| water.is_none() && self.water2.is_none())
        {
            let sky_bg = self.sky_bind_group.as_ref().unwrap_or(&self.sky_fallback_bg);
            rpass.set_pipeline(&self.scene_pipes.water_pipeline);
            rpass.set_bind_group(0, wbg, &[]);
            rpass.set_bind_group(1, sky_bg, &[]);
            rpass.set_vertex_buffer(0, wvb.slice(..));
            rpass.set_index_buffer(wib.slice(..), wgpu::IndexFormat::Uint32);
            {
                st.add(*wn, 1);
                rpass.draw_indexed(0..*wn, 0, 0..1);
            }
        }

        // Static & Dynamic 3D Overlays (bars, mass pads, selection rings, tracers)
        let dyn_active = self.dynamic.as_ref().and_then(DynamicMeshBuf::active);
        if self.static_overlay.is_some() || dyn_active.is_some() {
            rpass.set_pipeline(&self.scene_pipes.pipeline);
            if let Some((vb, ib, n)) = &self.static_overlay {
                rpass.set_bind_group(0, &self.overlay_mat_bind_group, &[]);
                rpass.set_vertex_buffer(0, vb.slice(..));
                rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                {
                    st.add(*n, 1);
                    rpass.draw_indexed(0..*n, 0, 0..1);
                }
            }
            if let Some((vb, ib, _)) = dyn_active {
                rpass.set_bind_group(0, &self.overlay_mat_bind_group, &[]);
                rpass.set_vertex_buffer(0, vb.slice(..));
                rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                for &(first, n, base) in self.dynamic.as_ref().map_or(&[][..], |d| d.ranges.as_slice()) {
                    st.add(n, 1);
                    rpass.draw_indexed(first..first + n, base, 0..1);
                }
            }
        }

        // Construction frames and build grids: alpha-blended lines over the overlays.
        if let Some((vb, ib, n)) = self.soft_overlay.as_ref().and_then(DynamicMeshBuf::active) {
            rpass.set_pipeline(&self.scene_pipes.decal_pipeline);
            if self.shadow_quality.enabled() {
                rpass.set_bind_group(1, &self.shadow_bind_group, &[]);
            }
            rpass.set_bind_group(0, &self.soft_overlay_bg, &[]);
            rpass.set_vertex_buffer(0, vb.slice(..));
            rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            st.add(n, 1);
            rpass.draw_indexed(0..n, 0, 0..1);
        }

        // Translucent Bubble Shield Domes
        if let Some((inst_b, inst_n)) = &self.shield_instances {
            rpass.set_pipeline(&self.scene_pipes.shield_pipeline);
            rpass.set_bind_group(0, &self.uniform_only_bg, &[]);
            rpass.set_vertex_buffer(0, self.shield_mesh.0.slice(..));
            rpass.set_vertex_buffer(1, inst_b.slice(..));
            rpass.set_index_buffer(self.shield_mesh.1.slice(..), wgpu::IndexFormat::Uint32);
            {
                st.add(self.shield_mesh.2, *inst_n);
                rpass.draw_indexed(0..self.shield_mesh.2, 0, 0..*inst_n);
            }
        }
        // Phase 220: FA shield bubbles and impact sections.
        self.shield_fx.draw(&mut rpass, &self.uniform_only_bg, &mut |i, n| st.add(i, n));

        // Phase 78: compute-pool particles (one indirect draw), then the CPU-built VFX segments
        // (CPU-fallback particles, streaks, glows, beams, trails).
        if let Some(p) = &self.particles {
            rpass.set_pipeline(&self.scene_pipes.vfx_particle_pipeline);
            rpass.set_bind_group(0, &self.vfx_bind_group, &[]);
            st.add(0, 0);
            p.draw(&mut rpass);
        }
        // GPU Billboard Particle VFX
        if let Some(d) = self.vfx_draw.as_ref()
            && let Some((vb, ib, _)) = d.active()
        {
            rpass.set_pipeline(&self.scene_pipes.vfx_pipeline);
            rpass.set_bind_group(0, &self.vfx_bind_group, &[]);
            rpass.set_vertex_buffer(0, vb.slice(..));
            rpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
            for &(first, n, base) in &d.ranges {
                st.add(n, 1);
                rpass.draw_indexed(first..first + n, base, 0..1);
            }
        }
        drop(rpass);

        // Pass 3: Bloom bright-pass -> downsampled mip chain -> additive tent upsample
        let run_bloom = self.bloom_strength > 0.0 && !self.post.bloom_views.is_empty();
        let hud_blur_panels = self.hud_blur.as_ref().and_then(DynamicMeshBuf::active);
        let run_panel_blur = hud_blur_panels.is_some();
        let scene_view: &wgpu::TextureView = if run_panel_blur { &self.post.blur.ldr_view } else { target_view };
        let hud_minimap = self.hud_minimap.as_ref().and_then(DynamicMeshBuf::active);
        let hud_bg = self.hud_bg.as_ref().and_then(DynamicMeshBuf::active);
        let hud_icons = self.hud_icons.as_ref().and_then(DynamicMeshBuf::active);
        let hud_text = self.hud_text.as_ref().and_then(DynamicMeshBuf::active);
        let hud_ttf = self.hud_ttf.as_ref().and_then(DynamicMeshBuf::active);
        let hud_glyph = self.hud_glyph.as_ref().and_then(DynamicMeshBuf::active);
        let has_hud = self.hud_strat_icons.is_some()
            || hud_blur_panels.is_some()
            || hud_minimap.is_some()
            || hud_bg.is_some()
            || hud_icons.is_some()
            || hud_text.is_some()
            || hud_ttf.is_some()
            || hud_glyph.is_some();
        let mut post_begin_written = false;
        let post_ts = |is_begin: bool, is_end: bool| -> Option<wgpu::RenderPassTimestampWrites<'_>> {
            if !is_begin && !is_end {
                return None;
            }
            timer.map(|t| wgpu::RenderPassTimestampWrites {
                query_set: &t.query_set,
                beginning_of_pass_write_index: is_begin.then_some(4),
                end_of_pass_write_index: is_end.then_some(5),
            })
        };

        if run_bloom {
            let mips = self.post.bloom_views.len();
            // 3a: Bright-pass + Karis downsample into mip 0
            {
                let mut bpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("bloom_bright_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.post.bloom_views[0],
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: post_ts(true, false),
                    occlusion_query_set: None,
                });
                post_begin_written = true;
                bpass.set_pipeline(&self.bright_pipeline);
                bpass.set_bind_group(0, &self.post.bloom_src_bgs[0], &[]);
                bpass.draw(0..3, 0..1);
            }
            // 3b: Downsample mip 0 -> 1 -> ... -> N-1
            for i in 1..mips {
                let mut dpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("bloom_downsample_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.post.bloom_views[i],
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                dpass.set_pipeline(&self.downsample_pipeline);
                dpass.set_bind_group(0, &self.post.bloom_src_bgs[i], &[]);
                dpass.draw(0..3, 0..1);
            }
            // 3c: Additive 3x3 tent upsample N-1 -> ... -> 0
            for i in (1..mips).rev() {
                let mut upass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("bloom_upsample_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.post.bloom_views[i - 1],
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                upass.set_pipeline(&self.upsample_pipeline);
                upass.set_bind_group(0, &self.post.bloom_src_bgs[i + 1], &[]);
                upass.draw(0..3, 0..1);
            }
        }

        // Pass 4: Filmic/ACES Tonemap + Bloom Composite + Gamma (+ optional FXAA)
        if self.active_aa == AaMode::Fxaa
            && let Some((ldr_view, fxaa_bg)) = &self.post.fxaa
        {
            {
                let mut tpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("tonemap_fxaa_prep_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: ldr_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: post_ts(!post_begin_written, false),
                    occlusion_query_set: None,
                });
                tpass.set_pipeline(&self.tonemap_fxaa_prep_pipeline);
                tpass.set_bind_group(0, &self.post.tonemap_bg, &[]);
                tpass.draw(0..3, 0..1);
            }
            {
                let mut fpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fxaa_pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: scene_view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: post_ts(false, !has_hud),
                    occlusion_query_set: None,
                });
                fpass.set_pipeline(&self.fxaa_pipeline);
                fpass.set_bind_group(0, fxaa_bg, &[]);
                fpass.draw(0..3, 0..1);
            }
        } else {
            let mut tpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("tonemap_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: scene_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: post_ts(!post_begin_written, !has_hud),
                occlusion_query_set: None,
            });
            tpass.set_pipeline(&self.tonemap_direct_pipeline);
            tpass.set_bind_group(0, &self.post.tonemap_bg, &[]);
            tpass.draw(0..3, 0..1);
        }

        // Phase 263: blur the LDR scene, then copy it to the target. The blur
        // source is the scene only (no HUD), so panels never blur themselves.
        if run_panel_blur {
            let blur = &self.post.blur;
            let pass = |encoder: &mut wgpu::CommandEncoder,
                        label: &str,
                        view: &wgpu::TextureView,
                        pipe: &wgpu::RenderPipeline,
                        bg: &wgpu::BindGroup| {
                let mut bp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                bp.set_pipeline(pipe);
                bp.set_bind_group(0, bg, &[]);
                bp.draw(0..3, 0..1);
            };
            pass(encoder, "panel_blur_down", &blur.blur_a_view, &self.blur_down_pipeline, &blur.down_bg);
            pass(encoder, "panel_blur_h", &blur.blur_b_view, &self.blur_h_pipeline, &blur.blur_h_bg);
            pass(encoder, "panel_blur_v", &blur.blur_a_view, &self.blur_v_pipeline, &blur.blur_v_bg);
            pass(encoder, "panel_blur_copy", target_view, &self.ldr_copy_pipeline, &blur.copy_bg);
        }

        // Pass 5: LDR 2D HUD Pass (composited crisp on top after tonemapping & FXAA)
        if has_hud {
            let mut hpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ldr_hud_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: post_ts(false, true),
                occlusion_query_set: None,
            });
            if let Some((vb, ib, n)) = &self.hud_strat_icons {
                hpass.set_pipeline(&self.strat_icon_pipeline);
                hpass.set_bind_group(0, &self.strat_icons_bind_group, &[]);
                hpass.set_vertex_buffer(0, vb.slice(..));
                hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                {
                    st.add(*n, 1);
                    hpass.draw_indexed(0..*n, 0, 0..1);
                }
            }
            hpass.set_pipeline(&self.hud_pipeline);
            if let Some((vb, ib, n)) = hud_minimap {
                hpass.set_bind_group(0, &self.minimap_bind_group, &[]);
                hpass.set_vertex_buffer(0, vb.slice(..));
                hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                {
                    st.add(n, 1);
                    hpass.draw_indexed(0..n, 0, 0..1);
                }
            }
            if let Some((vb, ib, n)) = hud_blur_panels {
                hpass.set_pipeline(&self.panel_blur_pipeline);
                hpass.set_bind_group(0, &self.post.blur.panel_bg, &[]);
                hpass.set_vertex_buffer(0, vb.slice(..));
                hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                st.add(n, 1);
                hpass.draw_indexed(0..n, 0, 0..1);
                hpass.set_pipeline(&self.hud_pipeline);
            }
            if let Some((vb, ib, n)) = hud_bg {
                hpass.set_bind_group(0, &self.overlay_bind_group, &[]);
                hpass.set_vertex_buffer(0, vb.slice(..));
                hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                {
                    st.add(n, 1);
                    hpass.draw_indexed(0..n, 0, 0..1);
                }
            }
            if let Some((vb, ib, n)) = hud_icons {
                hpass.set_bind_group(0, &self.hud_icons_bind_group, &[]);
                hpass.set_vertex_buffer(0, vb.slice(..));
                hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                {
                    st.add(n, 1);
                    hpass.draw_indexed(0..n, 0, 0..1);
                }
            }
            // Phase 74: the foreground layer, with the minimap dot layers drawn at their
            // positions inside it (same pipeline and bind group, so the result is unchanged).
            let dot_buf =
                self.hud_dots.as_ref().and_then(DynamicMeshBuf::active).filter(|_| !self.hud_dot_draws.is_empty());
            if hud_text.is_some() || dot_buf.is_some() {
                hpass.set_bind_group(0, &self.overlay_bind_group, &[]);
                let n_text = hud_text.map_or(0, |t| t.2);
                let mut cur = 0u32;
                let draws = if dot_buf.is_some() { self.hud_dot_draws.as_slice() } else { &[] };
                for &(pos, first, n, base) in draws {
                    let pos = pos.min(n_text);
                    if let Some((vb, ib, _)) = hud_text
                        && pos > cur
                    {
                        hpass.set_vertex_buffer(0, vb.slice(..));
                        hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                        st.add(pos - cur, 1);
                        hpass.draw_indexed(cur..pos, 0, 0..1);
                    }
                    cur = cur.max(pos);
                    if let Some((dvb, dib, _)) = dot_buf {
                        hpass.set_vertex_buffer(0, dvb.slice(..));
                        hpass.set_index_buffer(dib.slice(..), wgpu::IndexFormat::Uint32);
                        st.add(n, 1);
                        hpass.draw_indexed(first..first + n, base, 0..1);
                    }
                }
                if let Some((vb, ib, _)) = hud_text
                    && n_text > cur
                {
                    hpass.set_vertex_buffer(0, vb.slice(..));
                    hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    st.add(n_text - cur, 1);
                    hpass.draw_indexed(cur..n_text, 0, 0..1);
                }
            }
            if let Some((vb, ib, n)) = hud_ttf {
                hpass.set_bind_group(0, &self.hud_font_bind_group, &[]);
                hpass.set_vertex_buffer(0, vb.slice(..));
                hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                {
                    st.add(n, 1);
                    hpass.draw_indexed(0..n, 0, 0..1);
                }
            }
            if let Some((vb, ib, n)) = hud_glyph {
                hpass.set_bind_group(0, &self.hud_glyph_bind_group, &[]);
                hpass.set_vertex_buffer(0, vb.slice(..));
                hpass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                st.add(n, 1);
                hpass.draw_indexed(0..n, 0, 0..1);
            }
        }

        if let Some(t) = timer {
            // Only resolve queries this frame wrote: without a shadow pass (shadows off) queries
            // 0/1 stay unavailable and resolving them makes Vulkan wait forever (GPU hang).
            if t.shadow_written.get() {
                encoder.resolve_query_set(&t.query_set, 0..6, &t.resolve_buf, 0);
                encoder.copy_buffer_to_buffer(&t.resolve_buf, 0, &t.readback, 0, 48);
            } else {
                encoder.resolve_query_set(&t.query_set, 2..6, &t.resolve_buf, 0);
                encoder.copy_buffer_to_buffer(&t.resolve_buf, 0, &t.readback, 16, 32);
            }
            if t.refl_written.get() {
                // Resolve offsets must be 256-aligned: reuse offset 0 after the copy above.
                encoder.resolve_query_set(&t.query_set, 6..8, &t.resolve_buf, 0);
                encoder.copy_buffer_to_buffer(&t.resolve_buf, 0, &t.readback, 48, 16);
            }
            if t.particles_written.get() {
                encoder.resolve_query_set(&t.query_set, 8..10, &t.resolve_buf, 0);
                encoder.copy_buffer_to_buffer(&t.resolve_buf, 0, &t.readback, 64, 16);
            }
            encoder.resolve_query_set(&t.query_set, 10..11, &t.resolve_buf, 0);
            encoder.copy_buffer_to_buffer(&t.resolve_buf, 0, &t.readback, 80, 8);
            t.state.store(1, std::sync::atomic::Ordering::Release);
        }
        self.draw_stats.set(st);
    }
}

#[allow(clippy::too_many_arguments)] // one bind group from its separately decoded terrain textures
fn upload_terrain_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    sampler_clamp: &wgpu::Sampler,
    sampler_repeat: &wgpu::Sampler,
    fow_view: &wgpu::TextureView,
    ts: &TerrainSplatData,
) -> wgpu::BindGroup {
    let params = TerrainParamsUniform {
        alb_scales_0: [ts.albedo_scales[0], ts.albedo_scales[1], ts.albedo_scales[2], ts.albedo_scales[3]],
        alb_scales_1: [ts.albedo_scales[4], ts.albedo_scales[5], ts.albedo_scales[6], ts.albedo_scales[7]],
        alb_scales_2: [ts.albedo_scales[8], ts.albedo_scales[9], 0.0, 0.0],
        norm_scales_0: [ts.normal_scales[0], ts.normal_scales[1], ts.normal_scales[2], ts.normal_scales[3]],
        norm_scales_1: [ts.normal_scales[4], ts.normal_scales[5], ts.normal_scales[6], ts.normal_scales[7]],
        norm_scales_2: [ts.normal_scales[8], 0.0, 0.0, 0.0],
        specular: ts.lighting.specular_color,
        terrain_extra: [
            match ts.technique {
                crate::terrain_audit::TerrainTechnique::Base => 1.0,
                crate::terrain_audit::TerrainTechnique::Xp => 0.0,
            },
            0.0,
            0.0,
            0.0,
        ],
    };
    let params_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("terrain_params_buf"),
        contents: bytemuck::bytes_of(&params),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let tm0_view =
        upload_texture_2d_mipped(device, queue, &MippedRgba::new(&ts.tm0), wgpu::TextureFormat::Rgba8Unorm, "tm0");
    let tm1_view =
        upload_texture_2d_mipped(device, queue, &MippedRgba::new(&ts.tm1), wgpu::TextureFormat::Rgba8Unorm, "tm1");
    let cap = |v: &[RgbaImage]| v.iter().map(|i| capped_rgba(i).into_owned()).collect::<Vec<_>>();
    // Phase 146: plain Unorm, not sRGB — FA's terrain shader works on the gamma
    // values directly and D3D9 filtered them in gamma space (see the terrain
    // fragment shader). The unit/instanced path keeps its sRGB uploads.
    let alb_view = upload_texture_2d_array(
        device,
        queue,
        &cap(&ts.strata_albedo),
        wgpu::TextureFormat::Rgba8Unorm,
        "strata_albedo_array",
    );
    let norm_view = upload_texture_2d_array(
        device,
        queue,
        &cap(&ts.strata_normal),
        wgpu::TextureFormat::Rgba8Unorm,
        "strata_normal_array",
    );

    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("terrain_splat_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: params_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&tm0_view) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&tm1_view) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(&alb_view) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&norm_view) },
            wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::Sampler(sampler_clamp) },
            wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::Sampler(sampler_repeat) },
            wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::TextureView(fow_view) },
        ],
    })
}

/// Unit shield sphere (full sphere: bubble domes intersect the terrain naturally).
fn build_shield_hemisphere_mesh() -> (Vec<GpuVertex>, Vec<u32>) {
    const LAT: usize = 24;
    const LON: usize = 32;
    let mut verts = Vec::with_capacity((LAT + 1) * (LON + 1));
    let mut indices = Vec::with_capacity(LAT * LON * 6);
    for iy in 0..=LAT {
        let phi = (iy as f32 / LAT as f32) * std::f32::consts::PI - std::f32::consts::FRAC_PI_2;
        let (sin_p, cos_p) = phi.sin_cos();
        for ix in 0..=LON {
            let theta = (ix as f32 / LON as f32) * std::f32::consts::TAU;
            let (sin_t, cos_t) = theta.sin_cos();
            let nx = cos_p * cos_t;
            let ny = sin_p;
            let nz = cos_p * sin_t;
            verts.push(GpuVertex {
                position: [nx, ny, nz],
                normal: [nx, ny, nz],
                uv: [ix as f32 / LON as f32, iy as f32 / LAT as f32],
                color: [1.0, 1.0, 1.0, 0.0],
            });
        }
    }
    let stride = (LON + 1) as u32;
    for iy in 0..LAT as u32 {
        for ix in 0..LON as u32 {
            let a = iy * stride + ix;
            let b = a + 1;
            let c = a + stride;
            let d = c + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }
    (verts, indices)
}

fn extract_frustum_planes(vp: &[[f32; 4]; 4]) -> [[f32; 4]; 6] {
    let row = |r: usize| [vp[0][r], vp[1][r], vp[2][r], vp[3][r]];
    let r0 = row(0);
    let r1 = row(1);
    let r2 = row(2);
    let r3 = row(3);
    let add = |a: [f32; 4], b: [f32; 4]| [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
    let sub = |a: [f32; 4], b: [f32; 4]| [a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]];
    [
        add(r3, r0), // Left
        sub(r3, r0), // Right
        add(r3, r1), // Bottom
        sub(r3, r1), // Top
        r2,          // Near (WebGPU [0, 1] depth)
        sub(r3, r2), // Far
    ]
}

/// View frustum with normalized planes for CPU sphere culling of unit instances.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frustum {
    planes: [[f32; 4]; 6],
}

impl Frustum {
    pub(crate) fn from_view_proj(vp: &[[f32; 4]; 4]) -> Self {
        let mut planes = extract_frustum_planes(vp);
        for p in &mut planes {
            let l = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
            if l > 1e-12 {
                for c in p.iter_mut() {
                    *c /= l;
                }
            }
        }
        Self { planes }
    }

    pub(crate) fn planes(&self) -> [[f32; 4]; 6] {
        self.planes
    }

    /// `true` unless the sphere lies completely outside one plane.
    #[inline]
    pub(crate) fn sphere_visible(&self, c: [f32; 3], r: f32) -> bool {
        self.planes.iter().all(|p| p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] >= -r)
    }
}

fn aabb_in_frustum(planes: &[[f32; 4]; 6], bmin: [f32; 3], bmax: [f32; 3]) -> bool {
    for p in planes {
        let px = if p[0] >= 0.0 { bmax[0] } else { bmin[0] };
        let py = if p[1] >= 0.0 { bmax[1] } else { bmin[1] };
        let pz = if p[2] >= 0.0 { bmax[2] } else { bmin[2] };
        if p[0] * px + p[1] * py + p[2] * pz + p[3] < 0.0 {
            return false;
        }
    }
    true
}

fn upload_water_draw(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    sampler_repeat: &wgpu::Sampler,
    sampler_clamp: &wgpu::Sampler,
    wd: &WaterGpuData,
) -> (wgpu::Buffer, wgpu::Buffer, u32, wgpu::BindGroup) {
    let wp = WaterParamsUniform {
        surface_color: [wd.surface_color[0], wd.surface_color[1], wd.surface_color[2], 1.0],
        fresnel: [wd.fresnel_bias, wd.fresnel_power, 0.25, 0.05],
    };
    let wp_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("water_params_buf"),
        contents: bytemuck::bytes_of(&wp),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let waves_view = upload_texture_2d(device, queue, &wd.waves_normal, wgpu::TextureFormat::Rgba8Unorm, "water_waves");
    let ramp_view = upload_texture_2d(device, queue, &wd.water_ramp, wgpu::TextureFormat::Rgba8UnormSrgb, "water_ramp");
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("water_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: uniform_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: wp_buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&waves_view) },
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&ramp_view) },
            wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(sampler_repeat) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(sampler_clamp) },
        ],
    });
    let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("water_vb"),
        contents: bytemuck::cast_slice(&wd.vertices),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("water_ib"),
        contents: bytemuck::cast_slice(&wd.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    (vb, ib, wd.indices.len() as u32, bg)
}

fn norm3_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l2 = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if l2.is_finite() && l2 > 1e-8 {
        let inv = 1.0 / l2.sqrt();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

fn cross3_v(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot3_v(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn mul_m4(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0_f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] = a[0][r] * b[c][0] + a[1][r] * b[c][1] + a[2][r] * b[c][2] + a[3][r] * b[c][3];
        }
    }
    out
}

fn make_shadow_view_proj(target: [f32; 3], sun_dir: [f32; 3], distance: f32) -> [[f32; 4]; 4] {
    let sd = norm3_or(sun_dir, [0.46, 0.71, 0.53]);
    let eye = [target[0] + sd[0] * 350.0, target[1] + sd[1] * 350.0, target[2] + sd[2] * 350.0];
    let f = norm3_or([target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]], [0.0, -1.0, 0.0]);
    let up_hint = if f[1].abs() > 0.96 { [0.0, 0.0, 1.0] } else { [0.0, 1.0, 0.0] };
    let s = norm3_or(cross3_v(f, up_hint), [1.0, 0.0, 0.0]);
    let u = cross3_v(s, f);
    let view = [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot3_v(s, eye), -dot3_v(u, eye), dot3_v(f, eye), 1.0],
    ];
    let half = (distance * 1.15).clamp(55.0, 260.0);
    let near = 10.0_f32;
    let far = 800.0_f32;
    let inv_h = 1.0 / half;
    let depth_inv = 1.0 / (near - far);
    let proj =
        [[inv_h, 0.0, 0.0, 0.0], [0.0, inv_h, 0.0, 0.0], [0.0, 0.0, depth_inv, 0.0], [0.0, 0.0, near * depth_inv, 1.0]];
    mul_m4(proj, view)
}

fn make_uniforms(
    camera: &OrbitCamera,
    lighting: &ScMapLighting,
    map_size: [f32; 2],
    water_levels: [f32; 3],
    time_sec: f32,
    shadow_params: [f32; 4],
) -> Uniforms {
    let eye = camera.eye_position();
    let sd = norm3_or(lighting.sun_direction, [0.46, 0.71, 0.53]);
    let mult = if lighting.lighting_multiplier.is_finite() && lighting.lighting_multiplier > 0.1 {
        lighting.lighting_multiplier
    } else {
        1.4
    };
    Uniforms {
        view_proj: camera.view_proj_matrix(),
        shadow_view_proj: make_shadow_view_proj(camera.target, sd, camera.distance),
        eye_pos: [eye[0], eye[1], eye[2], time_sec],
        sun_dir: [sd[0], sd[1], sd[2], mult],
        sun_color: [lighting.sun_color[0], lighting.sun_color[1], lighting.sun_color[2], water_levels[0]],
        ambient_color: [
            lighting.shadow_fill_color[0],
            lighting.shadow_fill_color[1],
            lighting.shadow_fill_color[2],
            map_size[0],
        ],
        fog_color: [lighting.fog_color[0], lighting.fog_color[1], lighting.fog_color[2], map_size[1]],
        fog_params: [
            lighting.fog_start,
            lighting.fog_end.max(lighting.fog_start + 300.0),
            water_levels[1],
            water_levels[2],
        ],
        shadow_params,
        unit_light: {
            let a = lighting.sun_ambience.map(|c| if c.is_finite() { c.clamp(0.0, 2.0) } else { 0.0 });
            [a[0], a[1], a[2], crate::settings::unit_outline_strength()]
        },
    }
}

pub(crate) fn create_attachment(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    sample_count: u32,
    usage: wgpu::TextureUsages,
    label: &str,
) -> (wgpu::Texture, wgpu::TextureView) {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    (tex, view)
}

/// Renders `scene` offscreen on the GPU and writes an RGBA8 PNG to `out_path`.
pub fn render_scene_to_png(scene: &LoadedScene, width: u32, height: u32, out_path: &Path) -> Result<String, String> {
    if width == 0 || height == 0 {
        return Err("render dimensions must be non-zero".to_string());
    }

    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no compatible Vulkan/GPU adapter found".to_string())?;

    let adapter_info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .map_err(|e| format!("failed to create GPU device: {e}"))?;

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let msaa4_ok = hdr_msaa4_supported(&adapter);
    let mut camera = scene.initial_camera.clone();
    camera.set_aspect(width, height);

    let mut resources = GpuSceneResources::new(&device, &queue, scene, format, width, height, msaa4_ok, &camera);

    let (resolve_tex, resolve_view) = create_attachment(
        &device,
        width,
        height,
        format,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        "offscreen_resolve",
    );

    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let unpadded_bpr = width * 4;
    let padded_bpr = unpadded_bpr.div_ceil(align) * align;
    let readback_size = u64::from(padded_bpr) * u64::from(height);
    let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("offscreen_readback"),
        size: readback_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut encoder =
        device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("offscreen_encoder") });
    resources.encode_draw(&mut encoder, &resolve_view, scene.clear_color);
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &resolve_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &readback_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
    );
    queue.submit(Some(encoder.finish()));

    let slice = readback_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv()
        .map_err(|e| format!("readback channel failed: {e}"))?
        .map_err(|e| format!("GPU buffer map failed: {e}"))?;

    let mapped = slice.get_mapped_range();
    let mut pixels = Vec::with_capacity((unpadded_bpr * height) as usize);
    for row in 0..height as usize {
        let start = row * padded_bpr as usize;
        pixels.extend_from_slice(&mapped[start..start + unpadded_bpr as usize]);
    }
    drop(mapped);
    readback_buf.unmap();

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let file = File::create(out_path).map_err(|e| format!("failed to create {}: {e}", out_path.display()))?;
    let mut png_enc = png::Encoder::new(BufWriter::new(file), width, height);
    png_enc.set_color(png::ColorType::Rgba);
    png_enc.set_depth(png::BitDepth::Eight);
    let mut writer = png_enc.write_header().map_err(|e| format!("png header error: {e}"))?;
    writer.write_image_data(&pixels).map_err(|e| format!("png write error: {e}"))?;

    Ok(format!("{} ({:?})", adapter_info.name, adapter_info.backend))
}

/// Opens an interactive `winit` + `wgpu` viewer window with orbit, pan, and strategic zoom.
pub fn run_window(scene: LoadedScene, width: u32, height: u32) -> Result<(), String> {
    let event_loop = EventLoop::new().map_err(|e| format!("failed to create event loop: {e}"))?;
    let mut app = ViewerApp { scene, init_size: (width.max(320), height.max(240)), state: None, init_err: None };
    event_loop.run_app(&mut app).map_err(|e| format!("event loop error: {e}"))?;
    if let Some(err) = app.init_err {
        return Err(err);
    }
    Ok(())
}

struct WindowGpuState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    resources: GpuSceneResources,
    camera: OrbitCamera,
    left_drag: bool,
    right_drag: bool,
    last_cursor: Option<(f64, f64)>,
}

struct ViewerApp {
    scene: LoadedScene,
    init_size: (u32, u32),
    state: Option<WindowGpuState>,
    init_err: Option<String>,
}

impl ViewerApp {
    fn init_window(&mut self, event_loop: &ActiveEventLoop) -> Result<WindowGpuState, String> {
        let attrs = Window::default_attributes()
            .with_title(format!("FARust Viewer — {}", self.scene.title))
            .with_inner_size(PhysicalSize::new(self.init_size.0, self.init_size.1));
        let attrs = crate::branding::apply_window_attrs(attrs);
        let window = Arc::new(event_loop.create_window(attrs).map_err(|e| format!("failed to create window: {e}"))?);

        let instance = crate::gpu_ctx::instance();
        let surface =
            instance.create_surface(window.clone()).map_err(|e| format!("failed to create wgpu surface: {e}"))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| "no compatible GPU adapter for window surface".to_string())?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
            .map_err(|e| format!("failed to request GPU device: {e}"))?;

        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let mut camera = self.scene.initial_camera.clone();
        camera.set_aspect(width, height);

        let msaa4_ok = hdr_msaa4_supported(&adapter);
        let resources = GpuSceneResources::new(&device, &queue, &self.scene, format, width, height, msaa4_ok, &camera);

        Ok(WindowGpuState {
            window,
            surface,
            device,
            queue,
            config,
            resources,
            camera,
            left_drag: false,
            right_drag: false,
            last_cursor: None,
        })
    }
}

impl ApplicationHandler for ViewerApp {
    /// Drops the window and every GPU object while the event loop (and so the Wayland
    /// connection) is still alive; dropping them after `run_app` returned let driver teardown
    /// write through a closed connection (see `gpu_ctx`).
    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.state = None;
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        match self.init_window(event_loop) {
            Ok(st) => {
                st.window.request_redraw();
                self.state = Some(st);
            }
            Err(err) => {
                self.init_err = Some(err);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _window_id: WindowId, event: WindowEvent) {
        let Some(st) = self.state.as_mut() else {
            return;
        };

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(new_size) => {
                let w = new_size.width.max(1);
                let h = new_size.height.max(1);
                st.config.width = w;
                st.config.height = h;
                st.surface.configure(&st.device, &st.config);
                st.resources.resize(&st.device, w, h);
                st.camera.set_aspect(w, h);
                // Window re-config: apply active shadow & HDR post settings live.
                st.resources.set_shadow_quality(&st.device, crate::settings::shadow_quality());
                st.resources.sync_render_settings(&st.device, &st.queue);
                st.resources.update_camera(&st.queue, &st.camera);
                st.window.request_redraw();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let pressed = state == ElementState::Pressed;
                match button {
                    MouseButton::Left => st.left_drag = pressed,
                    MouseButton::Right | MouseButton::Middle => st.right_drag = pressed,
                    _ => {}
                }
                if !st.left_drag && !st.right_drag {
                    st.last_cursor = None;
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let cur = (position.x, position.y);
                if let Some((px, py)) = st.last_cursor {
                    let dx = (cur.0 - px) as f32;
                    let dy = (cur.1 - py) as f32;
                    if st.left_drag {
                        st.camera.orbit(-dx * 0.006, dy * 0.006);
                        st.resources.update_camera(&st.queue, &st.camera);
                        st.window.request_redraw();
                    } else if st.right_drag {
                        st.camera.pan(-dx * 0.0018, dy * 0.0018);
                        st.resources.update_camera(&st.queue, &st.camera);
                        st.window.request_redraw();
                    }
                }
                if st.left_drag || st.right_drag {
                    st.last_cursor = Some(cur);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let steps = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(p) => (p.y / 40.0) as f32,
                };
                if steps.abs() > 0.0 {
                    st.camera.zoom(steps);
                    st.resources.update_camera(&st.queue, &st.camera);
                    st.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let mut changed = true;
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::Escape) => {
                        event_loop.exit();
                        return;
                    }
                    PhysicalKey::Code(KeyCode::KeyR) => {
                        let aspect = st.camera.aspect;
                        st.camera = self.scene.initial_camera.clone();
                        st.camera.aspect = aspect;
                    }
                    PhysicalKey::Code(KeyCode::KeyW | KeyCode::ArrowUp) => st.camera.pan(0.0, 0.06),
                    PhysicalKey::Code(KeyCode::KeyS | KeyCode::ArrowDown) => st.camera.pan(0.0, -0.06),
                    PhysicalKey::Code(KeyCode::KeyA | KeyCode::ArrowLeft) => st.camera.pan(-0.06, 0.0),
                    PhysicalKey::Code(KeyCode::KeyD | KeyCode::ArrowRight) => st.camera.pan(0.06, 0.0),
                    PhysicalKey::Code(KeyCode::KeyQ) => st.camera.orbit(-0.10, 0.0),
                    PhysicalKey::Code(KeyCode::KeyE) => st.camera.orbit(0.10, 0.0),
                    _ => changed = false,
                }
                if changed {
                    st.resources.update_camera(&st.queue, &st.camera);
                    st.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                let frame = match st.surface.get_current_texture() {
                    Ok(f) => f,
                    Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                        st.surface.configure(&st.device, &st.config);
                        return;
                    }
                    Err(_) => return,
                };
                let resolve_view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
                let mut encoder =
                    st.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("win_encoder") });
                st.resources.encode_draw(&mut encoder, &resolve_view, self.scene.clear_color);
                st.queue.submit(Some(encoder.finish()));
                frame.present();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_unit_instance_is_112_bytes_and_shield_mesh_valid() {
        assert_eq!(std::mem::size_of::<GpuUnitInstance>(), 112);
        let (verts, indices) = build_shield_hemisphere_mesh();
        assert!(!verts.is_empty() && !indices.is_empty());
        assert!(indices.iter().all(|&i| (i as usize) < verts.len()));
    }

    #[test]
    fn shadow_uniform_params_follow_quality() {
        // Off keeps the pre-Phase-75 value the old shaders read: texel 1, disabled.
        assert_eq!(shadow_uniform_params(ShadowQuality::Off), [1.0, 0.0, 0.0, 0.0]);
        for (q, edge) in [(ShadowQuality::Low, 1024.0), (ShadowQuality::High, 2048.0)] {
            let p = shadow_uniform_params(q);
            assert!((p[0] - 1.0 / edge).abs() < 1e-9, "{q:?}");
            assert_eq!(p[1], 1.0);
            assert_eq!(&p[2..], &[0.0, 0.0]);
        }
        assert_eq!(shadow_target_size(ShadowQuality::Off), (1, 1));
        assert_eq!(shadow_target_size(ShadowQuality::High), (4096, 4096));
    }

    /// Phase 75: `Off` renders with the pre-Phase-75 shader sources byte for byte (FNV-1a of
    /// `TERRAIN_SHADER_WGSL` / `INSTANCED_SHADER_WGSL` / `DECAL_SHADER_WGSL` at `7b4082d`), the
    /// same uniforms and no shadow pass, so its image is the old one. The cascaded variants
    /// differ only in the receiver code. Phase 140 re-pinned the instanced shader: units are lit
    /// with FA's `ComputeLight` in gamma space (terrain and decal shaders unchanged).
    /// Phase 146 re-pinned the terrain and decal shaders deliberately: both now evaluate
    /// FA's terrain light (`CalculateLighting` / `ComputeLight`, gamma space) with the
    /// map's `SunAmbience` / `SpecularColor`, FA's `saturate(mask * 2 - 1)` layer weights,
    /// per-layer `.scmap` tile scales and the map's technique (`TTerrain` vs `TTerrainXP`).
    #[test]
    fn shadows_off_uses_the_pre_phase_shaders() {
        let fnv = |src: &str| {
            src.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3))
        };
        let (t, i, d) = shadow_variant_sources(false);
        // Pins (and their history) live in tests/golden-hashes.txt.
        crate::golden::check("shader.terrain_shadows_off", fnv(&t));
        crate::golden::check("shader.instanced_shadows_off", fnv(&i));
        crate::golden::check("shader.decal_shadows_off", fnv(&d));
        let (t_on, i_on, d_on) = shadow_variant_sources(true);
        for src in [&t_on, &i_on, &d_on] {
            assert!(src.contains("fn sample_shadow_csm(") && src.contains("var<uniform> csm: Csm;"));
            assert!(!src.contains("sample_shadow_pcf"));
        }
        // Outside the receiver code the variants are the old text.
        let strip = |s: &str| s.replace(crate::shadows::CSM_WGSL, "");
        assert!(strip(&t_on).contains("let shadow = sample_shadow_csm(in.world_pos, g_n);"));
        assert!(strip(&i_on).len() < i.len());
    }

    /// Ground slab + one box (both instanced props, so both receive shadows) under the default
    /// `.scmap` sun, seen from a 3/4 RTS angle.
    fn synthetic_shadow_scene() -> (LoadedScene, OrbitCamera) {
        let v = |p: [f32; 3], n: [f32; 3]| GpuVertex { position: p, normal: n, uv: [0.5, 0.5], color: [1.0; 4] };
        let mut ground = Vec::new();
        for p in [[-60.0, 0.0, -60.0], [60.0, 0.0, -60.0], [60.0, 0.0, 60.0], [-60.0, 0.0, 60.0]] {
            ground.push(v(p, [0.0, 1.0, 0.0]));
        }
        let ground_i = vec![0u32, 2, 1, 0, 3, 2];
        let (mut bx, mut bi) = (Vec::new(), Vec::new());
        let faces: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
            ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            ([0.0, -1.0, 0.0], [0.0, 0.0, -1.0], [1.0, 0.0, 0.0]),
            ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ];
        let half = [5.0, 10.0, 5.0];
        for (n, a, b) in faces {
            let base = bx.len() as u32;
            for (sa, sb) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let p: [f32; 3] = std::array::from_fn(|k| (n[k] + a[k] * sa + b[k] * sb) * half[k]);
                bx.push(v(p, n));
            }
            bi.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
        let inst = |p: [f32; 3], c: [f32; 4]| GpuUnitInstance::from_pos_yaw_scale(p, 0.0, 0.0, 1.0, c, [0.0; 4]);
        let prop = |label: &str, vertices: Vec<GpuVertex>, indices: Vec<u32>, i: GpuUnitInstance, lo, hi| {
            crate::scene::PropMeshBatch {
                label: label.into(),
                vertices,
                indices,
                albedo: None,
                alpha_cutout: false,
                instances: vec![i],
                bounds_min: lo,
                bounds_max: hi,
                ..Default::default()
            }
        };
        let mut camera = OrbitCamera::for_map(120.0, 120.0, 0.0, 1.6);
        camera.target = [60.0, 0.0, 60.0];
        camera.distance = 95.0;
        camera.pitch = 0.95;
        camera.yaw = 0.3;
        let scene = LoadedScene {
            title: "shadow test".into(),
            vertices: vec![
                v([0.0, -1.0, 0.0], [0.0, 1.0, 0.0]),
                v([1.0, -1.0, 0.0], [0.0, 1.0, 0.0]),
                v([0.0, -1.0, 1.0], [0.0, 1.0, 0.0]),
            ],
            indices: vec![0, 1, 2],
            overlay_vertices: Vec::new(),
            overlay_indices: Vec::new(),
            albedo: RgbaImage { width: 1, height: 1, pixels: vec![255; 4] },
            spec_glow: None,
            initial_camera: camera.clone(),
            clear_color: [0.1, 0.1, 0.12, 1.0],
            terrain_splat: None,
            water: None,
            sky_cube: None,
            sky_dome: None,
            prop_batches: vec![
                prop(
                    "ground",
                    ground,
                    ground_i,
                    inst([60.0, 0.0, 60.0], [0.55, 0.6, 0.5, 0.0]),
                    [0.0, 0.0, 0.0],
                    [120.0, 0.0, 120.0],
                ),
                prop(
                    "box",
                    bx,
                    bi,
                    inst([60.0, 10.0, 60.0], [0.7, 0.4, 0.3, 0.0]),
                    [55.0, 0.0, 55.0],
                    [65.0, 20.0, 65.0],
                ),
            ],
            decal_batches: Vec::new(),
        };
        (scene, camera)
    }

    /// Phase 76: the synthetic shadow scene with water 2 m deep over its western half.
    fn synthetic_water_scene() -> (LoadedScene, OrbitCamera) {
        let (mut scene, camera) = synthetic_shadow_scene();
        let elev = 2.0f32;
        let n = 61u32;
        let depth: Vec<f32> = (0..n * n).map(|i| if (i % n) < 30 { elev } else { -1.0 }).collect();
        let wv = |x: f32, z: f32| GpuVertex {
            position: [x, elev, z],
            normal: [0.0, 1.0, 0.0],
            uv: [x / 120.0, z / 120.0],
            color: [elev, 0.0, 0.0, 1.0],
        };
        let wave = RgbaImage {
            width: 8,
            height: 8,
            pixels: (0..64).flat_map(|i| [100 + (i * 7 % 56) as u8, 128, 250, 90]).collect(),
        };
        let ramp = RgbaImage {
            width: 4,
            height: 1,
            pixels: vec![0, 255, 255, 0, 0, 203, 206, 52, 0, 127, 137, 128, 0, 0, 24, 254],
        };
        scene.water = Some(crate::scene::WaterGpuData {
            vertices: vec![wv(0.0, 0.0), wv(60.0, 0.0), wv(60.0, 120.0), wv(0.0, 120.0)],
            indices: vec![0, 2, 1, 0, 3, 2],
            waves_normal: wave.clone(),
            water_ramp: ramp,
            fresnel_bias: 0.15,
            fresnel_power: 1.5,
            surface_color: [0.0, 0.7, 1.5],
            ext: crate::scene::WaterExtData {
                params: crate::scmap::ScMapWaterParams::default(),
                elevation: elev,
                elevation_abyss: -10.0,
                depth,
                depth_size: (n, n),
                depth_step: [2.0, 2.0],
                waves: vec![wave; 4],
                water_cube: None,
                foam: None,
                shore: Default::default(),
                shore_tex: Vec::new(),
                shore_ramps: Vec::new(),
            },
        });
        (scene, camera)
    }

    /// Phase 76: `water_quality=off` renders the same image whether the resources were built off
    /// or switched off live from `high` (nothing of the new path leaks into it); `low` / `high`
    /// run the reflection pass, change the water pixels and leave the dry ones alone up to the
    /// bloom halo of the water (props drawn alpha-masked for the refraction keep their colour).
    /// Skips without a GPU adapter.
    /// Phase 77: props with a LOD chain (the box: LOD0, a smaller LOD1 whose band holds the
    /// camera so both levels dither, a hide distance beyond) render byte-identically through the
    /// GPU culler (main view, cascades, reflection) and the CPU fallback.
    #[test]
    fn prop_lod_gpu_cull_matches_cpu_fallback_image() {
        let instance = crate::gpu_ctx::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("skipping prop LOD test: no GPU adapter");
            return;
        };
        if !crate::gpu_cull::CullSupport::of(&adapter).gpu {
            eprintln!("skipping prop LOD test: no compute/indirect");
            return;
        }
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            eprintln!("skipping prop LOD test: no device");
            return;
        };
        let (mut scene, camera) = synthetic_water_scene();
        let eye = camera.eye_position();
        for pb in scene.prop_batches.iter_mut().filter(|b| b.label != "ground") {
            let c = [pb.instances[0].row0[3], pb.instances[0].row1[3], pb.instances[0].row2[3]];
            let d = ((c[0] - eye[0]).powi(2) + (c[1] - eye[1]).powi(2) + (c[2] - eye[2]).powi(2)).sqrt();
            let shrink = |v: &GpuVertex| GpuVertex { position: v.position.map(|x| x * 0.7), ..*v };
            pb.lod0_cutoff = d * 1.03;
            pb.lods = std::sync::Arc::new(vec![crate::scene::PropLodLevel {
                vertices: pb.vertices.iter().map(shrink).collect(),
                indices: pb.indices.clone(),
                albedo: None,
                alpha_cutout: false,
                cutoff: d * 4.0,
            }]);
        }
        let (w, h) = (320u32, 200u32);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (tex, view) = create_attachment(
            &device,
            w,
            h,
            format,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "prop_lod_test",
        );
        let render = |scene: &LoadedScene, gpu: bool| -> Vec<u8> {
            let mut r = GpuSceneResources::new_with_shadows(
                &device,
                &queue,
                scene,
                format,
                w,
                h,
                hdr_msaa4_supported(&adapter),
                &camera,
                ShadowQuality::High,
            );
            r.set_water_quality(&device, WaterQuality::High);
            r.set_fixed_time(Some(3.0));
            r.set_gpu_culling(&device, gpu);
            r.update_camera(&queue, &camera);
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            r.encode_draw(&mut enc, &view, scene.clear_color);
            let padded = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded * h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            queue.submit(Some(enc.finish()));
            let slice = buf.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::Maintain::Wait);
            let data = slice.get_mapped_range();
            (0..h as usize)
                .flat_map(|row| data[row * padded as usize..row * padded as usize + (w * 4) as usize].to_vec())
                .collect()
        };
        let (cpu, gpu) = (render(&scene, false), render(&scene, true));
        assert!(cpu == gpu, "prop LOD culling: GPU and CPU images differ");
        // Both levels are on screen (the band dithers between them): not a plain LOD0 image.
        scene.prop_batches.iter_mut().for_each(|b| b.lods = Default::default());
        assert!(render(&scene, false) != cpu, "the LOD band did not change the image");
    }

    /// Follow-up to Phase 217: a sprite in the second array page (layer ≥ 256) draws exactly as
    /// the same image in the first page, and a different image draws differently.
    #[test]
    fn vfx_sprite_in_second_array_page_draws_like_the_first() {
        let instance = crate::gpu_ctx::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("skipping VFX page test: no GPU adapter");
            return;
        };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            eprintln!("skipping VFX page test: no device");
            return;
        };
        let (scene, camera) = synthetic_shadow_scene();
        let (w, h) = (160u32, 100u32);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (tex, view) = create_attachment(
            &device,
            w,
            h,
            format,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "vfx_page_test",
        );
        // 8×8 layers: a red / blue checker at layers 3 and 300, solid green at 4, 44, 299 and
        // 301 (an off-by-one page split or a clamped index lands there), grey elsewhere.
        let sprite =
            |f: &dyn Fn(usize) -> [u8; 4]| RgbaImage { width: 8, height: 8, pixels: (0..64).flat_map(f).collect() };
        let checker = sprite(&|i| if (i % 8 + i / 8) % 2 == 0 { [230, 20, 20, 255] } else { [20, 20, 230, 255] });
        let mut layers = vec![sprite(&|_| [128, 128, 128, 255]); 310];
        for l in [4, 44, 299, 301] {
            layers[l] = sprite(&|_| [20, 230, 20, 255]);
        }
        layers[3] = checker.clone();
        layers[300] = checker;
        let render = |layer: u32| -> Vec<u8> {
            let mut r = GpuSceneResources::new_with_shadows(
                &device,
                &queue,
                &scene,
                format,
                w,
                h,
                false,
                &camera,
                ShadowQuality::Off,
            );
            r.set_fixed_time(Some(3.0));
            r.set_vfx_texture_array(&device, &queue, 8, 8, &layers);
            let [x, y, z] = camera.target;
            let v = |dx: f32, dz: f32, u: f32, t: f32| crate::vfx::VfxVertex {
                position: [x + dx, y + 0.5, z + dz],
                uv: [u, t],
                color: [1.0, 1.0, 1.0, 1.0],
                mode: 4.0,
                tex_layer: layer,
            };
            let quad = [
                v(-15.0, -15.0, 0.0, 0.0),
                v(15.0, -15.0, 1.0, 0.0),
                v(15.0, 15.0, 1.0, 1.0),
                v(-15.0, 15.0, 0.0, 1.0),
            ];
            r.set_vfx(&device, &quad, &[0, 1, 2, 0, 2, 3, 0, 2, 1, 0, 3, 2]);
            r.update_camera(&queue, &camera);
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            r.encode_draw(&mut enc, &view, scene.clear_color);
            let padded = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded * h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            queue.submit(Some(enc.finish()));
            let slice = buf.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::Maintain::Wait);
            let data = slice.get_mapped_range();
            (0..h as usize)
                .flat_map(|row| data[row * padded as usize..row * padded as usize + (w * 4) as usize].to_vec())
                .collect()
        };
        let (low, high, green) = (render(3), render(300), render(4));
        assert!(low == high, "layer 300 (second page) draws differently from the same image at layer 3");
        assert!(low != green, "the sprite quad is not on screen");
    }

    /// Phase 194 regression: the water moved only while the camera scrolled, because the shader
    /// clock (`eye_pos.w`) was written by `update_camera` alone. Two frames one second apart
    /// with a fixed camera (uploaded once) must differ on the water, at every water quality.
    #[test]
    fn water_moves_with_a_fixed_camera() {
        let instance = crate::gpu_ctx::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("skipping water clock test: no GPU adapter");
            return;
        };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            eprintln!("skipping water clock test: no device");
            return;
        };
        let (w, h) = (320u32, 200u32);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let msaa4 = hdr_msaa4_supported(&adapter);
        let (scene, camera) = synthetic_water_scene();
        let (tex, view) = create_attachment(
            &device,
            w,
            h,
            format,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "water_clock_test",
        );
        let padded = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let render = |r: &mut GpuSceneResources| -> Vec<u8> {
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            r.encode_draw(&mut enc, &view, scene.clear_color);
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded * h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            queue.submit(Some(enc.finish()));
            let slice = buf.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::Maintain::Wait);
            let data = slice.get_mapped_range();
            let mut px = Vec::with_capacity((w * h * 4) as usize);
            for row in 0..h as usize {
                px.extend_from_slice(&data[row * padded as usize..row * padded as usize + (w * 4) as usize]);
            }
            px
        };
        for q in [WaterQuality::Off, WaterQuality::Low, WaterQuality::High] {
            let mut r = GpuSceneResources::new_with_shadows(
                &device,
                &queue,
                &scene,
                format,
                w,
                h,
                msaa4,
                &camera,
                ShadowQuality::High,
            );
            r.set_water_quality(&device, q);
            r.set_fixed_time(Some(3.0));
            // The camera is uploaded once; nothing else touches it between the frames.
            r.update_camera(&queue, &camera);
            let a = render(&mut r);
            let a_again = render(&mut r);
            assert!(a == a_again, "{q:?}: same clock, same camera, different frames");
            r.set_fixed_time(Some(4.0));
            let b = render(&mut r);
            let changed = (0..(w * h) as usize).filter(|i| a[i * 4..i * 4 + 3] != b[i * 4..i * 4 + 3]).count();
            eprintln!("{q:?}: {changed} px changed between t=3 s and t=4 s");
            // The synthetic wave texture is almost flat: the old water moves a few hundred
            // pixels, Water II thousands; a frozen clock moves none.
            assert!(
                changed > 100,
                "{q:?}: water frames one second apart with a fixed camera are (nearly) identical ({changed} px)"
            );
            assert_eq!(r.frame_shader_time(), 4.0, "{q:?}: the frame did not pick up the clock");
        }
    }

    #[test]
    fn water_off_is_untouched_and_low_high_change_only_the_water() {
        let instance = crate::gpu_ctx::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("skipping water render test: no GPU adapter");
            return;
        };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            eprintln!("skipping water render test: no device");
            return;
        };
        let (w, h) = (320u32, 200u32);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let msaa4 = hdr_msaa4_supported(&adapter);
        let (scene, camera) = synthetic_water_scene();
        let (dry_scene, _) = synthetic_shadow_scene();
        let (tex, view) = create_attachment(
            &device,
            w,
            h,
            format,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "water_test",
        );
        let render = |r: &mut GpuSceneResources| -> (Vec<u8>, DrawStats) {
            r.update_camera(&queue, &camera);
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            r.encode_draw(&mut enc, &view, scene.clear_color);
            let padded = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded * h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            queue.submit(Some(enc.finish()));
            let slice = buf.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::Maintain::Wait);
            let data = slice.get_mapped_range();
            let mut px = Vec::with_capacity((w * h * 4) as usize);
            for row in 0..h as usize {
                px.extend_from_slice(&data[row * padded as usize..row * padded as usize + (w * 4) as usize]);
            }
            (px, r.draw_stats())
        };
        let make = |sc: &LoadedScene, q| {
            let mut r = GpuSceneResources::new_with_shadows(
                &device,
                &queue,
                sc,
                format,
                w,
                h,
                msaa4,
                &camera,
                ShadowQuality::High,
            );
            r.set_water_quality(&device, q);
            r.set_fixed_time(Some(3.0));
            r
        };
        let (off, off_stats) = render(&mut make(&scene, WaterQuality::Off));
        assert_eq!(off_stats.reflection_draws, 0);
        let mut toggled = make(&scene, WaterQuality::High);
        let (high, high_stats) = render(&mut toggled);
        // The box and (Phase 77: props are culled per instance by their bounding sphere) the
        // ground slab, whose sphere crosses the water plane; the shader clips what lies below.
        assert_eq!(high_stats.reflection_draws, 2, "{high_stats:?}");
        assert!(toggled.set_water_quality(&device, WaterQuality::Off));
        let (off_again, _) = render(&mut toggled);
        assert!(off == off_again, "water-off image depends on the water path");
        let (low, low_stats) = render(&mut make(&scene, WaterQuality::Low));
        // `low` leaves props out: the pass runs with nothing in it.
        assert!(low_stats.reflection_draws >= 1, "{low_stats:?}");

        // Dry pixels: those the same scene without water draws identically to the off render.
        let (dry, _) = render(&mut make(&dry_scene, WaterQuality::High));
        let n = (w * h) as usize;
        for (name, img) in [("high", &high), ("low", &low)] {
            let (mut wet_changed, mut dry_changed, mut dry_max) = (0usize, 0usize, 0u8);
            for i in 0..n {
                let r = i * 4..i * 4 + 3;
                let is_wet = off[r.clone()] != dry[r.clone()];
                let d = img[r.clone()].iter().zip(&off[r]).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
                if d > 0 {
                    if is_wet {
                        wet_changed += 1;
                    } else {
                        dry_changed += 1;
                        dry_max = dry_max.max(d);
                    }
                }
            }
            assert!(wet_changed > n / 20, "{name}: only {wet_changed} water pixels changed");
            // Dry pixels only pick up the bloom halo of the changed water (a few levels).
            assert!(dry_max <= 4, "{name}: {dry_changed} dry pixels changed by up to {dry_max}");
        }
    }

    /// Phase 94: the stock profile renders the pre-phase image (a renderer built at 50 % and
    /// set back to 100 % is byte-identical to a stock one), a scaled renderer builds smaller 3D
    /// targets and still fills the window, and low-end mode alternates the shadow and water
    /// reflection passes (both on the first frame, when nothing is cached yet).
    #[test]
    fn low_end_profile_scales_targets_and_alternates_cached_passes() {
        let instance = crate::gpu_ctx::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("skipping low-end render test: no GPU adapter");
            return;
        };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            eprintln!("skipping low-end render test: no device");
            return;
        };
        let (w, h) = (320u32, 200u32);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let msaa4 = hdr_msaa4_supported(&adapter);
        let (scene, camera) = synthetic_water_scene();
        let (tex, view) = create_attachment(
            &device,
            w,
            h,
            format,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "low_end_test",
        );
        let render = |r: &mut GpuSceneResources| -> (Vec<u8>, DrawStats) {
            r.update_camera(&queue, &camera);
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            r.encode_draw(&mut enc, &view, scene.clear_color);
            queue.submit(Some(enc.finish()));
            let px = crate::perf_cmds::read_texture_rgba_for_tests(&device, &queue, &tex, w, h);
            (px, r.draw_stats())
        };
        let make = |s: crate::settings::Settings| {
            crate::settings::with_thread_override(s, || {
                let mut r = GpuSceneResources::new_with_shadows(
                    &device,
                    &queue,
                    &scene,
                    format,
                    w,
                    h,
                    msaa4,
                    &camera,
                    ShadowQuality::High,
                );
                r.set_water_quality(&device, WaterQuality::High);
                r.set_fixed_time(Some(3.0));
                r
            })
        };
        let base = crate::settings::Settings::default();
        let mut stock = make(base.clone());
        assert_eq!((stock.post.width, stock.post.height), (w, h));
        let (img_stock, st0) = render(&mut stock);
        assert!(st0.shadow_cascades > 0 && st0.reflection_draws > 0, "{st0:?}");
        // Stock: both passes on every frame, the governor is idle.
        let (_, st1) = render(&mut stock);
        assert!(st1.shadow_cascades > 0 && st1.reflection_draws > 0, "{st1:?}");
        stock.low_end_frame(&device, 50.0, 50.0);
        assert_eq!(stock.render_scale(), 1.0);

        // Half resolution: smaller targets, the window still fully drawn.
        let half =
            crate::settings::Settings { render_scale: crate::settings::RenderScale::Percent(50), ..base.clone() };
        let mut scaled = make(half);
        assert_eq!((scaled.post.width, scaled.post.height), (160, 100));
        let (img_half, _) = render(&mut scaled);
        assert!(img_half.chunks(4).all(|p| p[3] == 255), "the upscale covers the window");
        let diff = img_half.iter().zip(&img_stock).filter(|(a, b)| a != b).count();
        assert!(diff > 0, "a 50 % render differs from the native one");
        // Back to 100 %: the stock image, byte for byte.
        assert!(scaled.set_render_scale(&device, 1.0));
        assert_eq!((scaled.post.width, scaled.post.height), (w, h));
        let (img_back, _) = render(&mut scaled);
        assert!(img_back == img_stock, "100 % render scale is the stock image");

        // Low-end mode: first frame renders both, then they alternate.
        let low = crate::settings::Settings { low_end: true, ..base };
        let mut le = make(low);
        let mut pattern = Vec::new();
        for _ in 0..5 {
            let (_, st) = render(&mut le);
            pattern.push((st.shadow_cascades > 0, st.reflection_draws > 0));
        }
        assert_eq!(pattern[0], (true, true), "{pattern:?}");
        for w2 in pattern[1..].windows(2) {
            assert!(w2[0].0 != w2[1].0 && w2[0].1 != w2[1].1, "{pattern:?}");
            assert!(w2[0].0 != w2[0].1, "{pattern:?}");
        }
        // Dynamic resolution reacts to an over-budget GPU time.
        let auto = crate::settings::Settings {
            render_scale: crate::settings::RenderScale::Auto,
            ..crate::settings::Settings::default()
        };
        let mut dynres = make(auto);
        let s0 = dynres.render_scale();
        crate::settings::with_thread_override(crate::settings::Settings::default(), || {
            dynres.low_end_frame(&device, 1.0, 100.0);
        });
        assert!(dynres.render_scale() < s0);
        assert_eq!(dynres.post.width, crate::low_end::scaled_size((w, h), dynres.render_scale()).0);
        let (img_dyn, _) = render(&mut dynres);
        assert_eq!(img_dyn.len(), img_stock.len());
    }

    /// Phase 75: shadows-off output is independent of the shadow path (a fresh `Off` resource
    /// and one switched live from `High` to `Off` render byte-identical images), and shadows
    /// only ever darken: `low` / `high` darken a bounded patch next to the box (acne would
    /// darken the whole lit ground). Skips without a GPU adapter.
    #[test]
    fn shadows_off_matches_and_cascades_cast_on_a_synthetic_scene() {
        let instance = crate::gpu_ctx::instance();
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("skipping shadow render test: no GPU adapter");
            return;
        };
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            eprintln!("skipping shadow render test: no device");
            return;
        };
        let (w, h) = (320u32, 200u32);
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let msaa4 = hdr_msaa4_supported(&adapter);
        let (scene, camera) = synthetic_shadow_scene();
        let (tex, view) = create_attachment(
            &device,
            w,
            h,
            format,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "shadow_test",
        );
        let render = |r: &mut GpuSceneResources| -> (Vec<u8>, DrawStats) {
            r.update_camera(&queue, &camera);
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            r.encode_draw(&mut enc, &view, scene.clear_color);
            let padded = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(padded * h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            queue.submit(Some(enc.finish()));
            let slice = buf.slice(..);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::Maintain::Wait);
            let data = slice.get_mapped_range();
            let mut px = Vec::with_capacity((w * h * 4) as usize);
            for row in 0..h as usize {
                px.extend_from_slice(&data[row * padded as usize..row * padded as usize + (w * 4) as usize]);
            }
            (px, r.draw_stats())
        };
        let make = |q| GpuSceneResources::new_with_shadows(&device, &queue, &scene, format, w, h, msaa4, &camera, q);

        let (off, off_stats) = render(&mut make(ShadowQuality::Off));
        assert_eq!((off_stats.shadow_cascades, off_stats.shadow_draws), (0, 0));
        let mut toggled = make(ShadowQuality::High);
        let (high, high_stats) = render(&mut toggled);
        assert_eq!(high_stats.shadow_cascades, 4);
        assert!(high_stats.shadow_draws >= 4, "{high_stats:?}");
        assert!(toggled.set_shadow_quality(&device, ShadowQuality::Off));
        let (off_again, _) = render(&mut toggled);
        assert!(off == off_again, "shadows-off image depends on the shadow path");
        let (low, low_stats) = render(&mut make(ShadowQuality::Low));
        assert_eq!(low_stats.shadow_cascades, 2);

        let luma = |p: &[u8]| 0.299 * f32::from(p[0]) + 0.587 * f32::from(p[1]) + 0.114 * f32::from(p[2]);
        for (name, img) in [("high", &high), ("low", &low)] {
            let (mut darker, mut brighter) = (0usize, 0usize);
            for (a, b) in off.as_chunks::<4>().0.iter().zip(img.as_chunks::<4>().0) {
                let d = luma(b) - luma(a);
                if d < -12.0 {
                    darker += 1;
                } else if d > 2.0 {
                    brighter += 1;
                }
            }
            let n = (w * h) as usize;
            assert_eq!(brighter, 0, "{name}: shadows brightened pixels");
            assert!(darker > n / 200 && darker < n / 4, "{name}: {darker} of {n} pixels in shadow");
        }
    }

    #[test]
    fn prop_aabb_frustum_culling_handles_visible_and_behind_camera() {
        let mut cam = OrbitCamera::for_map(512.0, 512.0, 10.0, 1.6);
        cam.target = [256.0, 10.0, 256.0];
        cam.distance = 100.0;
        let planes = extract_frustum_planes(&cam.view_proj_matrix());

        assert!(aabb_in_frustum(&planes, [250.0, 5.0, 250.0], [262.0, 25.0, 262.0]));
        assert!(!aabb_in_frustum(&planes, [250.0, 5.0, 900.0], [262.0, 25.0, 920.0]));
    }

    #[test]
    fn shadow_prop_frustum_culling_handles_visible_and_outside() {
        let shadow_vp = make_shadow_view_proj([256.0, 10.0, 256.0], [0.46, 0.71, 0.53], 100.0);
        let planes = extract_frustum_planes(&shadow_vp);

        // Inside the shadow box centered around camera target (half = 115.0).
        assert!(aabb_in_frustum(&planes, [240.0, 0.0, 240.0], [270.0, 30.0, 270.0]));
        // Far outside the shadow box on the map.
        assert!(!aabb_in_frustum(&planes, [600.0, 0.0, 600.0], [620.0, 30.0, 620.0]));
    }

    #[test]
    fn bloom_mip_sizes_halves_cleanly_to_1x1() {
        assert_eq!(bloom_mip_sizes(1920, 1080, 5), vec![(960, 540), (480, 270), (240, 135), (120, 67), (60, 33)]);
        assert_eq!(bloom_mip_sizes(1280, 800, 5), vec![(640, 400), (320, 200), (160, 100), (80, 50), (40, 25)]);
        assert_eq!(bloom_mip_sizes(4, 2, 5), vec![(2, 1), (1, 1)]);
        assert_eq!(bloom_mip_sizes(1, 1, 5), vec![(1, 1)]);
        assert_eq!(bloom_mip_sizes(0, 0, 5), vec![(1, 1)]);
        assert!(bloom_mip_sizes(1920, 1080, 0).is_empty());
    }

    #[test]
    fn aces_tonemap_curve_is_monotonic_bounded_and_gamma_responsive() {
        assert_eq!(aces_tonemap_scalar(0.0), 0.0);
        assert_eq!(aces_tonemap_scalar(-5.0), 0.0);
        assert_eq!(aces_tonemap_scalar(f32::NAN), 0.0);

        let mut prev = 0.0;
        for &x in &[0.05, 0.18, 0.5, 1.0, 2.0, 5.0] {
            let y = aces_tonemap_scalar(x);
            assert!(y > prev && y <= 1.0, "not strictly increasing at {x}: {prev} -> {y}");
            prev = y;
        }
        for &x in &[20.0, 100.0] {
            let y = aces_tonemap_scalar(x);
            assert!(y >= prev && y <= 1.0, "not bounded/monotonic at {x}: {prev} -> {y}");
            prev = y;
        }
        // Highlight rolloff preserves headroom above 1.0 instead of hard clipping.
        assert!(aces_tonemap_scalar(1.0) < 0.85);
        assert!(aces_tonemap_scalar(5.0) > 0.95);

        // Relative gamma: 1.0 neutral, >1.0 brightens midtones, <1.0 darkens midtones.
        let mid_dark = tonemap_rgb([0.3, 0.3, 0.3], 0.85, 0.8)[0];
        let mid_neut = tonemap_rgb([0.3, 0.3, 0.3], 0.85, 1.0)[0];
        let mid_bright = tonemap_rgb([0.3, 0.3, 0.3], 0.85, 1.4)[0];
        assert!(mid_dark < mid_neut && mid_neut < mid_bright);

        // Exposure from .scmap LightingMultiplier increases monotonically.
        assert!(exposure_from_lighting(1.0) < exposure_from_lighting(1.4));
        assert!(exposure_from_lighting(1.4) < exposure_from_lighting(1.8));
        assert!((exposure_from_lighting(f32::NAN) - exposure_from_lighting(1.4)).abs() < 1e-6);
    }

    #[test]
    fn bloom_strength_and_aa_resolution() {
        assert_eq!(bloom_strength_from_map(0.08, false), 0.0);
        assert_eq!(bloom_strength_from_map(0.0, true), 0.0);
        assert_eq!(bloom_strength_from_map(-0.1, true), 0.0);
        let s = bloom_strength_from_map(0.08, true);
        assert!(s > 0.20 && s < 0.40, "unexpected SCMP_001 bloom strength {s}");
        assert!(bloom_strength_from_map(10.0, true) <= 0.70);

        assert_eq!(resolve_aa_mode(AaMode::Msaa4, true), AaMode::Msaa4);
        assert_eq!(resolve_aa_mode(AaMode::Msaa4, false), AaMode::Fxaa);
        assert_eq!(resolve_aa_mode(AaMode::Fxaa, false), AaMode::Fxaa);
        assert_eq!(resolve_aa_mode(AaMode::Off, false), AaMode::Off);
    }
}
