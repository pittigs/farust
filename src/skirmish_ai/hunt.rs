//! SEB-143: hunting with intel in modes won by destroying everything (supremacy /
//! annihilation).
//!
//! Since rules 54 weapons only pick targets their army sees or holds on radar, so the army
//! has to *find* what is left. A competent player keeps track of which parts of the map
//! were actually looked at, and when, and checks the places it knows least about:
//!
//! - **Swept cells.** A threat-map cell counts as swept at a tick only when its whole square
//!   lay inside an own (or allied) unit's vision, or inside a radar's reach with no radar
//!   contact in it. The threat map's own sight flag is coarser (a cell whose centre is in
//!   sight), which is how an extractor at the edge of a "seen" cell stayed alive for good.
//! - **Known targets first.** Remembered enemy structures (threat-map memory), units in
//!   sight, radar contacts and enemy starts never swept are what the army attacks. Mass
//!   points and empty ground are no attack targets while anything is known, so the army no
//!   longer crosses the map to mass points nobody has looked at.
//! - **Sweep.** With nothing known the army splits into detachments, each at least the
//!   profile's own minimum attack power (or the threat remembered there), and sends them to
//!   the cells it knows least about: never swept first, then the longest unseen, weighted by
//!   the mass points and starts in the cell (where structures stand) and discounted by the
//!   way there. As cells are swept they drop off and the detachments move on.
//!
//! Fog-honest: only the army's (and its allies') own units and radars feed it; mass points and
//! start positions are public map knowledge.

use super::*;

/// The modes this layer plays: everything of the enemy must die.
pub(super) fn sweeping(w: &Skirmish) -> bool {
    matches!(w.options().victory, VictoryCondition::Supremacy | VictoryCondition::Annihilation)
        && w.map_script().is_none()
        && w.mode().is_none_or(|m| m.wave_army.is_none())
}

/// Swept-cell memory of one army.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Hunt {
    /// Last tick each threat-map cell was swept (0 = never).
    pub swept: Vec<u64>,
    /// Radar contacts of this think, one per cell (positions only: unidentified).
    pub blips: Vec<(i64, i64)>,
    /// Strongest enemy surface force (mobile and static) seen at once, fading as the threat
    /// map's structure memory fades, and the tick it was last updated.
    pub peak: i64,
    pub peak_tick: u64,
}

/// Half the diagonal of a square cell of edge `cell` (rounded up): a point in the cell is at
/// most this far from its centre.
fn half_diag(cell: i64) -> i64 {
    isqrt((cell as i128) * (cell as i128) / 2) as i64 + 1
}

impl Smart {
    /// Marks the cells swept this think and gathers radar contacts (sweeping modes only).
    pub(super) fn hunt_update(&mut self, v: &View) {
        if !sweeping(v.w) {
            return;
        }
        let w = v.w;
        let tick = v.tick;
        let tm = self.threat.as_ref().expect("threat map");
        let n = tm.len();
        if self.hunt.swept.len() != n {
            self.hunt.swept = vec![0; n];
        }
        let hd = half_diag(tm.cell);
        // Cells holding an enemy the army sees or has on radar: radar sweeps only empty cells.
        let mut occupied = vec![false; n];
        self.hunt.blips.clear();
        for u in w.units().filter(|u| u.alive && w.are_enemies(self.army, u.army)) {
            let p = pos(u);
            let i = tm.index(p);
            match tm.vis[i] {
                VIS_SIGHT => occupied[i] = true,
                VIS_RADAR if !w.in_spore_cloud(u) => {
                    if !occupied[i] && u.domain != NavDomain::Air {
                        self.hunt.blips.push(p);
                    }
                    occupied[i] = true;
                }
                _ => {}
            }
        }
        let now: i64 = v.contacts.iter().filter(|k| !k.air).map(|k| k.power.surface as i64).sum();
        let faded = ai_threat::decay(
            self.hunt.peak.min(i32::MAX as i64) as i32,
            tick.saturating_sub(self.hunt.peak_tick),
            ai_threat::STATIC_HALF_LIFE,
        ) as i64;
        self.hunt.peak = faded.max(now);
        self.hunt.peak_tick = tick;
        let (cols, rows, cell) = (tm.cols, tm.rows, tm.cell);
        let mark = |p: (i64, i64), reach: i64, radar: bool, swept: &mut [u64]| {
            // Cells whose whole square lies within `reach` of `p`.
            let r = reach - hd;
            if r < 0 {
                return;
            }
            let lim = sq(r);
            let (x0, y0) = (((p.0 - r) / cell).clamp(0, cols - 1), ((p.1 - r) / cell).clamp(0, rows - 1));
            let (x1, y1) = (((p.0 + r) / cell).clamp(0, cols - 1), ((p.1 + r) / cell).clamp(0, rows - 1));
            for cy in y0..=y1 {
                for cx in x0..=x1 {
                    let c = (cx * cell + cell / 2, cy * cell + cell / 2);
                    let i = (cy * cols + cx) as usize;
                    if d2(c, p) <= lim && !(radar && occupied[i]) {
                        swept[i] = tick;
                    }
                }
            }
        };
        for u in w.units().filter(|u| u.alive && w.are_allies(self.army, u.army) && u.carried_by.is_none()) {
            let p = pos(u);
            mark(p, u.vision_radius, false, &mut self.hunt.swept);
            if u.radar_radius > u.vision_radius {
                mark(p, u.radar_radius, true, &mut self.hunt.swept);
            }
        }
    }

    /// What of the enemy is known to attack, best first `(position, score)`: units in
    /// sight, radar contacts, remembered structures and enemy starts never swept, valued as
    /// [`Smart::choose_target`] values them and discounted by the way there.
    pub(super) fn known_places(&self, v: &View, from: (i64, i64)) -> Vec<((i64, i64), i64)> {
        let tm = self.tm();
        let mut out: Vec<((i64, i64), i64)> = Vec::new();
        for k in v.contacts.iter().filter(|k| !k.air) {
            out.push((k.pos, if k.structure { 120 } else { 80 }));
        }
        for &b in &self.hunt.blips {
            out.push((b, 80));
        }
        for i in 0..tm.len() {
            let (e, d) = (tm.eco[i] as i64, tm.defense[i] as i64);
            if e > 0 || d > 0 {
                out.push((tm.center(i), e + d / 4 + 50));
            }
        }
        for &(_, s) in &v.enemy_starts {
            if self.never_swept(s) {
                out.push((s, 400));
            }
        }
        let blocked =
            |pt: (i64, i64)| self.unreachable.iter().any(|(b, until)| v.tick < *until && d2(pt, *b) <= sq(40 * U));
        out.retain(|(p, _)| v.w.in_playable(p.0, p.1) && !blocked(*p));
        for (p, val) in &mut out {
            *val = *val * 1_000 / (dist(from, *p) / U + 64);
        }
        out.sort_by_key(|(p, s)| (std::cmp::Reverse(*s), *p));
        out
    }

    /// Whether unit `u` can get within its weapon range of `p` (land units by land,
    /// amphibious and hover units by either, aircraft anywhere): an island extractor is in
    /// reach of artillery on the shore.
    fn reaches(&self, u: &Unit, p: (i64, i64)) -> bool {
        let range = u.weapons.iter().map(|w| isqrt(w.range_sq) as i64).max().unwrap_or(0);
        let slack = range.max(self.tm().cell / 2);
        let reach = |r: &Option<Reach>| r.as_ref().is_none_or(|r| r.near_world(p, slack));
        match u.domain {
            NavDomain::Air => true,
            NavDomain::Amphibious => reach(&self.amph) || reach(&self.land),
            NavDomain::Land => reach(&self.land),
            NavDomain::Naval => false,
        }
    }

    pub(super) fn hunt_known(&self, v: &View) -> bool {
        !self.known_places(v, v.start).is_empty()
    }

    /// Power a detachment needs: enough for the strongest enemy surface force seen at once
    /// or the whole one remembered now, whichever is more (it may gather on any one
    /// detachment), at the profile's attack ratio, and at least the profile's minimum
    /// attack power.
    pub(super) fn detachment_need(&self, v: &View) -> i64 {
        let tm = self.tm();
        let enemy: i64 = tm.mobile.iter().zip(&tm.defense).map(|(m, d)| (*m as i64) + (*d as i64)).sum();
        (enemy.max(self.hunt.peak) * v.p.attack_ratio / 100).max(v.p.min_attack_power).max(1)
    }

    /// Detachments the army `power` makes: one until every enemy start has been swept (the
    /// enemy's bases were seen, so its strength is not a guess), then as many as the power
    /// carries ([`Self::detachment_need`] each).
    pub(super) fn detachments(&self, v: &View, power: i64) -> usize {
        if v.enemy_starts.iter().any(|(_, s)| self.never_swept(*s)) {
            return 1;
        }
        (power / self.detachment_need(v)).max(1) as usize
    }

    pub(super) fn never_swept(&self, p: (i64, i64)) -> bool {
        self.hunt.swept.get(self.tm().index(p)).is_none_or(|t| *t == 0)
    }

    /// Cells to sweep, best first: `(centre, score)`. Score: ticks since the cell was swept
    /// (never: the whole game so far, plus one), times one plus the mass points not held by
    /// the team and enemy starts in it, per metre of the way there (plus the same 64 m the
    /// attack target choice adds).
    pub(super) fn sweep_places(&self, v: &View, from: (i64, i64)) -> Vec<((i64, i64), i64)> {
        let tm = self.tm();
        let w = v.w;
        let tick = v.tick;
        let mut weight = vec![1i64; tm.len()];
        for (i, &m) in w.mass_points().iter().enumerate() {
            let ours = w.mass_claim(i).and_then(|id| w.unit(id)).is_some_and(|u| w.are_allies(self.army, u.army));
            if !ours {
                weight[tm.index(m)] += 1;
            }
        }
        for &(_, s) in &v.enemy_starts {
            weight[tm.index(s)] += 1;
        }
        let half = tm.cell / 2;
        let mut out: Vec<((i64, i64), i64)> = Vec::new();
        for (i, &seen) in self.hunt.swept.iter().enumerate() {
            if seen == tick {
                continue;
            }
            let c = tm.center(i);
            if !w.in_playable(c.0, c.1) || !self.land.as_ref().is_none_or(|r| r.near_world(c, half)) {
                continue;
            }
            let stale = (tick - seen) as i64 + i64::from(seen == 0);
            let score = stale.saturating_mul(weight[i]).saturating_mul(1_000) / (dist(from, c) / U + 64);
            out.push((clamp_map(w, c), score));
        }
        out.sort_by_key(|(p, s)| (std::cmp::Reverse(*s), *p));
        out
    }

    /// The hunt with detachments ([`Self::detachments`] of them): the best known targets
    /// first, then the cells known least about.
    pub(super) fn plan_sweep(&mut self, v: &View, army: &[&Unit], out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let c = centroid(army).unwrap_or(v.gather);
        let mut places: Vec<(i64, i64)> = self
            .known_places(v, c)
            .into_iter()
            .map(|x| x.0)
            .filter(|pt| army.iter().any(|u| self.reaches(u, *pt)))
            .collect();
        places.dedup();
        let powers: Vec<i64> = army.iter().map(|u| (ai_threat::unit_power(u).surface as i64).max(1)).collect();
        let total: i64 = powers.iter().sum();
        let k = self.detachments(v, total).min(army.len());
        if places.len() < k {
            places.extend(self.sweep_places(v, c).into_iter().map(|x| x.0).take(k - places.len()));
        }
        let Some(&first) = places.first() else {
            // Every reachable cell is in sight right now: nothing left to look for.
            let ids: Vec<UnitId> =
                army.iter().filter(|u| self.needs(u, v.gather, 30 * U, tick, p.reorder)).map(|u| u.id).collect();
            self.push_group(out, ids, v.gather, 0, tick);
            return;
        };
        self.target = Some(first);
        let need = self.detachment_need(v);
        let k = k.min(places.len());
        let targets = &places[..k];
        // Units already on their way to one of the places keep it; the rest fill the places
        // still short of the power they need, nearest first.
        let mut got = vec![0i64; k];
        let mut free: Vec<usize> = Vec::new();
        for (ui, u) in army.iter().enumerate() {
            let going = match u.orders.front() {
                Some(UnitOrder::AttackMove { x, y }) | Some(UnitOrder::Move { x, y }) => {
                    targets.iter().position(|t| *t == (*x, *y))
                }
                Some(UnitOrder::Attack(_)) => Some(usize::MAX),
                _ => None,
            };
            match going {
                Some(usize::MAX) => {}
                Some(j) => got[j] += powers[ui],
                None => free.push(ui),
            }
        }
        let mut orders: BTreeMap<usize, Vec<UnitId>> = BTreeMap::new();
        for ui in free {
            let u = army[ui];
            if self.recent(u.id, tick, p.reorder) {
                continue;
            }
            let can: Vec<usize> = (0..k).filter(|j| self.reaches(u, targets[*j])).collect();
            let short = can.iter().any(|j| got[*j] < need);
            let Some(j) =
                can.iter().copied().filter(|j| !short || got[*j] < need).min_by_key(|j| (d2(pos(u), targets[*j]), *j))
            else {
                continue;
            };
            got[j] += powers[ui];
            orders.entry(j).or_default().push(u.id);
        }
        for (j, ids) in orders {
            self.push_group(out, ids, targets[j], 0, tick);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::tests::test_catalog;
    use crate::skirmish::{ArmySetup, GameOptions, GameResult};

    #[test]
    fn half_diag_covers_the_corner() {
        for cell in [16 * U, 17 * U, 40 * U] {
            let h = half_diag(cell);
            assert!(sq(h) >= 2 * sq(cell / 2), "{cell}: {h}");
            assert!(h < cell, "{cell}: {h}");
        }
    }

    /// 256 m duel, annihilation: army 0 at (50, 50), army 1's start at (200, 200).
    fn duel(mass: Vec<(i64, i64)>) -> Skirmish {
        let w = Skirmish::new(
            test_catalog(),
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            mass,
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
            ],
            7,
        )
        .unwrap();
        w.with_options(GameOptions { victory: VictoryCondition::Annihilation, ..GameOptions::default() })
    }

    fn smart(w: &Skirmish) -> ScriptedAi {
        let mut ai = ScriptedAi::with_difficulty(0, Difficulty::Hard);
        let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
        s.initialize(w);
        ai
    }

    /// A cell counts as swept only when all of it was in sight; with nothing known the
    /// best place to sweep is the cell least lately swept (never first), weighed by the way.
    #[test]
    fn sweep_prefers_the_cell_known_least_about() {
        let mut w = duel(vec![(230 * U, 30 * U)]);
        for _ in 0..200 {
            w.step();
        }
        let mut ai = smart(&w);
        let Brain::Smart(s) = &mut ai.brain else { unreachable!() };
        let f = w.faction(0).unwrap().clone();
        let p = s.profile();
        let v = s.view(&w, &f, p);
        s.hunt_update(&v);
        let tm = s.threat.as_ref().unwrap().clone();
        let cmd = w.units().find(|u| u.army == 0 && u.role == Role::Commander).expect("commander");
        let at = tm.index(pos(cmd));
        assert_eq!(s.hunt.swept[at], v.tick, "the commander's own cell is in sight");
        let reach = cmd.vision_radius;
        for (i, &t) in s.hunt.swept.iter().enumerate() {
            if t > 0 {
                assert!(dist(tm.center(i), pos(cmd)) + half_diag(tm.cell) <= reach, "cell {i} only partly in sight");
            }
        }
        // Everything swept lately except two cells equally far from the army: one never
        // swept, one swept at tick 100.
        let (a, b) = (tm.index((40 * U, 200 * U)), tm.index((200 * U, 40 * U)));
        for (i, t) in s.hunt.swept.iter_mut().enumerate() {
            *t = if i == a {
                0
            } else if i == b {
                100
            } else {
                v.tick - 1
            };
        }
        let places = s.sweep_places(&v, v.start);
        assert_eq!(places[0].0, tm.center(a), "never swept first");
        assert_eq!(places[1].0, tm.center(b), "then the longest unseen");
        assert!(!s.hunt_known(&v) || v.enemy_starts.iter().any(|(_, st)| s.never_swept(*st)));
    }

    /// The endgame hunt: the enemy's only unit is an extractor in a far corner, away from
    /// its start; nothing of it was ever seen. The hard AI's army finds and destroys it
    /// within the time a tank needs to drive round the map twice.
    #[test]
    fn hunt_finds_a_hidden_last_extractor_within_a_map_bound() {
        let corner = (236 * U, 20 * U);
        let mut w = duel(vec![corner]);
        let ids: Vec<UnitId> = w.units().filter(|u| u.army == 1).map(|u| u.id).collect();
        for id in ids {
            w.kill_unit_for_test(id);
        }
        w.remove_initial_commander(1);
        w.spawn_unit(1, "BM", corner).unwrap();
        for i in 0..12 {
            w.spawn_unit(0, "RT", ((40 + (i % 4) * 6) * U, (60 + (i / 4) * 6) * U)).unwrap();
        }
        w.rebuild_spatial();
        let tank = w.catalog().get("RT").unwrap().speed_per_tick.max(1);
        let (mw, mh) = w.size();
        let bound = 4 * (mw + mh) / tank;
        let mut ai = smart(&w);
        while w.result().is_none() && w.tick() < bound as u64 {
            ai.think(&mut w);
            w.step();
        }
        assert!(
            matches!(w.result(), Some(GameResult::Victory(0))),
            "the hidden extractor stands after {} ticks (bound {bound})",
            w.tick()
        );
        eprintln!("hidden extractor destroyed at tick {} (bound {bound})", w.tick());
    }
}
