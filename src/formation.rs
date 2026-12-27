//! Phase 98: FA-style formation movement (pure geometry + state; driven by `skirmish.rs`).
//!
//! A group `Move` / `AttackMove` / `FormationMove` of two or more surface units becomes a
//! [`Formation`]:
//!
//! * **Slots** ([`preset_slots`]): rows perpendicular to the travel direction (group centroid →
//!   destination). The [`Preset`] sets how wide the block is, the [`SlotRole`] of each member
//!   where it stands: armour in front, shields and anti-air spread through the block, artillery
//!   at the back (issue #44). Members of one role keep their current left-to-right order inside
//!   a row so paths do not cross. The slots are the units' ordinary `Move { x, y }` orders, so
//!   arrival, queues, the UI and the AI see nothing new. Aircraft get a plain block
//!   ([`layout_slots`]).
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
//!   anchor *paces* for laggards — a member in the open, within `extent + 4 spacings` of
//!   its slot and in line of sight of it, holds the anchor to `its speed - its catch-up`, so even
//!   the slowest member closes a start lag; never below half the formation speed, and not
//!   while the block is squeezed through a choke. Members ahead of their slot keep driving
//!   along the route, slower than it by the share of a spacing they are ahead (a full spacing
//!   ahead they wait). Once the anchor has arrived everyone finishes to its exact slot.

use std::collections::{BTreeMap, VecDeque};

use crate::flowfield::NavLayer;
use crate::pathfinding::PathGrid;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, UnitId, isqrt};

/// `(unit, final slot, current position)` of a member joining a new formation.
pub type MemberStart = (UnitId, (i64, i64), (i64, i64));

/// `(unit, its slot)`.
pub type Slot = (UnitId, (i64, i64));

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
    /// The longer side of the block: its depth or its width (issue #44: a wide attack line is
    /// not deep).
    pub extent: i64,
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

pub fn dot(a: (i64, i64), b: (i64, i64)) -> i64 {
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

/// The two shapes FA's surface groups use (`SurfaceFormations` in the install's
/// `formations.lua`): its group sizes per width are kept, the arrangement inside the block is
/// farust's own regular pattern ([`wish`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// Travelling (`Move`): a compact block, narrower than deep once the group is large.
    Growth,
    /// Fighting (`AttackMove`): a wide line that brings many guns to bear at once.
    Attack,
}

/// What a member does in its block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SlotRole {
    // Land, amphibious and hover units.
    Experimental,
    Direct,
    Artillery,
    AntiAir,
    Shield,
    Engineer,
    Utility,
    // Ships.
    Frigate,
    Submarine,
    Destroyer,
    Battleship,
    Cruiser,
    Carrier,
    Auxiliary,
}

use SlotRole as R;

const LAND_FRONT: &[R] = &[R::Experimental, R::Direct];
const LAND_DIRECT: &[R] = &[R::Experimental, R::Direct, R::Artillery, R::AntiAir, R::Shield, R::Engineer, R::Utility];
const LAND_SHIELD: &[R] = &[R::Shield, R::AntiAir, R::Artillery, R::Experimental, R::Direct, R::Engineer, R::Utility];
const LAND_ANTI_AIR: &[R] = &[R::AntiAir, R::Experimental, R::Direct, R::Artillery, R::Shield, R::Engineer, R::Utility];
const LAND_ARTILLERY: &[R] =
    &[R::Artillery, R::AntiAir, R::Experimental, R::Direct, R::Shield, R::Engineer, R::Utility];
const LAND_UTILITY: &[R] = &[R::Utility, R::AntiAir, R::Artillery, R::Experimental, R::Direct, R::Shield, R::Engineer];
const SEA_FRONT: &[R] = &[R::Frigate, R::Submarine, R::Destroyer];
const SEA_DESTROYER: &[R] =
    &[R::Destroyer, R::Submarine, R::Frigate, R::Battleship, R::Cruiser, R::Carrier, R::Auxiliary];
const SEA_BATTLESHIP: &[R] =
    &[R::Battleship, R::Destroyer, R::Submarine, R::Frigate, R::Cruiser, R::Carrier, R::Auxiliary];
const SEA_CRUISER: &[R] =
    &[R::Cruiser, R::Carrier, R::Battleship, R::Destroyer, R::Submarine, R::Frigate, R::Auxiliary];
const SEA_CARRIER: &[R] =
    &[R::Carrier, R::Auxiliary, R::Cruiser, R::Battleship, R::Destroyer, R::Submarine, R::Frigate];

/// Columns of a block of `n` units.
pub fn preset_width(preset: Preset, naval: bool, n: usize) -> usize {
    match (preset, naval) {
        // `w` columns hold up to `w - 1` rows: 4 up to 12 units, 5 up to 20, ... 8 from 43 on.
        (Preset::Growth, false) if n <= 3 => 3,
        (Preset::Growth, false) => (4..8).find(|w| n <= w * (w - 1)).unwrap_or(8),
        // `r` rows of `2 r + 4`: 8 wide up to 16 units, 10 up to 30, ... 20 from 127 on.
        (Preset::Attack, false) => 2 * (2..8).find(|r| n <= r * (2 * r + 4)).unwrap_or(8) + 4,
        (Preset::Growth, true) => match n {
            0..=9 => 3,
            10..=25 => 5,
            _ => 7,
        },
        (Preset::Attack, true) => match n {
            0..=10 => 5,
            11..=25 => 7,
            _ => 9,
        },
    }
}

/// The roles wanted in column `col` of row `row`, best first. `rows` is the number of rows the
/// block is expected to have; rows beyond it repeat the last one.
fn wish(naval: bool, row: usize, col: usize, width: usize, rows: usize) -> &'static [SlotRole] {
    // Distance from the nearer flank: the block is the same on both sides.
    let edge = col.min(width - 1 - col);
    if naval {
        return match (row, edge) {
            (0, _) => SEA_FRONT,
            (_, 0) => SEA_DESTROYER,
            (r, _) if r % 2 == 1 => SEA_BATTLESHIP,
            _ if 2 * edge + 3 >= width => SEA_CARRIER,
            _ => SEA_CRUISER,
        };
    }
    let last = row + 1 >= rows;
    match (row, edge) {
        (0, _) => LAND_FRONT,
        // Two rows: everything that supports the line shares the second one.
        (1, 0) => LAND_UTILITY,
        (1, 1) if last && width > 4 => LAND_ANTI_AIR,
        (1, 2) if last && width > 5 => LAND_SHIELD,
        (1, 1) => LAND_SHIELD,
        (_, e) if last => {
            if e % 3 == 1 {
                LAND_ANTI_AIR
            } else {
                LAND_ARTILLERY
            }
        }
        // Then shields and anti-air in turn, every third column.
        (r, e) if r % 2 == 1 => {
            if e % 3 == 1 {
                LAND_SHIELD
            } else {
                LAND_DIRECT
            }
        }
        (_, 0) => LAND_UTILITY,
        (_, e) => {
            if e % 3 == 1 {
                LAND_ANTI_AIR
            } else {
                LAND_DIRECT
            }
        }
    }
}

/// One unit to be given a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotUnit {
    pub id: UnitId,
    pub pos: (i64, i64),
    pub role: SlotRole,
    pub tier: u8,
}

/// Slots of `units` in `preset` around `dest`, facing `fwd` (unit vector × `SCALE`), in input
/// order, and how far the block reaches from its centre. Rows fill from the front and from the
/// middle outwards; a slot takes the first role on its wish list that is left, the highest tier
/// of it first. The front row takes only units made for it while there are any, so a short line
/// of tanks still stands in front of the artillery.
pub fn preset_slots(
    units: &[SlotUnit],
    preset: Preset,
    naval: bool,
    dest: (i64, i64),
    fwd: (i64, i64),
    spacing: i64,
) -> (Vec<Slot>, i64) {
    let n = units.len();
    let width = preset_width(preset, naval, n);
    let rows = n.div_ceil(width);
    // Waiting members by role, each list in the order they are picked.
    let mut waiting: BTreeMap<SlotRole, VecDeque<usize>> = BTreeMap::new();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(units[i].tier), units[i].id));
    for i in order {
        waiting.entry(units[i].role).or_default().push_back(i);
    }
    let right = right_of(fwd);
    let c = centroid(units.iter().map(|u| u.pos));
    let lateral = |i: usize| dot((units[i].pos.0 - c.0, units[i].pos.1 - c.1), right);
    let mut placed: Vec<Vec<usize>> = Vec::new();
    let (mut left, mut row) = (n, 0);
    while left > 0 {
        // `(column, unit)`; columns from the middle outwards.
        let mut line: Vec<(usize, usize)> = Vec::with_capacity(width);
        let start = (width - width.min(left)) / 2;
        let mut cols: Vec<usize> = (start..start + width.min(left)).collect();
        cols.sort_by_key(|&c| ((2 * c + 1).abs_diff(width), c));
        for col in cols {
            let taken = wish(naval, row, col, width, rows)
                .iter()
                .find_map(|r| waiting.get_mut(r).and_then(VecDeque::pop_front));
            if let Some(i) = taken {
                line.push((col, i));
                left -= 1;
            }
        }
        // Units of one role swap places inside the row so that nobody crosses a neighbour.
        line.sort_unstable();
        let mut by_role: BTreeMap<SlotRole, Vec<usize>> = BTreeMap::new();
        for &(_, i) in &line {
            by_role.entry(units[i].role).or_default().push(i);
        }
        for v in by_role.values_mut() {
            v.sort_by_key(|&i| std::cmp::Reverse((lateral(i), units[i].id)));
        }
        let line: Vec<usize> =
            line.iter().filter_map(|(_, i)| by_role.get_mut(&units[*i].role).and_then(Vec::pop)).collect();
        if !line.is_empty() {
            placed.push(line);
        }
        row += 1;
    }
    // Ships keep half a spacing more between the rows.
    let gap = if naval { spacing * 3 / 2 } else { spacing };
    let deep = placed.len() as i64 - 1;
    let widest = placed.iter().map(Vec::len).max().unwrap_or(1) as i64 - 1;
    let mut out: Vec<(UnitId, (i64, i64))> = units.iter().map(|u| (u.id, dest)).collect();
    for (r, line) in placed.iter().enumerate() {
        let ahead = (deep - 2 * r as i64) * gap / 2;
        for (j, &i) in line.iter().enumerate() {
            let side = (2 * j as i64 - (line.len() as i64 - 1)) * spacing / 2;
            out[i].1 = add_scaled(add_scaled(dest, fwd, ahead), right, side);
        }
    }
    (out, (deep * gap).max(widest * spacing) / 2)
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
        let side = |f: fn(i64, i64) -> i64| ms.iter().map(|m| m.lateral).reduce(f).unwrap_or(0);
        let extent = depth.max(side(i64::max) - side(i64::min));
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
            extent,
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

    fn army(parts: &[(SlotRole, usize)]) -> Vec<SlotUnit> {
        let mut v = Vec::new();
        for &(role, n) in parts {
            for _ in 0..n {
                let id = v.len() as UnitId + 1;
                // Scattered start positions.
                let pos = ((id as i64 * 7919) % 40_000, (id as i64 * 104_729) % 40_000);
                v.push(SlotUnit { id, pos, role, tier: 1 });
            }
        }
        v
    }

    /// The block as text, front row first (travel +x, so a row is one x and columns run along y).
    fn picture(units: &[SlotUnit], preset: Preset, naval: bool) -> Vec<String> {
        let (slots, reach) = preset_slots(units, preset, naval, (0, 0), (SCALE, 0), 3000);
        assert_eq!(slots.iter().map(|s| s.0).collect::<Vec<_>>(), units.iter().map(|u| u.id).collect::<Vec<_>>());
        assert!(slots.iter().all(|(_, p)| p.0.abs() <= reach && p.1.abs() <= reach), "reach {reach}: {slots:?}");
        let mut rows: BTreeMap<i64, Vec<(i64, char)>> = BTreeMap::new();
        for (u, (_, p)) in units.iter().zip(&slots) {
            let c = match u.role {
                R::Experimental => 'X',
                R::Direct => 'd',
                R::Artillery => 'a',
                R::AntiAir => 'A',
                R::Shield => 'S',
                R::Engineer => 'e',
                R::Utility => 'u',
                R::Frigate => 'f',
                R::Submarine => 's',
                R::Destroyer => 'D',
                R::Battleship => 'B',
                R::Cruiser => 'C',
                R::Carrier => 'V',
                R::Auxiliary => 'o',
            };
            rows.entry(-p.0).or_default().push((p.1, c));
        }
        rows.into_values()
            .map(|mut r| {
                r.sort_unstable();
                assert!(r.windows(2).all(|w| w[1].0 - w[0].0 == 3000), "no two units share a slot: {r:?}");
                r.into_iter().map(|c| c.1).collect()
            })
            .collect()
    }

    #[test]
    fn presets_follow_fas_group_sizes() {
        let widths = |p, naval, ns: &[usize]| ns.iter().map(|&n| preset_width(p, naval, n)).collect::<Vec<_>>();
        assert_eq!(
            widths(Preset::Growth, false, &[1, 3, 4, 12, 13, 20, 21, 30, 31, 42, 43, 56, 57, 500]),
            [3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 8, 8]
        );
        assert_eq!(
            widths(Preset::Attack, false, &[1, 16, 17, 30, 31, 48, 49, 70, 71, 96, 97, 126, 127, 160, 161, 500]),
            [8, 8, 10, 10, 12, 12, 14, 14, 16, 16, 18, 18, 20, 20, 20, 20]
        );
        assert_eq!(widths(Preset::Growth, true, &[9, 10, 25, 26, 50]), [3, 5, 5, 7, 7]);
        assert_eq!(widths(Preset::Attack, true, &[10, 11, 25, 26, 50]), [5, 7, 7, 9, 9]);
    }

    #[test]
    fn attack_line_is_wide_and_travel_block_compact() {
        let units = army(&[(R::Direct, 28), (R::Artillery, 8), (R::AntiAir, 6), (R::Shield, 4), (R::Utility, 2)]);
        assert_eq!(
            picture(&units, Preset::Attack, false),
            ["dddddddddddd", "uSddSddSddSu", "AAddAddAddAA", "adaadaadaada"]
        );
        assert_eq!(
            picture(&units, Preset::Growth, false),
            ["dddddddd", "uSddddSu", "AAddddAA", "dSddddSd", "aAddddAa", "adaaaada"]
        );
    }

    #[test]
    fn a_short_front_row_still_shields_the_artillery() {
        let units = army(&[(R::Direct, 3), (R::Artillery, 6), (R::Shield, 1), (R::Engineer, 1)]);
        assert_eq!(picture(&units, Preset::Attack, false), ["ddd", "aaSaaaae"]);
        // Nothing for the front row: the block closes up.
        let guns = army(&[(R::Artillery, 5), (R::Engineer, 2)]);
        assert_eq!(picture(&guns, Preset::Growth, false).len(), 2);
    }

    #[test]
    fn ships_line_up_by_class() {
        let fleet = army(&[
            (R::Frigate, 8),
            (R::Submarine, 4),
            (R::Destroyer, 5),
            (R::Battleship, 3),
            (R::Cruiser, 3),
            (R::Carrier, 1),
        ]);
        assert_eq!(picture(&fleet, Preset::Attack, true), ["fffffff", "DDBBBDD", "sCCVCDs", "ssf"]);
        assert_eq!(picture(&fleet, Preset::Growth, true), ["fffff", "DBBBD", "DCVCD", "ssDss", "ffCf"]);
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
