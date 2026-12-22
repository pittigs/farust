//! Phase 98: FA-style formation movement (pure geometry + state; driven by `skirmish.rs`).
//!
//! A group `Move` / `AttackMove` / `FormationMove` of two or more surface units becomes a
//! [`Formation`]:
//!
//! * **Slots** ([`layout_slots`]): rows perpendicular to the travel direction (group centroid →
//!   destination), short-ranged units in front, long-ranged ones (artillery, support) behind;
//!   inside a row members keep their current left-to-right order so paths do not cross. The
//!   slots are the units' ordinary `Move { x, y }` orders, so arrival, queues, the UI and the
//!   AI see nothing new.
//! * **Anchor**: an invisible leader at the front-centre that walks the hierarchical A* path to
//!   the formation's final front position at the **slowest member's speed** (speed matching),
//!   and pauses while a third or more of the members are fighting (attack-move in formation).
//! * **Trail-following slots**: the anchor leaves a breadcrumb trail. A member whose slot is
//!   `back` metres behind the front and `lateral` metres to the side heads for the trail point
//!   `back` metres behind the anchor, shifted `lateral` across the trail direction — so the
//!   block bends along the route and keeps its shape in the open. Where the shifted point is
//!   blocked or not in line of sight of the trail (a choke, a ramp) the lateral offset is
//!   halved down to zero: the formation funnels into a column and fans out again behind it.
//! * Members behind their moving slot run faster than it to catch up: up to `lag / 10` per tick
//!   above the anchor's pace, never faster than they can brake back to that pace within the
//!   lag (`MaxBrake`), and never above their own top speed. Phase 152 (rules 34; farust's
//!   design, FA's engine rule for members out of position is not in the install's data): the
//!   anchor *paces* for laggards — a member in the open, within `depth + 4 spacings` of its
//!   slot and in line of sight of it, holds the anchor to `its speed - its catch-up`, so even
//!   the slowest member closes a start lag; never below half the formation speed, and not
//!   while the block is squeezed through a choke. Members ahead of their slot keep driving
//!   along the route, slower than it by the share of a spacing they are ahead (a full spacing
//!   ahead they wait). Once the anchor has arrived everyone finishes to its exact slot.

use std::collections::VecDeque;

use crate::flowfield::NavLayer;
use crate::pathfinding::PathGrid;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, UnitId, isqrt};

/// `(unit, final slot, current position)` of a member joining a new formation.
pub type MemberStart = (UnitId, (i64, i64), (i64, i64));

/// One member: its final slot and its offset in the formation frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: UnitId,
    /// Final slot (= the coordinates of the member's `Move` / `AttackMove` order).
    pub slot: (i64, i64),
    /// Distance behind the front row (milli-units, ≥ 0).
    pub back: i64,
    /// Offset to the right of the travel direction (milli-units).
    pub lateral: i64,
}

/// A moving formation (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Formation {
    pub army: ArmyId,
    /// Grid the anchor paths on (the most restrictive layer among the members).
    pub layer: NavLayer,
    /// Speed of the slowest member (milli-units / tick).
    pub speed: i64,
    pub spacing: i64,
    /// Initial travel direction, unit vector scaled by `SCALE`.
    pub fwd: (i64, i64),
    pub anchor: (i64, i64),
    pub anchor_goal: (i64, i64),
    pub path: VecDeque<(i64, i64)>,
    /// The anchor path must be (re)computed (new formation, or the grid changed).
    pub path_dirty: bool,
    /// Breadcrumbs `(position, distance travelled)` of the anchor, oldest first.
    pub trail: VecDeque<((i64, i64), i64)>,
    pub travelled: i64,
    /// Members in ascending id order.
    pub members: Vec<Member>,
    /// Largest `back` of any member.
    pub depth: i64,
    /// The anchor has arrived: members finish to their exact slots.
    pub done: bool,
    /// Phase 152 (rules 34): the anchor's step for the next tick (milli-units / tick), set
    /// from the members' slot lags each tick (`speed` until then).
    pub pace: i64,
}

/// Unit vector (scaled by `SCALE`) from `a` to `b`, or `fallback` for a zero vector.
pub fn unit_dir(a: (i64, i64), b: (i64, i64), fallback: (i64, i64)) -> (i64, i64) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128));
    if len == 0 {
        return fallback;
    }
    (((dx as i128) * (SCALE as i128) / (len as i128)) as i64, ((dy as i128) * (SCALE as i128) / (len as i128)) as i64)
}

/// Right-hand perpendicular of a direction vector.
fn right_of(d: (i64, i64)) -> (i64, i64) {
    (-d.1, d.0)
}

fn dot(a: (i64, i64), b: (i64, i64)) -> i64 {
    (((a.0 as i128) * (b.0 as i128) + (a.1 as i128) * (b.1 as i128)) / SCALE as i128) as i64
}

pub fn add_scaled(p: (i64, i64), d: (i64, i64), len: i64) -> (i64, i64) {
    (
        p.0 + ((d.0 as i128) * (len as i128) / SCALE as i128) as i64,
        p.1 + ((d.1 as i128) * (len as i128) / SCALE as i128) as i64,
    )
}

/// Integer centroid of positions.
pub fn centroid(points: impl Iterator<Item = (i64, i64)>) -> (i64, i64) {
    let (mut sx, mut sy, mut n) = (0i128, 0i128, 0i128);
    for p in points {
        sx += p.0 as i128;
        sy += p.1 as i128;
        n += 1;
    }
    if n == 0 { (0, 0) } else { ((sx / n) as i64, (sy / n) as i64) }
}

/// Formation slots around `dest` for units `(id, position, rank class)` travelling along `fwd`
/// (unit vector × `SCALE`): rows perpendicular to `fwd`, lower rank classes in front (ties by
/// id), each row centred, members ordered left-to-right by their current lateral position.
/// Returns `(id, slot)` in input order.
pub fn layout_slots(
    units: &[(UnitId, (i64, i64), u8)],
    dest: (i64, i64),
    fwd: (i64, i64),
    spacing: i64,
) -> Vec<(UnitId, (i64, i64))> {
    let n = units.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![(units[0].0, dest)];
    }
    let right = right_of(fwd);
    let cols = {
        let c = isqrt(n as i128) as usize;
        if c * c < n { c + 1 } else { c }
    }
    .max(1);
    let rows = n.div_ceil(cols);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (units[i].2, units[i].0));
    let c = centroid(units.iter().map(|u| u.1));
    let mut out = vec![(0, dest); n];
    for r in 0..rows {
        let row = &order[r * cols..((r + 1) * cols).min(n)];
        let mut row: Vec<usize> = row.to_vec();
        row.sort_by_key(|&i| (dot((units[i].1.0 - c.0, units[i].1.1 - c.1), right), units[i].0));
        let k = row.len() as i64;
        // Front row first: row 0 is `(rows - 1) / 2` spacings ahead of the centre.
        let ahead = (rows as i64 - 1 - 2 * r as i64) * spacing / 2;
        for (j, &i) in row.iter().enumerate() {
            let side = (2 * j as i64 - (k - 1)) * spacing / 2;
            let p = add_scaled(add_scaled(dest, fwd, ahead), right, side);
            out[i] = (units[i].0, p);
        }
    }
    out
}

/// Grid line-of-sight: every cell sampled along `a → b` (quarter-cell steps) is open.
pub fn line_clear(grid: &PathGrid, a: (i64, i64), b: (i64, i64)) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let step = (grid.cell_size_milli / 4).max(1);
    let n = (dx.abs().max(dy.abs()) / step + 1).min(4096);
    let mut last = (u32::MAX, u32::MAX);
    for i in 0..=n {
        let p = (a.0 + dx * i / n, a.1 + dy * i / n);
        if p.0 < 0 || p.1 < 0 {
            return false;
        }
        let c = grid.world_to_cell(p.0, p.1);
        if c != last {
            if grid.is_blocked(c.0, c.1) {
                return false;
            }
            last = c;
        }
    }
    true
}

/// Rules 52: [`line_clear`] for a unit of half-width `margin`: the centre line and the two
/// lines `margin` to its left and right are all open, so a straight leg never grazes the
/// corner of a blocked cell.
pub fn line_clear_wide(grid: &PathGrid, a: (i64, i64), b: (i64, i64), margin: i64) -> bool {
    if !line_clear(grid, a, b) {
        return false;
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = isqrt(dx as i128 * dx as i128 + dy as i128 * dy as i128);
    if len == 0 || margin <= 0 {
        return true;
    }
    let (nx, ny) = (-dy * margin / len, dx * margin / len);
    let shift = |p: (i64, i64), s: i64| ((p.0 + s * nx).max(0), (p.1 + s * ny).max(0));
    line_clear(grid, shift(a, 1), shift(b, 1)) && line_clear(grid, shift(a, -1), shift(b, -1))
}

impl Formation {
    /// A formation for members `(id, final slot)` heading to `dest` from `centroid`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        army: ArmyId,
        layer: NavLayer,
        speed: i64,
        spacing: i64,
        members: &[MemberStart],
        dest: (i64, i64),
        centroid: (i64, i64),
        fwd: (i64, i64),
    ) -> Self {
        let right = right_of(fwd);
        let proj: Vec<(i64, i64)> = members
            .iter()
            .map(|&(_, s, _)| (dot((s.0 - dest.0, s.1 - dest.1), fwd), dot((s.0 - dest.0, s.1 - dest.1), right)))
            .collect();
        let front = proj.iter().map(|p| p.0).max().unwrap_or(0);
        let mut ms: Vec<Member> = members
            .iter()
            .zip(&proj)
            .map(|(&(id, slot, _), &(f, l))| Member { id, slot, back: front - f, lateral: l })
            .collect();
        ms.sort_by_key(|m| m.id);
        let depth = ms.iter().map(|m| m.back).max().unwrap_or(0);
        // Start the anchor far enough forward that no member begins ahead of its moving slot
        // (nobody waits when an order is re-issued to a moving group; laggards catch up).
        let lead = members
            .iter()
            .zip(&proj)
            .map(|(&(_, _, p), &(f, _))| dot((p.0 - centroid.0, p.1 - centroid.1), fwd) + (front - f))
            .max()
            .unwrap_or(front);
        let anchor = add_scaled(centroid, fwd, lead);
        Self {
            army,
            layer,
            speed: speed.max(1),
            spacing,
            fwd,
            anchor,
            anchor_goal: add_scaled(dest, fwd, front),
            path: VecDeque::new(),
            path_dirty: true,
            trail: VecDeque::from([(anchor, 0)]),
            travelled: 0,
            members: ms,
            depth,
            done: false,
            pace: speed.max(1),
        }
    }

    /// True when the anchor still has at least `len` to go along its path.
    pub fn route_left_at_least(&self, len: i64) -> bool {
        let mut from = self.anchor;
        let mut d = 0i64;
        for &wp in &self.path {
            let (dx, dy) = ((wp.0 - from.0) as i128, (wp.1 - from.1) as i128);
            d = d.saturating_add(isqrt(dx * dx + dy * dy));
            if d >= len {
                return true;
            }
            from = wp;
        }
        d >= len
    }

    /// Moves the anchor up to `budget` along its path (recording the trail).
    pub fn advance_anchor(&mut self, mut budget: i64) {
        while budget > 0 {
            let Some(&wp) = self.path.front() else { break };
            let (dx, dy) = (wp.0 - self.anchor.0, wp.1 - self.anchor.1);
            let d = isqrt((dx as i128) * (dx as i128) + (dy as i128) * (dy as i128));
            if d <= budget {
                self.anchor = wp;
                self.path.pop_front();
                self.travelled += d;
                budget -= d.max(1);
            } else {
                self.anchor = (
                    self.anchor.0 + ((dx as i128) * (budget as i128) / (d as i128)) as i64,
                    self.anchor.1 + ((dy as i128) * (budget as i128) / (d as i128)) as i64,
                );
                self.travelled += budget;
                budget = 0;
            }
        }
        if self.trail.back().is_none_or(|&(p, _)| p != self.anchor) {
            self.trail.push_back((self.anchor, self.travelled));
        }
        // Keep the trail as long as the formation is deep (plus slack).
        let keep_from = self.travelled - self.depth - 8 * self.spacing;
        while self.trail.len() > 2 && self.trail[1].1 < keep_from {
            self.trail.pop_front();
        }
        if self.path.is_empty() {
            self.done = true;
        }
    }

    /// Trail position `dist` along the anchor's route and the route direction there.
    pub fn trail_point(&self, dist: i64) -> ((i64, i64), (i64, i64)) {
        let first = self.trail[0];
        if dist <= first.1 || self.trail.len() < 2 {
            let dir = if self.trail.len() >= 2 { unit_dir(first.0, self.trail[1].0, self.fwd) } else { self.fwd };
            return (add_scaled(first.0, dir, dist - first.1), dir);
        }
        let last = self.trail[self.trail.len() - 1];
        if dist >= last.1 {
            let prev = self.trail[self.trail.len() - 2];
            return (last.0, unit_dir(prev.0, last.0, self.fwd));
        }
        // Binary search the segment [i, i + 1] containing `dist`.
        let (mut lo, mut hi) = (0usize, self.trail.len() - 1);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if self.trail[mid].1 <= dist { lo = mid } else { hi = mid }
        }
        let (a, da) = self.trail[lo];
        let (b, db) = self.trail[hi];
        let span = (db - da).max(1);
        let t = dist - da;
        let p = (a.0 + (b.0 - a.0) * t / span, a.1 + (b.1 - a.1) * t / span);
        (p, unit_dir(a, b, self.fwd))
    }

    /// Where member `m` should be this tick, and whether it is more than half a spacing
    /// *ahead* of that point. `grid` is the anchor layer's grid.
    #[cfg(test)]
    pub fn member_target(&self, m: &Member, pos: (i64, i64), grid: &PathGrid) -> ((i64, i64), bool) {
        let s = self.member_slot(m, pos, grid);
        (s.target, s.lag < -self.spacing / 2)
    }

    /// Member `m`'s moving slot this tick: the target, the route direction there, the signed
    /// lag along it (`dot(target - pos, dir)`: positive = behind the slot) and whether the
    /// lateral offset had to shrink (a choke, a ramp).
    pub fn member_slot(&self, m: &Member, pos: (i64, i64), grid: &PathGrid) -> SlotFrame {
        if self.done {
            return SlotFrame { target: m.slot, dir: self.fwd, lag: 0, squeezed: false };
        }
        let (p, dir) = self.trail_point(self.travelled - m.back);
        let right = right_of(dir);
        let mut lat = m.lateral;
        let target = loop {
            let q = add_scaled(p, right, lat);
            if lat == 0 {
                break q;
            }
            let open = q.0 >= 0 && q.1 >= 0 && {
                let c = grid.world_to_cell(q.0, q.1);
                !grid.is_blocked(c.0, c.1)
            };
            if open && line_clear(grid, p, q) {
                break q;
            }
            lat = if lat.abs() < self.spacing { 0 } else { lat / 2 };
        };
        let lag = dot((target.0 - pos.0, target.1 - pos.1), dir);
        SlotFrame { target, dir, lag, squeezed: lat != m.lateral }
    }
}

/// A member's moving slot this tick (see [`Formation::member_slot`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotFrame {
    pub target: (i64, i64),
    pub dir: (i64, i64),
    pub lag: i64,
    pub squeezed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_put_short_range_in_front_and_keep_lateral_order() {
        // Travel +x; two fronts (class 0) and two artillery (class 1).
        let units = [(1, (0, 0), 1u8), (2, (0, 5000), 0), (3, (0, -5000), 0), (4, (0, 9000), 1)];
        let s = layout_slots(&units, (100_000, 0), (SCALE, 0), 3000);
        let by_id = |id| s.iter().find(|(i, _)| *i == id).unwrap().1;
        assert!(by_id(2).0 > by_id(1).0 && by_id(3).0 > by_id(4).0, "front row is ahead: {s:?}");
        // right of +x is +y... members sorted by lateral: 3 (y=-5) left of 2 (y=+5).
        assert!(by_id(3).1 < by_id(2).1);
        assert!(by_id(1).1 < by_id(4).1);
        let c = centroid(s.iter().map(|x| x.1));
        assert_eq!(c, (100_000, 0));
    }

    #[test]
    fn trail_lateral_offsets_collapse_in_a_choke() {
        let mut grid = PathGrid::new(40, 20, 4 * SCALE);
        for z in 0..20 {
            if z != 10 {
                grid.set_blocked(20, z, true);
            }
        }
        let members = [(1, (150_000, 34_000), (20_000, 34_000)), (2, (150_000, 50_000), (20_000, 50_000))];
        let mut f =
            Formation::new(0, NavLayer::Land, 300, 3000, &members, (150_000, 42_000), (20_000, 42_000), (SCALE, 0));
        f.path = VecDeque::from([(82_000, 42_000), (150_000, 42_000)]);
        f.path_dirty = false;
        // March until the anchor stands in the gap cell (x = 80..84, z = 40..44).
        while f.anchor.0 < 82_000 {
            f.advance_anchor(300);
        }
        let m = f.members[0].clone();
        let (t, _) = f.member_target(&m, (60_000, 42_000), &grid);
        let c = grid.world_to_cell(t.0, t.1);
        assert!(!grid.is_blocked(c.0, c.1), "target {t:?} must be open");
        // In the open (before the wall) the offset is kept: trail point 30 m back.
        let mut m2 = m.clone();
        m2.back = 30_000;
        let (t2, _) = f.member_target(&m2, (40_000, 42_000), &grid);
        assert_eq!(t2.1, 42_000 + m.lateral);
        assert!(line_clear(&grid, (10_000, 10_000), (70_000, 70_000)));
        assert!(!line_clear(&grid, (70_000, 10_000), (90_000, 10_000)));
    }
}
