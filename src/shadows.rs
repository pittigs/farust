//! Phase 75: cascaded shadow maps (CSM) for terrain, props and units.
//!
//! - Cascades are fitted every frame from the camera frustum clipped to the scene bounds
//!   ([`compute_cascades`]): the view-depth range of `frustum ∩ bounds` is split with the
//!   practical (log / uniform) scheme, each slice gets a square light-space box around its
//!   clipped points, sized in quarter-octave steps and snapped to whole texels so it does not
//!   shimmer while the camera pans. The light-space depth range always spans the whole scene
//!   box, so casters between the sun and a cascade are never clipped.
//! - All cascades live in one depth atlas (`2 × 1024²` for `low`, `2 × 2` tiles of `2048²` for
//!   `high`), rendered in a single pass with one viewport per tile.
//! - Receivers pick the finest cascade that contains the (normal-offset) point, filter with
//!   hardware-compare PCF (4 taps `low`, 9 taps `high`) and blend into the next cascade near
//!   a tile edge, so cascade seams do not show.
//! - `ShadowQuality::Off` uses the pre-Phase-75 shaders byte for byte and skips the pass
//!   (pinned by `viewer::tests::shadows_off_uses_the_pre_phase_shaders`), so the image is
//!   exactly the old one.

use bytemuck::{Pod, Zeroable};

use crate::camera::OrbitCamera;
use crate::settings::ShadowQuality;

pub(crate) const MAX_CASCADES: usize = 4;
/// Byte stride of one cascade's caster matrix in the dynamic-offset caster buffer.
pub(crate) const CASTER_STRIDE: u64 = 256;

/// Cascade layout and filtering of one [`ShadowQuality`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CascadeConfig {
    pub count: usize,
    /// Edge length of one cascade tile in texels.
    pub tile: u32,
    /// Tiles per atlas row.
    pub cols: u32,
    /// 9-tap (3 × 3 bilinear-compare) PCF instead of 4 taps.
    pub taps9: bool,
    /// Cross-fade band at a tile edge (tile-uv units, `0` = hard switch).
    pub blend_band: f32,
    /// Practical split weight (`1` = logarithmic, `0` = uniform).
    pub split_lambda: f32,
}

impl CascadeConfig {
    pub(crate) fn for_quality(q: ShadowQuality) -> Option<Self> {
        match q {
            ShadowQuality::Off => None,
            ShadowQuality::Low => {
                Some(Self { count: 2, tile: 1024, cols: 2, taps9: false, blend_band: 0.04, split_lambda: 0.6 })
            }
            ShadowQuality::High => {
                Some(Self { count: 4, tile: 2048, cols: 2, taps9: true, blend_band: 0.07, split_lambda: 0.75 })
            }
        }
    }

    /// Atlas texture size `(width, height)` in texels.
    pub(crate) fn atlas_size(&self) -> (u32, u32) {
        let rows = (self.count as u32).div_ceil(self.cols);
        (self.tile * self.cols.min(self.count as u32), self.tile * rows)
    }

    /// Top-left texel of cascade `i`'s tile.
    pub(crate) fn tile_origin(&self, i: usize) -> (u32, u32) {
        let i = i as u32;
        ((i % self.cols) * self.tile, (i / self.cols) * self.tile)
    }

    /// PCF footprint radius in texels plus one bilinear texel.
    fn margin_texels(&self) -> f32 {
        if self.taps9 { 2.5 } else { 2.0 }
    }
}

/// World-space box that holds every shadow caster and receiver (terrain plus headroom for
/// aircraft and tall structures).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShadowBounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl ShadowBounds {
    /// Headroom above the highest terrain point (aircraft cruise ~20 m, experimentals and
    /// projectile arcs go higher).
    pub(crate) const HEADROOM: f32 = 60.0;

    /// Bounds of a terrain mesh (`positions`), widened by [`Self::HEADROOM`] upwards.
    pub(crate) fn from_points<'a>(positions: impl Iterator<Item = &'a [f32; 3]>) -> Option<Self> {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for p in positions {
            for k in 0..3 {
                if p[k].is_finite() {
                    min[k] = min[k].min(p[k]);
                    max[k] = max[k].max(p[k]);
                }
            }
        }
        if (0..3).any(|k| min[k] > max[k]) {
            return None;
        }
        Some(Self {
            min: [min[0] - 1.0, min[1] - 2.0, min[2] - 1.0],
            max: [max[0] + 1.0, max[1] + Self::HEADROOM, max[2] + 1.0],
        })
    }

    fn corners(&self) -> [[f32; 3]; 8] {
        let (a, b) = (self.min, self.max);
        [
            [a[0], a[1], a[2]],
            [b[0], a[1], a[2]],
            [a[0], b[1], a[2]],
            [b[0], b[1], a[2]],
            [a[0], a[1], b[2]],
            [b[0], a[1], b[2]],
            [a[0], b[1], b[2]],
            [b[0], b[1], b[2]],
        ]
    }

    /// Ray–box slab test: `(t_enter, t_exit)` with `t_exit >= t_enter >= t_min`.
    fn ray_span(&self, o: [f32; 3], d: [f32; 3], t_min: f32) -> Option<(f32, f32)> {
        let mut t0 = t_min;
        let mut t1 = f32::INFINITY;
        for k in 0..3 {
            if d[k].abs() < 1e-9 {
                if o[k] < self.min[k] || o[k] > self.max[k] {
                    return None;
                }
                continue;
            }
            let inv = 1.0 / d[k];
            let (mut a, mut b) = ((self.min[k] - o[k]) * inv, (self.max[k] - o[k]) * inv);
            if a > b {
                std::mem::swap(&mut a, &mut b);
            }
            t0 = t0.max(a);
            t1 = t1.min(b);
            if t0 > t1 {
                return None;
            }
        }
        Some((t0, t1))
    }
}

/// One frame's cascades: light view-projection per tile plus the receiver bias inputs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShadowCascades {
    /// Cascades in use this frame (`0` = nothing visible inside the bounds).
    pub count: usize,
    pub view_proj: [[[f32; 4]; 4]; MAX_CASCADES],
    /// World size of one shadow texel per cascade.
    pub texel_world: [f32; MAX_CASCADES],
    /// Light-space depth range (world units) that maps to `[0, 1]`.
    pub depth_range: f32,
    /// View-depth split distances (`count + 1` used).
    pub splits: [f32; MAX_CASCADES + 1],
}

impl ShadowCascades {
    pub(crate) const EMPTY: Self = Self {
        count: 0,
        view_proj: [[[0.0; 4]; 4]; MAX_CASCADES],
        texel_world: [0.0; MAX_CASCADES],
        depth_range: 1.0,
        splits: [0.0; MAX_CASCADES + 1],
    };
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn norm(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l2 = dot(v, v);
    if l2.is_finite() && l2 > 1e-12 {
        let inv = 1.0 / l2.sqrt();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

/// Light basis `(s, u, f)`: `f` is the direction light travels (`-sun_dir`), `s`/`u` span
/// the shadow map. Depends only on the sun, so cascade boxes keep their orientation.
pub(crate) fn light_basis(sun_dir: [f32; 3]) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let l = norm(sun_dir, [0.46, 0.71, 0.53]);
    let f = [-l[0], -l[1], -l[2]];
    let up = if f[1].abs() > 0.96 { [0.0, 0.0, 1.0] } else { [0.0, 1.0, 0.0] };
    let s = norm(cross(f, up), [1.0, 0.0, 0.0]);
    let u = cross(s, f);
    (s, u, f)
}

/// Rays sampled per screen axis when clipping the frustum against the bounds.
const RAY_GRID: usize = 17;

/// Camera rays through a `RAY_GRID²` NDC grid: `(direction, depth per unit t)`.
fn camera_rays(camera: &OrbitCamera) -> Vec<([f32; 3], f32)> {
    let eye = camera.eye_position();
    let fwd = norm([camera.target[0] - eye[0], camera.target[1] - eye[1], camera.target[2] - eye[2]], [0.0, 0.0, -1.0]);
    let mut out = Vec::with_capacity(RAY_GRID * RAY_GRID);
    for iy in 0..RAY_GRID {
        for ix in 0..RAY_GRID {
            let nx = ix as f32 / (RAY_GRID - 1) as f32 * 2.0 - 1.0;
            let ny = iy as f32 / (RAY_GRID - 1) as f32 * 2.0 - 1.0;
            let (_, d) = camera.screen_ray(nx, ny);
            let k = dot(d, fwd);
            if k > 1e-4 {
                out.push((d, k));
            }
        }
    }
    out
}

/// Fits the cascades of `cfg` to `camera` for a sun at `sun_dir` (pointing towards the sun).
pub(crate) fn compute_cascades(
    camera: &OrbitCamera,
    sun_dir: [f32; 3],
    bounds: &ShadowBounds,
    cfg: &CascadeConfig,
) -> ShadowCascades {
    let mut out = ShadowCascades::EMPTY;
    let count = cfg.count.clamp(1, MAX_CASCADES);
    let eye = camera.eye_position();
    let fwd = norm([camera.target[0] - eye[0], camera.target[1] - eye[1], camera.target[2] - eye[2]], [0.0, 0.0, -1.0]);
    let rays = camera_rays(camera);

    // Ray segments inside the bounds (view-depth interval per ray) and their depth range.
    let near = camera.z_near.max(1e-3);
    let far = camera.z_far.max(near * 2.0);
    let mut spans: Vec<([f32; 3], f32, f32, f32)> = Vec::with_capacity(rays.len());
    let (mut dn, mut df) = (f32::INFINITY, 0.0_f32);
    for &(d, k) in &rays {
        if let Some((t0, t1)) = bounds.ray_span(eye, d, near / k) {
            let (a, b) = (t0 * k, (t1 * k).min(far));
            if b > a {
                spans.push((d, k, a, b));
                dn = dn.min(a);
                df = df.max(b);
            }
        }
    }
    // Box corners inside the frustum are vertices of `frustum ∩ bounds` the grid can miss.
    let vp = camera.view_proj_matrix();
    let planes = crate::viewer::Frustum::from_view_proj(&vp);
    let inner: Vec<([f32; 3], f32)> = bounds
        .corners()
        .into_iter()
        .filter(|c| planes.sphere_visible(*c, 0.0))
        .map(|c| (c, dot([c[0] - eye[0], c[1] - eye[1], c[2] - eye[2]], fwd)))
        .collect();
    for &(_, depth) in &inner {
        dn = dn.min(depth);
        df = df.max(depth);
    }
    if df <= dn || (spans.is_empty() && inner.is_empty()) {
        return out;
    }
    dn = dn.max(near);
    df = df.min(far).max(dn * 1.001 + 0.01);

    let lambda = cfg.split_lambda.clamp(0.0, 1.0);
    for i in 0..=count {
        let f = i as f32 / count as f32;
        let log = dn * (df / dn).powf(f);
        let lin = dn + (df - dn) * f;
        out.splits[i] = lambda * log + (1.0 - lambda) * lin;
    }
    out.splits[0] = dn;
    out.splits[count] = df;

    let (s, u, f) = light_basis(sun_dir);
    let (mut zmin, mut zmax) = (f32::INFINITY, f32::NEG_INFINITY);
    for c in bounds.corners() {
        let z = dot(c, f);
        zmin = zmin.min(z);
        zmax = zmax.max(z);
    }
    zmin -= 1.0;
    zmax += 1.0;
    let dz = (zmax - zmin).max(1.0);
    out.depth_range = dz;

    let tile = cfg.tile.max(16) as f32;
    let mut prev: Option<([f32; 2], f32)> = None;
    for i in 0..count {
        let (d0, d1) = (out.splits[i], out.splits[i + 1]);
        // Light-space AABB of the slice's clipped ray segments and inner corners.
        let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
        let mut add = |p: [f32; 3]| {
            let q = [dot(p, s), dot(p, u)];
            for k in 0..2 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        };
        for &(d, k, a, b) in &spans {
            let (a, b) = (a.max(d0), b.min(d1));
            if b >= a {
                for depth in [a, b] {
                    let t = depth / k;
                    add([eye[0] + d[0] * t, eye[1] + d[1] * t, eye[2] + d[2] * t]);
                }
            }
        }
        for &(c, depth) in &inner {
            if depth >= d0 && depth <= d1 {
                add(c);
            }
        }
        let (center, half) = if lo[0] <= hi[0] && lo[1] <= hi[1] {
            let half = 0.5 * (hi[0] - lo[0]).max(hi[1] - lo[1]);
            // 3 % margin for the sampled-ray approximation, then quarter-octave steps.
            let half = (half * 1.03 + 0.5).max(4.0);
            let half = 2f32.powf((half.log2() * 4.0).ceil() / 4.0);
            ([0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])], half)
        } else if let Some(p) = prev {
            p
        } else {
            continue;
        };
        prev = Some((center, half));
        let texel = 2.0 * half / tile;
        let cx = (center[0] / texel).floor() * texel;
        let cy = (center[1] / texel).floor() * texel;
        let ih = 1.0 / half;
        let iz = 1.0 / dz;
        // Rows: x = (p·s - cx) / half, y = (p·u - cy) / half, z = (p·f - zmin) / dz.
        let rows = [
            [s[0] * ih, s[1] * ih, s[2] * ih, -cx * ih],
            [u[0] * ih, u[1] * ih, u[2] * ih, -cy * ih],
            [f[0] * iz, f[1] * iz, f[2] * iz, -zmin * iz],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let mut m = [[0.0_f32; 4]; 4];
        for (c, col) in m.iter_mut().enumerate() {
            for (r, row) in rows.iter().enumerate() {
                col[r] = row[c];
            }
        }
        out.view_proj[out.count] = m;
        out.texel_world[out.count] = texel;
        out.count += 1;
    }
    out
}

/// Terrain triangle chunk for per-cascade caster culling: `(first index, index count, min, max)`.
pub(crate) type TerrainChunk = (u32, u32, [f32; 3], [f32; 3]);

/// Re-orders a terrain index list into `grid × grid` XZ chunks (by triangle centroid) so each
/// cascade only rasterizes the terrain inside its light frustum. Returns the re-ordered indices
/// and the chunks' index ranges with their bounds. Triangles are only moved, never changed.
pub(crate) fn chunk_terrain(positions: &[[f32; 3]], indices: &[u32], grid: usize) -> (Vec<u32>, Vec<TerrainChunk>) {
    let grid = grid.max(1);
    let (mut lo, mut hi) = ([f32::INFINITY; 2], [f32::NEG_INFINITY; 2]);
    for p in positions {
        lo = [lo[0].min(p[0]), lo[1].min(p[2])];
        hi = [hi[0].max(p[0]), hi[1].max(p[2])];
    }
    let span = [(hi[0] - lo[0]).max(1e-3), (hi[1] - lo[1]).max(1e-3)];
    let cell = |v: f32, k: usize| (((v - lo[k]) / span[k] * grid as f32) as usize).min(grid - 1);
    let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); grid * grid];
    for tri in indices.as_chunks::<3>().0 {
        let (Some(a), Some(b), Some(c)) =
            (positions.get(tri[0] as usize), positions.get(tri[1] as usize), positions.get(tri[2] as usize))
        else {
            continue;
        };
        let ps = [a, b, c];
        let cx = (ps[0][0] + ps[1][0] + ps[2][0]) / 3.0;
        let cz = (ps[0][2] + ps[1][2] + ps[2][2]) / 3.0;
        buckets[cell(cz, 1) * grid + cell(cx, 0)].extend_from_slice(tri);
    }
    let mut out = Vec::with_capacity(indices.len());
    let mut chunks = Vec::new();
    for b in buckets.into_iter().filter(|b| !b.is_empty()) {
        let (mut mn, mut mx) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for &i in &b {
            let p = positions[i as usize];
            for k in 0..3 {
                mn[k] = mn[k].min(p[k]);
                mx[k] = mx[k].max(p[k]);
            }
        }
        chunks.push((out.len() as u32, b.len() as u32, mn, mx));
        out.extend_from_slice(&b);
    }
    (out, chunks)
}

/// GPU copy of the cascades for receivers (`@group(1) @binding(2)`, see [`CSM_WGSL`]).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(crate) struct CsmUniform {
    pub vp: [[[f32; 4]; 4]; MAX_CASCADES],
    /// `xy` = tile origin in atlas uv, `zw` = tile size in atlas uv.
    pub tile: [[f32; 4]; MAX_CASCADES],
    /// `x` = depth bias (light depth units), `y` = normal offset (world units).
    pub bias: [[f32; 4]; MAX_CASCADES],
    /// `x` = cascades, `y` = blend band, `z` = 9-tap flag, `w` = enabled.
    pub params: [f32; 4],
    /// `xy` = one atlas texel in uv, `z` = tile-uv edge margin, `w` = one tile texel in tile uv.
    pub texel: [f32; 4],
}

/// Receiver bias in shadow texels: normal offset and constant depth bias.
pub(crate) const NORMAL_OFFSET_TEXELS: f32 = 1.5;
pub(crate) const DEPTH_BIAS_TEXELS: f32 = 0.6;

impl CsmUniform {
    pub(crate) fn new(c: &ShadowCascades, cfg: &CascadeConfig) -> Self {
        let (aw, ah) = cfg.atlas_size();
        let (aw, ah) = (aw.max(1) as f32, ah.max(1) as f32);
        let tile = cfg.tile.max(1) as f32;
        let mut u = Self::zeroed();
        for i in 0..c.count.min(MAX_CASCADES) {
            u.vp[i] = c.view_proj[i];
            let (ox, oy) = cfg.tile_origin(i);
            u.tile[i] = [ox as f32 / aw, oy as f32 / ah, tile / aw, tile / ah];
            let tw = c.texel_world[i];
            u.bias[i] = [DEPTH_BIAS_TEXELS * tw / c.depth_range.max(1e-3), NORMAL_OFFSET_TEXELS * tw, 0.0, 0.0];
        }
        u.params = [c.count as f32, cfg.blend_band, if cfg.taps9 { 1.0 } else { 0.0 }, 1.0];
        u.texel = [1.0 / aw, 1.0 / ah, cfg.margin_texels() / tile, 1.0 / tile];
        u
    }
}

/// Receiver side: CSM bindings + `sample_shadow_csm(world_pos, normal)`. Needs `u.sun_dir`.
pub(crate) const CSM_WGSL: &str = r#"
struct Csm {
    vp: array<mat4x4<f32>, 4>,
    tile: array<vec4<f32>, 4>,
    bias: array<vec4<f32>, 4>,
    params: vec4<f32>,
    texel: vec4<f32>,
};

@group(1) @binding(0) var t_shadow: texture_depth_2d;
@group(1) @binding(1) var s_shadow: sampler_comparison;
@group(1) @binding(2) var<uniform> csm: Csm;

fn csm_tap(i: u32, uv: vec2<f32>, depth_ref: f32) -> f32 {
    let t = csm.tile[i];
    let half_texel = csm.texel.xy * 0.5;
    let a = clamp(t.xy + uv * t.zw, t.xy + half_texel, t.xy + t.zw - half_texel);
    return textureSampleCompareLevel(t_shadow, s_shadow, a, depth_ref);
}

fn csm_pcf(i: u32, uv: vec2<f32>, depth_ref: f32) -> f32 {
    let d = csm.texel.w;
    if (csm.params.z > 0.5) {
        // The 3x3 taps written out, row-major like the loop they replace (SEB-118):
        // naga turns a WGSL loop into MSL `while (true)` with a volatile trip guard,
        // which Apple's compiler keeps dynamic and evaluates ~15x slower than
        // straight-line taps in a multisampled pass (85 -> 34 ms on an M2).
        var sum = csm_tap(i, uv + vec2<f32>(-1.0, -1.0) * d, depth_ref);
        sum += csm_tap(i, uv + vec2<f32>(0.0, -1.0) * d, depth_ref);
        sum += csm_tap(i, uv + vec2<f32>(1.0, -1.0) * d, depth_ref);
        sum += csm_tap(i, uv + vec2<f32>(-1.0, 0.0) * d, depth_ref);
        sum += csm_tap(i, uv + vec2<f32>(0.0, 0.0) * d, depth_ref);
        sum += csm_tap(i, uv + vec2<f32>(1.0, 0.0) * d, depth_ref);
        sum += csm_tap(i, uv + vec2<f32>(-1.0, 1.0) * d, depth_ref);
        sum += csm_tap(i, uv + vec2<f32>(0.0, 1.0) * d, depth_ref);
        sum += csm_tap(i, uv + vec2<f32>(1.0, 1.0) * d, depth_ref);
        return sum / 9.0;
    }
    var sum = csm_tap(i, uv + vec2<f32>(-0.5, -0.5) * d, depth_ref);
    sum += csm_tap(i, uv + vec2<f32>(0.5, -0.5) * d, depth_ref);
    sum += csm_tap(i, uv + vec2<f32>(-0.5, 0.5) * d, depth_ref);
    sum += csm_tap(i, uv + vec2<f32>(0.5, 0.5) * d, depth_ref);
    return sum * 0.25;
}

// (tile uv, biased light depth, distance to the nearest tile edge in tile uv)
fn csm_project(i: u32, world_pos: vec3<f32>, nl: vec3<f32>) -> vec4<f32> {
    let q = world_pos + nl * csm.bias[i].y;
    let sc = csm.vp[i] * vec4<f32>(q, 1.0);
    let uv = vec2<f32>(sc.x * 0.5 + 0.5, sc.y * -0.5 + 0.5);
    let edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
    return vec4<f32>(uv, clamp(sc.z - csm.bias[i].x, 0.0, 1.0), edge);
}

fn sample_shadow_csm(world_pos: vec3<f32>, normal: vec3<f32>) -> f32 {
    if (csm.params.w < 0.5) {
        return 1.0;
    }
    // Normal offset towards the light side of the surface (two-sided geometry included).
    let l = normalize(u.sun_dir.xyz);
    var nl = normalize(normal);
    if (dot(nl, l) < 0.0) {
        nl = -nl;
    }
    let count = u32(csm.params.x);
    let margin = csm.texel.z;
    let band = csm.params.y;
    for (var i = 0u; i < count; i = i + 1u) {
        let c = csm_project(i, world_pos, nl);
        if (c.w > margin) {
            let s = csm_pcf(i, c.xy, c.z);
            if (c.w < margin + band) {
                // Cross-fade into the next cascade (or to lit past the last one).
                let t = 1.0 - (c.w - margin) / band;
                var s_next = 1.0;
                if (i + 1u < count) {
                    let n = csm_project(i + 1u, world_pos, nl);
                    if (n.w > margin) {
                        s_next = csm_pcf(i + 1u, n.xy, n.z);
                    }
                }
                return s + (s_next - s) * t;
            }
            return s;
        }
    }
    return 1.0;
}
"#;

/// Pre-Phase-75 single-map receiver code, replaced by [`CSM_WGSL`] in the `on` variants.
const OLD_BINDINGS: &str =
    "@group(1) @binding(0) var t_shadow: texture_depth_2d;\n@group(1) @binding(1) var s_shadow: sampler_comparison;\n";

fn replace_once(src: &str, from: &str, to: &str, what: &str) -> String {
    assert_eq!(src.matches(from).count(), 1, "shadow shader variant: '{what}' must occur exactly once");
    src.replacen(from, to, 1)
}

/// Cuts `fn sample_shadow_pcf(...) { ... }` (up to the closing `}` at column 0) out of `src`.
fn strip_old_pcf(src: &str) -> String {
    let start = src.find("fn sample_shadow_pcf(").expect("old PCF function");
    let end = start + src[start..].find("\n}\n").expect("end of old PCF function") + 3;
    format!("{}{}", &src[..start], &src[end..])
}

/// CSM variant of the pre-Phase-75 terrain shader (`TERRAIN_SHADER_WGSL`).
pub(crate) fn terrain_variant(old: &str) -> String {
    let s = replace_once(old, OLD_BINDINGS, CSM_WGSL, "terrain shadow bindings");
    let s = strip_old_pcf(&s);
    replace_once(&s, "sample_shadow_pcf(in.world_pos)", "sample_shadow_csm(in.world_pos, g_n)", "terrain call")
}

/// CSM variant of the pre-Phase-75 instanced (props / units) shader.
pub(crate) fn instanced_variant(old: &str) -> String {
    let s = replace_once(old, OLD_BINDINGS, CSM_WGSL, "instanced shadow bindings");
    let s = strip_old_pcf(&s);
    replace_once(&s, "sample_shadow_pcf(in.world_pos)", "sample_shadow_csm(in.world_pos, in.normal)", "instanced call")
}

/// CSM variant of the pre-Phase-75 decal shader: terrain marks darken inside shadows too.
pub(crate) fn decal_variant(old: &str) -> String {
    let anchor = "@group(0) @binding(2) var s_albedo: sampler;\n";
    let s = replace_once(old, anchor, &format!("{anchor}{CSM_WGSL}"), "decal bindings");
    replace_once(&s, "let shadow = 1.0;", "let shadow = sample_shadow_csm(in.world_pos, n);", "decal shadow term")
}

/// Depth-only caster shaders: skinned instances (`vs_inst`, alpha-tested `fs_cutout`) and
/// terrain (`vs_terrain`). `cs.vp` is the cascade's matrix (dynamic offset per tile).
pub(crate) const CASTER_WGSL: &str = r#"
struct Caster {
    vp: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> cs: Caster;
@group(1) @binding(0) var<storage, read> bone_mats: array<mat4x4<f32>>;
@group(2) @binding(1) var t_albedo: texture_2d<f32>;
@group(2) @binding(2) var s_albedo: sampler;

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
    @location(10) fade: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) cutout: f32,
    @location(2) @interpolate(flat) fade: vec4<f32>,
};

@vertex
fn vs_inst(in: VsIn) -> VsOut {
    var lpos = in.position;
    if (in.extra.x >= 0.5) {
        let base_i = u32(in.extra.x - 0.75);
        let bone_off = u32(max(in.color.w, 0.0) + 0.5);
        let bm = bone_mats[base_i + bone_off];
        lpos = (bm * vec4<f32>(in.position, 1.0)).xyz;
    }
    if (in.extra.w > 0.01 && in.extra.w < 0.99) {
        lpos.y = min(lpos.y, in.extra.w * max(in.extra.y, 0.25));
    }
    let p = vec4<f32>(lpos, 1.0);
    let world_p = vec3<f32>(dot(in.row0, p), dot(in.row1, p), dot(in.row2, p));
    var out: VsOut;
    out.clip_pos = cs.vp * vec4<f32>(world_p, 1.0);
    out.uv = in.uv;
    out.cutout = in.flags.y;
    out.fade = in.fade;
    return out;
}

//LOD_DITHER//

@fragment
fn fs_cutout(in: VsOut) {
    // Phase 77: icon-fading casters dither out with their mesh (noise on shadow-map texels).
    if (lod_dither_discard(in.clip_pos.xy, in.fade)) {
        discard;
    }
    let a = textureSample(t_albedo, s_albedo, in.uv).a;
    if (in.cutout > 0.5 && a < 0.35) {
        discard;
    }
}

@vertex
fn vs_terrain(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return cs.vp * vec4<f32>(position, 1.0);
}
"#;

/// Depth bias of the caster pipelines (slope-scaled; the constant part lives in the receiver).
const CASTER_BIAS: wgpu::DepthBiasState = wgpu::DepthBiasState { constant: 0, slope_scale: 1.25, clamp: 0.0 };

/// Shadow-pass pipelines and the per-cascade caster matrices.
pub(crate) struct CasterPipelines {
    /// Skinned instances without a fragment stage (units, wrecks, projectiles).
    pub inst_opaque: wgpu::RenderPipeline,
    /// Skinned instances with the alpha test (props: tree cards, foliage) and the Phase 77
    /// dither (casters fading out with their mesh).
    pub inst_cutout: wgpu::RenderPipeline,
    pub terrain: wgpu::RenderPipeline,
    pub buf: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
}

impl CasterPipelines {
    /// `bone_bgl` / `mat_bgl` are the scene's bone-palette and material layouts.
    pub(crate) fn new(
        device: &wgpu::Device,
        bone_bgl: &wgpu::BindGroupLayout,
        mat_bgl: &wgpu::BindGroupLayout,
        vertex_layout: wgpu::VertexBufferLayout<'static>,
        instance_layout: wgpu::VertexBufferLayout<'static>,
        depth_format: wgpu::TextureFormat,
    ) -> Self {
        let caster_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow_caster_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(64),
                },
                count: None,
            }],
        });
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shadow_caster_vp"),
            size: CASTER_STRIDE * MAX_CASCADES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow_caster_bg"),
            layout: &caster_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(64),
                }),
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("farust_csm_caster_shader"),
            source: wgpu::ShaderSource::Wgsl(
                CASTER_WGSL.replace("//LOD_DITHER//", crate::mesh_lod::DITHER_WGSL).into(),
            ),
        });
        let inst_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow_caster_inst_pl"),
            bind_group_layouts: &[&caster_bgl, bone_bgl, mat_bgl],
            push_constant_ranges: &[],
        });
        let terrain_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow_caster_terrain_pl"),
            bind_group_layouts: &[&caster_bgl],
            push_constant_ranges: &[],
        });
        let depth = || {
            Some(wgpu::DepthStencilState {
                format: depth_format,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::LessEqual,
                stencil: wgpu::StencilState::default(),
                bias: CASTER_BIAS,
            })
        };
        let primitive = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: None,
            ..Default::default()
        };
        let inst_buffers = [vertex_layout.clone(), instance_layout];
        let make_inst = |label: &str, cutout: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&inst_pl),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_inst"),
                    buffers: &inst_buffers,
                    compilation_options: Default::default(),
                },
                fragment: cutout.then_some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_cutout"),
                    targets: &[],
                    compilation_options: Default::default(),
                }),
                primitive,
                depth_stencil: depth(),
                multisample: wgpu::MultisampleState::default(),
                multiview: None,
                cache: None,
            })
        };
        let inst_opaque = make_inst("shadow_caster_inst", false);
        let inst_cutout = make_inst("shadow_caster_cutout", true);
        let terrain = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow_caster_terrain"),
            layout: Some(&terrain_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_terrain"),
                buffers: std::slice::from_ref(&vertex_layout),
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive,
            depth_stencil: depth(),
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        Self { inst_opaque, inst_cutout, terrain, buf, bind_group }
    }

    /// Writes this frame's cascade matrices into the dynamic-offset slots.
    pub(crate) fn write(&self, queue: &wgpu::Queue, c: &ShadowCascades) {
        let mut bytes = vec![0u8; (CASTER_STRIDE as usize) * MAX_CASCADES];
        for i in 0..c.count.min(MAX_CASCADES) {
            let off = i * CASTER_STRIDE as usize;
            bytes[off..off + 64].copy_from_slice(bytemuck::bytes_of(&c.view_proj[i]));
        }
        queue.write_buffer(&self.buf, 0, &bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> ShadowBounds {
        ShadowBounds { min: [0.0, 0.0, 0.0], max: [512.0, 80.0, 512.0] }
    }

    fn cam(distance: f32, pitch: f32) -> OrbitCamera {
        let mut c = OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
        c.target = [256.0, 20.0, 256.0];
        c.distance = distance;
        c.pitch = pitch;
        c.yaw = 0.4;
        c
    }

    fn apply(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
        let v = [p[0], p[1], p[2], 1.0];
        let r = |k: usize| (0..4).map(|c| m[c][k] * v[c]).sum::<f32>();
        [r(0), r(1), r(2)]
    }

    #[test]
    fn quality_configs_and_atlas_layout() {
        assert_eq!(CascadeConfig::for_quality(ShadowQuality::Off), None);
        let low = CascadeConfig::for_quality(ShadowQuality::Low).unwrap();
        let high = CascadeConfig::for_quality(ShadowQuality::High).unwrap();
        assert_eq!((low.count, low.atlas_size()), (2, (2048, 1024)));
        assert_eq!((high.count, high.atlas_size()), (4, (4096, 4096)));
        assert_eq!(high.tile_origin(3), (2048, 2048));
        assert_eq!(low.tile_origin(1), (1024, 0));
    }

    /// Every visible point inside the bounds lands inside some cascade, nearer points in finer
    /// cascades, and the light depth of the whole scene box stays inside `[0, 1]`.
    #[test]
    fn cascades_cover_the_visible_ground_and_the_scene_depth() {
        for q in [ShadowQuality::Low, ShadowQuality::High] {
            let cfg = CascadeConfig::for_quality(q).unwrap();
            for (dist, pitch) in [(40.0, 0.9), (150.0, 1.0), (400.0, 1.12), (900.0, 1.3), (120.0, 0.35)] {
                let camera = cam(dist, pitch);
                let c = compute_cascades(&camera, [0.4, 0.8, 0.45], &bounds(), &cfg);
                assert_eq!(c.count, cfg.count, "dist {dist}");
                assert!(c.texel_world[..c.count].iter().all(|t| *t > 0.0 && t.is_finite()));
                for corner in bounds().corners() {
                    for i in 0..c.count {
                        let z = apply(&c.view_proj[i], corner)[2];
                        assert!((-1e-4..=1.0 + 1e-4).contains(&z), "corner depth {z}");
                    }
                }
                // Ground points under the screen centre and a grid of rays.
                for (nx, ny) in [(0.0, 0.0), (-0.9, -0.9), (0.9, -0.9), (0.5, 0.3), (-0.6, 0.7)] {
                    let Some(p) = camera.ray_plane_y(nx, ny, 20.0) else { continue };
                    if !(0.0..=512.0).contains(&p[0]) || !(0.0..=512.0).contains(&p[2]) {
                        continue;
                    }
                    let inside = (0..c.count).any(|i| {
                        let n = apply(&c.view_proj[i], p);
                        n[0].abs() < 0.995 && n[1].abs() < 0.995
                    });
                    assert!(inside, "{q:?} dist {dist} pitch {pitch}: ground point {p:?} outside every cascade");
                }
            }
        }
    }

    /// Panning by less than a texel keeps the box (texel snapping): no shadow shimmer.
    #[test]
    fn cascade_boxes_are_texel_snapped() {
        let cfg = CascadeConfig::for_quality(ShadowQuality::High).unwrap();
        let a = cam(150.0, 1.0);
        let ca = compute_cascades(&a, [0.4, 0.8, 0.45], &bounds(), &cfg);
        for i in 0..ca.count {
            // The box origin in light space is a whole number of texels.
            let m = ca.view_proj[i];
            let half = 1.0 / m[0][0].hypot(m[1][0]).hypot(m[2][0]);
            let texel = 2.0 * half / cfg.tile as f32;
            let cx = -m[3][0] * half;
            assert!(((cx / texel) - (cx / texel).round()).abs() < 1e-2, "cascade {i} not snapped");
            assert!((ca.texel_world[i] - texel).abs() < 1e-3 * texel);
        }
    }

    #[test]
    fn nothing_visible_gives_no_cascades() {
        let cfg = CascadeConfig::for_quality(ShadowQuality::Low).unwrap();
        let mut camera = cam(150.0, 1.0);
        camera.target = [5000.0, 20.0, 5000.0];
        camera.pitch = -0.2; // looking up and away from the map
        let c = compute_cascades(&camera, [0.4, 0.8, 0.45], &bounds(), &cfg);
        assert_eq!(c.count, 0);
    }

    #[test]
    fn csm_uniform_tiles_and_bias() {
        let cfg = CascadeConfig::for_quality(ShadowQuality::High).unwrap();
        let c = compute_cascades(&cam(150.0, 1.0), [0.4, 0.8, 0.45], &bounds(), &cfg);
        let u = CsmUniform::new(&c, &cfg);
        assert_eq!(u.params, [4.0, cfg.blend_band, 1.0, 1.0]);
        assert_eq!(u.tile[3], [0.5, 0.5, 0.5, 0.5]);
        assert!((u.bias[0][1] - NORMAL_OFFSET_TEXELS * c.texel_world[0]).abs() < 1e-6);
        assert_eq!(std::mem::size_of::<CsmUniform>(), 416);
    }

    #[test]
    fn terrain_chunks_keep_every_triangle_once() {
        // 9 × 9 vertex grid, 128 triangles.
        let n = 9usize;
        let pos: Vec<[f32; 3]> =
            (0..n * n).map(|i| [(i % n) as f32 * 8.0, ((i * 7) % 5) as f32, (i / n) as f32 * 8.0]).collect();
        let mut idx = Vec::new();
        for z in 0..n - 1 {
            for x in 0..n - 1 {
                let a = (z * n + x) as u32;
                idx.extend_from_slice(&[a, a + n as u32, a + 1, a + 1, a + n as u32, a + n as u32 + 1]);
            }
        }
        let (out, chunks) = chunk_terrain(&pos, &idx, 4);
        assert_eq!(chunks.len(), 16);
        assert_eq!(out.len(), idx.len());
        let tris = |v: &[u32]| {
            let mut t: Vec<[u32; 3]> = v.as_chunks::<3>().0.to_vec();
            t.sort_unstable();
            t
        };
        assert_eq!(tris(&out), tris(&idx));
        let mut next = 0;
        for &(first, count, mn, mx) in &chunks {
            assert_eq!(first, next);
            next += count;
            for &i in &out[first as usize..(first + count) as usize] {
                let p = pos[i as usize];
                assert!((0..3).all(|k| p[k] >= mn[k] && p[k] <= mx[k]));
            }
        }
    }

    #[test]
    fn bounds_from_points_adds_headroom() {
        let pts = [[0.0, 3.0, 0.0], [256.0, 40.0, 128.0]];
        let b = ShadowBounds::from_points(pts.iter()).unwrap();
        assert_eq!(b.max[1], 40.0 + ShadowBounds::HEADROOM);
        assert_eq!(b.min[1], 1.0);
        assert!(ShadowBounds::from_points([].iter()).is_none());
    }

    /// SEB-118: the 9-tap PCF stays unrolled. A WGSL loop here becomes MSL
    /// `while (true)` with a volatile trip guard, which Apple's compiler keeps
    /// dynamic and runs ~15x slower than straight-line taps in a multisampled
    /// pass. The offsets stay in the old loop's row-major order, so the sum
    /// rounds bit-identically.
    #[test]
    fn csm_pcf_taps9_is_unrolled_row_major() {
        let pcf = CSM_WGSL
            .split_once("fn csm_pcf(")
            .and_then(|(_, s)| s.split_once("\n}\n"))
            .map(|(s, _)| s)
            .expect("csm_pcf body");
        assert!(!pcf.contains("for ("), "taps9 loop reintroduced");
        assert_eq!(pcf.matches("csm_tap(").count(), 13, "9 taps + 4 taps");
        let taps9 = pcf
            .split_once("if (csm.params.z > 0.5) {")
            .and_then(|(_, s)| s.split_once("return sum / 9.0;"))
            .map(|(s, _)| s)
            .expect("taps9 branch");
        let mut offsets = Vec::new();
        for (i, _) in taps9.match_indices("vec2<f32>(") {
            let rest = &taps9[i + "vec2<f32>(".len()..];
            let pair = rest.split_once(')').expect("offset pair").0;
            let (x, y) = pair.split_once(',').expect("x, y");
            offsets.push((x.trim().parse::<f32>().unwrap(), y.trim().parse::<f32>().unwrap()));
        }
        let mut want = Vec::new();
        for y in -1..=1 {
            for x in -1..=1 {
                want.push((x as f32, y as f32));
            }
        }
        assert_eq!(offsets, want, "row-major y-outer tap order");
    }
}
