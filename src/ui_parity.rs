//! Phase 100: FA interface parity — the client-side models behind the new HUD pieces.
//!
//! - [`UnitView`]: the unit-view panel (FA's bottom-right "unit view"): health, shield,
//!   fuel, veterancy progress, kills, DPS (Phase 97 fire-cycle numbers), range, speed,
//!   per-unit economy, build / upgrade / enhancement progress and enhancement slots.
//! - [`selection_groups`] + [`SubgroupCycle`]: the multi-selection grid (one cell per unit
//!   type; click narrows, Shift+click removes the type, Ctrl+click keeps one unit) and
//!   Tab-style sub-group cycling.
//! - [`EnhQueue`]: queued ACU / SCU enhancements per unit with prerequisite chains (FAF
//!   queues a missing prerequisite — and the removal of a conflicting branch — first). The
//!   sim installs one enhancement per `Command::Enhance`, so the queue lives client-side and
//!   issues the next one when the previous finishes: no new command, no protocol change.
//! - [`UnitEcon`]: per-unit mass / energy income and drain (unit view and economy overlay).
//! - [`PingWheel`]: the radial ping / marker menu.
//! - [`UiSound`]: UI sound requests (click, rollover, error, transmissions, objectives ...)
//!   that the audio side turns into FA `Interface` cues.
//!
//! Nothing here touches the simulation except through ordinary local commands.

use std::collections::{BTreeMap, HashSet, VecDeque};

use crate::play::PlaySession;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{
    AdjAffect, AdjLink, AdjState, Command, EnhancementSpec, Role, Skirmish, Unit, UnitId, UnitOrder,
    unit_adjacency_links,
};

// ---------------------------------------------------------------------------
// UI sounds
// ---------------------------------------------------------------------------

/// Faction of a transmission chirp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CommFaction {
    Uef,
    Aeon,
    Cybran,
    Seraphim,
}

impl CommFaction {
    /// From an FA strings-table / faction name (`None` for `NONE` and unknown).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "uef" => Some(Self::Uef),
            "aeon" => Some(Self::Aeon),
            "cybran" => Some(Self::Cybran),
            "seraphim" => Some(Self::Seraphim),
            _ => None,
        }
    }

    fn cue_key(self) -> &'static str {
        match self {
            Self::Uef => "UEF",
            Self::Aeon => "AEON",
            Self::Cybran => "CYB",
            Self::Seraphim => "SER",
        }
    }
}

/// A UI sound request (played by `audio_play::GameAudio`, never by the sim).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum UiSound {
    /// HUD button press / rollover.
    Click,
    Rollover,
    /// Command card tech tab / category chip.
    TabClick,
    TabRollover,
    /// Rejected input (nothing to upgrade, blocked site, locked enhancement, ...).
    Error,
    /// Enhancement queued / enhancement row rollover.
    Enhance,
    EnhanceRollover,
    /// Selection grid narrowed / sub-group cycled.
    SubgroupCycle,
    /// Economy overlay toggled.
    Economy,
    /// Ping wheel opened / ping or marker sent / ally ping or marker received.
    WheelOpen,
    PingSent,
    PingReceived,
    /// Mission objectives.
    ObjectiveNew,
    ObjectiveComplete,
    ObjectiveFailed,
    /// Transmission window opens / closes (portrait chirp).
    CommIn(Option<CommFaction>),
    CommOut(Option<CommFaction>),
    /// Score screen / pause menu.
    ScoreOpen,
    ScoreClose,
    MenuOpen,
    MenuClose,
    /// Camera bookmarks.
    CameraSave,
    CameraRecall,
}

impl UiSound {
    /// The FA `Interface` cue.
    pub fn cue(self) -> String {
        match self {
            Self::Click => "UI_MFD_Click".into(),
            Self::Rollover => "UI_MFD_Rollover".into(),
            Self::TabClick => "UI_Tab_Click_01".into(),
            Self::TabRollover => "UI_Tab_Rollover_01".into(),
            Self::Error => "UI_Input_Error".into(),
            Self::Enhance => "UI_Enhancements_Click".into(),
            Self::EnhanceRollover => "UI_Enhancements_Rollover".into(),
            Self::SubgroupCycle => "UI_Tab_Click_02".into(),
            Self::Economy => "UI_Economy_Click".into(),
            Self::WheelOpen => "UI_Mini_Rollover".into(),
            Self::PingSent => "UI_Mini_MouseDown".into(),
            Self::PingReceived => "UI_Announcement_Open".into(),
            Self::ObjectiveNew => "UI_Objective_Description".into(),
            Self::ObjectiveComplete => "UI_Objective_Checked".into(),
            Self::ObjectiveFailed => "UI_Menu_Error_01".into(),
            Self::CommIn(f) => format!("UI_Comm_{}_In", f.unwrap_or(CommFaction::Uef).cue_key()),
            Self::CommOut(f) => format!("UI_Comm_{}_Out", f.unwrap_or(CommFaction::Uef).cue_key()),
            Self::ScoreOpen => "UI_Score_Window_Open".into(),
            Self::ScoreClose => "UI_Score_Window_Close".into(),
            Self::MenuOpen => "UI_Main_Window_Open".into(),
            Self::MenuClose => "UI_Main_Window_Close".into(),
            Self::CameraSave => "UI_Camera_Save_Position".into(),
            Self::CameraRecall => "UI_Camera_Recall_Position".into(),
        }
    }

    /// Every request kind (cue coverage reports / tests).
    pub fn all() -> Vec<UiSound> {
        let mut v = vec![
            Self::Click,
            Self::Rollover,
            Self::TabClick,
            Self::TabRollover,
            Self::Error,
            Self::Enhance,
            Self::EnhanceRollover,
            Self::SubgroupCycle,
            Self::Economy,
            Self::WheelOpen,
            Self::PingSent,
            Self::PingReceived,
            Self::ObjectiveNew,
            Self::ObjectiveComplete,
            Self::ObjectiveFailed,
            Self::ScoreOpen,
            Self::ScoreClose,
            Self::MenuOpen,
            Self::MenuClose,
            Self::CameraSave,
            Self::CameraRecall,
        ];
        for f in [None, Some(CommFaction::Aeon), Some(CommFaction::Cybran), Some(CommFaction::Seraphim)] {
            v.push(Self::CommIn(f));
            v.push(Self::CommOut(f));
        }
        v
    }

    /// Rollover sounds of a HUD element (`None`: silent).
    pub fn rollover_for(action: crate::hud::HudAction) -> Option<UiSound> {
        use crate::hud::HudAction as H;
        match action {
            H::CardTab(_) | H::CardGroup(_) | H::CardPage => Some(Self::TabRollover),
            H::EnhanceRow(_) => Some(Self::EnhanceRollover),
            _ => Some(Self::Rollover),
        }
    }

    /// Click sound of a HUD element.
    pub fn click_for(action: crate::hud::HudAction) -> UiSound {
        use crate::hud::HudAction as H;
        match action {
            H::CardTab(_) | H::CardGroup(_) | H::CardPage => Self::TabClick,
            H::SelGroup(_) => Self::SubgroupCycle,
            _ => Self::Click,
        }
    }
}

/// Front-end (menu) sound cues.
pub mod menu_cues {
    pub const ROLLOVER: &str = "UI_Menu_Rollover_Sml";
    pub const CLICK: &str = "UI_Menu_MouseDown_Sml";
    pub const BACK: &str = "UI_Back_MouseDown";
    pub const ACCEPT: &str = "UI_Menu_Accept_01";
    pub const ERROR: &str = "UI_Menu_Error_01";
    pub const ALL: [&str; 5] = [ROLLOVER, CLICK, BACK, ACCEPT, ERROR];
}

// ---------------------------------------------------------------------------
// Per-unit economy
// ---------------------------------------------------------------------------

/// Per-unit resource flow, per second (whole units).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UnitEcon {
    pub mass_in: f32,
    pub mass_out: f32,
    pub energy_in: f32,
    pub energy_out: f32,
    /// Part of `*_out` that `step_income` already nets out of `Army::income_*` (structure
    /// maintenance actually paid), milli per tick — the top bar adds it back so its `+income`
    /// is gross and the upkeep shows once, in `-drain`.
    pub upkeep_mass_tick: i64,
    pub upkeep_energy_tick: i64,
    /// Phase 180: production before adjacency multipliers (per second).
    pub mass_in_base: f32,
    pub energy_in_base: f32,
    /// Phase 180: consumption before adjacency multipliers (per second).
    pub mass_out_base: f32,
    pub energy_out_base: f32,
    /// Phase 180: upkeep part of `*_out` (maintenance, shield, enhancement upkeep).
    pub mass_out_upkeep: f32,
    pub energy_out_upkeep: f32,
    /// Phase 180: active part of `*_out` (build / upgrade / enhance / silo / weapon drain).
    pub mass_out_active: f32,
    pub energy_out_active: f32,
    /// Phase 180: consumption the army actually pays at its current efficiency
    /// (equals `*_out` unless the army stalls).
    pub mass_out_actual: f32,
    pub energy_out_actual: f32,
    /// Phase 180: the army cannot fully pay this unit's consumption right now.
    pub stalling: bool,
    /// Phase 197: economy-rank bonus (percent) already included in `*_in`; the
    /// adjacency note divides it back out so ranks are never shown as adjacency.
    pub rank_pct: i64,
}

impl UnitEcon {
    pub fn is_zero(&self) -> bool {
        self.mass_in == 0.0 && self.mass_out == 0.0 && self.energy_in == 0.0 && self.energy_out == 0.0
    }

    pub fn mass_net(&self) -> f32 {
        self.mass_in - self.mass_out
    }

    pub fn energy_net(&self) -> f32 {
        self.energy_in - self.energy_out
    }

    /// Phase 180: sums another unit's flow into this one (selection totals).
    pub fn add(&mut self, o: &Self) {
        self.mass_in += o.mass_in;
        self.mass_out += o.mass_out;
        self.energy_in += o.energy_in;
        self.energy_out += o.energy_out;
        self.upkeep_mass_tick += o.upkeep_mass_tick;
        self.upkeep_energy_tick += o.upkeep_energy_tick;
        self.mass_in_base += o.mass_in_base;
        self.energy_in_base += o.energy_in_base;
        self.mass_out_base += o.mass_out_base;
        self.energy_out_base += o.energy_out_base;
        self.mass_out_upkeep += o.mass_out_upkeep;
        self.energy_out_upkeep += o.energy_out_upkeep;
        self.mass_out_active += o.mass_out_active;
        self.energy_out_active += o.energy_out_active;
        self.mass_out_actual += o.mass_out_actual;
        self.energy_out_actual += o.energy_out_actual;
        self.stalling |= o.stalling;
        // Phase 197: a summed view has no single rank; 0 keeps its note rank-free.
        self.rank_pct = 0;
    }
}

/// What unit `u` produces and drains right now: blueprint production (with FA adjacency
/// multipliers as `step_income` pays them), maintenance upkeep (extractors, fabricators,
/// radar / sonar / stealth / optics, shields), Resource Allocation enhancements,
/// construction / upgrade / enhancement / silo drain (scaled by adjacency cost modifiers),
/// and active energy-weapon recharge drain.
pub fn unit_econ(world: &Skirmish, u: &Unit) -> UnitEcon {
    unit_econ_with(world, u, &u.adj)
}

/// [`unit_econ`] as if `u` had adjacency state `adj` (Phase 145: what a bonus is worth per
/// second — the same unit with and without it).
pub fn unit_econ_with(world: &Skirmish, u: &Unit, adj: &AdjState) -> UnitEcon {
    let per_s = |milli_per_tick: i64| milli_per_tick as f32 * TICK_HZ as f32 / SCALE as f32;
    let mut e = UnitEcon::default();
    if !u.alive || u.carried_by.is_some() {
        return e;
    }
    // Phase 197: with the rank option on, production (not the base rate) carries the
    // building's rank bonus, exactly as `step_income` credits it.
    let rank_pct = if world.options().eco_ranks { crate::skirmish::eco_rank_bonus_pct(u.eco_rank) } else { 0 };
    e.rank_pct = rank_pct;
    let ranked = |milli_per_tick: i64| milli_per_tick * (100 + rank_pct) / 100;
    if u.eco[0] > 0 && (!u.maint_stalled || u.role == Role::Extractor) {
        e.mass_in += per_s(ranked(AdjState::scale_prod(u.eco[0], adj.mass_prod_ppm)));
        e.mass_in_base += per_s(u.eco[0]);
    }
    if u.eco[1] > 0 {
        e.energy_in += per_s(ranked(AdjState::scale_prod(u.eco[1], adj.energy_prod_ppm)));
        e.energy_in_base += per_s(u.eco[1]);
    }
    let maint_m_base = u.maint_eco[0] + (-u.eco[0]).max(0);
    let maint_e_base = u.maint_eco[1] + (-u.eco[1]).max(0);
    let maint_m = AdjState::scale_maint(maint_m_base, adj.mass_maint_ppm);
    let maint_e = AdjState::scale_maint(maint_e_base, adj.energy_maint_ppm);
    e.mass_out += per_s(maint_m);
    e.energy_out += per_s(maint_e);
    e.mass_out_upkeep += per_s(maint_m);
    e.energy_out_upkeep += per_s(maint_e);
    e.mass_out_base += per_s(maint_m_base);
    e.energy_out_base += per_s(maint_e_base);
    if !u.maint_stalled {
        e.upkeep_mass_tick = maint_m;
        e.upkeep_energy_tick = maint_e;
    }
    e.mass_in += per_s(u.enh.mass_per_tick.max(0));
    e.mass_in_base += per_s(u.enh.mass_per_tick.max(0));
    e.energy_in += per_s(u.enh.energy_per_tick.max(0));
    e.energy_in_base += per_s(u.enh.energy_per_tick.max(0));
    e.energy_out += per_s(u.enh.upkeep_per_tick.max(0));
    e.energy_out_upkeep += per_s(u.enh.upkeep_per_tick.max(0));
    e.energy_out_base += per_s(u.enh.upkeep_per_tick.max(0));
    if u.shield_max_hp > 0 && u.shield_on {
        e.energy_out += per_s(AdjState::scale_maint(u.shield_upkeep.max(0), adj.energy_maint_ppm));
        e.energy_out_upkeep += per_s(AdjState::scale_maint(u.shield_upkeep.max(0), adj.energy_maint_ppm));
        e.energy_out_base += per_s(u.shield_upkeep.max(0));
    }
    if let Some(job) = &u.build
        && !u.build_paused
    {
        let (m, en) = job.project.cost_per_step_scaled(adj.mass_build_ppm, adj.energy_build_ppm);
        let (bm, be) = job.project.cost_per_step_scaled(crate::skirmish::ADJ_PPM, crate::skirmish::ADJ_PPM);
        e.mass_out += per_s(m);
        e.energy_out += per_s(en);
        e.mass_out_active += per_s(m);
        e.energy_out_active += per_s(en);
        e.mass_out_base += per_s(bm);
        e.energy_out_base += per_s(be);
    }
    if u.role == Role::MissileSilo && u.silo_missiles < 4 {
        let t = world.catalog().get(&u.type_id);
        let cm = t.map(|x| x.missile_cost_mass).unwrap_or(250 * SCALE);
        let ce = t.map(|x| x.missile_cost_energy).unwrap_or(5_000 * SCALE);
        e.mass_out += per_s(AdjState::scale_build_step((cm / 150).max(SCALE), adj.mass_build_ppm));
        e.energy_out += per_s(AdjState::scale_build_step((ce / 150).max(10 * SCALE), adj.energy_build_ppm));
        e.mass_out_active += per_s(AdjState::scale_build_step((cm / 150).max(SCALE), adj.mass_build_ppm));
        e.energy_out_active += per_s(AdjState::scale_build_step((ce / 150).max(10 * SCALE), adj.energy_build_ppm));
        e.mass_out_base += per_s((cm / 150).max(SCALE));
        e.energy_out_base += per_s((ce / 150).max(10 * SCALE));
    } else if u.role == Role::MissileDefense
        && world.catalog().get(&u.type_id).is_some_and(|t| t.ext.ammo_cap > u.silo_missiles)
    {
        e.mass_out += per_s(AdjState::scale_build_step(
            (crate::skirmish::ANTI_NUKE_COST_MASS / 150).max(SCALE),
            adj.mass_build_ppm,
        ));
        e.energy_out += per_s(AdjState::scale_build_step(
            (crate::skirmish::ANTI_NUKE_COST_ENERGY / 150).max(10 * SCALE),
            adj.energy_build_ppm,
        ));
        e.mass_out_active += per_s(AdjState::scale_build_step(
            (crate::skirmish::ANTI_NUKE_COST_MASS / 150).max(SCALE),
            adj.mass_build_ppm,
        ));
        e.energy_out_active += per_s(AdjState::scale_build_step(
            (crate::skirmish::ANTI_NUKE_COST_ENERGY / 150).max(10 * SCALE),
            adj.energy_build_ppm,
        ));
        e.mass_out_base += per_s((crate::skirmish::ANTI_NUKE_COST_MASS / 150).max(SCALE));
        e.energy_out_base += per_s((crate::skirmish::ANTI_NUKE_COST_ENERGY / 150).max(10 * SCALE));
    }
    for w in &u.weapons {
        if w.energy_debt > 0 {
            let rate = if w.energy_drain_per_tick > 0 { w.energy_drain_per_tick } else { w.energy_debt };
            e.energy_out += per_s(w.energy_debt.min(rate));
            e.energy_out_active += per_s(w.energy_debt.min(rate));
            e.energy_out_base += per_s(w.energy_debt.min(rate));
        }
    }
    // Phase 180: requested vs actual while the army stalls (Phase 152 efficiency).
    let (eff_m, eff_e) = world
        .army(u.army)
        .map(|a| (a.eff_mass_ppm, a.eff_energy_ppm))
        .unwrap_or((crate::skirmish::EFF_FULL, crate::skirmish::EFF_FULL));
    e.mass_out_actual = e.mass_out * eff_m as f32 / crate::skirmish::EFF_FULL as f32;
    e.energy_out_actual = e.energy_out * eff_e as f32 / crate::skirmish::EFF_FULL as f32;
    e.stalling = u.maint_stalled
        || u.enh.stalled
        || (e.mass_out > 0.0 && eff_m < crate::skirmish::EFF_FULL)
        || (e.energy_out > 0.0 && eff_e < crate::skirmish::EFF_FULL);
    e
}

/// Phase 180: unsigned rate magnitude (`3.0` below 10, else `12`).
fn fmt_amount(v: f32) -> String {
    let a = v.abs();
    if a < 10.0 { format!("{a:.1}") } else { format!("{a:.0}") }
}

/// Phase 180: one resource's economy line (`M +3.0  -12.0`), with the adjacency
/// base (`-12.0 E (-15.0 base, adjacency -20 %)`) and, while stalling, the amount
/// actually paid (`-6.0 of -12.0 E`). `None` when the resource does not flow.
fn econ_resource_line(
    label: &str,
    inn: f32,
    in_base: f32,
    out: f32,
    out_base: f32,
    out_actual: f32,
    rank_pct: i64,
) -> Option<String> {
    // Phase 197: the headline rate keeps the rank bonus; only the adjacency note
    // below divides it back out, so ranks are never shown as adjacency.
    let inn_adj = if rank_pct > 0 { inn / (1.0 + rank_pct as f32 / 100.0) } else { inn };
    if inn == 0.0 && out == 0.0 {
        return None;
    }
    let mut s = label.to_string();
    if inn != 0.0 {
        s.push_str(&format!(" +{}", fmt_amount(inn)));
    }
    if out != 0.0 {
        if out_actual < out - 0.05 {
            let of = crate::loc::tr("hud.e180.of", "of");
            s.push_str(&format!(" -{} {of} -{}", fmt_amount(out_actual), fmt_amount(out)));
        } else {
            s.push_str(&format!(" -{}", fmt_amount(out)));
        }
    }
    // Adjacency note: consumption first (the Phase 180 example), else production.
    let (adj_val, adj_base) = if out_base > 0.05 && (out - out_base).abs() > out_base * 0.01 {
        (out, out_base)
    } else if in_base > 0.05 && (inn_adj - in_base).abs() > in_base * 0.01 {
        (inn_adj, in_base)
    } else {
        (0.0, 0.0)
    };
    if adj_base > 0.0 {
        let pct = ((adj_val / adj_base - 1.0) * 100.0).round() as i64;
        let base = crate::loc::tr("hud.e180.base", "base");
        let adj = crate::loc::tr("ui.adj.label", "ADJ");
        s.push_str(&format!(" ({} {base}, {adj} {pct:+}%)", fmt_amount(adj_base),));
    }
    Some(s)
}

impl UnitEcon {
    /// Phase 180: mass line of [`Self::econ_lines`].
    pub fn mass_line(&self) -> Option<String> {
        econ_resource_line(
            "M",
            self.mass_in,
            self.mass_in_base,
            self.mass_out,
            self.mass_out_base,
            self.mass_out_actual,
            self.rank_pct,
        )
    }

    /// Phase 180: energy line of [`Self::econ_lines`].
    pub fn energy_line(&self) -> Option<String> {
        econ_resource_line(
            "E",
            self.energy_in,
            self.energy_in_base,
            self.energy_out,
            self.energy_out_base,
            self.energy_out_actual,
            self.rank_pct,
        )
    }

    /// Phase 180: separate produced / consumed lines (mass first, then energy).
    pub fn econ_lines(&self) -> Vec<String> {
        [self.mass_line(), self.energy_line()].into_iter().flatten().collect()
    }
}

/// Phase 180: summed flow of `ids` (multi-selection totals).
pub fn selection_econ(world: &Skirmish, ids: &[UnitId]) -> UnitEcon {
    let mut t = UnitEcon::default();
    for id in ids {
        if let Some(u) = world.unit(*id) {
            t.add(&unit_econ(world, u));
        }
    }
    t
}

/// Phase 180: content-faction special-economy lines of one unit, read-only from
/// sim state (Bloom biomass, Lattice wells / fields, Rustborn salvage holds).
/// Salvage *delivery* has no per-unit rate in sim state (holds empty into the
/// army in one step), so only the hold itself is shown; see docs/PLAN.md.
pub fn faction_econ_lines(world: &Skirmish, u: &Unit) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let t = world.catalog().get(&u.type_id);
    // The Lattice: well conversion and field state.
    if let Some(well) = t.and_then(|t| t.ext.layer.field.lattice_well) {
        let e_s = well.0 as f32 * TICK_HZ as f32 / SCALE as f32;
        let m_s = well.1 as f32 * TICK_HZ as f32 / SCALE as f32;
        let name = crate::loc::tr("hud.e180.well", "Lattice well");
        if u.lay.field.well_online {
            v.push(format!("{name}: E -{}  M +{}", fmt_amount(e_s), fmt_amount(m_s)));
        } else {
            let off = crate::loc::tr("hud.e180.offline", "offline");
            v.push(format!("{name}: {off}"));
        }
    }
    if u.lay.field.unpowered {
        v.push(crate::loc::tr("hud.e180.field_out", "Outside control field"));
    } else if u.lay.field.overcap {
        v.push(crate::loc::tr("hud.e180.field_overcap", "Network over capacity"));
    }
    // Verdant Bloom: biomass regeneration, severing, mutation.
    if let Some(rule) = world.biomass_rule(u.army) {
        if u.lay.severed_ticks > 0 {
            v.push(crate::loc::tr("hud.e180.severed", "Severed from roots"));
        } else if u.lay.on_biomass {
            let idx = (u.tier.clamp(1, 4) - 1) as usize;
            let hp_s = rule.regen_bp[idx] as f32 * (u.max_hp as f32 / SCALE as f32) / 10_000.0;
            let name = crate::loc::tr("hud.e180.biomass", "Biomass");
            v.push(format!("{name}: +{} HP/s", fmt_amount(hp_s)));
        }
        if let Some(c) = &u.lay.cocoon {
            let into = display_name(world, &c.into);
            let name = crate::loc::tr("hud.e180.mutating", "Mutating");
            v.push(format!("{name}: {into}"));
        }
    }
    // Rustborn: salvage hold and scrapyard rebuilds.
    let cap = world.unit_hold_cap(u);
    if cap > 0 {
        let name = crate::loc::tr("hud.e180.salvage_hold", "Salvage hold");
        v.push(format!("{name} {} / {}", u.salv.hold / SCALE, cap / SCALE));
    }
    if let Some(job) = &u.salv.rebuild {
        let name = crate::loc::tr("hud.e180.rebuilding", "Rebuilding");
        v.push(format!("{name}: {}", display_name(world, &job.unit_type)));
    }
    v
}

/// Sum of [`unit_econ`] over `army`'s units (gross income and drain per second).
pub fn army_econ(world: &Skirmish, army: crate::skirmish::ArmyId) -> UnitEcon {
    let mut t = UnitEcon::default();
    for u in world.units().filter(|u| u.army == army) {
        t.add(&unit_econ(world, u));
    }
    t
}

static FIXED_UI_CLOCK_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(u32::MAX);

thread_local! {
    static THREAD_UI_CLOCK: std::cell::Cell<Option<f32>> = const { std::cell::Cell::new(None) };
}

/// Pins [`ui_clock_secs`] on the current thread only (used by `ui-audit` for deterministic HUD
/// draws without affecting parallel tests).
pub fn set_thread_ui_clock(secs: Option<f32>) {
    THREAD_UI_CLOCK.with(|c| c.set(secs.filter(|t| t.is_finite())));
}

/// Phase 109: pins [`ui_clock_secs`] to deterministic game time during offline clip rendering
/// (`None` restores the live wall clock).
pub fn set_fixed_ui_clock(secs: Option<f32>) {
    let bits = match secs {
        Some(t) if t.is_finite() => {
            let b = t.to_bits();
            if b == u32::MAX { (t + f32::EPSILON).to_bits() } else { b }
        }
        _ => u32::MAX,
    };
    FIXED_UI_CLOCK_BITS.store(bits, std::sync::atomic::Ordering::Relaxed);
}

/// Seconds since the first call (HUD animations such as the stall flash), or the pinned game
/// clock when [`set_fixed_ui_clock`] / [`set_thread_ui_clock`] is active.
///
/// Unit tests see a stopped clock (`0.0`) unless they pin one: HUD tests compare builds made
/// a moment apart, and on a loaded machine that moment can cross a 0.3 s blink step.
pub fn ui_clock_secs() -> f32 {
    if let Some(t) = THREAD_UI_CLOCK.with(|c| c.get()) {
        return t;
    }
    let bits = FIXED_UI_CLOCK_BITS.load(std::sync::atomic::Ordering::Relaxed);
    if bits != u32::MAX {
        return f32::from_bits(bits);
    }
    if cfg!(test) {
        return 0.0;
    }
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    T0.get_or_init(std::time::Instant::now).elapsed().as_secs_f32()
}

/// Localized short label for one FA adjacency affect kind.
pub fn adj_affect_label(affect: AdjAffect) -> String {
    match affect {
        AdjAffect::EnergyActive => crate::loc::tr("ui.adj.energy_build", "E build"),
        AdjAffect::MassActive => crate::loc::tr("ui.adj.mass_build", "M build"),
        AdjAffect::EnergyMaintenance => crate::loc::tr("ui.adj.energy_upkeep", "E upkeep"),
        AdjAffect::MassMaintenance => crate::loc::tr("ui.adj.mass_upkeep", "M upkeep"),
        AdjAffect::EnergyProduction => crate::loc::tr("ui.adj.energy_prod", "E output"),
        AdjAffect::MassProduction => crate::loc::tr("ui.adj.mass_prod", "M output"),
        AdjAffect::EnergyWeapon => crate::loc::tr("ui.adj.energy_weapon", "E shot"),
        AdjAffect::RateOfFire => crate::loc::tr("ui.adj.rof", "RoF"),
    }
}

/// Formats one signed PPM delta for display (e.g. `"-25% E build"`, `"+50% M output"`, `"+7.5% RoF"`).
pub fn fmt_adj_delta(affect: AdjAffect, delta_ppm: i64) -> String {
    // RateOfFire negative delay = faster firing rate (display with '+' so players see a bonus).
    let display_ppm = if affect == AdjAffect::RateOfFire { -delta_ppm } else { delta_ppm };
    let sign = if display_ppm < 0 { "-" } else { "+" };
    // Hundredths of a percent, rounded half up in integers (6.25 %, 1.56 %, 12.5 %, 50 %).
    let h = (display_ppm.abs() + 50) / 100;
    let num = if h % 100 == 0 {
        format!("{}", h / 100)
    } else if h % 10 == 0 {
        format!("{}.{}", h / 100, (h % 100) / 10)
    } else {
        format!("{}.{:02}", h / 100, h % 100)
    };
    format!("{sign}{num}% {}", adj_affect_label(affect))
}

/// Compact localized summary of active adjacency bonuses on a selected/hovered structure.
pub fn format_unit_adj_line(adj: &AdjState, links: &[AdjLink]) -> String {
    let mut incoming: Vec<String> = Vec::new();
    for affect in AdjAffect::ALL {
        let delta = adj.get(affect) - crate::skirmish::ADJ_PPM;
        if delta != 0 {
            incoming.push(fmt_adj_delta(affect, delta));
        }
    }
    let mut out_totals: BTreeMap<AdjAffect, i64> = BTreeMap::new();
    for link in links.iter().filter(|l| !l.incoming) {
        for eff in &link.effects {
            *out_totals.entry(eff.affect).or_insert(0) += eff.delta_ppm;
        }
    }
    let outgoing: Vec<String> =
        out_totals.into_iter().filter(|&(_, d)| d != 0).map(|(a, d)| fmt_adj_delta(a, d)).collect();
    if incoming.is_empty() && outgoing.is_empty() {
        return String::new();
    }
    let lbl = crate::loc::tr("ui.adj.label", "ADJ");
    let mut parts = Vec::new();
    if !incoming.is_empty() {
        parts.push(incoming.join(", "));
    }
    if !outgoing.is_empty() {
        let gives = crate::loc::tr("ui.adj.gives", "Gives");
        parts.push(format!("{gives} {}", outgoing.join(", ")));
    }
    format!("{lbl}: {}", parts.join(" | "))
}

/// Compact localized summary of adjacency bonuses a candidate build placement would give/receive.
pub fn format_build_adj_preview(links: &[AdjLink]) -> String {
    let mut in_totals: BTreeMap<AdjAffect, i64> = BTreeMap::new();
    let mut out_totals: BTreeMap<AdjAffect, i64> = BTreeMap::new();
    for link in links {
        let map = if link.incoming { &mut in_totals } else { &mut out_totals };
        for eff in &link.effects {
            *map.entry(eff.affect).or_insert(0) += eff.delta_ppm;
        }
    }
    let inc: Vec<String> = in_totals.into_iter().filter(|&(_, d)| d != 0).map(|(a, d)| fmt_adj_delta(a, d)).collect();
    let out: Vec<String> = out_totals.into_iter().filter(|&(_, d)| d != 0).map(|(a, d)| fmt_adj_delta(a, d)).collect();
    if inc.is_empty() && out.is_empty() {
        return String::new();
    }
    let lbl = crate::loc::tr("ui.adj.label", "ADJ");
    let mut parts = Vec::new();
    if !inc.is_empty() {
        let gets = crate::loc::tr("ui.adj.gets", "Gets");
        parts.push(format!("{gets} {}", inc.join(", ")));
    }
    if !out.is_empty() {
        let gives = crate::loc::tr("ui.adj.gives", "Gives");
        parts.push(format!("{gives} {}", out.join(", ")));
    }
    format!("{lbl}: {}", parts.join(" / "))
}

/// `"+5.0"` / `"-12"` style rate text (one decimal below 10).
#[allow(dead_code)] // kept for net-rate callers and tests; Phase 180 shows gross rates
pub fn fmt_rate(v: f32) -> String {
    let a = v.abs();
    let s = if a < 10.0 { format!("{a:.1}") } else { format!("{a:.0}") };
    if v < 0.0 { format!("-{s}") } else { format!("+{s}") }
}

// ---------------------------------------------------------------------------
// Unit view
// ---------------------------------------------------------------------------

/// Kind of work shown on the unit view's progress bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressKind {
    Build,
    Upgrade,
    Enhance,
}

impl ProgressKind {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Build => "BUILDING",
            Self::Upgrade => "UPGRADING",
            Self::Enhance => "ENHANCING",
        }
    }

    pub fn localized_label(self) -> String {
        match self {
            Self::Build => crate::loc::tr("hud.prog.building", "BUILDING"),
            Self::Upgrade => crate::loc::tr("hud.prog.upgrading", "UPGRADING"),
            Self::Enhance => crate::loc::tr("hud.prog.enhancing", "ENHANCING"),
        }
    }
}

/// One enhancement slot of the unit view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotView {
    pub slot: String,
    /// Installed enhancement (display name).
    pub installed: Option<String>,
    /// Queued enhancements in this slot (display names, in order).
    pub queued: Vec<String>,
}

/// Everything the unit-view panel shows about one unit.
#[derive(Debug, Clone, PartialEq)]
pub struct UnitView {
    pub id: UnitId,
    pub type_id: String,
    pub name: String,
    pub description: String,
    pub army: u8,
    pub tier: u8,
    pub hp: i64,
    pub max_hp: i64,
    /// `(hp, max, on)`.
    pub shield: Option<(i64, i64, bool)>,
    /// `(left, max)` fuel ticks of aircraft.
    pub fuel: Option<(u32, u32)>,
    /// Phase 125: `(held, cap)` reclaimed mass in a salvage hold (milli).
    pub hold: Option<(i64, i64)>,
    pub vet_level: u8,
    pub kills: u32,
    /// Phase 197: economy rank of a ranked building `(rank, bonus %, progress 0..1 to
    /// the next rank)`; `None` when the option is off or the building never ranks.
    pub eco_rank: Option<(u8, i64, f32)>,
    /// Kills needed for the next veterancy level (`None` at the top).
    pub vet_next: Option<u32>,
    /// Kills at the current level's threshold (bar start).
    pub vet_prev: u32,
    /// Phase 97 fire-cycle DPS vs surface / air targets.
    pub dps_surface: f32,
    pub dps_air: f32,
    /// Longest weapon range (world units).
    pub range: f32,
    /// Top speed (world units / s; 0 for structures).
    pub speed: f32,
    pub econ: UnitEcon,
    /// Phase 180: content-faction special-economy lines (biomass, wells, salvage).
    pub special_lines: Vec<String>,
    /// Localized summary of active FA adjacency bonuses (`""` when neutral with no links).
    pub adj_line: String,
    /// Active touching-neighbour adjacency links (incoming and outgoing).
    pub adj_links: Vec<AdjLink>,
    /// Phase 145: per-neighbour-type given / received bonuses and what they are worth per
    /// second now (`"from 2x T1 Power Generator: -3.13% E build"`, `"ADJ now: +0.62 E/s"`).
    pub adj_details: Vec<String>,
    /// `(kind, target display name, per-mille)`.
    pub progress: Option<(ProgressKind, String, i64)>,
    pub slots: Vec<SlotView>,
    /// Short status tags (`STEALTH`, `CLOAKED`, `STUNNED`, `PAUSED`, `ABOARD`, ...).
    pub flags: Vec<String>,
    pub cost_mass: i64,
    pub cost_energy: i64,
    /// Missiles stored (silos and launchers).
    pub missiles: Option<u32>,
    /// Units in the selection (1 for a hover view).
    pub selection_count: usize,
}

fn display_name(world: &Skirmish, type_id: &str) -> String {
    let fb = world.catalog().get(type_id).map(|t| t.name.trim().to_string()).unwrap_or_default();
    crate::loc::unit_display_name(type_id, &fb)
}

impl UnitView {
    pub fn of(world: &Skirmish, id: UnitId, selection_count: usize, queue: Option<&EnhQueue>) -> Option<Self> {
        let u = world.unit(id)?;
        let t = world.catalog().get(&u.type_id);
        let role_name = display_name(world, &u.type_id);
        let (name, description) = match crate::loc::unit_proper_name(&u.type_id) {
            Some(p) if !p.eq_ignore_ascii_case(&role_name) => (p, role_name),
            _ => (role_name, String::new()),
        };
        let thresholds = t.map(|t| t.vet_thresholds).unwrap_or([5, 10, 25, 50, 100]);
        let lvl = u.vet_level.min(5) as usize;
        let vet_next = thresholds.get(lvl).copied().filter(|_| lvl < 5);
        let vet_prev = if lvl == 0 { 0 } else { thresholds[lvl - 1] };
        let mut dps_surface = 0.0f64;
        let mut dps_air = 0.0f64;
        for w in &u.weapons {
            let d = (w.damage * w.burst.shots()) as f64 / SCALE as f64 * TICK_HZ as f64 / w.reset.max(1) as f64;
            if w.anti_surface {
                dps_surface += d;
            }
            if w.anti_air {
                dps_air += d;
            }
        }
        let fuel_max = t.map(|t| t.ext.fuel_ticks).unwrap_or(0);
        let progress = match (u.orders.front(), u.build.as_ref()) {
            (Some(UnitOrder::Upgrade(to)), j) => {
                Some((ProgressKind::Upgrade, display_name(world, to), j.map_or(0, |j| j.progress_permille())))
            }
            (Some(UnitOrder::Enhance(n)), j) => {
                let disp = t
                    .and_then(|t| t.ext.enhancement(n))
                    .map(|s| crate::loc::enhancement_name(&u.type_id, &s.name, &s.display))
                    .unwrap_or_else(|| n.clone());
                Some((ProgressKind::Enhance, disp, j.map_or(0, |j| j.progress_permille())))
            }
            (_, Some(j)) => Some((ProgressKind::Build, display_name(world, &j.unit_type), j.progress_permille())),
            _ => None,
        };
        let mut slots: Vec<SlotView> = Vec::new();
        if let Some(t) = t {
            let enh_name = |n: &str| {
                t.ext
                    .enhancement(n)
                    .map(|s| crate::loc::enhancement_name(&u.type_id, &s.name, &s.display))
                    .unwrap_or_else(|| n.to_string())
            };
            let mut names: Vec<&str> = Vec::new();
            for e in t.ext.enhancements.iter().filter(|e| !e.is_removal()) {
                if !names.contains(&e.slot.as_str()) {
                    names.push(&e.slot);
                }
            }
            names.sort_by_key(|s| crate::command_card::slot_order(s));
            for s in names {
                let installed = u.enh.installed.iter().find(|(sl, _)| sl == s).map(|(_, n)| enh_name(n));
                let queued = queue
                    .map(|q| q.queued(id))
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|n| t.ext.enhancement(n))
                    .filter(|e| e.slot == s && !e.is_removal())
                    .map(|e| enh_name(&e.name))
                    .collect();
                slots.push(SlotView { slot: s.to_string(), installed, queued });
            }
        }
        let mut flags = Vec::new();
        if u.carried_by.is_some() {
            flags.push("ABOARD".to_string());
        }
        if u.stunned > 0 {
            flags.push("STUNNED".to_string());
        }
        if u.build_paused {
            flags.push("PAUSED".to_string());
        }
        if u.radar_stealth {
            flags.push("STEALTH".to_string());
        }
        if u.cloaked {
            flags.push("CLOAKED".to_string());
        }
        if u.enh.stalled || u.maint_stalled {
            flags.push("NO POWER".to_string());
        }
        if u.repeat_queue {
            flags.push("REPEAT".to_string());
        }
        if !matches!(u.fire_state, crate::skirmish::FireState::FireAtWill) && !u.weapons.is_empty() {
            flags.push(format!("{:?}", u.fire_state).to_uppercase());
        }
        if u.teleport_progress > 0 {
            flags.push("TELEPORTING".to_string());
        }
        // Phase 125: deployable / anchored state and active modular hardpoint.
        if let Some(t) = t {
            if t.ext.salv.deploy.is_some() {
                if u.salv.deploy_timer > 0 {
                    flags.push(if u.salv.deploy_target { "DEPLOYING" } else { "FOLDING" }.to_string());
                } else {
                    flags.push(if u.salv.deployed { "DEPLOYED" } else { "FOLDED" }.to_string());
                }
            }
            if let Some(hp) = &t.ext.salv.hardpoints {
                if u.salv.swap.is_some() {
                    flags.push("SWAPPING".to_string());
                } else if let Some(opt) = hp.options.get(u.salv.hardpoint as usize) {
                    flags.push(format!("HP:{}", opt.name.to_uppercase()));
                }
            }
        }
        let hold_cap = world.unit_hold_cap(u);
        let hold = (hold_cap > 0).then_some((u.salv.hold, hold_cap));
        let missiles = (u.role == Role::MissileSilo || u.enh.missile.is_some()).then_some(u.silo_missiles);
        let adj_links = unit_adjacency_links(world, id);
        let adj_line = format_unit_adj_line(&u.adj, &adj_links);
        // Phase 197: rank view of a ranked economy building.
        let eco_rank = if world.options().eco_ranks {
            t.and_then(|t| t.eco_rank_rate()).map(|(mpt, ept)| {
                let frac = match crate::skirmish::eco_rank_threshold(mpt + ept, u.eco_rank) {
                    Some(th) if th > 0 => (u.eco_progress as f32 / th as f32).clamp(0.0, 1.0),
                    _ => 1.0,
                };
                (u.eco_rank, crate::skirmish::eco_rank_bonus_pct(u.eco_rank), frac)
            })
        } else {
            None
        };
        let adj_details =
            if adj_links.is_empty() { Vec::new() } else { crate::adjacency_view::unit_view_lines(world, id) };
        Some(Self {
            id,
            type_id: u.type_id.clone(),
            name,
            description,
            army: u.army,
            tier: u.tier,
            hp: u.hp,
            max_hp: u.max_hp,
            shield: (u.shield_max_hp > 0).then_some((u.shield_hp, u.shield_max_hp, u.shield_on)),
            fuel: (fuel_max > 0).then_some((u.fuel.min(fuel_max), fuel_max)),
            hold,
            vet_level: u.vet_level,
            kills: u.vet_kills,
            eco_rank,
            vet_next,
            vet_prev,
            dps_surface: dps_surface as f32,
            dps_air: dps_air as f32,
            range: u.max_range as f32 / SCALE as f32,
            speed: if u.speed > 0 { u.speed as f32 * TICK_HZ as f32 / SCALE as f32 } else { 0.0 },
            econ: unit_econ(world, u),
            special_lines: faction_econ_lines(world, u),
            adj_line,
            adj_links,
            adj_details,
            progress,
            slots,
            flags,
            cost_mass: t.map_or(0, |t| t.cost_mass),
            cost_energy: t.map_or(0, |t| t.cost_energy),
            missiles,
            selection_count,
        })
    }

    /// Phase 197: selection-panel line of the economy rank
    /// (`ECO RANK II  +10%  NEXT 62%`), empty without a rank view.
    pub fn eco_rank_line(&self) -> String {
        match self.eco_rank {
            Some((rank, pct, frac)) => {
                let lbl = crate::loc::tr("hud.uv.eco_rank", "ECO RANK {r}  +{p}%  NEXT {n}%");
                lbl.replace("{r}", &rank.to_string())
                    .replace("{p}", &pct.to_string())
                    .replace("{n}", &format!("{:.0}", frac * 100.0))
            }
            None => String::new(),
        }
    }

    /// Veterancy bar fill in `[0, 1]` (1 at max level).
    pub fn vet_frac(&self) -> f32 {
        match self.vet_next {
            Some(n) if n > self.vet_prev => {
                (self.kills.saturating_sub(self.vet_prev) as f32 / (n - self.vet_prev) as f32).clamp(0.0, 1.0)
            }
            Some(_) => 0.0,
            None => 1.0,
        }
    }

    /// Stat line texts (`DPS 120 / AA 40  RNG 26  SPD 3.2`), localized labels.
    pub fn stat_line(&self) -> String {
        let mut parts = Vec::new();
        if self.dps_surface > 0.0 {
            parts.push(format!("DPS {:.0}", self.dps_surface));
        }
        if self.dps_air > 0.0 && (self.dps_air - self.dps_surface).abs() > 0.5 {
            parts.push(format!("AA {:.0}", self.dps_air));
        }
        if self.range > 0.0 {
            parts.push(format!("{} {:.0}", crate::loc::tr("hud.uv.rng", "RNG"), self.range));
        }
        if self.speed > 0.0 {
            parts.push(format!("{} {:.1}", crate::loc::tr("hud.uv.spd", "SPD"), self.speed));
        }
        parts.join("  ")
    }

    /// Phase 180: separate produced / consumed lines plus faction specials.
    pub fn econ_lines(&self) -> Vec<String> {
        let mut v = self.econ.econ_lines();
        v.extend(self.special_lines.iter().cloned());
        v
    }

    /// Economy line (`M +5.0  E -20`), empty when the unit has no flow.
    #[allow(dead_code)] // net summary kept for tests; the panel uses `econ_lines`
    pub fn econ_line(&self) -> String {
        let e = self.econ;
        if e.is_zero() {
            return String::new();
        }
        let mut parts = Vec::new();
        if e.mass_in != 0.0 || e.mass_out != 0.0 {
            parts.push(format!("M {}", fmt_rate(e.mass_net())));
        }
        if e.energy_in != 0.0 || e.energy_out != 0.0 {
            parts.push(format!("E {}", fmt_rate(e.energy_net())));
        }
        parts.join("  ")
    }
}

// ---------------------------------------------------------------------------
// Selection grid & sub-groups
// ---------------------------------------------------------------------------

/// One cell of the multi-selection grid: every selected unit of one type.
#[derive(Debug, Clone, PartialEq)]
pub struct SelGroup {
    pub type_id: String,
    pub units: Vec<UnitId>,
    /// Mean health fraction.
    pub hp_frac: f32,
    pub role: Role,
    pub tier: u8,
}

fn role_rank(r: Role) -> u8 {
    match r {
        Role::Commander => 0,
        Role::Experimental => 1,
        Role::Engineer => 3,
        Role::Mobile | Role::AntiAir => 2,
        _ if r.is_structure() => 5,
        _ => 4,
    }
}

/// Groups `selected` by unit type: commander first, then experimentals, combat units,
/// engineers, others and structures; higher tiers first, then type id. Units keep their
/// selection order inside a group.
pub fn selection_groups(world: &Skirmish, selected: &[UnitId]) -> Vec<SelGroup> {
    let mut by_type: BTreeMap<&str, (Vec<UnitId>, f32, Role, u8)> = BTreeMap::new();
    for id in selected {
        let Some(u) = world.unit(*id) else { continue };
        let e = by_type.entry(u.type_id.as_str()).or_insert_with(|| (Vec::new(), 0.0, u.role, u.tier));
        e.0.push(*id);
        e.1 += (u.hp as f32 / u.max_hp.max(1) as f32).clamp(0.0, 1.0);
    }
    let mut out: Vec<SelGroup> = by_type
        .into_iter()
        .map(|(t, (units, hp, role, tier))| SelGroup {
            type_id: t.to_string(),
            hp_frac: hp / units.len().max(1) as f32,
            units,
            role,
            tier,
        })
        .collect();
    out.sort_by(|a, b| {
        role_rank(a.role)
            .cmp(&role_rank(b.role))
            .then(b.tier.cmp(&a.tier))
            .then(b.units.len().cmp(&a.units.len()))
            .then(a.type_id.cmp(&b.type_id))
    });
    out
}

/// Tab-style sub-group cycling state: the selection the cycle started from and the group
/// currently selected (`None` = the whole selection again).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SubgroupCycle {
    pub full: Vec<UnitId>,
    pub index: Option<usize>,
    /// The selection this cycle last produced (a different selection ends the cycle).
    pub current: Vec<UnitId>,
}

// ---------------------------------------------------------------------------
// Enhancement queue
// ---------------------------------------------------------------------------

/// Client-side enhancement queue (FA's per-unit enhancement command queue).
#[derive(Debug, Clone, Default)]
pub struct EnhQueue {
    units: BTreeMap<UnitId, VecDeque<String>>,
    /// Head enhancement already sent as `Command::Enhance`, with the world tick it was sent.
    issued: BTreeMap<UnitId, (String, u64)>,
}

/// Ticks an issued enhancement may stay unseen (lockstep input delay, a paused frame)
/// before the queue counts it as cancelled.
const ISSUE_GRACE_TICKS: u64 = 40;

/// Projected installed enhancements (slot → name) after `queue`, starting from `installed`.
fn project(
    specs: &[EnhancementSpec],
    installed: &[(String, String)],
    queue: impl IntoIterator<Item = String>,
) -> Vec<(String, String)> {
    let mut cur: Vec<(String, String)> = installed.to_vec();
    for n in queue {
        let Some(s) = specs.iter().find(|s| s.name == n) else { continue };
        cur.retain(|(sl, _)| *sl != s.slot);
        if !s.is_removal() {
            cur.push((s.slot.clone(), s.name.clone()));
        }
    }
    cur
}

/// Whether `e` may follow the projected state (same slot rules as the sim).
fn allowed(cur: &[(String, String)], e: &EnhancementSpec) -> bool {
    let c = cur.iter().find(|(s, _)| *s == e.slot).map(|(_, n)| n.as_str());
    if e.is_removal() {
        return e.prerequisite.as_deref().is_some_and(|p| c == Some(p));
    }
    match (c, e.prerequisite.as_deref()) {
        (Some(c), _) if c == e.name => false,
        (None, None) => true,
        (Some(c), Some(p)) => c == p,
        _ => false,
    }
}

/// The enhancements to queue so `target` can be installed after the projected state `cur`:
/// its missing prerequisites (oldest first), preceded by the removal of a conflicting
/// installed branch when the blueprint has one. `None` when impossible.
pub fn plan_enhancement(specs: &[EnhancementSpec], cur: &[(String, String)], target: &str) -> Option<Vec<String>> {
    let spec = specs.iter().find(|s| s.name == target)?;
    if cur.iter().any(|(s, n)| *s == spec.slot && n == target) {
        return None;
    }
    // Chain target ← prereq ← ... back to an enhancement that is installed in the slot or
    // has no prerequisite.
    let slot_cur = cur.iter().find(|(s, _)| *s == spec.slot).map(|(_, n)| n.clone());
    let mut chain = vec![spec.name.clone()];
    let mut p = spec.prerequisite.clone();
    while let Some(pn) = p {
        if slot_cur.as_deref() == Some(pn.as_str()) || chain.len() > 16 {
            break;
        }
        let ps = specs.iter().find(|s| s.name == pn)?;
        chain.push(pn.clone());
        p = ps.prerequisite.clone();
    }
    chain.reverse();
    let mut plan: Vec<String> = Vec::new();
    let first = specs.iter().find(|s| s.name == chain[0])?;
    if !allowed(cur, first) {
        // A different branch occupies the slot: remove it first (FA `...Remove`).
        let occupied = slot_cur?;
        let removal = specs.iter().find(|s| s.is_removal() && s.prerequisite.as_deref() == Some(occupied.as_str()))?;
        plan.push(removal.name.clone());
        let after = project(specs, cur, plan.clone());
        if !allowed(&after, first) {
            return None;
        }
    }
    plan.extend(chain);
    // Validate the whole plan step by step.
    let mut st = cur.to_vec();
    for n in &plan {
        let s = specs.iter().find(|s| s.name == *n)?;
        if !allowed(&st, s) {
            return None;
        }
        st = project(specs, &st, [n.clone()]);
    }
    Some(plan)
}

impl EnhQueue {
    /// Queued enhancements of `unit` (head first, including the one being installed).
    pub fn queued(&self, unit: UnitId) -> Vec<String> {
        self.units.get(&unit).map(|q| q.iter().cloned().collect()).unwrap_or_default()
    }

    /// 1-based queue position of `name` on `unit`.
    pub fn position(&self, unit: UnitId, name: &str) -> Option<usize> {
        self.units.get(&unit)?.iter().position(|n| n == name).map(|i| i + 1)
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    pub fn clear_unit(&mut self, unit: UnitId) {
        self.units.remove(&unit);
        self.issued.remove(&unit);
    }

    /// Queues `name` (and whatever it needs first) on `unit`. Returns the enhancements added.
    pub fn enqueue(&mut self, world: &Skirmish, unit: UnitId, name: &str) -> Result<Vec<String>, String> {
        let u = world.unit(unit).ok_or("unit is gone")?;
        let t = world.catalog().get(&u.type_id).ok_or("unknown unit type")?;
        let specs = &t.ext.enhancements;
        let q = self.queued(unit);
        if q.iter().any(|n| n == name) {
            return Err(format!("{name} is already queued"));
        }
        // The enhancement being installed counts as done.
        let mut base = u.enh.installed.clone();
        if let Some(UnitOrder::Enhance(active)) = u.orders.front()
            && !q.first().is_some_and(|h| h == active)
        {
            base = project(specs, &base, [active.clone()]);
        }
        let cur = project(specs, &base, q.iter().cloned());
        let plan = plan_enhancement(specs, &cur, name).ok_or_else(|| {
            let spec = specs.iter().find(|s| s.name == name);
            match spec.and_then(|s| s.prerequisite.clone()) {
                Some(p) => format!("{name} requires {p}"),
                None => format!("{name}: slot is occupied"),
            }
        })?;
        let e = self.units.entry(unit).or_default();
        for n in &plan {
            e.push_back(n.clone());
        }
        Ok(plan)
    }

    /// Removes queue entry `idx` of `unit` and everything queued after it in the same slot
    /// (they build on it). Returns `(removed names, whether the head was removed)`.
    pub fn cancel(&mut self, world: &Skirmish, unit: UnitId, idx: usize) -> (Vec<String>, bool) {
        let Some(q) = self.units.get_mut(&unit) else {
            return (Vec::new(), false);
        };
        let Some(name) = q.get(idx).cloned() else {
            return (Vec::new(), false);
        };
        let slot_of = |n: &str| {
            world
                .unit(unit)
                .and_then(|u| world.catalog().get(&u.type_id))
                .and_then(|t| t.ext.enhancement(n))
                .map(|s| s.slot.clone())
        };
        let slot = slot_of(&name);
        let mut removed = Vec::new();
        let mut keep = VecDeque::new();
        for (i, n) in q.drain(..).enumerate() {
            if i == idx || (i > idx && slot.is_some() && slot_of(&n) == slot) {
                removed.push(n);
            } else {
                keep.push_back(n);
            }
        }
        *q = keep;
        let head = idx == 0;
        if head {
            self.issued.remove(&unit);
        }
        if q.is_empty() {
            self.units.remove(&unit);
        }
        (removed, head)
    }

    /// Drives the queue: drops dead units, pops finished heads, notices cancelled ones and
    /// returns the `Command::Enhance` orders to send now.
    pub fn pump(&mut self, world: &Skirmish) -> Vec<Command> {
        let mut out = Vec::new();
        let tick = world.tick();
        let ids: Vec<UnitId> = self.units.keys().copied().collect();
        for id in ids {
            let Some(u) = world.unit(id).filter(|u| u.alive) else {
                self.clear_unit(id);
                continue;
            };
            let Some(specs) = world.catalog().get(&u.type_id).map(|t| &t.ext.enhancements) else {
                self.clear_unit(id);
                continue;
            };
            loop {
                let Some(head) = self.units.get(&id).and_then(|q| q.front().cloned()) else {
                    self.units.remove(&id);
                    self.issued.remove(&id);
                    break;
                };
                let active = matches!(u.orders.front(), Some(UnitOrder::Enhance(n)) if *n == head);
                let done = match specs.iter().find(|s| s.name == head) {
                    Some(s) if s.is_removal() => !u.enh.installed.iter().any(|(sl, _)| *sl == s.slot),
                    Some(s) => u.enh.installed.iter().any(|(sl, n)| *sl == s.slot && *n == s.name),
                    None => true,
                };
                match self.issued.get(&id).cloned() {
                    Some((n, _)) if n == head && done && !active => {
                        // Finished: next one.
                        self.issued.remove(&id);
                        if let Some(q) = self.units.get_mut(&id) {
                            q.pop_front();
                        }
                        continue;
                    }
                    Some((n, at)) if n == head => {
                        if !active && !done && tick > at + ISSUE_GRACE_TICKS {
                            // Replaced by another order (or refused): FA drops the queue.
                            self.clear_unit(id);
                        }
                    }
                    _ => {
                        if done && !active {
                            if let Some(q) = self.units.get_mut(&id) {
                                q.pop_front();
                            }
                            continue;
                        }
                        // Wait while another enhancement / upgrade is running.
                        if !matches!(u.orders.front(), Some(UnitOrder::Enhance(_) | UnitOrder::Upgrade(_))) {
                            out.push(Command::Enhance { unit: id, name: head.clone() });
                            self.issued.insert(id, (head, tick));
                        }
                    }
                }
                break;
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Ping / marker wheel
// ---------------------------------------------------------------------------

/// Wheel segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelItem {
    Alert,
    Move,
    Attack,
    Marker,
}

impl WheelItem {
    /// Clockwise from the top.
    pub const ALL: [WheelItem; 4] = [WheelItem::Alert, WheelItem::Move, WheelItem::Attack, WheelItem::Marker];

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Alert => "ALERT",
            Self::Move => "MOVE",
            Self::Attack => "ATTACK",
            Self::Marker => "MARKER",
        }
    }

    pub fn localized_label(self) -> String {
        match self {
            Self::Alert => crate::loc::tr("hud.ping.alert", "ALERT"),
            Self::Move => crate::loc::tr("hud.ping.move", "MOVE"),
            Self::Attack => crate::loc::tr("hud.ping.attack", "ATTACK"),
            Self::Marker => crate::loc::tr("hud.ping.marker", "MARKER"),
        }
    }

    pub fn rgb(self) -> [f32; 3] {
        match self {
            Self::Alert => crate::chat::PingKind::Alert.rgb(),
            Self::Move => crate::chat::PingKind::Move.rgb(),
            Self::Attack => crate::chat::PingKind::Attack.rgb(),
            Self::Marker => crate::chat::PingKind::Marker.rgb(),
        }
    }

    pub fn ping_kind(self) -> crate::chat::PingKind {
        match self {
            Self::Alert => crate::chat::PingKind::Alert,
            Self::Move => crate::chat::PingKind::Move,
            Self::Attack => crate::chat::PingKind::Attack,
            Self::Marker => crate::chat::PingKind::Marker,
        }
    }
}

/// Open radial menu: centre in logical HUD pixels and the world point it pings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PingWheel {
    pub center: (f32, f32),
    pub world: (i64, i64),
    pub hover: Option<WheelItem>,
}

impl PingWheel {
    pub const INNER: f32 = 22.0;
    pub const OUTER: f32 = 84.0;

    /// Segment under logical `(x, y)` (`None` in the centre / outside).
    pub fn item_at(&self, x: f32, y: f32) -> Option<WheelItem> {
        let (dx, dy) = (x - self.center.0, y - self.center.1);
        let d = dx.hypot(dy);
        if !(Self::INNER..=Self::OUTER * 1.6).contains(&d) {
            return None;
        }
        // Angle clockwise from up, segments centred on up / right / down / left.
        let a = dx.atan2(-dy).rem_euclid(std::f32::consts::TAU);
        let idx = ((a + std::f32::consts::FRAC_PI_4) / std::f32::consts::FRAC_PI_2).floor() as usize % 4;
        Some(WheelItem::ALL[idx])
    }

    /// Label anchor of `item` (logical px).
    pub fn label_pos(&self, item: WheelItem) -> (f32, f32) {
        let r = (Self::INNER + Self::OUTER) * 0.5;
        let (dx, dy) = match item {
            WheelItem::Alert => (0.0, -r),
            WheelItem::Move => (r, 0.0),
            WheelItem::Attack => (0.0, r),
            WheelItem::Marker => (-r, 0.0),
        };
        (self.center.0 + dx, self.center.1 + dy)
    }
}

// ---------------------------------------------------------------------------
// PlaySession glue
// ---------------------------------------------------------------------------

impl PlaySession {
    /// Feeds new mission `say` lines into the transmission queue (idempotent per frame).
    pub fn pump_transmissions(&mut self) {
        let Some(rt) = self.world.mission() else {
            if self.ui.transmissions.seen > 0 {
                self.ui.transmissions = Default::default();
            }
            return;
        };
        let key = std::sync::Arc::as_ptr(&rt.mission) as usize;
        let map = match &self.ui.mission_voice_map {
            Some((k, m)) if *k == key => m.clone(),
            _ => {
                let m = std::sync::Arc::new(crate::transmission::mission_voice_map(&rt.mission));
                self.ui.mission_voice_map = Some((key, m.clone()));
                m
            }
        };
        if rt.log.len() == self.ui.transmissions.seen {
            return;
        }
        let lib = crate::transmission::voice_library(None);
        let rt = self.world.mission().expect("checked");
        self.ui.transmissions.sync_mission_log(&rt.log, |t| map.get(t).cloned(), &lib);
    }

    /// Advances the transmission queue by the real time since the last call.
    /// Phase 101: opens / closes the transmission log viewer (with the transmission chirp).
    pub fn toggle_transmission_log(&mut self) {
        let open = self.ui.transmission_log.is_none();
        self.ui.transmission_log = open.then_some(0);
        let n = self.ui.transmissions.history().len();
        self.status_banner = if open {
            format!("Transmission log: {n} line(s) (Alt+L / Esc closes, mouse wheel scrolls)")
        } else {
            "Transmission log closed".into()
        };
        self.ui_sound(if open { UiSound::CommIn(None) } else { UiSound::CommOut(None) });
    }

    /// Phase 101: scrolls the open transmission log by `lines` (positive = older).
    pub fn scroll_transmission_log(&mut self, lines: i32) -> bool {
        let n = self.ui.transmissions.history().len();
        let Some(off) = self.ui.transmission_log.as_mut() else { return false };
        *off = (*off as i64 + i64::from(lines)).clamp(0, n.saturating_sub(1) as i64) as usize;
        true
    }

    pub fn step_transmissions(&mut self, voice_playing: Option<bool>) {
        let now = std::time::Instant::now();
        let dt = self.ui.transmissions_at.map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32()).min(0.5);
        self.ui.transmissions_at = Some(now);
        self.ui.transmissions.update(dt, voice_playing);
    }

    /// Requests a UI sound (played by the audio side; dropped without audio).
    pub fn ui_sound(&mut self, s: UiSound) {
        if self.ui.ui_sounds.len() < 16 && !self.ui.ui_sounds.contains(&s) {
            self.ui.ui_sounds.push(s);
        }
    }

    /// Rejected input: banner + error sound.
    pub fn ui_error(&mut self, msg: impl Into<String>) {
        self.status_banner = msg.into();
        self.ui_sound(UiSound::Error);
    }

    /// The unit-view subject: hovered unit, else the selection's first unit (`None` when the
    /// selection grid shows instead).
    pub fn unit_view(&self) -> Option<UnitView> {
        let q = Some(&self.ui.enh_queue);
        if let Some(h) = self.ui.hover_unit.filter(|&id| self.world.unit(id).is_some()) {
            return UnitView::of(&self.world, h, 1, q);
        }
        let first = self.selected.iter().copied().find(|&id| self.world.unit(id).is_some())?;
        if self.selection_grid_groups().len() > 1 {
            return None;
        }
        UnitView::of(&self.world, first, self.selected.len(), q)
    }

    /// Groups the selection grid shows: the sub-group cycle's full selection while one of
    /// its groups is selected, else the selection.
    pub fn selection_grid_groups(&self) -> Vec<SelGroup> {
        match &self.ui.subgroup {
            Some(c) if c.index.is_some() && c.current == self.selected => selection_groups(&self.world, &c.full),
            _ => selection_groups(&self.world, &self.selected),
        }
    }

    /// Index of the grid group the sub-group cycle selected (highlighted cell).
    pub fn active_subgroup(&self) -> Option<usize> {
        self.ui.subgroup.as_ref().filter(|c| c.current == self.selected).and_then(|c| c.index)
    }

    /// Selection grid click on group `idx`: narrow to it; `shift` removes the type instead;
    /// `ctrl` keeps a single unit of it.
    pub fn trigger_sel_group(&mut self, idx: usize, shift: bool, ctrl: bool) {
        let groups = self.selection_grid_groups();
        let Some(g) = groups.get(idx) else { return };
        let base: Vec<UnitId> = match &self.ui.subgroup {
            Some(c) if c.index.is_some() && c.current == self.selected => c.full.clone(),
            _ => self.selected.clone(),
        };
        self.ui.subgroup = None;
        let name = display_name(&self.world, &g.type_id);
        if shift {
            let drop: HashSet<UnitId> = g.units.iter().copied().collect();
            self.selected = base.into_iter().filter(|id| !drop.contains(id)).collect();
            self.status_banner = format!("Deselected {} x {name}", g.units.len());
        } else if ctrl {
            self.selected = g.units.first().copied().into_iter().collect();
            self.status_banner = format!("Selected one {name}");
        } else {
            self.selected = g.units.clone();
            self.status_banner = format!("Selected {} x {name}", g.units.len());
        }
        self.ui_sound(UiSound::SubgroupCycle);
    }

    /// Tab-style sub-group cycling: selects the next (`back`: previous) type group of the
    /// selection; after the last group the whole selection comes back.
    pub fn cycle_subgroup(&mut self, back: bool) {
        let (full, prev) = match &self.ui.subgroup {
            Some(c) if c.current == self.selected => (c.full.clone(), c.index),
            _ => (self.selected.clone(), None),
        };
        let groups = selection_groups(&self.world, &full);
        if groups.len() < 2 {
            self.ui_error("Selection has a single unit type");
            return;
        }
        let n = groups.len();
        let next = match (prev, back) {
            (None, false) => Some(0),
            (None, true) => Some(n - 1),
            (Some(i), false) => (i + 1 < n).then_some(i + 1),
            (Some(i), true) => i.checked_sub(1),
        };
        let sel = match next {
            Some(i) => groups[i].units.clone(),
            None => full.clone(),
        };
        self.status_banner = match next {
            Some(i) => format!(
                "Sub-group {}/{n}: {} x {}",
                i + 1,
                groups[i].units.len(),
                display_name(&self.world, &groups[i].type_id)
            ),
            None => format!("Whole selection ({} units)", full.len()),
        };
        self.selected = sel.clone();
        self.ui.subgroup = Some(SubgroupCycle { full, index: next, current: sel });
        self.ui_sound(UiSound::SubgroupCycle);
    }

    /// Queues enhancement `name` on `unit` (prerequisites / removal first) and sends the head.
    pub fn queue_enhancement(&mut self, unit: UnitId, name: &str) -> bool {
        if self.is_replay() {
            return false;
        }
        match self.ui.enh_queue.enqueue(&self.world, unit, name) {
            Ok(plan) => {
                let extra = plan.len().saturating_sub(1);
                let disp = self
                    .world
                    .unit(unit)
                    .and_then(|u| self.world.catalog().get(&u.type_id).map(|t| (u, t)))
                    .and_then(|(u, t)| {
                        t.ext.enhancement(name).map(|s| crate::loc::enhancement_name(&u.type_id, &s.name, &s.display))
                    })
                    .unwrap_or_else(|| name.to_string());
                self.status_banner = if extra > 0 {
                    format!("Queued {disp} (+{extra} required first)")
                } else {
                    format!("Queued {disp}")
                };
                self.ui_sound(UiSound::Enhance);
                self.pump_enh_queue();
                true
            }
            Err(e) => {
                self.ui_error(e);
                false
            }
        }
    }

    /// Cancels queue entry `idx` of `unit` (the running one stops the unit).
    pub fn cancel_enhancement(&mut self, unit: UnitId, idx: usize) {
        let running = matches!(self.world.unit(unit).and_then(|u| u.orders.front()), Some(UnitOrder::Enhance(_)));
        let (removed, head) = self.ui.enh_queue.cancel(&self.world, unit, idx);
        if removed.is_empty() {
            return;
        }
        if head && running {
            self.issue_local(Command::Stop { units: vec![unit] });
        }
        self.status_banner = format!("Cancelled {}", removed.join(", "));
        self.ui_sound(UiSound::Click);
        self.pump_enh_queue();
    }

    /// Sends queued enhancements whose turn has come (call once per frame).
    pub fn pump_enh_queue(&mut self) {
        if self.ui.enh_queue.is_empty() || self.is_replay() {
            return;
        }
        for cmd in self.ui.enh_queue.pump(&self.world) {
            self.issue_local(cmd);
        }
    }

    /// Opens the ping wheel at logical `center` pinging world `(x, z)` milli.
    pub fn open_ping_wheel(&mut self, center: (f32, f32), world: (i64, i64)) {
        if self.is_replay() {
            return;
        }
        self.ui.ping_wheel = Some(PingWheel { center, world, hover: None });
        self.ui_sound(UiSound::WheelOpen);
    }

    /// Sends `item` at the wheel's point (or cancels with `None`) and closes the wheel.
    pub fn close_ping_wheel(&mut self, item: Option<WheelItem>) -> bool {
        let Some(w) = self.ui.ping_wheel.take() else { return false };
        let Some(item) = item else { return false };
        self.send_ping_kind(item.ping_kind(), w.world.0, w.world.1);
        true
    }

    /// Sends a ping / marker as an allies-only chat line; alert / move / attack pings are
    /// also `Command::Ping` sim commands so allied AIs react (Phase 53).
    pub fn send_ping_kind(&mut self, kind: crate::chat::PingKind, x: i64, z: i64) {
        self.chat.send_ping(kind, x, z);
        self.flush_local_chat();
        if !self.is_replay()
            && let Some(code) = kind.sim_code()
        {
            self.issue_local(Command::Ping { kind: code, x, y: z });
        }
        self.status_banner = format!("{} sent to allies", kind.label());
        self.ui_sound(UiSound::PingSent);
    }
}

/// Test session: the test catalog's red commander (`RC`) gets FA-like ACU enhancements
/// (engineering chain with removals, shield chain, resource allocation).
#[cfg(test)]
pub(crate) fn test_session_with_acu_enhancements() -> (PlaySession, UnitId) {
    use crate::skirmish::tests::test_catalog;
    let mut cat = test_catalog();
    let mut specs = tests::acu_specs();
    for s in &mut specs {
        s.cost_mass = 5 * SCALE;
        s.cost_energy = 50 * SCALE;
        s.build_work = 400;
    }
    cat.types.get_mut("RC").unwrap().ext.enhancements = specs;
    let grid = crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE);
    let setups = [
        crate::skirmish::ArmySetup { name: "A".into(), faction: 0, start: (50 * SCALE, 50 * SCALE), team: 0 },
        crate::skirmish::ArmySetup { name: "B".into(), faction: 1, start: (200 * SCALE, 200 * SCALE), team: 1 },
    ];
    let w = Skirmish::new(cat, grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 100).unwrap();
    let acu = w.commander_of(0).unwrap().id;
    (PlaySession::new(w, 0, false, 1), acu)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, slot: &str, pre: Option<&str>, removes: &[&str]) -> EnhancementSpec {
        EnhancementSpec {
            name: name.into(),
            display: name.into(),
            slot: slot.into(),
            prerequisite: pre.map(str::to_string),
            removes: removes.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    pub(crate) fn acu_specs() -> Vec<EnhancementSpec> {
        vec![
            spec("AdvancedEngineering", "LCH", None, &[]),
            spec("T3Engineering", "LCH", Some("AdvancedEngineering"), &[]),
            spec("T3EngineeringRemove", "LCH", Some("T3Engineering"), &["AdvancedEngineering", "T3Engineering"]),
            spec("AdvancedEngineeringRemove", "LCH", Some("AdvancedEngineering"), &["AdvancedEngineering"]),
            spec("Shield", "Back", None, &[]),
            spec("ShieldGeneratorField", "Back", Some("Shield"), &[]),
            spec("ResourceAllocation", "LCH", None, &[]),
        ]
    }

    #[test]
    fn plans_prerequisites_and_branch_removal_like_faf() {
        let s = acu_specs();
        assert_eq!(plan_enhancement(&s, &[], "T3Engineering").unwrap(), vec!["AdvancedEngineering", "T3Engineering"]);
        let cur = vec![("LCH".to_string(), "AdvancedEngineering".to_string())];
        assert_eq!(plan_enhancement(&s, &cur, "T3Engineering").unwrap(), vec!["T3Engineering"]);
        assert!(plan_enhancement(&s, &cur, "AdvancedEngineering").is_none(), "already installed");
        // A different branch in the slot is removed first.
        assert_eq!(
            plan_enhancement(&s, &cur, "ResourceAllocation").unwrap(),
            vec!["AdvancedEngineeringRemove", "ResourceAllocation"]
        );
        let t3 = vec![("LCH".to_string(), "T3Engineering".to_string())];
        assert_eq!(
            plan_enhancement(&s, &t3, "ResourceAllocation").unwrap(),
            vec!["T3EngineeringRemove", "ResourceAllocation"]
        );
        assert_eq!(plan_enhancement(&s, &[], "ShieldGeneratorField").unwrap(), vec!["Shield", "ShieldGeneratorField"]);
        // Projection: queued items count as installed.
        let after = project(&s, &[], ["AdvancedEngineering".to_string(), "Shield".to_string()]);
        assert_eq!(plan_enhancement(&s, &after, "T3Engineering").unwrap(), vec!["T3Engineering"]);
    }

    use super::test_session_with_acu_enhancements as session_with_acu_enhancements;

    /// Runs the session until `done` (pumping the queue like the window loop does).
    fn run_until(s: &mut PlaySession, ticks: u32, done: impl Fn(&PlaySession) -> bool) -> Vec<Vec<(String, String)>> {
        let mut seen: Vec<Vec<(String, String)>> = Vec::new();
        for _ in 0..ticks {
            s.pump_enh_queue();
            s.step_sim();
            let acu = s.world.commander_of(0).unwrap();
            if seen.last() != Some(&acu.enh.installed) {
                seen.push(acu.enh.installed.clone());
            }
            if done(s) {
                break;
            }
        }
        seen
    }

    fn slot(s: &PlaySession, acu: UnitId, slot: &str) -> Option<String> {
        s.world.unit(acu).unwrap().enh.installed.iter().find(|(sl, _)| sl == slot).map(|(_, n)| n.clone())
    }

    #[test]
    fn enhancement_queue_installs_prerequisites_first_and_swaps_branches() {
        let (mut s, acu) = session_with_acu_enhancements();
        assert!(s.queue_enhancement(acu, "T3Engineering"));
        assert_eq!(s.ui.enh_queue.queued(acu), vec!["AdvancedEngineering", "T3Engineering"]);
        assert!(s.queue_enhancement(acu, "ShieldGeneratorField"), "other slots queue behind");
        assert_eq!(s.ui.enh_queue.position(acu, "ShieldGeneratorField"), Some(4));
        assert!(!s.queue_enhancement(acu, "T3Engineering"), "no duplicates");
        assert_eq!(s.ui.ui_sounds.last(), Some(&UiSound::Error));
        let history = run_until(&mut s, 6000, |s| s.ui.enh_queue.is_empty());
        assert!(s.ui.enh_queue.is_empty(), "queue drained: {history:?}");
        // Installed in queue order, one at a time.
        let lch: Vec<Option<String>> =
            history.iter().map(|h| h.iter().find(|(sl, _)| sl == "LCH").map(|x| x.1.clone())).collect();
        let first_t3 = lch.iter().position(|n| n.as_deref() == Some("T3Engineering")).unwrap();
        assert!(lch[..first_t3].iter().any(|n| n.as_deref() == Some("AdvancedEngineering")), "{history:?}");
        assert_eq!(slot(&s, acu, "LCH").as_deref(), Some("T3Engineering"));
        assert_eq!(slot(&s, acu, "Back").as_deref(), Some("ShieldGeneratorField"));
        // A different branch: the installed one is removed first.
        assert!(s.queue_enhancement(acu, "ResourceAllocation"));
        assert_eq!(s.ui.enh_queue.queued(acu), vec!["T3EngineeringRemove", "ResourceAllocation"]);
        run_until(&mut s, 6000, |s| s.ui.enh_queue.is_empty());
        assert_eq!(slot(&s, acu, "LCH").as_deref(), Some("ResourceAllocation"));
        // The unit view lists the slots with what is installed.
        let v = UnitView::of(&s.world, acu, 1, Some(&s.ui.enh_queue)).unwrap();
        let names: Vec<&str> = v.slots.iter().map(|x| x.slot.as_str()).collect();
        assert_eq!(names, ["LCH", "Back"]);
        assert!(v.slots.iter().all(|x| x.installed.is_some()), "{:?}", v.slots);
    }

    #[test]
    fn enhancement_queue_cancel_drops_dependents_and_stops_the_running_one() {
        let (mut s, acu) = session_with_acu_enhancements();
        assert!(s.queue_enhancement(acu, "T3Engineering"));
        assert!(s.queue_enhancement(acu, "Shield"));
        // Cancelling AdvancedEngineering (running) also drops T3Engineering (same slot).
        s.step_sim();
        s.step_sim();
        assert!(
            matches!(s.world.unit(acu).unwrap().orders.front(), Some(UnitOrder::Enhance(n)) if n == "AdvancedEngineering")
        );
        s.cancel_enhancement(acu, 0);
        assert_eq!(s.ui.enh_queue.queued(acu), vec!["Shield"]);
        run_until(&mut s, 6000, |s| s.ui.enh_queue.is_empty());
        assert_eq!(slot(&s, acu, "LCH"), None, "cancelled before it finished");
        assert_eq!(slot(&s, acu, "Back").as_deref(), Some("Shield"));
        // A queue is dropped when the player gives the unit another order mid-install.
        assert!(s.queue_enhancement(acu, "AdvancedEngineering"));
        s.step_sim();
        s.step_sim();
        s.issue_local(Command::Stop { units: vec![acu] });
        run_until(&mut s, 200, |_| false);
        assert!(s.ui.enh_queue.is_empty());
        assert_eq!(slot(&s, acu, "LCH"), None);
    }

    #[test]
    fn selection_grid_narrows_removes_and_cycles_sub_groups() {
        let mut w = crate::skirmish::tests::test_world(5);
        let acu = w.commander_of(0).unwrap().id;
        let tanks: Vec<UnitId> =
            (0..3).map(|i| w.spawn_unit(0, "RT", ((60 + i) * SCALE, 60 * SCALE)).unwrap()).collect();
        let engs: Vec<UnitId> =
            (0..2).map(|i| w.spawn_unit(0, "RENG", ((60 + i) * SCALE, 70 * SCALE)).unwrap()).collect();
        let mut s = PlaySession::new(w, 0, false, 1);
        let all: Vec<UnitId> = [vec![acu], tanks.clone(), engs.clone()].concat();
        s.selected = all.clone();
        let g = s.selection_grid_groups();
        assert_eq!(g.iter().map(|g| g.type_id.as_str()).collect::<Vec<_>>(), ["RC", "RT", "RENG"]);
        assert_eq!(g[1].units, tanks);
        assert!(s.unit_view().is_none(), "several types: grid, not details");
        // Tab-style cycling: each type, then the whole selection again; Shift goes back.
        s.cycle_subgroup(false);
        assert_eq!(s.selected, vec![acu]);
        assert_eq!(s.active_subgroup(), Some(0));
        assert_eq!(s.selection_grid_groups().len(), 3, "the grid keeps showing the full selection");
        s.cycle_subgroup(false);
        assert_eq!(s.selected, tanks);
        s.cycle_subgroup(false);
        assert_eq!(s.selected, engs);
        s.cycle_subgroup(false);
        assert_eq!(s.selected, all);
        s.cycle_subgroup(true);
        assert_eq!(s.selected, engs);
        // Grid clicks: Shift removes a type, Ctrl keeps one unit, a plain click narrows.
        s.selected = all.clone();
        s.ui.subgroup = None;
        s.trigger_sel_group(1, true, false);
        assert_eq!(s.selected, [vec![acu], engs.clone()].concat());
        s.selected = all.clone();
        s.trigger_sel_group(2, false, true);
        assert_eq!(s.selected, vec![engs[0]]);
        s.selected = all.clone();
        s.trigger_sel_group(1, false, false);
        assert_eq!(s.selected, tanks);
        let v = s.unit_view().unwrap();
        assert_eq!((v.type_id.as_str(), v.selection_count), ("RT", 3));
        assert!(v.dps_surface > 0.0 && v.range > 0.0 && v.speed > 0.0, "{v:?}");
        // A single-type selection cannot be cycled.
        s.ui.ui_sounds.clear();
        s.cycle_subgroup(false);
        assert_eq!(s.ui.ui_sounds, vec![UiSound::Error]);
    }

    #[test]
    fn unit_view_shows_economy_progress_and_veterancy() {
        let mut w = crate::skirmish::tests::test_world(9);
        let acu = w.commander_of(0).unwrap().id;
        w.issue(0, Command::Build { builder: acu, unit_type: "RF".into(), x: 64 * SCALE, y: 50 * SCALE, queue: false });
        for _ in 0..60 {
            w.step();
            if w.unit(acu).unwrap().build.is_some() {
                break;
            }
        }
        let v = UnitView::of(&w, acu, 1, None).unwrap();
        let (kind, _, p) = v.progress.clone().expect("building");
        assert_eq!(kind, ProgressKind::Build);
        assert!((0..=1000).contains(&p));
        assert!(v.econ.mass_out > 0.0 && v.econ.energy_out > 0.0, "build drain {:?}", v.econ);
        assert!(v.econ.mass_in > 0.0, "the ACU produces mass {:?}", v.econ);
        assert!(!v.econ_line().is_empty());
        assert_eq!(v.vet_frac(), 0.0);
        assert_eq!(v.vet_next, Some(w.catalog().get(&v.type_id).unwrap().vet_thresholds[0]));
    }

    /// Phase 101: the transmission log viewer lists every line said (shown, on screen,
    /// waiting) newest first with its mission time; the wheel scrolls within it.
    #[test]
    fn phase101_transmission_log_lists_lines_newest_first_and_scrolls() {
        use crate::transmission::{Transmission, VoiceLibrary};
        let mut s = PlaySession::new(crate::skirmish::tests::test_world(3), 0, false, 1);
        assert!(!s.scroll_transmission_log(1), "closed log does not take the wheel");
        let lib = VoiceLibrary::default();
        let log: Vec<(u64, String)> = (0..5).map(|i| (i * 100, format!("[HQ]: line {i}"))).collect();
        s.ui.transmissions.sync_mission_log(&log, |_| None, &lib);
        // Show two lines fully, the third is on screen, two wait.
        for _ in 0..2 {
            s.ui.transmissions.update(0.1, None);
            s.ui.transmissions.update(60.0, None);
        }
        s.ui.transmissions.update(0.1, None);
        let h: Vec<(u64, String)> = s.ui.transmissions.history().iter().map(|t| (t.tick, t.text.clone())).collect();
        assert_eq!(h.len(), 5);
        assert_eq!(h[0], (400, "line 4".to_string()), "newest (still waiting) first");
        assert_eq!(h[2], (200, "line 2".to_string()), "the one on screen");
        assert_eq!(h[4], (0, "line 0".to_string()));
        assert_eq!(Transmission::from_say("[HQ]: x", None, &lib).speaker, "HQ");
        s.toggle_transmission_log();
        assert_eq!(s.ui.transmission_log, Some(0));
        assert!(s.scroll_transmission_log(3));
        assert_eq!(s.ui.transmission_log, Some(3));
        s.scroll_transmission_log(10);
        assert_eq!(s.ui.transmission_log, Some(4), "clamped to the oldest line");
        s.scroll_transmission_log(-10);
        assert_eq!(s.ui.transmission_log, Some(0));
        s.toggle_transmission_log();
        assert_eq!(s.ui.transmission_log, None);
        let r = crate::hud_parity::transmission_log_rect(1280.0, 720.0);
        assert!(r[0] >= 0.0 && r[0] + r[2] <= 1280.0 && r[1] + r[3] <= 720.0 - 150.0, "{r:?}");
    }

    #[test]
    fn ping_wheel_sends_chat_pings_sim_pings_and_toggles_markers() {
        let mut s = PlaySession::new(crate::skirmish::tests::test_world(3), 0, false, 1);
        s.open_ping_wheel((300.0, 300.0), (80 * SCALE, 90 * SCALE));
        assert!(s.ui.ping_wheel.is_some());
        let item = s.ui.ping_wheel.unwrap().item_at(300.0, 240.0);
        assert_eq!(item, Some(WheelItem::Alert));
        assert!(s.close_ping_wheel(item));
        assert!(s.ui.ping_wheel.is_none());
        s.step_sim();
        assert_eq!(s.chat.pings.len(), 1, "local echo of the chat ping");
        assert_eq!(s.world.pings().count(), 1, "Phase 53 sim ping for allied AIs");
        // Markers are chat-only and toggle.
        s.open_ping_wheel((0.0, 0.0), (10 * SCALE, 10 * SCALE));
        s.close_ping_wheel(Some(WheelItem::Marker));
        assert_eq!(s.chat.markers.len(), 1);
        s.send_ping_kind(crate::chat::PingKind::Marker, 12 * SCALE, 10 * SCALE);
        assert!(s.chat.markers.is_empty(), "placing on your own marker removes it");
        s.step_sim();
        assert_eq!(s.world.pings().count(), 1, "markers never reach the sim");
        // Cancel sends nothing.
        s.open_ping_wheel((0.0, 0.0), (10 * SCALE, 10 * SCALE));
        assert!(!s.close_ping_wheel(None));
    }

    /// Phase 100 exit: every row of the FA HUD checklist is ticked or waived with a reason,
    /// and the summary line counts them.
    #[test]
    fn ui_parity_checklist_is_fully_resolved() {
        let doc = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/UI-PARITY.md"))
            .expect("docs/UI-PARITY.md");
        let (mut done, mut waived) = (0, 0);
        for line in doc.lines().filter(|l| l.starts_with("| ") && l[2..].starts_with(|c: char| c.is_ascii_digit())) {
            let cols: Vec<&str> = line.split(" | ").collect();
            assert!(cols.len() >= 4, "{line}");
            match cols[2].trim() {
                "✅" => done += 1,
                "⚪" => {
                    waived += 1;
                    assert!(cols[3].trim().len() > 20, "waived without a reason: {line}");
                }
                other => panic!("unresolved row ({other}): {line}"),
            }
        }
        assert!(done >= 50, "{done}");
        let total = done + waived;
        assert!(
            doc.contains(&format!("{total} / {total} rows resolved — {done} done, {waived} waived")),
            "summary line out of date: {done} done, {waived} waived"
        );
    }

    #[test]
    fn wheel_segments_follow_the_cursor_angle() {
        let w = PingWheel { center: (100.0, 100.0), world: (0, 0), hover: None };
        assert_eq!(w.item_at(100.0, 50.0), Some(WheelItem::Alert));
        assert_eq!(w.item_at(150.0, 100.0), Some(WheelItem::Move));
        assert_eq!(w.item_at(100.0, 150.0), Some(WheelItem::Attack));
        assert_eq!(w.item_at(50.0, 100.0), Some(WheelItem::Marker));
        assert_eq!(w.item_at(104.0, 104.0), None, "centre cancels");
        for it in WheelItem::ALL {
            let (x, y) = w.label_pos(it);
            assert_eq!(w.item_at(x, y), Some(it));
        }
    }

    #[test]
    fn rate_text() {
        assert_eq!(fmt_rate(5.0), "+5.0");
        assert_eq!(fmt_rate(-12.4), "-12");
        assert_eq!(fmt_rate(0.25), "+0.2");
    }

    #[test]
    fn every_ui_sound_names_an_interface_cue() {
        let all = UiSound::all();
        assert!(all.len() >= 29);
        for s in all {
            assert!(s.cue().starts_with("UI_"), "{s:?}");
        }
        assert_eq!(UiSound::CommIn(Some(CommFaction::Cybran)).cue(), "UI_Comm_CYB_In");
        assert_eq!(UiSound::CommOut(None).cue(), "UI_Comm_UEF_Out");
    }

    #[test]
    fn unit_view_and_econ_reflect_fa_adjacency_bonuses() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::{ArmySetup, Skirmish};

        let mut cat = crate::skirmish::tests::test_catalog();
        let mut ms = cat.get("RP").unwrap().clone();
        ms.id = "RMS".into();
        ms.role = Role::MassStorage;
        ms.energy_per_tick = 0;
        ms.storage_mass = 500 * SCALE;
        ms.ext.adjacency = Some("T1MassStorageAdjacencyBuffs".into());
        cat.types.insert("RMS".into(), ms);

        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            404,
        )
        .unwrap();
        let c = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
        let fac = w.spawn_unit(0, "RF", c).unwrap();
        let pgen_slots: Vec<(i64, i64)> = w.adjacency_ring_slots(fac, "RP").into_iter().map(|(p, _)| p).collect();
        for p in pgen_slots.iter().take(4) {
            w.spawn_unit(0, "RP", *p).unwrap();
        }
        let mex = w.spawn_unit(0, "RM", (160 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2)).unwrap();
        for (p, _) in w.adjacency_ring_slots(mex, "RMS") {
            w.spawn_unit(0, "RMS", p).unwrap();
        }
        w.step();

        // Start a build on the factory and verify UnitEcon shows adjacency-reduced energy drain!
        assert!(w.apply_command_direct(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 1 }));
        w.step();
        let fv = UnitView::of(&w, fac, 1, None).unwrap();
        // Base tank E drain at rate 20 over work 200 (10 ticks): 25 E/tick = 250 E/s; -6.25% => 234.375 E/s.
        assert!((fv.econ.energy_out - 234.375).abs() < 0.2, "factory E drain reduced: {}", fv.econ.energy_out);
        assert!(fv.adj_line.contains("-6.25%"), "factory adj line shows E build discount: {}", fv.adj_line);
        assert_eq!(fv.adj_links.len(), 4);

        // Mex + 4 Mass Storages shows +50% M output and 3.0 M/s!
        let mv = UnitView::of(&w, mex, 1, None).unwrap();
        assert!((mv.econ.mass_in - 3.0).abs() < 0.01, "mex +50% mass output: {}", mv.econ.mass_in);
        assert!(mv.adj_line.contains("+50%"), "mex adj line shows +50%: {}", mv.adj_line);
    }

    // -----------------------------------------------------------------------
    // Phase 180: building economy readout
    // -----------------------------------------------------------------------

    #[test]
    fn phase180_idle_pgen_shows_production_without_consumption() {
        let mut w = crate::skirmish::tests::test_world(180);
        let pg = w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
        w.step();
        let v = UnitView::of(&w, pg, 1, None).unwrap();
        assert!((v.econ.energy_in - 20.0).abs() < 0.01, "pgen +20 E/s: {:?}", v.econ);
        assert_eq!(v.econ.energy_out, 0.0);
        assert_eq!(v.econ.econ_lines(), vec!["E +20".to_string()], "produced only, no net-only line");
        assert!(v.econ.mass_line().is_none());
        assert!(!v.econ.stalling);
    }

    #[test]
    fn phase180_building_factory_shows_build_drain_split_from_upkeep() {
        let mut w = crate::skirmish::tests::test_world(181);
        let fac = w.spawn_unit(0, "RF", (60 * SCALE, 60 * SCALE)).unwrap();
        w.step();
        assert!(w.apply_command_direct(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 1 }));
        w.step();
        let v = UnitView::of(&w, fac, 1, None).unwrap();
        assert!(v.econ.energy_out_active > 0.0, "build drain is active consumption: {:?}", v.econ);
        assert!(v.econ.mass_out_active > 0.0, "{:?}", v.econ);
        assert_eq!(v.econ.energy_out_upkeep, 0.0, "a factory has no upkeep: {:?}", v.econ);
        let lines = v.econ_lines();
        assert!(lines.iter().any(|l| l.starts_with("E -")), "consumed shown separately: {lines:?}");
        assert!(lines.iter().all(|l| !l.contains("of")), "no stall wording while funded: {lines:?}");
    }

    #[test]
    fn phase180_shield_shows_upkeep_consumption() {
        let mut w = crate::skirmish::tests::test_world(182);
        let sh = w.spawn_unit(0, "RSH", (60 * SCALE, 60 * SCALE)).unwrap();
        w.step();
        let v = UnitView::of(&w, sh, 1, None).unwrap();
        assert!(v.econ.energy_out_upkeep > 0.0, "shield upkeep is consumption: {:?}", v.econ);
        assert_eq!(v.econ.energy_out_active, 0.0, "{:?}", v.econ);
        assert!(v.econ_lines().iter().any(|l| l.starts_with("E -")), "{:?}", v.econ_lines());
    }

    #[test]
    fn phase180_fabricator_shows_production_and_upkeep_on_separate_lines() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::{ArmySetup, Skirmish};
        let mut cat = crate::skirmish::tests::test_catalog();
        let mut fab = cat.get("RP").unwrap().clone();
        fab.id = "RFAB".into();
        fab.mass_per_tick = 100;
        fab.energy_per_tick = -5_000;
        cat.types.insert("RFAB".into(), fab);
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            183,
        )
        .unwrap();
        let f = w.spawn_unit(0, "RFAB", (60 * SCALE, 60 * SCALE)).unwrap();
        w.step();
        let v = UnitView::of(&w, f, 1, None).unwrap();
        assert!((v.econ.mass_in - 1.0).abs() < 0.01, "fabricator makes mass: {:?}", v.econ);
        assert!((v.econ.energy_out_upkeep - 50.0).abs() < 0.5, "fabricator upkeep: {:?}", v.econ);
        let lines = v.econ_lines();
        assert!(lines.iter().any(|l| l.starts_with("M +")), "{lines:?}");
        assert!(lines.iter().any(|l| l.starts_with("E -")), "{lines:?}");
    }

    #[test]
    fn phase180_adjacency_factory_shows_base_and_bonus() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::{ArmySetup, Skirmish};
        let cat = crate::skirmish::tests::test_catalog();
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            184,
        )
        .unwrap();
        let c = (120 * SCALE + SCALE / 2, 120 * SCALE + SCALE / 2);
        let fac = w.spawn_unit(0, "RF", c).unwrap();
        for p in w.adjacency_ring_slots(fac, "RP").into_iter().map(|(p, _)| p).take(4) {
            w.spawn_unit(0, "RP", p).unwrap();
        }
        w.step();
        assert!(w.apply_command_direct(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 1 }));
        w.step();
        let v = UnitView::of(&w, fac, 1, None).unwrap();
        assert!((v.econ.energy_out_base - 250.0).abs() < 0.5, "base drain kept: {:?}", v.econ);
        assert!(v.econ.energy_out < v.econ.energy_out_base, "adjacency reduces it: {:?}", v.econ);
        let line = v.econ.energy_line().unwrap();
        assert!(line.contains("base") && line.contains("ADJ"), "base + bonus on the line: {line}");
    }

    #[test]
    fn phase180_stalled_army_shows_requested_vs_actual() {
        let mut w = crate::skirmish::tests::test_world(185);
        let sh = w.spawn_unit(0, "RSH", (60 * SCALE, 60 * SCALE)).unwrap();
        w.step();
        w.bench_set_resources(0, 0, 0);
        for _ in 0..5 {
            w.step();
        }
        let v = UnitView::of(&w, sh, 1, None).unwrap();
        assert!(v.econ.stalling, "empty storage + upkeep = stalling: {:?}", v.econ);
        assert!(v.econ.energy_out_actual < v.econ.energy_out, "actual below requested: {:?}", v.econ);
        let line = v.econ.energy_line().unwrap();
        assert!(line.contains(" of "), "requested vs actual: {line}");
    }

    #[test]
    fn phase180_selection_totals_and_group_hover_econ() {
        let mut w = crate::skirmish::tests::test_world(186);
        let a = w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
        let b = w.spawn_unit(0, "RP", (70 * SCALE, 60 * SCALE)).unwrap();
        w.step();
        let tot = selection_econ(&w, &[a, b]);
        assert!((tot.energy_in - 40.0).abs() < 0.01, "two pgens summed: {tot:?}");
        assert_eq!(tot.econ_lines(), vec!["E +40".to_string()]);
        let mut s = PlaySession::new(w, 0, false, 1);
        s.selected = vec![a, b];
        let groups = s.selection_grid_groups();
        assert_eq!(groups.len(), 1);
        let tt = crate::hud::hud_tooltip(
            &s,
            &crate::hud::HudLayout::compute(&s, 1280, 720),
            crate::hud::HudAction::SelGroup(0),
        );
        assert!(tt.iter().any(|l| l.contains("E +40")), "group hover shows its totals: {tt:?}");
    }

    #[test]
    fn phase180_structure_hover_tooltip_own_allied_enemy() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::{ArmySetup, Skirmish};
        let mut w = Skirmish::new(
            crate::skirmish::tests::test_catalog(),
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (60 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "C".into(), faction: 0, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            187,
        )
        .unwrap();
        let own = w.spawn_unit(0, "RP", (60 * SCALE, 60 * SCALE)).unwrap();
        let ally = w.spawn_unit(1, "RP", (80 * SCALE, 60 * SCALE)).unwrap();
        let foe = w.spawn_unit(2, "RP", (100 * SCALE, 60 * SCALE)).unwrap();
        w.step();
        let mut s = PlaySession::new(w, 0, false, 1);
        s.selected.clear();
        s.ui.hover_unit = Some(own);
        let tt = crate::hud::structure_hover_tooltip(&s).expect("own structure tooltip");
        assert!(tt.iter().any(|l| l.contains("E +")), "{tt:?}");
        s.ui.hover_unit = Some(ally);
        assert!(crate::hud::structure_hover_tooltip(&s).is_some(), "allied structures show it too");
        s.ui.hover_unit = Some(foe);
        assert!(crate::hud::structure_hover_tooltip(&s).is_none(), "enemy structures show nothing");
    }

    #[test]
    fn phase180_content_faction_special_lines() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::{ArmySetup, Skirmish};
        let content = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content");
        let cat = crate::skirmish::Catalog::from_roots_with_mods(
            std::path::Path::new("/nonexistent"),
            crate::faction::tests::synthetic_fa_roots(),
            &[crate::mods::Mod::load_dir(&content).expect("content package")],
        )
        .expect("content catalog");
        let ri = cat.faction_index("rustborn").expect("rustborn");
        let li = cat.faction_index("lattice").expect("lattice");
        let bi = cat.faction_index("bloom").expect("bloom");
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(128, 128, 4 * SCALE),
            (512 * SCALE, 512 * SCALE),
            vec![],
            &[
                ArmySetup { name: "R".into(), faction: ri, start: (60 * SCALE, 60 * SCALE), team: 0 },
                ArmySetup { name: "L".into(), faction: li, start: (200 * SCALE, 60 * SCALE), team: 1 },
                ArmySetup { name: "B".into(), faction: bi, start: (350 * SCALE, 350 * SCALE), team: 2 },
            ],
            188,
        )
        .unwrap();
        // Rustborn salvage: the foreman's hold is its own line.
        let foreman = w.spawn_unit(0, "RUSTBORN_FOREMAN", (70 * SCALE, 70 * SCALE)).unwrap();
        let v = UnitView::of(&w, foreman, 1, None).unwrap();
        assert!(
            v.special_lines.iter().any(|l| l.contains("Salvage hold")),
            "rustborn hold line: {:?}",
            v.special_lines
        );
        // Lattice well without a network: offline line.
        let well = w.spawn_unit(1, "LATTICE_WELL", (210 * SCALE, 70 * SCALE)).unwrap();
        w.step();
        let v = UnitView::of(&w, well, 1, None).unwrap();
        assert!(v.special_lines.iter().any(|l| l.contains("Lattice well")), "well line: {:?}", v.special_lines);
        // Bloom tap root grows biomass; standing on it is its own line.
        let tap = w.spawn_unit(2, "BLOOM_TAP_ROOT", (360 * SCALE, 360 * SCALE)).unwrap();
        for _ in 0..320 {
            w.step();
        }
        let v = UnitView::of(&w, tap, 1, None).unwrap();
        assert!(v.special_lines.iter().any(|l| l.contains("Biomass")), "biomass line: {:?}", v.special_lines);
    }
}
