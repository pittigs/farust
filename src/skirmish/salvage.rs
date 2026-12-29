//! Phase 125: faction salvage economy, mobile crawlers, deployable turrets, modular
//! hardpoints and moving scrapyard rebuilding (Rustborn Salvage Fleets).
//!
//! All mechanics here are data-driven through `FactionBlueprint.Mechanics.Salvage` and the
//! unit blueprint blocks `Salvage`, `Deploy` and `Hardpoints`, so any faction or mod can
//! reuse them without special-casing a faction key in the sim.
//!
//! Determinism: every pass walks `BTreeMap`-backed unit / wreck / prop collections in
//! ascending id order using integer arithmetic only. State is hashed via [`mix_unit`]
//! only when non-default (`P125U`), and nothing runs unless `Skirmish::salvage_active`
//! is true, so FA-only and Bloom games simulate and hash identically to rules 23.

use super::*;

/// Work units per hardpoint-swap tick at full resource payment.
const SWAP_RATE: i64 = 1_000;

/// `(id, army, position, radius, capacity or bonus)` snapshot of a hauler / drop-off.
type HoldSite = (UnitId, ArmyId, (i64, i64), i64, i64);
/// `(army, position, radius, rate, yield percent)` of a prop harvester.
type Harvester = (ArmyId, (i64, i64), i64, i64, i64);

/// Type id of the scrap wrecks dropped by `WreckBombMass` projectiles (no catalog unit).
pub const SCRAP_WRECK_TYPE: &str = "SALVAGE_SCRAP";

/// Behaviour gated by a unit's deployed / anchored state (`Deploy.Mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeployMode {
    /// Mobile factory (Crawler / Barge / Skyhook): builds at `moving_build_pct` while
    /// unanchored, 100 % when anchored.
    Factory,
    /// Deployable turret (Tripod / Flak Tripod / Rail Tripod): moves while folded,
    /// weapons fire only while deployed.
    Turret,
    /// Mobile power truck (Reactor Truck): moves while folded, generates energy only
    /// while anchored.
    Power,
    /// Deployable radar (Radar Mast): moves while folded, radar active only while
    /// deployed.
    Radar,
    /// Mobile refinery (Refinery Crawler): moves while unanchored, grants its delivery
    /// bonus when anchored.
    Refinery,
}

/// Blueprint `Deploy = { Mode, Seconds, StartDeployed, MovingBuildPct }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploySpec {
    pub mode: DeployMode,
    pub ticks: u32,
    pub start_deployed: bool,
    pub moving_build_pct: i64,
}

/// One weapon loadout option of a modular hardpoint (`Hardpoints.Options[i]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardpointOption {
    pub name: String,
    pub weapons: Vec<WeaponType>,
}

/// Blueprint `Hardpoints = { CostPct, SwapSeconds, Options = { .. } }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardpointSpec {
    pub cost_pct: i64,
    pub swap_ticks: u32,
    pub options: Vec<HardpointOption>,
}

/// Blueprint `Salvage.Rebuild` (Scrap Leviathan moving scrapyard).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrapyardSpec {
    /// Radius scanned for nearby wrecks (milli).
    pub radius: i64,
    /// Mass cost share paid out of hold (percent, e.g. 50).
    pub cost_pct: i64,
    /// Ticks to rebuild one unit (e.g. 40 = 4 s).
    pub ticks: u32,
    /// Highest tier eligible for rebuilding (e.g. 2 = T1/T2).
    pub max_tier: u8,
    /// Maximum units rebuilt within `window_ticks` (e.g. 2 per 10 s).
    pub cap_per_window: u8,
    pub window_ticks: u64,
    /// Fallback Rustborn T1 / T2 unit types when rebuilding from foreign / structure wrecks.
    pub fallback_t1: String,
    pub fallback_t2: String,
}

/// Per-unit-type salvage, deploy and hardpoint specification parsed from its blueprint.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SalvageSpec {
    /// Maximum reclaimed mass carried in this unit's hold (milli; 0 = direct to army mass).
    pub hold_cap: i64,
    /// Per-unit reclaim rate override (percent of FA rate; 0 = use faction rule / 100).
    pub reclaim_mult_pct: i64,
    /// Accepts hold deliveries within the faction's `delivery_radius`.
    pub drop_off: bool,
    /// Bonus percentage added to delivered hold mass (e.g. +10 for anchored Refinery).
    pub delivery_bonus_pct: i64,
    /// Auto-ferries reclaimed mass from friendly hold-carriers to drop-offs.
    pub is_hauler: bool,
    /// Hardpoint swap service radius (milli; 20 m Field Depot, 15 m Crawler).
    pub service_radius: i64,
    /// Passive map-prop conversion radius (milli; 40 m Junk Yard).
    pub prop_harvest_radius: i64,
    /// Mass drained from nearby props per second (milli).
    pub prop_harvest_rate: i64,
    /// Share of drained prop mass credited (percent, default 50).
    pub prop_harvest_yield_pct: i64,
    /// Automatic wreck reclaim radius into own hold (milli; 30 m Scrap Leviathan).
    pub auto_reclaim_radius: i64,
    /// Mass auto-reclaimed per second into own hold (milli).
    pub auto_reclaim_rate: i64,
    /// Per-unit wreck mass retention override (percent; 0 = default, 100 Scrap Wall, 80 Leviathan).
    pub wreck_pct: i64,
    /// Radius within which friendly reclaim heals this unit (1 HP per 2 mass; Junk Golem).
    pub reclaim_heal_radius: i64,
    /// Mass spent per shot from hold (or army mass fallback; Wreck Cannon).
    pub ammo_mass_per_shot: i64,
    /// Scrap wreck mass dropped on projectile impact (Junk Bomber / Dirty Bomb).
    pub wreck_bomb_mass: i64,
    /// Deployable / anchorable behaviour.
    pub deploy: Option<DeploySpec>,
    /// Modular weapon hardpoint options.
    pub hardpoints: Option<HardpointSpec>,
    /// Moving scrapyard unit rebuild spec.
    pub rebuild: Option<ScrapyardSpec>,
}

impl SalvageSpec {
    pub fn is_empty(&self) -> bool {
        *self == SalvageSpec::default()
    }

    pub fn from_blueprint(root: &Value, role: Role, tier: u8, is_winged_air: bool) -> Self {
        let q = |v: f64| (v * SCALE as f64).round() as i64;
        let mut out = SalvageSpec::default();
        if let Some(s) = root.get("Salvage") {
            let f = |k: &str| s.get_f64(k).unwrap_or(0.0).max(0.0);
            out.hold_cap = q(f("HoldCapacity"));
            out.reclaim_mult_pct = f("ReclaimMultPct").round() as i64;
            out.drop_off = s.get_bool("DropOff").unwrap_or(false);
            out.delivery_bonus_pct = f("DeliveryBonusPct").round() as i64;
            out.is_hauler = s.get_bool("IsHauler").unwrap_or(false);
            out.service_radius = q(f("ServiceRadius"));
            out.prop_harvest_radius = q(f("PropHarvestRadius"));
            out.prop_harvest_rate = q(f("PropHarvestRate"));
            out.prop_harvest_yield_pct =
                s.get_f64("PropHarvestYieldPct").unwrap_or(50.0).clamp(0.0, 200.0).round() as i64;
            out.auto_reclaim_radius = q(f("AutoReclaimRadius"));
            out.auto_reclaim_rate = q(f("AutoReclaimRate"));
            out.wreck_pct = f("WreckPct").round() as i64;
            out.reclaim_heal_radius = q(f("ReclaimHealRadius"));
            out.ammo_mass_per_shot = q(f("AmmoMassPerShot"));
            out.wreck_bomb_mass = q(f("WreckBombMass"));
            if let Some(r) = s.get("Rebuild") {
                let rad = q(r.get_f64("Radius").unwrap_or(30.0).max(1.0));
                let cost_pct = r.get_f64("CostPct").unwrap_or(50.0).clamp(0.0, 200.0).round() as i64;
                let ticks = (r.get_f64("Seconds").unwrap_or(4.0).max(0.1) * TICK_HZ as f64).round() as u32;
                let max_tier = r.get_f64("MaxTier").unwrap_or(2.0).clamp(1.0, 3.0).round() as u8;
                let cap_per_window = r.get_f64("CapPerWindow").unwrap_or(2.0).clamp(1.0, 16.0).round() as u8;
                let window_ticks =
                    (r.get_f64("WindowSeconds").unwrap_or(10.0).max(1.0) * TICK_HZ as f64).round() as u64;
                let fallback_t1 = r.get_str("FallbackT1").unwrap_or("").to_ascii_uppercase();
                let fallback_t2 = r.get_str("FallbackT2").unwrap_or("").to_ascii_uppercase();
                out.rebuild = Some(ScrapyardSpec {
                    radius: rad,
                    cost_pct,
                    ticks: ticks.max(1),
                    max_tier,
                    cap_per_window,
                    window_ticks,
                    fallback_t1,
                    fallback_t2,
                });
            }
        }
        if let Some(d) = root.get("Deploy") {
            let mode = match d.get_str("Mode").unwrap_or("Turret").to_ascii_lowercase().as_str() {
                "factory" => DeployMode::Factory,
                "power" => DeployMode::Power,
                "radar" => DeployMode::Radar,
                "refinery" => DeployMode::Refinery,
                _ => DeployMode::Turret,
            };
            let secs = d.get_f64("Seconds").unwrap_or(if mode == DeployMode::Turret { 4.0 } else { 3.0 }).max(0.1);
            let start_deployed = d.get_bool("StartDeployed").unwrap_or(false);
            let moving_build_pct = d.get_f64("MovingBuildPct").unwrap_or(50.0).clamp(0.0, 100.0).round() as i64;
            out.deploy = Some(DeploySpec {
                mode,
                ticks: (secs * TICK_HZ as f64).round().max(1.0) as u32,
                start_deployed,
                moving_build_pct,
            });
        }
        if let Some(h) = root.get("Hardpoints") {
            let cost_pct = h.get_f64("CostPct").unwrap_or(10.0).clamp(0.0, 100.0).round() as i64;
            let swap_ticks =
                (h.get_f64("SwapSeconds").unwrap_or(5.0).max(0.1) * TICK_HZ as f64).round().max(1.0) as u32;
            let mut options = Vec::new();
            for opt in h.get("Options").map(Value::table_list).unwrap_or_default() {
                let name = opt.get_str("Name").unwrap_or("Option").to_string();
                let mut weapons = Vec::new();
                if let Some(wval) = opt.get("Weapon") {
                    let list: Vec<&Value> =
                        if wval.get_f64("MaxRadius").is_some() { vec![wval] } else { wval.table_list() };
                    for wt in list {
                        let label = wt.get_str("Label").unwrap_or(&name).to_string();
                        if let Some(r) = wt.get_f64("MaxRadius")
                            && let Some(parsed) = weapon_type_from(wt, label, r, role, tier, is_winged_air)
                        {
                            weapons.push(parsed);
                        }
                    }
                }
                if !weapons.is_empty() {
                    options.push(HardpointOption { name, weapons });
                }
            }
            if options.len() >= 2 {
                out.hardpoints = Some(HardpointSpec { cost_pct, swap_ticks, options });
            }
        }
        out
    }
}

/// Salvage enhancement modifiers (`NewHoldCap`, `NewReclaimMultPct`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EnhSalvage {
    pub hold_cap: i64,
    pub reclaim_mult_pct: i64,
}

impl EnhSalvage {
    pub fn from_enhancement(e: &Value) -> Self {
        let q = |k: &str| (e.get_f64(k).unwrap_or(0.0).max(0.0) * SCALE as f64).round() as i64;
        Self {
            hold_cap: q("NewHoldCap"),
            reclaim_mult_pct: e.get_f64("NewReclaimMultPct").unwrap_or(0.0).max(0.0).round() as i64,
        }
    }

    pub fn max(self, o: Self) -> Self {
        Self {
            hold_cap: self.hold_cap.max(o.hold_cap),
            reclaim_mult_pct: self.reclaim_mult_pct.max(o.reclaim_mult_pct),
        }
    }
}

/// Active hardpoint swap paying mass/energy over `swap_ticks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardpointSwap {
    pub option: u8,
    pub project: ConstructionProject,
}

/// Active scrapyard unit rebuild on a Scrap Leviathan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebuildJob {
    pub unit_type: String,
    pub ticks_left: u32,
}

/// Per-unit runtime salvage, deploy, hardpoint and scrapyard state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UnitSalvage {
    /// Reclaimed mass currently stored in the unit's hold (milli).
    pub hold: i64,
    /// Anchored / unfolded state (for deployable units).
    pub deployed: bool,
    /// Ticks remaining in the current deploy / fold transition (0 = idle).
    pub deploy_timer: u32,
    /// Target `deployed` state when `deploy_timer` finishes.
    pub deploy_target: bool,
    /// Active hardpoint option index (0 = default loadout).
    pub hardpoint: u8,
    /// Active hardpoint swap (unit is immobile while swapping).
    pub swap: Option<HardpointSwap>,
    /// Active scrapyard rebuild job.
    pub rebuild: Option<RebuildJob>,
    /// Ticks at which recent rebuilds finished (for the rolling window cap).
    pub rebuild_ticks: Vec<u64>,
    /// Bounded FIFO of recently scavenged unit types to rebuild (max 8).
    pub wreck_queue: Vec<String>,
    /// Hauler auto-ferry target unit (`Some` = driven by auto-ferry; cleared by manual orders).
    pub ferry_target: Option<UnitId>,
}

impl UnitSalvage {
    /// True whenever any salvage state differs from the FA/Bloom default.
    pub fn is_active(&self) -> bool {
        self.hold != 0
            || self.deployed
            || self.deploy_timer != 0
            || self.deploy_target
            || self.hardpoint != 0
            || self.swap.is_some()
            || self.rebuild.is_some()
            || !self.rebuild_ticks.is_empty()
            || !self.wreck_queue.is_empty()
            || self.ferry_target.is_some()
    }
}

/// Mixes one unit's salvage state into the sim hash (only when non-default).
pub fn mix_unit(h: &mut u64, s: &UnitSalvage) {
    if !s.is_active() {
        return;
    }
    Skirmish::mix(h, b"P125U");
    Skirmish::mix(h, &s.hold.to_le_bytes());
    Skirmish::mix(h, &[u8::from(s.deployed), u8::from(s.deploy_target), s.hardpoint]);
    Skirmish::mix(h, &s.deploy_timer.to_le_bytes());
    if let Some(sw) = &s.swap {
        Skirmish::mix(h, &[sw.option]);
        for v in [sw.project.progress, sw.project.work_total, sw.project.total_mass, sw.project.total_energy] {
            Skirmish::mix(h, &v.to_le_bytes());
        }
    }
    if let Some(rb) = &s.rebuild {
        Skirmish::mix(h, rb.unit_type.as_bytes());
        Skirmish::mix(h, &rb.ticks_left.to_le_bytes());
    }
    for &t in &s.rebuild_ticks {
        Skirmish::mix(h, &t.to_le_bytes());
    }
    for w in &s.wreck_queue {
        Skirmish::mix(h, w.as_bytes());
        Skirmish::mix(h, &[0]);
    }
    if let Some(ft) = s.ferry_target {
        Skirmish::mix(h, &ft.to_le_bytes());
    }
}

impl Skirmish {
    /// Faction salvage economy rule of `army` (`None` for FA and Bloom).
    pub fn salvage_rule(&self, army: ArmyId) -> Option<crate::faction::SalvageRule> {
        self.armies
            .get(army as usize)
            .and_then(|a| self.catalog.factions.get(a.faction))
            .and_then(|f| f.mechanics().salvage)
    }

    /// Switches salvage passes on when a salvage faction or unit enters the game.
    pub(super) fn salvage_note_spawn(&mut self, army: ArmyId, has_salv: bool) {
        let fac = self
            .armies
            .get(army as usize)
            .and_then(|a| self.catalog.factions.get(a.faction))
            .is_some_and(|f| f.mechanics().has_salvage());
        if !self.salvage_active && (has_salv || fac) {
            self.salvage_active = true;
        }
    }

    /// True once any salvage faction or salvage/deployable/hardpoint unit is in play.
    pub fn salvage_active(&self) -> bool {
        self.salvage_active
    }

    /// Hold capacity of `u` (milli-mass), including installed enhancements.
    pub fn unit_hold_cap(&self, u: &Unit) -> i64 {
        let base = self.catalog.get(&u.type_id).map(|t| t.ext.salv.hold_cap).unwrap_or(0);
        base.max(u.enh.salv.hold_cap)
    }

    /// Effective reclaim rate multiplier (percent of FA rate) for `u`.
    pub fn unit_reclaim_mult_pct(&self, u: &Unit) -> i64 {
        let unit_m = self
            .catalog
            .get(&u.type_id)
            .map(|t| t.ext.salv.reclaim_mult_pct)
            .unwrap_or(0)
            .max(u.enh.salv.reclaim_mult_pct);
        if unit_m > 0 {
            return unit_m;
        }
        self.salvage_rule(u.army).map(|r| r.reclaim_rate_pct).unwrap_or(100)
    }

    /// Whether `u` has a `DeploySpec`.
    pub fn is_deployable(&self, u: &Unit) -> bool {
        self.catalog.get(&u.type_id).is_some_and(|t| t.ext.salv.deploy.is_some())
    }

    /// Whether `u` is currently prevented from moving by deploy / anchor / hardpoint swap.
    pub fn deploy_blocks_move(&self, u: &Unit) -> bool {
        u.salv.deployed || u.salv.deploy_timer > 0 || u.salv.swap.is_some()
    }

    /// Whether `u` is a deployable turret that cannot fire right now (folded or transitioning).
    pub fn deploy_blocks_fire(&self, u: &Unit) -> bool {
        if !self.salvage_active {
            return false;
        }
        self.catalog
            .get(&u.type_id)
            .and_then(|t| t.ext.salv.deploy.as_ref())
            .is_some_and(|d| d.mode == DeployMode::Turret && (!u.salv.deployed || u.salv.deploy_timer > 0))
    }

    /// Whether `u` is a mobile power unit that is not anchored (produces 0 energy).
    pub(super) fn deploy_blocks_power(&self, u: &Unit) -> bool {
        if !self.salvage_active {
            return false;
        }
        self.catalog
            .get(&u.type_id)
            .and_then(|t| t.ext.salv.deploy.as_ref())
            .is_some_and(|d| d.mode == DeployMode::Power && (!u.salv.deployed || u.salv.deploy_timer > 0))
    }

    /// Build-rate percentage of a mobile factory due to its anchor state (100 = anchored / normal).
    pub(super) fn crawler_build_rate_pct(&self, u: &Unit) -> i64 {
        if !self.salvage_active {
            return 100;
        }
        if let Some(d) = self.catalog.get(&u.type_id).and_then(|t| t.ext.salv.deploy.as_ref())
            && d.mode == DeployMode::Factory
            && (!u.salv.deployed || u.salv.deploy_timer > 0)
        {
            let fac_pct = self.salvage_rule(u.army).map(|r| r.mobile_build_pct).unwrap_or(d.moving_build_pct);
            return fac_pct.min(d.moving_build_pct).max(1);
        }
        100
    }

    /// Applies the salvage faction's near-wreck build discount (e.g. -15 % mass within 10 m).
    pub(super) fn wreck_discounted_mass(&self, army: ArmyId, pos: (i64, i64), cost_mass: i64) -> i64 {
        if !self.salvage_active || self.wrecks.is_empty() {
            return cost_mass;
        }
        let Some(rule) = self.salvage_rule(army) else {
            return cost_mass;
        };
        if rule.wreck_discount_pct <= 0 || rule.wreck_discount_radius <= 0 {
            return cost_mass;
        }
        if self.wreck_at(pos, rule.wreck_discount_radius).is_some() {
            (cost_mass * (100 - rule.wreck_discount_pct) / 100).max(SCALE)
        } else {
            cost_mass
        }
    }

    /// Nearest alive friendly hardpoint service point (Field Depot or Crawler) to `from`.
    /// Returns `(id, pos, service_radius + unit.radius)`.
    pub fn nearest_service_point(&self, army: ArmyId, from: (i64, i64)) -> Option<(UnitId, (i64, i64), i64)> {
        self.units
            .values()
            .filter(|u| u.alive && u.army == army && u.carried_by.is_none())
            .filter_map(|u| {
                let sr = self.catalog.get(&u.type_id).map(|t| t.ext.salv.service_radius).unwrap_or(0);
                (sr > 0).then_some((dist_sq(from, (u.pos.x, u.pos.y)), u.id, (u.pos.x, u.pos.y), sr + u.radius))
            })
            .min_by_key(|&(d, id, _, _)| (d, id))
            .map(|(_, id, p, r)| (id, p, r))
    }

    /// Active delivery bonus of a drop-off unit (Refinery gives its bonus while anchored).
    pub fn active_delivery_bonus(&self, u: &Unit) -> i64 {
        let Some(t) = self.catalog.get(&u.type_id) else {
            return 0;
        };
        let b = t.ext.salv.delivery_bonus_pct;
        if b <= 0 {
            return 0;
        }
        if let Some(d) = &t.ext.salv.deploy
            && d.mode == DeployMode::Refinery
            && (!u.salv.deployed || u.salv.deploy_timer > 0)
        {
            return 0;
        }
        b
    }

    /// Nearest alive friendly hold drop-off (Refinery, Crawler, ACU, Junk Yard) to `from`.
    /// When `prefer_bonus` is true, an anchored bonus Refinery within +45 m wins over closer 0 % drops.
    pub fn nearest_drop_off(&self, army: ArmyId, from: (i64, i64), prefer_bonus: bool) -> Option<(UnitId, (i64, i64))> {
        let mut best: Option<(i128, UnitId, (i64, i64))> = None;
        for u in self.units.values() {
            if !u.alive || u.army != army || u.carried_by.is_some() {
                continue;
            }
            let Some(t) = self.catalog.get(&u.type_id) else {
                continue;
            };
            if !t.ext.salv.drop_off {
                continue;
            }
            let p = (u.pos.x, u.pos.y);
            let d = isqrt(dist_sq(from, p));
            let bonus = if prefer_bonus { self.active_delivery_bonus(u) } else { 0 };
            let eff = if bonus > 0 { d.saturating_sub(45 * SCALE) } else { d } as i128;
            if best.is_none_or(|(bd, bid, _)| eff < bd || (eff == bd && u.id < bid)) {
                best = Some((eff, u.id, p));
            }
        }
        best.map(|(_, id, p)| (id, p))
    }

    /// `Command::Deploy`: deploy/anchor (`deployed = true`) or fold/unanchor (`deployed = false`)
    /// every listed deployable unit of `army`.
    pub(super) fn apply_deploy(&mut self, army: ArmyId, units: &[UnitId], deployed: bool) -> bool {
        let mut any = false;
        for &id in units {
            let Some(spec) = self
                .units
                .get(&id)
                .filter(|u| u.alive && u.army == army && u.carried_by.is_none() && u.salv.swap.is_none())
                .and_then(|u| self.catalog.get(&u.type_id))
                .and_then(|t| t.ext.salv.deploy.clone())
            else {
                continue;
            };
            let u = self.units.get_mut(&id).unwrap();
            let already =
                if u.salv.deploy_timer > 0 { u.salv.deploy_target == deployed } else { u.salv.deployed == deployed };
            if already {
                continue;
            }
            if !deployed {
                // Unanchoring / folding disables deployed effects immediately.
                u.salv.deployed = false;
                if spec.mode == DeployMode::Radar {
                    u.radar_radius = 0;
                }
            }
            u.salv.deploy_target = deployed;
            u.salv.deploy_timer = spec.ticks.max(1);
            // Stop movement while deploying/folding; factories keep their production queue!
            u.orders.clear();
            u.path.clear();
            u.path_goal = None;
            u.cur_speed = 0;
            u.moving = false;
            any = true;
        }
        any
    }

    /// A deployed (anchored / unfolded) unit whose next order is a move folds first: the
    /// order waits until the fold finishes, so a move command works on deployables directly.
    pub(super) fn salvage_auto_fold(&mut self, id: UnitId) {
        let Some(u) = self.units.get(&id) else {
            return;
        };
        if !u.salv.deployed
            || u.salv.deploy_timer > 0
            || !matches!(
                u.orders.front(),
                Some(UnitOrder::Move { .. } | UnitOrder::AttackMove { .. } | UnitOrder::Patrol { .. })
            )
        {
            return;
        }
        let Some(spec) = self.catalog.get(&u.type_id).and_then(|t| t.ext.salv.deploy.clone()) else {
            return;
        };
        let u = self.units.get_mut(&id).unwrap();
        u.salv.deployed = false;
        u.salv.deploy_target = false;
        u.salv.deploy_timer = spec.ticks.max(1);
        if spec.mode == DeployMode::Radar {
            u.radar_radius = 0;
        }
    }

    /// `Command::SwapHardpoint`: order units with modular hardpoints to swap to `option`
    /// at the nearest Field Depot or Crawler (auto-moving into service range if needed).
    pub(super) fn apply_swap_hardpoint(&mut self, army: ArmyId, units: &[UnitId], option: u8) -> bool {
        if self.nearest_service_point(army, (0, 0)).is_none() {
            return false;
        }
        let mut any = false;
        for &id in units {
            let valid = self.units.get(&id).is_some_and(|u| {
                u.alive
                    && u.army == army
                    && u.carried_by.is_none()
                    && self.catalog.get(&u.type_id).and_then(|t| t.ext.salv.hardpoints.as_ref()).is_some_and(|hp| {
                        (option as usize) < hp.options.len() && (u.salv.hardpoint != option || u.salv.swap.is_some())
                    })
            });
            if !valid {
                continue;
            }
            let u = self.units.get_mut(&id).unwrap();
            u.salv.swap = None;
            u.orders.clear();
            u.path.clear();
            u.path_goal = None;
            u.orders.push_back(UnitOrder::SwapHardpoint { option });
            any = true;
        }
        any
    }

    /// `Command::ScrapUnit`: scrap own non-commander units on the spot, leaving a wreck
    /// worth `scrap_return_pct` (60 %) of mass cost plus 100 % of any carried hold.
    pub(super) fn apply_scrap_units(&mut self, army: ArmyId, units: &[UnitId]) -> bool {
        let scrap_pct = self.salvage_rule(army).map(|r| r.scrap_return_pct).unwrap_or(60);
        let mut any = false;
        for &id in units {
            let info = self.units.get(&id).and_then(|u| {
                if !u.alive || u.army != army || u.role == Role::Commander || u.carried_by.is_some() {
                    return None;
                }
                let cost = self.catalog.get(&u.type_id).map(|t| t.cost_mass).unwrap_or(0);
                Some((u.type_id.clone(), u.pos, cost, u.salv.hold, u.is_immobile_structure(), u.role.is_structure()))
            });
            let Some((type_id, pos, cost_mass, hold, immobile, is_struct)) = info else {
                continue;
            };
            self.cancel_build(id);
            // Rules 63 (#121): a scrapped carrier's passengers die with it
            // through the normal death path, not left pointing at it.
            self.doom_passengers(id);
            let wreck_mass = (cost_mass * scrap_pct / 100) + hold;
            if let Some(u) = self.units.get_mut(&id) {
                u.alive = false;
                u.hp = 0;
                u.salv.hold = 0;
                u.orders.clear();
            }
            self.armies[army as usize].units_lost += 1;
            if immobile {
                self.walls_dirty = true;
            }
            if is_struct {
                self.adjacency_dirty = true;
            }
            if wreck_mass > 0 {
                self.wrecks.insert(id, Wreck { id, type_id, pos, mass_left: wreck_mass });
            }
            any = true;
        }
        any
    }

    /// Credits reclaimed mass from a unit's reclaim action: into the unit's hold if it has
    /// one (and heals nearby reclaim-healing units such as the Junk Golem), else directly
    /// into army mass. Returns the amount actually taken (clamped by free hold space).
    pub(super) fn harvest_reclaim_mass(&mut self, reclaimer: UnitId, army: ArmyId, available: i64, gain: i64) -> i64 {
        let (hold_cap, cur_hold, rpos) = match self.units.get(&reclaimer) {
            Some(u) => (self.unit_hold_cap(u), u.salv.hold, (u.pos.x, u.pos.y)),
            None => return 0,
        };
        if hold_cap > 0 {
            let free = (hold_cap - cur_hold).max(0);
            let taken = available.min(gain).min(free);
            if taken > 0 {
                if let Some(u) = self.units.get_mut(&reclaimer) {
                    u.salv.hold += taken;
                }
                self.heal_reclaim_allies(army, rpos, taken);
            }
            taken
        } else {
            let taken = available.min(gain);
            if taken > 0 {
                let a = &mut self.armies[army as usize];
                a.mass = (a.mass + taken).min(a.mass_cap.max(a.mass));
                a.mass_from_reclaim += taken;
            }
            taken
        }
    }

    /// Heals nearby friendly units with `reclaim_heal_radius > 0` (Junk Golem: 1 HP per 2 mass).
    fn heal_reclaim_allies(&mut self, army: ArmyId, from: (i64, i64), mass_taken: i64) {
        let heal = mass_taken / 2;
        if heal <= 0 {
            return;
        }
        let targets: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| u.alive && u.army == army && u.hp < u.max_hp && u.carried_by.is_none())
            .filter(|u| {
                self.catalog.get(&u.type_id).is_some_and(|t| {
                    let r = t.ext.salv.reclaim_heal_radius;
                    r > 0 && dist_sq(from, (u.pos.x, u.pos.y)) <= (r as i128) * (r as i128)
                })
            })
            .map(|u| u.id)
            .collect();
        for tid in targets {
            if let Some(u) = self.units.get_mut(&tid) {
                u.hp = (u.hp + heal).min(u.max_hp);
            }
        }
    }

    /// Per-tick salvage pass: deploy timers, hardpoint swaps, scrapyard rebuild countdowns,
    /// plus 2 Hz hold transfers / deliveries and 1 Hz hauler auto-ferry, Junk Yard prop
    /// conversion, and Scrap Leviathan auto-reclaim + rebuild starts.
    pub(super) fn step_salvage(&mut self) {
        if !self.salvage_active {
            return;
        }
        self.step_deploy_timers();
        self.step_hardpoint_swaps();
        self.step_rebuild_jobs();
        if self.tick.is_multiple_of(5) {
            self.step_hold_logistics();
        }
        if self.tick == 1 || self.tick.is_multiple_of(TICK_HZ) {
            self.step_hauler_auto_ferry();
            self.step_picker_self_delivery();
            self.step_prop_harvesters();
            self.step_scrapyards();
        }
    }

    fn step_deploy_timers(&mut self) {
        let mut radar_done: Vec<(UnitId, bool)> = Vec::new();
        let mut deployed_by: Vec<ArmyId> = Vec::new();
        for u in self.units.values_mut() {
            if !u.alive || u.salv.deploy_timer == 0 {
                continue;
            }
            u.salv.deploy_timer -= 1;
            if u.salv.deploy_timer == 0 {
                u.salv.deployed = u.salv.deploy_target;
                radar_done.push((u.id, u.salv.deployed));
                if u.salv.deployed {
                    deployed_by.push(u.army);
                }
            }
        }
        for a in deployed_by {
            self.armies[a as usize].salvage_events[1] += 1;
        }
        for (id, deployed) in radar_done {
            if let Some(rad) = self
                .units
                .get(&id)
                .and_then(|u| self.catalog.get(&u.type_id))
                .filter(|t| t.ext.salv.deploy.as_ref().is_some_and(|d| d.mode == DeployMode::Radar))
                .map(|t| if deployed { t.radar_radius } else { 0 })
                && let Some(u) = self.units.get_mut(&id)
            {
                u.radar_radius = rad;
            }
        }
    }

    fn step_hardpoint_swaps(&mut self) {
        let ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| {
                u.alive
                    && u.carried_by.is_none()
                    && (u.salv.swap.is_some() || matches!(u.orders.front(), Some(UnitOrder::SwapHardpoint { .. })))
            })
            .map(|u| u.id)
            .collect();
        for id in ids {
            // Start the swap once within service radius of a friendly Field Depot or Crawler.
            if self.units[&id].salv.swap.is_none()
                && let Some(UnitOrder::SwapHardpoint { option }) = self.units[&id].orders.front().cloned()
            {
                let (army, pos, radius, type_id) = {
                    let u = &self.units[&id];
                    (u.army, (u.pos.x, u.pos.y), u.radius, u.type_id.clone())
                };
                let Some((_, spos, sreach)) = self.nearest_service_point(army, pos) else {
                    self.units.get_mut(&id).unwrap().orders.pop_front();
                    continue;
                };
                let reach = (sreach + radius) as i128;
                if dist_sq(pos, spos) > reach * reach {
                    continue;
                }
                let Some((cost_m, cost_e, ticks)) = self.catalog.get(&type_id).and_then(|t| {
                    let hp = t.ext.salv.hardpoints.as_ref()?;
                    if (option as usize) >= hp.options.len() {
                        return None;
                    }
                    Some((t.cost_mass * hp.cost_pct / 100, t.cost_energy * hp.cost_pct / 100, hp.swap_ticks.max(1)))
                }) else {
                    self.units.get_mut(&id).unwrap().orders.pop_front();
                    continue;
                };
                let project =
                    ConstructionProject::new(u64::from(id), cost_m, cost_e, i64::from(ticks) * SWAP_RATE, SWAP_RATE);
                let u = self.units.get_mut(&id).unwrap();
                u.salv.swap = Some(HardpointSwap { option, project });
                u.stunned = u.stunned.max(2);
                u.cur_speed = 0;
                u.moving = false;
            }
            if self.units[&id].salv.swap.is_none() {
                continue;
            }
            let done = {
                let u = self.units.get_mut(&id).unwrap();
                u.stunned = u.stunned.max(2);
                let sw = u.salv.swap.as_mut().unwrap();
                let a = &mut self.armies[u.army as usize];
                let mut stock = (a.mass, a.energy);
                let done = sw.project.step(&mut stock);
                a.mass = stock.0;
                a.energy = stock.1;
                done
            };
            if done {
                let (option, ev, army) = {
                    let u = self.units.get_mut(&id).unwrap();
                    let sw = u.salv.swap.take().unwrap();
                    u.salv.hardpoint = sw.option;
                    u.stunned = 0;
                    if matches!(u.orders.front(), Some(UnitOrder::SwapHardpoint { .. })) {
                        u.orders.pop_front();
                    }
                    (sw.option, (u.pos.x, u.pos.y, u.altitude + 2 * SCALE), u.army)
                };
                let _ = option;
                self.armies[army as usize].salvage_events[0] += 1;
                self.refresh_abilities(id);
                self.emit_event(SimEvent::UpgradeComplete { pos: ev, army });
            }
        }
    }

    /// 2 Hz hold transfers (reclaimers -> nearby haulers) and deliveries (holds -> nearby drop-offs).
    fn step_hold_logistics(&mut self) {
        let ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none() && u.salv.hold > 0)
            .map(|u| u.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        // Snapshot haulers and drop-offs once per pass (ascending UnitId).
        let haulers: Vec<HoldSite> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none())
            .filter_map(|u| {
                let t = self.catalog.get(&u.type_id)?;
                t.ext.salv.is_hauler.then_some((u.id, u.army, (u.pos.x, u.pos.y), u.radius, self.unit_hold_cap(u)))
            })
            .collect();
        let dropoffs: Vec<HoldSite> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none())
            .filter_map(|u| {
                let t = self.catalog.get(&u.type_id)?;
                t.ext.salv.drop_off.then_some((
                    u.id,
                    u.army,
                    (u.pos.x, u.pos.y),
                    u.radius,
                    self.active_delivery_bonus(u),
                ))
            })
            .collect();

        // 1. Transfer from non-hauler, non-drop-off hold-carriers into nearby haulers.
        for &id in &ids {
            let (army, pos, rad, hold, skip) = {
                let u = &self.units[&id];
                let t = self.catalog.get(&u.type_id);
                let skip = t.is_none_or(|t| {
                    t.ext.salv.is_hauler
                        || t.ext.salv.drop_off
                        || t.ext.salv.rebuild.is_some()
                        || t.ext.salv.ammo_mass_per_shot > 0
                });
                (u.army, (u.pos.x, u.pos.y), u.radius, u.salv.hold, skip)
            };
            if skip || hold <= 0 {
                continue;
            }
            let transfer_r = self.salvage_rule(army).map(|r| r.transfer_radius).unwrap_or(12 * SCALE);
            let mut best: Option<(i128, UnitId, i64)> = None;
            for &(hid, harmy, hpos, hrad, hcap) in &haulers {
                if harmy != army || hid == id {
                    continue;
                }
                let cur = self.units[&hid].salv.hold;
                let free = (hcap - cur).max(0);
                if free <= 0 {
                    continue;
                }
                let reach = (transfer_r + rad + hrad) as i128;
                let d = dist_sq(pos, hpos);
                if d <= reach * reach && best.is_none_or(|(bd, bid, _)| d < bd || (d == bd && hid < bid)) {
                    best = Some((d, hid, free));
                }
            }
            if let Some((_, hid, free)) = best {
                let amt = hold.min(free);
                self.units.get_mut(&id).unwrap().salv.hold -= amt;
                self.units.get_mut(&hid).unwrap().salv.hold += amt;
            }
        }

        // 2. Deliver from any hold-carrier (excluding scrapyard / ammo hoppers) to a nearby drop-off.
        let deliver_ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none() && u.salv.hold > 0)
            .map(|u| u.id)
            .collect();
        for id in deliver_ids {
            let (army, pos, rad, hold, skip) = {
                let u = &self.units[&id];
                let t = self.catalog.get(&u.type_id);
                let skip = t.is_none_or(|t| t.ext.salv.rebuild.is_some() || t.ext.salv.ammo_mass_per_shot > 0);
                (u.army, (u.pos.x, u.pos.y), u.radius, u.salv.hold, skip)
            };
            if skip || hold <= 0 {
                continue;
            }
            let deliv_r = self.salvage_rule(army).map(|r| r.delivery_radius).unwrap_or(15 * SCALE);
            // Pick the highest-bonus drop-off within delivery_radius.
            let mut best_bonus: Option<i64> = None;
            for &(_, darmy, dpos, drad, bonus) in &dropoffs {
                if darmy != army {
                    continue;
                }
                let reach = (deliv_r + rad + drad) as i128;
                if dist_sq(pos, dpos) <= reach * reach {
                    best_bonus = Some(best_bonus.map_or(bonus, |b| b.max(bonus)));
                }
            }
            let Some(bonus) = best_bonus else {
                continue;
            };
            let a = &mut self.armies[army as usize];
            let room = (a.mass_cap - a.mass).max(0);
            if room <= 0 {
                continue;
            }
            // Only transfer what fits in storage (no mass wasted on delivery).
            let max_raw = if bonus > 0 { ((room as i128 * 100) / (100 + bonus) as i128) as i64 } else { room };
            let take = hold.min(max_raw.max(1));
            let credit = ((take as i128 * (100 + bonus) as i128) / 100) as i64;
            let credit = credit.min(room);
            if take > 0 && credit > 0 {
                a.mass += credit;
                a.mass_from_reclaim += credit;
                self.units.get_mut(&id).unwrap().salv.hold = (hold - take).max(0);
            }
        }
    }

    /// 1 Hz hauler auto-ferry: idle or auto-ferrying haulers shuttle between salvage
    /// reclaimers carrying mass and the nearest friendly drop-off (preferring anchored Refineries).
    fn step_hauler_auto_ferry(&mut self) {
        let hauler_ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| {
                u.alive
                    && u.carried_by.is_none()
                    && u.stunned == 0
                    && (u.orders.is_empty() || u.salv.ferry_target.is_some())
                    && self.catalog.get(&u.type_id).is_some_and(|t| t.ext.salv.is_hauler)
            })
            .map(|u| u.id)
            .collect();
        if hauler_ids.is_empty() {
            return;
        }
        let mut claimed_pickups: BTreeMap<UnitId, u32> = BTreeMap::new();
        for hid in hauler_ids {
            let (army, hpos, hrad, hold, cap) = {
                let u = &self.units[&hid];
                (u.army, (u.pos.x, u.pos.y), u.radius, u.salv.hold, self.unit_hold_cap(u))
            };
            let deliv_r = self.salvage_rule(army).map(|r| r.delivery_radius).unwrap_or(15 * SCALE);
            let transfer_r = self.salvage_rule(army).map(|r| r.transfer_radius).unwrap_or(12 * SCALE);

            // Check for reclaimers with mass waiting to be picked up.
            let pickup = self
                .units
                .values()
                .filter(|u| {
                    u.alive
                        && u.army == army
                        && u.id != hid
                        && u.carried_by.is_none()
                        && u.salv.hold >= 20 * SCALE
                        && self.catalog.get(&u.type_id).is_some_and(|t| {
                            !t.ext.salv.is_hauler
                                && !t.ext.salv.drop_off
                                && t.ext.salv.rebuild.is_none()
                                && t.ext.salv.ammo_mass_per_shot == 0
                        })
                })
                .map(|u| {
                    let claims = i128::from(*claimed_pickups.get(&u.id).unwrap_or(&0));
                    let d = isqrt(dist_sq(hpos, (u.pos.x, u.pos.y))) as i128;
                    let pcap = self.unit_hold_cap(u).max(1);
                    let full_bonus: i128 = if u.salv.hold * 5 >= pcap * 4 { -40 * SCALE as i128 } else { 0 };
                    (claims * 100 * SCALE as i128 + d + full_bonus, u.id, (u.pos.x, u.pos.y), u.radius)
                })
                .min_by_key(|&(score, id, _, _)| (score, id));

            let should_deliver = hold >= cap / 2 || (hold > 0 && pickup.is_none());
            if should_deliver {
                if let Some((did, dpos)) = self.nearest_drop_off(army, hpos, true) {
                    let drad = self.units.get(&did).map(|u| u.radius).unwrap_or(0);
                    let reach = (deliv_r + hrad + drad - 2 * SCALE).max(2 * SCALE) as i128;
                    let cur_goal = match self.units[&hid].orders.front() {
                        Some(UnitOrder::Move { x, y }) => Some((*x, *y)),
                        _ => None,
                    };
                    if dist_sq(hpos, dpos) > reach * reach {
                        if cur_goal.is_none_or(|g| dist_sq(g, dpos) > (6 * SCALE as i128).pow(2)) {
                            let goal = self.reachable_goal(hid, dpos);
                            let u = self.units.get_mut(&hid).unwrap();
                            u.orders.clear();
                            u.orders.push_back(UnitOrder::Move { x: goal.0, y: goal.1 });
                            u.salv.ferry_target = Some(did);
                        }
                    } else {
                        let u = self.units.get_mut(&hid).unwrap();
                        u.orders.clear();
                        u.salv.ferry_target = Some(did);
                    }
                }
                continue;
            }

            if let Some((_, pid, ppos, prad)) = pickup {
                *claimed_pickups.entry(pid).or_insert(0) += 1;
                let reach = (transfer_r + hrad + prad - 2 * SCALE).max(2 * SCALE) as i128;
                let cur_goal = match self.units[&hid].orders.front() {
                    Some(UnitOrder::Move { x, y }) => Some((*x, *y)),
                    _ => None,
                };
                if dist_sq(hpos, ppos) > reach * reach {
                    if cur_goal.is_none_or(|g| dist_sq(g, ppos) > (8 * SCALE as i128).pow(2)) {
                        let goal = self.reachable_goal(hid, ppos);
                        let u = self.units.get_mut(&hid).unwrap();
                        u.orders.clear();
                        u.orders.push_back(UnitOrder::Move { x: goal.0, y: goal.1 });
                        u.salv.ferry_target = Some(pid);
                    }
                } else {
                    let u = self.units.get_mut(&hid).unwrap();
                    u.salv.ferry_target = Some(pid);
                }
            } else {
                // Stage near an active reclaimer so we are ready as soon as its hold fills.
                let active_picker = self
                    .units
                    .values()
                    .filter(|u| {
                        u.alive
                            && u.army == army
                            && u.carried_by.is_none()
                            && matches!(u.orders.front(), Some(UnitOrder::Reclaim { .. }))
                            && self.unit_hold_cap(u) > 0
                    })
                    .map(|u| (dist_sq(hpos, (u.pos.x, u.pos.y)), u.id, (u.pos.x, u.pos.y)))
                    .min_by_key(|&(d, id, _)| (d, id));
                if let Some((d2, pid, ppos)) = active_picker {
                    if d2 > (transfer_r as i128).pow(2) {
                        let cur_goal = match self.units[&hid].orders.front() {
                            Some(UnitOrder::Move { x, y }) => Some((*x, *y)),
                            _ => None,
                        };
                        if cur_goal.is_none_or(|g| dist_sq(g, ppos) > (12 * SCALE as i128).pow(2)) {
                            let goal = self.reachable_goal(hid, ppos);
                            let u = self.units.get_mut(&hid).unwrap();
                            u.orders.clear();
                            u.orders.push_back(UnitOrder::Move { x: goal.0, y: goal.1 });
                            u.salv.ferry_target = Some(pid);
                        }
                    }
                } else if self.units[&hid].orders.is_empty() {
                    self.units.get_mut(&hid).unwrap().salv.ferry_target = None;
                }
            }
        }
    }

    /// 1 Hz fallback: if a non-hauler reclaimer's hold is completely full and no friendly
    /// hauler with free capacity is within 80 m, temporarily insert `UnitOrder::DeliverHold`
    /// in front of its queue so it unloads at the nearest drop-off and resumes reclaiming.
    fn step_picker_self_delivery(&mut self) {
        let full_ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| {
                u.alive
                    && u.carried_by.is_none()
                    && u.stunned == 0
                    && !matches!(u.orders.front(), Some(UnitOrder::DeliverHold { .. }))
                    && self.catalog.get(&u.type_id).is_some_and(|t| {
                        !t.ext.salv.is_hauler
                            && !t.ext.salv.drop_off
                            && t.ext.salv.rebuild.is_none()
                            && t.ext.salv.ammo_mass_per_shot == 0
                    })
            })
            .filter(|u| {
                let cap = self.unit_hold_cap(u);
                cap > 0 && u.salv.hold >= cap
            })
            .map(|u| u.id)
            .collect();
        for id in full_ids {
            let (army, pos) = {
                let u = &self.units[&id];
                (u.army, (u.pos.x, u.pos.y))
            };
            let hauler_near = self.units.values().any(|h| {
                h.alive
                    && h.army == army
                    && h.carried_by.is_none()
                    && self.catalog.get(&h.type_id).is_some_and(|t| t.ext.salv.is_hauler)
                    && h.salv.hold < self.unit_hold_cap(h)
                    && dist_sq(pos, (h.pos.x, h.pos.y)) <= (80 * SCALE as i128).pow(2)
            });
            if hauler_near {
                continue;
            }
            if let Some((did, dpos)) = self.nearest_drop_off(army, pos, true) {
                let deliv_r = self.salvage_rule(army).map(|r| r.delivery_radius).unwrap_or(15 * SCALE);
                if dist_sq(pos, dpos) > (deliv_r as i128).pow(2) {
                    self.units.get_mut(&id).unwrap().orders.push_front(UnitOrder::DeliverHold { target: did });
                }
            }
        }
    }

    /// 1 Hz Junk Yard pass: converts nearby map props within `prop_harvest_radius` (40 m)
    /// into mass at `prop_harvest_yield_pct` (50 %).
    fn step_prop_harvesters(&mut self) {
        if self.props.is_empty() {
            return;
        }
        let harvesters: Vec<Harvester> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none() && u.stunned == 0)
            .filter_map(|u| {
                let s = &self.catalog.get(&u.type_id)?.ext.salv;
                (s.prop_harvest_radius > 0 && s.prop_harvest_rate > 0).then_some((
                    u.army,
                    (u.pos.x, u.pos.y),
                    s.prop_harvest_radius,
                    s.prop_harvest_rate,
                    s.prop_harvest_yield_pct,
                ))
            })
            .collect();
        for (army, pos, rad, rate, yield_pct) in harvesters {
            let target = self
                .props
                .within(pos, rad)
                .filter(|(_, _, p)| p.mass > 0 || p.energy > 0)
                .map(|(d, pid, _)| (d, pid))
                .min();
            let Some((_, pid)) = target else {
                continue;
            };
            let (dm, de, done, src) = {
                let pr = self.props.get_mut(&pid).unwrap();
                let dm = pr.mass.min(rate);
                let de = pr.energy.min(rate * 10);
                pr.mass -= dm;
                pr.energy -= de;
                (dm, de, pr.mass <= 0 && pr.energy <= 0, pr.src_xz)
            };
            let credited_m = dm * yield_pct / 100;
            let a = &mut self.armies[army as usize];
            if credited_m > 0 {
                a.mass = (a.mass + credited_m).min(a.mass_cap.max(a.mass));
                a.mass_from_reclaim += credited_m;
            }
            if de > 0 {
                a.energy = (a.energy + de * yield_pct / 100).min(a.energy_cap.max(a.energy));
            }
            if done {
                self.props.remove(&pid);
                self.props_gone.push(src);
            }
        }
    }

    /// 1 Hz auto-reclaim and moving scrapyard rebuild starts (Scrap Leviathan, Wreck Cannon).
    fn step_scrapyards(&mut self) {
        let ids: Vec<UnitId> = self
            .units
            .values()
            .filter(|u| {
                u.alive
                    && u.carried_by.is_none()
                    && u.stunned == 0
                    && self
                        .catalog
                        .get(&u.type_id)
                        .is_some_and(|t| t.ext.salv.auto_reclaim_radius > 0 || t.ext.salv.rebuild.is_some())
            })
            .map(|u| u.id)
            .collect();
        for id in ids {
            let (army, pos, cap, auto_r, auto_rate, rebuild_spec) = {
                let u = &self.units[&id];
                let Some(t) = self.catalog.get(&u.type_id) else {
                    continue;
                };
                (
                    u.army,
                    (u.pos.x, u.pos.y),
                    self.unit_hold_cap(u),
                    t.ext.salv.auto_reclaim_radius,
                    t.ext.salv.auto_reclaim_rate,
                    t.ext.salv.rebuild.clone(),
                )
            };

            // 1. Auto-reclaim nearby wrecks into own hold (in ascending wreck id order).
            if auto_r > 0 && auto_rate > 0 && !self.wrecks.is_empty() {
                let r2 = (auto_r as i128) * (auto_r as i128);
                let mut budget = auto_rate;
                let near_wrecks: Vec<UnitId> = self
                    .wrecks
                    .iter()
                    .filter(|(_, w)| dist_sq(pos, (w.pos.x, w.pos.y)) <= r2)
                    .map(|(&wid, _)| wid)
                    .collect();
                let fac_cat = self
                    .armies
                    .get(army as usize)
                    .and_then(|a| self.catalog.factions.get(a.faction))
                    .map(|f| f.category.clone())
                    .unwrap_or_default();
                for wid in near_wrecks {
                    let cur = self.units[&id].salv.hold;
                    let free = (cap - cur).max(0);
                    if budget <= 0 || free <= 0 {
                        break;
                    }
                    let (wtype, harvested, empty) = {
                        let w = self.wrecks.get_mut(&wid).unwrap();
                        let take = w.mass_left.min(budget).min(free);
                        w.mass_left -= take;
                        (w.type_id.clone(), take, w.mass_left <= 0)
                    };
                    if harvested > 0 {
                        budget -= harvested;
                        let u = self.units.get_mut(&id).unwrap();
                        u.salv.hold += harvested;
                        self.armies[army as usize].mass_from_reclaim += harvested;
                        if let Some(rb) = &rebuild_spec {
                            let cand = self.catalog.get(&wtype).and_then(|wt| {
                                if matches!(wt.role, Role::Mobile | Role::Engineer)
                                    && wt.tier <= rb.max_tier
                                    && wt.ext.categories.iter().any(|c| c == &fac_cat)
                                {
                                    Some(wt.id.clone())
                                } else if wt.tier >= 2 && !rb.fallback_t2.is_empty() {
                                    Some(rb.fallback_t2.clone())
                                } else if !rb.fallback_t1.is_empty() {
                                    Some(rb.fallback_t1.clone())
                                } else {
                                    None
                                }
                            });
                            if let Some(ct) = cand
                                && u.salv.wreck_queue.len() < 8
                            {
                                u.salv.wreck_queue.push(ct);
                            }
                        }
                    }
                    if empty {
                        self.wrecks.remove(&wid);
                    }
                }
            }

            // 2. Scrapyard rebuild start (50 % cost from hold, 4 s, cap 2 per 10 s).
            let Some(rb) = rebuild_spec else {
                continue;
            };
            if self.units[&id].salv.rebuild.is_some() || self.at_unit_cap(army) {
                continue;
            }
            let tick = self.tick;
            {
                let u = self.units.get_mut(&id).unwrap();
                u.salv.rebuild_ticks.retain(|&t| tick.saturating_sub(t) < rb.window_ticks);
                if u.salv.rebuild_ticks.len() >= usize::from(rb.cap_per_window) {
                    continue;
                }
            }
            // Pick a rebuild candidate: queued scavenged wreck first, else a live wreck in radius.
            let candidate = if !self.units[&id].salv.wreck_queue.is_empty() {
                Some((true, self.units[&id].salv.wreck_queue[0].clone()))
            } else {
                let r2 = (rb.radius as i128) * (rb.radius as i128);
                let fac_cat = self
                    .armies
                    .get(army as usize)
                    .and_then(|a| self.catalog.factions.get(a.faction))
                    .map(|f| f.category.clone())
                    .unwrap_or_default();
                self.wrecks.values().find(|w| dist_sq(pos, (w.pos.x, w.pos.y)) <= r2).and_then(|w| {
                    let wt = self.catalog.get(&w.type_id)?;
                    if matches!(wt.role, Role::Mobile | Role::Engineer)
                        && wt.tier <= rb.max_tier
                        && wt.ext.categories.iter().any(|c| c == &fac_cat)
                    {
                        Some((false, wt.id.clone()))
                    } else if wt.tier >= 2 && !rb.fallback_t2.is_empty() {
                        Some((false, rb.fallback_t2.clone()))
                    } else if !rb.fallback_t1.is_empty() {
                        Some((false, rb.fallback_t1.clone()))
                    } else {
                        None
                    }
                })
            };
            let Some((from_queue, target_ty)) = candidate else {
                continue;
            };
            let Some(cost) = self.catalog.get(&target_ty).map(|t| (t.cost_mass * rb.cost_pct / 100).max(SCALE)) else {
                if from_queue {
                    self.units.get_mut(&id).unwrap().salv.wreck_queue.remove(0);
                }
                continue;
            };
            let u = self.units.get_mut(&id).unwrap();
            if u.salv.hold >= cost {
                u.salv.hold -= cost;
                if from_queue {
                    u.salv.wreck_queue.remove(0);
                }
                u.salv.rebuild = Some(RebuildJob { unit_type: target_ty, ticks_left: rb.ticks });
            }
        }
    }

    fn step_rebuild_jobs(&mut self) {
        let ids: Vec<UnitId> =
            self.units.values().filter(|u| u.alive && u.salv.rebuild.is_some()).map(|u| u.id).collect();
        for id in ids {
            let finished = {
                let u = self.units.get_mut(&id).unwrap();
                let rb = u.salv.rebuild.as_mut().unwrap();
                rb.ticks_left = rb.ticks_left.saturating_sub(1);
                if rb.ticks_left == 0 {
                    Some((u.army, (u.pos.x, u.pos.y), u.radius, u.salv.rebuild.take().unwrap().unit_type))
                } else {
                    None
                }
            };
            if let Some((army, pos, rad, unit_type)) = finished {
                let exit = self.clamp_to_map(pos.0, pos.1 + rad + 2 * SCALE);
                if let Some(nid) = self.spawn_unit(army, &unit_type, exit) {
                    let free = self.walkable_near(nid, exit);
                    if let Some(nu) = self.units.get_mut(&nid) {
                        nu.pos = Vec2 { x: free.0, y: free.1 };
                    }
                    self.armies[army as usize].units_built += 1;
                    self.armies[army as usize].salvage_events[2] += 1;
                    self.emit_event(SimEvent::BuildSpark { pos: (free.0, free.1, 2 * SCALE), army });
                }
                let tick = self.tick;
                if let Some(u) = self.units.get_mut(&id) {
                    u.salv.rebuild_ticks.push(tick);
                }
            }
        }
    }

    /// Consumes per-shot scrap ammo for weapons on units with `ammo_mass_per_shot > 0`
    /// (Wreck Cannon): prefers own hold, falls back to army mass storage. Returns true if paid.
    pub(super) fn try_pay_scrap_ammo(&mut self, unit_id: UnitId) -> bool {
        if !self.salvage_active {
            return true;
        }
        let Some((army, cost, hold)) = self.units.get(&unit_id).and_then(|u| {
            let c = self.catalog.get(&u.type_id)?.ext.salv.ammo_mass_per_shot;
            (c > 0).then_some((u.army, c, u.salv.hold))
        }) else {
            return true;
        };
        if hold >= cost {
            self.units.get_mut(&unit_id).unwrap().salv.hold -= cost;
            true
        } else if self.armies[army as usize].mass >= cost {
            self.armies[army as usize].mass -= cost;
            true
        } else {
            false
        }
    }
}
