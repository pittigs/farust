//! Phase 124: faction sim layers — root network, biomass, mutation and spore clouds.
//!
//! The Verdant Bloom bends *where* a faction may build. Everything here is data-driven so
//! later factions (Phase 125 Rustborn, 126 Lattice) reuse the hooks:
//!
//! * **Root network** (faction rule `Mechanics.Construction = { Kind = 'RootNetwork' }`): units
//!   with `FactionLayers.RootReach` are root sources. A static source's reach grows at the
//!   rule's speed after it is finished; mobile sources (`RootMobile`: the ACU, engineers, the
//!   Wandering Grove) carry their full reach. The **root grid** (army bitmask per cell) is the
//!   union of the discs of static sources and the commander. A structure may be started only
//!   where that grid reaches its box — except the army's first factory and `RootSeed`
//!   structures (Root Node, Tap Root), which a mobile root source may plant anywhere it
//!   stands. Structures outside the grid are *severed* after the rule's delay: no biomass
//!   regeneration, factories produce at the rule's percentage.
//! * **Biomass** (faction rule `Mechanics.Biomass`): units with `FactionLayers.BiomassRadius`
//!   spread biomass that grows / shrinks at the rule's speeds; dead sources leave shrinking
//!   patches (`DeathBiomass`, the Grove's permanent `DeathGrove`). The **biomass grid** holds
//!   an army bitmask per cell. Units of a biomass faction on own / allied biomass regenerate
//!   (tier share of max health per second, doubled when undamaged for a while and inside a
//!   cocoon); enemy land units on it move slower (hover less).
//! * **Mutation** (unit `Mutation = { Branches, CostPct, CocoonSeconds, Charge,
//!   DamagePerCharge }`): damage dealt and taken charges the unit; at full charge
//!   `Command::Mutate` pays a share of the branch's cost and the unit cocoons (immobile,
//!   cannot fire) before it turns into the branch type.
//! * **Spore clouds** (`FactionLayers.SporeCloudRadius`, or the enhancement key
//!   `SporeCloudRadius`): own and allied units inside are radar-stealthed (applied in
//!   `step_intel`; vision and omni still see them).
//!
//! Determinism: the 1 Hz pass runs in ascending unit-id order on integer state; grids are a
//! pure function of the hashed source state (`UnitLayers::root_r` / `bio_r`, patches), so
//! they are not hashed themselves. Nothing here runs unless a unit with layer data or an
//! army of a layered faction exists (`Skirmish::layers` stays `None`), so FA-only games
//! simulate and hash exactly as before.

use super::*;

/// Ticks between two layer passes (growth, grids, regeneration, slows).
pub const LAYER_PERIOD: u64 = TICK_HZ;

/// Per-unit-type layer data from the blueprint (`FactionLayers`, `Mutation`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LayerSpec {
    /// Root reach (milli); 0 = not a root source.
    pub root_reach: i64,
    /// Carries its full reach while moving (ACU, engineers, experimental).
    pub root_mobile: bool,
    /// Structure a mobile root source may plant outside the root grid (Root Node, Tap Root).
    pub root_seed: bool,
    /// Biomass radius (milli); 0 = none.
    pub biomass_radius: i64,
    /// Spore cloud radius (milli); 0 = none.
    pub spore_radius: i64,
    /// Biomass patch left on death: (radius milli, hold ticks).
    pub death_biomass: Option<(i64, u32)>,
    /// Plants `unit` every `every` milli walked, at most `max` alive.
    pub plant_nodes: Option<PlantSpec>,
    /// Permanent biomass patch (radius milli) and `nodes` × `unit` left on death.
    pub death_grove: Option<(i64, u32, String)>,
    pub mutation: Option<MutationSpec>,
    /// Phase 126: control-field / phase-gate / lattice-well spec.
    pub field: super::fields::FieldUnitSpec,
}

impl LayerSpec {
    pub fn is_empty(&self) -> bool {
        *self == LayerSpec::default()
    }

    pub fn from_blueprint(root: &Value) -> Self {
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let mut out = LayerSpec::default();
        if let Some(l) = root.get("FactionLayers") {
            let f = |k: &str| l.get_f64(k).unwrap_or(0.0).max(0.0);
            out.root_reach = q(f("RootReach"));
            out.root_mobile = l.get_bool("RootMobile").unwrap_or(false);
            out.root_seed = l.get_bool("RootSeed").unwrap_or(false);
            out.biomass_radius = q(f("BiomassRadius"));
            out.spore_radius = q(f("SporeCloudRadius"));
            if let Some(d) = l.get("DeathBiomass") {
                let r = q(d.get_f64("Radius").unwrap_or(0.0).max(0.0));
                let hold = (d.get_f64("Seconds").unwrap_or(0.0).max(0.0) * TICK_HZ as f64).round() as u32;
                if r > 0 {
                    out.death_biomass = Some((r, hold));
                }
            }
            if let Some(p) = l.get("PlantNodes")
                && let Some(unit) = p.get_str("Unit")
            {
                out.plant_nodes = Some(PlantSpec {
                    unit: unit.to_ascii_uppercase(),
                    every: q(p.get_f64("Every").unwrap_or(20.0).max(4.0)),
                    max: p.get_f64("Max").unwrap_or(8.0).clamp(1.0, 64.0) as u32,
                });
            }
            if let Some(g) = l.get("DeathGrove") {
                let r = q(g.get_f64("Radius").unwrap_or(0.0).max(0.0));
                let n = g.get_f64("Nodes").unwrap_or(0.0).clamp(0.0, 32.0) as u32;
                let unit = g.get_str("Unit").unwrap_or("").to_ascii_uppercase();
                if r > 0 || n > 0 {
                    out.death_grove = Some((r, n, unit));
                }
            }
            out.field = super::fields::FieldUnitSpec::from_layers_table(l);
        }
        if let Some(m) = root.get("Mutation") {
            let branches: Vec<String> = m
                .get("Branches")
                .map(Value::string_list)
                .unwrap_or_default()
                .iter()
                .map(|s| s.to_ascii_uppercase())
                .collect();
            if !branches.is_empty() {
                out.mutation = Some(MutationSpec {
                    branches,
                    cost_pct: m.get_f64("CostPct").unwrap_or(15.0).clamp(0.0, 200.0).round() as i64,
                    cocoon_ticks: (m.get_f64("CocoonSeconds").unwrap_or(6.0).max(0.1) * TICK_HZ as f64).round() as u32,
                    charge: m.get_f64("Charge").unwrap_or(100.0).clamp(1.0, 10_000.0).round() as i64,
                    damage_per_charge: q(m.get_f64("DamagePerCharge").unwrap_or(100.0).max(1.0)),
                });
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlantSpec {
    pub unit: String,
    pub every: i64,
    pub max: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationSpec {
    /// Branch blueprint ids (upper-case), `Command::Mutate { branch }` indexes this list.
    pub branches: Vec<String>,
    /// Price of mutating: this share (percent) of the branch's mass / energy cost.
    pub cost_pct: i64,
    pub cocoon_ticks: u32,
    /// Full charge.
    pub charge: i64,
    /// Damage (milli, dealt or taken) per charge point.
    pub damage_per_charge: i64,
}

/// Per-unit layer state (all zero for units without layer data).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnitLayers {
    /// Grown root reach (milli).
    pub root_r: i64,
    /// Grown biomass radius (milli).
    pub bio_r: i64,
    /// Ticks this structure has been outside the root grid (root-network armies).
    pub severed_ticks: u32,
    /// Mutation charge, as damage dealt + taken (milli).
    pub charge_dmg: i64,
    /// Mutating (see [`Cocoon`]).
    pub cocoon: Option<Cocoon>,
    /// Wandering Grove: where the last node was planted, and the nodes it keeps alive.
    pub plant_from: Option<(i64, i64)>,
    pub planted: Vec<UnitId>,
    /// Last tick this unit took damage (regeneration input; not hashed — it only feeds
    /// hashed health through the regeneration rule).
    pub hurt_tick: u64,
    /// Enemy-biomass slow applied to movement (percent; refreshed every layer pass).
    pub slow_pct: i64,
    /// On own / allied biomass at the last pass (presentation).
    pub on_biomass: bool,
    /// Phase 126: control-field / phase-gate / tether / well state.
    pub field: super::fields::FieldUnitState,
}

impl UnitLayers {
    /// Anything worth hashing.
    pub fn is_active(&self) -> bool {
        self.root_r != 0
            || self.bio_r != 0
            || self.severed_ticks != 0
            || self.charge_dmg != 0
            || self.cocoon.is_some()
            || self.plant_from.is_some()
            || !self.planted.is_empty()
    }
}

/// A unit growing into its mutation branch: the price is paid like construction (a
/// [`ConstructionProject`] whose affordable fraction of the per-tick cost advances it; the
/// full cocoon time when resources suffice).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cocoon {
    pub into: String,
    pub project: ConstructionProject,
}

/// Work units per cocoon tick at full payment.
const COCOON_RATE: i64 = 1_000;

/// A biomass patch whose source is gone (shrinking, or timed / permanent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub army: ArmyId,
    pub pos: (i64, i64),
    pub r: i64,
    /// Ticks before it starts shrinking; `u32::MAX` = permanent.
    pub hold: u32,
    /// Shrink speed (milli per second).
    pub shrink: i64,
}

/// Grid layers of one game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayerState {
    /// Cell edge (milli).
    pub cell: i64,
    pub w: usize,
    pub h: usize,
    /// Army bitmask per cell: root coverage of static sources and commanders.
    pub root: Vec<u16>,
    /// Army bitmask per cell: biomass.
    pub bio: Vec<u16>,
    pub patches: Vec<Patch>,
    /// Phase 126: control-field grids, residual failovers, tethers (None without field units/factions).
    pub fields: Option<super::fields::FieldLayerState>,
}

impl LayerState {
    pub fn new(size: (i64, i64)) -> Self {
        // 2 m cells, coarser on huge maps (≤ 512 cells per side).
        let longest = size.0.max(size.1).max(SCALE);
        let cell = (2 * SCALE).max((longest + 511) / 512);
        let w = ((size.0 + cell - 1) / cell).max(1) as usize;
        let h = ((size.1 + cell - 1) / cell).max(1) as usize;
        Self { cell, w, h, root: vec![0; w * h], bio: vec![0; w * h], patches: Vec::new(), fields: None }
    }

    fn idx(&self, p: (i64, i64)) -> Option<usize> {
        if p.0 < 0 || p.1 < 0 {
            return None;
        }
        let (x, y) = ((p.0 / self.cell) as usize, (p.1 / self.cell) as usize);
        (x < self.w && y < self.h).then_some(y * self.w + x)
    }

    pub fn bio_at(&self, p: (i64, i64)) -> u16 {
        self.idx(p).map(|i| self.bio[i]).unwrap_or(0)
    }

    /// Any cell of the box `centre ± half` carries a bit of `mask` in the root grid.
    pub fn root_touches(&self, centre: (i64, i64), half: (i64, i64), mask: u16) -> bool {
        let c = self.cell;
        let x0 = ((centre.0 - half.0).max(0) / c) as usize;
        let y0 = ((centre.1 - half.1).max(0) / c) as usize;
        let x1 = (((centre.0 + half.0).max(0) / c) as usize).min(self.w.saturating_sub(1));
        let y1 = (((centre.1 + half.1).max(0) / c) as usize).min(self.h.saturating_sub(1));
        (y0..=y1).any(|y| (x0..=x1).any(|x| self.root[y * self.w + x] & mask != 0))
    }

    fn stamp(grid: &mut [u16], w: usize, h: usize, cell: i64, p: (i64, i64), r: i64, bit: u16) {
        if r <= 0 {
            return;
        }
        let x0 = ((p.0 - r).max(0) / cell) as usize;
        let y0 = ((p.1 - r).max(0) / cell) as usize;
        let x1 = (((p.0 + r).max(0) / cell) as usize).min(w.saturating_sub(1));
        let y1 = (((p.1 + r).max(0) / cell) as usize).min(h.saturating_sub(1));
        let rr = (r as i128) * (r as i128);
        for y in y0..=y1 {
            let cy = y as i64 * cell + cell / 2;
            for x in x0..=x1 {
                let cx = x as i64 * cell + cell / 2;
                let (dx, dy) = ((cx - p.0) as i128, (cy - p.1) as i128);
                if dx * dx + dy * dy <= rr {
                    grid[y * w + x] |= bit;
                }
            }
        }
    }

    /// Mixes the patches into a state hash.
    pub fn mix_patches(&self, h: &mut u64) {
        if !self.patches.is_empty() {
            Skirmish::mix(h, b"P124P");
            for p in &self.patches {
                Skirmish::mix(h, &[p.army]);
                for v in [p.pos.0, p.pos.1, p.r, i64::from(p.hold), p.shrink] {
                    Skirmish::mix(h, &v.to_le_bytes());
                }
            }
        }
        if let Some(fl) = &self.fields {
            super::fields::mix_fields(h, fl);
        }
    }
}

/// Mixes one unit's layer state into a state hash (only when non-default).
pub fn mix_unit(h: &mut u64, l: &UnitLayers) {
    if l.is_active() {
        Skirmish::mix(h, b"P124U");
        for v in [l.root_r, l.bio_r, i64::from(l.severed_ticks), l.charge_dmg] {
            Skirmish::mix(h, &v.to_le_bytes());
        }
        if let Some(c) = &l.cocoon {
            Skirmish::mix(h, c.into.as_bytes());
            for v in [c.project.progress, c.project.work_total, c.project.total_mass, c.project.total_energy] {
                Skirmish::mix(h, &v.to_le_bytes());
            }
        }
        if let Some(p) = l.plant_from {
            Skirmish::mix(h, &p.0.to_le_bytes());
            Skirmish::mix(h, &p.1.to_le_bytes());
        }
        for id in &l.planted {
            Skirmish::mix(h, &id.to_le_bytes());
        }
    }
    super::fields::mix_unit(h, &l.field);
}

/// A unit's root reach right now (type, or a larger enhancement value).
fn reach_of(t: &UnitType, u: &Unit) -> i64 {
    t.ext.layer.root_reach.max(u.enh.layer.root_reach)
}

fn biomass_of(t: &UnitType, u: &Unit) -> i64 {
    t.ext.layer.biomass_radius.max(u.enh.layer.biomass_radius)
}

/// Spore cloud radius of a unit right now.
pub fn spore_of(t: &UnitType, u: &Unit) -> i64 {
    t.ext.layer.spore_radius.max(u.enh.layer.spore_radius)
}

impl Skirmish {
    /// Phase 124: layer state, once any layered unit or faction is in the game.
    pub fn layers(&self) -> Option<&LayerState> {
        self.layers.as_deref()
    }

    fn faction_mechanics(&self, army: ArmyId) -> crate::faction::Mechanics {
        self.armies
            .get(army as usize)
            .and_then(|a| self.catalog.factions.get(a.faction))
            .map(Faction::mechanics)
            .unwrap_or_default()
    }

    /// `(growth milli/s, severed delay ticks, severed build pct)` of a root-network army.
    pub fn root_rule(&self, army: ArmyId) -> Option<(i64, u32, i64)> {
        match self.faction_mechanics(army).construction {
            crate::faction::ConstructionRule::RootNetwork {
                growth_milli_per_sec,
                severed_delay_ticks,
                severed_build_pct,
            } => Some((growth_milli_per_sec, severed_delay_ticks, i64::from(severed_build_pct))),
            _ => None,
        }
    }

    pub fn biomass_rule(&self, army: ArmyId) -> Option<crate::faction::BiomassRule> {
        self.faction_mechanics(army).biomass
    }

    /// Called when a unit spawns: switches the layers on for layered units / factions.
    pub(super) fn layers_note_spawn(&mut self, army: ArmyId, layered_type: bool) {
        if self.layers.is_none() && (layered_type || self.faction_mechanics(army).has_layers()) {
            self.layers = Some(Box::new(LayerState::new(self.size)));
        }
    }

    /// Bitmask of `army` and its allies.
    fn ally_mask(&self, army: ArmyId) -> u16 {
        let mut m = 0u16;
        for a in &self.armies {
            if (a.id as usize) < 16 && self.are_allies(army, a.id) {
                m |= 1 << a.id;
            }
        }
        m | (1 << (army & 15))
    }

    /// Whether `army`'s root network reaches a structure of type `type_id` at `(x, y)`
    /// (always true for armies without the root-network rule and for mobile units).
    ///
    /// `builder`: a mobile root source may plant `RootSeed` structures wherever it stands.
    /// `potential`: also accept sites that roots *will* reach — inside the full reach of a
    /// live static source still growing, or of a root source queued earlier by `builder`
    /// (used when orders are issued; construction itself waits for grown roots).
    pub fn root_site_ok(
        &self,
        army: ArmyId,
        builder: Option<UnitId>,
        type_id: &str,
        x: i64,
        y: i64,
        potential: bool,
    ) -> bool {
        if self.root_rule(army).is_none() || self.scripting {
            return true;
        }
        let Some(t) = self.catalog.get(type_id) else {
            return true;
        };
        if !t.role.is_structure() {
            return true;
        }
        // The first factory of an army needs no roots.
        if t.role.is_factory() && !self.units.values().any(|u| u.alive && u.army == army && u.role.is_factory()) {
            return true;
        }
        let half = t.box_half();
        if t.ext.layer.root_seed
            && builder
                .and_then(|b| self.units.get(&b))
                .and_then(|b| self.catalog.get(&b.type_id).map(|bt| (b, bt)))
                .is_some_and(|(b, bt)| bt.ext.layer.root_mobile && reach_of(bt, b) > 0)
        {
            return true;
        }
        if let Some(l) = &self.layers
            && l.root_touches((x, y), half, 1 << (army & 15))
        {
            return true;
        }
        if !potential {
            return false;
        }
        let near = |p: (i64, i64), r: i64| {
            let rr = (r + half.0.max(half.1)) as i128;
            dist_sq(p, (x, y)) <= rr * rr
        };
        for u in self.units.values() {
            if !u.alive || u.army != army || u.carried_by.is_some() {
                continue;
            }
            let Some(ut) = self.catalog.get(&u.type_id) else { continue };
            let r = reach_of(ut, u);
            if r > 0 && (!ut.ext.layer.root_mobile || u.role == Role::Commander) && near((u.pos.x, u.pos.y), r) {
                return true;
            }
        }
        if let Some(b) = builder.and_then(|b| self.units.get(&b)) {
            for o in &b.orders {
                if let UnitOrder::Build { unit_type, x: ox, y: oy } = o
                    && let Some(ot) = self.catalog.get(unit_type)
                    && ot.ext.layer.root_reach > 0
                    && near((*ox, *oy), ot.ext.layer.root_reach)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Whether a structure is severed from the root network (no regeneration, slower work).
    pub fn is_severed(&self, u: &Unit) -> bool {
        self.root_rule(u.army).is_some_and(|(_, delay, _)| u.lay.severed_ticks >= delay.max(1))
    }

    /// Build-rate percentage of a builder / factory due to its root state (100 = normal).
    pub(super) fn root_rate_pct(&self, u: &Unit, job_site: Option<(&str, i64, i64)>) -> i64 {
        let Some((_, delay, pct)) = self.root_rule(u.army) else {
            return 100;
        };
        if u.role.is_structure() {
            return if u.lay.severed_ticks >= delay.max(1) { pct } else { 100 };
        }
        if let Some((ty, x, y)) = job_site
            && let Some(t) = self.catalog.get(ty)
            && t.role.is_structure()
            && !t.ext.layer.root_seed
            && let Some(l) = &self.layers
            && !l.root_touches((x, y), t.box_half(), 1 << (u.army & 15))
        {
            return pct;
        }
        100
    }

    /// Mutation charge of a unit, 0..=its spec's `charge` (0 without a spec).
    pub fn mutation_charge(&self, u: &Unit) -> i64 {
        self.catalog
            .get(&u.type_id)
            .and_then(|t| t.ext.layer.mutation.as_ref())
            .map(|m| (u.lay.charge_dmg / m.damage_per_charge.max(1)).min(m.charge))
            .unwrap_or(0)
    }

    /// Whether a unit can mutate now (full charge, not cocooned).
    pub fn can_mutate(&self, u: &Unit) -> bool {
        u.alive
            && u.lay.cocoon.is_none()
            && self
                .catalog
                .get(&u.type_id)
                .and_then(|t| t.ext.layer.mutation.as_ref())
                .is_some_and(|m| self.mutation_charge(u) >= m.charge)
    }

    /// `Command::Mutate`: starts the cocoon of every listed own unit that is fully charged;
    /// true when at least one unit started. The branch's `CostPct` share of its cost is paid
    /// over the cocoon's growth ticks.
    pub(super) fn apply_mutate(&mut self, army: ArmyId, units: &[UnitId], branch: u8) -> bool {
        let mut any = false;
        for &id in units {
            let Some(u) = self.units.get(&id) else { continue };
            if u.army != army || !self.can_mutate(u) {
                continue;
            }
            let Some(spec) = self.catalog.get(&u.type_id).and_then(|t| t.ext.layer.mutation.clone()) else {
                continue;
            };
            let Some(target) = spec.branches.get(branch as usize).cloned() else { continue };
            let Some(bt) = self.catalog.get(&target) else { continue };
            let ticks = spec.cocoon_ticks.max(1);
            let (cm, ce) = (bt.cost_mass * spec.cost_pct / 100, bt.cost_energy * spec.cost_pct / 100);
            let u = self.units.get_mut(&id).unwrap();
            let project = ConstructionProject::new(u64::from(id), cm, ce, i64::from(ticks) * COCOON_RATE, COCOON_RATE);
            u.lay.cocoon = Some(Cocoon { into: target, project });
            u.orders.clear();
            u.stunned = u.stunned.max(2);
            any = true;
        }
        any
    }

    /// Damage hook: charges mutation of the attacker and the victim, notes the hit.
    pub(super) fn layers_on_damage(&mut self, target: UnitId, attacker: Option<UnitId>, damage: i64) {
        if self.layers.is_none() || damage <= 0 {
            return;
        }
        let tick = self.tick;
        for id in [Some(target), attacker].into_iter().flatten() {
            let charged = self
                .units
                .get(&id)
                .and_then(|u| self.catalog.get(&u.type_id))
                .is_some_and(|t| t.ext.layer.mutation.is_some());
            if let Some(u) = self.units.get_mut(&id) {
                if id == target {
                    u.lay.hurt_tick = tick;
                }
                if charged && u.lay.cocoon.is_none() {
                    u.lay.charge_dmg = u.lay.charge_dmg.saturating_add(damage).min(1 << 50);
                }
            }
        }
    }

    /// Per-tick cocoon countdown (cocooned units stay stunned, then become the branch).
    pub(super) fn step_cocoons(&mut self) {
        if self.layers.is_none() {
            return;
        }
        let ids: Vec<UnitId> =
            self.units.values().filter(|u| u.alive && u.lay.cocoon.is_some()).map(|u| u.id).collect();
        for id in ids {
            let done = {
                let u = self.units.get_mut(&id).unwrap();
                u.stunned = u.stunned.max(2);
                let c = u.lay.cocoon.as_mut().unwrap();
                let a = &mut self.armies[u.army as usize];
                let mut stock = (a.mass, a.energy);
                let done = c.project.step(&mut stock);
                a.mass = stock.0;
                a.energy = stock.1;
                done
            };
            if done {
                let target = self.units.get_mut(&id).unwrap().lay.cocoon.take().unwrap().into;
                self.complete_upgrade(id, &target);
                let u = self.units.get_mut(&id).unwrap();
                u.lay.charge_dmg = 0;
                u.stunned = 0;
            }
        }
    }

    /// Death hook: biomass patches and the Grove's mature grove (called from cleanup with
    /// `(army, pos, type, grown biomass radius)` of every unit that died this tick).
    pub(super) fn layers_on_deaths(&mut self, deaths: &[(ArmyId, (i64, i64), String, i64)]) {
        if self.layers.is_none() || deaths.is_empty() {
            return;
        }
        let shrink_of = |s: &Self, army: ArmyId| s.biomass_rule(army).map(|b| b.shrink_milli_per_sec).unwrap_or(500);
        let mut spawns: Vec<(ArmyId, String, (i64, i64))> = Vec::new();
        for (army, pos, type_id, bio_r) in deaths {
            let shrink = shrink_of(self, *army);
            let spec = self.catalog.get(type_id).map(|t| t.ext.layer.clone()).unwrap_or_default();
            let l = self.layers.as_mut().unwrap();
            if *bio_r > 0 {
                l.patches.push(Patch { army: *army, pos: *pos, r: *bio_r, hold: 0, shrink });
            }
            if let Some((r, hold)) = spec.death_biomass {
                l.patches.push(Patch { army: *army, pos: *pos, r, hold, shrink });
            }
            if let Some((r, n, unit)) = &spec.death_grove {
                if *r > 0 {
                    l.patches.push(Patch { army: *army, pos: *pos, r: *r, hold: u32::MAX, shrink });
                }
                for k in 0..*n {
                    let ang = (k as i64 * combat::TWO_PI_MRAD) / (*n).max(1) as i64;
                    let (c, s) = Self::cos_sin_mrad(ang);
                    let ring = (*r * 2 / 3).max(4 * SCALE);
                    spawns.push((*army, unit.clone(), (pos.0 + c * ring / SCALE, pos.1 + s * ring / SCALE)));
                }
            }
        }
        for (army, unit, p) in spawns {
            let p = self.clamp_to_map(p.0, p.1);
            let p = self.snap_build_pos(&unit, p.0, p.1);
            if !self.armies[army as usize].defeated && self.site_is_free(&unit, p.0, p.1) {
                self.spawn_unit(army, &unit, p);
            }
        }
    }

    /// The 1 Hz layer pass: growth, patches, grids, severing, regeneration, slows, planting.
    pub(super) fn step_layers(&mut self) {
        if self.layers.is_none() || !(self.tick == 1 || self.tick.is_multiple_of(LAYER_PERIOD)) {
            return;
        }
        let n_armies = self.armies.len();
        let growth: Vec<i64> =
            (0..n_armies).map(|a| self.root_rule(a as ArmyId).map(|r| r.0).unwrap_or(2_000)).collect();
        let bio_rules: Vec<Option<crate::faction::BiomassRule>> =
            (0..n_armies).map(|a| self.biomass_rule(a as ArmyId)).collect();
        let roots: Vec<bool> = (0..n_armies).map(|a| self.root_rule(a as ArmyId).is_some()).collect();

        // 1. Growth of root reach and biomass radius.
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for &id in &ids {
            let (reach, bio, mobile) = {
                let u = &self.units[&id];
                if !u.alive {
                    continue;
                }
                let Some(t) = self.catalog.get(&u.type_id) else { continue };
                (reach_of(t, u), biomass_of(t, u), t.ext.layer.root_mobile)
            };
            let army = self.units[&id].army as usize;
            let grow_bio = bio_rules.get(army).copied().flatten().map(|b| b.grow_milli_per_sec).unwrap_or(333);
            let g = growth.get(army).copied().unwrap_or(2_000);
            let u = self.units.get_mut(&id).unwrap();
            u.lay.root_r = if mobile { reach } else { (u.lay.root_r + g).min(reach) };
            u.lay.bio_r = if mobile { bio } else { (u.lay.bio_r + grow_bio).min(bio) };
        }

        // 2. Patches.
        {
            let l = self.layers.as_mut().unwrap();
            for p in &mut l.patches {
                if p.hold == u32::MAX {
                    continue;
                }
                if p.hold > 0 {
                    p.hold = p.hold.saturating_sub(LAYER_PERIOD as u32);
                } else {
                    p.r -= p.shrink;
                }
            }
            l.patches.retain(|p| p.r > 0);
        }

        // 3. Grids.
        let mut root_src: Vec<(ArmyId, (i64, i64), i64)> = Vec::new();
        let mut bio_src: Vec<(ArmyId, (i64, i64), i64)> = Vec::new();
        for u in self.units.values() {
            if !u.alive || u.carried_by.is_some() || u.army as usize >= 16 {
                continue;
            }
            let p = (u.pos.x, u.pos.y);
            if u.lay.root_r > 0 {
                let mobile = self.catalog.get(&u.type_id).is_some_and(|t| t.ext.layer.root_mobile);
                if !mobile || u.role == Role::Commander {
                    root_src.push((u.army, p, u.lay.root_r));
                }
            }
            if u.lay.bio_r > 0 {
                bio_src.push((u.army, p, u.lay.bio_r));
            }
        }
        {
            let l = self.layers.as_mut().unwrap();
            let (w, h, cell) = (l.w, l.h, l.cell);
            l.root.iter_mut().for_each(|c| *c = 0);
            l.bio.iter_mut().for_each(|c| *c = 0);
            for (a, p, r) in &root_src {
                LayerState::stamp(&mut l.root, w, h, cell, *p, *r, 1 << a);
            }
            for (a, p, r) in &bio_src {
                LayerState::stamp(&mut l.bio, w, h, cell, *p, *r, 1 << a);
            }
            let patches = l.patches.clone();
            for p in &patches {
                if (p.army as usize) < 16 {
                    LayerState::stamp(&mut l.bio, w, h, cell, p.pos, p.r, 1 << p.army);
                }
            }
        }

        // 4. Severing, regeneration and slows.
        let ally_masks: Vec<u16> = (0..n_armies).map(|a| self.ally_mask(a as ArmyId)).collect();
        // Armies whose biomass slows `army`'s units: enemies with a biomass rule.
        let slow_by: Vec<Vec<(u16, i64, i64)>> = (0..n_armies)
            .map(|a| {
                (0..n_armies.min(16))
                    .filter(|&b| self.are_enemies(a as ArmyId, b as ArmyId))
                    .filter_map(|b| bio_rules[b].map(|r| (1u16 << b, r.enemy_slow_pct, r.hover_slow_pct)))
                    .collect()
            })
            .collect();
        let tick = self.tick;
        for &id in &ids {
            let Some(u) = self.units.get(&id) else { continue };
            if !u.alive {
                continue;
            }
            let army = u.army as usize;
            let p = (u.pos.x, u.pos.y);
            let l = self.layers.as_deref().unwrap();
            let bio_cell = if u.carried_by.is_some() || u.domain == NavDomain::Air { 0 } else { l.bio_at(p) };
            let mut severed = u.lay.severed_ticks;
            if roots.get(army).copied().unwrap_or(false) && u.role.is_structure() && u.speed == 0 {
                let own_source = u.lay.root_r > 0;
                let covered = own_source || l.root_touches(p, u.half_extents, 1 << (army & 15));
                severed = if covered { 0 } else { severed.saturating_add(LAYER_PERIOD as u32) };
            }
            let on_bio = army < ally_masks.len() && bio_cell & ally_masks[army] != 0;
            let mut heal = 0i64;
            if let Some(rule) = bio_rules.get(army).copied().flatten()
                && on_bio
                && u.hp > 0
                && u.hp < u.max_hp
            {
                let delay = self.root_rule(u.army).map(|r| r.1).unwrap_or(u32::MAX);
                let cut = roots[army] && u.role.is_structure() && severed >= delay.max(1);
                if !cut {
                    let bp = rule.regen_bp[(u.tier.clamp(1, 4) - 1) as usize];
                    heal = (u.max_hp as i128 * bp as i128 / 10_000) as i64;
                    if tick.saturating_sub(u.lay.hurt_tick) >= rule.idle_ticks || u.lay.hurt_tick == 0 {
                        heal = heal * rule.idle_mult_pct / 100;
                    }
                    if u.lay.cocoon.is_some() {
                        heal *= 2;
                    }
                }
            }
            let mut slow = 0i64;
            if bio_cell != 0 && matches!(u.domain, NavDomain::Land | NavDomain::Amphibious) && !u.role.is_structure() {
                let hover = u.motion.motion_kind == MotionKind::Hover;
                for &(bit, s, hs) in slow_by.get(army).map(Vec::as_slice).unwrap_or(&[]) {
                    if bio_cell & bit != 0 {
                        slow = slow.max(if hover { hs } else { s });
                    }
                }
            }
            let u = self.units.get_mut(&id).unwrap();
            u.lay.severed_ticks = severed;
            u.lay.on_biomass = on_bio;
            u.lay.slow_pct = slow;
            if heal > 0 {
                u.hp = (u.hp + heal).min(u.max_hp);
            }
        }

        // 5. Planting (Wandering Grove).
        let planters: Vec<UnitId> = ids
            .iter()
            .copied()
            .filter(|id| {
                self.units.get(id).is_some_and(|u| {
                    u.alive
                        && u.carried_by.is_none()
                        && self.catalog.get(&u.type_id).is_some_and(|t| t.ext.layer.plant_nodes.is_some())
                })
            })
            .collect();
        for id in planters {
            let spec =
                self.catalog.get(&self.units[&id].type_id).and_then(|t| t.ext.layer.plant_nodes.clone()).unwrap();
            let alive: Vec<UnitId> = self.units[&id]
                .lay
                .planted
                .iter()
                .copied()
                .filter(|n| self.units.get(n).is_some_and(|n| n.alive))
                .collect();
            let (army, p, from) = {
                let u = &self.units[&id];
                (u.army, (u.pos.x, u.pos.y), u.lay.plant_from)
            };
            let mut planted = alive;
            let mut from = from.unwrap_or(p);
            let far = dist_sq(p, from) >= (spec.every as i128) * (spec.every as i128);
            if far && (planted.len() as u32) < spec.max {
                let site = self.snap_build_pos(&spec.unit, p.0, p.1);
                if self.site_is_free(&spec.unit, site.0, site.1)
                    && let Some(n) = self.spawn_unit(army, &spec.unit, site)
                {
                    planted.push(n);
                    from = p;
                }
            } else if far {
                from = p;
            }
            let u = self.units.get_mut(&id).unwrap();
            u.lay.planted = planted;
            u.lay.plant_from = Some(from);
        }
    }

    /// Spore clouds for `step_intel`: `(army, x, y, radius)` of every live cloud.
    pub(super) fn spore_clouds(&self) -> Vec<(ArmyId, i64, i64, i64)> {
        if self.layers.is_none() {
            return Vec::new();
        }
        self.units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none())
            .filter_map(|u| {
                let r = self.catalog.get(&u.type_id).map(|t| spore_of(t, u)).unwrap_or(0);
                (r > 0).then_some((u.army, u.pos.x, u.pos.y, r))
            })
            .collect()
    }

    /// Whether `u` sits inside a spore cloud of its own army or an ally (radar-transparent).
    pub fn in_spore_cloud(&self, u: &Unit) -> bool {
        self.layers.is_some()
            && self.units.values().any(|s| {
                s.alive
                    && s.carried_by.is_none()
                    && self.are_allies(s.army, u.army)
                    && self.catalog.get(&s.type_id).is_some_and(|t| {
                        let r = spore_of(t, s);
                        r > 0 && dist_sq((s.pos.x, s.pos.y), (u.pos.x, u.pos.y)) <= (r as i128) * (r as i128)
                    })
            })
    }
}

/// Layer values an enhancement grants (`NewRootReach`, `NewBiomassRadius`,
/// `SporeCloudRadius`, `NewBuildRange`; milli, 0 = unchanged). On a unit: the installed
/// enhancements' maxima.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EnhLayers {
    pub root_reach: i64,
    pub biomass_radius: i64,
    pub spore_radius: i64,
    pub build_range: i64,
    pub field: super::fields::FieldEnh,
}

impl EnhLayers {
    pub fn from_enhancement(e: &Value) -> Self {
        let q = |k: &str| (e.get_f64(k).unwrap_or(0.0).max(0.0) * SCALE as f64).round() as i64;
        Self {
            root_reach: q("NewRootReach"),
            biomass_radius: q("NewBiomassRadius"),
            spore_radius: q("SporeCloudRadius"),
            build_range: q("NewBuildRange"),
            field: super::fields::FieldEnh::from_enhancement(e),
        }
    }

    pub fn max(&self, o: &Self) -> Self {
        Self {
            root_reach: self.root_reach.max(o.root_reach),
            biomass_radius: self.biomass_radius.max(o.biomass_radius),
            spore_radius: self.spore_radius.max(o.spore_radius),
            build_range: self.build_range.max(o.build_range),
            field: self.field.combine(&o.field),
        }
    }
}
