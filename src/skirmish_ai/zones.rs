//! Phase 280: the `m28` level's zone layer.
//!
//! Design inspiration: the public M28AI mod (maudlin27/M28AI, CC BY-NC-SA 4.0) for Forged
//! Alliance. Only its ideas are used, described here in our own words; no code or data of it
//! is copied, translated or ported (farust is GPL-3.0-or-later).
//!
//! The ideas, as this level plays them:
//!
//! - **The map is a set of zones.** Mass points are clustered into zones whose reach comes
//!   from the map itself (the typical gap between neighbouring mass points), not from a
//!   number. Everything below is a question asked of a zone: how much of ours stands in it,
//!   how much enemy power was seen in it, how much of our army is in it.
//! - **Defenders belong to places.** Instead of one home guard that waits at the base, the
//!   guards are shared out over the zones we hold, in proportion to what we hold there
//!   (extractors), and each stands in its zone. The count of guards follows the number of
//!   extractors held outside the home zone, capped at half of the combat units.
//! - **Local answer first.** When enemy power shows up in a zone we hold, the nearest idle
//!   defenders and (while the army is not on a push) army units go there, but only a group
//!   that outweighs what was seen by the profile's own attack margin; a group too weak stays
//!   home instead of feeding units in one by one.
//! - **The rally is the front.** The army gathers at the extractor we hold that is closest to
//!   the enemy, as long as the army would beat what was seen there by the attack margin, and
//!   falls back to the next zone toward home otherwise.
//!
//! Fair play: only the threat map (allied vision and radar, decaying memory) and own units
//! are read. Determinism: integer maths, `Vec` / `BTree*` in index or id order, no clocks.
//! Every other level has `zones == None`, so their games are bit-identical.

use super::*;

/// One cluster of mass points.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Zone {
    /// Mean of the member mass points.
    pub c: (i64, i64),
    /// Indices into `Skirmish::mass_points`.
    pub mass: Vec<usize>,
    /// Own extractors (standing or unfinished) in the zone.
    pub own: u32,
    /// Enemy mobile power remembered in the zone.
    pub enemy: i64,
    /// Our combat power standing in the zone.
    pub friendly: i64,
    /// Where defenders stand: our extractor in the zone nearest the enemy (the start for
    /// the home zone).
    pub post: Option<(i64, i64)>,
}

/// A group committed to a zone.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Answer {
    group: BTreeSet<UnitId>,
    /// The threat the group was sized for.
    enemy: i64,
}

/// The zone layer's state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Zones {
    built: bool,
    /// Zone reach in milli-units (from the map).
    pub reach: i64,
    pub zones: Vec<Zone>,
    /// The zone around the start.
    pub home: usize,
    /// Guard -> the zone it stands in.
    posts: BTreeMap<UnitId, usize>,
    /// Zones that held an extractor of ours at the last update (to count losses).
    held: BTreeSet<usize>,
    /// The zone the army rallies in (`home` when the front is not safe).
    pub rally: usize,
    /// Response groups sent (zone, group) — report counters.
    pub responses: u32,
    /// Standing answers: zone -> the group committed to it.
    answers: BTreeMap<usize, Answer>,
    pub response_units: u32,
    /// Zones we held and lost.
    pub zones_lost: u32,
    /// Zones we held at the most.
    pub zones_peak: u32,
}

impl Zones {
    /// How many guards the held zones want: one per extractor outside the home zone.
    fn outer_own(&self) -> usize {
        self.zones.iter().enumerate().filter(|(i, _)| *i != self.home).map(|(_, z)| z.own as usize).sum()
    }
}

/// Median distance from a mass point to its nearest neighbour (milli-units).
fn typical_gap(pts: &[(i64, i64)]) -> i64 {
    let mut nn: Vec<i64> = pts
        .iter()
        .enumerate()
        .filter_map(|(i, a)| pts.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, b)| dist(*a, *b)).min())
        .collect();
    nn.sort_unstable();
    nn.get(nn.len() / 2).copied().unwrap_or(0)
}

impl Smart {
    pub(super) fn zones_on(&self) -> bool {
        self.zones.is_some()
    }

    /// Whether a unit stands in an answer group (the army plan leaves it alone).
    pub(super) fn zone_committed(&self, id: UnitId) -> bool {
        self.zones.as_ref().is_some_and(|z| z.answers.values().any(|a| a.group.contains(&id)))
    }

    /// Guards the zone layer wants (0 without it): one per extractor held outside the home
    /// zone, at most half of the combat units.
    pub(super) fn zone_guard_target(&self, combat: usize) -> usize {
        self.zones.as_ref().map_or(0, |z| z.outer_own().min(combat / 2))
    }

    fn zones_build(&mut self, v: &View, z: &mut Zones) {
        z.built = true;
        let pts = v.w.mass_points();
        // Reach: twice the typical gap, so a mass-point pair or triple makes one zone.
        z.reach = (typical_gap(pts) * 2).max(10 * U);
        let mut zones: Vec<Zone> = Vec::new();
        for (i, &m) in pts.iter().enumerate() {
            let hit = zones.iter().position(|zn| d2(zn.c, m) <= sq(z.reach));
            match hit {
                Some(k) => {
                    let zn = &mut zones[k];
                    let n = zn.mass.len() as i64;
                    zn.c = ((zn.c.0 * n + m.0) / (n + 1), (zn.c.1 * n + m.1) / (n + 1));
                    zn.mass.push(i);
                }
                None => zones.push(Zone { c: m, mass: vec![i], ..Zone::default() }),
            }
        }
        // The home zone: the one around the start (made if no mass point is near it).
        let home = zones.iter().position(|zn| d2(zn.c, v.start) <= sq(z.reach));
        z.home = match home {
            Some(k) => k,
            None => {
                zones.push(Zone { c: v.start, ..Zone::default() });
                zones.len() - 1
            }
        };
        z.zones = zones;
        z.rally = z.home;
    }

    /// Refresh the zone figures, set the guard posts and the rally. Runs before the army
    /// plan; `v.gather` is moved to the rally.
    pub(super) fn zones_update(&mut self, v: &mut View) {
        let Some(mut z) = self.zones.take() else { return };
        if !z.built {
            self.zones_build(v, &mut z);
        }
        let reach = z.reach;
        let nearest = |zs: &[Zone], p: (i64, i64)| -> Option<usize> {
            zs.iter()
                .enumerate()
                .min_by_key(|(i, zn)| (d2(zn.c, p), *i))
                .map(|(i, _)| i)
                .filter(|i| d2(zs[*i].c, p) <= sq(reach))
        };
        for zn in &mut z.zones {
            zn.own = 0;
            zn.friendly = 0;
            zn.post = None;
            let tm = self.tm();
            zn.enemy = tm.sum(&tm.mobile, zn.c, reach);
        }
        // Own extractors and the post nearest the enemy.
        let enemy = v.focus.map(|f| f.1);
        let mut best_post: Vec<Option<i128>> = vec![None; z.zones.len()];
        for mx in &v.mexes {
            let mp = pos(mx);
            let Some(i) = nearest(&z.zones, mp) else { continue };
            z.zones[i].own += 1;
            let key = enemy.map_or(0, |e| d2(mp, e));
            if best_post[i].is_none_or(|b| key < b) {
                best_post[i] = Some(key);
                z.zones[i].post = Some(mp);
            }
        }
        for u in &v.combat {
            if u.domain == NavDomain::Air || u.domain == NavDomain::Naval {
                continue;
            }
            if let Some(i) = nearest(&z.zones, pos(u)) {
                z.zones[i].friendly += ai_threat::unit_power(u).surface as i64;
            }
        }
        let home = z.home;
        z.zones[home].post = Some(self.forward(v, 10 * U));

        // Held zones, losses, peak.
        let now: BTreeSet<usize> = z.zones.iter().enumerate().filter(|(_, zn)| zn.own > 0).map(|(i, _)| i).collect();
        z.zones_lost += z.held.iter().filter(|i| !now.contains(i) && **i != home).count() as u32;
        z.zones_peak = z.zones_peak.max(now.len() as u32);
        z.held = now;

        // Rally: the held zone nearest the enemy that the army would beat there.
        let army_power: i64 = v
            .combat
            .iter()
            .filter(|u| u.domain != NavDomain::Air && u.domain != NavDomain::Naval)
            .map(|u| ai_threat::unit_power(u).surface as i64)
            .sum();
        let margin = v.p.attack_ratio.max(100);
        let mut cands: Vec<usize> =
            (0..z.zones.len()).filter(|i| *i != home && z.zones[*i].own > 0 && z.zones[*i].post.is_some()).collect();
        cands.sort_by_key(|i| (enemy.map_or(0, |e| d2(z.zones[*i].c, e)), *i));
        z.rally = cands
            .into_iter()
            .find(|i| z.zones[*i].enemy * margin < army_power * 100)
            .filter(|i| {
                // Never rally further out than the zone is from the enemy compared to home.
                enemy.is_none_or(|e| d2(z.zones[*i].c, e) < d2(z.zones[home].c, e))
            })
            .unwrap_or(home);
        if z.rally != home
            && let Some(p) = z.zones[z.rally].post
            && self.land.as_ref().is_none_or(|r| r.near(p, 1))
        {
            v.gather = p;
        }
        self.zones = Some(z);
    }

    /// Station the guards in the zones and answer enemy power in a held zone. Runs before
    /// the army plan, which leaves the guards alone while the layer is on.
    pub(super) fn zones_army(&mut self, v: &View, out: &mut Out) {
        let Some(mut z) = self.zones.take() else { return };
        let tick = v.tick;
        let p = v.p;
        let is_ground = |u: &&Unit| u.domain != NavDomain::Air && u.domain != NavDomain::Naval;
        let guards: Vec<&Unit> = self.task_units(v, Task::Guard).into_iter().filter(is_ground).collect();
        let army: Vec<&Unit> = self.task_units(v, Task::Army).into_iter().filter(is_ground).collect();
        let on_push = self.phase == Phase::Attack;

        // 1. Answers. A group that is sent to a zone stays committed to it until the threat
        //    there is gone, the zone is lost, the group is gone, or the threat clearly
        //    outweighs it. It is topped up only when the threat grew by the attack margin, and
        //    its units are left alone by the army plan, so nothing is re-targeted every think.
        let margin = p.attack_ratio.max(100);
        let pool_all: Vec<&Unit> = guards.iter().copied().chain(army.iter().copied()).collect();
        let power_of = |u: &Unit| ai_threat::unit_power(u).surface as i64;
        let towards = |u: &Unit, c: (i64, i64), reach: i64| -> bool {
            let heading = match u.orders.front() {
                Some(UnitOrder::AttackMove { x, y }) | Some(UnitOrder::Move { x, y }) => d2((*x, *y), c) <= sq(reach),
                _ => false,
            };
            heading || d2(pos(u), c) <= sq(reach)
        };
        // 1a. Keep, top up or release the standing answers.
        let zone_ids: Vec<usize> = z.answers.keys().copied().collect();
        for i in zone_ids {
            let (c, e, own) = (z.zones[i].c, z.zones[i].enemy, z.zones[i].own);
            let reach = z.reach;
            let Some(mut ans) = z.answers.remove(&i) else { continue };
            // Members still alive and still on the job (a unit someone else sent away is free).
            ans.group.retain(|id| {
                pool_all.iter().any(|u| u.id == *id && (towards(u, c, reach) || self.recent(u.id, tick, p.reorder)))
            });
            let gp: i64 = pool_all.iter().filter(|u| ans.group.contains(&u.id)).map(|u| power_of(u)).sum();
            // Gone only once the group has reached the zone and finds nothing there; a threat
            // that merely dropped out of sight on the way does not call the group back.
            let arrived = pool_all.iter().any(|u| ans.group.contains(&u.id) && d2(pos(u), c) <= sq(reach));
            if ans.group.is_empty() || own == 0 || (e == 0 && arrived) {
                continue; // lost, or the threat is gone: the units go back to their posts / the rally
            }
            if e == 0 {
                z.answers.insert(i, ans);
                continue;
            }
            if e * margin >= gp * 100 {
                // Clearly outweighed: pull the group back instead of feeding it.
                let back: Vec<UnitId> = ans.group.iter().copied().collect();
                let gather = v.gather;
                self.push_group(out, back, gather, 1, tick);
                continue;
            }
            if e * 100 >= ans.enemy * margin {
                // The threat grew: add the nearest free units until the group covers it again.
                let free =
                    |u: &&&Unit| !z.answers.values().any(|a| a.group.contains(&u.id)) && !ans.group.contains(&u.id);
                let mut cand: Vec<&&Unit> = pool_all.iter().filter(free).collect();
                cand.sort_by_key(|u| (d2(pos(u), c), u.id));
                let need = e * margin / 100;
                let (mut acc, mut send) = (gp, Vec::new());
                for u in cand {
                    if acc >= need {
                        break;
                    }
                    acc += power_of(u);
                    if !self.recent(u.id, tick, p.reorder) && !towards(u, c, reach) {
                        send.push(u.id);
                    }
                    ans.group.insert(u.id);
                }
                if acc >= need && !send.is_empty() {
                    let n = send.len() as u32;
                    if out.push(Command::AttackMove { units: send.clone(), x: c.0, y: c.1, queue: false }) {
                        self.mark(&send, tick);
                        z.response_units += n;
                    }
                    ans.enemy = e;
                } else {
                    // Could not cover it: keep the old group as it was.
                    ans.group.retain(|id| !send.contains(id));
                }
            }
            z.answers.insert(i, ans);
        }
        // 1b. New answers for held zones without one. Nearest units first; only a group that
        //     outweighs the threat by the attack margin goes.
        let mut order: Vec<usize> = (0..z.zones.len())
            .filter(|i| *i != z.home && z.zones[*i].own > 0 && z.zones[*i].enemy > 0 && !z.answers.contains_key(i))
            .collect();
        order.sort_by_key(|i| (std::cmp::Reverse(z.zones[*i].own), *i));
        for i in order {
            let (c, enemy) = (z.zones[i].c, z.zones[i].enemy);
            let need = enemy * margin / 100;
            let mut cand: Vec<&Unit> = pool_all
                .iter()
                .copied()
                .filter(|u| !on_push || guards.iter().any(|g| g.id == u.id))
                .filter(|u| !z.answers.values().any(|a| a.group.contains(&u.id)))
                .collect();
            cand.sort_by_key(|u| (d2(pos(u), c), u.id));
            // Units already in or heading for the zone count without a new order.
            let mut acc = 0i64;
            let mut group: BTreeSet<UnitId> = BTreeSet::new();
            let mut send: Vec<UnitId> = Vec::new();
            for u in cand {
                acc += power_of(u);
                group.insert(u.id);
                if !towards(u, c, z.reach) && !self.recent(u.id, tick, p.reorder) {
                    send.push(u.id);
                }
                if acc >= need {
                    break;
                }
            }
            if acc >= need && !group.is_empty() {
                if !send.is_empty() {
                    let n = send.len() as u32;
                    if !out.push(Command::AttackMove { units: send.clone(), x: c.0, y: c.1, queue: false }) {
                        continue;
                    }
                    self.mark(&send, tick);
                    z.response_units += n;
                }
                z.responses += 1;
                z.answers.insert(i, Answer { group, enemy });
            }
        }
        let taken: BTreeSet<UnitId> = z.answers.values().flat_map(|a| a.group.iter().copied()).collect();

        // 2. Posts: guards are shared over the held zones by extractors held (largest
        //    remainder: the next guard goes to the zone with the highest count per guard
        //    already posted there).
        z.posts.retain(|id, i| guards.iter().any(|u| u.id == *id) && (*i == z.home || z.zones[*i].own > 0));
        let mut stand: Vec<u32> = vec![0; z.zones.len()];
        for i in z.posts.values() {
            stand[*i] += 1;
        }
        for u in &guards {
            if z.posts.contains_key(&u.id) {
                continue;
            }
            let weight = |i: usize| -> u64 {
                let w = if i == z.home { z.zones[i].own.max(1) } else { z.zones[i].own };
                (w as u64) * 1_000 / (u64::from(stand[i]) + 1)
            };
            let best = (0..z.zones.len())
                .filter(|i| *i == z.home || z.zones[*i].own > 0)
                .max_by_key(|i| (weight(*i), std::cmp::Reverse(*i)));
            if let Some(i) = best {
                stand[i] += 1;
                z.posts.insert(u.id, i);
            }
        }
        let mut moves: BTreeMap<usize, Vec<UnitId>> = BTreeMap::new();
        for u in &guards {
            if taken.contains(&u.id) || self.recent(u.id, tick, p.reorder) {
                continue;
            }
            let Some(&i) = z.posts.get(&u.id) else { continue };
            let post = z.zones[i].post.unwrap_or(z.zones[z.home].c);
            if u.orders.is_empty() && d2(pos(u), post) > sq(25 * U) {
                moves.entry(i).or_default().push(u.id);
            }
        }
        for (i, ids) in moves {
            let post = z.zones[i].post.unwrap_or(z.zones[z.home].c);
            self.push_group(out, ids, post, 0, tick);
        }
        self.zones = Some(z);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_is_the_median_nearest_neighbour() {
        let pts = [(0, 0), (10 * U, 0), (20 * U, 0), (100 * U, 0)];
        // nearest: 10, 10, 10, 80 -> median (index 2 of sorted) 10
        assert_eq!(typical_gap(&pts), 10 * U);
        assert_eq!(typical_gap(&[]), 0);
        assert_eq!(typical_gap(&[(1, 1)]), 0);
    }

    #[test]
    fn m28_is_opt_in_and_plays_the_hard_profile() {
        assert_eq!("m28".parse::<Difficulty>(), Ok(Difficulty::M28));
        assert!(!Difficulty::ALL.contains(&Difficulty::M28), "no menu entry");
        assert_eq!(Profile::of(Difficulty::M28), Profile::of(Difficulty::Hard));
    }

    #[test]
    fn only_m28_has_the_layer() {
        for d in [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard, Difficulty::Fortress, Difficulty::Nemesis] {
            assert!(Smart::new(0, d).zones.is_none(), "{d}");
        }
        let s = Smart::new(0, Difficulty::M28);
        assert!(s.zones.is_some());
        assert_eq!(s.zone_guard_target(10), 0, "nothing held yet, no extra guards");
    }
}
