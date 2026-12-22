//! Launcher plan phases 6b / 6c for `farust dedicated`: advertise the waiting match at the
//! rendezvous, and close a match nobody joins.
//!
//! * [`IdleWatch`]: a waiting match without any client closes after [`IDLE_CLOSE`] (owner
//!   decision: 10 minutes). It reads the time from a [`Clock`], so a test drives it with a fake
//!   one. Once a client has joined the match is no longer idle, whatever happens later.
//! * [`FillWatch`]: a match with at least one client but not all of them closes after
//!   [`FILL_CLOSE`], counted from the first client; the waiting clients are told why.
//! * [`SlotReporter`]: registers this match's slot at the rendezvous when the server starts,
//!   repeats it every [`HEARTBEAT`] and whenever the joined count changes, and withdraws it
//!   (registers an empty list) when the match is full, over, or closed for idleness. Failures to
//!   reach the rendezvous are reported once and retried; they never stop the match.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::rendezvous::{self, GameVersion, SlotInfo};

/// A waiting match without clients is closed after this long.
pub const IDLE_CLOSE: Duration = Duration::from_secs(10 * 60);
/// A match that has a client but not all of them is closed after this long (counted from the
/// first client; `--fill-timeout`, 0 = never).
pub const FILL_CLOSE: Duration = Duration::from_secs(180);
pub use crate::rendezvous::SLOT_HEARTBEAT as HEARTBEAT;

/// Milliseconds since an arbitrary start.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
}

/// The real clock.
pub struct SystemClock(Instant);

impl SystemClock {
    pub fn new() -> Self {
        Self(Instant::now())
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleState {
    /// Nobody has joined yet and the time is not up.
    Waiting,
    /// At least one client joined: the match runs its course.
    Active,
    /// Nobody joined within the limit: close the match and free its slot.
    Expired,
}

/// Decides whether a waiting match is still worth keeping.
pub struct IdleWatch<C: Clock> {
    clock: C,
    started_ms: u64,
    limit_ms: u64,
    seen_client: bool,
}

impl<C: Clock> IdleWatch<C> {
    /// Starts counting now. `limit` of zero never expires.
    pub fn start(clock: C, limit: Duration) -> Self {
        let started_ms = clock.now_ms();
        Self { clock, started_ms, limit_ms: limit.as_millis() as u64, seen_client: false }
    }

    /// `joined` is the number of clients connected right now.
    pub fn poll(&mut self, joined: usize) -> IdleState {
        if joined > 0 {
            self.seen_client = true;
        }
        if self.seen_client {
            IdleState::Active
        } else if self.limit_ms != 0 && self.clock.now_ms().saturating_sub(self.started_ms) >= self.limit_ms {
            IdleState::Expired
        } else {
            IdleState::Waiting
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillState {
    /// No client yet (the [`IdleWatch`] applies), or the time is not up.
    Waiting,
    /// Every seat is taken: the match starts.
    Full,
    /// Some clients are here, the rest did not come in time: close the match.
    Expired,
}

/// Decides whether a partly filled match is still worth waiting for.
pub struct FillWatch<C: Clock> {
    clock: C,
    limit_ms: u64,
    first_client_ms: Option<u64>,
    capacity: usize,
}

impl<C: Clock> FillWatch<C> {
    /// `limit` of zero never expires.
    pub fn start(clock: C, limit: Duration, capacity: usize) -> Self {
        Self { clock, limit_ms: limit.as_millis() as u64, first_client_ms: None, capacity }
    }

    /// `joined` is the number of clients connected right now.
    pub fn poll(&mut self, joined: usize) -> FillState {
        if joined >= self.capacity {
            return FillState::Full;
        }
        if joined > 0 && self.first_client_ms.is_none() {
            self.first_client_ms = Some(self.clock.now_ms());
        }
        match self.first_client_ms {
            Some(t) if self.limit_ms != 0 && self.clock.now_ms().saturating_sub(t) >= self.limit_ms => {
                FillState::Expired
            }
            _ => FillState::Waiting,
        }
    }
}

/// What the waiting clients are told when the fill limit runs out.
pub fn fill_close_reason(limit: Duration, joined: usize, capacity: usize) -> String {
    format!(
        "This match was closed: only {joined} of {capacity} players arrived within {} seconds. Please look for another match.",
        limit.as_secs()
    )
}

/// Where and how this server advertises its match.
#[derive(Debug, Clone)]
pub struct SlotConfig {
    pub rendezvous: String,
    pub key: String,
    pub server_id: String,
    /// `host:port` clients connect to.
    pub advertise: String,
    pub map_id: String,
    /// Clients the match needs.
    pub capacity: u8,
}

struct Shared {
    joined: AtomicUsize,
    /// `Some(open)`: keep the slot listed; `false` once it must be withdrawn.
    open: AtomicBool,
    stop: AtomicBool,
    wake: (Mutex<bool>, Condvar),
}

/// Background registration of one match slot.
pub struct SlotReporter {
    cfg: SlotConfig,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

fn publish(cfg: &SlotConfig, joined: usize, open: bool) -> Result<usize, String> {
    let slots = if open {
        vec![SlotInfo {
            addr: cfg.advertise.clone(),
            map_id: cfg.map_id.clone(),
            capacity: cfg.capacity,
            joined: joined.min(cfg.capacity as usize) as u8,
        }]
    } else {
        Vec::new()
    };
    rendezvous::register_slots(&cfg.rendezvous, &cfg.key, &cfg.server_id, GameVersion::LOCAL, &slots, CONNECT_TIMEOUT)
}

impl SlotReporter {
    /// Registers the slot (a failure is reported, not fatal: the heartbeat retries).
    pub fn start(cfg: SlotConfig) -> Self {
        let shared = Arc::new(Shared {
            joined: AtomicUsize::new(0),
            open: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            wake: (Mutex::new(false), Condvar::new()),
        });
        match publish(&cfg, 0, true) {
            Ok(_) => println!("rendezvous {}: slot {} listed", cfg.rendezvous, cfg.advertise),
            Err(e) => eprintln!("rendezvous {}: cannot list the slot yet ({e}); retrying", cfg.rendezvous),
        }
        let (c, sh) = (cfg.clone(), shared.clone());
        let thread = std::thread::spawn(move || {
            let mut failing = false;
            loop {
                {
                    let (lock, cv) = &sh.wake;
                    let g = lock.lock().unwrap_or_else(|p| p.into_inner());
                    let (mut g, _) =
                        cv.wait_timeout_while(g, HEARTBEAT, |woken| !*woken).unwrap_or_else(|p| p.into_inner());
                    *g = false;
                }
                if sh.stop.load(Ordering::Relaxed) {
                    return;
                }
                let joined = sh.joined.load(Ordering::Relaxed);
                let open = sh.open.load(Ordering::Relaxed) && joined < c.capacity as usize;
                match publish(&c, joined, open) {
                    Ok(_) => failing = false,
                    Err(e) if !failing => {
                        failing = true;
                        eprintln!("rendezvous {}: slot update failed ({e}); retrying", c.rendezvous);
                    }
                    Err(_) => {}
                }
            }
        });
        Self { cfg, shared, thread: Some(thread) }
    }

    /// Tells the reporter how many clients are connected (publishes soon).
    pub fn set_joined(&self, joined: usize) {
        self.shared.joined.store(joined, Ordering::Relaxed);
        let (lock, cv) = &self.shared.wake;
        *lock.lock().unwrap_or_else(|p| p.into_inner()) = true;
        cv.notify_all();
    }

    /// Withdraws the slot now (the match is over or closed) and stops the heartbeat.
    pub fn close(&mut self) {
        self.shared.open.store(false, Ordering::Relaxed);
        self.shared.stop.store(true, Ordering::Relaxed);
        let (lock, cv) = &self.shared.wake;
        *lock.lock().unwrap_or_else(|p| p.into_inner()) = true;
        cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        if let Err(e) = publish(&self.cfg, 0, false) {
            eprintln!("rendezvous {}: could not withdraw the slot ({e}); it expires by itself", self.cfg.rendezvous);
        }
    }
}

impl Drop for SlotReporter {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    /// A clock the test moves by hand.
    #[derive(Clone, Default)]
    struct FakeClock(Arc<AtomicU64>);
    impl FakeClock {
        fn advance(&self, d: Duration) {
            self.0.fetch_add(d.as_millis() as u64, Ordering::Relaxed);
        }
    }
    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn a_match_without_clients_closes_after_ten_minutes() {
        let clock = FakeClock::default();
        let mut w = IdleWatch::start(clock.clone(), IDLE_CLOSE);
        assert_eq!(w.poll(0), IdleState::Waiting);
        clock.advance(Duration::from_secs(9 * 60 + 59));
        assert_eq!(w.poll(0), IdleState::Waiting, "one second short");
        clock.advance(Duration::from_secs(1));
        assert_eq!(w.poll(0), IdleState::Expired);
        assert_eq!(w.poll(0), IdleState::Expired, "stays expired");
    }

    #[test]
    fn a_client_keeps_the_match_open_even_if_it_leaves_again() {
        let clock = FakeClock::default();
        let mut w = IdleWatch::start(clock.clone(), IDLE_CLOSE);
        clock.advance(Duration::from_secs(5 * 60));
        assert_eq!(w.poll(1), IdleState::Active);
        clock.advance(Duration::from_secs(60 * 60));
        assert_eq!(w.poll(0), IdleState::Active, "the match was joined; the limit no longer applies");
    }

    #[test]
    fn a_partly_filled_match_closes_after_the_fill_limit_from_the_first_client() {
        let clock = FakeClock::default();
        let mut w = FillWatch::start(clock.clone(), FILL_CLOSE, 2);
        clock.advance(Duration::from_secs(3600));
        assert_eq!(w.poll(0), FillState::Waiting, "no client: the idle limit applies, not this one");
        assert_eq!(w.poll(1), FillState::Waiting, "the clock starts with the first client");
        clock.advance(Duration::from_secs(179));
        assert_eq!(w.poll(1), FillState::Waiting, "one second short");
        clock.advance(Duration::from_secs(1));
        assert_eq!(w.poll(1), FillState::Expired);
        assert_eq!(FillWatch::start(clock.clone(), FILL_CLOSE, 2).poll(2), FillState::Full);
    }

    #[test]
    fn a_full_match_or_a_zero_fill_limit_never_closes() {
        let clock = FakeClock::default();
        let mut w = FillWatch::start(clock.clone(), FILL_CLOSE, 2);
        assert_eq!(w.poll(1), FillState::Waiting);
        clock.advance(Duration::from_secs(600));
        assert_eq!(w.poll(2), FillState::Full, "filled in time or not, a full match starts");
        let mut never = FillWatch::start(clock.clone(), Duration::ZERO, 3);
        assert_eq!(never.poll(1), FillState::Waiting);
        clock.advance(Duration::from_secs(24 * 3600));
        assert_eq!(never.poll(2), FillState::Waiting);
    }

    #[test]
    fn closing_a_partly_filled_match_frees_its_slot_at_the_rendezvous() {
        let key = "slot-key-for-tests-0123456789";
        let (mut srv, dir) = rendezvous::test_server_with_slot_key("dedfillclose", key);
        let rv = srv.local_addr().to_string();
        let mut rep = SlotReporter::start(SlotConfig {
            rendezvous: rv.clone(),
            key: key.into(),
            server_id: "test-7002".into(),
            advertise: "127.0.0.1:7002".into(),
            map_id: "SCMP_001".into(),
            capacity: 2,
        });
        // The fill limit (here 1 s of fake time) runs out.
        let clock = FakeClock::default();
        let limit = Duration::from_secs(1);
        let mut watch = FillWatch::start(clock.clone(), limit, 2);
        assert_eq!(watch.poll(1), FillState::Waiting);
        clock.advance(limit);
        assert_eq!(watch.poll(1), FillState::Expired);
        rep.close();
        assert!(fill_close_reason(limit, 1, 2).contains("only 1 of 2 players arrived within 1 seconds"));
        let e = rendezvous::request_server_slot(&rv, GameVersion::LOCAL, Duration::from_secs(5)).unwrap_err();
        assert!(e.contains("no server match") || e.contains("full"), "{e}");
        srv.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_zero_limit_never_closes() {
        let clock = FakeClock::default();
        let mut w = IdleWatch::start(clock.clone(), Duration::ZERO);
        clock.advance(Duration::from_secs(24 * 3600));
        assert_eq!(w.poll(0), IdleState::Waiting);
    }

    #[test]
    fn closing_an_idle_match_frees_its_slot_at_the_rendezvous() {
        let key = "slot-key-for-tests-0123456789";
        let (mut srv, dir) = rendezvous::test_server_with_slot_key("dedslot", key);
        let rv = srv.local_addr().to_string();
        let clock = FakeClock::default();
        let mut watch = IdleWatch::start(clock.clone(), IDLE_CLOSE);
        let mut rep = SlotReporter::start(SlotConfig {
            rendezvous: rv.clone(),
            key: key.into(),
            server_id: "test-7000".into(),
            advertise: "127.0.0.1:7000".into(),
            map_id: "SCMP_001".into(),
            capacity: 2,
        });
        // Listed while it waits.
        assert_eq!(watch.poll(0), IdleState::Waiting);
        // Ten minutes pass with nobody joining: the server closes the match.
        clock.advance(IDLE_CLOSE);
        assert_eq!(watch.poll(0), IdleState::Expired);
        rep.close();
        let e = rendezvous::request_server_slot(&rv, GameVersion::LOCAL, Duration::from_secs(5)).unwrap_err();
        assert!(e.contains("no server match") || e.contains("full"), "{e}");
        srv.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_listed_slot_is_handed_out_until_the_match_fills() {
        let key = "slot-key-for-tests-0123456789";
        let (mut srv, dir) = rendezvous::test_server_with_slot_key("dedfill", key);
        let rv = srv.local_addr().to_string();
        let mut rep = SlotReporter::start(SlotConfig {
            rendezvous: rv.clone(),
            key: key.into(),
            server_id: "test-7001".into(),
            advertise: "127.0.0.1:7001".into(),
            map_id: "SCMP_001".into(),
            capacity: 2,
        });
        let t = Duration::from_secs(5);
        assert_eq!(rendezvous::request_server_slot(&rv, GameVersion::LOCAL, t).unwrap().addr, "127.0.0.1:7001");
        assert_eq!(rendezvous::request_server_slot(&rv, GameVersion::LOCAL, t).unwrap().addr, "127.0.0.1:7001");
        assert!(rendezvous::request_server_slot(&rv, GameVersion::LOCAL, t).is_err(), "two seats, two clients");
        rep.close();
        srv.shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }
}
