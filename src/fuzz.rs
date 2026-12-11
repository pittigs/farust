//! Phase 25 deterministic mutation fuzzing of the binary asset parsers
//! (`.scm`, `.sca`, `.scmap`, `.dds`).
//!
//! Seeds come from small synthetic files (always) plus a few real files from the game install
//! (when present). Each iteration applies seeded mutations — byte/bit flips, truncation,
//! length-field inflation, chunk insert/delete — and runs the parser plus its main consumers
//! (skeleton rig + clip sampling, DDS decode, heightmap queries) under `catch_unwind`.
//! In `cargo test` a guarding allocator additionally flags any single allocation that is out
//! of proportion to the input size (unbounded allocation from corrupt length fields).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

/// Parser families exercised by the fuzzer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Scm,
    Sca,
    ScMap,
    Dds,
    EffectBp,
    Loc,
    /// Phase 95: XACT audio banks.
    Xwb,
    Xsb,
    /// Phase 99: sandboxed Lua 5.0 map-script interpreter.
    MapScript,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Scm,
        Kind::Sca,
        Kind::ScMap,
        Kind::Dds,
        Kind::EffectBp,
        Kind::Loc,
        Kind::Xwb,
        Kind::Xsb,
        Kind::MapScript,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Scm => "scm",
            Kind::Sca => "sca",
            Kind::ScMap => "scmap",
            Kind::Dds => "dds",
            Kind::EffectBp => "effectbp",
            Kind::Loc => "loc",
            Kind::Xwb => "xwb",
            Kind::Xsb => "xsb",
            Kind::MapScript => "mapscript",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Seed {
    pub kind: Kind,
    pub label: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct KindStats {
    pub runs: u64,
    pub ok: u64,
    pub err: u64,
    pub panics: u64,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub kind: Kind,
    pub seed_label: String,
    pub iteration: u64,
    pub mutation: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    #[allow(dead_code)]
    pub iterations: u64,
    pub stats: Vec<(Kind, KindStats)>,
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn panics(&self) -> u64 {
        self.stats.iter().map(|(_, s)| s.panics).sum()
    }
}

/// Small deterministic xorshift64* generator.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub(crate) fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }
}

/// Applies 1..=3 seeded mutations, returning a short description.
pub(crate) fn mutate(rng: &mut Rng, data: &mut Vec<u8>) -> String {
    let mut desc = Vec::new();
    let n = 1 + rng.below(3);
    for _ in 0..n {
        let len = data.len();
        match rng.below(8) {
            0 => {
                let k = 1 + rng.below(8);
                for _ in 0..k {
                    if !data.is_empty() {
                        let i = rng.below(data.len());
                        data[i] = rng.next() as u8;
                    }
                }
                desc.push(format!("bytes{k}"));
            }
            1 => {
                if !data.is_empty() {
                    let i = rng.below(data.len());
                    data[i] ^= 1 << rng.below(8);
                }
                desc.push("bit".to_string());
            }
            2 => {
                let at = rng.below(len + 1);
                data.truncate(at);
                desc.push(format!("trunc@{at}"));
            }
            3 | 4 => {
                // Length/count/offset field inflation: 4-byte aligned, biased to the header.
                if len >= 4 {
                    let region = if rng.below(3) == 0 { len } else { len.min(256) };
                    let at = (rng.below(region.saturating_sub(3).max(1)) / 4) * 4;
                    let at = at.min(len - 4);
                    let v: u32 = match rng.below(7) {
                        0 => u32::MAX,
                        1 => 0x7FFF_FFFF,
                        2 => 0x8000_0000,
                        3 => (len as u32).saturating_mul(2).saturating_add(1),
                        4 => 0x0100_0000,
                        5 => 0,
                        _ => rng.next() as u32,
                    };
                    data[at..at + 4].copy_from_slice(&v.to_le_bytes());
                    desc.push(format!("u32@{at}={v:#x}"));
                }
            }
            5 => {
                if len >= 2 {
                    let at = rng.below(len - 1);
                    let v = [0xFFu8, 0x7F, 0x00, 0x80][rng.below(4)];
                    data[at] = v;
                    data[at + 1] = v;
                    desc.push(format!("u16@{at}"));
                }
            }
            6 => {
                let at = rng.below(len + 1);
                let k = 1 + rng.below(64);
                let fill = rng.next() as u8;
                data.splice(at..at, std::iter::repeat_n(fill, k));
                desc.push(format!("ins{k}@{at}"));
            }
            _ => {
                if len > 1 {
                    let at = rng.below(len);
                    let k = (1 + rng.below(64)).min(len - at);
                    data.drain(at..at + k);
                    desc.push(format!("del{k}@{at}"));
                }
            }
        }
    }
    desc.join("+")
}

/// Runs one parser (and its main consumers) over `data`.
/// Returns `true` when the parse itself succeeded.
pub fn exercise(kind: Kind, data: &[u8]) -> bool {
    match kind {
        Kind::Scm => match crate::scm::ScmMesh::parse(data) {
            Ok(m) => {
                let _ = m.triangle_count();
                let _ = m.find_turret_bones();
                let rig = crate::sca::UnitRig::new(m.bones.clone(), [0.0; 3], 1.0);
                let pose = rig.bind_pose();
                let _ = rig.palette_from_pose(&pose, crate::sca::AimPose { yaw: 0.5, pitch: 0.2, recoil: 0.3 });
                let _ = crate::sca::compute_scm_skin_matrices(
                    &m,
                    None,
                    Some(("Turret", 0.4)),
                    Some(("Barrel", 0.1)),
                    [0.0; 3],
                    1.0,
                );
                true
            }
            Err(_) => false,
        },
        Kind::Sca => match crate::sca::ScaAnimation::parse(data) {
            Ok(a) => {
                for t in [0.0f32, 0.37, a.duration, -1.0, f32::NAN, 1e9] {
                    let _ = a.sample_local(t, true);
                    let _ = a.sample_local(t, false);
                }
                let names: Vec<String> = a.bone_names.clone();
                let refs: Vec<&str> = names.iter().map(String::as_str).collect();
                let _ = a.build_bone_remap(&refs);
                let bones: Vec<crate::scm::ScmBone> = names
                    .iter()
                    .enumerate()
                    .take(256)
                    .map(|(i, n)| crate::scm::ScmBone {
                        inv_bind_pose: crate::sca::mat4_identity().concat().try_into().unwrap_or([0.0; 16]),
                        name: n.clone(),
                        parent_index: a.parent_links.get(i).copied().unwrap_or(-1),
                        position: [0.0; 3],
                        rotation: [1.0, 0.0, 0.0, 0.0],
                    })
                    .collect();
                if let Some(clip) = crate::sca::AnimClip::new(a, &refs) {
                    let mut rig = crate::sca::UnitRig::new(bones, [0.0; 3], 1.0);
                    let d = clip.duration();
                    rig.walk = Some(clip);
                    for t in [0.0f32, d * 0.5, d * 3.3, f32::NAN] {
                        let mode = rig.mode_for(true);
                        let ct = rig.clip_time(mode, t, 0.25);
                        let pose = rig.sample_pose(rig.clip_for(mode), ct, true);
                        let _ = rig.palette_from_pose(&pose, crate::sca::AimPose::default());
                    }
                }
                true
            }
            Err(_) => false,
        },
        Kind::ScMap => match crate::scmap::ScMap::parse(data) {
            Ok(m) => {
                let _ = m.height_at(0, 0);
                let _ = m.height_at(m.heightmap_width, m.heightmap_height);
                let _ = m.height_at(u32::MAX, 3);
                let _ = m.height_stats();
                if let Some(tt) = &m.terrain_textures {
                    let _ = crate::dds::parse_dds(&tt.texturemap0_dds);
                }
                true
            }
            Err(_) => false,
        },
        Kind::Dds => {
            let header_ok = crate::dds::parse_dds(data).is_ok();
            if let Ok(img) = crate::dds_decode::decode_dds_rgba8(data)
                && img.width <= 4096
                && img.height <= 4096
            {
                let _ = crate::dds_decode::resize_rgba_bilinear(&img, 7, 5);
            }
            let _ = crate::dds_decode::decode_dds_cubemap_rgba8(data);
            header_ok
        }
        Kind::EffectBp => {
            let text = String::from_utf8_lossy(data);
            match crate::effects::parse_effect_blueprint(&text) {
                Ok(crate::effects::EffectBp::Emitter(e)) => {
                    for x in [0.0f32, 0.5, e.repeat_time, -1.0, f32::NAN] {
                        let _ = e.emit_rate.sample(x, 0.25);
                        let _ = e.lifetime_curve.sample(x, -0.5);
                        let _ = e.start_size.sample(x, 0.0);
                    }
                    let _ = crate::effects::emitter_burst_count(&e);
                    true
                }
                Ok(_) => true,
                Err(_) => false,
            }
        }
        Kind::Loc => {
            let ok_db = crate::loc::parse_strings_db(data).is_ok();
            let _ = crate::loc::parse_strings_db_lossy(data);
            let ok_tt = crate::loc::parse_tooltips(data).is_ok();
            let decoded = crate::loc::decode_text_bytes(data);
            let _ = crate::loc::split_loc_tag(&decoded);
            ok_db || ok_tt
        }
        Kind::Xwb => match crate::xact::WaveBank::parse(data.to_vec()) {
            Ok(wb) => {
                for i in 0..wb.entries.len().min(4) {
                    let _ = wb.decode(i);
                    let _ = wb.to_wav_bytes(i);
                }
                true
            }
            Err(_) => false,
        },
        Kind::Xsb => match crate::xact::SoundBank::parse(data) {
            Ok(sb) => {
                let _ = sb.cues.len() + sb.wavebank_names.len();
                true
            }
            Err(_) => false,
        },
        Kind::MapScript => crate::map_script::fuzz_lua_script(data),
    }
}

thread_local! {
    /// Set while this thread exercises a parser in [`run`]: its panics are findings.
    pub(crate) static FUZZING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Message of this thread's last caught panic.
    pub(crate) static LAST_PANIC: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Phase 95: `message at file:line` of recent panics on threads that were not fuzzing (e.g. a
/// server connection thread fed by a fuzz case), newest last, at most 64.
pub(crate) static FOREIGN_PANICS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn panic_text(info: &std::panic::PanicHookInfo<'_>) -> String {
    let loc = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
    let msg = info
        .payload()
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| info.payload().downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".to_string());
    format!("{msg}{loc}")
}

/// Installs (once per process) a panic hook that records panics of fuzzing threads and
/// hands every other panic to the previous hook. Swapping the global hook per run instead
/// raced with parallel tests: their panics went silent, and two overlapping runs could
/// restore each other's hook and leave panics silenced for good.
pub(crate) fn install_fuzz_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !FUZZING.with(std::cell::Cell::get) {
                if let Ok(mut v) = FOREIGN_PANICS.lock() {
                    if v.len() >= 64 {
                        v.remove(0);
                    }
                    v.push(panic_text(info));
                }
                return prev(info);
            }
            LAST_PANIC.with(|p| *p.borrow_mut() = Some(panic_text(info)));
        }));
    });
}

/// Largest legitimate single allocation for an input of `len` bytes: decoded images expand
/// DXT1 8x (+ RGBA), so allow 64x the input plus a fixed 32 MiB floor.
pub fn alloc_budget(len: usize) -> usize {
    (32 << 20) + len.saturating_mul(64)
}

/// [`run`] check: re-runs the parser with the allocation guard armed and reports a single
/// allocation above [`alloc_budget`].
pub fn alloc_check(kind: Kind, data: &[u8]) -> Option<String> {
    FUZZING.with(|f| f.set(true));
    alloc_guard::arm();
    let _ = catch_unwind(AssertUnwindSafe(|| exercise(kind, data)));
    let peak = alloc_guard::disarm();
    FUZZING.with(|f| f.set(false));
    let _ = LAST_PANIC.with(|p| p.borrow_mut().take());
    (peak > alloc_budget(data.len())).then(|| format!("allocation of {peak} bytes for {}-byte input", data.len()))
}

/// Runs `iters` mutation iterations over `seeds` (round-robin), starting at `seed`.
/// `check` is invoked after every successful-or-failing run to enforce extra invariants
/// (the test allocator guard); returning `Some(msg)` records a finding.
pub fn run(seeds: &[Seed], iters: u64, seed: u64, check: &mut dyn FnMut(Kind, &[u8]) -> Option<String>) -> Report {
    let mut report = Report {
        iterations: iters,
        stats: Kind::ALL.iter().map(|&k| (k, KindStats::default())).collect(),
        findings: Vec::new(),
    };
    if seeds.is_empty() {
        return report;
    }
    install_fuzz_panic_hook();
    let trace = std::env::var_os("FARUST_FUZZ_TRACE").is_some();
    let mut rng = Rng::new(seed);
    // Unmutated seeds first.
    let mut plan: Vec<(usize, bool)> = (0..seeds.len()).map(|i| (i, false)).collect();
    plan.extend((0..iters).map(|i| ((i as usize) % seeds.len(), true)));
    for (it, (si, do_mutate)) in plan.into_iter().enumerate() {
        let s = &seeds[si];
        let mut data = s.bytes.clone();
        let mutation = if do_mutate { mutate(&mut rng, &mut data) } else { "none".to_string() };
        if trace {
            eprintln!("fuzz {it}: {} [{}] {mutation}", s.kind.name(), s.label);
        }
        FUZZING.with(|f| f.set(true));
        let res = catch_unwind(AssertUnwindSafe(|| exercise(s.kind, &data)));
        FUZZING.with(|f| f.set(false));
        let st = &mut report.stats.iter_mut().find(|(k, _)| *k == s.kind).expect("kind").1;
        st.runs += 1;
        match res {
            Ok(true) => st.ok += 1,
            Ok(false) => st.err += 1,
            Err(_) => {
                st.panics += 1;
                let message = LAST_PANIC.with(|p| p.borrow_mut().take()).unwrap_or_default();
                if report.findings.len() < 64 {
                    report.findings.push(Finding {
                        kind: s.kind,
                        seed_label: s.label.clone(),
                        iteration: it as u64,
                        mutation: mutation.clone(),
                        message,
                    });
                }
            }
        }
        if let Some(msg) = check(s.kind, &data)
            && report.findings.len() < 64
        {
            report.findings.push(Finding {
                kind: s.kind,
                seed_label: s.label.clone(),
                iteration: it as u64,
                mutation,
                message: msg,
            });
        }
    }
    report
}

// ---------------------------------------------------------------------------
// Seed corpus
// ---------------------------------------------------------------------------

fn put_u32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn put_f32(v: &mut Vec<u8>, x: f32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Minimal valid `.scm`: 2 bones, 3 vertices, 1 triangle, 1 info string.
pub fn synthetic_scm() -> Vec<u8> {
    let names = b"Root\0Turret\0";
    let bone_off = 48u32;
    let names_off = bone_off + 2 * 108;
    let vert_off = names_off + names.len() as u32;
    let idx_off = vert_off + 3 * 68;
    let info_off = idx_off + 6;
    let info = b"exporter=fuzz\0lod=0\0";
    let mut v = Vec::new();
    v.extend_from_slice(b"MODL");
    for x in [5, bone_off, 2, vert_off, 0, 3, idx_off, 3, info_off, info.len() as u32, 2] {
        put_u32(&mut v, x);
    }
    for (bi, parent) in [(0u32, -1i32), (1, 0)] {
        let m = crate::sca::mat4_identity();
        for row in m {
            for c in row {
                put_f32(&mut v, c);
            }
        }
        for c in [0.0f32, bi as f32, 0.0, 1.0, 0.0, 0.0, 0.0] {
            put_f32(&mut v, c);
        }
        put_u32(&mut v, names_off + if bi == 0 { 0 } else { 5 });
        v.extend_from_slice(&parent.to_le_bytes());
        v.extend_from_slice(&[0u8; 8]);
    }
    v.extend_from_slice(names);
    for i in 0..3u32 {
        for c in [i as f32, 0.0, (i % 2) as f32, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.5, 0.5, 0.0, 0.0] {
            put_f32(&mut v, c);
        }
        v.extend_from_slice(&[(i % 2) as u8, 0, 0, 0]);
    }
    for i in [0u16, 1, 2] {
        v.extend_from_slice(&i.to_le_bytes());
    }
    v.extend_from_slice(info);
    v
}

/// Minimal valid `.sca`: 2 bones, 2 frames.
pub fn synthetic_sca() -> Vec<u8> {
    let names = b"Root\0Turret\0";
    let names_off = 36u32;
    let links_off = names_off + names.len() as u32;
    let anim_off = links_off + 8;
    let frame_size = 8 + 2 * 28u32;
    let mut v = Vec::new();
    v.extend_from_slice(b"ANIM");
    for x in [5u32, 2, 1.0f32.to_bits(), 2, names_off, links_off, anim_off, frame_size] {
        put_u32(&mut v, x);
    }
    v.extend_from_slice(names);
    v.extend_from_slice(&(-1i32).to_le_bytes());
    v.extend_from_slice(&0i32.to_le_bytes());
    for c in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0] {
        put_f32(&mut v, c);
    }
    for (t, x) in [(0.0f32, 0.0f32), (1.0, 2.0)] {
        put_f32(&mut v, t);
        put_u32(&mut v, 0);
        for c in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, x, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0] {
            put_f32(&mut v, c);
        }
    }
    v
}

/// DDS header (`fourcc` or uncompressed RGBA masks) + payload.
fn dds_bytes(w: u32, h: u32, fourcc: Option<&[u8; 4]>, bits: u32, cubemap: bool, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![0u8; 128];
    v[0..4].copy_from_slice(b"DDS ");
    let mut w32 = |off: usize, x: u32| v[off..off + 4].copy_from_slice(&x.to_le_bytes());
    w32(4, 124);
    w32(8, 0x1007);
    w32(12, h);
    w32(16, w);
    w32(20, if fourcc.is_some() { payload.len() as u32 } else { w * bits / 8 });
    w32(28, 1);
    w32(76, 32);
    match fourcc {
        Some(_) => w32(80, 0x4),
        None => {
            w32(80, 0x41);
            w32(88, bits);
            w32(92, 0x00ff_0000);
            w32(96, 0x0000_ff00);
            w32(100, 0x0000_00ff);
            w32(104, 0xff00_0000);
        }
    }
    w32(108, 0x1000);
    if cubemap {
        w32(112, 0xFE00);
    }
    if let Some(cc) = fourcc {
        v[84..88].copy_from_slice(cc);
    }
    v.extend_from_slice(payload);
    v
}

/// Small valid DDS images: DXT1/3/5, BGRA8 and a 6-face DXT1 cubemap.
pub fn synthetic_dds() -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let dxt1: Vec<u8> = (0..4 * 8).map(|i| (i * 37 + 11) as u8).collect();
    let dxt5: Vec<u8> = (0..4 * 16).map(|i| (i * 53 + 7) as u8).collect();
    let bgra: Vec<u8> = (0..8 * 4 * 4).map(|i| (i * 13) as u8).collect();
    out.push(("dxt1_8x8".into(), dds_bytes(8, 8, Some(b"DXT1"), 0, false, &dxt1)));
    out.push(("dxt3_8x8".into(), dds_bytes(8, 8, Some(b"DXT3"), 0, false, &dxt5)));
    out.push(("dxt5_8x8".into(), dds_bytes(8, 8, Some(b"DXT5"), 0, false, &dxt5)));
    out.push(("bgra_8x4".into(), dds_bytes(8, 4, None, 32, false, &bgra)));
    let cube: Vec<u8> = (0..6).flat_map(|_| dxt1.iter().copied()).collect();
    out.push(("dxt1_cube".into(), dds_bytes(8, 8, Some(b"DXT1"), 0, true, &cube)));
    out
}

/// Minimal valid v2.60 `.scmap` (4x4 heightmap) with a short texture tail.
pub fn synthetic_scmap() -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(b"Map\x1a");
    v.extend_from_slice(&2i32.to_le_bytes());
    put_u32(&mut v, 0xEDFE_EFBE);
    put_u32(&mut v, 2);
    put_f32(&mut v, 4.0);
    put_f32(&mut v, 4.0);
    put_u32(&mut v, 0);
    v.extend_from_slice(&0u16.to_le_bytes());
    let preview = dds_bytes(4, 4, Some(b"DXT1"), 0, false, &[0x55; 8]);
    put_u32(&mut v, preview.len() as u32);
    v.extend_from_slice(&preview);
    v.extend_from_slice(&60i32.to_le_bytes());
    v.extend_from_slice(&4i32.to_le_bytes());
    v.extend_from_slice(&4i32.to_le_bytes());
    put_f32(&mut v, 1.0 / 128.0);
    for i in 0..25u16 {
        v.extend_from_slice(&(i * 100).to_le_bytes());
    }
    v.push(0);
    v.extend_from_slice(b"TTerrain\0/textures/environment/defaultbackground.dds\0/textures/environment/sky.dds\0");
    put_u32(&mut v, 1);
    v.extend_from_slice(b"<default>\0/textures/environment/cube.dds\0");
    for i in 0..23 {
        put_f32(&mut v, i as f32 * 0.1);
    }
    v.push(1);
    for x in [2.0f32, 1.5, 0.5] {
        put_f32(&mut v, x);
    }
    // Texture tail (parsed opportunistically; mutations exercise its bounds checks).
    for i in 0..20 {
        put_f32(&mut v, i as f32);
    }
    v.extend_from_slice(b"/water/cube.dds\0/water/ramp.dds\0");
    v.extend_from_slice(&[0u8; 16]);
    for _ in 0..4 {
        v.extend_from_slice(&[0u8; 8]);
        v.extend_from_slice(b"/water/wave.dds\0");
    }
    put_u32(&mut v, 0);
    v.extend_from_slice(&[0u8; 28]);
    for _ in 0..19 {
        v.extend_from_slice(b"/env/s.dds\0");
        put_f32(&mut v, 4.0);
    }
    v.extend_from_slice(&[0u8; 8]);
    put_u32(&mut v, 1);
    put_u32(&mut v, 7);
    put_u32(&mut v, 1);
    put_u32(&mut v, 1);
    put_u32(&mut v, 6);
    v.extend_from_slice(b"/d.dds");
    for i in 0..12 {
        put_f32(&mut v, i as f32);
    }
    put_u32(&mut v, 0);
    v.extend_from_slice(&[0u8; 8]);
    put_u32(&mut v, 0);
    let tm0 = dds_bytes(4, 4, Some(b"DXT1"), 0, false, &[0x11; 8]);
    put_u32(&mut v, tm0.len() as u32);
    v.extend_from_slice(&tm0);
    v
}

/// Minimal valid effect blueprints (emitter, beam, trail).
pub fn synthetic_effect_bps() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "synthetic_emit.bp".into(),
            br#"EmitterBlueprint {
    BlueprintId = 'syn_emit',
    Lifetime = 1.0,
    Repeattime = 1.0,
    Blendmode = 3.0,
    Texture = [[/textures/particles/glow_02.dds]],
    RampTexture = [[/textures/particles/ramp_white_01.dds]],
    EmitRateCurve = { XRange = 1.0, Keys = { { x=0.5, y=2.0, z=1.0 } } },
    LifetimeCurve = { XRange = 1.0, Keys = { { x=0.5, y=4.0, z=0.5 } } },
    StartSizeCurve = { XRange = 1.0, Keys = { { x=0.5, y=1.0, z=0.2 } } },
}"#
            .to_vec(),
        ),
        (
            "synthetic_beam.bp".into(),
            br#"BeamBlueprint {
    Lifetime = 2,
    TextureName = '/textures/particles/build_beam_01.dds',
    Thickness = 0.05,
    StartColor = {x=0.2, y=0.5, z=0.8, w=0.5},
    EndColor = {x=0.1, y=0.2, z=0.9, w=0.2},
    Blendmode = 3,
}"#
            .to_vec(),
        ),
        (
            "synthetic_trail.bp".into(),
            br#"TrailEmitterBlueprint {
    BlueprintId = 'syn_trail',
    Lifetime = -1.0,
    TrailLength = 8,
    Size = 0.2,
    BlendMode = 0,
    RepeatTexture = [[/textures/particles/trail_white_01.dds]],
    RampTexture = [[/textures/particles/ramp_trail_01.dds]],
}"#
            .to_vec(),
        ),
    ]
}

/// Minimal valid loc string table + tooltips seed.
pub fn synthetic_loc() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "synthetic_strings_db.lua".into(),
            "\u{FEFF}# synthetic loc\nuel0001_desc=\"Armored Command Unit\"\nuel0201_desc=\"Mittlerer Panzer (äöüß)\"\n['enh_01']=\"Tech-2-Paket\\nZeile 2\"\n"
                .as_bytes()
                .to_vec(),
        ),
        (
            "synthetic_tooltips.lua".into(),
            b"Tooltips = {\n move = { title = \"<LOC tooltipui0000>Move\", description = \"<LOC d>Go\", keyID = \"move\" },\n}\n"
                .to_vec(),
        ),
    ]
}

/// Synthetic seeds for every parser family.
pub fn synthetic_seeds() -> Vec<Seed> {
    let mut v = vec![
        Seed { kind: Kind::Scm, label: "synthetic.scm".into(), bytes: synthetic_scm() },
        Seed { kind: Kind::Sca, label: "synthetic.sca".into(), bytes: synthetic_sca() },
        Seed { kind: Kind::ScMap, label: "synthetic.scmap".into(), bytes: synthetic_scmap() },
    ];
    for (label, bytes) in synthetic_dds() {
        v.push(Seed { kind: Kind::Dds, label, bytes });
    }
    for (label, bytes) in synthetic_effect_bps() {
        v.push(Seed { kind: Kind::EffectBp, label, bytes });
    }
    for (label, bytes) in synthetic_loc() {
        v.push(Seed { kind: Kind::Loc, label, bytes });
    }
    v.push(Seed { kind: Kind::Xwb, label: "synthetic.xwb".into(), bytes: crate::xact::synthetic_xwb() });
    v.push(Seed { kind: Kind::Xsb, label: "synthetic.xsb".into(), bytes: crate::xact::synthetic_xsb() });
    for (label, bytes) in synthetic_map_scripts() {
        v.push(Seed { kind: Kind::MapScript, label, bytes });
    }
    v
}

/// Synthetic Lua 5.0-dialect map-script seeds for `Kind::MapScript`.
pub fn synthetic_map_scripts() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "synthetic_survival.lua".into(),
            br#"# FA dialect comment
local t = { a = 1, b = { 2, 3 } }
local sum = 0
for k, v in t.b do
    if v != 2 then sum += v else continue end
end
local function fact(n)
    if n <= 1 then return 1 end
    return n * fact(n - 1)
end
return fact(5) + sum
"#
            .to_vec(),
        ),
        (
            "synthetic_metatable.lua".into(),
            br#"local mt = { __index = function(t, k) return k end }
local obj = setmetatable({}, mt)
local ok, err = pcall(function() error("boom") end)
local s = string.format("%s=%d", tostring(obj.hello), ok and 1 or 0)
return s
"#
            .to_vec(),
        ),
        (
            "synthetic_abuse.lua".into(),
            br#"local a = {}
while true do
    table.insert(a, "xxxxxxxxxxxxxxxx")
end
"#
            .to_vec(),
        ),
    ]
}

/// A few small real files from the install (`units.scd` meshes/clips/textures and the
/// smallest skirmish map), or nothing when the game dir is missing.
pub fn real_seeds(game_dir: &Path, max_per_kind: usize, include_maps: bool) -> Vec<Seed> {
    let mut out = Vec::new();
    let units = crate::scd::gamedata_dir(game_dir).join("units.scd");
    if units.is_file() {
        let wanted = [
            "uel0201/uel0201_lod0.scm",
            "uel0201/uel0201_lod1.scm",
            "url0107/url0107_lod0.scm",
            "uel0201/uel0201_lod1_albedo.dds",
            "url0107/url0107_lod1_albedo.dds",
            "uel0201/uel0201_lod1_specteam.dds",
            "url0107/url0107_awalk01.sca",
            "url0106/url0106_awalk01.sca",
            "url0107/url0107_adeath01.sca",
        ];
        if let Ok(files) = crate::scd::read_scd_matching(&units, |n| {
            let l = n.replace('\\', "/").to_ascii_lowercase();
            wanted.iter().any(|w| l.ends_with(w))
        }) {
            let mut counts = [0usize; 4];
            for (name, bytes) in files {
                let l = name.to_ascii_lowercase();
                let kind = if l.ends_with(".scm") {
                    Kind::Scm
                } else if l.ends_with(".sca") {
                    Kind::Sca
                } else {
                    Kind::Dds
                };
                let c = &mut counts[kind as usize];
                if *c < max_per_kind && bytes.len() <= 1 << 20 {
                    *c += 1;
                    out.push(Seed { kind, label: name, bytes });
                }
            }
        }
    }
    if include_maps && let Ok(maps) = std::fs::read_dir(game_dir.join("maps")) {
        let mut best: Option<(u64, std::path::PathBuf)> = None;
        for e in maps.flatten() {
            if let Ok(inner) = std::fs::read_dir(e.path()) {
                for f in inner.flatten() {
                    let p = f.path();
                    if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("scmap"))
                        && let Ok(md) = f.metadata()
                        && best.as_ref().is_none_or(|(s, _)| md.len() < *s)
                    {
                        best = Some((md.len(), p));
                    }
                }
            }
        }
        if let Some((_, p)) = best
            && let Ok(bytes) = std::fs::read(&p)
        {
            out.push(Seed { kind: Kind::ScMap, label: p.display().to_string(), bytes });
        }
    }
    let effects_scd = crate::scd::gamedata_dir(game_dir).join("effects.scd");
    if effects_scd.is_file() {
        let wanted = [
            "effects/emitters/flash_01_emit.bp",
            "effects/emitters/build_beam_01_emit.bp",
            "effects/emitters/aeon_cannon_trail_emit.bp",
        ];
        if let Ok(files) = crate::scd::read_scd_matching(&effects_scd, |n| {
            let l = n.replace('\\', "/").to_ascii_lowercase();
            wanted.iter().any(|w| l == *w)
        }) {
            for (name, bytes) in files.into_iter().take(max_per_kind.max(1)) {
                out.push(Seed { kind: Kind::EffectBp, label: name, bytes });
            }
        }
    }
    // Phase 95: the smallest sound banks (the XSBs are a few KB; XWBs reach 250 MB).
    if let Ok(dir) = std::fs::read_dir(game_dir.join("sounds")) {
        let mut banks: Vec<(u64, std::path::PathBuf)> = dir
            .flatten()
            .filter_map(|e| Some((e.metadata().ok()?.len(), e.path())))
            .filter(|(len, p)| *len <= 256 * 1024 && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("xsb")))
            .collect();
        banks.sort();
        for (_, p) in banks.into_iter().rev().take(max_per_kind) {
            if let Ok(bytes) = std::fs::read(&p) {
                out.push(Seed { kind: Kind::Xsb, label: p.display().to_string(), bytes });
            }
        }
    }
    out
}

/// Text table of a report.
pub fn format_report(r: &Report) -> String {
    let mut s = format!("{:<7} {:>9} {:>9} {:>9} {:>7}\n", "parser", "runs", "ok", "err", "panics");
    for (k, st) in &r.stats {
        s.push_str(&format!("{:<7} {:>9} {:>9} {:>9} {:>7}\n", k.name(), st.runs, st.ok, st.err, st.panics));
    }
    for f in &r.findings {
        s.push_str(&format!(
            "FINDING {} [{}] iter {} mutation {}: {}\n",
            f.kind.name(),
            f.seed_label,
            f.iteration,
            f.mutation,
            f.message
        ));
    }
    s
}

pub(crate) mod alloc_guard {
    //! Allocator that records:
    //! 1. The largest single allocation made by the current thread while armed, so the fuzzers
    //!    (`fuzz-parsers` tests, Phase 95 `fuzz-net`) can flag allocations driven by corrupt counts.
    //! 2. Exact live / peak heap bytes during a Phase 120 `perf-budget` scene (process-wide or
    //!    current-thread), giving a deterministic, CPU-speed-independent memory metric for CI.
    //!
    //! It is the process allocator in every build: while nothing is armed, every allocation and
    //! deallocation pays a single relaxed atomic load (`ANY_ACTIVE`) on top of the system allocator.
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicUsize, Ordering};

    /// Total active measurement scopes across all threads (fast path: 0 means nobody is measuring).
    static ANY_ACTIVE: AtomicUsize = AtomicUsize::new(0);
    static PROC_HEAP_ACTIVE: AtomicBool = AtomicBool::new(false);
    static PROC_HEAP_LIVE: AtomicIsize = AtomicIsize::new(0);
    static PROC_HEAP_PEAK: AtomicIsize = AtomicIsize::new(0);
    static PROC_HEAP_TOTAL: AtomicU64 = AtomicU64::new(0);
    static PROC_HEAP_COUNT: AtomicU64 = AtomicU64::new(0);

    thread_local! {
        static ARMED: Cell<bool> = const { Cell::new(false) };
        static PEAK: Cell<usize> = const { Cell::new(0) };
        static TL_HEAP_ACTIVE: Cell<bool> = const { Cell::new(false) };
        static TL_HEAP_LIVE: Cell<isize> = const { Cell::new(0) };
        static TL_HEAP_PEAK: Cell<isize> = const { Cell::new(0) };
        static TL_HEAP_TOTAL: Cell<u64> = const { Cell::new(0) };
        static TL_HEAP_COUNT: Cell<u64> = const { Cell::new(0) };
    }

    /// Snapshot of heap allocations recorded by [`HeapTracker`].
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct HeapStats {
        /// Peak net live heap bytes simultaneously held since tracking began.
        pub peak_bytes: u64,
        /// Net live heap bytes still held right now (clamped at 0).
        pub live_bytes: u64,
        /// Cumulative bytes allocated (and growth from realloc) while tracking.
        pub total_alloc_bytes: u64,
        /// Number of allocations / growing reallocs while tracking.
        pub alloc_count: u64,
    }

    pub struct Guard;

    #[inline]
    fn note_fuzz(size: usize) {
        if ANY_ACTIVE.load(Ordering::Relaxed) == 0 {
            return;
        }
        let _ = ARMED.try_with(|a| {
            if a.get() {
                let _ = PEAK.try_with(|p| p.set(p.get().max(size)));
            }
        });
    }

    #[inline]
    fn note_heap_delta(delta: isize, added_bytes: u64) {
        if ANY_ACTIVE.load(Ordering::Relaxed) == 0 {
            return;
        }
        if PROC_HEAP_ACTIVE.load(Ordering::Relaxed) {
            let live = PROC_HEAP_LIVE.fetch_add(delta, Ordering::Relaxed) + delta;
            if delta > 0 {
                let mut prev = PROC_HEAP_PEAK.load(Ordering::Relaxed);
                while live > prev {
                    match PROC_HEAP_PEAK.compare_exchange_weak(prev, live, Ordering::Relaxed, Ordering::Relaxed) {
                        Ok(_) => break,
                        Err(actual) => prev = actual,
                    }
                }
            }
            if added_bytes > 0 {
                PROC_HEAP_TOTAL.fetch_add(added_bytes, Ordering::Relaxed);
                PROC_HEAP_COUNT.fetch_add(1, Ordering::Relaxed);
            }
        }
        let _ = TL_HEAP_ACTIVE.try_with(|active| {
            if active.get() {
                let _ = TL_HEAP_LIVE.try_with(|l| {
                    let live = l.get().saturating_add(delta);
                    l.set(live);
                    if delta > 0 {
                        let _ = TL_HEAP_PEAK.try_with(|p| p.set(p.get().max(live)));
                    }
                });
                if added_bytes > 0 {
                    let _ = TL_HEAP_TOTAL.try_with(|t| t.set(t.get().saturating_add(added_bytes)));
                    let _ = TL_HEAP_COUNT.try_with(|c| c.set(c.get().saturating_add(1)));
                }
            }
        });
    }

    unsafe impl GlobalAlloc for Guard {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note_fuzz(layout.size());
            let ptr = unsafe { System.alloc(layout) };
            if !ptr.is_null() {
                note_heap_delta(layout.size() as isize, layout.size() as u64);
            }
            ptr
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            note_fuzz(layout.size());
            let ptr = unsafe { System.alloc_zeroed(layout) };
            if !ptr.is_null() {
                note_heap_delta(layout.size() as isize, layout.size() as u64);
            }
            ptr
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            note_heap_delta(-(layout.size() as isize), 0);
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note_fuzz(new_size);
            let out = unsafe { System.realloc(ptr, layout, new_size) };
            if !out.is_null() {
                let delta = new_size as isize - layout.size() as isize;
                let added = new_size.saturating_sub(layout.size()) as u64;
                note_heap_delta(delta, added);
            }
            out
        }
    }

    #[global_allocator]
    static GLOBAL: Guard = Guard;

    pub fn arm() {
        PEAK.with(|p| p.set(0));
        if !ARMED.with(|a| a.replace(true)) {
            ANY_ACTIVE.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn disarm() -> usize {
        if ARMED.with(|a| a.replace(false)) {
            ANY_ACTIVE.fetch_sub(1, Ordering::Relaxed);
        }
        PEAK.with(|p| p.get())
    }

    /// RAII guard for heap watermark tracking (Phase 120).
    pub struct HeapTracker {
        process_wide: bool,
        stopped: bool,
    }

    impl HeapTracker {
        /// Starts process-wide heap tracking (captures allocations across all threads).
        /// Caller must ensure only one process-wide tracker runs at a time.
        pub fn start_process() -> Self {
            PROC_HEAP_LIVE.store(0, Ordering::Relaxed);
            PROC_HEAP_PEAK.store(0, Ordering::Relaxed);
            PROC_HEAP_TOTAL.store(0, Ordering::Relaxed);
            PROC_HEAP_COUNT.store(0, Ordering::Relaxed);
            if !PROC_HEAP_ACTIVE.swap(true, Ordering::AcqRel) {
                ANY_ACTIVE.fetch_add(1, Ordering::AcqRel);
            }
            Self { process_wide: true, stopped: false }
        }

        /// Starts thread-local heap tracking (safe in parallel unit tests).
        #[allow(dead_code)]
        pub fn start_thread() -> Self {
            TL_HEAP_LIVE.with(|v| v.set(0));
            TL_HEAP_PEAK.with(|v| v.set(0));
            TL_HEAP_TOTAL.with(|v| v.set(0));
            TL_HEAP_COUNT.with(|v| v.set(0));
            if !TL_HEAP_ACTIVE.with(|a| a.replace(true)) {
                ANY_ACTIVE.fetch_add(1, Ordering::AcqRel);
            }
            Self { process_wide: false, stopped: false }
        }

        /// Reads the current counters without stopping tracking.
        pub fn snapshot(&self) -> HeapStats {
            if self.process_wide {
                HeapStats {
                    peak_bytes: PROC_HEAP_PEAK.load(Ordering::Relaxed).max(0) as u64,
                    live_bytes: PROC_HEAP_LIVE.load(Ordering::Relaxed).max(0) as u64,
                    total_alloc_bytes: PROC_HEAP_TOTAL.load(Ordering::Relaxed),
                    alloc_count: PROC_HEAP_COUNT.load(Ordering::Relaxed),
                }
            } else {
                HeapStats {
                    peak_bytes: TL_HEAP_PEAK.with(|v| v.get()).max(0) as u64,
                    live_bytes: TL_HEAP_LIVE.with(|v| v.get()).max(0) as u64,
                    total_alloc_bytes: TL_HEAP_TOTAL.with(|v| v.get()),
                    alloc_count: TL_HEAP_COUNT.with(|v| v.get()),
                }
            }
        }

        /// Stops tracking and returns the final counters.
        pub fn finish(mut self) -> HeapStats {
            let stats = self.snapshot();
            self.stop();
            stats
        }

        fn stop(&mut self) {
            if self.stopped {
                return;
            }
            self.stopped = true;
            if self.process_wide {
                if PROC_HEAP_ACTIVE.swap(false, Ordering::AcqRel) {
                    ANY_ACTIVE.fetch_sub(1, Ordering::AcqRel);
                }
            } else if TL_HEAP_ACTIVE.with(|a| a.replace(false)) {
                ANY_ACTIVE.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    impl Drop for HeapTracker {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_hook_records_panics_of_fuzzing_threads_only() {
        install_fuzz_panic_hook();
        FUZZING.with(|f| f.set(true));
        let r = catch_unwind(|| panic!("boom {}", 7));
        FUZZING.with(|f| f.set(false));
        assert!(r.is_err());
        let msg = LAST_PANIC.with(|p| p.borrow_mut().take()).expect("panic recorded");
        assert!(msg.starts_with("boom 7 at ") && msg.contains("fuzz.rs"), "{msg}");
        // Not fuzzing: an ordinary panic goes to the previous hook, not into the findings.
        assert!(catch_unwind(|| panic!("ordinary")).is_err());
        assert!(LAST_PANIC.with(|p| p.borrow().is_none()), "ordinary panics are not findings");
    }

    #[test]
    fn synthetic_seeds_parse_cleanly() {
        for s in synthetic_seeds() {
            assert!(exercise(s.kind, &s.bytes), "seed {} must parse", s.label);
        }
        let m = crate::scmap::ScMap::parse(&synthetic_scmap()).unwrap();
        assert_eq!(m.heightmap.len(), 25);
        assert!(m.terrain_textures.is_some(), "synthetic texture tail parses");
    }

    #[test]
    fn mutation_fuzz_parsers_never_panic_or_overallocate() {
        let mut seeds = synthetic_seeds();
        let game_dir = crate::scd::default_game_dir();
        let real = real_seeds(&game_dir, 2, false);
        let have_real = !real.is_empty();
        seeds.extend(real);
        let iters = if have_real { 60_000 } else { 100_000 };
        // Re-run the parser with the allocation guard armed (outside `run`'s own call so the
        // panic counting stays independent of the allocator check).
        let mut check = alloc_check;
        let report = run(&seeds, iters, 0x5EED_F00D, &mut check);
        let text = format_report(&report);
        assert!(report.findings.is_empty(), "fuzz findings:\n{text}");
        // Mutations must reach both outcomes for every parser family.
        for (k, st) in &report.stats {
            assert!(st.runs > 0 && st.err > 0, "{} never failed:\n{text}", k.name());
        }
    }

    /// Regressions for the findings fixed in Phase 25.
    #[test]
    fn fixed_findings_stay_fixed() {
        // DDS: 65535x65535 DXT1 header with a 40-byte payload used to allocate 17 GB up front.
        let mut dds = dds_bytes(8, 8, Some(b"DXT1"), 0, false, &[0u8; 32]);
        dds[12..16].copy_from_slice(&0xFFFFu32.to_le_bytes());
        dds[16..20].copy_from_slice(&0xFFFFu32.to_le_bytes());
        alloc_guard::arm();
        assert!(crate::dds_decode::decode_dds_rgba8(&dds).is_err());
        assert!(alloc_guard::disarm() < 1 << 20);
        // DDS cubemap: absurd mip count must not loop/overflow.
        let mut cube = synthetic_dds().pop().unwrap().1;
        cube[28..32].copy_from_slice(&u32::MAX.to_le_bytes());
        let _ = crate::dds_decode::decode_dds_cubemap_rgba8(&cube);
        // SCA: NaN duration used to panic in `clamp(0.0, duration)`.
        let mut sca = synthetic_sca();
        sca[12..16].copy_from_slice(&f32::NAN.to_bits().to_le_bytes());
        let a = crate::sca::ScaAnimation::parse(&sca).unwrap();
        assert_eq!(a.duration, 0.0);
        assert!(exercise(Kind::Sca, &sca));
        // SCA: huge bone count with zero frames and a huge frame size must fail before
        // allocating per-bone storage.
        let mut sca = synthetic_sca();
        sca[8..12].copy_from_slice(&0u32.to_le_bytes());
        sca[16..20].copy_from_slice(&100_000_000u32.to_le_bytes());
        sca[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        alloc_guard::arm();
        assert!(crate::sca::ScaAnimation::parse(&sca).is_err());
        assert!(alloc_guard::disarm() < 1 << 20);
    }

    #[test]
    fn mutate_is_deterministic() {
        let base = synthetic_scm();
        let a: Vec<String> = {
            let mut r = Rng::new(9);
            (0..50).map(|_| mutate(&mut r, &mut base.clone())).collect()
        };
        let b: Vec<String> = {
            let mut r = Rng::new(9);
            (0..50).map(|_| mutate(&mut r, &mut base.clone())).collect()
        };
        assert_eq!(a, b);
    }

    #[test]
    fn heap_tracker_records_peak_and_live_bytes() {
        let tracker = alloc_guard::HeapTracker::start_thread();
        let a = std::hint::black_box(vec![7u8; 256 * 1024]);
        let b = std::hint::black_box(vec![9u8; 512 * 1024]);
        let mid = tracker.snapshot();
        assert!(mid.peak_bytes >= 768 * 1024, "mid={mid:?}");
        assert!(mid.live_bytes >= 768 * 1024, "mid={mid:?}");
        drop(b);
        let after = tracker.finish();
        assert!(after.peak_bytes >= 768 * 1024, "after={after:?}");
        assert!(after.live_bytes >= 256 * 1024 && after.live_bytes < 512 * 1024, "after={after:?}");
        drop(a);
    }
}
