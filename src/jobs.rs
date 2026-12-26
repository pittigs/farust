//! Phase 5 scoped worker pool (`std::thread::scope`) and parallel asset batch decoding.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::blueprint;
use crate::dds_decode::decode_dds_rgba8;
use crate::scm::ScmMesh;

/// A run of results starting at item index `.0` (workers report chunks out of order).
type IndexedChunk<R> = (usize, Vec<R>);

const FNV1A_OFFSET_BASIS: u64 = 0xCBF2_9CE4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01B3;

#[inline]
fn fnv1a_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV1A_PRIME);
    }
    hash
}

/// Returns available hardware parallelism (minimum 1).
pub fn default_thread_count() -> usize {
    let n = thread::available_parallelism().map(|n| n.get().max(1)).unwrap_or(1);
    // Phase 94: low-end mode caps the worker pools (4-core minimum spec).
    crate::low_end::thread_cap().map_or(n, |c| n.min(c))
}

/// Executes `f(index, &item)` across `threads.max(1)` scoped worker threads
/// and returns results in exact input order `0..items.len()`.
/// When `threads <= 1` or `items.len() <= 1`, runs inline on the current thread.
pub fn par_map_ordered<T, R, F>(items: &[T], threads: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(usize, &T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }

    let worker_count = threads.max(1).min(items.len());
    if worker_count == 1 {
        return items.iter().enumerate().map(|(i, item)| f(i, item)).collect();
    }

    let next = AtomicUsize::new(0);
    let len = items.len();
    let batch_size = (len / (worker_count * 4)).clamp(1, 64);
    let f_ref = &f;
    let next_ref = &next;

    let worker_batches: Vec<Vec<(usize, Vec<R>)>> = thread::scope(|s| {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            handles.push(s.spawn(move || {
                let mut local = Vec::new();
                loop {
                    let start = next_ref.fetch_add(batch_size, Ordering::Relaxed);
                    if start >= len {
                        break;
                    }
                    let end = (start + batch_size).min(len);
                    let mut chunk_out = Vec::with_capacity(end - start);
                    for (idx, item) in (start..end).zip(&items[start..end]) {
                        chunk_out.push(f_ref(idx, item));
                    }
                    local.push((start, chunk_out));
                }
                local
            }));
        }

        handles.into_iter().map(|h| h.join().expect("worker thread panicked")).collect()
    });

    let mut slots: Vec<Option<R>> = (0..len).map(|_| None).collect();
    for batch in worker_batches {
        for (start, chunk_out) in batch {
            for (offset, val) in chunk_out.into_iter().enumerate() {
                slots[start + offset] = Some(val);
            }
        }
    }

    slots.into_iter().map(|slot| slot.expect("all slots populated")).collect()
}

type Panic = Box<dyn std::any::Any + Send>;

struct ActiveJob {
    len: usize,
    chunk_size: usize,
    next: AtomicUsize,
    /// Phase 74: chunks not finished yet. The submitter returns once this reaches zero, not
    /// when every worker has woken up and looked at the job (idle workers may arrive late and
    /// only find the job exhausted, so they never call `func`).
    remaining: AtomicUsize,
    done_mu: Mutex<()>,
    done_cv: Condvar,
    /// The first panic of a chunk; the submitter resumes it once every chunk is finished.
    panic: Mutex<Option<Panic>>,
    func: Arc<dyn Fn(usize, usize) + Send + Sync>,
}

struct PoolQueue {
    seq: u64,
    shutdown: bool,
    job: Option<Arc<ActiveJob>>,
}

/// Phase 10 zero-`unsafe` persistent thread pool (`Mutex` + `Condvar`).
/// Avoids OS thread creation overhead during per-tick pathfinding and per-frame render prep.
pub struct WorkerPool {
    threads: usize,
    submit_lock: Mutex<()>,
    queue: Arc<(Mutex<PoolQueue>, Condvar)>,
    /// Phase 74: mirror of `PoolQueue::seq` that spinning workers poll without the lock.
    seq: Arc<AtomicU64>,
    workers: Vec<JoinHandle<()>>,
}

impl std::fmt::Debug for WorkerPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerPool").field("threads", &self.threads).finish()
    }
}

impl WorkerPool {
    pub fn new(threads: usize) -> Self {
        Self::with_spin(threads, Duration::ZERO)
    }

    /// Phase 74: a pool whose idle workers poll for the next job for `spin` before they block
    /// on the condvar. Back-to-back dispatches (the render prep issues several per frame) then
    /// start without a futex wake-up per worker; between frames the workers still sleep.
    pub fn with_spin(threads: usize, spin: Duration) -> Self {
        let threads = threads.max(1);
        let extra_workers = threads.saturating_sub(1);
        let queue = Arc::new((Mutex::new(PoolQueue { seq: 0, shutdown: false, job: None }), Condvar::new()));
        let seq = Arc::new(AtomicU64::new(0));
        let mut workers = Vec::with_capacity(extra_workers);
        for _ in 0..extra_workers {
            let q = Arc::clone(&queue);
            let seq = Arc::clone(&seq);
            workers.push(thread::spawn(move || {
                let mut last_seq = 0u64;
                loop {
                    if !spin.is_zero() {
                        let t0 = Instant::now();
                        let mut k = 0u32;
                        while seq.load(Ordering::Acquire) == last_seq {
                            std::hint::spin_loop();
                            k = k.wrapping_add(1);
                            if k.is_multiple_of(64) {
                                if t0.elapsed() >= spin {
                                    break;
                                }
                                std::thread::yield_now();
                            }
                        }
                    }
                    let job = {
                        let (lock, cv) = &*q;
                        let mut guard = lock.lock().expect("pool mutex poisoned");
                        while !guard.shutdown && guard.seq == last_seq {
                            guard = cv.wait(guard).expect("pool condvar wait failed");
                        }
                        if guard.shutdown {
                            return;
                        }
                        last_seq = guard.seq;
                        guard.job.clone()
                    };
                    if let Some(job) = job {
                        Self::run_job_chunks(&job);
                    }
                }
            }));
        }
        Self { threads, submit_lock: Mutex::new(()), queue, seq, workers }
    }

    pub fn threads(&self) -> usize {
        self.threads
    }

    fn run_job_chunks(job: &ActiveJob) {
        loop {
            let start = job.next.fetch_add(job.chunk_size, Ordering::Relaxed);
            if start >= job.len {
                break;
            }
            let end = (start + job.chunk_size).min(job.len);
            // A chunk that panics still counts as finished (#56): otherwise the submitter would
            // wait forever for a dead worker.
            if let Err(p) = catch_unwind(AssertUnwindSafe(|| (job.func)(start, end))) {
                job.panic.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(p);
            }
            if job.remaining.fetch_sub(1, Ordering::AcqRel) == 1 {
                let _g = job.done_mu.lock().expect("done mutex poisoned");
                job.done_cv.notify_all();
            }
        }
    }

    /// Executes `f(start, end)` across `[0, len)` in contiguous chunks, utilizing the
    /// persistent worker threads plus the caller thread. Blocks until complete. A panic inside
    /// `f` is caught on the thread that raised it and resumed here after every chunk finished.
    pub fn par_for_chunks(&self, len: usize, min_chunk: usize, f: Arc<dyn Fn(usize, usize) + Send + Sync>) {
        if len == 0 {
            return;
        }
        if self.workers.is_empty() || len <= min_chunk {
            f(0, len);
            return;
        }
        let submit = self.submit_lock.lock().expect("submit mutex poisoned");
        let chunk_size = (len / (self.threads * 4)).max(min_chunk).max(1);
        let job = Arc::new(ActiveJob {
            len,
            chunk_size,
            next: AtomicUsize::new(0),
            remaining: AtomicUsize::new(len.div_ceil(chunk_size)),
            done_mu: Mutex::new(()),
            done_cv: Condvar::new(),
            panic: Mutex::new(None),
            func: f,
        });
        {
            let (lock, cv) = &*self.queue;
            let mut guard = lock.lock().expect("pool mutex poisoned");
            guard.job = Some(Arc::clone(&job));
            guard.seq += 1;
            self.seq.store(guard.seq, Ordering::Release);
            cv.notify_all();
        }

        // Caller helps execute chunks too so no core sits idle.
        Self::run_job_chunks(&job);

        // Chunks still running on workers: spin briefly (they are short), then block.
        let t0 = Instant::now();
        while job.remaining.load(Ordering::Acquire) > 0 && t0.elapsed() < Duration::from_micros(50) {
            std::hint::spin_loop();
        }
        let mut g = job.done_mu.lock().expect("done mutex poisoned");
        while job.remaining.load(Ordering::Acquire) > 0 {
            g = job.done_cv.wait(g).expect("done condvar wait failed");
        }
        drop(g);
        let (lock, _) = &*self.queue;
        let mut guard = lock.lock().expect("pool mutex poisoned");
        guard.job = None;
        drop(guard);
        // Unwinding with the locks held would poison them and break the next job.
        drop(submit);
        let panic = job.panic.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(p) = panic {
            resume_unwind(p);
        }
    }

    /// Maps `items` across the persistent pool and returns results in exact `0..items.len()` order.
    pub fn par_map_ordered_arc<T, R, F>(&self, items: Arc<Vec<T>>, f: Arc<F>) -> Vec<R>
    where
        T: Send + Sync + 'static,
        R: Send + 'static,
        F: Fn(usize, &T) -> R + Send + Sync + 'static,
    {
        let len = items.len();
        if len == 0 {
            return Vec::new();
        }
        if self.workers.is_empty() || len <= 1 {
            return items.iter().enumerate().map(|(i, item)| f(i, item)).collect();
        }
        let out_chunks: Arc<Mutex<Vec<IndexedChunk<R>>>> = Arc::new(Mutex::new(Vec::new()));
        let items_ref = Arc::clone(&items);
        let f_ref = Arc::clone(&f);
        let out_ref = Arc::clone(&out_chunks);
        self.par_for_chunks(
            len,
            1,
            Arc::new(move |start, end| {
                let mut local = Vec::with_capacity(end - start);
                for (idx, item) in (start..end).zip(&items_ref[start..end]) {
                    local.push(f_ref(idx, item));
                }
                out_ref.lock().expect("out mutex").push((start, local));
            }),
        );

        let mut batches = std::mem::take(&mut *out_chunks.lock().expect("out mutex"));
        batches.sort_by_key(|(start, _)| *start);
        let mut results = Vec::with_capacity(len);
        for (_, chunk) in batches {
            results.extend(chunk);
        }
        results
    }

    /// Phase 74: runs `f(i)` for every `i in 0..n` on the persistent workers plus the caller,
    /// like `std::thread::scope` but without spawning threads, so `f` may borrow the caller's
    /// stack (per-frame render data). Blocks until every call returned; a panic inside `f` is
    /// caught on the thread that raised it and resumed here after all workers finished.
    /// Must not be called from inside a job running on the same pool (it would wait on itself).
    pub fn scoped_for_each<F>(&self, n: usize, f: &F)
    where
        F: Fn(usize) + Sync,
    {
        if n == 0 {
            return;
        }
        if self.workers.is_empty() || n == 1 {
            (0..n).for_each(f);
            return;
        }
        let erased: &(dyn Fn(usize) + Sync) = f;
        // SAFETY: the reference is only used by the job closure below. `par_for_chunks` does not
        // return before every chunk's call of the closure has ended (`remaining` is decremented
        // after each call, with release/acquire ordering); a worker that picks the job up later
        // only finds it exhausted and never calls the closure. `run_job_chunks` catches a panic
        // of the closure (so neither the caller nor a worker can leave early), and dropping it
        // afterwards (workers release their `Arc` lazily) only drops the reference itself,
        // never the referent. So no use of `f` outlives this call.
        let erased: &'static (dyn Fn(usize) + Sync) = unsafe { std::mem::transmute(erased) };
        self.par_for_chunks(
            n,
            1,
            Arc::new(move |start, end| {
                for i in start..end {
                    erased(i);
                }
            }),
        );
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.queue;
            let mut guard = lock.lock().expect("pool mutex poisoned");
            guard.shutdown = true;
            guard.job = None;
            cv.notify_all();
        }
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct DecodedAssetInfo {
    pub path: String,
    pub kind: &'static str, // "blueprint" | "scm" | "dds"
    pub primary_count: usize,
    pub secondary_count: usize,
    pub content_hash: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct AssetBatchReport {
    pub threads: usize,
    pub total_items: usize,
    pub blueprints_parsed: usize,
    pub meshes_parsed: usize,
    pub textures_decoded: usize,
    pub total_vertices: usize,
    pub total_texels: usize,
    pub digest_fnv1a: u64,
}

pub fn decode_asset_entry(path: &str, bytes: &[u8]) -> Result<DecodedAssetInfo, String> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with("_unit.bp") || lower.ends_with(".bp") {
        let text = String::from_utf8_lossy(bytes);
        let root = blueprint::parse_blueprint(&text)?;
        let unit_id = blueprint::unit_id_from_path(path);
        let summary = blueprint::summarize(&unit_id, path, &root);

        let primary_count = summary.categories.len() + summary.weapons.len();
        let health_val = summary.health.unwrap_or(0.0);
        let secondary_count = health_val as usize;

        let mut h = FNV1A_OFFSET_BASIS;
        h = fnv1a_update(h, summary.id.as_bytes());
        h = fnv1a_update(h, &(summary.categories.len() as u64).to_le_bytes());
        h = fnv1a_update(h, &(summary.weapons.len() as u64).to_le_bytes());
        h = fnv1a_update(h, &health_val.to_bits().to_le_bytes());

        Ok(DecodedAssetInfo {
            path: path.to_string(),
            kind: "blueprint",
            primary_count,
            secondary_count,
            content_hash: h,
        })
    } else if lower.ends_with(".scm") {
        let mesh = ScmMesh::parse(bytes)?;
        let primary_count = mesh.vertices.len();
        let secondary_count = mesh.triangle_count();

        let mut h = FNV1A_OFFSET_BASIS;
        h = fnv1a_update(h, &(mesh.version as u64).to_le_bytes());
        h = fnv1a_update(h, &(mesh.vertices.len() as u64).to_le_bytes());
        h = fnv1a_update(h, &(mesh.indices.len() as u64).to_le_bytes());
        h = fnv1a_update(h, &(mesh.bones.len() as u64).to_le_bytes());

        Ok(DecodedAssetInfo { path: path.to_string(), kind: "scm", primary_count, secondary_count, content_hash: h })
    } else if lower.ends_with(".dds") {
        let img = decode_dds_rgba8(bytes)?;
        let primary_count = (img.width as usize) * (img.height as usize);
        let secondary_count = img.pixels.len();

        let mut h = FNV1A_OFFSET_BASIS;
        h = fnv1a_update(h, &img.width.to_le_bytes());
        h = fnv1a_update(h, &img.height.to_le_bytes());
        h = fnv1a_update(h, &(img.pixels.len() as u64).to_le_bytes());
        for &b in img.pixels.iter().step_by(64) {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV1A_PRIME);
        }

        Ok(DecodedAssetInfo { path: path.to_string(), kind: "dds", primary_count, secondary_count, content_hash: h })
    } else {
        Err(format!("unsupported asset extension: {path}"))
    }
}

pub fn decode_assets_batch(entries: &[(String, Vec<u8>)], threads: usize) -> Result<AssetBatchReport, String> {
    let eff_threads = threads.max(1);
    let results = par_map_ordered(entries, eff_threads, |_, (path, bytes)| decode_asset_entry(path, bytes));

    let mut blueprints_parsed = 0usize;
    let mut meshes_parsed = 0usize;
    let mut textures_decoded = 0usize;
    let mut total_vertices = 0usize;
    let mut total_texels = 0usize;
    let mut digest = FNV1A_OFFSET_BASIS;

    for res in results {
        let info = res?;
        match info.kind {
            "blueprint" => {
                blueprints_parsed += 1;
            }
            "scm" => {
                meshes_parsed += 1;
                total_vertices += info.primary_count;
            }
            "dds" => {
                textures_decoded += 1;
                total_texels += info.primary_count;
            }
            _ => {}
        }

        digest = fnv1a_update(digest, info.path.as_bytes());
        digest = fnv1a_update(digest, info.kind.as_bytes());
        digest = fnv1a_update(digest, &(info.primary_count as u64).to_le_bytes());
        digest = fnv1a_update(digest, &(info.secondary_count as u64).to_le_bytes());
        digest = fnv1a_update(digest, &info.content_hash.to_le_bytes());
    }

    Ok(AssetBatchReport {
        threads: eff_threads,
        total_items: entries.len(),
        blueprints_parsed,
        meshes_parsed,
        textures_decoded,
        total_vertices,
        total_texels,
        digest_fnv1a: digest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_for_each_borrows_stack_data_and_resumes_panics() {
        let pool = WorkerPool::new(4);
        let input: Vec<u64> = (0..1000).collect();
        let out: Vec<Mutex<u64>> = (0..input.len()).map(|_| Mutex::new(0)).collect();
        for _ in 0..20 {
            pool.scoped_for_each(input.len(), &|i| *out[i].lock().unwrap() += input[i] * 2);
        }
        assert!(out.iter().enumerate().all(|(i, v)| *v.lock().unwrap() == i as u64 * 40));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pool.scoped_for_each(64, &|i| assert!(i != 37, "boom"));
        }));
        assert!(r.is_err());
        // The pool still works after a caught panic.
        let sum = AtomicUsize::new(0);
        pool.scoped_for_each(100, &|i| {
            sum.fetch_add(i, Ordering::Relaxed);
        });
        assert_eq!(sum.load(Ordering::Relaxed), 4950);
    }

    /// #56: a panicking chunk, on a worker or on the submitting thread, reaches the submitter
    /// (instead of hanging it) after the other chunks finished, and the pool stays usable.
    #[test]
    fn par_for_chunks_resumes_a_panic_from_any_thread() {
        for on_worker in [true, false] {
            let (tx, rx) = std::sync::mpsc::channel();
            thread::spawn(move || {
                let pool = WorkerPool::new(4);
                let caller = thread::current().id();
                let raised = Arc::new(AtomicUsize::new(0));
                let finished = Arc::new(AtomicUsize::new(0));
                let (r, f) = (Arc::clone(&raised), Arc::clone(&finished));
                let res = catch_unwind(AssertUnwindSafe(|| {
                    pool.par_for_chunks(
                        64,
                        1,
                        Arc::new(move |a, b| {
                            if (thread::current().id() != caller) == on_worker && r.fetch_add(1, Ordering::SeqCst) == 0
                            {
                                panic!("boom");
                            }
                            // The other side waits, so the wanted thread surely gets a chunk.
                            while r.load(Ordering::SeqCst) == 0 {
                                thread::yield_now();
                            }
                            f.fetch_add(b - a, Ordering::SeqCst);
                        }),
                    );
                }));
                let msg = res.expect_err("the panic reaches the submitter");
                assert_eq!(msg.downcast_ref::<&str>(), Some(&"boom"));
                assert_eq!(finished.load(Ordering::SeqCst), 60, "every other chunk ran (chunks of 4)");
                let doubled = pool.par_map_ordered_arc(Arc::new((0..100).collect()), Arc::new(|_, x: &i32| x * 2));
                assert_eq!(doubled, (0..100).map(|x| x * 2).collect::<Vec<_>>());
                tx.send(()).unwrap();
            });
            rx.recv_timeout(Duration::from_secs(30)).unwrap_or_else(|e| panic!("on_worker {on_worker}: {e}"));
        }
    }

    #[test]
    fn spinning_pool_finishes_every_chunk_before_returning() {
        // Phase 74: the submitter waits for finished chunks, not for idle workers to wake up;
        // late workers must find the job exhausted. Many tiny back-to-back jobs stress that.
        let pool = WorkerPool::with_spin(8, std::time::Duration::from_micros(200));
        for round in 0..2000usize {
            let n = 1 + round % 37;
            let hits: Vec<AtomicUsize> = (0..n).map(|_| AtomicUsize::new(0)).collect();
            pool.scoped_for_each(n, &|i| {
                hits[i].fetch_add(1, Ordering::Relaxed);
            });
            assert!(hits.iter().all(|h| h.load(Ordering::Relaxed) == 1), "round {round}");
        }
        for _ in 0..200 {
            let total = Arc::new(AtomicUsize::new(0));
            let t = Arc::clone(&total);
            pool.par_for_chunks(
                10_000,
                7,
                Arc::new(move |a, b| {
                    t.fetch_add(b - a, Ordering::Relaxed);
                }),
            );
            assert_eq!(total.load(Ordering::Relaxed), 10_000);
        }
    }

    fn make_synthetic_scm() -> Vec<u8> {
        let mut buf = Vec::with_capacity(512);
        let push_u32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
        let push_f32 = |b: &mut Vec<u8>, v: f32| b.extend_from_slice(&v.to_le_bytes());

        // Header: 4B magic + 11 u32s = 48 bytes
        // 1 bone at offset 48 (108 bytes -> ends at 156)
        // 3 vertices at offset 156 (3 * 68 = 204 bytes -> ends at 360)
        // 3 indices at offset 360 (3 * 2 = 6 bytes -> ends at 366)
        // Bone name at offset 366 ("root\0")
        buf.extend_from_slice(b"MODL");
        push_u32(&mut buf, 5); // version
        push_u32(&mut buf, 48); // bone_offset
        push_u32(&mut buf, 1); // weighted_bone_count
        push_u32(&mut buf, 156); // vertex_offset
        push_u32(&mut buf, 0); // extra_vertex_offset
        push_u32(&mut buf, 3); // vertex_count
        push_u32(&mut buf, 360); // index_offset
        push_u32(&mut buf, 3); // index_count
        push_u32(&mut buf, 0); // info_offset
        push_u32(&mut buf, 0); // info_count
        push_u32(&mut buf, 1); // total_bone_count

        // 1 bone (108 bytes): 16f inv_bind (64B) + 3f pos (12B) + 4f rot (16B) + name_off (4B) + parent_idx (4B) + 8B reserved
        for i in 0..16 {
            push_f32(&mut buf, if i % 5 == 0 { 1.0 } else { 0.0 });
        }
        for _ in 0..3 {
            push_f32(&mut buf, 0.0);
        }
        for i in 0..4 {
            push_f32(&mut buf, if i == 3 { 1.0 } else { 0.0 });
        }
        push_u32(&mut buf, 366); // name_offset
        buf.extend_from_slice(&(-1i32).to_le_bytes()); // parent_index
        buf.extend_from_slice(&[0u8; 8]); // reserved

        // 3 vertices (68 bytes each)
        for v in 0..3 {
            push_f32(&mut buf, v as f32);
            push_f32(&mut buf, 1.0);
            push_f32(&mut buf, 0.0);
            for _ in 0..13 {
                push_f32(&mut buf, 0.0);
            }
            buf.extend_from_slice(&[0u8, 0, 0, 0]);
        }

        // 3 indices (6 bytes)
        for idx in [0u16, 1, 2] {
            buf.extend_from_slice(&idx.to_le_bytes());
        }

        // Bone name at offset 366
        buf.extend_from_slice(b"root\0");
        buf
    }

    fn make_synthetic_dds_dxt1_4x4() -> Vec<u8> {
        let mut buf = vec![0u8; 128];
        buf[0..4].copy_from_slice(b"DDS ");
        buf[4..8].copy_from_slice(&124u32.to_le_bytes());
        buf[8..12].copy_from_slice(&0x1007u32.to_le_bytes());
        buf[12..16].copy_from_slice(&4u32.to_le_bytes());
        buf[16..20].copy_from_slice(&4u32.to_le_bytes());
        buf[76..80].copy_from_slice(&32u32.to_le_bytes());
        buf[80..84].copy_from_slice(&0x4u32.to_le_bytes());
        buf[84..88].copy_from_slice(b"DXT1");
        buf.extend_from_slice(&0xF800u16.to_le_bytes());
        buf.extend_from_slice(&0x07E0u16.to_le_bytes());
        buf.extend_from_slice(&0x0000_0000u32.to_le_bytes());
        buf
    }

    #[test]
    fn test_par_map_ordered_preserves_order() {
        let empty: Vec<u32> = Vec::new();
        let res_empty = par_map_ordered(&empty, 4, |i, &x| (i, x));
        assert!(res_empty.is_empty());

        let items: Vec<usize> = (0..256).collect();
        for threads in [0, 1, 2, 4, 8] {
            let mapped = par_map_ordered(&items, threads, |idx, &val| {
                assert_eq!(idx, val);
                val * 3 + 7
            });
            assert_eq!(mapped.len(), items.len());
            for (i, &got) in mapped.iter().enumerate() {
                assert_eq!(got, i * 3 + 7, "mismatch at index {i} with threads={threads}");
            }
        }
    }

    #[test]
    fn test_decode_assets_batch_deterministic() {
        let bp_bytes = br#"UnitBlueprint {
            Description = " Armored Tank ",
            Defense = { MaxHealth = 450, },
            Categories = { "MOBILE", "LAND", "DIRECTFIRE" },
            Weapon = {
                { Label = "MainGun", MaxRadius = 30 },
            },
        }"#
        .to_vec();
        let scm_bytes = make_synthetic_scm();
        let dds_bytes = make_synthetic_dds_dxt1_4x4();

        let mut entries = Vec::new();
        for i in 0..8 {
            entries.push((format!("/units/uel020{i}/uel020{i}_unit.bp"), bp_bytes.clone()));
            entries.push((format!("/units/uel020{i}/uel020{i}_lod0.scm"), scm_bytes.clone()));
            entries.push((format!("/units/uel020{i}/uel020{i}_albedo.dds"), dds_bytes.clone()));
        }

        let report_1t = decode_assets_batch(&entries, 1).expect("1-thread batch should succeed");
        let report_4t = decode_assets_batch(&entries, 4).expect("4-thread batch should succeed");

        assert_eq!(report_1t.total_items, 24);
        assert_eq!(report_1t.blueprints_parsed, 8);
        assert_eq!(report_1t.meshes_parsed, 8);
        assert_eq!(report_1t.textures_decoded, 8);
        assert_eq!(report_1t.total_vertices, 8 * 3);
        assert_eq!(report_1t.total_texels, 8 * 16);

        assert_eq!(report_1t.total_items, report_4t.total_items);
        assert_eq!(report_1t.blueprints_parsed, report_4t.blueprints_parsed);
        assert_eq!(report_1t.meshes_parsed, report_4t.meshes_parsed);
        assert_eq!(report_1t.textures_decoded, report_4t.textures_decoded);
        assert_eq!(report_1t.total_vertices, report_4t.total_vertices);
        assert_eq!(report_1t.total_texels, report_4t.total_texels);
        assert_eq!(report_1t.digest_fnv1a, report_4t.digest_fnv1a);
    }
}
