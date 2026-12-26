//! The map's standing props (trees, rocks, logs) with a cell index over their positions.
//!
//! Every damaging impact asks which props stand within its blast, and the AI asks for the
//! nearest reclaimable ones. A map has 5 000 to 11 000 props and a blast covers a few metres,
//! so those questions go to the cells around the point instead of to every prop. Props never
//! move: the index is built once per prop list and shared by all copies of the world; a prop
//! that is gone is simply no longer in the map of standing props.

use std::collections::BTreeMap;
use std::ops::Deref;
use std::sync::Arc;

use super::{MapProp, dist_sq};
use crate::sim::SCALE;

/// Edge of an index cell (milli-units).
const CELL: i64 = 16 * SCALE;

/// Prop ids by cell, in ascending id order within a cell.
#[derive(Debug, Default)]
struct Cells {
    x0: i64,
    y0: i64,
    cols: i64,
    rows: i64,
    ids: Vec<Vec<u32>>,
}

/// Standing props by id (reads go through [`Deref`]) plus the index.
#[derive(Debug, Clone, Default)]
pub(super) struct PropField {
    standing: BTreeMap<u32, MapProp>,
    cells: Arc<Cells>,
}

impl Deref for PropField {
    type Target = BTreeMap<u32, MapProp>;

    fn deref(&self) -> &Self::Target {
        &self.standing
    }
}

impl PropField {
    /// The props of a map; a prop's id is its place in the list.
    pub(super) fn new(props: Vec<MapProp>) -> Self {
        let standing: BTreeMap<u32, MapProp> = (0u32..).zip(props).collect();
        let cells = Arc::new(Cells::of(&standing));
        Self { standing, cells }
    }

    /// The prop's reclaim values. Its position must not change.
    pub(super) fn get_mut(&mut self, id: &u32) -> Option<&mut MapProp> {
        self.standing.get_mut(id)
    }

    pub(super) fn remove(&mut self, id: &u32) -> Option<MapProp> {
        self.standing.remove(id)
    }

    /// Standing props within `radius` of `p` as `(squared distance, id, prop)`, in no
    /// particular order.
    pub(super) fn within(&self, p: (i64, i64), radius: i64) -> impl Iterator<Item = (i128, u32, &MapProp)> {
        let lim = (radius as i128) * (radius as i128);
        self.cells
            .around(p, radius)
            .filter_map(move |id| self.standing.get(&id).map(|q| (dist_sq(p, q.pos), id, q)))
            .filter(move |(d, _, _)| *d <= lim)
    }

    /// Ids of the standing props within `radius` of `p`, ascending.
    pub(super) fn ids_within(&self, p: (i64, i64), radius: i64) -> Vec<u32> {
        let mut ids: Vec<u32> = self.within(p, radius).map(|(_, id, _)| id).collect();
        ids.sort_unstable();
        ids
    }

    #[cfg(test)]
    pub(super) fn insert(&mut self, id: u32, prop: MapProp) {
        self.standing.insert(id, prop);
        self.cells = Arc::new(Cells::of(&self.standing));
    }
}

impl Cells {
    fn of(props: &BTreeMap<u32, MapProp>) -> Self {
        let cell = |v: i64| v.div_euclid(CELL);
        let xs = || props.values().map(|p| cell(p.pos.0));
        let ys = || props.values().map(|p| cell(p.pos.1));
        let (Some(x0), Some(x1), Some(y0), Some(y1)) = (xs().min(), xs().max(), ys().min(), ys().max()) else {
            return Self::default();
        };
        let (cols, rows) = (x1 - x0 + 1, y1 - y0 + 1);
        let mut ids = vec![Vec::new(); (cols * rows) as usize];
        for (&id, p) in props {
            ids[((cell(p.pos.1) - y0) * cols + cell(p.pos.0) - x0) as usize].push(id);
        }
        Self { x0, y0, cols, rows, ids }
    }

    /// Ids in every cell that the square of half edge `radius` around `p` touches.
    fn around(&self, p: (i64, i64), radius: i64) -> impl Iterator<Item = u32> {
        let r = radius.max(0);
        let from = |v: i64, first: i64| ((v - r).div_euclid(CELL) - first).max(0);
        let to = |v: i64, first: i64, n: i64| ((v + r).div_euclid(CELL) - first).min(n - 1);
        let (cx0, cx1) = (from(p.0, self.x0), to(p.0, self.x0, self.cols));
        let (cy0, cy1) = (from(p.1, self.y0), to(p.1, self.y0, self.rows));
        (cy0..=cy1)
            .flat_map(move |y| (cx0..=cx1).map(move |x| (y * self.cols + x) as usize))
            .flat_map(|i| self.ids[i].iter().copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pseudo-random props on a 512 m map, some on cell borders and at one spot.
    fn field() -> PropField {
        let mut s = 7u64;
        let mut next = |n: i64| {
            s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((s >> 33) as i64) % n
        };
        let mut props: Vec<MapProp> = (0..2_000)
            .map(|_| MapProp { pos: (next(512 * SCALE), next(512 * SCALE)), mass: 1, energy: 0, src_xz: (0, 0) })
            .collect();
        for k in 0..32 {
            props.push(MapProp { pos: (k * CELL, k * CELL), mass: 1, energy: 0, src_xz: (0, 0) });
        }
        PropField::new(props)
    }

    #[test]
    fn the_index_finds_what_a_full_scan_finds() {
        let mut f = field();
        for id in (0..2_000).step_by(7) {
            f.remove(&id);
        }
        for (x, y) in [(0, 0), (16, 16), (100, 37), (255, 256), (511, 511), (-20, 300), (600, 600), (256, 0)] {
            let p = (x * SCALE, y * SCALE);
            for r in [0, SCALE, 5 * SCALE, 16 * SCALE, 40 * SCALE, 1_000 * SCALE] {
                let lim = (r as i128).pow(2);
                let scan: Vec<u32> = f.iter().filter(|(_, q)| dist_sq(p, q.pos) <= lim).map(|(id, _)| *id).collect();
                assert_eq!(f.ids_within(p, r), scan, "at {p:?} within {r}");
            }
        }
    }

    #[test]
    fn a_map_without_props_has_no_cells() {
        let f = PropField::new(Vec::new());
        assert!(f.ids_within((0, 0), 100 * SCALE).is_empty());
        assert!(f.is_empty());
    }
}
