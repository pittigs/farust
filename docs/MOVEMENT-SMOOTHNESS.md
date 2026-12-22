# Unit movement smoothness (SEB-134, SEB-55 / P98): findings

Status: **implemented in rules 52** (string-pulled paths, rounded corners with angle-based speed,
standing units still pivot on the spot; see "Rules 52" at the end). Soft separation was not
changed. The findings below are the analysis it was built from, as written before the change.

## Cause

1. **Unsmoothed grid paths.** `pathfinding::find_path_masked` returns one waypoint per 8-connected
   cell (octile A*), and `Skirmish::step_move` (`src/skirmish.rs`, "Phase 59 / 151" block) aims the
   hull at the next waypoint, slowing to `max/3 .. max` for 20°–60° corners and pivoting above 60°.
   Nothing does string-pulling (line-of-sight shortcutting): `formation::line_clear` exists and is
   used for formation slots and the first leg (`hpath.rs:429`), but not to thin a path. A path
   around obstacles therefore turns at every cell step it takes along a staircase.
2. **"One block per command"**: the order is satisfied cell by cell; the heading, the corner
   speed cap and the brake horizon (`stop_distance`) are re-derived at each waypoint, so the speed
   profile has a dip at every corner of the grid path rather than one smooth arc.
3. **Soft separation (SEB-55).** Separation is a push applied after movement (Phase 98
   "Congestion": standing units yield ×2, movers ×½, no forward push). FA blueprints carry no
   separation parameters (collision is engine-side), so a stronger collision would be invented
   numbers; the formation presets of `lua/formations.lua` are a separate 6–10 h port.

## Measurement

A probe (not committed) moved one `RT` tank 232 m through six staggered 160 m walls on a 64×64
grid: 1461 ticks, 71 ticks (4.9 %) below half of max speed, 122 ticks (8.4 %) with a heading
change above 5° per tick (max 157 mrad/tick). Open ground gives a diagonal and a straight leg,
i.e. one turn, so the jerkiness shows with obstacles and crowds, not on open terrain.

## Proposed fix (needs a rules bump + new goldens)

* String-pull every path after A* (drop waypoints where `line_clear` holds for the unit's
  clearance), then the corner cap applies only at real corners.
* Optionally round corners with a look-ahead of `turn radius = speed / turn_rate` instead of
  braking into the waypoint.
* Do not change the push strengths without owner playtest numbers.

Render-only mitigation (no hash change) already in place: `interp.rs` eases the drawn heading
between ticks; a drawn-heading low-pass for the zig-zag could be added there, but it would hide
rather than fix the speed dips.

## Rules 52 (what was built)

- `hpath::smooth_path`: greedy string-pull after A* (`formation::line_clear_wide`, a 0.75 m
  margin on both sides of the line, so the pulled leg never touches a blocked cell or structure).
- `advance_along_path`: a corner of up to 120 degrees is cut at the unit's turning radius once
  the next leg is wide-clear; speed through a corner is `turn_speed` (full to 20 degrees, a third
  at 60, a sixth at 120, stop beyond); the goal and corners above 120 degrees brake with
  `path_speed_cap`. A unit that is (nearly) standing still turns on the spot above 60 degrees, as
  in rules 28.
- Measured by `src/skirmish/smooth52_tests.rs` (single tank, test world; rules 51 -> 52):
  open diagonal 486 -> 447 ticks, 188.6 -> 174.4 m, 5 -> 0 direction jerks; wall corner
  1098 -> 1008 ticks, 12 -> 0 slow ticks; staggered walls 1498 -> 1324 ticks, 72 -> 5 slow ticks.
  No tick on a blocked cell, no reversals.
- Soft separation (`step_separation`) is unchanged: no evidence from the measurements that the
  pushes cause the visible jitter once the paths are straight.
