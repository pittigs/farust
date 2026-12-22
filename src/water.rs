//! Phase 76 — Water II: planar reflections, refraction with depth tint, shoreline foam, naval
//! wakes and the map's `.scmap` water parameters.
//!
//! `water_quality=off` keeps the pre-Phase-76 water (alpha-blended surface, sky cubemap only, the
//! old shader byte for byte); `low` / `high` switch to the path in this module:
//! - **Reflection pass**: the scene mirrored at the water plane (`vp · M`, `M` = reflection about
//!   `y = elevation`) into an HDR target (`low`: half resolution, terrain + units; `high`: full
//!   resolution, terrain + props + units). Its pipelines are the main terrain / instanced shaders
//!   with their uniform read from an extra bind group and a `discard` below the water plane
//!   ([`reflection_variant`]); units go through the Phase 74 culling path as one more view
//!   ([`reflection_cull_view`], near plane replaced by the water plane), GPU indirect or CPU.
//! - **Refraction**: the main pass is split after the opaque geometry; the resolved HDR image is
//!   copied and the water shader samples it with a wave-normal offset. Props and units are drawn
//!   with alpha 0 in that pass (`inst_masked`), so the offset never pulls a hull or a tree into
//!   the water, and hulls below the waterline get a shallow tint.
//! - **Water shader** ([`water2_source`]): FA's `water2.fx` recipe with the map's values — four
//!   wave layers (repeat + movement), depth tint from the water ramp, colour lerp, fresnel, sky
//!   cubemap + planar reflection, sun glint (`SunShininess` / `SunStrength` / `SunColor` /
//!   `SunReflection` / `SunGlow`), wave crests, the Phase 75 cascades (shadows on the water) and
//!   shore foam from a per-texel water depth map and FA's `FoamTest001` texture.
//! - **Wakes** ([`WakeTracker`]): render-only, derived from naval unit motion per sim tick (like
//!   the Phase 61 bank / pitch): a V-shaped ribbon per moving ship whose edges are the Kelvin
//!   arms and whose young centre is the propeller wash, fading over [`WAKE_LIFE_TICKS`].

use crate::dds_decode::RgbaImage;
use crate::gpu_cull::CullView;
use crate::scene::{GpuVertex, WaterExtData};
use crate::settings::WaterQuality;
use bytemuck::{Pod, Zeroable};
use std::collections::{BTreeMap, VecDeque};

/// Reflection pass layout of a water quality.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WaterConfig {
    /// Reflection target size relative to the frame.
    pub reflection_scale: f32,
    /// Props (trees, rocks) in the reflection.
    pub reflect_props: bool,
}

impl WaterConfig {
    pub(crate) fn for_quality(q: WaterQuality) -> Option<Self> {
        match q {
            WaterQuality::Off => None,
            WaterQuality::Low => Some(Self { reflection_scale: 0.5, reflect_props: false }),
            WaterQuality::High => Some(Self { reflection_scale: 1.0, reflect_props: true }),
        }
    }

    pub(crate) fn reflection_size(&self, width: u32, height: u32) -> (u32, u32) {
        let s = |v: u32| ((v as f32 * self.reflection_scale).round() as u32).max(1);
        (s(width), s(height))
    }
}

/// Column-major (`m[col][row]`) reflection about the plane `y = h`.
pub(crate) fn mirror_matrix(h: f32) -> [[f32; 4]; 4] {
    [[1.0, 0.0, 0.0, 0.0], [0.0, -1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 2.0 * h, 0.0, 1.0]]
}

fn mul_m4(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for (c, col) in out.iter_mut().enumerate() {
        for (r, v) in col.iter_mut().enumerate() {
            *v = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

/// View-projection of the mirrored camera: renders every point where the main camera sees its
/// reflection in the water plane `y = h` (same screen position, opposite winding).
pub(crate) fn reflection_view_proj(view_proj: &[[f32; 4]; 4], h: f32) -> [[f32; 4]; 4] {
    mul_m4(view_proj, &mirror_matrix(h))
}

/// Cull view of the reflection: the mirrored frustum with its near plane replaced by the water
/// plane (only what lies above the water is reflected). LOD stays on the camera eye.
pub(crate) fn reflection_cull_view(view_proj: &[[f32; 4]; 4], eye: [f32; 3], h: f32) -> CullView {
    let mut v = CullView::new(&reflection_view_proj(view_proj, h), eye);
    v.planes[4] = [0.0, 1.0, 0.0, -h];
    v
}

/// Phase 76: the reflection-pass variant of a scene shader (terrain or instanced, either shadow
/// mode). The uniform at `@group(0) @binding(0)` stays bound but unused; `u` is read from
/// `@group(group)` (the mirrored camera), and fragments below the water plane are discarded.
pub(crate) fn reflection_variant(src: &str, group: u32) -> String {
    let decl = "@group(0) @binding(0) var<uniform> u: Uniforms;";
    assert_eq!(src.matches(decl).count(), 1, "reflection variant: uniform declaration must occur once");
    let s = src.replacen(
        decl,
        &format!("@group(0) @binding(0) var<uniform> u_main: Uniforms;\n@group({group}) @binding(0) var<uniform> u: Uniforms;"),
        1,
    );
    let f = s.find("fn fs_main(").expect("reflection variant: fs_main");
    let body = f + s[f..].find("{\n").expect("reflection variant: fs_main body") + 2;
    format!("{}    if (in.world_pos.y < u.sun_color.w - 0.02) {{\n        discard;\n    }}\n{}", &s[..body], &s[body..])
}

/// Water shader uniform (`@group(0) @binding(1)` of [`water2_source`]).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable, PartialEq)]
pub(crate) struct Water2Params {
    /// rgb = `SurfaceColor`, w = `RefractionScale`.
    pub surface: [f32; 4],
    /// `ColorLerp` min / max, `FresnelBias`, `FresnelPower`.
    pub lerp_fresnel: [f32; 4],
    /// `UnitReflection`, `SkyReflection`, `SunReflection`, `SunGlow`.
    pub refl: [f32; 4],
    /// Normalised water `SunDirection` (FA: from the sun towards the ground), w = `SunShininess`.
    pub sun: [f32; 4],
    /// `SunColor`, w = `SunStrength`.
    pub sun_color: [f32; 4],
    pub repeats: [f32; 4],
    pub move01: [f32; 4],
    pub move23: [f32; 4],
    /// Elevation, abyss elevation, 0, 0.
    pub levels: [f32; 4],
    /// World xz → depth map uv: scale x, scale z, offset x, offset z.
    pub depth_uv: [f32; 4],
    /// 1 / width, 1 / height, 0, shadows on (1 / 0).
    pub screen: [f32; 4],
}

impl Water2Params {
    pub(crate) fn new(ext: &WaterExtData) -> Self {
        let p = &ext.params;
        let len = (p.sun_direction[0].powi(2) + p.sun_direction[1].powi(2) + p.sun_direction[2].powi(2)).sqrt();
        let sd = if len > 1e-4 {
            [p.sun_direction[0] / len, p.sun_direction[1] / len, p.sun_direction[2] / len]
        } else {
            [0.0995, -0.9626, 0.2518]
        };
        let (nx, nz) = (ext.depth_size.0.max(1) as f32, ext.depth_size.1.max(1) as f32);
        let step = [ext.depth_step[0].max(1e-6), ext.depth_step[1].max(1e-6)];
        Self {
            surface: [p.surface_color[0], p.surface_color[1], p.surface_color[2], p.refraction_scale],
            lerp_fresnel: [p.color_lerp[0], p.color_lerp[1], p.fresnel_bias, p.fresnel_power.max(0.1)],
            refl: [p.unit_reflection, p.sky_reflection, p.sun_reflection, p.sun_glow],
            sun: [sd[0], sd[1], sd[2], p.sun_shininess.max(1.0)],
            sun_color: [p.sun_color[0], p.sun_color[1], p.sun_color[2], p.sun_strength],
            repeats: p.normal_repeats,
            move01: [p.wave_movements[0][0], p.wave_movements[0][1], p.wave_movements[1][0], p.wave_movements[1][1]],
            move23: [p.wave_movements[2][0], p.wave_movements[2][1], p.wave_movements[3][0], p.wave_movements[3][1]],
            levels: [ext.elevation, ext.elevation_abyss.min(ext.elevation - 1.0), 0.0, 0.0],
            depth_uv: [1.0 / (step[0] * nx), 1.0 / (step[1] * nz), 0.5 / nx, 0.5 / nz],
            screen: [1.0, 1.0, 0.0, 0.0],
        }
    }
}

/// Phase 76 water shader: [`WATER2_WGSL`] with the Phase 75 receiver code ([`crate::shadows::CSM_WGSL`],
/// `@group(1)`) spliced in.
pub(crate) fn water2_source() -> String {
    WATER2_WGSL.replacen("//CSM//\n", crate::shadows::CSM_WGSL, 1)
}

const WATER2_WGSL: &str = r#"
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
};

struct Water2 {
    surface: vec4<f32>,
    lerp_fresnel: vec4<f32>,
    refl: vec4<f32>,
    sun: vec4<f32>,
    sun_color: vec4<f32>,
    repeats: vec4<f32>,
    move01: vec4<f32>,
    move23: vec4<f32>,
    levels: vec4<f32>,
    depth_uv: vec4<f32>,
    screen: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var<uniform> w2: Water2;
@group(0) @binding(2) var t_waves: texture_2d_array<f32>;
@group(0) @binding(3) var t_ramp: texture_2d<f32>;
@group(0) @binding(4) var s_repeat: sampler;
@group(0) @binding(5) var s_clamp: sampler;
@group(0) @binding(6) var t_depth: texture_2d<f32>;
@group(0) @binding(7) var t_foam: texture_2d<f32>;
@group(0) @binding(8) var t_cube: texture_cube<f32>;
@group(0) @binding(9) var t_refl: texture_2d<f32>;
@group(0) @binding(10) var t_refr: texture_2d<f32>;

//CSM//

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    return out;
}

// FA's FoamTest001 at two scales and drift directions (0..1).
fn foam_pattern(xz: vec2<f32>, t: f32) -> f32 {
    let a = textureSample(t_foam, s_repeat, xz * 0.045 + vec2<f32>(t * 0.011, t * 0.006)).g;
    let b = textureSample(t_foam, s_repeat, xz * 0.083 - vec2<f32>(t * 0.007, -t * 0.012)).g;
    return a * 0.6 + b * 0.4;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = u.eye_pos.w;
    let xz = in.world_pos.xz;

    // Four wave layers (`WaveNormalRepeats`, `WaveNormalMovement`), summed as in FA's water2.fx.
    let l0 = textureSample(t_waves, s_repeat, xz * w2.repeats.x + w2.move01.xy * t, 0);
    let l1 = textureSample(t_waves, s_repeat, xz * w2.repeats.y + w2.move01.zw * t, 1);
    let l2 = textureSample(t_waves, s_repeat, xz * w2.repeats.z + w2.move23.xy * t, 2);
    let l3 = textureSample(t_waves, s_repeat, xz * w2.repeats.w + w2.move23.zw * t, 3);
    let sum = l0 + l1 + l2 + l3;
    let nt = sum.xyz * 2.0 - vec3<f32>(4.0);
    let to_eye = u.eye_pos.xyz - in.world_pos;
    let dist = length(to_eye);
    let v = to_eye / max(dist, 1e-3);
    // Far water flattens (the layers alias long before their mips run out).
    let n = normalize(mix(vec3<f32>(nt.x, nt.z, nt.y), vec3<f32>(0.0, 4.0, 0.0), clamp(dist / 2600.0, 0.0, 0.85)));

    let duv = xz * w2.depth_uv.xy + w2.depth_uv.zw;
    let depth = textureSampleLevel(t_depth, s_clamp, duv, 0.0).r;
    // Ground that stands above the water has no water on it. The depth buffer cannot tell a
    // flat beach a few centimetres above the plane from the plane itself when the whole map is
    // in view (its resolution there is tens of centimetres), and the water then cut through
    // the sand in white horizontal bars.
    if (depth < -0.04) {
        discard;
    }
    let wet = max(depth, 0.0);
    // Distance to the shoreline from the depth gradient (2 m central differences): the foam
    // band keeps its width on cliffs and on flats alike.
    // Pixel footprint on the water in metres (a pixel covers ~1 m up close, ~5 m zoomed far
    // out): the shore terms below are band-limited by it, because the 4.5 m surge period, the
    // 0.8 m contact line and the texel-sized depth gradient alias into white speckle once a
    // pixel spans several of them. `far` is 0 up close and 1 once a pixel exceeds ~3.4 m.
    let fw = max(length(dpdx(xz)), length(dpdy(xz)));
    let far = smoothstep(1.6, 3.4, fw);
    let de = w2.depth_uv.xy * max(2.0, fw);
    let dxp = textureSampleLevel(t_depth, s_clamp, duv + vec2<f32>(de.x, 0.0), 0.0).r;
    let dxm = textureSampleLevel(t_depth, s_clamp, duv - vec2<f32>(de.x, 0.0), 0.0).r;
    let dzp = textureSampleLevel(t_depth, s_clamp, duv + vec2<f32>(0.0, de.y), 0.0).r;
    let dzm = textureSampleLevel(t_depth, s_clamp, duv - vec2<f32>(0.0, de.y), 0.0).r;
    let gx = dxp - dxm;
    let gz = dzp - dzm;
    let slope = length(vec2<f32>(gx, gz)) * 0.25;
    // Far out the single centre texel is one sample of a pixel-sized patch: use the mean of the
    // taps (already fetched, one footprint apart) so the shoreline distance does not pop per pixel.
    let wet_f = max(0.2 * (depth + dxp + dxm + dzp + dzm), 0.0);
    let shore_dist = mix(wet, wet_f, far) / max(slope, 0.03);
    let span = max(w2.levels.x - w2.levels.y, 4.0);
    let screen_uv = in.clip_pos.xy * w2.screen.xy;

    // Refraction: the opaque scene behind the surface, offset by the waves (less at the shore).
    // Props / units carry alpha 0 in that copy: never pull them in, tint them as shallow.
    let r_off = n.xz * (w2.surface.w * 9.0 / max(dist, 20.0)) * clamp(wet * 0.6, 0.0, 1.0);
    let refr0 = textureSampleLevel(t_refr, s_clamp, screen_uv, 0.0);
    let refr1 = textureSampleLevel(t_refr, s_clamp, screen_uv + r_off, 0.0);
    let refr = select(refr0, refr1, refr1.a > 0.5);
    let object = 1.0 - refr0.a;
    let tint_depth = mix(wet, min(wet, 1.0), object);
    let ramp = textureSampleLevel(t_ramp, s_clamp, vec2<f32>(clamp(tint_depth / span, 0.0, 1.0), 0.5), 0.0);

    // Shadows on the water (Phase 75 cascades): the sun-lit part of the water body and the glint.
    var shadow = 1.0;
    if (w2.screen.w > 0.5) {
        shadow = sample_shadow_csm(in.world_pos, vec3<f32>(0.0, 1.0, 0.0));
    }
    let l = normalize(u.sun_dir.xyz);
    let light = u.ambient_color.rgb * 0.55 + vec3<f32>(0.14, 0.16, 0.19)
        + u.sun_color.rgb * (u.sun_dir.w * 0.5) * max(l.y, 0.0) * mix(0.35, 1.0, shadow);

    // Depth tint (FA's water ramp: rgb colour, alpha opacity by depth), then the colour lerp.
    var col = mix(refr.rgb, ramp.rgb * light * 0.6, ramp.a);
    let lerp_amt = min(max(tint_depth / span, w2.lerp_fresnel.x), w2.lerp_fresnel.y);
    col = mix(col, w2.surface.rgb * light * 0.45, clamp(lerp_amt, 0.0, 1.0));

    // Reflection: sky cubemap, with the planar reflection (terrain / props / units) over it.
    let rv = reflect(-v, n);
    // A blurred mip: the cubemap's cloud detail under rough wave normals reads as noise.
    let sky = textureSampleLevel(t_cube, s_repeat, rv, 3.5).rgb;
    let rr = textureSampleLevel(t_refl, s_clamp, screen_uv + n.xz * 0.02, 0.0);
    let reflected = mix(sky, rr.rgb, clamp(rr.a * (w2.refl.x + 0.35), 0.0, 1.0));
    let ndotv = clamp(dot(n, v), 0.0, 1.0);
    let fresnel = clamp(w2.lerp_fresnel.z + (1.0 - w2.lerp_fresnel.z) * pow(1.0 - ndotv, w2.lerp_fresnel.w), 0.0, 1.0);
    let refl_amt = clamp(w2.refl.y * fresnel, 0.0, 1.0) * clamp(wet * 10.0, 0.0, 1.0);
    col = mix(col, reflected * mix(0.8, 1.0, shadow), refl_amt);

    // Sun glint (sharp) + glow (wide), dimmed in shadow.
    let sdot = clamp(dot(-rv, w2.sun.xyz), 0.0, 1.0);
    let glint = pow(sdot, w2.sun.w * 2.0) * w2.sun_color.w + pow(sdot, w2.sun.w) * w2.refl.w;
    col += w2.sun_color.rgb * glint * w2.refl.z * fresnel * shadow * 0.4;

    // Wave crests (FA: the layers' summed alpha over 1) out on open water.
    let crest = clamp(sum.a - 1.0, 0.0, 1.0) * clamp(wet / 3.0, 0.0, 1.0);
    let foam_col = vec3<f32>(0.86, 0.90, 0.94) * light;
    col = mix(col, foam_col, crest * 0.18);

    // Shore foam: surf lines running in towards the shore through a broken band, and a thin
    // ragged contact line where the water meets the ground.
    let fp = foam_pattern(xz, t);
    let zone = 1.0 - smoothstep(0.0, 6.0, shore_dist);
    let surge = 0.5 + 0.5 * sin(shore_dist * 1.4 + t * 1.3 + fp * 3.0);
    let band_near = zone * smoothstep(0.66, 0.92, fp * 0.65 + surge * 0.45);
    let contact_near = (1.0 - smoothstep(0.0, 0.8, shore_dist)) * smoothstep(0.4, 0.65, fp);
    // Far out (`far` -> 1) the noise-driven break-up is replaced by its mean coverage and the
    // 0.8 m contact line by a pixel-wide one of the same energy: a smooth surf line, no speckle.
    let contact_w = max(0.8, fw);
    let band_far = zone * 0.04;
    let contact_far = (1.0 - smoothstep(0.0, contact_w, shore_dist)) * 0.15 * (0.8 / contact_w);
    let band = mix(band_near, band_far, far);
    let contact = mix(contact_near * 0.8, contact_far, far);
    let foam = clamp(band * 0.6 + contact, 0.0, 1.0) * (1.0 - object);
    col = mix(col, foam_col, foam);

    let fog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
    let fog_end = max(u.fog_params.y + 800.0, fog_start + 1800.0);
    let fog_t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 0.35);
    col = mix(col, u.fog_color.rgb, fog_t);
    return vec4<f32>(col, 1.0);
}
"#;

/// Wake ribbon shader: `uv.x` across the ribbon (`-1..1`, Kelvin arms at the edges), `uv.y`
/// metres along it, `color` = (age 0..1, strength, 0, 0). Alpha-blended over the water.
pub(crate) const WAKE_WGSL: &str = r#"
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
@group(0) @binding(1) var t_foam: texture_2d<f32>;
@group(0) @binding(2) var s_repeat: sampler;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(in.position, 1.0);
    out.world_pos = in.position;
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let t = u.eye_pos.w;
    let age = clamp(in.color.x, 0.0, 1.0);
    let ax = abs(in.uv.x);
    let fade = pow(1.0 - age, 1.4) * in.color.y;
    // Kelvin arms at the ribbon edges, propeller wash in the young centre.
    let arms = smoothstep(0.68, 0.9, ax) * (1.0 - smoothstep(0.9, 1.0, ax));
    let wash = (1.0 - smoothstep(0.0, 0.35, ax)) * (1.0 - smoothstep(0.0, 0.45, age));
    let f0 = textureSample(t_foam, s_repeat, in.world_pos.xz * 0.09 + vec2<f32>(t * 0.010, -t * 0.008)).g;
    let f1 = textureSample(t_foam, s_repeat, vec2<f32>(in.uv.x * 0.35, in.uv.y * 0.045)).g;
    let pattern = smoothstep(0.30, 0.72, f0 * 0.55 + f1 * 0.45);
    let a = clamp((arms * 0.8 + wash * 1.2) * pattern * fade, 0.0, 0.9);

    let l = normalize(u.sun_dir.xyz);
    let light = u.ambient_color.rgb * 0.55 + vec3<f32>(0.14, 0.16, 0.19) + u.sun_color.rgb * (u.sun_dir.w * 0.5) * max(l.y, 0.0);
    var col = vec3<f32>(0.88, 0.92, 0.95) * light;
    let dist = length(u.eye_pos.xyz - in.world_pos);
    let fog_start = max(u.fog_params.x, max(u.eye_pos.y, 40.0) * 1.35 + 280.0);
    let fog_end = max(u.fog_params.y + 800.0, fog_start + 1800.0);
    let fog_t = clamp((dist - fog_start) / (fog_end - fog_start), 0.0, 0.35);
    col = mix(col, u.fog_color.rgb, fog_t);
    return vec4<f32>(col, a);
}
"#;

// ---------------------------------------------------------------------------------------------
// Wakes (render-only, from naval unit motion)
// ---------------------------------------------------------------------------------------------

/// How long a wake point lives (sim ticks, 10 Hz).
pub(crate) const WAKE_LIFE_TICKS: u64 = 45;
/// Ships slower than this (world units / s) leave no new wake.
const WAKE_MIN_SPEED: f32 = 0.35;
/// How fast the arms spread per unit of distance sailed (the Kelvin half-angle is 19.47°,
/// tan = 0.354; FA's wakes read narrower at RTS zoom, so this is about two thirds of it).
const KELVIN_TAN: f32 = 0.22;

#[derive(Debug, Clone, Copy, PartialEq)]
struct WakePoint {
    /// Bow position when the point was laid down.
    x: f32,
    z: f32,
    born: u64,
    speed: f32,
    radius: f32,
}

#[derive(Debug, Clone, Default)]
struct Trail {
    pts: VecDeque<WakePoint>,
    /// Last observed position (`None` before the first observation).
    last: Option<(f32, f32, u64)>,
}

/// Per-ship wake trails, sampled once per sim tick from unit positions (no sim state).
#[derive(Debug, Clone, Default)]
pub(crate) struct WakeTracker {
    trails: BTreeMap<crate::skirmish::UnitId, Trail>,
    last_tick: u64,
    observed: bool,
    /// Bumped whenever [`Self::geometry`] would change.
    pub revision: u64,
    /// Bit pattern of the sub-tick `alpha` last uploaded via [`Self::geometry_at`].
    pub last_alpha_bits: u32,
}

impl WakeTracker {
    /// Catches up with `w` (no-op while the tick stands still; a backward jump clears).
    /// `viewer`: the fog-of-war army (wakes only for ships it sees), `None` = everything.
    pub(crate) fn observe(&mut self, w: &crate::skirmish::Skirmish, viewer: Option<crate::skirmish::ArmyId>) {
        let tick = w.tick();
        if self.observed && tick == self.last_tick {
            return;
        }
        if tick < self.last_tick {
            let rev = self.revision + 1;
            *self = Self { revision: rev, ..Self::default() };
        }
        self.observed = true;
        self.last_tick = tick;
        let s = crate::sim::SCALE as f32;
        let mut seen = std::collections::BTreeSet::new();
        for u in w.units() {
            if u.domain != crate::flowfield::NavDomain::Naval || u.carried_by.is_some() || u.altitude < 0 {
                continue;
            }
            // Phase 194: submerged submarines leave no surface wake ribbon (checked only
            // for naval units, so land crowds never pay the catalog lookup).
            if w.catalog().get(&u.type_id).is_some_and(|ty| ty.ext.categories.iter().any(|c| c == "SUBMERSIBLE")) {
                continue;
            }
            let visible = viewer.is_none_or(|a| w.intel_visibility(a, u) == crate::skirmish::IntelVisibility::Visible);
            seen.insert(u.id);
            let (x, z) = (u.pos.x as f32 / s, u.pos.y as f32 / s);
            let radius = (u.radius as f32 / s).max(0.6);
            let tr = self.trails.entry(u.id).or_default();
            if let Some((lx, lz, lt)) = tr.last
                && tick > lt
            {
                let (dx, dz) = (x - lx, z - lz);
                let d = (dx * dx + dz * dz).sqrt();
                let speed = d * crate::sim::TICK_HZ as f32 / (tick - lt) as f32;
                if visible && speed >= WAKE_MIN_SPEED && d > 1e-4 {
                    let bow = 0.85 * radius / d;
                    if tr.pts.is_empty() {
                        // Start the ribbon at the previous bow so the first segment has length.
                        tr.pts.push_back(WakePoint { x: lx + dx * bow, z: lz + dz * bow, born: lt, speed, radius });
                    }
                    tr.pts.push_back(WakePoint { x: x + dx * bow, z: z + dz * bow, born: tick, speed, radius });
                }
            }
            tr.last = Some((x, z, tick));
        }
        for (id, tr) in &mut self.trails {
            while tr.pts.front().is_some_and(|p| tick.saturating_sub(p.born) >= WAKE_LIFE_TICKS) {
                tr.pts.pop_front();
            }
            if !seen.contains(id) {
                tr.last = None;
            }
        }
        self.trails.retain(|id, tr| !tr.pts.is_empty() || seen.contains(id));
        self.revision += 1;
    }

    /// Number of live wake points (tests / stats).
    #[allow(dead_code)]
    pub(crate) fn points(&self) -> usize {
        self.trails.values().map(|t| t.pts.len()).sum()
    }

    /// True when no ship has a drawable wake ribbon yet (avoids per-frame rebuilds on land maps).
    pub(crate) fn is_empty(&self) -> bool {
        self.trails.values().all(|t| t.pts.len() < 2)
    }

    /// Ribbon mesh of every trail at water height `water_y` (see [`WAKE_WGSL`]).
    #[allow(dead_code)]
    pub(crate) fn geometry(&self, water_y: f32) -> (Vec<GpuVertex>, Vec<u32>) {
        self.geometry_at(water_y, 1.0)
    }

    /// Ribbon mesh of every trail at water height `water_y` and sub-tick blend factor `alpha`
    /// (`0.0..=1.0`), interpolating the leading bow sample and trail age smoothly between ticks.
    pub(crate) fn geometry_at(&self, water_y: f32, alpha: f32) -> (Vec<GpuVertex>, Vec<u32>) {
        let alpha = alpha.clamp(0.0, 1.0);
        let mut v = Vec::new();
        let mut idx = Vec::new();
        let y = water_y + 0.05;
        for tr in self.trails.values() {
            let n = tr.pts.len();
            if n < 2 {
                continue;
            }
            let base = v.len() as u32;
            // Newest (bow) first, so `along` counts metres behind the ship.
            let pts: Vec<&WakePoint> = tr.pts.iter().rev().collect();
            let active_bow = pts[0].born == self.last_tick && pts[1].born + 1 == self.last_tick && alpha < 1.0;
            let raw: Vec<(f32, f32)> = (0..n)
                .map(|i| {
                    if i == 0 && active_bow {
                        (crate::interp::lerp(pts[1].x, pts[0].x, alpha), crate::interp::lerp(pts[1].z, pts[0].z, alpha))
                    } else {
                        (pts[i].x, pts[i].z)
                    }
                })
                .collect();
            // Centreline smoothed over ±2 samples (ships jitter tick to tick when they bunch up;
            // the raw polyline would fold the widened ribbon); the bow stays exact.
            let sm: Vec<(f32, f32)> = (0..n)
                .map(|i| {
                    let k = i.min(2).min(n - 1 - i);
                    let (lo, hi) = (i - k, i + k);
                    let c = (hi - lo + 1) as f32;
                    let sx: f32 = raw[lo..=hi].iter().map(|p| p.0).sum();
                    let sz: f32 = raw[lo..=hi].iter().map(|p| p.1).sum();
                    (sx / c, sz / c)
                })
                .collect();
            let mut along = 0.0f32;
            for i in 0..n {
                let p = pts[i];
                let (x, z) = sm[i];
                let (a, b) = (sm[i.saturating_sub(1)], sm[(i + 1).min(n - 1)]);
                let (mut dx, mut dz) = (a.0 - b.0, a.1 - b.1);
                let mut dl = (dx * dx + dz * dz).sqrt();
                if dl < 1e-4 && i == 0 {
                    dx = pts[0].x - pts[1].x;
                    dz = pts[0].z - pts[1].z;
                    dl = (dx * dx + dz * dz).sqrt();
                }
                let dl = dl.max(1e-4);
                let (px, pz) = (dz / dl, -dx / dl);
                if i > 0 {
                    along += ((x - sm[i - 1].0).powi(2) + (z - sm[i - 1].1).powi(2)).sqrt();
                }
                let age_ticks = (self.last_tick.saturating_sub(p.born) as f32 - (1.0 - alpha)).max(0.0);
                let age_s = age_ticks / crate::sim::TICK_HZ as f32;
                let age = (age_ticks / WAKE_LIFE_TICKS as f32).min(1.0);
                let hw = (p.radius * 0.4 + age_s * p.speed * KELVIN_TAN).min(p.radius * 4.0);
                // Bend of the smoothed course: never wider than the local turning radius
                // (segment length / turn angle), and faded where it turns sharply.
                let (bend, seg) = {
                    let (ax, az) = (a.0 - x, a.1 - z);
                    let (bx, bz) = (x - b.0, z - b.1);
                    let la = (ax * ax + az * az).sqrt();
                    let lb = (bx * bx + bz * bz).sqrt();
                    let cos = if la > 1e-4 && lb > 1e-4 { (ax * bx + az * bz) / (la * lb) } else { 1.0 };
                    (cos, 0.5 * (la + lb))
                };
                let straight = ((bend - 0.75) / 0.2).clamp(0.0, 1.0);
                let turn = bend.clamp(-1.0, 1.0).acos();
                let curve_r = if turn > 1e-3 { seg / turn } else { f32::MAX };
                let hw = hw.min((curve_r * 0.8).max(p.radius * 0.4));
                let strength = (p.speed / 3.0).clamp(0.35, 1.0) * straight * if i == 0 { 0.0 } else { 1.0 };
                let color = [age, strength, 0.0, 0.0];
                for side in [-1.0f32, 1.0] {
                    v.push(GpuVertex {
                        position: [x + px * hw * side, y, z + pz * hw * side],
                        normal: [0.0, 1.0, 0.0],
                        uv: [side, along],
                        color,
                    });
                }
            }
            for i in 0..n as u32 - 1 {
                let (a, b) = (base + 2 * i, base + 2 * i + 2);
                idx.extend_from_slice(&[a, a + 1, b, b, a + 1, b + 1]);
            }
        }
        (v, idx)
    }
}

// ---------------------------------------------------------------------------------------------
// Texture helpers
// ---------------------------------------------------------------------------------------------

/// `f32` → IEEE half (round to nearest even), for the `R16Float` depth map.
pub(crate) fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let a = v.abs();
    if a.is_nan() {
        return sign | 0x7e00;
    }
    if a >= 65520.0 {
        return sign | 0x7c00;
    }
    if a < 6.103_515_6e-5 {
        // Subnormal (or zero): units of 2^-24.
        return sign | (a / 5.960_464_5e-8).round_ties_even() as u16;
    }
    let ab = a.to_bits();
    let exp = ((ab >> 23) as i32) - 127 + 15;
    let mant = ab & 0x7f_ffff;
    let mut h = ((exp as u32) << 10) | (mant >> 13);
    let rest = mant & 0x1fff;
    if rest > 0x1000 || (rest == 0x1000 && (h & 1) == 1) {
        h += 1;
    }
    sign | h as u16
}

/// Box-filtered mip chain of an RGBA8 image (level 0 first).
pub(crate) fn mip_chain(img: &RgbaImage) -> Vec<RgbaImage> {
    let mut out = vec![img.clone()];
    while let Some(last) = out.last() {
        if last.width <= 1 && last.height <= 1 {
            break;
        }
        let (w, h) = ((last.width / 2).max(1), (last.height / 2).max(1));
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                for c in 0..4 {
                    let mut s = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (2 * x + dx).min(last.width - 1);
                        let sy = (2 * y + dy).min(last.height - 1);
                        s += u32::from(last.pixels[((sy * last.width + sx) * 4 + c) as usize]);
                    }
                    px.push(((s + 2) / 4) as u8);
                }
            }
        }
        out.push(RgbaImage { width: w, height: h, pixels: px });
    }
    out
}

/// Uploads equally sized RGBA8 `layers` with full mip chains (`D2Array` view for several
/// layers unless `cube`).
pub(crate) fn upload_layers_mipped(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layers: &[RgbaImage],
    format: wgpu::TextureFormat,
    dim: wgpu::TextureViewDimension,
    label: &str,
) -> wgpu::TextureView {
    let chains: Vec<Vec<RgbaImage>> = layers.iter().map(mip_chain).collect();
    let (w, h) = (layers[0].width.max(1), layers[0].height.max(1));
    let mips = chains[0].len() as u32;
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: layers.len() as u32 },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (z, chain) in chains.iter().enumerate() {
        for (m, img) in chain.iter().enumerate().take(mips as usize) {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: m as u32,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: z as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                &img.pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * img.width),
                    rows_per_image: Some(img.height),
                },
                wgpu::Extent3d { width: img.width, height: img.height, depth_or_array_layers: 1 },
            );
        }
    }
    tex.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(dim),
        array_layer_count: Some(layers.len() as u32),
        ..Default::default()
    })
}

fn upload_depth_map(device: &wgpu::Device, queue: &wgpu::Queue, ext: &WaterExtData) -> wgpu::TextureView {
    let (w, h) = (ext.depth_size.0.max(1), ext.depth_size.1.max(1));
    let mut data: Vec<u16> = ext.depth.iter().map(|&d| f32_to_f16(d.clamp(-1000.0, 1000.0))).collect();
    data.resize((w * h) as usize, f32_to_f16(-10.0));
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("water_depth_map"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R16Float,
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
        bytemuck::cast_slice(&data),
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(2 * w), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

/// World XZ bounds of the wet part of the map (`None` = no water below the surface).
pub(crate) fn wet_bounds(ext: &WaterExtData) -> Option<([f32; 3], [f32; 3])> {
    let (nx, nz) = ext.depth_size;
    let (mut x0, mut z0, mut x1, mut z1) = (u32::MAX, u32::MAX, 0u32, 0u32);
    for z in 0..nz {
        for x in 0..nx {
            if ext.depth.get((z * nx + x) as usize).is_some_and(|&d| d > 0.0) {
                (x0, z0, x1, z1) = (x0.min(x), z0.min(z), x1.max(x), z1.max(z));
            }
        }
    }
    (x0 <= x1).then(|| {
        let (sx, sz) = (ext.depth_step[0], ext.depth_step[1]);
        (
            [x0.saturating_sub(1) as f32 * sx, ext.elevation - 0.5, z0.saturating_sub(1) as f32 * sz],
            [(x1 + 1) as f32 * sx, ext.elevation + 0.5, (z1 + 1) as f32 * sz],
        )
    })
}

// ---------------------------------------------------------------------------------------------
// GPU resources
// ---------------------------------------------------------------------------------------------

/// What [`WaterGpu`] needs from the scene renderer to build / rebuild its pipelines.
pub(crate) struct WaterBuildCtx<'a> {
    pub device: &'a wgpu::Device,
    pub sample_count: u32,
    pub terrain_bgl: &'a wgpu::BindGroupLayout,
    pub shadow_bgl: &'a wgpu::BindGroupLayout,
    pub mat_bgl: &'a wgpu::BindGroupLayout,
    pub bone_bgl: &'a wgpu::BindGroupLayout,
    pub inst_pl: &'a wgpu::PipelineLayout,
    /// Current terrain / instanced shader sources (shadow mode dependent).
    pub terrain_src: &'a str,
    pub inst_src: &'a str,
    /// Current main-pass instanced shader module (for the alpha-masked pipeline).
    pub inst_shader: &'a wgpu::ShaderModule,
}

/// Pipelines that depend on the MSAA sample count or the shadow mode.
pub(crate) struct WaterPipelines {
    pub terrain_refl: wgpu::RenderPipeline,
    pub inst_refl: wgpu::RenderPipeline,
    /// Main pass props / units writing alpha 0 (refraction mask).
    pub inst_masked: wgpu::RenderPipeline,
    pub water: wgpu::RenderPipeline,
    pub wake: wgpu::RenderPipeline,
    /// Phase 153: shoreline wave sprites ([`crate::shore_waves`]).
    pub shore: wgpu::RenderPipeline,
}

/// Phase 153: the map's wave generators and their texture bind group.
pub(crate) struct ShoreGpu {
    pub waves: crate::shore_waves::ShoreWaves,
    pub bg: wgpu::BindGroup,
}

/// Size-dependent targets: reflection colour + depth, refraction copy, water bind group.
pub(crate) struct WaterTargets {
    pub size: (u32, u32),
    pub refl_view: wgpu::TextureView,
    pub refl_depth: wgpu::TextureView,
    pub refr_tex: wgpu::Texture,
    pub water_bg: wgpu::BindGroup,
}

pub(crate) struct WaterGpu {
    pub cfg: WaterConfig,
    pub params: Water2Params,
    params_buf: wgpu::Buffer,
    /// Mirrored-camera [`crate::viewer`] uniforms (same layout as the main uniform).
    pub refl_uniform_buf: wgpu::Buffer,
    pub refl_bg: wgpu::BindGroup,
    refl_bgl: wgpu::BindGroupLayout,
    water_bgl: wgpu::BindGroupLayout,
    pub wake_bg: wgpu::BindGroup,
    wake_bgl: wgpu::BindGroupLayout,
    shore_bgl: wgpu::BindGroupLayout,
    /// Phase 153: `None` when the map has no (drawable) wave generators.
    pub shore: Option<ShoreGpu>,
    waves_view: wgpu::TextureView,
    ramp_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    foam_view: wgpu::TextureView,
    cube_view: wgpu::TextureView,
    pub pipes: WaterPipelines,
    pub targets: WaterTargets,
    /// World bounds of the wet area (reflection pass only when it is in view).
    pub wet_bounds: Option<([f32; 3], [f32; 3])>,
    pub elevation: f32,
}

fn tex_entry(binding: u32, dim: wgpu::TextureViewDimension, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            multisampled: false,
            view_dimension: dim,
            sample_type: wgpu::TextureSampleType::Float { filterable },
        },
        count: None,
    }
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// Shared samplers / buffers of the scene renderer the water bind groups reference.
pub(crate) struct WaterShared<'a> {
    pub uniform_buf: &'a wgpu::Buffer,
    pub sampler_repeat: &'a wgpu::Sampler,
    pub sampler_clamp: &'a wgpu::Sampler,
}

impl WaterGpu {
    /// `ramp`: the water ramp of the pre-Phase-76 water; `sky`: fallback cubemap faces.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        ctx: &WaterBuildCtx<'_>,
        queue: &wgpu::Queue,
        shared: &WaterShared<'_>,
        cfg: WaterConfig,
        ext: &WaterExtData,
        ramp: &RgbaImage,
        sky: Option<&[RgbaImage; 6]>,
        size: (u32, u32),
    ) -> Self {
        let device = ctx.device;
        use wgpu::util::DeviceExt;
        let params = Water2Params::new(ext);
        let params_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("water2_params"),
            contents: bytemuck::bytes_of(&params),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let refl_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water_refl_uniforms"),
            size: 512,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let refl_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water_refl_bgl"),
            entries: &[uniform_entry(0)],
        });
        let refl_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water_refl_bg"),
            layout: &refl_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: refl_uniform_buf.as_entire_binding() }],
        });
        let d2 = wgpu::TextureViewDimension::D2;
        let water_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water2_bgl"),
            entries: &[
                uniform_entry(0),
                uniform_entry(1),
                tex_entry(2, wgpu::TextureViewDimension::D2Array, true),
                tex_entry(3, d2, true),
                sampler_entry(4),
                sampler_entry(5),
                tex_entry(6, d2, true),
                tex_entry(7, d2, true),
                tex_entry(8, wgpu::TextureViewDimension::Cube, true),
                tex_entry(9, d2, true),
                tex_entry(10, d2, true),
            ],
        });
        let wake_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water_wake_bgl"),
            entries: &[uniform_entry(0), tex_entry(1, d2, true), sampler_entry(2)],
        });
        let d2a = wgpu::TextureViewDimension::D2Array;
        let shore_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water_shore_bgl"),
            entries: &[uniform_entry(0), tex_entry(1, d2a, true), tex_entry(2, d2a, true), sampler_entry(3)],
        });
        let shore = (!ext.shore.is_empty() && !ext.shore_tex.is_empty() && !ext.shore_ramps.is_empty()).then(|| {
            let tex = upload_layers_mipped(
                device,
                queue,
                &ext.shore_tex,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                d2a,
                "shore_tex",
            );
            let ramps = upload_layers_mipped(
                device,
                queue,
                &ext.shore_ramps,
                wgpu::TextureFormat::Rgba8Unorm,
                d2a,
                "shore_ramps",
            );
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("water_shore_bg"),
                layout: &shore_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: shared.uniform_buf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&tex) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&ramps) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(shared.sampler_clamp) },
                ],
            });
            ShoreGpu { waves: ext.shore.clone(), bg }
        });

        let waves_view = upload_layers_mipped(
            device,
            queue,
            &ext.waves,
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureViewDimension::D2Array,
            "water2_waves",
        );
        let ramp_view = upload_layers_mipped(
            device,
            queue,
            std::slice::from_ref(ramp),
            wgpu::TextureFormat::Rgba8UnormSrgb,
            d2,
            "water2_ramp",
        );
        let depth_view = upload_depth_map(device, queue, ext);
        let grey = RgbaImage { width: 4, height: 4, pixels: [128u8, 128, 128, 255].repeat(16) };
        let foam = ext.foam.as_ref().unwrap_or(&grey);
        let foam_view = upload_layers_mipped(
            device,
            queue,
            std::slice::from_ref(foam),
            wgpu::TextureFormat::Rgba8Unorm,
            d2,
            "water2_foam",
        );
        let one = RgbaImage { width: 1, height: 1, pixels: vec![150, 175, 205, 255] };
        let fallback: [RgbaImage; 6] = std::array::from_fn(|_| one.clone());
        let faces = ext.water_cube.as_ref().or(sky).unwrap_or(&fallback);
        let square = faces.iter().all(|f| f.width == faces[0].width && f.height == faces[0].height);
        let faces = if square { faces } else { &fallback };
        let cube_view = upload_layers_mipped(
            device,
            queue,
            faces,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureViewDimension::Cube,
            "water2_cube",
        );
        let wake_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water_wake_bg"),
            layout: &wake_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: shared.uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&foam_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(shared.sampler_repeat) },
            ],
        });
        let pipes = Self::build_pipelines(ctx, &refl_bgl, &water_bgl, &wake_bgl, &shore_bgl);
        let targets = Self::build_targets(
            device,
            shared,
            &cfg,
            size,
            &water_bgl,
            &params_buf,
            [&waves_view, &ramp_view, &depth_view, &foam_view, &cube_view],
        );
        Self {
            cfg,
            params,
            params_buf,
            refl_uniform_buf,
            refl_bg,
            refl_bgl,
            water_bgl,
            wake_bg,
            wake_bgl,
            shore_bgl,
            shore,
            waves_view,
            ramp_view,
            depth_view,
            foam_view,
            cube_view,
            pipes,
            targets,
            wet_bounds: wet_bounds(ext),
            elevation: ext.elevation,
        }
    }

    /// Pipelines for a changed MSAA sample count or shadow mode (assign to [`Self::pipes`]).
    pub(crate) fn build_pipelines_for(ctx: &WaterBuildCtx<'_>, w: &Self) -> WaterPipelines {
        Self::build_pipelines(ctx, &w.refl_bgl, &w.water_bgl, &w.wake_bgl, &w.shore_bgl)
    }

    /// Re-creates the size-dependent targets for a new frame size.
    pub(crate) fn resize(&mut self, device: &wgpu::Device, shared: &WaterShared<'_>, size: (u32, u32)) {
        if self.targets.size == size {
            return;
        }
        self.targets = Self::build_targets(
            device,
            shared,
            &self.cfg,
            size,
            &self.water_bgl,
            &self.params_buf,
            [&self.waves_view, &self.ramp_view, &self.depth_view, &self.foam_view, &self.cube_view],
        );
    }

    /// Writes the per-frame part of the water uniform (frame size, shadows flag).
    pub(crate) fn write_params(&mut self, queue: &wgpu::Queue, shadows: bool) {
        let (w, h) = self.targets.size;
        let screen = [1.0 / w.max(1) as f32, 1.0 / h.max(1) as f32, 0.0, if shadows { 1.0 } else { 0.0 }];
        if self.params.screen != screen {
            self.params.screen = screen;
            queue.write_buffer(&self.params_buf, 0, bytemuck::bytes_of(&self.params));
        }
    }

    fn build_targets(
        device: &wgpu::Device,
        shared: &WaterShared<'_>,
        cfg: &WaterConfig,
        size: (u32, u32),
        water_bgl: &wgpu::BindGroupLayout,
        params_buf: &wgpu::Buffer,
        views: [&wgpu::TextureView; 5],
    ) -> WaterTargets {
        let (w, h) = (size.0.max(1), size.1.max(1));
        let (rw, rh) = cfg.reflection_size(w, h);
        let mk = |label: &str, w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let rt = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let refl = mk("water_reflection", rw, rh, crate::viewer::HDR_FORMAT, rt);
        let refl_depth =
            mk("water_reflection_depth", rw, rh, crate::viewer::DEPTH_FORMAT, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let refr_tex = mk(
            "water_refraction",
            w,
            h,
            crate::viewer::HDR_FORMAT,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let refl_view = refl.create_view(&wgpu::TextureViewDescriptor::default());
        let refr_view = refr_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let [waves, ramp, depth, foam, cube] = views;
        let tv = wgpu::BindingResource::TextureView;
        let water_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water2_bg"),
            layout: water_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: shared.uniform_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: params_buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: tv(waves) },
                wgpu::BindGroupEntry { binding: 3, resource: tv(ramp) },
                wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::Sampler(shared.sampler_repeat) },
                wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::Sampler(shared.sampler_clamp) },
                wgpu::BindGroupEntry { binding: 6, resource: tv(depth) },
                wgpu::BindGroupEntry { binding: 7, resource: tv(foam) },
                wgpu::BindGroupEntry { binding: 8, resource: tv(cube) },
                wgpu::BindGroupEntry { binding: 9, resource: tv(&refl_view) },
                wgpu::BindGroupEntry { binding: 10, resource: tv(&refr_view) },
            ],
        });
        WaterTargets {
            size: (w, h),
            refl_view,
            refl_depth: refl_depth.create_view(&wgpu::TextureViewDescriptor::default()),
            refr_tex,
            water_bg,
        }
    }

    fn build_pipelines(
        ctx: &WaterBuildCtx<'_>,
        refl_bgl: &wgpu::BindGroupLayout,
        water_bgl: &wgpu::BindGroupLayout,
        wake_bgl: &wgpu::BindGroupLayout,
        shore_bgl: &wgpu::BindGroupLayout,
    ) -> WaterPipelines {
        let device = ctx.device;
        let vertex_layout = crate::viewer::gpu_vertex_layout();
        let instance_layout = crate::viewer::gpu_instance_layout();
        let module = |label: &str, src: String| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(src.into()),
            })
        };
        let layout = |label: &str, bgls: &[&wgpu::BindGroupLayout]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: bgls,
                push_constant_ranges: &[],
            })
        };
        let depth = |write: bool| {
            Some(wgpu::DepthStencilState {
                format: crate::viewer::DEPTH_FORMAT,
                depth_write_enabled: write,
                depth_compare: wgpu::CompareFunction::LessEqual,
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            })
        };
        #[allow(clippy::too_many_arguments)]
        let pipeline = |label: &str,
                        layout: &wgpu::PipelineLayout,
                        module: &wgpu::ShaderModule,
                        buffers: &[wgpu::VertexBufferLayout<'_>],
                        blend: wgpu::BlendState,
                        front_face: wgpu::FrontFace,
                        depth_write: bool,
                        samples: u32| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs_main"),
                    buffers,
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some("fs_main"),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: crate::viewer::HDR_FORMAT,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: depth(depth_write),
                multisample: wgpu::MultisampleState { count: samples, mask: !0, alpha_to_coverage_enabled: false },
                multiview: None,
                cache: None,
            })
        };
        let terrain_mod = module("water_refl_terrain", reflection_variant(ctx.terrain_src, 2));
        let inst_mod = module("water_refl_instanced", reflection_variant(ctx.inst_src, 3));
        let water_mod = module("water2_shader", water2_source());
        let wake_mod = module("water_wake_shader", WAKE_WGSL.to_string());
        let terrain_pl = layout("water_refl_terrain_pl", &[ctx.terrain_bgl, ctx.shadow_bgl, refl_bgl]);
        let inst_pl = layout("water_refl_inst_pl", &[ctx.mat_bgl, ctx.shadow_bgl, ctx.bone_bgl, refl_bgl]);
        let water_pl = layout("water2_pl", &[water_bgl, ctx.shadow_bgl]);
        let wake_pl = layout("water_wake_pl", &[wake_bgl]);
        let shore_mod = module("water_shore_shader", crate::shore_waves::SHORE_WAVE_WGSL.to_string());
        let shore_pl = layout("water_shore_pl", &[shore_bgl]);
        let vl = std::slice::from_ref(&vertex_layout);
        let vil = [vertex_layout.clone(), instance_layout];
        // The mirror flips the winding: front faces are clockwise in the reflection.
        let cw = wgpu::FrontFace::Cw;
        let ccw = wgpu::FrontFace::Ccw;
        let replace = wgpu::BlendState::REPLACE;
        // Colour as usual, alpha forced to 0: marks props / units in the refraction copy.
        let masked = wgpu::BlendState {
            color: wgpu::BlendComponent::REPLACE,
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::Zero,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let n = ctx.sample_count;
        WaterPipelines {
            terrain_refl: pipeline("water_refl_terrain", &terrain_pl, &terrain_mod, vl, replace, cw, true, 1),
            inst_refl: pipeline("water_refl_instanced", &inst_pl, &inst_mod, &vil, replace, cw, true, 1),
            inst_masked: pipeline("instanced_masked", ctx.inst_pl, ctx.inst_shader, &vil, masked, ccw, true, n),
            water: pipeline("water2", &water_pl, &water_mod, vl, replace, ccw, false, n),
            wake: pipeline("water_wakes", &wake_pl, &wake_mod, vl, wgpu::BlendState::ALPHA_BLENDING, ccw, false, n),
            shore: pipeline("water_shore", &shore_pl, &shore_mod, vl, wgpu::BlendState::ALPHA_BLENDING, ccw, false, n),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 4] {
        let v = [p[0], p[1], p[2], 1.0];
        std::array::from_fn(|r| (0..4).map(|c| m[c][r] * v[c]).sum())
    }

    #[test]
    fn mirror_maps_points_onto_their_reflection() {
        let m = mirror_matrix(17.5);
        let q = apply(&m, [3.0, 20.0, -4.0]);
        assert_eq!(q, [3.0, 15.0, -4.0, 1.0]);
        // Applying it twice is the identity; the water plane is fixed.
        let mm = mul_m4(&m, &m);
        for (c, col) in mm.iter().enumerate() {
            for (r, v) in col.iter().enumerate() {
                assert!((v - if c == r { 1.0 } else { 0.0 }).abs() < 1e-6);
            }
        }
        assert_eq!(apply(&m, [9.0, 17.5, 2.0])[1], 17.5);
    }

    #[test]
    fn reflection_view_projects_points_where_their_mirror_image_appears() {
        let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 17.5, 16.0 / 9.0);
        cam.target = [200.0, 17.5, 260.0];
        cam.distance = 150.0;
        let vp = cam.view_proj_matrix();
        let rvp = reflection_view_proj(&vp, 17.5);
        // A point above the water drawn by the mirrored camera lands where the main camera sees
        // its mirror image below the surface.
        let p = [210.0, 30.0, 250.0];
        let a = apply(&rvp, p);
        let b = apply(&vp, [210.0, 5.0, 250.0]);
        for k in 0..4 {
            assert!((a[k] - b[k]).abs() < 1e-3, "{a:?} vs {b:?}");
        }
        // Cull view: above-water objects in the reflected frustum pass, submerged ones fail the
        // water plane, objects behind the camera fail too.
        let cv = reflection_cull_view(&vp, cam.eye_position(), 17.5);
        assert!(cv.sphere_visible([200.0, 22.0, 260.0], 2.0));
        assert!(!cv.sphere_visible([200.0, 10.0, 260.0], 2.0));
        let eye = cam.eye_position();
        let behind = [eye[0] + (eye[0] - 200.0) * 2.0, 20.0, eye[2] + (eye[2] - 260.0) * 2.0];
        assert!(!cv.sphere_visible(behind, 1.0));
    }

    #[test]
    fn reflection_variant_reads_the_mirrored_uniform_and_clips_below_water() {
        let (terrain, inst, _) = crate::viewer::shadow_variant_sources(false);
        let (terrain_on, inst_on, _) = crate::viewer::shadow_variant_sources(true);
        for (src, g) in [(&terrain, 2), (&inst, 3), (&terrain_on, 2), (&inst_on, 3)] {
            let v = reflection_variant(src, g);
            assert!(v.contains(&format!("@group({g}) @binding(0) var<uniform> u: Uniforms;")));
            assert!(v.contains("var<uniform> u_main: Uniforms;"));
            let fs = v.find("fn fs_main(").unwrap();
            let clip = v.find("if (in.world_pos.y < u.sun_color.w - 0.02)").unwrap();
            assert!(clip > fs && clip - fs < 160, "discard must open fs_main");
        }
        // The water shader carries the Phase 75 receiver code exactly once.
        let w = water2_source();
        assert_eq!(w.matches("fn sample_shadow_csm(").count(), 1);
        assert!(!w.contains("//CSM//"));
    }

    #[test]
    fn wake_ribbons_spread_fade_and_expire() {
        // A ship sailing +x at 5 m/s for 4 s: one point per tick at the bow.
        let mut t = WakeTracker { last_tick: 40, observed: true, ..WakeTracker::default() };
        let mut tr = Trail::default();
        for k in 0..=40u64 {
            tr.pts.push_back(WakePoint { x: k as f32 * 0.5, z: 10.0, born: k, speed: 5.0, radius: 2.0 });
        }
        t.trails.insert(7, tr);
        let (v, idx) = t.geometry(17.5);
        assert_eq!(v.len(), 41 * 2);
        assert_eq!(idx.len(), 40 * 6);
        assert!(v.iter().all(|p| (p.position[1] - 17.55).abs() < 1e-5), "ribbons lie on the water");
        // Newest first: the bow end is narrow and fresh, the tail wider and older.
        let half_width = |i: usize| (v[2 * i].position[2] - v[2 * i + 1].position[2]).abs() * 0.5;
        assert!((half_width(0) - 0.8).abs() < 1e-4, "{}", half_width(0));
        assert!(half_width(40) > half_width(20) && half_width(20) > half_width(0));
        assert!(half_width(40) <= 2.0 * 4.0 + 1e-4, "spread is capped");
        assert_eq!(v[0].color[1], 0.0, "the bow point itself carries no foam");
        assert!(v[2].color[0] < v[80].color[0], "age grows towards the tail");
        assert_eq!(v[80].uv[1], 20.0, "uv.y = metres behind the bow");
        assert_eq!((v[0].uv[0], v[1].uv[0]), (-1.0, 1.0));
        // Points older than the lifetime are dropped by `observe`; a lone point draws nothing.
        let mut lone = WakeTracker::default();
        lone.trails.entry(1).or_default().pts.push_back(WakePoint { x: 0.0, z: 0.0, born: 0, speed: 3.0, radius: 1.0 });
        assert!(lone.geometry(0.0).0.is_empty());
    }

    #[test]
    fn wake_geometry_interpolates_bow_smoothly_across_sub_tick_alpha() {
        let mut t = WakeTracker { last_tick: 40, observed: true, ..WakeTracker::default() };
        let mut tr = Trail::default();
        for k in 0..=40u64 {
            tr.pts.push_back(WakePoint { x: k as f32 * 0.5, z: 10.0, born: k, speed: 5.0, radius: 2.0 });
        }
        t.trails.insert(7, tr);
        let bow_x = |v: &[GpuVertex]| 0.5 * (v[0].position[0] + v[1].position[0]);
        let bow_w = |v: &[GpuVertex]| (v[0].position[2] - v[1].position[2]).abs();

        let (v0, _) = t.geometry_at(17.5, 0.0);
        let (v5, _) = t.geometry_at(17.5, 0.5);
        let (v1, _) = t.geometry_at(17.5, 1.0);
        assert!((bow_x(&v0) - 19.5).abs() < 1e-4, "alpha=0.0 bow at prev tick: {}", bow_x(&v0));
        assert!((bow_x(&v5) - 19.75).abs() < 1e-4, "alpha=0.5 bow at midpoint: {}", bow_x(&v5));
        assert!((bow_x(&v1) - 20.0).abs() < 1e-4, "alpha=1.0 bow at curr tick: {}", bow_x(&v1));
        assert!(bow_w(&v0) > 1.0, "bow normal stays non-degenerate at alpha=0.0: {}", bow_w(&v0));

        // Advancing one tick to 41 at alpha=0.0 matches tick 40 at alpha=1.0 seamlessly.
        t.last_tick = 41;
        t.trails.get_mut(&7).unwrap().pts.push_back(WakePoint { x: 20.5, z: 10.0, born: 41, speed: 5.0, radius: 2.0 });
        let (v_next0, _) = t.geometry_at(17.5, 0.0);
        assert!((bow_x(&v_next0) - bow_x(&v1)).abs() < 1e-4, "continuous bow across tick boundary");
        assert!(v_next0[2].color[0].abs() < 1e-5, "continuous point age across tick boundary");
    }

    #[test]
    fn half_floats_round_trip_depths() {
        assert_eq!(f32_to_f16(0.0), 0);
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(-2.0), 0xc000);
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f32_to_f16(65504.0), 0x7bff);
        assert_eq!(f32_to_f16(1e6), 0x7c00);
        // 15.0 m (deep water) and a sub-centimetre shore depth stay representable.
        assert_eq!(f32_to_f16(15.0), 0x4b80);
        let h = f32_to_f16(0.004);
        assert!(h > 0 && h < 0x2000);
    }

    #[test]
    fn mip_chain_halves_to_one_texel_and_averages() {
        let img = RgbaImage { width: 4, height: 2, pixels: [0u8, 100, 200, 255].repeat(8) };
        let c = mip_chain(&img);
        assert_eq!(c.iter().map(|i| (i.width, i.height)).collect::<Vec<_>>(), vec![(4, 2), (2, 1), (1, 1)]);
        assert_eq!(&c[2].pixels, &[0, 100, 200, 255]);
    }

    fn ext_with(depth: Vec<f32>, size: (u32, u32)) -> WaterExtData {
        WaterExtData {
            params: crate::scmap::ScMapWaterParams::default(),
            elevation: 10.0,
            elevation_abyss: 2.0,
            depth,
            depth_size: size,
            depth_step: [2.0, 2.0],
            waves: Vec::new(),
            water_cube: None,
            foam: None,
            shore: Default::default(),
            shore_tex: Vec::new(),
            shore_ramps: Vec::new(),
        }
    }

    #[test]
    fn params_follow_the_map_and_wet_bounds_cover_the_water() {
        let mut depth = vec![-1.0f32; 33 * 33];
        depth[10 * 33 + 5] = 2.0;
        depth[20 * 33 + 8] = 0.5;
        let ext = ext_with(depth, (33, 33));
        let p = Water2Params::new(&ext);
        let d = &ext.params;
        assert_eq!(p.surface, [d.surface_color[0], d.surface_color[1], d.surface_color[2], d.refraction_scale]);
        assert_eq!(p.repeats, d.normal_repeats);
        assert!((p.sun[0] * p.sun[0] + p.sun[1] * p.sun[1] + p.sun[2] * p.sun[2] - 1.0).abs() < 1e-5);
        // Depth sample i sits at texel centre i: world x = i * step.
        let u = 5.0 * 2.0 * p.depth_uv[0] + p.depth_uv[2];
        assert!((u - 5.5 / 33.0).abs() < 1e-6);
        let (lo, hi) = wet_bounds(&ext).unwrap();
        assert!(lo[0] <= 10.0 && hi[0] >= 16.0 && lo[2] <= 20.0 && hi[2] >= 40.0, "{lo:?} {hi:?}");
        assert!(wet_bounds(&ext_with(vec![-1.0; 4], (2, 2))).is_none());
    }
}
