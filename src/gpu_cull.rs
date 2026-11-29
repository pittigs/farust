//! Phase 74: GPU-driven frustum + LOD culling of unit / wreck / projectile mesh instances.
//!
//! The frame builder emits one flat [`UnitDrawList`]: every candidate instance with its cull
//! sphere and LOD batch pair. Two consumers produce the same visible set from it:
//! - [`GpuCuller`] (compute shader): tests each record against the six view-frustum planes,
//!   picks LOD0 / LOD1 by eye distance, appends it to its batch region with an atomic counter
//!   and the draws read the counts via `draw_indexed_indirect` (no CPU readback);
//! - [`UnitDrawList::cpu_cull`]: the fallback for adapters without compute shaders or
//!   indirect execution, same predicate on the CPU, feeding classic instanced draws.

use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};

use crate::viewer::{GpuMeshTemplate, GpuUnitInstance};

/// One candidate instance: the instance data plus cull sphere and LOD batches (128 bytes,
/// same layout as the WGSL `Record`).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub(crate) struct CullRecord {
    pub inst: GpuUnitInstance,
    /// `xyz` = sphere centre (also the LOD distance origin), `w` = radius; `w < 0` = never culled.
    pub sphere: [f32; 4],
    /// `x` = LOD0 batch, `y` = LOD1 batch (`== x` without LOD1), `z` = LOD1 cutoff² (`f32` bits).
    pub lod: [u32; 4],
}

/// Sphere radius meaning "always drawn" (death clips, construction ghosts, projectiles).
pub(crate) const ALWAYS_VISIBLE: f32 = -1.0;

/// LOD0 batch of an empty slot (a unit drawn as icon / blip / not at all): never drawn.
pub(crate) const DEAD_BATCH: u32 = u32::MAX;

/// An empty record slot (see [`DEAD_BATCH`]).
pub(crate) const DEAD_RECORD: CullRecord = CullRecord {
    inst: GpuUnitInstance {
        row0: [0.0; 4],
        row1: [0.0; 4],
        row2: [0.0; 4],
        team_color: [0.0; 4],
        flags: [0.0; 4],
        extra: [0.0; 4],
    },
    sphere: [0.0; 4],
    lod: [DEAD_BATCH, DEAD_BATCH, 0, 0],
};

/// The per-frame candidate instances and their batch keys (template ids).
#[derive(Debug, Default, Clone)]
pub(crate) struct UnitDrawList {
    pub keys: Vec<String>,
    key_index: HashMap<String, u32>,
    pub records: Vec<CullRecord>,
}

/// Normalized frustum planes + eye: the cull inputs shared by the CPU and GPU paths.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CullView {
    pub planes: [[f32; 4]; 6],
    pub eye: [f32; 3],
}

impl CullView {
    pub(crate) fn new(view_proj: &[[f32; 4]; 4], eye: [f32; 3]) -> Self {
        Self { planes: crate::viewer::Frustum::from_view_proj(view_proj).planes(), eye }
    }

    /// `true` unless the sphere lies completely outside one plane (same test as [`Self::classify`]).
    #[inline]
    pub(crate) fn sphere_visible(&self, c: [f32; 3], r: f32) -> bool {
        self.planes.iter().all(|p| p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] >= -r)
    }

    /// The shared predicate: `Some(batch)` when `r` is drawn this frame.
    #[inline]
    pub(crate) fn classify(&self, r: &CullRecord) -> Option<u32> {
        if r.lod[0] == DEAD_BATCH {
            return None;
        }
        let c = [r.sphere[0], r.sphere[1], r.sphere[2]];
        let rad = r.sphere[3];
        if rad >= 0.0 {
            for p in &self.planes {
                if p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] < -rad {
                    return None;
                }
            }
        }
        if r.lod[1] != r.lod[0] {
            let d = [c[0] - self.eye[0], c[1] - self.eye[1], c[2] - self.eye[2]];
            if d[0] * d[0] + d[1] * d[1] + d[2] * d[2] > f32::from_bits(r.lod[2]) {
                return Some(r.lod[1]);
            }
        }
        Some(r.lod[0])
    }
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

    /// Appends a culled candidate with an optional LOD1 batch beyond `lod_cutoff_sq`.
    #[cfg_attr(not(test), allow(dead_code))] // the frame builder writes records in parallel chunks
    pub(crate) fn push(
        &mut self,
        inst: GpuUnitInstance,
        center: [f32; 3],
        radius: f32,
        lod0: u32,
        lod1: Option<(u32, f32)>,
    ) {
        self.records.push(make_record(inst, center, radius, lod0, lod1));
    }

    /// Appends an instance that is never culled (keeps the pre-Phase-74 behaviour for death
    /// clips, construction ghosts and projectile meshes).
    pub(crate) fn push_always(&mut self, key: &str, inst: GpuUnitInstance) {
        let b = self.batch(key);
        self.push_always_in(b, inst);
    }

    /// [`Self::push_always`] into batch `b` (from [`Self::batch`]).
    pub(crate) fn push_always_in(&mut self, b: u32, inst: GpuUnitInstance) {
        let c = [inst.row0[3], inst.row1[3], inst.row2[3]];
        self.records.push(make_record(inst, c, ALWAYS_VISIBLE, b, None));
    }

    /// Re-targets `records[range]`, built against `local_keys` (a worker's private batch
    /// table), to this list's batches. Dead slots stay dead.
    pub(crate) fn remap_range(&mut self, range: std::ops::Range<usize>, local_keys: &[String]) {
        let map: Vec<u32> = local_keys.iter().map(|k| self.batch(k)).collect();
        for r in &mut self.records[range] {
            if r.lod[0] != DEAD_BATCH {
                r.lod[0] = map[r.lod[0] as usize];
                r.lod[1] = map[r.lod[1] as usize];
            }
        }
    }

    /// CPU fallback: the visible instances per batch (record order kept within a batch).
    pub(crate) fn cpu_cull(&self, view: &CullView) -> Vec<Vec<GpuUnitInstance>> {
        let mut out: Vec<Vec<GpuUnitInstance>> = vec![Vec::new(); self.keys.len()];
        for r in &self.records {
            if let Some(b) = view.classify(r) {
                out[b as usize].push(r.inst);
            }
        }
        out
    }

    /// `(record index, batch)` of every visible record, sorted (for path comparisons).
    #[allow(dead_code)] // tests and `bench-render --verify-cull`
    pub(crate) fn cpu_visible_set(&self, view: &CullView) -> Vec<(u32, u32)> {
        let mut v: Vec<(u32, u32)> =
            self.records.iter().enumerate().filter_map(|(i, r)| view.classify(r).map(|b| (i as u32, b))).collect();
        v.sort_unstable();
        v
    }
}

pub(crate) fn make_record(
    inst: GpuUnitInstance,
    center: [f32; 3],
    radius: f32,
    lod0: u32,
    lod1: Option<(u32, f32)>,
) -> CullRecord {
    let (l1, cut) = lod1.unwrap_or((lod0, f32::INFINITY));
    CullRecord { inst, sphere: [center[0], center[1], center[2], radius], lod: [lod0, l1, cut.to_bits(), 0] }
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
const RECORD_BYTES: u64 = std::mem::size_of::<CullRecord>() as u64;
const INST_BYTES: u64 = std::mem::size_of::<GpuUnitInstance>() as u64;
const ARGS_BYTES: u64 = 20;

const CULL_WGSL: &str = r#"
struct Inst { r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>, tc: vec4<f32>, fl: vec4<f32>, ex: vec4<f32> };
struct Record { inst: Inst, sphere: vec4<f32>, lod: vec4<u32> };
struct Params { planes: array<vec4<f32>, 6>, eye: vec4<f32>, count: vec4<u32> };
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

@compute @workgroup_size(64)
fn cs_cull(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= P.count.x) {
        return;
    }
    if (records[i].lod.x == 0xffffffffu) {
        return;
    }
    let c = records[i].sphere.xyz;
    let r = records[i].sphere.w;
    if (r >= 0.0) {
        for (var k = 0u; k < 6u; k = k + 1u) {
            let p = P.planes[k];
            if (p.x * c.x + p.y * c.y + p.z * c.z + p.w < -r) {
                return;
            }
        }
    }
    let lod = records[i].lod;
    var b = lod.x;
    if (lod.y != lod.x) {
        let d = c - P.eye.xyz;
        if (d.x * d.x + d.y * d.y + d.z * d.z > bitcast<f32>(lod.z)) {
            b = lod.y;
        }
    }
    let slot = atomicAdd(&args[b].instance_count, 1u);
    let o = bases[b] + slot;
    out_inst[o] = records[i].inst;
    out_src[o] = i;
}
"#;

/// Phase 75: the main view plus up to [`MAX_SHADOW_VIEWS`] shadow cascades in one dispatch.
/// Each record's LOD comes from the main eye (casters use the mesh the view shows); every view
/// appends into its own copy of the batch regions and draw args. With only the main view the
/// original single-view shader ([`CULL_WGSL`]) runs.
const MULTI_CULL_WGSL: &str = r#"
struct Inst { r0: vec4<f32>, r1: vec4<f32>, r2: vec4<f32>, tc: vec4<f32>, fl: vec4<f32>, ex: vec4<f32> };
struct Record { inst: Inst, sphere: vec4<f32>, lod: vec4<u32> };
struct Params {
    planes: array<vec4<f32>, 6>,
    eye: vec4<f32>,
    count: vec4<u32>,
    shadow_planes: array<vec4<f32>, 30>,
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

fn plane(v: u32, k: u32) -> vec4<f32> {
    if (v == 0u) {
        return P.planes[k];
    }
    return P.shadow_planes[(v - 1u) * 6u + k];
}

@compute @workgroup_size(64)
fn cs_cull(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= P.count.x) {
        return;
    }
    if (records[i].lod.x == 0xffffffffu) {
        return;
    }
    let c = records[i].sphere.xyz;
    let r = records[i].sphere.w;
    let lod = records[i].lod;
    var b = lod.x;
    if (lod.y != lod.x) {
        let d = c - P.eye.xyz;
        if (d.x * d.x + d.y * d.y + d.z * d.z > bitcast<f32>(lod.z)) {
            b = lod.y;
        }
    }
    let nb = P.count.y;
    let views = P.count.z;
    let slots = P.count.w;
    for (var v = 0u; v < views; v = v + 1u) {
        var vis = true;
        if (r >= 0.0) {
            for (var k = 0u; k < 6u; k = k + 1u) {
                let p = plane(v, k);
                if (p.x * c.x + p.y * c.y + p.z * c.z + p.w < -r) {
                    vis = false;
                    break;
                }
            }
        }
        if (vis) {
            let slot = atomicAdd(&args[v * nb + b].instance_count, 1u);
            let o = v * slots + bases[b] + slot;
            out_inst[o] = records[i].inst;
            out_src[o] = i;
        }
    }
}
"#;

/// Uniform of both cull shaders: the single-view shader reads the prefix up to `count`.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct CullParams {
    planes: [[f32; 4]; 6],
    eye: [f32; 4],
    /// `x` = records, `y` = batches, `z` = views (main + shadow), `w` = slots per view.
    count: [u32; 4],
    shadow_planes: [[f32; 4]; 6 * MAX_SHADOW_VIEWS],
}

/// One indirect draw: template buffers, material, output region `[base, base + cap)`.
pub(crate) struct IndirectBatch {
    pub vertex_buf: wgpu::Buffer,
    pub index_buf: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    pub batch: u32,
    pub base: u32,
    pub cap: u32,
}

/// Readback of a GPU cull: sorted `(record index, batch)` visible set + per-batch counts.
pub(crate) type CullReadback = (Vec<(u32, u32)>, Vec<u32>);

/// Compute pipeline + grow-only buffers for GPU culling.
pub(crate) struct GpuCuller {
    pipeline: wgpu::ComputePipeline,
    /// Phase 75: main view + shadow cascades (used when [`Self::views`] > 1).
    multi_pipeline: wgpu::ComputePipeline,
    bgl: wgpu::BindGroupLayout,
    params_buf: wgpu::Buffer,
    records_buf: wgpu::Buffer,
    bases_buf: wgpu::Buffer,
    args_buf: wgpu::Buffer,
    /// This frame's draw args with zero instance counts, copied over `args_buf` by every
    /// [`GpuCuller::encode`] so re-encoding a frame (snapshots, redraws) never double-counts.
    args_init_buf: wgpu::Buffer,
    out_buf: wgpu::Buffer,
    out_src_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    record_count: u32,
    batch_count: u32,
    /// Output slots per view.
    out_slots: u32,
    /// Views culled by the last upload (1 = main view only).
    views: u32,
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
        let multi_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("unit_cull_multi_cs"),
            source: wgpu::ShaderSource::Wgsl(MULTI_CULL_WGSL.into()),
        });
        let multi_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("unit_cull_multi_pipeline"),
            layout: Some(&layout),
            module: &multi_shader,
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
            multi_pipeline,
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

    /// Uploads this frame's records, batch regions and zeroed draw args. `template_of(batch)`
    /// returns the mesh template of a batch key (batches without one get a region but no draw).
    /// `shadow` (Phase 75, at most [`MAX_SHADOW_VIEWS`]) are culled as extra views `1..`: only
    /// their planes are used, the LOD always follows `view.eye`.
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
        let shadow = &shadow[..shadow.len().min(MAX_SHADOW_VIEWS)];
        let views = 1 + shadow.len() as u64;
        let n_batches = list.keys.len();
        // Region capacity per batch: every record that may land there (LOD0 or LOD1).
        let mut caps = vec![0u32; n_batches];
        for r in list.records.iter().filter(|r| r.lod[0] != DEAD_BATCH) {
            caps[r.lod[0] as usize] += 1;
            if r.lod[1] != r.lod[0] {
                caps[r.lod[1] as usize] += 1;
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
                    batch: b as u32,
                    base: total,
                    cap: caps[b],
                });
            }
            total += caps[b];
        }

        let all_args: Vec<[u32; 5]> = (0..views).flat_map(|_| args.iter().copied()).collect();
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
        grow(
            &mut self.args_buf,
            views * n_batches as u64 * ARGS_BYTES,
            "unit_cull_args",
            wgpu::BufferUsages::INDIRECT,
            &mut regrow,
        );
        // Not bound by the shader: no bind group rebuild needed.
        let mut init_regrow = false;
        grow(
            &mut self.args_init_buf,
            views * n_batches as u64 * ARGS_BYTES,
            "unit_cull_args_init",
            wgpu::BufferUsages::empty(),
            &mut init_regrow,
        );
        grow(
            &mut self.out_buf,
            views * u64::from(total) * INST_BYTES,
            "unit_cull_out",
            wgpu::BufferUsages::VERTEX,
            &mut regrow,
        );
        grow(
            &mut self.out_src_buf,
            views * u64::from(total) * 4,
            "unit_cull_out_src",
            wgpu::BufferUsages::empty(),
            &mut regrow,
        );
        if regrow {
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
        if !list.records.is_empty() {
            write_segments(queue, &self.records_buf, 0, &[bytemuck::cast_slice(&list.records)], pool);
        }
        if n_batches > 0 {
            queue.write_buffer(&self.bases_buf, 0, bytemuck::cast_slice(&bases));
            queue.write_buffer(&self.args_init_buf, 0, bytemuck::cast_slice(&all_args));
        }
        let mut shadow_planes = [[0.0_f32; 4]; 6 * MAX_SHADOW_VIEWS];
        for (k, v) in shadow.iter().enumerate() {
            shadow_planes[k * 6..k * 6 + 6].copy_from_slice(&v.planes);
        }
        let (z, w) = if views > 1 { (views as u32, total) } else { (0, 0) };
        let params = CullParams {
            planes: view.planes,
            eye: [view.eye[0], view.eye[1], view.eye[2], 0.0],
            count: [list.records.len() as u32, n_batches as u32, z, w],
            shadow_planes,
        };
        queue.write_buffer(&self.params_buf, 0, bytemuck::bytes_of(&params));
        self.record_count = list.records.len() as u32;
        self.batch_count = n_batches as u32;
        self.out_slots = total;
        self.views = views as u32;
        self.bases = bases;
        self.caps = caps;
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
        cpass.set_pipeline(if self.views > 1 { &self.multi_pipeline } else { &self.pipeline });
        cpass.set_bind_group(0, &self.bind_group, &[]);
        cpass.dispatch_workgroups(self.record_count.div_ceil(CULL_WORKGROUP), 1, 1);
    }

    /// Binds batch `d`'s mesh + instance region and issues its indirect draw.
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>, d: &IndirectBatch) {
        self.draw_view(pass, d, 0);
    }

    /// [`Self::draw`] for view `v` (`0` = main view, `1..` = shadow cascades of the last upload).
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

    /// Views culled by the last upload (main view + shadow cascades).
    pub(crate) fn views(&self) -> u32 {
        self.views
    }

    /// Blocking readback of the last cull: `(record index, batch)` of every visible record,
    /// sorted, plus the per-batch counts. Tests and `bench-render` statistics only.
    pub(crate) fn read_visible(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> CullReadback {
        self.read_visible_view(device, queue, 0)
    }

    /// [`Self::read_visible`] of view `v` (`0` = main view, `1..` = shadow cascades).
    pub(crate) fn read_visible_view(&self, device: &wgpu::Device, queue: &wgpu::Queue, v: u32) -> CullReadback {
        let nb = u64::from(self.batch_count);
        let slots = u64::from(self.out_slots);
        if nb == 0 || v >= self.views {
            return (Vec::new(), Vec::new());
        }
        let args_off = u64::from(v) * nb * ARGS_BYTES;
        let src_off = u64::from(v) * slots * 4;
        let args_bytes = nb * ARGS_BYTES;
        let rb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("unit_cull_readback"),
            size: args_bytes + slots * 4,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("cull_rb") });
        enc.copy_buffer_to_buffer(&self.args_buf, args_off, &rb, 0, args_bytes);
        if slots > 0 {
            enc.copy_buffer_to_buffer(&self.out_src_buf, src_off, &rb, args_bytes, slots * 4);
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
        let mut vis = Vec::new();
        for (b, &n) in counts.iter().enumerate() {
            let base = self.bases[b] as usize;
            let n = (n as usize).min(self.caps[b] as usize);
            vis.extend(src[base..base + n].iter().map(|&s| (s, b as u32)));
        }
        drop(data);
        rb.unmap();
        vis.sort_unstable();
        (vis, counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inst_at(p: [f32; 3], tag: f32) -> GpuUnitInstance {
        GpuUnitInstance::from_pos_yaw_scale(p, 0.3, 0.0, 1.0, [tag, 0.0, 0.0, 1.0], [0.0; 4])
    }

    /// Deterministic scatter of records around a camera, with LOD pairs and always-visible ones.
    fn sample_list(n: usize) -> (UnitDrawList, CullView) {
        let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
        cam.target = [256.0, 20.0, 256.0];
        cam.distance = 150.0;
        cam.yaw = 0.5;
        cam.pitch = 0.8;
        let view = CullView::new(&cam.view_proj_matrix(), cam.eye_position());
        let mut list = UnitDrawList::default();
        let keys = ["UEL0201", "UEL0201#lod1", "URL0107", "URL0107#lod1", "UAL0101", "wreck"];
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
            let inst = inst_at(p, i as f32);
            let r = 1.0 + rnd() * 6.0;
            match i % 4 {
                0 => list.push(inst, p, r, ids[0], Some((ids[1], 140.0 * 140.0))),
                1 => list.push(inst, p, r, ids[2], Some((ids[3], 90.0 * 90.0))),
                2 => list.push(inst, p, r, ids[4], None),
                _ => {
                    if i % 32 == 7 {
                        list.records.push(DEAD_RECORD);
                    } else if i % 64 == 3 {
                        list.push_always("proj#shell", inst);
                    } else {
                        list.push(inst, p, r, ids[5], None);
                    }
                }
            }
        }
        (list, view)
    }

    #[test]
    fn cpu_cull_matches_classify_and_lod_split() {
        let (list, view) = sample_list(4000);
        let per_batch = list.cpu_cull(&view);
        let set = list.cpu_visible_set(&view);
        assert_eq!(per_batch.iter().map(Vec::len).sum::<usize>(), set.len());
        // Some records are culled, some drawn at each LOD, and always-visible ones survive.
        assert!(set.len() > 200 && set.len() < 4000, "visible {}", set.len());
        let lod0 = list.batch_index("UEL0201").unwrap();
        let lod1 = list.batch_index("UEL0201#lod1").unwrap();
        assert!(set.iter().any(|&(_, b)| b == lod0) && set.iter().any(|&(_, b)| b == lod1));
        let always = list.records.iter().filter(|r| r.sphere[3] < 0.0).count();
        let proj = list.batch_index("proj#shell").unwrap();
        assert_eq!(set.iter().filter(|&&(_, b)| b == proj).count(), always);
    }

    /// Phase 74 exit check: the compute shader and the CPU fallback produce the same visible
    /// set (record + LOD batch). Skips without a GPU adapter or compute/indirect support.
    #[test]
    fn gpu_cull_matches_cpu_fallback_visible_set() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("skipping gpu_cull test: no GPU adapter");
            return;
        };
        if !CullSupport::of(&adapter).gpu {
            eprintln!("skipping gpu_cull test: adapter lacks compute/indirect");
            return;
        }
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            eprintln!("skipping gpu_cull test: no device");
            return;
        };
        let mut culler = GpuCuller::new(&device);
        for n in [1usize, 63, 64, 65, 5000, 20_000] {
            let (list, view) = sample_list(n);
            // No templates: every batch still owns a region, only the draws list is empty.
            culler.upload(&device, &queue, &list, &view, &[], |_| None, None);
            // Encode the same upload twice (snapshots / redraws re-encode a frame): the second
            // cull must reset the counters instead of appending past each batch region.
            for _ in 0..2 {
                let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
                culler.encode(&mut enc);
                queue.submit(Some(enc.finish()));
            }
            let (gpu_set, counts) = culler.read_visible(&device, &queue);
            let cpu_set = list.cpu_visible_set(&view);
            // Exclude records within float noise of a plane or the LOD cutoff from the strict
            // comparison (FMA / evaluation order may differ between CPU and GPU).
            let marginal = |i: u32| near_boundary(&list.records[i as usize], &view);
            let strict = |s: &[(u32, u32)]| s.iter().copied().filter(|&(i, _)| !marginal(i)).collect::<Vec<_>>();
            assert_eq!(strict(&gpu_set), strict(&cpu_set), "visible sets differ for n={n}");
            let per_batch = list.cpu_cull(&view);
            let diff: usize = per_batch.iter().zip(&counts).map(|(c, &g)| c.len().abs_diff(g as usize)).sum();
            assert!(diff <= list.records.iter().filter(|r| near_boundary(r, &view)).count());
        }
    }

    /// Phase 75: shadow cascades culled in the main view's dispatch match the CPU fallback
    /// per view (LOD from the main eye), and the main view is unaffected by the extra views.
    #[test]
    fn gpu_multi_view_cull_matches_cpu_per_view() {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let Some(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        })) else {
            eprintln!("skipping multi-view cull test: no GPU adapter");
            return;
        };
        if !CullSupport::of(&adapter).gpu {
            eprintln!("skipping multi-view cull test: adapter lacks compute/indirect");
            return;
        }
        let Ok((device, queue)) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        else {
            eprintln!("skipping multi-view cull test: no device");
            return;
        };
        let mut culler = GpuCuller::new(&device);
        let (list, view) = sample_list(12_000);
        let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
        cam.target = [256.0, 20.0, 256.0];
        cam.distance = 150.0;
        cam.yaw = 0.5;
        cam.pitch = 0.8;
        let bounds = crate::shadows::ShadowBounds { min: [0.0, 0.0, 0.0], max: [512.0, 90.0, 512.0] };
        let cfg = crate::shadows::CascadeConfig::for_quality(crate::settings::ShadowQuality::High).unwrap();
        let cascades = crate::shadows::compute_cascades(&cam, [0.4, 0.8, 0.45], &bounds, &cfg);
        let shadow: Vec<CullView> =
            cascades.view_proj[..cascades.count].iter().map(|vp| CullView::new(vp, view.eye)).collect();
        assert_eq!(shadow.len(), 4);
        culler.upload(&device, &queue, &list, &view, &shadow, |_| None, None);
        assert_eq!(culler.views(), 5);
        for _ in 0..2 {
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            culler.encode(&mut enc);
            queue.submit(Some(enc.finish()));
        }
        for (v, cv) in std::iter::once(&view).chain(&shadow).enumerate() {
            let (gpu_set, _) = culler.read_visible_view(&device, &queue, v as u32);
            let cpu_set = list.cpu_visible_set(cv);
            let marginal = |i: u32| near_boundary(&list.records[i as usize], cv);
            let strict = |s: &[(u32, u32)]| s.iter().copied().filter(|&(i, _)| !marginal(i)).collect::<Vec<_>>();
            assert_eq!(strict(&gpu_set), strict(&cpu_set), "view {v}");
            assert!(!cpu_set.is_empty(), "view {v} empty");
        }
    }

    fn near_boundary(r: &CullRecord, view: &CullView) -> bool {
        let c = [r.sphere[0], r.sphere[1], r.sphere[2]];
        let rad = r.sphere[3];
        let eps = 1e-3 * (1.0 + c.iter().map(|v| v.abs()).fold(0.0, f32::max));
        if rad >= 0.0 && view.planes.iter().any(|p| (p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] + rad).abs() < eps)
        {
            return true;
        }
        if r.lod[1] != r.lod[0] {
            let d = [c[0] - view.eye[0], c[1] - view.eye[1], c[2] - view.eye[2]];
            let d2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
            let cut = f32::from_bits(r.lod[2]);
            return (d2 - cut).abs() < cut * 1e-5 + eps;
        }
        false
    }
}
