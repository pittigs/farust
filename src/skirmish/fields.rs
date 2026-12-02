//! Phase 126: control-field sim layer, phase gates, lattice wells and network tethers.
//!
//! Generic, data-driven faction mechanics (used by The Lattice, `Mechanics.ControlField`):
//!
//! * **Control fields**: units with `FactionLayers.FieldRadius` project discs while alive and
//!   unstunned. Overlapping / touching discs of the same army (plus Relay Drones within a primary
//!   field, stack 1, and experimental Conduit tethers) form connected **networks** via
//!   deterministic union-find in ascending `UnitId` order.
//! * **Drones (`NeedsField`)**: act only inside an own field (live or residual). Outside a field
//!   they stop within 1 tick, cannot fire or build, and (`FieldDecay`) lose `DecayPermille / 10` %
//!   of max HP per second — except an explicit `Move` order whose destination is inside an own
//!   field, which runs at `OutsideSpeedPct` (50 %) speed. Over-capacity networks (`used > cap`)
//!   slow drone fire rate to `OvercapRofPct` (50 %).
//! * **Residual failover**: when a field node dies, it leaves a `ResidualField` patch for
//!   `ResidualSeconds` (5 s, or `NewResidualSeconds` = 15 s near an enhanced Kernel) so drones
//!   keep operating briefly before decaying. EMP / stun drops a node's field immediately with no
//!   residual failover.
//! * **Phase Gates (`PhaseGate`)**: in-network teleport between any two own gates sharing the same
//!   live network (`Command::GateTransit`), 2 s charge, 50 % of the unit's energy cost, per-tier
//!   gate cooldown (3 / 8 / 20 s), experimentals refused. Deterministic 1t == Nt.
//! * **Lattice Wells (`LatticeWell`)**: convert energy to mass only while inside the army's
//!   primary live network; stop immediately when outside the field or when the network splits.
//! * **Field detection**: live control fields (and Listening Array `DetectRadius`) reveal enemy
//!   stealthed / cloaked units inside them.
//!
//! Determinism: strictly integer-only, ascending `UnitId` passes, hashed only when active
//! (`P126U` / `P126R`). Completely inert (`LayerState::fields == None`) in FA-only and Bloom-only
//! games, preserving their exact hashes.

use super::*;

/// Bit marking a residual failover cell (powers drones, not a live network for gates/wells).
pub const RESIDUAL_BIT: u16 = 0x8000;
/// Mask for live network ID (`1..=0x7FFF`; `0` = no live network).
pub const NET_MASK: u16 = 0x7FFF;

/// Periodic drone spawner (Swarm Mother, Kernel Swarm Core enhancement).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroneSpawnerSpec {
    pub unit: String,
    pub period_ticks: u32,
    pub energy_cost: i64,
    pub max_alive: u32,
}

/// Per-unit-type control-field blueprint data (`FactionLayers` Phase 126 keys).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldUnitSpec {
    /// Control field radius projected while alive and unstunned (milli); 0 = not a node.
    pub field_radius: i64,
    /// Drone supply capacity contributed to its network.
    pub field_supply: i32,
    /// Must stand inside an own control field to act (drones, Factory Matrix, Overwatch).
    pub needs_field: bool,
    /// Loses HP/s when unpowered outside a field (drones: true; structures: false).
    pub field_decay: bool,
    /// Structure must be placed inside an own live control field.
    pub field_build: bool,
    /// Drone supply consumed inside its network (T1 1, T2 3, T3 8).
    pub supply_cost: i32,
    /// Relay extension radius (milli) when standing inside a primary field (stack 1).
    pub relay_extend: i64,
    /// Phase Gate structure (`Command::GateTransit` endpoint).
    pub phase_gate: bool,
    /// Lattice Well: `(energy_per_tick, mass_per_tick)` converted inside primary live network.
    pub lattice_well: Option<(i64, i64)>,
    /// Network tether projector (The Conduit): `(max_range_milli, half_width_milli)`.
    pub tether: Option<(i64, i64)>,
    /// Damage redirect for nearby nodes (Bastion Drone): `(radius_milli, redirect_pct)`.
    pub node_redirect: Option<(i64, i64)>,
    /// Extra field-detect radius (Listening Array, milli).
    pub detect_radius: i64,
    /// Stun duration (ticks) applied by this commander's Overcharge (Kernel Spike).
    pub overcharge_stun: u32,
    /// Strategic missile collapses enemy shields inside stun radius (Cascade Silo).
    pub emp_shield_break: bool,
    /// Periodic combat drone spawner (Swarm Mother).
    pub drone_spawner: Option<DroneSpawnerSpec>,
    /// Same-target beam damage ramp (Prism Drone): `(max_bonus_pct, ramp_ticks)`.
    pub beam_ramp: Option<(i64, u32)>,
    /// Chain lightning / arc lattice (Arc Drone, Conduit): `(extra_targets, chain_radius_milli, stun_ticks)`.
    pub chain_arc: Option<(u32, i64, u32)>,
}

impl FieldUnitSpec {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn from_layers_table(l: &Value) -> Self {
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let f = |k: &str| l.get_f64(k).unwrap_or(0.0).max(0.0);
        let mut out = Self {
            field_radius: q(f("FieldRadius")),
            field_supply: f("FieldSupply").round() as i32,
            needs_field: l.get_bool("NeedsField").unwrap_or(false),
            field_decay: l.get_bool("FieldDecay").unwrap_or(false),
            field_build: l.get_bool("FieldBuild").unwrap_or(false),
            supply_cost: f("SupplyCost").round() as i32,
            relay_extend: q(f("RelayExtend")),
            phase_gate: l.get_bool("PhaseGate").unwrap_or(false),
            detect_radius: q(f("DetectRadius")),
            overcharge_stun: (f("OverchargeStun") * TICK_HZ as f64).round() as u32,
            emp_shield_break: l.get_bool("EmpShieldBreak").unwrap_or(false),
            ..Self::default()
        };
        if let Some(w) = l.get("LatticeWell") {
            let e_sec = w.get_f64("EnergyPerSec").unwrap_or(0.0).max(0.0);
            let m_sec = w.get_f64("MassPerSec").unwrap_or(0.0).max(0.0);
            if e_sec > 0.0 && m_sec > 0.0 {
                out.lattice_well = Some((q(e_sec) / TICK_HZ as i64, q(m_sec) / TICK_HZ as i64));
            }
        }
        if let Some(t) = l.get("NetworkTether") {
            let rng = q(t.get_f64("Range").unwrap_or(120.0).max(1.0));
            let wid = q(t.get_f64("Width").unwrap_or(6.0).max(1.0)) / 2;
            out.tether = Some((rng, wid.max(SCALE)));
        }
        if let Some(r) = l.get("NodeRedirect") {
            let rad = q(r.get_f64("Radius").unwrap_or(12.0).max(1.0));
            let pct = r.get_f64("Pct").unwrap_or(25.0).clamp(1.0, 90.0).round() as i64;
            out.node_redirect = Some((rad, pct));
        }
        if let Some(s) = l.get("DroneSpawner")
            && let Some(unit) = s.get_str("Unit")
        {
            out.drone_spawner = Some(DroneSpawnerSpec {
                unit: unit.to_ascii_uppercase(),
                period_ticks: (s.get_f64("PeriodSeconds").unwrap_or(12.0).max(1.0) * TICK_HZ as f64).round() as u32,
                energy_cost: q(s.get_f64("EnergyCost").unwrap_or(200.0).max(0.0)),
                max_alive: s.get_f64("MaxAlive").unwrap_or(4.0).clamp(1.0, 16.0).round() as u32,
            });
        }
        if let Some(b) = l.get("BeamRamp") {
            let bonus = b.get_f64("MaxBonusPct").unwrap_or(60.0).clamp(1.0, 300.0).round() as i64;
            let ticks = (b.get_f64("RampSeconds").unwrap_or(3.0).max(0.1) * TICK_HZ as f64).round() as u32;
            out.beam_ramp = Some((bonus, ticks.max(1)));
        }
        if let Some(c) = l.get("ChainArc") {
            let targets = c.get_f64("Targets").unwrap_or(3.0).clamp(1.0, 32.0).round() as u32;
            let radius = q(c.get_f64("Radius").unwrap_or(10.0).max(1.0));
            let stun = (c.get_f64("StunSeconds").unwrap_or(0.0).max(0.0) * TICK_HZ as f64).round() as u32;
            out.chain_arc = Some((targets, radius, stun));
        }
        out
    }
}

/// Enhancement overrides for control-field commanders (Kernel: Broadcast, SwarmCore, Redundancy, PhaseStep).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldEnh {
    pub field_radius: i64,
    pub add_supply: i32,
    pub residual_ticks: u32,
    pub drone_spawner: Option<DroneSpawnerSpec>,
    pub teleport_needs_field: bool,
    pub teleport_cooldown: u32,
}

impl FieldEnh {
    pub fn from_enhancement(e: &Value) -> Self {
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let f = |k: &str| e.get_f64(k).unwrap_or(0.0).max(0.0);
        let spawner = e.get("DroneSpawner").and_then(|s| {
            let unit = s.get_str("Unit")?;
            Some(DroneSpawnerSpec {
                unit: unit.to_ascii_uppercase(),
                period_ticks: (s.get_f64("PeriodSeconds").unwrap_or(15.0).max(1.0) * TICK_HZ as f64).round() as u32,
                energy_cost: q(s.get_f64("EnergyCost").unwrap_or(200.0).max(0.0)),
                max_alive: s.get_f64("MaxAlive").unwrap_or(2.0).clamp(1.0, 16.0).round() as u32,
            })
        });
        Self {
            field_radius: q(f("NewFieldRadius")),
            add_supply: f("AddFieldSupply").round() as i32,
            residual_ticks: (f("NewResidualSeconds") * TICK_HZ as f64).round() as u32,
            drone_spawner: spawner,
            teleport_needs_field: e.get_bool("TeleportNeedsField").unwrap_or(false),
            teleport_cooldown: (f("TeleportCooldown") * TICK_HZ as f64).round() as u32,
        }
    }

    pub fn combine(&self, o: &Self) -> Self {
        Self {
            field_radius: self.field_radius.max(o.field_radius),
            add_supply: self.add_supply + o.add_supply,
            residual_ticks: self.residual_ticks.max(o.residual_ticks),
            drone_spawner: self.drone_spawner.clone().or_else(|| o.drone_spawner.clone()),
            teleport_needs_field: self.teleport_needs_field || o.teleport_needs_field,
            teleport_cooldown: self.teleport_cooldown.max(o.teleport_cooldown),
        }
    }
}

/// Per-unit dynamic control-field state (all default/zero for FA and Bloom units).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldUnitState {
    /// Outside own army's control field (stops, cannot fire/build, decays if `field_decay`).
    pub unpowered: bool,
    /// Inside a dead node's residual failover field only (no live network).
    pub in_residual: bool,
    /// Current live network ID (`0` = outside any live network).
    pub net_id: u16,
    /// Current live network exceeds its drone supply capacity (50 % rate of fire).
    pub overcap: bool,
    /// Ticks accumulated toward the next 1 Hz out-of-field decay pulse.
    pub decay_ticks: u16,
    /// Phase Gate cooldown ticks remaining (on gate structures).
    pub gate_cooldown: u32,
    /// Phase Gate transit charge progress ticks (on transiting mobile units).
    pub gate_charge: u32,
    /// Active Conduit tether target node (`None` if not currently linked).
    pub tether_target: Option<UnitId>,
    /// Explicit player-ordered Conduit tether target node.
    pub tether_explicit: Option<UnitId>,
    /// Lattice Well: currently active (inside primary network and funded).
    pub well_online: bool,
    /// Periodic drone spawner cooldown ticks.
    pub spawn_cd: u32,
    /// Live drones spawned by this unit (`DroneSpawner`).
    pub spawned: Vec<UnitId>,
    /// Beam ramp-up tracker (Prism Drone).
    pub ramp_target: Option<UnitId>,
    pub ramp_ticks: u16,
}

impl FieldUnitState {
    pub fn is_active(&self) -> bool {
        self.unpowered
            || self.in_residual
            || self.net_id != 0
            || self.overcap
            || self.decay_ticks != 0
            || self.gate_cooldown != 0
            || self.gate_charge != 0
            || self.tether_target.is_some()
            || self.tether_explicit.is_some()
            || self.well_online
            || self.spawn_cd != 0
            || !self.spawned.is_empty()
            || self.ramp_target.is_some()
            || self.ramp_ticks != 0
    }
}

/// Failover control field left behind when a node dies (default 5 s, 15 s with Redundancy).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidualField {
    pub army: ArmyId,
    pub pos: (i64, i64),
    pub r: i64,
    pub remaining_ticks: u32,
}

/// Active network tether linking a Conduit experimental to a friendly node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TetherLink {
    pub army: ArmyId,
    pub from_unit: UnitId,
    pub to_unit: UnitId,
    pub from_pos: (i64, i64),
    pub to_pos: (i64, i64),
    pub half_width: i64,
    pub net_id: u16,
}

/// Drone supply usage and capacity of one connected live network.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NetSupply {
    pub net_id: u16,
    pub used: i32,
    pub cap: i32,
    pub primary: bool,
}

/// Control-field grid and network table for one army.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArmyFieldGrid {
    pub cells: Vec<u16>,
    pub primary_net: u16,
    pub networks: Vec<NetSupply>,
}

impl ArmyFieldGrid {
    pub fn is_overcap(&self, net_id: u16) -> bool {
        net_id != 0 && self.networks.iter().any(|n| n.net_id == net_id && n.used > n.cap)
    }
}

/// Game-wide control-field layer state (only allocated when a control-field faction or unit exists).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FieldLayerState {
    pub residuals: Vec<ResidualField>,
    pub grids: BTreeMap<ArmyId, ArmyFieldGrid>,
    pub tethers: Vec<TetherLink>,
    pub dirty: bool,
    /// Snapshot of `(id, cell_x, cell_y, radius, stunned)` from the last rebuild to trigger
    /// an immediate rebuild whenever any node moves across cells or changes stun/radius.
    pub last_sources: Vec<(UnitId, i64, i64, i64, bool)>,
}

/// Mixes one unit's Phase 126 control-field state into the state hash (only when non-default).
pub fn mix_unit(h: &mut u64, f: &FieldUnitState) {
    if !f.is_active() {
        return;
    }
    Skirmish::mix(h, b"P126U");
    let flags = u8::from(f.unpowered)
        | (u8::from(f.in_residual) << 1)
        | (u8::from(f.overcap) << 2)
        | (u8::from(f.well_online) << 3);
    Skirmish::mix(h, &[flags]);
    Skirmish::mix(h, &f.net_id.to_le_bytes());
    Skirmish::mix(h, &f.decay_ticks.to_le_bytes());
    Skirmish::mix(h, &f.gate_cooldown.to_le_bytes());
    Skirmish::mix(h, &f.gate_charge.to_le_bytes());
    Skirmish::mix(h, &f.tether_target.unwrap_or(0).to_le_bytes());
    Skirmish::mix(h, &f.tether_explicit.unwrap_or(0).to_le_bytes());
    Skirmish::mix(h, &f.spawn_cd.to_le_bytes());
    for id in &f.spawned {
        Skirmish::mix(h, &id.to_le_bytes());
    }
    Skirmish::mix(h, &f.ramp_target.unwrap_or(0).to_le_bytes());
    Skirmish::mix(h, &f.ramp_ticks.to_le_bytes());
}

/// Mixes Phase 126 residual field patches into the state hash (only when non-empty).
pub fn mix_fields(h: &mut u64, fl: &FieldLayerState) {
    if fl.residuals.is_empty() {
        return;
    }
    Skirmish::mix(h, b"P126R");
    for r in &fl.residuals {
        Skirmish::mix(h, &[r.army]);
        for v in [r.pos.0, r.pos.1, r.r, i64::from(r.remaining_ticks)] {
            Skirmish::mix(h, &v.to_le_bytes());
        }
    }
}

/// Effective control-field radius of a unit right now (blueprint or enhancement).
pub fn field_radius_of(t: &UnitType, u: &Unit) -> i64 {
    t.ext.layer.field.field_radius.max(u.enh.layer.field.field_radius)
}

/// Effective drone supply capacity of a node right now (blueprint + enhancements).
pub fn field_supply_of(t: &UnitType, u: &Unit) -> i32 {
    t.ext.layer.field.field_supply + u.enh.layer.field.add_supply
}

/// Effective drone spawner spec of a unit (blueprint or enhancement).
pub fn spawner_of<'a>(t: &'a UnitType, u: &'a Unit) -> Option<&'a DroneSpawnerSpec> {
    t.ext.layer.field.drone_spawner.as_ref().or(u.enh.layer.field.drone_spawner.as_ref())
}

fn uf_find(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

fn uf_union(parent: &mut [usize], a: usize, b: usize) {
    let ra = uf_find(parent, a);
    let rb = uf_find(parent, b);
    if ra != rb {
        if ra < rb {
            parent[rb] = ra;
        } else {
            parent[ra] = rb;
        }
    }
}

fn stamp_disc_net(cells: &mut [u16], w: usize, h: usize, cell: i64, p: (i64, i64), r: i64, net_id: u16) {
    if r <= 0 || net_id == 0 {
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
                cells[y * w + x] = net_id;
            }
        }
    }
}

/// Stamps an integer capsule corridor of half-width `hw` between `a` and `b` with `net_id`.
fn stamp_corridor_net(
    cells: &mut [u16],
    w: usize,
    h: usize,
    cell: i64,
    a: (i64, i64),
    b: (i64, i64),
    hw: i64,
    net_id: u16,
) {
    if hw <= 0 || net_id == 0 {
        return;
    }
    let min_x = a.0.min(b.0) - hw;
    let max_x = a.0.max(b.0) + hw;
    let min_y = a.1.min(b.1) - hw;
    let max_y = a.1.max(b.1) + hw;
    let x0 = (min_x.max(0) / cell) as usize;
    let y0 = (min_y.max(0) / cell) as usize;
    let x1 = ((max_x.max(0) / cell) as usize).min(w.saturating_sub(1));
    let y1 = ((max_y.max(0) / cell) as usize).min(h.saturating_sub(1));
    let abx = (b.0 - a.0) as i128;
    let aby = (b.1 - a.1) as i128;
    let ab2 = abx * abx + aby * aby;
    let hw2 = (hw as i128) * (hw as i128);
    for y in y0..=y1 {
        let cy = y as i64 * cell + cell / 2;
        for x in x0..=x1 {
            let cx = x as i64 * cell + cell / 2;
            let hit = if ab2 == 0 {
                dist_sq((cx, cy), a) <= hw2
            } else {
                let apx = (cx - a.0) as i128;
                let apy = (cy - a.1) as i128;
                let proj = (apx * abx + apy * aby).clamp(0, ab2);
                let t = proj * 1024 / ab2;
                let qx = a.0 + (abx * t / 1024) as i64;
                let qy = a.1 + (aby * t / 1024) as i64;
                dist_sq((cx, cy), (qx, qy)) <= hw2
            };
            if hit {
                cells[y * w + x] = net_id;
            }
        }
    }
}

fn stamp_residual(cells: &mut [u16], w: usize, h: usize, cell: i64, p: (i64, i64), r: i64) {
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
            if cells[y * w + x] != 0 {
                continue;
            }
            let cx = x as i64 * cell + cell / 2;
            let (dx, dy) = ((cx - p.0) as i128, (cy - p.1) as i128);
            if dx * dx + dy * dy <= rr {
                cells[y * w + x] = RESIDUAL_BIT;
            }
        }
    }
}

impl Skirmish {
    /// Phase 126: control-field rule of `army`, if its faction uses control fields.
    pub fn field_rule(&self, army: ArmyId) -> Option<crate::faction::ControlFieldRule> {
        self.armies
            .get(army as usize)
            .and_then(|a| self.catalog.factions.get(a.faction))
            .and_then(|f| f.mechanics().control_field)
    }

    /// Phase 126: control-field layer state, once any field faction or unit is in the game.
    pub fn fields(&self) -> Option<&FieldLayerState> {
        self.layers.as_deref().and_then(|l| l.fields.as_ref())
    }

    /// Ensures the control-field layer is allocated and marked dirty on spawn.
    pub(super) fn fields_note_spawn(&mut self, army: ArmyId, has_field_spec: bool) {
        if has_field_spec || self.field_rule(army).is_some() {
            if self.layers.is_none() {
                self.layers = Some(Box::new(LayerState::new(self.size)));
            }
            let l = self.layers.as_mut().unwrap();
            let fl = l.fields.get_or_insert_with(FieldLayerState::default);
            fl.dirty = true;
        }
    }

    /// Marks the control-field grids dirty (e.g. node stunned, enhanced, tethered, or killed).
    pub(super) fn fields_mark_dirty(&mut self) {
        if let Some(fl) = self.layers.as_mut().and_then(|l| l.fields.as_mut()) {
            fl.dirty = true;
        }
    }

    /// Raw grid cell value at `p` for `army` (`0` = uncovered, `1..=0x7FFF` = live net,
    /// `0x8000` = residual-only failover field).
    fn field_cell_raw(&self, army: ArmyId, p: (i64, i64)) -> u16 {
        let Some(l) = self.layers.as_deref() else { return 0 };
        let Some(fl) = l.fields.as_ref() else { return 0 };
        let Some(g) = fl.grids.get(&army) else { return 0 };
        if p.0 < 0 || p.1 < 0 {
            return 0;
        }
        let (x, y) = ((p.0 / l.cell) as usize, (p.1 / l.cell) as usize);
        if x < l.w && y < l.h { g.cells[y * l.w + x] } else { 0 }
    }

    /// Whether `p` is covered by `army`'s own control field (live or residual failover).
    pub fn in_own_field(&self, army: ArmyId, p: (i64, i64)) -> bool {
        self.field_cell_raw(army, p) != 0
    }

    /// Live network ID covering `p` for `army` (`0` = uncovered or residual-only).
    pub fn field_net_at(&self, army: ArmyId, p: (i64, i64)) -> u16 {
        self.field_cell_raw(army, p) & NET_MASK
    }

    /// Whether `army`'s live field touches the footprint box `centre ± half`.
    pub fn field_box_live(&self, army: ArmyId, centre: (i64, i64), half: (i64, i64)) -> bool {
        let Some(l) = self.layers.as_deref() else { return false };
        let Some(fl) = l.fields.as_ref() else { return false };
        let Some(g) = fl.grids.get(&army) else { return false };
        let c = l.cell;
        let x0 = ((centre.0 - half.0).max(0) / c) as usize;
        let y0 = ((centre.1 - half.1).max(0) / c) as usize;
        let x1 = (((centre.0 + half.0).max(0) / c) as usize).min(l.w.saturating_sub(1));
        let y1 = (((centre.1 + half.1).max(0) / c) as usize).min(l.h.saturating_sub(1));
        (y0..=y1).any(|y| (x0..=x1).any(|x| (g.cells[y * l.w + x] & NET_MASK) != 0))
    }

    /// Whether `army` may place a structure of `type_id` at `(x, y)` under control-field rules.
    /// Only structures with `FactionLayers.FieldBuild = true` (Factory Matrix, Phase Gate,
    /// Lattice Well, Overwatch) require field coverage.
    pub fn field_site_ok(
        &self,
        army: ArmyId,
        builder: Option<UnitId>,
        type_id: &str,
        x: i64,
        y: i64,
        potential: bool,
    ) -> bool {
        if self.field_rule(army).is_none() || self.scripting {
            return true;
        }
        let Some(t) = self.catalog.get(type_id) else {
            return true;
        };
        if !t.role.is_structure() || !t.ext.layer.field.field_build {
            return true;
        }
        let half = t.box_half();
        if self.field_box_live(army, (x, y), half) {
            return true;
        }
        // Also check direct distance against live unstunned nodes (covers tick-0 before first step).
        let near = |p: (i64, i64), r: i64| {
            let rr = (r + half.0.max(half.1)) as i128;
            dist_sq(p, (x, y)) <= rr * rr
        };
        for u in self.units.values() {
            if !u.alive || u.army != army || u.carried_by.is_some() || u.stunned > 0 {
                continue;
            }
            if let Some(ut) = self.catalog.get(&u.type_id) {
                let r = field_radius_of(ut, u);
                if r > 0 && near((u.pos.x, u.pos.y), r) {
                    return true;
                }
            }
        }
        if !potential {
            return false;
        }
        // Issue time: accept if the builder already has a field-projecting node queued nearby.
        if let Some(b) = builder.and_then(|b| self.units.get(&b)) {
            for o in &b.orders {
                if let UnitOrder::Build { unit_type, x: ox, y: oy } = o
                    && let Some(ot) = self.catalog.get(unit_type)
                    && ot.ext.layer.field.field_radius > 0
                    && near((*ox, *oy), ot.ext.layer.field.field_radius)
                {
                    return true;
                }
            }
        }
        false
    }

    /// Whether `viewer_army` (or an ally) detects stealthed / cloaked enemy units at `pos`
    /// through a live control field or a Listening Array's field-detect radius.
    pub fn field_detects(&self, viewer_army: ArmyId, pos: (i64, i64)) -> bool {
        let Some(fl) = self.fields() else {
            return false;
        };
        for (&army, _) in &fl.grids {
            if !self.are_allies(viewer_army, army) {
                continue;
            }
            if self.field_rule(army).is_some_and(|r| r.field_detect) && self.field_net_at(army, pos) != 0 {
                return true;
            }
        }
        // Listening Array widened field-detect radius.
        for u in self.units.values() {
            if !u.alive || u.carried_by.is_some() || u.stunned > 0 || !self.are_allies(viewer_army, u.army) {
                continue;
            }
            if let Some(t) = self.catalog.get(&u.type_id) {
                let r = t.ext.layer.field.detect_radius;
                if r > 0 && dist_sq((u.pos.x, u.pos.y), pos) <= (r as i128) * (r as i128) {
                    return true;
                }
            }
        }
        false
    }

    /// Whether unit `u` is currently unpowered outside its army's control field.
    pub fn is_unpowered(&self, u: &Unit) -> bool {
        u.lay.field.unpowered
    }

    /// Death hook: dying field nodes leave a residual failover field (default 5 s, or 15 s if
    /// an own Commander with the Redundancy enhancement is within 80 m or is the dying unit).
    pub(super) fn fields_on_deaths(&mut self, deaths: &[(ArmyId, (i64, i64), i64, u32)]) {
        if deaths.is_empty() || self.fields().is_none() {
            return;
        }
        // Pre-collect live Commanders with Redundancy (`residual_ticks > 0`).
        let red_acus: Vec<(ArmyId, (i64, i64), u32)> = self
            .units
            .values()
            .filter(|u| u.alive && u.enh.layer.field.residual_ticks > 0)
            .map(|u| (u.army, (u.pos.x, u.pos.y), u.enh.layer.field.residual_ticks))
            .collect();
        let mut add = Vec::new();
        for &(army, pos, r, own_red) in deaths {
            if r <= 0 {
                continue;
            }
            let base = self.field_rule(army).map(|x| x.residual_ticks).unwrap_or(50);
            let mut dur = base.max(own_red);
            for &(aa, ap, ar) in &red_acus {
                if aa == army && dist_sq(ap, pos) <= (80 * SCALE as i128).pow(2) {
                    dur = dur.max(ar);
                }
            }
            if dur > 0 {
                add.push(ResidualField { army, pos, r, remaining_ticks: dur });
            }
        }
        if let Some(fl) = self.layers.as_mut().and_then(|l| l.fields.as_mut()) {
            fl.residuals.extend(add);
            fl.dirty = true;
        }
    }

    /// Rebuilds all control-field grids, connected networks, tethers and supply tallies.
    pub(super) fn rebuild_field_grids(&mut self) {
        let Some((cell, w, h)) = self.layers.as_deref().map(|l| (l.cell, l.w, l.h)) else {
            return;
        };
        if self.fields().is_none() {
            return;
        }

        // Collect all armies that need a grid: any ControlField army, or any army with a live
        // field source or residual patch.
        let mut armies: BTreeSet<ArmyId> = BTreeSet::new();
        for a in &self.armies {
            if self.field_rule(a.id).is_some() {
                armies.insert(a.id);
            }
        }
        let residuals = self.fields().unwrap().residuals.clone();
        for r in &residuals {
            armies.insert(r.army);
        }

        // Collect primary field sources, relay candidates, tether projectors and source snapshot
        // in strictly ascending UnitId order.
        struct Source {
            id: UnitId,
            army: ArmyId,
            pos: (i64, i64),
            r: i64,
            supply: i32,
            is_commander: bool,
            is_relay: bool,
        }
        let mut primaries: Vec<Source> = Vec::new();
        let mut relays: Vec<(UnitId, ArmyId, (i64, i64), i64)> = Vec::new();
        let mut projectors: Vec<(UnitId, ArmyId, (i64, i64), i64, i64, Option<UnitId>)> = Vec::new();
        let mut source_snap: Vec<(UnitId, i64, i64, i64, bool)> = Vec::new();

        for u in self.units.values() {
            if !u.alive || u.carried_by.is_some() {
                continue;
            }
            let Some(t) = self.catalog.get(&u.type_id) else { continue };
            let r = field_radius_of(t, u);
            let relay = t.ext.layer.field.relay_extend;
            if r > 0 {
                armies.insert(u.army);
                source_snap.push((u.id, u.pos.x / cell, u.pos.y / cell, r, u.stunned > 0));
                if u.stunned == 0 {
                    primaries.push(Source {
                        id: u.id,
                        army: u.army,
                        pos: (u.pos.x, u.pos.y),
                        r,
                        supply: field_supply_of(t, u),
                        is_commander: u.role == Role::Commander,
                        is_relay: false,
                    });
                }
            } else if relay > 0 {
                source_snap.push((u.id, u.pos.x / cell, u.pos.y / cell, relay, u.stunned > 0));
                if u.stunned == 0 {
                    relays.push((u.id, u.army, (u.pos.x, u.pos.y), relay));
                }
            }
            if let Some((trng, thw)) = t.ext.layer.field.tether
                && u.stunned == 0
            {
                projectors.push((u.id, u.army, (u.pos.x, u.pos.y), trng, thw, u.lay.field.tether_explicit));
            }
        }

        let mut new_grids: BTreeMap<ArmyId, ArmyFieldGrid> = BTreeMap::new();
        let mut all_tethers: Vec<TetherLink> = Vec::new();
        let mut active_tether_targets: BTreeMap<UnitId, Option<UnitId>> = BTreeMap::new();

        for army in armies {
            let mut srcs: Vec<Source> = Vec::new();
            for s in &primaries {
                if s.army == army {
                    srcs.push(Source {
                        id: s.id,
                        army: s.army,
                        pos: s.pos,
                        r: s.r,
                        supply: s.supply,
                        is_commander: s.is_commander,
                        is_relay: false,
                    });
                }
            }
            let n_primary = srcs.len();
            // Activate Relay Drones standing inside any live primary source (stack 1: relays do
            // not activate other relays).
            let mut relay_edges: Vec<(usize, usize)> = Vec::new();
            for &(rid, rarmy, rpos, rr) in &relays {
                if rarmy != army {
                    continue;
                }
                let mut parent_idx = None;
                for (pi, ps) in srcs.iter().take(n_primary).enumerate() {
                    if dist_sq(rpos, ps.pos) <= (ps.r as i128) * (ps.r as i128) {
                        parent_idx = Some(pi);
                        break;
                    }
                }
                if let Some(pi) = parent_idx {
                    let ri = srcs.len();
                    srcs.push(Source {
                        id: rid,
                        army,
                        pos: rpos,
                        r: rr,
                        supply: 0,
                        is_commander: false,
                        is_relay: true,
                    });
                    relay_edges.push((ri, pi));
                }
            }

            let n = srcs.len();
            let mut parent: Vec<usize> = (0..n).collect();
            for (ri, pi) in relay_edges {
                uf_union(&mut parent, ri, pi);
            }
            // Pairwise overlap/touch edges among sources (relay only links to primary or
            // overlapping primaries).
            for i in 0..n {
                for j in (i + 1)..n {
                    if srcs[i].is_relay && srcs[j].is_relay {
                        continue;
                    }
                    let sum = (srcs[i].r + srcs[j].r) as i128;
                    if dist_sq(srcs[i].pos, srcs[j].pos) <= sum * sum {
                        uf_union(&mut parent, i, j);
                    }
                }
            }

            // Resolve Conduit tethers for this army: unify components and record corridors.
            let mut army_tethers: Vec<(usize, usize, i64)> = Vec::new();
            for &(pid, parmy, ppos, trng, thw, explicit) in &projectors {
                if parmy != army {
                    continue;
                }
                let Some(pi) = srcs.iter().position(|s| s.id == pid) else {
                    active_tether_targets.insert(pid, None);
                    continue;
                };
                let trng2 = (trng as i128) * (trng as i128);
                let chosen = explicit
                    .and_then(|tid| {
                        srcs.iter()
                            .enumerate()
                            .take(n_primary)
                            .find(|&(idx, s)| {
                                idx != pi && s.id == tid && dist_sq(ppos, s.pos) <= trng2
                            })
                            .map(|(idx, _)| idx)
                    })
                    .or_else(|| {
                        // Auto-tether: nearest friendly primary node in a DIFFERENT network.
                        let root_p = uf_find(&mut parent, pi);
                        let mut best: Option<(i128, UnitId, usize)> = None;
                        for (idx, s) in srcs.iter().enumerate().take(n_primary) {
                            if idx == pi {
                                continue;
                            }
                            let d2 = dist_sq(ppos, s.pos);
                            if d2 > trng2 {
                                continue;
                            }
                            if uf_find(&mut parent, idx) == root_p {
                                continue;
                            }
                            if best.is_none_or(|(bd, bid, _)| (d2, s.id) < (bd, bid)) {
                                best = Some((d2, s.id, idx));
                            }
                        }
                        best.map(|(_, _, idx)| idx)
                    });
                if let Some(ti) = chosen {
                    uf_union(&mut parent, pi, ti);
                    army_tethers.push((pi, ti, thw));
                    active_tether_targets.insert(pid, Some(srcs[ti].id));
                } else {
                    active_tether_targets.insert(pid, None);
                }
            }

            // Canonical network IDs (1..=K) ordered by lowest UnitId in each component.
            let mut root_to_net: BTreeMap<usize, u16> = BTreeMap::new();
            let mut comp_min_id: BTreeMap<usize, UnitId> = BTreeMap::new();
            for i in 0..n {
                let r = uf_find(&mut parent, i);
                comp_min_id.entry(r).and_modify(|m| *m = (*m).min(srcs[i].id)).or_insert(srcs[i].id);
            }
            let mut ordered_roots: Vec<(UnitId, usize)> = comp_min_id.into_iter().map(|(r, m)| (m, r)).collect();
            ordered_roots.sort_unstable();
            for (k, (_, r)) in ordered_roots.into_iter().enumerate() {
                root_to_net.insert(r, (k + 1).min(NET_MASK as usize) as u16);
            }

            let mut cells = vec![0u16; w * h];
            let mut net_caps: BTreeMap<u16, i32> = BTreeMap::new();
            let mut cmd_net: u16 = 0;

            for (i, s) in srcs.iter().enumerate() {
                let net_id = root_to_net[&uf_find(&mut parent, i)];
                stamp_disc_net(&mut cells, w, h, cell, s.pos, s.r, net_id);
                *net_caps.entry(net_id).or_insert(0) += s.supply;
                if s.is_commander && cmd_net == 0 {
                    cmd_net = net_id;
                }
            }
            for (pi, ti, thw) in army_tethers {
                let net_id = root_to_net[&uf_find(&mut parent, pi)];
                stamp_corridor_net(&mut cells, w, h, cell, srcs[pi].pos, srcs[ti].pos, thw, net_id);
                all_tethers.push(TetherLink {
                    army,
                    from_unit: srcs[pi].id,
                    to_unit: srcs[ti].id,
                    from_pos: srcs[pi].pos,
                    to_pos: srcs[ti].pos,
                    half_width: thw,
                    net_id,
                });
            }
            for r in residuals.iter().filter(|r| r.army == army) {
                stamp_residual(&mut cells, w, h, cell, r.pos, r.r);
            }

            let primary_net = if cmd_net != 0 {
                cmd_net
            } else {
                net_caps
                    .iter()
                    .max_by_key(|&(&nid, &cap)| (cap, std::cmp::Reverse(nid)))
                    .map(|(&nid, _)| nid)
                    .unwrap_or(0)
            };

            // Tally drone supply usage per live network.
            let mut net_used: BTreeMap<u16, i32> = BTreeMap::new();
            for u in self.units.values() {
                if !u.alive || u.army != army || u.carried_by.is_some() {
                    continue;
                }
                let Some(t) = self.catalog.get(&u.type_id) else { continue };
                let cost = t.ext.layer.field.supply_cost;
                if cost <= 0 {
                    continue;
                }
                if u.pos.x >= 0 && u.pos.y >= 0 {
                    let (gx, gy) = ((u.pos.x / cell) as usize, (u.pos.y / cell) as usize);
                    if gx < w && gy < h {
                        let nid = cells[gy * w + gx] & NET_MASK;
                        if nid != 0 {
                            *net_used.entry(nid).or_insert(0) += cost;
                        }
                    }
                }
            }

            let networks: Vec<NetSupply> = net_caps
                .into_iter()
                .map(|(nid, cap)| NetSupply {
                    net_id: nid,
                    used: net_used.get(&nid).copied().unwrap_or(0),
                    cap,
                    primary: nid == primary_net,
                })
                .collect();

            new_grids.insert(army, ArmyFieldGrid { cells, primary_net, networks });
        }

        // Write active tether targets onto projectors (clear dead/stunned projectors too).
        let proj_ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| u.lay.field.tether_target.is_some() || active_tether_targets.contains_key(&u.id))
            .map(|u| u.id)
            .collect();
        for pid in proj_ids {
            let tgt = active_tether_targets.get(&pid).copied().flatten();
            let clear_exp = self
                .units
                .get(&pid)
                .and_then(|u| u.lay.field.tether_explicit)
                .is_some_and(|exp| !self.units.get(&exp).is_some_and(|t| t.alive));
            if let Some(u) = self.units.get_mut(&pid) {
                u.lay.field.tether_target = tgt;
                if clear_exp {
                    u.lay.field.tether_explicit = None;
                }
            }
        }

        if let Some(fl) = self.layers.as_mut().and_then(|l| l.fields.as_mut()) {
            fl.grids = new_grids;
            fl.tethers = all_tethers;
            fl.last_sources = source_snap;
            fl.dirty = false;
        }
    }

    /// Cheap O(units) pass refreshing each field-dependent unit's `unpowered`, `net_id`,
    /// `in_residual`, and `overcap` flags from the current control-field grids.
    /// Called at `step_fields` AND right after `step_movement` so a drone leaving a field
    /// loses power immediately on the same tick and stops within 1 tick.
    pub(super) fn refresh_drone_power(&mut self) {
        if self.fields().is_none() {
            return;
        }
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for id in ids {
            let (army, pos, needs, interesting) = {
                let u = &self.units[&id];
                if !u.alive {
                    continue;
                }
                let Some(t) = self.catalog.get(&u.type_id) else { continue };
                let f = &t.ext.layer.field;
                let inter = f.needs_field
                    || f.field_radius > 0
                    || f.phase_gate
                    || f.lattice_well.is_some()
                    || u.lay.field.unpowered
                    || u.lay.field.net_id != 0;
                (u.army, (u.pos.x, u.pos.y), f.needs_field, inter)
            };
            if !interesting {
                continue;
            }
            let raw = self.field_cell_raw(army, pos);
            let live_net = raw & NET_MASK;
            let is_residual = (raw & RESIDUAL_BIT) != 0;
            let covered = live_net != 0 || is_residual;
            let overcap = if needs && live_net != 0 {
                self.fields()
                    .and_then(|fl| fl.grids.get(&army))
                    .is_some_and(|g| g.is_overcap(live_net))
            } else {
                false
            };
            let u = self.units.get_mut(&id).unwrap();
            u.lay.field.net_id = live_net;
            u.lay.field.in_residual = live_net == 0 && is_residual;
            if needs && u.carried_by.is_none() {
                u.lay.field.unpowered = !covered;
                u.lay.field.overcap = overcap;
                if covered {
                    u.lay.field.decay_ticks = 0;
                }
            } else {
                u.lay.field.unpowered = false;
                u.lay.field.overcap = false;
                u.lay.field.decay_ticks = 0;
            }
        }
    }

    /// Per-tick control-field pass: residual failover timers, grid rebuilds, out-of-field
    /// drone decay, and periodic combat drone spawners (Swarm Mother / Kernel Swarm Core).
    pub(super) fn step_fields(&mut self) {
        let Some((cell, mut dirty)) = self
            .layers
            .as_deref()
            .and_then(|l| l.fields.as_ref().map(|fl| (l.cell, fl.dirty)))
        else {
            return;
        };

        // 1. Tick down residual failover fields.
        if let Some(fl) = self.layers.as_mut().and_then(|l| l.fields.as_mut()) {
            let before = fl.residuals.len();
            for r in &mut fl.residuals {
                r.remaining_ticks = r.remaining_ticks.saturating_sub(1);
            }
            fl.residuals.retain(|r| r.remaining_ticks > 0);
            if fl.residuals.len() != before {
                dirty = true;
            }
        }

        // 2. Check if periodic cadence hit or any node moved across cells / changed stun / radius.
        let min_cadence = self
            .armies
            .iter()
            .filter_map(|a| self.field_rule(a.id).map(|r| r.update_ticks))
            .min()
            .unwrap_or(5)
            .max(1);
        let periodic = self.tick == 1 || self.tick.is_multiple_of(min_cadence);
        if !dirty && !periodic {
            let prev = &self.fields().unwrap().last_sources;
            let mut idx = 0usize;
            for u in self.units.values() {
                if !u.alive || u.carried_by.is_some() {
                    continue;
                }
                let Some(t) = self.catalog.get(&u.type_id) else { continue };
                let r = field_radius_of(t, u).max(t.ext.layer.field.relay_extend);
                if r > 0 {
                    let cur = (u.id, u.pos.x / cell, u.pos.y / cell, r, u.stunned > 0);
                    if prev.get(idx) != Some(&cur) {
                        dirty = true;
                        break;
                    }
                    idx += 1;
                }
            }
            if idx != prev.len() {
                dirty = true;
            }
        }

        if dirty || periodic {
            self.rebuild_field_grids();
        }
        self.refresh_drone_power();

        // 3. Out-of-field drone decay (1 % max HP/s = DecayPermille / 1000 every TICK_HZ ticks).
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for &id in &ids {
            let (army, decay, unpowered) = {
                let u = &self.units[&id];
                if !u.alive || !u.lay.field.unpowered || u.carried_by.is_some() {
                    continue;
                }
                let Some(t) = self.catalog.get(&u.type_id) else { continue };
                (u.army, t.ext.layer.field.field_decay, u.lay.field.unpowered)
            };
            if !decay || !unpowered {
                continue;
            }
            let permille = self.field_rule(army).map(|r| r.decay_permille).unwrap_or(10);
            if permille <= 0 {
                continue;
            }
            let u = self.units.get_mut(&id).unwrap();
            u.lay.field.decay_ticks += 1;
            if u64::from(u.lay.field.decay_ticks) >= TICK_HZ {
                u.lay.field.decay_ticks = 0;
                if !u.invulnerable {
                    let dmg = ((u.max_hp as i128) * (permille as i128) / 1_000).max(1) as i64;
                    combat::apply_hit(&mut u.hp, dmg);
                }
            }
        }

        // 4. Periodic drone spawners (Swarm Mother, Kernel Swarm Core).
        let mut to_spawn: Vec<(UnitId, ArmyId, String, (i64, i64))> = Vec::new();
        for &id in &ids {
            let (army, pos, spec) = {
                let u = &self.units[&id];
                if !u.alive || u.carried_by.is_some() || u.stunned > 0 || u.lay.field.unpowered {
                    continue;
                }
                let Some(t) = self.catalog.get(&u.type_id) else { continue };
                let Some(sp) = spawner_of(t, u).cloned() else { continue };
                (u.army, (u.pos.x, u.pos.y), sp)
            };
            let alive_children: Vec<UnitId> = self.units[&id]
                .lay
                .field
                .spawned
                .iter()
                .copied()
                .filter(|cid| self.units.get(cid).is_some_and(|c| c.alive))
                .collect();
            let u = self.units.get_mut(&id).unwrap();
            u.lay.field.spawned = alive_children;
            if u.lay.field.spawn_cd > 0 {
                u.lay.field.spawn_cd -= 1;
                continue;
            }
            if (u.lay.field.spawned.len() as u32) >= spec.max_alive {
                continue;
            }
            let a = &mut self.armies[army as usize];
            if a.energy < spec.energy_cost {
                continue;
            }
            a.energy -= spec.energy_cost;
            u.lay.field.spawn_cd = spec.period_ticks;
            to_spawn.push((id, army, spec.unit, pos));
        }
        for (parent_id, army, unit_type, pos) in to_spawn {
            let spot = self.clamp_to_map(pos.0 + 2 * SCALE, pos.1 + 2 * SCALE);
            if let Some(cid) = self.spawn_unit(army, &unit_type, spot) {
                let free = self.walkable_near(cid, spot);
                if let Some(cu) = self.units.get_mut(&cid) {
                    cu.pos = Vec2 { x: free.0, y: free.1 };
                }
                if let Some(pu) = self.units.get_mut(&parent_id) {
                    pu.lay.field.spawned.push(cid);
                }
            }
        }
    }

    /// Lattice Well energy-to-mass conversion (called at the end of `step_income`).
    /// Wells only operate while inside their army's primary live network; they stop cleanly
    /// if outside the field or if the network splits into disconnected pieces.
    pub(super) fn step_wells(&mut self) {
        if self.fields().is_none() {
            return;
        }
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for id in ids {
            let (army, well, net_id) = {
                let u = &self.units[&id];
                if !u.alive || u.stunned > 0 {
                    if u.lay.field.well_online {
                        if let Some(um) = self.units.get_mut(&id) {
                            um.lay.field.well_online = false;
                        }
                    }
                    continue;
                }
                let Some(t) = self.catalog.get(&u.type_id) else { continue };
                let Some(well) = t.ext.layer.field.lattice_well else { continue };
                (u.army, well, u.lay.field.net_id)
            };
            let primary = self
                .fields()
                .and_then(|fl| fl.grids.get(&army))
                .map(|g| g.primary_net)
                .unwrap_or(0);
            let in_primary = net_id != 0 && net_id == primary;
            if !in_primary {
                self.units.get_mut(&id).unwrap().lay.field.well_online = false;
                continue;
            }
            let (e_need, m_out) = well;
            let a = &mut self.armies[army as usize];
            if a.energy <= 0 || e_need <= 0 {
                self.units.get_mut(&id).unwrap().lay.field.well_online = false;
                continue;
            }
            let (e_spent, m_gain) = if a.energy >= e_need {
                (e_need, m_out)
            } else {
                (a.energy, ((m_out as i128) * (a.energy as i128) / (e_need as i128)) as i64)
            };
            a.energy = (a.energy - e_spent).max(0);
            a.mass = (a.mass + m_gain).min(a.mass_cap.max(a.mass));
            a.income_energy -= e_spent;
            a.income_mass += m_gain;
            self.units.get_mut(&id).unwrap().lay.field.well_online = m_gain > 0;
        }
    }

    /// `Command::GateTransit`: orders eligible mobile units (T1–T3, non-naval) to transit
    /// from `from_gate` to `to_gate` (both own Phase Gates in the same live network).
    pub(super) fn apply_gate_transit(
        &mut self,
        army: ArmyId,
        units: &[UnitId],
        from_gate: UnitId,
        to_gate: UnitId,
        queue: bool,
    ) -> bool {
        if from_gate == to_gate {
            return false;
        }
        let valid_gate = |gid: UnitId| {
            self.units.get(&gid).is_some_and(|g| {
                g.alive
                    && g.army == army
                    && self.catalog.get(&g.type_id).is_some_and(|t| t.ext.layer.field.phase_gate)
            })
        };
        if !valid_gate(from_gate) || !valid_gate(to_gate) {
            return false;
        }
        let mut any = false;
        for &id in units {
            let ok = self.units.get(&id).is_some_and(|u| {
                u.alive
                    && u.army == army
                    && u.speed > 0
                    && !u.role.is_structure()
                    && u.role != Role::Experimental
                    && u.tier <= 3
                    && u.domain != NavDomain::Naval
                    && u.carried_by.is_none()
            });
            if !ok {
                continue;
            }
            self.push_order(id, UnitOrder::GateTransit { from_gate, to_gate }, queue);
            any = true;
        }
        any
    }

    /// `Command::TetherNode`: orders a Conduit experimental (`NetworkTether`) to tether to a
    /// friendly node within range.
    pub(super) fn apply_tether_node(&mut self, army: ArmyId, unit: UnitId, target: UnitId) -> bool {
        if unit == target {
            return false;
        }
        let valid_src = self.units.get(&unit).is_some_and(|u| {
            u.alive
                && u.army == army
                && self.catalog.get(&u.type_id).is_some_and(|t| t.ext.layer.field.tether.is_some())
        });
        let valid_dst = self.units.get(&target).is_some_and(|t| {
            t.alive
                && t.army == army
                && self.catalog.get(&t.type_id).is_some_and(|ut| field_radius_of(ut, t) > 0)
        });
        if !valid_src || !valid_dst {
            return false;
        }
        self.units.get_mut(&unit).unwrap().lay.field.tether_explicit = Some(target);
        self.fields_mark_dirty();
        true
    }

    /// Per-tick Phase Gate cooldowns, charging and deterministic instant warp (ascending `UnitId`).
    pub(super) fn step_gates(&mut self) {
        if self.fields().is_none() {
            return;
        }
        // 1. Decrement gate cooldowns.
        for u in self.units.values_mut() {
            if u.alive && u.lay.field.gate_cooldown > 0 {
                u.lay.field.gate_cooldown -= 1;
            }
        }

        // 2. Charge and execute GateTransit orders in ascending UnitId order.
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        let mut gate_busy: BTreeSet<UnitId> = BTreeSet::new();
        for id in ids {
            let order = self.units.get(&id).and_then(|u| u.alive.then(|| u.orders.front().cloned()).flatten());
            let Some(UnitOrder::GateTransit { from_gate, to_gate }) = order else {
                if let Some(u) = self.units.get_mut(&id)
                    && u.lay.field.gate_charge > 0
                {
                    u.lay.field.gate_charge = 0;
                }
                continue;
            };
            let (army, upos, urad, utier, ualt, cost_e, charge_now, stunned, carried) = {
                let u = &self.units[&id];
                let ce = self.catalog.get(&u.type_id).map(|t| t.cost_energy).unwrap_or(0);
                (
                    u.army,
                    (u.pos.x, u.pos.y),
                    u.radius,
                    u.tier,
                    u.altitude,
                    ce,
                    u.lay.field.gate_charge,
                    u.stunned > 0,
                    u.carried_by.is_some(),
                )
            };
            if utier > 3 || carried {
                let u = self.units.get_mut(&id).unwrap();
                u.orders.pop_front();
                u.lay.field.gate_charge = 0;
                continue;
            }
            let gate_info = |gid: UnitId| {
                self.units.get(&gid).filter(|g| {
                    g.alive
                        && g.army == army
                        && self.catalog.get(&g.type_id).is_some_and(|t| t.ext.layer.field.phase_gate)
                }).map(|g| ((g.pos.x, g.pos.y), g.radius, g.half_extents, g.stunned > 0, g.lay.field.gate_cooldown, g.lay.field.net_id))
            };
            let (Some((fpos, frad, _, fstun, fcd, fnet)), Some((tpos, trad, thalf, tstun, _, tnet))) =
                (gate_info(from_gate), gate_info(to_gate))
            else {
                let u = self.units.get_mut(&id).unwrap();
                u.orders.pop_front();
                u.lay.field.gate_charge = 0;
                continue;
            };
            if stunned {
                continue;
            }
            let reach = (frad + urad + 4 * SCALE) as i128;
            if dist_sq(upos, fpos) > reach * reach {
                if charge_now > 0 {
                    self.units.get_mut(&id).unwrap().lay.field.gate_charge = 0;
                }
                continue;
            }
            // Must be connected in the SAME live network and unstunned.
            if fstun || tstun || fnet == 0 || fnet != tnet {
                if charge_now > 0 {
                    self.units.get_mut(&id).unwrap().lay.field.gate_charge = 0;
                }
                continue;
            }
            if fcd > 0 || gate_busy.contains(&from_gate) {
                continue;
            }
            gate_busy.insert(from_gate);

            let rule = self.field_rule(army).unwrap_or_default();
            let ticks = rule.gate_charge_ticks.max(1) as i64;
            let total_e = cost_e * rule.gate_energy_pct / 100;
            let p = i64::from(charge_now);
            let step_e = total_e * (p + 1) / ticks - total_e * p / ticks;
            let a = &mut self.armies[army as usize];
            if step_e > 0 && a.energy < step_e {
                continue;
            }
            a.energy -= step_e.max(0);

            let next_charge = charge_now + 1;
            if i64::from(next_charge) < ticks {
                self.units.get_mut(&id).unwrap().lay.field.gate_charge = next_charge;
                continue;
            }

            // Transit completes: instant deterministic warp to open cell beside destination gate.
            let exit = (tpos.0, (tpos.1 + thalf.1.max(trad) + urad + 2 * SCALE).min(self.size.1));
            let dest = self.walkable_near(id, exit);
            let from = (upos.0, upos.1, ualt);
            let to = (dest.0, dest.1, ualt);
            {
                let u = self.units.get_mut(&id).unwrap();
                u.orders.pop_front();
                u.lay.field.gate_charge = 0;
                u.pos = Vec2 { x: dest.0, y: dest.1 };
                u.path.clear();
                u.path_goal = None;
                u.path_snap = None;
                u.cur_speed = 0;
                u.moving = false;
            }
            let tier_idx = (utier.clamp(1, 3) - 1) as usize;
            if let Some(fg) = self.units.get_mut(&from_gate) {
                fg.lay.field.gate_cooldown = rule.gate_cooldown_ticks[tier_idx];
            }
            self.emit_event(SimEvent::Teleported { from, to, army });
        }
    }

    /// Bastion Drone node-damage redirect: if `target_id` is a live field node, finds the
    /// nearest live unstunned friendly unit with `NodeRedirect` within radius (ascending ID
    /// tie-break) and returns `Some((protector_id, redirected_damage))`.
    pub(super) fn node_damage_redirect(&self, target_id: UnitId, damage: i64) -> Option<(UnitId, i64)> {
        if self.fields().is_none() || damage <= 1 {
            return None;
        }
        let target = self.units.get(&target_id)?;
        let tt = self.catalog.get(&target.type_id)?;
        if field_radius_of(tt, target) <= 0 {
            return None;
        }
        let tp = (target.pos.x, target.pos.y);
        let army = target.army;
        let mut best: Option<(i128, UnitId, i64)> = None;
        for u in self.units.values() {
            if u.id == target_id || !u.alive || u.army != army || u.carried_by.is_some() || u.stunned > 0 || u.hp <= 1
            {
                continue;
            }
            let Some(ut) = self.catalog.get(&u.type_id) else { continue };
            let Some((rad, pct)) = ut.ext.layer.field.node_redirect else { continue };
            if u.lay.field.unpowered {
                continue;
            }
            let d2 = dist_sq((u.pos.x, u.pos.y), tp);
            if d2 <= (rad as i128) * (rad as i128) && best.is_none_or(|(bd, bid, _)| (d2, u.id) < (bd, bid)) {
                best = Some((d2, u.id, pct));
            }
        }
        best.map(|(_, pid, pct)| (pid, (damage * pct / 100).max(1)))
    }

    /// Concise HUD readout for a control-field army (total supply across networks + warnings).
    pub fn field_hud_line(&self, army: ArmyId) -> Option<String> {
        let fl = self.fields()?;
        let g = fl.grids.get(&army)?;
        if self.field_rule(army).is_none() {
            return None;
        }
        let used: i32 = g.networks.iter().map(|n| n.used).sum();
        let cap: i32 = g.networks.iter().map(|n| n.cap).sum();
        let overcap = g.networks.iter().any(|n| n.used > n.cap);
        let unpowered = self
            .units
            .values()
            .filter(|u| u.alive && u.army == army && u.lay.field.unpowered && !u.role.is_structure())
            .count();
        let split = g.networks.len() > 1;
        let mut s = format!("NET {used}/{cap}");
        if overcap {
            s.push_str(" OVERCAP");
        }
        if split {
            s.push_str(&format!(" ({} NETS)", g.networks.len()));
        }
        if unpowered > 0 {
            s.push_str(&format!(" | {unpowered} OFFLINE"));
        }
        Some(s)
    }
}
