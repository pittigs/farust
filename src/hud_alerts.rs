//! Phase 172 — In-match HUD III: FA-style economy panel model, top-right pod
//! model, idle factory / engineer selection helpers, FA layout metrics loader,
//! and the unified notification feed (merging, minimap flashes, jump-to-last-alert).
//!
//! Pure UI / client-side module: never mutates simulation state except through
//! ordinary player selection / camera actions, so `RULES_VERSION`,
//! `PROTOCOL_VERSION` and `sim-run --ticks 10000 --hash` are untouched.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::RwLock;

use crate::camera::OrbitCamera;
use crate::mission::ObjectiveState;
use crate::play::{PlaySession, army_rgb, sample_terrain_y};
use crate::scmap::ScMap;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, IntelVisibility, Role, Skirmish, UnitId};

// ---------------------------------------------------------------------------
// FA layout / texture metrics (with drawn fallback when FA_PATH=/nonexistent)
// ---------------------------------------------------------------------------

/// Pixel dimensions read from Forged Alliance's `economy_mini.lua` and
/// `textures.scd` DDS headers, falling back to exact FA defaults when no
/// install is present (`FA_PATH=/nonexistent`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaTopBarMetrics {
    /// `resources_panel_bmp.dds` (FA default: 324×72).
    pub econ_w: f32,
    pub econ_h: f32,
    /// `economy_mini.lua` `storageBar` (FA default: 100×10).
    pub bar_w: f32,
    pub bar_h: f32,
    /// `panel-score_bmp_t.dds` + `panel-score_bmp_b.dds` (FA default: 236×(44+20)).
    pub score_w: f32,
    pub score_top_h: f32,
    pub score_bot_h: f32,
    /// `unit-over/health-bars-back-1_bmp.dds` (FA default: 76×8).
    pub unit_bar_w: f32,
    pub unit_bar_h: f32,
}

impl FaTopBarMetrics {
    pub const FA_DEFAULT: Self = Self {
        econ_w: 324.0,
        econ_h: 72.0,
        bar_w: 100.0,
        bar_h: 10.0,
        score_w: 236.0,
        score_top_h: 44.0,
        score_bot_h: 20.0,
        unit_bar_w: 76.0,
        unit_bar_h: 8.0,
    };

    /// Reads panel / bar sizes from `game_dir`'s `textures.scd` and `lua.scd`,
    /// falling back to [`Self::FA_DEFAULT`] whenever any file or install is missing.
    pub fn load(game_dir: Option<&Path>) -> Self {
        let mut out = Self::FA_DEFAULT;
        let Some(dir) = game_dir else {
            return out;
        };
        let gamedata = crate::scd::gamedata_dir(dir);
        let tex_scd = gamedata.join("textures.scd");
        if let Ok(files) = crate::scd::read_scd_matching(&tex_scd, |name| {
            let l = name.to_ascii_lowercase();
            l.ends_with("/uef/game/resource-panel/resources_panel_bmp.dds")
                || l.ends_with("/uef/game/score-panel/panel-score_bmp_t.dds")
                || l.ends_with("/uef/game/score-panel/panel-score_bmp_b.dds")
                || l.ends_with("/common/game/unit-over/health-bars-back-1_bmp.dds")
        }) {
            for (name, bytes) in files {
                let Some((w, h)) = dds_dimensions(&bytes) else {
                    continue;
                };
                let l = name.to_ascii_lowercase();
                if l.ends_with("resources_panel_bmp.dds") {
                    out.econ_w = (w as f32).clamp(260.0, 380.0);
                    out.econ_h = (h as f32).clamp(60.0, 84.0);
                } else if l.ends_with("panel-score_bmp_t.dds") {
                    out.score_w = (w as f32).clamp(200.0, 280.0);
                    out.score_top_h = (h as f32).clamp(32.0, 56.0);
                } else if l.ends_with("panel-score_bmp_b.dds") {
                    out.score_bot_h = (h as f32).clamp(12.0, 30.0);
                } else if l.ends_with("health-bars-back-1_bmp.dds") {
                    out.unit_bar_w = (w as f32).clamp(48.0, 96.0);
                    out.unit_bar_h = (h as f32).clamp(4.0, 12.0);
                }
            }
        }
        let lua_scd = gamedata.join("lua.scd");
        if let Ok(files) = crate::scd::read_scd_matching(&lua_scd, |name| {
            name.eq_ignore_ascii_case("lua/ui/game/layouts/economy_mini.lua")
        }) && let Some((_, bytes)) = files.first()
        {
            let text = String::from_utf8_lossy(bytes);
            if let Some(w) = parse_lua_set_number(&text, "storageBar.Width:Set(") {
                out.bar_w = w.clamp(80.0, 130.0);
            }
            if let Some(h) = parse_lua_set_number(&text, "storageBar.Height:Set(") {
                out.bar_h = h.clamp(8.0, 14.0);
            }
        }
        out
    }
}

fn dds_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 20 || &bytes[0..4] != b"DDS " {
        return None;
    }
    let h = u32::from_le_bytes(bytes[12..16].try_into().ok()?);
    let w = u32::from_le_bytes(bytes[16..20].try_into().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

fn parse_lua_set_number(text: &str, needle: &str) -> Option<f32> {
    let idx = text.find(needle)?;
    let rest = &text[idx + needle.len()..];
    let end = rest.find(')')?;
    rest[..end].trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

static FA_TOP_BAR_METRICS: RwLock<FaTopBarMetrics> = RwLock::new(FaTopBarMetrics::FA_DEFAULT);
/// Lock-free copy of `FA_TOP_BAR_METRICS.unit_bar_w` (`f32` bits) for the per-unit readability bar hot path.
static UNIT_BAR_W_BITS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(FaTopBarMetrics::FA_DEFAULT.unit_bar_w.to_bits());

/// Publishes FA top-bar layout dimensions read from `game_dir` (safe when `None`
/// or missing install: resets to [`FaTopBarMetrics::FA_DEFAULT`]).
pub fn load_fa_top_bar_metrics(game_dir: Option<&Path>) -> FaTopBarMetrics {
    let m = FaTopBarMetrics::load(game_dir);
    if let Ok(mut g) = FA_TOP_BAR_METRICS.write() {
        *g = m;
    }
    UNIT_BAR_W_BITS.store(m.unit_bar_w.to_bits(), std::sync::atomic::Ordering::Relaxed);
    m
}

pub fn active_fa_metrics() -> FaTopBarMetrics {
    FA_TOP_BAR_METRICS.read().map(|g| *g).unwrap_or(FaTopBarMetrics::FA_DEFAULT)
}

/// Lock-free `unit_bar_w` accessor for the per-unit readability bar loop in `play.rs`.
#[inline]
pub fn active_unit_bar_w() -> f32 {
    f32::from_bits(UNIT_BAR_W_BITS.load(std::sync::atomic::Ordering::Relaxed))
}

// ---------------------------------------------------------------------------
// Top-bar interactive UI state (client-side only)
// ---------------------------------------------------------------------------

/// Which primary number a resource row highlights (toggled by clicking the row).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EconDisplayMode {
    /// Default FA mode: prominent coloured net rate (`+12.0` / `-8.5`), stored/max under bar.
    #[default]
    Rate,
    /// Toggled mode: prominent stored/max (`650/650` / `100%`), net rate under bar.
    Stored,
}

impl EconDisplayMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Rate => Self::Stored,
            Self::Stored => Self::Rate,
        }
    }
}

/// Client-side state for the Phase 172 top bar (toggles + alert jump queue).
#[derive(Debug, Clone, Default)]
pub struct TopBarState {
    pub mass_mode: EconDisplayMode,
    pub energy_mode: EconDisplayMode,
    pub score_collapsed: bool,
    pub idle_factory_cycle: usize,
    /// Pending camera center request in world milli `(x, z)` from clicking an
    /// alert entry or triggering jump-to-last-alert.
    pub pending_camera_jump: Option<(i64, i64)>,
}

// ---------------------------------------------------------------------------
// Economy panel model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EconWarnState {
    None,
    /// Storage below 20 % and draining (FA yellow caution).
    Caution,
    /// Storage depleted / critical while demand exceeds income (FA red alert + efficiency %).
    Stall,
    /// Storage full and net income > 0 (overflow / waste warning).
    Overflow,
}

/// Computed display model for one resource row (Mass or Energy) on the current frame.
#[derive(Debug, Clone, PartialEq)]
pub struct EconResourceView {
    pub stored: i64,
    pub cap: i64,
    pub fill_frac: f32,
    pub income_s: f32,
    pub expense_s: f32,
    pub net_s: f32,
    pub adj_gain_s: f32,
    /// Efficiency in `0..=100` (`income / expense * 100` while stalling, `100` otherwise).
    pub efficiency_pct: u8,
    pub stalling: bool,
    pub overflowing: bool,
    pub waste_s: f32,
    pub warn: EconWarnState,
    pub mode: EconDisplayMode,
}

impl EconResourceView {
    #[allow(clippy::too_many_arguments)]
    pub fn compute(
        stored_milli: i64,
        cap_milli: i64,
        army_income_tick: i64,
        upkeep_tick: i64,
        ae_in_s: f32,
        ae_out_s: f32,
        adj_gain_s: f32,
        maint_stalled: bool,
        world_tick: u64,
        mode: EconDisplayMode,
    ) -> Self {
        let cap_safe = cap_milli.max(1);
        let fill_frac = (stored_milli as f32 / cap_safe as f32).clamp(0.0, 1.0);
        let raw_inc_s = (army_income_tick + upkeep_tick) as f32 * TICK_HZ as f32 / SCALE as f32;
        // On tick 0 before `step_income` has run, `army.income_*` is 0; fall back to `ae_in_s`.
        let income_s = if world_tick == 0 && raw_inc_s <= 0.0 { ae_in_s.max(0.0) } else { raw_inc_s.max(0.0) };
        let expense_s = ae_out_s.max(0.0);
        let net_s = income_s - expense_s;

        // Low-storage threshold matches existing `hud::stalling` (2 % of cap, min 1 whole unit).
        let stall_thresh = (cap_milli / 50).max(SCALE);
        let depleting = expense_s > income_s + 0.05;
        let stalling = (stored_milli <= stall_thresh && depleting) || (maint_stalled && depleting);

        let efficiency_pct = if expense_s <= 0.05 {
            100
        } else if stalling || stored_milli <= SCALE / 2 {
            ((income_s / expense_s) * 100.0).round().clamp(0.0, 100.0) as u8
        } else {
            100
        };

        let overflow_thresh = cap_milli.saturating_sub((cap_milli / 100).max(SCALE));
        let overflowing = cap_milli > 0 && stored_milli >= overflow_thresh && net_s > 0.05;
        let waste_s = if overflowing { net_s.max(0.0) } else { 0.0 };

        let warn = if stalling {
            EconWarnState::Stall
        } else if fill_frac < 0.20 && depleting {
            EconWarnState::Caution
        } else if overflowing {
            EconWarnState::Overflow
        } else {
            EconWarnState::None
        };

        Self {
            stored: stored_milli / SCALE,
            cap: cap_milli / SCALE,
            fill_frac,
            income_s,
            expense_s,
            net_s,
            adj_gain_s,
            efficiency_pct,
            stalling,
            overflowing,
            waste_s,
            warn,
            mode,
        }
    }

    /// Colour of the net-rate / primary readout (FA green / yellow / red, colour-blind aware).
    pub fn net_color(&self) -> [f32; 4] {
        let p = crate::colorblind::hud_palette();
        if self.stalling {
            [1.0, 0.90, 0.86, 1.0]
        } else if self.net_s < -0.05 {
            [1.0, 0.86, 0.22, 1.0]
        } else {
            crate::colorblind::rgba(p.good, 1.0)
        }
    }

    /// Prominent center readout text (respects `Rate` vs `Stored` click toggle,
    /// and always surfaces efficiency `%` immediately when stalling).
    pub fn primary_text(&self) -> String {
        if self.stalling {
            return format!("{}%", self.efficiency_pct);
        }
        match self.mode {
            EconDisplayMode::Rate => fmt_signed_rate(self.net_s),
            EconDisplayMode::Stored => fmt_stored_compact(self.stored),
        }
    }

    /// Secondary compact readout directly under the primary value (when stalling,
    /// shows the net deficit; when overflowing, shows waste; in Stored mode, shows fill %).
    pub fn secondary_tag(&self) -> Option<(String, [f32; 4])> {
        if self.stalling {
            let stall = crate::loc::tr("hud.econ.stall", "STALL");
            return Some((format!("{stall} {}", fmt_signed_rate(self.net_s)), [1.0, 0.90, 0.86, 1.0]));
        }
        if self.overflowing {
            let ovf = crate::loc::tr("hud.econ.overflow", "FULL");
            return Some((format!("{ovf} +{}", fmt_mag_rate(self.waste_s)), [1.0, 0.72, 0.18, 1.0]));
        }
        if self.mode == EconDisplayMode::Stored {
            let pct = (self.fill_frac * 100.0).round() as u32;
            return Some((format!("{pct}% {}", fmt_signed_rate(self.net_s)), [0.76, 0.86, 0.96, 0.95]));
        }
        None
    }

    /// Formatted gross income string (`+12.0`, `+240`).
    pub fn income_text(&self) -> String {
        format!("+{}", fmt_mag_rate(self.income_s))
    }

    /// Formatted expense string (`-0.0`, `-8.5`, `-180`).
    pub fn expense_text(&self) -> String {
        format!("-{}", fmt_mag_rate(self.expense_s))
    }
}

/// Complete economy panel view for the human army on the current frame.
#[derive(Debug, Clone, PartialEq)]
pub struct EconPanelView {
    pub mass: EconResourceView,
    pub energy: EconResourceView,
}

impl EconPanelView {
    pub fn compute(session: &PlaySession) -> Option<Self> {
        let _p = crate::profiler::scope("hud.econ_view");
        let a = session.world.army(session.human_army)?;
        let (ae, adj, any_energy_maint_stalled) = {
            let mut cache = session.hud_cache.borrow_mut();
            let (ae, adj) = cache.army_econ_and_adj(&session.world, session.human_army);
            let stalled = cache.any_energy_maint_stalled(&session.world, session.human_army);
            (ae, adj, stalled)
        };
        let tick = session.world.tick();
        Some(Self {
            mass: EconResourceView::compute(
                a.mass,
                a.mass_cap,
                a.income_mass,
                ae.upkeep_mass_tick,
                ae.mass_in,
                ae.mass_out,
                adj.0,
                false,
                tick,
                session.top_bar.mass_mode,
            ),
            energy: EconResourceView::compute(
                a.energy,
                a.energy_cap,
                a.income_energy,
                ae.upkeep_energy_tick,
                ae.energy_in,
                ae.energy_out,
                adj.1,
                any_energy_maint_stalled,
                tick,
                session.top_bar.energy_mode,
            ),
        })
    }
}

pub fn fmt_mag_rate(v: f32) -> String {
    let a = v.abs();
    if a >= 10_000.0 {
        format!("{:.1}K", a / 1000.0)
    } else if a >= 100.0 {
        format!("{a:.0}")
    } else {
        format!("{a:.1}")
    }
}

pub fn fmt_signed_rate(v: f32) -> String {
    let a = v.abs();
    let mag = if a >= 10_000.0 {
        format!("{:.1}K", a / 1000.0)
    } else if a >= 100.0 {
        format!("{a:.0}")
    } else {
        format!("{a:.1}")
    };
    if v < -0.05 { format!("-{mag}") } else { format!("+{mag}") }
}

pub fn fmt_stored_compact(whole: i64) -> String {
    let a = whole.abs();
    if a >= 1_000_000 {
        format!("{:.1}M", whole as f64 / 1_000_000.0)
    } else if a >= 100_000 {
        format!("{}K", whole / 1_000)
    } else if a >= 10_000 {
        format!("{:.1}K", whole as f64 / 1_000.0)
    } else {
        whole.to_string()
    }
}

// ---------------------------------------------------------------------------
// Top-right pod (clock, game speed, unit count/cap, compact score)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ArmyScoreEntry {
    pub army: ArmyId,
    pub name: String,
    pub rgb: [f32; 3],
    pub score: i64,
    pub defeated: bool,
    pub is_human: bool,
    /// Phase 200: measured network round trip to this player (networked matches; other
    /// players only).
    pub ping_ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScorePodView {
    pub clock_text: String,
    pub speed_text: String,
    pub paused: bool,
    pub units_current: usize,
    pub unit_cap: u32,
    pub units_text: String,
    pub near_cap: bool,
    pub collapsed: bool,
    pub armies: Vec<ArmyScoreEntry>,
}

/// UI-side numeric match score per army (monotonic composite of kills, built,
/// damage and gathered economy; zero sim impact).
pub fn compute_army_score(session: &PlaySession, army_id: ArmyId) -> i64 {
    let Some(a) = session.world.army(army_id) else {
        return 0;
    };
    let totals = session.stats.totals.get(army_id as usize);
    let mass_col = totals.map_or(a.mass_from_income, |t| t.mass_collected) / SCALE;
    let energy_col = totals.map_or(0, |t| t.energy_collected) / SCALE;
    let raw = i64::from(a.kills) * 50
        + i64::from(a.units_built) * 10
        + (a.damage_dealt / (SCALE * 20))
        + (mass_col / 20)
        + (energy_col / 200);
    if raw >= 100 { (raw / 10) * 10 } else { raw.max(0) }
}

impl ScorePodView {
    pub fn compute(session: &PlaySession) -> Self {
        let secs = session.world.tick() / TICK_HZ;
        let clock_text = format!("{:02}:{:02}", secs / 60, secs % 60);
        let speed_text =
            if session.paused { crate::loc::tr("hud.pod.paused", "PAUSED") } else { format!("{}x", session.speed) };
        let units_current = session.hud_cache.borrow_mut().own_total_units(&session.world, session.human_army);
        let unit_cap = session.world.options().unit_cap;
        let units_text = if unit_cap > 0 { format!("{units_current}/{unit_cap}") } else { format!("{units_current}") };
        let near_cap = unit_cap > 0 && units_current as u32 * 10 >= unit_cap * 9;
        // In spectate mode the detailed observer table already occupies top-right.
        let collapsed = session.spectate || session.top_bar.score_collapsed;
        let pings = session.net.as_ref().map(|n| n.player_pings()).unwrap_or_default();
        let mut armies: Vec<ArmyScoreEntry> = session
            .world
            .armies()
            .iter()
            .map(|a| ArmyScoreEntry {
                army: a.id,
                name: a.name.clone(),
                rgb: army_rgb(&session.world, a.id),
                score: compute_army_score(session, a.id),
                defeated: a.defeated,
                is_human: !session.spectate && a.id == session.human_army,
                ping_ms: pings.get(&a.id).copied(),
            })
            .collect();
        // Put the player's army first, then rivals sorted by descending score.
        armies.sort_by(|a, b| {
            b.is_human.cmp(&a.is_human).then_with(|| b.score.cmp(&a.score)).then_with(|| a.army.cmp(&b.army))
        });
        Self {
            clock_text,
            speed_text,
            paused: session.paused,
            units_current,
            unit_cap,
            units_text,
            near_cap,
            collapsed,
            armies,
        }
    }
}

// ---------------------------------------------------------------------------
// Idle factories (counterpart to `controls::idle_engineers`)
// ---------------------------------------------------------------------------

/// Whether `u` is one of `army`'s factories with nothing building, queued, or ordered (the
/// idle-factory rule: [`PlaySession::idle_factories`] and the HUD's per-army counts).
pub(crate) fn is_idle_factory(u: &crate::skirmish::Unit, army: ArmyId) -> bool {
    u.alive
        && u.army == army
        && u.role.is_factory()
        && u.carried_by.is_none()
        && u.build.is_none()
        && u.production.is_empty()
        && u.orders.is_empty()
}

impl PlaySession {
    /// Own alive factories with nothing currently building, queued, or ordered.
    pub fn idle_factories(&self) -> Vec<UnitId> {
        self.world.units().filter(|u| is_idle_factory(u, self.human_army)).map(|u| u.id).collect()
    }

    /// Selects every own idle factory (`additive` keeps current selection).
    pub fn select_idle_factories(&mut self, additive: bool) {
        let hits = self.idle_factories();
        if !additive {
            self.selected.clear();
        }
        for id in hits {
            if !self.selected.contains(&id) {
                self.selected.push(id);
            }
        }
        self.build_mode = None;
        self.attack_move_mode = false;
        let lbl = crate::loc::tr("hud.idle.factories", "Idle Factories");
        self.status_banner = format!("{lbl}: {}", self.selected.len());
    }

    /// Cycles selection to the next idle factory and requests a camera jump.
    pub fn cycle_idle_factory(&mut self) -> Option<UnitId> {
        let idle = self.idle_factories();
        if idle.is_empty() {
            return None;
        }
        let i = self.top_bar.idle_factory_cycle % idle.len();
        self.top_bar.idle_factory_cycle = self.top_bar.idle_factory_cycle.wrapping_add(1);
        let id = idle[i];
        self.selected.clear();
        self.selected.push(id);
        self.build_mode = None;
        self.attack_move_mode = false;
        if let Some(u) = self.world.unit(id) {
            self.top_bar.pending_camera_jump = Some((u.pos.x, u.pos.y));
        }
        Some(id)
    }

    /// Jumps `camera` immediately to the most recent spatial alert (headless + windowed helper).
    /// Returns `true` if a target existed and the camera was centred on it.
    #[allow(dead_code)]
    pub fn apply_jump_to_last_alert(&mut self, camera: &mut OrbitCamera, scmap: &ScMap) -> bool {
        let Some((wx_m, wz_m)) = self.alerts.last_jump_target() else {
            return false;
        };
        let wx = (wx_m as f32 / SCALE as f32).clamp(0.0, scmap.map_width);
        let wz = (wz_m as f32 / SCALE as f32).clamp(0.0, scmap.map_height);
        let wy = sample_terrain_y(scmap, wx, wz);
        camera.target = [wx, wy, wz];
        true
    }
}

// ---------------------------------------------------------------------------
// Unified Notification / Alert Feed
// ---------------------------------------------------------------------------

/// How long an alert remains visible in the feed (15 s of sim time).
pub const ALERT_TTL_TICKS: u64 = 15 * TICK_HZ;
/// How long an alert's minimap flash pulses (8 s of sim time).
pub const ALERT_FLASH_TICKS: u64 = 8 * TICK_HZ;
/// Maximum simultaneous alert cards drawn on screen.
#[allow(dead_code)] // Phase 267: the notification queue owns the visible cap now.
pub const MAX_VISIBLE_ALERTS: usize = 5;
/// Spatial radius within which repeated combat alerts merge into one entry (80 m).
pub const ALERT_MERGE_RADIUS: i64 = 80 * SCALE;
/// Cooldown between idle-engineer / idle-factory alerts (30 s of sim time).
const IDLE_ALERT_COOLDOWN_TICKS: u64 = 30 * TICK_HZ;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlertKind {
    BaseUnderAttack,
    AcuDamaged,
    UnitLost,
    ExperimentalSpotted,
    MassStall,
    EnergyStall,
    IdleEngineers,
    IdleFactories,
    ObjectiveUpdated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Phase 267: severity now maps to notification priority; kept for tests.
pub enum AlertSeverity {
    Critical,
    Warning,
    Info,
}

#[allow(dead_code)] // Phase 267: labels/severity are kept for tests and the feed's callers.
impl AlertKind {
    pub fn severity(self) -> AlertSeverity {
        match self {
            Self::BaseUnderAttack | Self::AcuDamaged | Self::ExperimentalSpotted => AlertSeverity::Critical,
            Self::UnitLost | Self::MassStall | Self::EnergyStall => AlertSeverity::Warning,
            Self::IdleEngineers | Self::IdleFactories | Self::ObjectiveUpdated => AlertSeverity::Info,
        }
    }

    /// Accent / minimap-flash RGB colour for this alert kind.
    pub fn rgb(self) -> [f32; 3] {
        match self {
            Self::BaseUnderAttack | Self::AcuDamaged => [1.0, 0.24, 0.20],
            Self::ExperimentalSpotted => [0.96, 0.25, 0.92],
            Self::UnitLost => [1.0, 0.56, 0.18],
            Self::MassStall | Self::EnergyStall => [1.0, 0.72, 0.18],
            Self::IdleEngineers | Self::IdleFactories => [0.35, 0.85, 1.0],
            Self::ObjectiveUpdated => [1.0, 0.86, 0.28],
        }
    }

    /// Atlas icon key registered by [`crate::command_card::hud_top_icons`].
    pub fn icon_id(self) -> &'static str {
        match self {
            Self::BaseUnderAttack => "hud:alert_attack",
            Self::AcuDamaged => "hud:alert_acu",
            Self::UnitLost => "hud:alert_loss",
            Self::ExperimentalSpotted => "hud:alert_exp",
            Self::MassStall | Self::EnergyStall => "hud:alert_stall",
            Self::IdleEngineers => "hud:idle_eng",
            Self::IdleFactories => "hud:idle_fac",
            Self::ObjectiveUpdated => "hud:alert_obj",
        }
    }

    /// Whether alerts of this kind merge globally regardless of distance.
    fn merge_global(self) -> bool {
        matches!(
            self,
            Self::AcuDamaged
                | Self::MassStall
                | Self::EnergyStall
                | Self::IdleEngineers
                | Self::IdleFactories
                | Self::ObjectiveUpdated
        )
    }

    /// Localized base headline (in all 11 languages).
    pub fn label(self) -> String {
        match self {
            Self::BaseUnderAttack => crate::loc::tr("hud.alert.base_attack", "Base under attack"),
            Self::AcuDamaged => crate::loc::tr("hud.alert.acu_damaged", "Commander under attack"),
            Self::UnitLost => crate::loc::tr("hud.alert.unit_lost", "Unit lost"),
            Self::ExperimentalSpotted => crate::loc::tr("hud.alert.exp_spotted", "Experimental spotted"),
            Self::MassStall => crate::loc::tr("hud.alert.mass_stall", "Mass stall"),
            Self::EnergyStall => crate::loc::tr("hud.alert.energy_stall", "Energy stall"),
            Self::IdleEngineers => crate::loc::tr("hud.alert.idle_eng", "Idle engineers"),
            Self::IdleFactories => crate::loc::tr("hud.alert.idle_fac", "Idle factories"),
            Self::ObjectiveUpdated => crate::loc::tr("hud.alert.objective", "Objective updated"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlertEntry {
    pub id: u64,
    pub kind: AlertKind,
    pub first_tick: u64,
    pub last_tick: u64,
    /// Number of merged events represented by this single card (`>= 1`).
    pub count: u32,
    /// World coordinates in milli `(x, z)` for minimap flash & jump-to.
    pub world_pos: Option<(i64, i64)>,
    /// Optional short suffix (e.g. `"42%"`, unit name, objective title).
    pub detail: String,
    pub minimap_flash_until: u64,
}

#[allow(dead_code)] // Phase 267: kept for tests and the feed's callers.
impl AlertEntry {
    /// Localized display text for the alert card.
    pub fn display_text(&self) -> String {
        let base = self.kind.label();
        let with_detail = if self.detail.is_empty() { base } else { format!("{base}: {}", self.detail) };
        if self.count > 1 && !matches!(self.kind, AlertKind::MassStall | AlertKind::EnergyStall) {
            format!("{with_detail} (x{})", self.count)
        } else {
            with_detail
        }
    }
}

#[derive(Debug, Clone)]
struct TrackedUnit {
    army: ArmyId,
    role: Role,
    hp: i64,
    pos: (i64, i64),
    type_id: String,
    stamp: u64,
}

/// Client-side notification feed observer, deduplicator, and jump-to tracker.
#[derive(Debug, Clone, Default)]
pub struct AlertFeed {
    primed: bool,
    stamp: u64,
    next_id: u64,
    last_observed_tick: Option<u64>,
    units: HashMap<UnitId, TrackedUnit>,
    seen_experimentals: HashSet<UnitId>,
    seen_objectives: HashMap<String, ObjectiveState>,
    was_mass_stalling: bool,
    was_energy_stalling: bool,
    prev_idle_eng: usize,
    prev_idle_fac: usize,
    last_idle_eng_tick: Option<u64>,
    last_idle_fac_tick: Option<u64>,
    /// Active alerts, newest first.
    pub entries: Vec<AlertEntry>,
    /// Most recent spatial alert location (kept even after the card fades so
    /// jump-to-last-alert still works right after an alert expires).
    last_jump_pos: Option<(i64, i64)>,
}

#[allow(dead_code)] // Phase 267: kept for tests and the feed's callers.
impl AlertFeed {
    /// Seeds baseline unit / objective state from `world` without emitting startup alerts.
    pub fn prime(&mut self, world: &Skirmish, human_army: ArmyId) {
        self.units.clear();
        self.seen_experimentals.clear();
        self.stamp = self.stamp.wrapping_add(1);
        let stamp = self.stamp;
        for u in world.units().filter(|u| u.alive) {
            self.units.insert(
                u.id,
                TrackedUnit {
                    army: u.army,
                    role: u.role,
                    hp: u.hp,
                    pos: (u.pos.x, u.pos.y),
                    type_id: u.type_id.clone(),
                    stamp,
                },
            );
            if (u.role == Role::Experimental || u.tier >= 4)
                && !world.are_allies(human_army, u.army)
                && world.intel_visibility(human_army, u) != IntelVisibility::Hidden
            {
                self.seen_experimentals.insert(u.id);
            }
        }
        self.seen_objectives.clear();
        if let Some(rt) = world.mission() {
            for (o, st) in rt.visible_objectives() {
                self.seen_objectives.insert(o.id.clone(), st);
            }
        }
        self.prev_idle_eng = count_idle_engineers(world, human_army).0;
        self.prev_idle_fac = count_idle_factories(world, human_army).0;
        self.last_observed_tick = Some(world.tick());
        self.primed = true;
    }

    /// Observes the world after one simulation step and records/merges any new alerts.
    pub fn observe(&mut self, world: &Skirmish, human_army: ArmyId, spectate: bool) {
        let _p = crate::profiler::scope("hud.alerts_observe");
        let tick = world.tick();
        if !self.primed {
            self.prime(world, human_army);
            return;
        }
        if self.last_observed_tick == Some(tick) {
            return;
        }
        self.last_observed_tick = Some(tick);
        if spectate {
            return;
        }
        self.stamp = self.stamp.wrapping_add(1);
        let stamp = self.stamp;

        type PendingAlert = (AlertKind, Option<(i64, i64)>, String);
        let mut pending: Vec<PendingAlert> = Vec::new();
        for u in world.units().filter(|u| u.alive) {
            if let Some(prev) = self.units.get_mut(&u.id) {
                if u.army == human_army && u.hp < prev.hp {
                    if u.role == Role::Commander {
                        pending.push((AlertKind::AcuDamaged, Some((u.pos.x, u.pos.y)), String::new()));
                    } else if u.role.is_structure() && u.role != Role::Wall {
                        pending.push((AlertKind::BaseUnderAttack, Some((u.pos.x, u.pos.y)), String::new()));
                    }
                }
                prev.hp = u.hp;
                prev.pos = (u.pos.x, u.pos.y);
                prev.stamp = stamp;
            } else {
                self.units.insert(
                    u.id,
                    TrackedUnit {
                        army: u.army,
                        role: u.role,
                        hp: u.hp,
                        pos: (u.pos.x, u.pos.y),
                        type_id: u.type_id.clone(),
                        stamp,
                    },
                );
            }

            // Enemy experimental newly spotted (vision / radar / shared allied intel).
            if (u.role == Role::Experimental || u.tier >= 4)
                && !world.are_allies(human_army, u.army)
                && !self.seen_experimentals.contains(&u.id)
                && world.intel_visibility(human_army, u) != IntelVisibility::Hidden
            {
                self.seen_experimentals.insert(u.id);
                let fb = world.catalog().get(&u.type_id).map(|t| t.name.trim()).unwrap_or(&u.type_id);
                let name = crate::loc::unit_display_name(&u.type_id, fb);
                pending.push((AlertKind::ExperimentalSpotted, Some((u.pos.x, u.pos.y)), name));
            }
        }

        // Destroyed own units (structures under attack vs mobile units lost).
        let mut deaths: Vec<TrackedUnit> = Vec::new();
        self.units.retain(|_, t| {
            let keep = t.stamp == stamp;
            if !keep {
                deaths.push(t.clone());
            }
            keep
        });
        for d in deaths {
            if d.army != human_army || d.role == Role::Wall {
                continue;
            }
            if d.role.is_structure() {
                pending.push((AlertKind::BaseUnderAttack, Some(d.pos), String::new()));
            } else {
                let fb = world.catalog().get(&d.type_id).map(|t| t.name.trim()).unwrap_or(&d.type_id);
                let name = crate::loc::unit_display_name(&d.type_id, fb);
                pending.push((AlertKind::UnitLost, Some(d.pos), name));
            }
        }

        // Economy stalls (mass / energy).
        if let Some(a) = world.army(human_army) {
            let ae = crate::ui_parity::army_econ(world, human_army);
            let any_e_maint =
                world.units().any(|u| u.alive && u.army == human_army && (u.maint_stalled || u.enh.stalled));
            let m = EconResourceView::compute(
                a.mass,
                a.mass_cap,
                a.income_mass,
                ae.upkeep_mass_tick,
                ae.mass_in,
                ae.mass_out,
                0.0,
                false,
                tick,
                EconDisplayMode::Rate,
            );
            let e = EconResourceView::compute(
                a.energy,
                a.energy_cap,
                a.income_energy,
                ae.upkeep_energy_tick,
                ae.energy_in,
                ae.energy_out,
                0.0,
                any_e_maint,
                tick,
                EconDisplayMode::Rate,
            );
            if m.stalling && (!self.was_mass_stalling || self.has_active_kind(AlertKind::MassStall, tick)) {
                pending.push((AlertKind::MassStall, None, format!("{}%", m.efficiency_pct)));
            }
            if e.stalling && (!self.was_energy_stalling || self.has_active_kind(AlertKind::EnergyStall, tick)) {
                pending.push((AlertKind::EnergyStall, None, format!("{}%", e.efficiency_pct)));
            }
            self.was_mass_stalling = m.stalling;
            self.was_energy_stalling = e.stalling;
        }

        // Idle engineers / idle factories (fires when idle count rises from 0 -> >0 after warmup).
        let (n_eng, pos_eng) = count_idle_engineers(world, human_army);
        if tick >= 20
            && n_eng > 0
            && self.prev_idle_eng == 0
            && self.last_idle_eng_tick.is_none_or(|t| tick.saturating_sub(t) >= IDLE_ALERT_COOLDOWN_TICKS)
        {
            self.last_idle_eng_tick = Some(tick);
            pending.push((AlertKind::IdleEngineers, pos_eng, format!("{n_eng}")));
        }
        self.prev_idle_eng = n_eng;

        let (n_fac, pos_fac) = count_idle_factories(world, human_army);
        if tick >= 20
            && n_fac > 0
            && self.prev_idle_fac == 0
            && self.last_idle_fac_tick.is_none_or(|t| tick.saturating_sub(t) >= IDLE_ALERT_COOLDOWN_TICKS)
        {
            self.last_idle_fac_tick = Some(tick);
            pending.push((AlertKind::IdleFactories, pos_fac, format!("{n_fac}")));
        }
        self.prev_idle_fac = n_fac;

        // Mission objectives updated.
        if let Some(rt) = world.mission() {
            for (o, st) in rt.visible_objectives() {
                let prev = self.seen_objectives.insert(o.id.clone(), st);
                if prev != Some(st) {
                    let pos = o.marker.as_ref().and_then(|m| m.center());
                    let detail: String = o.text.chars().take(32).collect();
                    pending.push((AlertKind::ObjectiveUpdated, pos, detail));
                }
            }
        }

        for (kind, pos, detail) in pending {
            self.push(kind, tick, pos, detail);
        }
        self.prune_expired(tick);
    }

    fn has_active_kind(&self, kind: AlertKind, tick: u64) -> bool {
        self.entries.iter().any(|e| e.kind == kind && tick.saturating_sub(e.last_tick) <= ALERT_TTL_TICKS)
    }

    /// Inserts or merges one alert into the feed.
    pub fn push(&mut self, kind: AlertKind, tick: u64, world_pos: Option<(i64, i64)>, detail: String) {
        if let Some(pos) = world_pos {
            self.last_jump_pos = Some(pos);
        }
        // Check for an active entry to merge into.
        if let Some(idx) = self.entries.iter().position(|e| {
            if e.kind != kind || tick.saturating_sub(e.last_tick) > ALERT_TTL_TICKS {
                return false;
            }
            if kind.merge_global() {
                return true;
            }
            match (e.world_pos, world_pos) {
                (Some(a), Some(b)) => {
                    let dx = (a.0 - b.0).abs();
                    let dz = (a.1 - b.1).abs();
                    dx <= ALERT_MERGE_RADIUS && dz <= ALERT_MERGE_RADIUS
                }
                (None, None) => true,
                _ => false,
            }
        }) {
            let mut e = self.entries.remove(idx);
            e.last_tick = tick;
            e.count = e.count.saturating_add(1);
            e.minimap_flash_until = tick.saturating_add(ALERT_FLASH_TICKS);
            if world_pos.is_some() {
                e.world_pos = world_pos;
            }
            if !detail.is_empty() {
                e.detail = detail;
            }
            self.entries.insert(0, e);
            return;
        }

        self.next_id = self.next_id.wrapping_add(1);
        self.entries.insert(
            0,
            AlertEntry {
                id: self.next_id,
                kind,
                first_tick: tick,
                last_tick: tick,
                count: 1,
                world_pos,
                detail,
                minimap_flash_until: tick.saturating_add(ALERT_FLASH_TICKS),
            },
        );
        if self.entries.len() > 16 {
            self.entries.truncate(16);
        }
    }

    fn prune_expired(&mut self, tick: u64) {
        self.entries.retain(|e| tick.saturating_sub(e.last_tick) <= ALERT_TTL_TICKS);
    }

    /// Up to [`MAX_VISIBLE_ALERTS`] active alerts, newest first.
    pub fn visible(&self, current_tick: u64) -> Vec<&AlertEntry> {
        self.entries
            .iter()
            .filter(|e| current_tick.saturating_sub(e.last_tick) <= ALERT_TTL_TICKS)
            .take(MAX_VISIBLE_ALERTS)
            .collect()
    }

    /// Active minimap flashes `(kind, world_pos, age_0_to_1)`.
    pub fn active_minimap_flashes(&self, current_tick: u64) -> Vec<(AlertKind, (i64, i64), f32)> {
        self.entries
            .iter()
            .filter_map(|e| {
                let pos = e.world_pos?;
                if current_tick > e.minimap_flash_until {
                    return None;
                }
                let elapsed = current_tick.saturating_sub(e.last_tick) as f32;
                let age = (elapsed / ALERT_FLASH_TICKS.max(1) as f32).clamp(0.0, 1.0);
                Some((e.kind, pos, age))
            })
            .collect()
    }

    /// World position `(x_milli, z_milli)` of the most recent spatial alert.
    pub fn last_jump_target(&self) -> Option<(i64, i64)> {
        self.entries.iter().find_map(|e| e.world_pos).or(self.last_jump_pos)
    }

    /// World position of visible alert row `idx` (for click-to-jump on the feed).
    pub fn entry_at(&self, visible_idx: usize, current_tick: u64) -> Option<&AlertEntry> {
        self.visible(current_tick).get(visible_idx).copied()
    }
}

fn count_idle_engineers(world: &Skirmish, army: ArmyId) -> (usize, Option<(i64, i64)>) {
    let mut n = 0usize;
    let mut first = None;
    for u in world.units() {
        if u.alive
            && u.army == army
            && u.role == Role::Engineer
            && u.drone_of.is_none()
            && u.orders.is_empty()
            && u.build.is_none()
        {
            n += 1;
            first.get_or_insert((u.pos.x, u.pos.y));
        }
    }
    (n, first)
}

fn count_idle_factories(world: &Skirmish, army: ArmyId) -> (usize, Option<(i64, i64)>) {
    let mut n = 0usize;
    let mut first = None;
    for u in world.units() {
        if u.alive
            && u.army == army
            && u.role.is_factory()
            && u.carried_by.is_none()
            && u.build.is_none()
            && u.production.is_empty()
            && u.orders.is_empty()
        {
            n += 1;
            first.get_or_insert((u.pos.x, u.pos.y));
        }
    }
    (n, first)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hud::{HudAction, HudLayout, build_hud_geometry_ex, fa_layout_coverage};
    use crate::keymap::{Action, KeyMap};
    use crate::settings::UiTheme;
    use crate::skirmish::{Command, MapContext, tests::test_world};
    use winit::keyboard::KeyCode;

    fn test_map() -> MapContext {
        MapContext {
            map_id: "TEST".into(),
            map_name: "Test".into(),
            scmap: ScMap {
                version_major: 2,
                version_minor: 60,
                map_width: 256.0,
                map_height: 256.0,
                preview_dds: vec![],
                heightmap_width: 8,
                heightmap_height: 8,
                height_scale: 0.01,
                heightmap: vec![1000; 81],
                terrain_shader: String::new(),
                background_path: String::new(),
                sky_cubemap_path: String::new(),
                cubemaps: vec![],
                lighting: crate::scmap::ScMapLighting::default(),
                water: crate::scmap::WaterInfo {
                    has_water: true,
                    elevation: 10.0,
                    elevation_deep: 8.0,
                    elevation_abyss: 2.0,
                },
                unknown1: 0,
                unknown2: 0,
                unknown3: 0,
                unknown4: 0,
                post_heightmap_byte: 0,
                shader_raw: Vec::new(),
                background_raw: Vec::new(),
                sky_raw: Vec::new(),
                cubemaps_raw: Vec::new(),
                tail_bytes: Vec::new(),
                terrain_textures: None,
            },
            grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            naval_grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            amphib_grid: crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            size: (256 * SCALE, 256 * SCALE),
            starts: vec![],
            mass_points: vec![],
            hydro_points: vec![],
            has_water: false,
            props: Vec::new(),
            markers: Default::default(),
            areas: Default::default(),
            script_info: None,
        }
    }

    #[test]
    fn phase172_scripted_stall_shows_efficiency_within_one_frame() {
        let map = test_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 16.0 / 9.0);
        let mut sess = PlaySession::new(test_world(172), 0, false, 1);
        sess.ais.clear();

        // Step once at full storage with no drain -> overflow warning (full + positive income).
        sess.step_sim();
        let full = EconPanelView::compute(&sess).expect("army 0 econ");
        assert!(!full.mass.stalling, "full storage is not stalling");
        assert_eq!(full.mass.efficiency_pct, 100);
        assert!(full.mass.overflowing, "full mass with +income should flag overflow: {full:?}");
        assert_eq!(full.mass.warn, EconWarnState::Overflow);
        assert!(full.mass.waste_s > 0.0);

        // Toggle rate vs stored by clicking the Mass row in the HUD layout.
        let layout = HudLayout::compute(&sess, 1280, 720);
        let mr = layout.econ_rows[0];
        assert_eq!(
            layout.hit_test_button((mr[0] + 20.0) * layout.scale, (mr[1] + 10.0) * layout.scale),
            Some(HudAction::ToggleEconMass)
        );
        sess.trigger_hud_action(HudAction::ToggleEconMass, false);
        let stored_v = EconPanelView::compute(&sess).unwrap();
        assert_eq!(stored_v.mass.mode, EconDisplayMode::Stored);
        assert_eq!(stored_v.mass.primary_text(), fmt_stored_compact(stored_v.mass.stored));
        sess.trigger_hud_action(HudAction::ToggleEconMass, false);
        assert_eq!(EconPanelView::compute(&sess).unwrap().mass.mode, EconDisplayMode::Rate);

        // Script a mass stall: give the ACU a build order (high mass drain) and empty mass storage.
        let (acu_id, build_pos) = {
            let acu = sess.world.commander_of(0).unwrap();
            (acu.id, (acu.pos.x + 8 * SCALE, acu.pos.y))
        };
        let fac_type = sess.world.faction(0).unwrap().factory.clone();
        sess.world.issue(
            0,
            Command::Build { builder: acu_id, unit_type: fac_type, x: build_pos.0, y: build_pos.1, queue: false },
        );
        // Step until the ACU actually starts constructing the factory (has an active build job).
        for _ in 0..40 {
            sess.step_sim();
            if sess.world.unit(acu_id).is_some_and(|u| u.build.is_some()) {
                break;
            }
        }
        assert!(sess.world.unit(acu_id).unwrap().build.is_some(), "ACU should be building");

        // Drain stockpiles so the very next step enters a real mass stall.
        sess.world.bench_set_resources(0, 0, 100_000 * SCALE);
        // Step ONE tick (one frame into the stall).
        sess.step_sim();

        let stalled = EconPanelView::compute(&sess).expect("stalled econ");
        assert!(stalled.mass.stalling, "must report stalling within 1 frame: {stalled:?}");
        assert!(
            stalled.mass.efficiency_pct < 100,
            "efficiency % must drop below 100 during stall, got {}% ({stalled:?})",
            stalled.mass.efficiency_pct
        );
        assert_eq!(stalled.mass.warn, EconWarnState::Stall);
        assert!(
            stalled.mass.primary_text().ends_with('%'),
            "primary shows efficiency %: {}",
            stalled.mass.primary_text()
        );
        assert!(stalled.mass.secondary_tag().is_some(), "stall warning tag shown");

        // HUD renders cleanly with stall geometry and emits a MassStall alert.
        let geo = build_hud_geometry_ex(&sess, &map, &cam, 1280, 720, UiTheme::Modern);
        assert!(!geo.fg_v.is_empty());
        assert!(
            sess.alerts.visible(sess.world.tick()).iter().any(|e| e.kind == AlertKind::MassStall),
            "stall alert recorded: {:?}",
            sess.alerts.entries
        );
    }

    #[test]
    fn phase172_scripted_attack_on_far_base_merges_alert_and_jump_to_centres_camera() {
        let map = test_map();
        let mut sess = PlaySession::new(test_world(173), 0, false, 1);
        sess.ais.clear();

        // Place a far base of two structures at (210, 210) — far from camera at (40, 40).
        let base_xz = (210 * SCALE, 210 * SCALE);
        let s1 = sess.world.spawn_unit(0, "RP", base_xz).expect("spawn pgen 1");
        let s2 = sess.world.spawn_unit(0, "RP", (216 * SCALE, 210 * SCALE)).expect("spawn pgen 2");
        // Spawn enemy tanks right beside the far base and order them to attack both structures.
        let e1 = sess.world.spawn_unit(1, "RT", (204 * SCALE, 210 * SCALE)).expect("spawn enemy 1");
        let e2 = sess.world.spawn_unit(1, "RT", (222 * SCALE, 210 * SCALE)).expect("spawn enemy 2");
        sess.alerts.prime(&sess.world, 0);

        sess.world.issue(1, Command::Attack { units: vec![e1], target: s1, queue: false });
        sess.world.issue(1, Command::Attack { units: vec![e2], target: s2, queue: false });

        // Camera starts far away at the player's main base (40, 40).
        let mut cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 16.0 / 9.0);
        cam.target = [40.0, 10.0, 40.0];

        // Step through multiple shots hitting both far-base structures.
        for _ in 0..45 {
            sess.step_sim();
        }

        let vis = sess.alerts.visible(sess.world.tick());
        let attack_alerts: Vec<&AlertEntry> =
            vis.iter().copied().filter(|e| e.kind == AlertKind::BaseUnderAttack).collect();
        assert_eq!(
            attack_alerts.len(),
            1,
            "repeated attacks on the far base must merge into exactly one alert, got: {attack_alerts:?}"
        );
        assert!(
            attack_alerts[0].count >= 2,
            "merged alert should aggregate multiple hits, got count={}",
            attack_alerts[0].count
        );

        // Minimap flash is active at the far base.
        let flashes = sess.alerts.active_minimap_flashes(sess.world.tick());
        assert!(
            flashes.iter().any(|(k, (fx, fz), _)| {
                *k == AlertKind::BaseUnderAttack
                    && (*fx - base_xz.0).abs() < 15 * SCALE
                    && (*fz - base_xz.1).abs() < 15 * SCALE
            }),
            "expected minimap flash at far base, got {flashes:?}"
        );

        // Keymap check: Space still pauses, Alt+Space maps to JumpLastAlert with zero conflicts.
        let km = KeyMap::default();
        assert!(km.conflicts().is_empty(), "default keymap must have no conflicts: {:?}", km.conflicts());
        assert_eq!(km.lookup(KeyCode::Space, false, false, false, false), Some(Action::Pause));
        assert_eq!(km.lookup(KeyCode::Space, false, false, true, false), Some(Action::JumpLastAlert));

        // Jump-to-last-alert centres the camera directly on the far base.
        assert!(sess.apply_jump_to_last_alert(&mut cam, &map.scmap));
        let dist = (cam.target[0] - 210.0).hypot(cam.target[2] - 210.0);
        assert!(
            dist < 12.0,
            "camera should centre on far base (210, 210), landed at {:?} (dist={dist:.1})",
            cam.target
        );

        // Clicking the alert card in the HUD also queues the jump to the far base.
        let layout = HudLayout::compute(&sess, 1280, 720);
        assert!(!layout.alerts.is_empty(), "alert card should be laid out");
        let ar = layout.alerts[0].0;
        assert_eq!(
            layout.hit_test_button((ar[0] + 10.0) * layout.scale, (ar[1] + 10.0) * layout.scale),
            Some(HudAction::AlertItem(0))
        );
        sess.top_bar.pending_camera_jump = None;
        sess.trigger_hud_action(HudAction::AlertItem(0), false);
        assert!(sess.top_bar.pending_camera_jump.is_some());
    }

    #[test]
    fn phase172_idle_engineer_and_factory_counters_select_on_click() {
        let mut sess = PlaySession::new(test_world(174), 0, false, 1);
        sess.ais.clear();

        let eng1 = sess.world.spawn_unit(0, "RENG", (60 * SCALE, 60 * SCALE)).expect("eng1");
        let eng2 = sess.world.spawn_unit(0, "RENG", (66 * SCALE, 60 * SCALE)).expect("eng2");
        let fac1 = sess.world.spawn_unit(0, "RF", (76 * SCALE, 60 * SCALE)).expect("fac1");
        let fac2 = sess.world.spawn_unit(0, "RF", (88 * SCALE, 60 * SCALE)).expect("fac2");
        let busy_fac = sess.world.spawn_unit(0, "RF", (100 * SCALE, 60 * SCALE)).expect("busy_fac");
        sess.world.issue(0, Command::Produce { factory: busy_fac, unit_type: "RT".into(), count: 2 });
        sess.step_sim();

        assert_eq!(sess.idle_engineers().len(), 2);
        assert_eq!(sess.idle_factories().len(), 2);
        assert!(!sess.idle_factories().contains(&busy_fac));

        let layout = HudLayout::compute(&sess, 1280, 720);
        let er = layout.idle_eng.expect("idle engineer counter");
        let fr = layout.idle_fac.expect("idle factory counter");

        // Click idle engineer counter -> selects both idle engineers.
        assert_eq!(
            layout.hit_test_button((er[0] + 10.0) * layout.scale, (er[1] + 10.0) * layout.scale),
            Some(HudAction::IdleEngineersClick)
        );
        sess.trigger_hud_action(HudAction::IdleEngineersClick, false);
        assert_eq!(sess.selected.len(), 2);
        assert!(sess.selected.contains(&eng1) && sess.selected.contains(&eng2));

        // Click idle factory counter -> selects both idle factories (excludes busy factory).
        assert_eq!(
            layout.hit_test_button((fr[0] + 10.0) * layout.scale, (fr[1] + 10.0) * layout.scale),
            Some(HudAction::IdleFactoriesClick)
        );
        sess.trigger_hud_action(HudAction::IdleFactoriesClick, false);
        assert_eq!(sess.selected.len(), 2);
        assert!(sess.selected.contains(&fac1) && sess.selected.contains(&fac2));
        assert!(!sess.selected.contains(&busy_fac));

        // Right-click on idle factory counter cycles one factory and queues camera jump.
        sess.top_bar.pending_camera_jump = None;
        assert!(sess.trigger_hud_secondary(HudAction::IdleFactoriesClick, false));
        assert_eq!(sess.selected.len(), 1);
        assert!(sess.top_bar.pending_camera_jump.is_some());
    }

    #[test]
    fn phase172_top_right_pod_coverage_and_no_fa_data_fallback() {
        // Without FA data (FA_PATH=/nonexistent), metrics and all 12 top-bar / alert icons work.
        let m = FaTopBarMetrics::load(Some(Path::new("/nonexistent")));
        assert_eq!(m, FaTopBarMetrics::FA_DEFAULT);
        let icons = crate::command_card::hud_top_icons(Some(Path::new("/nonexistent")));
        assert_eq!(icons.len(), 12);
        for (id, img) in &icons {
            assert_eq!((img.width, img.height), (64, 64), "{id}");
            assert!(img.pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0), "{id}: blank fallback icon");
        }

        // Top-right pod shows clock, speed, unit cap, score (and toggles collapse on click).
        let mut sess = PlaySession::new(test_world(175), 0, false, 1);
        let pod = ScorePodView::compute(&sess);
        assert_eq!(pod.clock_text, "00:00");
        assert_eq!(pod.speed_text, "1x");
        assert!(pod.units_text.contains('/'), "units/cap: {}", pod.units_text);
        assert_eq!(pod.armies.len(), sess.world.armies().len());
        assert!(!pod.collapsed);

        let open_lay = HudLayout::compute(&sess, 1280, 720);
        let open_h = open_lay.top_panels[1][3];
        let hdr = open_lay.score_toggle.expect("score pod toggle");
        assert_eq!(
            open_lay.hit_test_button((hdr[0] + 10.0) * open_lay.scale, (hdr[1] + 10.0) * open_lay.scale),
            Some(HudAction::ToggleScorePod)
        );
        sess.trigger_hud_action(HudAction::ToggleScorePod, false);
        let col_lay = HudLayout::compute(&sess, 1280, 720);
        assert!(col_lay.top_panels[1][3] < open_h, "collapsed score pod must shrink");

        // Coverage stays within Phase 142 tolerance for both Classic and Modern themes.
        sess.top_bar.score_collapsed = false;
        for theme in [UiTheme::Classic, UiTheme::Modern] {
            let l720 = HudLayout::compute_with_theme(&sess, 1280, 720, theme);
            let cov = l720.coverage();
            let fa = fa_layout_coverage(1280, 720);
            assert!(cov <= fa + 0.06, "{theme:?} 720p coverage {cov:.4} vs FA {fa:.4}");
            assert!(cov < 0.28, "{theme:?} 720p coverage {cov:.4} should leave >=72% battlefield visible");
        }
    }

    #[test]
    fn phase172_health_and_shield_bars_respect_fa_cap_and_visibility() {
        let mut cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 16.0 / 9.0);
        cam.distance = 35.0;
        cam.pitch = 0.95;
        // Even a huge structure up close is capped at FA's 76 px bar width (unit-over DDS).
        let b = crate::readability::bar_layout(&cam, cam.target, 1080.0, 18.0);
        assert!(b.width_px <= crate::readability::FA_MAX_BAR_W_PX + 0.5, "width_px={}", b.width_px);
        assert!(b.shield_height < b.height, "shield bar thinner than health bar");

        // Scene visibility check: unselected undamaged unhovered unit has no bar;
        // hovered unit and shielded selected unit get health (+ shield) bars with zero specular (a == 0).
        let map = test_map();
        let mut sess = PlaySession::new(test_world(176), 0, false, 1);
        let acu = sess.world.commander_of(0).unwrap().id;
        let shield_u = sess.world.spawn_unit(0, "RSH", (44 * SCALE, 40 * SCALE)).expect("shield gen");
        cam.target = [44.0, 10.0, 40.0];
        cam.distance = 55.0;
        let meshes = crate::play::UnitMeshCache::load(None, sess.world.catalog());

        let count_bar_verts = |s: &PlaySession| -> usize {
            let (_, dyn_mesh) = crate::play::build_skirmish_render_frame(s, &map.scmap, &meshes, &cam);
            dyn_mesh
                .segs
                .iter()
                .skip(1)
                .take(dyn_mesh.segs.len().saturating_sub(2))
                .flat_map(|(v, _)| v.iter())
                // Bar height above the unit scales with the shared VIEWPORT_H global, which
                // other render tests change, so accept any height above the ground.
                .filter(|v| v.position[1] > 5.0 && v.position[1] < 40.0 && v.color[3] == 0.0)
                .count()
        };

        // Neither unit selected/hovered/damaged -> 0 bar verts.
        sess.selected.clear();
        sess.ui.hover_unit = None;
        assert_eq!(count_bar_verts(&sess), 0, "unselected undamaged unhovered units show no bars");

        // Hovering the ACU shows its health bar (12 verts = frame + track + fill).
        sess.ui.hover_unit = Some(acu);
        let hover_v = count_bar_verts(&sess);
        assert!(hover_v >= 12, "hovered unit must show framed health bar, got {hover_v} verts");

        // Selecting the shielded unit adds BOTH health bar and shield bar (>= 24 verts).
        sess.ui.hover_unit = None;
        sess.selected = vec![shield_u];
        let sh_v = count_bar_verts(&sess);
        assert!(sh_v >= 24, "selected shielded unit must draw health + shield bars, got {sh_v} verts");
    }
}
