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
    /// Issue #47: radar contacts standing where the army's own eyes cover the whole cell, yet unseen:
    /// cloaked units (a player reads the same off a blip inside their own sight circle). Their
    /// positions this think, and the last tick one was noticed.
    pub cloaked: Vec<(i64, i64)>,
    pub cloak_tick: u64,
    /// Issue #47: last tick a sweep group stood within sight of each cell's centre without the
    /// whole cell coming into view (a strip of beach or cliff no eye covers): such a cell
    /// counts as looked at, or the group would be sent back to it for good.
    pub looked: Vec<u64>,
    /// Issue #47: progress toward each place a sweep group heads for: `(place, domains of the
    /// units heading there, closest distance yet, tick it was last bettered)`.
    pub progress: Vec<((i64, i64), u8, i64, u64)>,
    /// Issue #47: places a group of these domains got no closer to for the time its slowest
    /// unit needs to cross the map (a naval factory on another lake, a beach no unit gets
    /// within range of): `(place, domains, until)`. Other domains still go.
    pub stuck: Vec<((i64, i64), u8, u64)>,
    /// Issue #47: own land units being reclaimed to make room under the unit cap for the
    /// amphibious units only they can be swapped for.
    pub retire: Vec<UnitId>,
}

/// The domains of a land army (the target choice of [`Smart::choose_target`]).
pub(super) const LAND_ONLY: u8 = 1;

/// Issue #47: one bit per movement domain, for the domains a sweep group has.
fn domain_bit(d: NavDomain) -> u8 {
    match d {
        NavDomain::Land => 1,
        NavDomain::Amphibious => 2,
        NavDomain::Naval => 4,
        NavDomain::Air => 8,
    }
}

/// Half the diagonal of a square cell of edge `cell` (rounded up): a point in the cell is at
/// most this far from its centre.
fn half_diag(cell: i64) -> i64 {
    isqrt((cell as i128) * (cell as i128) / 2) + 1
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
            self.hunt.looked = vec![0; n];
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
        // Vision first: a cell is "in sight" for the cloak test only when eyes cover it.
        for u in w.units().filter(|u| u.alive && w.are_allies(self.army, u.army) && u.carried_by.is_none()) {
            mark(pos(u), u.vision_radius, false, &mut self.hunt.swept);
        }
        self.hunt.cloaked.clear();
        for u in
            w.units().filter(|u| u.alive && u.cloaked && u.domain != NavDomain::Air && w.are_enemies(self.army, u.army))
        {
            let p = pos(u);
            if self.hunt.swept[tm.index(p)] == tick
                && w.intel_visibility(self.army, u) == crate::skirmish::IntelVisibility::RadarBlip
            {
                self.hunt.cloaked.push(p);
            }
        }
        if !self.hunt.cloaked.is_empty() {
            self.hunt.cloak_tick = tick;
        }
        for u in w.units().filter(|u| u.alive && w.are_allies(self.army, u.army) && u.carried_by.is_none()) {
            if u.radar_radius > u.vision_radius {
                mark(pos(u), u.radar_radius, true, &mut self.hunt.swept);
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
        for &b in self.hunt.blips.iter().chain(&self.hunt.cloaked) {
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
    /// amphibious and hover units by either, ships by the water around the army's naval
    /// home, aircraft anywhere): an island extractor is in reach of artillery on the shore.
    fn reaches(&self, u: &Unit, p: (i64, i64)) -> bool {
        let range = u.weapons.iter().map(|w| isqrt(w.range_sq)).max().unwrap_or(0);
        let slack = range.max(self.tm().cell / 2);
        let reach = |r: &Option<Reach>| r.as_ref().is_none_or(|r| r.near_world(p, slack));
        match u.domain {
            NavDomain::Air => true,
            NavDomain::Amphibious => reach(&self.amph) || reach(&self.land),
            NavDomain::Land => reach(&self.land),
            NavDomain::Naval => self.water.as_ref().is_some_and(|r| r.near_world(p, slack)),
        }
    }

    /// Issue #47: whether a unit of domain `d` got stuck short of `p` lately.
    pub(super) fn stuck_for(&self, p: (i64, i64), d: NavDomain, tick: u64) -> bool {
        let cell = self.tm().cell;
        self.hunt
            .stuck
            .iter()
            .any(|(q, doms, until)| tick < *until && doms & domain_bit(d) != 0 && d2(*q, p) <= sq(cell))
    }

    /// Issue #47: whether the `domains` (bits of [`domain_bit`]) of a sweep group can bring
    /// their eyes onto the cell centred at `c` (land units by land within half a cell, as
    /// before; others within their reach plus `sight`).
    fn sweepable(&self, domains: u8, c: (i64, i64), sight: i64) -> bool {
        let half = self.tm().cell / 2;
        let near = |r: &Option<Reach>, slack: i64| r.as_ref().is_some_and(|r| r.near_world(c, slack));
        (domains & domain_bit(NavDomain::Air) != 0)
            || (domains & domain_bit(NavDomain::Land) != 0 && self.land.as_ref().is_none_or(|r| r.near_world(c, half)))
            || (domains & domain_bit(NavDomain::Amphibious) != 0
                && (near(&self.amph, half.max(sight)) || near(&self.land, half.max(sight))))
            || (domains & domain_bit(NavDomain::Naval) != 0 && near(&self.water, half.max(sight)))
    }

    /// Issue #47: a cloaked enemy was noticed within the threat map's structure memory.
    pub(super) fn cloak_known(&self, v: &View) -> bool {
        self.hunt.cloak_tick > 0 && v.tick < self.hunt.cloak_tick + ai_threat::STATIC_HALF_LIFE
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
    pub(super) fn sweep_places(&self, v: &View, from: (i64, i64), domains: u8, sight: i64) -> Vec<((i64, i64), i64)> {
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

        let mut out: Vec<((i64, i64), i64)> = Vec::new();
        for (i, &swept) in self.hunt.swept.iter().enumerate() {
            if swept == tick {
                continue;
            }
            let seen = swept.max(self.hunt.looked.get(i).copied().unwrap_or(0));
            let c = tm.center(i);
            if !w.in_playable(c.0, c.1) || !self.sweepable(domains, c, sight) {
                continue;
            }
            let stale = (tick - seen) as i64 + i64::from(seen == 0);
            let score = stale.saturating_mul(weight[i]).saturating_mul(1_000) / (dist(from, c) / U + 64);
            out.push((clamp_map(w, c), score));
        }
        out.sort_by_key(|(p, s)| (std::cmp::Reverse(*s), *p));
        out
    }

    /// Issue #47: the eyes for cloaked enemies. A cloaked contact no own omni covers gets the
    /// nearest own mobile unit carrying omni (one per contact); the commander only goes while
    /// everything remembered of the enemy is weaker than it.
    pub(super) fn plan_omni(&mut self, v: &View, out: &mut Out) {
        if self.hunt.cloaked.is_empty() {
            return;
        }
        let w = v.w;
        let tick = v.tick;
        let tm = self.tm();
        let enemy: i64 = tm.mobile.iter().zip(&tm.defense).map(|(m, d)| (*m as i64) + (*d as i64)).sum();
        let enemy = enemy.max(self.hunt.peak);
        let own: Vec<&Unit> = w
            .units()
            .filter(|u| u.alive && u.army == self.army && u.omni_radius > 0 && u.carried_by.is_none())
            .collect();
        let covered = |p: (i64, i64)| own.iter().any(|u| d2(pos(u), p) <= sq(u.omni_radius));
        let mut taken: Vec<UnitId> = Vec::new();
        let targets: Vec<(i64, i64)> = self.hunt.cloaked.iter().copied().filter(|p| !covered(*p)).collect();
        for t in targets {
            let Some(c) = own
                .iter()
                .filter(|u| {
                    u.speed > 0
                        && !taken.contains(&u.id)
                        && (u.role != Role::Commander || (ai_threat::unit_power(u).surface as i64) > enemy)
                        && self.reaches(u, t)
                })
                .min_by_key(|u| (d2(pos(u), t), u.id))
                .copied()
            else {
                continue;
            };
            taken.push(c.id);
            // Close enough while the contact stays well inside the omni circle.
            if self.needs(c, t, c.omni_radius / 2, tick, v.p.reorder) {
                self.push_group(out, vec![c.id], t, 1, tick);
            }
        }
    }

    /// Issue #47: room at the unit cap. When only amphibious units can reach what is left of
    /// the enemy ([`Smart::water_locked`]) and the army is at its cap, the sim refuses every
    /// new unit. A player would scrap some line units (FA's Ctrl-K; this sim has no
    /// self-destruct, so own engineers reclaim them, which also returns their mass): one of
    /// the cheapest land units per land factory able to build an amphibious unit, while the
    /// army's amphibious power is short of a detachment's need.
    pub(super) fn plan_room(&mut self, v: &View, out: &mut Out) {
        let w = v.w;
        self.hunt.retire.retain(|id| w.unit(*id).is_some_and(|u| u.alive));
        if !sweeping(w) || !w.at_unit_cap(self.army) || !self.water_locked(v) {
            self.hunt.retire.clear();
            return;
        }
        let cat = w.catalog();
        let Some(fi) = cat.factions.iter().position(|x| x.key == v.f.key) else { return };
        let amph: Vec<&UnitType> = cat
            .faction_roster(fi)
            .into_iter()
            .filter(|t| {
                t.domain == NavDomain::Amphibious && t.role == Role::Mobile && t.weapons.iter().any(|w| w.anti_surface)
            })
            .collect();
        let slots = v
            .factories
            .iter()
            .filter(|f| {
                f.role == Role::Factory
                    && !upgrading(f)
                    && amph.iter().any(|t| t.tier <= f.tier && cat.builder_can_produce(&f.type_id, &t.id))
            })
            .count();
        let amph_power: i64 = v
            .combat
            .iter()
            .filter(|u| u.domain == NavDomain::Amphibious && u.role != Role::Commander)
            .map(|u| ai_threat::unit_power(u).surface as i64)
            .sum();
        if slots == 0 || amph_power >= self.detachment_need(v) {
            return;
        }
        let tick = v.tick;
        let mut victims: Vec<&Unit> = v
            .combat
            .iter()
            .copied()
            .filter(|u| {
                u.domain == NavDomain::Land
                    && u.role == Role::Mobile
                    && u.carried_by.is_none()
                    && !self.hunt.retire.contains(&u.id)
                    && matches!(self.tasks.get(&u.id), Some(Task::Army | Task::Guard))
            })
            .collect();
        victims.sort_by_key(|u| (cat.get(&u.type_id).map_or(i64::MAX, |t| t.cost_mass), u.id));
        let mut free: Vec<&Unit> =
            v.engineers.iter().copied().filter(|e| is_idle(e) && !self.recent(e.id, tick, v.p.reorder)).collect();
        for u in victims.into_iter().take(slots.saturating_sub(self.hunt.retire.len())) {
            let p = pos(u);
            let Some(ei) = (0..free.len()).min_by_key(|i| (d2(pos(free[*i]), p), free[*i].id)) else { break };
            let e = free.swap_remove(ei);
            if out.push(Command::Stop { units: vec![u.id] })
                && out.push(Command::Reclaim { units: vec![e.id], x: p.0, y: p.1, queue: false })
            {
                self.mark(&[u.id, e.id], tick);
                self.hunt.retire.push(u.id);
            }
        }
    }

    /// The hunt with detachments ([`Self::detachments`] of them): the best known targets
    /// first, then the cells known least about.
    pub(super) fn plan_sweep(&mut self, v: &View, army: &[&Unit], home: (i64, i64), lead: bool, out: &mut Out) {
        let tick = v.tick;
        let p = v.p;
        let c = centroid(army).unwrap_or(home);
        let mut places: Vec<(i64, i64)> = self
            .known_places(v, c)
            .into_iter()
            .map(|x| x.0)
            .filter(|pt| army.iter().any(|u| self.reaches(u, *pt) && !self.stuck_for(*pt, u.domain, tick)))
            .collect();
        places.dedup();
        let powers: Vec<i64> = army.iter().map(|u| (ai_threat::unit_power(u).surface as i64).max(1)).collect();
        let total: i64 = powers.iter().sum();
        let k = self.detachments(v, total).min(army.len());
        if places.len() < k {
            let domains = army.iter().fold(0u8, |b, u| b | domain_bit(u.domain));
            // Ships and amphibious units look from the water: their eyes reach the shore.
            let sight = army.iter().filter(|u| u.domain != NavDomain::Land).map(|u| u.vision_radius).min().unwrap_or(0);
            places.extend(self.sweep_places(v, c, domains, sight).into_iter().map(|x| x.0).take(k - places.len()));
        }
        let Some(&first) = places.first() else {
            // Every reachable cell is in sight right now: nothing left to look for.
            let ids: Vec<UnitId> =
                army.iter().filter(|u| self.needs(u, home, 30 * U, tick, p.reorder)).map(|u| u.id).collect();
            self.push_group(out, ids, home, 0, tick);
            return;
        };
        if lead {
            self.target = Some(first);
        }
        let need = self.detachment_need(v);
        let k = k.min(places.len());
        let targets = &places[..k];
        // Units already on their way to one of the places keep it; the rest fill the places
        // still short of the power they need, nearest first.
        let mut got = vec![0i64; k];
        let mut members: Vec<Vec<usize>> = vec![Vec::new(); k];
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
                Some(j) => {
                    got[j] += powers[ui];
                    members[j].push(ui);
                }
                None => free.push(ui),
            }
        }
        // Places the group's land units cannot get within weapon range of: the amphibious,
        // naval and air units go there first, since nobody else can.
        let land_range = army
            .iter()
            .filter(|u| u.domain == NavDomain::Land)
            .map(|u| u.weapons.iter().map(|w| isqrt(w.range_sq)).max().unwrap_or(0))
            .max();
        let cell = self.tm().cell;
        let wet: Vec<bool> = targets
            .iter()
            .map(|t| land_range.is_some_and(|r| !self.land.as_ref().is_none_or(|l| l.near_world(*t, r.max(cell / 2)))))
            .collect();
        let mut orders: BTreeMap<usize, Vec<UnitId>> = BTreeMap::new();
        for ui in free {
            let u = army[ui];
            if self.recent(u.id, tick, p.reorder) {
                continue;
            }
            let mut can: Vec<usize> = (0..k)
                .filter(|j| self.reaches(u, targets[*j]) && !self.stuck_for(targets[*j], u.domain, tick))
                .collect();
            if u.domain != NavDomain::Land && can.iter().any(|j| wet[*j] && got[*j] < need) {
                can.retain(|j| wet[*j]);
            }
            let short = can.iter().any(|j| got[*j] < need);
            let Some(j) =
                can.iter().copied().filter(|j| !short || got[*j] < need).min_by_key(|j| (d2(pos(u), targets[*j]), *j))
            else {
                continue;
            };
            got[j] += powers[ui];
            members[j].push(ui);
            orders.entry(j).or_default().push(u.id);
        }
        // No closer to a place for the time the slowest unit heading there needs to cross the
        // map: the place is stuck for those units' domains.
        let (mw, mh) = v.w.size();
        let span = mw.max(mh);
        let mut progress: Vec<((i64, i64), u8, i64, u64)> = Vec::new();
        for j in 0..k {
            if members[j].is_empty() {
                continue;
            }
            let t = targets[j];
            let doms = members[j].iter().fold(0u8, |b, ui| b | domain_bit(army[*ui].domain));
            let d = members[j].iter().map(|ui| dist(pos(army[*ui]), t)).min().unwrap_or(0);
            let slowest = members[j].iter().map(|ui| army[*ui].speed).min().unwrap_or(0).max(1);
            let window = (span / slowest) as u64;
            match self.hunt.progress.iter().find(|e| e.0 == t && e.1 == doms) {
                Some(&(_, _, best, since)) if d + cell / 2 >= best => {
                    if tick > since + window {
                        self.hunt.stuck.push((t, doms, tick + window));
                    } else {
                        progress.push((t, doms, best, since));
                    }
                }
                _ => progress.push((t, doms, d, tick)),
            }
        }
        // Entries of the other sweep group (land army or navy) stay.
        let mine = army.iter().fold(0u8, |b, u| b | domain_bit(u.domain));
        self.hunt.progress.retain(|e| e.1 & mine == 0);
        self.hunt.progress.extend(progress);
        self.hunt.stuck.retain(|e| tick < e.2);
        // A place a member of its group has come within sight of counts as looked at.
        let tm = self.tm();
        let looked: Vec<usize> = (0..k)
            .filter(|j| {
                members[*j].iter().any(|ui| d2(pos(army[*ui]), targets[*j]) <= sq(army[*ui].vision_radius + cell))
            })
            .map(|j| tm.index(targets[j]))
            .collect();
        for i in looked {
            if let Some(t) = self.hunt.looked.get_mut(i) {
                *t = tick;
            }
        }
        // The hunt leaves the factories waiting for work their orders (a think has a command
        // budget; a hundred detachments took all of it, so nothing was built any more).
        let waiting = if v.w.at_unit_cap(self.army) {
            0
        } else {
            v.factories.iter().filter(|f| is_idle(f) && f.production.is_empty() && !upgrading(f)).count()
        };
        for (j, ids) in orders {
            if out.cmds.len() + waiting >= out.budget {
                break;
            }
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
        duel_with(test_catalog(), mass)
    }

    fn duel_with(cat: crate::skirmish::Catalog, mass: Vec<(i64, i64)>) -> Skirmish {
        let w = Skirmish::new(
            cat,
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
        let places = s.sweep_places(&v, v.start, domain_bit(NavDomain::Land), 0);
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

    /// Issue #47: the enemy's last unit is a cloaked scout faster than every tank, running to
    /// the corner farthest from the hunters whenever they come near. Radar shows it as a
    /// blip; only omni (here the commander's) lets a weapon pick it. It dies within the time
    /// the commander needs to cross the map four times.
    #[test]
    fn a_fleeing_cloaked_scout_is_caught_within_a_map_bound() {
        let mut cat = test_catalog();
        let tank = cat.types["RT"].speed_per_tick;
        let mut scout = cat.types["BT"].clone();
        scout.id = "BSC".into();
        scout.weapons.clear();
        scout.speed_per_tick = tank * 3 / 2;
        scout.motion = crate::skirmish::MotionSpec::default_for(NavDomain::Land, scout.speed_per_tick, false);
        scout.ext.intel.cloak = true;
        cat.types.insert("BSC".into(), scout);
        cat.types.get_mut("RC").unwrap().ext.intel.omni_radius = 26 * U;
        cat.types.get_mut("RRAD").unwrap().radar_radius = 400 * U;
        let mut w = duel_with(cat, vec![]);
        let ids: Vec<UnitId> = w.units().filter(|u| u.army == 1).map(|u| u.id).collect();
        for id in ids {
            w.kill_unit_for_test(id);
        }
        w.remove_initial_commander(1);
        let scout = w.spawn_unit(1, "BSC", (200 * U, 200 * U)).unwrap();
        w.spawn_unit(0, "RRAD", (40 * U, 40 * U)).unwrap();
        for i in 0..12 {
            w.spawn_unit(0, "RT", ((40 + (i % 4) * 6) * U, (60 + (i / 4) * 6) * U)).unwrap();
        }
        w.rebuild_spatial();
        let (mw, mh) = w.size();
        let acu = w.catalog().get("RC").unwrap().speed_per_tick.max(1);
        let bound = 4 * (mw + mh) / acu;
        let corners = [(8 * U, 8 * U), (mw - 8 * U, 8 * U), (8 * U, mh - 8 * U), (mw - 8 * U, mh - 8 * U)];
        let mut ai = smart(&w);
        while w.result().is_none() && w.tick() < bound as u64 {
            ai.think(&mut w);
            if w.tick().is_multiple_of(10)
                && let Some(s) = w.unit(scout)
            {
                // Away from the nearest hunter, to the corner it is farthest from.
                let sp = pos(s);
                let near = w.units().filter(|u| u.army == 0 && u.speed > 0).map(pos).min_by_key(|p| (d2(*p, sp), *p));
                if let Some(h) = near
                    && d2(h, sp) <= sq(60 * U)
                {
                    let c = corners.iter().copied().max_by_key(|c| (d2(*c, h), *c)).unwrap();
                    w.issue(1, Command::Move { units: vec![scout], x: c.0, y: c.1, queue: false });
                }
            }
            w.step();
        }
        assert!(
            matches!(w.result(), Some(GameResult::Victory(0))),
            "the cloaked scout still runs after {} ticks (bound {bound})",
            w.tick()
        );
        eprintln!("cloaked scout caught at tick {} (bound {bound})", w.tick());
    }

    /// Issue #47: the enemy's last structure stands on an island no land unit gets within
    /// range of, and the hard AI's army fills its unit cap with land units. Its engineers
    /// reclaim line units to make room, a factory builds an amphibious unit, and that unit
    /// crosses the water and destroys the structure — within the time the amphibious unit
    /// needs to cross the map four times, plus its own build time.
    #[test]
    fn at_the_unit_cap_an_amphibious_unit_still_crosses_to_an_island() {
        use crate::roster::{BuildGroup, BuildKind, BuildOption};
        let mut cat = test_catalog();
        let mut amph = cat.types["RT"].clone();
        amph.id = "RAMPH".into();
        amph.domain = NavDomain::Amphibious;
        amph.motion = crate::skirmish::MotionSpec::default_for(NavDomain::Amphibious, amph.speed_per_tick, false);
        cat.types.insert("RAMPH".into(), amph);
        cat.factions[0].category = "RED".into();
        let mut roster = (*cat.roster).clone();
        roster.playable = vec![std::collections::BTreeSet::from(["RAMPH".to_string()]), Default::default()];
        for fac in ["RF", "RF2"] {
            roster.options.insert(
                fac.into(),
                vec![BuildOption { id: "RAMPH".into(), tier: 1, kind: BuildKind::Produce, group: BuildGroup::Land }],
            );
        }
        cat.roster = std::sync::Arc::new(roster);
        // A 256 m map; the island (radius 15 m) round army 1's start lies inside 60 m of water.
        let island = (200 * U, 200 * U);
        let cell = 4 * SCALE;
        let mut land = crate::pathfinding::PathGrid::new(64, 64, cell);
        let mut naval = crate::pathfinding::PathGrid::new(64, 64, cell);
        for cz in 0..64u32 {
            for cx in 0..64u32 {
                let c = (cx as i64 * cell + cell / 2, cz as i64 * cell + cell / 2);
                let wet = d2(c, island) > sq(15 * U) && d2(c, island) <= sq(75 * U);
                land.set_blocked(cx, cz, wet);
                naval.set_blocked(cx, cz, !wet);
            }
        }
        let amph_grid = crate::pathfinding::PathGrid::new(64, 64, cell);
        let mut w = Skirmish::new(
            cat,
            land,
            (256 * SCALE, 256 * SCALE),
            vec![island],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: island, team: 1 },
            ],
            7,
        )
        .unwrap()
        .with_options(GameOptions { victory: VictoryCondition::Annihilation, ..GameOptions::default() });
        w.set_domain_grids(naval, amph_grid, vec![]);
        let ids: Vec<UnitId> = w.units().filter(|u| u.army == 1).map(|u| u.id).collect();
        for id in ids {
            w.kill_unit_for_test(id);
        }
        w.remove_initial_commander(1);
        w.spawn_unit(1, "BM", island).unwrap();
        w.spawn_unit(0, "RF", (40 * U, 70 * U)).unwrap();
        for i in 0..2 {
            w.spawn_unit(0, "RENG", ((60 + i * 4) * U, 40 * U)).unwrap();
        }
        // Enough line units for the hard profile's smallest push.
        for i in 0..40 {
            w.spawn_unit(0, "RT", ((30 + (i % 8) * 6) * U, (90 + (i / 8) * 6) * U)).unwrap();
        }
        w.rebuild_spatial();
        let cap = w.army_unit_count(0);
        w.set_army_unit_cap(0, cap);
        assert!(w.at_unit_cap(0));
        let t = w.catalog().get("RAMPH").unwrap();
        let (speed, build) = (t.speed_per_tick.max(1), t.build_work / w.catalog().get("RF").unwrap().build_rate.max(1));
        let (mw, mh) = w.size();
        let bound = 4 * (mw + mh) / speed + build;
        let mut ai = smart(&w);
        while w.result().is_none() && w.tick() < bound as u64 {
            ai.think(&mut w);
            w.step();
        }
        assert!(
            w.units().any(|u| u.army == 0 && u.type_id == "RAMPH"),
            "no amphibious unit after {} ticks (bound {bound}, {} units, cap {cap})",
            w.tick(),
            w.army_unit_count(0)
        );
        assert!(
            matches!(w.result(), Some(GameResult::Victory(0))),
            "the island structure stands after {} ticks (bound {bound})",
            w.tick()
        );
        eprintln!("island structure destroyed at tick {} (bound {bound})", w.tick());
    }
}
