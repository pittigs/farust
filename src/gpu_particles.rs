//! Phase 78: compute-simulated particle pool.
//!
//! The CPU ([`crate::vfx::VfxSystem`]) still evaluates FA emitter curves and owns slot
//! allocation (per-class budgets, eviction, thinning): it knows every slot's age without
//! readback, because particles only die of age. Each frame it hands over a
//! [`GpuParticleFrame`]: one [`GpuParticle`] record per spawn request, one [`SpawnEntry`] per
//! placed particle (density copies share their request's record and are jittered on the GPU by
//! the same hash as [`crate::vfx::jitter_copy`]) and the steps between them. The pool then
//! runs, in one compute pass:
//!
//! 1. per step: `cs_emit` (scatter the step's entries into their slots) and `cs_integrate`
//!    (age, velocity, drag, gravity / acceleration, position, spin — [`Particle::step`]);
//! 2. `cs_count` (live + inside the frustum, per workgroup), `cs_scan` (one workgroup, exclusive
//!    prefix over the workgroup counts, writes the indirect draw's instance count) and
//!    `cs_write` (local prefix, writes each visible particle's quad — [`Particle::billboard`] —
//!    at its slot-ordered position).
//!
//! The quads are drawn with one `draw_indirect` (6 vertices per instance) through the VFX
//! shader's `vs_particle`, in slot order like the CPU fallback (the scan keeps the order
//! deterministic, no atomic append). Step 1 runs once per upload, step 2 on every encode, so
//! re-encoding a frame is safe.
//!
//! Phase 177: the scans are unrolled workgroup scans without workgroup atomics or barriers
//! inside loops, and a one-time [`self_test_passes`] check falls back to the CPU path when a
//! driver still miscounts (seen on Qualcomm's Vulkan driver).
//!
//! Needs `DownlevelFlags::COMPUTE_SHADERS | INDIRECT_EXECUTION`, 5 storage buffers and 256-wide
//! workgroups (`supported`); otherwise, or with `FARUST_PARTICLES=cpu` /
//! `bench-render --particles cpu`, the CPU fallback integrates and builds the quads.

use bytemuck::{Pod, Zeroable};

use crate::vfx::{Particle, PoolBudgets};

/// GPU particle state (also the spawn record format), 160 bytes.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuParticle {
    pub pos: [f32; 3],
    pub age: f32,
    pub vel: [f32; 3],
    pub lifetime: f32,
    pub accel: [f32; 3],
    pub rotation: f32,
    /// `size_start, size_end, rot_rate, drag`.
    pub size: [f32; 4],
    pub uv_rect: [f32; 4],
    pub ramp: [[f32; 4]; 4],
    pub mode: f32,
    pub tex_layer: u32,
    /// Bit 0: flat (ground-aligned) quad.
    pub flags: u32,
    pub _pad: u32,
}

impl GpuParticle {
    pub fn from_particle(p: &Particle) -> Self {
        Self {
            pos: p.pos,
            age: p.age,
            vel: p.vel,
            lifetime: p.lifetime,
            accel: p.accel,
            rotation: p.rotation,
            size: [p.size_start, p.size_end, p.rot_rate, p.drag],
            uv_rect: p.uv_rect,
            ramp: p.ramp.stops,
            mode: p.mode,
            tex_layer: p.tex_layer,
            flags: u32::from(p.flat),
            _pad: 0,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn to_particle(self) -> Particle {
        Particle {
            pos: self.pos,
            vel: self.vel,
            accel: self.accel,
            drag: self.size[3],
            size_start: self.size[0],
            size_end: self.size[1],
            ramp: crate::effects::ColorRamp { stops: self.ramp },
            age: self.age,
            lifetime: self.lifetime,
            rotation: self.rotation,
            rot_rate: self.size[2],
            mode: self.mode,
            tex_layer: self.tex_layer,
            uv_rect: self.uv_rect,
            flat: self.flags & 1 != 0,
        }
    }
}

/// One placed particle: target slot, its request's record, copy index (`0` = the original,
/// `k > 0` = density copy jittered with `seed`).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct SpawnEntry {
    pub slot: u32,
    pub record: u32,
    pub copy: u32,
    pub seed: u32,
}

/// One visible particle quad written by `cs_write` (per-instance vertex data, 80 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuBillboard {
    pub center: [f32; 3],
    pub mode: f32,
    pub axis_r: [f32; 3],
    pub tex_layer: u32,
    pub axis_u: [f32; 3],
    pub _pad: f32,
    pub color: [f32; 4],
    pub uv: [f32; 4],
}

pub use crate::vfx::GpuParticleFrame;

/// Per-instance vertex layout of [`GpuBillboard`] (`vs_particle`).
pub(crate) fn billboard_instance_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRS: &[wgpu::VertexAttribute] = &[
        wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x3 },
        wgpu::VertexAttribute { offset: 12, shader_location: 1, format: wgpu::VertexFormat::Float32 },
        wgpu::VertexAttribute { offset: 16, shader_location: 2, format: wgpu::VertexFormat::Float32x3 },
        wgpu::VertexAttribute { offset: 28, shader_location: 3, format: wgpu::VertexFormat::Uint32 },
        wgpu::VertexAttribute { offset: 32, shader_location: 4, format: wgpu::VertexFormat::Float32x3 },
        wgpu::VertexAttribute { offset: 48, shader_location: 5, format: wgpu::VertexFormat::Float32x4 },
        wgpu::VertexAttribute { offset: 64, shader_location: 6, format: wgpu::VertexFormat::Float32x4 },
    ];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<GpuBillboard>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: ATTRS,
    }
}

/// What the adapter offers for the compute particle pool (same checks as `gpu_cull`, plus
/// 256-wide workgroups).
pub(crate) fn supported(adapter: &wgpu::Adapter) -> bool {
    let dl = adapter.get_downlevel_capabilities().flags;
    let lim = adapter.limits();
    dl.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS | wgpu::DownlevelFlags::INDIRECT_EXECUTION)
        && lim.max_storage_buffers_per_shader_stage >= 5
        && lim.max_compute_workgroup_size_x >= WORKGROUP
        && lim.max_compute_invocations_per_workgroup >= WORKGROUP
        && u64::from(lim.max_storage_buffer_binding_size) >= u64::from(PoolBudgets::GPU.total()) * PARTICLE_BYTES
}

/// `FARUST_PARTICLES=cpu` forces the CPU fallback (also `bench-render --particles cpu`).
pub(crate) fn gpu_particles_requested() -> bool {
    !std::env::var("FARUST_PARTICLES").is_ok_and(|v| v.trim().eq_ignore_ascii_case("cpu"))
}

/// `FARUST_PARTICLES=gpu-unchecked` keeps the compute pool even if [`self_test_passes`] fails
/// (to reproduce a driver problem in game).
fn self_test_skipped() -> bool {
    std::env::var("FARUST_PARTICLES").is_ok_and(|v| v.trim().eq_ignore_ascii_case("gpu-unchecked"))
}

/// Phase 177: whether the compute pool's count / scan / write compaction gives the right
/// answer on this device. Runs [`GpuParticlePool::self_test`] once per process (the result is
/// cached; a few milliseconds and one blocking readback) and logs one line about it. On a
/// miscount the caller falls back to the CPU particles, as with `FARUST_PARTICLES=cpu`.
pub(crate) fn self_test_passes(pool: &mut GpuParticlePool, device: &wgpu::Device) -> bool {
    static RESULT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *RESULT.get_or_init(|| {
        if self_test_skipped() {
            eprintln!("[gpu] particle self-test skipped (FARUST_PARTICLES=gpu-unchecked)");
            return true;
        }
        let t = std::time::Instant::now();
        match pool.self_test(device) {
            Ok(n) => {
                eprintln!(
                    "[gpu] particle self-test passed ({n} visible quads, {:.1} ms): compute particles on",
                    t.elapsed().as_secs_f64() * 1e3
                );
                true
            }
            Err(e) => {
                eprintln!("[gpu] particle self-test FAILED ({e}): using CPU particles (FARUST_PARTICLES=cpu)");
                false
            }
        }
    })
}

const WORKGROUP: u32 = 256;
const PARTICLE_BYTES: u64 = std::mem::size_of::<GpuParticle>() as u64;
const BILLBOARD_BYTES: u64 = std::mem::size_of::<GpuBillboard>() as u64;
const ENTRY_BYTES: u64 = std::mem::size_of::<SpawnEntry>() as u64;
/// Uniform slots: `0` = draw build (camera), `1..` = pending steps.
const MAX_STEP_SLOTS: usize = 64;
/// `scratch[0..4]` = draw-indirect args, `scratch[4..]` = per-workgroup counts → offsets.
const SCRATCH_HEADER: u64 = 4;

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Pod, Zeroable)]
struct Params {
    dt: f32,
    first: u32,
    count: u32,
    slots: u32,
    groups: u32,
    _p: [u32; 3],
    right: [f32; 4],
    up: [f32; 4],
    planes: [[f32; 4]; 6],
}

pub(crate) const PARTICLE_WGSL: &str = r#"
struct Particle {
    pos: vec3<f32>, age: f32,
    vel: vec3<f32>, lifetime: f32,
    accel: vec3<f32>, rotation: f32,
    size: vec4<f32>,
    uv_rect: vec4<f32>,
    ramp0: vec4<f32>, ramp1: vec4<f32>, ramp2: vec4<f32>, ramp3: vec4<f32>,
    mode: f32, tex_layer: u32, flags: u32, pad: u32,
};
struct Billboard {
    center: vec3<f32>, mode: f32,
    axis_r: vec3<f32>, tex_layer: u32,
    axis_u: vec3<f32>, pad: f32,
    color: vec4<f32>,
    uv: vec4<f32>,
};
struct Entry { slot: u32, record: u32, copy: u32, seed: u32 };
struct Params {
    dt: f32, first: u32, count: u32, slots: u32,
    groups: u32, p0: u32, p1: u32, p2: u32,
    right: vec4<f32>,
    up: vec4<f32>,
    planes: array<vec4<f32>, 6>,
};

@group(0) @binding(0) var<uniform> P: Params;
@group(0) @binding(1) var<storage, read_write> parts: array<Particle>;
@group(0) @binding(2) var<storage, read> records: array<Particle>;
@group(0) @binding(3) var<storage, read> entries: array<Entry>;
@group(0) @binding(4) var<storage, read_write> quads: array<Billboard>;
@group(0) @binding(5) var<storage, read_write> scratch: array<u32>;

fn hash32(x: u32) -> u32 {
    let state = x * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn hash_signed(seed: u32, i: u32) -> f32 {
    return f32(hash32(seed + i) >> 8u) * (2.0 / 16777216.0) - 1.0;
}

// crate::vfx::jitter_copy
fn jitter(p: Particle, seed: u32) -> Particle {
    var q = p;
    let s = max(q.size.x, 0.2);
    q.pos.x = q.pos.x + hash_signed(seed, 0u) * 0.6 * s;
    q.pos.y = q.pos.y + hash_signed(seed, 1u) * 0.3 * s;
    q.pos.z = q.pos.z + hash_signed(seed, 2u) * 0.6 * s;
    let sp = abs(q.vel.x) + abs(q.vel.y) + abs(q.vel.z);
    let k = 1.0 + 0.2 * hash_signed(seed, 3u);
    q.vel.x = q.vel.x * k + hash_signed(seed, 4u) * 0.12 * sp;
    q.vel.y = q.vel.y * k + hash_signed(seed, 5u) * 0.12 * sp;
    q.vel.z = q.vel.z * k + hash_signed(seed, 6u) * 0.12 * sp;
    q.size.x = q.size.x * (1.0 + 0.15 * hash_signed(seed, 7u));
    q.size.y = q.size.y * (1.0 + 0.15 * hash_signed(seed, 8u));
    q.rotation = q.rotation + hash_signed(seed, 9u) * 3.14159274;
    q.size.z = q.size.z * (1.0 + 0.25 * hash_signed(seed, 10u));
    return q;
}

fn ramp_sample(p: Particle, t: f32) -> vec4<f32> {
    if (t <= 0.0) { return p.ramp0; }
    if (t >= 1.0) { return p.ramp3; }
    let s = t * 3.0;
    let idx = min(u32(floor(s)), 2u);
    let frac = s - f32(idx);
    var a = p.ramp0;
    var b = p.ramp1;
    if (idx == 1u) { a = p.ramp1; b = p.ramp2; }
    if (idx == 2u) { a = p.ramp2; b = p.ramp3; }
    return a + (b - a) * frac;
}

// crate::vfx::billboard_visible (live particles only). Takes the fields, not the `Particle`
// struct: Qualcomm's Vulkan driver (Adreno X1-85, 31.0.76.0) reads wrong `age` / `lifetime` /
// `size` from a struct passed by value here, so dead particles counted as visible
// (Phase 177 laptop re-test; the scan itself was correct).
fn visible(pos: vec3<f32>, age: f32, lifetime: f32, size: vec4<f32>) -> bool {
    if (!(age < lifetime)) { return false; }
    var t = 1.0;
    if (lifetime > 1e-5) { t = clamp(age / lifetime, 0.0, 1.0); }
    let half = 0.5 * (size.x + (size.y - size.x) * t);
    let r = abs(half) * 1.4143 + 0.05;
    for (var k = 0u; k < 6u; k = k + 1u) {
        let pl = P.planes[k];
        if (dot(pl.xyz, pos) + pl.w < -r) { return false; }
    }
    return true;
}

// crate::vfx::Particle::billboard
fn billboard(p: Particle) -> Billboard {
    var t = 1.0;
    if (p.lifetime > 1e-5) { t = clamp(p.age / p.lifetime, 0.0, 1.0); }
    let half = 0.5 * (p.size.x + (p.size.y - p.size.x) * t);
    var br = P.right.xyz * half;
    var bu = P.up.xyz * half;
    if ((p.flags & 1u) != 0u) {
        br = vec3<f32>(half, 0.0, 0.0);
        bu = vec3<f32>(0.0, 0.0, half);
    }
    var ar = br;
    var au = bu;
    if (abs(p.rotation) > 1e-4) {
        let sr = sin(p.rotation);
        let cr = cos(p.rotation);
        ar = br * cr + bu * sr;
        au = -br * sr + bu * cr;
    }
    var b: Billboard;
    b.center = p.pos;
    b.mode = p.mode;
    b.axis_r = ar;
    b.tex_layer = p.tex_layer;
    b.axis_u = au;
    b.pad = 0.0;
    b.color = ramp_sample(p, t);
    b.uv = p.uv_rect;
    return b;
}

@compute @workgroup_size(256)
fn cs_emit(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= P.count) { return; }
    let e = entries[P.first + i];
    var p = records[e.record];
    if (e.copy > 0u) { p = jitter(p, e.seed); }
    parts[e.slot] = p;
}

// crate::vfx::Particle::step
@compute @workgroup_size(256)
fn cs_integrate(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= P.slots || P.dt <= 0.0) { return; }
    var p = parts[i];
    if (!(p.age < p.lifetime)) { return; }
    let dt = P.dt;
    p.age = p.age + dt;
    if (p.age >= p.lifetime) {
        parts[i].age = p.age;
        return;
    }
    p.vel = p.vel + p.accel * dt;
    if (p.size.w > 0.0) {
        p.vel = p.vel * max(1.0 - p.size.w * dt, 0.0);
    }
    p.pos = p.pos + p.vel * dt;
    p.rotation = p.rotation + p.size.z * dt;
    parts[i] = p;
}

// Workgroup scans: Hillis-Steele over `sh`, unrolled (no barrier inside a loop) and without
// workgroup atomics. Every barrier sits in uniform control flow (the callers invoke
// `block_scan` unconditionally from every invocation), and nothing depends on the subgroup
// size. The earlier shape (barriers inside a uniform-bound `for`, `atomicAdd` on a workgroup
// counter) was valid WGSL too. The Adreno Vulkan miscount first blamed on it was in fact
// `visible()` reading a by-value struct wrongly (see there and docs/PLAN.md Phase 177).
var<workgroup> sh: array<u32, 256>;

fn scan_step(li: u32, off: u32) {
    var t = 0u;
    if (li >= off) { t = sh[li - off]; }
    workgroupBarrier();
    sh[li] = sh[li] + t;
    workgroupBarrier();
}

// Inclusive prefix sum of `v` over the workgroup's 256 invocations (`li` = local index).
fn block_scan(li: u32, v: u32) -> u32 {
    sh[li] = v;
    workgroupBarrier();
    scan_step(li, 1u);
    scan_step(li, 2u);
    scan_step(li, 4u);
    scan_step(li, 8u);
    scan_step(li, 16u);
    scan_step(li, 32u);
    scan_step(li, 64u);
    scan_step(li, 128u);
    return sh[li];
}

@compute @workgroup_size(256)
fn cs_count(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) li: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    var vis = 0u;
    if (gid.x < P.slots) {
        let q = parts[gid.x];
        if (visible(q.pos, q.age, q.lifetime, q.size)) { vis = 1u; }
    }
    let total = block_scan(li, vis);
    if (li == 255u) { scratch[4u + wid.x] = total; }
}

// One workgroup: exclusive prefix over the `P.groups` workgroup counts. Invocation `li` owns
// the contiguous run `[li * per, li * per + per)` (serial loops without barriers), so any
// group count works with a single block scan.
@compute @workgroup_size(256)
fn cs_scan(@builtin(local_invocation_index) li: u32) {
    let n = P.groups;
    let per = (n + 255u) / 256u;
    let start = min(li * per, n);
    let end = min(start + per, n);
    var sum = 0u;
    for (var i = start; i < end; i = i + 1u) { sum = sum + scratch[4u + i]; }
    let incl = block_scan(li, sum);
    var run = incl - sum;
    for (var i = start; i < end; i = i + 1u) {
        let v = scratch[4u + i];
        scratch[4u + i] = run;
        run = run + v;
    }
    if (li == 255u) {
        scratch[0] = 6u;
        scratch[1] = incl;
        scratch[2] = 0u;
        scratch[3] = 0u;
    }
}

@compute @workgroup_size(256)
fn cs_write(
    @builtin(global_invocation_id) gid: vec3<u32>,
    @builtin(local_invocation_index) li: u32,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let i = gid.x;
    var vis = 0u;
    var p: Particle;
    if (i < P.slots) {
        p = parts[i];
        if (visible(p.pos, p.age, p.lifetime, p.size)) { vis = 1u; }
    }
    let incl = block_scan(li, vis);
    if (vis == 1u) {
        quads[scratch[4u + wid.x] + incl - 1u] = billboard(p);
    }
}
"#;

struct Pipelines {
    emit: wgpu::ComputePipeline,
    integrate: wgpu::ComputePipeline,
    count: wgpu::ComputePipeline,
    scan: wgpu::ComputePipeline,
    write: wgpu::ComputePipeline,
}

/// Spawns uploaded but not yet encoded (an upload without an encode in between appends).
#[derive(Default)]
struct Pending {
    records: Vec<GpuParticle>,
    entries: Vec<SpawnEntry>,
    /// `(first entry, count, dt)` per step.
    steps: Vec<(u32, u32, f32)>,
    clear: bool,
}

/// The compute particle pool (see the module docs).
pub(crate) struct GpuParticlePool {
    capacity: u32,
    pipes: Pipelines,
    bgl: wgpu::BindGroupLayout,
    bind_group: wgpu::BindGroup,
    params_buf: wgpu::Buffer,
    param_stride: u64,
    particles_buf: wgpu::Buffer,
    records_buf: wgpu::Buffer,
    entries_buf: wgpu::Buffer,
    quads_buf: wgpu::Buffer,
    scratch_buf: wgpu::Buffer,
    epoch: u64,
    pending: std::cell::RefCell<Pending>,
    queue: wgpu::Queue,
}

fn storage_buf(device: &wgpu::Device, label: &str, size: u64, extra: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(label),
        size: size.max(256),
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC | extra,
        mapped_at_creation: false,
    })
}

impl GpuParticlePool {
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let capacity = PoolBudgets::GPU.total();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("particle_cs"),
            source: wgpu::ShaderSource::Wgsl(PARTICLE_WGSL.into()),
        });
        let entry = |binding: u32, ty: wgpu::BufferBindingType, dynamic: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: dynamic,
                min_binding_size: if dynamic {
                    wgpu::BufferSize::new(std::mem::size_of::<Params>() as u64)
                } else {
                    None
                },
            },
            count: None,
        };
        let ro = wgpu::BufferBindingType::Storage { read_only: true };
        let rw = wgpu::BufferBindingType::Storage { read_only: false };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("particle_bgl"),
            entries: &[
                entry(0, wgpu::BufferBindingType::Uniform, true),
                entry(1, rw, false),
                entry(2, ro, false),
                entry(3, ro, false),
                entry(4, rw, false),
                entry(5, rw, false),
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("particle_pl"),
            bind_group_layouts: &[&bgl],
            push_constant_ranges: &[],
        });
        let pipe = |entry_point: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&layout),
                module: &shader,
                entry_point: Some(entry_point),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let pipes = Pipelines {
            emit: pipe("cs_emit"),
            integrate: pipe("cs_integrate"),
            count: pipe("cs_count"),
            scan: pipe("cs_scan"),
            write: pipe("cs_write"),
        };
        let align = u64::from(device.limits().min_uniform_buffer_offset_alignment).max(256);
        let param_stride = (std::mem::size_of::<Params>() as u64).div_ceil(align) * align;
        let params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("particle_params"),
            size: param_stride * (MAX_STEP_SLOTS as u64 + 1),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let cap = u64::from(capacity);
        let groups = u64::from(capacity.div_ceil(WORKGROUP));
        let particles_buf = storage_buf(device, "particle_state", cap * PARTICLE_BYTES, wgpu::BufferUsages::empty());
        let records_buf = storage_buf(device, "particle_records", 1024 * PARTICLE_BYTES, wgpu::BufferUsages::empty());
        let entries_buf = storage_buf(device, "particle_entries", 2048 * ENTRY_BYTES, wgpu::BufferUsages::empty());
        let quads_buf = storage_buf(device, "particle_quads", cap * BILLBOARD_BYTES, wgpu::BufferUsages::VERTEX);
        let scratch_buf =
            storage_buf(device, "particle_scratch", (SCRATCH_HEADER + groups) * 4, wgpu::BufferUsages::INDIRECT);
        let bind_group = Self::make_bind_group(
            device,
            &bgl,
            &params_buf,
            &particles_buf,
            &records_buf,
            &entries_buf,
            &quads_buf,
            &scratch_buf,
        );
        Self {
            capacity,
            pipes,
            bgl,
            bind_group,
            params_buf,
            param_stride,
            particles_buf,
            records_buf,
            entries_buf,
            quads_buf,
            scratch_buf,
            epoch: 0,
            pending: std::cell::RefCell::new(Pending { clear: true, ..Pending::default() }),
            queue: queue.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)] // one buffer per binding
    fn make_bind_group(
        device: &wgpu::Device,
        bgl: &wgpu::BindGroupLayout,
        params: &wgpu::Buffer,
        particles: &wgpu::Buffer,
        records: &wgpu::Buffer,
        entries: &wgpu::Buffer,
        quads: &wgpu::Buffer,
        scratch: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        fn whole(binding: u32, b: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
            wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("particle_bg"),
            layout: bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: params,
                        offset: 0,
                        size: wgpu::BufferSize::new(std::mem::size_of::<Params>() as u64),
                    }),
                },
                whole(1, particles),
                whole(2, records),
                whole(3, entries),
                whole(4, quads),
                whole(5, scratch),
            ],
        })
    }

    fn groups(&self) -> u32 {
        self.capacity.div_ceil(WORKGROUP)
    }

    /// Takes one frame of spawns (appended to any not yet encoded) and this frame's camera.
    pub(crate) fn upload(
        &mut self,
        device: &wgpu::Device,
        frame: GpuParticleFrame,
        cam_right: [f32; 3],
        cam_up: [f32; 3],
        planes: &[[f32; 4]; 6],
    ) {
        let pending = self.pending.get_mut();
        if frame.epoch != self.epoch {
            // The CPU pool was reset: drop older spawns, clear every slot first.
            self.epoch = frame.epoch;
            *pending = Pending { clear: true, ..Pending::default() };
        }
        let rec_base = pending.records.len() as u32;
        let entry_base = pending.entries.len() as u32;
        if pending.records.is_empty() && pending.entries.is_empty() {
            // Common case (every upload is encoded): take the vectors, no copy.
            pending.records = frame.records;
            pending.entries = frame.entries;
        } else {
            pending.records.extend_from_slice(&frame.records);
            pending.entries.extend(frame.entries.iter().map(|e| SpawnEntry { record: e.record + rec_base, ..*e }));
        }
        let mut prev = 0u32;
        for &(end, dt) in &frame.steps {
            let first = entry_base + prev;
            let count = end - prev;
            prev = end;
            let full = pending.steps.len() >= MAX_STEP_SLOTS;
            match pending.steps.last_mut() {
                // Out of uniform slots (many uploads without an encode): merge into the last step.
                Some(last) if full => {
                    last.1 += count;
                    last.2 += dt.max(0.0);
                }
                _ => pending.steps.push((first, count, dt)),
            }
        }
        let pending = self.pending.get_mut();
        let grow = |buf: &mut wgpu::Buffer, need: u64, label: &str| -> bool {
            if buf.size() >= need {
                return false;
            }
            *buf = storage_buf(device, label, need.next_power_of_two(), wgpu::BufferUsages::empty());
            true
        };
        let mut rebind = grow(&mut self.records_buf, pending.records.len() as u64 * PARTICLE_BYTES, "particle_records");
        rebind |= grow(&mut self.entries_buf, pending.entries.len() as u64 * ENTRY_BYTES, "particle_entries");
        if rebind {
            self.bind_group = Self::make_bind_group(
                device,
                &self.bgl,
                &self.params_buf,
                &self.particles_buf,
                &self.records_buf,
                &self.entries_buf,
                &self.quads_buf,
                &self.scratch_buf,
            );
        }
        if !pending.records.is_empty() {
            self.queue.write_buffer(&self.records_buf, 0, bytemuck::cast_slice(&pending.records));
        }
        if !pending.entries.is_empty() {
            self.queue.write_buffer(&self.entries_buf, 0, bytemuck::cast_slice(&pending.entries));
        }
        let base = Params {
            slots: self.capacity,
            groups: self.capacity.div_ceil(WORKGROUP),
            right: [cam_right[0], cam_right[1], cam_right[2], 0.0],
            up: [cam_up[0], cam_up[1], cam_up[2], 0.0],
            planes: *planes,
            ..Params::default()
        };
        let stride = self.param_stride as usize;
        let mut bytes = vec![0u8; stride * (pending.steps.len() + 1)];
        bytes[..std::mem::size_of::<Params>()].copy_from_slice(bytemuck::bytes_of(&base));
        for (k, &(first, count, dt)) in pending.steps.iter().enumerate() {
            let p = Params { dt, first, count, ..base };
            let o = stride * (k + 1);
            bytes[o..o + std::mem::size_of::<Params>()].copy_from_slice(bytemuck::bytes_of(&p));
        }
        self.queue.write_buffer(&self.params_buf, 0, &bytes);
    }

    /// Records the compute pass: pending steps (once), then count / scan / write (every time).
    pub(crate) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        timestamp_writes: Option<wgpu::ComputePassTimestampWrites<'_>>,
    ) {
        let mut pending = self.pending.borrow_mut();
        if pending.clear {
            encoder.clear_buffer(&self.particles_buf, 0, None);
            pending.clear = false;
        }
        let groups = self.groups();
        let mut pass =
            encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("particles"), timestamp_writes });
        for (k, &(_, count, _)) in pending.steps.iter().enumerate() {
            let off = (self.param_stride * (k as u64 + 1)) as u32;
            pass.set_bind_group(0, &self.bind_group, &[off]);
            if count > 0 {
                pass.set_pipeline(&self.pipes.emit);
                pass.dispatch_workgroups(count.div_ceil(WORKGROUP), 1, 1);
            }
            pass.set_pipeline(&self.pipes.integrate);
            pass.dispatch_workgroups(groups, 1, 1);
        }
        pending.records.clear();
        pending.entries.clear();
        pending.steps.clear();
        pass.set_bind_group(0, &self.bind_group, &[0]);
        pass.set_pipeline(&self.pipes.count);
        pass.dispatch_workgroups(groups, 1, 1);
        pass.set_pipeline(&self.pipes.scan);
        pass.dispatch_workgroups(1, 1, 1);
        pass.set_pipeline(&self.pipes.write);
        pass.dispatch_workgroups(groups, 1, 1);
    }

    /// Draws the visible quads (pipeline + VFX bind group already set by the caller).
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_vertex_buffer(0, self.quads_buf.slice(..));
        pass.draw_indirect(&self.scratch_buf, 0);
    }

    /// Phase 177: runs a small fixed particle set through emit + count / scan / write and
    /// checks the drawn quads against the expected visible slots, in order. The slots spread
    /// over every class range and over both halves of the workgroup counts (the looped scan
    /// that failed on Qualcomm Vulkan lost the second half), with dead and culled particles
    /// mixed in. Leaves the pool cleared. Returns the visible count.
    pub(crate) fn self_test(&mut self, device: &wgpu::Device) -> Result<usize, String> {
        let cap = self.capacity;
        let mut slots: Vec<u32> = vec![0, 1, 2, 7, 200, 255, 256, 257, 511, 4096, 30000];
        for c in 0..PoolBudgets::GPU.0.len() {
            let b = PoolBudgets::GPU.base(c);
            slots.extend([b, b + 1, b + 300, b + 2049]);
        }
        slots.extend([cap / 2 - 1, cap / 2, cap / 2 + 255, cap / 2 + 256, cap - 257, cap - 2, cap - 1]);
        slots.retain(|&s| s < cap);
        slots.sort_unstable();
        slots.dedup();
        // Every third particle is dead, every fifth (alive) one is outside the `x >= 0` plane.
        let mut records = Vec::with_capacity(slots.len());
        let mut expected = Vec::new();
        for (k, &slot) in slots.iter().enumerate() {
            let dead = k % 3 == 2;
            let culled = k % 5 == 4;
            let x = if culled { -1000.0 } else { slot as f32 * 0.01 };
            records.push(GpuParticle {
                pos: [x, 1.0, k as f32],
                age: if dead { 2.0 } else { 0.0 },
                lifetime: 1.0,
                size: [0.5, 0.5, 0.0, 0.0],
                ramp: [[1.0; 4]; 4],
                ..GpuParticle::default()
            });
            if !dead && !culled {
                expected.push([x, 1.0, k as f32]);
            }
        }
        let entries: Vec<SpawnEntry> = slots
            .iter()
            .enumerate()
            .map(|(k, &slot)| SpawnEntry { slot, record: k as u32, copy: 0, seed: 0 })
            .collect();
        let frame = GpuParticleFrame { epoch: self.epoch, records, entries, steps: vec![(slots.len() as u32, 0.0)] };
        // `x >= 0` (with the billboard radius margin), the other five planes accept everything.
        let mut planes = [[0.0, 0.0, 0.0, 1.0e6]; 6];
        planes[0] = [1.0, 0.0, 0.0, 0.0];
        *self.pending.get_mut() = Pending { clear: true, ..Pending::default() };
        self.upload(device, frame, [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], &planes);
        let mut enc =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("particle_selftest") });
        self.encode(&mut enc, None);
        self.queue.submit(Some(enc.finish()));
        let quads = self.read_quads(device);
        // Whatever happened, the next real frame starts from an empty pool.
        *self.pending.get_mut() = Pending { clear: true, ..Pending::default() };
        if quads.len() != expected.len() {
            return Err(format!("{} visible quads, expected {}", quads.len(), expected.len()));
        }
        for (i, (q, e)) in quads.iter().zip(&expected).enumerate() {
            if q.center != *e {
                return Err(format!("quad {i} at {:?}, expected {e:?}", q.center));
            }
        }
        Ok(expected.len())
    }

    fn read_buffer(&self, device: &wgpu::Device, src: &wgpu::Buffer, size: u64) -> Vec<u8> {
        let size = size.max(4).div_ceil(4) * 4;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("particle_readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("particle_rb") });
        enc.copy_buffer_to_buffer(src, 0, &staging, 0, size);
        self.queue.submit(Some(enc.finish()));
        let slice = staging.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::Maintain::Wait);
        let out = slice.get_mapped_range().to_vec();
        drop(staging);
        out
    }

    /// Test / bench readback: every slot's state.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn read_particles(&self, device: &wgpu::Device) -> Vec<GpuParticle> {
        let bytes = self.read_buffer(device, &self.particles_buf, u64::from(self.capacity) * PARTICLE_BYTES);
        bytemuck::cast_slice(&bytes).to_vec()
    }

    /// Test / bench readback: the quads drawn by the last encoded frame, in draw order.
    pub(crate) fn read_quads(&self, device: &wgpu::Device) -> Vec<GpuBillboard> {
        let head: Vec<u32> = bytemuck::cast_slice(&self.read_buffer(device, &self.scratch_buf, 16)).to_vec();
        // Clamped: a broken driver's count must not turn into an out-of-range copy.
        let n = u64::from(head[1].min(self.capacity));
        if n == 0 {
            return Vec::new();
        }
        bytemuck::cast_slice(&self.read_buffer(device, &self.quads_buf, n * BILLBOARD_BYTES)).to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfx::{FxClass, VfxSystem};

    #[test]
    fn layouts_match_wgsl() {
        assert_eq!(std::mem::size_of::<GpuParticle>(), 160);
        assert_eq!(std::mem::size_of::<GpuBillboard>(), 80);
        assert_eq!(std::mem::size_of::<SpawnEntry>(), 16);
        assert_eq!(std::mem::size_of::<Params>(), 160);
    }

    #[test]
    fn particle_round_trips_through_gpu_record() {
        let mut vfx = VfxSystem::new();
        vfx.spawn_explosion([1.0, 2.0, 3.0], 4.0);
        vfx.step(0.1);
        let p = vfx.particle((0..vfx.slot_count()).find(|&s| vfx.particle(s).is_some()).unwrap()).unwrap();
        let q = GpuParticle::from_particle(p).to_particle();
        assert_eq!(GpuParticle::from_particle(&q), GpuParticle::from_particle(p));
    }

    fn gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = crate::gpu_ctx::instance();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))?;
        if !supported(&adapter) {
            eprintln!("skipping gpu_particles test: adapter lacks compute/indirect");
            return None;
        }
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None)).ok()
    }

    fn close(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol * (1.0 + a.abs().max(b.abs()))
    }

    fn feed(vfx: &mut VfxSystem, frame: u32) {
        let x = frame as f32 * 1.7;
        vfx.spawn_explosion([x, 1.0, -x], 2.0 + (frame % 5) as f32);
        vfx.spawn_muzzle_flash([x, 2.0, 4.0], [1.0, 0.2, 0.0], 1.0);
        for k in 0..6 {
            vfx.spawn_build_spark([k as f32, 1.0, x], [0.2, 0.6, 1.0]);
            vfx.spawn_missile_trail([x + k as f32, 6.0, 2.0]);
        }
        vfx.spawn_wake([x, 0.0, 9.0], [1.0, 0.0, 0.5], 1.5);
        if frame.is_multiple_of(7) {
            vfx.spawn_acu_nuke([x, 0.0, 30.0]);
        }
    }

    /// Phase 78 exit check: the compute pool and the CPU fallback, fed the same requests (with
    /// density copies, eviction and several steps between uploads), hold the same live slots
    /// with the same state within float tolerance, and draw the same quads in the same order.
    #[test]
    fn gpu_particles_match_cpu_fallback() {
        let Some((device, queue)) = gpu() else {
            eprintln!("skipping gpu_particles test: no GPU");
            return;
        };
        let mut pool = GpuParticlePool::new(&device, &queue);
        // Small budgets (any layout inside the pool's capacity works) so that classes fill up:
        // eviction, distance thinning, full drops and skipped copies all happen.
        let budgets = PoolBudgets([700, 300, 400, 260]);
        let mut cpu = VfxSystem::with_backend(false, budgets);
        let mut gpu = VfxSystem::with_backend(true, budgets);
        for v in [&mut cpu, &mut gpu] {
            v.set_density(3.0);
            v.set_eye([0.0, 50.0, 0.0]);
        }
        let mut cam = crate::camera::OrbitCamera::for_map(256.0, 256.0, 0.0, 16.0 / 9.0);
        cam.target = [60.0, 0.0, 0.0];
        cam.distance = 40.0;
        cam.pitch = 1.1;
        cam.yaw = 0.4;
        let view = cam.view_matrix();
        let (right, up) = ([view[0][0], view[1][0], view[2][0]], [view[0][1], view[1][1], view[2][1]]);
        let planes = crate::viewer::Frustum::from_view_proj(&cam.view_proj_matrix()).planes();
        let mut checked = 0;
        for frame in 0..90u32 {
            for v in [&mut cpu, &mut gpu] {
                feed(v, frame);
                v.step(1.0 / 60.0 + (frame % 3) as f32 * 0.004);
                if frame % 4 == 1 {
                    // Two steps before an upload (and a step with no spawns).
                    v.step(0.0125);
                }
            }
            assert_eq!(cpu.active_count(), gpu.active_count(), "frame {frame}");
            assert_eq!(cpu.stats().evicted, gpu.stats().evicted);
            let fr = gpu.take_gpu_frame();
            pool.upload(&device, fr, right, up, &planes);
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            pool.encode(&mut enc, None);
            queue.submit(Some(enc.finish()));
            if frame % 15 != 14 {
                continue;
            }
            checked += 1;
            let state = pool.read_particles(&device);
            let mut live = 0;
            for (slot, g) in state.iter().enumerate() {
                let c = cpu.particle(slot);
                let g_alive = g.age < g.lifetime;
                assert_eq!(c.is_some(), g_alive, "slot {slot} liveness (frame {frame})");
                let Some(c) = c else { continue };
                live += 1;
                let c = GpuParticle::from_particle(c);
                let tol = 2e-4;
                for (a, b) in [(c.pos, g.pos), (c.vel, g.vel), (c.accel, g.accel)] {
                    for k in 0..3 {
                        assert!(close(a[k], b[k], tol), "slot {slot}: {a:?} vs {b:?}");
                    }
                }
                assert!(close(c.age, g.age, 1e-6) && c.lifetime == g.lifetime, "slot {slot} age");
                assert!(close(c.rotation, g.rotation, tol));
                for k in 0..4 {
                    assert!(close(c.size[k], g.size[k], tol), "slot {slot} size {:?} vs {:?}", c.size, g.size);
                }
                assert_eq!(
                    (c.ramp, c.uv_rect, c.mode, c.tex_layer, c.flags),
                    (g.ramp, g.uv_rect, g.mode, g.tex_layer, g.flags)
                );
            }
            assert_eq!(live, cpu.active_count());
            // Drawn quads: same count and order as the CPU fallback's frustum-culled build.
            let quads = pool.read_quads(&device);
            let (verts, _) = {
                let (mut v, mut i) = (Vec::new(), Vec::new());
                cpu.build_billboards_into(0..cpu.slot_count(), right, up, Some(&planes), &mut v, &mut i);
                (v, i)
            };
            assert!(!quads.is_empty() && quads.len() < live, "{} quads of {live}", quads.len());
            assert_eq!(quads.len() * 4, verts.len(), "visible count (frame {frame})");
            for (q, v) in quads.iter().zip(verts.as_chunks::<4>().0) {
                let p0 = [
                    q.center[0] - q.axis_r[0] - q.axis_u[0],
                    q.center[1] - q.axis_r[1] - q.axis_u[1],
                    q.center[2] - q.axis_r[2] - q.axis_u[2],
                ];
                for k in 0..3 {
                    assert!(close(p0[k], v[0].position[k], 1e-3), "{p0:?} vs {:?}", v[0].position);
                }
                for k in 0..4 {
                    assert!(close(q.color[k], v[0].color[k], 1e-3));
                }
                assert_eq!((q.mode, q.tex_layer), (v[0].mode, v[0].tex_layer));
            }
        }
        assert_eq!(checked, 6);
        let s = gpu.stats();
        assert_eq!(s.spawned, cpu.stats().spawned);
        assert!(s.copies > 0 && s.evicted > 0 && s.dropped_full > 0 && s.dropped_copy > 0, "{s:?}");
    }

    /// Phase 177: the startup self-test passes on a correct implementation, and the pool is
    /// empty afterwards (the next frame draws only its own particles).
    #[test]
    fn self_test_passes_and_leaves_the_pool_empty() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let mut pool = GpuParticlePool::new(&device, &queue);
        let n = pool.self_test(&device).expect("particle self-test");
        assert!(n >= 10, "{n}");
        let mut vfx = VfxSystem::with_backend(true, PoolBudgets::GPU);
        vfx.spawn_muzzle_flash([0.0; 3], [1.0, 0.0, 0.0], 1.0);
        vfx.step(0.0);
        let all = [[0.0, 0.0, 0.0, 1.0e6]; 6];
        pool.upload(&device, vfx.take_gpu_frame(), [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], &all);
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        pool.encode(&mut enc, None);
        queue.submit(Some(enc.finish()));
        let live = pool.read_particles(&device).iter().filter(|p| p.age < p.lifetime).count();
        assert_eq!(live, vfx.active_count());
        assert_eq!(pool.read_quads(&device).len(), vfx.active_count());
    }

    /// Re-encoding a frame redraws it without stepping again; a pool reset clears every slot.
    #[test]
    fn reencode_is_idempotent_and_reset_clears() {
        let Some((device, queue)) = gpu() else {
            return;
        };
        let mut pool = GpuParticlePool::new(&device, &queue);
        let mut vfx = VfxSystem::with_backend(true, PoolBudgets::GPU);
        vfx.spawn_explosion([0.0; 3], 3.0);
        vfx.step(0.05);
        let all = [[0.0, 0.0, 0.0, 1.0e6]; 6];
        pool.upload(&device, vfx.take_gpu_frame(), [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], &all);
        for _ in 0..2 {
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
            pool.encode(&mut enc, None);
            queue.submit(Some(enc.finish()));
        }
        let a = pool.read_particles(&device);
        assert_eq!(pool.read_quads(&device).len(), vfx.active_count());
        let live: Vec<_> = a.iter().filter(|p| p.age < p.lifetime).collect();
        assert_eq!(live.len(), vfx.active_count());
        assert!(live.iter().all(|p| (p.age - 0.05).abs() < 1e-6));
        vfx.clear();
        vfx.spawn_muzzle_flash([0.0; 3], [1.0, 0.0, 0.0], 1.0);
        vfx.step(0.0);
        pool.upload(&device, vfx.take_gpu_frame(), [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], &all);
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        pool.encode(&mut enc, None);
        queue.submit(Some(enc.finish()));
        let b = pool.read_particles(&device);
        assert_eq!(b.iter().filter(|p| p.age < p.lifetime).count(), vfx.active_count());
        assert_eq!(pool.read_quads(&device).len(), vfx.active_count());
        let _ = FxClass::Burst;
    }
}
