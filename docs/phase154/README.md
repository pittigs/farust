# Phase 154 — real-play performance & stability

Tooling: `farust play-perf` (one match at human speed) and `farust play-soak` (matches back
to back for hours). Source: `src/real_play.rs`. Render / UI and tooling only:
no `RULES_VERSION` change (26 when built, 28 after the roadmap merge with Phase 151);
`sim-run --ticks 10000 --hash` `35db8f2bd7a6faf2` before and after the merge. Phase 153's
felled trees and Phase 154's reclaimed props share the prop records: a reclaim leaves
felled slots alone, and a felled tree that was reclaimed stays hidden when its pose ends.

## What the harness does

- Plays a match through the game's own frame path: `SimClock::advance` +
  `PlaySession::step_sim` (as `about_to_wait`), the smooth camera, the reclaimed-prop
  filter, `upload_frame_resources`, `encode_draw` (as `RedrawRequested`). It renders
  offscreen with the real renderer and the user's settings at frame latency 1 (frame N is
  prepared while the GPU finishes N − 1, then waits for it before encoding, as the
  swapchain's `desired_maximum_frame_latency: 1` does). Frames are paced to `--fps`
  (default 60) with a sleep as the vsync stand-in. Audio is not run.
- A scripted player (24-second cycle on game time, so the sim sees the same commands on the
  same ticks in every run): glide to the latest deaths, 20 wheel notches in, 25 out to the
  strategic view, 20 back in, box select, select army, right-click order at the deaths,
  held pan and orbit keys, select commander, clear selection. The human army is played by a
  hard AI as well, so the match is a real one.
- Per frame: interval (what a player sees), CPU work, sim time and steps, prep / upload,
  wait for the previous GPU frame, encode + submit, GPU time (timestamp queries), unit
  deaths, effect spawns, and tags (sim, deaths, fx burst, zoom, select, pan, order,
  resize, dpi, resume, multi-step, props). Report: pacing (mean, p50, p99, max, 1 % and
  0.1 % lows, frames over 16.7 / 33.3 / 50 ms) overall, per tag, for frames with ≥ 1000
  units alive (`--check-units`), and for frames that did not wait for a core.
- Run-queue wait per frame from `/proc/thread-self/schedstat` (main thread) and
  `/proc/self/task/*/schedstat` (all threads). A frame counts as *contended* when the main
  thread waited ≥ 2 ms or all threads together ≥ 10 ms for a core. This separates the
  game's own cost from a busy machine.
- Stutters: interval over `--stutter-ms` (33.3; 20 since issue #39) or 2.5× the recent median and a full
  frame over it. Each stutter is written with the frame's profiler spans (heaviest ten).
- Load time to first frame, by stage. RSS, open files, threads and GPU memory / object
  counts (wgpu's `counters` feature, per device) sampled over time.
- `--window-events` emulates what headless allows: a resize sequence (1280×720,
  2560×1440, 3840×2160, 800×600, 1×1, back) through the same calls as
  `WindowEvent::Resized`; a monitor change (DPI 2.0 at 3840×2160, then back); focus loss in
  the middle of a drag with a pan key held; occluded (sim runs, nothing renders); a 30 s
  suspend gap fed into the sim clock.
- `play-soak` keeps one GPU device for the whole run, as the game does, and builds every
  match's GPU scene on it. It counts panics, errors, uncaptured GPU errors and device loss,
  and compares RSS and GPU memory right after each match's load: the second against the
  last match on the same map (the first warms caches).

Outputs (`--out DIR`): `summary.json`, `stutters.jsonl`, `memory.csv`, `frames.csv`;
`play-soak --out DIR`: `matches.jsonl`, `stutters.jsonl`, `memory.csv`, `summary.json`.

## Fix from the measurements: reclaimed props

`play-soak` and the one-hour run showed the worst frames in AI matches were
`render.props_filter`: each time a tree or rock was reclaimed (at most once a second while
engineers reclaim), the play loop cloned every prop batch (meshes and textures included)
and rebuilt every prop template, material bind group and the GPU culler. Uncontended
(main-thread run-queue wait under 1 ms) that cost **100–150 ms** per reclaim on SCMP_015
and SCMP_009, i.e. 6–9 dropped frames.

Now `PropDraw` keeps its records as built and marks reclaimed props as dead slots in place
(`DEAD_BATCH`, already used for empty unit slots): same indices and chunks, templates and
culler kept, only the records re-uploaded; a replay seek back shows them again. The play
state no longer keeps a CPU copy of all prop batches. After: SCMP_015 AI match, 6 min
(`farust play-perf SCMP_015 --scenario ai --armies 4 --minutes 6`): reclaim frames 4.2 ms
work p50, 10.3 ms max for the whole frame; frame interval max 16.7 ms.

## Fixes from the window review (play.rs)

- Focus loss (alt-tab mid-drag): mouse-button state, the drag box, a build drag, the
  replay timeline drag and the modifiers are released. Before, a button released in
  another window left the box following the cursor after coming back, and Shift / Ctrl
  stayed held.
- `WindowEvent::Occluded(true)` (X11, Windows, macOS) and minimised windows (0×0 resize)
  stop presenting; the sim keeps running. Before, a minimised window kept acquiring
  swapchain images.
- Swapchain acquire: outdated / lost reconfigure and retry at once, a timeout retries;
  other errors are counted and logged instead of silently stopping redraws while the game
  is paused.

The harness checks the focus-loss release (emulated). Real compositor behaviour (Wayland
does not send `Occluded` in winit 0.30), real alt-tab, monitor hot-plug and system suspend
were **not** exercised: they need a real window on a real desktop.

## Measurements

Machine: RTX 5080 (Vulkan), 20 cores, 62 GB. The machine was shared during every run:
other sessions were compiling and running test suites, and the owner was playing a game.
1-minute load average 21–69 on 20 cores. The frame-time numbers below therefore come in
two kinds: all frames, and the frames that did not wait for a core. Only the second say
anything about the game. Settings: shadows high, water high, render scale 100 %,
1920×1080, 60 fps pacing.

### 1000-unit battle (Phase 94 2v2 scenario + four hard AIs), SCMP_009

`farust play-perf SCMP_009 --units 1000 --minutes 5 --out DIR` (commit `8bf59c0`; the
match ended at 247 s; load average 25.5 at the start, 48.5 at the end):

| frames | n | p50 | p99 | max | 1 % low | > 33.3 ms | > 50 ms |
|---|---|---|---|---|---|---|---|
| all, outside loading | 14 465 | 16.45 | 25.05 | 88.31 | 32.0 fps | 29 | 3 |
| uncontended | 2 913 | 16.47 | 16.55 | 17.92 | 60.0 fps | 0 | 0 |
| ≥ 1000 units alive | 189 | 16.50 | 34.06 | 39.55 | 26.5 fps | 3 | 0 |
| ≥ 1000 units alive, uncontended | 0 | | | | | | |

- All 29 frames over 33.3 ms waited for a core. The worst (88.3 ms) had 47 ms of
  main-thread run-queue wait. No frame that did not wait went over 17.9 ms. An earlier run
  of the same command at load 25–35 (before the attribution fix) gave the same picture:
  max 91.5 ms overall, 26.5 ms uncontended.
- Frame parts: CPU work p50 7.0 / p99 25.0 ms; sim step p50 2.0 / p99 13.3 ms; prep /
  upload p50 4.2 / p99 16.0 ms; encode + submit p50 1.8 ms; GPU frame p50 2.1 / p99 4.7 ms.
- By tag (all frames, so contention included): deaths p99 36.9 / max 88.3 ms; fx bursts
  p99 36.6 / max 88.3; zoom p99 25.5 / max 88.3; selection p99 17.3 / max 17.3; orders
  max 18.6; quiet frames p99 19.4 / max 35.2.
- Spans in the stutter frames: sim pathing (`move.route`, `flowfield.compute`,
  `hpath.build`, `move.formations`, 14–32 ms), `render.living.palette` (skeletal poses
  on the worker pool, up to 29 ms), `render.decals` (29 ms), `render.encode_submit`,
  `render.ui_overlays`. Every one of them was in a frame that also waited 26–70 ms for a
  core, so the spans include time spent descheduled.
- The 1000 units only last a few seconds: the armies meet at once and fall below 1000
  units within ~7 s. `--units 2000 --minutes 3` kept ≥ 1000 units alive for 27.5 s
  (1308 frames, max 60.7 ms), but at load average 40 every one of those frames waited for
  a core. There is no clean "1000 units sustained" number yet.

### One-hour AI match (four hard AIs), SCMP_009, before the props fix

`farust play-perf SCMP_009 --scenario ai --armies 4 --minutes 60 --window-events
--sample-s 10` (commit `8bf59c0`). The match ended at 25 min (1502 s, peak 954 units),
so the run is 25 minutes, not an hour; the window checks scheduled after 25 min (focus
loss, occlusion, suspend) did not run in it (they ran in the shorter runs).

| frames | n | p50 | p99 | max | 1 % low | > 33.3 ms | > 50 ms |
|---|---|---|---|---|---|---|---|
| all, outside loading | 88 716 | 16.45 | 24.25 | 159.71 | 30.4 fps | 276 | 51 |
| uncontended | 33 548 | 16.46 | 16.54 | 53.79 | 51.5 fps | 25 | 2 |

- The worst frames were reclaimed props (`render.props_filter` 112–136 ms; fixed above).
- **Sim pathing hitches, uncontended**: late in the match (500–950 units) single sim
  steps took 37–47 ms in `sim.movement` → `move.route` (24–29 ms) and
  `flowfield.compute` (24–33 ms); worst frame 53.8 ms with no run-queue wait. The sim
  steps on the frame thread, so one slow tick is one long frame. Not changed here (it must
  stay bit-identical; see "open").
- Memory: RSS 3258 MiB at the start, 3536 MiB at 12.5 min, 2119 MiB at the end (peak
  3453 MiB in the per-frame report, sampled every 10 s); GPU memory 2009 → 2021 MiB (peak
  2466 MiB during the 4K resize); open files 36 → 36, threads 45 → 45.

### Load time to first frame

From process start: catalog, map, unit meshes, world, terrain scene, GPU scene, HUD
icons and fonts, unit templates, first frame. Warm file cache (the files had been read by
earlier runs; dropping the cache needs root).

| run | total | unit meshes | unit templates | terrain scene | GPU scene | first frame |
|---|---|---|---|---|---|---|
| SCMP_009 battle, load 25 → 48 | 5.49 s | 1.62 s | 1.83 s | 0.72 s | 0.63 s | 0.22 s |
| SCMP_009 battle, load 25 | 2.35 s | 0.78 s | 0.43 s | 0.26 s | 0.40 s | 0.16 s |
| SCMP_009 battle, load 34 | 3.82 s | 1.56 s | 0.98 s | 0.49 s | 0.24 s | 0.23 s |
| SCMP_009 battle, load 69 | 11.9 s | 2.48 s | 2.32 s | 1.34 s | 1.92 s | 0.56 s |

### Memory

- 5-minute battle: RSS 3377 → 3376 MiB (peak 3380), GPU memory 2014 → 2019 MiB (5902
  objects), open files 36 → 36, threads 45 → 45.
- Resizes: GPU memory follows the size and comes back (1080p 2019 MiB → 720p 1866 → 1440p
  2094 → 4K 2463 → 800×600 1825 → 1×1 1782 → 1080p 2017 MiB). No GPU errors.
- One-hour AI match: see above. Soak: see below.

### Window events (emulated, `--window-events`)

All checks passed in every run: resize sequence and DPI change without GPU errors; focus
loss releases keys, the drag box and modifiers; after occlusion the next frame renders
normally; the 30 s suspend gap is clamped by the sim clock to 0.25 s, so the resume frame
runs 3 sim steps at speed 1 (no catch-up burst).

### After merging roadmap-28-57 (Phases 151, 153, 157)

`farust play-perf SCMP_009 --units 1000 --seconds 60 --window-events`, the machine
quieter (load average 10.7 → 7.0, 62 of 3453 frames contended): all frames p99 16.55 ms,
max 23.2 ms, 1 % low 59.2 fps; 228 frames with ≥ 1000 units alive, max 16.55 ms; RSS
3107 → 3111 MiB, GPU memory 2031 → 2038 MiB; every window check ok; 0 stutters, 0 GPU
errors. One minute is not the exit (that needs `--units 2000 --minutes 3 --check
--check-units 1000` on the reference machine).

## Soak

`farust play-soak --maps SCMP_015,SCMP_031 --scenario ai --armies 4 --hours 8
--match-minutes 20 --out DIR --check`, run at `nice -n 10` so it does not take the
machine from its owner (its frame times are therefore mostly contended and are not a
frame-time measurement; the soak judges crashes, GPU errors and memory).

- Two earlier starts with pre-fix binaries each finished one 16–20 minute match on
  SCMP_015 without crash or GPU error (after-load RSS 3882 / 4001 MiB, GPU 1879 MiB) and
  were restarted to soak the final code.
- The eight-hour run on the final code (`8b3f059`) started 2026-12-07 17:04:51 CET;
  results land in `target/phase154-soak/run3/` (`summary.json` at the end, `matches.jsonl`
  per match). Status at hand-off: see the PLAN entry.
- Match 0 of that run (SCMP_015, ended at 984 game s): no crash, 0 GPU errors,
  after-load RSS 3360 MiB, GPU memory 1879 MiB. Frames: all 58 039 p99 23.5 ms, max
  331 ms (326 ms of it run-queue wait at nice 10, load average 38.6 at the start);
  uncontended 43 119 frames max 17.8 ms, 1 % low 60.1 fps, none over 33.3 ms. The same
  match setup on the pre-fix binary had p99 91.7 ms, max 3059 ms and 1587 frames over
  50 ms, the worst of them reclaimed props.
- The run then stopped at 17:22:12, while match 1 was loading: the agent session that
  started it was restarted, and systemd stopped that session's unit, killing every
  process in its cgroup (`setsid` / `nohup` do not leave it). No panic, error or crash
  report from farust. It was not restarted; the eight-hour run is still to do, from a
  shell that outlives the session (e.g. `systemd-run --user --scope` or a terminal).

## Not measured / open

- **Exit "no frame above 50 ms in a 1000-unit match on the reference machine"**: not
  claimed. On this shared machine 3 frames went over 50 ms, all with long run-queue
  waits; the uncontended frames stayed under 17.9 ms, but none of them had 1000 units
  alive. A run on an idle reference machine
  is needed: `farust play-perf SCMP_009 --units 2000 --minutes 3 --check --check-units
  1000` (or `--check-uncontended` on a shared machine).
- **Exit "eight-hour soak without crash, leak or GPU error"**: see the soak section; not
  claimed unless the run below finished.
- GPU out-of-memory from the Phase 142 snapshot runs: not reproduced. The soak re-creates
  the GPU scene on one device for every match and records GPU memory after each load.
- Real window behaviour (alt-tab, monitor change, suspend / resume, Wayland occlusion),
  real presentation (vsync, compositor) and audio cost are not part of these numbers.
- Sim pathing hitches (37–47 ms `move.route` / `flowfield.compute` steps late in a 4-AI
  match, uncontended) remain. Options: make those paths cheaper with bit-identical
  results, or step the sim off the frame thread so a slow tick is spread over the
  interpolation window. Both are larger changes than this phase made.
