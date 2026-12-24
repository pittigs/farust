//! Phase 11 & Phase 40 GPU billboard particle VFX system (muzzle flashes, impacts, explosions,
//! nuclear shockwaves, smoke/projectile trails, build beams & sparks, and shield impacts),
//! driven by Forged Alliance `EmitterBlueprint` / `BeamBlueprint` / `TrailEmitterBlueprint`
//! curves and textures with procedural fallbacks.
//!
//! Phase 78: particles live in a slot pool split into per-class budgets ([`FxClass`],
//! [`PoolBudgets`]). The CPU owns allocation (free list per class, FIFO eviction for bursts,
//! distance thinning under pressure) and knows every slot's age without readback; the state
//! itself is either integrated here (CPU fallback) or uploaded as spawn records and integrated
//! by the compute pool in `gpu_particles.rs`.

use std::collections::VecDeque;

use bytemuck::{Pod, Zeroable};

use crate::effects::{ColorRamp, CompiledBeam, CompiledEmitter, CompiledTrail, MOHO_TICK_HZ};
use crate::gpu_particles::{GpuParticle, SpawnEntry};

/// Maximum concurrent live particles of the CPU fallback (the pre-Phase-78 cap).
#[cfg_attr(not(test), allow(dead_code))]
pub const MAX_PARTICLES: usize = 4096;

/// Phase 78: effect classes, each with its own slot budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FxClass {
    /// Explosions, nukes, deaths and impacts: high priority, evicts its oldest particle when full.
    Burst = 0,
    /// Muzzle flashes and weapon emitters.
    Weapon = 1,
    /// Projectile / missile smoke trails and contrails.
    Trail = 2,
    /// Wakes, bubbles, build sparks and shield shimmer.
    Ambient = 3,
}

pub const FX_CLASSES: usize = 4;
pub const FX_CLASS_NAMES: [&str; FX_CLASSES] = ["burst", "weapon", "trail", "ambient"];

/// Slots per [`FxClass`] (class `c` owns `base(c)..base(c) + budget[c]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolBudgets(pub [u32; FX_CLASSES]);

impl PoolBudgets {
    /// CPU fallback: the old 4,096 cap, split by class.
    pub const CPU: Self = Self([1536, 1024, 768, 768]);
    /// Compute pool: 128 Ki particles (30 MiB of state + quads).
    pub const GPU: Self = Self([53248, 40960, 24576, 12288]);

    /// The CPU fallback's budgets: [`Self::CPU`], or `FARUST_CPU_PARTICLES=N` slots split like
    /// [`Self::GPU`] (benchmarks: the CPU path holding as many particles as the compute pool).
    pub fn cpu_fallback() -> Self {
        static B: std::sync::OnceLock<PoolBudgets> = std::sync::OnceLock::new();
        *B.get_or_init(|| {
            let Some(n) = std::env::var("FARUST_CPU_PARTICLES").ok().and_then(|v| v.trim().parse::<u32>().ok()) else {
                return Self::CPU;
            };
            let n = n.clamp(1024, 1 << 20);
            let g = Self::GPU;
            let t = g.total();
            Self(g.0.map(|b| (u64::from(b) * u64::from(n) / u64::from(t)) as u32))
        })
    }

    pub fn total(&self) -> u32 {
        self.0.iter().sum()
    }

    pub fn base(&self, c: usize) -> u32 {
        self.0[..c].iter().sum()
    }
}

/// Pool counters (cumulative except `live`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PoolStats {
    pub gpu: bool,
    pub live: [u32; FX_CLASSES],
    pub budget: [u32; FX_CLASSES],
    /// Particles placed in a slot (copies included).
    pub spawned: u64,
    /// Of those, density copies.
    pub copies: u64,
    /// Requests dropped because the class was full (not high priority).
    pub dropped_full: u64,
    /// Requests thinned out by distance under budget pressure.
    pub dropped_far: u64,
    /// Density copies skipped under budget pressure.
    pub dropped_copy: u64,
    /// Live particles replaced by a high-priority request.
    pub evicted: u64,
    /// Spawn records / entries handed to the GPU pool.
    pub gpu_records: u64,
    pub gpu_entries: u64,
}

impl PoolStats {
    pub fn live_total(&self) -> u32 {
        self.live.iter().sum()
    }
}

/// Above this class occupancy, density copies are skipped.
const COPY_MAX_OCCUPANCY: f32 = 0.8;
/// Above this class occupancy, low-priority requests far from the camera are thinned.
const THIN_START_OCCUPANCY: f32 = 0.6;
/// Thinning ramps from 0 at `THIN_NEAR` to the full pressure at `THIN_FAR` eye distance.
const THIN_NEAR: f32 = 120.0;
const THIN_FAR: f32 = 480.0;
/// Pending GPU steps before further steps are merged (snapshot warm-up without uploads).
const MAX_PENDING_STEPS: usize = 32;

static DENSITY_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Phase 78: effect density multiplier (`bench-render --effect-density`, else the Phase 93
/// `effect_density` setting / `FARUST_FX_DENSITY`): every particle request places `density`
/// particles (extra ones are jittered copies).
pub fn effect_density() -> f32 {
    let bits = DENSITY_BITS.load(std::sync::atomic::Ordering::Relaxed);
    if bits != 0 {
        return f32::from_bits(bits);
    }
    sanitize_density(crate::settings::effect_density())
}

pub fn set_effect_density(d: f32) {
    DENSITY_BITS.store(sanitize_density(d).to_bits(), std::sync::atomic::Ordering::Relaxed);
}

fn sanitize_density(d: f32) -> f32 {
    if d.is_finite() { d.clamp(0.1, 8.0) } else { 1.0 }
}

/// PCG hash shared with the compute shader (`hash32` in `gpu_particles::PARTICLE_WGSL`).
#[inline]
pub fn hash32(x: u32) -> u32 {
    let state = x.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

/// `[-1, 1)` from `hash32(seed + i)` (exact on CPU and GPU).
#[inline]
pub fn hash_signed(seed: u32, i: u32) -> f32 {
    (hash32(seed.wrapping_add(i)) >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
}

/// Seed of density copy `k` of request `serial`.
#[inline]
pub fn copy_seed(serial: u32, k: u32) -> u32 {
    hash32(serial.wrapping_mul(0x9E37_79B9) ^ k.wrapping_mul(0x85EB_CA6B))
}

/// Phase 78: turns a particle into a density copy (same lifetime and age, so the CPU's slot
/// bookkeeping stays exact; position, velocity, size and spin jittered). Mirrored by `jitter`
/// in the compute shader.
pub fn jitter_copy(p: &mut Particle, seed: u32) {
    let r = |i: u32| hash_signed(seed, i);
    let s = p.size_start.max(0.2);
    p.pos[0] += r(0) * 0.6 * s;
    p.pos[1] += r(1) * 0.3 * s;
    p.pos[2] += r(2) * 0.6 * s;
    let sp = p.vel[0].abs() + p.vel[1].abs() + p.vel[2].abs();
    let k = 1.0 + 0.2 * r(3);
    p.vel[0] = p.vel[0] * k + r(4) * 0.12 * sp;
    p.vel[1] = p.vel[1] * k + r(5) * 0.12 * sp;
    p.vel[2] = p.vel[2] * k + r(6) * 0.12 * sp;
    p.size_start *= 1.0 + 0.15 * r(7);
    p.size_end *= 1.0 + 0.15 * r(8);
    p.rotation += r(9) * std::f32::consts::PI;
    p.rot_rate *= 1.0 + 0.25 * r(10);
}

/// GPU vertex for billboarded, ground-ring, and textured FA VFX particles & beams.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Pod, Zeroable)]
pub struct VfxVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// `0.0` = procedural additive glow, `1.0` = procedural alpha smoke puff,
    /// `2.0` = procedural expanding shockwave ring, `3.0` = procedural water foam wake,
    /// `4.0` = FA textured alpha billboard, `5.0` = FA textured additive billboard,
    /// `6.0` = FA textured beam/trail alpha (repeat UV), `7.0` = FA textured beam/trail additive (repeat UV),
    /// `8.0` = procedural additive soft-core tracer/beam ribbon, `9.0` = procedural alpha soft ribbon.
    pub mode: f32,
    /// Layer index into the GPU VFX `texture_2d_array` (`0` for procedural / fallback sprite).
    pub tex_layer: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Particle {
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub accel: [f32; 3],
    /// Phase 78: linear drag (1/s; velocity scaled by `max(0, 1 - drag * dt)` per step).
    pub drag: f32,
    pub size_start: f32,
    pub size_end: f32,
    /// 4-stop RGBA color ramp evaluated over `[0.0, 1.0]` normalized age.
    pub ramp: ColorRamp,
    pub age: f32,
    pub lifetime: f32,
    pub rotation: f32,
    pub rot_rate: f32,
    pub mode: f32,
    pub tex_layer: u32,
    /// Sub-UV rectangle `[u0, v0, u1, v1]` for sprite-sheet frames/strips.
    pub uv_rect: [f32; 4],
    /// Horizontal ground-aligned quad (`Flat = true` in FA emitter or shockwave/wake).
    pub flat: bool,
}

/// One camera-facing (or flat) quad: centre, half axes (rotation applied), colour, sub-UV.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Billboard {
    pub center: [f32; 3],
    pub axis_r: [f32; 3],
    pub axis_u: [f32; 3],
    pub color: [f32; 4],
    pub uv: [f32; 4],
    pub half: f32,
}

impl Particle {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_two_colors(
        pos: [f32; 3],
        vel: [f32; 3],
        gravity: f32,
        size_start: f32,
        size_end: f32,
        color_start: [f32; 4],
        color_end: [f32; 4],
        lifetime: f32,
        mode: f32,
    ) -> Self {
        let lerp = |t: f32| {
            [
                color_start[0] + (color_end[0] - color_start[0]) * t,
                color_start[1] + (color_end[1] - color_start[1]) * t,
                color_start[2] + (color_end[2] - color_start[2]) * t,
                color_start[3] + (color_end[3] - color_start[3]) * t,
            ]
        };
        Self {
            pos,
            vel,
            accel: [0.0, gravity, 0.0],
            drag: 0.0,
            size_start,
            size_end,
            ramp: ColorRamp { stops: [color_start, lerp(1.0 / 3.0), lerp(2.0 / 3.0), color_end] },
            age: 0.0,
            lifetime,
            rotation: 0.0,
            rot_rate: 0.0,
            mode,
            tex_layer: 0,
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            flat: mode >= 1.5,
        }
    }

    /// One integration step (mirrored by `cs_integrate`). Returns `false` once expired.
    #[inline]
    pub fn step(&mut self, dt: f32) -> bool {
        self.age += dt;
        if self.age >= self.lifetime {
            return false;
        }
        self.vel[0] += self.accel[0] * dt;
        self.vel[1] += self.accel[1] * dt;
        self.vel[2] += self.accel[2] * dt;
        if self.drag > 0.0 {
            let k = (1.0 - self.drag * dt).max(0.0);
            self.vel = [self.vel[0] * k, self.vel[1] * k, self.vel[2] * k];
        }
        self.pos[0] += self.vel[0] * dt;
        self.pos[1] += self.vel[1] * dt;
        self.pos[2] += self.vel[2] * dt;
        self.rotation += self.rot_rate * dt;
        true
    }

    /// The quad this particle draws as (mirrored by `billboard` in the compute shader).
    #[inline]
    pub fn billboard(&self, cam_right: [f32; 3], cam_up: [f32; 3]) -> Billboard {
        let t = if self.lifetime > 1e-5 { (self.age / self.lifetime).clamp(0.0, 1.0) } else { 1.0 };
        let half = 0.5 * (self.size_start + (self.size_end - self.size_start) * t);
        let color = self.ramp.sample(t);
        let (base_r, base_u) = if self.flat {
            ([half, 0.0, 0.0], [0.0, 0.0, half])
        } else {
            (
                [cam_right[0] * half, cam_right[1] * half, cam_right[2] * half],
                [cam_up[0] * half, cam_up[1] * half, cam_up[2] * half],
            )
        };
        let (axis_r, axis_u) = if self.rotation.abs() > 1e-4 {
            let (sr, cr) = self.rotation.sin_cos();
            (
                [base_r[0] * cr + base_u[0] * sr, base_r[1] * cr + base_u[1] * sr, base_r[2] * cr + base_u[2] * sr],
                [-base_r[0] * sr + base_u[0] * cr, -base_r[1] * sr + base_u[1] * cr, -base_r[2] * sr + base_u[2] * cr],
            )
        } else {
            (base_r, base_u)
        };
        Billboard { center: self.pos, axis_r, axis_u, color, uv: self.uv_rect, half }
    }
}

/// `true` unless the particle's bounding sphere lies outside one of the (normalised) planes.
#[inline]
pub fn billboard_visible(b: &Billboard, planes: &[[f32; 4]; 6]) -> bool {
    let r = b.half.abs() * 1.4143 + 0.05;
    let c = b.center;
    planes.iter().all(|p| p[0] * c[0] + p[1] * c[1] + p[2] * c[2] + p[3] >= -r)
}

#[derive(Debug, Clone, Copy)]
struct SlotMeta {
    /// Bumped on every allocation (stale FIFO entries / superseded GPU spawns).
    generation: u32,
    /// Index in the class's `live` list, `u32::MAX` when free.
    live_idx: u32,
}

#[derive(Debug, Clone, Default)]
struct ClassPool {
    budget: u32,
    /// Free slots (popped from the back: ascending slot order on a fresh pool).
    free: Vec<u32>,
    live: Vec<u32>,
    /// Age and lifetime of `live[i]` (dense, so the per-frame age sweep is a linear scan).
    live_age: Vec<f32>,
    live_life: Vec<f32>,
    /// Allocation order `(slot, gen)` for evicting the oldest particle.
    fifo: VecDeque<(u32, u32)>,
}

/// Spawns not yet handed to the GPU pool: records (one per request), entries (one per placed
/// particle: slot, record, copy index, seed) and the steps between them.
#[derive(Debug, Clone, Default)]
struct GpuPending {
    records: Vec<GpuParticle>,
    entries: Vec<SpawnEntry>,
    entry_gens: Vec<u32>,
    /// `(entries_end, dt)`: emit `entries[prev_end..entries_end]`, then integrate by `dt`.
    steps: Vec<(u32, f32)>,
}

/// One frame's spawn upload for the GPU pool (see [`VfxSystem::take_gpu_frame`]).
#[derive(Debug, Clone, Default)]
pub struct GpuParticleFrame {
    /// Bumped whenever the pool was reset (the GPU clears its particles first).
    pub epoch: u64,
    pub records: Vec<GpuParticle>,
    pub entries: Vec<SpawnEntry>,
    pub steps: Vec<(u32, f32)>,
}

/// Purely visual billboard particle emitter pool (never alters simulation determinism).
#[derive(Debug, Clone)]
pub struct VfxSystem {
    budgets: PoolBudgets,
    gpu: bool,
    slots: Vec<SlotMeta>,
    classes: [ClassPool; FX_CLASSES],
    /// CPU fallback: particle state by slot (empty on the GPU path).
    particles: Vec<Particle>,
    rng: u64,
    class: FxClass,
    density: f32,
    density_acc: f32,
    /// Phase 94: share of each class budget in use (`1` = the full budget; the low-end
    /// governor lowers it when frames run over budget).
    budget_scale: f32,
    serial: u32,
    eye: Option<[f32; 3]>,
    stats: PoolStats,
    epoch: u64,
    pending: GpuPending,
}

impl Default for VfxSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl VfxSystem {
    pub fn new() -> Self {
        Self::with_backend(false, PoolBudgets::cpu_fallback())
    }

    /// A pool integrated on the CPU (`gpu = false`) or by the compute pool, with `budgets`.
    pub fn with_backend(gpu: bool, budgets: PoolBudgets) -> Self {
        let mut s = Self {
            budgets,
            gpu,
            slots: Vec::new(),
            classes: Default::default(),
            particles: Vec::new(),
            rng: 0x517C_C1B7_2722_0A95,
            class: FxClass::Weapon,
            density: 1.0,
            density_acc: 0.0,
            budget_scale: 1.0,
            serial: 0,
            eye: None,
            stats: PoolStats::default(),
            epoch: 0,
            pending: GpuPending::default(),
        };
        s.reset_pool();
        s
    }

    fn reset_pool(&mut self) {
        let total = self.budgets.total() as usize;
        self.slots = vec![SlotMeta { generation: 0, live_idx: u32::MAX }; total];
        for (c, cp) in self.classes.iter_mut().enumerate() {
            let base = self.budgets.base(c);
            let budget = self.budgets.0[c];
            *cp = ClassPool {
                budget,
                free: (base..base + budget).rev().collect(),
                live: Vec::with_capacity(budget.min(4096) as usize),
                live_age: Vec::with_capacity(budget.min(4096) as usize),
                live_life: Vec::with_capacity(budget.min(4096) as usize),
                fifo: VecDeque::new(),
            };
        }
        self.particles = if self.gpu { Vec::new() } else { vec![Particle::default(); total] };
        self.pending = GpuPending::default();
        self.epoch += 1;
        self.stats.gpu = self.gpu;
        self.stats.budget = self.budgets.0;
        self.stats.live = [0; FX_CLASSES];
    }

    pub fn active_count(&self) -> usize {
        self.classes.iter().map(|c| c.live.len()).sum()
    }

    /// Slots of the pool (`build_billboards_into` ranges are slot ranges).
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    pub fn is_gpu(&self) -> bool {
        self.gpu
    }

    pub fn stats(&self) -> PoolStats {
        let mut s = self.stats;
        for (c, cp) in self.classes.iter().enumerate() {
            s.live[c] = cp.live.len() as u32;
        }
        s
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn clear(&mut self) {
        self.reset_pool();
    }

    pub fn set_density(&mut self, d: f32) {
        let d = sanitize_density(d);
        if d != self.density {
            self.density = d;
            self.density_acc = 0.0;
        }
    }

    /// Phase 94: uses `s` (`0.05..=1`) of every class budget; live particles above a lowered
    /// budget age out, new low-priority requests are dropped and bursts evict until it fits.
    pub fn set_budget_scale(&mut self, s: f32) {
        self.budget_scale = if s.is_finite() { s.clamp(0.05, 1.0) } else { 1.0 };
    }

    /// Phase 207: the burst class budget in use (the nuke stages size themselves to it).
    pub fn burst_budget(&self) -> u32 {
        self.soft_budget(FxClass::Burst as usize)
    }

    /// Class budget in use (see [`Self::set_budget_scale`]).
    fn soft_budget(&self, c: usize) -> u32 {
        let b = self.classes[c].budget;
        if self.budget_scale >= 1.0 { b } else { ((b as f32 * self.budget_scale) as u32).clamp(16.min(b), b) }
    }

    /// Camera eye of the last frame (distance thinning under budget pressure).
    pub fn set_eye(&mut self, eye: [f32; 3]) {
        self.eye = Some(eye);
    }

    /// Switches between the CPU fallback and the compute pool. Live CPU particles move into
    /// the GPU pool (as spawn records with their age); switching back starts empty.
    pub fn set_backend(&mut self, gpu: bool) {
        if gpu == self.gpu {
            return;
        }
        let carried: Vec<(usize, Particle)> = if gpu {
            let mut v = Vec::with_capacity(self.active_count());
            for (c, cp) in self.classes.iter().enumerate() {
                v.extend(cp.live.iter().map(|&s| (c, self.particles[s as usize].clone())));
            }
            v
        } else {
            Vec::new()
        };
        self.gpu = gpu;
        self.budgets = if gpu { PoolBudgets::GPU } else { PoolBudgets::cpu_fallback() };
        self.reset_pool();
        for (c, p) in carried {
            if let Some(slot) = self.alloc(c, p.age, p.lifetime, false) {
                self.place_original(slot, p, 0);
            }
        }
        if gpu && !self.pending.entries.is_empty() {
            self.pending.steps.push((self.pending.entries.len() as u32, 0.0));
        }
    }

    #[inline]
    fn rand01(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng >> 40) as f32) / ((1u32 << 24) as f32)
    }

    #[inline]
    fn rand_signed(&mut self) -> f32 {
        self.rand01() * 2.0 - 1.0
    }

    fn occupancy(&self, c: usize) -> f32 {
        let cp = &self.classes[c];
        cp.live.len() as f32 / self.soft_budget(c).max(1) as f32
    }

    /// Takes a slot of class `c` for a particle of `lifetime` (already `age` old): a free one,
    /// else (high priority only) the oldest live one of the class.
    fn alloc(&mut self, c: usize, age: f32, lifetime: f32, high_priority: bool) -> Option<u32> {
        let full = self.classes[c].live.len() as u32 >= self.soft_budget(c);
        let free = if full { None } else { self.classes[c].free.pop() };
        let slot = match free {
            Some(s) => s,
            None if high_priority => {
                let s = loop {
                    let (s, g) = self.classes[c].fifo.pop_front()?;
                    let m = self.slots[s as usize];
                    if m.generation == g && m.live_idx != u32::MAX {
                        break s;
                    }
                };
                self.release(c, s);
                self.stats.evicted += 1;
                self.classes[c].free.pop()?
            }
            None => return None,
        };
        let cp = &mut self.classes[c];
        let m = &mut self.slots[slot as usize];
        m.generation = m.generation.wrapping_add(1);
        m.live_idx = cp.live.len() as u32;
        cp.live.push(slot);
        cp.live_age.push(age);
        cp.live_life.push(lifetime);
        cp.fifo.push_back((slot, m.generation));
        self.stats.spawned += 1;
        Some(slot)
    }

    /// Returns a live slot of class `c` to its free list.
    fn release(&mut self, c: usize, slot: u32) {
        let cp = &mut self.classes[c];
        let idx = self.slots[slot as usize].live_idx as usize;
        cp.live.swap_remove(idx);
        cp.live_age.swap_remove(idx);
        cp.live_life.swap_remove(idx);
        if let Some(&moved) = cp.live.get(idx) {
            self.slots[moved as usize].live_idx = idx as u32;
        }
        self.slots[slot as usize].live_idx = u32::MAX;
        cp.free.push(slot);
    }

    /// Stores an original (non-copy) particle in `slot`: CPU state, or a new GPU record +
    /// entry. Returns the record index on the GPU path.
    fn place_original(&mut self, slot: u32, p: Particle, seed: u32) -> u32 {
        if self.gpu {
            let rec = self.pending.records.len() as u32;
            self.pending.records.push(GpuParticle::from_particle(&p));
            self.push_entry(slot, rec, 0, seed);
            self.stats.gpu_records += 1;
            rec
        } else {
            self.particles[slot as usize] = p;
            0
        }
    }

    fn push_entry(&mut self, slot: u32, record: u32, copy: u32, seed: u32) {
        self.pending.entries.push(SpawnEntry { slot, record, copy, seed });
        self.pending.entry_gens.push(self.slots[slot as usize].generation);
        self.stats.gpu_entries += 1;
    }

    /// Far-away low-priority requests are thinned once the class fills up.
    fn thinned(&self, c: usize, pos: [f32; 3], serial: u32) -> bool {
        let occ = self.occupancy(c);
        if occ <= THIN_START_OCCUPANCY {
            return false;
        }
        let Some(eye) = self.eye else {
            return false;
        };
        let d = ((pos[0] - eye[0]).powi(2) + (pos[1] - eye[1]).powi(2) + (pos[2] - eye[2]).powi(2)).sqrt();
        let f = ((d - THIN_NEAR) / (THIN_FAR - THIN_NEAR)).clamp(0.0, 1.0);
        if f <= 0.0 {
            return false;
        }
        let x = ((occ - THIN_START_OCCUPANCY) / (1.0 - THIN_START_OCCUPANCY)).clamp(0.0, 1.0);
        let pressure = x * x * (3.0 - 2.0 * x);
        (hash_signed(serial ^ 0x2545_F491, 0) * 0.5 + 0.5) < pressure * f
    }

    /// Places one particle request of the current class (plus density copies).
    fn push_particle(&mut self, p: Particle, high_priority: bool) {
        let c = self.class as usize;
        let n = if self.density == 1.0 {
            1
        } else {
            let x = self.density + self.density_acc;
            let n = x.floor();
            self.density_acc = x - n;
            n as u32
        };
        if n == 0 {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        let serial = self.serial;
        if !high_priority && self.thinned(c, p.pos, serial) {
            self.stats.dropped_far += 1;
            return;
        }
        let Some(slot) = self.alloc(c, p.age, p.lifetime, high_priority) else {
            self.stats.dropped_full += 1;
            return;
        };
        let (age, lifetime) = (p.age, p.lifetime);
        let copy_src = if n > 1 && !self.gpu { Some(p.clone()) } else { None };
        let rec = self.place_original(slot, p, 0);
        for k in 1..n {
            if self.occupancy(c) > COPY_MAX_OCCUPANCY {
                self.stats.dropped_copy += u64::from(n - k);
                break;
            }
            let Some(s) = self.alloc(c, age, lifetime, false) else {
                self.stats.dropped_copy += u64::from(n - k);
                break;
            };
            let seed = copy_seed(serial, k);
            self.stats.copies += 1;
            if self.gpu {
                self.push_entry(s, rec, k, seed);
            } else if let Some(src) = &copy_src {
                let mut q = src.clone();
                jitter_copy(&mut q, seed);
                self.particles[s as usize] = q;
            }
        }
    }

    /// Hands the spawns since the last call to the GPU pool (entries superseded by a later
    /// allocation of the same slot are dropped; a trailing step with `dt = 0` emits spawns
    /// made after the last step).
    pub fn take_gpu_frame(&mut self) -> GpuParticleFrame {
        let mut p = std::mem::take(&mut self.pending);
        // The records leave with the frame; the next frame's list starts at this frame's size
        // instead of regrowing from empty particle by particle.
        let cap = p.records.len();
        let records = std::mem::replace(&mut p.records, Vec::with_capacity(cap));
        let mut steps = std::mem::take(&mut p.steps);
        if steps.last().map_or(0, |s| s.0) < p.entries.len() as u32 {
            steps.push((p.entries.len() as u32, 0.0));
        }
        let mut entries = Vec::with_capacity(p.entries.len());
        let mut out_steps = Vec::with_capacity(steps.len());
        let mut i = 0usize;
        for &(end, dt) in &steps {
            while i < end as usize {
                let e = p.entries[i];
                if self.slots[e.slot as usize].generation == p.entry_gens[i] {
                    entries.push(e);
                }
                i += 1;
            }
            out_steps.push((entries.len() as u32, dt));
        }
        // The scratch lists come back empty with their capacity for the next frame.
        p.entries.clear();
        p.entry_gens.clear();
        steps.clear();
        p.steps = steps;
        self.pending = p;
        GpuParticleFrame { epoch: self.epoch, records, entries, steps: out_steps }
    }

    /// Evaluates one FA `CompiledEmitter`'s curves and pushes its burst of textured particles
    /// into the pool (`class` budget; `Burst` is high priority).
    pub fn spawn_emitter(
        &mut self,
        em: &CompiledEmitter,
        pos: [f32; 3],
        dir: [f32; 3],
        scale: f32,
        tint: Option<[f32; 3]>,
        class: FxClass,
    ) {
        self.spawn_emitter_capped(em, pos, dir, scale, tint, class, usize::MAX, f32::INFINITY);
    }

    /// [`Self::spawn_emitter`] with at most `cap` particles no larger than `max_size` (Phase 179:
    /// a structure's attached idle emitter re-fires often, a couple of particles at a time, and
    /// stays within the structure's size).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_emitter_capped(
        &mut self,
        em: &CompiledEmitter,
        pos: [f32; 3],
        dir: [f32; 3],
        scale: f32,
        tint: Option<[f32; 3]>,
        class: FxClass,
        cap: usize,
        max_size: f32,
    ) {
        self.class = class;
        let high_priority = class == FxClass::Burst;
        let bp = &em.bp;
        let s = scale.clamp(0.25, 8.0);
        let dlen = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        let fwd = if dlen > 1e-4 { [dir[0] / dlen, dir[1] / dlen, dir[2] / dlen] } else { [0.0, 0.0, 1.0] };
        // Local tangent basis `(right, up, fwd)` when `LocalVelocity` is enabled.
        let up_ref = if fwd[1].abs() < 0.95 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let rx = up_ref[1] * fwd[2] - up_ref[2] * fwd[1];
        let ry = up_ref[2] * fwd[0] - up_ref[0] * fwd[2];
        let rz = up_ref[0] * fwd[1] - up_ref[1] * fwd[0];
        let rlen = (rx * rx + ry * ry + rz * rz).sqrt().max(1e-4);
        let right = [rx / rlen, ry / rlen, rz / rlen];
        let up = [
            fwd[1] * right[2] - fwd[2] * right[1],
            fwd[2] * right[0] - fwd[0] * right[2],
            fwd[0] * right[1] - fwd[1] * right[0],
        ];

        // Phase 144: bursts (deaths, impacts, nukes) keep up to 14 authored particles per
        // emitter; weapon / trail / ambient spawns stay at the old budget.
        let count = match class {
            FxClass::Burst => em.burst_count.clamp(1, 14),
            _ => em.burst_count.clamp(1, 5),
        }
        .min(cap.max(1));
        let x_span = bp.repeat_time.max(bp.lifetime.max(0.1));
        let strips = bp.texture_strip_count.max(1);
        let frames = bp.texture_frame_count.max(1);

        // An alpha-blended sprite on an opaque black border (`electricity_06`: no alpha, the
        // bolts in RGB) would draw its whole quad as a dark square; it draws additively.
        let mode = if em.has_texture {
            if bp.blend_mode.is_additive() || em.edge == crate::effects::SpriteEdge::BlackOpaque { 5.0 } else { 4.0 }
        } else if bp.flat {
            2.0
        } else if bp.blend_mode.is_additive() {
            0.0
        } else {
            1.0
        };

        for idx in 0..count {
            let sample_x = if count == 1 { x_span * 0.5 } else { x_span * (idx as f32 / (count - 1) as f32) };

            let life_ticks = bp.lifetime_curve.sample(sample_x, self.rand_signed()).abs();
            // Phase 144: FA's long smoke / plume curves (85–390 ticks = 8.5–39 s) were
            // truncated to 3.2 s, so every explosion vanished at once. Bursts keep 15 s,
            // trails 6 s; the pool budgets + distance thinning bound the cost.
            let max_life = match class {
                FxClass::Burst => 15.0,
                FxClass::Trail => 6.0,
                _ => 3.2,
            };
            let lifetime = (life_ticks / MOHO_TICK_HZ).clamp(0.18, max_life);

            let speed_ticks = bp.velocity.sample(sample_x, self.rand_signed());
            let speed = (speed_ticks * MOHO_TICK_HZ * 0.5).clamp(-40.0, 40.0);

            let dx = bp.x_dir.sample(sample_x, self.rand_signed());
            let dy = bp.y_dir.sample(sample_x, self.rand_signed());
            let dz = bp.z_dir.sample(sample_x, self.rand_signed());
            let vel = if bp.local_velocity {
                [
                    (right[0] * dx + up[0] * dy + fwd[0] * dz) * speed,
                    (right[1] * dx + up[1] * dy + fwd[1] * dz) * speed,
                    (right[2] * dx + up[2] * dy + fwd[2] * dz) * speed,
                ]
            } else {
                [dx * speed, dy * speed, dz * speed]
            };

            let ox = bp.x_pos.sample(sample_x, self.rand_signed()) * s;
            let oy = bp.y_pos.sample(sample_x, self.rand_signed()) * s;
            let oz = bp.z_pos.sample(sample_x, self.rand_signed()) * s;
            let spawn_pos = [
                pos[0] + ox.clamp(-6.0 * s, 6.0 * s),
                pos[1] + oy.clamp(-2.0 * s, 6.0 * s) + if bp.flat { 0.18 } else { 0.0 },
                pos[2] + oz.clamp(-6.0 * s, 6.0 * s),
            ];

            let ax = bp.x_accel.sample(sample_x, self.rand_signed()) * MOHO_TICK_HZ;
            let mut ay = bp.y_accel.sample(sample_x, self.rand_signed()) * MOHO_TICK_HZ;
            let az = bp.z_accel.sample(sample_x, self.rand_signed()) * MOHO_TICK_HZ;
            if bp.gravity {
                ay -= 9.8;
            }

            let raw_start = bp.start_size.sample(sample_x, self.rand_signed()).abs();
            let raw_end = bp.end_size.sample(sample_x, self.rand_signed()).abs();
            let raw_size = bp.size.sample(sample_x, self.rand_signed()).abs();
            let (sz0, sz1) = if raw_start > 1e-4 || raw_end > 1e-4 {
                let s0 = raw_start.max(0.22);
                let s1 = if raw_end > 1e-4 {
                    raw_end
                } else if raw_size > 1e-4 {
                    (s0 + raw_size * 0.35).min(s0 * 3.0)
                } else {
                    s0 * 0.3
                };
                (s0, s1)
            } else if raw_size > 1e-4 {
                let base = (raw_size * 0.25).clamp(0.35, 6.0);
                (base, base * 1.4)
            } else {
                (0.7, 0.25)
            };
            // FA units are ~0.7m wide while FARust renders normalized units ~2.2x larger.
            // Phase 144: burst effects (FA nuke rings end at 76–90) keep a 96-unit ceiling
            // instead of being clamped to a third of FA's size.
            let (cap0, cap1) = if class == FxClass::Burst { (48.0, 96.0) } else { (24.0, 38.0) };
            let size_start = (sz0 * s * 2.4).clamp(0.45 * s, cap0).min(max_size);
            let size_end = (sz1 * s * 2.4).clamp(0.15 * s, cap1).min(max_size);

            let init_rot = bp.init_rot.sample(sample_x, self.rand_signed()).to_radians();
            let rot_rate = (bp.rot_rate.sample(sample_x, self.rand_signed()) * MOHO_TICK_HZ * 0.25).to_radians();

            // Select strip / frame sub-UV if the sprite texture is a sheet.
            let uv_rect = if strips > 1 || frames > 1 {
                let sel = bp.tex_select.sample(sample_x, self.rand_signed()).abs().floor() as u32;
                let strip_idx = sel % strips;
                let frame_idx = (sel / strips) % frames;
                let du = 1.0 / frames as f32;
                let dv = 1.0 / strips as f32;
                [frame_idx as f32 * du, strip_idx as f32 * dv, (frame_idx + 1) as f32 * du, (strip_idx + 1) as f32 * dv]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };

            let mut ramp = em.ramp;
            if let Some(t) = tint {
                for stop in &mut ramp.stops {
                    stop[0] = (stop[0] * (0.55 + 0.45 * t[0])).clamp(0.0, 1.5);
                    stop[1] = (stop[1] * (0.55 + 0.45 * t[1])).clamp(0.0, 1.5);
                    stop[2] = (stop[2] * (0.55 + 0.45 * t[2])).clamp(0.0, 1.5);
                }
            }
            if bp.blend_mode == crate::effects::BlendMode::Refract {
                for stop in &mut ramp.stops {
                    stop[3] *= 0.45;
                }
            }

            self.push_particle(
                Particle {
                    pos: spawn_pos,
                    vel,
                    accel: [ax.clamp(-25.0, 25.0), ay.clamp(-25.0, 25.0), az.clamp(-25.0, 25.0)],
                    size_start,
                    size_end,
                    ramp,
                    age: 0.0,
                    lifetime,
                    drag: 0.0,
                    rotation: init_rot,
                    rot_rate,
                    mode,
                    tex_layer: if em.has_texture { em.tex_layer } else { 0 },
                    uv_rect,
                    flat: bp.flat,
                },
                high_priority,
            );
        }
    }

    /// Spawns a slice of FA emitters at `(pos, dir)` with a hard per-burst cap.
    pub fn spawn_emitters(
        &mut self,
        emitters: &[CompiledEmitter],
        pos: [f32; 3],
        dir: [f32; 3],
        scale: f32,
        tint: Option<[f32; 3]>,
        class: FxClass,
    ) {
        // Phase 144: a death / nuke template layers 5+ emitters (flash, fire, smoke,
        // sparks, ring); the old 4-emitter cut dropped the last layer(s).
        let cap = if class == FxClass::Burst { 8 } else { 4 };
        for em in emitters.iter().take(cap) {
            self.spawn_emitter(em, pos, dir, scale, tint, class);
        }
    }

    /// Emits a sharp bright muzzle flash + tiny puff along `dir` (procedural fallback).
    pub fn spawn_muzzle_flash(&mut self, pos: [f32; 3], dir: [f32; 3], scale: f32) {
        self.class = FxClass::Weapon;
        let s = scale.clamp(0.4, 4.0);
        let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt().max(1e-4);
        let dx = dir[0] / norm;
        let dy = dir[1] / norm;
        let dz = dir[2] / norm;

        self.push_particle(
            Particle::from_two_colors(
                [pos[0] + dx * 0.4 * s, pos[1] + dy * 0.4 * s, pos[2] + dz * 0.4 * s],
                [dx * 2.5 * s, dy * 2.5 * s + 0.5, dz * 2.5 * s],
                0.0,
                0.85 * s,
                0.15 * s,
                [1.0, 0.90, 0.48, 0.95],
                [1.0, 0.42, 0.08, 0.0],
                0.16,
                0.0,
            ),
            false,
        );
    }

    /// A ground shell's lingering mark: a smoke puff that outlives the flash plus a few sparks.
    /// `size` is the world diameter of the puff's start (callers lift it to a pixel floor).
    pub fn spawn_impact_mark(&mut self, pos: [f32; 3], size: f32) {
        self.class = FxClass::Burst;
        let s = size.clamp(0.3, 6.0);
        self.push_particle(
            Particle::from_two_colors(
                [pos[0], pos[1] + 0.25, pos[2]],
                [0.0, 0.9, 0.0],
                0.3,
                s * 0.7,
                s * 2.0,
                [0.30, 0.27, 0.24, 0.55],
                [0.16, 0.15, 0.15, 0.0],
                0.9 + s * 0.12,
                1.0,
            ),
            false,
        );
        for _ in 0..4 {
            let vx = self.rand_signed() * s * 2.2;
            let vy = (0.8 + self.rand01()) * s * 2.0;
            let vz = self.rand_signed() * s * 2.2;
            let life = 0.3 + self.rand01() * 0.25;
            self.push_particle(
                Particle::from_two_colors(
                    pos,
                    [vx, vy, vz],
                    -9.8,
                    (s * 0.22).max(0.12),
                    0.04,
                    [1.0, 0.82, 0.35, 0.95],
                    [0.95, 0.30, 0.05, 0.0],
                    life,
                    0.0,
                ),
                false,
            );
        }
    }

    /// Phase 144: brief additive ground glow (the terrain light flash of an impact / death).
    pub fn spawn_ground_flash(&mut self, pos: [f32; 3], radius: f32) {
        self.class = FxClass::Burst;
        let r = radius.clamp(1.0, 45.0);
        self.push_particle(
            Particle::from_two_colors(
                [pos[0], pos[1] + 0.22, pos[2]],
                [0.0, 0.0, 0.0],
                0.0,
                r * 0.8,
                r * 2.6,
                [1.0, 0.86, 0.55, 0.85],
                [1.0, 0.50, 0.16, 0.0],
                0.55 + r * 0.012,
                2.0,
            ),
            true,
        );
    }

    /// Owner playtest: an anti-air flak shell bursting in the air, readable from play zoom. A
    /// white-orange flash, a dark smoke puff that hangs and drifts for about a second and a half,
    /// and a few hot fragments. `radius` is the shell's damage radius in metres; the burst is
    /// scattered inside it so a battery firing at one target fills a patch of sky with puffs
    /// instead of stacking them on one point.
    pub fn spawn_flak_burst(&mut self, pos: [f32; 3], radius: f32) {
        self.class = FxClass::Burst;
        let r = radius.clamp(1.0, 3.0);
        let at = [
            pos[0] + self.rand_signed() * r * 0.55,
            pos[1] + self.rand_signed() * r * 0.35,
            pos[2] + self.rand_signed() * r * 0.55,
        ];
        // Flash.
        self.push_particle(
            Particle::from_two_colors(
                at,
                [0.0, 0.0, 0.0],
                0.0,
                r * 0.3,
                r * 0.85,
                [1.0, 0.97, 0.85, 1.0],
                [1.0, 0.55, 0.12, 0.0],
                0.16,
                0.0,
            ),
            true,
        );
        // Smoke: one core puff and three lobes drifting apart.
        for i in 0..4 {
            let k = if i == 0 { 0.0 } else { 1.0 };
            let v = [self.rand_signed() * 1.1 * k, 0.25 + self.rand01() * 0.5, self.rand_signed() * 1.1 * k];
            let life = 1.2 + self.rand01() * 0.6;
            self.push_particle(
                Particle::from_two_colors(
                    [at[0] + v[0] * 0.3, at[1], at[2] + v[2] * 0.3],
                    v,
                    0.0,
                    r * (0.4 - 0.08 * k),
                    r * (1.1 - 0.2 * k),
                    [0.16, 0.15, 0.14, 0.78],
                    [0.34, 0.33, 0.32, 0.0],
                    life,
                    1.0,
                ),
                i == 0,
            );
        }
        // Fragments.
        for _ in 0..5 {
            let v = [self.rand_signed() * 7.0, self.rand_signed() * 5.0 + 1.0, self.rand_signed() * 7.0];
            let life = 0.35 + self.rand01() * 0.2;
            self.push_particle(
                Particle::from_two_colors(
                    at,
                    v,
                    6.0,
                    0.22,
                    0.05,
                    [1.0, 0.85, 0.45, 1.0],
                    [1.0, 0.35, 0.05, 0.0],
                    life,
                    0.0,
                ),
                false,
            );
        }
    }

    /// Emits a multi-layered explosion: flash core, radial hot sparks, smoke plume, and ground ring.
    pub fn spawn_explosion(&mut self, pos: [f32; 3], radius: f32) {
        self.class = FxClass::Burst;
        let r = radius.clamp(1.0, 18.0);
        // Phase 144: white-hot first frame (FA's flash emitters), then the fireball.
        self.push_particle(
            Particle::from_two_colors(
                pos,
                [0.0, 0.4, 0.0],
                0.0,
                r * 0.7,
                r * 1.9,
                [1.0, 1.0, 0.96, 1.0],
                [1.0, 0.72, 0.30, 0.0],
                0.22,
                0.0,
            ),
            true,
        );
        self.push_particle(
            Particle::from_two_colors(
                pos,
                [0.0, 0.6, 0.0],
                0.0,
                r * 1.4,
                r * 2.6,
                [1.0, 0.88, 0.45, 1.0],
                [1.0, 0.25, 0.04, 0.0],
                0.35,
                0.0,
            ),
            true,
        );

        // Expanding shockwave ring on the ground
        self.push_particle(
            Particle::from_two_colors(
                [pos[0], pos[1] + 0.22, pos[2]],
                [0.0, 0.0, 0.0],
                0.0,
                r * 0.6,
                r * 3.8,
                [1.0, 0.72, 0.32, 0.85],
                [1.0, 0.45, 0.15, 0.0],
                0.55,
                2.0,
            ),
            true,
        );

        let spark_count = ((r * 2.5) as usize).clamp(4, 14);
        for _ in 0..spark_count {
            let vx = self.rand_signed() * r * 3.2;
            let vy = (0.4 + self.rand01() * 1.1) * r * 2.4;
            let vz = self.rand_signed() * r * 3.2;
            let life = 0.45 + self.rand01() * 0.4;
            self.push_particle(
                Particle::from_two_colors(
                    pos,
                    [vx, vy, vz],
                    -9.8,
                    0.28 + r * 0.08,
                    0.06,
                    [1.0, 0.80, 0.28, 0.98],
                    [0.95, 0.22, 0.02, 0.0],
                    life,
                    0.0,
                ),
                false,
            );
        }

        // Phase 144: dark debris chunks arc out of big explosions (FA debris emitters).
        if r >= 5.0 {
            for _ in 0..((r * 0.9) as usize).clamp(3, 9) {
                let vx = self.rand_signed() * r * 2.6;
                let vy = (0.7 + self.rand01() * 1.3) * r * 1.9;
                let vz = self.rand_signed() * r * 2.6;
                let life = 0.9 + self.rand01() * 0.8;
                self.push_particle(
                    Particle::from_two_colors(
                        pos,
                        [vx, vy, vz],
                        -9.8,
                        0.30 + r * 0.05,
                        0.10,
                        [0.16, 0.14, 0.13, 0.95],
                        [0.08, 0.07, 0.07, 0.0],
                        life,
                        1.0,
                    ),
                    false,
                );
            }
        }

        let smoke_count = ((r * 1.4) as usize).clamp(3, 8);
        for _ in 0..smoke_count {
            let ox = self.rand_signed() * r * 0.45;
            let oz = self.rand_signed() * r * 0.45;
            let vy = 1.4 + self.rand01() * 1.6;
            // Phase 144: smoke outlives the flash by seconds on big deaths, not 1.7 s flat.
            let life = (1.1 + self.rand01() * 0.6) * (1.0 + r * 0.16);
            self.push_particle(
                Particle::from_two_colors(
                    [pos[0] + ox, pos[1] + 0.3, pos[2] + oz],
                    [ox * 0.5, vy, oz * 0.5],
                    0.4,
                    r * 0.9,
                    r * 2.4,
                    [0.22, 0.20, 0.19, 0.68],
                    [0.12, 0.12, 0.13, 0.0],
                    life,
                    1.0,
                ),
                false,
            );
        }
    }

    /// Phase 144: FA's commander-death / strategic-nuke sequence at FA scale. The Death
    /// Nuke's outer ring reaches 40 m (FA `nuke_concussion_ring_*` end sizes 76–90), the
    /// fireball and mushroom plume (`nuke_plume_01`, 390-tick particle life) climb and
    /// linger for many seconds — the old version ended at 48 units / 3.7 s.
    pub fn spawn_acu_nuke(&mut self, pos: [f32; 3]) {
        self.class = FxClass::Burst;
        // White flash (first frames), then the expanding fireball.
        self.push_particle(
            Particle::from_two_colors(
                [pos[0], pos[1] + 2.0, pos[2]],
                [0.0, 1.0, 0.0],
                0.0,
                7.0,
                34.0,
                [1.0, 1.0, 0.97, 1.0],
                [1.0, 0.78, 0.38, 0.0],
                0.55,
                0.0,
            ),
            true,
        );
        self.push_particle(
            Particle::from_two_colors(
                [pos[0], pos[1] + 2.5, pos[2]],
                [0.0, 2.2, 0.0],
                0.0,
                9.0,
                56.0,
                [1.0, 0.96, 0.78, 1.0],
                [1.0, 0.38, 0.05, 0.0],
                2.6,
                0.0,
            ),
            true,
        );
        self.spawn_ground_flash(pos, 34.0);

        // Dual concentric ground shockwaves out to the outer ring (76–90 in FA).
        for (size_end, life, col) in [(88.0, 2.3, [1.0, 0.88, 0.58, 0.92]), (72.0, 1.7, [0.85, 0.94, 1.0, 0.72])] {
            self.push_particle(
                Particle::from_two_colors(
                    [pos[0], pos[1] + 0.35, pos[2]],
                    [0.0, 0.0, 0.0],
                    0.0,
                    3.0,
                    size_end,
                    col,
                    [col[0], col[1], col[2], 0.0],
                    life,
                    2.0,
                ),
                true,
            );
        }

        // Fire stem climbing into the cap.
        for i in 0..10 {
            let frac = i as f32 / 10.0;
            let angle = frac * std::f32::consts::TAU + self.rand01();
            let (s, c) = angle.sin_cos();
            let v_up = 5.0 + self.rand01() * 3.5;
            let life = 2.4 + self.rand01();
            self.push_particle(
                Particle::from_two_colors(
                    [pos[0] + c * 2.2, pos[1] + 1.2 + frac * 7.0, pos[2] + s * 2.2],
                    [c * 2.4, v_up, s * 2.4],
                    0.25,
                    4.6,
                    12.0,
                    [1.0, 0.62, 0.15, 0.92],
                    [0.30, 0.12, 0.05, 0.0],
                    life,
                    0.0,
                ),
                true,
            );
        }
        // Mushroom cap + long smoke (the part that must still be there at t = 10 s).
        for i in 0..22 {
            let frac = i as f32 / 22.0;
            let angle = frac * std::f32::consts::TAU + self.rand01() * 0.6;
            let (s, c) = angle.sin_cos();
            let cap_r = 3.0 + frac * 9.0;
            let v_out = 2.0 + self.rand01() * 2.5;
            let v_up = 1.1 + self.rand01() * 1.4;
            let life = 8.5 + self.rand01() * 4.5;
            self.push_particle(
                Particle::from_two_colors(
                    [pos[0] + c * cap_r, pos[1] + 8.5 + frac * 4.0, pos[2] + s * cap_r],
                    [c * v_out, v_up, s * v_out],
                    0.12,
                    6.0,
                    21.0,
                    [0.26, 0.23, 0.21, 0.80],
                    [0.11, 0.10, 0.10, 0.0],
                    life,
                    1.0,
                ),
                true,
            );
        }
        // Ground dust rolling outward, low and slow.
        for i in 0..10 {
            let angle = (i as f32 / 10.0) * std::f32::consts::TAU + self.rand01() * 0.5;
            let (s, c) = angle.sin_cos();
            let life = 5.5 + self.rand01() * 2.5;
            self.push_particle(
                Particle::from_two_colors(
                    [pos[0] + c * 3.0, pos[1] + 0.7, pos[2] + s * 3.0],
                    [c * 7.5, 0.5, s * 7.5],
                    0.0,
                    5.0,
                    17.0,
                    [0.32, 0.28, 0.24, 0.62],
                    [0.14, 0.13, 0.12, 0.0],
                    life,
                    1.0,
                ),
                true,
            );
        }
        // Hot debris on ballistic arcs.
        for _ in 0..14 {
            let vx = self.rand_signed() * 15.0;
            let vy = 9.0 + self.rand01() * 13.0;
            let vz = self.rand_signed() * 15.0;
            let life = 1.6 + self.rand01() * 1.1;
            self.push_particle(
                Particle::from_two_colors(
                    pos,
                    [vx, vy, vz],
                    -9.8,
                    0.42,
                    0.08,
                    [1.0, 0.82, 0.30, 0.98],
                    [0.90, 0.20, 0.02, 0.0],
                    life,
                    0.0,
                ),
                true,
            );
        }
    }

    /// Phase 207: one particle of a staged strategic-nuke effect ([`crate::nuke_fx`]): burst
    /// class, high priority (evicts the oldest burst particle when the class is full).
    pub fn push_nuke(&mut self, p: Particle) {
        self.class = FxClass::Burst;
        self.push_particle(p, true);
    }

    /// Phase 207: `n` particles of FA emitter `em` at emitter tick `x`, in FA's own units:
    /// `StartSize` / `EndSize` are the half width of FA's `-1..1` particle quad
    /// (`particle.fx` `ParticleVS`), so the drawn width is twice the curve value times `scale`
    /// (`ScaleEmitter`); `LifetimeCurve` is in ticks (10 per second), velocity and acceleration
    /// per tick. No size / life clamps of [`Self::spawn_emitter`] apart from a 400 m width and
    /// a 60 s life. `carrier_vel` is added (emitters riding FA effect projectiles).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_emitter_fa_metric(
        &mut self,
        em: &CompiledEmitter,
        pos: [f32; 3],
        carrier_vel: [f32; 3],
        x: f32,
        scale: f32,
        n: usize,
        tint: Option<[f32; 4]>,
        edge: crate::effects::SpriteEdge,
    ) {
        use crate::effects::SpriteEdge;
        self.class = FxClass::Burst;
        let bp = &em.bp;
        let s = scale.clamp(0.05, 20.0);
        let strips = bp.texture_strip_count.max(1);
        let frames = bp.texture_frame_count.max(1);
        // Mode 10: additive masked by the texture's alpha (FA `SrcAlpha, One`), for sprites
        // whose shape lives in alpha; mode 5 lifts by the brightest channel (alpha-less art).
        // An alpha-blended sprite on an opaque black border would draw a black square: it
        // draws additively (its black adds nothing).
        let mode = if em.has_texture {
            match (bp.blend_mode.is_additive(), edge) {
                (true, SpriteEdge::AlphaShape) => 10.0,
                (true, _) | (false, SpriteEdge::BlackOpaque) => 5.0,
                (false, _) => 4.0,
            }
        } else if bp.blend_mode.is_additive() {
            0.0
        } else {
            1.0
        };
        let tps = MOHO_TICK_HZ;
        for _ in 0..n {
            let mut r = || self.rand_signed();
            let life_ticks = bp.lifetime_curve.sample(x, r()).abs();
            let lifetime = (life_ticks / tps).clamp(0.1, 60.0);
            let speed = bp.velocity.sample(x, r()) * tps * s;
            let d = [bp.x_dir.sample(x, r()), bp.y_dir.sample(x, r()), bp.z_dir.sample(x, r())];
            let vel = [d[0] * speed + carrier_vel[0], d[1] * speed + carrier_vel[1], d[2] * speed + carrier_vel[2]];
            let off = [bp.x_pos.sample(x, r()) * s, bp.y_pos.sample(x, r()) * s, bp.z_pos.sample(x, r()) * s];
            let mut accel =
                [bp.x_accel.sample(x, r()) * tps, bp.y_accel.sample(x, r()) * tps, bp.z_accel.sample(x, r()) * tps];
            if bp.gravity {
                accel[1] -= 9.8;
            }
            let (a0, a1, a2) =
                (bp.start_size.sample(x, r()).abs(), bp.end_size.sample(x, r()).abs(), bp.size.sample(x, r()).abs());
            let (h0, h1) = if a0 > 1e-4 || a1 > 1e-4 { (a0, a1) } else { (a2, a2) };
            let size_start = (2.0 * h0 * s).clamp(0.05, 400.0);
            let size_end = (2.0 * h1 * s).clamp(0.0, 400.0);
            let rotation = bp.init_rot.sample(x, r()).to_radians();
            let rot_rate = (bp.rot_rate.sample(x, r()) * tps * 0.25).to_radians();
            let uv_rect = if strips > 1 || frames > 1 {
                let sel = bp.tex_select.sample(x, r()).abs().floor() as u32;
                let (si, fi) = (sel % strips, (sel / strips) % frames);
                let (du, dv) = (1.0 / frames as f32, 1.0 / strips as f32);
                [fi as f32 * du, si as f32 * dv, (fi + 1) as f32 * du, (si + 1) as f32 * dv]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };
            let mut ramp = em.ramp;
            if let Some(t) = tint {
                for stop in &mut ramp.stops {
                    for c in 0..4 {
                        stop[c] = (stop[c] * t[c]).clamp(0.0, 1.5);
                    }
                }
            }
            if bp.blend_mode == crate::effects::BlendMode::Refract {
                for stop in &mut ramp.stops {
                    stop[3] *= 0.45;
                }
            }
            let p = Particle {
                pos: [pos[0] + off[0], pos[1] + off[1] + if bp.flat { 0.2 } else { 0.0 }, pos[2] + off[2]],
                vel,
                accel: accel.map(|a| a.clamp(-60.0, 60.0)),
                drag: 0.0,
                size_start,
                size_end,
                ramp,
                age: 0.0,
                lifetime,
                rotation,
                rot_rate,
                mode,
                tex_layer: if em.has_texture { em.tex_layer } else { 0 },
                uv_rect,
                flat: bp.flat,
            };
            self.push_particle(p, true);
        }
    }

    /// Emits engineering build / repair welding sparks tinted slightly toward team color.
    pub fn spawn_build_spark(&mut self, pos: [f32; 3], team_rgb: [f32; 3]) {
        self.class = FxClass::Ambient;
        for _ in 0..2 {
            let vx = self.rand_signed() * 2.2;
            let vy = 1.0 + self.rand01() * 2.8;
            let vz = self.rand_signed() * 2.2;
            self.push_particle(
                Particle::from_two_colors(
                    pos,
                    [vx, vy, vz],
                    -6.5,
                    0.45,
                    0.10,
                    [0.45 + team_rgb[0] * 0.55, 0.72 + team_rgb[1] * 0.28, 0.90 + team_rgb[2] * 0.10, 0.90],
                    [team_rgb[0], team_rgb[1], 1.0, 0.0],
                    0.32,
                    0.0,
                ),
                false,
            );
        }
    }

    /// Phase 191: one particle of a content faction's builder effect (sap mote, weld spark,
    /// facet glint; `crate::construction_style::builder_motes`).
    pub fn spawn_mote(
        &mut self,
        pos: [f32; 3],
        vel: [f32; 3],
        gravity: f32,
        size: [f32; 2],
        rgba: [[f32; 4]; 2],
        life: f32,
    ) {
        self.class = FxClass::Ambient;
        self.push_particle(
            Particle::from_two_colors(pos, vel, gravity, size[0], size[1], rgba[0], rgba[1], life, 0.0),
            false,
        );
    }

    /// Phase 153: one tick of a burning tree: a flame lick (additive) and a smoke puff,
    /// weaker as the fire dies down (`strength` 1 → 0).
    pub fn spawn_tree_fire(&mut self, pos: [f32; 3], strength: f32) {
        self.class = FxClass::Ambient;
        let k = strength.clamp(0.0, 1.0);
        if k <= 0.02 {
            return;
        }
        let jx = self.rand_signed() * 0.6;
        let jz = self.rand_signed() * 0.6;
        let (r0, r1, r2, r3, r4) = (self.rand01(), self.rand01(), self.rand01(), self.rand01(), self.rand01());
        self.push_particle(
            Particle::from_two_colors(
                [pos[0] + jx, pos[1], pos[2] + jz],
                [jx * 0.3, 1.6 + r0 * 1.2, jz * 0.3],
                0.0,
                0.9 + 0.8 * k,
                0.3,
                [1.0, 0.62, 0.22, 0.85 * k],
                [0.85, 0.22, 0.05, 0.0],
                0.45 + r1 * 0.25,
                0.0,
            ),
            false,
        );
        if r2 < 0.6 {
            self.push_particle(
                Particle::from_two_colors(
                    [pos[0] + jx, pos[1] + 0.8, pos[2] + jz],
                    [jx * 0.4 + 0.25, 1.1 + r3 * 0.8, jz * 0.4],
                    0.15,
                    1.0 + 0.6 * k,
                    3.2 + 2.0 * k,
                    [0.20, 0.18, 0.17, 0.42 * k + 0.12],
                    [0.10, 0.10, 0.11, 0.0],
                    2.2 + r4 * 1.4,
                    1.0,
                ),
                false,
            );
        }
    }

    /// Emits an electric shield impact shimmer.
    pub fn spawn_shield_hit(&mut self, pos: [f32; 3], team_rgb: [f32; 3]) {
        self.class = FxClass::Ambient;
        self.push_particle(
            Particle::from_two_colors(
                pos,
                [0.0, 0.3, 0.0],
                0.0,
                2.2,
                4.5,
                [(team_rgb[0] + 0.4).min(1.0), (team_rgb[1] + 0.6).min(1.0), 1.0, 0.92],
                [0.35, 0.78, 1.0, 0.0],
                0.28,
                0.0,
            ),
            false,
        );
    }

    /// Emits a dense missile exhaust puff.
    pub fn spawn_missile_trail(&mut self, pos: [f32; 3]) {
        self.class = FxClass::Trail;
        let vx = self.rand_signed() * 0.4;
        let vz = self.rand_signed() * 0.4;
        self.push_particle(
            Particle::from_two_colors(
                pos,
                [vx, 0.3, vz],
                0.1,
                0.65,
                1.9,
                [0.85, 0.86, 0.88, 0.62],
                [0.45, 0.47, 0.50, 0.0],
                0.75,
                1.0,
            ),
            false,
        );
    }

    /// Emits a thin, long-lived condensation puff behind an aircraft wingtip.
    pub fn spawn_contrail(&mut self, pos: [f32; 3], size: f32) {
        self.class = FxClass::Trail;
        let s = size.clamp(0.2, 3.0);
        let vx = self.rand_signed() * 0.08;
        let vz = self.rand_signed() * 0.08;
        self.push_particle(
            Particle::from_two_colors(
                pos,
                [vx, 0.05, vz],
                0.0,
                0.45 * s,
                1.6 * s,
                [0.94, 0.95, 0.98, 0.42],
                [0.86, 0.88, 0.92, 0.0],
                1.9,
                1.0,
            ),
            false,
        );
    }

    /// Emits a flat foam patch on the water surface (`mode 3`) drifting with `vel`.
    pub fn spawn_wake(&mut self, pos: [f32; 3], vel: [f32; 3], size: f32) {
        self.class = FxClass::Ambient;
        let s = size.clamp(0.2, 8.0);
        let jx = self.rand_signed() * 0.15;
        let jz = self.rand_signed() * 0.15;
        self.push_particle(
            Particle::from_two_colors(
                pos,
                [vel[0] + jx, 0.0, vel[2] + jz],
                0.0,
                0.7 * s,
                2.6 * s,
                [0.90, 0.95, 1.0, 0.55],
                [0.80, 0.90, 0.96, 0.0],
                2.2,
                3.0,
            ),
            false,
        );
    }

    /// Phase 179: one procedural structure idle particle (`Display.IdleLife` effects of
    /// content units, and the fallback of FA emitters without effect data). `rgb` tints it;
    /// `scale` is in world units.
    pub fn spawn_idle_proc(&mut self, kind: crate::structure_idle::ProcKind, pos: [f32; 3], rgb: [f32; 3], scale: f32) {
        use crate::structure_idle::ProcKind;
        self.class = FxClass::Ambient;
        let s = scale.clamp(0.1, 6.0);
        let (jx, jz) = (self.rand_signed(), self.rand_signed());
        let r = self.rand01();
        let c = |a: f32| [rgb[0], rgb[1], rgb[2], a];
        let p = match kind {
            ProcKind::Glow => Particle::from_two_colors(
                pos,
                [0.0, 0.0, 0.0],
                0.0,
                0.9 * s,
                1.05 * s,
                c(0.55),
                c(0.0),
                0.55 + 0.2 * r,
                0.0,
            ),
            ProcKind::Motes => Particle::from_two_colors(
                [pos[0] + jx * 0.35 * s, pos[1], pos[2] + jz * 0.35 * s],
                [jx * 0.15 * s, (0.45 + 0.35 * r) * s, jz * 0.15 * s],
                0.0,
                0.22 * s,
                0.08 * s,
                c(0.9),
                c(0.0),
                1.6 + 0.8 * r,
                0.0,
            ),
            ProcKind::Smoke => Particle::from_two_colors(
                [pos[0] + jx * 0.1 * s, pos[1], pos[2] + jz * 0.1 * s],
                [jx * 0.25 * s, (1.0 + 0.5 * r) * s, jz * 0.25 * s],
                -0.15,
                0.6 * s,
                2.4 * s,
                [rgb[0] * 0.8, rgb[1] * 0.8, rgb[2] * 0.8, 0.7],
                [rgb[0], rgb[1], rgb[2], 0.0],
                2.4 + 0.6 * r,
                1.0,
            ),
            ProcKind::Steam => Particle::from_two_colors(
                [pos[0] + jx * 0.1 * s, pos[1], pos[2] + jz * 0.1 * s],
                [jx * 0.25 * s, (1.1 + 0.4 * r) * s, jz * 0.25 * s],
                -0.2,
                0.3 * s,
                1.2 * s,
                c(0.4),
                c(0.0),
                1.2 + 0.4 * r,
                1.0,
            ),
            ProcKind::Sparks => Particle::from_two_colors(
                [pos[0] + jx * 0.2 * s, pos[1], pos[2] + jz * 0.2 * s],
                [jx * 0.8 * s, (0.6 + r) * s, jz * 0.8 * s],
                -4.0,
                0.12 * s,
                0.04 * s,
                c(1.0),
                [rgb[0], rgb[1] * 0.6, rgb[2] * 0.3, 0.0],
                0.45 + 0.3 * r,
                0.0,
            ),
            ProcKind::Ripple => {
                Particle::from_two_colors(pos, [0.0, 0.0, 0.0], 0.0, 0.4 * s, 2.2 * s, c(0.45), c(0.0), 1.8, 3.0)
            }
        };
        self.push_particle(p, false);
    }

    /// Emits a few rising bubbles/spray puffs above a sinking wreck.
    pub fn spawn_bubbles(&mut self, pos: [f32; 3]) {
        self.class = FxClass::Ambient;
        for _ in 0..2 {
            let ox = self.rand_signed() * 0.8;
            let oz = self.rand_signed() * 0.8;
            let vy = 0.6 + self.rand01() * 0.9;
            self.push_particle(
                Particle::from_two_colors(
                    [pos[0] + ox, pos[1], pos[2] + oz],
                    [ox * 0.2, vy, oz * 0.2],
                    -0.4,
                    0.35,
                    1.1,
                    [0.82, 0.90, 0.96, 0.55],
                    [0.70, 0.80, 0.88, 0.0],
                    0.9,
                    1.0,
                ),
                false,
            );
        }
    }

    /// Advances all live particles by `dt_sec` seconds and removes expired ones. On the GPU
    /// path only the slot ages advance here; the step is queued for the compute pool.
    pub fn step(&mut self, dt_sec: f32) {
        if self.gpu && self.pending.entries.len() > 4 * self.slots.len() {
            // Frames built for a long time without an upload: start over instead of growing.
            self.reset_pool();
        }
        if self.gpu {
            let end = self.pending.entries.len() as u32;
            let full = self.pending.steps.len() >= MAX_PENDING_STEPS;
            match self.pending.steps.last_mut() {
                Some(last) if full => {
                    last.0 = end;
                    last.1 += dt_sec.max(0.0);
                }
                _ => self.pending.steps.push((end, dt_sec)),
            }
        }
        if dt_sec <= 0.0 {
            return;
        }
        for c in 0..FX_CLASSES {
            if self.gpu {
                // Same `age += dt` as `cs_integrate`; a vectorised pass, then the (few) deaths.
                for a in &mut self.classes[c].live_age {
                    *a += dt_sec;
                }
            }
            let mut i = 0;
            while i < self.classes[c].live.len() {
                let cp = &mut self.classes[c];
                let slot = cp.live[i] as usize;
                let alive = if self.gpu {
                    cp.live_age[i] < cp.live_life[i]
                } else {
                    let p = &mut self.particles[slot];
                    let alive = p.step(dt_sec);
                    cp.live_age[i] = p.age;
                    alive
                };
                if alive {
                    i += 1;
                } else {
                    self.release(c, slot as u32);
                }
            }
            while let Some(&(s, g)) = self.classes[c].fifo.front() {
                let m = self.slots[s as usize];
                if m.generation == g && m.live_idx != u32::MAX {
                    break;
                }
                self.classes[c].fifo.pop_front();
            }
        }
    }

    /// CPU fallback: the live particle in `slot`, if any.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn particle(&self, slot: usize) -> Option<&Particle> {
        let m = self.slots.get(slot)?;
        if m.live_idx == u32::MAX { None } else { self.particles.get(slot) }
    }

    /// Builds camera-facing billboard quads and horizontal ground quads ready for `vfx_pipeline`.
    #[cfg_attr(not(test), allow(dead_code))] // the renderer builds ranges in parallel
    pub fn build_billboards(&self, cam_right: [f32; 3], cam_up: [f32; 3]) -> (Vec<VfxVertex>, Vec<u32>) {
        let n = self.active_count();
        let mut verts = Vec::with_capacity(n * 4);
        let mut indices = Vec::with_capacity(n * 6);
        self.build_billboards_into(0..self.slot_count(), cam_right, cam_up, None, &mut verts, &mut indices);
        (verts, indices)
    }

    /// Phase 74: [`Self::build_billboards`] for the live particles in slots `range`, appended to
    /// `verts` / `indices` (indices relative to `verts`). Phase 78: slot order; particles
    /// outside `planes` (when given) are skipped. Nothing on the GPU path.
    pub fn build_billboards_into(
        &self,
        range: std::ops::Range<usize>,
        cam_right: [f32; 3],
        cam_up: [f32; 3],
        planes: Option<&[[f32; 4]; 6]>,
        verts: &mut Vec<VfxVertex>,
        indices: &mut Vec<u32>,
    ) {
        let range = range.start.min(self.particles.len())..range.end.min(self.particles.len());
        for slot in range {
            if self.slots[slot].live_idx == u32::MAX {
                continue;
            }
            let p = &self.particles[slot];
            let b = p.billboard(cam_right, cam_up);
            if planes.is_some_and(|pl| !billboard_visible(&b, pl)) {
                continue;
            }
            let (c, rx, ux, col) = (b.center, b.axis_r, b.axis_u, b.color);
            let [u0, v0, u1, v1] = b.uv;
            let base = verts.len() as u32;
            let vtx = |sx: f32, sy: f32, uv: [f32; 2]| VfxVertex {
                position: [
                    c[0] + sx * rx[0] + sy * ux[0],
                    c[1] + sx * rx[1] + sy * ux[1],
                    c[2] + sx * rx[2] + sy * ux[2],
                ],
                uv,
                color: col,
                mode: p.mode,
                tex_layer: p.tex_layer,
            };
            verts.extend_from_slice(&[
                vtx(-1.0, -1.0, [u0, v0]),
                vtx(1.0, -1.0, [u1, v0]),
                vtx(1.0, 1.0, [u1, v1]),
                vtx(-1.0, 1.0, [u0, v1]),
            ]);
            indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
}
/// Appends one camera-facing glow billboard (`mode 0`) that lives for this frame only.
pub fn append_glow(
    verts: &mut Vec<VfxVertex>,
    indices: &mut Vec<u32>,
    pos: [f32; 3],
    size: f32,
    color: [f32; 4],
    cam_right: [f32; 3],
    cam_up: [f32; 3],
) {
    let h = size * 0.5;
    let r = [cam_right[0] * h, cam_right[1] * h, cam_right[2] * h];
    let u = [cam_up[0] * h, cam_up[1] * h, cam_up[2] * h];
    let base = verts.len() as u32;
    for (sx, sy, uv) in
        [(-1.0, -1.0, [0.0, 0.0]), (1.0, -1.0, [1.0, 0.0]), (1.0, 1.0, [1.0, 1.0]), (-1.0, 1.0, [0.0, 1.0])]
    {
        verts.push(VfxVertex {
            position: [pos[0] + r[0] * sx + u[0] * sy, pos[1] + r[1] * sx + u[1] * sy, pos[2] + r[2] * sx + u[2] * sy],
            uv,
            color,
            mode: 0.0,
            tex_layer: 0,
        });
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Appends a view-aligned glowing streak quad from `a` to `b` (`width` across), e.g. a shell
/// tracer. The radial glow mask in UV space stretches into an elongated ellipse along the quad.
#[cfg_attr(not(test), allow(dead_code))]
pub fn append_streak(
    verts: &mut Vec<VfxVertex>,
    indices: &mut Vec<u32>,
    a: [f32; 3],
    b: [f32; 3],
    width: f32,
    color: [f32; 4],
    eye: [f32; 3],
) {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, (a[2] + b[2]) * 0.5];
    let v = [eye[0] - mid[0], eye[1] - mid[1], eye[2] - mid[2]];
    let mut s = [d[1] * v[2] - d[2] * v[1], d[2] * v[0] - d[0] * v[2], d[0] * v[1] - d[1] * v[0]];
    let sl = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
    if sl < 1e-6 {
        return;
    }
    let hw = width * 0.5 / sl;
    s = [s[0] * hw, s[1] * hw, s[2] * hw];
    let base = verts.len() as u32;
    for (p, side, uv) in [(a, -1.0, [0.0, 0.0]), (b, -1.0, [1.0, 0.0]), (b, 1.0, [1.0, 1.0]), (a, 1.0, [0.0, 1.0])] {
        verts.push(VfxVertex {
            position: [p[0] + s[0] * side, p[1] + s[1] * side, p[2] + s[2] * side],
            uv,
            color,
            mode: 0.0,
            tex_layer: 0,
        });
    }
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Appends a view-aligned FA `BeamBlueprint` textured ribbon from `a` to `b`, scrolling UVs with `time_sec`.
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub fn append_fa_beam(
    verts: &mut Vec<VfxVertex>,
    indices: &mut Vec<u32>,
    a: [f32; 3],
    b: [f32; 3],
    beam: &CompiledBeam,
    width_scale: f32,
    time_sec: f32,
    eye: [f32; 3],
    tint: Option<[f32; 3]>,
) {
    append_fa_beam_ex(verts, indices, a, b, beam, width_scale, 0.0, false, time_sec, eye, tint);
}

/// Phase 181: FA `BeamBlueprint` ribbon with Phase 140 pixel-floor width (`min_width_m`) and
/// optional tail fade (`fade_end`, used for attached projectile bolts & missile exhaust flames).
#[allow(clippy::too_many_arguments)]
pub fn append_fa_beam_ex(
    verts: &mut Vec<VfxVertex>,
    indices: &mut Vec<u32>,
    a: [f32; 3],
    b: [f32; 3],
    beam: &CompiledBeam,
    width_scale: f32,
    min_width_m: f32,
    fade_end: bool,
    time_sec: f32,
    eye: [f32; 3],
    tint: Option<[f32; 3]>,
) {
    let width = (beam.bp.thickness * 4.8 * width_scale).max(min_width_m).clamp(0.10, 4.0);
    append_fa_beam_w(verts, indices, a, b, beam, width, fade_end, time_sec, eye, tint);
}

/// Phase 208: full width (m) FA draws a `BeamBlueprint` of `Thickness` 1 at: `particle.fx`
/// `BeamVS` moves each vertex `normalize(offset) * Size.w` (the thickness) to one side or the
/// other of the beam axis, so the quad spans twice the thickness.
pub const FA_BEAM_WIDTH_PER_THICKNESS: f32 = 2.0;

/// Phase 208: FA `BeamBlueprint` ribbon `width_m` wide (full width; callers apply FA's
/// [`FA_BEAM_WIDTH_PER_THICKNESS`] and any screen-pixel floor), else as [`append_fa_beam_ex`].
#[allow(clippy::too_many_arguments)]
pub fn append_fa_beam_w(
    verts: &mut Vec<VfxVertex>,
    indices: &mut Vec<u32>,
    a: [f32; 3],
    b: [f32; 3],
    beam: &CompiledBeam,
    width_m: f32,
    fade_end: bool,
    time_sec: f32,
    eye: [f32; 3],
    tint: Option<[f32; 3]>,
) {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let seg_len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if seg_len < 1e-4 || !width_m.is_finite() || width_m <= 0.0 {
        return;
    }
    let mid = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, (a[2] + b[2]) * 0.5];
    let v = [eye[0] - mid[0], eye[1] - mid[1], eye[2] - mid[2]];
    let mut s = [d[1] * v[2] - d[2] * v[1], d[2] * v[0] - d[0] * v[2], d[0] * v[1] - d[1] * v[0]];
    let sl = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
    if sl < 1e-6 {
        return;
    }
    let width = width_m;
    let hw = width * 0.5 / sl;
    s = [s[0] * hw, s[1] * hw, s[2] * hw];
    let s_end = if fade_end { [s[0] * 0.35, s[1] * 0.35, s[2] * 0.35] } else { s };

    let apply_tint = |c: [f32; 4]| -> [f32; 4] {
        let mut out = [c[0], c[1], c[2], c[3].max(0.55)];
        if let Some(t) = tint {
            out[0] = (out[0] * 0.65 + t[0] * 0.35).clamp(0.0, 1.5);
            out[1] = (out[1] * 0.65 + t[1] * 0.35).clamp(0.0, 1.5);
            out[2] = (out[2] * 0.65 + t[2] * 0.35).clamp(0.0, 1.5);
        }
        out
    };
    let c0 = apply_tint(beam.bp.start_color);
    // Phase 159: an alpha-blended beam whose `EndColor` is all zero fades out towards its end
    // (FA: alpha 0 = transparent). The alpha floor above used to turn that end opaque black, so
    // Aeon's material strands went dark before reaching the build.
    let mut c1 = if !beam.bp.blend_mode.is_additive() && beam.bp.end_color == [0.0; 4] {
        [c0[0], c0[1], c0[2], c0[3] * 0.25]
    } else {
        apply_tint(beam.bp.end_color)
    };
    if fade_end {
        c1[3] = 0.0;
    }

    let v_rep = (seg_len * beam.bp.repeat_rate * 0.25).clamp(1.0, 16.0);
    let u_off = beam.bp.u_shift * time_sec * 4.0;
    let v_off = beam.bp.v_shift * time_sec * 4.0;
    let mode = if beam.has_texture {
        if beam.bp.blend_mode.is_additive() { 7.0 } else { 6.0 }
    } else if beam.bp.blend_mode.is_additive() {
        8.0
    } else {
        9.0
    };
    let tex_layer = if beam.has_texture { beam.tex_layer } else { 0 };
    let v0 = if beam.has_texture { v_off } else { 0.85 };
    let v1 = if beam.has_texture { v_rep + v_off } else { if fade_end { 0.0 } else { 0.85 } };

    let base = verts.len() as u32;
    verts.extend_from_slice(&[
        VfxVertex { position: [a[0] - s[0], a[1] - s[1], a[2] - s[2]], uv: [u_off, v0], color: c0, mode, tex_layer },
        VfxVertex {
            position: [a[0] + s[0], a[1] + s[1], a[2] + s[2]],
            uv: [1.0 + u_off, v0],
            color: c0,
            mode,
            tex_layer,
        },
        VfxVertex {
            position: [b[0] + s_end[0], b[1] + s_end[1], b[2] + s_end[2]],
            uv: [1.0 + u_off, v1],
            color: c1,
            mode,
            tex_layer,
        },
        VfxVertex {
            position: [b[0] - s_end[0], b[1] - s_end[1], b[2] - s_end[2]],
            uv: [u_off, v1],
            color: c1,
            mode,
            tex_layer,
        },
    ]);
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// Phase 181: builds a camera-aligned multi-station ribbon along `pts` (`pts[0]` = head at the
/// projectile, `pts[n-1]` = tail behind it) using an FA `TrailEmitterBlueprint`'s width,
/// 4-stop color ramp, scrolling UV texture, and smooth zero-alpha tail taper.
#[allow(clippy::too_many_arguments)]
pub fn append_fa_trail_ribbon(
    verts: &mut Vec<VfxVertex>,
    indices: &mut Vec<u32>,
    pts: &[[f32; 3]],
    trail: &CompiledTrail,
    min_width_m: f32,
    max_width_m: f32,
    time_sec: f32,
    eye: [f32; 3],
) {
    if pts.len() < 2 {
        return;
    }
    let n = pts.len();
    let mut cum_len = [0.0f32; 8];
    let n = n.min(cum_len.len());
    let mut total_len = 0.0f32;
    for i in 1..n {
        let d = [pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1], pts[i][2] - pts[i - 1][2]];
        total_len += (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        cum_len[i] = total_len;
    }
    if total_len < 1e-4 {
        return;
    }
    // FA trail textures concentrate brightness inside the middle ~35% of U, so the quad width
    // scales gently from `trail.bp.size` and holds the Phase 140 screen-pixel floor.
    let base_w = (trail.bp.size * 2.8).max(min_width_m).clamp(0.08, max_width_m.max(0.08));
    let v_rep = (total_len * trail.bp.texture_repeat_rate * 0.25).clamp(0.5, 12.0);
    let u_off = trail.bp.u_shift * time_sec * 3.0;
    let v_off = trail.bp.v_shift * time_sec * 3.0;
    let additive = trail.bp.blend_mode.is_additive();
    let mode = if trail.has_texture {
        if additive { 7.0 } else { 6.0 }
    } else if additive {
        8.0
    } else {
        9.0
    };
    let tex_layer = if trail.has_texture { trail.tex_layer } else { 0 };

    let mut side_vecs = [[0.0f32; 3]; 8];
    let mut valid = false;
    for i in 0..n {
        let p = pts[i];
        let dir = if i == 0 {
            [pts[0][0] - pts[1][0], pts[0][1] - pts[1][1], pts[0][2] - pts[1][2]]
        } else if i + 1 == n {
            [pts[i - 1][0] - pts[i][0], pts[i - 1][1] - pts[i][1], pts[i - 1][2] - pts[i][2]]
        } else {
            [pts[i - 1][0] - pts[i + 1][0], pts[i - 1][1] - pts[i + 1][1], pts[i - 1][2] - pts[i + 1][2]]
        };
        let v = [eye[0] - p[0], eye[1] - p[1], eye[2] - p[2]];
        let s = [dir[1] * v[2] - dir[2] * v[1], dir[2] * v[0] - dir[0] * v[2], dir[0] * v[1] - dir[1] * v[0]];
        let sl = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
        if sl > 1e-6 {
            let t = cum_len[i] / total_len;
            let hw = base_w * (1.0 - 0.62 * t) * 0.5 / sl;
            side_vecs[i] = [s[0] * hw, s[1] * hw, s[2] * hw];
            valid = true;
        }
    }
    if !valid {
        return;
    }

    let base = verts.len() as u32;
    for i in 0..n {
        let p = pts[i];
        let s = side_vecs[i];
        let t = cum_len[i] / total_len; // 0 = head, 1 = tail
        let mut col = trail.ramp.sample(t);
        // Smooth lengthwise fade to zero at the tail (no hard rectangular end).
        let fade = (1.0 - t).powf(0.85);
        col[3] *= fade;
        if additive {
            col[0] *= 0.25 + 0.75 * fade;
            col[1] *= 0.25 + 0.75 * fade;
            col[2] *= 0.25 + 0.75 * fade;
        }
        let v_coord = if trail.has_texture { v_off + (1.0 - t) * v_rep } else { 1.0 - t };
        verts.push(VfxVertex {
            position: [p[0] - s[0], p[1] - s[1], p[2] - s[2]],
            uv: [u_off, v_coord],
            color: col,
            mode,
            tex_layer,
        });
        verts.push(VfxVertex {
            position: [p[0] + s[0], p[1] + s[1], p[2] + s[2]],
            uv: [1.0 + u_off, v_coord],
            color: col,
            mode,
            tex_layer,
        });
    }
    for i in 0..(n - 1) as u32 {
        let a = base + i * 2;
        let b = a + 2;
        indices.extend_from_slice(&[a, a + 1, b + 1, a, b + 1, b]);
    }
}

/// Phase 181: procedural soft-core tapered ribbon along `pts` (`pts[0]` = head, `pts[n-1]` = tail),
/// used for content-faction projectiles, `FA_PATH=/nonexistent` tracers, laser bolts, and weapon
/// beams without a loaded DDS texture. Never produces a hard uniform line.
#[allow(clippy::too_many_arguments)]
pub fn append_tapered_ribbon(
    verts: &mut Vec<VfxVertex>,
    indices: &mut Vec<u32>,
    pts: &[[f32; 3]],
    width: f32,
    head_color: [f32; 4],
    tail_color: [f32; 4],
    additive: bool,
    taper_tail: bool,
    eye: [f32; 3],
) {
    if pts.len() < 2 {
        return;
    }
    let n = pts.len().min(8);
    let mut cum_len = [0.0f32; 8];
    let mut total_len = 0.0f32;
    for i in 1..n {
        let d = [pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1], pts[i][2] - pts[i - 1][2]];
        total_len += (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        cum_len[i] = total_len;
    }
    if total_len < 1e-4 {
        return;
    }
    let mode = if additive { 8.0 } else { 9.0 };
    let mut side_vecs = [[0.0f32; 3]; 8];
    let mut valid = false;
    for i in 0..n {
        let p = pts[i];
        let dir = if i == 0 {
            [pts[0][0] - pts[1][0], pts[0][1] - pts[1][1], pts[0][2] - pts[1][2]]
        } else if i + 1 == n {
            [pts[i - 1][0] - pts[i][0], pts[i - 1][1] - pts[i][1], pts[i - 1][2] - pts[i][2]]
        } else {
            [pts[i - 1][0] - pts[i + 1][0], pts[i - 1][1] - pts[i + 1][1], pts[i - 1][2] - pts[i + 1][2]]
        };
        let v = [eye[0] - p[0], eye[1] - p[1], eye[2] - p[2]];
        let s = [dir[1] * v[2] - dir[2] * v[1], dir[2] * v[0] - dir[0] * v[2], dir[0] * v[1] - dir[1] * v[0]];
        let sl = (s[0] * s[0] + s[1] * s[1] + s[2] * s[2]).sqrt();
        if sl > 1e-6 {
            let t = cum_len[i] / total_len;
            let w_fac = if taper_tail { 1.0 - 0.72 * t } else { 1.0 };
            let hw = width * w_fac * 0.5 / sl;
            side_vecs[i] = [s[0] * hw, s[1] * hw, s[2] * hw];
            valid = true;
        }
    }
    if !valid {
        return;
    }
    let base = verts.len() as u32;
    for i in 0..n {
        let p = pts[i];
        let s = side_vecs[i];
        let t = cum_len[i] / total_len;
        let col = [
            head_color[0] + (tail_color[0] - head_color[0]) * t,
            head_color[1] + (tail_color[1] - head_color[1]) * t,
            head_color[2] + (tail_color[2] - head_color[2]) * t,
            (head_color[3] + (tail_color[3] - head_color[3]) * t) * if taper_tail { 1.0 - t } else { 1.0 },
        ];
        let v_coord = if taper_tail { 1.0 - t } else { 0.5 };
        verts.push(VfxVertex {
            position: [p[0] - s[0], p[1] - s[1], p[2] - s[2]],
            uv: [0.0, v_coord],
            color: col,
            mode,
            tex_layer: 0,
        });
        verts.push(VfxVertex {
            position: [p[0] + s[0], p[1] + s[1], p[2] + s[2]],
            uv: [1.0, v_coord],
            color: col,
            mode,
            tex_layer: 0,
        });
    }
    for i in 0..(n - 1) as u32 {
        let a = base + i * 2;
        let b = a + 2;
        indices.extend_from_slice(&[a, a + 1, b + 1, a, b + 1, b]);
    }
}

/// Appends a view-aligned FA `TrailEmitterBlueprint` ribbon from `tail` to `head`.
#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub fn append_fa_trail(
    verts: &mut Vec<VfxVertex>,
    indices: &mut Vec<u32>,
    tail: [f32; 3],
    head: [f32; 3],
    trail: &CompiledTrail,
    width_scale: f32,
    time_sec: f32,
    eye: [f32; 3],
) {
    let min_w = (0.16 * width_scale).clamp(0.10, 1.2);
    append_fa_trail_ribbon(verts, indices, &[head, tail], trail, min_w, 2.5, time_sec, eye);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flak burst leaves smoke hanging after its flash and fragments are gone, and clears.
    #[test]
    fn flak_burst_flash_goes_and_smoke_hangs_for_about_a_second() {
        let mut vfx = VfxSystem::new();
        vfx.spawn_flak_burst([10.0, 20.0, 10.0], 3.0);
        assert_eq!(vfx.active_count(), 10, "flash, four smoke puffs, five fragments");
        for _ in 0..16 {
            vfx.step(0.05);
        }
        assert_eq!(vfx.active_count(), 4, "0.8 s in: only the smoke is left");
        for _ in 0..24 {
            vfx.step(0.05);
        }
        assert_eq!(vfx.active_count(), 0, "gone after 2 s");
    }

    #[test]
    fn particles_spawn_advance_and_expire() {
        let mut vfx = VfxSystem::new();
        vfx.spawn_explosion([10.0, 5.0, 20.0], 3.0);
        assert!(vfx.active_count() >= 6);
        for _ in 0..10 {
            vfx.step(0.05);
        }
        assert!(vfx.active_count() > 0);
        for _ in 0..80 {
            vfx.step(0.05);
        }
        assert_eq!(vfx.active_count(), 0);
    }

    #[test]
    fn impact_mark_lingers_past_the_flash_then_expires() {
        let mut vfx = VfxSystem::new();
        vfx.spawn_impact_mark([4.0, 1.0, 4.0], 1.0);
        assert_eq!(vfx.active_count(), 5, "one smoke puff and four sparks");
        for _ in 0..8 {
            vfx.step(0.05); // 0.4 s: the sparks are gone, the smoke is still there
        }
        assert!(vfx.active_count() >= 1, "the smoke outlives the sparks");
        for _ in 0..60 {
            vfx.step(0.05);
        }
        assert_eq!(vfx.active_count(), 0);
    }

    #[test]
    fn enforces_max_particle_cap() {
        let mut vfx = VfxSystem::new();
        for i in 0..6000 {
            vfx.spawn_build_spark([i as f32 * 0.1, 1.0, 0.0], [0.2, 0.6, 1.0]);
        }
        // Phase 78: sparks are ambient effects and fill only their class budget.
        assert_eq!(vfx.active_count(), PoolBudgets::CPU.0[FxClass::Ambient as usize] as usize);
        assert_eq!(PoolBudgets::CPU.total() as usize, MAX_PARTICLES);
        assert!(vfx.stats().dropped_full > 0);
    }

    /// Phase 78: a full burst class evicts its oldest particle for high-priority requests and
    /// drops low-priority ones; other classes are unaffected.
    #[test]
    fn class_budgets_evict_oldest_bursts_and_drop_the_rest() {
        let mut vfx = VfxSystem::with_backend(false, PoolBudgets([8, 4, 4, 4]));
        // 6+ particles per explosion (flash + ring high priority, sparks / smoke low).
        for i in 0..4 {
            vfx.spawn_explosion([i as f32, 0.0, 0.0], 2.0);
            vfx.step(0.01);
        }
        let s = vfx.stats();
        assert_eq!(s.live[FxClass::Burst as usize], 8);
        assert!(s.evicted > 0 && s.dropped_full > 0, "{s:?}");
        // The two high-priority particles of the last explosion are live (newest wins).
        let last: Vec<_> = (0..vfx.slot_count()).filter_map(|k| vfx.particle(k)).filter(|p| p.age < 0.011).collect();
        assert!(last.len() >= 2);
        vfx.spawn_muzzle_flash([0.0; 3], [1.0, 0.0, 0.0], 1.0);
        assert_eq!(vfx.stats().live[FxClass::Weapon as usize], 1);
        // Slots stay inside their class region.
        for k in 0..vfx.slot_count() {
            if let Some(p) = vfx.particle(k) {
                assert_eq!(k >= 8, p.mode == 0.0 && p.size_start < 0.9 && p.lifetime < 0.2, "slot {k}");
            }
        }
    }

    /// Phase 94: a lowered budget scale caps every class at its share (16 at least); bursts
    /// still evict their oldest, scale 1 is the full budget again.
    #[test]
    fn budget_scale_caps_the_classes() {
        let mut vfx = VfxSystem::with_backend(false, PoolBudgets([64, 64, 64, 64]));
        vfx.set_budget_scale(0.25);
        for _ in 0..60 {
            vfx.spawn_muzzle_flash([0.0; 3], [1.0, 0.0, 0.0], 1.0);
        }
        assert_eq!(vfx.stats().live[FxClass::Weapon as usize], 16);
        assert!(vfx.stats().dropped_full > 0);
        for i in 0..20 {
            vfx.spawn_explosion([i as f32, 0.0, 0.0], 2.0);
        }
        assert_eq!(vfx.stats().live[FxClass::Burst as usize], 16);
        assert!(vfx.stats().evicted > 0);
        vfx.set_budget_scale(1.0);
        for _ in 0..60 {
            vfx.spawn_muzzle_flash([0.0; 3], [1.0, 0.0, 0.0], 1.0);
        }
        assert_eq!(vfx.stats().live[FxClass::Weapon as usize], 64);
    }

    /// Density 3 places three particles per request (jittered copies with the original's
    /// lifetime) until the class passes the copy threshold; fractional densities accumulate.
    #[test]
    fn density_copies_and_copy_threshold() {
        let mut vfx = VfxSystem::with_backend(false, PoolBudgets([64, 64, 64, 64]));
        vfx.set_density(3.0);
        vfx.spawn_muzzle_flash([0.0; 3], [1.0, 0.0, 0.0], 1.0);
        assert_eq!(vfx.active_count(), 3);
        let ps: Vec<Particle> = (0..vfx.slot_count()).filter_map(|k| vfx.particle(k).cloned()).collect();
        assert!(ps.iter().all(|p| p.lifetime == ps[0].lifetime && p.age == 0.0));
        assert!(ps[1].pos != ps[0].pos && ps[2].pos != ps[1].pos);
        for _ in 0..40 {
            vfx.spawn_muzzle_flash([0.0; 3], [1.0, 0.0, 0.0], 1.0);
        }
        let s = vfx.stats();
        // Copies stop at 80 % (51 of 64), originals fill the class.
        assert_eq!(s.live[FxClass::Weapon as usize], 64);
        assert!(s.dropped_copy > 0 && s.dropped_full > 0);
        let mut half = VfxSystem::with_backend(false, PoolBudgets([64, 64, 64, 64]));
        half.set_density(1.5);
        for _ in 0..10 {
            half.spawn_muzzle_flash([0.0; 3], [1.0, 0.0, 0.0], 1.0);
        }
        assert_eq!(half.active_count(), 15);
    }

    /// Under budget pressure, far low-priority requests are thinned; near ones are not.
    #[test]
    fn far_requests_thin_under_pressure() {
        let mut vfx = VfxSystem::with_backend(false, PoolBudgets([4, 100, 4, 4]));
        vfx.set_eye([0.0, 0.0, 0.0]);
        for _ in 0..70 {
            vfx.spawn_muzzle_flash([0.0, 0.0, 10.0], [1.0, 0.0, 0.0], 1.0);
        }
        assert_eq!(vfx.stats().dropped_far, 0);
        for _ in 0..200 {
            vfx.spawn_muzzle_flash([0.0, 0.0, 900.0], [1.0, 0.0, 0.0], 1.0);
        }
        let s = vfx.stats();
        assert!(s.dropped_far > 20, "{s:?}");
        // Thinning gets stronger as the class fills (the last slots are reached slowly).
        assert!((90..=100).contains(&s.live[FxClass::Weapon as usize]), "{s:?}");
    }

    /// GPU bookkeeping: a slot reallocated before the upload only keeps its newest spawn, ages
    /// advance without particle state, and switching backends carries live particles over.
    #[test]
    fn gpu_frames_supersede_reused_slots_and_migrate() {
        let mut cpu = VfxSystem::with_backend(false, PoolBudgets::CPU);
        cpu.spawn_explosion([0.0; 3], 3.0);
        cpu.step(0.1);
        let n = cpu.active_count();
        cpu.set_backend(true);
        assert!(cpu.is_gpu() && cpu.active_count() == n);
        let fr = cpu.take_gpu_frame();
        assert_eq!((fr.records.len(), fr.entries.len()), (n, n));
        assert_eq!(fr.steps, vec![(n as u32, 0.0)]);
        assert!(fr.records.iter().all(|r| (r.age - 0.1).abs() < 1e-6));

        let mut vfx = VfxSystem::with_backend(true, PoolBudgets([2, 2, 2, 2]));
        vfx.spawn_shield_hit([0.0; 3], [1.0; 3]); // ambient slot A (life 0.28)
        vfx.step(0.3); // dies
        vfx.spawn_shield_hit([1.0; 3], [1.0; 3]); // reuses A
        vfx.step(0.0);
        let fr = vfx.take_gpu_frame();
        assert_eq!(fr.records.len(), 2);
        assert_eq!(fr.entries.len(), 1, "superseded spawn dropped");
        assert_eq!(fr.entries[0].record, 1);
        assert_eq!(fr.steps, vec![(0, 0.3), (1, 0.0)]);
        assert_eq!(vfx.active_count(), 1);
        assert!(vfx.take_gpu_frame().entries.is_empty());
    }

    #[test]
    fn acu_nuke_reaches_fa_scale_and_smoke_lingers() {
        // Phase 144: FA's rings end at 76–90 and its plume lives ~39 s; the sequence must
        // still have smoke in the air at t = 6 s (it used to end at 48 units / 3.7 s).
        let mut vfx = VfxSystem::new();
        vfx.spawn_acu_nuke([0.0, 1.0, 0.0]);
        assert!(vfx.active_count() >= 55, "layered nuke particle count ({})", vfx.active_count());
        let mut max_end = 0.0f32;
        let mut max_life = 0.0f32;
        for slot in 0..vfx.slot_count() {
            if let Some(p) = vfx.particle(slot) {
                max_end = max_end.max(p.size_end);
                max_life = max_life.max(p.lifetime);
            }
        }
        assert!(max_end >= 80.0, "shockwave reaches FA's outer ring ({max_end})");
        assert!(max_life >= 8.0, "smoke lifetime ({max_life})");
        vfx.step(6.0);
        assert!(vfx.active_count() >= 8, "mushroom smoke still alive at 6 s ({})", vfx.active_count());
    }

    #[test]
    fn copy_jitter_hash_is_stable() {
        // Pinned values: the WGSL `hash32` must produce the same bits.
        assert_eq!(hash32(0), 129_708_002);
        assert_eq!(hash32(1), 2_831_084_092);
        assert_eq!(hash_signed(7, 0), (hash32(7) >> 8) as f32 / 8_388_608.0 - 1.0);
        let mut p = Particle { size_start: 1.0, lifetime: 1.0, vel: [1.0, 2.0, 3.0], ..Particle::default() };
        let q = p.clone();
        jitter_copy(&mut p, copy_seed(5, 1));
        assert_eq!(p.lifetime, q.lifetime);
        assert!(p.pos != q.pos && p.vel != q.vel);
    }

    #[test]
    fn builds_billboard_and_shockwave_geometry() {
        let mut vfx = VfxSystem::new();
        vfx.spawn_acu_nuke([50.0, 2.0, 50.0]);
        let count = vfx.active_count();
        assert!(count > 10);

        let (verts, idx) = vfx.build_billboards([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(verts.len(), count * 4);
        assert_eq!(idx.len(), count * 6);

        let mut has_glow = false;
        let mut has_smoke = false;
        let mut has_ring = false;
        for chunk in verts.as_chunks::<4>().0 {
            match chunk[0].mode as i32 {
                0 => has_glow = true,
                1 => has_smoke = true,
                2 => {
                    has_ring = true;
                    // Ground shockwave quads keep constant Y across corners.
                    assert!((chunk[0].position[1] - chunk[2].position[1]).abs() < 1e-4);
                }
                other => panic!("unexpected vfx mode {other}"),
            }
        }
        assert!(has_glow && has_smoke && has_ring);
    }

    #[test]
    fn wakes_are_flat_and_streaks_span_endpoints() {
        let mut vfx = VfxSystem::new();
        vfx.spawn_wake([5.0, 1.0, 5.0], [1.0, 0.0, 0.0], 1.0);
        vfx.spawn_contrail([0.0, 20.0, 0.0], 1.0);
        vfx.spawn_bubbles([0.0, 1.0, 0.0]);
        assert_eq!(vfx.active_count(), 4);
        vfx.step(0.5);
        let (verts, _) = vfx.build_billboards([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        let foam: Vec<_> = verts.as_chunks::<4>().0.iter().filter(|c| c[0].mode == 3.0).collect();
        assert_eq!(foam.len(), 1);
        // Foam lies flat on the water and drifted downstream (+X).
        assert!(foam[0].iter().all(|v| (v.position[1] - 1.0).abs() < 1e-4));
        assert!(foam[0].iter().map(|v| v.position[0]).sum::<f32>() / 4.0 > 5.2);

        let (mut v, mut i) = (Vec::new(), Vec::new());
        append_streak(&mut v, &mut i, [0.0, 0.0, 0.0], [10.0, 0.0, 0.0], 1.0, [1.0; 4], [5.0, 0.0, 20.0]);
        assert_eq!((v.len(), i.len()), (4, 6));
        // Ends sit on the endpoints, offset half the width sideways (here: along Y).
        assert!((v[0].position[0]).abs() < 1e-5 && (v[1].position[0] - 10.0).abs() < 1e-5);
        assert!((v[2].position[1] - v[1].position[1]).abs() - 1.0 < 1e-4);
        // Degenerate streak looking straight down its own axis is skipped.
        append_streak(&mut v, &mut i, [0.0; 3], [0.0, 0.0, 1.0], 1.0, [1.0; 4], [0.0, 0.0, 5.0]);
        assert_eq!(v.len(), 4);
        append_glow(&mut v, &mut i, [1.0, 2.0, 3.0], 2.0, [1.0; 4], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(v.len(), 8);
        assert!((v[4].position[0] - 0.0).abs() < 1e-6 && (v[6].position[1] - 3.0).abs() < 1e-6);
    }

    #[test]
    fn alpha_blended_emitter_on_opaque_black_sprite_draws_additively() {
        // `seraphim_polarix_cannon_projectile_hit_04`: Blendmode 1 on `electricity_06.dds`
        // (opaque alpha, bolts in RGB) drew its whole quad as a dark square.
        let bp_text = r#"
EmitterBlueprint {
    BlueprintId = 'unit_test_black_edge',
    Lifetime = 1.0,
    Repeattime = 1.0,
    Blendmode = 1.0,
    Texture = [[/textures/particles/electricity_06.dds]],
    EmitRateCurve = { XRange = 1.0, Keys = { { x=0.5, y=3.0, z=0.0 } } },
    LifetimeCurve = { XRange = 1.0, Keys = { { x=0.5, y=5.0, z=0.0 } } },
    StartSizeCurve = { XRange = 1.0, Keys = { { x=0.5, y=1.0, z=0.0 } } },
    EndSizeCurve = { XRange = 1.0, Keys = { { x=0.5, y=1.0, z=0.0 } } },
}
"#;
        let crate::effects::EffectBp::Emitter(bp) = crate::effects::parse_effect_blueprint(bp_text).unwrap() else {
            panic!("expected emitter");
        };
        assert_eq!(bp.blend_mode, crate::effects::BlendMode::Alpha);
        for (edge, mode) in [
            (crate::effects::SpriteEdge::BlackOpaque, 5.0),
            (crate::effects::SpriteEdge::Other, 4.0),
            (crate::effects::SpriteEdge::AlphaShape, 4.0),
        ] {
            let compiled = CompiledEmitter {
                burst_count: crate::effects::emitter_burst_count(&bp),
                bp: (*bp).clone(),
                tex_layer: 3,
                has_texture: true,
                ramp: ColorRamp::default(),
                edge,
            };
            let mut vfx = VfxSystem::new();
            vfx.spawn_emitter(&compiled, [0.0; 3], [1.0, 0.0, 0.0], 1.0, None, FxClass::Burst);
            let (verts, _) = vfx.build_billboards([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
            assert!(!verts.is_empty());
            assert_eq!(verts[0].mode, mode, "{edge:?}");
        }
    }

    #[test]
    fn spawns_fa_emitter_with_curves_texture_layer_and_beam() {
        let bp_text = r#"
EmitterBlueprint {
    BlueprintId = 'unit_test_emit',
    Lifetime = 1.0,
    Repeattime = 1.0,
    Blendmode = 3.0,
    LocalVelocity = true,
    Flat = false,
    TextureFramecount = 2.0,
    TextureStripcount = 2.0,
    Texture = [[/textures/particles/glow_02.dds]],
    RampTexture = [[/textures/particles/ramp_white_01.dds]],
    EmitRateCurve = { XRange = 1.0, Keys = { { x=0.5, y=3.0, z=0.0 } } },
    LifetimeCurve = { XRange = 1.0, Keys = { { x=0.5, y=5.0, z=0.0 } } },
    StartSizeCurve = { XRange = 1.0, Keys = { { x=0.5, y=1.2, z=0.0 } } },
    EndSizeCurve = { XRange = 1.0, Keys = { { x=0.5, y=2.4, z=0.0 } } },
    VelocityCurve = { XRange = 1.0, Keys = { { x=0.5, y=0.5, z=0.0 } } },
    ZDirectionCurve = { XRange = 1.0, Keys = { { x=0.5, y=1.0, z=0.0 } } },
}
"#;
        let crate::effects::EffectBp::Emitter(bp) = crate::effects::parse_effect_blueprint(bp_text).unwrap() else {
            panic!("expected emitter");
        };
        let compiled = CompiledEmitter {
            burst_count: crate::effects::emitter_burst_count(&bp),
            bp: *bp,
            tex_layer: 7,
            has_texture: true,
            ramp: ColorRamp::default(),
            edge: crate::effects::SpriteEdge::Other,
        };
        let mut vfx = VfxSystem::new();
        vfx.spawn_emitter(&compiled, [1.0, 2.0, 3.0], [1.0, 0.0, 0.0], 1.0, None, FxClass::Weapon);
        assert_eq!(vfx.active_count(), 3);
        let (verts, idx) = vfx.build_billboards([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(verts.len(), 12);
        assert_eq!(idx.len(), 18);
        assert_eq!(verts[0].mode, 5.0);
        assert_eq!(verts[0].tex_layer, 7);

        let beam_bp_text = r#"
BeamBlueprint {
    Lifetime = 2,
    TextureName = '/textures/particles/build_beam_01.dds',
    Thickness = 0.05,
    StartColor = {x=0.2, y=0.4, z=1.0, w=0.8},
    EndColor = {x=0.2, y=0.4, z=1.0, w=0.4},
    Blendmode = 3,
    RepeatRate = 0.5,
    Length = 8,
    VShift = -0.5,
}
"#;
        let crate::effects::EffectBp::Beam(bbp) = crate::effects::parse_effect_blueprint(beam_bp_text).unwrap() else {
            panic!("expected beam");
        };
        let cbeam = CompiledBeam { bp: bbp, tex_layer: 4, has_texture: true };
        let (mut bv, mut bi) = (Vec::new(), Vec::new());
        append_fa_beam(&mut bv, &mut bi, [0.0, 1.0, 0.0], [10.0, 1.0, 0.0], &cbeam, 1.0, 0.5, [5.0, 20.0, 20.0], None);
        assert_eq!((bv.len(), bi.len()), (4, 6));
        assert_eq!(bv[0].mode, 7.0);
        assert_eq!(bv[0].tex_layer, 4);

        // Phase 159: an alpha-blended strand with an all-zero `EndColor` (Aeon's material) fades
        // out in its own colour instead of ending in opaque black.
        let mut strand = cbeam.clone();
        strand.bp.blend_mode = crate::effects::BlendMode::Alpha;
        strand.bp.start_color = [1.0, 1.0, 1.0, 0.0];
        strand.bp.end_color = [0.0; 4];
        let (mut sv, mut si) = (Vec::new(), Vec::new());
        append_fa_beam(&mut sv, &mut si, [0.0, 1.0, 0.0], [10.0, 1.0, 0.0], &strand, 1.0, 0.5, [5.0, 20.0, 20.0], None);
        assert_eq!(&sv[2].color[..3], &sv[0].color[..3], "end keeps the start colour");
        assert!(sv[2].color[3] < sv[0].color[3] * 0.5, "end fades: {:?} -> {:?}", sv[0].color, sv[2].color);
    }
}
