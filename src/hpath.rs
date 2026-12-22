//! Phase 98: hierarchical navigation over a [`PathGrid`] (clusters → regions → portals).
//!
//! The grid is cut into [`CLUSTER`] × [`CLUSTER`] cell clusters. Inside each cluster the
//! passable cells are flood-filled (8-connected, no diagonal corner cutting — the same move
//! rule as A* and the flow fields) into *regions*. Two regions are linked when a legal move
//! crosses the border between their clusters; the crossing cells are the *portals*. On top of
//! that graph:
//!
//! * **components** (union-find over region links): O(1) "can I get there at all?", so an
//!   unreachable goal is snapped to the nearest reachable cell instead of flooding the map;
//! * **hierarchical A\*** ([`find_path`]): coarse A* over regions, then fine A* restricted to
//!   the corridor of regions on the coarse route (plus their neighbours);
//! * **coarse flow fields** ([`RegionField`]): Dijkstra over the region graph from a goal,
//!   shared by every unit of a group heading there; the fine flow field of a group is then
//!   only integrated over the corridor of regions that matter ([`RegionField::corridor_mask`]).
//!
//! Everything is integer and visits cells/regions in a fixed order: same grid → same graph.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::pathfinding::{self, PathGrid, PathRequest, PathResult};

/// Cluster edge length in grid cells (8 cells = 32 m on FA maps).
pub const CLUSTER: u32 = 8;

/// Paths shorter than this (octile cells) skip the coarse level.
const SHORT_PATH_CELLS: u32 = 2 * CLUSTER;

const DIRS: [(i32, i32, u32); 8] =
    [(1, 0, 10), (-1, 0, 10), (0, 1, 10), (0, -1, 10), (1, 1, 14), (1, -1, 14), (-1, 1, 14), (-1, -1, 14)];

/// One region: a connected set of passable cells inside one cluster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub cluster: u32,
    /// First cell (row-major scan) of the region: always passable.
    pub rep: (u32, u32),
    /// Integer centroid cell.
    pub centre: (u32, u32),
    pub cells: u32,
    pub component: u32,
}

/// The region graph of one grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavHierarchy {
    pub width: u32,
    pub height: u32,
    /// Region id + 1 per cell (0 = blocked).
    label: Vec<u32>,
    pub regions: Vec<Region>,
    /// CSR adjacency: `adj[adj_start[r]..adj_start[r + 1]]` = `(neighbour, cost)`, sorted.
    adj_start: Vec<u32>,
    adj: Vec<(u32, u32)>,
}

#[inline]
fn legal(grid: &PathGrid, x: i32, z: i32, dx: i32, dz: i32) -> bool {
    let (nx, nz) = (x + dx, z + dz);
    if nx < 0 || nz < 0 || nx >= grid.width as i32 || nz >= grid.height as i32 {
        return false;
    }
    if grid.is_blocked(nx as u32, nz as u32) {
        return false;
    }
    !(dx != 0 && dz != 0 && (grid.is_blocked(nx as u32, z as u32) || grid.is_blocked(x as u32, nz as u32)))
}

#[inline]
fn octile(a: (u32, u32), b: (u32, u32)) -> u32 {
    let dx = a.0.abs_diff(b.0);
    let dz = a.1.abs_diff(b.1);
    10 * dx.max(dz) + 4 * dx.min(dz)
}

fn find(uf: &mut [u32], mut a: u32) -> u32 {
    while uf[a as usize] != a {
        uf[a as usize] = uf[uf[a as usize] as usize];
        a = uf[a as usize];
    }
    a
}

impl NavHierarchy {
    /// Builds the region graph of `grid` (O(cells)).
    ///
    /// Each cluster's flood fill runs on a local copy of its passability padded with a blocked
    /// border, so a step needs no bounds or cluster checks (a step leaving the cluster lands on
    /// the border; a diagonal's two corner cells lie inside the cluster when its target does).
    /// Same regions, labels, links and components as the plain grid walk (`build_reference`
    /// in the tests).
    pub fn build(grid: &PathGrid) -> Self {
        let _p = crate::profiler::scope("hpath.build");
        const P: usize = CLUSTER as usize + 2;
        let (w, h) = (grid.width, grid.height);
        let blocked = grid.blocked_cells();
        let mut label = vec![0u32; (w as usize) * (h as usize)];
        let mut regions: Vec<Region> = Vec::new();
        let cw = w.div_ceil(CLUSTER);
        let ch = h.div_ceil(CLUSTER);
        let mut stack: Vec<usize> = Vec::new();
        let mut open = [false; P * P];
        let steps: [(isize, isize); 8] = DIRS.map(|(dx, dz, _)| (dx as isize, dz as isize));
        for cz in 0..ch {
            for cx in 0..cw {
                let (x0, z0) = (cx * CLUSTER, cz * CLUSTER);
                let (x1, z1) = ((x0 + CLUSTER).min(w), (z0 + CLUSTER).min(h));
                open.fill(false);
                let mut n_open = 0u32;
                for z in z0..z1 {
                    let row = (z * w) as usize;
                    let lrow = (z - z0 + 1) as usize * P + 1;
                    for x in x0..x1 {
                        let o = blocked[row + x as usize] == 0;
                        open[lrow + (x - x0) as usize] = o;
                        n_open += u32::from(o);
                    }
                }
                let (lw, lh) = (x1 - x0, z1 - z0);
                if n_open == lw * lh {
                    // A fully open cluster is one region (every step inside it is legal): the
                    // flood fill's result, computed directly.
                    let id = regions.len() as u32 + 1;
                    for z in z0..z1 {
                        label[(z * w + x0) as usize..(z * w + x1) as usize].fill(id);
                    }
                    let sx = u64::from(lh) * (u64::from(x0) + u64::from(x1 - 1)) * u64::from(lw) / 2;
                    let sz = u64::from(lw) * (u64::from(z0) + u64::from(z1 - 1)) * u64::from(lh) / 2;
                    let n = u64::from(n_open);
                    let centre = ((sx / n) as u32, (sz / n) as u32);
                    regions.push(Region { cluster: cz * cw + cx, rep: (x0, z0), centre, cells: n_open, component: 0 });
                    continue;
                }
                // Global cell index of a padded local index inside the cluster.
                let global = |li: usize| -> usize {
                    let (lx, lz) = (li % P - 1, li / P - 1);
                    (z0 as usize + lz) * w as usize + x0 as usize + lx
                };
                for z in z0..z1 {
                    for x in x0..x1 {
                        let i = (z * w + x) as usize;
                        let li = (z - z0 + 1) as usize * P + (x - x0 + 1) as usize;
                        if label[i] != 0 || !open[li] {
                            continue;
                        }
                        let id = regions.len() as u32 + 1;
                        label[i] = id;
                        stack.push(li);
                        let (mut sx, mut sz, mut n) = (0u64, 0u64, 0u32);
                        while let Some(pi) = stack.pop() {
                            sx += (x0 as usize + pi % P - 1) as u64;
                            sz += (z0 as usize + pi / P - 1) as u64;
                            n += 1;
                            for &(dx, dz) in &steps {
                                let ni = pi.wrapping_add_signed(dz * P as isize + dx);
                                if !open[ni] {
                                    continue;
                                }
                                if dx != 0
                                    && dz != 0
                                    && (!open[pi.wrapping_add_signed(dx)]
                                        || !open[pi.wrapping_add_signed(dz * P as isize)])
                                {
                                    continue;
                                }
                                let j = global(ni);
                                if label[j] == 0 {
                                    label[j] = id;
                                    stack.push(ni);
                                }
                            }
                        }
                        let mut centre = ((sx / n as u64) as u32, (sz / n as u64) as u32);
                        // A concave region's centroid may lie outside it: use the rep cell then.
                        if label[(centre.1 * w + centre.0) as usize] != id {
                            centre = (x, z);
                        }
                        regions.push(Region { cluster: cz * cw + cx, rep: (x, z), centre, cells: n, component: 0 });
                    }
                }
            }
        }
        // Links across cluster borders (each legal move whose endpoints carry different labels).
        // A move crosses a border only from the last column of a cluster or the first / last row,
        // so only those cells are visited (the pairs are sorted below: visiting order is free).
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        // Last pair pushed per (cluster column, move): runs of border cells between the same two
        // regions push it once (the sort + dedup below gives the same set either way).
        let mut last = vec![[(0u32, 0u32); 4]; cw as usize];
        let mut link = |x: u32, z: u32| {
            let a = label[(z * w + x) as usize];
            if a == 0 {
                return;
            }
            let last = &mut last[(x / CLUSTER) as usize];
            // Only moves towards +x / +z (and the +x-z diagonal) to visit each pair once.
            for (k, &(dx, dz)) in [(1i32, 0i32), (0, 1), (1, 1), (1, -1)].iter().enumerate() {
                let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                let crosses = (nx as u32) / CLUSTER != x / CLUSTER || (nz as u32) / CLUSTER != z / CLUSTER;
                if !crosses || !legal(grid, x as i32, z as i32, dx, dz) {
                    continue;
                }
                let b = label[(nz as u32 * w + nx as u32) as usize];
                if b != 0 && b != a && last[k] != (a, b) {
                    last[k] = (a, b);
                    pairs.push((a - 1, b - 1));
                    pairs.push((b - 1, a - 1));
                }
            }
        };
        for z in 0..h {
            if z % CLUSTER == 0 || z % CLUSTER == CLUSTER - 1 {
                (0..w).for_each(|x| link(x, z));
            } else {
                (CLUSTER - 1..w).step_by(CLUSTER as usize).for_each(|x| link(x, z));
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        let mut adj_start = vec![0u32; regions.len() + 1];
        let mut adj = Vec::with_capacity(pairs.len());
        for &(a, b) in &pairs {
            adj_start[a as usize + 1] += 1;
            adj.push((b, octile(regions[a as usize].centre, regions[b as usize].centre).max(1)));
        }
        for i in 0..regions.len() {
            adj_start[i + 1] += adj_start[i];
        }
        let mut uf: Vec<u32> = (0..regions.len() as u32).collect();
        for &(a, b) in &pairs {
            let (ra, rb) = (find(&mut uf, a), find(&mut uf, b));
            if ra != rb {
                let (lo, hi) = (ra.min(rb), ra.max(rb));
                uf[hi as usize] = lo;
            }
        }
        for i in 0..regions.len() as u32 {
            regions[i as usize].component = find(&mut uf, i) + 1;
        }
        Self { width: w, height: h, label, regions, adj_start, adj }
    }

    /// Region id of a cell (`None` when blocked / outside).
    pub fn region_at(&self, cell: (u32, u32)) -> Option<u32> {
        if cell.0 >= self.width || cell.1 >= self.height {
            return None;
        }
        let l = self.label[(cell.1 * self.width + cell.0) as usize];
        (l != 0).then(|| l - 1)
    }

    /// Connected component of a cell (0 = blocked).
    pub fn component_at(&self, cell: (u32, u32)) -> u32 {
        self.region_at(cell).map_or(0, |r| self.regions[r as usize].component)
    }

    pub fn neighbours(&self, r: u32) -> &[(u32, u32)] {
        &self.adj[self.adj_start[r as usize] as usize..self.adj_start[r as usize + 1] as usize]
    }

    /// Nearest passable cell around `from` (rings up to `max_r`; `from` itself if passable).
    pub fn nearest_open(&self, from: (u32, u32), max_r: u32) -> Option<(u32, u32)> {
        self.nearest_matching(from, max_r, |_, c| c != 0)
    }

    fn nearest_matching(
        &self,
        from: (u32, u32),
        max_r: u32,
        ok: impl Fn((u32, u32), u32) -> bool,
    ) -> Option<(u32, u32)> {
        let at = |x: i64, z: i64| -> Option<(u32, u32)> {
            if x < 0 || z < 0 || x >= self.width as i64 || z >= self.height as i64 {
                return None;
            }
            let c = (x as u32, z as u32);
            ok(c, self.component_at(c)).then_some(c)
        };
        let (fx, fz) = (from.0 as i64, from.1 as i64);
        if let Some(c) = at(fx, fz) {
            return Some(c);
        }
        for r in 1..=max_r as i64 {
            // Closest-first within the ring: scan the ring, keep the smallest squared distance
            // (ties: ring scan order, which is fixed).
            let mut best: Option<(i64, (u32, u32))> = None;
            for dz in -r..=r {
                for dx in -r..=r {
                    if dx.abs() != r && dz.abs() != r {
                        continue;
                    }
                    if let Some(c) = at(fx + dx, fz + dz) {
                        let d = dx * dx + dz * dz;
                        if best.is_none_or(|(bd, _)| d < bd) {
                            best = Some((d, c));
                        }
                    }
                }
            }
            if let Some((_, c)) = best {
                return Some(c);
            }
        }
        None
    }

    /// The cell closest to `goal` that is reachable from `from` (`goal` itself when it is).
    /// Searches rings around the goal first, then falls back to the reachable region whose
    /// centre is nearest. `None` only when `from` sits in no component at all.
    pub fn nearest_reachable(&self, from: (u32, u32), goal: (u32, u32)) -> Option<(u32, u32)> {
        self.nearest_reachable_avoiding(from, goal, &std::collections::BTreeSet::new())
    }

    /// [`Self::nearest_reachable`], skipping the cells in `taken` (so a group whose slots are
    /// all unreachable gets distinct stand-in cells instead of piling onto one).
    pub fn nearest_reachable_avoiding(
        &self,
        from: (u32, u32),
        goal: (u32, u32),
        taken: &std::collections::BTreeSet<(u32, u32)>,
    ) -> Option<(u32, u32)> {
        let comp = self.component_at(from);
        if comp == 0 {
            return None;
        }
        if let Some(c) = self.nearest_matching(goal, 2 * CLUSTER, |cell, c| c == comp && !taken.contains(&cell)) {
            return Some(c);
        }
        self.regions
            .iter()
            .filter(|r| r.component == comp)
            .min_by_key(|r| (octile(r.centre, goal), r.rep))
            .map(|r| r.centre)
    }

    /// Coarse A* over regions; returns the region sequence `from ..= to`.
    pub fn coarse_path(&self, from: u32, to: u32) -> Option<Vec<u32>> {
        if self.regions[from as usize].component != self.regions[to as usize].component {
            return None;
        }
        let n = self.regions.len();
        let goal_c = self.regions[to as usize].centre;
        let mut g = vec![u32::MAX; n];
        let mut parent = vec![u32::MAX; n];
        let mut open = BinaryHeap::new();
        g[from as usize] = 0;
        open.push(Reverse((octile(self.regions[from as usize].centre, goal_c), 0u32, from)));
        while let Some(Reverse((_, gc, r))) = open.pop() {
            if gc != g[r as usize] {
                continue;
            }
            if r == to {
                let mut out = vec![to];
                let mut c = to;
                while c != from {
                    c = parent[c as usize];
                    out.push(c);
                }
                out.reverse();
                return Some(out);
            }
            for &(nb, cost) in self.neighbours(r) {
                let ng = gc + cost;
                if ng < g[nb as usize] {
                    g[nb as usize] = ng;
                    parent[nb as usize] = r;
                    open.push(Reverse((ng + octile(self.regions[nb as usize].centre, goal_c), ng, nb)));
                }
            }
        }
        None
    }

    /// Per-cell mask of the regions in `set` (plus, with `ring`, their direct neighbours).
    pub fn mask_of(&self, set: &[u32], ring: bool) -> Vec<bool> {
        let mut keep = vec![false; self.regions.len()];
        for &r in set {
            keep[r as usize] = true;
            if ring {
                for &(nb, _) in self.neighbours(r) {
                    keep[nb as usize] = true;
                }
            }
        }
        self.label.iter().map(|&l| l != 0 && keep[l as usize - 1]).collect()
    }
}

/// Hierarchical A*: same contract as [`pathfinding::find_path`], plus
/// * a blocked start cell starts from the nearest open cell (units pushed onto a cliff
///   edge or a shore re-enter the grid instead of walking straight through it);
/// * an unreachable / blocked goal is replaced by the nearest reachable cell (the result's
///   last waypoint then is that cell's centre, not `req.goal`);
/// * long paths run fine A* only inside the corridor of the coarse region route.
pub fn find_path(grid: &PathGrid, hier: &NavHierarchy, req: &PathRequest) -> PathResult {
    let _p = crate::profiler::scope("hpath.find_path");
    let fail = PathResult { request_id: req.id, waypoints: Vec::new(), cost: 0, nodes_expanded: 0, found: false };
    let s_cell = grid.world_to_cell(req.start.0, req.start.1);
    let Some(start_cell) = hier.nearest_open(s_cell, 3) else {
        return fail;
    };
    let g_cell = grid.world_to_cell(req.goal.0, req.goal.1);
    let Some(goal_cell) = hier.nearest_reachable(start_cell, g_cell) else {
        return fail;
    };
    let start = if start_cell == s_cell { req.start } else { grid.cell_to_world(start_cell.0, start_cell.1) };
    // `start` differs from `req.start` only when the unit stands on a blocked cell.
    let goal = if goal_cell == g_cell { req.goal } else { grid.cell_to_world(goal_cell.0, goal_cell.1) };
    let sub = PathRequest { id: req.id, start, goal };
    let mut res = if octile(start_cell, goal_cell) <= SHORT_PATH_CELLS * 10 {
        pathfinding::find_path(grid, &sub)
    } else {
        let (Some(a), Some(b)) = (hier.region_at(start_cell), hier.region_at(goal_cell)) else {
            return fail;
        };
        match hier.coarse_path(a, b) {
            Some(route) => {
                let mask = hier.mask_of(&route, true);
                let r = pathfinding::find_path_masked(grid, &sub, Some(&mask));
                if r.found { r } else { pathfinding::find_path(grid, &sub) }
            }
            None => return fail,
        }
    };
    if res.found {
        // Off-centre first leg that would clip a blocked corner: go via the cell centre.
        let centre = grid.cell_to_world(start_cell.0, start_cell.1);
        let clips = res.waypoints.first().is_some_and(|&w| !crate::formation::line_clear(grid, req.start, w));
        if (start != req.start || clips) && res.waypoints.first() != Some(&centre) {
            res.waypoints.insert(0, centre);
        }
        // Rules 52: thin the staircase.
        res.waypoints = smooth_path(grid, req.start, std::mem::take(&mut res.waypoints));
    }
    res
}

/// Rules 52: half-width kept clear on both sides of a straightened leg (0.75 m).
pub const SMOOTH_MARGIN: i64 = crate::sim::SCALE * 3 / 4;
/// Rules 52: how many waypoints ahead one straightening step looks (bounds the cost of a
/// very long path).
const SMOOTH_LOOKAHEAD: usize = 48;

/// Rules 52 (SEB-134): string-pulls a grid path. Every waypoint a unit could skip because the
/// straight line (a [`SMOOTH_MARGIN`] wide strip) from the previous kept point to a later one
/// is open is dropped, so the unit turns only at real corners instead of at every cell step of
/// the octile staircase. The last waypoint (the goal, or the snapped end of the path) and the
/// first leg's validity are never changed: a leg that is not open is kept as A* made it.
pub fn smooth_path(grid: &PathGrid, start: (i64, i64), waypoints: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    let n = waypoints.len();
    if n < 2 {
        return waypoints;
    }
    let mut out = Vec::with_capacity(n);
    let mut anchor = start;
    let mut i = 0;
    while i < n {
        let mut best = i;
        for j in i + 1..n.min(i + SMOOTH_LOOKAHEAD) {
            if crate::formation::line_clear_wide(grid, anchor, waypoints[j], SMOOTH_MARGIN) {
                best = j;
            } else {
                break;
            }
        }
        out.push(waypoints[best]);
        anchor = waypoints[best];
        i = best + 1;
    }
    out
}

/// Coarse cost-to-goal over the region graph (Dijkstra from the goal's region).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionField {
    pub goal_region: u32,
    pub cost: Vec<u32>,
}

impl RegionField {
    pub fn compute(hier: &NavHierarchy, goal_region: u32) -> Self {
        let mut cost = vec![u32::MAX; hier.regions.len()];
        let mut open = BinaryHeap::new();
        cost[goal_region as usize] = 0;
        open.push(Reverse((0u32, goal_region)));
        while let Some(Reverse((c, r))) = open.pop() {
            if c != cost[r as usize] {
                continue;
            }
            for &(nb, w) in hier.neighbours(r) {
                let nc = c + w;
                if nc < cost[nb as usize] {
                    cost[nb as usize] = nc;
                    open.push(Reverse((nc, nb)));
                }
            }
        }
        Self { goal_region, cost }
    }

    /// Cell mask of every region whose coarse cost is at most `bound` (+ neighbour ring):
    /// the corridor a group's fine flow field has to cover.
    pub fn corridor_mask(&self, hier: &NavHierarchy, bound: u32) -> Vec<bool> {
        let set: Vec<u32> = (0..self.cost.len() as u32).filter(|&r| self.cost[r as usize] <= bound).collect();
        hier.mask_of(&set, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;

    fn wall_grid() -> PathGrid {
        // 40×24 grid, wall at x = 20 with a 2-cell gap at z = 11..12, island at x ≥ 36 sealed off.
        let mut g = PathGrid::new(40, 24, 4 * SCALE);
        for z in 0..24 {
            if !(11..13).contains(&z) {
                g.set_blocked(20, z, true);
            }
            g.set_blocked(35, z, true);
        }
        g
    }

    /// The plain grid walk [`NavHierarchy::build`] replaced (equivalence reference).
    fn build_reference(grid: &PathGrid) -> NavHierarchy {
        let (w, h) = (grid.width, grid.height);
        let mut label = vec![0u32; (w as usize) * (h as usize)];
        let mut regions: Vec<Region> = Vec::new();
        let cw = w.div_ceil(CLUSTER);
        let ch = h.div_ceil(CLUSTER);
        let mut stack: Vec<(u32, u32)> = Vec::new();
        for cz in 0..ch {
            for cx in 0..cw {
                let (x0, z0) = (cx * CLUSTER, cz * CLUSTER);
                let (x1, z1) = ((x0 + CLUSTER).min(w), (z0 + CLUSTER).min(h));
                for z in z0..z1 {
                    for x in x0..x1 {
                        let i = (z * w + x) as usize;
                        if label[i] != 0 || grid.is_blocked(x, z) {
                            continue;
                        }
                        let id = regions.len() as u32 + 1;
                        label[i] = id;
                        stack.push((x, z));
                        let (mut sx, mut sz, mut n) = (0u64, 0u64, 0u32);
                        while let Some((px, pz)) = stack.pop() {
                            sx += px as u64;
                            sz += pz as u64;
                            n += 1;
                            for &(dx, dz, _) in &DIRS {
                                if !legal(grid, px as i32, pz as i32, dx, dz) {
                                    continue;
                                }
                                let (nx, nz) = ((px as i32 + dx) as u32, (pz as i32 + dz) as u32);
                                if nx < x0 || nx >= x1 || nz < z0 || nz >= z1 {
                                    continue;
                                }
                                let j = (nz * w + nx) as usize;
                                if label[j] == 0 {
                                    label[j] = id;
                                    stack.push((nx, nz));
                                }
                            }
                        }
                        let mut centre = ((sx / n as u64) as u32, (sz / n as u64) as u32);
                        // A concave region's centroid may lie outside it: use the rep cell then.
                        if label[(centre.1 * w + centre.0) as usize] != id {
                            centre = (x, z);
                        }
                        regions.push(Region { cluster: cz * cw + cx, rep: (x, z), centre, cells: n, component: 0 });
                    }
                }
            }
        }
        // Links across cluster borders (each legal move whose endpoints carry different labels).
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for z in 0..h {
            for x in 0..w {
                let a = label[(z * w + x) as usize];
                if a == 0 {
                    continue;
                }
                // Only moves towards +x / +z (and the +x-z diagonal) to visit each pair once.
                for &(dx, dz) in &[(1i32, 0i32), (0, 1), (1, 1), (1, -1)] {
                    let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                    let crosses = (nx as u32) / CLUSTER != x / CLUSTER || (nz as u32) / CLUSTER != z / CLUSTER;
                    if !crosses || !legal(grid, x as i32, z as i32, dx, dz) {
                        continue;
                    }
                    let b = label[(nz as u32 * w + nx as u32) as usize];
                    if b != 0 && b != a {
                        pairs.push((a - 1, b - 1));
                        pairs.push((b - 1, a - 1));
                    }
                }
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        let mut adj_start = vec![0u32; regions.len() + 1];
        let mut adj = Vec::with_capacity(pairs.len());
        for &(a, b) in &pairs {
            adj_start[a as usize + 1] += 1;
            adj.push((b, octile(regions[a as usize].centre, regions[b as usize].centre).max(1)));
        }
        for i in 0..regions.len() {
            adj_start[i + 1] += adj_start[i];
        }
        let mut uf: Vec<u32> = (0..regions.len() as u32).collect();
        for &(a, b) in &pairs {
            let (ra, rb) = (find(&mut uf, a), find(&mut uf, b));
            if ra != rb {
                let (lo, hi) = (ra.min(rb), ra.max(rb));
                uf[hi as usize] = lo;
            }
        }
        for i in 0..regions.len() as u32 {
            regions[i as usize].component = find(&mut uf, i) + 1;
        }
        NavHierarchy { width: w, height: h, label, regions, adj_start, adj }
    }

    #[test]
    fn build_matches_the_plain_grid_walk_on_random_grids() {
        // Sizes on and off the cluster grid, densities from open to maze-like.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for &(w, h) in &[(1u32, 1u32), (8, 8), (9, 7), (40, 24), (64, 64), (37, 53), (128, 96)] {
            for density in [0u64, 10, 30, 45, 60, 90] {
                let mut g = PathGrid::new(w, h, 4 * SCALE);
                for z in 0..h {
                    for x in 0..w {
                        if next() % 100 < density {
                            g.set_blocked(x, z, true);
                        }
                    }
                }
                assert_eq!(NavHierarchy::build(&g), build_reference(&g), "{w}x{h} density {density}");
            }
        }
        assert_eq!(NavHierarchy::build(&wall_grid()), build_reference(&wall_grid()));
    }

    #[test]
    fn regions_components_and_reachability() {
        let g = wall_grid();
        let h = NavHierarchy::build(&g);
        let a = h.component_at((2, 2));
        assert_ne!(a, 0);
        assert_eq!(h.component_at((30, 20)), a, "through the gap");
        assert_ne!(h.component_at((38, 2)), a, "sealed island");
        assert_eq!(h.component_at((20, 0)), 0);
        // Goal on the island → nearest reachable cell is just west of the x = 35 wall.
        let c = h.nearest_reachable((2, 2), (38, 5)).unwrap();
        assert_eq!(h.component_at(c), a);
        assert_eq!(c.0, 34);
        assert_eq!(NavHierarchy::build(&g), h, "deterministic");
    }

    #[test]
    fn hierarchical_path_goes_through_the_gap_and_matches_plain_cost_closely() {
        let g = wall_grid();
        let h = NavHierarchy::build(&g);
        let req = PathRequest { id: 1, start: (6 * SCALE, 6 * SCALE), goal: (130 * SCALE, 10 * SCALE) };
        let plain = pathfinding::find_path(&g, &req);
        let hier = find_path(&g, &h, &req);
        assert!(plain.found && hier.found);
        assert!(hier.cost <= plain.cost * 11 / 10, "{} vs {}", hier.cost, plain.cost);
        // Waypoints are pruned to the corners: one stands by the gap (cells x 17..=23, z 9..=14).
        assert!(
            hier.waypoints
                .iter()
                .any(|w| (17..=23).contains(&(w.0 / (4 * SCALE))) && (9..=14).contains(&(w.1 / (4 * SCALE)))),
            "routes through the gap: {:?}",
            hier.waypoints
        );
        // Unreachable goal: snapped, no full-map flood, still a path.
        let req = PathRequest { id: 2, start: (6 * SCALE, 6 * SCALE), goal: (150 * SCALE, 10 * SCALE) };
        let r = find_path(&g, &h, &req);
        assert!(r.found);
        assert_eq!(g.world_to_cell(r.waypoints.last().unwrap().0, 0).0, 34);
        // Blocked start (pushed into the wall): starts from the nearest open cell.
        let req = PathRequest { id: 3, start: (82 * SCALE, 2 * SCALE), goal: (6 * SCALE, 6 * SCALE) };
        assert!(find_path(&g, &h, &req).found);
    }

    #[test]
    fn region_field_corridor_covers_the_route() {
        let g = wall_grid();
        let h = NavHierarchy::build(&g);
        let goal = h.region_at((30, 12)).unwrap();
        let f = RegionField::compute(&h, goal);
        let start = h.region_at((2, 2)).unwrap();
        let mask = f.corridor_mask(&h, f.cost[start as usize]);
        assert!(mask[(2 * g.width + 2) as usize]);
        assert!(mask[(12 * g.width + 20) as usize], "gap cell in corridor");
        assert!(!mask[(5 * g.width + 38) as usize], "island never");
    }
}
