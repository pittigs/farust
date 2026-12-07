# Phase 154 — real-play performance & stability

Tooling: `farust play-perf` (one match at human speed) and `farust play-soak` (matches back
to back for hours). Source: `src/real_play.rs`. Render / UI and tooling only:
`RULES_VERSION` 26 and `sim-run --ticks 10000 --hash` `35db8f2bd7a6faf2` unchanged.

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
- Stutters: interval over `--stutter-ms` (33.3) or 2.5× the recent median and a full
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

`farust play-perf SCMP_009 --units 1000 --minutes 5 --out DIR` (the match ended at 247 s):

| frames | n | p50 | p99 | max | 1 % low | > 33.3 ms | > 50 ms |
|---|---|---|---|---|---|---|---|
| all, outside loading | 14 592 | 16.48 | 22.05 | 91.51 | 35.4 fps | 22 | 2 |
| uncontended | 6 634 | 16.49 | 16.56 | 26.47 | 59.3 fps | 0 | 0 |
| ≥ 900 units alive, uncontended | 242 | | | 26.47 | | 0 | 0 |

- All 22 frames over 33.3 ms waited for a core (e.g. the 91.5 ms frame: 83.7 ms of
  main-thread run-queue wait). No frame that did not wait went over 26.5 ms.
- Frame parts: CPU work p50 5.6 / p99 21.2 ms; sim step p50 1.1 / p99 10.4 ms; prep /
  upload p50 3.9 / p99 13.9 ms; encode + submit p50 1.5 ms; GPU frame p50 2.1 / p99 3.9 ms.
- By tag (all frames, so including contention): deaths p99 28.8 ms / max 38.7; fx bursts
  p99 36.4 / max 62.4; zoom p99 22.2 / max 91.5; selection p99 17.2 / max 17.2; orders
  max 16.5.
- Spans in stutter frames: `render.living.palette` (skeletal poses on the worker pool),
  `render.decals`, `render.encode_submit`, `sim.movement` (`move.goals`,
  `move.formations`). All appeared only in contended frames.
- The 1000 units only last a few seconds: the armies meet at once and fall below 900
  units within ~7 s. `--units 2000 --minutes 3` kept ≥ 1000 units alive for 27.5 s
  (1308 frames, max 60.7 ms), but at load average 40 every one of those frames waited for
  a core. There is no clean "1000 units sustained" number yet.

### Load time to first frame

From process start: catalog, map, unit meshes, world, terrain scene, GPU scene, HUD
icons and fonts, unit templates, first frame. Warm file cache (the files had been read by
earlier runs; dropping the cache needs root).

| run | total | unit meshes | unit templates | terrain scene | GPU scene | first frame |
|---|---|---|---|---|---|---|
| SCMP_009 battle, load 25 | 2.35 s | 0.78 s | 0.43 s | 0.26 s | 0.40 s | 0.16 s |
| SCMP_009 battle, load 34 | 3.82 s | 1.56 s | 0.98 s | 0.49 s | 0.24 s | 0.23 s |
| SCMP_009 battle, load 69 | 11.9 s | 2.48 s | 2.32 s | 1.34 s | 1.92 s | 0.56 s |

### Memory

- 5-minute battle: RSS 3428 → 3433 MiB, GPU memory 2014 → 2019 MiB (5912 objects), open
  files 36 → 36, threads 45 → 45.
- Resizes: GPU memory follows the size and comes back (1080p 2019 MiB → 720p 1866 → 1440p
  2094 → 4K 2463 → 800×600 1825 → 1×1 1782 → 1080p 2017 MiB). No GPU errors.
- One-hour AI match and the soak: see below.

### Window events (emulated, `--window-events`)

All checks passed in every run: resize sequence and DPI change without GPU errors; focus
loss releases keys, the drag box and modifiers; after occlusion the next frame renders
normally; the 30 s suspend gap is clamped by the sim clock to 0.25 s, so the resume frame
runs 3 sim steps at speed 1 (no catch-up burst).

## Not measured / open

- **Exit "no frame above 50 ms in a 1000-unit match on the reference machine"**: not
  claimed. On this shared machine 2 frames went over 50 ms, both with long run-queue
  waits; the uncontended frames stayed under 26.5 ms. A run on an idle reference machine
  is needed: `farust play-perf SCMP_009 --units 2000 --minutes 3 --check --check-units
  1000` (or `--check-uncontended` on a shared machine).
- **Exit "eight-hour soak without crash, leak or GPU error"**: see the soak section; not
  claimed unless the run below finished.
- GPU out-of-memory from the Phase 142 snapshot runs: not reproduced. The soak re-creates
  the GPU scene on one device for every match and records GPU memory after each load.
- Real window behaviour (alt-tab, monitor change, suspend / resume, Wayland occlusion),
  real presentation (vsync, compositor) and audio cost are not part of these numbers.
- Sim spikes (`move.formations` 23 ms, `move.goals` 22 ms in single frames) were seen only
  in contended frames. The sim step runs on the frame thread every sixth frame (p99
  10.4 ms at 1000 units). Moving it off the frame thread would smooth pacing; that is a
  bigger change and was not done here.
