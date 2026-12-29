//! Phase 73: delayed broadcast relay (lockstep side).
//!
//! - [`Broadcaster`] / [`Broadcasting`]: the peer holding the turn stream (the host) wraps its
//!   transport; every confirmed bundle is handed to an uploader thread (a channel push — the
//!   turn path never waits on the rendezvous) that encodes it and sends it once to the
//!   rendezvous ([`crate::rendezvous::BroadcastUplink`]). A slow or dead rendezvous only stops
//!   the broadcast, never the match.
//! - [`RelayObserver`]: a watcher's [`TurnTransport`]. It sends nothing; each `exchange`
//!   returns the next bundle of the delayed feed, so the normal [`LockstepCore`] runs the
//!   match and verifies every player hash in every bundle against its own state, exactly like
//!   a live observer. A watcher joining late gets the handshake plus all bundles past the
//!   delay at once (`join_turn` = that count, for the interactive catch-up overlay).
//!
//! The lockstep wire format is unchanged: the feed carries the regular encoded handshake and
//! turn bundles inside new, backward-compatible rendezvous messages.

use super::*;
use crate::rendezvous::{BroadcastFeed, BroadcastOpenOpts, BroadcastUplink, FeedItem, HANDOFF_NONE, bundle_hash};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// Army id of relay observers (≥ [`OBSERVER_ARMY_BASE`], above every live observer id).
pub const RELAY_OBSERVER_ARMY: ArmyId = 254;
/// Default broadcast delay (`--broadcast-delay`).
pub const DEFAULT_BROADCAST_DELAY: Duration = Duration::from_secs(120);
/// Error prefix of a feed that ended normally (the match is over for the watcher).
pub const BROADCAST_ENDED: &str = "broadcast ended";
/// Bundles the uploader may fall behind before it gives up (the match goes on unbroadcast).
const MAX_BACKLOG: u64 = 20_000;

/// Counters shared with the uploader thread.
#[derive(Default)]
pub struct BroadcastStats {
    pub queued: AtomicU64,
    pub uploaded: AtomicU64,
    pub failed: AtomicBool,
    /// Phase 107: broadcast code and server delay (set once the upload is open / resumed).
    pub opened: Mutex<Option<(String, Duration)>>,
    /// Phase 107: the rendezvous predates Phase 107 (unlisted, no handoff).
    pub legacy: AtomicBool,
    /// Phase 107: the broadcaster was dropped, or [`Broadcaster::finish`] timed out (a
    /// pending handoff stops retrying). Phase 177: `finish` itself no longer stops it, so a
    /// match that ends while the rendezvous still waits for the old upload's loss is still
    /// continued and ended for its watchers.
    finishing: AtomicBool,
}

/// Where the uploader thread gets its upload stream.
enum UplinkSource {
    Ready(BroadcastUplink),
    /// Phase 107: take over an orphaned broadcast with this peer's newest encoded bundles
    /// (oldest first), retrying while the old upload is not yet known lost.
    Resume {
        rendezvous: String,
        tail: Vec<(u64, Vec<u8>)>,
        deadline: Instant,
    },
}

/// The broadcaster's uploader (one thread, one TCP stream to the rendezvous).
pub struct Broadcaster {
    tx: Option<Sender<TurnBundle>>,
    stats: Arc<BroadcastStats>,
    done: Option<Receiver<()>>,
}

impl Broadcaster {
    /// Opens a listed, handoff-capable broadcast of the match described by `hs` on
    /// `rendezvous_addr`; watchers start from `hs` (as [`RELAY_OBSERVER_ARMY`], turn 0). Must
    /// start before turn 0.
    pub fn start(rendezvous_addr: &str, hs: &Handshake, delay: Duration) -> Result<Self, String> {
        Self::start_with(rendezvous_addr, hs, delay, BroadcastOpenOpts::default())
    }

    /// [`Self::start`] with explicit Phase 107 options.
    pub fn start_with(
        rendezvous_addr: &str,
        hs: &Handshake,
        delay: Duration,
        opts: BroadcastOpenOpts,
    ) -> Result<Self, String> {
        let h = broadcast_handshake(hs);
        let label = format!("{} ({} players)", h.map_id, h.player_count);
        let up = BroadcastUplink::open_v2(
            rendezvous_addr,
            &encode_handshake(&h),
            delay,
            &label,
            opts,
            Duration::from_secs(5),
        )?;
        if up.legacy {
            eprintln!(
                "broadcast: the rendezvous predates Phase 107 (broadcast not listed, no handoff on host migration)"
            );
        }
        Ok(Self::spawn(UplinkSource::Ready(up)))
    }

    /// Phase 107: continues the orphaned broadcast of this match after a host migration.
    /// `tail` = this peer's newest encoded bundles, oldest first; the handoff is retried in
    /// the background until `window` passes (bundles pushed meanwhile are queued).
    pub fn resume(rendezvous_addr: &str, tail: Vec<(u64, Vec<u8>)>, window: Duration) -> Self {
        Self::spawn(UplinkSource::Resume {
            rendezvous: rendezvous_addr.to_string(),
            tail,
            deadline: Instant::now() + window,
        })
    }

    fn spawn(src: UplinkSource) -> Self {
        let stats = Arc::new(BroadcastStats::default());
        if let UplinkSource::Ready(up) = &src {
            stats.legacy.store(up.legacy, Ordering::Relaxed);
            if let Ok(mut o) = stats.opened.lock() {
                *o = Some((up.code.clone(), up.delay));
            }
        }
        let (tx, rx) = mpsc::channel::<TurnBundle>();
        let (done_tx, done_rx) = mpsc::channel();
        let st = stats.clone();
        std::thread::spawn(move || {
            if let Some((up, next)) = open_source(src, &st) {
                upload_loop(up, next, &rx, &st);
            } else {
                st.failed.store(true, Ordering::Relaxed);
            }
            let _ = done_tx.send(());
        });
        Self { tx: Some(tx), stats, done: Some(done_rx) }
    }

    /// Broadcast code watchers use (empty until a handoff succeeded; a handoff runs in the
    /// background, so read it after [`Self::finish`] for the final answer).
    pub fn code(&self) -> String {
        self.stats.opened.lock().ok().and_then(|o| o.as_ref().map(|(c, _)| c.clone())).unwrap_or_default()
    }

    /// Delay the rendezvous applies.
    pub fn delay(&self) -> Duration {
        self.stats.opened.lock().ok().and_then(|o| o.as_ref().map(|(_, d)| *d)).unwrap_or_default()
    }

    /// The shared upload counters.
    #[cfg(test)]
    pub fn stats(&self) -> Arc<BroadcastStats> {
        self.stats.clone()
    }

    /// Queues a confirmed bundle for upload (never blocks).
    pub fn push(&self, b: &TurnBundle) {
        let st = &self.stats;
        if st.failed.load(Ordering::Relaxed) {
            return;
        }
        let queued = st.queued.load(Ordering::Relaxed);
        if queued.saturating_sub(st.uploaded.load(Ordering::Relaxed)) > MAX_BACKLOG {
            eprintln!("broadcast: rendezvous {MAX_BACKLOG} bundles behind; broadcast stopped");
            st.failed.store(true, Ordering::Relaxed);
            return;
        }
        if let Some(tx) = &self.tx
            && tx.send(b.clone()).is_ok()
        {
            st.queued.store(queued + 1, Ordering::Relaxed);
        }
    }

    /// Ends the broadcast: uploads what is queued and the end marker, waiting up to `timeout`
    /// (a headless host calls this before exiting so watchers see the whole match). A handoff
    /// still in progress keeps retrying within `timeout` (Phase 177; it used to give up at
    /// once, so a match ending right after a migration left its watchers waiting).
    pub fn finish(&mut self, timeout: Duration) -> bool {
        self.tx.take();
        let done = self.done.take().is_some_and(|d| d.recv_timeout(timeout).is_ok());
        if !done {
            self.stats.finishing.store(true, Ordering::Relaxed);
        }
        done && !self.stats.failed.load(Ordering::Relaxed)
    }

    /// Drops the upload without the end marker, as a crashed broadcaster would (tests: the
    /// rendezvous then waits for a handoff).
    #[cfg(test)]
    pub(crate) fn abandon(mut self) {
        self.stats.failed.store(true, Ordering::Relaxed);
        self.tx.take();
        if let Some(d) = self.done.take() {
            let _ = d.recv_timeout(Duration::from_secs(10));
        }
    }
}

/// The handshake relay observers start from: [`RELAY_OBSERVER_ARMY`], turn 0, no observers
/// (identical whichever peer of the match broadcasts it).
pub fn broadcast_handshake(hs: &Handshake) -> Handshake {
    let mut h = hs.clone();
    h.assigned_army = RELAY_OBSERVER_ARMY;
    h.join_turn = 0;
    h.observers = 0;
    h
}

/// Opens (or, for a handoff, resumes and back-fills) the upload; returns it with the next
/// turn to upload.
fn open_source(src: UplinkSource, st: &BroadcastStats) -> Option<(BroadcastUplink, u64)> {
    match src {
        UplinkSource::Ready(up) => Some((up, 0)),
        UplinkSource::Resume { rendezvous, tail, deadline } => {
            let hashes: Vec<(u64, u64)> = tail.iter().map(|(t, d)| (*t, bundle_hash(d))).collect();
            let mut up = loop {
                match BroadcastUplink::resume(&rendezvous, &hashes, Duration::from_secs(5)) {
                    Ok(up) => break up,
                    Err(e) if e.starts_with(HANDOFF_NONE) || e.contains("predates Phase 107") => {
                        // Nothing to continue (no broadcast, another peer broadcasts, old server).
                        eprintln!("broadcast handoff: {e}");
                        return None;
                    }
                    Err(e) if Instant::now() >= deadline || st.finishing.load(Ordering::Relaxed) => {
                        eprintln!("broadcast handoff gave up: {e}");
                        return None;
                    }
                    // Busy (the old upload is not yet known lost, or another peer's broadcast
                    // of this match is live) or the rendezvous is unreachable: retry.
                    Err(_) => std::thread::sleep(Duration::from_millis(500)),
                }
            };
            // Phase 177: the code is known (and this peer the broadcaster) from here on, not
            // only after the back-fill.
            if let Ok(mut o) = st.opened.lock() {
                *o = Some((up.code.clone(), up.delay));
            }
            let first = up.next_turn;
            let mut next = first;
            for (t, data) in tail.iter().filter(|(t, _)| *t >= first) {
                if *t != next || up.send_bundle(*t, data).is_err() {
                    eprintln!("broadcast handoff: back-fill failed at turn {t}");
                    return None;
                }
                next += 1;
            }
            eprintln!(
                "broadcast handoff: this peer continues broadcast {} from turn {} (back-filled {} bundles)",
                up.code,
                up.next_turn,
                next - up.next_turn
            );
            Some((up, next))
        }
    }
}

fn upload_loop(mut up: BroadcastUplink, mut next: u64, rx: &Receiver<TurnBundle>, st: &BroadcastStats) {
    st.uploaded.store(st.queued.load(Ordering::Relaxed).min(next), Ordering::Relaxed);
    let mut sent = 0u64;
    loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(b) => {
                sent += 1;
                if st.failed.load(Ordering::Relaxed) || b.turn < next {
                    continue;
                }
                if b.turn != next {
                    eprintln!("broadcast: turn {} out of order (want {next}); broadcast stopped", b.turn);
                    st.failed.store(true, Ordering::Relaxed);
                    continue;
                }
                if let Err(e) = up.send_bundle(b.turn, &encode_turn_bundle(&b)) {
                    eprintln!("broadcast: upload failed at turn {next} ({e}); the match continues unbroadcast");
                    st.failed.store(true, Ordering::Relaxed);
                    continue;
                }
                next += 1;
                st.uploaded.store(sent, Ordering::Relaxed);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !st.failed.load(Ordering::Relaxed) && up.keepalive().is_err() {
                    st.failed.store(true, Ordering::Relaxed);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if !st.failed.load(Ordering::Relaxed) {
        let _ = up.end(next);
    }
}

impl Drop for Broadcaster {
    fn drop(&mut self) {
        // Detached: the uploader drains and ends the broadcast on its own.
        self.stats.finishing.store(true, Ordering::Relaxed);
        self.tx.take();
    }
}

/// A transport whose confirmed bundles are also broadcast (wraps the turn-stream holder).
pub struct Broadcasting<T> {
    inner: T,
    up: Broadcaster,
}

impl<T: TurnTransport> Broadcasting<T> {
    pub fn new(inner: T, up: Broadcaster) -> Self {
        Self { inner, up }
    }

    pub fn inner(&self) -> &T {
        &self.inner
    }

    #[cfg(test)]
    pub fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }

    /// The wrapped transport (the broadcaster is dropped: it drains and ends on its own).
    pub fn into_inner(self) -> T {
        self.inner
    }

    /// The wrapped transport and the broadcaster.
    #[cfg(test)]
    pub(crate) fn into_parts(self) -> (T, Broadcaster) {
        (self.inner, self.up)
    }

    pub fn broadcaster(&mut self) -> &mut Broadcaster {
        &mut self.up
    }
}

impl<T: TurnTransport> TurnTransport for Broadcasting<T> {
    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
        let b = self.inner.exchange(pkt)?;
        self.up.push(&b);
        Ok(b)
    }

    fn link_status(&self) -> Option<LinkStatus> {
        self.inner.link_status()
    }

    fn ping_board(&self) -> Option<PingBoard> {
        self.inner.ping_board()
    }
}

/// A relay observer's transport: the delayed broadcast feed.
pub struct RelayObserver {
    feed: BroadcastFeed,
    next_turn: u64,
}

impl RelayObserver {
    /// Watches broadcast `code` on `rendezvous_addr`. The handshake's `join_turn` is the
    /// catch-up length (bundles already past the delay).
    pub fn watch(rendezvous_addr: &str, code: &str) -> Result<(Self, Handshake), String> {
        let feed = BroadcastFeed::watch(rendezvous_addr, code, Duration::from_secs(5))?;
        let mut hs = decode_handshake(&feed.handshake)?;
        crate::mods::check_match(&hs.mods, &crate::mods::active_identities(), "the broadcast")?;
        hs.assigned_army = RELAY_OBSERVER_ARMY;
        hs.join_turn = feed.released;
        Ok((Self { feed, next_turn: 0 }, hs))
    }

    pub fn delay(&self) -> Duration {
        self.feed.delay
    }

    pub fn label(&self) -> &str {
        &self.feed.label
    }

    /// Bundles on the rendezvous when this observer joined (the live edge minus the delay
    /// is `hs.join_turn`).
    pub fn uploaded(&self) -> u64 {
        self.feed.uploaded
    }

    /// Next bundle of the feed (`Ok(None)` at the end).
    pub fn next_bundle(&mut self) -> Result<Option<TurnBundle>, String> {
        match self.feed.next_item()? {
            FeedItem::Bundle { turn, data } => {
                if turn != self.next_turn {
                    return Err(format!("broadcast sent turn {turn}, expected {}", self.next_turn));
                }
                let b = decode_turn_bundle(&data)?;
                if b.turn != turn {
                    return Err(format!("broadcast bundle {} labelled turn {turn}", b.turn));
                }
                self.next_turn += 1;
                Ok(Some(b))
            }
            FeedItem::End { .. } => Ok(None),
        }
    }
}

impl TurnTransport for RelayObserver {
    fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
        if pkt.turn != self.next_turn {
            return Err(format!("relay observer submitted turn {} but the feed is at {}", pkt.turn, self.next_turn));
        }
        self.next_bundle()?.ok_or_else(|| format!("{BROADCAST_ENDED} after {} turns", self.next_turn))
    }
}

/// Outcome of a headless watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchResult {
    pub hash: u64,
    pub tick: u64,
    pub turns: u64,
    /// The feed ended before the tick limit (match ended, or the broadcaster left).
    pub feed_ended: bool,
}

/// Runs a relay observer headless to `ticks` (or the end of the feed); every bundle's player
/// hashes are verified against the local state on the way (a desync is an error).
pub fn run_watch_headless(
    transport: &mut dyn TurnTransport,
    core: &mut LockstepCore,
    world: &mut Skirmish,
    ticks: u64,
) -> Result<WatchResult, String> {
    let ended = match run_headless(transport, core, world, ticks) {
        Ok(_) => false,
        Err(e) if e.starts_with(BROADCAST_ENDED) => true,
        Err(e) => return Err(e),
    };
    Ok(WatchResult { hash: world.state_hash(), tick: world.tick(), turns: core.exec_turn(), feed_ended: ended })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_catalog;

    fn handshake(seed: u64, ticks: u64) -> Handshake {
        let setups = [(45, 45), (205, 205)]
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| ArmySetup {
                name: format!("ARMY_{}", i + 1),
                faction: i % 2,
                start: (x * SCALE, y * SCALE),
                team: i as u8,
            })
            .collect();
        Handshake {
            sim_data: Vec::new(),
            seatless: false,
            ai_levels: Vec::new(),
            map_id: "LOOP".into(),
            seed,
            setups,
            player_count: 2,
            turn_ticks: TURN_TICKS,
            input_delay: DEFAULT_INPUT_DELAY,
            tick_limit: ticks,
            assigned_army: 0,
            observers: 0,
            join_turn: 0,
            mods: Vec::new(),
            mission: None,
            factions: Vec::new(),
            map_hash: 0,
            map_dir: None,
            options: crate::skirmish::GameOptions::default(),
            game_mode: None,
        }
    }

    fn world(hs: &Handshake) -> Skirmish {
        let grid = PathGrid::new(64, 64, 4 * SCALE);
        let mass = hs.setups.iter().map(|s| (s.start.0 - 5 * SCALE, s.start.1 - 5 * SCALE)).collect();
        Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), mass, &hs.setups, hs.seed).unwrap()
    }

    /// Records the wall time of every exchange (a player's turn latency).
    struct Timed<T> {
        inner: T,
        samples: Vec<Duration>,
    }

    impl<T: TurnTransport> TurnTransport for Timed<T> {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            let t0 = Instant::now();
            let b = self.inner.exchange(pkt);
            self.samples.push(t0.elapsed());
            b
        }
    }

    /// A feed read to its end beforehand (an observer that buffered the broadcast).
    pub(crate) struct Recorded(pub(crate) VecDeque<TurnBundle>);

    impl TurnTransport for Recorded {
        fn exchange(&mut self, pkt: TurnPacket) -> Result<TurnBundle, String> {
            match self.0.pop_front() {
                Some(b) if b.turn == pkt.turn => Ok(b),
                Some(b) => Err(format!("recorded turn {} at turn {}", b.turn, pkt.turn)),
                None => Err(format!("{BROADCAST_ENDED} at turn {}", pkt.turn)),
            }
        }
    }

    fn percentile(samples: &[Duration], p: f64) -> f64 {
        let mut v: Vec<f64> = samples.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
        v.sort_by(f64::total_cmp);
        v[((v.len() - 1) as f64 * p).round() as usize]
    }

    /// `(host hash, client hash, host samples, client samples)` of one TCP loopback match;
    /// with `rv` the host broadcasts through it and `code_tx` gets the code before turn 0.
    #[allow(clippy::type_complexity)]
    fn tcp_match(
        hs: &Handshake,
        rv: Option<(String, mpsc::Sender<(String, Arc<BroadcastStats>)>)>,
    ) -> (u64, u64, Vec<Duration>, Vec<Duration>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let host = LockstepHost::accept_players_with_mods(listener, &hs_host, &[], &mut |_, _| {}).unwrap();
            let mut w = world(&hs_host);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            match rv {
                Some((rv_addr, code_tx)) => {
                    let up = Broadcaster::start(&rv_addr, &hs_host, Duration::ZERO).unwrap();
                    code_tx.send((up.code().to_string(), up.stats())).unwrap();
                    let mut t = Timed { inner: Broadcasting::new(host, up), samples: Vec::new() };
                    let h = run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap();
                    assert!(t.inner.broadcaster().finish(Duration::from_secs(20)), "broadcast upload failed");
                    (h, t.samples)
                }
                None => {
                    let mut t = Timed { inner: host, samples: Vec::new() };
                    let h = run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap();
                    (h, t.samples)
                }
            }
        });
        let (c, chs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        let mut t = Timed { inner: c, samples: Vec::new() };
        let mut w = world(&chs);
        let mut core = LockstepCore::from_handshake(&w, &chs);
        let ch = run_headless(&mut t, &mut core, &mut w, chs.tick_limit).unwrap();
        let (hh, hsamples) = host.join().unwrap();
        (hh, ch, hsamples, t.samples)
    }

    /// Phase 73 exit check (loopback): one 2-player match broadcast through a rendezvous to
    /// 20 relay observers (15 from turn 0, 5 joining mid-match and catching up; 2 of them
    /// simulate live, the rest buffer the feed and simulate afterwards so 20 in-process sims
    /// do not compete with the players for CPU). Every observer verifies every bundle's player
    /// hashes and ends on the players' hash, which equals the unbroadcast match's; the players'
    /// turn latency stays that of the unbroadcast match.
    #[test]
    fn twenty_relay_observers_follow_one_match_without_touching_player_latency() {
        let hs = handshake(7373, 2400);
        let (base_h, base_c, base_hs, base_cs) = tcp_match(&hs, None);
        assert_eq!(base_h, base_c);

        let dir = std::env::temp_dir().join(format!("farust_bcast_net_{}", std::process::id()));
        let cfg = crate::rendezvous::ReplayStoreConfig { dir, ..Default::default() };
        let rv = crate::rendezvous::RendezvousServer::bind_with_replays("127.0.0.1:0", cfg).unwrap();
        let rv_addr = rv.local_addr().to_string();
        let (code_tx, code_rx) = mpsc::channel();
        let hs_m = hs.clone();
        let rv_m = rv_addr.clone();
        let players = std::thread::spawn(move || tcp_match(&hs_m, Some((rv_m, code_tx))));
        let (code, stats) = code_rx.recv_timeout(Duration::from_secs(20)).unwrap();

        let spawn_watcher = |live: bool| {
            let (rv_addr, code) = (rv_addr.clone(), code.clone());
            std::thread::spawn(move || {
                let (mut obs, ohs) = RelayObserver::watch(&rv_addr, &code).unwrap();
                let mut w = world(&ohs);
                let mut core = LockstepCore::from_handshake(&w, &ohs);
                assert_eq!(core.local_army, RELAY_OBSERVER_ARMY);
                let r = if live {
                    run_watch_headless(&mut obs, &mut core, &mut w, ohs.tick_limit).unwrap()
                } else {
                    let mut all = VecDeque::new();
                    while let Some(b) = obs.next_bundle().unwrap() {
                        all.push_back(b);
                    }
                    run_watch_headless(&mut Recorded(all), &mut core, &mut w, ohs.tick_limit).unwrap()
                };
                (r, ohs.join_turn)
            })
        };
        let mut watchers: Vec<_> = (0..15).map(|i| spawn_watcher(i < 2)).collect();
        // Five more join once a third of the match is on the server (they catch up). The
        // server's own count, not the uploader's: a busy server can still be reading turns the
        // uploader already sent, and a watcher joins at what the server has released.
        let total_turns = hs.tick_limit / TURN_TICKS;
        let released = || {
            crate::rendezvous::list_broadcasts(&rv_addr, 64)
                .ok()
                .and_then(|l| l.into_iter().find(|b| b.code == code))
                .map_or(0, |b| b.released)
        };
        let t0 = Instant::now();
        while released() < total_turns / 3 {
            assert!(
                t0.elapsed() < Duration::from_secs(120),
                "broadcast never got going (uploaded {})",
                stats.uploaded.load(Ordering::Relaxed)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        watchers.extend((0..5).map(|_| spawn_watcher(false)));

        let (bh, bc, bhs, bcs) = players.join().unwrap();
        assert_eq!(bh, bc);
        assert_eq!(bh, base_h, "broadcasting must not change the match");
        let results: Vec<(WatchResult, u64)> = watchers.into_iter().map(|w| w.join().unwrap()).collect();
        assert_eq!(results.len(), 20);
        for (i, (r, _)) in results.iter().enumerate() {
            assert_eq!(r.hash, bh, "relay observer {i} ended on another hash");
            assert_eq!(r.tick, hs.tick_limit, "relay observer {i} stopped early");
        }
        let late_joins: Vec<u64> = results[15..].iter().map(|(_, j)| *j).collect();
        assert!(late_joins.iter().all(|&j| j >= total_turns / 3), "late watchers caught up {late_joins:?}");

        let fmt = |s: &[Duration]| format!("p50 {:.3} ms, p95 {:.3} ms", percentile(s, 0.5), percentile(s, 0.95));
        eprintln!(
            "phase 73 turn latency: no relay host {} / client {}; 20 relay observers host {} / client {}",
            fmt(&base_hs),
            fmt(&base_cs),
            fmt(&bhs),
            fmt(&bcs)
        );
        // The relay adds no wait on the turn path. The two matches run one after the other, so
        // on a machine whose load changes in between (other tests, other builds) their
        // latencies are not comparable: the comparison is a wall-clock budget.
        for (with, without) in [(&bhs, &base_hs), (&bcs, &base_cs)] {
            let (w50, b50) = (percentile(with, 0.5), percentile(without, 0.5));
            crate::test_support::wall_clock_budget(w50 <= b50 * 3.0 + 1.0, || {
                format!("turn latency p50 {w50:.3} ms with relay vs {b50:.3} ms without")
            });
        }
    }

    /// The hashes travelling in the feed are really checked: a relay observer fed a bundle
    /// whose player hash was altered stops with a desync report at that turn.
    #[test]
    fn relay_observers_verify_the_player_hashes_of_every_bundle() {
        let hs = handshake(7375, 600);
        let dir = std::env::temp_dir().join(format!("farust_bcast_verify_{}", std::process::id()));
        let cfg = crate::rendezvous::ReplayStoreConfig { dir: dir.clone(), ..Default::default() };
        let rv = crate::rendezvous::RendezvousServer::bind_with_replays("127.0.0.1:0", cfg).unwrap();
        let rv_addr = rv.local_addr().to_string();
        let (code_tx, code_rx) = mpsc::channel();
        let hs_m = hs.clone();
        let players = std::thread::spawn(move || tcp_match(&hs_m, Some((rv_addr, code_tx))));
        let (code, _) = code_rx.recv_timeout(Duration::from_secs(20)).unwrap();
        let (mut obs, ohs) = RelayObserver::watch(&rv.local_addr().to_string(), &code).unwrap();
        let mut feed = VecDeque::new();
        while let Some(b) = obs.next_bundle().unwrap() {
            feed.push_back(b);
        }
        let (hh, _, _, _) = players.join().unwrap();
        assert!(feed.len() as u64 >= hs.tick_limit / TURN_TICKS, "short feed: {} bundles", feed.len());

        let run = |feed: VecDeque<TurnBundle>| {
            let mut w = world(&ohs);
            let mut core = LockstepCore::from_handshake(&w, &ohs);
            core.dump_dir = Some(dir.join("desyncs"));
            run_watch_headless(&mut Recorded(feed), &mut core, &mut w, ohs.tick_limit)
        };
        assert_eq!(run(feed.clone()).unwrap().hash, hh);
        let mut bad = feed;
        bad[100].hashes[1].1 ^= 1;
        let err = run(bad).unwrap_err();
        assert!(err.contains("LOCKSTEP DESYNC at turn 100"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 107: every peer's broadcast handshake of one match maps to one policy
    /// fingerprint (host and clients differ only in fields the normalization resets); another
    /// seed is another match.
    #[test]
    fn every_peer_of_a_match_shares_one_policy_fingerprint() {
        use crate::rendezvous::match_fingerprint;
        let hs = handshake(7, 600);
        let fp = |h: &Handshake| match_fingerprint(&encode_handshake(&broadcast_handshake(h)));
        let mut client = hs.clone();
        client.assigned_army = 1;
        let mut rejoiner = hs.clone();
        (rejoiner.assigned_army, rejoiner.join_turn, rejoiner.observers) = (3, 400, 2);
        assert_eq!(fp(&hs), fp(&client));
        assert_eq!(fp(&hs), fp(&rejoiner));
        assert_ne!(fp(&hs), fp(&handshake(8, 600)));
        assert_eq!(encode_handshake(&broadcast_handshake(&client)), encode_handshake(&broadcast_handshake(&hs)));
    }

    /// A broadcast whose rendezvous dies mid-match stops; the players finish undisturbed.
    #[test]
    fn a_dead_rendezvous_only_stops_the_broadcast() {
        let hs = handshake(7374, 900);
        let rv_addr = crate::rendezvous::dead_broadcast_server().to_string();
        let up = Broadcaster::start(&rv_addr, &hs, Duration::from_secs(300)).unwrap();
        let stats = up.stats();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let hs_host = hs.clone();
        let host = std::thread::spawn(move || {
            let host = LockstepHost::accept_players_with_mods(listener, &hs_host, &[], &mut |_, _| {}).unwrap();
            let mut t = Broadcasting::new(host, up);
            let mut w = world(&hs_host);
            let mut core = LockstepCore::from_handshake(&w, &hs_host);
            let h = run_headless(&mut t, &mut core, &mut w, hs_host.tick_limit).unwrap();
            (h, t.broadcaster().finish(Duration::from_secs(10)))
        });
        let (mut c, chs) = LockstepClient::connect_retry(&addr, Duration::from_secs(10)).unwrap();
        let mut w = world(&chs);
        let mut core = LockstepCore::from_handshake(&w, &chs);
        let ch = run_headless(&mut c, &mut core, &mut w, chs.tick_limit).unwrap();
        let (hh, finished) = host.join().unwrap();
        assert_eq!(hh, ch);
        assert!(!finished && stats.failed.load(Ordering::Relaxed), "the dead upload must be noticed");
    }
}
