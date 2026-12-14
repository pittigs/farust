//! Phase 74: GPU-driven frustum + LOD culling of unit / wreck / projectile mesh instances;
//! Phase 77: LOD chains (up to [`MAX_LODS`] meshes), dithered LOD cross-fades, a fade-out
//! band at the last cutoff and the mesh → strategic-icon fade, per view.
//!
//! The frame builder emits one flat [`UnitDrawList`]: every candidate instance with its cull
//! sphere and LOD chain. Two consumers produce the same visible set from it:
//! - [`GpuCuller`] (compute shader): tests each record against the six planes of every view,
//!   picks the LOD level(s) by eye distance, appends each emitted instance (with its dither
//!   interval in `GpuUnitInstance::fade`) to its batch region with an atomic counter, and the
//!   draws read the counts via `draw_indexed_indirect` (no CPU readback);
//! - [`UnitDrawList::cpu_cull`]: the fallback for adapters without compute shaders or
//!   indirect execution, same predicate ([`CullView::emit`]) on the CPU, feeding classic
//!   instanced draws.
//!
//! LOD selection (Phase 77). A record's chain holds `n` batches (finest first) and `n` cutoffs:
//! `cut[i]` for `i < n - 1` is the eye distance where level `i` hands over to `i + 1`, `cut[n-1]`
//! the distance beyond which the record is not drawn at all ([`NEVER`] = always drawn). Each cutoff
//! owns a band `[c·(1 − LOD_BAND), c·(1 + LOD_BAND)]`; inside it, views with `crossfade` split
//! the screen-space dither range between the two levels (complementary, so the union always
//! covers the mesh: no holes, no double coverage) and fade the record out at the hide cutoff;
//! views without it (shadow cascades: depth-only, no fragment stage) switch at the band middle.
//! Switch cutoffs are compared with the distance × the view's `lod_scale` (coarser meshes in
//! shadows / reflections), the hide cutoff with the plain distance (a visible object always
//! casts and reflects). Records whose `fade[2]` is 1 (units, wrecks) additionally keep only
//! `[0, mesh_fade)` of the dither range: the cross-fade to strategic icons.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};

use crate::viewer::{GpuMeshTemplate, GpuUnitInstance};

/// Most LOD levels per record (FA ships up to 4 for props, 3 for units).
pub(crate) const MAX_LODS: usize = 4;

/// Half width of a LOD band as a fraction of its cutoff (`±10 %`).
pub(crate) const LOD_BAND: f32 = 0.1;

/// One candidate instance: the instance data plus cull sphere and LOD chain (160 bytes, same
/// layout as the WGSL `Record`).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(crate) struct CullRecord {
    pub inst: GpuUnitInstance,
    /// `xyz` = sphere centre (also the LOD distance origin), `w` = radius; `w < 0` = never culled.
    pub sphere: [f32; 4],
    /// LOD batches, finest first; unused slots [`NO_BATCH`]; `lod[0] ==` [`DEAD_BATCH`] = dead slot.
    pub lod: [u32; 4],
    /// Switch cutoffs `cut[0..n-1]`, hide cutoff `cut[n-1]` (see the module docs).
    pub cut: [f32; 4],
}

/// Sphere radius meaning "always drawn" (death clips, construction ghosts, projectiles).
pub(crate) const ALWAYS_VISIBLE: f32 = -1.0;

/// LOD0 batch of an empty slot (a unit drawn as icon / blip / not at all): never drawn.
pub(crate) const DEAD_BATCH: u32 = u32::MAX;

/// Unused LOD slot.
pub(crate) const NO_BATCH: u32 = u32::MAX;

/// Hide cutoff of records that are never hidden by distance (finite: WGSL may assume no
/// infinities).
pub(crate) const NEVER: f32 = 1.0e30;

/// `GpuUnitInstance::fade[2]` of records that follow the mesh → icon fade ([`CullView::mesh_fade`]).
pub(crate) const FADE_CLASS_ICON: f32 = 1.0;

/// An empty record slot (see [`DEAD_BATCH`]).
pub(crate) const DEAD_RECORD: CullRecord = CullRecord {
    inst: GpuUnitInstance {
        row0: [0.0; 4],
        row1: [0.0; 4],
        row2: [0.0; 4],
        team_color: [0.0; 4],
        flags: [0.0; 4],
        extra: [0.0; 4],
        fade: [0.0; 4],
    },
    sphere: [0.0; 4],
    lod: [DEAD_BATCH, NO_BATCH, NO_BATCH, NO_BATCH],
    cut: [0.0; 4],
};

/// A record's LOD batches and cutoffs (see the module docs).
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct LodChain {
    pub lod: [u32; MAX_LODS],
    pub cut: [f32; MAX_LODS],
}

impl LodChain {
    /// One mesh, never hidden by distance.
    pub(crate) fn single(b: u32) -> Self {
        Self { lod: [b, NO_BATCH, NO_BATCH, NO_BATCH], cut: [NEVER, 0.0, 0.0, 0.0] }
    }

    /// `levels` = `(batch, cutoff)` finest first: level `i` is used up to its cutoff, the last
    /// cutoff hides the record (`INFINITY` / [`NEVER`] = never). At most [`MAX_LODS`] levels are kept; switch
    /// cutoffs are made increasing with non-overlapping bands, and the hide cutoff is moved
    /// beyond the last switch band.
    pub(crate) fn new(levels: &[(u32, f32)]) -> Self {
        let levels = &levels[..levels.len().min(MAX_LODS)];
        let Some(&(b0, _)) = levels.first() else {
            return Self::single(DEAD_BATCH);
        };
        let mut c = Self::single(b0);
        let sep = (1.0 + LOD_BAND) / (1.0 - LOD_BAND) * 1.0001;
        let mut prev = 0.0f32;
        for (i, &(b, cut)) in levels.iter().enumerate() {
            c.lod[i] = b;
            let cut = if cut.is_finite() && cut < NEVER { cut.max(1.0) } else { NEVER };
            c.cut[i] = cut.max(prev * sep).min(NEVER);
            prev = c.cut[i];
        }
        c
    }

    /// Levels in use.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn levels(&self) -> usize {
        self.lod.iter().take_while(|&&b| b != NO_BATCH).count()
    }
}

/// The per-frame candidate instances and their batch keys (template ids).
#[derive(Debug, Default, Clone)]
pub(crate) struct UnitDrawList {
    pub keys: Vec<String>,
    key_index: HashMap<String, u32>,
    pub records: Vec<CullRecord>,
    /// Phase 202: translucent construction ghosts `(batch, instance)` (FA's `SeraphimBuild`):
    /// not culled, cast no shadow, drawn alpha-blended after the opaque units.
    pub translucent: Vec<(u32, GpuUnitInstance)>,
    /// Phase 220: records (indices into [`Self::records`]) of units whose personal shield FA
    /// draws as a translucent shell on their own mesh (`PhaseShield`).
    pub phase_shell: Vec<usize>,
}

/// Normalized frustum planes + eye + LOD policy: the cull inputs shared by the CPU and GPU paths.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CullView {
    pub planes: [[f32; 4]; 6],
    pub eye: [f32; 3],
    /// Distance multiplier for the LOD switch cutoffs (`> 1` = coarser meshes sooner).
    pub lod_scale: f32,
    /// Dithered LOD / hide cross-fades (colour passes); `false` = hard switch at the band middle.
    pub crossfade: bool,
    /// Kept fraction of the dither range of [`FADE_CLASS_ICON`] records (`1` = fully drawn).
    pub mesh_fade: f32,
}

/// Up to two instances emitted by one record in one view: `(batch, keep_lo, keep_hi)`.
pub(crate) type Emitted = ([(u32, f32, f32); 2], usize);

impl CullView {
    /// Main-view policy: LOD from this eye, cross-fades on, meshes fully drawn.
    pub(crate) fn new(view_proj: &[[f32; 4]; 4], eye: [f32; 3]) -> Self {
        Self {
            planes: crate::viewer::Frustum::from_view_proj(view_proj).planes(),
            eye,
            lod_scale: 1.0,
            crossfade: true,
            mesh_fade: 1.0,
        }
    }

    /// The same view with another LOD policy.
    pub(crate) fn with_lod(mut self, lod_scale: f32, crossfade: bool) -> Self {
        self.lod_scale = lod_scale;
        self.crossfade = crossfade;
        self
    }

    /// The same view with the mesh → icon fade `g` (`1` = meshes fully drawn).
    pub(crate) fn with_mesh_fade(mut self, g: f32) -> Self {
        self.mesh_fade = g.clamp(0.0, 1.0);
        self
    }

    /// `true` unless the sphere lies completely outside one plane (same test as [`Self::emit`]).
    #[inline]
    pub(crate) fn sphere_visible(&self, c: [f32; 3], r: f32) -> bool {
        self.planes.iter().all(|p| p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] >= -r)
    }

    /// The shared predicate: the instances `r` emits in this view (none when culled).
    #[inline]
    pub(crate) fn emit(&self, r: &CullRecord) -> Emitted {
        let mut out = ([(0u32, 0.0f32, 0.0f32); 2], 0usize);
        if r.lod[0] == DEAD_BATCH {
            return out;
        }
        let c = [r.sphere[0], r.sphere[1], r.sphere[2]];
        let rad = r.sphere[3];
        if rad >= 0.0 {
            for p in &self.planes {
                if p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] < -rad {
                    return out;
                }
            }
        }
        let b_hi = if r.inst.fade[2] > 0.5 { self.mesh_fade } else { 1.0 };
        if b_hi <= 0.0 {
            return out;
        }
        let mut push = |b: u32, lo: f32, hi: f32| {
            if hi > lo {
                out.0[out.1] = (b, lo, hi);
                out.1 += 1;
            }
        };
        let n = if r.lod[1] == NO_BATCH {
            1
        } else if r.lod[2] == NO_BATCH {
            2
        } else if r.lod[3] == NO_BATCH {
            3
        } else {
            4
        };
        let hide = r.cut[n - 1];
        let (mut a, b) = (0.0f32, b_hi);
        if n == 1 && hide >= NEVER {
            push(r.lod[0], a, b);
            return out;
        }
        let d = [c[0] - self.eye[0], c[1] - self.eye[1], c[2] - self.eye[2]];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        if hide < NEVER {
            let lo = hide * (1.0 - LOD_BAND);
            let hi = hide * (1.0 + LOD_BAND);
            if dist >= hi {
                return out;
            }
            if dist > lo {
                let t = (dist - lo) / (hi - lo);
                if self.crossfade {
                    a += t * (b - a);
                } else if t >= 0.5 {
                    return out;
                }
            }
        }
        let ds = dist * self.lod_scale;
        for i in 0..n - 1 {
            let cut = r.cut[i];
            let lo = cut * (1.0 - LOD_BAND);
            if ds < lo {
                push(r.lod[i], a, b);
                return out;
            }
            let hi = cut * (1.0 + LOD_BAND);
            if ds < hi {
                let t = (ds - lo) / (hi - lo);
                if self.crossfade {
                    let m = a + t * (b - a);
                    push(r.lod[i], m, b);
                    push(r.lod[i + 1], a, m);
                } else if t < 0.5 {
                    push(r.lod[i], a, b);
                } else {
                    push(r.lod[i + 1], a, b);
                }
                return out;
            }
        }
        push(r.lod[n - 1], a, b);
        out
    }
}

/// `GpuUnitInstance::fade` of an emitted instance keeping `[lo, hi)` of the dither range
/// (`[0, 0, ..]` = opaque, so zeroed instances draw fully).
#[inline]
pub(crate) fn fade_of(inst: &GpuUnitInstance, lo: f32, hi: f32) -> [f32; 4] {
    [lo, 1.0 - hi, inst.fade[2], inst.fade[3]]
}

impl UnitDrawList {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Batch index of `key` when it is already interned.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn batch_index(&self, key: &str) -> Option<u32> {
        self.key_index.get(key).copied()
    }

    /// Batch index of template `key` (interned).
    pub(crate) fn batch(&mut self, key: &str) -> u32 {
        if let Some(&i) = self.key_index.get(key) {
            return i;
        }
        let i = self.keys.len() as u32;
        self.keys.push(key.to_string());
        self.key_index.insert(key.to_string(), i);
        i
    }

    /// Appends a culled candidate with LOD chain `chain`.
    #[cfg_attr(not(test), allow(dead_code))] // the frame builder writes records in parallel chunks
    pub(crate) fn push(&mut self, inst: GpuUnitInstance, center: [f32; 3], radius: f32, chain: LodChain) {
        self.records.push(make_record(inst, center, radius, chain));
    }

    /// Appends an instance that is never culled (keeps the pre-Phase-74 behaviour for death
    /// clips, construction ghosts and projectile meshes).
    pub(crate) fn push_always(&mut self, key: &str, inst: GpuUnitInstance) {
        let b = self.batch(key);
        self.push_always_in(b, inst);
    }

    /// Phase 202: a translucent construction ghost of template `key` (see [`Self::translucent`]).
    pub(crate) fn push_translucent(&mut self, key: &str, inst: GpuUnitInstance) {
        let b = self.batch(key);
        self.translucent.push((b, inst));
    }

    /// Phase 220: draws record `rec` again as a `PhaseShield` shell (see [`Self::phase_shell`]).
    pub(crate) fn push_phase_shell(&mut self, rec: usize) {
        self.phase_shell.push(rec);
    }

    /// Phase 220: `(batch, instance)` of each phase shell (the record's finest LOD, posed).
    pub(crate) fn phase_shell_instances(&self) -> Vec<(u32, GpuUnitInstance)> {
        self.phase_shell
            .iter()
            .filter_map(|&i| self.records.get(i))
            .filter(|r| r.lod[0] != DEAD_BATCH && r.lod[0] != NO_BATCH)
            .map(|r| (r.lod[0], r.inst))
            .collect()
    }

    /// [`Self::push_always`] into batch `b` (from [`Self::batch`]).
    pub(crate) fn push_always_in(&mut self, b: u32, inst: GpuUnitInstance) {
        let c = [inst.row0[3], inst.row1[3], inst.row2[3]];
        self.records.push(make_record(inst, c, ALWAYS_VISIBLE, LodChain::single(b)));
    }

    /// Re-targets `records[range]`, built against `local_keys` (a worker's private batch
    /// table), to this list's batches. Dead slots stay dead.
    pub(crate) fn remap_range(&mut self, range: std::ops::Range<usize>, local_keys: &[String]) {
        let map: Vec<u32> = local_keys.iter().map(|k| self.batch(k)).collect();
        for r in &mut self.records[range] {
            if r.lod[0] != DEAD_BATCH {
                for b in r.lod.iter_mut().filter(|b| **b != NO_BATCH) {
                    *b = map[*b as usize];
                }
            }
        }
    }

    /// CPU fallback: the visible instances per batch (record order kept within a batch), each
    /// with its dither interval in `fade`.
    pub(crate) fn cpu_cull(&self, view: &CullView) -> Vec<Vec<GpuUnitInstance>> {
        let mut out: Vec<Vec<GpuUnitInstance>> = vec![Vec::new(); self.keys.len()];
        self.cpu_cull_into(view, 0..self.records.len(), &mut out);
        out
    }

    /// [`Self::cpu_cull`] of `records[range]`, appended to `out` (one list per batch).
    pub(crate) fn cpu_cull_into(
        &self,
        view: &CullView,
        range: std::ops::Range<usize>,
        out: &mut [Vec<GpuUnitInstance>],
    ) {
        for r in &self.records[range] {
            let (em, n) = view.emit(r);
            for &(b, lo, hi) in &em[..n] {
                let mut inst = r.inst;
                inst.fade = fade_of(&r.inst, lo, hi);
                out[b as usize].push(inst);
            }
        }
    }

    /// `(record index, batch)` of every emitted instance, sorted (for path comparisons).
    #[allow(dead_code)] // tests and `bench-render --verify-cull`
    pub(crate) fn cpu_visible_set(&self, view: &CullView) -> Vec<(u32, u32)> {
        let mut v = Vec::new();
        for (i, r) in self.records.iter().enumerate() {
            let (em, n) = view.emit(r);
            v.extend(em[..n].iter().map(|&(b, _, _)| (i as u32, b)));
        }
        v.sort_unstable();
        v
    }
}

pub(crate) fn make_record(inst: GpuUnitInstance, center: [f32; 3], radius: f32, chain: LodChain) -> CullRecord {
    CullRecord { inst, sphere: [center[0], center[1], center[2], radius], lod: chain.lod, cut: chain.cut }
}

/// What the adapter offers for GPU-driven culling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CullSupport {
    /// Compute shaders + indirect execution + enough storage buffers: the GPU path works.
    pub gpu: bool,
    /// `Features::MULTI_DRAW_INDIRECT` (reported only: every batch binds its own mesh and
    /// material, so the draws stay one `draw_indexed_indirect` per batch).
    pub multi_draw: bool,
    /// `Features::INDIRECT_FIRST_INSTANCE` (not needed: each batch rebinds its instance slice).
    pub first_instance: bool,
}

impl CullSupport {
    pub(crate) fn of(adapter: &wgpu::Adapter) -> Self {
        let dl = adapter.get_downlevel_capabilities().flags;
        let lim = adapter.limits();
        let f = adapter.features();
        let gpu = dl.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS | wgpu::DownlevelFlags::INDIRECT_EXECUTION)
            && lim.max_storage_buffers_per_shader_stage >= 5
            && lim.max_compute_workgroup_size_x >= CULL_WORKGROUP
            && lim.max_compute_invocations_per_workgroup >= CULL_WORKGROUP;
        Self {
            gpu,
            multi_draw: f.contains(wgpu::Features::MULTI_DRAW_INDIRECT),
            first_instance: f.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE),
        }
    }
}

/// Copies `segs` back to back into `buf` at `offset` through one staging write
/// (`Queue::write_buffer_with`), the copies spread over `pool` in pieces of at most 256 KiB.
/// Replaces one `write_buffer` (= one staging allocation + serial copy) per segment.
pub(crate) fn write_segments(
    queue: &wgpu::Queue,
    buf: &wgpu::Buffer,
    offset: u64,
    segs: &[&[u8]],
    pool: Option<&crate::jobs::WorkerPool>,
) {
    const PIECE: usize = 256 * 1024;
    let total: usize = segs.iter().map(|s| s.len()).sum();
    let Some(size) = wgpu::BufferSize::new(total as u64) else {
        return;
    };
    let Some(mut view) = queue.write_buffer_with(buf, offset, size) else {
        return;
    };
    let mut rest: &mut [u8] = &mut view;
    let mut parts = Vec::with_capacity(segs.len() + total / PIECE);
    for seg in segs {
        for src in seg.chunks(PIECE) {
            let (dst, tail) = std::mem::take(&mut rest).split_at_mut(src.len());
            parts.push(std::sync::Mutex::new((dst, src)));
            rest = tail;
        }
    }
    let copy = |i: usize| {
        let mut g = parts[i].lock().unwrap_or_else(|e| e.into_inner());
        let (dst, src) = &mut *g;
        dst.copy_from_slice(src);
    };
    match pool {
        Some(p) if total > PIECE => p.scoped_for_each(parts.len(), &copy),
        _ => (0..parts.len()).for_each(copy),
    }
}

/// `FARUST_CULL=cpu` forces the CPU fallback (also `bench-render --cull cpu`).
pub(crate) fn gpu_cull_requested() -> bool {
    !std::env::var("FARUST_CULL").is_ok_and(|v| v.trim().eq_ignore_ascii_case("cpu"))
}

const CULL_WORKGROUP: u32 = 64;
/// Phase 75: shadow cascades culled in the same dispatch as the main view; Phase 76: plus the
/// water reflection view.
pub(crate) const MAX_SHADOW_VIEWS: usize = crate::shadows::MAX_CASCADES + 1;
/// Main view + extra views.
const MAX_VIEWS: usize = 1 + MAX_SHADOW_VIEWS;
const RECORD_BYTES: u64 = std::mem::size_of::<CullRecord>() as u64;
const INST_BYTES: u64 = std::mem::size_of::<GpuUnitInstance>() as u64;
const ARGS_BYTES: u64 = 20;

/// The cull shader: one invocation per record, a loop over the views (Phase 75 / 76: main
/// view, shadow cascades, water reflection), [`CullView::emit`] per view (Phase 77 LOD chain
/// and dither intervals), every emitted instance appended to its view's batch region.
pub(crate) const CULL_WGSL: &str = r#"
struct Inst {
    r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>, tc: vec4<f32>, fl: vec4<f32>, ex: vec4<f32>, fd: vec4<f32>,
};
struct Record { inst: Inst, sphere: vec4<f32>, lod: vec4<u32>, cut: vec4<f32> };
struct View { planes: array<vec4<f32>, 6>, lod: vec4<f32> };
struct Params {
    eye: vec4<f32>,
    count: vec4<u32>,
    views: array<View, 6>,
};
struct DrawArgs {
    index_count: u32,
    instance_count: atomic<u32>,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
};

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read> records: array<Record>;
@group(0) @binding(2) var<storage, read> bases: array<u32>;
@group(0) @binding(3) var<storage, read_write> args: array<DrawArgs>;
@group(0) @binding(4) var<storage, read_write> out_inst: array<Inst>;
@group(0) @binding(5) var<storage, read_write> out_src: array<u32>;

const NO_BATCH: u32 = 0xffffffffu;
const NEVER: f32 = 1.0e30;

fn emit_one(i: u32, v: u32, b: u32, lo: f32, hi: f32) {
    if (hi <= lo) {
        return;
    }
    let nb = P.count.y;
    let slots = P.count.w;
    let slot = atomicAdd(&args[v * nb + b].instance_count, 1u);
    let o = v * slots + bases[b] + slot;
    var inst = records[i].inst;
    inst.fd = vec4<f32>(lo, 1.0 - hi, inst.fd.z, inst.fd.w);
    out_inst[o] = inst;
    out_src[o] = i;
}

fn cull_view(i: u32, v: u32, dist: f32) {
    let r = records[i];
    let c = r.sphere.xyz;
    let rad = r.sphere.w;
    if (rad >= 0.0) {
        for (var k = 0u; k < 6u; k = k + 1u) {
            let p = P.views[v].planes[k];
            if (p.x * c.x + p.y * c.y + p.z * c.z + p.w < -rad) {
                return;
            }
        }
    }
    let pol = P.views[v].lod;
    var b_hi = 1.0;
    if (r.inst.fd.z > 0.5) {
        b_hi = pol.z;
    }
    if (b_hi <= 0.0) {
        return;
    }
    let band = P.eye.w;
    let crossfade = pol.y > 0.5;
    var n = 4u;
    if (r.lod.y == NO_BATCH) {
        n = 1u;
    } else if (r.lod.z == NO_BATCH) {
        n = 2u;
    } else if (r.lod.w == NO_BATCH) {
        n = 3u;
    }
    let hide = r.cut[n - 1u];
    var a = 0.0;
    let b = b_hi;
    if (n == 1u && hide >= NEVER) {
        emit_one(i, v, r.lod.x, a, b);
        return;
    }
    if (hide < NEVER) {
        let lo = hide * (1.0 - band);
        let hi = hide * (1.0 + band);
        if (dist >= hi) {
            return;
        }
        if (dist > lo) {
            let t = (dist - lo) / (hi - lo);
            if (crossfade) {
                a = a + t * (b - a);
            } else if (t >= 0.5) {
                return;
            }
        }
    }
    let ds = dist * pol.x;
    for (var k = 0u; k + 1u < n; k = k + 1u) {
        let cut = r.cut[k];
        let lo = cut * (1.0 - band);
        if (ds < lo) {
            emit_one(i, v, r.lod[k], a, b);
            return;
        }
        let hi = cut * (1.0 + band);
        if (ds < hi) {
            let t = (ds - lo) / (hi - lo);
            if (crossfade) {
                let m = a + t * (b - a);
                emit_one(i, v, r.lod[k], m, b);
                emit_one(i, v, r.lod[k + 1u], a, m);
            } else if (t < 0.5) {
                emit_one(i, v, r.lod[k], a, b);
            } else {
                emit_one(i, v, r.lod[k + 1u], a, b);
            }
            return;
        }
    }
    emit_one(i, v, r.lod[n - 1u], a, b);
}

@compute @workgroup_size(64)
fn cs_cull(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= P.count.x) {
        return;
    }
    if (records[i].lod.x == NO_BATCH) {
        return;
    }
    let d = records[i].sphere.xyz - P.eye.xyz;
    let dist = sqrt(d.x * d.x + d.y * d.y + d.z * d.z);
    for (var v = 0u; v < P.count.z; v = v + 1u) {
        cull_view(i, v, dist);
    }
}
"#;

/// Per-view part of the cull uniform.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct ViewParams {
    planes: [[f32; 4]; 6],
    /// `x` = LOD scale, `y` = cross-fade (1/0), `z` = mesh fade.
    lod: [f32; 4],
}

/// Uniform of the cull shader.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct CullParams {
    /// `xyz` = LOD eye (main view), `w` = [`LOD_BAND`].
    eye: [f32; 4],
    /// `x` = records, `y` = batches, `z` = views, `w` = slots per view.
    count: [u32; 4],
    views: [ViewParams; MAX_VIEWS],
}

/// One indirect draw: template buffers, material, output region `[base, base + cap)`.
pub(crate) struct IndirectBatch {
    pub vertex_buf: wgpu::Buffer,
    pub index_buf: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    /// The template's alpha test (props: tree cards) — picks the shadow caster pipeline.
    pub alpha_cutout: bool,
    pub batch: u32,
    pub base: u32,
    pub cap: u32,
}

/// Readback of a GPU cull: sorted `(record index, batch)` visible set + per-batch counts.
pub(crate) type CullReadback = (Vec<(u32, u32)>, Vec<u32>);

/// Compute pipeline + grow-only buffers for GPU culling.
pub(crate) struct GpuCuller {
    pipeline: wgpu::ComputePipeline,
    bgl: wgpu::BindGroupLayout,
    params_buf: wgpu::Buffer,
    records_buf: wgpu::Buffer,
    bases_buf: wgpu::Buffer,
    args_buf: wgpu::Buffer,
    /// This upload's draw args with zero instance counts (per view), copied over `args_buf` by
    /// every [`GpuCuller::encode`] so re-encoding a frame (snapshots, redraws) never double-counts.
    args_init_buf: wgpu::Buffer,
    out_buf: wgpu::Buffer,
    out_src_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    record_count: u32,
    batch_count: u32,
    /// Output slots per view.
    out_slots: u32,
    /// Views culled by the last [`Self::set_views`] (1 = main view only).
    views: u32,
    /// Draw args (zero counts) of one view, from the last [`Self::upload_records`].
    args: Vec<[u32; 5]>,
    /// Views the args-init buffer currently holds.
    args_views: u32,
    /// Region base / capacity per batch of the last upload.
    bases: Vec<u32>,
    caps: Vec<u32>,
    pub draws: Vec<IndirectBatch>,
}

fn storage_buf(device: &wgpu::Device, label: &str, size: u64, extra: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(256),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC | extra,
        mapped_at_creation: false,
    })
}

impl GpuCuller {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("unit_cull_cs"),
            source: wgpu::ShaderSource::Wgsl(CULL_WGSL.into()),
        });
        let entry = |binding: u32, ty: wgpu::BufferBindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let rw = wgpu::BufferBindingType::Storage { read_only: false };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("unit_cull_bgl"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform),
                entry(1, ro),
                entry(2, ro),
                entry(3, rw),
                entry(4, rw),
                entry(5, rw),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("unit_cull_pl"),
            bind_group_layouts: &[&bgl],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("unit_cull_pipeline"),
            layout: Some(&layout),
            module: &shader,
            entry_point: Some("cs_cull"),
            compilation_options: Default::default(),
            cache: None,
        });
        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("unit_cull_params"),
            size: std::mem::size_of::<CullParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let records_buf = storage_buf(device, "unit_cull_records", 1024 * RECORD_BYTES, wgpu::BufferUsages::empty());
        let bases_buf = storage_buf(device, "unit_cull_bases", 64 * 4, wgpu::BufferUsages::empty());
        let args_buf = storage_buf(device, "unit_cull_args", 64 * ARGS_BYTES, wgpu::BufferUsages::INDIRECT);
        let args_init_buf = storage_buf(device, "unit_cull_args_init", 64 * ARGS_BYTES, wgpu::BufferUsages::empty());
        let out_buf = storage_buf(device, "unit_cull_out", 2048 * INST_BYTES, wgpu::BufferUsages::VERTEX);
        let out_src_buf = storage_buf(device, "unit_cull_out_src", 2048 * 4, wgpu::BufferUsages::empty());
        let bind_group = Self::make_bind_group(
            device,
            &bgl,
            &params_buf,
            &records_buf,
            &bases_buf,
            &args_buf,
            &out_buf,
            &out_src_buf,
        );
        Self {
            pipeline,
            bgl,
            params_buf,
            records_buf,
            bases_buf,
            args_buf,
            args_init_buf,
            out_buf,
            out_src_buf,
            bind_group,
            record_count: 0,
            batch_count: 0,
            out_slots: 0,
            views: 1,
            args: Vec::new(),
            args_views: 0,
            bases: Vec::new(),
            caps: Vec::new(),
            draws: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)] // one buffer per binding
    fn make_bind_group(
        device: &wgpu::Device,
        bgl: &wgpu::BindGroupLayout,
        params: &wgpu::Buffer,
        records: &wgpu::Buffer,
        bases: &wgpu::Buffer,
        args: &wgpu::Buffer,
        out: &wgpu::Buffer,
        out_src: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        fn e(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("unit_cull_bg"),
            layout: bgl,
            entries: &[e(0, params), e(1, records), e(2, bases), e(3, args), e(4, out), e(5, out_src)],
        })
    }

    /// Uploads this frame's records + views ([`Self::upload_records`] then [`Self::set_views`]).
    /// `template_of(batch)` returns the mesh template of a batch key (batches without one get a
    /// region but no draw). `shadow` (Phase 75 cascades, Phase 76 reflection; at most
    /// [`MAX_SHADOW_VIEWS`]) are culled as extra views `1..`, each with its own LOD policy; LOD
    /// distances are always measured from `view.eye`.
    #[allow(clippy::too_many_arguments)] // device, queue, list, views, templates, pool
    pub(crate) fn upload<'t>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        list: &UnitDrawList,
        view: &CullView,
        shadow: &[CullView],
        template_of: impl Fn(&str) -> Option<&'t GpuMeshTemplate>,
        pool: Option<&crate::jobs::WorkerPool>,
    ) {
        self.upload_records(device, queue, list, template_of, pool);
        self.set_views(device, queue, view, shadow);
    }

    /// Uploads `list`'s records and batch regions (Phase 77: static lists such as the map's
    /// props upload them once and only call [`Self::set_views`] per frame).
    pub(crate) fn upload_records<'t>(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        list: &UnitDrawList,
        template_of: impl Fn(&str) -> Option<&'t GpuMeshTemplate>,
        pool: Option<&crate::jobs::WorkerPool>,
    ) {
        let n_batches = list.keys.len();
        // Region capacity per batch: every record that may land there (any level of its chain).
        let mut caps = vec![0u32; n_batches];
        for r in list.records.iter().filter(|r| r.lod[0] != DEAD_BATCH) {
            for (k, &b) in r.lod.iter().enumerate() {
                if b == NO_BATCH {
                    break;
                }
                if !r.lod[..k].contains(&b) {
                    caps[b as usize] += 1;
                }
            }
        }
        let mut bases = Vec::with_capacity(n_batches);
        let mut args: Vec<[u32; 5]> = Vec::with_capacity(n_batches);
        let mut total = 0u32;
        self.draws.clear();
        for (b, key) in list.keys.iter().enumerate() {
            bases.push(total);
            let tpl = template_of(key).filter(|t| t.index_count > 0);
            args.push([tpl.map_or(0, |t| t.index_count), 0, 0, 0, 0]);
            if let Some(t) = tpl
                && caps[b] > 0
            {
                self.draws.push(IndirectBatch {
                    vertex_buf: t.vertex_buf.clone(),
                    index_buf: t.index_buf.clone(),
                    bind_group: t.bind_group.clone(),
                    alpha_cutout: t.alpha_cutout,
                    batch: b as u32,
                    base: total,
                    cap: caps[b],
                });
            }
            total += caps[b];
        }
        let mut regrow = false;
        let grow = |buf: &mut wgpu::Buffer, need: u64, label: &str, extra: wgpu::BufferUsages, regrow: &mut bool| {
            if buf.size() < need {
                *buf = storage_buf(device, label, need.next_power_of_two(), extra);
                *regrow = true;
            }
        };
        let rec_bytes = list.records.len() as u64 * RECORD_BYTES;
        grow(&mut self.records_buf, rec_bytes, "unit_cull_records", wgpu::BufferUsages::empty(), &mut regrow);
        grow(&mut self.bases_buf, n_batches as u64 * 4, "unit_cull_bases", wgpu::BufferUsages::empty(), &mut regrow);
        if regrow {
            self.rebind(device);
        }
        if !list.records.is_empty() {
            write_segments(queue, &self.records_buf, 0, &[bytemuck::cast_slice(&list.records)], pool);
        }
        if n_batches > 0 {
            queue.write_buffer(&self.bases_buf, 0, bytemuck::cast_slice(&bases));
        }
        self.record_count = list.records.len() as u32;
        self.batch_count = n_batches as u32;
        self.out_slots = total;
        self.args = args;
        self.args_views = 0;
        self.bases = bases;
        self.caps = caps;
    }

    fn rebind(&mut self, device: &wgpu::Device) {
        self.bind_group = Self::make_bind_group(
            device,
            &self.bgl,
            &self.params_buf,
            &self.records_buf,
            &self.bases_buf,
            &self.args_buf,
            &self.out_buf,
            &self.out_src_buf,
        );
    }

    /// Sets this frame's views: `view` (main, LOD eye) plus `extra` (at most
    /// [`MAX_SHADOW_VIEWS`]) as views `1..`. Every view shares the main eye (the shader measures
    /// all LOD distances from it, as [`CullView::emit`] does with each view's `eye`).
    pub(crate) fn set_views(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        view: &CullView,
        extra: &[CullView],
    ) {
        debug_assert!(extra.iter().all(|v| v.eye == view.eye), "cull views must share the main eye");
        let extra = &extra[..extra.len().min(MAX_SHADOW_VIEWS)];
        let views = 1 + extra.len() as u64;
        let n_batches = u64::from(self.batch_count);
        let total = u64::from(self.out_slots);
        let mut regrow = false;
        let grow = |buf: &mut wgpu::Buffer, need: u64, label: &str, extra: wgpu::BufferUsages, regrow: &mut bool| {
            if buf.size() < need {
                *buf = storage_buf(device, label, need.next_power_of_two(), extra);
                *regrow = true;
            }
        };
        grow(
            &mut self.args_buf,
            views * n_batches * ARGS_BYTES,
            "unit_cull_args",
            wgpu::BufferUsages::INDIRECT,
            &mut regrow,
        );
        grow(&mut self.out_buf, views * total * INST_BYTES, "unit_cull_out", wgpu::BufferUsages::VERTEX, &mut regrow);
        grow(&mut self.out_src_buf, views * total * 4, "unit_cull_out_src", wgpu::BufferUsages::empty(), &mut regrow);
        // Not bound by the shader: no bind group rebuild needed.
        let mut init_regrow = false;
        grow(
            &mut self.args_init_buf,
            views * n_batches * ARGS_BYTES,
            "unit_cull_args_init",
            wgpu::BufferUsages::empty(),
            &mut init_regrow,
        );
        if regrow {
            self.rebind(device);
        }
        if n_batches > 0 && (self.args_views != views as u32 || init_regrow) {
            let all_args: Vec<[u32; 5]> = (0..views).flat_map(|_| self.args.iter().copied()).collect();
            queue.write_buffer(&self.args_init_buf, 0, bytemuck::cast_slice(&all_args));
            self.args_views = views as u32;
        }
        let pack = |v: &CullView| ViewParams {
            planes: v.planes,
            lod: [v.lod_scale, if v.crossfade { 1.0 } else { 0.0 }, v.mesh_fade, 0.0],
        };
        let mut vp = [ViewParams { planes: [[0.0; 4]; 6], lod: [1.0, 0.0, 1.0, 0.0] }; MAX_VIEWS];
        vp[0] = pack(view);
        for (k, v) in extra.iter().enumerate() {
            vp[k + 1] = pack(v);
        }
        let params = CullParams {
            eye: [view.eye[0], view.eye[1], view.eye[2], LOD_BAND],
            count: [self.record_count, self.batch_count, views as u32, self.out_slots],
            views: vp,
        };
        queue.write_buffer(&self.params_buf, 0, bytemuck::bytes_of(&params));
        self.views = views as u32;
    }

    /// Records the counter reset + cull dispatch (must precede the passes that draw
    /// [`Self::draws`]). Idempotent: encoding the same upload twice draws the same set.
    pub(crate) fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        if self.record_count == 0 || self.batch_count == 0 {
            return;
        }
        encoder.copy_buffer_to_buffer(
            &self.args_init_buf,
            0,
            &self.args_buf,
            0,
            u64::from(self.views) * u64::from(self.batch_count) * ARGS_BYTES,
        );
        let mut cpass = encoder
            .begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("unit_cull"), timestamp_writes: None });
        cpass.set_pipeline(&self.pipeline);
        cpass.set_bind_group(0, &self.bind_group, &[]);
        cpass.dispatch_workgroups(self.record_count.div_ceil(CULL_WORKGROUP), 1, 1);
    }

    /// Binds batch `d`'s mesh + instance region and issues its indirect draw.
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, d: &IndirectBatch) {
        self.draw_view(pass, d, 0);
    }

    /// [`Self::draw`] for view `v` (`0` = main view, `1..` = the extra views of the last upload).
    pub(crate) fn draw_view(&self, pass: &mut wgpu::RenderPass<'_>, d: &IndirectBatch, v: u32) {
        pass.set_vertex_buffer(0, d.vertex_buf.slice(..));
        let start = (u64::from(v) * u64::from(self.out_slots) + u64::from(d.base)) * INST_BYTES;
        pass.set_vertex_buffer(1, self.out_buf.slice(start..start + u64::from(d.cap) * INST_BYTES));
        pass.set_index_buffer(d.index_buf.slice(..), wgpu::IndexFormat::Uint32);
        let arg = u64::from(v) * u64::from(self.batch_count) + u64::from(d.batch);
        pass.draw_indexed_indirect(&self.args_buf, arg * ARGS_BYTES);
    }

    pub(crate) fn candidates(&self) -> u32 {
        self.record_count
    }

    /// Views culled by the last upload (main view + extra views).
    pub(crate) fn views(&self) -> u32 {
        self.views
    }

    /// Blocking readback of the last cull: `(record index, batch)` of every visible record,
    /// sorted, plus the per-batch counts. Tests and `bench-render` statistics only.
    pub(crate) fn read_visible(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> CullReadback {
        self.read_visible_view(device, queue, 0)
    }

    /// [`Self::read_visible`] of view `v` (`0` = main view, `1..` = extra views).
    pub(crate) fn read_visible_view(&self, device: &wgpu::Device, queue: &wgpu::Queue, v: u32) -> CullReadback {
        let (vis, counts) = self.read_view(device, queue, v, false);
        (vis.into_iter().map(|(r, b, _)| (r, b)).collect(), counts)
    }

    /// [`Self::read_visible_view`] with each emitted instance's dither interval `fade[0..2]`.
    #[allow(dead_code)] // tests
    pub(crate) fn read_visible_fades(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        v: u32,
    ) -> Vec<(u32, u32, [f32; 2])> {
        self.read_view(device, queue, v, true).0
    }

    #[allow(clippy::type_complexity)]
    fn read_view(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        v: u32,
        with_inst: bool,
    ) -> (Vec<(u32, u32, [f32; 2])>, Vec<u32>) {
        let nb = u64::from(self.batch_count);
        let slots = u64::from(self.out_slots);
        if nb == 0 || v >= self.views {
            return (Vec::new(), Vec::new());
        }
        let args_off = u64::from(v) * nb * ARGS_BYTES;
        let src_off = u64::from(v) * slots * 4;
        let args_bytes = nb * ARGS_BYTES;
        let inst_bytes = if with_inst { slots * INST_BYTES } else { 0 };
        let rb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("unit_cull_readback"),
            size: (args_bytes + slots * 4 + inst_bytes).max(4),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("cull_rb") });
        enc.copy_buffer_to_buffer(&self.args_buf, args_off, &rb, 0, args_bytes);
        if slots > 0 {
            enc.copy_buffer_to_buffer(&self.out_src_buf, src_off, &rb, args_bytes, slots * 4);
            if with_inst {
                enc.copy_buffer_to_buffer(
                    &self.out_buf,
                    u64::from(v) * slots * INST_BYTES,
                    &rb,
                    args_bytes + slots * 4,
                    inst_bytes,
                );
            }
        }
        queue.submit(Some(enc.finish()));
        let slice = rb.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device.poll(wgpu::Maintain::Wait);
        if !matches!(rx.recv(), Ok(Ok(()))) {
            return (Vec::new(), Vec::new());
        }
        let data = slice.get_mapped_range();
        let words: &[u32] = bytemuck::cast_slice(&data);
        let counts: Vec<u32> = (0..nb as usize).map(|b| words[b * 5 + 1]).collect();
        let src = &words[(args_bytes / 4) as usize..];
        let insts: &[GpuUnitInstance] = if with_inst {
            let off = (args_bytes + slots * 4) as usize;
            bytemuck::cast_slice(&data[off..off + inst_bytes as usize])
        } else {
            &[]
        };
        let mut vis = Vec::new();
        for (b, &n) in counts.iter().enumerate() {
            let base = self.bases[b] as usize;
            let n = (n as usize).min(self.caps[b] as usize);
            for (o, &rec) in src.iter().enumerate().skip(base).take(n) {
                let f = insts.get(o).map_or([0.0; 2], |i| [i.fade[0], i.fade[1]]);
                vis.push((rec, b as u32, f));
            }
        }
        drop(data);
        rb.unmap();
        vis.sort_unstable_by_key(|a| (a.0, a.1));
        (vis, counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst_at(p: [f32; 3], tag: f32) -> GpuUnitInstance {
        GpuUnitInstance::from_pos_yaw_scale(p, 0.3, 0.0, 1.0, [tag, 0.0, 0.0, 1.0], [0.0; 4])
    }

    fn sample_camera() -> crate::camera::OrbitCamera {
        let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
        cam.target = [256.0, 20.0, 256.0];
        cam.distance = 150.0;
        cam.yaw = 0.5;
        cam.pitch = 0.8;
        cam
    }

    /// Deterministic scatter of records around a camera: 2- and 3-level unit chains (some
    /// following the icon fade), 3-level prop chains with a hide cutoff, single meshes, dead
    /// slots and always-visible ones.
    pub(super) fn sample_list(n: usize) -> (UnitDrawList, CullView) {
        let cam = sample_camera();
        let view = CullView::new(&cam.view_proj_matrix(), cam.eye_position());
        let mut list = UnitDrawList::default();
        let keys = [
            "UEL0201",
            "UEL0201#lod1",
            "URL0107",
            "URL0107#lod1",
            "URL0107#lod2",
            "UAL0101",
            "wreck",
            "pine",
            "pine#lod1",
            "pine#lod2",
        ];
        let ids: Vec<u32> = keys.iter().map(|k| list.batch(k)).collect();
        let mut s = 0x9E37_79B9u32;
        let mut rnd = || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            (s >> 8) as f32 / (1u32 << 24) as f32
        };
        for i in 0..n {
            let p = [rnd() * 512.0, 20.0 + rnd() * 10.0, rnd() * 512.0];
            let mut inst = inst_at(p, i as f32);
            let r = 1.0 + rnd() * 6.0;
            if i % 3 == 0 {
                inst.fade[2] = FADE_CLASS_ICON;
            }
            match i % 5 {
                0 => list.push(inst, p, r, LodChain::new(&[(ids[0], 140.0), (ids[1], NEVER)])),
                1 => list.push(inst, p, r, LodChain::new(&[(ids[2], 90.0), (ids[3], 160.0), (ids[4], NEVER)])),
                2 => list.push(inst, p, r, LodChain::single(ids[5])),
                3 => list.push(inst, p, r, LodChain::new(&[(ids[7], 60.0), (ids[8], 150.0), (ids[9], 260.0)])),
                _ => {
                    if i % 32 == 9 {
                        list.records.push(DEAD_RECORD);
                    } else if i % 64 == 4 {
                        list.push_always("proj#shell", inst);
                    } else {
                        list.push(inst, p, r, LodChain::single(ids[6]));
                    }
                }
            }
        }
        (list, view)
    }

    #[test]
    fn lod_chain_sanitizes_cutoffs() {
        let c = LodChain::new(&[(3, 100.0), (4, 95.0), (5, f32::INFINITY)]);
        assert_eq!(c.levels(), 3);
        assert_eq!(c.cut[0], 100.0);
        // The second band starts after the first one ends.
        assert!(c.cut[1] * (1.0 - LOD_BAND) > c.cut[0] * (1.0 + LOD_BAND));
        assert_eq!(c.cut[2], NEVER);
        assert_eq!(LodChain::single(7).levels(), 1);
        assert_eq!(LodChain::new(&[]).lod[0], DEAD_BATCH);
    }

    /// The emitted dither intervals of one record: complementary across a LOD band (their
    /// union is the record's keep range), shrinking across the hide band, a hard switch at the
    /// band middle without cross-fade, and the icon fade limits class-1 records.
    #[test]
    fn emit_crossfades_and_hides_in_bands() {
        let inst = inst_at([0.0; 3], 0.0);
        let at = |d: f32| [d, 0.0, 0.0];
        let chain = LodChain::new(&[(0, 100.0), (1, 300.0)]);
        let mut view = CullView {
            planes: [[0.0, 0.0, 0.0, 1.0]; 6],
            eye: [0.0; 3],
            lod_scale: 1.0,
            crossfade: true,
            mesh_fade: 1.0,
        };
        let emit = |view: &CullView, d: f32, class: f32| {
            let mut i = inst;
            i.fade[2] = class;
            let r = make_record(i, at(d), 1.0, chain);
            let (e, n) = view.emit(&r);
            e[..n].to_vec()
        };
        assert_eq!(emit(&view, 50.0, 0.0), vec![(0, 0.0, 1.0)]);
        assert_eq!(emit(&view, 150.0, 0.0), vec![(1, 0.0, 1.0)]);
        // Middle of the LOD band: half / half, complementary.
        let mid = emit(&view, 100.0, 0.0);
        assert_eq!(mid.len(), 2);
        assert_eq!((mid[0].0, mid[1].0), (0, 1));
        assert!((mid[0].1 - 0.5).abs() < 1e-5 && mid[0].2 == 1.0 && mid[1].1 == 0.0 && mid[1].2 == mid[0].1);
        // Hide band: the last level keeps a shrinking upper part, then nothing.
        let fading = emit(&view, 300.0, 0.0);
        assert_eq!(fading.len(), 1);
        assert!((fading[0].1 - 0.5).abs() < 1e-5 && fading[0].2 == 1.0);
        assert!(emit(&view, 331.0, 0.0).is_empty());
        // Icon fade: class-1 records keep [0, g) (and the LOD split happens inside it).
        view.mesh_fade = 0.4;
        assert_eq!(emit(&view, 50.0, 1.0), vec![(0, 0.0, 0.4)]);
        assert_eq!(emit(&view, 50.0, 0.0), vec![(0, 0.0, 1.0)]);
        let m = emit(&view, 100.0, 1.0);
        assert!((m[0].1 - 0.2).abs() < 1e-5 && (m[0].2 - 0.4).abs() < 1e-6 && (m[1].2 - 0.2).abs() < 1e-5);
        view.mesh_fade = 0.0;
        assert!(emit(&view, 50.0, 1.0).is_empty());
        // Without cross-fade (shadow cascades): one level, switched at the band middle; the LOD
        // scale moves the switch but not the hide distance.
        let hard = CullView { mesh_fade: 1.0, ..view }.with_lod(2.0, false);
        assert_eq!(emit(&hard, 45.0, 0.0), vec![(0, 0.0, 1.0)]);
        assert_eq!(emit(&hard, 55.0, 0.0), vec![(1, 0.0, 1.0)]);
        assert_eq!(emit(&hard, 299.0, 0.0), vec![(1, 0.0, 1.0)]);
        assert!(emit(&hard, 301.0, 0.0).is_empty());
    }

    #[test]
    fn cpu_cull_matches_emit_and_lod_split() {
        let (list, view) = sample_list(4000);
        let per_batch = list.cpu_cull(&view);
        let set = list.cpu_visible_set(&view);
        assert_eq!(per_batch.iter().map(Vec::len).sum::<usize>(), set.len());
        // Some records are culled, some drawn at each LOD, and always-visible ones survive.
        assert!(set.len() > 200 && set.len() < 4000, "visible {}", set.len());
        for k in ["UEL0201", "UEL0201#lod1", "URL0107#lod2", "pine#lod1", "pine#lod2"] {
            let b = list.batch_index(k).unwrap();
            assert!(set.iter().any(|&(_, x)| x == b), "{k} never drawn");
        }
        // Some records sit in a band and emit two instances.
        let mut seen = std::collections::HashMap::new();
        for &(r, _) in &set {
            *seen.entry(r).or_insert(0) += 1;
        }
        assert!(seen.values().any(|&c| c == 2));
        let always = list.records.iter().filter(|r| r.sphere[3] < 0.0).count();
        let proj = list.batch_index("proj#shell").unwrap();
        assert_eq!(set.iter().filter(|&&(_, b)| b == proj).count(), always);
        // The CPU instances carry the dither interval of `emit`.
        let faded: usize = per_batch.iter().flatten().filter(|i| i.fade[0] > 0.0 || i.fade[1] > 0.0).count();
        assert!(faded > 0);
    }

    fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::gpu_ctx::instance();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))?;
        if !CullSupport::of(&adapter).gpu {
            eprintln!("skipping gpu_cull test: adapter lacks compute/indirect");
            return None;
        }
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None)).ok()
    }

    /// Compares one view of a GPU cull with the CPU predicate: same `(record, batch)` set and the
    /// same dither intervals, except records within float noise of a plane or a band edge.
    fn assert_view_matches(
        culler: &GpuCuller,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        list: &UnitDrawList,
        v: u32,
        cv: &CullView,
    ) {
        let gpu_set = culler.read_visible_fades(device, queue, v);
        let mut cpu_set = Vec::new();
        for (i, r) in list.records.iter().enumerate() {
            let (e, n) = cv.emit(r);
            for &(b, lo, hi) in &e[..n] {
                cpu_set.push((i as u32, b, [lo, 1.0 - hi]));
            }
        }
        cpu_set.sort_unstable_by_key(|a| (a.0, a.1));
        let marginal = |i: u32| near_boundary(&list.records[i as usize], cv);
        let strict =
            |s: &[(u32, u32, [f32; 2])]| s.iter().copied().filter(|&(i, _, _)| !marginal(i)).collect::<Vec<_>>();
        let (g, c) = (strict(&gpu_set), strict(&cpu_set));
        assert_eq!(
            g.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
            c.iter().map(|x| (x.0, x.1)).collect::<Vec<_>>(),
            "visible sets differ in view {v} ({} records)",
            list.records.len()
        );
        for (a, b) in g.iter().zip(&c) {
            assert!((a.2[0] - b.2[0]).abs() < 1e-3 && (a.2[1] - b.2[1]).abs() < 1e-3, "fade differs: {a:?} vs {b:?}");
        }
    }

    /// Phase 74 exit check (Phase 77: with LOD chains and cross-fades): the compute shader and
    /// the CPU fallback produce the same visible set (record + LOD batch) and dither intervals.
    /// Skips without a GPU adapter or compute/indirect support.
    #[test]
    fn gpu_cull_matches_cpu_fallback_visible_set() {
        let Some((device, queue)) = gpu() else {
            eprintln!("skipping gpu_cull test: no GPU");
            return;
        };
        let mut culler = GpuCuller::new(&device);
        for n in [1usize, 63, 64, 65, 5000, 20_000] {
            let (list, view) = sample_list(n);
            let view = view.with_mesh_fade(0.7);
            // No templates: every batch still owns a region, only the draws list is empty.
            culler.upload(&device, &queue, &list, &view, &[], |_| None, None);
            // Encode the same upload twice (snapshots / redraws re-encode a frame): the second
            // cull must reset the counters instead of appending past each batch region.
            for _ in 0..2 {
                let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
                culler.encode(&mut enc);
                queue.submit(Some(enc.finish()));
            }
            assert_view_matches(&culler, &device, &queue, &list, 0, &view);
            let (_, counts) = culler.read_visible(&device, &queue);
            let per_batch = list.cpu_cull(&view);
            let diff: usize = per_batch.iter().zip(&counts).map(|(c, &g)| c.len().abs_diff(g as usize)).sum();
            assert!(diff <= 2 * list.records.iter().filter(|r| near_boundary(r, &view)).count());
        }
    }

    /// Phase 75: shadow cascades (hard LOD switch, coarser LOD scale) and a reflection-like
    /// view culled in the main view's dispatch match the CPU fallback per view, and the main
    /// view is unaffected by the extra views. Phase 77: static records (uploaded once) with
    /// new views each frame give the same sets as a full upload.
    #[test]
    fn gpu_multi_view_cull_matches_cpu_per_view() {
        let Some((device, queue)) = gpu() else {
            eprintln!("skipping multi-view cull test: no GPU");
            return;
        };
        let mut culler = GpuCuller::new(&device);
        let (list, view) = sample_list(12_000);
        let cam = sample_camera();
        let bounds = crate::shadows::ShadowBounds { min: [0.0, 0.0, 0.0], max: [512.0, 90.0, 512.0] };
        let cfg = crate::shadows::CascadeConfig::for_quality(crate::settings::ShadowQuality::High).unwrap();
        let cascades = crate::shadows::compute_cascades(&cam, [0.4, 0.8, 0.45], &bounds, &cfg);
        let mut extra: Vec<CullView> = cascades.view_proj[..cascades.count]
            .iter()
            .map(|vp| CullView::new(vp, view.eye).with_lod(2.0, false).with_mesh_fade(0.5))
            .collect();
        assert_eq!(extra.len(), 4);
        extra.push(view.with_lod(1.5, true).with_mesh_fade(0.5));
        let view = view.with_mesh_fade(0.5);
        culler.upload(&device, &queue, &list, &view, &extra, |_| None, None);
        assert_eq!(culler.views(), 6);
        let check = |culler: &GpuCuller, view: &CullView, extra: &[CullView]| {
            for _ in 0..2 {
                let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
                culler.encode(&mut enc);
                queue.submit(Some(enc.finish()));
            }
            for (v, cv) in std::iter::once(view).chain(extra).enumerate() {
                assert_view_matches(culler, &device, &queue, &list, v as u32, cv);
                assert!(!list.cpu_visible_set(cv).is_empty(), "view {v} empty");
            }
        };
        check(&culler, &view, &extra);
        // Same records, other views (props: records once, views per frame).
        let mut cam2 = cam.clone();
        cam2.distance = 320.0;
        cam2.yaw = 1.4;
        let view2 = CullView::new(&cam2.view_proj_matrix(), cam2.eye_position());
        // Every view measures LOD distances from the main eye (GPU: `P.eye`).
        let extra2: Vec<CullView> = extra[..2].iter().map(|v| CullView { eye: view2.eye, ..*v }).collect();
        culler.set_views(&device, &queue, &view2, &extra2);
        assert_eq!(culler.views(), 3);
        check(&culler, &view2, &extra2);
    }

    fn near_boundary(r: &CullRecord, view: &CullView) -> bool {
        let c = [r.sphere[0], r.sphere[1], r.sphere[2]];
        let rad = r.sphere[3];
        let eps = 1e-3 * (1.0 + c.iter().map(|v| v.abs()).fold(0.0, f32::max));
        if rad >= 0.0 && view.planes.iter().any(|p| (p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] + rad).abs() < eps)
        {
            return true;
        }
        let d = [c[0] - view.eye[0], c[1] - view.eye[1], c[2] - view.eye[2]];
        let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let n = LodChain { lod: r.lod, cut: r.cut }.levels().max(1);
        let near = |x: f32, edge: f32| (x - edge).abs() < edge * 1e-4 + 1e-3;
        for (i, &cut) in r.cut[..n].iter().enumerate() {
            if cut >= NEVER {
                continue;
            }
            let x = if i + 1 == n { dist } else { dist * view.lod_scale };
            if near(x, cut * (1.0 - LOD_BAND)) || near(x, cut * (1.0 + LOD_BAND)) || near(x, cut) {
                return true;
            }
        }
        false
    }
}
