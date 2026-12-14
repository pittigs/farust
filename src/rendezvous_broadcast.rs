//! Phase 73: delayed broadcast relay on the rendezvous server; Phase 107: live-broadcast
//! list, upload handoff after a host migration, and the minimum-delay policy.
//!
//! The peer holding a match's turn stream (the host, or since Phase 107 any player) opens one
//! upload stream (`BcastOpen` → `BcastOpened { code }`) and sends every confirmed turn bundle
//! once (`BcastBundle`). The server keeps the bundles in arrival order with their arrival time
//! and feeds any number of watchers (`BcastWatch { code }`) from that one buffer: a bundle is
//! released to watchers `delay` after it reached the server. A watcher first gets the
//! lockstep handshake plus every bundle already past the delay (the catch-up burst), then the
//! delayed live edge, then `BcastEnd`. The server never decodes the lockstep payloads; each
//! bundle frame is stored once and written verbatim to every watcher, so fan-out costs the
//! broadcaster (and the players) nothing beyond its single upload.
//!
//! The broadcast code is separate from the match's invite code: an invite code lets anyone
//! take over a dropped seat, a broadcast code only ever watches.
//!
//! **Phase 107** (ids `70..=77`, each `id, version u16, body blob`; a version the server does
//! not speak gets `BcRefused { server_version, reason }`, whose encoding is frozen; a pre-107
//! server answers `unknown rendezvous message`):
//! - `BcOpen` opens a broadcast with flags: *listed* (shown by `BcListQuery` → `BcList`) and
//!   *handoff* (a lost upload does not end the broadcast; it waits [`HANDOFF_WINDOW`] for a new
//!   uploader). The Phase 73 open (23) still works: unlisted, no handoff.
//! - **Handoff**: `BcHandoff { tail }` carries `(turn, hash)` of the resumer's newest bundles.
//!   The server resumes the orphaned broadcast whose newest stored bundle is in that tail
//!   (`BcResumed { code, next_turn }`); the stream then continues as an upload from
//!   `next_turn`. The newest bundle of a handoff broadcast is never released to watchers until
//!   the next bundle (or the clean end) arrives, so only a match participant can know its hash:
//!   proof of possession, no secret travels in the lockstep stream.
//! - **Minimum delay**: the server applies `max(requested, server minimum, match policy)`. A
//!   match policy (`BcPolicy { min_delay, handshake }`, first registration wins) is set by the
//!   lobby host before the handshake leaves it, keyed by a fingerprint of the match (map, seed,
//!   setups) — so it also binds broadcasts any other peer of that match opens later.

use super::*;
use std::sync::Condvar;

/// Longest delay a broadcaster may ask for (the server clamps larger requests).
pub const MAX_BROADCAST_DELAY: Duration = Duration::from_secs(15 * 60);
/// Open broadcasts per server.
const MAX_BROADCASTS: usize = 64;
/// Concurrent watchers per broadcast.
const MAX_WATCHERS: usize = 512;
/// Bundles per broadcast (~10 h of 3-tick turns).
const MAX_BUNDLES: usize = 120_000;
/// Phase 274 fallbacks; the server overrides both from `ServerLimits`.
const MAX_BUFFER_BYTES: usize = 32 * 1024 * 1024;
const MAX_GLOBAL_BUFFER_BYTES: usize = 192 * 1024 * 1024;
/// How long an ended broadcast stays watchable after its last bundle was released.
const RETENTION: Duration = Duration::from_secs(5 * 60);
/// Idle keepalive interval on both the upload and the watch streams.
const KEEPALIVE: Duration = Duration::from_secs(5);
/// An upload or watch stream silent this long (no bundle, no keepalive) is dead.
const SILENCE_LIMIT: Duration = Duration::from_secs(45);
/// Frames written to a watcher per lock round (catch-up bursts are batched into one write).
const WRITE_BATCH: usize = 256;

pub(super) const MSG_BC_OPEN: u8 = 70;
const MSG_BC_REFUSED: u8 = 71;
const MSG_BC_LIST_QUERY: u8 = 72;
const MSG_BC_LIST: u8 = 73;
const MSG_BC_HANDOFF: u8 = 74;
const MSG_BC_RESUMED: u8 = 75;
const MSG_BC_POLICY: u8 = 76;
pub(super) const MSG_BC_POLICY_SET: u8 = 77;

/// Version of the Phase 107 broadcast messages (bumped on any change to a body of 70–77;
/// the `id, version, body` framing and 71's body never change).
pub const BCAST_VERSION: u16 = 1;
/// How long an orphaned handoff broadcast waits for a new uploader (a host migration takes up
/// to `NET_TIMEOUT` to notice the loss plus `NET_TIMEOUT + wait` to gather the survivors).
pub const HANDOFF_WINDOW: Duration = Duration::from_secs(240);
/// Most `(turn, hash)` pairs a handoff may carry.
pub const MAX_HANDOFF_TAIL: usize = 4096;
/// Most entries a list reply carries.
const MAX_LIST: usize = 200;
/// Match policies kept (oldest dropped) and how long one lives.
const MAX_POLICIES: usize = 4096;
const POLICY_TTL: Duration = Duration::from_secs(24 * 3600);
/// Start of the refusal a handoff gets while the broadcast still has a live uploader.
pub const HANDOFF_BUSY: &str = "busy:";
/// Start of the refusal a handoff gets when no orphaned broadcast holds its tail.
pub const HANDOFF_NONE: &str = "no broadcast to resume";

/// Open flag: shown in the live-broadcast list.
pub const BCAST_LISTED: u8 = 1;
/// Open flag: a lost upload waits for a handoff instead of ending the broadcast.
pub const BCAST_HANDOFF: u8 = 2;

/// FNV-1a over an encoded turn bundle (the handoff proof; same on server and client).
pub fn bundle_hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Fingerprint of a match from its (normalized) broadcast handshake: map, seed and setups, so
/// any peer's broadcast of the match maps to the same policy. Undecodable handshakes (another
/// lockstep version) fall back to the raw bytes.
pub fn match_fingerprint(handshake: &[u8]) -> u64 {
    match crate::net::decode_handshake(handshake) {
        Ok(h) => {
            let mut key = Vec::with_capacity(64);
            write_str(&mut key, &h.map_id);
            key.extend_from_slice(&h.seed.to_le_bytes());
            key.extend_from_slice(&h.map_hash.to_le_bytes());
            key.push(h.player_count as u8);
            for s in &h.setups {
                write_str(&mut key, &s.name);
                key.extend_from_slice(&(s.faction as u32).to_le_bytes());
                key.extend_from_slice(&s.start.0.to_le_bytes());
                key.extend_from_slice(&s.start.1.to_le_bytes());
                key.push(s.team);
            }
            bundle_hash(&key)
        }
        Err(_) => bundle_hash(handshake) ^ 0x5bd1_e995,
    }
}

/// Phase 107 messages (`id, version, body`); the bodies are typed below.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BcMsg {
    pub id: u8,
    pub version: u16,
    pub body: Vec<u8>,
}

pub(super) fn encode(out: &mut Vec<u8>, m: &BcMsg) {
    out.push(m.id);
    write_u16(out, m.version);
    write_blob(out, &m.body);
}

pub(super) fn decode(id: u8, data: &[u8], pos: &mut usize) -> Result<BcMsg, String> {
    Ok(BcMsg { id, version: read_u16(data, pos)?, body: read_blob(data, pos, "broadcast message body")? })
}

fn bc(id: u8, body: Vec<u8>) -> RvMsg {
    RvMsg::Bc(BcMsg { id, version: BCAST_VERSION, body })
}

fn finish_body(data: &[u8], pos: usize, what: &str) -> Result<(), String> {
    if pos == data.len() { Ok(()) } else { Err(format!("trailing bytes in {what}")) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenBody {
    delay_ms: u32,
    label: String,
    handshake: Vec<u8>,
    flags: u8,
}

impl OpenBody {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.delay_ms.to_le_bytes());
        write_str(&mut out, &self.label);
        write_blob(&mut out, &self.handshake);
        out.push(self.flags);
        out
    }
    fn decode(d: &[u8]) -> Result<Self, String> {
        let mut p = 0;
        let b = Self {
            delay_ms: read_u32(d, &mut p)?,
            label: read_str(d, &mut p)?,
            handshake: read_blob(d, &mut p, "broadcast handshake")?,
            flags: read_u8(d, &mut p)?,
        };
        finish_body(d, p, "broadcast open")?;
        Ok(b)
    }
}

/// State of a listed broadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BroadcastState {
    /// An uploader is attached.
    Live,
    /// The upload was lost; waiting for a new uploader (host migration).
    Handoff,
    /// Ended; still watchable for the retention time.
    Ended,
}

impl BroadcastState {
    fn byte(self) -> u8 {
        match self {
            Self::Live => 0,
            Self::Handoff => 1,
            Self::Ended => 2,
        }
    }
    fn from_byte(b: u8) -> Result<Self, String> {
        Ok(match b {
            0 => Self::Live,
            1 => Self::Handoff,
            2 => Self::Ended,
            o => return Err(format!("unknown broadcast state {o}")),
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Live => "LIVE",
            Self::Handoff => "HANDOFF",
            Self::Ended => "ENDED",
        }
    }
}

/// One row of the live-broadcast list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BroadcastListing {
    pub code: String,
    pub label: String,
    pub delay_ms: u32,
    /// Bundles on the server.
    pub uploaded: u64,
    /// Bundles past the delay (what a watcher joining now catches up to).
    pub released: u64,
    pub watchers: u32,
    pub age_secs: u32,
    pub state: BroadcastState,
    /// Uploads handed to a new peer so far.
    pub handoffs: u32,
}

fn write_listing(out: &mut Vec<u8>, l: &BroadcastListing) {
    write_str(out, &l.code);
    write_str(out, &l.label);
    out.extend_from_slice(&l.delay_ms.to_le_bytes());
    out.extend_from_slice(&l.uploaded.to_le_bytes());
    out.extend_from_slice(&l.released.to_le_bytes());
    out.extend_from_slice(&l.watchers.to_le_bytes());
    out.extend_from_slice(&l.age_secs.to_le_bytes());
    out.push(l.state.byte());
    out.extend_from_slice(&l.handoffs.to_le_bytes());
}

fn read_listing(d: &[u8], p: &mut usize) -> Result<BroadcastListing, String> {
    Ok(BroadcastListing {
        code: read_str(d, p)?,
        label: read_str(d, p)?,
        delay_ms: read_u32(d, p)?,
        uploaded: read_u64(d, p)?,
        released: read_u64(d, p)?,
        watchers: read_u32(d, p)?,
        age_secs: read_u32(d, p)?,
        state: BroadcastState::from_byte(read_u8(d, p)?)?,
        handoffs: read_u32(d, p)?,
    })
}

fn encode_list(v: &[BroadcastListing]) -> Vec<u8> {
    let mut out = Vec::new();
    write_u16(&mut out, v.len().min(MAX_LIST) as u16);
    for l in v.iter().take(MAX_LIST) {
        write_listing(&mut out, l);
    }
    out
}

fn decode_list(d: &[u8]) -> Result<Vec<BroadcastListing>, String> {
    let mut p = 0;
    let n = read_u16(d, &mut p)? as usize;
    if n > MAX_LIST {
        return Err(format!("broadcast list of {n} entries (max {MAX_LIST})"));
    }
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(read_listing(d, &mut p)?);
    }
    finish_body(d, p, "broadcast list")?;
    Ok(v)
}

fn encode_tail(tail: &[(u64, u64)]) -> Vec<u8> {
    let n = tail.len().min(MAX_HANDOFF_TAIL);
    let mut out = Vec::with_capacity(4 + n * 16);
    out.extend_from_slice(&(n as u32).to_le_bytes());
    for (t, h) in &tail[tail.len() - n..] {
        out.extend_from_slice(&t.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
    }
    out
}

fn decode_tail(d: &[u8]) -> Result<Vec<(u64, u64)>, String> {
    let mut p = 0;
    let n = read_u32(d, &mut p)? as usize;
    if n > MAX_HANDOFF_TAIL {
        return Err(format!("handoff tail of {n} bundles (max {MAX_HANDOFF_TAIL})"));
    }
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push((read_u64(d, &mut p)?, read_u64(d, &mut p)?));
    }
    finish_body(d, p, "broadcast handoff")?;
    Ok(v)
}

fn encode_resumed(code: &str, delay_ms: u32, next_turn: u64) -> Vec<u8> {
    let mut out = Vec::new();
    write_str(&mut out, code);
    out.extend_from_slice(&delay_ms.to_le_bytes());
    out.extend_from_slice(&next_turn.to_le_bytes());
    out
}

fn decode_resumed(d: &[u8]) -> Result<(String, u32, u64), String> {
    let mut p = 0;
    let r = (read_str(d, &mut p)?, read_u32(d, &mut p)?, read_u64(d, &mut p)?);
    finish_body(d, p, "broadcast resumed")?;
    Ok(r)
}

fn encode_policy(min_delay_ms: u32, handshake: &[u8]) -> Vec<u8> {
    let mut out = min_delay_ms.to_le_bytes().to_vec();
    write_blob(&mut out, handshake);
    out
}

fn decode_policy(d: &[u8]) -> Result<(u32, Vec<u8>), String> {
    let mut p = 0;
    let r = (read_u32(d, &mut p)?, read_blob(d, &mut p, "broadcast policy handshake")?);
    finish_body(d, p, "broadcast policy")?;
    Ok(r)
}

fn decode_u32_body(d: &[u8], what: &str) -> Result<u32, String> {
    let mut p = 0;
    let v = read_u32(d, &mut p)?;
    finish_body(d, p, what)?;
    Ok(v)
}

fn refused_reason(d: &[u8]) -> String {
    let mut p = 0;
    read_str(d, &mut p).unwrap_or_else(|e| format!("refused ({e})"))
}

/// Phase 95/107 fuzz corpus: one sample per id `70..=77`.
pub(super) fn fuzz_samples() -> Vec<BcMsg> {
    let listing = BroadcastListing {
        code: "ABCD-EFGH".into(),
        label: "SCMP_001 (2 players)".into(),
        delay_ms: 120_000,
        uploaded: 900,
        released: 500,
        watchers: 3,
        age_secs: 77,
        state: BroadcastState::Handoff,
        handoffs: 1,
    };
    let open = OpenBody { delay_ms: 5000, label: "LOOP".into(), handshake: vec![1, 2], flags: 3 };
    let mut refused = Vec::new();
    write_str(&mut refused, "nope");
    let m = |id, body| BcMsg { id, version: BCAST_VERSION, body };
    vec![
        m(MSG_BC_OPEN, open.encode()),
        m(MSG_BC_REFUSED, refused),
        m(MSG_BC_LIST_QUERY, 50u32.to_le_bytes().to_vec()),
        m(MSG_BC_LIST, encode_list(&[listing])),
        m(MSG_BC_HANDOFF, encode_tail(&[(8, 0xabc), (9, 0xdef)])),
        m(MSG_BC_RESUMED, encode_resumed("ABCD-EFGH", 1000, 10)),
        m(MSG_BC_POLICY, encode_policy(60_000, &[4, 5, 6])),
        m(MSG_BC_POLICY_SET, 60_000u32.to_le_bytes().to_vec()),
    ]
}

// ---------------------------------------------------------------------------
// Server state
// ---------------------------------------------------------------------------

struct Feed {
    /// `(arrival, encoded BcastBundle message)` in turn order.
    frames: Vec<(Instant, Arc<Vec<u8>>)>,
    bytes: usize,
    /// Arrival of the end (or the upload loss) and the turn count.
    ended: Option<(Instant, u64)>,
    watchers: usize,
    /// Phase 107: [`bundle_hash`] of the newest stored bundle.
    last_hash: u64,
    /// Phase 107: an upload stream is attached.
    uploading: bool,
    /// Phase 107: the upload was lost at this time (handoff broadcasts only).
    orphaned: Option<Instant>,
    handoffs: u32,
}

struct Broadcast {
    code: String,
    delay: Duration,
    label: String,
    handshake: Vec<u8>,
    feed: Mutex<Feed>,
    cond: Condvar,
    opened: Instant,
    listed: bool,
    handoff: bool,
    handoff_window: Duration,
    /// Phase 274: the shared global buffer budget and this broadcast's caps.
    global_bytes: Arc<AtomicU64>,
    global_cap: usize,
    per_cap: usize,
}

impl Drop for Broadcast {
    fn drop(&mut self) {
        if let Ok(f) = self.feed.lock() {
            self.global_bytes.fetch_sub(f.bytes as u64, Ordering::Relaxed);
        }
    }
}

impl Broadcast {
    /// Turns an orphan whose handoff window passed into an ended broadcast.
    fn settle(&self, f: &mut Feed, now: Instant) {
        if let Some(at) = f.orphaned
            && now >= at + self.handoff_window
        {
            f.orphaned = None;
            if f.ended.is_none() {
                f.ended = Some((at, f.frames.len() as u64));
            }
        }
    }

    /// Bundles a watcher may receive at all (the newest bundle of a handoff broadcast is held
    /// back until the next one or the end arrives: the handoff proof).
    fn release_limit(&self, f: &Feed) -> usize {
        let n = f.frames.len();
        if self.handoff && f.ended.is_none() { n.saturating_sub(1) } else { n }
    }

    fn released(&self, f: &Feed, now: Instant) -> usize {
        f.frames[..self.release_limit(f)].iter().take_while(|(at, _)| *at + self.delay <= now).count()
    }

    fn expired(&self, now: Instant) -> bool {
        self.feed.lock().map_or(true, |mut f| {
            self.settle(&mut f, now);
            f.ended.is_some_and(|(at, _)| now >= at + self.delay + RETENTION)
        })
    }

    fn state(&self, f: &Feed) -> BroadcastState {
        if f.ended.is_some() {
            BroadcastState::Ended
        } else if f.uploading {
            BroadcastState::Live
        } else {
            BroadcastState::Handoff
        }
    }

    fn finish(&self, turns: u64) {
        if let Ok(mut f) = self.feed.lock() {
            f.uploading = false;
            f.orphaned = None;
            if f.ended.is_none() {
                f.ended = Some((Instant::now(), turns));
            }
        }
        self.cond.notify_all();
    }

    /// The upload stream died without an end: a handoff broadcast with bundles waits for a
    /// new uploader, any other one ends after the bundles that arrived.
    fn lose_upload(&self, turns: u64) {
        if let Ok(mut f) = self.feed.lock() {
            f.uploading = false;
            if self.handoff && turns > 0 && f.ended.is_none() {
                f.orphaned = Some(Instant::now());
                drop(f);
                self.cond.notify_all();
                return;
            }
        }
        self.finish(turns);
    }
}

/// Server-wide broadcast policy (`farust rendezvous --min-broadcast-delay`).
#[derive(Debug, Clone, Copy)]
pub struct BroadcastConfig {
    /// Every broadcast is delayed at least this much.
    pub min_delay: Duration,
    /// How long an orphaned handoff broadcast waits for a new uploader.
    pub handoff_window: Duration,
}

impl Default for BroadcastConfig {
    fn default() -> Self {
        Self { min_delay: Duration::ZERO, handoff_window: HANDOFF_WINDOW }
    }
}

#[derive(Default)]
pub(super) struct Broadcasts {
    map: Mutex<HashMap<String, Arc<Broadcast>>>,
    /// Match fingerprint → (minimum delay, set at).
    policies: Mutex<HashMap<u64, (Duration, Instant)>>,
    cfg: Mutex<BroadcastConfig>,
    /// Phase 274: bytes buffered by all broadcasts together, and the caps.
    global_bytes: Arc<AtomicU64>,
    caps: Mutex<(usize, usize)>,
}

impl Broadcasts {
    /// Phase 274: sets the global and per-broadcast buffer caps (bytes).
    pub(super) fn set_limits(&self, global_cap: usize, per_cap: usize) {
        if let Ok(mut c) = self.caps.lock() {
            *c = (global_cap.max(1), per_cap.max(1));
        }
    }

    pub(super) fn buffered_bytes(&self) -> u64 {
        self.global_bytes.load(Ordering::Relaxed)
    }

    fn caps(&self) -> (usize, usize) {
        match self.caps.lock() {
            Ok(c) if c.0 > 0 && c.1 > 0 => *c,
            _ => (MAX_GLOBAL_BUFFER_BYTES, MAX_BUFFER_BYTES),
        }
    }

    pub(super) fn configure(&self, cfg: BroadcastConfig) {
        if let Ok(mut c) = self.cfg.lock() {
            *c = cfg;
        }
    }

    /// Phase 113: broadcasts held by the relay (metrics; a count only).
    pub(super) fn count(&self) -> usize {
        self.map.lock().map(|m| m.len()).unwrap_or(0)
    }

    fn config(&self) -> BroadcastConfig {
        self.cfg.lock().map(|c| *c).unwrap_or_default()
    }

    /// Minimum delay for the match of `handshake` (server minimum and match policy).
    fn min_delay(&self, handshake: &[u8]) -> Duration {
        let fp = match_fingerprint(handshake);
        let policy = self.policies.lock().ok().and_then(|p| p.get(&fp).map(|(d, _)| *d)).unwrap_or_default();
        self.config().min_delay.max(policy).min(MAX_BROADCAST_DELAY)
    }

    /// Registers a match's minimum delay (first registration wins); returns the minimum now
    /// in force for that match.
    fn set_policy(&self, handshake: &[u8], min_delay: Duration) -> Duration {
        let fp = match_fingerprint(handshake);
        let now = Instant::now();
        if let Ok(mut p) = self.policies.lock() {
            p.retain(|_, (_, at)| now.duration_since(*at) < POLICY_TTL);
            if p.len() >= MAX_POLICIES
                && !p.contains_key(&fp)
                && let Some(oldest) = p.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| *k)
            {
                p.remove(&oldest);
            }
            p.entry(fp).or_insert((min_delay.min(MAX_BROADCAST_DELAY), now));
        }
        self.min_delay(handshake)
    }

    fn open(&self, delay: Duration, label: String, handshake: Vec<u8>, flags: u8) -> Result<Arc<Broadcast>, String> {
        let delay = delay.max(self.min_delay(&handshake)).min(MAX_BROADCAST_DELAY);
        let handoff_window = self.config().handoff_window;
        let mut map = self.map.lock().map_err(|_| "broadcast table poisoned".to_string())?;
        let now = Instant::now();
        map.retain(|_, b| !b.expired(now));
        if map.len() >= MAX_BROADCASTS {
            return Err(format!("rendezvous already relays {MAX_BROADCASTS} broadcasts"));
        }
        let code = loop {
            let c = generate_code();
            if !map.contains_key(&c) {
                break c;
            }
        };
        let feed = Feed {
            frames: Vec::new(),
            bytes: 0,
            ended: None,
            watchers: 0,
            last_hash: 0,
            uploading: true,
            orphaned: None,
            handoffs: 0,
        };
        let (global_cap, per_cap) = self.caps();
        let b = Arc::new(Broadcast {
            code: code.clone(),
            delay,
            label,
            handshake,
            feed: Mutex::new(feed),
            cond: Condvar::new(),
            opened: now,
            listed: flags & BCAST_LISTED != 0,
            handoff: flags & BCAST_HANDOFF != 0,
            handoff_window,
            global_bytes: self.global_bytes.clone(),
            global_cap,
            per_cap,
        });
        map.insert(code, b.clone());
        Ok(b)
    }

    fn find(&self, code: &str) -> Option<Arc<Broadcast>> {
        let mut map = self.map.lock().ok()?;
        let now = Instant::now();
        map.retain(|_, b| !b.expired(now));
        map.get(code).cloned()
    }

    fn all(&self) -> Vec<Arc<Broadcast>> {
        let Ok(mut map) = self.map.lock() else { return Vec::new() };
        let now = Instant::now();
        map.retain(|_, b| !b.expired(now));
        map.values().cloned().collect()
    }

    /// The live-broadcast list: listed broadcasts, live / handoff first, newest first.
    fn list(&self, limit: usize) -> Vec<BroadcastListing> {
        let now = Instant::now();
        let mut rows: Vec<(Instant, BroadcastListing)> = self
            .all()
            .into_iter()
            .filter(|b| b.listed)
            .filter_map(|b| {
                let mut f = b.feed.lock().ok()?;
                b.settle(&mut f, now);
                let row = BroadcastListing {
                    code: b.code.clone(),
                    label: b.label.clone(),
                    delay_ms: b.delay.as_millis() as u32,
                    uploaded: f.frames.len() as u64,
                    released: b.released(&f, now) as u64,
                    watchers: f.watchers as u32,
                    age_secs: now.duration_since(b.opened).as_secs().min(u64::from(u32::MAX)) as u32,
                    state: b.state(&f),
                    handoffs: f.handoffs,
                };
                Some((b.opened, row))
            })
            .collect();
        rows.sort_by(|(at_a, a), (at_b, b)| {
            (a.state == BroadcastState::Ended).cmp(&(b.state == BroadcastState::Ended)).then(at_b.cmp(at_a))
        });
        rows.into_iter().map(|(_, r)| r).take(limit.clamp(1, MAX_LIST)).collect()
    }

    /// Finds the orphaned handoff broadcast whose newest stored bundle is in `tail` and
    /// attaches the caller as its uploader. `Err(true)` = such a broadcast still has a live
    /// uploader (retry), `Err(false)` = none.
    fn take_over(&self, tail: &[(u64, u64)]) -> Result<(Arc<Broadcast>, u64), bool> {
        let now = Instant::now();
        let mut busy = false;
        for b in self.all().into_iter().filter(|b| b.handoff) {
            let Ok(mut f) = b.feed.lock() else { continue };
            b.settle(&mut f, now);
            let n = f.frames.len() as u64;
            if f.ended.is_some() || n == 0 || !tail.contains(&(n - 1, f.last_hash)) {
                continue;
            }
            if f.uploading {
                busy = true;
                continue;
            }
            f.orphaned = None;
            f.uploading = true;
            f.handoffs += 1;
            drop(f);
            return Ok((b, n));
        }
        Err(busy)
    }
}

/// How an upload stream ended.
enum UploadEnd {
    /// `BcastEnd` from the uploader.
    Clean,
    /// Lost (closed, silent, refused frame) after `turns` bundles.
    Lost,
}

/// Stores every bundle of an upload stream from turn `start` until the uploader ends or the
/// stream dies.
fn pump_upload(stream: &mut TcpStream, b: &Broadcast, start: u64) -> (UploadEnd, u64) {
    let _ = stream.set_read_timeout(Some(SILENCE_LIMIT));
    let mut turns = start;
    while let Ok(raw) = rv_read_frame_checked(stream) {
        match decode_msg(&raw) {
            Ok(RvMsg::BcastBundle { turn, data }) if turn == turns => {
                let Ok(mut f) = b.feed.lock() else { break };
                // Phase 274: per-broadcast cap, then the shared global budget.
                if f.frames.len() >= MAX_BUNDLES || f.bytes + raw.len() > b.per_cap {
                    eprintln!("rendezvous: broadcast {} hit its buffer limit at turn {turn}", b.code);
                    break;
                }
                if b.global_bytes.fetch_add(raw.len() as u64, Ordering::Relaxed) + raw.len() as u64
                    > b.global_cap as u64
                {
                    b.global_bytes.fetch_sub(raw.len() as u64, Ordering::Relaxed);
                    eprintln!("rendezvous: broadcast {} hit the global buffer budget at turn {turn}", b.code);
                    break;
                }
                f.bytes += raw.len();
                f.last_hash = bundle_hash(&data);
                f.frames.push((Instant::now(), Arc::new(raw)));
                drop(f);
                turns += 1;
                b.cond.notify_all();
            }
            Ok(RvMsg::Ping) => {}
            Ok(RvMsg::BcastEnd { .. }) => return (UploadEnd::Clean, turns),
            Ok(RvMsg::BcastBundle { turn, .. }) => {
                eprintln!("rendezvous: broadcast {} sent turn {turn} after {turns} turns; closing", b.code);
                break;
            }
            Ok(_) | Err(_) => {
                eprintln!("rendezvous: broadcast {} sent an unexpected message after {turns} turns; closing", b.code);
                break;
            }
        }
    }
    (UploadEnd::Lost, turns)
}

fn run_upload(mut stream: TcpStream, b: &Broadcast, start: u64) {
    match pump_upload(&mut stream, b, start) {
        (UploadEnd::Clean, turns) => b.finish(turns),
        (UploadEnd::Lost, turns) => b.lose_upload(turns),
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// Server side of a Phase 73 upload stream (unlisted, no handoff).
pub(super) fn serve_upload(stream: TcpStream, table: &Broadcasts, delay_ms: u32, label: String, handshake: Vec<u8>) {
    open_and_upload(stream, table, delay_ms, label, handshake, 0);
}

fn open_and_upload(
    mut stream: TcpStream,
    table: &Broadcasts,
    delay_ms: u32,
    label: String,
    handshake: Vec<u8>,
    flags: u8,
) {
    let b = match table.open(Duration::from_millis(delay_ms as u64), label, handshake, flags) {
        Ok(b) => b,
        Err(e) => {
            let _ = send_msg(&mut stream, &RvMsg::Error(e));
            return;
        }
    };
    let opened = RvMsg::BcastOpened { code: b.code.clone(), delay_ms: b.delay.as_millis() as u32 };
    if send_msg(&mut stream, &opened).is_err() {
        b.finish(0);
        return;
    }
    run_upload(stream, &b, 0);
}

fn refuse(stream: &mut TcpStream, reason: &str) {
    let mut body = Vec::new();
    write_str(&mut body, reason);
    let _ = send_msg(stream, &bc(MSG_BC_REFUSED, body));
}

/// Server side of the Phase 107 messages.
pub(super) fn serve(mut stream: TcpStream, table: &Broadcasts, m: BcMsg) {
    if m.version != BCAST_VERSION {
        let side = if m.version > BCAST_VERSION { "this rendezvous is older" } else { "your farust is older" };
        return refuse(
            &mut stream,
            &format!("broadcast protocol mismatch: client v{}, rendezvous v{BCAST_VERSION} ({side})", m.version),
        );
    }
    match m.id {
        MSG_BC_OPEN => match OpenBody::decode(&m.body) {
            Ok(o) => open_and_upload(stream, table, o.delay_ms, o.label, o.handshake, o.flags),
            Err(e) => refuse(&mut stream, &format!("bad broadcast open: {e}")),
        },
        MSG_BC_LIST_QUERY => match decode_u32_body(&m.body, "broadcast list query") {
            Ok(limit) => {
                let _ = send_msg(&mut stream, &bc(MSG_BC_LIST, encode_list(&table.list(limit as usize))));
            }
            Err(e) => refuse(&mut stream, &format!("bad broadcast list query: {e}")),
        },
        MSG_BC_HANDOFF => {
            let tail = match decode_tail(&m.body) {
                Ok(t) => t,
                Err(e) => return refuse(&mut stream, &format!("bad broadcast handoff: {e}")),
            };
            match table.take_over(&tail) {
                Ok((b, next)) => {
                    let body = encode_resumed(&b.code, b.delay.as_millis() as u32, next);
                    if send_msg(&mut stream, &bc(MSG_BC_RESUMED, body)).is_err() {
                        b.lose_upload(next);
                        return;
                    }
                    eprintln!("rendezvous: broadcast {} handed to a new uploader at turn {next}", b.code);
                    b.cond.notify_all();
                    run_upload(stream, &b, next);
                }
                Err(true) => refuse(&mut stream, &format!("{HANDOFF_BUSY} the broadcast still has a live uploader")),
                Err(false) => refuse(&mut stream, HANDOFF_NONE),
            }
        }
        MSG_BC_POLICY => match decode_policy(&m.body) {
            Ok((min_ms, handshake)) => {
                let now = table.set_policy(&handshake, Duration::from_millis(min_ms as u64));
                let body = (now.as_millis() as u32).to_le_bytes().to_vec();
                let _ = send_msg(&mut stream, &bc(MSG_BC_POLICY_SET, body));
            }
            Err(e) => refuse(&mut stream, &format!("bad broadcast policy: {e}")),
        },
        other => refuse(&mut stream, &format!("unexpected initial broadcast message {other}")),
    }
}

/// Server side of a watch stream: handshake + catch-up, then the delayed live edge.
pub(super) fn serve_watch(mut stream: TcpStream, table: &Broadcasts, raw_code: &str) {
    let Some(code) = normalize_code(raw_code) else {
        let _ = send_msg(&mut stream, &RvMsg::Error("invalid broadcast code".into()));
        return;
    };
    let Some(b) = table.find(&code) else {
        let _ = send_msg(&mut stream, &RvMsg::Error(format!("unknown or expired broadcast code '{code}'")));
        return;
    };
    let (released, uploaded) = {
        let Ok(mut f) = b.feed.lock() else { return };
        if f.watchers >= MAX_WATCHERS {
            drop(f);
            let _ = send_msg(&mut stream, &RvMsg::Error(format!("broadcast '{code}' is full")));
            return;
        }
        f.watchers += 1;
        let now = Instant::now();
        b.settle(&mut f, now);
        (b.released(&f, now) as u64, f.frames.len() as u64)
    };
    let info = RvMsg::BcastInfo {
        code: code.clone(),
        delay_ms: b.delay.as_millis() as u32,
        released,
        uploaded,
        label: b.label.clone(),
        handshake: b.handshake.clone(),
    };
    if send_msg(&mut stream, &info).is_ok() {
        let _ = stream.set_write_timeout(Some(SILENCE_LIMIT));
        feed_watcher(&mut stream, &b);
    }
    if let Ok(mut f) = b.feed.lock() {
        f.watchers = f.watchers.saturating_sub(1);
    }
    let _ = stream.shutdown(Shutdown::Both);
}

fn feed_watcher(stream: &mut TcpStream, b: &Broadcast) {
    let mut next = 0usize;
    let mut last_write = Instant::now();
    let mut out: Vec<u8> = Vec::new();
    loop {
        let mut end = None;
        {
            let Ok(mut f) = b.feed.lock() else { return };
            loop {
                let now = Instant::now();
                b.settle(&mut f, now);
                let limit = b.release_limit(&f);
                let ready = f.frames[next.min(limit)..limit]
                    .iter()
                    .take(WRITE_BATCH)
                    .take_while(|(at, _)| *at + b.delay <= now)
                    .count();
                if ready > 0 {
                    for (_, frame) in &f.frames[next..next + ready] {
                        out.extend_from_slice(&(frame.len() as u32).to_le_bytes());
                        out.extend_from_slice(frame);
                    }
                    next += ready;
                    break;
                }
                if let Some((at, turns)) = f.ended
                    && next == f.frames.len()
                {
                    // The end, like every bundle, reaches watchers only after the delay.
                    if at + b.delay <= now {
                        end = Some(turns);
                        break;
                    }
                }
                let due = if next < limit {
                    Some(f.frames[next].0 + b.delay)
                } else if next == f.frames.len() {
                    f.ended.map(|(at, _)| at + b.delay)
                } else {
                    None
                };
                let keepalive = last_write + KEEPALIVE;
                let mut wake = due.map_or(keepalive, |d| d.min(keepalive));
                if let Some(at) = f.orphaned {
                    wake = wake.min(at + b.handoff_window);
                }
                if now >= keepalive {
                    break;
                }
                f = match b.cond.wait_timeout(f, wake.saturating_duration_since(now)) {
                    Ok((g, _)) => g,
                    Err(_) => return,
                };
            }
        }
        if let Some(turns) = end {
            let _ = send_msg(stream, &RvMsg::BcastEnd { turns });
            return;
        }
        if out.is_empty() {
            if send_msg(stream, &RvMsg::Ping).is_err() {
                return;
            }
        } else {
            if stream.write_all(&out).and_then(|_| stream.flush()).is_err() {
                return;
            }
            out.clear();
        }
        last_write = Instant::now();
    }
}

// ---------------------------------------------------------------------------
// Clients: the broadcaster's upload stream and a watcher's feed
// ---------------------------------------------------------------------------

/// Maps a pre-107 server's answer to a Phase 107 message.
fn phase107_reply(rendezvous: &str, what: &str, r: Result<RvMsg, String>) -> Result<BcMsg, String> {
    match r {
        Ok(RvMsg::Bc(m)) if m.id == MSG_BC_REFUSED => Err(refused_reason(&m.body)),
        Ok(RvMsg::Bc(m)) => Ok(m),
        Ok(RvMsg::Error(e)) if e.starts_with("unknown rendezvous message") => Err(format!(
            "the rendezvous at {rendezvous} does not support {what} (it predates Phase 107; broadcast protocol v{BCAST_VERSION} needed)"
        )),
        Ok(RvMsg::Error(e)) => Err(e),
        Ok(other) => Err(format!("unexpected {what} reply {other:?}")),
        Err(e) => Err(format!("{what} on {rendezvous}: {e}")),
    }
}

/// Error text of a pre-107 server (the v1 open fallback keys on it).
fn is_pre107(e: &str) -> bool {
    e.contains("predates Phase 107")
}

/// Options of a Phase 107 broadcast open.
#[derive(Debug, Clone, Copy)]
pub struct BroadcastOpenOpts {
    /// Shown in the rendezvous' live-broadcast list.
    pub listed: bool,
    /// A lost upload waits for a handoff (host migration) instead of ending the broadcast.
    pub handoff: bool,
}

impl Default for BroadcastOpenOpts {
    fn default() -> Self {
        Self { listed: true, handoff: true }
    }
}

/// The broadcaster's single upload stream to the rendezvous.
pub struct BroadcastUplink {
    stream: TcpStream,
    /// Broadcast code watchers use (`farust watch CODE`).
    pub code: String,
    /// Delay the server applies (clamped to [`MAX_BROADCAST_DELAY`], raised to the minimum).
    pub delay: Duration,
    /// Phase 107: the server predates Phase 107 (opened with the Phase 73 message: unlisted,
    /// no handoff, no policy).
    pub legacy: bool,
    /// Phase 107: first turn this stream uploads (0, or the resume turn of a handoff).
    pub next_turn: u64,
}

impl BroadcastUplink {
    /// Opens an unlisted broadcast without handoff (the Phase 73 open).
    pub fn open(
        rendezvous_addr: &str,
        handshake: &[u8],
        delay: Duration,
        label: &str,
        timeout: Duration,
    ) -> Result<Self, String> {
        let label: String = label.chars().take(128).collect();
        let delay_ms = delay.min(MAX_BROADCAST_DELAY).as_millis() as u32;
        let open = RvMsg::BcastOpen { delay_ms, label, handshake: handshake.to_vec() };
        Self::open_with(rendezvous_addr, &open, timeout)
    }

    /// Phase 107: opens a broadcast with `opts`; a pre-107 server falls back to the Phase 73
    /// open (`legacy`).
    pub fn open_v2(
        rendezvous_addr: &str,
        handshake: &[u8],
        delay: Duration,
        label: &str,
        opts: BroadcastOpenOpts,
        timeout: Duration,
    ) -> Result<Self, String> {
        let label: String = label.chars().take(128).collect();
        let delay_ms = delay.min(MAX_BROADCAST_DELAY).as_millis() as u32;
        let flags = if opts.listed { BCAST_LISTED } else { 0 } | if opts.handoff { BCAST_HANDOFF } else { 0 };
        let body = OpenBody { delay_ms, label: label.clone(), handshake: handshake.to_vec(), flags };
        match Self::open_with(rendezvous_addr, &bc(MSG_BC_OPEN, body.encode()), timeout) {
            Err(e) if is_pre107(&e) => {
                let mut up = Self::open(rendezvous_addr, handshake, delay, &label, timeout)?;
                up.legacy = true;
                Ok(up)
            }
            r => r,
        }
    }

    fn open_with(rendezvous_addr: &str, open: &RvMsg, timeout: Duration) -> Result<Self, String> {
        let (mut stream, _) = connect_with_timeout(rendezvous_addr, timeout)?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(timeout.max(RELAY_HANDSHAKE_TIMEOUT)));
        let _ = stream.set_write_timeout(Some(SILENCE_LIMIT));
        send_msg(&mut stream, open)?;
        match recv_msg(&mut stream) {
            Ok(RvMsg::BcastOpened { code, delay_ms }) => {
                Ok(Self { stream, code, delay: Duration::from_millis(delay_ms as u64), legacy: false, next_turn: 0 })
            }
            Ok(RvMsg::Error(e)) if !e.starts_with("unknown rendezvous message") => {
                Err(format!("rendezvous refused the broadcast: {e}"))
            }
            r => match phase107_reply(rendezvous_addr, "broadcast lists and handoffs", r) {
                Ok(m) => Err(format!("unexpected broadcast reply id {}", m.id)),
                Err(e) if is_pre107(&e) => Err(e),
                Err(e) => Err(format!("rendezvous refused the broadcast: {e}")),
            },
        }
    }

    /// Phase 107: takes over the orphaned broadcast whose newest bundle is in `tail`
    /// (`(turn, bundle_hash)` of this peer's newest bundles, oldest first). On success the
    /// uplink continues from [`Self::next_turn`]. An error starting with [`HANDOFF_BUSY`]
    /// means the old upload is not yet known lost (retry).
    pub fn resume(rendezvous_addr: &str, tail: &[(u64, u64)], timeout: Duration) -> Result<Self, String> {
        let (mut stream, _) = connect_with_timeout(rendezvous_addr, timeout)?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(timeout.max(RELAY_HANDSHAKE_TIMEOUT)));
        let _ = stream.set_write_timeout(Some(SILENCE_LIMIT));
        send_msg(&mut stream, &bc(MSG_BC_HANDOFF, encode_tail(tail)))?;
        let m = phase107_reply(rendezvous_addr, "broadcast handoffs", recv_msg(&mut stream))?;
        if m.id != MSG_BC_RESUMED {
            return Err(format!("unexpected handoff reply id {}", m.id));
        }
        let (code, delay_ms, next_turn) = decode_resumed(&m.body)?;
        Ok(Self { stream, code, delay: Duration::from_millis(delay_ms as u64), legacy: false, next_turn })
    }

    /// Uploads turn bundle `turn` (turns must be consecutive from [`Self::next_turn`]).
    pub fn send_bundle(&mut self, turn: u64, data: &[u8]) -> Result<(), String> {
        send_msg(&mut self.stream, &RvMsg::BcastBundle { turn, data: data.to_vec() })
    }

    /// Idle keepalive (the server drops an upload silent for 45 s).
    pub fn keepalive(&mut self) -> Result<(), String> {
        send_msg(&mut self.stream, &RvMsg::Ping)
    }

    /// Ends the broadcast after `turns` bundles.
    pub fn end(mut self, turns: u64) -> Result<(), String> {
        let res = send_msg(&mut self.stream, &RvMsg::BcastEnd { turns });
        let _ = self.stream.shutdown(Shutdown::Write);
        res
    }
}

/// Phase 107: the live-broadcast list (at most `limit` rows).
pub fn list_broadcasts(rendezvous_addr: &str, limit: usize) -> Result<Vec<BroadcastListing>, String> {
    let (mut stream, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    send_msg(&mut stream, &bc(MSG_BC_LIST_QUERY, (limit.min(MAX_LIST) as u32).to_le_bytes().to_vec()))?;
    let m = phase107_reply(rendezvous_addr, "live broadcast lists", recv_msg(&mut stream))?;
    if m.id != MSG_BC_LIST {
        return Err(format!("unexpected broadcast list reply id {}", m.id));
    }
    decode_list(&m.body)
}

/// Phase 107: registers the minimum broadcast delay of the match whose (normalized) broadcast
/// handshake is `handshake`. The first registration for a match wins; returns the minimum in
/// force (server minimum included).
pub fn set_broadcast_policy(rendezvous_addr: &str, handshake: &[u8], min_delay: Duration) -> Result<Duration, String> {
    let (mut stream, _) = connect_with_timeout(rendezvous_addr, Duration::from_secs(4))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let ms = min_delay.min(MAX_BROADCAST_DELAY).as_millis() as u32;
    send_msg(&mut stream, &bc(MSG_BC_POLICY, encode_policy(ms, handshake)))?;
    let m = phase107_reply(rendezvous_addr, "broadcast delay policies", recv_msg(&mut stream))?;
    if m.id != MSG_BC_POLICY_SET {
        return Err(format!("unexpected broadcast policy reply id {}", m.id));
    }
    Ok(Duration::from_millis(decode_u32_body(&m.body, "broadcast policy reply")? as u64))
}

/// One item of a watcher's feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedItem {
    /// Encoded lockstep turn bundle of `turn`.
    Bundle { turn: u64, data: Vec<u8> },
    /// The broadcast ended after `turns` bundles.
    End { turns: u64 },
}

/// A watcher's delayed feed of one broadcast.
pub struct BroadcastFeed {
    stream: TcpStream,
    pub delay: Duration,
    /// Bundles past the delay when the watcher joined (delivered at once as the catch-up).
    pub released: u64,
    /// Bundles on the server when the watcher joined.
    pub uploaded: u64,
    pub label: String,
    /// Encoded lockstep handshake of the match.
    pub handshake: Vec<u8>,
}

impl BroadcastFeed {
    /// Starts watching broadcast `code_raw` on `rendezvous_addr`.
    pub fn watch(rendezvous_addr: &str, code_raw: &str, timeout: Duration) -> Result<Self, String> {
        let code = normalize_code(code_raw).ok_or_else(|| format!("invalid broadcast code '{code_raw}'"))?;
        let (mut stream, _) = connect_with_timeout(rendezvous_addr, timeout)?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(timeout.max(RELAY_HANDSHAKE_TIMEOUT)));
        let _ = stream.set_write_timeout(Some(timeout.max(RELAY_HANDSHAKE_TIMEOUT)));
        send_msg(&mut stream, &RvMsg::BcastWatch { code })?;
        match recv_msg(&mut stream)? {
            RvMsg::BcastInfo { delay_ms, released, uploaded, label, handshake, .. } => {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                Ok(Self { stream, delay: Duration::from_millis(delay_ms as u64), released, uploaded, label, handshake })
            }
            RvMsg::Error(e) => Err(e),
            other => Err(format!("unexpected watch reply {other:?}")),
        }
    }

    /// Blocks for the next bundle (or the end). Keepalives are skipped; a feed silent for
    /// 45 s is reported as lost.
    pub fn next_item(&mut self) -> Result<FeedItem, String> {
        let mut last = Instant::now();
        loop {
            match recv_msg(&mut self.stream) {
                Ok(RvMsg::BcastBundle { turn, data }) => return Ok(FeedItem::Bundle { turn, data }),
                Ok(RvMsg::BcastEnd { turns }) => return Ok(FeedItem::End { turns }),
                Ok(RvMsg::Ping) => last = Instant::now(),
                Ok(RvMsg::Error(e)) => return Err(format!("broadcast relay: {e}")),
                Ok(other) => return Err(format!("unexpected broadcast message {other:?}")),
                Err(e) if e.contains("TimedOut") => {
                    if last.elapsed() >= SILENCE_LIMIT {
                        return Err(format!("broadcast feed silent for {}s", SILENCE_LIMIT.as_secs()));
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
}

/// Test helper: a "rendezvous" that opens one broadcast and then drops the upload stream.
#[cfg(test)]
pub(crate) fn dead_broadcast_server() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = l.accept() {
            let _ = recv_msg(&mut s);
            let _ = send_msg(&mut s, &RvMsg::BcastOpened { code: "ABCD-EFGH".into(), delay_ms: 0 });
            let _ = s.shutdown(Shutdown::Both);
        }
    });
    addr
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(m: RvMsg) {
        assert_eq!(decode_msg(&encode_msg(&m)).unwrap(), m);
    }

    #[test]
    fn broadcast_messages_roundtrip() {
        roundtrip(RvMsg::BcastOpen { delay_ms: 120_000, label: "SCMP_001".into(), handshake: vec![1, 2, 3] });
        roundtrip(RvMsg::BcastOpened { code: "ABCD-EFGH".into(), delay_ms: 5 });
        roundtrip(RvMsg::BcastBundle { turn: 77, data: vec![3; 40] });
        roundtrip(RvMsg::BcastEnd { turns: 900 });
        roundtrip(RvMsg::BcastWatch { code: "ABCD-EFGH".into() });
        roundtrip(RvMsg::BcastInfo {
            code: "ABCD-EFGH".into(),
            delay_ms: 1,
            released: 2,
            uploaded: 3,
            label: String::new(),
            handshake: vec![9],
        });
        let mut bad = encode_msg(&RvMsg::BcastBundle { turn: 1, data: vec![0; 8] });
        bad.truncate(bad.len() - 1);
        assert!(decode_msg(&bad).is_err());
    }

    fn server() -> RendezvousServer {
        let dir = std::env::temp_dir().join(format!("farust_bcast_test_{}", std::process::id()));
        let cfg = ReplayStoreConfig { dir, ..Default::default() };
        RendezvousServer::bind_with_replays("127.0.0.1:0", cfg).unwrap()
    }

    /// Delay: no bundle (and not the end) reaches a watcher before `delay` after its upload;
    /// a late watcher gets the released bundles as one catch-up burst, then the live edge.
    #[test]
    fn broadcast_relay_applies_the_delay_and_catches_up_late_watchers() {
        let rv = server();
        let addr = rv.local_addr().to_string();
        let delay = Duration::from_millis(400);
        let mut up = BroadcastUplink::open(&addr, b"hs", delay, "LOOP", Duration::from_secs(5)).unwrap();
        assert_eq!(up.delay, delay);
        let code = up.code.clone();
        let mut early = BroadcastFeed::watch(&addr, &code, Duration::from_secs(5)).unwrap();
        assert_eq!((early.released, early.uploaded, early.handshake.as_slice()), (0, 0, &b"hs"[..]));
        assert_eq!(early.label, "LOOP");

        let t0 = Instant::now();
        let mut sent_at = Vec::new();
        for turn in 0..20u64 {
            sent_at.push(Instant::now());
            up.send_bundle(turn, &turn.to_le_bytes()).unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        // ~1 s uploaded, the oldest ~600 ms past the delay. Phase 177: the expected release
        // count comes from the measured send times, not from the nominal 50 ms sleeps (on a
        // loaded Windows machine the sleeps overshoot and 16 were released): at most what had
        // passed the delay when the watch was answered (the relay stamps each bundle when it
        // arrives, which is never before `sent_at`), and at least what had passed it by a
        // generous margin for relay latency before the watch was sent.
        let before_watch = Instant::now();
        let mut late = BroadcastFeed::watch(&addr, &code, Duration::from_secs(5)).unwrap();
        let after_watch = Instant::now();
        assert_eq!(late.uploaded, 20);
        let released_by =
            |t: Instant, margin: Duration| sent_at.iter().filter(|&&s| s + delay + margin <= t).count() as u64;
        let (lo, hi) =
            (released_by(before_watch, Duration::from_millis(250)), released_by(after_watch, Duration::ZERO));
        assert!(
            (lo..=hi).contains(&late.released),
            "released {} (expected {lo}..={hi} from the measured send times)",
            late.released
        );
        up.end(20).unwrap();
        let ended_at = Instant::now();

        for turn in 0..20u64 {
            let item = early.next_item().unwrap();
            assert_eq!(item, FeedItem::Bundle { turn, data: turn.to_le_bytes().to_vec() });
            assert!(sent_at[turn as usize].elapsed() >= delay, "bundle {turn} arrived before the delay");
        }
        assert_eq!(early.next_item().unwrap(), FeedItem::End { turns: 20 });
        assert!(ended_at.elapsed() + Duration::from_millis(5) >= delay, "end arrived before the delay");

        let t_late = Instant::now();
        for turn in 0..late.released {
            assert!(matches!(late.next_item().unwrap(), FeedItem::Bundle { turn: t, .. } if t == turn));
        }
        // A burst: well under the 50 ms per bundle the live edge was paced at.
        let burst = Duration::from_millis(150).max(Duration::from_millis(25) * late.released as u32);
        assert!(t_late.elapsed() < burst, "catch-up must be a burst ({:?})", t_late.elapsed());
        for turn in late.released..20 {
            assert!(matches!(late.next_item().unwrap(), FeedItem::Bundle { turn: t, .. } if t == turn));
        }
        assert_eq!(late.next_item().unwrap(), FeedItem::End { turns: 20 });
        assert!(t0.elapsed() >= Duration::from_millis(1000) + delay);

        // Watchable until the retention ends; unknown codes are refused.
        let again = BroadcastFeed::watch(&addr, &code, Duration::from_secs(5)).unwrap();
        assert_eq!((again.released, again.uploaded), (20, 20));
        let err = BroadcastFeed::watch(&addr, "ZZZZ-ZZZZ", Duration::from_secs(5)).err().unwrap();
        assert!(err.contains("unknown or expired"), "{err}");
    }

    /// A broadcaster whose upload stream dies ends the broadcast after the bundles that
    /// arrived; out-of-order turns are not accepted.
    #[test]
    fn lost_upload_ends_the_broadcast() {
        let rv = server();
        let addr = rv.local_addr().to_string();
        let mut up = BroadcastUplink::open(&addr, b"hs", Duration::ZERO, "", Duration::from_secs(5)).unwrap();
        let code = up.code.clone();
        up.send_bundle(0, b"a").unwrap();
        up.send_bundle(1, b"b").unwrap();
        up.send_bundle(5, b"skipped").unwrap();
        let _ = up.send_bundle(2, b"c");
        drop(up);
        let mut w = BroadcastFeed::watch(&addr, &code, Duration::from_secs(5)).unwrap();
        assert_eq!(w.next_item().unwrap(), FeedItem::Bundle { turn: 0, data: b"a".to_vec() });
        assert_eq!(w.next_item().unwrap(), FeedItem::Bundle { turn: 1, data: b"b".to_vec() });
        assert_eq!(w.next_item().unwrap(), FeedItem::End { turns: 2 });
    }

    fn opts(listed: bool, handoff: bool) -> BroadcastOpenOpts {
        BroadcastOpenOpts { listed, handoff }
    }

    const T: Duration = Duration::from_secs(5);

    #[test]
    fn phase107_messages_roundtrip() {
        for m in fuzz_samples() {
            roundtrip(RvMsg::Bc(m));
        }
        let l = decode_list(&fuzz_samples()[3].body).unwrap();
        assert_eq!((l.len(), l[0].state, l[0].handoffs), (1, BroadcastState::Handoff, 1));
        assert_eq!(decode_tail(&encode_tail(&[(1, 2), (3, 4)])).unwrap(), vec![(1, 2), (3, 4)]);
        assert!(decode_tail(&((MAX_HANDOFF_TAIL as u32 + 1).to_le_bytes())).is_err());
        let o = OpenBody { delay_ms: 9, label: "x".into(), handshake: vec![7], flags: 2 };
        assert_eq!(OpenBody::decode(&o.encode()).unwrap(), o);
        let mut long = o.encode();
        long.push(0);
        assert!(OpenBody::decode(&long).is_err());
    }

    /// The list shows listed broadcasts only (live / handoff first, newest first; ended last),
    /// with their delay, progress and watcher count; Phase 73 opens stay unlisted.
    #[test]
    fn live_list_shows_only_listed_broadcasts() {
        let rv = server();
        let addr = rv.local_addr().to_string();
        let mut a =
            BroadcastUplink::open_v2(&addr, b"A", Duration::ZERO, "MAP_A (2 players)", opts(true, true), T).unwrap();
        let mut b =
            BroadcastUplink::open_v2(&addr, b"B", Duration::from_secs(60), "MAP_B", opts(true, false), T).unwrap();
        let _hidden = BroadcastUplink::open_v2(&addr, b"C", Duration::ZERO, "hidden", opts(false, true), T).unwrap();
        let _v1 = BroadcastUplink::open(&addr, b"D", Duration::ZERO, "phase 73", T).unwrap();
        assert!(!a.legacy && a.next_turn == 0);
        for t in 0..3 {
            a.send_bundle(t, &[t as u8; 4]).unwrap();
        }
        b.send_bundle(0, b"x").unwrap();
        let _w = BroadcastFeed::watch(&addr, &a.code, T).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let rows = list_broadcasts(&addr, 50).unwrap();
        let codes: Vec<&str> = rows.iter().map(|r| r.code.as_str()).collect();
        assert_eq!(codes, vec![b.code.as_str(), a.code.as_str()], "newest first, listed only");
        let ra = &rows[1];
        assert_eq!((ra.label.as_str(), ra.delay_ms, ra.uploaded, ra.watchers), ("MAP_A (2 players)", 0, 3, 1));
        // The newest bundle of a handoff broadcast is held back.
        assert_eq!((ra.released, ra.state, ra.handoffs), (2, BroadcastState::Live, 0));
        assert_eq!((rows[0].released, rows[0].delay_ms), (0, 60_000));
        let b_code = b.code.clone();
        b.end(1).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let rows = list_broadcasts(&addr, 50).unwrap();
        assert_eq!(rows.last().map(|r| (r.code.as_str(), r.state)), Some((b_code.as_str(), BroadcastState::Ended)));
        assert_eq!(list_broadcasts(&addr, 1).unwrap().len(), 1, "limit");
    }

    /// Anti-ghosting: the relay raises every broadcast to the server minimum and to the match
    /// policy the lobby host registered first (any peer's broadcast of that match, any open
    /// message); later registrations cannot change it.
    #[test]
    fn minimum_delay_policy_is_enforced_by_the_relay() {
        let rv = server();
        let addr = rv.local_addr().to_string();
        rv.set_broadcast_config(BroadcastConfig { min_delay: Duration::from_secs(2), ..Default::default() });
        let up = BroadcastUplink::open_v2(&addr, b"other", Duration::ZERO, "", opts(true, true), T).unwrap();
        assert_eq!(up.delay, Duration::from_secs(2), "server minimum");
        let set = set_broadcast_policy(&addr, b"match", Duration::from_secs(90)).unwrap();
        assert_eq!(set, Duration::from_secs(90));
        assert_eq!(
            set_broadcast_policy(&addr, b"match", Duration::ZERO).unwrap(),
            Duration::from_secs(90),
            "first wins"
        );
        for up in [
            BroadcastUplink::open_v2(&addr, b"match", Duration::from_secs(5), "", opts(true, true), T).unwrap(),
            BroadcastUplink::open_v2(&addr, b"match", Duration::ZERO, "", opts(false, false), T).unwrap(),
            BroadcastUplink::open(&addr, b"match", Duration::ZERO, "phase 73 client", T).unwrap(),
        ] {
            assert_eq!(up.delay, Duration::from_secs(90));
        }
        let longer = BroadcastUplink::open_v2(&addr, b"match", Duration::from_secs(300), "", opts(true, true), T);
        assert_eq!(longer.unwrap().delay, Duration::from_secs(300), "a longer delay stays");
        let capped = set_broadcast_policy(&addr, b"match2", Duration::from_secs(3600)).unwrap();
        assert_eq!(capped, MAX_BROADCAST_DELAY);
    }

    /// Handoff: only a peer holding the newest stored bundle (never sent to a watcher) can
    /// take over, only once the old upload is lost; the new upload continues the same code
    /// and watchers see one unbroken stream.
    #[test]
    fn handoff_needs_the_newest_unreleased_bundle() {
        let rv = server();
        let addr = rv.local_addr().to_string();
        let bundle = |t: u64| format!("bundle {t}").into_bytes();
        let mut up = BroadcastUplink::open_v2(&addr, b"hs", Duration::ZERO, "L", opts(true, true), T).unwrap();
        let code = up.code.clone();
        let mut w = BroadcastFeed::watch(&addr, &code, T).unwrap();
        for t in 0..6 {
            up.send_bundle(t, &bundle(t)).unwrap();
        }
        let known: Vec<(u64, u64)> = (0..5).map(|t| (t, bundle_hash(&bundle(t)))).collect();
        for t in 0..5 {
            assert_eq!(w.next_item().unwrap(), FeedItem::Bundle { turn: t, data: bundle(t) });
        }
        let full: Vec<(u64, u64)> = (0..6).map(|t| (t, bundle_hash(&bundle(t)))).collect();
        let busy = BroadcastUplink::resume(&addr, &full, T).err().unwrap();
        assert!(busy.starts_with(HANDOFF_BUSY), "{busy}");
        drop(up); // lost without an end marker
        std::thread::sleep(Duration::from_millis(100));
        let rows = list_broadcasts(&addr, 5).unwrap();
        assert_eq!(rows[0].state, BroadcastState::Handoff);
        // What a watcher was sent is no proof.
        let none = BroadcastUplink::resume(&addr, &known, T).err().unwrap();
        assert!(none.starts_with(HANDOFF_NONE), "{none}");
        // A peer that is two bundles ahead (the old upload lagged) back-fills them.
        let mut tail = full.clone();
        tail.push((6, bundle_hash(&bundle(6))));
        let mut up2 = BroadcastUplink::resume(&addr, &tail, T).unwrap();
        assert_eq!((up2.code.as_str(), up2.next_turn, up2.delay), (code.as_str(), 6, Duration::ZERO));
        assert!(BroadcastUplink::resume(&addr, &tail, T).err().unwrap().starts_with(HANDOFF_BUSY));
        for t in 6..9 {
            up2.send_bundle(t, &bundle(t)).unwrap();
        }
        up2.end(9).unwrap();
        for t in 5..9 {
            assert_eq!(w.next_item().unwrap(), FeedItem::Bundle { turn: t, data: bundle(t) });
        }
        assert_eq!(w.next_item().unwrap(), FeedItem::End { turns: 9 });
        let rows = list_broadcasts(&addr, 5).unwrap();
        assert_eq!((rows[0].state, rows[0].handoffs, rows[0].uploaded), (BroadcastState::Ended, 1, 9));
    }

    /// An orphan nobody takes over ends after the handoff window (the held-back bundle is
    /// released then); a broadcast without handoff ends at once (Phase 73 behaviour).
    #[test]
    fn orphaned_broadcast_ends_after_the_handoff_window() {
        let rv = server();
        let addr = rv.local_addr().to_string();
        let window = Duration::from_millis(400);
        rv.set_broadcast_config(BroadcastConfig { handoff_window: window, ..Default::default() });
        let mut up = BroadcastUplink::open_v2(&addr, b"hs", Duration::ZERO, "", opts(true, true), T).unwrap();
        let mut w = BroadcastFeed::watch(&addr, &up.code, T).unwrap();
        up.send_bundle(0, b"a").unwrap();
        up.send_bundle(1, b"b").unwrap();
        assert_eq!(w.next_item().unwrap(), FeedItem::Bundle { turn: 0, data: b"a".to_vec() });
        let lost = Instant::now();
        drop(up);
        assert_eq!(w.next_item().unwrap(), FeedItem::Bundle { turn: 1, data: b"b".to_vec() });
        assert_eq!(w.next_item().unwrap(), FeedItem::End { turns: 2 });
        assert!(lost.elapsed() + Duration::from_millis(20) >= window, "ended before the window");
        let tail = [(1, bundle_hash(b"b"))];
        assert!(BroadcastUplink::resume(&addr, &tail, T).err().unwrap().starts_with(HANDOFF_NONE), "too late");
    }

    /// Version gate: a mismatched body version gets the frozen refusal; against a pre-107
    /// server the list / policy / handoff say so and the open falls back to the Phase 73 one.
    #[test]
    fn phase107_versions_are_gated_and_old_servers_fall_back() {
        let rv = server();
        let addr = rv.local_addr().to_string();
        let mut s = TcpStream::connect(&addr).unwrap();
        let _ = s.set_read_timeout(Some(T));
        let m = BcMsg { id: MSG_BC_LIST_QUERY, version: BCAST_VERSION + 1, body: 5u32.to_le_bytes().to_vec() };
        send_msg(&mut s, &RvMsg::Bc(m)).unwrap();
        let e = phase107_reply(&addr, "lists", recv_msg(&mut s)).err().unwrap();
        assert!(e.contains("broadcast protocol mismatch: client v2, rendezvous v1 (this rendezvous is older)"), "{e}");

        // A fake pre-107 rendezvous: unknown ids 70+, Phase 73 open still served.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let old = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let raw = rv_read_frame_from(&mut s).unwrap();
                let reply = if raw[2] >= MSG_BC_OPEN {
                    RvMsg::Error(format!("unknown rendezvous message {}", raw[2]))
                } else {
                    RvMsg::BcastOpened { code: "ABCD-EFGH".into(), delay_ms: 7 }
                };
                send_msg(&mut s, &reply).unwrap();
            }
        });
        for e in [
            list_broadcasts(&old, 5).err().unwrap(),
            set_broadcast_policy(&old, b"hs", Duration::ZERO).err().unwrap(),
            BroadcastUplink::resume(&old, &[(0, 1)], T).err().unwrap(),
        ] {
            assert!(e.contains("does not support") && e.contains("predates Phase 107"), "{e}");
        }
        let up = BroadcastUplink::open_v2(&old, b"hs", Duration::ZERO, "", opts(true, true), T).unwrap();
        assert!(up.legacy && up.code == "ABCD-EFGH" && up.delay == Duration::from_millis(7));
    }

    /// Phase 274: the global budget is shared — two broadcasts together may
    /// not buffer more than it, and each stays below its own cap.
    #[test]
    fn broadcast_global_budget_is_shared_by_all_broadcasts() {
        let table = Broadcasts::default();
        table.set_limits(120, 120);
        let b1 = table.open(Duration::ZERO, "one".into(), vec![1], 0).unwrap();
        let b2 = table.open(Duration::ZERO, "two".into(), vec![2], 0).unwrap();
        let pair = |b: Arc<Broadcast>| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            let (server, _) = l.accept().unwrap();
            let t = std::thread::spawn(move || {
                let mut s = server;
                pump_upload(&mut s, &b, 0)
            });
            // Three 40-byte bundles: the first fits the shared 120-byte
            // budget (frame adds a few bytes), the rest are refused by it.
            for turn in 0..3u64 {
                let _ = send_msg(&mut client, &RvMsg::BcastBundle { turn, data: vec![7; 40] });
            }
            let _ = client.shutdown(std::net::Shutdown::Both);
            t.join().unwrap()
        };
        pair(b1.clone());
        let after_one = table.buffered_bytes();
        assert!(after_one > 0 && after_one <= 120, "buffered {after_one}");
        pair(b2.clone());
        assert!(table.buffered_bytes() <= 120, "global budget exceeded: {}", table.buffered_bytes());
        // Dropping every broadcast releases the budget again.
        drop(b1);
        drop(b2);
        drop(table);
    }
}
