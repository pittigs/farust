//! Phase 252: several army groups.
//!
//! The one main army (gather / attack / retreat / defend, [`Smart::plan_army`]) keeps the
//! push; beside it stand defender groups, one per approach where enemy ground units are in
//! sight now (Phase 258's fronts: the base or an own extractor). Their number follows the
//! enemy groups seen and their size the enemy mass met there: `group_cover` permille of it,
//! less the static defence already standing there. Each group takes the nearest free army
//! units, the approach with the largest shortfall first, so spare strength goes where it is
//! needed most; a group keeps its units while it walks there through the fog and lets them go
//! back to the push once it stands at the approach and sees nothing. Only when the groups
//! cannot cover an approach does the whole main army turn to defend it (the rules-49 switch).
//! Fog-honest: fronts come from contacts only. Need-on profiles only, not `pre252:`.
//!
//! Also the scripted `prong` opponent of `ai-tune respond` ([`Smart::plan_prongs`]): the
//! rush's waves split in two, one at the base and one at a flank expansion.

use super::needs::{FRONT_MERGE, FRONT_OWN};
use super::*;

/// What the defender groups did this think.
#[derive(Debug, Default)]
pub(super) struct GroupPlan {
    /// Units in a defender group (they sit out the main army's orders).
    pub members: BTreeSet<UnitId>,
    /// The approach whose shortfall the groups could not cover (largest first), if any.
    pub uncovered: Option<(i64, i64)>,
}

impl Smart {
    /// Phase 252: the army groups are on (the approaches are, not a pre-252 contestant, and
    /// `group_cover` is above 0; at 0 the army plays the rules-49 defence switch).
    pub(super) fn groups_on(&self) -> bool {
        self.fronts_on() && !self.pre252 && self.needs.w.group_cover > 0
    }

    /// Phase 252: forms the defender groups from `army` (the main army's units), sends them
    /// to their approaches, and returns who is in one. `attacking`: the main push is out, so
    /// only units at home (or already in a group) may join one.
    pub(super) fn plan_groups(&mut self, v: &View, army: &[&Unit], attacking: bool, out: &mut Out) -> GroupPlan {
        let mut plan = GroupPlan::default();
        if !self.groups_on() {
            return plan;
        }
        let tick = v.tick;
        let p = v.p;
        let cat = v.w.catalog();
        let cover = self.needs.w.group_cover;
        let mass = |u: &Unit| cat.get(&u.type_id).map_or(0, |t| t.cost_mass / SCALE);
        let prev = std::mem::take(&mut self.group_of);
        let fronts = &self.needs.fronts;
        // Each previous member belongs to the front nearest the place it was sent to.
        let front_of_prev = |at: (i64, i64)| {
            fronts
                .iter()
                .enumerate()
                .filter(|(_, f)| d2(f.pos, at) <= sq(FRONT_MERGE))
                .min_by_key(|(i, f)| (d2(f.pos, at), *i))
                .map(|(i, _)| i)
        };
        let mut prev_of: BTreeMap<UnitId, usize> = BTreeMap::new();
        for u in army {
            if let Some(i) = prev.get(&u.id).and_then(|at| front_of_prev(*at)) {
                prev_of.insert(u.id, i);
            }
        }
        // What each front asks for: the enemy ground mass in sight there (or, while its group
        // walks there through the fog, of the latest sighting), less the static defence. A
        // member has arrived when it stands at the front or has finished its order (as near
        // as the ground lets it: a front across a cliff is not walked to for ever).
        let arrived = |u: &Unit, f: (i64, i64)| {
            d2(pos(u), f) <= sq(FRONT_OWN) || (u.orders.is_empty() && !self.recent(u.id, tick, p.reorder))
        };
        let mut need: Vec<i64> = vec![0; fronts.len()];
        let mut threat_at: Vec<i64> = vec![0; fronts.len()];
        for (i, f) in fronts.iter().enumerate() {
            let walking = prev_of.iter().any(|(_, &j)| j == i)
                && !army.iter().any(|u| prev_of.get(&u.id) == Some(&i) && arrived(u, f.pos));
            let threat = if f.now > 0 {
                f.now
            } else if walking {
                f.met
            } else {
                0
            };
            threat_at[i] = threat;
            need[i] = (threat * cover / 1_000 - f.own_def).max(0);
        }
        if need.iter().all(|n| *n == 0) {
            return plan;
        }
        let eligible = |u: &Unit| !attacking || prev_of.contains_key(&u.id) || d2(pos(u), v.gather) <= sq(50 * U);
        let mut got: Vec<i64> = vec![0; fronts.len()];
        let mut assigned: BTreeMap<UnitId, usize> = BTreeMap::new();
        // Members stay with their front while it still asks for them, nearest first.
        let mut stay: Vec<(&Unit, usize)> = army.iter().filter_map(|u| prev_of.get(&u.id).map(|&i| (*u, i))).collect();
        stay.sort_by_key(|(u, i)| (*i, d2(pos(u), fronts[*i].pos), u.id));
        for (u, i) in stay {
            if got[i] < need[i] {
                got[i] += mass(u);
                assigned.insert(u.id, i);
            }
        }
        // Then the free units go, one at a time, to the front short of the most, nearest first.
        let mut free: Vec<&Unit> =
            army.iter().copied().filter(|u| !assigned.contains_key(&u.id) && eligible(u)).collect();
        while let Some(i) =
            (0..fronts.len()).filter(|&i| got[i] < need[i]).max_by_key(|&i| (need[i] - got[i], std::cmp::Reverse(i)))
        {
            let Some(k) = (0..free.len()).min_by_key(|&k| (d2(pos(free[k]), fronts[i].pos), free[k].id)) else {
                break;
            };
            let u = free.swap_remove(k);
            got[i] += mass(u);
            assigned.insert(u.id, i);
        }
        // While the main army only gathers, `group_spare` permille of its spare strength joins
        // the groups too: each unit to the front where the own mass stands lowest against the
        // enemy mass there.
        if !attacking {
            let pool: i64 = free.iter().map(|u| mass(u)).sum::<i64>() * self.needs.w.group_spare / 1_000;
            let mut sent = 0;
            while sent < pool {
                let Some(i) = (0..fronts.len())
                    .filter(|&i| threat_at[i] > 0)
                    .min_by_key(|&i| ((got[i] + fronts[i].own_def) * 1_000 / threat_at[i], i))
                else {
                    break;
                };
                let Some(k) = (0..free.len()).min_by_key(|&k| (d2(pos(free[k]), fronts[i].pos), free[k].id)) else {
                    break;
                };
                let u = free.swap_remove(k);
                got[i] += mass(u);
                sent += mass(u).max(1);
                assigned.insert(u.id, i);
            }
        }
        plan.uncovered = (0..fronts.len())
            .filter(|&i| got[i] < need[i])
            .max_by_key(|&i| (need[i] - got[i], std::cmp::Reverse(i)))
            .map(|i| fronts[i].pos);
        // Orders: members attack-move to their front; units let go return to the rally point.
        let mut by_front: BTreeMap<usize, Vec<UnitId>> = BTreeMap::new();
        for u in army {
            if let Some(&i) = assigned.get(&u.id) {
                let t = fronts[i].pos;
                self.group_of.insert(u.id, t);
                plan.members.insert(u.id);
                if self.needs(u, t, 20 * U, tick, p.reorder) {
                    by_front.entry(i).or_default().push(u.id);
                }
            }
        }
        let released: Vec<UnitId> = army
            .iter()
            .filter(|u| {
                prev.contains_key(&u.id) && !assigned.contains_key(&u.id) && !self.recent(u.id, tick, p.reorder)
            })
            .map(|u| u.id)
            .collect();
        let targets: Vec<(i64, i64)> = self.needs.fronts.iter().map(|f| f.pos).collect();
        for (i, ids) in by_front {
            self.push_group(out, ids, targets[i], 0, tick);
        }
        if !attacking {
            self.push_group(out, released, v.gather, 0, tick);
        }
        plan
    }

    /// Phase 252 (scripted `prong` opponent): the rush's fixed waves, each split in two by
    /// unit id: one half at the enemy base (the push's own target), the other at the flank
    /// mass point of the enemy half that lies farthest from the main road. Never retreats.
    pub(super) fn plan_prongs(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let army = self.task_units(v, Task::Army);
        let alive: BTreeSet<UnitId> = army.iter().map(|u| u.id).collect();
        self.prong_of.retain(|id, _| alive.contains(id));
        let home: Vec<&Unit> = army.iter().copied().filter(|u| !self.prong_of.contains_key(&u.id)).collect();
        if self.phase == Phase::Attack && self.prong_of.is_empty() {
            self.set_phase(Phase::Gather, tick);
            self.prong_target = [None; 2];
        }
        let ids: Vec<UnitId> = home
            .iter()
            .filter(|u| u.orders.is_empty() && d2(pos(u), v.gather) > sq(30 * U) && !self.recent(u.id, tick, p.reorder))
            .map(|u| u.id)
            .collect();
        self.push_group(out, ids, v.gather, 0, tick);
        if self.phase != Phase::Attack {
            let wave = (p.wave_units.max(1) + p.wave_grow * self.waves as usize).min(30);
            if home.len() < wave {
                return;
            }
            let power: i64 = home.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
            let Some(main) = self.choose_target(v, v.gather, power, None).map(|t| t.0).or(v.focus.map(|f| f.1)) else {
                return;
            };
            let flank = self.prong_flank(v, main).unwrap_or(main);
            let mut ids: Vec<UnitId> = home.iter().map(|u| u.id).collect();
            ids.sort_unstable();
            let mut halves = [Vec::new(), Vec::new()];
            for (k, id) in ids.into_iter().enumerate() {
                self.prong_of.insert(id, (k % 2) as u8);
                halves[k % 2].push(id);
            }
            self.prong_target = [Some(main), Some(flank)];
            self.set_phase(Phase::Attack, tick);
            self.waves += 1;
            self.behaviour.attacks += 1;
            for (k, h) in halves.into_iter().enumerate() {
                self.push_group(out, h, if k == 0 { main } else { flank }, 0, tick);
            }
            return;
        }
        for k in 0..2u8 {
            let units: Vec<&Unit> = army.iter().copied().filter(|u| self.prong_of.get(&u.id) == Some(&k)).collect();
            let Some(mut t) = self.prong_target[k as usize] else { continue };
            if units.is_empty() {
                continue;
            }
            let c = centroid(&units).unwrap_or(t);
            let arrived = units.iter().any(|u| d2(pos(u), t) <= sq(20 * U));
            let left = v.contacts.iter().any(|k| !k.air && d2(k.pos, t) <= sq(35 * U));
            if arrived && !left {
                let power: i64 = units.iter().map(|u| ai_threat::unit_power(u).surface as i64).sum();
                if let Some((nt, _)) = self.choose_target(v, c, power, Some(t)) {
                    t = nt;
                    self.prong_target[k as usize] = Some(t);
                }
            }
            let ids: Vec<UnitId> =
                units.iter().filter(|u| self.needs(u, t, 25 * U, tick, p.reorder)).map(|u| u.id).collect();
            self.push_group(out, ids, t, 0, tick);
        }
    }

    /// The flank target of a two-prong wave aimed at `main`: of the mass points nearer `main`
    /// than the own start (the enemy half), the one farthest from the road start → `main`.
    fn prong_flank(&self, v: &View, main: (i64, i64)) -> Option<(i64, i64)> {
        let (a, b) = (v.start, main);
        let (dx, dy) = ((b.0 - a.0) as i128, (b.1 - a.1) as i128);
        let len = ((dx * dx + dy * dy) as f64).sqrt().max(1.0) as i128;
        v.w.mass_points()
            .iter()
            .copied()
            .filter(|&m| d2(m, main) < d2(m, v.start) && d2(m, main) > sq(40 * U))
            .map(|m| {
                let cross = (dx * (m.1 - a.1) as i128 - dy * (m.0 - a.0) as i128).abs() / len;
                (cross, std::cmp::Reverse(m), m)
            })
            .max()
            .map(|x| x.2)
    }
}
