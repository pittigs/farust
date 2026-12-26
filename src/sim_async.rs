//! Issue #39: sim ticks off the frame thread.
//!
//! The window loop used to run `PlaySession::step_sim` inside `about_to_wait`, so a tick
//! that costs 15–35 ms (path solves late in a match) made that frame late. Here the tick runs
//! on one persistent worker thread while the frame thread keeps drawing:
//!
//! * The worker owns the **authoritative world** `S` while it steps. Between ticks `S` sits
//!   in [`SimAsync`] (the "shadow"). The frame thread draws, picks and plays audio from
//!   `PlaySession::world`, a **render copy** `R` the worker cloned from `S` right after its
//!   last step. Between ticks `R` and `S` hold the same simulation state.
//! * The frame thread changes `R` in two ways only: `world.issue` (commands go to
//!   `pending`, which the next job moves into `S` before the AI thinks, the order
//!   `step_sim` uses) and draining the render-side event queues (the worker drains `S`'s
//!   after the copy, so each copy carries the events of its own ticks once). Anything else
//!   that changes the world (save load, replay seek, a rejoin catch-up burst, any
//!   synchronous `step_sim`) invalidates the shadow; the next job starts from a fresh copy
//!   of `R`.
//! * A job runs `k` ticks exactly as `step_sim` does in single player (AI think, record the
//!   pending commands, step, achievements, score sampling, checkpoint hashes), in replay
//!   playback (the replay's commands of each tick, step, score sampling) or in lockstep
//!   multiplayer. The per-tick bookkeeping that needs every intermediate world runs on the
//!   worker; the UI-side reactions (alerts, notifications, selection pruning, order markers)
//!   run once on the frame thread when the result is installed.
//! * Lockstep (host, client, dedicated-server client, spectator): `step_session` is split
//!   around the step. The frame thread runs the network pump, chat, the local commands and
//!   the turn start (bundle controls, the bundle's commands into `R.pending`) under the
//!   network lock (`NetHandle::step_session_begin`); the worker runs the shared AI slots,
//!   the step and the hash ([`NetStep`]); the frame thread then does the turn end (hash
//!   trail, packets) in `step_session_finish`. A lockstep job never crosses a turn end, so
//!   packets are built only where the world on screen is the turn's end state; it runs one
//!   tick while the F1 assist AI decides for the local army (every tick, on the frame thread).
//! * The AI roster works the same way: the worker's AIs are authoritative and
//!   `PlaySession::ais` is a copy the worker makes after each job, so saves, the Nemesis
//!   handoff and the HUD read the roster of the tick on screen while the next job runs.
//!   `set_ais` and `F1` wait for the job, change the frame copy and drop the worker's
//!   (`SimAsync::invalidate_ais`); the next job starts from the frame copy.
//! * Commands issued while a job is in flight stay in `R.pending`, are carried over to the
//!   new render copy and enter the next job: the tick they apply on is the one they would
//!   have applied on before (the old loop could not even read input during a tick).
//! * [`crate::interp::SimClock`] accrues frame time as before; a job of every whole tick due
//!   (at most 8, the old per-frame cap) starts when no job is running. While it runs, `alpha`
//!   holds at `1.0` (the last completed tick, as during a lockstep stall). Debt is bounded
//!   (`SimClock::begin_steps`), so an overloaded machine runs the sim flat out on the worker
//!   and the game slows down instead of queueing ticks.
//!
//! Still in the frame: the synchronized-pause null turns (`step_sim` while net-paused, no
//! step), a rejoin catch-up burst, replay seeks and `FARUST_SIM_INLINE=1`. See
//! `docs/issue-39/README.md`.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Instant;

use crate::achievements::Tracker;
use crate::interp::{ClockAdvance, RenderInterp, SimClock};
use crate::net::NetStep;
use crate::play::PlaySession;
use crate::savegame::MatchRecorder;
use crate::skirmish::{ArmyId, Command, Skirmish};
use crate::skirmish_ai::ScriptedAi;
use crate::stats::ScoreSampler;

/// Whether the window loop runs ticks on the worker (`FARUST_SIM_INLINE=1` keeps the old
/// in-frame path, for comparisons and as an escape hatch).
pub fn off_thread_enabled() -> bool {
    std::env::var_os("FARUST_SIM_INLINE").is_none_or(|v| v.is_empty() || v == "0")
}

/// What a job runs per tick.
enum JobKind {
    /// Single player / local spectate: AI armies think, then the tick is recorded and stepped.
    Play { record: bool },
    /// Replay playback: the replay's commands of each tick (one list per step).
    Replay(Vec<Vec<(ArmyId, Command)>>),
    /// Lockstep multiplayer: the step of one lockstep tick (`NetHandle::step_session_begin`
    /// ran on the frame thread, `step_session_finish` runs there after the install).
    Net { step: Box<NetStep>, before: u64 },
}

/// One batch of ticks for the worker.
struct TickJob {
    world: Box<Skirmish>,
    kind: JobKind,
    /// Commands the frame thread issued since the last job (`R.pending`), issued first.
    first: Vec<(ArmyId, Command)>,
    ais: Vec<ScriptedAi>,
    /// Score sampler and achievements, observed per tick.
    stats: Option<ScoreSampler>,
    achievements: Option<Tracker>,
    steps: u32,
    /// Scratch interpolation state captured before the last step of a multi-step job.
    capture: Option<RenderInterp>,
}

/// A finished job.
struct TickDone {
    /// `S` after the job (stays with [`SimAsync`] as the next shadow).
    world: Box<Skirmish>,
    /// Copy of `S` for the frame thread (`R`).
    render: Box<Skirmish>,
    ais: Vec<ScriptedAi>,
    /// Copy of `ais` for the frame thread (saves, the Nemesis handoff, the adaptive-AI
    /// overlay read the roster while the next job runs).
    ais_copy: Vec<ScriptedAi>,
    stats: Option<ScoreSampler>,
    achievements: Option<Tracker>,
    /// The lockstep step and the tick it started from (multiplayer jobs).
    net: Option<(Box<NetStep>, u64)>,
    /// `(tick, army, command)` of every command applied (single player with a recorder).
    applied: Vec<(u64, ArmyId, Command)>,
    /// `(tick, state hash)` at checkpoint ticks (single player with a recorder).
    checkpoints: Vec<(u64, u64)>,
    steps: u32,
    capture: Option<RenderInterp>,
    /// Wall time of each step (telemetry, `play-perf`).
    step_ms: Vec<f64>,
    /// Wall time of the render copy.
    copy_ms: f64,
}

enum ToWorker {
    Job(Box<TickJob>),
    /// An old render copy: freed off the frame thread.
    Drop(Box<Skirmish>),
}

type FromWorker = Result<Box<TickDone>, Box<dyn Any + Send>>;

struct Worker {
    tx: Sender<ToWorker>,
    rx: Receiver<FromWorker>,
}

impl Worker {
    fn spawn() -> Option<Self> {
        let (tx, jobs) = mpsc::channel::<ToWorker>();
        let (done, rx) = mpsc::channel::<FromWorker>();
        std::thread::Builder::new()
            .name("farust-sim".into())
            // The sim ran on the main thread (8 MiB) before; give it room (address space only).
            .stack_size(64 << 20)
            .spawn(move || {
                while let Ok(msg) = jobs.recv() {
                    match msg {
                        ToWorker::Drop(w) => drop(w),
                        ToWorker::Job(job) => {
                            let r = catch_unwind(AssertUnwindSafe(|| run_job(*job))).map(Box::new);
                            if done.send(r).is_err() {
                                return;
                            }
                        }
                    }
                }
            })
            .ok()?;
        Some(Self { tx, rx })
    }
}

/// The worker side: `steps` ticks of `step_sim` (single player or replay), then the copy.
fn run_job(mut job: TickJob) -> TickDone {
    let mut world = job.world;
    let mut applied = Vec::new();
    let mut checkpoints = Vec::new();
    let mut step_ms = Vec::with_capacity(job.steps as usize);
    let mut replay_ticks = match &mut job.kind {
        JobKind::Replay(v) => std::mem::take(v).into_iter(),
        JobKind::Play { .. } | JobKind::Net { .. } => Vec::new().into_iter(),
    };
    let mut net = None;
    let mut done = 0u32;
    if matches!(job.kind, JobKind::Net { .. })
        && let JobKind::Net { mut step, before } = std::mem::replace(&mut job.kind, JobKind::Play { record: false })
    {
        // Lockstep ticks of one turn: the bundle's commands (moved from the render copy),
        // then `LockstepCore::tick`'s step per tick; score and achievements per tick as
        // `session_post_tick` feeds them.
        let t0 = Instant::now();
        {
            let _p = crate::profiler::scope("sim.step_sim");
            for (a, c) in std::mem::take(&mut job.first) {
                world.issue(a, c);
            }
            let last = job.steps.max(1) - 1;
            let (capture, stats, achievements) = (&mut job.capture, &mut job.stats, &mut job.achievements);
            step.run_with(
                &mut world,
                |i, w| {
                    if i == last
                        && let Some(c) = capture.as_mut()
                    {
                        c.capture_before_step(w);
                    }
                },
                |w, cmds| {
                    let mut counts = Vec::new();
                    for (_, a, c) in cmds {
                        crate::savegame::bump(&mut counts, *a);
                        if let Some(t) = achievements.as_mut() {
                            t.command(*a, c);
                        }
                    }
                    if let Some(t) = achievements.as_mut() {
                        t.observe(w);
                    }
                    if let Some(st) = stats.as_mut() {
                        st.observe(w, &counts);
                    }
                },
            );
        }
        done = step.ticks_run();
        let per = t0.elapsed().as_secs_f64() * 1000.0 / f64::from(done.max(1));
        step_ms.extend(std::iter::repeat_n(per, done as usize));
        net = Some((step, before));
        job.steps = 0;
    }
    for i in 0..job.steps {
        // `step_sim` returns early once the match has a result.
        if world.result().is_some() {
            break;
        }
        let t0 = Instant::now();
        let _p = crate::profiler::scope("sim.step_sim");
        if i + 1 == job.steps
            && let Some(c) = job.capture.as_mut()
        {
            // The window loop captured the pre-step state before the last step of a frame.
            c.capture_before_step(&world);
        }
        if i == 0 {
            for (a, c) in std::mem::take(&mut job.first) {
                world.issue(a, c);
            }
        }
        let counts = match job.kind {
            JobKind::Replay(_) => {
                let mut counts = Vec::new();
                for (a, c) in replay_ticks.next().unwrap_or_default() {
                    world.issue(a, c);
                    crate::stats::count_action(&mut counts, a);
                }
                counts
            }
            JobKind::Net { .. } => unreachable!("lockstep jobs step above"),
            JobKind::Play { record } => {
                {
                    let _p = crate::profiler::scope("ai.think");
                    for ai in &mut job.ais {
                        ai.think(&mut world);
                    }
                }
                // `PlaySession::step_recorded`.
                let t = world.tick();
                let mut counts = Vec::new();
                if record {
                    for (a, c) in world.pending_view() {
                        applied.push((t, *a, c.clone()));
                        crate::savegame::bump(&mut counts, *a);
                    }
                }
                if let Some(tr) = job.achievements.as_mut() {
                    for (a, c) in world.pending_view() {
                        tr.command(*a, c);
                    }
                }
                counts
            }
        };
        world.step();
        if let JobKind::Play { record } = job.kind {
            if let Some(tr) = job.achievements.as_mut() {
                tr.observe(&world);
            }
            let t = world.tick();
            if record && MatchRecorder::is_checkpoint_tick(t) {
                checkpoints.push((t, world.state_hash()));
            }
        }
        if let Some(st) = job.stats.as_mut() {
            st.observe(&world, &counts);
        }
        done += 1;
        drop(_p);
        step_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let t_copy = Instant::now();
    let render = {
        let _p = crate::profiler::scope("sim.render_copy");
        Box::new((*world).clone())
    };
    let ais_copy = job.ais.clone();
    // The copy carries this job's events; `S` starts the next job with empty queues, as the
    // render-side drains left them before.
    let _ = world.drain_events();
    let _ = world.drain_audio_events();
    let copy_ms = t_copy.elapsed().as_secs_f64() * 1000.0;
    TickDone {
        world,
        render,
        ais: job.ais,
        ais_copy,
        stats: job.stats,
        achievements: job.achievements,
        net,
        applied,
        checkpoints,
        steps: done,
        capture: job.capture,
        step_ms,
        copy_ms,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Play,
    Replay,
    Net,
}

struct InFlight {
    requested: u32,
    from_tick: u64,
    mode: Mode,
}

/// Per-session state of the off-thread sim driver (see the module docs).
pub struct SimAsync {
    /// Off for headless callers and tests that clone sessions; the window loop turns it on.
    pub enabled: bool,
    /// Tests: a frame waits for the running job instead of polling, so every job lands on
    /// the frame after the one that started it (a deterministic schedule).
    pub(crate) wait_for_jobs: bool,
    worker: Option<Worker>,
    worker_failed: bool,
    /// `S` between jobs, `None` while a job runs or after an invalidation.
    shadow: Option<Box<Skirmish>>,
    /// The authoritative AI roster between jobs (`PlaySession::ais` holds a copy of it, so
    /// frame-side readers always see the roster of the tick on screen); `None` after an
    /// invalidation (the next job takes a copy of `PlaySession::ais`).
    shadow_ais: Option<Vec<ScriptedAi>>,
    inflight: Option<InFlight>,
    scratch: Option<RenderInterp>,
    /// The render copy replaced by the last install, freed on the worker after the next
    /// dispatch (so freeing it never delays a job).
    discard: Option<Box<Skirmish>>,
    /// `(requested, done, from_tick, to_tick)` of a job installed by [`PlaySession::finish_sim_job`]
    /// (no clock at hand there); settled by the next [`PlaySession::drive_sim`].
    unsettled: Option<(u32, u32, u64, u64)>,
    /// Statistics of the last finished job (`play-perf`, telemetry).
    pub last_step_ms: Vec<f64>,
    pub last_copy_ms: f64,
    /// Render copies made on the frame thread (first job, after an invalidation).
    pub frame_copies: u64,
}

impl Default for SimAsync {
    fn default() -> Self {
        Self {
            enabled: false,
            wait_for_jobs: false,
            worker: None,
            worker_failed: false,
            shadow: None,
            shadow_ais: None,
            inflight: None,
            scratch: None,
            discard: None,
            unsettled: None,
            last_step_ms: Vec::new(),
            last_copy_ms: 0.0,
            frame_copies: 0,
        }
    }
}

/// A cloned session is a plain synchronous copy (no worker, no shadow).
impl Clone for SimAsync {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for SimAsync {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimAsync")
            .field("enabled", &self.enabled)
            .field("in_flight", &self.inflight.is_some())
            .field("shadow", &self.shadow.as_ref().map(|w| w.tick()))
            .finish()
    }
}

impl SimAsync {
    /// A job is running on the worker.
    pub fn in_flight(&self) -> bool {
        self.inflight.is_some()
    }

    /// The world was changed outside a job: the next job starts from a fresh copy.
    pub fn invalidate(&mut self) {
        self.shadow = None;
        self.shadow_ais = None;
    }

    /// `PlaySession::ais` was changed outside a job (`set_ais`, `F1`): the next job takes a
    /// copy of it.
    pub fn invalidate_ais(&mut self) {
        self.shadow_ais = None;
    }
}

/// Result of one frame of [`PlaySession::drive_sim`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SimDrive {
    /// Steps installed this frame (the old loop's `ClockAdvance::steps`).
    pub steps: u32,
    pub discontinuity: bool,
    /// A job is running on the worker after this frame.
    pub in_flight: bool,
    /// The steps ran inline on this thread (loading, no worker, or `FARUST_SIM_INLINE=1`).
    pub inline: bool,
}

impl From<ClockAdvance> for SimDrive {
    fn from(a: ClockAdvance) -> Self {
        Self { steps: a.steps, discontinuity: a.discontinuity, in_flight: false, inline: true }
    }
}

impl PlaySession {
    /// Whether the off-thread driver can take this session's ticks right now.
    fn sim_async_capable(&self) -> bool {
        self.sim_async.enabled && !self.sim_async.worker_failed && !self.loading()
    }

    /// Issue #39: one frame of the window loop's sim. `active` is `sim_active()` (a running
    /// job still finishes and installs while paused). `on_step(ms)` is called per step.
    pub fn drive_sim(&mut self, clock: &mut SimClock, dt: f64, active: bool, mut on_step: impl FnMut(f64)) -> SimDrive {
        if !self.sim_async_capable() && !self.sim_async.in_flight() {
            // The old path: the due steps run here, inside this frame.
            self.sim_async.invalidate();
            if !active {
                return SimDrive { inline: true, ..SimDrive::default() };
            }
            let speed = self.speed;
            let tick = self.world.tick();
            let adv = clock.advance(dt, speed, true, tick, |_before, last| {
                if last {
                    self.interp.borrow_mut().capture_before_step(&self.world);
                }
                let t = Instant::now();
                {
                    let _p = crate::profiler::scope("sim.step_sim");
                    self.step_sim();
                }
                on_step(t.elapsed().as_secs_f64() * 1000.0);
                self.world.tick()
            });
            return adv.into();
        }
        clock.accrue(dt, self.speed, active);
        let mut out = SimDrive::default();
        if let Some((req, done, from, to)) = self.sim_async.unsettled.take() {
            let adv = clock.finish_steps(req, done, from, to);
            out.steps = adv.steps;
            out.discontinuity = adv.discontinuity;
        }
        if self.sim_async.in_flight() {
            let wait = self.sim_async.wait_for_jobs;
            let msg = match self.sim_async.worker.as_ref() {
                Some(w) if wait => Some(w.rx.recv().expect("sim worker thread exited")),
                Some(w) => match w.rx.try_recv() {
                    Ok(m) => Some(m),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => panic!("sim worker thread exited"),
                },
                None => panic!("sim worker thread missing"),
            };
            match msg {
                None => {
                    out.in_flight = true;
                    return out;
                }
                Some(Err(panic)) => resume_unwind(panic),
                Some(Ok(done)) => {
                    let (req, n, from, to) = self.install_job(*done);
                    for ms in &self.sim_async.last_step_ms {
                        on_step(*ms);
                    }
                    let adv = clock.finish_steps(req, n, from, to);
                    out.steps += adv.steps;
                    out.discontinuity |= adv.discontinuity;
                }
            }
        }
        if active && self.sim_async_capable() && self.world.result().is_none() {
            // A lockstep job stays inside one turn (bundles and packets at turn boundaries).
            let per_job = match self.net.clone() {
                Some(net) => net.job_ticks(self),
                None => u32::MAX,
            };
            let due = clock.begin_steps(per_job);
            if due > 0 {
                let t0 = self.world.tick();
                out.in_flight = self.dispatch_job(due);
                if !out.in_flight {
                    // Nothing started (a lockstep stall or pause, the replay's end, no worker):
                    // what `advance` does when `step_sim` returns without a step. A rejoin
                    // catch-up stepped the world inline: a discontinuity.
                    let adv = clock.finish_steps(due, 0, t0, self.world.tick());
                    out.steps += adv.steps;
                    out.discontinuity |= adv.discontinuity;
                }
            }
        }
        if let (Some(old), Some(w)) = (self.sim_async.discard.take(), self.sim_async.worker.as_ref()) {
            let _ = w.tx.send(ToWorker::Drop(old));
        }
        out
    }

    /// Waits for a running job and installs it, for operations that need the authoritative
    /// AI state or replace the world (`F1`, replay seek). The clock is settled by the next
    /// [`Self::drive_sim`]. No-op without a running job.
    pub fn finish_sim_job(&mut self) {
        if !self.sim_async.in_flight() {
            return;
        }
        let msg = match self.sim_async.worker.as_ref().map(|w| w.rx.recv()) {
            Some(Ok(m)) => m,
            _ => panic!("sim worker thread exited"),
        };
        match msg {
            Err(panic) => resume_unwind(panic),
            Ok(done) => {
                let r = self.install_job(*done);
                self.sim_async.unsettled = Some(r);
            }
        }
    }

    /// The authoritative world for the next job: the shadow when it still matches the render
    /// copy, else (first job, after an invalidation) the world itself, the frame thread
    /// drawing from a copy until the first render copy lands. `pending` must be empty.
    fn take_shadow(&mut self) -> Box<Skirmish> {
        let tick = self.world.tick();
        match self.sim_async.shadow.take() {
            Some(s) if s.tick() == tick => {
                debug_assert_eq!(s.state_hash(), self.world.state_hash(), "sim shadow diverged from the render copy");
                s
            }
            _ => {
                let _p = crate::profiler::scope("sim.shadow_copy");
                self.sim_async.frame_copies += 1;
                let copy = self.world.clone();
                let mut s = Box::new(std::mem::replace(&mut self.world, copy));
                let _ = s.drain_events();
                let _ = s.drain_audio_events();
                s
            }
        }
    }

    /// Frame thread: starts `steps` ticks on the worker. False when nothing was started.
    fn dispatch_job(&mut self, steps: u32) -> bool {
        if self.sim_async.worker.is_none() {
            match Worker::spawn() {
                Some(w) => self.sim_async.worker = Some(w),
                None => {
                    self.sim_async.worker_failed = true;
                    return false;
                }
            }
        }
        let mode;
        let kind = if let Some(net) = self.net.clone() {
            // `step_sim`'s lockstep branch up to the step (network pump, local commands, the
            // turn's bundle into `pending`); the step runs on the worker.
            let t0 = self.world.tick();
            let step = net.step_session_begin(self, steps);
            if self.world.tick() != t0 {
                // A rejoin catch-up stepped the world here.
                self.sim_async.invalidate();
            }
            let Some(step) = step else {
                self.net_step_tail();
                return false;
            };
            mode = Mode::Net;
            JobKind::Net { step: Box::new(step), before: self.world.tick() }
        } else if let Some((rep, cursor)) = self.replay.as_mut() {
            // `step_sim`'s replay branch, one command list per tick.
            let tick = self.world.tick();
            let mut per_tick = Vec::new();
            let mut c = *cursor;
            for k in 0..u64::from(steps) {
                let t = tick + k;
                if t >= rep.final_tick {
                    break;
                }
                let mut v = Vec::new();
                while c < rep.commands.len() && rep.commands[c].tick == t {
                    v.push((rep.commands[c].army, rep.commands[c].command.clone()));
                    c += 1;
                }
                per_tick.push(v);
            }
            if per_tick.is_empty() {
                self.paused = true;
                return false;
            }
            *cursor = c;
            mode = Mode::Replay;
            JobKind::Replay(per_tick)
        } else {
            mode = Mode::Play;
            JobKind::Play { record: self.recorder.is_some() }
        };
        let steps = match &kind {
            JobKind::Replay(v) => v.len() as u32,
            JobKind::Play { .. } => steps,
            JobKind::Net { step, .. } => step.ticks(),
        };
        let tick = self.world.tick();
        // Single player: the commands the frame thread issued; lockstep: the turn's bundle.
        let first = self.world.drain_pending();
        let world = self.take_shadow();
        let capture = if steps > 1 {
            Some(self.sim_async.scratch.take().unwrap_or_default())
        } else {
            self.interp.borrow_mut().capture_before_step(&self.world);
            None
        };
        // Lockstep: the AI slots live in the core (shared) or think on the frame thread (F1
        // assist, which keeps jobs at one tick).
        let ais = if mode == Mode::Net {
            Vec::new()
        } else {
            match self.sim_async.shadow_ais.take() {
                Some(a) => {
                    debug_assert!(a == self.ais, "AI roster changed on the frame thread without invalidate_ais");
                    a
                }
                None => self.ais.clone(),
            }
        };
        let (stats, achievements) = (Some(self.stats.clone()), self.achievements.clone());
        let job = TickJob { world, kind, first, ais, stats, achievements, steps, capture };
        let w = self.sim_async.worker.as_ref().expect("worker spawned above");
        if w.tx.send(ToWorker::Job(Box::new(job))).is_err() {
            panic!("sim worker thread exited");
        }
        self.sim_async.inflight = Some(InFlight { requested: steps, from_tick: tick, mode });
        true
    }

    /// The rest of `step_sim`'s lockstep branch after `step_session`.
    fn net_step_tail(&mut self) {
        self.alerts.observe(&self.world, self.human_army, self.spectate);
        self.sync_notifications();
        let now = self.ui.now_secs();
        self.pending.reconcile(&self.world, true, now);
    }

    /// Frame thread: swaps in the job's render copy and runs the once-per-job UI reactions.
    /// Returns `(requested, done, from_tick, to_tick)` for [`SimClock::finish_steps`].
    fn install_job(&mut self, done: TickDone) -> (u32, u32, u64, u64) {
        let inf = self.sim_async.inflight.take().expect("a job was in flight");
        let _p = crate::profiler::scope("sim.install");
        // Commands issued while the job ran belong to the next one.
        let carried = self.world.drain_pending();
        let old = std::mem::replace(&mut self.world, *done.render);
        for (a, c) in carried {
            self.world.issue(a, c);
        }
        self.sim_async.discard = Some(Box::new(old));
        self.sim_async.shadow = Some(done.world);
        if inf.mode != Mode::Net {
            self.ais = done.ais_copy;
            self.sim_async.shadow_ais = Some(done.ais);
        }
        if let Some(st) = done.stats {
            self.stats = st;
        }
        self.achievements = done.achievements;
        if let Some(rec) = self.recorder.as_mut() {
            rec.commands.extend(done.applied);
            for (t, h) in done.checkpoints {
                rec.push_checkpoint(t, h);
            }
        }
        if let Some(mut c) = done.capture {
            if done.steps == inf.requested && done.steps > 1 {
                std::mem::swap(&mut *self.interp.borrow_mut(), &mut c);
            }
            self.sim_async.scratch = Some(c);
        }
        self.sim_async.last_step_ms = done.step_ms;
        self.sim_async.last_copy_ms = done.copy_ms;
        let settle = (inf.requested, done.steps, inf.from_tick, self.world.tick());
        match inf.mode {
            Mode::Net => {
                if let (Some((step, before)), Some(net)) = (done.net, self.net.clone()) {
                    net.step_session_finish(self, before, *step);
                }
                self.net_step_tail();
            }
            Mode::Replay if done.steps > 0 => {
                self.sync_notifications();
                self.selected.retain(|id| self.world.unit(*id).is_some());
            }
            Mode::Play if done.steps > 0 => {
                self.alerts.observe(&self.world, self.human_army, self.spectate);
                self.sync_notifications();
                self.selected.retain(|id| self.world.unit(*id).is_some());
                let now = self.ui.now_secs();
                self.pending.reconcile(&self.world, false, now);
            }
            _ => {}
        }
        settle
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::{ArmySetup, Catalog, MapContext};

    const SEED: u64 = 7;

    fn origin() -> (Skirmish, MapContext, Catalog) {
        let (map, catalog) = crate::sim_profile::synthetic_map_and_catalog();
        let setups = vec![
            ArmySetup { name: "Player".into(), faction: 0, start: map.starts[0].1, team: 0 },
            ArmySetup { name: "Enemy".into(), faction: 1, start: map.starts[1].1, team: 1 },
        ];
        let mut w =
            Skirmish::new(catalog.clone(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, SEED).unwrap();
        w.attach_map(&map);
        (w, map, catalog)
    }

    fn session() -> (PlaySession, MapContext, Catalog) {
        let (w, map, catalog) = origin();
        let mut s = PlaySession::new(w, 0, false, 1);
        s.muted = true;
        s.auto_record = false;
        (s, map, catalog)
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Mode {
        /// The old path: `SimClock::advance` + `step_sim` inside the frame.
        Inline,
        /// The worker; each frame waits for the job the previous frame started.
        WorkerLockstep,
        /// The worker as the window loop runs it (jobs land whenever they are done).
        Worker,
    }

    struct Run {
        session: PlaySession,
        /// World tick after each frame.
        ticks: Vec<u64>,
        jobs_in_flight_frames: usize,
    }

    /// A scripted match: fixed frame times (a hitch, a pause, speed changes) and
    /// frame-thread input (ACU orders) on fixed frames.
    fn play(mode: Mode, frames: usize) -> Run {
        let (mut s, map, _) = session();
        s.sim_async.enabled = mode != Mode::Inline;
        s.sim_async.wait_for_jobs = mode == Mode::WorkerLockstep;
        let acu = s.world.commander_of(0).map(|u| u.id).expect("acu");
        let (cx, cz) = (map.size.0 / 2, map.size.1 / 2);
        let mut clock = SimClock::new();
        let mut ticks = Vec::with_capacity(frames);
        let mut in_flight = 0;
        for f in 0..frames {
            // --- window events of this frame ---
            match f {
                40 => s.speed = 4,
                160 => s.speed = 8,
                300 => s.paused = true,
                330 => s.paused = false,
                420 => s.speed = 2,
                _ => {}
            }
            if f % 23 == 5 {
                let off = (f as i64 % 7 - 3) * 6 * crate::sim::SCALE;
                s.issue_local(Command::Move { units: vec![acu], x: cx + off, y: cz - off, queue: f % 2 == 0 });
            }
            let dt = if f == 200 || f == 201 { 0.25 } else { 1.0 / 60.0 };
            // --- about_to_wait ---
            let active = s.sim_active();
            let d = s.drive_sim(&mut clock, dt, active, |_| {});
            if d.in_flight {
                in_flight += 1;
            }
            s.interp.borrow_mut().set_alpha(clock.alpha());
            ticks.push(s.world.tick());
            if mode == Mode::Worker && f % 3 != 0 {
                // Frame pacing: some jobs land on the next frame, some later.
                std::thread::sleep(std::time::Duration::from_micros(300));
            }
        }
        s.finish_sim_job();
        Run { session: s, ticks, jobs_in_flight_frames: in_flight }
    }

    /// The worker path, when each job lands on the next frame, runs the same ticks with the
    /// same commands as the old in-frame path: same final state hash, same recorded command
    /// stream and checkpoints, same score totals; the render copy lags exactly one frame.
    #[test]
    fn worker_matches_inline_path_tick_for_tick() {
        let frames = 1300;
        let a = play(Mode::Inline, frames);
        let b = play(Mode::WorkerLockstep, frames);
        assert!(a.session.world.tick() > 2 * crate::replay::CHECKPOINT_INTERVAL, "{}", a.session.world.tick());
        assert!(b.jobs_in_flight_frames > 100, "{}", b.jobs_in_flight_frames);
        for f in 1..frames {
            assert_eq!(b.ticks[f], a.ticks[f - 1], "frame {f}: the render copy lags one frame");
        }
        assert_eq!(b.session.world.tick(), a.session.world.tick());
        assert_eq!(b.session.world.state_hash(), a.session.world.state_hash());
        let (ra, rb) = (a.session.recorder.as_ref().unwrap(), b.session.recorder.as_ref().unwrap());
        assert_eq!(ra.commands.len(), rb.commands.len());
        assert!(ra.commands.iter().zip(&rb.commands).all(|(x, y)| x.0 == y.0 && x.1 == y.1 && x.2 == y.2));
        assert_eq!(ra.checkpoints, rb.checkpoints);
        assert!(!ra.checkpoints.is_empty());
        assert_eq!(format!("{:?}", a.session.stats), format!("{:?}", b.session.stats));
        assert_eq!(format!("{:?}", a.session.achievements), format!("{:?}", b.session.achievements));
        assert_eq!(a.session.ais.len(), b.session.ais.len());
        // The shadow equals the render copy between jobs.
        let shadow = b.session.sim_async.shadow.as_ref().expect("shadow");
        assert_eq!(shadow.state_hash(), b.session.world.state_hash());
    }

    /// The worker path with real timing: whatever ticks the commands landed on, the recorded
    /// stream re-simulates headless (no AI) to the windowed world's exact state.
    #[test]
    fn worker_recording_resimulates_to_the_same_state() {
        let run = play(Mode::Worker, 1500);
        let s = &run.session;
        assert!(s.world.tick() > crate::replay::CHECKPOINT_INTERVAL);
        let rep = s.recorder.as_ref().unwrap().to_replay(crate::sim_profile::SYNTH_MAP_ID, &s.world);
        let (map, catalog) = crate::sim_profile::synthetic_map_and_catalog();
        let r = rep.verify(catalog, &map).expect("replay verifies");
        assert_eq!(r.final_hash, s.world.state_hash());
        assert!(r.checkpoints_verified >= 1);
    }

    /// Replay playback on the worker reaches the replay's final state and stops there.
    #[test]
    fn replay_playback_on_the_worker_reaches_the_final_hash() {
        let src = play(Mode::Inline, 400).session;
        let rep = src.recorder.as_ref().unwrap().to_replay(crate::sim_profile::SYNTH_MAP_ID, &src.world);
        let (map, catalog) = crate::sim_profile::synthetic_map_and_catalog();
        let origin = rep.header.build_world(catalog, &map, "test").unwrap();
        let mut s = PlaySession::new_replay(origin, rep.clone(), 8);
        s.muted = true;
        s.sim_async.enabled = true;
        s.sim_async.wait_for_jobs = true;
        let mut clock = SimClock::new();
        for _ in 0..20_000 {
            if s.paused && !s.sim_async.in_flight() {
                break;
            }
            let active = s.sim_active();
            s.drive_sim(&mut clock, 1.0 / 60.0, active, |_| {});
        }
        s.finish_sim_job();
        assert_eq!(s.world.tick(), rep.final_tick);
        assert_eq!(s.world.state_hash(), rep.final_hash);
        assert!(s.paused);
    }

    /// `F1` mid-job waits for the job (the authoritative roster is on the worker) and keeps
    /// the roster.
    #[test]
    fn toggle_spectate_waits_for_a_running_job() {
        let (mut s, _, _) = session();
        s.sim_async.enabled = true;
        let mut clock = SimClock::new();
        let mut started = false;
        for _ in 0..600 {
            let d = s.drive_sim(&mut clock, 1.0 / 60.0, true, |_| {});
            if d.in_flight {
                started = true;
                break;
            }
        }
        assert!(started);
        assert_eq!(s.ais.len(), 1, "the frame thread keeps a copy of the roster while the job runs");
        s.toggle_spectate();
        assert!(!s.sim_async.in_flight());
        assert_eq!(s.ais.len(), 2, "enemy AI back, plus the assisting AI of army 0");
        // The clock settles on the next frame.
        let before = s.world.tick();
        s.drive_sim(&mut clock, 0.0, true, |_| {});
        assert!(s.world.tick() >= before);
    }

    /// A save taken while a job runs (quicksave, or the Nemesis handoff on leaving) sees the
    /// AI roster of the tick on screen: the AIs and their difficulty come back on load, in
    /// exactly the state they had at the saved tick.
    #[test]
    fn save_during_a_running_job_keeps_the_ai_roster() {
        use crate::skirmish_ai::Difficulty;
        let (mut s, _, _) = session();
        s.set_ais(vec![ScriptedAi::with_difficulty(1, Difficulty::Hard)]);
        s.speed = 8;
        s.sim_async.enabled = true;
        s.sim_async.wait_for_jobs = true;
        let mut clock = SimClock::new();
        let mut saved = None;
        for _ in 0..20_000 {
            // Up to tick 400 every frame waits for its job; then the next frame leaves one running.
            s.sim_async.wait_for_jobs = s.world.tick() <= 400;
            let d = s.drive_sim(&mut clock, 1.0 / 60.0, true, |_| {});
            if d.in_flight && s.world.tick() > 400 {
                let save = s.build_save(crate::sim_profile::SYNTH_MAP_ID, "Synthetic").unwrap();
                saved = Some((save, s.ais.clone(), s.world.state_hash()));
                break;
            }
        }
        let (save, ais, hash) = saved.expect("a running job after tick 400");
        assert!(s.sim_async.in_flight(), "saved while the job ran");
        s.finish_sim_job();
        assert_eq!(save.ai_profiles, crate::savegame::ai_profiles(&ais));
        assert!(save.ai_profiles.iter().any(|p| p.0 == 1 && p.1 == Difficulty::Hard), "{:?}", save.ai_profiles);
        let decoded = crate::savegame::SaveGame::from_bytes(&save.to_bytes()).unwrap();
        let mut loaded = decoded.into_session(origin().0).unwrap();
        assert!(loaded.finish_load_blocking().unwrap().verified());
        assert_eq!(loaded.world.state_hash(), hash);
        assert_eq!(loaded.ais, ais, "the AI resumes in its state at the saved tick");
    }

    #[test]
    fn clock_batches_follow_the_inline_cap_and_debt_rule() {
        let mut a = SimClock::new();
        let mut b = SimClock::new();
        let mut tick_a = 0u64;
        let mut tick_b = 0u64;
        for (i, dt) in [0.016, 0.25, 0.016, 0.25, 0.25, 0.033, 0.0, 0.1].iter().enumerate() {
            let speed = if i < 3 { 1 } else { 8 };
            let adv = a.advance(*dt, speed, true, tick_a, |t, _| t + 1);
            tick_a += u64::from(adv.steps);
            b.accrue(*dt, speed, true);
            let k = b.begin_steps(u32::MAX);
            let fin = b.finish_steps(k, k, tick_b, tick_b + u64::from(k));
            tick_b += u64::from(fin.steps);
            assert_eq!(adv.steps, fin.steps, "frame {i}");
            assert_eq!(a.alpha(), b.alpha(), "frame {i}");
        }
        assert_eq!(tick_a, tick_b);
        // A job that ends early (match over) holds at the last tick.
        let mut c = SimClock::new();
        c.accrue(0.25, 1, true);
        let k = c.begin_steps(u32::MAX);
        assert_eq!(k, 2);
        let fin = c.finish_steps(k, 1, 10, 11);
        assert_eq!((fin.steps, c.alpha()), (1, 1.0));
    }
}
