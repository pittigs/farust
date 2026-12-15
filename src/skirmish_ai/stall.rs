//! Phase 255: economy under stall.
//!
//! For profiles with the need model on (normal, hard, Nemesis, Fortress), the army's
//! projects (engineer builds, factory production, structure upgrades) are weighed against
//! each other by what they return for what they drain **at this moment**:
//! - an economy project (extractor, generator, hydrocarbon plant, fabricator, or an upgrade
//!   to one) by its payback: the mass-equivalent cost still to pay against what it adds per
//!   second, plus the time to finish, set against the horizon `eco_payback_s` of the weight
//!   set. Energy counts only while the army is short of it, at the price the current mass and
//!   energy incomes and their scarcities give it;
//! - an army project (units, defence, factories, factory upgrades) by how far its arm's
//!   recent spending stands below its share of the need model's split;
//! - engineer production by the part of the army's build power the mass income can feed.
//!
//! When the requests of the running projects exceed what the income and the store can pay
//! until the next think, the project that loses least per unit of the short resource freed is
//! paused, then the next, until the rest is paid in full. Paused projects resume in reverse
//! order (the last paused first) once their drain fits again. Extractor upgrades start when
//! their return beats what they would displace, several at once when that holds, none when it
//! does not; assisting engineers move to the project that brings the most of the short
//! resource forward. Nothing here is a fixed list, order, count, income or minute gate: the
//! inputs are the incomes, the stores, the requests and the need model.
//!
//! Profiles with the need model off (the benchmarks, Legacy, every `preNNN:` contestant) and
//! `pre255:` contestants never reach this module.

use super::*;
use crate::skirmish::UnitType;

/// Phase 255 state of one army.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct StallState {
    /// Projects this AI paused, in the order it paused them (the last resumes first).
    pub paused: Vec<UnitId>,
    /// Energy requested by the army (milli per tick), as a peak that fades with the need
    /// model's `flow_half_s`.
    pub peak_e: i64,
    /// Energy (milli per tick) paying economy projects wait on: their drain and the upkeep
    /// they add, for those the mass could start but the energy could not (last think).
    pub ask_e: i64,
    last_tick: u64,
    /// Phase 255b: builders walking to a site they have not started: the site, the closest
    /// they came to it and since when (see [`Smart::stall_unstick`]).
    walk: BTreeMap<UnitId, ((i64, i64), i128, u64)>,
    /// Phase 255b: builders that dropped a stuck order, and until when other builders take
    /// the work (the nearest idle builder was the stuck one, so it got the same job again).
    benched: BTreeMap<UnitId, u64>,
}

/// One running or paused project.
#[derive(Debug, Clone, Copy)]
struct Project {
    id: UnitId,
    /// Request at full speed (milli per tick).
    m: i64,
    e: i64,
    /// Return for its drain (permille: 1000 = an economy project paying back within the
    /// horizon, or an arm at its share).
    value: i64,
}

/// What the army has to pay with this think.
#[derive(Debug, Clone, Copy)]
struct Purse {
    /// What the income and the store can pay per tick until the next think.
    avail_m: i64,
    avail_e: i64,
    /// Price of energy in mass: `num / den` mass per energy (see [`Smart::purse`]).
    num: i128,
    den: i128,
}

impl Purse {
    /// Mass-equivalent (milli) of `m` mass and `e` energy.
    fn eq(&self, m: i64, e: i64) -> i64 {
        m + (e as i128 * self.num / self.den.max(1)) as i64
    }
}

/// An extractor upgrade to weigh: return, extractor, target type, request (mass, energy per
/// tick at its own rate), what income and store pay per tick over its build, added upkeep.
type Candidate = (i64, UnitId, String, i64, i64, (i64, i64), i64);

/// Output (mass, energy; milli per tick) a type adds while it stands, upkeep taken off.
fn output(t: &UnitType) -> (i64, i64) {
    (t.mass_per_tick - t.ext.maint_mass_per_tick, t.energy_per_tick - t.ext.maint_energy_per_tick)
}

impl Smart {
    /// Phase 255: whether this army plays the stall layer (need model on, not `pre255:`).
    pub(super) fn stall_on(&self) -> bool {
        self.needs.on && !self.pre255
    }

    /// The purse. Energy is priced at the ratio of the mass and energy incomes (a second of
    /// either income is worth the same), times how scarce energy is against mass right now.
    /// (Pricing it at a generator's cost per output instead, spread over the horizon, made
    /// generators cheap enough to be paused first: hard then lost 13 to 57 to `pre255:hard`.)
    fn purse(&self, v: &View, req_m: i64, req_e: i64) -> Purse {
        let think = v.p.think.max(1) as i64;
        let sc = |req: i64, inc: i64| (req.max(inc) * 1_000 / inc.max(1)).max(1_000);
        let (sc_m, sc_e) = (sc(req_m, v.inc_m), sc(req_e, v.inc_e));
        let (num, den) = (v.inc_m.max(1) as i128 * sc_e as i128, v.inc_e.max(1) as i128 * sc_m as i128);
        Purse { avail_m: v.inc_m + v.mass.max(0) / think, avail_e: v.inc_e + v.energy.max(0) / think, num, den }
    }

    /// Energy (milli per tick) the army is short of: its target against income and what is
    /// under way.
    fn energy_short(&self, v: &View) -> i64 {
        (v.e_target - v.inc_e - v.planned_e).max(0)
    }

    /// Return (permille) of an economy project that turns `from` (if any) into `to`, with
    /// `left` of its work still to do (permille of the whole) at `rate` work per tick.
    /// `None` when `to` adds nothing the army counts. `own_e` is the output of the project
    /// itself already counted as power under way (a generator being built): it fills that
    /// part of the shortage, so it is not weighed against a shortage it already took off.
    #[allow(clippy::too_many_arguments)]
    fn eco_value(
        &self,
        v: &View,
        purse: &Purse,
        to: &UnitType,
        from: Option<&UnitType>,
        left: i64,
        rate: i64,
        own_e: i64,
    ) -> Option<i64> {
        let (mut gm, mut ge) = output(to);
        if let Some(f) = from {
            let (fm, fe) = output(f);
            gm -= fm;
            ge -= fe;
        }
        // Energy above what the army is short of is worth nothing to it now; an upkeep is a
        // cost whatever the balance.
        if ge > 0 {
            ge = ge.min(self.energy_short(v) + own_e);
        }
        if gm <= 0 && ge <= 0 {
            return None;
        }
        let gain = purse.eq(gm, ge);
        if gain <= 0 {
            return Some(0);
        }
        let cost = purse.eq(to.cost_mass, to.cost_energy) * left / 1_000;
        let finish = to.build_work * left / 1_000 / rate.max(1);
        let payback = cost / gain + finish;
        let horizon = self.needs.w.eco_payback_s.max(1) * TICK_HZ as i64;
        Some(horizon * 1_000 / payback.max(1))
    }

    /// How an arm's recent spending stands against its share of the need model's split
    /// (permille: 1000 at its share, more below, less above; [`needs::Needs::arm_ratio`]).
    fn arm_value(&self, v: &View, arm: usize) -> i64 {
        self.needs.arm_ratio(arm, v.inc_m_s())
    }

    /// An economy project's payback value weighed by how the economy arm stands against its
    /// share.
    fn eco_weighed(&self, v: &View, val: i64) -> i64 {
        (val as i128 * self.arm_value(v, needs::ECO) as i128 / 1_000) as i64
    }

    /// The return of `u`'s project (it has a `build`).
    fn project_value(&self, v: &View, purse: &Purse, u: &Unit, req_m: i64) -> i64 {
        let cat = v.w.catalog();
        let Some(j) = &u.build else { return 0 };
        let Some(to) = cat.get(&j.unit_type) else { return 1_000 };
        let left = 1_000 - j.progress_permille();
        let upgrade = !u.role.is_builder() && upgrading(u);
        let from = if upgrade { cat.get(&u.type_id) } else { None };
        // Phase 255b: a builder's generator or hydrocarbon plant is in `planned_e` (the
        // shortage left after it); weighed without its own output it was worth nothing, the
        // first thing paused in an energy stall, and stood paused for minutes (a hydro on
        // SCMP_016 from 3:30 to 11:30) while the mass store sat at its cap.
        let own_e = if u.role.is_builder() && power_of(v.w, &j.unit_type).is_some() { output(to).1.max(0) } else { 0 };
        if let Some(val) = self.eco_value(v, purse, to, from, left, j.project.build_rate, own_e) {
            return self.eco_weighed(v, val);
        }
        if to.role == Role::Engineer {
            // An engineer is worth the extractor it would claim, for the part of the free mass
            // points no engineer stands for yet; and the build power the mass income feeds.
            let fed = (v.inc_m.max(0) * 1_000 / req_m.max(v.inc_m).max(1)).max(1);
            let free = self.free_mex_count(v) as i64;
            let claim = if free > 0
                && let Some(x) = cat.get(&v.f.extractor)
                && let Some(val) = self.eco_value(v, purse, x, None, 1_000, to.build_rate, 0)
            {
                val * free / (free + v.engineers.len() as i64)
            } else {
                0
            };
            return self.eco_weighed(v, claim.max(fed));
        }
        needs::arm_of(to).map_or(1_000, |a| self.arm_value(v, a))
    }

    /// Own projects with their request and return; paused ones apart.
    fn projects(&self, v: &View) -> (Vec<Project>, Vec<Project>, Purse) {
        let me = self.army;
        let mut all: Vec<(&Unit, i64, i64)> = Vec::new();
        let (mut req_m, mut req_e) = (0i64, 0i64);
        for u in v.w.units().filter(|u| u.army == me && u.alive && u.drone_of.is_none() && u.carried_by.is_none()) {
            let Some(j) = &u.build else { continue };
            let (m, e) = j.project.cost_per_step();
            if m <= 0 && e <= 0 {
                continue;
            }
            req_m += m;
            req_e += e;
            all.push((u, m, e));
        }
        let purse = self.purse(v, req_m, req_e);
        let (mut run, mut held) = (Vec::new(), Vec::new());
        for (u, m, e) in all {
            let p = Project { id: u.id, m, e, value: self.project_value(v, &purse, u, req_m) };
            if u.build_paused { held.push(p) } else { run.push(p) }
        }
        (run, held, purse)
    }

    /// Phase 255: pauses what returns least for its drain while the requests run short, and
    /// resumes in reverse order once they fit.
    pub(super) fn plan_stall(&mut self, v: &View, out: &mut Out) {
        if !self.stall_on() {
            return;
        }
        let (run, held, purse) = self.projects(v);
        // Forget projects that finished, died or were resumed elsewhere.
        self.stall.paused.retain(|id| held.iter().any(|p| p.id == *id));
        let (mut dm, mut de) = run.iter().fold((0i64, 0i64), |a, p| (a.0 + p.m, a.1 + p.e));
        if dm > purse.avail_m || de > purse.avail_e {
            // Loss per unit of the short resource freed: the return times what the project
            // spends (mass-equivalent) over what it frees of that resource.
            let mut left = run;
            let mut pause: Vec<UnitId> = Vec::new();
            while dm > purse.avail_m || de > purse.avail_e {
                let over_m = (dm - purse.avail_m).max(0) * 1_000 / purse.avail_m.max(1);
                let over_e = (de - purse.avail_e).max(0) * 1_000 / purse.avail_e.max(1);
                let mass = over_m >= over_e;
                let loss = |p: &Project| -> i128 {
                    let freed = if mass { p.m } else { p.e };
                    if freed <= 0 {
                        return i128::MAX;
                    }
                    p.value as i128 * purse.eq(p.m, p.e) as i128 / freed as i128
                };
                let Some(k) = (0..left.len())
                    .filter(|&i| loss(&left[i]) < i128::MAX)
                    .min_by_key(|&i| (loss(&left[i]), left[i].id))
                else {
                    break;
                };
                let p = left.swap_remove(k);
                dm -= p.m;
                de -= p.e;
                pause.push(p.id);
            }
            if !pause.is_empty() && out.push(Command::SetBuildPaused { units: pause.clone(), paused: true }) {
                self.stall.paused.extend(pause);
            }
            return;
        }
        // Resume in reverse order while the next one fits (with nothing running, the next one
        // always does: the store fills while all stand).
        let mut resume: Vec<UnitId> = Vec::new();
        while let Some(&id) = self.stall.paused.last() {
            let Some(p) = held.iter().find(|p| p.id == id) else {
                self.stall.paused.pop();
                continue;
            };
            let idle = dm == 0 && de == 0;
            if !idle && (dm + p.m > purse.avail_m || de + p.e > purse.avail_e) {
                break;
            }
            dm += p.m;
            de += p.e;
            resume.push(id);
            self.stall.paused.pop();
        }
        if !resume.is_empty() && !out.push(Command::SetBuildPaused { units: resume.clone(), paused: false }) {
            // No room this think: keep them on the stack in their order.
            self.stall.paused.extend(resume.into_iter().rev());
        }
    }

    /// Phase 255: the energy the army aims for: the fading peak of the energy its requests
    /// draw at the part of them the mass income and store can feed (energy for projects the
    /// mass cannot pay for would stand unused).
    pub(super) fn stall_energy_target(&self) -> i64 {
        self.stall.peak_e + self.stall.ask_e
    }

    /// Phase 255: records into that peak what the army's requests draw now; `other` is
    /// energy asked outside projects (strategic upkeep).
    ///
    /// Phase 255b: power under construction is left out. Its draw is what more power costs,
    /// not a use the power serves; counted, every generator started raised the target that
    /// started the next (hard, with more engineers, built 17 generators by 6 min on SCMP_016
    /// while its income was 44 to 182 energy/s and its free mass points stood unclaimed).
    pub(super) fn stall_note(&mut self, v: &View, other: i64) {
        let think = v.p.think.max(1) as i64;
        let (dem_m, dem_e) = ((v.dem_m - v.pow_m).max(0), (v.dem_e - v.pow_e).max(0));
        let fed_m = dem_m.min(v.inc_m.max(0) + v.mass.max(0) / think);
        let fed_e = if dem_m > 0 { (dem_e as i128 * fed_m.max(0) as i128 / dem_m as i128) as i64 } else { dem_e };
        let st = &mut self.stall;
        let dt = v.tick.saturating_sub(st.last_tick);
        st.last_tick = v.tick;
        let hl = self.needs.w.flow_half_s.max(1) as u64 * TICK_HZ;
        st.peak_e = needs::decay_i64(st.peak_e, dt, hl).max(fed_e + other);
    }

    /// Phase 255: extractor upgrades by payback: each candidate starts when its return is at
    /// least the horizon's and beats every running project it would displace from the purse
    /// (several at once when that holds for several).
    pub(super) fn plan_mex_upgrades_by_payback(&mut self, v: &View, out: &mut Out) {
        if !out.room() {
            return;
        }
        let cat = v.w.catalog();
        let (run, _, purse) = self.projects(v);
        let tm = self.tm();
        // The bar: the horizon, or the best other use of the mass, the army arm furthest
        // below its share, whichever is higher. (The share-weighted mean of the army arms
        // instead: more upgrades, but 39-24 against 44-15 in the same paired games.)
        //
        // Phase 255b: mass the store cannot hold until the next think has no other use (the
        // army's requests are paid in full and the rest is lost), so then the bar is the
        // horizon alone.
        let think = v.p.think.max(1) as i64;
        let overflow = v.mass_cap > 0 && v.mass + (v.inc_m - v.dem_m).max(0) * think >= v.mass_cap;
        let bar = if overflow {
            1_000
        } else {
            needs::ARMY
                .iter()
                .filter(|&&a| self.needs.can_serve(a))
                .map(|&a| self.arm_value(v, a))
                .max()
                .unwrap_or(0)
                .max(1_000)
        };
        let mut cands: Vec<Candidate> = Vec::new();
        for m in &v.mexes {
            if !is_idle(m) || tm.surface_threat(pos(m), U) > 0 {
                continue;
            }
            let Some(ty) = upgrade_target(v.w, m) else { continue };
            let (Some(to), Some(from)) = (cat.get(&ty), cat.get(&m.type_id)) else { continue };
            let rate = from.build_rate.max(15);
            let Some(val) = self.eco_value(v, &purse, to, Some(from), 1_000, rate, 0) else { continue };
            let val = self.eco_weighed(v, val);
            if val < bar {
                continue;
            }
            let (cm, ce) = (to.cost_mass * rate / to.build_work.max(1), to.cost_energy * rate / to.build_work.max(1));
            // What income and store can pay per tick over the whole build, not one think.
            let ticks = (to.build_work / rate).max(1);
            let pay = (v.inc_m + v.mass.max(0) / ticks, v.inc_e + v.energy.max(0) / ticks);
            let upkeep = (to.ext.maint_energy_per_tick - from.ext.maint_energy_per_tick).max(0);
            cands.push((val, m.id, ty, cm, ce, pay, upkeep));
        }
        self.stall.ask_e = 0;
        if cands.is_empty() {
            return;
        }
        cands.sort_by_key(|c| (std::cmp::Reverse(c.0), c.1));
        // The running projects by return, lowest first: what a new upgrade would displace.
        let mut pool: Vec<Project> = run;
        pool.sort_by_key(|p| (p.value, p.id));
        let (mut dm, mut de) = pool.iter().fold((0i64, 0i64), |a, p| (a.0 + p.m, a.1 + p.e));
        let mut started: Vec<UnitId> = Vec::new();
        for (val, id, ty, cm, ce, (pm, pe), upkeep) in cands {
            // Free room for it by displacing lower-return projects (on paper; the stall layer
            // pauses them at its next think).
            let (mut tm_, mut te) = (dm + cm, de + ce);
            let mut k = 0;
            while (tm_ > pm || te > pe) && k < pool.len() && pool[k].value < val {
                tm_ -= pool[k].m;
                te -= pool[k].e;
                k += 1;
            }
            if tm_ > pm || te > pe {
                // The mass would carry it but the energy does not: the power target asks for
                // what it needs (built by the energy wants at the next think).
                if tm_ <= pm {
                    self.stall.ask_e += ce + upkeep;
                }
                continue;
            }
            if !out.push(Command::Upgrade { unit: id, target_type: ty.clone() }) {
                break;
            }
            started.push(id);
            pool.drain(..k);
            dm = tm_;
            de = te;
        }
        self.mark(&started, v.tick);
    }

    /// Phase 255: in a stall, the own project an assisting engineer at `from` with `rate`
    /// build power brings most of the short resource forward on: the gain it adds per tick
    /// times the ticks the extra build power saves.
    pub(super) fn stall_assist_target(&self, v: &View, from: (i64, i64), rate: i64) -> Option<UnitId> {
        if !self.stall_on() {
            return None;
        }
        let mass = v.mass_stall();
        let energy = v.energy_emergency();
        if !mass && !energy {
            return None;
        }
        let cat = v.w.catalog();
        let mut best: Option<(i128, i128, UnitId)> = None;
        for u in v.w.units().filter(|u| u.army == self.army && u.alive && u.drone_of.is_none() && !u.build_paused) {
            let Some(j) = &u.build else { continue };
            let Some(to) = cat.get(&j.unit_type) else { continue };
            // The sim takes Assist on builders and factories only (an upgrading factory, yes;
            // an upgrading extractor, no).
            let upgrade = !u.role.is_builder() && upgrading(u);
            if !(u.role.is_builder() || (upgrade && u.role.is_factory())) {
                continue;
            }
            let (mut gm, mut ge) = output(to);
            if upgrade && let Some(f) = cat.get(&u.type_id) {
                let (fm, fe) = output(f);
                gm -= fm;
                ge -= fe;
            }
            let gain = if mass { gm } else { ge } as i128;
            if gain <= 0 {
                continue;
            }
            let left = (j.project.work_total - j.project.progress).max(0) as i128;
            let r = j.project.build_rate.max(1) as i128;
            let saved = left * 1_000 / r - left * 1_000 / (r + rate.max(1) as i128);
            let score = gain * saved;
            let d = d2(from, pos(u));
            if best.is_none_or(|(bs, bd, bid)| (std::cmp::Reverse(score), d, u.id) < (std::cmp::Reverse(bs), bd, bid)) {
                best = Some((score, d, u.id));
            }
        }
        best.filter(|b| b.0 > 0).map(|b| b.2)
    }

    /// Phase 255b: builders that hold a `Build` order they have not started and have come no
    /// closer to its site for the army's stuck timer (`STALL_TICKS`, the same progress rule as
    /// a push) drop it, so they are tasked again and the structure is ordered anew. (A Lattice
    /// engineer walled in by its own Wells and nodes held the order of the second Phase Gate for
    /// the rest of the game, and the gate counted as ordered.)
    pub(super) fn stall_unstick(&mut self, v: &View, out: &mut Out) {
        if !self.stall_on() {
            return;
        }
        let tick = v.tick;
        let mut keep: BTreeMap<UnitId, ((i64, i64), i128, u64)> = BTreeMap::new();
        let mut stop: Vec<UnitId> = Vec::new();
        for e in &v.engineers {
            let Some(UnitOrder::Build { x, y, .. }) = e.orders.front() else { continue };
            if e.build.is_some() {
                continue;
            }
            let site = (*x, *y);
            let d = d2(pos(e), site);
            match self.stall.walk.get(&e.id) {
                Some(&(s0, best, t0)) if s0 == site && d + sq(2 * U) >= best => {
                    if tick >= t0 + STALL_TICKS {
                        stop.push(e.id);
                    } else {
                        keep.insert(e.id, (s0, best.min(d), t0));
                    }
                }
                _ => {
                    keep.insert(e.id, (site, d, tick));
                }
            }
        }
        self.stall.benched.retain(|_, until| tick < *until);
        if !stop.is_empty() {
            if out.push(Command::Stop { units: stop.clone() }) {
                for id in stop {
                    self.stall.benched.insert(id, tick + STALL_TICKS);
                }
            } else {
                for id in stop {
                    keep.insert(id, self.stall.walk[&id]);
                }
            }
        }
        self.stall.walk = keep;
    }

    /// Phase 255b: whether builder `id` sits out after dropping a stuck order.
    pub(super) fn stall_benched(&self, id: UnitId) -> bool {
        self.stall.benched.contains_key(&id)
    }

    /// Phase 255: whether `e` assists a project this AI paused (it moves at once).
    pub(super) fn assists_paused(&self, v: &View, e: &Unit) -> bool {
        self.stall_on()
            && matches!(e.orders.front(), Some(UnitOrder::Assist(t))
                if v.w.unit(*t).is_some_and(|x| x.build_paused))
    }
}
