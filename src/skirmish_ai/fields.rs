//! Phase 126: AI for control-field factions (The Lattice, `Mechanics.ControlField`).
//!
//! Everything here runs only for an army whose faction has a control-field rule, so FA and
//! Bloom games (and their golden hashes) never reach it. Hooks in the main brain:
//!
//! * placement — field-bound structures (`FactionLayers.FieldBuild`) prefer sites inside the
//!   army's live field ([`Smart::field_gated`] in `find_site`), and [`Smart::with_field_nodes`]
//!   puts a static node (the faction's `RootNode` slot, the Node Pylon) in front of any such
//!   site the field does not cover, so it is powered by the time construction starts;
//! * economy — [`Smart::field_eco_job`]: a node over the rally point, Lattice Wells once the
//!   energy surplus pays for them, a home and a forward Phase Gate;
//! * production — [`Smart::field_production`]: land factories build mobile nodes (Walker Node,
//!   Hub Crawler, Nexus Walker by factory tier) so every drone wave has a field to fight in;
//! * movement — [`Smart::plan_fields`], after every other planner: mobile nodes trail the drone
//!   army (the field moves with the front, nodes stay behind the drones), drone orders are
//!   leashed to points inside the army's fields, unpowered drones are walked back in, and
//!   units waiting at the home gate are sent through the Phase Gates towards the push.
//!
//! The AI reads only its own units and the shared sim helpers (`in_own_field`,
//! `field_site_ok`); it never keys anything on the enemy's faction.

use super::*;
use crate::skirmish::fields::field_radius_of;

/// Per-army AI state for a control-field faction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct FieldAi {
    /// Tick of the last Phase Gate job (one gate job at a time).
    gate_job: Option<u64>,
}

/// Ticks between two Phase Gate jobs.
const GATE_JOB_GAP: u64 = 900;

/// A field source the leash may anchor drones to.
#[derive(Debug, Clone, Copy)]
struct Src {
    pos: (i64, i64),
    r: i64,
}

/// Mobile nodes stand this share of their radius ahead of the drone centroid, towards the
/// nearest enemy around the front (percent; negative = behind).
const NODE_LEAD_PCT: i64 = 50;
/// Energy income (per unit of mass income) above which no more power generators are built
/// and Lattice Wells start converting.
const E_PER_M: i64 = 25;
/// Land factories keep one mobile node per this many drones (at least one).
const DRONES_PER_NODE: i64 = 10;
/// Enemy contacts this close (m) to the drone centroid steer the nodes.
const FRONT_FOE: i64 = 60;
/// Drones are leashed to this share of a source's radius beyond it (percent).
const LEASH_PCT: i64 = 80;
/// A destination closer than this share of a source radius counts as inside (percent).
const INSIDE_PCT: i64 = 85;
/// Minimum distance (m) a gate jump must save to be worth its energy.
const GATE_SAVE: i64 = 50;

fn field_spec<'a>(w: &'a Skirmish, u: &Unit) -> Option<&'a crate::skirmish::fields::FieldUnitSpec> {
    w.catalog().get(&u.type_id).map(|t| &t.ext.layer.field)
}

/// Drone: a mobile unit that only acts inside an own field.
fn is_drone(w: &Skirmish, u: &Unit) -> bool {
    !u.role.is_structure() && field_spec(w, u).is_some_and(|s| s.needs_field)
}

/// Mobile node of the army (not the commander, engineers or the experimental): its field
/// radius, else 0.
fn mobile_node_r(w: &Skirmish, u: &Unit) -> i64 {
    if u.role.is_structure() || matches!(u.role, Role::Commander | Role::Engineer | Role::Experimental) {
        return 0;
    }
    w.catalog().get(&u.type_id).map(|t| field_radius_of(t, u)).unwrap_or(0)
}

/// Faction slot from the definition (`T2Node`, `MobileNode`, ...), resolved in the catalog.
/// Picks one roster slot of a faction definition.
type SlotPick = fn(&crate::faction::RosterSlots) -> &String;

fn slot(w: &Skirmish, f: &Faction, pick: SlotPick) -> Option<String> {
    let id = pick(&f.def.as_ref()?.roster);
    resolve_type(w, id).map(str::to_string)
}

/// Unit `a` moved `len` towards `b`, then shifted sideways (perpendicular to `a → b`) by `side`.
fn offset_side(a: (i64, i64), b: (i64, i64), side: i64) -> (i64, i64) {
    if side == 0 {
        return a;
    }
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = dist(a, b).max(1);
    (a.0 - dy * side / len, a.1 + dx * side / len)
}

impl Smart {
    /// Whether this army plays a control-field faction.
    pub(super) fn field_faction(&self, w: &Skirmish) -> bool {
        w.field_rule(self.army).is_some()
    }

    /// Whether `type_id` must be placed inside the army's live control field.
    pub(super) fn field_gated(&self, w: &Skirmish, type_id: &str) -> bool {
        self.field_faction(w) && w.catalog().get(type_id).is_some_and(|t| t.ext.layer.field.field_build)
    }

    /// Own field sources (alive, not stunned, not carried), ascending id. Engineers' small
    /// node-lite fields are left out: drones must not chase a wandering builder.
    fn field_sources(&self, w: &Skirmish) -> Vec<Src> {
        let me = self.army;
        w.units()
            .filter(|u| u.alive && u.army == me && u.carried_by.is_none() && u.stunned == 0 && u.role != Role::Engineer)
            .filter_map(|u| {
                let r = w.catalog().get(&u.type_id).map(|t| field_radius_of(t, u)).unwrap_or(0);
                (r > 0).then_some(Src { pos: pos(u), r })
            })
            .collect()
    }

    /// Static node fields only (structures): what powers factories and the rally point.
    fn static_covers(&self, w: &Skirmish, p: (i64, i64), margin: i64) -> bool {
        let me = self.army;
        w.units().any(|u| {
            u.alive
                && u.army == me
                && u.role.is_structure()
                && w.catalog().get(&u.type_id).is_some_and(|t| {
                    let r = field_radius_of(t, u) - margin;
                    r > 0 && d2(pos(u), p) <= sq(r)
                })
        })
    }

    /// Site anchor for a static node that powers the base: between the land factories (or the
    /// start) and the rally point.
    pub(super) fn field_home_anchor(&self, v: &View) -> (i64, i64) {
        let facs: Vec<&Unit> = v.factories.iter().copied().filter(|f| f.role != Role::NavalFactory).collect();
        let c = centroid(&facs).unwrap_or(v.start);
        toward(c, v.gather, 6 * U)
    }

    /// Phase 126 counterpart of `with_root_nodes`: a static node (Node Pylon) in front of every
    /// field-bound item the army's field does not (and will not) cover, placed between the site
    /// and home so its field reaches the site.
    pub(super) fn with_field_nodes(
        &self,
        v: &mut View,
        builder: UnitId,
        items: Vec<(String, (i64, i64))>,
    ) -> Vec<(String, (i64, i64))> {
        let w = v.w;
        if !self.field_faction(w) {
            return items;
        }
        let Some(node) = resolve_type(w, &v.f.root_node).map(str::to_string) else { return items };
        let r = w.catalog().get(&node).map(|t| t.ext.layer.field.field_radius).unwrap_or(0);
        if r <= 0 {
            return items;
        }
        let mut planted: Vec<(i64, i64)> = Vec::new();
        let mut out = Vec::with_capacity(items.len() + 1);
        for (ty, site) in items {
            if self.field_gated(w, &ty) {
                let half = box_half_of(w, &ty);
                let reach = r + half.0.max(half.1) - 2 * U;
                let by_plan = planted.iter().any(|p| d2(*p, site) <= sq(reach));
                if !by_plan && !w.field_site_ok(self.army, Some(builder), &ty, site.0, site.1, true) {
                    let toward_home = toward(site, v.start, (r / 2).max(4 * U));
                    if let Some(n) = self.find_site_in(v, &node, toward_home, 3, false) {
                        v.reserved.push(crate::skirmish::RectBox::from_center(n.0, n.1, box_half_of(w, &node)));
                        planted.push(n);
                        out.push((node.clone(), n));
                    }
                }
            }
            out.push((ty, site));
        }
        out
    }

    /// Energy-heavy economy guard for a field faction: no more power generators once energy
    /// income exceeds `E_PER_M` × mass income (drone spawners and T3 drones would otherwise
    /// drain any amount of power and keep every engineer on generators); past that point mass
    /// comes from extractors and Lattice Wells.
    pub(super) fn field_wants(&self, v: &mut View) {
        if self.field_faction(v.w) && v.inc_e > E_PER_M * v.inc_m.max(100) {
            v.want.pgens = 0;
        }
    }

    /// Field economy jobs for builder `b`: a static node over the rally point (drones gather
    /// there), Lattice Wells while the energy surplus pays for them, Phase Gates (home and
    /// forward). `None` when nothing is due.
    pub(super) fn field_eco_job(&mut self, v: &mut View, b: &Unit, is_acu: bool) -> Option<Work> {
        let w = v.w;
        if !self.field_faction(w) {
            return None;
        }
        let f = v.f;
        let me = self.army;
        // 1. Rally point inside a static field.
        if let Some(node) = resolve_type(w, &f.root_node).map(str::to_string)
            && !self.static_covers(w, v.gather, 6 * U)
            && v.planned[Role::NetworkNode.code() as usize] == 0
            && builder_may_build(w, f, b, &node)
            && let Some(s) = self.find_site_in(v, &node, v.gather, 4, false)
        {
            return Some(Work::Build(vec![(node, s)]));
        }
        if is_acu {
            return None;
        }
        // 1b. Push the net over the economy: a static node beside the first own extractor no
        //     static field covers (towards the enemy), up to one node per two extractors.
        let fai = f.def.as_ref().map(|d| d.field_ai).unwrap_or_default();
        if let Some(node) = resolve_type(w, &f.root_node).map(str::to_string)
            && builder_may_build(w, f, b, &node)
            && v.planned[Role::NetworkNode.code() as usize] == 0
            && v.inc_m_s() >= fai.eco_node_min_income
        {
            let r = w.catalog().get(&node).map(|t| t.ext.layer.field.field_radius).unwrap_or(0);
            let statics = w
                .units()
                .filter(|u| u.alive && u.army == me && u.role.is_structure())
                .filter(|u| w.catalog().get(&u.type_id).is_some_and(|t| field_radius_of(t, u) > 0))
                .count();
            let target = v.focus.map(|(_, p)| p).unwrap_or(v.start);
            let bare = v
                .mexes
                .iter()
                .filter(|m| !self.static_covers(w, pos(m), 2 * U))
                .min_by_key(|m| (d2(pos(m), pos(b)), m.id))
                .map(|m| pos(m));
            // Every extractor covered: extend the commander's network one node towards the
            // enemy (touching fields join), so gates and drones reach further.
            let bare = bare.or_else(|| {
                let acu_net = v.acu.map(|a| a.lay.field.net_id).filter(|n| *n != 0)?;
                let lead = w
                    .units()
                    .filter(|u| u.alive && u.army == me && u.role.is_structure() && u.lay.field.net_id == acu_net)
                    .filter(|u| w.catalog().get(&u.type_id).is_some_and(|t| field_radius_of(t, u) > 0))
                    .min_by_key(|u| (d2(pos(u), target), u.id))?;
                let p = toward(pos(lead), target, r * 17 / 10);
                (self.tm().surface_threat(p, 30 * U) <= v.p.mex_danger).then_some(toward(p, target, -(r / 3)))
            });
            if r > 0
                && (statics as i64) < 2 + v.mexes.len() as i64 * fai.eco_nodes_per_mex_pct / 100
                && let Some(m) = bare
                && self.tm().surface_threat(m, 30 * U) <= v.p.mex_danger
                && let Some(s) = self.find_site_in(v, &node, toward(m, target, r / 3), 2, false)
            {
                return Some(Work::Build(vec![(node, s)]));
            }
        }
        // 2. Phase Gates: one at home, one forward at the most advanced static node.
        if let Some(gate) = slot(w, f, |r| &r.phase_gate)
            && self.fields.gate_job.is_none_or(|t| v.tick >= t + GATE_JOB_GAP)
            && b.tier >= 2
            && builder_may_build(w, f, b, &gate)
            && v.inc_m_s() >= 20
        {
            let mut gates: Vec<(i64, i64)> = w
                .units()
                .filter(|u| u.alive && u.army == me && field_spec(w, u).is_some_and(|s| s.phase_gate))
                .map(pos)
                .collect();
            // Gates already ordered count as built (one builder per gate).
            for u in w.units().filter(|u| u.alive && u.army == me && u.role.is_builder()) {
                for o in &u.orders {
                    if let UnitOrder::Build { unit_type, x, y } = o
                        && *unit_type == gate
                    {
                        gates.push((*x, *y));
                    }
                }
            }
            let target = v.focus.map(|(_, p)| p).unwrap_or(v.start);
            // Home gate: the one nearest the start; a second gate in the home gate's current
            // network (networks split and merge as nodes move and die), at most four in all.
            let home = gates.iter().copied().min_by_key(|p| (d2(*p, v.start), p.0, p.1));
            let anchor = match home {
                // Home gate at the rally point (drones gather there; open ground).
                None => Some(v.gather),
                Some(h) => {
                    let net = w.field_net_at(me, h);
                    let in_net = gates.iter().filter(|p| net != 0 && w.field_net_at(me, **p) == net).count();
                    if in_net >= 2 || gates.len() >= 4 {
                        None
                    } else {
                        // The static node closest to the enemy in that network, away from home.
                        w.units()
                            .filter(|u| {
                                u.alive
                                    && u.army == me
                                    && u.role.is_structure()
                                    && net != 0
                                    && u.lay.field.net_id == net
                                    && w.catalog().get(&u.type_id).is_some_and(|t| field_radius_of(t, u) > 0)
                                    && d2(pos(u), h) >= sq(GATE_SAVE * U)
                            })
                            .min_by_key(|u| (d2(pos(u), target), u.id))
                            .map(pos)
                    }
                }
            };
            let site = anchor.and_then(|a| self.find_site(v, &gate, a, 14));
            if let Some(s) = site {
                self.fields.gate_job = Some(v.tick);
                return Some(Work::Build(vec![(gate, s)]));
            }
        }
        // 3. Lattice Wells: mass from energy once the economy is energy-rich (T3 well with a
        //    T3 builder); the wells' drain lowers the energy income again.
        let ratio = E_PER_M;
        // Phase 196 (`power_tech`): Wells ordered or under construction already count as
        // drain. Without this, T3 engineers kept ordering Wells against the income before the
        // first ones finished. Once online, the Wells drew all stored energy every tick, so no
        // generator could be built again.
        // (`issue_builds` adds a Well ordered in this think to `planned_well_e`.)
        let pending = if v.p.power_tech { v.planned_well_e } else { 0 };
        let wells: [(SlotPick, u8); 2] = [(|r| &r.t3_lattice_well, 3), (|r| &r.lattice_well, 2)];
        for (pick, tier) in wells {
            let Some(ty) = slot(w, f, pick) else { continue };
            let Some(t) = w.catalog().get(&ty) else { continue };
            let Some((e_need, _)) = t.ext.layer.field.lattice_well else { continue };
            if b.tier < tier || !builder_may_build(w, f, b, &ty) {
                continue;
            }
            if v.inc_e - pending - e_need < ratio * v.inc_m.max(100) * 8 / 10 {
                continue;
            }
            let a = self.pgen_anchor(v);
            if let Some(s) = self.find_site(v, &ty, a, 10) {
                if !v.p.power_tech {
                    v.inc_e -= e_need;
                }
                return Some(Work::Build(vec![(ty, s)]));
            }
        }
        None
    }

    /// Land factory production for a field faction: a mobile node whenever the drone army
    /// outgrows its nodes (one node per eight drones, at least one, the best tier the factory
    /// builds); otherwise the planner's `choice`.
    pub(super) fn field_production(&self, v: &View, fac: &Unit, choice: Option<String>) -> Option<String> {
        let w = v.w;
        if !self.field_faction(w) || fac.role != Role::Factory {
            return choice;
        }
        // Only drone picks give way to a node (opening scouts and engineers stay).
        if !choice.as_deref().and_then(|c| w.catalog().get(c)).is_some_and(|t| t.ext.layer.field.needs_field) {
            return choice;
        }
        let me = self.army;
        let cat = w.catalog();
        let node_ids: Vec<String> = [
            slot(w, v.f, |r| &r.t3_mobile_node),
            slot(w, v.f, |r| &r.t2_mobile_node),
            slot(w, v.f, |r| &r.mobile_node),
        ]
        .into_iter()
        .flatten()
        .collect();
        let pick = node_ids.iter().find(|id| {
            cat.get(id.as_str()).is_some_and(|t| t.tier <= fac.tier) && cat.builder_can_produce(&fac.type_id, id)
        });
        let Some(pick) = pick else { return choice };
        let is_node = |id: &str| node_ids.iter().any(|n| n == id);
        let mut nodes = 0usize;
        let mut drones = 0usize;
        for u in w.units().filter(|u| u.alive && u.army == me && u.domain != NavDomain::Air) {
            if mobile_node_r(w, u) > 0 && u.domain != NavDomain::Naval {
                nodes += 1;
            } else if is_drone(w, u) && u.domain != NavDomain::Naval {
                drones += 1;
            }
        }
        for f in &v.factories {
            nodes += f.production.iter().filter(|id| is_node(id)).count();
            if f.build.as_ref().is_some_and(|b| is_node(&b.unit_type)) {
                nodes += 1;
            }
        }
        let want = (1 + drones / DRONES_PER_NODE.max(1) as usize).min(8);
        if nodes < want { Some(pick.clone()) } else { choice }
    }

    /// Movement pass for a field faction, run after every other planner: node escort, drone
    /// leash, unpowered recall, gate transit.
    pub(super) fn plan_fields(&mut self, v: &View, out: &mut Out) {
        let w = v.w;
        if !self.field_faction(w) {
            return;
        }
        let tick = v.tick;
        let me = self.army;

        let srcs = self.field_sources(w);
        let mut static_srcs: Vec<Src> = Vec::new();
        for u in w.units().filter(|u| u.alive && u.army == me && u.role.is_structure() && u.stunned == 0) {
            let r = w.catalog().get(&u.type_id).map(|t| field_radius_of(t, u)).unwrap_or(0);
            if r > 0 {
                static_srcs.push(Src { pos: pos(u), r });
            }
        }

        // 1. Mobile nodes (land) trail the drone army; they never join attack orders.
        let nodes: Vec<&Unit> = w
            .units()
            .filter(|u| {
                u.alive
                    && u.army == me
                    && u.carried_by.is_none()
                    && u.domain != NavDomain::Air
                    && u.domain != NavDomain::Naval
                    && mobile_node_r(w, u) > 0
                    && !matches!(self.tasks.get(&u.id), Some(Task::Exp | Task::Escort))
            })
            .collect();
        let node_ids: BTreeSet<UnitId> = nodes.iter().map(|u| u.id).collect();
        let army_drones: Vec<&Unit> = self
            .task_units(v, Task::Army)
            .into_iter()
            .filter(|u| u.domain != NavDomain::Air && u.domain != NavDomain::Naval && is_drone(w, u))
            .collect();
        let pushing = matches!(self.phase, Phase::Attack | Phase::Defend) && self.target.is_some();
        let dir_to = self.target.unwrap_or_else(|| v.focus.map(|(_, p)| p).unwrap_or(v.gather));
        let r_avg = if nodes.is_empty() {
            20 * U
        } else {
            nodes.iter().map(|u| mobile_node_r(w, u)).sum::<i64>() / nodes.len() as i64
        };
        let goal = if pushing && !army_drones.is_empty() {
            // The army's drones (base guards are a separate task); drones that ran out of the
            // field come first — the field goes to them. Drones far behind the nodes (fresh
            // from the factory) do not hold the front back.
            let hub = centroid(&nodes).unwrap_or(v.gather);
            let ahead: Vec<&Unit> =
                army_drones.iter().copied().filter(|u| dist(pos(u), dir_to) <= dist(hub, dir_to) + 2 * r_avg).collect();
            let near = if ahead.is_empty() { army_drones.clone() } else { ahead };
            let stranded: Vec<&Unit> = near.iter().copied().filter(|u| u.lay.field.unpowered).collect();
            let c = centroid(&stranded).or(centroid(&near)).unwrap_or(hub);
            // Towards the nearest enemy surface contact around the front, else the push target.
            let foe = v
                .contacts
                .iter()
                .filter(|k| !k.air && d2(k.pos, c) <= sq(FRONT_FOE * U))
                .min_by_key(|k| (d2(k.pos, c), k.id))
                .map(|k| k.pos)
                .unwrap_or(dir_to);
            toward(c, foe, r_avg * NODE_LEAD_PCT / 100)
        } else {
            v.gather
        };
        let n = nodes.len() as i64;
        let mut node_moves: Vec<(UnitId, (i64, i64))> = Vec::new();
        for (i, u) in nodes.iter().enumerate() {
            let lane = i as i64 % 3;
            let row = i as i64 / 3;
            let side = if n == 1 { 0 } else { (lane - 1) * r_avg * 6 / 10 };
            let base = toward(goal, v.start, row * r_avg / 3);
            let g = clamp_map(w, offset_side(base, dir_to, side));
            let dest = match u.orders.front() {
                Some(UnitOrder::Move { x, y }) => Some((*x, *y)),
                _ => None,
            };
            let stale = match dest {
                Some(d) => d2(d, g) > sq(8 * U),
                None => d2(pos(u), g) > sq(6 * U),
            };
            // (`plan_army` marks nodes it commanded this think; those orders were stripped.)
            if stale {
                node_moves.push((u.id, g));
            }
        }

        // 2. Leash: drone parts of this think's movement orders go to points inside a field;
        //    nodes are taken out of them.
        let leash_pct = LEASH_PCT;
        let inside = |p: (i64, i64)| srcs.iter().any(|s| d2(s.pos, p) <= sq(s.r * INSIDE_PCT / 100));
        let leash = |p: (i64, i64)| -> (i64, i64) {
            if inside(p) || srcs.is_empty() {
                return p;
            }
            srcs.iter()
                .map(|s| toward(s.pos, p, s.r * leash_pct / 100))
                .min_by_key(|q| (d2(*q, p), q.0, q.1))
                .unwrap_or(p)
        };
        let mut cmds = Vec::with_capacity(out.cmds.len() + 4);
        for c in std::mem::take(&mut out.cmds) {
            let (units, x, y, queue, mode) = match &c {
                Command::AttackMove { units, x, y, queue } => (units, *x, *y, *queue, 0u8),
                Command::Move { units, x, y, queue } => (units, *x, *y, *queue, 1),
                Command::Patrol { units, x, y, queue } => (units, *x, *y, *queue, 2),
                Command::Attack { units, .. } if units.iter().any(|id| node_ids.contains(id)) => {
                    let keep: Vec<UnitId> = units.iter().copied().filter(|id| !node_ids.contains(id)).collect();
                    if let Command::Attack { target, queue, .. } = &c
                        && !keep.is_empty()
                    {
                        cmds.push(Command::Attack { units: keep, target: *target, queue: *queue });
                    }
                    continue;
                }
                _ => {
                    cmds.push(c);
                    continue;
                }
            };
            let mut plain = Vec::new();
            let mut bound = Vec::new();
            for &id in units {
                if node_ids.contains(&id) {
                    continue;
                }
                match w.unit(id) {
                    Some(u) if is_drone(w, u) => bound.push(id),
                    _ => plain.push(id),
                }
            }
            let make = |ids: Vec<UnitId>, p: (i64, i64)| match mode {
                0 => Command::AttackMove { units: ids, x: p.0, y: p.1, queue },
                1 => Command::Move { units: ids, x: p.0, y: p.1, queue },
                _ => Command::Patrol { units: ids, x: p.0, y: p.1, queue },
            };
            if !plain.is_empty() {
                cmds.push(make(plain, (x, y)));
            }
            if !bound.is_empty() {
                cmds.push(make(bound, leash((x, y))));
            }
        }
        out.cmds = cmds;
        for (id, g) in node_moves {
            out.cmds.push(Command::Move { units: vec![id], x: g.0, y: g.1, queue: false });
            self.mark(&[id], tick);
        }

        // 3. Unpowered drones walk back into the nearest field (the sim accepts a move order
        //    into an own field at reduced speed).
        let mut recall: BTreeMap<(i64, i64), Vec<UnitId>> = BTreeMap::new();
        for u in w.units().filter(|u| u.alive && u.army == me && u.lay.field.unpowered && is_drone(w, u)) {
            if u.role.is_structure() {
                continue;
            }
            let p = pos(u);
            let Some(s) = srcs.iter().min_by_key(|s| (d2(s.pos, p) - sq(s.r), s.pos.0, s.pos.1)) else { continue };
            let back = toward(s.pos, p, s.r / 2);
            let heading_in = matches!(u.orders.front(), Some(UnitOrder::Move { x, y }) if w.in_own_field(me, (*x, *y)));
            if !heading_in && w.in_own_field(me, back) {
                recall.entry(back).or_default().push(u.id);
            }
        }
        for (p, ids) in recall {
            out.cmds.push(Command::Move { units: ids.clone(), x: p.0, y: p.1, queue: false });
            self.mark(&ids, tick);
        }

        // 4. Gate logistics: army units waiting near the home gate jump to the gate nearest the
        //    push target when that saves a long walk.
        if self.phase == Phase::Attack
            && let Some(t) = self.target
        {
            let gates: Vec<&Unit> = w
                .units()
                .filter(|u| {
                    u.alive
                        && u.army == me
                        && u.stunned == 0
                        && u.lay.field.net_id != 0
                        && field_spec(w, u).is_some_and(|s| s.phase_gate)
                })
                .collect();
            if gates.len() >= 2 {
                let home = gates.iter().min_by_key(|g| (d2(pos(g), v.start), g.id)).unwrap();
                let front = gates.iter().min_by_key(|g| (d2(pos(g), t), g.id)).unwrap();
                if home.id != front.id
                    && home.lay.field.net_id == front.lay.field.net_id
                    && home.lay.field.gate_cooldown == 0
                    && dist(pos(home), t) > dist(pos(front), t) + GATE_SAVE * U
                {
                    let mut ids: Vec<UnitId> = self
                        .task_units(v, Task::Army)
                        .iter()
                        .filter(|u| {
                            u.tier <= 3
                                && u.domain != NavDomain::Air
                                && u.domain != NavDomain::Naval
                                && d2(pos(u), pos(home)) <= sq(40 * U)
                                && !matches!(u.orders.front(), Some(UnitOrder::GateTransit { .. }))
                        })
                        .map(|u| u.id)
                        .collect();
                    ids.truncate(8);
                    if ids.len() >= 2 {
                        out.cmds.push(Command::GateTransit {
                            units: ids.clone(),
                            from_gate: home.id,
                            to_gate: front.id,
                            queue: false,
                        });
                        self.mark(&ids, tick);
                    }
                }
            }
        }
        let _ = static_srcs;
    }
}
