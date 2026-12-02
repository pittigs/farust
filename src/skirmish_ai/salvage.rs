//! Phase 125: the AI side of the salvage economy (Rustborn Salvage Fleets), driven by the
//! faction's `Mechanics.Salvage` rule and the unit data — never by a faction key.
//!
//! - **Reclaim first**: a share of the engineers salvages wrecks and props before building
//!   (their holds are ferried home by Haulers, or they deliver themselves when no hauler is near).
//! - **Haulers**: crawlers keep roughly one Hauler per three salvagers; a threatened hauler
//!   (loaded or not) runs to the nearest drop-off, and the army's gather point follows the
//!   reclaimers so haulers travel behind the front.
//! - **Mobile base**: crawlers and refineries are anchored where they are built; the refinery
//!   folds and follows the salvage work, crawlers fold and fall back to the start when the
//!   threat at their position is far above the army nearby, and idle folded deployables
//!   (turrets, radar masts, reactor trucks, crawlers) re-anchor.
//! - **Hardpoints**: units with modular hardpoints near a crawler / field depot pick their
//!   loadout from what the AI has seen (anti-air when enemy air outweighs own AA, depth charges
//!   against submarines, the short-ranged option against short-ranged enemy armies).
//! - **Structures**: a Field Depot at the gather point once hardpoint units exist, a Refinery
//!   Crawler near the salvage work for every eight salvagers (tier-2 engineers).
//!
//! Only runs for factions with a salvage rule, so FA / Bloom AI decisions (and hashes) are
//! unchanged.

use super::*;
use crate::skirmish::DeployMode;

/// How far an engineer looks for reclaim (from itself, then from the start).
const RECLAIM_REACH: i64 = 70 * U;
/// Hardpoint swaps ordered per think.
const SWAPS_PER_THINK: usize = 3;

fn salvage_on(v: &View) -> bool {
    v.f.mechanics().salvage.is_some()
}

/// The faction's `Ai.Salvage` table (defaults when it has a salvage rule but no table).
fn table(v: &View) -> crate::faction::SalvageAi {
    v.f.def.as_ref().and_then(|d| d.salvage_ai).unwrap_or(crate::faction::SalvageAi {
        reclaim_share_pct: 60,
        extra_engineers: 3,
        salvagers_per_hauler: 3,
        max_haulers: 8,
    })
}

fn deploy_mode(w: &Skirmish, u: &Unit) -> Option<DeployMode> {
    w.catalog().get(&u.type_id).and_then(|t| t.ext.salv.deploy.as_ref()).map(|d| d.mode)
}

fn reclaiming(u: &Unit) -> bool {
    matches!(u.orders.front(), Some(UnitOrder::Reclaim { .. } | UnitOrder::DeliverHold { .. }))
}

impl Smart {
    /// Engineers that should salvage now: returns the reclaim point for engineer `e`.
    pub(super) fn salvage_reclaim_job(&self, v: &View, e: &Unit) -> Option<(i64, i64)> {
        if !salvage_on(v) || v.engineers.len() < 2 {
            return None;
        }
        let busy = v.engineers.iter().filter(|x| reclaiming(x)).count();
        // Expansion first: while free extractor spots remain only the extra salvage engineers
        // reclaim; afterwards the faction's share of all engineers does.
        let t = table(v);
        let quota = if self.free_mex_count(v) > 0 {
            t.extra_engineers as usize
        } else {
            (v.engineers.len() * t.reclaim_share_pct as usize / 100).max(t.extra_engineers as usize)
        }
        .max(1);
        if busy >= quota {
            return None;
        }
        self.salvage_target(v, pos(e))
    }

    /// An idle salvage commander's reclaim target: safe wrecks / mass props within 40 m of it,
    /// near home, while the mass bank has room.
    pub(super) fn salvage_acu_reclaim(&self, v: &View, acu: &Unit) -> Option<(i64, i64)> {
        if !salvage_on(v) || v.mass * 10 >= v.mass_cap * 8 {
            return None;
        }
        let ap = pos(acu);
        let tm = self.tm();
        v.w.reclaimable_mass_near(ap, 40 * U)
            .filter(|p| d2(*p, v.start) <= sq(ACU_LEASH) && tm.surface_threat(*p, 12 * U) <= v.p.mex_danger)
    }

    /// Extra engineers a salvage faction keeps (on top of the build quota): `Ai.Salvage.
    /// ExtraEngineers` plus one per 15 mass/s of income.
    pub(super) fn salvage_extra_engineers(v: &View) -> usize {
        if !salvage_on(v) { 0 } else { table(v).extra_engineers as usize + (v.inc_m_s() / 15) as usize }
    }

    /// The most valuable safe reclaim for a salvager at `from`: wrecks (battlefield first —
    /// anywhere on own half of the map or near the gather point) scored by mass per distance,
    /// else the nearest mass prop.
    fn salvage_target(&self, v: &View, from: (i64, i64)) -> Option<(i64, i64)> {
        let w = v.w;
        let tm = self.tm();
        let safe = |p: (i64, i64)| tm.surface_threat(p, 10 * U) <= v.p.mex_danger;
        let front = v.focus.map(|(_, p)| p);
        let ours = |p: (i64, i64)| front.is_none_or(|f| d2(p, v.start) <= d2(p, f)) || d2(p, v.gather) <= sq(50 * U);
        let mut best: Option<(i128, (i64, i64))> = None;
        for wr in w.wrecks() {
            let p = (wr.pos.x, wr.pos.y);
            if wr.mass_left < 5 * U || !ours(p) || !safe(p) {
                continue;
            }
            let score = (wr.mass_left as i128) * 1000 / (dist(from, p) + 30 * U) as i128;
            if best.is_none_or(|(b, bp)| score > b || (score == b && p < bp)) {
                best = Some((score, p));
            }
        }
        if let Some((_, p)) = best {
            return Some(p);
        }
        w.reclaimable_mass_near(from, RECLAIM_REACH)
            .filter(|p| safe(*p))
            .or_else(|| w.reclaimable_mass_near(v.start, RECLAIM_REACH * 2).filter(|p| safe(*p)))
    }

    /// Haulers alive or queued (in any factory's production).
    fn hauler_count(&self, v: &View) -> usize {
        let h = &v.f.hauler;
        let me = self.army;
        let alive = v.w.units().filter(|u| u.alive && u.army == me && &u.type_id == h).count();
        let queued = v.factories.iter().map(|f| f.production.iter().filter(|t| *t == h).count()).sum::<usize>();
        alive + queued
    }

    /// A land factory's next unit when the salvage economy is short of Haulers.
    pub(super) fn salvage_factory_choice(&self, v: &View) -> Option<String> {
        if !salvage_on(v) || v.f.hauler.is_empty() || !has(v.w, &v.f.hauler) {
            return None;
        }
        let salvagers =
            v.engineers.iter().filter(|e| reclaiming(e)).count() + v.acu.iter().filter(|a| reclaiming(a)).count();
        if salvagers == 0 {
            return None;
        }
        let t = table(v);
        let want = salvagers.div_ceil(t.salvagers_per_hauler as usize).min(t.max_haulers as usize);
        (self.hauler_count(v) < want).then(|| v.f.hauler.clone())
    }

    /// Salvage structures an engineer builds before expanding further: a Field Depot once
    /// hardpoint units exist, a Refinery Crawler near the salvage work (tier-2 builders).
    pub(super) fn salvage_build_job(&mut self, v: &mut View, b: &Unit) -> Option<Work> {
        if !salvage_on(v) || v.mass_stall() {
            return None;
        }
        let w = v.w;
        let f = v.f;
        let me = b.army;
        let mine = |ty: &str| w.units().filter(|u| u.alive && u.army == me && u.type_id == ty).count();
        let salvagers = v.engineers.iter().filter(|e| reclaiming(e)).count();
        if b.tier >= 2 && has(w, &f.refinery) && builder_may_build(w, f, b, &f.refinery) {
            let want = 1 + salvagers / 8;
            let planned = self.jobs.values().flat_map(|j| &j.items).filter(|(r, _)| *r == Role::MassStorage).count();
            if mine(&f.refinery) + planned < want.min(3) {
                let anchor = self.salvage_centroid(v).unwrap_or(v.start);
                let anchor = toward(anchor, v.start, 15 * U);
                if let Some(s) = self.find_site(v, &f.refinery, anchor, 10) {
                    return Some(Work::Build(vec![(f.refinery.clone(), s)]));
                }
            }
        }
        let hardpointed = v
            .combat
            .iter()
            .filter(|u| w.catalog().get(&u.type_id).is_some_and(|t| t.ext.salv.hardpoints.is_some()))
            .count();
        if hardpointed >= 4
            && has(w, &f.field_depot)
            && mine(&f.field_depot) == 0
            && v.planned[Role::EngStation.code() as usize] == 0
            && !self.jobs.values().any(|j| j.items.iter().any(|(r, _)| *r == Role::EngStation))
            && builder_may_build(w, f, b, &f.field_depot)
            && let Some(s) = self.find_site(v, &f.field_depot, v.gather, 8)
        {
            return Some(Work::Build(vec![(f.field_depot.clone(), s)]));
        }
        None
    }

    /// Mean position of the salvaging engineers.
    fn salvage_centroid(&self, v: &View) -> Option<(i64, i64)> {
        let pts: Vec<(i64, i64)> = v
            .engineers
            .iter()
            .filter(|e| reclaiming(e))
            .filter_map(|e| match e.orders.front() {
                Some(UnitOrder::Reclaim { x, y }) => Some((*x, *y)),
                _ => None,
            })
            .collect();
        if pts.is_empty() {
            return None;
        }
        let n = pts.len() as i64;
        Some((pts.iter().map(|p| p.0).sum::<i64>() / n, pts.iter().map(|p| p.1).sum::<i64>() / n))
    }

    /// Per-think salvage housekeeping: deploy / anchor, mobile base moves, hauler safety and
    /// hardpoint loadouts.
    pub(super) fn plan_salvage(&mut self, v: &View, out: &mut Out) {
        if !salvage_on(v) {
            return;
        }
        let tick = v.tick;
        let reorder = v.p.reorder.max(20);
        let mut moves: Vec<(Vec<UnitId>, (i64, i64))> = Vec::new();
        let mut deploy_now: Vec<UnitId> = Vec::new();
        let mut swaps: Vec<(UnitId, u8)> = Vec::new();
        self.salvage_decide(v, reorder, &mut moves, &mut deploy_now, &mut swaps);
        for (ids, (x, y)) in moves {
            if out.push(Command::Move { units: ids.clone(), x, y, queue: false }) {
                self.mark(&ids, tick);
            }
        }
        if !deploy_now.is_empty() && out.push(Command::Deploy { units: deploy_now.clone(), deployed: true }) {
            self.mark(&deploy_now, tick);
        }
        for (id, option) in swaps {
            if out.push(Command::SwapHardpoint { units: vec![id], option }) {
                self.mark(&[id], tick);
            }
        }
    }

    fn salvage_decide(
        &self,
        v: &View,
        reorder: u64,
        moves: &mut Vec<(Vec<UnitId>, (i64, i64))>,
        deploy_now: &mut Vec<UnitId>,
        swaps: &mut Vec<(UnitId, u8)>,
    ) {
        let w = v.w;
        let me = self.army;
        let tick = v.tick;
        let mine: Vec<&Unit> = w.units().filter(|u| u.alive && u.army == me && u.carried_by.is_none()).collect();
        let tm = self.tm();
        let ally_near = |p: (i64, i64), r: i64| tm.sum(&tm.ally, p, r);

        // 1. Haulers under threat run to the nearest drop-off (the sim's auto-ferry resumes
        //    once they are idle again).
        let flee: Vec<UnitId> = mine
            .iter()
            .filter(|u| w.catalog().get(&u.type_id).is_some_and(|t| t.ext.salv.is_hauler))
            .filter(|u| {
                let p = pos(u);
                tm.surface_threat(p, 14 * U) > ally_near(p, 14 * U) + 30 && !self.recent(u.id, tick, reorder)
            })
            .map(|u| u.id)
            .collect();
        if !flee.is_empty() {
            let home = w.nearest_drop_off(me, v.start, false).map(|(_, p)| p).unwrap_or(v.start);
            moves.push((flee, home));
        }

        // 2. Mobile base: crawlers far from home under heavy threat fold and fall back; the
        //    refinery follows the salvage work; idle folded deployables anchor where they stand.
        let centroid = self.salvage_centroid(v);
        for u in &mine {
            let Some(mode) = deploy_mode(w, u) else { continue };
            if self.recent(u.id, tick, reorder) || u.salv.deploy_timer > 0 || u.salv.swap.is_some() {
                continue;
            }
            let p = pos(u);
            match mode {
                DeployMode::Factory => {
                    let threat = tm.surface_threat(p, 20 * U);
                    if u.salv.deployed
                        && d2(p, v.start) > sq(45 * U)
                        && threat > 2 * ally_near(p, 25 * U) + 200
                        && u.build.is_none()
                    {
                        moves.push((vec![u.id], toward(v.start, p, 12 * U)));
                        continue;
                    }
                }
                DeployMode::Refinery => {
                    if let Some(c) = centroid {
                        let goal = toward(c, v.start, 15 * U);
                        if u.salv.deployed
                            && d2(p, goal) > sq(40 * U)
                            && tm.surface_threat(goal, 20 * U) <= v.p.mex_danger
                        {
                            moves.push((vec![u.id], goal));
                            continue;
                        }
                    }
                }
                _ => {}
            }
            if !u.salv.deployed && u.orders.is_empty() && !u.moving {
                deploy_now.push(u.id);
            }
        }

        // 3. Hardpoint loadouts from what has been seen.
        let my_aa: i64 = mine.iter().filter(|u| u.can_fire_aa).map(|u| ai_threat::unit_power(u).total() as i64).sum();
        let air_short = self.enemy_air_seen > 0 && my_aa * 3 < self.enemy_air_seen as i64 * 4;
        let subs = v.contacts.iter().any(|c| c.sub);
        let (mut short, mut long) = (0u32, 0u32);
        for c in v.contacts.iter().filter(|c| !c.structure && !c.air && !c.naval) {
            if let Some(u) = w.unit(c.id) {
                if u.max_range <= 16 * U {
                    short += 1;
                } else {
                    long += 1;
                }
            }
        }
        let brawl = short > 2 * long + 3;
        type Opt = crate::skirmish::salvage::HardpointOption;
        let aa = |o: &Opt| o.weapons.iter().any(|x| x.anti_air);
        let subw = |o: &Opt| o.weapons.iter().any(|x| x.sub_only);
        let reach = |o: &Opt| o.weapons.iter().filter(|x| x.anti_surface).map(|x| x.range).max().unwrap_or(i64::MAX);
        for u in &mine {
            if swaps.len() >= SWAPS_PER_THINK {
                break;
            }
            let Some(hp) = w.catalog().get(&u.type_id).and_then(|t| t.ext.salv.hardpoints.as_ref()) else {
                continue;
            };
            if u.salv.swap.is_some()
                || matches!(u.orders.front(), Some(UnitOrder::SwapHardpoint { .. }))
                || self.recent(u.id, tick, 300)
            {
                continue;
            }
            let p = pos(u);
            let Some((_, sp, sreach)) = w.nearest_service_point(me, p) else { break };
            if d2(p, sp) > sq(sreach + 10 * U) || tm.surface_threat(p, 20 * U) > 0 {
                continue;
            }
            // Anti-air for a third of the hardpoint units when enemy air outweighs own AA.
            let want = if air_short
                && u.id % 3 == 0
                && let Some(i) = hp.options.iter().position(aa)
            {
                i
            } else if subs && let Some(i) = hp.options.iter().position(subw) {
                i
            } else if brawl
                && u.domain != NavDomain::Air
                && let Some(i) =
                    (0..hp.options.len()).filter(|&i| !aa(&hp.options[i])).min_by_key(|&i| (reach(&hp.options[i]), i))
            {
                i
            } else {
                0
            };
            if want as u8 != u.salv.hardpoint {
                swaps.push((u.id, want as u8));
            }
        }
    }
}
