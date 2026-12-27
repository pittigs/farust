//! Phase 81: experimentals and strategic weapons — when to tech to an experimental, which one
//! suits the map, escorting and targeting it; strategic missile launchers (nukes) and their
//! targets, anti-nukes (SMD) against a seen or likely nuke, heavy artillery.
//!
//! Runs only for profiles with `exps`, `nukes`, `smd` or `arty` set, so older profiles (and
//! their golden hashes) are unchanged. All decisions use the AI's own intel: the threat map
//! plus a memory of enemy structures and experimentals it has seen.

use super::*;
use crate::ai_threat::VIS_NONE;

/// Ticks a remembered enemy structure stays a target without being seen again.
const STRUCT_MEMORY: u64 = 9_000;
/// Ticks an enemy experimental sighting stays relevant.
const EXP_MEMORY: u64 = 900;
/// SEB-38: escorts within this distance of their experimental count as with it (the reach
/// the group's power is summed over).
const ESCORT_NEAR: i64 = 40 * U;
/// Ticks between two experimental target re-evaluations.
const EXP_RETARGET: u64 = 150;
/// Most expensive experimental the AI considers (mass, whole units): skips the ~300k
/// mass superweapons (Scathis, Mavor, Yolona Oss, Paragon) a 60-minute game cannot afford.
const EXP_MAX_COST: i64 = 60_000;
/// Heavy artillery the AI considers (mass, whole units).
const ARTY_MAX_COST: i64 = 120_000;
/// Smallest remembered value (mass) worth a nuke, and with a full launcher.
const NUKE_MIN_VALUE: i64 = 6_000;
const NUKE_FULL_VALUE: i64 = 2_500;
/// Value assumed at an unscouted enemy start.
const START_VALUE: i64 = 3_000;
/// Missiles a launcher stores (the sim stops loading at four).
const SILO_FULL: u32 = 4;
/// Planned nuke loading: one missile per this many ticks (energy budget).
const NUKE_PERIOD: i64 = 3_000;
/// Planned SMD loading: one interceptor per this many ticks.
const SMD_PERIOD: i64 = 1_800;
/// Engineers sent to repair a retreating experimental.
const EXP_REPAIRERS: usize = 4;

/// A remembered enemy structure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Seen {
    pub pos: (i64, i64),
    pub role: Role,
    pub tier: u8,
    /// Mass cost (whole units).
    pub value: i64,
    pub tick: u64,
    /// Strategic missile interception radius (anti-nukes), else 0.
    pub smd_radius: i64,
    /// Bubble shield radius, else 0.
    pub shield_radius: i64,
    /// SEB-38: mass the structure produces (milli per tick; extractors, fabricators), else 0.
    pub mass_rate: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExpMode {
    Gather,
    Attack,
    Retreat,
}

/// Command state of one own experimental.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ExpOp {
    pub mode: ExpMode,
    pub target: Option<(i64, i64)>,
    pub since: u64,
    pub picked: u64,
}

/// Phase 81 state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Strategic {
    pub structs: BTreeMap<UnitId, Seen>,
    /// Enemy experimentals: id → (position, power, tick seen).
    pub enemy_exps: BTreeMap<UnitId, ((i64, i64), i64, u64)>,
    /// Tick an enemy nuke threat was first seen (launcher or missile), 0 = none.
    pub nuke_seen: u64,
    /// Tick enemy T3 was first seen, 0 = none.
    pub t3_seen: u64,
    pub exps: BTreeMap<UnitId, ExpOp>,
    /// Escort → the experimental it guards.
    pub escort: BTreeMap<UnitId, UnitId>,
    /// Strategic builds issued but not yet visible on the builder: (type, tick).
    pub pending: Vec<(String, u64)>,
    /// This think's plan.
    pub want_exp: Option<String>,
    pub want_nuke: u32,
    pub want_smd: u32,
    pub smd_urgent: bool,
    pub want_arty: Option<(String, (i64, i64))>,
    /// Statistics: nukes launched, experimentals fielded.
    pub nukes_fired: u32,
    pub exps_fielded: u32,
    /// Phase 101b (campaign): experimental → (target, closest distance so far, tick reached).
    pub exp_progress: BTreeMap<UnitId, ((i64, i64), i64, u64)>,
}

/// Point-to-segment distance² (`a`–`b` segment).
fn seg_d2(p: (i64, i64), a: (i64, i64), b: (i64, i64)) -> i128 {
    let (ax, ay, bx, by, px, py) = (a.0 as i128, a.1 as i128, b.0 as i128, b.1 as i128, p.0 as i128, p.1 as i128);
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    if len2 == 0 {
        return d2(p, a);
    }
    let t = ((px - ax) * dx + (py - ay) * dy).clamp(0, len2);
    let qx = ax + dx * t / len2;
    let qy = ay + dy * t / len2;
    (px - qx) * (px - qx) + (py - qy) * (py - qy)
}

/// Surface power of a unit type at full health (shield counted as health).
fn type_power(t: &UnitType) -> i64 {
    let dps: i64 = t.weapons.iter().filter(|w| w.anti_surface).map(|w| ai_threat::weapon_dps(w.damage, w.reset)).sum();
    ai_threat::power_of(dps, t.max_hp + t.shield_max_hp) as i64
}

fn is_strat_silo(t: &UnitType) -> bool {
    t.role == Role::MissileSilo && t.tier >= 3
}

fn is_arty(t: &UnitType) -> bool {
    t.role == Role::PointDefense && t.tier >= 3 && t.max_range() >= 300 * U
}

impl Smart {
    /// Phase 81: any strategic knob on.
    pub(super) fn strat_on(p: &Profile) -> bool {
        p.exps || p.nukes || p.smd || p.arty
    }

    // ----- intel ----------------------------------------------------------------

    /// Remembers enemy structures, experimentals, launchers and missiles in flight that this
    /// army can see.
    pub(super) fn strat_intel(&mut self, v: &View) {
        let w = v.w;
        let cat = w.catalog();
        let tick = v.tick;
        let mut seen_now: BTreeSet<UnitId> = BTreeSet::new();
        for c in &v.contacts {
            let Some(u) = w.unit(c.id) else { continue };
            let Some(t) = cat.get(&u.type_id) else { continue };
            if t.tier >= 3 && self.strat.t3_seen == 0 {
                self.strat.t3_seen = tick;
            }
            if c.structure {
                seen_now.insert(c.id);
                if is_strat_silo(t) && self.strat.nuke_seen == 0 {
                    self.strat.nuke_seen = tick;
                }
                let smd_radius = if t.ext.intercept_strategic { t.intercept_radius } else { 0 };
                let shield_radius = if t.role == Role::Shield { t.shield_radius } else { 0 };
                self.strat.structs.insert(
                    c.id,
                    Seen {
                        pos: c.pos,
                        role: t.role,
                        tier: t.tier,
                        value: (t.cost_mass / SCALE).max(1),
                        tick,
                        smd_radius,
                        shield_radius,
                        mass_rate: t.mass_per_tick.max(0),
                    },
                );
            } else if u.role == Role::Experimental {
                self.strat.enemy_exps.insert(c.id, (c.pos, c.power.total() as i64, tick));
            }
        }
        // A remembered structure whose spot is in sight but which is not seen is gone.
        let tm = self.tm();
        let gone: Vec<UnitId> = self
            .strat
            .structs
            .iter()
            .filter(|(id, s)| {
                tick > s.tick + STRUCT_MEMORY || (!seen_now.contains(id) && tm.visibility(s.pos) == VIS_SIGHT)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.strat.structs.remove(&id);
        }
        self.strat.enemy_exps.retain(|_, (_, _, t)| tick < *t + EXP_MEMORY);
        // Enemy strategic missiles in flight that our intel covers.
        let tm = self.tm();
        if self.strat.nuke_seen == 0
            && w.projectiles().any(|p| {
                p.is_nuke() && !w.are_allies(self.army, p.army) && tm.visibility((p.pos.x, p.pos.y)) != VIS_NONE
            })
        {
            self.strat.nuke_seen = tick;
        }
        self.strat.pending.retain(|(_, t)| tick <= *t + JOB_GRACE);
    }

    // ----- planning -------------------------------------------------------------

    /// Own units of type `ty` plus builds of it in progress, queued or just issued.
    fn type_count(&self, v: &View, ty: &str) -> u32 {
        let mut n = self.strat.pending.iter().filter(|(t, _)| t == ty).count() as u32;
        for u in v.w.units() {
            if u.army != self.army {
                continue;
            }
            if u.type_id == ty {
                n += 1;
            }
            if u.role.is_builder() {
                if u.build.as_ref().is_some_and(|j| j.unit_type == ty) {
                    n += 1;
                }
                n += u
                    .orders
                    .iter()
                    .enumerate()
                    .filter(|(k, o)| {
                        matches!(o, UnitOrder::Build { unit_type, .. } if unit_type == ty)
                            && !(*k == 0 && u.build.is_some())
                    })
                    .count() as u32;
            }
        }
        n
    }

    /// Own units (and builds) whose type matches `pred`.
    fn count_where(&self, v: &View, pred: impl Fn(&UnitType) -> bool) -> u32 {
        let cat = v.w.catalog();
        let mut n = self.strat.pending.iter().filter(|(t, _)| cat.get(t).is_some_and(&pred)).count() as u32;
        for u in v.w.units() {
            if u.army != self.army {
                continue;
            }
            if cat.get(&u.type_id).is_some_and(&pred) {
                n += 1;
            }
            if u.role.is_builder() {
                if u.build.as_ref().is_some_and(|j| cat.get(&j.unit_type).is_some_and(&pred)) {
                    n += 1;
                }
                n += u
                    .orders
                    .iter()
                    .enumerate()
                    .filter(|(k, o)| match o {
                        UnitOrder::Build { unit_type, .. } => {
                            !(*k == 0 && u.build.is_some()) && cat.get(unit_type).is_some_and(&pred)
                        }
                        _ => false,
                    })
                    .count() as u32;
            }
        }
        n
    }

    /// Some own engineer may build `ty` (Phase 203: its blueprint lists it), and we have T3
    /// tech (a T3 factory or engineer).
    fn can_build_now(&self, v: &View, ty: &str) -> bool {
        let t3 = v.factories.iter().any(|f| f.tier >= 3) || v.engineers.iter().any(|e| e.tier >= 3);
        t3 && has(v.w, ty) && v.engineers.iter().any(|e| builder_may_build(v.w, v.f, e, ty))
    }

    /// The experimental that suits the map: reachable (land / amphibious path, any air, a sea
    /// lane for ships), then the most surface power per mass; air experimentals lose a
    /// quarter against known enemy anti-air.
    /// Of those that cost no more than `price` (whole mass), if given.
    pub(super) fn choose_experimental(&self, v: &View, price: Option<i64>) -> Option<String> {
        let w = v.w;
        let cat = w.catalog();
        let fi = cat.factions.iter().position(|x| x.key == v.f.key)?;
        let focus = v.focus.map(|f| f.1)?;
        let tm = self.tm();
        let enemy_aa = tm.sum(&tm.anti_air, focus, 80 * U);
        let mut best: Option<(i64, String)> = None;
        let mut consider = |t: &UnitType| {
            if t.role != Role::Experimental || t.speed_per_tick <= 0 || t.cost_mass > EXP_MAX_COST * SCALE {
                return;
            }
            if price.is_some_and(|p| t.cost_mass / SCALE > p) || !self.can_build_now(v, &t.id) {
                return;
            }
            let reach = match t.domain {
                NavDomain::Air => true,
                NavDomain::Amphibious => self.amph.as_ref().is_some_and(|r| r.near_world(focus, ISLAND_REACH)),
                NavDomain::Naval => v.p.navy && self.wet(v),
                _ => self.land.as_ref().is_some_and(|r| r.near_world(focus, ISLAND_REACH)),
            };
            if !reach {
                return;
            }
            let mut score = type_power(t) * 1_000 / (t.cost_mass / SCALE + t.build_work / 8).max(1);
            if t.domain == NavDomain::Air && enemy_aa > 400 {
                score = score * 3 / 4;
            }
            if t.domain == NavDomain::Naval {
                score /= 2;
            }
            if best.as_ref().is_none_or(|(bs, bid)| score > *bs || (score == *bs && t.id < *bid)) {
                best = Some((score, t.id.clone()));
            }
        };
        for t in cat.faction_roster(fi) {
            consider(t);
        }
        if let Some(t) = cat.get(&v.f.experimental) {
            consider(t);
        }
        best.map(|b| b.1)
    }

    /// The faction's heavy artillery and a site near our base with the focus enemy's start
    /// in range.
    pub(super) fn arty_site(&self, v: &View) -> Option<(String, (i64, i64))> {
        let w = v.w;
        let cat = w.catalog();
        let fi = cat.factions.iter().position(|x| x.key == v.f.key)?;
        let (_, focus) = v.focus?;
        let t = cat
            .faction_roster(fi)
            .into_iter()
            .filter(|t| is_arty(t) && t.cost_mass <= ARTY_MAX_COST * SCALE && self.can_build_now(v, &t.id))
            .max_by_key(|t| (t.max_range(), std::cmp::Reverse(t.id.clone())))?;
        let d = dist(v.start, focus);
        let need = d - (t.max_range() - 30 * U);
        if need > 40 * U {
            return None;
        }
        let fwd = (need + 10 * U).clamp(0, 40 * U);
        Some((t.id.clone(), clamp_map(w, toward(v.start, focus, fwd))))
    }

    /// Extra energy drain (per tick, milli) to plan for loading launchers and anti-nukes.
    pub(super) fn strat_energy(&self, v: &View) -> i64 {
        if !(v.p.nukes || v.p.smd) {
            return 0;
        }
        let mut e = 0;
        for u in v.w.units().filter(|u| u.army == self.army && u.alive) {
            let Some(t) = v.w.catalog().get(&u.type_id) else { continue };
            if v.p.nukes && is_strat_silo(t) && u.silo_missiles < SILO_FULL {
                e += t.missile_cost_energy / NUKE_PERIOD;
            }
            if v.p.smd && t.ext.intercept_strategic && t.ext.ammo_cap > u.silo_missiles && self.strat.nuke_seen > 0 {
                e += crate::skirmish::ANTI_NUKE_COST_ENERGY / SMD_PERIOD;
            }
        }
        e
    }

    /// This think's experimental / launcher / anti-nuke / artillery wants, plus energy
    /// storage to hold one loading step of each (the sim loads a missile step only from
    /// stored energy).
    pub(super) fn strat_plan(&mut self, v: &mut View, bt: &BaseThreat) {
        let p = v.p;
        let inc = v.inc_m_s();
        let tick = v.tick;
        let attacked = bt.power > 0 && self.base_hit_peak > 600;
        self.strat.want_exp = None;
        self.strat.want_nuke = 0;
        self.strat.want_smd = 0;
        self.strat.smd_urgent = false;
        self.strat.want_arty = None;
        let cat = v.w.catalog();
        if p.exps {
            let threat = self.strat.enemy_exps.values().any(|(_, _, t)| tick < *t + EXP_MEMORY);
            // Near the unit cap (or floating mass) factories cannot spend the income, so an
            // experimental is nearly free: half the bar.
            let cap = v.w.options().unit_cap;
            let capped = cap > 0 && v.w.army_unit_count(self.army) * 100 >= cap * 85;
            let bar = if threat || capped || v.mass_float() { p.exp_income / 2 } else { p.exp_income };
            // Rules 60 (#53): the state of the war decides instead of the income, except where
            // an experimental has to answer one or no more units fit.
            let by_state = self.projects_by_state(&p);
            let due = by_state || inc >= bar.max(1);
            if due && !attacked {
                let mobile_exp = |t: &UnitType| t.tier >= 4 && t.speed_per_tick > 0;
                let alive =
                    v.w.units().filter(|u| u.army == self.army && cat.get(&u.type_id).is_some_and(mobile_exp)).count();
                let building = (self.count_where(v, mobile_exp) as usize).saturating_sub(alive);
                // By state one at a time: the engineers finish a project before the next.
                let parallel = 1 + usize::from(!by_state && inc >= p.exp_income * 3);
                if alive + building < p.exp_max && building < parallel {
                    let forced = (threat || capped) && building == 0;
                    let price = (by_state && !forced).then(|| self.experimental_price(v));
                    self.strat.want_exp = self.choose_experimental(v, price);
                }
            }
        }
        let silo_due = if self.projects_by_state(&p) {
            self.silo_cost(v).is_some_and(|c| self.project_room(v) >= c)
        } else {
            inc >= p.nuke_income
        };
        if p.nukes && has(v.w, &v.f.strat_missile) && silo_due && !attacked {
            // By state a second one waits until the first stands, then needs its own room.
            let have = self.count_where(v, is_strat_silo);
            let second = if self.projects_by_state(&p) {
                v.w.units().any(|u| u.army == self.army && u.alive && cat.get(&u.type_id).is_some_and(is_strat_silo))
            } else {
                inc >= p.nuke_income * 3
            };
            let n = 1 + u32::from(second);
            if have < n && self.can_build_now(v, &v.f.strat_missile) {
                self.strat.want_nuke = n;
            }
        }
        if p.smd && has(v.w, &v.f.strat_defense) {
            let silos_seen =
                self.strat.structs.values().filter(|s| s.role == Role::MissileSilo && s.tier >= 3).count() as u32;
            let n = if self.strat.nuke_seen > 0 {
                self.strat.smd_urgent = true;
                // Cover more clusters as income allows (an attacker aims around known cover).
                (1 + (inc / p.nuke_income.max(1)) as u32).clamp(1, 3).max(1 + u32::from(silos_seen >= 2))
            } else if p.smd_tick > 0
                && self.nuke_possible(v)
                && (!self.projects_by_state(&p)
                    || cat.get(&v.f.strat_defense).is_some_and(|t| self.project_room(v) >= t.cost_mass / SCALE))
            {
                1
            } else {
                0
            };
            if n > 0 && self.can_build_now(v, &v.f.strat_defense) {
                self.strat.want_smd = n;
            }
        }
        if p.arty && inc >= p.arty_income && !attacked {
            let have = self.count_where(v, is_arty);
            let n = 1 + u32::from(inc >= p.arty_income * 2);
            if have < n {
                self.strat.want_arty = self.arty_site(v);
            }
        }
        // Energy storage for one loading step (nuke 1/150 of the missile, SMD 1/150 of an
        // interceptor) plus a third.
        let mut need = 0;
        if p.nukes && (self.strat.want_nuke > 0 || self.count_where(v, is_strat_silo) > 0) {
            need = need.max(cat.get(&v.f.strat_missile).map(|t| t.missile_cost_energy / 150).unwrap_or(0));
        }
        if p.smd && (self.strat.want_smd > 0 || v.have[Role::MissileDefense.code() as usize] > 0) {
            need = need.max(crate::skirmish::ANTI_NUKE_COST_ENERGY / 150);
        }
        need = need * 4 / 3;
        if need > v.energy_cap && has(v.w, &v.f.energy_storage) {
            let per = cat.get(&v.f.energy_storage).map(|t| t.storage_energy).unwrap_or(0).max(SCALE);
            let more = ((need - v.energy_cap + per - 1) / per) as u32;
            let have = v.count(Role::EnergyStorage);
            v.want.estor = v.want.estor.max(have + more.min(4));
        }
    }

    /// Rules 60 (#53): whether experimentals, launchers and the engineers for them wait for the
    /// state of the war (`proj_state`; it needs the need model's count of both armies).
    fn projects_by_state(&self, p: &Profile) -> bool {
        p.proj_state && self.needs.on
    }

    /// Rules 60 (#53): the mass (whole units) a project may take out of the war: what the own
    /// army is worth more than the enemy army seen, plus the mass in store, less what the
    /// projects under way still cost. While a project is paid for, an enemy of the same income
    /// puts that much into its army, so a project that fits leaves the army no weaker than the
    /// enemy's when it is done.
    fn project_room(&self, v: &View) -> i64 {
        let cat = v.w.catalog();
        let sum = |m: &super::needs::ArmMass| super::needs::ARMY.iter().map(|&a| m[a]).sum::<i64>();
        let project = |t: &UnitType| t.tier >= 4 || is_strat_silo(t) || is_arty(t) || t.ext.intercept_strategic;
        let mut open: i64 =
            self.strat.pending.iter().filter_map(|(t, _)| cat.get(t)).filter(|t| project(t)).map(|t| t.cost_mass).sum();
        for b in v.w.units().filter(|u| u.army == self.army && u.alive && u.role.is_builder()) {
            if let Some(j) = &b.build
                && let Some(t) = cat.get(&j.unit_type).filter(|t| project(t))
            {
                open += t.cost_mass * (1_000 - j.progress_permille()) / 1_000;
            }
            for o in b.orders.iter().skip(usize::from(b.build.is_some())) {
                if let UnitOrder::Build { unit_type, .. } = o
                    && let Some(t) = cat.get(unit_type).filter(|t| project(t))
                {
                    open += t.cost_mass;
                }
            }
        }
        sum(&self.needs.alive) - sum(&self.needs.seen_mass) + (v.mass - open) / SCALE
    }

    /// Rules 61 (#53): the dearest experimental (whole mass) the war leaves room for. Unlike a
    /// launcher it joins the army, so it only has to be safe until it stands. While our whole
    /// income pays for it, the enemy's army grows by the enemy's income: with a lead of
    /// [`Self::project_room`] it may cost that lead times our income over theirs, as far as the
    /// extractors and fabricators seen tell. With no larger income, or none of theirs seen, the
    /// lead itself has to pay for it.
    fn experimental_price(&self, v: &View) -> i64 {
        let room = self.project_room(v);
        let theirs: i64 = self.strat.structs.values().map(|s| s.mass_rate).sum();
        if room <= 0 || theirs <= 0 || theirs >= v.inc_m {
            return room;
        }
        room.saturating_mul(v.inc_m) / theirs
    }

    /// The faction's launcher with its first missile (whole mass).
    fn silo_cost(&self, v: &View) -> Option<i64> {
        v.w.catalog().get(&v.f.strat_missile).map(|t| (t.cost_mass + t.missile_cost_mass) / SCALE)
    }

    /// SEB-38: before any launcher is seen, an anti-nuke is due once the scouted enemy could
    /// have a missile up before one of ours, started now, would be loaded: the enemy has T3,
    /// the mass its seen extractors and fabricators make since its T3 was first seen, plus
    /// over our lead time, pays for its faction's launcher and one missile; our lead is the
    /// anti-nuke's mass and one interceptor's energy at our income. And only while an own
    /// structure cluster not yet covered is worth more than the anti-nuke. Replaces the
    /// fixed `smd_tick` minute (35 min in `hard`): an anti-nuke follows what was scouted.
    fn nuke_possible(&self, v: &View) -> bool {
        if self.strat.t3_seen == 0 {
            return false;
        }
        let rate: i64 = self.strat.structs.values().map(|s| s.mass_rate).sum();
        if rate <= 0 {
            return false;
        }
        let cat = v.w.catalog();
        let (Some((fid, _)), Some(smd)) = (v.focus, cat.get(&v.f.strat_defense)) else { return false };
        let Some(launcher) =
            v.w.army(fid).and_then(|a| cat.factions.get(a.faction)).and_then(|f| cat.get(&f.strat_missile))
        else {
            return false;
        };
        let lead = smd.cost_mass / v.inc_m.max(1) + crate::skirmish::ANTI_NUKE_COST_ENERGY / v.inc_e.max(1);
        let since = v.tick.saturating_sub(self.strat.t3_seen) as i64;
        let afford = (rate as i128) * ((since + lead) as i128);
        if afford < (launcher.cost_mass + launcher.missile_cost_mass) as i128 {
            return false;
        }
        self.smd_cover(v, &v.f.strat_defense).is_some_and(|(val, _)| val * SCALE >= smd.cost_mass)
    }

    /// The most valuable own structure cluster (mass, whole units) not yet under an anti-nuke
    /// of type `ty` (standing or ordered), and where it is.
    fn smd_cover(&self, v: &View, ty: &str) -> Option<(i64, (i64, i64))> {
        let cat = v.w.catalog();
        let r = cat.get(ty).map(|t| t.intercept_radius).unwrap_or(90 * U).max(30 * U);
        let smds: Vec<(i64, i64)> =
            v.w.units()
                .filter(|u| u.army == self.army && u.type_id == ty)
                .map(pos)
                .chain(v.engineers.iter().filter_map(|e| match e.orders.front() {
                    Some(UnitOrder::Build { unit_type, x, y }) if *unit_type == ty => Some((*x, *y)),
                    _ => None,
                }))
                .collect();
        let own: Vec<((i64, i64), i64)> =
            v.w.units()
                .filter(|u| u.army == self.army && u.role.is_structure())
                .map(|u| (pos(u), cat.get(&u.type_id).map(|t| t.cost_mass / SCALE).unwrap_or(0)))
                .collect();
        let mut best: Option<(i64, (i64, i64))> = None;
        for &(pt, _) in &own {
            if smds.iter().any(|s| d2(*s, pt) <= sq(r * 2 / 3)) {
                continue;
            }
            let val: i64 = own.iter().filter(|(q, _)| d2(*q, pt) <= sq(r * 2 / 3)).map(|(_, c)| *c).sum();
            if best.is_none_or(|(bv, bp)| val > bv || (val == bv && pt < bp)) {
                best = Some((val, pt));
            }
        }
        best
    }

    /// Anti-nuke against a seen nuke: before expansion (after energy).
    pub(super) fn strat_urgent_job(&mut self, v: &mut View, b: &Unit, is_acu: bool) -> Option<Work> {
        if is_acu || !self.strat.smd_urgent {
            return None;
        }
        self.smd_job(v, b)
    }

    fn smd_job(&mut self, v: &mut View, b: &Unit) -> Option<Work> {
        let ty = v.f.strat_defense.clone();
        if self.strat.want_smd == 0 || !builder_may_build(v.w, v.f, b, &ty) {
            return None;
        }
        if self.type_count(v, &ty) >= self.strat.want_smd {
            return None;
        }
        // Cover the most valuable own structure cluster not yet under an anti-nuke.
        let anchor = self.smd_cover(v, &ty).map(|b| b.1).unwrap_or(v.start);
        let s = self.find_site(v, &ty, anchor, 10)?;
        self.strat.pending.push((ty.clone(), v.tick));
        Some(Work::Build(vec![(ty, s)]))
    }

    /// Experimental, launcher, anti-nuke or artillery (after the base structures).
    pub(super) fn strat_job(&mut self, v: &mut View, b: &Unit, is_acu: bool) -> Option<Work> {
        // T3 engineers start strategic builds when there are any.
        if is_acu || (b.tier < 3 && v.engineers.iter().any(|e| e.tier >= 3)) {
            return None;
        }
        if let Some(w) = self.smd_job(v, b) {
            return Some(w);
        }
        let ty = v.f.strat_missile.clone();
        if self.strat.want_nuke > 0
            && builder_may_build(v.w, v.f, b, &ty)
            && self.count_where(v, is_strat_silo) < self.strat.want_nuke
        {
            let s = self.find_site(v, &ty, v.start, 14)?;
            self.strat.pending.push((ty.clone(), v.tick));
            return Some(Work::Build(vec![(ty, s)]));
        }
        if let Some(ty) = self.strat.want_exp.clone()
            && builder_may_build(v.w, v.f, b, &ty)
        {
            let s = self.find_site(v, &ty, v.gather, 14)?;
            self.strat.pending.push((ty.clone(), v.tick));
            self.strat.want_exp = None;
            return Some(Work::Build(vec![(ty, s)]));
        }
        if let Some((ty, anchor)) = self.strat.want_arty.clone()
            && builder_may_build(v.w, v.f, b, &ty)
        {
            let s = self.find_site(v, &ty, anchor, 10)?;
            self.strat.pending.push((ty.clone(), v.tick));
            self.strat.want_arty = None;
            return Some(Work::Build(vec![(ty, s)]));
        }
        None
    }

    // ----- T3 engineers ----------------------------------------------------------------

    /// T3 engineers still to produce for strategic builds (0 until T3 tech and the income
    /// for one of them).
    pub(super) fn t3_engineers_short(&self, v: &View) -> usize {
        let p = v.p;
        if !Self::strat_on(&p)
            || p.strat_eng == 0
            || !v.factories.iter().any(|f| f.role == Role::Factory && f.tier >= 3)
        {
            return 0;
        }
        let inc = v.inc_m_s();
        let mut bar = i64::MAX;
        if p.exps {
            bar = bar.min(p.exp_income);
        }
        if p.nukes {
            bar = bar.min(p.nuke_income);
        }
        if p.arty {
            bar = bar.min(p.arty_income);
        }
        if p.smd && self.strat.nuke_seen > 0 {
            bar = 0;
        }
        let t3 = &v.f.t3_engineer;
        let due = if self.projects_by_state(&p) && bar > 0 {
            // Rules 60: the engineer is part of the cheapest project's price.
            let cat = v.w.catalog();
            let mass = |ty: &str| cat.get(ty).map(|t| t.cost_mass / SCALE);
            let exp = mass(&v.f.experimental).filter(|_| p.exps);
            let silo = self.silo_cost(v).filter(|_| p.nukes);
            let tick = v.tick;
            // Heavy artillery still starts at its income.
            (p.arty && inc >= p.arty_income)
                || self.strat.enemy_exps.values().any(|(_, _, t)| tick < *t + EXP_MEMORY)
                // An experimental may cost more than a launcher when we out-earn the enemy.
                || exp.is_some_and(|c| self.experimental_price(v) >= c + mass(t3).unwrap_or(0))
                || silo.is_some_and(|c| self.project_room(v) >= c + mass(t3).unwrap_or(0))
        } else {
            inc >= bar
        };
        if !due {
            return 0;
        }
        let have = v.engineers.iter().filter(|e| e.tier >= 3).count();
        let queued: usize = v
            .factories
            .iter()
            .map(|f| {
                f.production.iter().filter(|t| *t == t3).count()
                    + usize::from(f.build.as_ref().is_some_and(|j| j.unit_type == *t3))
            })
            .sum();
        p.strat_eng.saturating_sub(have + queued)
    }

    /// An own builder working on a strategic build (experimental, launcher, anti-nuke,
    /// artillery): the one with the most work left.
    fn strat_build(&self, v: &View) -> Option<UnitId> {
        let cat = v.w.catalog();
        v.engineers
            .iter()
            .filter_map(|b| {
                let j = b.build.as_ref()?;
                let t = cat.get(&j.unit_type)?;
                let strat = t.tier >= 4 || is_strat_silo(t) || t.ext.intercept_strategic || is_arty(t);
                strat.then_some((t.build_work, b.id))
            })
            .max_by_key(|(w, id)| (*w, std::cmp::Reverse(*id)))
            .map(|x| x.1)
    }

    /// A T3 engineer's strategic work: `Some(true)` ordered (or already on it), `Some(false)`
    /// out of commands, `None` nothing strategic to do.
    pub(super) fn strat_engineer(&mut self, v: &mut View, e: &Unit, out: &mut Out) -> Option<bool> {
        if self.lent.contains_key(&e.id) {
            return None;
        }
        if let Some(b) = self.strat_build(v).filter(|b| *b != e.id) {
            if matches!(e.orders.front(), Some(UnitOrder::Assist(x)) if *x == b) {
                return Some(true);
            }
            if !out.push(Command::Assist { units: vec![e.id], target: b, queue: false }) {
                return Some(false);
            }
            self.mark(&[e.id], v.tick);
            return Some(true);
        }
        // Rules 60: whoever still helps a builder that has finished is free for the next project
        // (an assist never ends on its own).
        let done = |t: &UnitId| v.engineers.iter().any(|b| b.id == *t && b.build.is_none() && is_idle(b));
        let free = match e.orders.front() {
            Some(UnitOrder::Assist(t)) if self.projects_by_state(&v.p) => e.orders.len() == 1 && done(t),
            _ => is_idle(e),
        };
        if !free {
            return None;
        }
        match self.strat_job(v, e, false) {
            Some(Work::Build(items)) => {
                if !out.room() {
                    return Some(false);
                }
                self.issue_builds(v, e.id, items, out);
                Some(true)
            }
            _ => None,
        }
    }

    // ----- experimentals ----------------------------------------------------------

    /// Anti-air units escorting experimentals.
    pub(super) fn escort_aa(&self, v: &View) -> usize {
        self.task_units(v, Task::Escort).iter().filter(|u| u.weapons.iter().any(|w| w.anti_air)).count()
    }

    /// Escorts, targets, retreats and repairs own experimentals.
    pub(super) fn plan_experimentals(&mut self, v: &View, bt: &BaseThreat, out: &mut Out) {
        let p = v.p;
        let tick = v.tick;
        let exps = self.task_units(v, Task::Exp);
        let alive: BTreeSet<UnitId> = exps.iter().map(|u| u.id).collect();
        for e in &exps {
            if !self.strat.exps.contains_key(&e.id) {
                self.strat.exps_fielded += 1;
                self.strat.exps.insert(e.id, ExpOp { mode: ExpMode::Gather, target: None, since: tick, picked: 0 });
            }
        }
        self.strat.exps.retain(|id, _| alive.contains(id));
        // Escorts of dead experimentals rejoin the army.
        let orphans: Vec<UnitId> =
            self.strat.escort.iter().filter(|(_, x)| !alive.contains(x)).map(|(e, _)| *e).collect();
        for e in orphans {
            self.strat.escort.remove(&e);
            self.tasks.remove(&e);
        }
        let escorts_alive: BTreeSet<UnitId> = self.task_units(v, Task::Escort).iter().map(|u| u.id).collect();
        self.strat.escort.retain(|e, _| escorts_alive.contains(e));
        if exps.is_empty() {
            return;
        }
        // Recruit escorts from the army at home, anti-air first.
        for e in &exps {
            if e.domain == NavDomain::Air {
                continue;
            }
            let have = self.strat.escort.values().filter(|x| **x == e.id).count();
            if have >= p.exp_escort {
                continue;
            }
            let ep = pos(e);
            let mut cands: Vec<(bool, i128, UnitId)> = self
                .task_units(v, Task::Army)
                .iter()
                .filter(|u| u.domain != NavDomain::Air && d2(pos(u), v.gather) <= sq(60 * U))
                .map(|u| (!u.weapons.iter().any(|w| w.anti_air), d2(pos(u), ep), u.id))
                .collect();
            cands.sort();
            for (_, _, id) in cands.into_iter().take(p.exp_escort - have) {
                self.tasks.insert(id, Task::Escort);
                self.strat.escort.insert(id, e.id);
            }
        }
        // Escorts guard their experimental.
        let mut guard: BTreeMap<UnitId, Vec<UnitId>> = BTreeMap::new();
        for u in self.task_units(v, Task::Escort) {
            let Some(&x) = self.strat.escort.get(&u.id) else { continue };
            let guarding = matches!(u.orders.front(), Some(UnitOrder::Guard(g)) if *g == x);
            if !guarding && !self.recent(u.id, tick, p.reorder.max(60)) {
                guard.entry(x).or_default().push(u.id);
            }
        }
        for (x, ids) in guard {
            if out.push(Command::Guard { units: ids.clone(), target: x, queue: false }) {
                self.mark(&ids, tick);
            }
        }
        // SEB-38: army units at home that could still join an escort.
        let spare = self
            .task_units(v, Task::Army)
            .iter()
            .any(|u| u.domain != NavDomain::Air && d2(pos(u), v.gather) <= sq(60 * U));
        // Each experimental: gather → attack → retreat for repairs.
        let mut repair: Vec<UnitId> = Vec::new();
        for e in exps {
            if !out.room() {
                break;
            }
            let Some(mut op) = self.strat.exps.get(&e.id).copied() else { continue };
            let ep = pos(e);
            let air = e.domain == NavDomain::Air;
            let escorts: Vec<&Unit> = self
                .task_units(v, Task::Escort)
                .into_iter()
                .filter(|u| self.strat.escort.get(&u.id) == Some(&e.id))
                .collect();
            let near = escorts.iter().filter(|u| d2(pos(u), ep) <= sq(ESCORT_NEAR)).count();
            let power = ai_threat::unit_power(e).total() as i64
                + escorts
                    .iter()
                    .filter(|u| d2(pos(u), ep) <= sq(ESCORT_NEAR))
                    .map(|u| ai_threat::unit_power(u).surface as i64)
                    .sum::<i64>();
            // Base defence first: an enemy experimental or a heavy raid at home.
            let defend = self
                .strat
                .enemy_exps
                .values()
                .filter(|(q, _, t)| tick < *t + 100 && d2(*q, v.start) <= sq(DEFEND_RADIUS * 2))
                .map(|x| x.0)
                .min_by_key(|q| (d2(*q, v.start), *q))
                .or(bt.pos.filter(|_| bt.power * 100 > power * 40));
            // SEB-38: a surface experimental does not walk on alone. Escorts it can be waited
            // for are those that can walk to where it stands (an amphibious experimental out at
            // sea leaves its land escort behind, as before).
            let reachable = air || self.land.as_ref().is_none_or(|r| r.near_world(ep, ISLAND_REACH));
            if op.mode != ExpMode::Retreat && e.hp * 100 < e.max_hp * p.exp_retreat {
                op = ExpOp { mode: ExpMode::Retreat, target: None, since: tick, picked: tick };
            }
            match op.mode {
                ExpMode::Retreat => {
                    if e.hp * 100 >= e.max_hp * 90 {
                        op = ExpOp { mode: ExpMode::Gather, target: None, since: tick, picked: 0 };
                    } else if d2(ep, v.start) > sq(25 * U) {
                        if self.needs(e, v.start, 20 * U, tick, p.reorder) {
                            self.push_group(out, vec![e.id], v.start, 1, tick);
                        }
                    } else {
                        repair.push(e.id);
                    }
                }
                ExpMode::Gather => {
                    // SEB-38: it leaves with its full escort at its side, or with every escort the
                    // army could give at its side (no spare units left at home), or to defend the
                    // base. Before, it left after 60 s whatever had come, alone if nothing had.
                    let ready = air
                        || defend.is_some()
                        || near >= p.exp_escort
                        || (near > 0 && near == escorts.len() && !spare);
                    if ready {
                        op = ExpOp { mode: ExpMode::Attack, target: None, since: tick, picked: 0 };
                    } else if self.needs(e, v.gather, 20 * U, tick, p.reorder) && e.orders.is_empty() {
                        self.push_group(out, vec![e.id], v.gather, 1, tick);
                    }
                }
                ExpMode::Attack => {}
            }
            if op.mode == ExpMode::Attack && defend.is_none() && !air && reachable && near == 0 {
                if escorts.is_empty() {
                    // SEB-38: the escort is gone: back to the gather point for a new one.
                    op = ExpOp { mode: ExpMode::Gather, target: None, since: tick, picked: tick };
                    if self.needs(e, v.gather, 20 * U, tick, p.reorder) {
                        self.push_group(out, vec![e.id], v.gather, 1, tick);
                    }
                } else if !e.orders.is_empty() && !self.recent(e.id, tick, p.reorder) {
                    // SEB-38: the escort fell behind: wait for it (it guards, so it closes up).
                    if out.push(Command::Stop { units: vec![e.id] }) {
                        self.mark(&[e.id], tick);
                    }
                }
                self.strat.exps.insert(e.id, op);
                continue;
            }
            if op.mode == ExpMode::Attack {
                let stale = tick >= op.picked + EXP_RETARGET
                    || op.target.is_none_or(|t| {
                        d2(ep, t) <= sq(20 * U) && !v.contacts.iter().any(|k| !k.air && d2(k.pos, t) <= sq(30 * U))
                    });
                if let Some(d) = defend {
                    op.target = Some(d);
                    op.picked = tick;
                } else if stale {
                    op.target = self.exp_target(v, ep, power, air);
                    op.picked = tick;
                }
                // Phase 101b (campaign): a target the experimental gets no closer to (Op 6: eight
                // Fatboys and their escorts sat 30 m short of a harbour spot for 40 minutes) is
                // skipped for a while, like the army's stalled pushes.
                if let Some(t) = op.target
                    && campaign(v.w)
                {
                    let d = dist(ep, t);
                    match self.strat.exp_progress.get(&e.id) {
                        Some(&(pt, best, _)) if pt == t && d + 10 * U >= best => {}
                        _ => {
                            self.strat.exp_progress.insert(e.id, (t, d, tick));
                        }
                    }
                    if self.strat.exp_progress.get(&e.id).is_some_and(|&(_, _, since)| tick > since + STALL_TICKS) {
                        self.unreachable.push((t, tick + 2 * STALL_TICKS));
                        self.strat.exp_progress.remove(&e.id);
                        op.target = self.exp_target(v, ep, power, air);
                        op.picked = tick;
                    }
                }
                match op.target {
                    Some(t) => {
                        if self.needs(e, t, 25 * U, tick, p.reorder) {
                            self.push_group(out, vec![e.id], t, 0, tick);
                        }
                    }
                    None => {
                        op = ExpOp { mode: ExpMode::Gather, target: None, since: tick, picked: tick };
                    }
                }
            }
            self.strat.exps.insert(e.id, op);
        }
        // Engineers repair experimentals back home.
        for x in repair {
            let target_ok = |u: &&&Unit| matches!(u.orders.front(), Some(UnitOrder::Repair(r)) if *r == x);
            let busy = v.engineers.iter().filter(target_ok).count();
            if busy >= EXP_REPAIRERS {
                continue;
            }
            let mut engs: Vec<&&Unit> = v
                .engineers
                .iter()
                .filter(|e| {
                    !self.lent.contains_key(&e.id)
                        && !self.recent(e.id, tick, p.reorder)
                        && (is_idle(e) || matches!(e.orders.front(), Some(UnitOrder::Assist(_))))
                })
                .collect();
            let xp = v.w.unit(x).map(pos).unwrap_or(v.start);
            engs.sort_by_key(|e| (d2(pos(e), xp), e.id));
            let ids: Vec<UnitId> = engs.into_iter().take(EXP_REPAIRERS - busy).map(|e| e.id).collect();
            if !ids.is_empty() && out.push(Command::Repair { units: ids.clone(), target: x, queue: false }) {
                self.mark(&ids, tick);
            }
        }
    }

    /// Best target for an experimental group of `power` at `from`: enemy experimentals,
    /// strategic structures (launchers, anti-nukes, artillery), eco and defence cells, enemy
    /// starts — value per distance, acceptable risk only; shielded spots lose value.
    fn exp_target(&self, v: &View, from: (i64, i64), power: i64, air: bool) -> Option<(i64, i64)> {
        let tm = self.tm();
        let mut cands: Vec<((i64, i64), i64)> = Vec::new();
        for &(q, pw, t) in self.strat.enemy_exps.values() {
            if v.tick < t + 300 && pw * 100 <= power * 120 {
                cands.push((q, 6_000));
            }
        }
        for s in self.strat.structs.values() {
            let bonus = match s.role {
                Role::MissileSilo | Role::MissileDefense if s.tier >= 3 => 4,
                Role::PointDefense if s.tier >= 3 => 3,
                Role::Extractor | Role::Generator | Role::Factory | Role::AirFactory | Role::NavalFactory => 2,
                _ => 1,
            };
            cands.push((s.pos, s.value.min(20_000) * bonus / 4 + 100));
        }
        for i in 0..tm.len() {
            let (e, d) = (tm.eco[i] as i64, tm.defense[i] as i64);
            if e > 0 || d > 0 {
                cands.push((tm.center(i), e + d / 4 + 50));
            }
        }
        for &(_, s) in &v.enemy_starts {
            cands.push((s, 400));
        }
        // Phase 101b (campaign): targets a push or an experimental could not get closer to, or
        // that a surface experimental cannot reach (Op 6: Fletcher's plateau, snapped to a
        // harbour spot), are skipped.
        if campaign(v.w) {
            let reach = if air { None } else { self.amph.as_ref() };
            cands.retain(|(pt, _)| {
                !self.unreachable.iter().any(|(b, until)| v.tick < *until && d2(*pt, *b) <= sq(40 * U))
                    && reach.is_none_or(|r| r.near_world(*pt, ISLAND_REACH))
            });
        }
        let mut best: Option<(i64, (i64, i64))> = None;
        for (pt, mut val) in cands {
            let shields = self
                .strat
                .structs
                .values()
                .filter(|s| s.shield_radius > 0 && d2(s.pos, pt) <= sq(s.shield_radius))
                .count() as i64;
            val /= 1 + shields;
            let risk = if air { tm.sum(&tm.anti_air, pt, 40 * U) } else { tm.surface_threat(pt, 48 * U) };
            if risk * v.p.attack_ratio > power * 100 {
                continue;
            }
            let score = val * 1_000 / (dist(from, pt) / U + 64);
            if best.is_none_or(|(bs, bp)| score > bs || (score == bs && pt < bp)) {
                best = Some((score, pt));
            }
        }
        best.map(|b| b.1)
    }

    // ----- nukes & artillery --------------------------------------------------------

    /// Value (mass) a strategic missile landing at `pt` destroys, from remembered structures,
    /// enemy experimentals and visible units within `splash`.
    fn nuke_value(&self, v: &View, pt: (i64, i64), splash: i64) -> i64 {
        let r2 = sq(splash);
        let mut val: i64 = self.strat.structs.values().filter(|s| d2(s.pos, pt) <= r2).map(|s| s.value).sum();
        val += self
            .strat
            .enemy_exps
            .iter()
            .filter(|(_, (q, _, t))| v.tick < *t + 60 && d2(*q, pt) <= r2)
            .map(|(id, _)| {
                v.w.unit(*id).and_then(|u| v.w.catalog().get(&u.type_id)).map(|t| t.cost_mass / SCALE).unwrap_or(0)
            })
            .sum::<i64>();
        val
    }

    /// Best strategic missile target from launcher `from`: most remembered value within the
    /// blast, not covered by a known anti-nuke (target or flight path), no own losses.
    fn nuke_target(&self, v: &View, from: (i64, i64), range: i64, splash: i64, full: bool) -> Option<(i64, i64)> {
        let smds: Vec<((i64, i64), i64)> =
            self.strat.structs.values().filter(|s| s.smd_radius > 0).map(|s| (s.pos, s.smd_radius + 8 * U)).collect();
        let mut cands: Vec<(i64, i64)> = self.strat.structs.values().map(|s| s.pos).collect();
        cands.extend(self.strat.enemy_exps.values().filter(|(_, _, t)| v.tick < *t + 60).map(|x| x.0));
        let unscouted: Vec<(i64, i64)> = v
            .enemy_starts
            .iter()
            .map(|x| x.1)
            .filter(|s| !self.strat.structs.values().any(|q| d2(q.pos, *s) <= sq(60 * U)))
            .collect();
        cands.extend(unscouted.iter().copied());
        let own: Vec<((i64, i64), i64)> =
            v.w.units()
                .filter(|u| u.army == self.army || v.w.are_allies(self.army, u.army))
                .map(|u| (pos(u), v.w.catalog().get(&u.type_id).map(|t| t.cost_mass / SCALE).unwrap_or(0)))
                .collect();
        let mut best: Option<(i64, (i64, i64))> = None;
        for pt in cands {
            if d2(pt, from) > sq(range) {
                continue;
            }
            if smds.iter().any(|(s, r)| seg_d2(*s, from, pt) <= sq(*r)) {
                continue;
            }
            let mut val = self.nuke_value(v, pt, splash);
            if unscouted.contains(&pt) {
                val = val.max(START_VALUE);
            }
            let own_loss: i64 = own.iter().filter(|(q, _)| d2(*q, pt) <= sq(splash + 10 * U)).map(|(_, c)| *c).sum();
            if own_loss * 4 > val {
                continue;
            }
            if best.is_none_or(|(bv, bp)| val > bv || (val == bv && pt < bp)) {
                best = Some((val, pt));
            }
        }
        let bar = if full { NUKE_FULL_VALUE } else { NUKE_MIN_VALUE };
        best.filter(|(val, _)| *val >= bar).map(|b| b.1)
    }

    /// Fires loaded strategic launchers.
    pub(super) fn plan_nukes(&mut self, v: &View, out: &mut Out) {
        let cat = v.w.catalog();
        let mut fire: Vec<(UnitId, (i64, i64))> = Vec::new();
        for s in &v.silos {
            let Some(t) = cat.get(&s.type_id) else { continue };
            if !is_strat_silo(t) || s.silo_missiles == 0 || !s.orders.is_empty() || self.recent(s.id, v.tick, 50) {
                continue;
            }
            let range = t.missile_range.max(200 * U);
            let splash = t.missile_splash.max(10 * U);
            if let Some(pt) = self.nuke_target(v, pos(s), range, splash, s.silo_missiles >= SILO_FULL) {
                fire.push((s.id, pt));
            }
        }
        for (id, pt) in fire {
            if out.push(Command::LaunchMissile { unit: id, x: pt.0, y: pt.1 }) {
                self.mark(&[id], v.tick);
                self.strat.nukes_fired += 1;
            }
        }
    }

    /// Heavy artillery: shoot the most valuable visible structure / experimental in range,
    /// else the most valuable remembered spot; nothing known → back to automatic fire.
    pub(super) fn plan_arty(&mut self, v: &View, out: &mut Out) {
        let tick = v.tick;
        let cat = v.w.catalog();
        let guns: Vec<&Unit> =
            v.w.units()
                .filter(|u| u.army == self.army && u.alive && cat.get(&u.type_id).is_some_and(is_arty))
                .collect();
        for g in guns {
            if !out.room() {
                break;
            }
            if self.recent(g.id, tick, 300) {
                continue;
            }
            let gp = pos(g);
            let range = g.max_range.max(U);
            let visible = v
                .contacts
                .iter()
                .filter(|c| (c.structure || c.role == Role::Experimental) && d2(c.pos, gp) <= sq(range))
                .filter_map(|c| {
                    let val = v.w.unit(c.id).and_then(|u| cat.get(&u.type_id)).map(|t| t.cost_mass / SCALE)?;
                    Some((val, c.id))
                })
                .max_by_key(|(val, id)| (*val, std::cmp::Reverse(*id)));
            if let Some((_, id)) = visible {
                if !matches!(g.orders.front(), Some(UnitOrder::Attack(x)) if *x == id)
                    && out.push(Command::Attack { units: vec![g.id], target: id, queue: false })
                {
                    self.mark(&[g.id], tick);
                }
                continue;
            }
            let remembered = self
                .strat
                .structs
                .values()
                .filter(|s| d2(s.pos, gp) <= sq(range))
                .map(|s| (self.nuke_value(v, s.pos, 12 * U), s.pos))
                .max_by_key(|(val, q)| (*val, std::cmp::Reverse(*q)));
            match remembered {
                Some((_, q)) => {
                    if !matches!(g.orders.front(), Some(UnitOrder::AttackGround { x, y }) if (*x, *y) == q)
                        && out.push(Command::AttackGround { units: vec![g.id], x: q.0, y: q.1, queue: false })
                    {
                        self.mark(&[g.id], tick);
                    }
                }
                None => {
                    if !g.orders.is_empty() && out.push(Command::Stop { units: vec![g.id] }) {
                        self.mark(&[g.id], tick);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::skirmish::ArmySetup;
    use crate::skirmish::tests::test_catalog;

    #[test]
    fn segment_distance() {
        assert_eq!(seg_d2((5, 5), (0, 0), (10, 0)), 25);
        assert_eq!(seg_d2((-3, 4), (0, 0), (10, 0)), 25);
        assert_eq!(seg_d2((13, 4), (0, 0), (10, 0)), 25);
        assert_eq!(seg_d2((3, 4), (0, 0), (0, 0)), 25);
    }

    /// The test catalog plus a red strategic launcher (`RNUKE`, cheap fast-loading missiles),
    /// a blue anti-nuke (`BSMD`, no ammo needed), a valuable blue structure (`BVAL`) and a red
    /// experimental (`REXP`).
    fn strat_world(seed: u64) -> Skirmish {
        strat_world_with(seed, |_| {})
    }

    /// [`strat_world`] with a change to its catalog.
    fn strat_world_with(seed: u64, change: impl FnOnce(&mut crate::skirmish::Catalog)) -> Skirmish {
        let mut cat = test_catalog();
        let mut nuke = cat.types["RP"].clone();
        nuke.id = "RNUKE".into();
        nuke.role = Role::MissileSilo;
        nuke.tier = 3;
        nuke.energy_per_tick = 0;
        nuke.missile_damage = 100_000 * U;
        nuke.missile_splash = 15 * U;
        nuke.missile_range = 1_000 * U;
        nuke.missile_cost_mass = U;
        nuke.missile_cost_energy = 10 * U;
        let mut smd = cat.types["BP"].clone();
        smd.id = "BSMD".into();
        smd.role = Role::MissileDefense;
        smd.tier = 3;
        smd.energy_per_tick = 0;
        smd.intercept_radius = 40 * U;
        smd.ext.intercept_strategic = true;
        smd.ext.intercept_tactical = false;
        smd.ext.intercept_reset = 20;
        smd.ext.ammo_cap = 0;
        let mut val = cat.types["BP"].clone();
        val.id = "BVAL".into();
        val.cost_mass = 4_000 * U;
        let mut exp = cat.types["RT"].clone();
        exp.id = "REXP".into();
        exp.role = Role::Experimental;
        exp.tier = 4;
        exp.max_hp *= 60;
        for w in &mut exp.weapons {
            w.damage *= 20;
        }
        // SEB-38: a red T3 structure and a blue T3 engineer.
        let mut t3 = cat.types["RP"].clone();
        t3.id = "RT3".into();
        t3.tier = 3;
        let mut eng3 = cat.types["BENG"].clone();
        eng3.id = "BENG3".into();
        eng3.tier = 3;
        for t in [nuke, smd, val, exp, t3, eng3] {
            cat.types.insert(t.id.clone(), t);
        }
        cat.factions[0].strat_missile = "RNUKE".into();
        cat.factions[1].strat_defense = "BSMD".into();
        change(&mut cat);
        Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * U),
            (256 * U, 256 * U),
            vec![(40 * U, 40 * U), (210 * U, 210 * U)],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (50 * U, 50 * U), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (200 * U, 200 * U), team: 1 },
            ],
            seed,
        )
        .unwrap()
    }

    fn smart(ai: &ScriptedAi) -> &Smart {
        match &ai.brain {
            Brain::Smart(s) => s,
            Brain::Legacy(_) => panic!("smart AI expected"),
        }
    }

    #[test]
    fn nukes_avoid_known_anti_nukes_and_anti_nukes_answer_launchers() {
        let run = || {
            let mut w = strat_world(5);
            let silo = w.spawn_unit(0, "RNUKE", (40 * U, 70 * U)).unwrap();
            // Covered cluster (anti-nuke) and an open one, both seen by red scouts.
            let smd = w.spawn_unit(1, "BSMD", (200 * U, 120 * U)).unwrap();
            let covered: Vec<UnitId> =
                [195, 205].iter().map(|&x| w.spawn_unit(1, "BVAL", (x * U, 126 * U)).unwrap()).collect();
            let open: Vec<UnitId> =
                [115, 125].iter().map(|&x| w.spawn_unit(1, "BVAL", (x * U, 200 * U)).unwrap()).collect();
            for p in [(200, 138), (120, 182)] {
                w.spawn_unit(0, "RRAD", (p.0 * U, p.1 * U)).unwrap();
            }
            // A blue scout sees the launcher.
            w.spawn_unit(1, "BT", (48 * U, 80 * U)).unwrap();
            let red = Profile { nukes: true, ..Profile::of(Difficulty::Hard) };
            let blue = Profile { smd: true, ..Profile::of(Difficulty::Hard) };
            let mut ais = [ScriptedAi::with_profile(0, red), ScriptedAi::with_profile(1, blue)];
            let mut launches: Vec<(i64, i64)> = Vec::new();
            for _ in 0..700 {
                for (a, ai) in ais.iter_mut().enumerate() {
                    for c in ai.decide(&w) {
                        if let Command::LaunchMissile { unit, x, y } = &c
                            && *unit == silo
                        {
                            launches.push((*x, *y));
                        }
                        w.issue(a as u8, c);
                    }
                }
                w.step();
            }
            (w, ais, launches, smd, covered, open)
        };
        let (w, ais, launches, smd, covered, open) = run();
        let first = *launches.first().expect("the launcher fired");
        assert!(
            launches.iter().all(|p| d2(*p, (200 * U, 126 * U)) > sq(48 * U)),
            "never into the anti-nuke: {launches:?}"
        );
        assert!(d2(first, (120 * U, 200 * U)) <= sq(10 * U), "the open cluster first: {first:?}");
        assert!(open.iter().all(|id| w.unit(*id).is_none_or(|u| !u.alive)), "open cluster destroyed");
        assert!(covered.iter().chain([&smd]).all(|id| w.unit(*id).is_some_and(|u| u.alive)), "covered cluster stands");
        assert_eq!(smart(&ais[0]).strat.nukes_fired as usize, launches.len());
        // Blue saw the launcher: anti-nukes are urgent.
        let b = smart(&ais[1]);
        assert!(b.strat.nuke_seen > 0 && b.strat.smd_urgent, "blue answers the launcher");
        // The sim intercepts a missile aimed into the anti-nuke's cover (fresh world, no AI).
        let mut w2 = strat_world(5);
        let silo2 = w2.spawn_unit(0, "RNUKE", (40 * U, 70 * U)).unwrap();
        w2.spawn_unit(1, "BSMD", (200 * U, 120 * U)).unwrap();
        let target = w2.spawn_unit(1, "BVAL", (200 * U, 126 * U)).unwrap();
        let free = w2.spawn_unit(1, "BVAL", (120 * U, 200 * U)).unwrap();
        for _ in 0..320 {
            w2.step();
        }
        assert!(w2.unit(silo2).unwrap().silo_missiles >= 2);
        w2.issue(0, Command::LaunchMissile { unit: silo2, x: 200 * U, y: 126 * U });
        w2.issue(0, Command::LaunchMissile { unit: silo2, x: 120 * U, y: 200 * U });
        for _ in 0..400 {
            w2.step();
        }
        assert!(w2.unit(target).is_some_and(|u| u.alive), "intercepted");
        assert!(w2.unit(free).is_none_or(|u| !u.alive), "uncovered target destroyed");
        // Deterministic.
        let (w3, _, launches3, ..) = run();
        assert_eq!((w.state_hash(), &launches), (w3.state_hash(), &launches3));
    }

    #[test]
    fn experimentals_gather_an_escort_then_attack() {
        let mut w = strat_world(9);
        let exp = w.spawn_unit(0, "REXP", (70 * U, 70 * U)).unwrap();
        for i in 0..14 {
            w.spawn_unit(0, "RT", ((60 + 3 * i) * U, 64 * U)).unwrap();
        }
        let p = Profile { exps: true, exp_escort: 4, ..Profile::of(Difficulty::Hard) };
        let mut ai = ScriptedAi::with_profile(0, p);
        let mut guarded = false;
        let mut attack = false;
        for _ in 0..1_200 {
            for c in ai.decide(&w) {
                match &c {
                    Command::Guard { target, .. } if *target == exp => guarded = true,
                    Command::AttackMove { units, .. } if units.contains(&exp) => attack = true,
                    _ => {}
                }
                w.issue(0, c);
            }
            w.step();
            if attack {
                break;
            }
        }
        let s = smart(&ai);
        assert_eq!(s.tasks.get(&exp), Some(&Task::Exp));
        assert_eq!(s.strat.escort.values().filter(|x| **x == exp).count(), 4, "escort recruited");
        assert!(guarded, "escorts guard the experimental");
        assert!(attack, "the experimental attacks");
        assert_eq!(s.strat.exps_fielded, 1);
    }

    /// SEB-38: before any launcher is seen, an anti-nuke follows what was scouted — enemy T3
    /// and an enemy economy that could already have paid for a launcher and a missile — not
    /// the clock (the old 35-minute `smd_tick` gate kept it at 0 this early).
    #[test]
    fn speculative_anti_nuke_follows_the_scouted_enemy_economy() {
        let run = |eco: bool| {
            let mut w = strat_world(11);
            // Red's base: a T3 structure and (with `eco`) four extractors, in blue's sight.
            w.spawn_unit(0, "RT3", (60 * U, 50 * U)).unwrap();
            if eco {
                for i in 0..4 {
                    w.spawn_unit(0, "RM", ((40 + 6 * i) * U, 60 * U)).unwrap();
                }
            }
            for i in 0..3 {
                w.spawn_unit(1, "BT", ((48 + 6 * i) * U, 66 * U)).unwrap();
            }
            // Blue: T3 tech and a valuable cluster at home.
            w.spawn_unit(1, "BENG3", (190 * U, 190 * U)).unwrap();
            for x in [205, 212] {
                w.spawn_unit(1, "BVAL", (x * U, 196 * U)).unwrap();
            }
            let blue = Profile { smd: true, ..Profile::of(Difficulty::Hard) };
            assert!(blue.smd_tick > 300, "the old timer would not have run out yet");
            let mut ai = ScriptedAi::with_profile(1, blue);
            for _ in 0..300 {
                for c in ai.decide(&w) {
                    w.issue(1, c);
                }
                w.step();
            }
            let s = smart(&ai);
            let smds = w.units().filter(|u| u.army == 1 && u.type_id == "BSMD").count();
            (s.strat.nuke_seen, s.strat.t3_seen > 0, smds)
        };
        assert_eq!(run(true), (0, true, 1), "enemy T3 and an economy that pays a launcher: an anti-nuke");
        assert_eq!(run(false), (0, true, 0), "nothing scouted that could pay for a launcher: none yet");
    }

    /// Rules 60 (#53): what starts a launcher or an experimental in `hard` is the room the war
    /// leaves (lead over the enemy army seen plus the mass in store), not the mass income.
    #[test]
    fn projects_start_by_the_state_of_the_war_not_by_income() {
        use crate::skirmish_ai::needs;
        let mut w = strat_world_with(12, |cat| {
            let mut eng = cat.types["RENG"].clone();
            eng.id = "RENG3".into();
            eng.tier = 3;
            cat.types.insert("RENG3".into(), eng);
            cat.factions[0].experimental = "REXP".into();
        });
        w.spawn_unit(0, "RENG3", (56 * U, 56 * U)).unwrap();
        w.rebuild_spatial();
        let mass = |ty: &str| w.catalog().get(ty).unwrap().cost_mass / U;
        let silo = mass("RNUKE") + 1;
        // (launchers wanted, an experimental wanted) for an army worth `own` against `enemy` seen,
        // whose extractors seen make `theirs` mass a tick (milli) against `inc` * 100 of ours.
        let run = |p: Profile, inc: i64, own: i64, enemy: i64, theirs: i64, answer: bool| {
            let mut ai = ScriptedAi::with_profile(0, p);
            let Brain::Smart(s) = &mut ai.brain else { panic!("smart brain") };
            s.initialize(&w);
            let f = w.faction(0).expect("faction").clone();
            let mut v = s.view(&w, &f, p);
            v.inc_m = inc * 100;
            v.mass = 100 * U;
            v.mass_cap = 10_000 * U;
            s.needs.on = true;
            s.needs.alive = [0; needs::ARMS];
            s.needs.seen_mass = [0; needs::ARMS];
            s.needs.alive[needs::LAND] = own;
            s.needs.seen_mass[needs::LAND] = enemy;
            if theirs > 0 {
                let seen = Seen {
                    pos: (200 * U, 200 * U),
                    role: Role::Extractor,
                    tier: 1,
                    value: 36,
                    tick: v.tick,
                    smd_radius: 0,
                    shield_radius: 0,
                    mass_rate: theirs,
                };
                s.strat.structs.insert(UnitId::MAX, seen);
            }
            if answer {
                s.strat.enemy_exps.insert(UnitId::MAX, ((200 * U, 200 * U), 0, v.tick));
            }
            s.strat_plan(&mut v, &BaseThreat::default());
            (s.strat.want_nuke, s.strat.want_exp.is_some())
        };
        let hard = Profile::of(Difficulty::Hard);
        let price = silo.max(mass("REXP"));
        assert_eq!(
            run(hard, 10, 1_000 + price, 1_000, 0, false),
            (1, true),
            "a lead that pays for them, on any income"
        );
        assert_eq!(run(hard, 1_000, 1_000, 1_100, 0, false), (0, false), "no lead: none, however large the income");
        assert_eq!(run(hard, 1_000, 1_000, 1_100, 0, true), (0, true), "an enemy experimental is answered");
        let old = Profile { proj_state: false, ..hard };
        assert_eq!(run(old, 1_000, 1_000, 1_100, 0, false), (2, true), "switched off: the income decides");
        assert_eq!(run(old, 10, 1_000 + price, 1_000, 0, false), (0, false));
        // Rules 61: a lead that pays for half an experimental, against several incomes seen.
        let half = 1_000 + mass("REXP") / 2 - 99;
        assert!(silo > mass("REXP") / 2 + 1, "too little for a launcher");
        assert_eq!(
            run(hard, 10, half, 1_000, 500, false),
            (0, true),
            "twice their income: the lead lasts until it stands"
        );
        assert_eq!(run(hard, 10, half, 1_000, 1_000, false), (0, false), "the same income: it does not");
        assert_eq!(run(hard, 10, half, 1_000, 0, false), (0, false), "their income unknown: taken for ours");
        assert_eq!(run(hard, 10, 800, 1_000, 1, false), (0, false), "behind: none, whatever the incomes");
    }

    /// SEB-38: an experimental with nobody to escort it stays at the gather point instead of
    /// walking alone into the enemy base after 60 s; once escorts come it goes with them, and
    /// when its escort is gone it comes back for a new one.
    #[test]
    fn experimentals_do_not_walk_alone_into_a_base() {
        let mut w = strat_world(9);
        let exp = w.spawn_unit(0, "REXP", (70 * U, 70 * U)).unwrap();
        let p = Profile { exps: true, exp_escort: 4, ..Profile::of(Difficulty::Hard) };
        let mut ai = ScriptedAi::with_profile(0, p);
        // Attack orders for the experimental: (alone, with an escort).
        let attacks = |ai: &mut ScriptedAi, w: &mut Skirmish, ticks: u32| {
            let (mut alone, mut escorted) = (0, 0);
            for _ in 0..ticks {
                let cmds = ai.decide(w);
                let escorts = smart(ai).strat.escort.values().filter(|x| **x == exp).count();
                for c in cmds {
                    if matches!(&c, Command::AttackMove { units, .. } if units.contains(&exp)) {
                        if escorts == 0 { alone += 1 } else { escorted += 1 }
                    }
                    w.issue(0, c);
                }
                w.step();
            }
            (alone, escorted)
        };
        // The old rule left after 600 ticks with whatever had come: nothing here.
        assert_eq!(attacks(&mut ai, &mut w, 900).0, 0, "no escort: it waits");
        for i in 0..4 {
            w.spawn_unit(0, "RT", ((60 + 3 * i) * U, 64 * U)).unwrap();
        }
        let (mut alone, mut escorted) = (0, 0);
        for _ in 0..30 {
            let (a, e) = attacks(&mut ai, &mut w, 30);
            (alone, escorted) = (alone + a, escorted + e);
            if escorted > 0 {
                break;
            }
        }
        assert!(alone == 0 && escorted > 0, "with its escort it attacks: {alone} / {escorted}");
        attacks(&mut ai, &mut w, 60);
        assert!(w.result().is_none());
        assert_eq!(smart(&ai).strat.exps[&exp].mode, ExpMode::Attack);
        // The escort dies (and nothing is left at home to replace it).
        let army: Vec<UnitId> =
            w.units().filter(|u| u.army == 0 && u.alive && u.type_id == "RT").map(|u| u.id).collect();
        w.issue(0, Command::ScrapUnit { units: army });
        let (alone, _) = attacks(&mut ai, &mut w, 30);
        assert!(w.result().is_none());
        let op = smart(&ai).strat.exps[&exp];
        assert_eq!(alone, 0, "no attack order without an escort");
        assert!(
            op.mode == ExpMode::Gather || w.unit(exp).is_some_and(|u| u.orders.is_empty()),
            "escort gone: back for a new one, or waiting: {op:?}"
        );
    }

    #[test]
    fn phase81_knobs_are_off_for_every_shipped_benchmark() {
        for d in [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard19, Difficulty::Hard52] {
            assert!(!Smart::strat_on(&Profile::of(d)), "{d}");
        }
    }
}
