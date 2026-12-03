//! Phase 95 structured fuzzing of every network / file decoder: `farust fuzz-net`.
//!
//! In-tree and deterministic (no nightly, no cargo-fuzz): each [`Target`] registers valid
//! encodings (seeds), a decode entry point and optionally a structure-aware generator. Every
//! case is built from the seeds by one of several strategies — byte/bit mutation,
//! truncation, length-field inflation (fields that look like length prefixes are set to
//! 0, ±1, the remaining length, or huge values), splicing two seeds, tag/id swaps, random
//! tails behind a valid header, and generated values — and runs under `catch_unwind` with
//! the allocation guard armed. A case fails on
//!
//! - a panic (the input is minimized and reported with the panic message and location),
//! - a single allocation out of proportion to the input ([`alloc_budget`]),
//! - a broken round trip: when the decoder accepts an input and the codec can re-encode
//!   it, `decode(encode(decode(x)))` must succeed and re-encode to the same bytes.
//!
//! Cases are split across threads by index, so a run is reproducible from
//! `(--seed, --threads, --cases)`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::fuzz::{FUZZING, LAST_PANIC, Rng, alloc_guard, install_fuzz_panic_hook, mutate};

/// What a decoder made of one input.
pub enum Outcome {
    /// Rejected with an error (the expected result for most fuzz cases).
    Rejected,
    /// Accepted; the codec has no encoder to round-trip through.
    Accepted,
    /// Accepted; the canonical re-encoding of the decoded value.
    Encoded(Vec<u8>),
}

impl Outcome {
    /// `Encoded(enc(v))` for `Ok(v)`, `Rejected` for an error.
    pub fn encoded<T, E>(r: Result<T, E>, enc: impl FnOnce(&T) -> Vec<u8>) -> Outcome {
        match r {
            Ok(v) => Outcome::Encoded(enc(&v)),
            Err(_) => Outcome::Rejected,
        }
    }

    /// `Accepted` for `Ok`, `Rejected` for an error.
    pub fn accepted<T, E>(r: Result<T, E>) -> Outcome {
        if r.is_ok() { Outcome::Accepted } else { Outcome::Rejected }
    }
}

/// One registered decoder.
pub struct Target {
    pub name: &'static str,
    /// Valid encodings: the mutation corpus and round-trip baselines.
    pub seeds: Vec<Vec<u8>>,
    pub run: fn(&[u8]) -> Outcome,
    /// Structure-aware generator of (mostly) valid encodings.
    pub generate: Option<fn(&mut Rng) -> Vec<u8>>,
    /// Seeds must be accepted (off for session targets where a lone valid message may get
    /// no reply).
    pub seeds_accepted: bool,
}

impl Target {
    pub fn new(name: &'static str, seeds: Vec<Vec<u8>>, run: fn(&[u8]) -> Outcome) -> Self {
        Self { name, seeds, run, generate: None, seeds_accepted: true }
    }

    pub fn seeds_may_be_rejected(mut self) -> Self {
        self.seeds_accepted = false;
        self
    }

    pub fn with_generator(mut self, g: fn(&mut Rng) -> Vec<u8>) -> Self {
        self.generate = Some(g);
        self
    }
}

/// Largest legitimate single allocation for an `len`-byte input: 1 MiB plus 64x the input.
/// Decoders must size buffers from what the input can actually hold, not from its counts.
pub fn alloc_budget(len: usize) -> usize {
    (1 << 20) + len.saturating_mul(64)
}

/// Failure class of one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    Panic(String),
    Alloc(usize),
    RoundTrip(String),
}

impl Failure {
    fn same_class(&self, other: &Failure) -> bool {
        match (self, other) {
            // Same panic site (the message may contain input-dependent numbers).
            (Failure::Panic(a), Failure::Panic(b)) => panic_site(a) == panic_site(b),
            (Failure::Alloc(_), Failure::Alloc(_)) => true,
            (Failure::RoundTrip(_), Failure::RoundTrip(_)) => true,
            _ => false,
        }
    }
}

fn panic_site(msg: &str) -> &str {
    msg.rsplit(" at ").next().unwrap_or(msg)
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Failure::Panic(m) => write!(f, "panic: {m}"),
            Failure::Alloc(n) => write!(f, "allocation of {n} bytes"),
            Failure::RoundTrip(m) => write!(f, "round trip: {m}"),
        }
    }
}

enum Exec {
    Done(Outcome),
    Failed(Failure),
}

/// Runs the decoder once (panic caught, allocation measured).
fn exec_once(t: &Target, data: &[u8]) -> Exec {
    FUZZING.with(|f| f.set(true));
    // The measured window must contain only the decoder's own allocations: profiler
    // recording is process-global state (a shared sink other threads/tests grow), so
    // this thread records no spans while the guard is armed.
    let was_muted = crate::profiler::set_thread_muted(true);
    alloc_guard::arm();
    let res = catch_unwind(AssertUnwindSafe(|| (t.run)(data)));
    let peak = alloc_guard::disarm();
    crate::profiler::set_thread_muted(was_muted);
    FUZZING.with(|f| f.set(false));
    match res {
        Err(_) => {
            let msg = LAST_PANIC.with(|p| p.borrow_mut().take()).unwrap_or_else(|| "panic".into());
            Exec::Failed(Failure::Panic(msg))
        }
        Ok(_) if peak > alloc_budget(data.len()) => Exec::Failed(Failure::Alloc(peak)),
        Ok(o) => Exec::Done(o),
    }
}

/// Runs one case: decode, and for an accepted input with an encoder, the round trip.
/// Returns whether the input was accepted.
pub fn check_case(t: &Target, data: &[u8]) -> Result<bool, Failure> {
    match exec_once(t, data) {
        Exec::Failed(f) => Err(f),
        Exec::Done(Outcome::Rejected) => Ok(false),
        Exec::Done(Outcome::Accepted) => Ok(true),
        Exec::Done(Outcome::Encoded(e1)) => match exec_once(t, &e1) {
            Exec::Failed(f) => Err(f),
            Exec::Done(Outcome::Encoded(e2)) if e2 == e1 => Ok(true),
            Exec::Done(Outcome::Encoded(e2)) => Err(Failure::RoundTrip(format!(
                "re-encoding changed ({} -> {} bytes, first diff at {})",
                e1.len(),
                e2.len(),
                e1.iter().zip(&e2).position(|(a, b)| a != b).unwrap_or(e1.len().min(e2.len()))
            ))),
            Exec::Done(_) => Err(Failure::RoundTrip(format!("own {}-byte encoding rejected", e1.len()))),
        },
    }
}

/// Shrinks `data` while the case keeps failing in the same class (bounded effort).
pub fn minimize(t: &Target, data: &[u8], failure: &Failure) -> Vec<u8> {
    let mut cur = data.to_vec();
    let mut budget = 4000usize;
    let still_fails = |d: &[u8], budget: &mut usize| -> bool {
        if *budget == 0 {
            return false;
        }
        *budget -= 1;
        matches!(check_case(t, d), Err(f) if f.same_class(failure))
    };
    // Chunk removal, halving the chunk size.
    let mut chunk = (cur.len() / 2).max(1);
    while chunk >= 1 && budget > 0 {
        let mut i = 0;
        while i < cur.len() && budget > 0 {
            let end = (i + chunk).min(cur.len());
            let mut cand = cur.clone();
            cand.drain(i..end);
            if still_fails(&cand, &mut budget) {
                cur = cand;
            } else {
                i += chunk;
            }
        }
        if chunk == 1 {
            break;
        }
        chunk /= 2;
    }
    // Byte simplification.
    for i in 0..cur.len() {
        if budget == 0 {
            break;
        }
        if cur[i] != 0 {
            let mut cand = cur.clone();
            cand[i] = 0;
            if still_fails(&cand, &mut budget) {
                cur = cand;
            }
        }
    }
    cur
}

/// Offsets of little-endian u32 values that look like a length prefix or count.
fn length_fields(data: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if data.len() < 4 {
        return out;
    }
    for at in 0..=data.len() - 4 {
        let v = u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        if v > 0 && v <= data.len() - at - 4 && v < 1 << 20 {
            out.push(at);
        }
        if out.len() >= 64 {
            break;
        }
    }
    out
}

/// Builds one fuzz case from the target's seeds (strategy chosen by `rng`).
pub fn make_case(t: &Target, rng: &mut Rng) -> (Vec<u8>, &'static str) {
    let seed = |rng: &mut Rng| t.seeds[rng.below(t.seeds.len())].clone();
    if t.seeds.is_empty() {
        let n = rng.below(64);
        return ((0..n).map(|_| rng.next() as u8).collect(), "random");
    }
    match rng.below(100) {
        0..=49 => {
            let mut d = seed(rng);
            mutate(rng, &mut d);
            (d, "mutate")
        }
        50..=59 => {
            // Length-field inflation / deflation.
            let mut d = seed(rng);
            let fields = length_fields(&d);
            let at = if fields.is_empty() || rng.below(4) == 0 {
                (rng.below(d.len().saturating_sub(3).max(1))).min(d.len().saturating_sub(4))
            } else {
                fields[rng.below(fields.len())]
            };
            if d.len() >= 4 {
                let old = u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]]);
                let rest = (d.len() - at - 4) as u32;
                let v = match rng.below(9) {
                    0 => 0,
                    1 => old.wrapping_add(1),
                    2 => old.wrapping_sub(1),
                    3 => rest,
                    4 => rest + 1,
                    5 => u32::MAX,
                    6 => 0x7FFF_FFFF,
                    7 => 0x0100_0000,
                    _ => 1 << rng.below(31),
                };
                d[at..at + 4].copy_from_slice(&v.to_le_bytes());
            }
            (d, "length")
        }
        60..=67 => {
            // Splice a prefix of one seed onto a suffix of another.
            let (a, b) = (seed(rng), seed(rng));
            let ca = rng.below(a.len() + 1);
            let cb = rng.below(b.len() + 1);
            let mut d = a[..ca].to_vec();
            d.extend_from_slice(&b[cb..]);
            (d, "splice")
        }
        68..=73 => {
            let mut d = seed(rng);
            let cut = rng.below(d.len() + 1);
            d.truncate(cut);
            (d, "truncate")
        }
        74..=79 => {
            // Tag / message id swap in the header bytes.
            let mut d = seed(rng);
            if !d.is_empty() {
                let at = rng.below(d.len().min(4));
                d[at] = match rng.below(3) {
                    0 => rng.below(64) as u8,
                    1 => d[at].wrapping_add(1),
                    _ => rng.next() as u8,
                };
            }
            (d, "tag")
        }
        80..=84 => {
            // Valid header, random tail.
            let mut d = seed(rng);
            let keep = rng.below(d.len().min(16) + 1);
            d.truncate(keep);
            let n = rng.below(48);
            d.extend((0..n).map(|_| rng.next() as u8));
            (d, "tail")
        }
        _ => match t.generate {
            Some(g) => {
                let mut d = g(rng);
                if rng.below(3) == 0 {
                    mutate(rng, &mut d);
                    (d, "generate+mutate")
                } else {
                    (d, "generate")
                }
            }
            None => {
                let mut d = seed(rng);
                mutate(rng, &mut d);
                mutate(rng, &mut d);
                (d, "mutate2")
            }
        },
    }
}

/// A reported failure (minimized input).
#[derive(Debug, Clone)]
pub struct Finding {
    pub target: &'static str,
    pub case: u64,
    pub strategy: &'static str,
    pub failure: Failure,
    pub input: Vec<u8>,
}

/// Per-target totals.
#[derive(Debug, Clone, Default)]
pub struct TargetReport {
    pub name: &'static str,
    pub cases: u64,
    pub accepted: u64,
    pub rejected: u64,
    pub panics: u64,
    pub allocs: u64,
    pub roundtrips: u64,
    pub secs: f64,
    pub findings: Vec<Finding>,
}

impl TargetReport {
    pub fn failures(&self) -> u64 {
        self.panics + self.allocs + self.roundtrips
    }
}

/// Runs `cases` cases (plus every seed unmutated) of `t` over `threads` threads.
pub fn run_target(t: &Target, cases: u64, seed: u64, threads: usize) -> TargetReport {
    install_fuzz_panic_hook();
    let t0 = Instant::now();
    let threads = threads.max(1);
    let accepted = AtomicU64::new(0);
    let rejected = AtomicU64::new(0);
    let counts = [AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];
    let findings = std::sync::Mutex::new(Vec::<Finding>::new());
    let record = |case: u64, strategy: &'static str, data: &[u8], f: Failure| {
        let idx = match f {
            Failure::Panic(_) => 0,
            Failure::Alloc(_) => 1,
            Failure::RoundTrip(_) => 2,
        };
        counts[idx].fetch_add(1, Ordering::Relaxed);
        let novel = {
            let g = findings.lock().unwrap_or_else(|e| e.into_inner());
            g.len() < 8 && !g.iter().any(|x| x.failure.same_class(&f))
        };
        if novel {
            let input = minimize(t, data, &f);
            let mut g = findings.lock().unwrap_or_else(|e| e.into_inner());
            if g.len() < 8 && !g.iter().any(|x| x.failure.same_class(&f)) {
                g.push(Finding { target: t.name, case, strategy, failure: f, input });
            }
        }
    };
    // Every seed must decode (and round-trip) cleanly.
    for (i, s) in t.seeds.iter().enumerate() {
        match check_case(t, s) {
            Ok(true) => {
                accepted.fetch_add(1, Ordering::Relaxed);
            }
            Ok(false) if t.seeds_accepted => {
                record(i as u64, "seed-rejected", s, Failure::RoundTrip("valid seed rejected".into()))
            }
            Ok(false) => {
                rejected.fetch_add(1, Ordering::Relaxed);
            }
            Err(f) => record(i as u64, "seed", s, f),
        }
    }
    let base = seed ^ fnv(t.name);
    std::thread::scope(|sc| {
        for th in 0..threads {
            let (accepted, rejected, record) = (&accepted, &rejected, &record);
            sc.spawn(move || {
                let mut rng = Rng::new(base.wrapping_add((th as u64).wrapping_mul(0xA24B_AED4_963E_E407)));
                let mut case = th as u64;
                while case < cases {
                    let (data, strategy) = make_case(t, &mut rng);
                    match check_case(t, &data) {
                        Ok(true) => {
                            accepted.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(false) => {
                            rejected.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(f) => record(case, strategy, &data, f),
                    }
                    case += threads as u64;
                }
            });
        }
    });
    TargetReport {
        name: t.name,
        cases: cases + t.seeds.len() as u64,
        accepted: accepted.into_inner(),
        rejected: rejected.into_inner(),
        panics: counts[0].load(Ordering::Relaxed),
        allocs: counts[1].load(Ordering::Relaxed),
        roundtrips: counts[2].load(Ordering::Relaxed),
        secs: t0.elapsed().as_secs_f64(),
        findings: findings.into_inner().unwrap_or_else(|e| e.into_inner()),
    }
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

fn hex(data: &[u8]) -> String {
    let shown: String = data.iter().take(256).map(|b| format!("{b:02x}")).collect();
    if data.len() > 256 { format!("{shown}... ({} bytes)", data.len()) } else { shown }
}

pub fn format_report(reports: &[TargetReport]) -> String {
    let mut s = format!(
        "{:<22} {:>12} {:>11} {:>12} {:>7} {:>6} {:>9} {:>8}\n",
        "decoder", "cases", "accepted", "rejected", "panics", "alloc", "roundtrip", "secs"
    );
    for r in reports {
        s.push_str(&format!(
            "{:<22} {:>12} {:>11} {:>12} {:>7} {:>6} {:>9} {:>8.1}\n",
            r.name, r.cases, r.accepted, r.rejected, r.panics, r.allocs, r.roundtrips, r.secs
        ));
    }
    for r in reports {
        for f in &r.findings {
            s.push_str(&format!(
                "FINDING {} case {} ({}): {}\n  minimized input: {}\n",
                f.target,
                f.case,
                f.strategy,
                f.failure,
                hex(&f.input)
            ));
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Structure-aware value generators shared by the targets
// ---------------------------------------------------------------------------

/// A "interesting" u64: small, boundary or random.
pub fn gen_u64(rng: &mut Rng) -> u64 {
    match rng.below(6) {
        0 => 0,
        1 => rng.below(16) as u64,
        2 => u64::MAX - rng.below(4) as u64,
        3 => 1 << rng.below(64),
        _ => rng.next(),
    }
}

pub fn gen_i64(rng: &mut Rng) -> i64 {
    match rng.below(5) {
        0 => 0,
        1 => (rng.below(2048) as i64 - 1024) * 1024,
        2 => i64::MIN + rng.below(4) as i64,
        3 => i64::MAX - rng.below(4) as i64,
        _ => rng.next() as i64,
    }
}

pub fn gen_u32(rng: &mut Rng) -> u32 {
    gen_u64(rng) as u32
}

/// A short string (ASCII, unicode or empty).
pub fn gen_string(rng: &mut Rng) -> String {
    const WORDS: [&str; 8] = ["", "uel0101", "SCMP_001", "Ash", "ABCD-EFGH", "ünïcødé ✓", "x", "gl hf"];
    let mut s = WORDS[rng.below(WORDS.len())].to_string();
    if rng.below(4) == 0 {
        let n = rng.below(40);
        s.extend((0..n).map(|_| (b'a' + rng.below(26) as u8) as char));
    }
    s
}

pub fn gen_addr(rng: &mut Rng) -> std::net::SocketAddr {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
    let port = rng.next() as u16;
    if rng.below(2) == 0 {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::from(rng.next() as u32)), port)
    } else {
        SocketAddr::new(IpAddr::V6(Ipv6Addr::from((rng.next() as u128) << 64 | rng.next() as u128)), port)
    }
}

/// A random lockstep / replay `Command` (every tag, boundary coordinates and ids).
pub fn gen_command(rng: &mut Rng) -> crate::skirmish::Command {
    gen_command_with(rng, &mut gen_u32, &mut gen_i64, &mut gen_string)
}

/// [`gen_command`] with caller-chosen unit ids, coordinates and type names (e.g. ids of
/// units that exist, coordinates on the map, blueprint ids of the catalog).
pub fn gen_command_with(
    rng: &mut Rng,
    id: &mut dyn FnMut(&mut Rng) -> u32,
    coord: &mut dyn FnMut(&mut Rng) -> i64,
    name: &mut dyn FnMut(&mut Rng) -> String,
) -> crate::skirmish::Command {
    use crate::skirmish::Command as C;
    let mut gen_u32 = |rng: &mut Rng| id(rng);
    let mut gen_i64 = |rng: &mut Rng| coord(rng);
    let mut gen_string = |rng: &mut Rng| name(rng);
    let mut ids = |rng: &mut Rng| -> Vec<u32> { (0..rng.below(6)).map(|_| gen_u32(rng)).collect() };
    let q = |rng: &mut Rng| rng.below(2) == 0;
    match rng.below(31) {
        0 => C::Move { units: ids(rng), x: gen_i64(rng), y: gen_i64(rng), queue: q(rng) },
        1 => C::AttackMove { units: ids(rng), x: gen_i64(rng), y: gen_i64(rng), queue: q(rng) },
        2 => C::Attack { units: ids(rng), target: gen_u32(rng), queue: q(rng) },
        3 => C::Stop { units: ids(rng) },
        4 => C::Build {
            builder: gen_u32(rng),
            unit_type: gen_string(rng),
            x: gen_i64(rng),
            y: gen_i64(rng),
            queue: q(rng),
        },
        5 => C::Produce { factory: gen_u32(rng), unit_type: gen_string(rng), count: gen_u32(rng) },
        6 => C::Rally { factory: gen_u32(rng), x: gen_i64(rng), y: gen_i64(rng) },
        7 => C::Reclaim { units: ids(rng), x: gen_i64(rng), y: gen_i64(rng), queue: q(rng) },
        8 => C::Repair { units: ids(rng), target: gen_u32(rng), queue: q(rng) },
        9 => C::Assist { units: ids(rng), target: gen_u32(rng), queue: q(rng) },
        10 => C::Overcharge { unit: gen_u32(rng), target: gen_u32(rng) },
        11 => C::Upgrade { unit: gen_u32(rng), target_type: gen_string(rng) },
        12 => C::LaunchMissile { unit: gen_u32(rng), x: gen_i64(rng), y: gen_i64(rng) },
        13 => C::FormationMove {
            units: ids(rng),
            x: gen_i64(rng),
            y: gen_i64(rng),
            facing_mrad: gen_i64(rng),
            spacing: gen_i64(rng),
            queue: q(rng),
        },
        14 => C::Patrol { units: ids(rng), x: gen_i64(rng), y: gen_i64(rng), queue: q(rng) },
        15 => C::ToggleShield { units: ids(rng), enabled: q(rng) },
        16 => C::Load { units: ids(rng), transport: gen_u32(rng), queue: q(rng) },
        17 => C::Unload { transports: ids(rng), x: gen_i64(rng), y: gen_i64(rng), queue: q(rng) },
        18 => C::Enhance { unit: gen_u32(rng), name: gen_string(rng) },
        19 => C::SetRepeat { factories: ids(rng), enabled: q(rng) },
        20 => C::CancelProduce { factory: gen_u32(rng), unit_type: gen_string(rng), count: gen_u32(rng) },
        21 => C::Dock { units: ids(rng), staging: gen_u32(rng), queue: q(rng) },
        22 => C::SetAutoRefuel { units: ids(rng), enabled: q(rng) },
        23 => {
            let state =
                (0..=255u8).find_map(|c| crate::skirmish::FireState::from_code(c.wrapping_add(rng.below(4) as u8)));
            match state {
                Some(state) => C::SetFireState { units: ids(rng), state },
                None => C::Stop { units: ids(rng) },
            }
        }
        24 => C::AttackGround { units: ids(rng), x: gen_i64(rng), y: gen_i64(rng), queue: q(rng) },
        25 => C::Guard { units: ids(rng), target: gen_u32(rng), queue: q(rng) },
        26 => C::SetBuildPaused { units: ids(rng), paused: q(rng) },
        27 => C::MoveWaypoint { units: ids(rng), index: gen_u32(rng), x: gen_i64(rng), y: gen_i64(rng) },
        28 => C::Ferry {
            transports: ids(rng),
            from: (gen_i64(rng), gen_i64(rng)),
            to: (gen_i64(rng), gen_i64(rng)),
            queue: q(rng),
        },
        29 => C::Ping { kind: rng.next() as u8, x: gen_i64(rng), y: gen_i64(rng) },
        _ => C::GiveUnits { units: ids(rng), to: rng.next() as u8 },
    }
}

// ---------------------------------------------------------------------------
// Registry & CLI
// ---------------------------------------------------------------------------

/// Every registered decoder.
pub fn all_targets() -> Vec<Target> {
    let mut v = Vec::new();
    v.extend(crate::net::fuzz_targets());
    v.extend(crate::udp_transport::fuzz_targets());
    v.extend(crate::rendezvous::fuzz_targets());
    v.extend(crate::net_lobby::fuzz_targets());
    v.extend(file_targets());
    v.extend(crate::fuzz_sim::targets());
    v
}

/// Replays, saves, map / mod bundles, desync dumps and the other files that arrive over the
/// network or from disk.
fn file_targets() -> Vec<Target> {
    crate::fuzz_files::targets()
}

/// `farust fuzz-net [--decoder NAME|all] [--cases N] [--seed S] [--threads T] [--list]`.
pub fn cmd_fuzz_net(args: &[String]) -> Result<(), String> {
    let targets = all_targets();
    if args.iter().any(|a| a == "--list") {
        for t in &targets {
            println!("{:<22} {} seeds{}", t.name, t.seeds.len(), if t.generate.is_some() { ", generator" } else { "" });
        }
        return Ok(());
    }
    let which = crate::flag_str(args, "--decoder").unwrap_or("all");
    let cases = crate::flag_str(args, "--cases")
        .map(|v| parse_count(v).ok_or_else(|| format!("invalid --cases '{v}'")))
        .transpose()?
        .unwrap_or(100_000);
    let seed = crate::flag_str(args, "--seed").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0x95F0_22ED);
    let threads = crate::flag_usize(args, "--threads")
        .unwrap_or_else(|| std::thread::available_parallelism().map(|n| (n.get() / 2).max(1)).unwrap_or(4));
    let selected: Vec<&Target> = targets
        .iter()
        .filter(|t| which == "all" || which.split(',').any(|w| t.name == w || t.name.starts_with(&format!("{w}."))))
        .collect();
    if selected.is_empty() {
        let names: Vec<&str> = targets.iter().map(|t| t.name).collect();
        return Err(format!("unknown decoder '{which}' (known: {})", names.join(", ")));
    }
    println!("fuzz-net: {} decoder(s), {cases} cases each, seed {seed}, {threads} threads", selected.len());
    let t0 = Instant::now();
    let mut reports = Vec::new();
    for t in selected {
        let r = run_target(t, cases, seed, threads);
        println!(
            "  {:<22} {:>12} cases {:>8.1}s  accepted {:>10}  failures {}",
            r.name,
            r.cases,
            r.secs,
            r.accepted,
            r.failures()
        );
        reports.push(r);
    }
    print!("{}", format_report(&reports));
    let failures: u64 = reports.iter().map(TargetReport::failures).sum();
    let total: u64 = reports.iter().map(|r| r.cases).sum();
    println!("fuzz-net: {total} cases in {:.1} s, {failures} failures", t0.elapsed().as_secs_f64());
    if failures > 0 {
        return Err(format!("{failures} fuzz failures"));
    }
    Ok(())
}

/// `10M`, `20k`, `1000000`.
fn parse_count(v: &str) -> Option<u64> {
    let v = v.trim().replace('_', "");
    let (num, mul) = match v.chars().last()? {
        'k' | 'K' => (&v[..v.len() - 1], 1_000),
        'm' | 'M' => (&v[..v.len() - 1], 1_000_000),
        'g' | 'G' => (&v[..v.len() - 1], 1_000_000_000),
        _ => (v.as_str(), 1),
    };
    num.parse::<u64>().ok().map(|n| n * mul)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_parse_with_suffixes() {
        assert_eq!(parse_count("10M"), Some(10_000_000));
        assert_eq!(parse_count("20k"), Some(20_000));
        assert_eq!(parse_count("1_000"), Some(1000));
        assert_eq!(parse_count("x"), None);
    }

    fn panicky(d: &[u8]) -> Outcome {
        if d.len() > 3 && d[0] == 7 {
            panic!("boom at byte {}", d[1]);
        }
        if d.len() > 2 && d[0] == 9 {
            let n = u32::from_le_bytes([d[1], d[2], 0, 0]) as usize;
            let v: Vec<u8> = Vec::with_capacity(n * 1024);
            std::hint::black_box(v);
        }
        Outcome::Rejected
    }

    /// The harness catches panics and allocations, minimizes them and keeps one finding per
    /// class; a round trip that does not reach a fixed point is reported.
    #[test]
    fn harness_finds_minimizes_and_classifies() {
        let t = Target::new("selftest", vec![vec![1, 2, 3, 4, 5, 6], vec![7, 0, 0, 0, 9, 9, 9]], panicky);
        let r = run_target(&t, 2000, 1, 2);
        assert!(r.panics > 0 && r.allocs > 0, "{r:?}");
        let p = r.findings.iter().find(|f| matches!(f.failure, Failure::Panic(_))).unwrap();
        assert_eq!(p.input.len(), 4, "minimized to the shortest panicking input: {:?}", p.input);
        assert_eq!(p.input[0], 7);
        assert!(r.findings.iter().any(|f| matches!(f.failure, Failure::Alloc(_))));
        fn unstable(d: &[u8]) -> Outcome {
            let mut e = d.to_vec();
            e.push(0);
            Outcome::Encoded(e)
        }
        let t = Target::new("unstable", vec![vec![1]], unstable);
        let r = run_target(&t, 10, 1, 1);
        assert!(r.roundtrips > 0);
    }

    /// CI-sized run of every registered decoder: no panic, no outsized allocation, every
    /// round trip stable, and every seed accepted. (`farust fuzz-net --cases 10M` is the
    /// full run.)
    #[test]
    fn every_decoder_survives_a_ci_sized_fuzz_run() {
        let targets = all_targets();
        let names: Vec<&str> = targets.iter().map(|t| t.name).collect();
        for want in [
            "net.handshake",
            "net.turn",
            "net.bundle",
            "udp.channel",
            "rv.msg",
            "lobby.msg",
            "file.replay",
            "file.save",
        ] {
            assert!(names.contains(&want), "{want} not registered: {names:?}");
        }
        let threads = std::thread::available_parallelism().map(|n| (n.get() / 4).max(1)).unwrap_or(2);
        let mut reports = Vec::new();
        for t in &targets {
            assert!(!t.seeds.is_empty(), "{} has no seeds", t.name);
            // Live server sessions cost a TCP connection each.
            let cases = if t.name == "rv.server" { 2_000 } else { 20_000 };
            reports.push(run_target(t, cases, 0x95, threads));
        }
        let text = format_report(&reports);
        for r in &reports {
            assert_eq!(r.failures(), 0, "{}:\n{text}", r.name);
            // Settings parsing is total (bad lines become warnings); every decoder rejects.
            assert!(r.rejected > 0 || r.name == "text.settings", "{} never rejected an input:\n{text}", r.name);
        }
    }
}
