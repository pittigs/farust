//! Phase 73: delayed broadcast relay on the rendezvous server.
//!
//! The peer holding a match's turn stream (normally the host) opens one upload stream
//! (`BcastOpen` → `BcastOpened { code }`) and sends every confirmed turn bundle once
//! (`BcastBundle`). The server keeps the bundles in arrival order with their arrival time and
//! feeds any number of watchers (`BcastWatch { code }`) from that one buffer: a bundle is
//! released to watchers `delay` after it reached the server. A watcher first gets the
//! lockstep handshake plus every bundle already past the delay (the catch-up burst), then the
//! delayed live edge, then `BcastEnd`. The server never decodes the lockstep payloads; each
//! bundle frame is stored once and written verbatim to every watcher, so fan-out costs the
//! broadcaster (and the players) nothing beyond its single upload.
//!
//! The broadcast code is separate from the match's invite code: an invite code lets anyone
//! take over a dropped seat, a broadcast code only ever watches.

use super::*;
use std::sync::Condvar;

/// Longest delay a broadcaster may ask for (the server clamps larger requests).
pub const MAX_BROADCAST_DELAY: Duration = Duration::from_secs(15 * 60);
/// Open broadcasts per server.
const MAX_BROADCASTS: usize = 64;
/// Concurrent watchers per broadcast.
const MAX_WATCHERS: usize = 512;
/// Bundles per broadcast (~10 h of 3-tick turns) and buffered bytes per broadcast.
const MAX_BUNDLES: usize = 120_000;
const MAX_BUFFER_BYTES: usize = 96 * 1024 * 1024;
/// How long an ended broadcast stays watchable after its last bundle was released.
const RETENTION: Duration = Duration::from_secs(5 * 60);
/// Idle keepalive interval on both the upload and the watch streams.
const KEEPALIVE: Duration = Duration::from_secs(5);
/// An upload or watch stream silent this long (no bundle, no keepalive) is dead.
const SILENCE_LIMIT: Duration = Duration::from_secs(45);
/// Frames written to a watcher per lock round (catch-up bursts are batched into one write).
const WRITE_BATCH: usize = 256;

struct Feed {
    /// `(arrival, encoded BcastBundle message)` in turn order.
    frames: Vec<(Instant, Arc<Vec<u8>>)>,
    bytes: usize,
    /// Arrival of the end (or the upload loss) and the turn count.
    ended: Option<(Instant, u64)>,
    watchers: usize,
}

struct Broadcast {
    code: String,
    delay: Duration,
    label: String,
    handshake: Vec<u8>,
    feed: Mutex<Feed>,
    cond: Condvar,
}

impl Broadcast {
    fn expired(&self, now: Instant) -> bool {
        self.feed.lock().map_or(true, |f| f.ended.is_some_and(|(at, _)| now >= at + self.delay + RETENTION))
    }

    fn finish(&self, turns: u64) {
        if let Ok(mut f) = self.feed.lock()
            && f.ended.is_none()
        {
            f.ended = Some((Instant::now(), turns));
        }
        self.cond.notify_all();
    }
}

#[derive(Default)]
pub(super) struct Broadcasts(Mutex<HashMap<String, Arc<Broadcast>>>);

impl Broadcasts {
    fn open(&self, delay: Duration, label: String, handshake: Vec<u8>) -> Result<Arc<Broadcast>, String> {
        let mut map = self.0.lock().map_err(|_| "broadcast table poisoned".to_string())?;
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
        let feed = Feed { frames: Vec::new(), bytes: 0, ended: None, watchers: 0 };
        let b = Arc::new(Broadcast {
            code: code.clone(),
            delay,
            label,
            handshake,
            feed: Mutex::new(feed),
            cond: Condvar::new(),
        });
        map.insert(code, b.clone());
        Ok(b)
    }

    fn find(&self, code: &str) -> Option<Arc<Broadcast>> {
        let mut map = self.0.lock().ok()?;
        let now = Instant::now();
        map.retain(|_, b| !b.expired(now));
        map.get(code).cloned()
    }
}

/// Server side of an upload stream: stores every bundle until the broadcaster ends (or its
/// stream dies, which ends the broadcast after the bundles that did arrive).
pub(super) fn serve_upload(
    mut stream: TcpStream,
    table: &Broadcasts,
    delay_ms: u32,
    label: String,
    handshake: Vec<u8>,
) {
    let delay = Duration::from_millis(delay_ms as u64).min(MAX_BROADCAST_DELAY);
    let b = match table.open(delay, label, handshake) {
        Ok(b) => b,
        Err(e) => {
            let _ = send_msg(&mut stream, &RvMsg::Error(e));
            return;
        }
    };
    let opened = RvMsg::BcastOpened { code: b.code.clone(), delay_ms: delay.as_millis() as u32 };
    if send_msg(&mut stream, &opened).is_err() {
        b.finish(0);
        return;
    }
    let _ = stream.set_read_timeout(Some(SILENCE_LIMIT));
    let mut turns = 0u64;
    while let Ok(raw) = rv_read_frame_checked(&mut stream) {
        match decode_msg(&raw) {
            Ok(RvMsg::BcastBundle { turn, .. }) if turn == turns => {
                let Ok(mut f) = b.feed.lock() else { break };
                if f.frames.len() >= MAX_BUNDLES || f.bytes + raw.len() > MAX_BUFFER_BYTES {
                    eprintln!("rendezvous: broadcast {} hit its buffer limit at turn {turn}", b.code);
                    break;
                }
                f.bytes += raw.len();
                f.frames.push((Instant::now(), Arc::new(raw)));
                drop(f);
                turns += 1;
                b.cond.notify_all();
            }
            Ok(RvMsg::Ping) => {}
            Ok(RvMsg::BcastEnd { .. }) => break,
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
    b.finish(turns);
    let _ = stream.shutdown(Shutdown::Both);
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
        (f.frames.iter().take_while(|(at, _)| *at + b.delay <= now).count() as u64, f.frames.len() as u64)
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
                let ready =
                    f.frames[next..].iter().take(WRITE_BATCH).take_while(|(at, _)| *at + b.delay <= now).count();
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
                let due =
                    f.frames.get(next).map(|(at, _)| *at + b.delay).or_else(|| f.ended.map(|(at, _)| at + b.delay));
                let keepalive = last_write + KEEPALIVE;
                let wake = due.map_or(keepalive, |d| d.min(keepalive));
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

/// The broadcaster's single upload stream to the rendezvous.
pub struct BroadcastUplink {
    stream: TcpStream,
    /// Broadcast code watchers use (`farust watch CODE`).
    pub code: String,
    /// Delay the server applies (clamped to [`MAX_BROADCAST_DELAY`]).
    pub delay: Duration,
}

impl BroadcastUplink {
    /// Opens a broadcast for the encoded lockstep `handshake` on `rendezvous_addr`.
    pub fn open(
        rendezvous_addr: &str,
        handshake: &[u8],
        delay: Duration,
        label: &str,
        timeout: Duration,
    ) -> Result<Self, String> {
        let (mut stream, _) = connect_with_timeout(rendezvous_addr, timeout)?;
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(timeout.max(RELAY_HANDSHAKE_TIMEOUT)));
        let _ = stream.set_write_timeout(Some(SILENCE_LIMIT));
        let delay_ms = delay.min(MAX_BROADCAST_DELAY).as_millis() as u32;
        let label: String = label.chars().take(128).collect();
        send_msg(&mut stream, &RvMsg::BcastOpen { delay_ms, label, handshake: handshake.to_vec() })?;
        match recv_msg(&mut stream)? {
            RvMsg::BcastOpened { code, delay_ms } => {
                Ok(Self { stream, code, delay: Duration::from_millis(delay_ms as u64) })
            }
            RvMsg::Error(e) => Err(format!("rendezvous refused the broadcast: {e}")),
            other => Err(format!("unexpected broadcast reply {other:?}")),
        }
    }

    /// Uploads turn bundle `turn` (turns must be consecutive from 0).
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
        // ~1 s uploaded, the oldest ~600 ms past the delay.
        let mut late = BroadcastFeed::watch(&addr, &code, Duration::from_secs(5)).unwrap();
        assert_eq!(late.uploaded, 20);
        assert!((8..=14).contains(&late.released), "released {}", late.released);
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
        assert!(t_late.elapsed() < Duration::from_millis(150), "catch-up must be a burst");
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
}
