//! Issue #40: the units of a match by id.
//!
//! Every sim system walks all units in ascending id order and looks single ones up by id, tens
//! of thousands of times per tick. A `BTreeMap` with the whole [`Unit`] inside pays for each
//! lookup with a walk through the tree. Ids only ever grow, so the units can lie in one list in
//! id order, with a table from id to place: a lookup is two reads, and a walk reads memory in
//! order. A dead unit leaves an empty place; the list closes up once a quarter of it is empty.
//!
//! The order of every walk is the order of the ids, exactly as in the `BTreeMap`.

use super::{Unit, UnitId};

/// Empty places the list may hold before it closes up, whatever its length.
const MIN_HOLES: usize = 64;

#[derive(Debug, Clone, Default)]
pub(super) struct UnitMap {
    /// Ascending ids; `None` where a unit was removed.
    slots: Vec<Option<Unit>>,
    /// Id → place in `slots` plus one (0: no such unit).
    place: Vec<u32>,
    len: usize,
}

impl UnitMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    fn slot(&self, id: UnitId) -> Option<usize> {
        (*self.place.get(id as usize)? as usize).checked_sub(1)
    }

    pub fn contains_key(&self, id: &UnitId) -> bool {
        self.slot(*id).is_some()
    }

    #[inline]
    pub fn get(&self, id: &UnitId) -> Option<&Unit> {
        self.slots[self.slot(*id)?].as_ref()
    }

    #[inline]
    pub fn get_mut(&mut self, id: &UnitId) -> Option<&mut Unit> {
        let k = self.slot(*id)?;
        self.slots[k].as_mut()
    }

    /// Adds `unit` under its own id. New ids are the largest so far; any other id is sorted in
    /// (slow, but right).
    pub fn insert(&mut self, id: UnitId, unit: Unit) -> Option<Unit> {
        debug_assert_eq!(id, unit.id, "a unit is filed under its own id");
        if let Some(k) = self.slot(id) {
            return self.slots[k].replace(unit);
        }
        if self.place.len() <= id as usize {
            self.place.resize(id as usize + 1, 0);
        }
        self.len += 1;
        let last = self.slots.iter().rev().flatten().next().map(|u| u.id);
        if last.is_none_or(|l| l < id) {
            self.slots.push(Some(unit));
            self.place[id as usize] = self.slots.len() as u32;
        } else {
            self.slots.retain(Option::is_some);
            let at = self.slots.partition_point(|s| s.as_ref().is_some_and(|u| u.id < id));
            self.slots.insert(at, Some(unit));
            self.renumber();
        }
        None
    }

    pub fn remove(&mut self, id: &UnitId) -> Option<Unit> {
        let k = self.slot(*id)?;
        self.place[*id as usize] = 0;
        self.len -= 1;
        let gone = self.slots[k].take();
        self.close_up();
        gone
    }

    /// Keeps the units `keep` accepts (asked in id order).
    pub fn retain(&mut self, mut keep: impl FnMut(&UnitId, &mut Unit) -> bool) {
        for s in &mut self.slots {
            if let Some(u) = s {
                let id = u.id;
                if !keep(&id, u) {
                    *s = None;
                    self.place[id as usize] = 0;
                    self.len -= 1;
                }
            }
        }
        self.close_up();
    }

    fn close_up(&mut self) {
        let holes = self.slots.len() - self.len;
        if holes > MIN_HOLES && holes * 4 > self.slots.len() {
            self.slots.retain(Option::is_some);
            self.renumber();
        }
    }

    fn renumber(&mut self) {
        for (k, u) in self.slots.iter().enumerate() {
            if let Some(u) = u {
                self.place[u.id as usize] = k as u32 + 1;
            }
        }
    }

    pub fn values(&self) -> impl DoubleEndedIterator<Item = &Unit> + Clone {
        self.slots.iter().flatten()
    }

    pub fn values_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut Unit> {
        self.slots.iter_mut().flatten()
    }

    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &UnitId> + Clone {
        self.values().map(|u| &u.id)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&UnitId, &Unit)> + Clone {
        self.values().map(|u| (&u.id, u))
    }
}

impl std::ops::Index<&UnitId> for UnitMap {
    type Output = Unit;

    fn index(&self, id: &UnitId) -> &Unit {
        self.get(id).expect("no unit with this id")
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{test_world, ty};
    use super::super::{Command, PAR_MIN, Role};
    use super::*;
    use crate::sim::SCALE;
    use std::collections::BTreeMap;

    /// Random inserts, removals and sweeps give the same answers as a `BTreeMap`, in the same
    /// order, across several times the list closes up.
    #[test]
    fn unit_map_answers_like_a_btree_map() {
        let sample = {
            let mut w = test_world(1);
            let id = w.spawn_unit(0, "RT", (60_000, 60_000)).expect("spawned");
            w.units.get(&id).expect("there").clone()
        };
        let unit = |id: UnitId, hp: i64| Unit { id, hp, ..sample.clone() };
        let (mut a, mut b) = (UnitMap::new(), BTreeMap::new());
        let mut rng = 0x1234_5678_9abc_def0_u64;
        let mut next = 1;
        for step in 0..6_000_i64 {
            rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            let r = (rng >> 33) as u32;
            // Grows at first, shrinks later, so the list closes up more than once.
            let grow = if step < 2_500 { 7 } else { 3 };
            match r % 10 {
                k if k < grow => {
                    // Ids skip (wrecks share the counter); now and then an old gap is filled.
                    next += 1 + r / 10 % 3;
                    let id = if r.is_multiple_of(97) { 1 + r % next } else { next };
                    let (x, y) = (a.insert(id, unit(id, step)), b.insert(id, unit(id, step)));
                    assert_eq!(x.map(|u| u.hp), y.map(|u| u.hp));
                }
                9 if step % 50 == 0 => {
                    a.retain(|id, u| id % 7 != 0 && u.hp % 11 != 0);
                    b.retain(|id, u| id % 7 != 0 && u.hp % 11 != 0);
                }
                _ => {
                    let id = r / 10 % next + 1;
                    assert_eq!(a.remove(&id).map(|u| u.hp), b.remove(&id).map(|u| u.hp));
                }
            }
            let id = r / 7 % next;
            assert_eq!(a.contains_key(&id), b.contains_key(&id));
            assert_eq!(a.get(&id).map(|u| u.hp), b.get(&id).map(|u| u.hp));
            if let (Some(x), Some(y)) = (a.get_mut(&id), b.get_mut(&id)) {
                x.hp += 1;
                y.hp += 1;
            }
            assert_eq!(a.len(), b.len());
            if step % 40 == 0 {
                assert!(a.keys().eq(b.keys()));
                assert!(a.values().map(|u| u.hp).eq(b.values().map(|u| u.hp)));
                assert!(a.iter().rev().map(|(k, _)| k).eq(b.keys().rev()));
            }
        }
        assert!(a.slots.len() - a.len() <= MIN_HOLES.max(a.slots.len() / 4), "the list closes up");
    }

    /// The shells of a big battle and the routes of a big formation come out the same with and
    /// without the worker pool (the passes of issue #40 only run in parallel from [`PAR_MIN`]).
    #[test]
    fn big_battle_is_the_same_on_one_thread_and_many() {
        let run = |threads: usize| {
            let mut w = test_world(7);
            // A slow shell, so that many are in the air, and a wall with one gap on the way.
            let mut gun = ty("RGUN", Role::Mobile, 500, 300, 25, 26);
            gun.weapons[0].beam = false;
            gun.weapons[0].muzzle_velocity = SCALE;
            w.catalog.types.insert("RGUN".into(), gun);
            let grid = std::sync::Arc::make_mut(&mut w.grid);
            for y in (0..64).filter(|y| !(24..28).contains(y)) {
                grid.set_blocked(32, y, true);
            }
            if threads > 1 {
                w.set_worker_pool(Some(std::sync::Arc::new(crate::jobs::WorkerPool::new(threads))));
            }
            let mut side = [Vec::new(), Vec::new()];
            for i in 0..400_i64 {
                for (army, x0) in [(0u8, 65), (1, 135)] {
                    let p = ((x0 + i % 20 * 3) * SCALE, (70 + i / 20 * 3) * SCALE);
                    side[army as usize].extend(w.spawn_unit(army, "RGUN", p));
                }
            }
            let [a, b] = side;
            w.issue(0, Command::AttackMove { units: a, x: 180_000, y: 90_000, queue: false });
            w.issue(1, Command::AttackMove { units: b, x: 90_000, y: 90_000, queue: false });
            let mut most = 0;
            for _ in 0..300 {
                w.step();
                most = most.max(w.projectiles.values().filter(|p| p.direct).count());
            }
            (w.state_hash(), most)
        };
        let (one, many) = (run(1), run(8));
        assert!(one.1 >= PAR_MIN, "enough shells in the air: {}", one.1);
        assert_eq!(one, many);
    }
}
