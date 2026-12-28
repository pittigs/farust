# Issue #39: sim ticks off the frame thread

A sim tick must never make a frame late. Before this change the window loop ran
`PlaySession::step_sim` inside `about_to_wait` (`SimClock::advance`, up to 8 steps per
frame), so a tick that costs 15–35 ms late in a match (path solves, AI think) made that
frame late. Now the ticks run on one persistent worker thread (`farust-sim`,
`src/sim_async.rs`) and frames keep drawing (camera, cursor, UI, interpolation) while a
tick computes.

## Findings (step 1)

* Ticks are driven only from `about_to_wait` (`play.rs`): `SimClock::advance` →
  `step_sim` → single player (`step_recorded`: AI think, record, step, achievements,
  checkpoint hash, score sample), replay playback (the tick's replay commands, step, score
  sample) or lockstep (`NetHandle::step_session`).
* Between ticks the frame thread changes the world in two ways only: `world.issue`
  (orders go to `pending`) and draining the render-side event queues (audio, effects).
  Seek, save load and a rejoin catch-up replace or step the world synchronously.
* The sim is `Send` (no `Rc` / `Cell`, no thread locals, no settings reads), its pool is
  separate from the render pool, and the profiler is thread-aware.
* `play-perf X1MP_010 --scenario ai --armies 4 --minutes 14 --speed 4 --window-events
  --stutter-ms 20` on main, quiet machine: 56 frames over 20 ms, all 56 with a sim tick on
  the frame thread; frame p99 16.6 ms, max 27.5 ms.

## Design

* **Two worlds.** The worker owns the authoritative world `S` while it steps; between
  ticks `S` waits in `SimAsync` (the *shadow*). The frame thread draws, picks and plays
  audio from `PlaySession::world`, a render copy `R` that the worker clones from `S` right
  after its last step. Between ticks both hold the same state (checked in debug builds).
* **Input.** Orders issued on the frame thread go to `R.pending`. The next job moves them
  into `S` first, in the order `step_sim` used. Orders issued while a job runs are carried
  to the new render copy and enter the next job, on the tick they would have entered before
  (the old loop could not read input during a tick at all).
* **Clock.** `SimClock::accrue` / `begin_steps` / `finish_steps` do `advance`'s arithmetic
  in `advance`'s order (one `- 1.0` per step, the 8-step cap, the debt rule). When every job
  lands on the next frame, the steps fall on exactly the frames and ticks `advance` would
  give them (`worker_matches_inline_path_tick_for_tick`). While a job runs, `alpha` holds at
  `1.0`, as during a lockstep stall. Debt is bounded, so a machine that cannot keep up runs
  the sim flat out on the worker and the game slows down instead of queueing ticks.
* **Bookkeeping.** Everything that needs every intermediate world (AI think, recorder
  deltas, checkpoint hashes, score samples, achievements) runs per tick on the worker. The
  UI reactions (alerts, notifications, selection pruning, order markers) run once on the
  frame thread when a job is installed. The old render copy is freed on the worker.
* **AI roster.** The worker's AIs are authoritative; `PlaySession::ais` is a copy the
  worker makes after each job (with the render copy), so a save, the Nemesis handoff and
  the HUD read the roster of the tick on screen while the next job runs. `set_ais` and
  `F1` wait for the job, change the frame copy and drop the worker's.
* **Lockstep.** `LockstepCore::tick` is split into `tick_begin` (turn start: bundle
  controls, bundle commands into `pending`), `NetStep::run` (shared AI slots, record,
  step, hash) and `tick_finish` (hash trail, checkpoints, turn end, packets). The frame
  thread runs the network pump, chat, local orders and the turn start under the network
  lock (`step_session_begin`); the worker runs `NetStep`; the frame thread then runs the
  turn end and the rest of `step_session` (`step_session_finish`). A lockstep job never
  crosses a turn end (`TURN_TICKS` = 3), so packets are built only where `R` is the
  turn's end state. While the F1 assist AI decides for the local army (every tick, on the
  frame thread), jobs are one tick.
* `FARUST_SIM_INLINE=1` (and `play-perf --sim-inline`) keeps the old in-frame path.

The shadow is the smallest change that keeps results bit-identical: the sim code, the
rules, pathfinding and tick order are untouched; only *where* the same calls run changed.
The alternative, spreading path solves over ticks, would change results and is out of
scope.

## Modes

| Mode | Ticks on the worker |
|---|---|
| Single player, local spectate (F1) | yes |
| Replay playback | yes |
| Lockstep host, client, dedicated-server client, spectator | yes |
| Synchronized pause (null turns, no step) | in the frame, as before (no sim step) |
| Rejoin catch-up burst | in the frame, as before (invalidates the shadow) |
| Replay seek, save load | in the frame, as before (wait for a running job, invalidate) |
| Headless (`sim-run`, `lockstep`, dedicated server, AI matches) | unchanged (no window loop) |

## Determinism evidence

* `farust sim-run --ticks 10000 --hash` = `35db8f2bd7a6faf2` on main and on this branch.
* `tests/golden-hashes.txt` is unchanged; its pin tests (`sim.*`, `ai.*`, `rules`,
  `shader.*`) pass.
* `sim_async::tests::worker_matches_inline_path_tick_for_tick`: a scripted windowed match
  (speed changes, a 250 ms hitch, a pause, ACU orders every 23 frames, 1300 frames) on the
  old path and on the worker: the render copy lags exactly one frame, and the final state
  hash, recorded command stream, checkpoints, score samples and achievements are equal.
* `worker_recording_resimulates_to_the_same_state`: the worker with real timing; the
  recording re-simulates headless to the windowed world's exact hash.
* `replay_playback_on_the_worker_reaches_the_final_hash`.
* `net::tests::worker_window_peer_matches_host_and_inline_peer`: a TCP lockstep match with
  a headless host, a window peer on the old path and a window peer on the worker
  (multi-tick jobs, orders issued while jobs run): both peers end on the host's hash with
  the same command stream, checkpoints and score samples.
* `play-perf --verify-replay` re-simulates the run's recording headless and compares the
  final hash with the windowed world (see the numbers below).

## Numbers

`farust play-perf X1MP_010 GAME_DIR --scenario ai --armies 4 --minutes 14 --speed S
--window-events --stutter-ms 20` (head with `--verify-replay`), RTX 5080, 1920x1080, 60 Hz,
20 cores, 1-min load average 2–5, runs one after another with nothing else building.
Base = `origin/main` fd49d1d9.

| Run | Frames | > 20 ms (with a tick on the frame thread) | Frame p99 | p99.9 | Max | Ticks/s | Frame-thread sim p99 / max | Peak RSS |
|---|---|---|---|---|---|---|---|---|
| base, speed 4 | 11 917 | 27 (27) | 16.58 | 22.49 | 28.2 ms | 40.02 | 12.22 / 23.7 ms | 3549 MiB |
| head, speed 4 | 11 934 | **0** (0) | 16.56 | 16.77 | **16.8 ms** | 40.02 | 0.26 / 0.5 ms | 3633 MiB |
| base, speed 1 | 49 711 | 32 (32) | 16.59 | 18.54 | 29.3 ms | 10.00 | 12.52 / 24.3 ms | 3547 MiB |
| head, speed 1 | 49 729 | **0** (0) | 16.58 | 16.59 | **17.9 ms** | 10.00 | 0.18 / 0.3 ms | 3627 MiB |

Head, worker side: step p50 1.94 / p99 12.90 / max 25.68 ms (speed 4) and 1.95 / 12.71 /
21.33 ms (speed 1); render copy p50 1.31 / p99 1.84 / max 3.56 ms, on the worker. The one
17.9 ms frame at speed 1 is a contended frame (uncontended max 16.8 ms). Replay verify: ok
at both speeds (8400 ticks, 28 checkpoints, final hash = windowed world). Memory: one more
world copy, about +80 MiB (+2.3 %) peak RSS.

`play-perf` fields: `sim_ms` (per frame, CSV / JSON, the "sim on frame" line) is the
frame-thread time of the sim, which on the worker path is the job hand-over (install, UI
reactions, next dispatch), not the tick. The tick's own time is `step_ms` ("sim (worker)"
line, `step_p50_ms` / `step_p99_ms` / `step_max_ms`), wherever it ran; the telemetry
`sim_tick_ms` samples come from `step_ms`.

CI perf gates, base vs head on this machine (`CARGO_BUILD_JOBS=8`):

* `scripts/perf-gate.sh` (headless `sim-profile`, one thread): base 1146.7 → head 1114.2
  ticks/s, −2.8 % (limit −10 %), PASS. Same hash; the headless sim does not use the worker,
  so this is run-to-run noise.
* `scripts/perf-budget-gate.sh --timing ceiling --no-build --rounds 5 --pin-core none`:
  PASS. Frame ms base → head: sim_battle 1.222 → 1.220, render_crowd 0.649 → 0.636,
  content_factions 0.975 → 0.966, menu_shell 3.329 → 3.334; heap unchanged.
* `farust cold-start --headless --runs 3`: median 390 ms (base) / 398 ms (head), budget
  5000 ms.

## Default stutter threshold

`play-perf --stutter-ms` defaults to 20 ms now (was 33.3 ms). 33.3 ms hid the sim hitches
of this issue (a 27 ms frame at 60 Hz is two refreshes late but was not counted).

## Open

* First frame after load: 264–297 ms in these runs on both base and head. Fixed in issue #50.
  Split on an Apple M2 (`play-perf SCMP_009 --scenario ai --armies 4 --minutes 0.5 --speed 4
  --window-events`, three runs each): of 173–208 ms, about 150 ms were the GPU working off the
  uploads the load had queued and 29 ms the first render prep, which the real window already did
  while loading. The window now draws one frame off screen before the match clock starts
  (`GpuSceneResources::warm_up`), and `play-perf` does the same. First visible frame 24 ms, worst
  frame of the first second 173–209 → 37 ms, load to first frame unchanged (4.4–4.7 → 4.6 s).
* Late tarmac texture decode on the frame thread (first time a structure with a tarmac
  appears): fixed in issue #50. The match window decodes it on a thread of its own and
  uploads at most one texture per frame. With the preload emptied and `env.scd` kept out of
  the file cache (`play-perf SCMP_009 --scenario ai --armies 4 --minutes 1 --speed 4`, two
  runs each) the worst match frame goes from 382 / 393 ms (5 stutters) to 16.8 / 16.8 ms
  (none), with the same final state hash.
* Bone buffer growth (GPU buffer reallocation when the animated unit count grows): not a hitch.
  Measured on an M2 in two 14-minute games with four AIs (500 and 668 units): four growths per
  game, 256 → 4096 matrices, 0.04–0.08 ms each (issue #50). The same on Windows (Adreno X1-85).
* About 37 ms on a window resize or DPI change. On an M2 the targets are rebuilt in 0.2–1.0 ms
  for every size up to 3840x2160 (`play-perf --window-events` prints it per resize); the slow
  frames after a resize there are the GPU drawing at 4K. Split on Windows (Snapdragon X Elite,
  Adreno X1-85, DX12, high; timers in the real window, issue #50):
  * The time is video memory. The allocator takes it in heaps of 256 MiB, and DX12 needs 17–31 ms
    to create one and about 20 ms to free one. The first resize to 4K rebuilds the targets in 50 ms,
    one that needs no new heap in 5–8 ms. No pipeline is created. One new heap would also explain
    the 37 ms on the RTX 5080; that machine was not measured again.
  * Left as it is: it only happens when the player resizes the window. Freeing the old targets
    before the new ones are made saved 14 ms at the first 4K resize at high, but at medium
    `play-perf` got about 10 ms slower per step, because a heap that could stay is freed and
    created again.
  * A resize nobody asked for did cost 42–44 ms before the first frame: events queued while the
    match loaded (2314x1380, then 1280x720 twice) rebuilt the targets for sizes the window no
    longer had. The window now asks for its current size and skips the rest: 0.5–0.7 ms.
* A rejoin catch-up burst still runs in the frame (by design: a one-off re-simulation
  with its own budget).

These are listed, not fixed: none is caused by the sim tick, and none had a cheap fix
that could be proven inside this change.

## Review fixes (PR #48)

* A save during a running job wrote no AI profiles (the roster was on the worker): the
  frame thread now keeps a copy (above). `sim_async::tests::save_during_a_running_job_keeps_the_ai_roster`
  saves mid-job, loads and checks the AIs (difficulty and state) come back.
* `--verify-replay` failures now fail `play-perf` (non-zero exit, and `--check` reports
  them); `real_play::tests::replay_verification_failures_fail_the_run`.
* A rejoin catch-up burst reports its jump as a step (as on the old path), so the window
  loop's per-step work (end of game, title) runs on that frame;
  `net::rejoin::tests::interactive_rejoin_on_the_sim_worker_ends_on_the_host_hash`.
* Telemetry's per-tick sim time comes from the worker's step times, not `sim_ms`.
* `play-perf`'s scripted player no longer acts while the window is occluded: its due
  actions wait for the first visible frame. On a slow renderer (the Windows CI runner
  renders in software) the occluded stretch covered the script's selections at game 10.0
  and 10.5 s: the worker path shows the world one job behind the inline path, so the
  in-flight job, the last slow frame's debt and the Suspend event all landed inside the
  0.24 s occlusion. The selections then ran in frames that were never presented, and
  `short_synthetic_match_renders_without_gpu_errors` saw no SELECT frame (reproduced
  locally with 250–600 ms frames on the worker path only).
