//! Phase 62 client-side responsiveness & order feedback.
//!
//! Strictly render/UI-only: never mutates [`Skirmish`] simulation state, never touches
//! golden hashes, `RULES_VERSION`, or `PROTOCOL_VERSION`.
//!
//! Tracks locally issued orders synchronously at input time so the issuing client sees
//! immediate feedback on the very next frame — both in single-player (before the next
//! 10 Hz sim tick) and in lockstep multiplayer (across 2–8 turns of `input_delay`):
//!
//! - Animated world-space order markers (Move, Attack, AttackMove, Patrol, Build, Reclaim,
//!   Repair, Assist, Guard, Rally, Unload, Ferry, Load, Dock, Overcharge, LaunchMissile, Stop).
//! - Queued-order paths combining committed `Unit::orders` with in-flight pending orders
//!   (strided cleanly for large selections up to 2,000+ units so ordering never hitches).
//! - Persistent build ghosts that appear on frame 0 and remain visible until a builder
//!   actually starts the site (`Unit::build` active) or the order is cancelled/overridden.
//!   Exposed via [`PendingOrderTracker::persistent_build_ghosts`] so any ghost renderer
//!   (including Phase 60's rectangular footprints) can read it without merge conflicts.
//! - Monotonic [`PendingAck`] queue for instant unit acknowledgement sounds (`audio_play`).
//! - [`LatencyProbe`] for `--latency-probe` input→screen latency instrumentation.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::time::Instant;

use crate::flowfield::NavDomain;
use crate::play::{PlaySession, append_beam, append_box_outline, append_ring, sample_terrain_y};
use crate::profiler;
use crate::scene::GpuVertex;
use crate::scmap::ScMap;
use crate::sim::SCALE;
use crate::skirmish::{ArmyId, Command, RectBox, Role, Skirmish, UnitId, UnitOrder};

/// Maximum animated order markers active at once.
const MAX_MARKERS: usize = 64;
/// Default lifetime of an order confirmation marker (seconds).
const MARKER_LIFETIME_SECS: f64 = 0.85;
/// Maximum in-flight pending group orders retained before pruning oldest.
const MAX_PENDING_ORDERS: usize = 128;
/// Maximum in-flight build orders retained before pruning oldest.
const MAX_PENDING_BUILDS: usize = 128;
/// Maximum recent acknowledgement events retained in the ring buffer.
const MAX_ACKS: usize = 32;
/// Safety upper bound (sim ticks) before an unconfirmed lockstep order expires.
const MAX_LOCKSTEP_PENDING_TICKS: u64 = 48;
/// Safety wall-clock timeout (seconds) for an unconfirmed lockstep order.
const MAX_LOCKSTEP_PENDING_SECS: f64 = 6.0;
/// Cap on simultaneously rendered unit order-path chains so 2,000 selected units never hitch.
const MAX_PATH_UNITS: usize = 64;
/// Maximum unit IDs inspected when selecting the lead unit for an acknowledgement voice.
const MAX_ACK_UNIT_SCAN: usize = 32;
/// 60 fps frame budget in milliseconds (used to report frame-equivalent latency).
pub const FRAME_BUDGET_60FPS_MS: f64 = 1000.0 / 60.0;

/// Visual/audio category of a locally issued order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrderFeedbackKind {
    Move,
    AttackMove,
    Attack,
    AttackGround,
    Patrol,
    Build,
    Reclaim,
    Repair,
    Assist,
    Guard,
    Stop,
    Rally,
    Load,
    Unload,
    Dock,
    Ferry,
    Overcharge,
    LaunchMissile,
    Upgrade,
    Enhance,
    Produce,
    CancelProduce,
    Toggle,
    MoveWaypoint,
    Ping,
}

impl OrderFeedbackKind {
    /// RGBA overlay tint for order markers and pending paths.
    pub fn color(self) -> [f32; 4] {
        match self {
            Self::Move | Self::MoveWaypoint => [0.25, 0.96, 0.46, 0.45],
            Self::AttackMove => [1.00, 0.56, 0.16, 0.48],
            Self::Attack | Self::Overcharge | Self::LaunchMissile => [1.00, 0.24, 0.22, 0.55],
            Self::AttackGround => [1.00, 0.44, 0.14, 0.50],
            Self::Patrol => [0.36, 0.72, 1.00, 0.45],
            Self::Build | Self::Upgrade | Self::Enhance => [0.30, 0.94, 0.86, 0.46],
            Self::Reclaim => [0.26, 0.92, 0.78, 0.45],
            Self::Repair | Self::Assist => [0.32, 0.78, 1.00, 0.45],
            Self::Guard => [0.46, 1.00, 0.56, 0.45],
            Self::Rally | Self::Dock => [0.30, 0.86, 1.00, 0.45],
            Self::Load | Self::Unload | Self::Ferry => [0.92, 0.84, 0.30, 0.46],
            Self::Stop => [0.95, 0.42, 0.36, 0.42],
            Self::Produce | Self::CancelProduce | Self::Toggle | Self::Ping => [0.85, 0.92, 1.00, 0.40],
        }
    }

    pub fn is_hostile(self) -> bool {
        matches!(self, Self::Attack | Self::AttackMove | Self::AttackGround | Self::Overcharge | Self::LaunchMissile)
    }

    /// Phase 173: per-order marker shape (colour alone is not enough).
    pub fn marker_shape(self) -> MarkerShape {
        match self {
            Self::Attack | Self::AttackMove | Self::AttackGround | Self::Overcharge | Self::LaunchMissile => {
                MarkerShape::Cross
            }
            Self::Patrol => MarkerShape::Diamond,
            Self::Build | Self::Upgrade | Self::Enhance => MarkerShape::Square,
            Self::Stop => MarkerShape::Bar,
            _ => MarkerShape::Ring,
        }
    }
}

/// Phase 173: marker silhouette per order type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerShape {
    Ring,
    Cross,
    Diamond,
    Square,
    Bar,
}

/// Animated world-space marker spawned immediately when an order is issued.
#[derive(Debug, Clone, PartialEq)]
pub struct OrderMarker {
    pub seq: u64,
    pub kind: OrderFeedbackKind,
    pub x: i64,
    pub y: i64,
    pub target_unit: Option<UnitId>,
    pub created_at: f64,
    pub duration: f64,
}

/// Persistent client-side build ghost entry (exposed for any ghost renderer to draw).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingBuildGhost {
    pub builder: UnitId,
    pub unit_type: String,
    pub x: i64,
    pub y: i64,
    /// `true` while the `Command::Build` is still in-flight (not yet reflected in `Unit::orders`).
    pub in_flight: bool,
}

/// Lead unit metadata captured synchronously on order issue for unit acknowledgement audio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckUnitInfo {
    pub type_id: String,
    pub role: Role,
    pub domain: NavDomain,
    pub tier: u8,
}

/// Immediate local acknowledgement event consumed by [`crate::audio_play`].
#[derive(Debug, Clone, PartialEq)]
pub struct PendingAck {
    pub seq: u64,
    pub army: ArmyId,
    pub kind: OrderFeedbackKind,
    pub lead_unit: Option<AckUnitInfo>,
    pub world_pos: Option<(i64, i64)>,
    pub load_onto_full: bool,
}

#[derive(Debug, Clone)]
struct InFlightBuild {
    builder: UnitId,
    unit_type: String,
    x: i64,
    y: i64,
    issued_tick: u64,
    issued_at: f64,
}

#[derive(Debug, Clone)]
enum PendingTarget {
    Point(i64, i64),
    Unit(UnitId),
    Ferry {
        from: (i64, i64),
        to: (i64, i64),
    },
    MoveWaypoint {
        index: u32,
        x: i64,
        y: i64,
    },
    Rally {
        x: i64,
        y: i64,
    },
    /// Formation drag: one slot per unit, parallel to the order's sorted `units`.
    Formation(Vec<(i64, i64)>),
    Stop,
}

#[derive(Debug, Clone)]
struct InFlightOrder {
    issued_tick: u64,
    issued_at: f64,
    kind: OrderFeedbackKind,
    queue: bool,
    /// Sorted, deduplicated unit IDs affected by this pending command.
    units: Vec<UnitId>,
    target: PendingTarget,
}

impl InFlightOrder {
    fn contains_unit(&self, id: UnitId) -> bool {
        self.units.binary_search(&id).is_ok()
    }
}

/// Client-side tracker of in-flight commands, order markers, persistent build ghosts,
/// and unit acknowledgement events.
#[derive(Debug, Clone, Default)]
pub struct PendingOrderTracker {
    next_seq: u64,
    markers: VecDeque<OrderMarker>,
    in_flight_orders: VecDeque<InFlightOrder>,
    in_flight_builds: Vec<InFlightBuild>,
    /// Builders that received an in-flight non-queued order or Stop at `issued_tick`
    /// (suppresses their pre-existing `UnitOrder::Build` ghosts immediately on frame 0).
    cleared_builders: HashMap<UnitId, (u64, f64)>,
    acks: VecDeque<PendingAck>,
    last_ack_seq: u64,
    acks_emitted: u64,
    last_world_tick: u64,
    /// Phase 74: the army scan behind [`Self::persistent_build_ghosts`] for the render overlay,
    /// redone only when the world stamp moves (render frames between sim ticks reuse it).
    build_scan: std::cell::RefCell<Option<(crate::hud::WorldStamp, ArmyId, BuildScan)>>,
}

/// Phase 74: started build sites and committed queued build orders `(builder, type, x, y)` of
/// one army, in unit order.
#[derive(Debug, Clone, Default)]
struct BuildScan {
    started: HashSet<(String, i64, i64)>,
    queued: Vec<(u32, String, i64, i64)>,
}

impl PendingOrderTracker {
    pub fn clear(&mut self) {
        self.markers.clear();
        self.in_flight_orders.clear();
        self.in_flight_builds.clear();
        self.cleared_builders.clear();
    }

    pub fn last_ack_seq(&self) -> u64 {
        self.last_ack_seq
    }

    /// Total acknowledgement events emitted (diagnostics / `--latency-probe`).
    pub fn acks_emitted(&self) -> u64 {
        self.acks_emitted
    }

    /// Active (non-expired) animated markers at `now`.
    pub fn active_markers(&self, now: f64) -> impl Iterator<Item = (&OrderMarker, f32)> {
        self.markers.iter().filter_map(move |m| {
            let age = now - m.created_at;
            if age < 0.0 || age > m.duration { None } else { Some((m, (age / m.duration.max(1e-3)) as f32)) }
        })
    }

    /// True if any animated markers are still playing and need redraws.
    pub fn has_active_markers(&self, now: f64) -> bool {
        self.markers.iter().any(|m| {
            let age = now - m.created_at;
            age >= 0.0 && age <= m.duration
        })
    }

    /// Unread acknowledgement events with `seq > after_seq`.
    pub fn acks_since(&self, after_seq: u64) -> impl Iterator<Item = &PendingAck> {
        self.acks.iter().filter(move |a| a.seq > after_seq)
    }

    /// Number of currently tracked in-flight orders (for diagnostics/tests).
    pub fn in_flight_order_count(&self) -> usize {
        self.in_flight_orders.len()
    }

    /// Number of currently tracked in-flight build orders (for diagnostics/tests).
    #[allow(dead_code)]
    pub fn in_flight_build_count(&self) -> usize {
        self.in_flight_builds.len()
    }

    fn alloc_seq(&mut self) -> u64 {
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        self.next_seq
    }

    fn push_marker(&mut self, kind: OrderFeedbackKind, x: i64, y: i64, target_unit: Option<UnitId>, now: f64) {
        let seq = self.alloc_seq();
        if self.markers.len() >= MAX_MARKERS {
            self.markers.pop_front();
        }
        self.markers.push_back(OrderMarker {
            seq,
            kind,
            x,
            y,
            target_unit,
            created_at: now,
            duration: MARKER_LIFETIME_SECS,
        });
    }

    fn push_ack(
        &mut self,
        army: ArmyId,
        kind: OrderFeedbackKind,
        lead_unit: Option<AckUnitInfo>,
        world_pos: Option<(i64, i64)>,
        load_onto_full: bool,
    ) {
        let seq = self.alloc_seq();
        self.last_ack_seq = seq;
        self.acks_emitted += 1;
        if self.acks.len() >= MAX_ACKS {
            self.acks.pop_front();
        }
        self.acks.push_back(PendingAck { seq, army, kind, lead_unit, world_pos, load_onto_full });
    }

    fn push_order(&mut self, order: InFlightOrder) {
        if self.in_flight_orders.len() >= MAX_PENDING_ORDERS {
            self.in_flight_orders.pop_front();
        }
        self.in_flight_orders.push_back(order);
    }

    /// Records a batch of individual formation-move assignments with a single coalesced
    /// acknowledgement and sampled markers (so 2,000-unit formation drags never hitch).
    pub fn record_formation_moves(
        &mut self,
        world: &Skirmish,
        army: ArmyId,
        assign: &[(UnitId, (i64, i64))],
        queue: bool,
        now: f64,
    ) {
        if assign.is_empty() {
            return;
        }
        let tick = world.tick();
        let n = assign.len();
        let stride = (n / 8).max(1);
        for &(_, (x, y)) in assign.iter().step_by(stride).take(8) {
            self.push_marker(OrderFeedbackKind::Move, x, y, None, now);
        }
        // One grouped in-flight order carrying every unit's slot, so each unit's path shows
        // its own destination during the lockstep delay.
        let mut slots = assign.to_vec();
        slots.sort_unstable_by_key(|&(id, _)| id);
        slots.dedup_by_key(|&mut (id, _)| id);
        let (units, points): (Vec<UnitId>, Vec<(i64, i64)>) = slots.into_iter().unzip();
        self.push_order(InFlightOrder {
            issued_tick: tick,
            issued_at: now,
            kind: OrderFeedbackKind::Move,
            queue,
            units,
            target: PendingTarget::Formation(points),
        });
        if !queue {
            for &(id, _) in assign {
                if world.unit(id).is_some_and(|u| u.role.is_builder()) {
                    self.in_flight_builds.retain(|b| b.builder != id);
                    self.cleared_builders.insert(id, (tick, now));
                }
            }
        }
        let ids_sample: Vec<UnitId> = assign.iter().take(MAX_ACK_UNIT_SCAN).map(|(id, _)| *id).collect();
        let lead = pick_lead_unit(world, army, &ids_sample);
        let mid = assign[n / 2].1;
        self.push_ack(army, OrderFeedbackKind::Move, lead, Some(mid), false);
    }

    /// Synchronously records a locally issued [`Command`] on the issuing client.
    pub fn record_command(&mut self, world: &Skirmish, army: ArmyId, cmd: &Command, now: f64) {
        let tick = world.tick();
        self.last_world_tick = tick;

        let make_sorted = |units: &[UnitId]| -> Vec<UnitId> {
            let mut v = units.to_vec();
            if !v.windows(2).all(|w| w[0] < w[1]) {
                v.sort_unstable();
                v.dedup();
            }
            v
        };

        let clear_builders = |this: &mut Self, units: &[UnitId]| {
            let unit_set: Option<HashSet<UnitId>> = (units.len() > 16).then(|| units.iter().copied().collect());
            let has = |id: UnitId| match &unit_set {
                Some(s) => s.contains(&id),
                None => units.contains(&id),
            };
            if !this.in_flight_builds.is_empty() {
                this.in_flight_builds.retain(|b| !has(b.builder));
            }
            for &id in units {
                if world.unit(id).is_some_and(|u| u.role.is_builder()) {
                    this.cleared_builders.insert(id, (tick, now));
                }
            }
        };

        match cmd {
            Command::Move { units, x, y, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                self.push_marker(OrderFeedbackKind::Move, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Move,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Move, lead, Some((*x, *y)), false);
            }
            Command::FormationMove { units, x, y, queue, .. } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                self.push_marker(OrderFeedbackKind::Move, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Move,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Move, lead, Some((*x, *y)), false);
            }
            Command::AttackMove { units, x, y, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                self.push_marker(OrderFeedbackKind::AttackMove, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::AttackMove,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::AttackMove, lead, Some((*x, *y)), false);
            }
            Command::AttackGround { units, x, y, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                self.push_marker(OrderFeedbackKind::AttackGround, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::AttackGround,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::AttackGround, lead, Some((*x, *y)), false);
            }
            Command::Patrol { units, x, y, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                self.push_marker(OrderFeedbackKind::Patrol, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Patrol,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Patrol, lead, Some((*x, *y)), false);
            }
            Command::Attack { units, target, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                let pos = world.unit(*target).map(|u| (u.pos.x, u.pos.y));
                if let Some((x, y)) = pos {
                    self.push_marker(OrderFeedbackKind::Attack, x, y, Some(*target), now);
                }
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Attack,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Unit(*target),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Attack, lead, pos, false);
            }
            Command::Overcharge { unit, target } => {
                let pos = world.unit(*target).map(|u| (u.pos.x, u.pos.y));
                if let Some((x, y)) = pos {
                    self.push_marker(OrderFeedbackKind::Overcharge, x, y, Some(*target), now);
                }
                clear_builders(self, &[*unit]);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Overcharge,
                    queue: false,
                    units: vec![*unit],
                    target: PendingTarget::Unit(*target),
                });
                let lead = pick_lead_unit(world, army, &[*unit]);
                self.push_ack(army, OrderFeedbackKind::Overcharge, lead, pos, false);
            }
            Command::LaunchMissile { unit, x, y } => {
                self.push_marker(OrderFeedbackKind::LaunchMissile, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::LaunchMissile,
                    queue: true,
                    units: vec![*unit],
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, &[*unit]);
                self.push_ack(army, OrderFeedbackKind::LaunchMissile, lead, Some((*x, *y)), false);
            }
            Command::Build { builder, unit_type, x, y, queue } => {
                if !*queue {
                    self.in_flight_builds.retain(|b| b.builder != *builder);
                    self.cleared_builders.insert(*builder, (tick, now));
                }
                if self.in_flight_builds.len() >= MAX_PENDING_BUILDS {
                    self.in_flight_builds.remove(0);
                }
                self.in_flight_builds.push(InFlightBuild {
                    builder: *builder,
                    unit_type: unit_type.clone(),
                    x: *x,
                    y: *y,
                    issued_tick: tick,
                    issued_at: now,
                });
                self.push_marker(OrderFeedbackKind::Build, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Build,
                    queue: *queue,
                    units: vec![*builder],
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, &[*builder]);
                self.push_ack(army, OrderFeedbackKind::Build, lead, Some((*x, *y)), false);
            }
            Command::Reclaim { units, x, y, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                self.push_marker(OrderFeedbackKind::Reclaim, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Reclaim,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Reclaim, lead, Some((*x, *y)), false);
            }
            Command::Repair { units, target, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                let pos = world.unit(*target).map(|u| (u.pos.x, u.pos.y));
                if let Some((x, y)) = pos {
                    self.push_marker(OrderFeedbackKind::Repair, x, y, Some(*target), now);
                }
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Repair,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Unit(*target),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Repair, lead, pos, false);
            }
            Command::Assist { units, target, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                let pos = world.unit(*target).map(|u| (u.pos.x, u.pos.y));
                if let Some((x, y)) = pos {
                    self.push_marker(OrderFeedbackKind::Assist, x, y, Some(*target), now);
                }
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Assist,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Unit(*target),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Assist, lead, pos, false);
            }
            Command::Guard { units, target, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                let pos = world.unit(*target).map(|u| (u.pos.x, u.pos.y));
                if let Some((x, y)) = pos {
                    self.push_marker(OrderFeedbackKind::Guard, x, y, Some(*target), now);
                }
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Guard,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Unit(*target),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Guard, lead, pos, false);
            }
            Command::Rally { factory, x, y } => {
                self.push_marker(OrderFeedbackKind::Rally, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Rally,
                    queue: false,
                    units: vec![*factory],
                    target: PendingTarget::Rally { x: *x, y: *y },
                });
                let lead = pick_lead_unit(world, army, &[*factory]);
                self.push_ack(army, OrderFeedbackKind::Rally, lead, Some((*x, *y)), false);
            }
            Command::Load { units, transport, queue } => {
                if units.is_empty() {
                    return;
                }
                if !*queue {
                    clear_builders(self, units);
                }
                let pos = world.unit(*transport).map(|u| (u.pos.x, u.pos.y));
                let full = world.unit(*transport).is_some_and(|tu| {
                    world
                        .catalog()
                        .get(&tu.type_id)
                        .and_then(|t| t.ext.transport.as_ref())
                        .is_some_and(|tr| tu.cargo.len() >= tr.slots() as usize)
                });
                if let Some((x, y)) = pos {
                    self.push_marker(OrderFeedbackKind::Load, x, y, Some(*transport), now);
                }
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Load,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Unit(*transport),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Load, lead, pos, full);
            }
            Command::Unload { transports, x, y, queue } => {
                if transports.is_empty() {
                    return;
                }
                self.push_marker(OrderFeedbackKind::Unload, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Unload,
                    queue: *queue,
                    units: make_sorted(transports),
                    target: PendingTarget::Point(*x, *y),
                });
                let lead = pick_lead_unit(world, army, transports);
                self.push_ack(army, OrderFeedbackKind::Unload, lead, Some((*x, *y)), false);
            }
            Command::Dock { units, staging, queue } => {
                if units.is_empty() {
                    return;
                }
                let pos = world.unit(*staging).map(|u| (u.pos.x, u.pos.y));
                if let Some((x, y)) = pos {
                    self.push_marker(OrderFeedbackKind::Dock, x, y, Some(*staging), now);
                }
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Dock,
                    queue: *queue,
                    units: make_sorted(units),
                    target: PendingTarget::Unit(*staging),
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Dock, lead, pos, false);
            }
            Command::Ferry { transports, from, to, queue } => {
                if transports.is_empty() {
                    return;
                }
                self.push_marker(OrderFeedbackKind::Ferry, from.0, from.1, None, now);
                self.push_marker(OrderFeedbackKind::Ferry, to.0, to.1, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Ferry,
                    queue: *queue,
                    units: make_sorted(transports),
                    target: PendingTarget::Ferry { from: *from, to: *to },
                });
                let lead = pick_lead_unit(world, army, transports);
                self.push_ack(army, OrderFeedbackKind::Ferry, lead, Some(*to), false);
            }
            Command::MoveWaypoint { units, index, x, y } => {
                if units.is_empty() {
                    return;
                }
                self.push_marker(OrderFeedbackKind::MoveWaypoint, *x, *y, None, now);
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::MoveWaypoint,
                    queue: true,
                    units: make_sorted(units),
                    target: PendingTarget::MoveWaypoint { index: *index, x: *x, y: *y },
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::MoveWaypoint, lead, Some((*x, *y)), false);
            }
            Command::Stop { units } => {
                if units.is_empty() {
                    return;
                }
                clear_builders(self, units);
                if let Some(u) = units.first().and_then(|id| world.unit(*id)) {
                    self.push_marker(OrderFeedbackKind::Stop, u.pos.x, u.pos.y, Some(u.id), now);
                }
                self.push_order(InFlightOrder {
                    issued_tick: tick,
                    issued_at: now,
                    kind: OrderFeedbackKind::Stop,
                    queue: false,
                    units: make_sorted(units),
                    target: PendingTarget::Stop,
                });
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Stop, lead, None, false);
            }
            Command::Produce { factory, .. } => {
                let lead = pick_lead_unit(world, army, &[*factory]);
                self.push_ack(army, OrderFeedbackKind::Produce, lead, None, false);
            }
            Command::CancelProduce { factory, .. } => {
                let lead = pick_lead_unit(world, army, &[*factory]);
                self.push_ack(army, OrderFeedbackKind::CancelProduce, lead, None, false);
            }
            Command::Upgrade { unit, .. } => {
                if let Some(u) = world.unit(*unit) {
                    self.push_marker(OrderFeedbackKind::Upgrade, u.pos.x, u.pos.y, Some(*unit), now);
                }
                let lead = pick_lead_unit(world, army, &[*unit]);
                self.push_ack(army, OrderFeedbackKind::Upgrade, lead, None, false);
            }
            Command::Enhance { unit, .. } => {
                if let Some(u) = world.unit(*unit) {
                    self.push_marker(OrderFeedbackKind::Enhance, u.pos.x, u.pos.y, Some(*unit), now);
                }
                let lead = pick_lead_unit(world, army, &[*unit]);
                self.push_ack(army, OrderFeedbackKind::Enhance, lead, None, false);
            }
            Command::ToggleShield { units, .. }
            | Command::SetAutoRefuel { units, .. }
            | Command::SetFireState { units, .. }
            | Command::SetBuildPaused { units, .. }
            | Command::ToggleProduction { units, .. } => {
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Toggle, lead, None, false);
            }
            Command::SetRepeat { factories, .. } => {
                let lead = pick_lead_unit(world, army, factories);
                self.push_ack(army, OrderFeedbackKind::Toggle, lead, None, false);
            }
            Command::Ping { x, y, .. } => {
                self.push_ack(army, OrderFeedbackKind::Ping, None, Some((*x, *y)), false);
            }
            Command::GiveUnits { units, .. } => {
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Toggle, lead, None, false);
            }
            // Phase 195: the team-share panel shows the setting itself; no unit to acknowledge.
            Command::SetShare { .. } | Command::Gift { .. } | Command::Ask { .. } => {}
            // SEB-7: unwired (no UI issues it yet); feedback comes with the wiring.
            Command::Capture { .. } => {}
            Command::Mutate { units, .. }
            | Command::Deploy { units, .. }
            | Command::SwapHardpoint { units, .. }
            | Command::ScrapUnit { units } => {
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Toggle, lead, None, false);
            }
            Command::GateTransit { units, to_gate, queue, .. } => {
                let lead = pick_lead_unit(world, army, units);
                let target = world.unit(*to_gate).map(|u| (u.pos.x, u.pos.y));
                self.push_ack(army, OrderFeedbackKind::Move, lead, target, *queue);
            }
            Command::TetherNode { unit, target } => {
                let lead = pick_lead_unit(world, army, &[*unit]);
                let pos = world.unit(*target).map(|u| (u.pos.x, u.pos.y));
                self.push_ack(army, OrderFeedbackKind::Toggle, lead, pos, false);
            }
            Command::Teleport { units, x, y } => {
                if units.is_empty() {
                    return;
                }
                self.push_marker(OrderFeedbackKind::Move, *x, *y, None, now);
                let lead = pick_lead_unit(world, army, units);
                self.push_ack(army, OrderFeedbackKind::Move, lead, Some((*x, *y)), false);
            }
        }
    }

    /// Reconciles client-side pending state against the committed simulation world.
    ///
    /// - Single-player (`is_net == false`): commands apply on the very next sim tick
    ///   (`world.tick() > issued_tick`), so in-flight records drop cleanly once the tick advances.
    /// - Lockstep (`is_net == true`): commands stay visible across `input_delay` turns until
    ///   the committed `world` reflects them (or a safety horizon expires).
    pub fn reconcile(&mut self, world: &Skirmish, is_net: bool, now: f64) {
        let tick = world.tick();
        if tick < self.last_world_tick {
            // Replay seek backwards or save reload: wipe pending overlays.
            self.clear();
            self.last_world_tick = tick;
            return;
        }
        self.last_world_tick = tick;

        // 1. Prune expired markers.
        self.markers.retain(|m| {
            let age = now - m.created_at;
            age >= 0.0 && age <= m.duration
        });

        // 2. Reconcile in-flight build orders. Builders whose build landed in the sim also
        //    drop their clear override (it must not hide the build it was issued with).
        let mut landed: Vec<UnitId> = Vec::new();
        self.in_flight_builds.retain(|b| {
            let Some(u) = world.unit(b.builder) else {
                return false;
            };
            if !u.alive {
                return false;
            }
            // Active construction job already started at this site.
            if u.build.as_ref().is_some_and(|j| j.x == b.x && j.y == b.y && j.unit_type == b.unit_type) {
                landed.push(b.builder);
                return false;
            }
            // Committed into `u.orders` (persistent_build_ghosts reads `u.orders` directly).
            if u.orders.iter().any(|o| {
                matches!(o, UnitOrder::Build { unit_type, x, y } if *x == b.x && *y == b.y && *unit_type == b.unit_type)
            }) {
                landed.push(b.builder);
                return false;
            }
            if !is_net && tick > b.issued_tick {
                return false;
            }
            tick.saturating_sub(b.issued_tick) <= MAX_LOCKSTEP_PENDING_TICKS
                && (now - b.issued_at) <= MAX_LOCKSTEP_PENDING_SECS
        });

        // 3. Reconcile builder clear overrides.
        for id in landed {
            if !self.in_flight_builds.iter().any(|b| b.builder == id) {
                self.cleared_builders.remove(&id);
            }
        }
        self.cleared_builders.retain(|id, (issued_tick, issued_at)| {
            let Some(u) = world.unit(*id) else {
                return false;
            };
            if !u.alive {
                return false;
            }
            if !is_net && tick > *issued_tick {
                return false;
            }
            // If no more build orders remain on the unit, clear is satisfied.
            if !u.orders.iter().any(|o| matches!(o, UnitOrder::Build { .. })) {
                return false;
            }
            tick.saturating_sub(*issued_tick) <= MAX_LOCKSTEP_PENDING_TICKS
                && (now - *issued_at) <= MAX_LOCKSTEP_PENDING_SECS
        });

        // 4. Reconcile in-flight path orders.
        self.in_flight_orders.retain(|o| {
            if !is_net && tick > o.issued_tick {
                return false;
            }
            if tick.saturating_sub(o.issued_tick) > MAX_LOCKSTEP_PENDING_TICKS
                || (now - o.issued_at) > MAX_LOCKSTEP_PENDING_SECS
            {
                return false;
            }
            if tick == o.issued_tick {
                return true;
            }
            // In lockstep, drop once the sample unit's committed state matches the order.
            !order_reflected_in_world(world, o)
        });
    }

    /// Returns all build ghosts that should remain visible until their site starts:
    /// both in-flight `Command::Build`s (lockstep/pre-tick) and committed `UnitOrder::Build`s
    /// whose builder has not yet started construction (`Unit::build`).
    ///
    /// Any ghost renderer (ring or Phase 60 rectangular footprint) can read this list directly.
    pub fn persistent_build_ghosts(&self, world: &Skirmish, human_army: ArmyId) -> Vec<PendingBuildGhost> {
        // One pass over the army (Phase 74: was two full unit scans per frame): started sites
        // plus the committed queued build orders, filtered once every started site is known.
        let mut started_sites: HashSet<(&str, i64, i64)> = HashSet::new();
        let mut queued: Vec<(u32, &str, i64, i64)> = Vec::new();
        for u in world.units() {
            if !u.alive || u.army != human_army {
                continue;
            }
            if let Some(ref job) = u.build {
                started_sites.insert((job.unit_type.as_str(), job.x, job.y));
            }
            if u.orders.is_empty() || self.cleared_builders.contains_key(&u.id) {
                continue;
            }
            for ord in &u.orders {
                if let UnitOrder::Build { unit_type, x, y } = ord {
                    queued.push((u.id, unit_type.as_str(), *x, *y));
                }
            }
        }
        self.ghosts_from_scan(world, human_army, |t, x, y| started_sites.contains(&(t, x, y)), queued.into_iter())
    }

    /// Phase 74: [`Self::persistent_build_ghosts`] with the army scan cached per world stamp
    /// (the per-frame overlay; locally cleared builders are still filtered every call).
    pub(crate) fn persistent_build_ghosts_cached(
        &self,
        world: &Skirmish,
        human_army: ArmyId,
    ) -> Vec<PendingBuildGhost> {
        let stamp = crate::hud::WorldStamp::of(world);
        let mut cache = self.build_scan.borrow_mut();
        if cache.as_ref().is_none_or(|(s, a, _)| *s != stamp || *a != human_army) {
            let mut scan = BuildScan::default();
            for u in world.units() {
                if !u.alive || u.army != human_army {
                    continue;
                }
                if let Some(ref job) = u.build {
                    scan.started.insert((job.unit_type.clone(), job.x, job.y));
                }
                for ord in &u.orders {
                    if let UnitOrder::Build { unit_type, x, y } = ord {
                        scan.queued.push((u.id, unit_type.clone(), *x, *y));
                    }
                }
            }
            *cache = Some((stamp, human_army, scan));
        }
        let Some((_, _, scan)) = cache.as_ref() else {
            return Vec::new();
        };
        let queued = scan
            .queued
            .iter()
            .filter(|(b, ..)| !self.cleared_builders.contains_key(b))
            .map(|(b, t, x, y)| (*b, t.as_str(), *x, *y));
        // `HashSet<(String, ..)>` cannot be probed with a borrowed `(&str, ..)` key: the started
        // sites are few, so a linear probe is fine.
        let started = |t: &str, x: i64, y: i64| scan.started.iter().any(|(st, sx, sy)| *sx == x && *sy == y && st == t);
        self.ghosts_from_scan(world, human_army, started, queued)
    }

    fn ghosts_from_scan<'s>(
        &self,
        world: &Skirmish,
        human_army: ArmyId,
        started: impl Fn(&str, i64, i64) -> bool,
        queued: impl Iterator<Item = (u32, &'s str, i64, i64)>,
    ) -> Vec<PendingBuildGhost> {
        let mut seen: BTreeSet<(i64, i64, String)> = BTreeSet::new();
        let mut out = Vec::new();

        // 1. Committed queued build orders on live own builders (unless locally cleared in-flight).
        for (builder, unit_type, x, y) in queued {
            if started(unit_type, x, y) {
                continue;
            }
            if seen.insert((x, y, unit_type.to_string())) {
                out.push(PendingBuildGhost { builder, unit_type: unit_type.to_string(), x, y, in_flight: false });
            }
        }

        // 2. In-flight build orders not yet reflected in `u.orders` (visible immediately on frame 0).
        for b in &self.in_flight_builds {
            let Some(u) = world.unit(b.builder) else {
                continue;
            };
            if !u.alive || u.army != human_army {
                continue;
            }
            if started(b.unit_type.as_str(), b.x, b.y) {
                continue;
            }
            if seen.insert((b.x, b.y, b.unit_type.clone())) {
                out.push(PendingBuildGhost {
                    builder: b.builder,
                    unit_type: b.unit_type.clone(),
                    x: b.x,
                    y: b.y,
                    in_flight: true,
                });
            }
        }

        out
    }

    /// Computes the effective visible order path waypoints `((x, y), color)` for unit `u`,
    /// merging committed `u.orders` with any in-flight pending orders targeting `u.id`.
    #[cfg(test)]
    fn effective_unit_path(&self, world: &Skirmish, u: &crate::skirmish::Unit, out: &mut Vec<((i64, i64), [f32; 4])>) {
        out.clear();
        // Check whether any in-flight order clears existing committed orders for `u.id`.
        let mut cleared_by_pending = false;
        let mut pending_for_unit: Vec<&InFlightOrder> = Vec::new();
        for o in &self.in_flight_orders {
            if o.contains_unit(u.id) {
                if !o.queue && !matches!(o.target, PendingTarget::Rally { .. }) {
                    cleared_by_pending = true;
                    pending_for_unit.clear();
                }
                if !matches!(o.target, PendingTarget::Stop | PendingTarget::Rally { .. }) {
                    pending_for_unit.push(o);
                }
            }
        }

        if !cleared_by_pending {
            for ord in &u.orders {
                if let Some(seg) = unit_order_dest(world, u, ord) {
                    out.push(seg);
                }
            }
        }

        for o in pending_for_unit {
            match o.target {
                PendingTarget::Point(x, y) => {
                    out.push(((x, y), o.kind.color()));
                }
                PendingTarget::Formation(ref pts) => {
                    if let Ok(i) = o.units.binary_search(&u.id) {
                        out.push((pts[i], o.kind.color()));
                    }
                }
                PendingTarget::Unit(tid) => {
                    if let Some(t) = world.unit(tid) {
                        out.push(((t.pos.x, t.pos.y), o.kind.color()));
                    }
                }
                PendingTarget::Ferry { from, to } => {
                    out.push((from, o.kind.color()));
                    out.push((to, o.kind.color()));
                }
                PendingTarget::MoveWaypoint { index, x, y } => {
                    if let Some(slot) = out.get_mut(index as usize) {
                        slot.0 = (x, y);
                    } else {
                        out.push(((x, y), o.kind.color()));
                    }
                }
                PendingTarget::Rally { .. } | PendingTarget::Stop => {}
            }
        }
    }

    /// Render-frame order path waypoints `((x_m, z_m), color)` with unit-targeted endpoints
    /// resolved through [`crate::interp::RenderInterp`].
    fn effective_unit_path_visual(
        &self,
        world: &Skirmish,
        interp: &crate::interp::RenderInterp,
        u: &crate::skirmish::Unit,
        out: &mut Vec<((f32, f32), [f32; 4])>,
    ) {
        let scale = SCALE as f32;
        let pt = |x: i64, y: i64| (x as f32 / scale, y as f32 / scale);
        out.clear();
        let mut cleared_by_pending = false;
        let mut pending_for_unit: Vec<&InFlightOrder> = Vec::new();
        for o in &self.in_flight_orders {
            if o.contains_unit(u.id) {
                if !o.queue && !matches!(o.target, PendingTarget::Rally { .. }) {
                    cleared_by_pending = true;
                    pending_for_unit.clear();
                }
                if !matches!(o.target, PendingTarget::Stop | PendingTarget::Rally { .. }) {
                    pending_for_unit.push(o);
                }
            }
        }

        if !cleared_by_pending {
            for ord in &u.orders {
                if let Some(seg) = unit_order_dest_visual(world, interp, u, ord) {
                    out.push(seg);
                }
            }
        }

        for o in pending_for_unit {
            match o.target {
                PendingTarget::Point(x, y) => {
                    out.push((pt(x, y), o.kind.color()));
                }
                PendingTarget::Formation(ref pts) => {
                    if let Ok(i) = o.units.binary_search(&u.id) {
                        out.push((pt(pts[i].0, pts[i].1), o.kind.color()));
                    }
                }
                PendingTarget::Unit(tid) => {
                    if let Some(t) = world.unit(tid) {
                        out.push((interp.unit_visual_xz(t), o.kind.color()));
                    }
                }
                PendingTarget::Ferry { from, to } => {
                    out.push((pt(from.0, from.1), o.kind.color()));
                    out.push((pt(to.0, to.1), o.kind.color()));
                }
                PendingTarget::MoveWaypoint { index, x, y } => {
                    if let Some(slot) = out.get_mut(index as usize) {
                        slot.0 = pt(x, y);
                    } else {
                        out.push((pt(x, y), o.kind.color()));
                    }
                }
                PendingTarget::Rally { .. } | PendingTarget::Stop => {}
            }
        }
    }

    fn effective_rally(&self, u: &crate::skirmish::Unit) -> Option<(i64, i64)> {
        let mut rally = u.rally;
        for o in &self.in_flight_orders {
            if let PendingTarget::Rally { x, y } = o.target
                && o.contains_unit(u.id)
            {
                rally = Some((x, y));
            }
        }
        rally
    }
}

fn order_reflected_in_world(world: &Skirmish, o: &InFlightOrder) -> bool {
    let Some(&sample_id) = o.units.first() else {
        return true;
    };
    let Some(u) = world.unit(sample_id) else {
        return true;
    };
    if !u.alive {
        return true;
    }
    match o.target {
        PendingTarget::Stop => u.orders.is_empty(),
        PendingTarget::Rally { x, y } => u.rally == Some((x, y)),
        PendingTarget::Formation(ref pts) => {
            let p = pts[0];
            u.orders.iter().any(|ord| matches!(ord, UnitOrder::Move { x, y } if (*x, *y) == p))
        }
        PendingTarget::Unit(tid) => u.orders.iter().any(|ord| match ord {
            UnitOrder::Attack(t)
            | UnitOrder::Overcharge(t)
            | UnitOrder::Repair(t)
            | UnitOrder::Assist(t)
            | UnitOrder::Guard(t)
            | UnitOrder::Board(t)
            | UnitOrder::Dock(t) => *t == tid,
            _ => false,
        }),
        PendingTarget::Ferry { from, to } => {
            u.orders.iter().any(|ord| matches!(ord, UnitOrder::Ferry { from: f, to: t } if *f == from && *t == to))
        }
        PendingTarget::MoveWaypoint { index, x, y } => u.orders.get(index as usize).is_some_and(|ord| match ord {
            UnitOrder::Move { x: ox, y: oy }
            | UnitOrder::AttackMove { x: ox, y: oy }
            | UnitOrder::Patrol { x: ox, y: oy } => *ox == x && *oy == y,
            _ => false,
        }),
        PendingTarget::Point(x, y) => {
            // Note: formation moves offset individual slots around `(x, y)`, so check proximity.
            let n = o.units.len().max(1);
            let span = ((n as f64).sqrt().ceil() as i64) * 3 * SCALE + 2 * SCALE;
            let lim = (span as i128) * (span as i128);
            u.orders.iter().any(|ord| {
                let pt = match ord {
                    UnitOrder::Move { x: ox, y: oy }
                    | UnitOrder::AttackMove { x: ox, y: oy }
                    | UnitOrder::Patrol { x: ox, y: oy }
                    | UnitOrder::Build { x: ox, y: oy, .. }
                    | UnitOrder::Reclaim { x: ox, y: oy }
                    | UnitOrder::Unload { x: ox, y: oy }
                    | UnitOrder::AttackGround { x: ox, y: oy }
                    | UnitOrder::LaunchMissile { x: ox, y: oy } => Some((*ox, *oy)),
                    _ => None,
                };
                pt.is_some_and(|(ox, oy)| {
                    let dx = (ox - x) as i128;
                    let dy = (oy - y) as i128;
                    dx * dx + dy * dy <= lim
                })
            })
        }
    }
}

#[cfg(test)]
fn unit_order_dest(world: &Skirmish, u: &crate::skirmish::Unit, ord: &UnitOrder) -> Option<((i64, i64), [f32; 4])> {
    match ord {
        UnitOrder::Move { x, y } => Some(((*x, *y), [0.25, 0.95, 0.45, 0.28])),
        UnitOrder::AttackMove { x, y } => Some(((*x, *y), [1.0, 0.55, 0.15, 0.28])),
        UnitOrder::Patrol { x, y } => Some(((*x, *y), [0.40, 0.70, 1.0, 0.28])),
        UnitOrder::LaunchMissile { x, y } => Some(((*x, *y), [1.0, 0.35, 0.20, 0.28])),
        UnitOrder::Teleport { x, y } => Some(((*x, *y), [0.72, 0.45, 1.0, 0.28])),
        UnitOrder::GateTransit { from_gate, to_gate } => world
            .unit(*to_gate)
            .or_else(|| world.unit(*from_gate))
            .map(|g| ((g.pos.x, g.pos.y), [0.65, 0.55, 1.0, 0.35])),
        UnitOrder::SwapHardpoint { .. } => None,
        UnitOrder::DeliverHold { target } => {
            world.unit(*target).map(|t| ((t.pos.x, t.pos.y), [0.95, 0.72, 0.24, 0.28]))
        }
        UnitOrder::Build { x, y, .. } => Some(((*x, *y), [1.0, 0.88, 0.25, 0.28])),
        UnitOrder::Reclaim { x, y } => Some(((*x, *y), [0.25, 0.90, 0.78, 0.28])),
        UnitOrder::Unload { x, y } => Some(((*x, *y), [0.85, 0.80, 0.30, 0.28])),
        UnitOrder::AttackGround { x, y } => Some(((*x, *y), [1.0, 0.45, 0.10, 0.28])),
        UnitOrder::Ferry { from, to } => Some((if u.cargo.is_empty() { *from } else { *to }, [0.85, 0.80, 0.30, 0.28])),
        UnitOrder::Guard(tid) => world.unit(*tid).map(|t| ((t.pos.x, t.pos.y), [0.45, 1.0, 0.55, 0.28])),
        UnitOrder::Dock(tid) => world.unit(*tid).map(|t| ((t.pos.x, t.pos.y), [0.40, 0.85, 1.0, 0.28])),
        UnitOrder::Attack(tid) | UnitOrder::Overcharge(tid) => {
            world.unit(*tid).map(|t| ((t.pos.x, t.pos.y), [1.0, 0.22, 0.22, 0.32]))
        }
        UnitOrder::Repair(tid) | UnitOrder::Assist(tid) | UnitOrder::Capture(tid) => {
            world.unit(*tid).map(|t| ((t.pos.x, t.pos.y), [0.30, 0.75, 1.0, 0.28]))
        }
        UnitOrder::Board(tid) => world.unit(*tid).map(|t| ((t.pos.x, t.pos.y), [0.85, 0.80, 0.30, 0.28])),
        UnitOrder::Upgrade(_) | UnitOrder::Enhance(_) => None,
    }
}

fn unit_order_dest_visual(
    world: &Skirmish,
    interp: &crate::interp::RenderInterp,
    u: &crate::skirmish::Unit,
    ord: &UnitOrder,
) -> Option<((f32, f32), [f32; 4])> {
    let scale = SCALE as f32;
    let pt = |x: i64, y: i64| (x as f32 / scale, y as f32 / scale);
    match ord {
        UnitOrder::Move { x, y } => Some((pt(*x, *y), [0.25, 0.95, 0.45, 0.28])),
        UnitOrder::AttackMove { x, y } => Some((pt(*x, *y), [1.0, 0.55, 0.15, 0.28])),
        UnitOrder::Patrol { x, y } => Some((pt(*x, *y), [0.40, 0.70, 1.0, 0.28])),
        UnitOrder::LaunchMissile { x, y } => Some((pt(*x, *y), [1.0, 0.35, 0.20, 0.28])),
        UnitOrder::Teleport { x, y } => Some((pt(*x, *y), [0.72, 0.45, 1.0, 0.28])),
        UnitOrder::GateTransit { from_gate, to_gate } => world
            .unit(*to_gate)
            .or_else(|| world.unit(*from_gate))
            .map(|g| (interp.unit_visual_xz(g), [0.65, 0.55, 1.0, 0.35])),
        UnitOrder::SwapHardpoint { .. } => None,
        UnitOrder::DeliverHold { target } => {
            world.unit(*target).map(|t| (interp.unit_visual_xz(t), [0.95, 0.72, 0.24, 0.28]))
        }
        UnitOrder::Build { x, y, .. } => Some((pt(*x, *y), [1.0, 0.88, 0.25, 0.28])),
        UnitOrder::Reclaim { x, y } => Some((pt(*x, *y), [0.25, 0.90, 0.78, 0.28])),
        UnitOrder::Unload { x, y } => Some((pt(*x, *y), [0.85, 0.80, 0.30, 0.28])),
        UnitOrder::AttackGround { x, y } => Some((pt(*x, *y), [1.0, 0.45, 0.10, 0.28])),
        UnitOrder::Ferry { from, to } => {
            let p = if u.cargo.is_empty() { *from } else { *to };
            Some((pt(p.0, p.1), [0.85, 0.80, 0.30, 0.28]))
        }
        UnitOrder::Guard(tid) => world.unit(*tid).map(|t| (interp.unit_visual_xz(t), [0.45, 1.0, 0.55, 0.28])),
        UnitOrder::Dock(tid) => world.unit(*tid).map(|t| (interp.unit_visual_xz(t), [0.40, 0.85, 1.0, 0.28])),
        UnitOrder::Attack(tid) | UnitOrder::Overcharge(tid) => {
            world.unit(*tid).map(|t| (interp.unit_visual_xz(t), [1.0, 0.22, 0.22, 0.32]))
        }
        UnitOrder::Repair(tid) | UnitOrder::Assist(tid) | UnitOrder::Capture(tid) => {
            world.unit(*tid).map(|t| (interp.unit_visual_xz(t), [0.30, 0.75, 1.0, 0.28]))
        }
        UnitOrder::Board(tid) => world.unit(*tid).map(|t| (interp.unit_visual_xz(t), [0.85, 0.80, 0.30, 0.28])),
        UnitOrder::Upgrade(_) | UnitOrder::Enhance(_) => None,
    }
}

fn ack_rank(role: Role) -> u8 {
    match role {
        Role::Commander => 5,
        Role::Experimental => 4,
        r if r.is_factory() => 3,
        r if r.is_structure() => 1,
        _ => 2,
    }
}

fn pick_lead_unit(world: &Skirmish, army: ArmyId, units: &[UnitId]) -> Option<AckUnitInfo> {
    let mut best: Option<(u8, AckUnitInfo)> = None;
    for &id in units.iter().take(MAX_ACK_UNIT_SCAN) {
        let Some(u) = world.unit(id) else { continue };
        if u.army != army || !u.alive {
            continue;
        }
        let r = ack_rank(u.role);
        if best.as_ref().is_none_or(|(br, _)| r > *br) {
            best = Some((r, AckUnitInfo { type_id: u.type_id.clone(), role: u.role, domain: u.domain, tier: u.tier }));
            if r == 5 {
                break;
            }
        }
    }
    best.map(|(_, info)| info)
}

// ---------------------------------------------------------------------------
// World-space rendering of queued paths, persistent build ghosts, and markers
// ---------------------------------------------------------------------------

/// Appends Phase 62 world overlays to the dynamic mesh:
/// 1. Selected units' queued-order paths (committed + in-flight pending, strided for large groups)
/// 2. Persistent build ghosts (from [`PendingOrderTracker::persistent_build_ghosts`], separate from
///    hover/drag placement ghosts so Phase 60 rectangular footprints merge cleanly)
/// 3. Animated order confirmation markers (contracting rings + directional crosshairs)
pub fn append_pending_overlays(
    session: &PlaySession,
    scmap: &ScMap,
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    zoom_boost: f32,
) {
    let _p = profiler::scope("render.pending_overlays");
    let scale = SCALE as f32;
    let zb_sqrt = zoom_boost.sqrt();
    let world = &session.world;
    let interp = session.interp.borrow();
    let now = session.ui.peek_now_secs();

    // 1. Queued-order paths (Phase 173: all own queues while Shift+faf toggle).
    let visible = crate::interaction173::queue_visible_units(
        world,
        session.human_army,
        &session.selected,
        session.ui.shift_held,
        crate::settings::faf_all_queues_shift(),
    );
    let sel_len = visible.len();
    if sel_len > 0 {
        let stride = (sel_len / MAX_PATH_UNITS).max(1);
        let mut path_buf: Vec<((f32, f32), [f32; 4])> = Vec::with_capacity(8);
        let mut drawn_nodes: BTreeSet<(i32, i32)> = BTreeSet::new();
        for &uid in visible.iter().step_by(stride).take(MAX_PATH_UNITS) {
            let Some(u) = world.unit(uid) else { continue };
            if !u.alive {
                continue;
            }
            let (wx, wz) = interp.unit_visual_xz(u);
            // Phase 209: from the unit where it is drawn (a seabed walker: on the bed).
            let wy = crate::play::sample_ground_y(scmap, wx, wz, crate::play::walks_on_seabed(u)) + 0.35;

            session.pending.effective_unit_path_visual(world, &interp, u, &mut path_buf);
            let mut prev = [wx, wy, wz];
            for (idx, &((dx, dz), col)) in path_buf.iter().enumerate() {
                let dy = sample_terrain_y(scmap, dx, dz) + 0.35;
                let next = [dx, dy, dz];
                append_beam(verts, indices, prev, next, 0.22 * zb_sqrt, col);
                // Waypoint pip at each queued node (deduplicated to 1 m grid for group orders).
                let key = (dx.floor() as i32, dz.floor() as i32);
                if (path_buf.len() > 1 || idx == 0) && drawn_nodes.insert(key) {
                    let r = (0.55 + if idx == 0 { 0.15 } else { 0.0 }) * zb_sqrt;
                    append_ring(verts, indices, [dx, dy + 0.04, dz], r, 0.22 * zb_sqrt, col, 8);
                }
                prev = next;
            }

            if (u.role.is_factory() || world.is_producer(u))
                && let Some((rx, ry)) = session.pending.effective_rally(u)
            {
                let dx = rx as f32 / scale;
                let dz = ry as f32 / scale;
                let dy = sample_terrain_y(scmap, dx, dz) + 0.35;
                let col = OrderFeedbackKind::Rally.color();
                append_beam(verts, indices, [wx, wy, wz], [dx, dy, dz], 0.22 * zb_sqrt, col);
                if drawn_nodes.insert((dx.floor() as i32, dz.floor() as i32)) {
                    append_ring(verts, indices, [dx, dy + 0.04, dz], 0.85 * zb_sqrt, 0.25 * zb_sqrt, col, 10);
                }
            }
        }
    }

    // 2. Persistent build ghosts (stay visible from click/lockstep until the site starts),
    // drawn as the structure's Phase 60 rectangular box (same box as the queued-build checks).
    // Phase 181: skip in spectate / replay playback (no local player issuing builds) and never
    // draw cross-map beams from unselected builders (selected builders show their order path in 1).
    if !session.spectate && session.replay.is_none() {
        for ghost in session.pending.persistent_build_ghosts_cached(world, session.human_army) {
            let half = world.catalog().get(&ghost.unit_type).map(|t| t.box_half()).unwrap_or((2 * SCALE, 2 * SCALE));
            let col = if ghost.in_flight { [0.32, 0.96, 0.88, 0.42] } else { [0.24, 0.86, 0.62, 0.34] };
            let width = (0.14 * zb_sqrt).clamp(0.08, 0.45);
            append_box_outline(verts, indices, scmap, RectBox::from_center(ghost.x, ghost.y, half), width, 0.26, col);
        }
    }

    // 3. Animated order confirmation markers (contracting ring + target ticks).
    for (m, frac) in session.pending.active_markers(now) {
        let (cx, cz) = m
            .target_unit
            .and_then(|tid| world.unit(tid))
            .map(|u| interp.unit_visual_xz(u))
            .unwrap_or((m.x as f32 / scale, m.y as f32 / scale));
        let cy = sample_terrain_y(scmap, cx, cz) + 0.32;
        let fade = (1.0 - frac).clamp(0.0, 1.0);
        let base_col = m.kind.color();
        let _hostile = m.kind.is_hostile();
        let col = [
            base_col[0],
            base_col[1],
            base_col[2],
            base_col[3] * (0.35 + 0.65 * fade) * if _hostile { 1.0 } else { 0.9 },
        ];

        // Outer ring contracts sharply toward the clicked point (classic RTS confirmation pulse).
        let ease = 1.0 - (1.0 - frac) * (1.0 - frac);
        let outer_r = (2.8 - 1.9 * ease).max(0.55) * zb_sqrt;
        append_ring(verts, indices, [cx, cy, cz], outer_r, 0.28 * zb_sqrt, col, 14);

        // Inner anchor dot/ring.
        let inner_r = (0.55 + 0.25 * (1.0 - ease)) * zb_sqrt;
        append_ring(verts, indices, [cx, cy + 0.04, cz], inner_r, 0.22 * zb_sqrt, col, 8);

        // Phase 173: ticks per marker shape (Cross hostile, Diamond patrol, Square build, Bar stop).
        let arm_in = outer_r * 0.55;
        let arm_out = outer_r * 1.15;
        let (rot, ticks) = match m.kind.marker_shape() {
            MarkerShape::Cross => (std::f32::consts::FRAC_PI_4, 4),
            MarkerShape::Diamond => (std::f32::consts::FRAC_PI_8, 4),
            MarkerShape::Square => (0.0, 4),
            MarkerShape::Bar => (0.0, 2),
            MarkerShape::Ring => (0.0, 4),
        };
        let tick_w = 0.14 * zb_sqrt;
        for k in 0..ticks {
            let ang = rot + (k as f32) * std::f32::consts::FRAC_PI_2;
            let (s, c) = ang.sin_cos();
            let a = [cx + c * arm_in, cy + 0.05, cz + s * arm_in];
            let b = [cx + c * arm_out, cy + 0.05, cz + s * arm_out];
            append_beam(verts, indices, a, b, tick_w, col);
        }
    }

    // Phase 173: Alt-held reclaim value labels as rings over wreck/prop fields
    // (values via `PlaySession::reclaim_labels` / tooltip text).
    for ((x, y), _label) in session.reclaim_labels(session.ui.alt_held) {
        let (lx, lz) = (x as f32 / scale, y as f32 / scale);
        let ly = sample_terrain_y(scmap, lx, lz) + 0.4;
        append_ring(verts, indices, [lx, ly, lz], 1.2 * zb_sqrt, 0.2 * zb_sqrt, [0.26, 0.92, 0.78, 0.5], 10);
    }
}

// ---------------------------------------------------------------------------
// Phase 62 input->screen latency probe (`--latency-probe`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeKind {
    Select,
    OrderMove,
    OrderAttack,
    OrderBuild,
    OrderQueue,
    CameraPan,
    CameraZoom,
    Other,
}

impl ProbeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::OrderMove => "order_move",
            Self::OrderAttack => "order_attack",
            Self::OrderBuild => "order_build",
            Self::OrderQueue => "order_queue",
            Self::CameraPan => "camera_pan",
            Self::CameraZoom => "camera_zoom",
            Self::Other => "input",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct OpenInputStamp {
    kind: ProbeKind,
    started_at: Instant,
    input_done_at: Option<Instant>,
    issued_frame: u64,
    selected_units: usize,
}

/// Completed input→screen latency sample.
#[derive(Debug, Clone, Copy)]
pub struct LatencySample {
    pub kind: ProbeKind,
    /// CPU time spent inside the input handler itself (ms).
    pub input_ms: f64,
    /// CPU time spent preparing & uploading the rendered frame (ms).
    pub prep_ms: f64,
    /// GPU render time if timestamp queries were available (ms, 0.0 otherwise).
    pub gpu_ms: f64,
    /// Total wall-clock time from input arrival until the frame presenting its feedback (ms).
    pub total_ms: f64,
    /// Number of rendered frames elapsed between input arrival and feedback presentation (1 = immediate next frame).
    pub frames: u32,
    pub selected_units: usize,
}

/// Aggregated statistics for a [`LatencyProbe`] session.
#[derive(Debug, Clone, Default)]
pub struct LatencySummary {
    pub samples: usize,
    pub max_frames: u32,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub p50_input_ms: f64,
    pub p95_input_ms: f64,
    pub p50_prep_ms: f64,
    pub p95_prep_ms: f64,
    pub p50_gpu_ms: f64,
    pub max_selected_units: usize,
}

impl LatencySummary {
    /// True if every sample achieved ≤ 1 frame latency at 60 fps (`p95 <= 16.667 ms` and `max_frames <= 1`).
    pub fn passes_60fps_one_frame(&self) -> bool {
        self.samples > 0 && self.max_frames <= 1 && self.p95_ms <= FRAME_BUDGET_60FPS_MS
    }
}

/// Measures real input→screen latency (both in rendered frames and wall-clock milliseconds).
#[derive(Debug, Clone, Default)]
pub struct LatencyProbe {
    enabled: bool,
    open: Vec<OpenInputStamp>,
    samples: VecDeque<LatencySample>,
    all_total_ms: Vec<f64>,
    all_input_ms: Vec<f64>,
    all_prep_ms: Vec<f64>,
    all_gpu_ms: Vec<f64>,
    max_frames: u32,
    max_selected_units: usize,
}

const MAX_RECENT_SAMPLES: usize = 256;

impl LatencyProbe {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
    }

    /// Marks the arrival of a local input event at `frame_index` (last presented frame).
    pub fn begin_input(&mut self, kind: ProbeKind, frame_index: u64) {
        if !self.enabled {
            return;
        }
        self.open.push(OpenInputStamp {
            kind,
            started_at: Instant::now(),
            input_done_at: None,
            issued_frame: frame_index,
            selected_units: 0,
        });
    }

    /// Marks completion of the synchronous input handler.
    pub fn end_input(&mut self, selected_units: usize) {
        if !self.enabled {
            return;
        }
        if let Some(last) = self.open.last_mut() {
            last.input_done_at = Some(Instant::now());
            last.selected_units = selected_units;
        }
    }

    /// Records a synthetic / pre-measured input→screen sample directly (used by headless probes).
    pub fn record_sample(&mut self, sample: LatencySample) {
        if !self.enabled {
            return;
        }
        if self.samples.len() >= MAX_RECENT_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
        self.all_total_ms.push(sample.total_ms);
        self.all_input_ms.push(sample.input_ms);
        self.all_prep_ms.push(sample.prep_ms);
        if sample.gpu_ms > 0.0 {
            self.all_gpu_ms.push(sample.gpu_ms);
        }
        self.max_frames = self.max_frames.max(sample.frames);
        self.max_selected_units = self.max_selected_units.max(sample.selected_units);
    }

    /// Closes all open input stamps once `frame_index` has been rendered & presented.
    pub fn on_frame_presented(&mut self, frame_index: u64, prep_ms: f64, gpu_ms: f64) {
        if !self.enabled || self.open.is_empty() {
            return;
        }
        let presented_at = Instant::now();
        let pending = std::mem::take(&mut self.open);
        for st in pending {
            let total_ms = presented_at.duration_since(st.started_at).as_secs_f64() * 1000.0;
            let input_ms =
                st.input_done_at.unwrap_or(presented_at).duration_since(st.started_at).as_secs_f64() * 1000.0;
            let frames = frame_index.saturating_sub(st.issued_frame).max(1) as u32;
            self.record_sample(LatencySample {
                kind: st.kind,
                input_ms,
                prep_ms,
                gpu_ms,
                total_ms,
                frames,
                selected_units: st.selected_units,
            });
        }
    }

    pub fn last_sample(&self) -> Option<LatencySample> {
        self.samples.back().copied()
    }

    pub fn summary(&self) -> LatencySummary {
        if self.all_total_ms.is_empty() {
            return LatencySummary::default();
        }
        let max_ms = self.all_total_ms.iter().copied().fold(0.0_f64, f64::max);
        LatencySummary {
            samples: self.all_total_ms.len(),
            max_frames: self.max_frames,
            p50_ms: profiler::percentile(&self.all_total_ms, 50.0),
            p95_ms: profiler::percentile(&self.all_total_ms, 95.0),
            p99_ms: profiler::percentile(&self.all_total_ms, 99.0),
            max_ms,
            p50_input_ms: profiler::percentile(&self.all_input_ms, 50.0),
            p95_input_ms: profiler::percentile(&self.all_input_ms, 95.0),
            p50_prep_ms: profiler::percentile(&self.all_prep_ms, 50.0),
            p95_prep_ms: profiler::percentile(&self.all_prep_ms, 95.0),
            p50_gpu_ms: profiler::percentile(&self.all_gpu_ms, 50.0),
            max_selected_units: self.max_selected_units,
        }
    }

    pub fn format_summary(&self) -> String {
        let s = self.summary();
        let frames_eq_p95 = s.p95_ms / FRAME_BUDGET_60FPS_MS;
        format!(
            "latency-probe: samples={} max_sel={} feedback_frames_max={} | total p50={:.2}ms p95={:.2}ms p99={:.2}ms max={:.2}ms ({:.2}f @60fps) | input p50={:.2}ms p95={:.2}ms | prep p50={:.2}ms p95={:.2}ms",
            s.samples,
            s.max_selected_units,
            s.max_frames,
            s.p50_ms,
            s.p95_ms,
            s.p99_ms,
            s.max_ms,
            frames_eq_p95,
            s.p50_input_ms,
            s.p95_input_ms,
            s.p50_prep_ms,
            s.p95_prep_ms,
        )
    }

    /// Appends a compact top-right HUD overlay when `--latency-probe` is active in a window.
    #[allow(clippy::too_many_arguments)]
    /// SEB-47: geometry follows the UI `scale` like the rest of the HUD.
    pub fn append_hud_overlay(
        &self,
        bg_v: &mut Vec<crate::viewer::HudVertex>,
        bg_i: &mut Vec<u32>,
        fg_v: &mut Vec<crate::viewer::HudVertex>,
        fg_i: &mut Vec<u32>,
        selected: usize,
        w: f32,
        h: f32,
        scale: f32,
    ) {
        use crate::hud::{draw_text, push_rect};
        if !self.enabled {
            return;
        }
        let k = scale.max(0.5);
        let pw = 368.0 * k;
        let ph = 40.0 * k;
        let x0 = (w - pw - 12.0 * k).max(8.0);
        let y0 = 64.0 * k;
        if w < pw + 16.0 * k || h < y0 + ph {
            return;
        }
        let s = self.summary();
        let ok = s.samples == 0 || s.passes_60fps_one_frame();
        let accent = if ok { [0.32, 0.94, 0.52, 1.0] } else { [0.98, 0.36, 0.24, 1.0] };
        push_rect(bg_v, bg_i, x0, y0, pw, ph, [0.02, 0.04, 0.07, 0.86], w, h);
        push_rect(bg_v, bg_i, x0, y0, 3.0 * k, ph, accent, w, h);
        let line1 = match self.last_sample() {
            Some(last) => format!(
                "LATENCY PROBE  {} {:.2}MS ({}F)  SEL {}",
                last.kind.label().to_ascii_uppercase(),
                last.total_ms,
                last.frames,
                selected
            ),
            None => format!("LATENCY PROBE ACTIVE  SEL {selected}  (ISSUE ORDER)"),
        };
        let line2 = if s.samples > 0 {
            format!(
                "N={}  P50 {:.2}  P95 {:.2}  MAX {:.2} MS  IN {:.2}  PREP {:.2}",
                s.samples, s.p50_ms, s.p95_ms, s.max_ms, s.p95_input_ms, s.p95_prep_ms
            )
        } else {
            "TARGET: <= 1 FRAME (16.67 MS @ 60 FPS)".to_string()
        };
        draw_text(fg_v, fg_i, x0 + 8.0 * k, y0 + 6.0 * k, 1.45 * k, &line1, accent, w, h);
        draw_text(fg_v, fg_i, x0 + 8.0 * k, y0 + 22.0 * k, 1.30 * k, &line2, [0.88, 0.94, 0.98, 1.0], w, h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::tests::test_world;

    /// SEB-47: the latency overlay doubles with the UI scale.
    #[test]
    fn latency_overlay_geometry_follows_ui_scale() {
        let mut probe = LatencyProbe::default();
        probe.set_enabled(true);
        let run = |scale: f32| {
            let (mut bv, mut bi, mut fv, mut fi) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            probe.append_hud_overlay(&mut bv, &mut bi, &mut fv, &mut fi, 3, 1920.0, 1080.0, scale);
            assert!(!bv.is_empty() && !fv.is_empty(), "overlay emits at scale {scale}");
            assert!(bi.iter().all(|&ix| (ix as usize) < bv.len()));
            let (mut x0, mut x1) = (f32::MAX, f32::MIN);
            for v in &bv {
                x0 = x0.min(v.pos[0]);
                x1 = x1.max(v.pos[0]);
            }
            x1 - x0
        };
        let w1 = run(1.0);
        let w2 = run(2.0);
        assert!((w2 / w1 - 2.0).abs() < 0.01, "widths {w1} vs {w2}");
    }

    #[test]
    fn move_and_attack_orders_emit_immediate_markers_paths_and_acks_before_sim_tick() {
        let mut w = test_world(6201);
        let acu0 = w.commander_of(0).unwrap().id;
        let acu1 = w.commander_of(1).unwrap().id;
        let mut tracker = PendingOrderTracker::default();

        // Issue Move at tick 0 (lockstep: sim does NOT step yet).
        let mv = Command::Move { units: vec![acu0], x: 120 * SCALE, y: 130 * SCALE, queue: false };
        tracker.record_command(&w, 0, &mv, 1.0);
        assert_eq!(tracker.active_markers(1.05).count(), 1);
        assert_eq!(tracker.acks_since(0).count(), 1);
        let ack = tracker.acks_since(0).next().unwrap();
        assert_eq!(ack.kind, OrderFeedbackKind::Move);
        assert_eq!(ack.lead_unit.as_ref().map(|u| u.role), Some(Role::Commander));

        // Shift-queue Attack on enemy ACU before sim executes either command.
        let atk = Command::Attack { units: vec![acu0], target: acu1, queue: true };
        tracker.record_command(&w, 0, &atk, 1.1);
        assert_eq!(tracker.active_markers(1.15).count(), 2);
        assert_eq!(tracker.acks_since(0).count(), 2);

        // Effective path shows BOTH queued segments immediately before any tick executes!
        let mut path = Vec::new();
        tracker.effective_unit_path(&w, w.unit(acu0).unwrap(), &mut path);
        assert_eq!(path.len(), 2);
        assert_eq!(path[0].0, (120 * SCALE, 130 * SCALE));
        let p1 = w.unit(acu1).unwrap().pos;
        assert_eq!(path[1].0, (p1.x, p1.y));

        // Under lockstep (`is_net = true`), advancing 2 ticks without applying still keeps paths!
        w.step();
        w.step();
        tracker.reconcile(&w, true, 1.3);
        tracker.effective_unit_path(&w, w.unit(acu0).unwrap(), &mut path);
        assert_eq!(path.len(), 2, "lockstep in-flight path must persist until turn executes");

        // Once lockstep applies the commands on the turn, reconcile absorbs them cleanly
        // with no duplicates in effective_unit_path.
        w.apply_command_direct(0, mv);
        w.apply_command_direct(0, atk);
        tracker.reconcile(&w, true, 1.4);
        assert_eq!(tracker.in_flight_order_count(), 0);
        tracker.effective_unit_path(&w, w.unit(acu0).unwrap(), &mut path);
        assert_eq!(path.len(), 2);
    }

    #[test]
    fn build_ghosts_persist_from_click_through_walk_until_site_starts_and_clear_on_stop() {
        let mut w = test_world(6202);
        let acu = w.commander_of(0).unwrap().id;
        let acu_pos = w.unit(acu).unwrap().pos;
        let site1 = (acu_pos.x + 28 * SCALE, acu_pos.y);
        let site2 = (acu_pos.x + 40 * SCALE, acu_pos.y);

        let mut tracker = PendingOrderTracker::default();
        let b1 = Command::Build { builder: acu, unit_type: "RP".into(), x: site1.0, y: site1.1, queue: false };
        let b2 = Command::Build { builder: acu, unit_type: "RP".into(), x: site2.0, y: site2.1, queue: true };
        tracker.record_command(&w, 0, &b1, 2.0);
        tracker.record_command(&w, 0, &b2, 2.05);

        // Immediately visible before sim tick (both in-flight).
        let ghosts = tracker.persistent_build_ghosts(&w, 0);
        assert_eq!(ghosts.len(), 2);
        assert!(ghosts.iter().all(|g| g.in_flight));

        // Lockstep delivers both commands; ACU starts walking toward site1.
        w.issue(0, b1);
        w.issue(0, b2);
        w.step();
        tracker.reconcile(&w, true, 2.2);
        let ghosts = tracker.persistent_build_ghosts(&w, 0);
        assert_eq!(ghosts.len(), 2, "both ghosts stay while ACU walks to site1");
        assert!(ghosts.iter().all(|g| !g.in_flight));

        // Step until ACU reaches site1 and starts building (`acu.build.is_some()`).
        let mut started = false;
        for step in 0..200 {
            w.step();
            tracker.reconcile(&w, false, 2.2 + step as f64 * 0.1);
            if w.unit(acu).unwrap().build.is_some() {
                started = true;
                break;
            }
        }
        assert!(started, "ACU should reach site1 and start construction");
        let ghosts = tracker.persistent_build_ghosts(&w, 0);
        assert_eq!(ghosts.len(), 1, "started site1 ghost disappears while queued site2 remains");
        assert_eq!((ghosts[0].x, ghosts[0].y), site2);

        // Issuing Stop clears remaining queued ghost IMMEDIATELY (even before next sim tick).
        tracker.record_command(&w, 0, &Command::Stop { units: vec![acu] }, 10.0);
        let ghosts = tracker.persistent_build_ghosts(&w, 0);
        assert!(ghosts.is_empty(), "Stop immediately clears pending/queued build ghosts");
    }

    #[test]
    fn formation_drag_shows_each_units_own_slot_during_lockstep_delay() {
        let mut w = test_world(6203);
        let ids: Vec<UnitId> =
            (0..3).map(|i| w.spawn_unit(0, "RT", ((60 + i * 4) * SCALE, 60 * SCALE)).unwrap()).collect();
        w.rebuild_spatial();
        let assign: Vec<(UnitId, (i64, i64))> =
            ids.iter().enumerate().map(|(i, &id)| (id, ((100 + i as i64 * 6) * SCALE, 120 * SCALE))).collect();
        let mut tracker = PendingOrderTracker::default();
        // Issued in reverse order: slots must still map to the right unit.
        let rev: Vec<_> = assign.iter().rev().copied().collect();
        tracker.record_formation_moves(&w, 0, &rev, false, 1.0);
        assert_eq!(tracker.in_flight_order_count(), 1);
        assert_eq!(tracker.acks_emitted(), 1);

        w.step();
        tracker.reconcile(&w, true, 1.2);
        let mut path = Vec::new();
        for &(id, slot) in &assign {
            tracker.effective_unit_path(&w, w.unit(id).unwrap(), &mut path);
            assert_eq!(path.len(), 1);
            assert_eq!(path[0].0, slot, "unit {id} shows its own formation slot before the turn");
        }

        for &(id, (x, y)) in &assign {
            w.apply_command_direct(0, Command::Move { units: vec![id], x, y, queue: false });
        }
        tracker.reconcile(&w, true, 1.3);
        assert_eq!(tracker.in_flight_order_count(), 0, "absorbed once the turn executes");
        tracker.effective_unit_path(&w, w.unit(ids[1]).unwrap(), &mut path);
        assert_eq!(path.len(), 1);
        assert_eq!(path[0].0, assign[1].1);
    }

    #[test]
    fn latency_probe_records_and_summarizes_one_frame_pass() {
        let mut probe = LatencyProbe::default();
        probe.set_enabled(true);
        for i in 0..20u64 {
            probe.begin_input(ProbeKind::OrderMove, i);
            probe.end_input(2000);
            probe.on_frame_presented(i + 1, 2.1, 1.2);
        }
        let s = probe.summary();
        assert_eq!(s.samples, 20);
        assert_eq!(s.max_frames, 1);
        assert_eq!(s.max_selected_units, 2000);
        // The milliseconds are wall time between the calls above (a loaded machine can stall
        // the thread there): the 60 fps verdict is a budget, the frame count is not.
        crate::test_support::wall_clock_budget(s.passes_60fps_one_frame(), || format!("{s:?}"));
        assert!(probe.format_summary().contains("feedback_frames_max=1"));
    }

    /// Phase 181 regression: unselected engineers with distant queued build orders must NEVER
    /// emit long cross-map beams (`append_beam`), and spectate / replay playback emits no
    /// persistent build ghosts at all.
    #[test]
    fn phase181_unselected_build_ghosts_never_draw_cross_map_lines() {
        let mut w = test_world(18102);
        let acu = w.commander_of(0).unwrap().id;
        let far_site = (220 * SCALE, 220 * SCALE);
        w.issue(0, Command::Build { builder: acu, unit_type: "RP".into(), x: far_site.0, y: far_site.1, queue: false });
        w.step();

        let scmap = crate::ground_audit::synthetic_scmap(0.0);
        let mut session = PlaySession::new(w, 0, false, 1);
        session.selected.clear(); // builder is NOT selected
        let (mut verts, mut indices) = (Vec::new(), Vec::new());
        append_pending_overlays(&session, &scmap, &mut verts, &mut indices, 1.0);
        // Every quad edge emitted (build-site footprint box only) must be short (< 20m), NEVER a
        // 150m+ cross-map beam from the unselected builder to the site!
        for tri in indices.as_chunks::<3>().0 {
            let p0 = verts[tri[0] as usize].position;
            let p1 = verts[tri[1] as usize].position;
            let p2 = verts[tri[2] as usize].position;
            for (a, b) in [(p0, p1), (p1, p2), (p2, p0)] {
                let d = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
                assert!(d < 20.0, "unselected build ghost emitted long {d:.1}m segment ({a:?} -> {b:?})");
            }
        }
        // In spectate mode, zero build ghost vertices are emitted for army 0.
        session.spectate = true;
        verts.clear();
        indices.clear();
        append_pending_overlays(&session, &scmap, &mut verts, &mut indices, 1.0);
        assert!(verts.is_empty(), "spectate mode must not emit human_army build ghosts");
    }
}
