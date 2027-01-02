//! Phase 23 FA command interface: blueprint-driven command card, factory queue panel,
//! upgrade / enhancement panels, order buttons with targeting cursor modes, camera
//! bookmarks and the HUD unit-icon atlas.
//!
//! Everything is derived from the [`Catalog`] (roles, tiers, domains, costs, upgrade
//! chains, enhancements) — no unit ids are hard-coded — and every action reaches the
//! simulation only through ordinary [`Command`]s (deterministic replays / lockstep).

use std::collections::HashMap;
use std::path::Path;
use std::sync::RwLock;

use crate::camera::OrbitCamera;
use crate::dds_decode::{RgbaImage, decode_dds_rgba8, resize_rgba_bilinear};
use crate::flowfield::NavDomain;
use crate::keymap::CARD_SLOTS;
use crate::play::PlaySession;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{Catalog, Command, EnhancementSpec, Role, UnitId, UnitOrder, UnitType};

// ---------------------------------------------------------------------------
// Card model (pure)
// ---------------------------------------------------------------------------

/// Category group of a card entry (FA construction / factory tabs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CardGroup {
    Factories,
    Economy,
    Defense,
    Intel,
    Shields,
    Missiles,
    Experimental,
    Engineers,
    Land,
    Air,
    Naval,
}

impl CardGroup {
    pub fn label(self) -> &'static str {
        match self {
            CardGroup::Factories => "FAC",
            CardGroup::Economy => "ECO",
            CardGroup::Defense => "DEF",
            CardGroup::Intel => "INT",
            CardGroup::Shields => "SHD",
            CardGroup::Missiles => "MSL",
            CardGroup::Experimental => "EXP",
            CardGroup::Engineers => "ENG",
            CardGroup::Land => "LAND",
            CardGroup::Air => "AIR",
            CardGroup::Naval => "NAVY",
        }
    }

    pub fn localized_label(self) -> String {
        let key = match self {
            CardGroup::Factories => "hud.group.fac",
            CardGroup::Economy => "hud.group.eco",
            CardGroup::Defense => "hud.group.def",
            CardGroup::Intel => "hud.group.int",
            CardGroup::Shields => "hud.group.shd",
            CardGroup::Missiles => "hud.group.msl",
            CardGroup::Experimental => "hud.group.exp",
            CardGroup::Engineers => "hud.group.eng",
            CardGroup::Land => "hud.group.land",
            CardGroup::Air => "hud.group.air",
            CardGroup::Naval => "hud.group.naval",
        };
        crate::loc::tr(key, self.label())
    }

    pub fn tooltip(self) -> (String, String) {
        let (key, fb_t, fb_d) = match self {
            CardGroup::Factories => ("factories", "Factories", "Filter production factories."),
            CardGroup::Economy => ("economy", "Economy", "Filter mass/energy economy structures."),
            CardGroup::Defense => ("defense", "Defense", "Filter defensive structures and walls."),
            CardGroup::Intel => ("intel", "Intelligence", "Filter radar, omni, and stealth structures."),
            CardGroup::Shields => ("shields", "Shields", "Filter shield generators."),
            CardGroup::Missiles => ("missiles", "Missiles", "Filter missile launchers and defenses."),
            CardGroup::Experimental => ("experimental", "Experimental", "Filter Tech 4 experimental units."),
            CardGroup::Engineers => ("engineers", "Engineers", "Filter engineer units."),
            CardGroup::Land => ("land", "Land Units", "Filter ground combat units."),
            CardGroup::Air => ("air", "Air Units", "Filter aircraft and transports."),
            CardGroup::Naval => ("naval", "Naval Units", "Filter naval vessels."),
        };
        (crate::loc::tr(&format!("group.{key}.title"), fb_t), crate::loc::tr(&format!("group.{key}.desc"), fb_d))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardSource {
    /// Engineers / commanders: structures to place.
    Construction,
    /// Factories: units to queue.
    Production,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardItem {
    pub unit_type: String,
    /// 1..=3, 4 = experimental.
    pub tier: u8,
    pub group: CardGroup,
}

/// Construction category of a structure (or experimental) blueprint.
pub fn structure_group(t: &UnitType) -> CardGroup {
    if t.tier >= 4 || t.role == Role::Experimental {
        return CardGroup::Experimental;
    }
    match t.role {
        Role::Factory | Role::AirFactory | Role::NavalFactory => CardGroup::Factories,
        Role::Extractor | Role::Generator | Role::Hydro | Role::MassStorage | Role::EnergyStorage => CardGroup::Economy,
        Role::Radar => CardGroup::Intel,
        Role::Shield => CardGroup::Shields,
        Role::MissileSilo | Role::MissileDefense => CardGroup::Missiles,
        _ if t.intercept_radius > 0 || t.missile_range > 0 => CardGroup::Missiles,
        _ if t.radar_radius > 0 || t.ext.intel.omni_radius > 0 || t.ext.intel.stealth_field_radius > 0 => {
            CardGroup::Intel
        }
        _ if t.shield_max_hp > 0 => CardGroup::Shields,
        _ => CardGroup::Defense,
    }
}

/// Factory tab of a mobile unit blueprint.
pub fn production_group(t: &UnitType) -> CardGroup {
    if t.role.is_builder() {
        return CardGroup::Engineers;
    }
    match t.domain {
        NavDomain::Air => CardGroup::Air,
        NavDomain::Naval => CardGroup::Naval,
        NavDomain::Land | NavDomain::Amphibious => CardGroup::Land,
    }
}

/// Whether a factory of `role`/`tier` can produce `t` (domain and tech level).
pub fn factory_accepts(role: Role, tier: u8, t: &UnitType) -> bool {
    if t.tier > tier.max(1) || t.tier >= 4 || t.role.is_structure() {
        return false;
    }
    match role {
        Role::Factory => matches!(t.domain, NavDomain::Land | NavDomain::Amphibious),
        Role::AirFactory => t.domain == NavDomain::Air,
        Role::NavalFactory => t.domain == NavDomain::Naval,
        _ => false,
    }
}

/// Whether a builder with engineering tier `max_tier` may build tier `tier`
/// (experimentals need T3 engineering).
pub fn builder_accepts(max_tier: u8, tier: u8) -> bool {
    tier <= max_tier.max(1) || (tier >= 4 && max_tier >= 3)
}

fn sort_items(cat: &Catalog, items: &mut [CardItem]) {
    items.sort_by(|a, b| {
        let ta = cat.get(&a.unit_type);
        let tb = cat.get(&b.unit_type);
        let key = |t: Option<&UnitType>, it: &CardItem| {
            (it.group, it.tier, t.map(|t| t.role.code()).unwrap_or(u8::MAX), t.map(|t| t.cost_mass).unwrap_or(i64::MAX))
        };
        key(ta, a).cmp(&key(tb, b)).then_with(|| a.unit_type.cmp(&b.unit_type))
    });
}

/// Whether `builder` (given `faction`) may place structure / experimental `t`
/// — matches [`crate::skirmish::Skirmish`] `Command::Build` validation.
pub fn unit_can_build(cat: &Catalog, faction: usize, builder: &crate::skirmish::Unit, t: &UnitType) -> bool {
    // Phase 203: `Catalog::unit_may_build` with the target type already in hand.
    if builder.role == Role::Commander && t.tier > builder_tier(builder) {
        return false;
    }
    cat.may_build_type(faction, &builder.type_id, builder_tier(builder), &t.id)
}

/// Whether `factory` (given `faction`) may queue mobile unit `t`
/// — matches [`crate::skirmish::Skirmish`] `Command::Produce` validation (including
/// Quantum Gates and mod-added units when `roster.options` is populated).
pub fn unit_can_produce(cat: &Catalog, faction: usize, factory: &crate::skirmish::Unit, t: &UnitType) -> bool {
    if cat.roster.options.contains_key(&factory.type_id) {
        cat.builder_can_produce(&factory.type_id, &t.id)
    } else {
        cat.faction_can_produce(faction, &t.id) && factory_accepts(factory.role, factory.tier, t)
    }
}

/// Structures faction `faction` can build with engineering tier `max_tier`.
#[allow(dead_code)]
pub fn construction_options(cat: &Catalog, faction: usize, max_tier: u8) -> Vec<CardItem> {
    let mut out: Vec<CardItem> = cat
        .types
        .values()
        .filter(|t| cat.faction_can_build(faction, &t.id) && builder_accepts(max_tier, t.tier))
        .map(|t| CardItem { unit_type: t.id.clone(), tier: t.tier.clamp(1, 4), group: structure_group(t) })
        .collect();
    sort_items(cat, &mut out);
    out
}

/// Structures the given live builders of `faction` can place (union across selected builders).
pub fn construction_options_for_units(
    cat: &Catalog,
    faction: usize,
    builders: &[&crate::skirmish::Unit],
) -> Vec<CardItem> {
    // Deduplicate builders by capability signature so selecting hundreds/thousands of identical
    // engineers checks each blueprint against 1 signature instead of N units.
    let mut unique: Vec<&crate::skirmish::Unit> = Vec::with_capacity(builders.len().min(8));
    for &b in builders {
        let bt = builder_tier(b);
        if !unique.iter().any(|u| u.type_id == b.type_id && u.role == b.role && builder_tier(u) == bt) {
            unique.push(b);
        }
    }
    // Phase 203: a roster builder's card is its own option list (what the sim accepts);
    // only hand-made builders outside the roster scan the whole catalog.
    let mut ids: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    for b in &unique {
        if cat.roster.options.contains_key(&b.type_id) {
            for o in cat.build_options(&b.type_id) {
                if cat.types.get(&o.id).is_some_and(|t| unit_can_build(cat, faction, b, t)) {
                    ids.insert(o.id.as_str());
                }
            }
        } else {
            ids.extend(cat.types.values().filter(|t| unit_can_build(cat, faction, b, t)).map(|t| t.id.as_str()));
        }
    }
    let mut out: Vec<CardItem> = ids
        .into_iter()
        .filter_map(|id| cat.types.get(id))
        .map(|t| CardItem { unit_type: t.id.clone(), tier: t.tier.clamp(1, 4), group: structure_group(t) })
        .collect();
    sort_items(cat, &mut out);
    out
}

/// Units the given factories (`(role, tier)`) of `faction` can produce (union).
#[allow(dead_code)]
pub fn production_options(cat: &Catalog, faction: usize, factories: &[(Role, u8)]) -> Vec<CardItem> {
    let mut out: Vec<CardItem> = cat
        .types
        .values()
        .filter(|t| {
            cat.faction_can_produce(faction, &t.id) && factories.iter().any(|&(r, tier)| factory_accepts(r, tier, t))
        })
        .map(|t| CardItem { unit_type: t.id.clone(), tier: t.tier.clamp(1, 3), group: production_group(t) })
        .collect();
    sort_items(cat, &mut out);
    out
}

/// Units the given live factories (or Quantum Gates) of `faction` can produce (union).
pub fn production_options_for_units(
    cat: &Catalog,
    faction: usize,
    factories: &[&crate::skirmish::Unit],
) -> Vec<CardItem> {
    let mut unique: Vec<&crate::skirmish::Unit> = Vec::with_capacity(factories.len().min(8));
    for &f in factories {
        if !unique.iter().any(|u| u.type_id == f.type_id && u.role == f.role && u.tier == f.tier) {
            unique.push(f);
        }
    }
    let mut out: Vec<CardItem> = cat
        .types
        .values()
        .filter(|t| unique.iter().any(|f| unit_can_produce(cat, faction, f, t)))
        .map(|t| CardItem { unit_type: t.id.clone(), tier: t.tier.clamp(1, 4), group: production_group(t) })
        .collect();
    sort_items(cat, &mut out);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardModel {
    pub source: Option<CardSource>,
    /// Entries per tech tab (T1, T2, T3, EXP).
    pub tab_counts: [usize; 4],
    /// Effective tab `1..=4`.
    pub tab: u8,
    /// Groups present in the current tab (display order).
    pub groups: Vec<CardGroup>,
    /// Active group filter (`None` = all).
    pub group: Option<CardGroup>,
    /// Entries of the tab after the group filter (all pages).
    pub items: Vec<CardItem>,
    pub page: usize,
    pub pages: usize,
}

impl CardModel {
    pub fn empty() -> Self {
        Self {
            source: None,
            tab_counts: [0; 4],
            tab: 1,
            groups: Vec::new(),
            group: None,
            items: Vec::new(),
            page: 0,
            pages: 1,
        }
    }

    /// Builds the visible card from all entries and the requested tab / group / page; an
    /// empty requested tab falls back to the first non-empty one, a missing group to "all".
    pub fn build(
        all: Vec<CardItem>,
        source: CardSource,
        req_tab: u8,
        req_group: Option<CardGroup>,
        req_page: usize,
    ) -> Self {
        let mut tab_counts = [0usize; 4];
        for it in &all {
            tab_counts[(it.tier.clamp(1, 4) - 1) as usize] += 1;
        }
        let tab = if (1..=4).contains(&req_tab) && tab_counts[(req_tab - 1) as usize] > 0 {
            req_tab
        } else {
            tab_counts.iter().position(|&c| c > 0).map(|i| i as u8 + 1).unwrap_or(1)
        };
        let in_tab: Vec<CardItem> = all.into_iter().filter(|it| it.tier.clamp(1, 4) == tab).collect();
        let mut groups: Vec<CardGroup> = in_tab.iter().map(|it| it.group).collect();
        groups.sort();
        groups.dedup();
        let group = req_group.filter(|g| groups.contains(g));
        let items: Vec<CardItem> = in_tab.into_iter().filter(|it| group.is_none_or(|g| it.group == g)).collect();
        let pages = items.len().div_ceil(CARD_SLOTS).max(1);
        Self { source: Some(source), tab_counts, tab, groups, group, items, page: req_page.min(pages - 1), pages }
    }

    /// Entries on the current page (at most [`CARD_SLOTS`]).
    pub fn page_items(&self) -> &[CardItem] {
        let start = (self.page * CARD_SLOTS).min(self.items.len());
        let end = (start + CARD_SLOTS).min(self.items.len());
        &self.items[start..end]
    }

    /// Next non-empty tab after the current one (wrapping).
    pub fn next_tab(&self) -> u8 {
        for k in 1..=4u8 {
            let t = (self.tab - 1 + k) % 4 + 1;
            if self.tab_counts[(t - 1) as usize] > 0 {
                return t;
            }
        }
        self.tab
    }
}

pub fn tab_label(tab: u8) -> &'static str {
    match tab {
        1 => "T1",
        2 => "T2",
        3 => "T3",
        _ => "EXP",
    }
}

pub fn tab_count_label(tab: u8, count: usize) -> String {
    match tab {
        1 => format!("T1:{count}"),
        2 => format!("T2:{count}"),
        3 => format!("T3:{count}"),
        _ => crate::loc::tr("hud.tab.exp", "EXP:{n}").replace("{n}", &count.to_string()),
    }
}

/// Tooltip lines for a card entry built at `build_rate` (work per tick, 0 = unknown).
/// Localized via [`crate::loc`] (unit name, FA description, cost/build time, and stats).
pub fn item_tooltip(cat: &Catalog, unit_type: &str, build_rate: i64) -> Vec<String> {
    let Some(t) = cat.get(unit_type) else {
        return vec![unit_type.to_string()];
    };
    let role_name = crate::loc::unit_display_name(&t.id, &t.name);
    let display = match crate::loc::unit_proper_name(&t.id) {
        Some(proper) if !proper.eq_ignore_ascii_case(&role_name) => format!("{proper} - {role_name}"),
        _ => role_name,
    };
    let tier = if t.tier >= 4 { "EXP".to_string() } else { format!("T{}", t.tier.max(1)) };
    let mut out = vec![format!("{display} ({tier})"), format!("{}  {:?}", t.id, t.role)];
    let l_mass = crate::loc::tr("tt.mass", "Mass");
    let l_energy = crate::loc::tr("tt.energy", "Energy");
    let l_time = crate::loc::tr("tt.time", "Time");
    let mut cost = format!("{l_mass} {}  {l_energy} {}", t.cost_mass / SCALE, t.cost_energy / SCALE);
    if build_rate > 0 {
        let secs = t.build_work as f64 / build_rate as f64 / TICK_HZ as f64;
        cost.push_str(&format!("  {l_time} {secs:.0}s"));
    }
    out.push(cost);
    let dps: f64 = t
        .weapons
        .iter()
        .map(|w| (w.damage * w.burst.shots()) as f64 / SCALE as f64 * TICK_HZ as f64 / w.reset.max(1) as f64)
        .sum();
    let l_hp = crate::loc::tr("tt.hp", "HP");
    if dps > 0.0 {
        let l_dps = crate::loc::tr("tt.dps", "DPS");
        let l_rng = crate::loc::tr("tt.range", "Range");
        out.push(format!("{l_hp} {}  {l_dps} {:.0}  {l_rng} {}", t.max_hp / SCALE, dps, t.max_range() / SCALE));
    } else {
        out.push(format!("{l_hp} {}", t.max_hp / SCALE));
    }
    let mut extra = Vec::new();
    let per_s = |v: i64| v as f64 * TICK_HZ as f64 / SCALE as f64;
    if t.mass_per_tick > 0 {
        extra.push(format!("+{:.1} {l_mass}/s", per_s(t.mass_per_tick)));
    }
    if t.energy_per_tick > 0 {
        extra.push(format!("+{:.0} {l_energy}/s", per_s(t.energy_per_tick)));
    }
    if t.shield_max_hp > 0 {
        let l_shd = crate::loc::tr("tt.shield", "Shield");
        extra.push(format!("{l_shd} {} R{}", t.shield_max_hp / SCALE, t.shield_radius / SCALE));
    }
    if t.radar_radius > 0 {
        let l_rad = crate::loc::tr("tt.radar", "Radar");
        extra.push(format!("{l_rad} {}", t.radar_radius / SCALE));
    }
    if t.build_rate > 0 && !t.role.is_factory() {
        let l_br = crate::loc::tr("tt.buildrate", "Buildrate");
        extra.push(format!("{l_br} {}", t.build_rate));
    }
    if let Some(tr_spec) = &t.ext.transport {
        let l_cargo = crate::loc::tr("tt.cargo", "Cargo");
        extra.push(format!("{l_cargo} {}", tr_spec.slots()));
    }
    if t.missile_range > 0 {
        let l_msl = crate::loc::tr("tt.missile_range", "Missile Range");
        extra.push(format!("{l_msl} {}", t.missile_range / SCALE));
    }
    if !extra.is_empty() {
        out.push(extra.join("  "));
    }
    // Phase 124: faction-layer lines (root reach, biomass, spore cloud, mutation branches).
    let l = &t.ext.layer;
    let m = |v: i64| v / SCALE;
    let mut lay = Vec::new();
    if l.root_reach > 0 {
        lay.push(format!("{} {} m", crate::loc::tr("tt.root_reach", "Root reach"), m(l.root_reach)));
    }
    if l.biomass_radius > 0 {
        lay.push(format!("{} {} m", crate::loc::tr("tt.biomass", "Biomass"), m(l.biomass_radius)));
    }
    if l.spore_radius > 0 {
        lay.push(format!("{} {} m", crate::loc::tr("tt.spore_cloud", "Spore cloud"), m(l.spore_radius)));
    }
    if !lay.is_empty() {
        out.push(lay.join("  "));
    }
    out.extend(field_tooltip_lines(&l.field));
    if let Some(mu) = &l.mutation {
        let names: Vec<String> =
            mu.branches.iter().map(|b| cat.get(b).map(|bt| bt.name.clone()).unwrap_or_else(|| b.clone())).collect();
        out.push(format!("{} {}", crate::loc::tr("tt.mutates", "Mutates:"), names.join(" / ")));
    }
    // Phase 125: salvage, deployable and modular hardpoint lines.
    let sv = &t.ext.salv;
    let mut sv_line = Vec::new();
    if sv.hold_cap > 0 {
        sv_line.push(format!("{} {}", crate::loc::tr("tt.hold", "Hold"), m(sv.hold_cap)));
    }
    if sv.reclaim_mult_pct > 100 {
        sv_line.push(format!("{} {}%", crate::loc::tr("tt.reclaim_rate", "Reclaim"), sv.reclaim_mult_pct));
    }
    if sv.delivery_bonus_pct > 0 {
        sv_line.push(format!("{} +{}%", crate::loc::tr("tt.delivery_bonus", "Refinery"), sv.delivery_bonus_pct));
    }
    if sv.service_radius > 0 {
        sv_line.push(format!("{} {} m", crate::loc::tr("tt.service_radius", "Depot"), m(sv.service_radius)));
    }
    if let Some(d) = &sv.deploy {
        sv_line.push(format!(
            "{} {:.1} s",
            crate::loc::tr("tt.deploy", "Deploy"),
            d.ticks as f32 / crate::sim::TICK_HZ as f32
        ));
    }
    if !sv_line.is_empty() {
        out.push(sv_line.join("  "));
    }
    if let Some(hp) = &sv.hardpoints {
        let names: Vec<&str> = hp.options.iter().map(|o| o.name.as_str()).collect();
        out.push(format!("{} {}", crate::loc::tr("tt.hardpoints", "Hardpoints:"), names.join(" / ")));
    }
    if sv.rebuild.is_some() {
        out.push(crate::loc::tr("tt.scrapyard", "Scrapyard: auto-reclaims & rebuilds T1/T2 wrecks"));
    }
    if let Some(help) = &t.ext.help {
        for line in crate::loc::word_wrap(&crate::loc::unit_help(&t.id, help), 48).into_iter().take(4) {
            out.push(line);
        }
    } else if let Some(desc) = crate::loc::unit_description(&t.id) {
        for line in crate::loc::word_wrap(&desc, 48).into_iter().take(4) {
            out.push(line);
        }
    }
    out
}

/// Phase 126: control-field tooltip lines (field / supply, drone needs, gate, well, tether).
fn field_tooltip_lines(f: &crate::skirmish::fields::FieldUnitSpec) -> Vec<String> {
    let tr = crate::loc::tr;
    let m = |v: i64| v / SCALE;
    let mut out = Vec::new();
    let mut a = Vec::new();
    if f.field_radius > 0 {
        a.push(format!("{} {} m", tr("tt.field", "Control field"), m(f.field_radius)));
    }
    if f.field_supply > 0 {
        a.push(format!("{} {}", tr("tt.supply", "Drone supply"), f.field_supply));
    }
    if f.relay_extend > 0 {
        a.push(format!("{} +{} m", tr("tt.relay", "Field relay"), m(f.relay_extend)));
    }
    if !a.is_empty() {
        out.push(a.join("  "));
    }
    if f.needs_field {
        let what = if f.supply_cost > 0 {
            format!(
                "{} ({} {})",
                tr("tt.needs_field", "Needs a control field"),
                tr("tt.supply_cost", "supply"),
                f.supply_cost
            )
        } else {
            tr("tt.needs_field", "Needs a control field")
        };
        out.push(what);
    } else if f.field_build {
        out.push(tr("tt.field_build", "Placed inside a control field"));
    }
    if f.phase_gate {
        out.push(tr("tt.phase_gate", "Phase Gate: teleports units within its network"));
    }
    if let Some((e, ms)) = f.lattice_well {
        let per_s = |v: i64| v * crate::sim::TICK_HZ as i64 / SCALE;
        out.push(format!(
            "{} {} E/s -> {:.1} M/s",
            tr("tt.well", "Lattice Well:"),
            per_s(e),
            (ms * crate::sim::TICK_HZ as i64) as f64 / SCALE as f64
        ));
    }
    if let Some((r, _)) = f.tether {
        out.push(format!("{} {} m", tr("tt.tether", "Network tether"), m(r)));
    }
    out
}

// ---------------------------------------------------------------------------
// Factory queue / enhancement models (pure)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueEntry {
    pub unit_type: String,
    pub count: u32,
    /// Per-mille progress of the in-progress unit (first entry only).
    pub progress: Option<i64>,
}

/// Groups a factory queue into runs; the in-progress job (if any) leads and absorbs a
/// following run of the same type.
pub fn queue_entries<'a>(
    active: Option<(&str, i64)>,
    production: impl IntoIterator<Item = &'a String>,
) -> Vec<QueueEntry> {
    let mut out: Vec<QueueEntry> = Vec::new();
    if let Some((t, p)) = active {
        out.push(QueueEntry { unit_type: t.to_string(), count: 1, progress: Some(p.clamp(0, 1000)) });
    }
    for t in production {
        match out.last_mut() {
            Some(e) if e.unit_type == *t => e.count += 1,
            _ => out.push(QueueEntry { unit_type: t.clone(), count: 1, progress: None }),
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnhState {
    Installed,
    Available,
    /// Needs its prerequisite (or a free slot).
    Locked,
    /// Being installed (per-mille).
    InProgress(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnhRow {
    pub name: String,
    pub display: String,
    pub slot: String,
    pub prerequisite: Option<String>,
    pub cost_mass: i64,
    pub cost_energy: i64,
    pub build_work: i64,
    pub state: EnhState,
}

/// Phase 100: display order of an enhancement slot (left arm, right arm, back, other).
pub fn slot_order(slot: &str) -> u8 {
    slot_rank(slot)
}

fn slot_rank(slot: &str) -> u8 {
    match slot.to_ascii_uppercase().as_str() {
        "LCH" => 0,
        "RCH" => 1,
        "BACK" => 2,
        _ => 3,
    }
}

pub fn localized_slot_label(slot: &str) -> String {
    match slot_rank(slot) {
        0 => crate::loc::tr("tt.slot_lch", "Left Arm"),
        1 => crate::loc::tr("tt.slot_rch", "Right Arm"),
        2 => crate::loc::tr("tt.slot_back", "Back"),
        _ => crate::loc::tr("tt.slot_other", "Other"),
    }
}

/// Enhancement rows (removals excluded), ordered by slot (LCH, RCH, Back, …), then by
/// prerequisite depth, then name.
pub fn enhancement_rows(
    specs: &[EnhancementSpec],
    installed: &[(String, String)],
    active: Option<(&str, i64)>,
) -> Vec<EnhRow> {
    let prereq = |n: &str| specs.iter().find(|s| s.name == n).and_then(|s| s.prerequisite.clone());
    let depth = |n: &str| {
        let mut d = 0;
        let mut cur = prereq(n);
        while let Some(p) = cur {
            d += 1;
            if d > 16 {
                break;
            }
            cur = prereq(&p);
        }
        d
    };
    let mut rows: Vec<EnhRow> = specs
        .iter()
        .filter(|s| !s.is_removal())
        .map(|s| {
            let cur = installed.iter().find(|(sl, _)| *sl == s.slot).map(|(_, n)| n.as_str());
            // Everything on the installed chain counts as installed.
            let mut chain = Vec::new();
            let mut c = cur.map(str::to_string);
            while let Some(n) = c {
                if chain.len() > 16 {
                    break;
                }
                c = prereq(&n);
                chain.push(n);
            }
            let state = if let Some((an, p)) = active.filter(|(an, _)| *an == s.name) {
                let _ = an;
                EnhState::InProgress(p.clamp(0, 1000))
            } else if chain.contains(&s.name) {
                EnhState::Installed
            } else {
                match (cur, s.prerequisite.as_deref()) {
                    (None, None) => EnhState::Available,
                    (Some(c), Some(p)) if c == p => EnhState::Available,
                    _ => EnhState::Locked,
                }
            };
            EnhRow {
                name: s.name.clone(),
                display: if s.display.trim().is_empty() { s.name.clone() } else { s.display.trim().to_string() },
                slot: s.slot.clone(),
                prerequisite: s.prerequisite.clone(),
                cost_mass: s.cost_mass,
                cost_energy: s.cost_energy,
                build_work: s.build_work,
                state,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        (slot_rank(&a.slot), a.slot.as_str(), depth(&a.name), a.name.as_str()).cmp(&(
            slot_rank(&b.slot),
            b.slot.as_str(),
            depth(&b.name),
            b.name.as_str(),
        ))
    });
    rows
}

// ---------------------------------------------------------------------------
// Orders & camera bookmarks (pure)
// ---------------------------------------------------------------------------

/// Order / system buttons of the orders panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrderKind {
    Move,
    Attack,
    Patrol,
    Stop,
    Assist,
    Guard,
    Repair,
    Reclaim,
    Load,
    Unload,
    Overcharge,
    LaunchMissile,
    ToggleShield,
    ToggleRepeat,
    /// SEB-6: auto-refuel toggle for selected aircraft (Phase 30 leftover).
    ToggleRefuel,
    Pause,
    Fog,
    Ai,
    IdleEngineer,
    /// Phase 35: fire at a map position.
    AttackGround,
    /// Phase 35: cycle fire at will → return fire → hold fire.
    FireState,
    /// Phase 35: pause / resume construction & production.
    PauseBuild,
    /// Phase 36: ferry route (click pick-up, then drop-off).
    Ferry,
    /// Phase 89: charge the teleporter, then warp to the clicked point.
    Teleport,
    /// Phase 124: mutate fully charged units into their offensive (A) / defensive (B) branch.
    MutateA,
    MutateB,
    /// Phase 126: send units through the Phase Gates (click near the destination gate).
    Gate,
    /// Phase 126: tether a Conduit to a friendly node (click the node).
    Tether,
    /// Phase 125: deploy / anchor (or fold / unanchor) crawlers, tripods, reactor trucks, radar masts.
    Deploy,
    /// Phase 125: swap modular weapon hardpoint option 0 / 1 / 2 at a Field Depot or Crawler.
    Hardpoint0,
    Hardpoint1,
    Hardpoint2,
    /// Phase 125: scrap own unit on the spot into a reclaimable wreck (60 % mass).
    Scrap,
}

impl OrderKind {
    pub fn label(self) -> &'static str {
        match self {
            OrderKind::Move => "MOVE",
            OrderKind::Attack => "ATTACK",
            OrderKind::Patrol => "PATROL",
            OrderKind::Stop => "STOP",
            OrderKind::Assist => "ASSIST",
            OrderKind::Guard => "GUARD",
            OrderKind::Repair => "REPAIR",
            OrderKind::Reclaim => "RECLAIM",
            OrderKind::Load => "LOAD",
            OrderKind::Unload => "UNLOAD",
            OrderKind::Overcharge => "OVERCHG",
            OrderKind::LaunchMissile => "MISSILE",
            OrderKind::ToggleShield => "SHIELD",
            OrderKind::ToggleRepeat => "REPEAT",
            OrderKind::ToggleRefuel => "REFUEL",
            OrderKind::Pause => "PAUSE",
            OrderKind::Fog => "FOG",
            OrderKind::Ai => "AI",
            OrderKind::IdleEngineer => "IDLE ENG",
            OrderKind::AttackGround => "GROUND",
            OrderKind::FireState => "FIRE",
            OrderKind::PauseBuild => "HOLD BLD",
            OrderKind::Ferry => "FERRY",
            OrderKind::Teleport => "TELEPORT",
            OrderKind::MutateA => "MUTATE A",
            OrderKind::MutateB => "MUTATE B",
            OrderKind::Gate => "GATE",
            OrderKind::Tether => "TETHER",
            OrderKind::Deploy => "DEPLOY",
            OrderKind::Hardpoint0 => "HP 1",
            OrderKind::Hardpoint1 => "HP 2",
            OrderKind::Hardpoint2 => "HP 3",
            OrderKind::Scrap => "SCRAP",
        }
    }

    /// Tooltip ID in FA's `lua/ui/help/tooltips.lua` (and FARust's `loc` fallback table).
    pub fn tooltip_id(self) -> &'static str {
        match self {
            OrderKind::Move => "move",
            OrderKind::Attack => "attack",
            OrderKind::Patrol => "patrol",
            OrderKind::Stop => "stop",
            OrderKind::Assist => "assist",
            OrderKind::Guard => "guard",
            OrderKind::Repair => "repair",
            OrderKind::Reclaim => "reclaim",
            OrderKind::Load => "load",
            OrderKind::Unload => "transport",
            OrderKind::Overcharge => "overcharge",
            OrderKind::LaunchMissile => "fire_tactical",
            OrderKind::ToggleShield => "toggle_shield",
            OrderKind::ToggleRepeat => "toggle_repeat",
            OrderKind::ToggleRefuel => "toggle_refuel",
            OrderKind::Pause => "pause",
            OrderKind::Fog => "fog",
            OrderKind::Ai => "ai",
            OrderKind::IdleEngineer => "idle_engineer",
            OrderKind::AttackGround => "attack_ground",
            OrderKind::FireState => "fire_state",
            OrderKind::PauseBuild => "pause_construction",
            OrderKind::Ferry => "ferry",
            OrderKind::Teleport => "teleport",
            OrderKind::MutateA => "mutate_a",
            OrderKind::MutateB => "mutate_b",
            OrderKind::Gate => "gate_transit",
            OrderKind::Tether => "tether_node",
            OrderKind::Deploy => "deploy",
            OrderKind::Hardpoint0 => "hardpoint_0",
            OrderKind::Hardpoint1 => "hardpoint_1",
            OrderKind::Hardpoint2 => "hardpoint_2",
            OrderKind::Scrap => "scrap",
        }
    }

    /// Localized `(title, help_text)` for hover tooltips.
    pub fn tooltip(self) -> (String, String) {
        crate::loc::order_tooltip(self.tooltip_id(), self.label(), "")
    }

    /// Compact localized label (Phase 142: orders are icon tiles, so this
    /// now serves tooltips/fallback text rather than the tile itself).
    #[allow(dead_code)]
    pub fn short_label(self) -> String {
        let key = format!("order.{}.short", self.tooltip_id());
        let short = crate::loc::tr(&key, "");
        if !short.is_empty() {
            return short;
        }
        if crate::loc::active_language() == "us" {
            return self.label().to_string();
        }
        let (title, _) = self.tooltip();
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return self.label().to_string();
        }
        trimmed.chars().take(8).collect::<String>().to_uppercase()
    }

    /// Whether the order waits for a map click (cursor mode).
    pub fn is_targeted(self) -> bool {
        matches!(
            self,
            OrderKind::Move
                | OrderKind::Attack
                | OrderKind::Patrol
                | OrderKind::Assist
                | OrderKind::Guard
                | OrderKind::Repair
                | OrderKind::Reclaim
                | OrderKind::Load
                | OrderKind::Unload
                | OrderKind::Overcharge
                | OrderKind::LaunchMissile
                | OrderKind::AttackGround
                | OrderKind::Ferry
                | OrderKind::Teleport
                | OrderKind::Gate
                | OrderKind::Tether
        )
    }

    /// Key binding shown on the button.
    pub fn key_action(self) -> Option<crate::keymap::Action> {
        use crate::keymap::Action as A;
        Some(match self {
            OrderKind::Move => A::OrderMove,
            OrderKind::Attack => A::AttackMove,
            OrderKind::Patrol => A::OrderPatrol,
            OrderKind::Stop => A::Stop,
            OrderKind::Assist => A::OrderAssist,
            OrderKind::Guard => A::OrderGuard,
            OrderKind::Repair => A::OrderRepair,
            OrderKind::Reclaim => A::OrderReclaim,
            OrderKind::Load => A::OrderLoad,
            OrderKind::Unload => A::UnloadMode,
            OrderKind::Overcharge => A::OrderOvercharge,
            OrderKind::LaunchMissile => A::OrderLaunchMissile,
            OrderKind::ToggleShield => A::ToggleShield,
            OrderKind::ToggleRepeat => A::ToggleRepeat,
            OrderKind::Pause => A::Pause,
            OrderKind::Fog => A::ToggleFog,
            OrderKind::Ai => A::ToggleAi,
            OrderKind::IdleEngineer => A::IdleEngineer,
            OrderKind::AttackGround
            | OrderKind::FireState
            | OrderKind::PauseBuild
            | OrderKind::ToggleRefuel
            | OrderKind::Ferry
            | OrderKind::Teleport
            | OrderKind::MutateA
            | OrderKind::MutateB
            | OrderKind::Deploy
            | OrderKind::Hardpoint0
            | OrderKind::Hardpoint1
            | OrderKind::Hardpoint2
            | OrderKind::Scrap
            | OrderKind::Gate
            | OrderKind::Tether => return None,
        })
    }

    pub fn rgb(self) -> [f32; 3] {
        match self {
            OrderKind::Attack | OrderKind::Overcharge | OrderKind::LaunchMissile | OrderKind::AttackGround => {
                [1.0, 0.35, 0.28]
            }
            OrderKind::Move | OrderKind::Patrol | OrderKind::Load | OrderKind::Unload | OrderKind::Ferry => {
                [0.40, 0.85, 1.0]
            }
            OrderKind::Assist | OrderKind::Guard | OrderKind::Repair => [0.45, 1.0, 0.55],
            OrderKind::Reclaim => [1.0, 0.85, 0.35],
            OrderKind::Teleport | OrderKind::Gate | OrderKind::Tether => [0.72, 0.50, 1.0],
            OrderKind::MutateA | OrderKind::MutateB => [1.0, 0.82, 0.25],
            OrderKind::Deploy | OrderKind::Hardpoint0 | OrderKind::Hardpoint1 | OrderKind::Hardpoint2 => {
                [0.95, 0.62, 0.20]
            }
            OrderKind::Scrap => [0.95, 0.40, 0.25],
            // SEB-6: amber matches the unit-view fuel bar.
            OrderKind::ToggleRefuel => [0.85, 0.65, 0.25],
            _ => [0.9, 0.92, 0.96],
        }
    }
}

/// Saved camera framing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraBookmark {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bookmarks {
    slots: [Option<CameraBookmark>; crate::keymap::BOOKMARKS],
}

impl Bookmarks {
    pub fn save(&mut self, slot: usize, cam: &OrbitCamera) -> bool {
        match self.slots.get_mut(slot) {
            Some(s) => {
                *s =
                    Some(CameraBookmark { target: cam.target, yaw: cam.yaw, pitch: cam.pitch, distance: cam.distance });
                true
            }
            None => false,
        }
    }

    /// Applies bookmark `slot` to `cam` (aspect / limits untouched).
    pub fn recall(&self, slot: usize, cam: &mut OrbitCamera) -> bool {
        match self.slots.get(slot).copied().flatten() {
            Some(b) => {
                cam.target = b.target;
                cam.yaw = b.yaw;
                cam.pitch = b.pitch;
                cam.distance = b.distance.clamp(cam.min_distance, cam.max_distance);
                true
            }
            None => false,
        }
    }

    #[cfg(test)]
    pub fn get(&self, slot: usize) -> Option<CameraBookmark> {
        self.slots.get(slot).copied().flatten()
    }
}

/// Edge-scroll pan direction `(right, forward)` in `[-1, 1]` for a cursor at `(x, y)` in a
/// `w × h` window (`margin` pixels from an edge).
pub fn edge_scroll_dir(x: f32, y: f32, w: f32, h: f32, margin: f32) -> (f32, f32) {
    if x < 0.0 || y < 0.0 || x >= w || y >= h {
        return (0.0, 0.0);
    }
    let dx = if x <= margin {
        -1.0
    } else if x >= w - 1.0 - margin {
        1.0
    } else {
        0.0
    };
    let dy = if y <= margin {
        1.0
    } else if y >= h - 1.0 - margin {
        -1.0
    } else {
        0.0
    };
    (dx, dy)
}

// ---------------------------------------------------------------------------
// HUD unit-icon atlas (grid of 64x64 FA `_icon.dds` images)
// ---------------------------------------------------------------------------

pub const ICON_CELL: usize = 64;
pub const ICON_COLS: usize = 16;
pub const MAX_ICONS: usize = 512;

#[derive(Debug, Clone, Default)]
struct AtlasIds {
    uv_map: std::collections::HashMap<String, [f32; 4]>,
}

static ATLAS: RwLock<Option<std::sync::Arc<AtlasIds>>> = RwLock::new(None);

thread_local! {
    /// The table this thread published last (`Some(None)`: "no atlas"), read before
    /// [`ATLAS`]: the thread that uploads an icon atlas is the one that builds the HUD
    /// sampling it, so an offline render (clip, snapshot) keeps its own icon UVs while other
    /// threads (parallel renders, tests) publish theirs.
    static THREAD_ATLAS: std::cell::RefCell<Option<Option<std::sync::Arc<AtlasIds>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Unit ids packed into the icon atlas (sorted, capped at [`MAX_ICONS`]).
pub fn atlas_icon_ids(cat: &Catalog) -> Vec<String> {
    cat.types.keys().take(MAX_ICONS).cloned().collect()
}

/// Builds the icon atlas from `textures.scd` in one archive pass. Returns the packed atlas
/// and the ordered list of ids whose `_icon.dds` actually decoded (`None` if none were found).
pub fn load_icon_atlas(game_dir: &Path, ids: &[String]) -> Option<(RgbaImage, Vec<String>)> {
    if ids.is_empty() {
        return None;
    }
    let ids: Vec<&String> = ids.iter().take(MAX_ICONS).collect();
    let wanted: std::collections::HashSet<String> = ids.iter().map(|s| s.to_ascii_lowercase()).collect();
    let prefix = "textures/ui/common/icons/units/";
    let scd = crate::scd::gamedata_dir(game_dir).join("textures.scd");
    let files = crate::scd::read_scd_matching(&scd, |name| {
        let l = name.to_ascii_lowercase();
        l.strip_prefix(prefix).and_then(|r| r.strip_suffix("_icon.dds")).is_some_and(|id| wanted.contains(id))
    })
    .ok()?;
    let mut decoded: HashMap<String, RgbaImage> = HashMap::with_capacity(files.len());
    for (name, bytes) in files {
        let l = name.to_ascii_lowercase();
        let Some(id) = l.strip_prefix(prefix).and_then(|r| r.strip_suffix("_icon.dds")) else {
            continue;
        };
        if decoded.contains_key(id) {
            continue;
        }
        let Ok(img) = decode_dds_rgba8(&bytes) else {
            continue;
        };
        decoded.insert(id.to_string(), resize_rgba_bilinear(&img, ICON_CELL as u32, ICON_CELL as u32));
    }
    let mut found: Vec<(String, RgbaImage)> = Vec::with_capacity(decoded.len());
    for orig in &ids {
        if let Some(icon) = decoded.remove(&orig.to_ascii_lowercase()) {
            found.push(((*orig).clone(), icon));
        }
    }
    if found.is_empty() {
        return None;
    }
    let rows = found.len().div_ceil(ICON_COLS).max(1);
    let tw = ICON_COLS * ICON_CELL;
    let th = rows * ICON_CELL;
    let mut pixels = vec![0u8; tw * th * 4];
    let mut found_ids = Vec::with_capacity(found.len());
    for (slot, (id, icon)) in found.into_iter().enumerate() {
        let (cx, cy) = (slot % ICON_COLS, slot / ICON_COLS);
        for y in 0..ICON_CELL {
            let src = &icon.pixels[y * ICON_CELL * 4..(y + 1) * ICON_CELL * 4];
            let dst = ((cy * ICON_CELL + y) * tw + cx * ICON_CELL) * 4;
            pixels[dst..dst + ICON_CELL * 4].copy_from_slice(src);
        }
        found_ids.push(id);
    }
    Some((RgbaImage { width: tw as u32, height: th as u32, pixels }, found_ids))
}

/// Publishes the id list of the atlas currently bound for the HUD (`None` = no atlas).
pub fn set_atlas_ids(ids: Option<Vec<String>>) {
    let table = ids.map(|ids| {
        let rows = ids.len().div_ceil(ICON_COLS).max(1);
        let cols_f = ICON_COLS as f32;
        let rows_f = rows as f32;
        let inset = 0.5 / ICON_CELL as f32;
        let mut uv_map = std::collections::HashMap::with_capacity(ids.len());
        for (slot, id) in ids.into_iter().enumerate() {
            let (cx, cy) = ((slot % ICON_COLS) as f32, (slot / ICON_COLS) as f32);
            let uv = [
                (cx + inset) / cols_f,
                (cy + inset) / rows_f,
                (cx + 1.0 - inset) / cols_f,
                (cy + 1.0 - inset) / rows_f,
            ];
            uv_map.entry(id.to_ascii_lowercase()).or_insert(uv);
        }
        std::sync::Arc::new(AtlasIds { uv_map })
    });
    THREAD_ATLAS.with(|t| *t.borrow_mut() = Some(table.clone()));
    if let Ok(mut g) = ATLAS.write() {
        *g = table;
    }
}

/// Phase 142: procedural fallback shown whenever the FA icon atlas has no
/// icon for a unit (content factions, or no install at all). Derived from
/// the Phase 141 strategic-icon classification, so the tile speaks the same
/// symbol language: domain/role monogram plus tech pips. Never blank.
#[derive(Debug, Clone, PartialEq)]
pub struct FallbackIcon {
    /// Two-letter role monogram drawn on the tile.
    pub monogram: &'static str,
    /// Tech tier pips (0 = none, commanders/experimentals).
    pub tier: u8,
    /// Tile tint (domain colour, presentation only).
    pub tint: [f32; 4],
}

/// Phase 142: fallback icon for any catalog unit (always `Some` for a known
/// unit type, so no build slot or portrait is ever blank).
pub fn fallback_icon(t: &crate::skirmish::UnitType) -> FallbackIcon {
    let spec = crate::strategic_icons::classify(t, None);
    let (monogram, tint) = match spec.glyph {
        crate::strategic_icons::Glyph::Engineer => ("EN", [0.30, 0.75, 0.45, 1.0]),
        crate::strategic_icons::Glyph::Mass => ("MA", [0.45, 0.90, 0.45, 1.0]),
        crate::strategic_icons::Glyph::Energy => ("EG", [0.95, 0.80, 0.25, 1.0]),
        crate::strategic_icons::Glyph::Intel => ("IN", [0.45, 0.80, 0.95, 1.0]),
        crate::strategic_icons::Glyph::Shield => ("SH", [0.50, 0.65, 1.0, 1.0]),
        crate::strategic_icons::Glyph::Transport => ("TR", [0.75, 0.75, 0.80, 1.0]),
        crate::strategic_icons::Glyph::Missile => ("MS", [0.95, 0.55, 0.30, 1.0]),
        // SEB-2: anti-air reads "AA" (sky) instead of falling into "DF".
        crate::strategic_icons::Glyph::AntiAir => ("AA", [0.55, 0.80, 1.00, 1.0]),
        _ => ("DF", [0.90, 0.60, 0.35, 1.0]),
    };
    FallbackIcon { monogram, tier: spec.tier, tint }
}

/// Phase 149: faction-tinted tile background (dark, so the army-coloured
/// symbol reads on it in every theme).
pub fn faction_tile_bg(faction_key: &str) -> [u8; 4] {
    match faction_key {
        "uef" => [36, 50, 76, 255],
        "cybran" => [72, 36, 36, 255],
        "aeon" => [34, 66, 46, 255],
        "seraphim" => [72, 58, 30, 255],
        "bloom" => [40, 68, 40, 255],
        "lattice" => [38, 56, 68, 255],
        "rustborn" => [74, 48, 32, 255],
        _ => [50, 57, 70, 255],
    }
}

/// Phase 149: whether `t` gets a symbol tile in the panels: always for
/// non-FA-style (content / mod) units, and for every unit when the
/// `panel_symbols` option is on. FA units keep their unit pictures otherwise.
pub fn uses_symbol_tile(t: &crate::skirmish::UnitType, panel_symbols: bool) -> bool {
    panel_symbols || !crate::strategic_icons::is_fa_style_id(&t.id)
}

/// Phase 149: tiny 3×5 glyphs for the callsign stamp (A–Z, 0–9).
fn callsign_glyph(c: char) -> [u8; 5] {
    match c.to_ascii_uppercase() {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 2, 2],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        'A' => [2, 5, 7, 5, 5],
        'B' => [6, 5, 6, 5, 6],
        'C' => [7, 4, 4, 4, 7],
        'D' => [6, 5, 5, 5, 6],
        'E' => [7, 4, 6, 4, 7],
        'F' => [7, 4, 6, 4, 4],
        'G' => [7, 4, 5, 5, 7],
        'H' => [5, 5, 7, 5, 5],
        'I' => [7, 2, 2, 2, 7],
        'J' => [1, 1, 1, 5, 7],
        'K' => [5, 5, 6, 5, 5],
        'L' => [4, 4, 4, 4, 7],
        'M' => [5, 7, 7, 5, 5],
        'N' => [6, 5, 5, 5, 5],
        'O' => [7, 5, 5, 5, 7],
        'P' => [7, 5, 7, 4, 4],
        'Q' => [7, 5, 5, 7, 3],
        'R' => [7, 5, 6, 5, 5],
        'S' => [7, 4, 7, 1, 7],
        'T' => [7, 2, 2, 2, 2],
        'U' => [5, 5, 5, 5, 7],
        'V' => [5, 5, 5, 5, 2],
        'W' => [5, 5, 7, 7, 5],
        'X' => [5, 5, 2, 5, 5],
        'Y' => [5, 5, 2, 2, 2],
        'Z' => [7, 1, 2, 4, 7],
        _ => [0, 0, 0, 0, 0],
    }
}

/// Phase 149: the large panel symbol tile of a unit, rasterised at the atlas
/// cell size (64 px): Phase 141 symbol in the army colour on the faction tile,
/// the unit's callsign stamped below and its weapon mark at the top right, so
/// units sharing one symbol still differ. No mesh silhouette.
pub fn symbol_icon(
    t: &crate::skirmish::UnitType,
    army: [f32; 3],
    tile_bg: [u8; 4],
    callsign: &str,
) -> crate::dds_decode::RgbaImage {
    let spec = crate::strategic_icons::classify(t, None);
    let mut img = crate::strategic_icons::render_large(spec, ICON_CELL as u32, army, tile_bg);
    let n = ICON_CELL as i32;
    let mut set = |x: i32, y: i32, c: [u8; 4]| {
        if (0..n).contains(&x) && (0..n).contains(&y) {
            let i = ((y * n + x) * 4) as usize;
            img.pixels[i..i + 4].copy_from_slice(&c);
        }
    };
    // Callsign strip (bottom centre), 3×5 glyphs at 2×.
    let cs: Vec<char> = callsign.chars().take(3).collect();
    let cw = cs.len() as i32 * 8 - 2;
    let x0 = (n - cw) / 2;
    let y0 = n - 13;
    for yy in y0 - 2..n - 1 {
        for xx in x0 - 3..x0 + cw + 3 {
            set(xx, yy, [10, 12, 16, 235]);
        }
    }
    for (k, ch) in cs.iter().enumerate() {
        let g = callsign_glyph(*ch);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..3 {
                if (bits >> (2 - col)) & 1 == 1 {
                    for dy in 0..2 {
                        for dx in 0..2 {
                            set(x0 + k as i32 * 8 + col * 2 + dx, y0 + row as i32 * 2 + dy, [245, 248, 252, 255]);
                        }
                    }
                }
            }
        }
    }
    // Weapon mark (top right), 1× on a dark plate.
    let mark = crate::strategic_icons::weapon_mark(t);
    for yy in 2..10 {
        for xx in n - 10..n - 2 {
            set(xx, yy, [10, 12, 16, 235]);
        }
    }
    let g = callsign_glyph(mark);
    for (row, bits) in g.iter().enumerate() {
        for col in 0..3 {
            if (bits >> (2 - col)) & 1 == 1 {
                set(n - 8 + col, 3 + row as i32, [255, 214, 120, 255]);
            }
        }
    }
    img
}

/// Phase 142: true when `unit_type` will render a real or fallback icon
/// (i.e. never a blank slot): an atlas icon, or a catalog unit that the
/// procedural fallback covers.
#[allow(dead_code)] // Phase 142: used by HUD tests / audits; draw sites use icon_or_fallback.
pub fn has_any_icon(unit_type: &str, catalog_type: Option<&crate::skirmish::UnitType>) -> bool {
    icon_uv(unit_type).is_some() || catalog_type.is_some()
}

/// Phase 142: two-letter glyph monogram for an order tile (FA draws order
/// bitmaps; farust draws the same tile with this monogram and puts the full
/// name plus hotkey in the tooltip).
pub fn order_monogram(kind: OrderKind) -> &'static str {
    match kind {
        OrderKind::Move => "MV",
        OrderKind::Attack => "AT",
        OrderKind::Patrol => "PA",
        OrderKind::Stop => "ST",
        OrderKind::Assist => "AS",
        OrderKind::Guard => "GD",
        OrderKind::Repair => "RP",
        OrderKind::Reclaim => "RC",
        OrderKind::Load => "LD",
        OrderKind::Unload => "UL",
        OrderKind::Overcharge => "OC",
        OrderKind::LaunchMissile => "NU",
        OrderKind::ToggleShield => "SH",
        OrderKind::ToggleRepeat => "RE",
        OrderKind::ToggleRefuel => "RF",
        OrderKind::Pause => "||",
        OrderKind::Fog => "FG",
        OrderKind::Ai => "AI",
        OrderKind::IdleEngineer => "ID",
        OrderKind::AttackGround => "GF",
        OrderKind::FireState => "FS",
        OrderKind::PauseBuild => "HB",
        OrderKind::Ferry => "FE",
        OrderKind::Teleport => "TP",
        OrderKind::MutateA => "MA",
        OrderKind::MutateB => "MB",
        OrderKind::Gate => "GT",
        OrderKind::Tether => "TE",
        OrderKind::Deploy => "DP",
        OrderKind::Hardpoint0 => "H1",
        OrderKind::Hardpoint1 => "H2",
        OrderKind::Hardpoint2 => "H3",
        OrderKind::Scrap => "SC",
    }
}

/// Phase 142b: every [`OrderKind`] (for atlas packing).
pub const ORDER_KINDS: [OrderKind; 33] = [
    OrderKind::Move,
    OrderKind::Attack,
    OrderKind::Patrol,
    OrderKind::Stop,
    OrderKind::Assist,
    OrderKind::Guard,
    OrderKind::Repair,
    OrderKind::Reclaim,
    OrderKind::Load,
    OrderKind::Unload,
    OrderKind::Overcharge,
    OrderKind::LaunchMissile,
    OrderKind::ToggleShield,
    OrderKind::ToggleRepeat,
    OrderKind::ToggleRefuel,
    OrderKind::Pause,
    OrderKind::Fog,
    OrderKind::Ai,
    OrderKind::IdleEngineer,
    OrderKind::AttackGround,
    OrderKind::FireState,
    OrderKind::PauseBuild,
    OrderKind::Ferry,
    OrderKind::Teleport,
    OrderKind::MutateA,
    OrderKind::MutateB,
    OrderKind::Gate,
    OrderKind::Tether,
    OrderKind::Deploy,
    OrderKind::Hardpoint0,
    OrderKind::Hardpoint1,
    OrderKind::Hardpoint2,
    OrderKind::Scrap,
];

/// Phase 142b: FA order-icon stem (`textures/ui/common/game/orders/<stem>_btn_up.dds`)
/// and FA grid slot (`lua/ui/game/orders.lua` `defaultOrdersTable`:
/// move 1, attack 2, patrol 3, stop 4, guard 5, fire-state 6, overcharge 7,
/// unload 8, nuke/teleport/ferry 9, reclaim 10, repair 12). Farust-only
/// orders take the nearest FA slot family.
pub fn order_fa(kind: OrderKind) -> (&'static str, u8) {
    match kind {
        OrderKind::Move => ("move", 1),
        OrderKind::Attack => ("attack", 2),
        OrderKind::Patrol => ("patrol", 3),
        OrderKind::Stop => ("stop", 4),
        OrderKind::Assist => ("area-assist", 5),
        OrderKind::Guard => ("guard", 5),
        OrderKind::FireState => ("stand-ground", 6),
        OrderKind::Overcharge => ("overcharge", 7),
        OrderKind::ToggleShield => ("shield", 7),
        OrderKind::Unload => ("unload", 8),
        OrderKind::Load => ("load", 8),
        OrderKind::LaunchMissile => ("launch-nuke", 9),
        OrderKind::Teleport => ("teleport", 9),
        OrderKind::Ferry => ("ferry", 9),
        OrderKind::Reclaim => ("reclaim", 10),
        OrderKind::Deploy => ("deploy", 10),
        OrderKind::Repair => ("repair", 12),
        OrderKind::ToggleRepeat => ("production", 9),
        // SEB-6: farust-only order; slot 9 is the air-logistics family (ferry/teleport).
        OrderKind::ToggleRefuel => ("refuel", 9),
        OrderKind::PauseBuild => ("production", 9),
        OrderKind::AttackGround => ("attack", 2),
        OrderKind::Pause => ("stop", 4),
        OrderKind::Fog => ("intel", 8),
        OrderKind::Ai => ("production", 9),
        OrderKind::IdleEngineer => ("repair", 12),
        OrderKind::MutateA | OrderKind::MutateB => ("activate-weapon", 11),
        OrderKind::Gate => ("teleport", 9),
        OrderKind::Tether => ("intel", 8),
        OrderKind::Hardpoint0 | OrderKind::Hardpoint1 | OrderKind::Hardpoint2 => ("activate-weapon", 11),
        OrderKind::Scrap => ("reclaim", 10),
    }
}

/// Stable variant bits for [`mesh_icon`] (FNV-1a of the type id).
pub fn icon_variant(type_id: &str) -> u32 {
    let mut h = 0x811c9dc5u32;
    for b in type_id.bytes() {
        h = (h ^ u32::from(b)).wrapping_mul(0x01000193);
    }
    h
}

/// Atlas id of an order icon (`order:move`, …) in the bound HUD atlas.
pub fn order_icon_id_str(kind: OrderKind) -> &'static str {
    match kind {
        OrderKind::Move => "order:move",
        OrderKind::Attack | OrderKind::AttackGround => "order:attack",
        OrderKind::Patrol => "order:patrol",
        OrderKind::Stop | OrderKind::Pause => "order:stop",
        OrderKind::Assist => "order:area-assist",
        OrderKind::Guard => "order:guard",
        OrderKind::FireState => "order:stand-ground",
        OrderKind::Overcharge => "order:overcharge",
        OrderKind::ToggleShield => "order:shield",
        OrderKind::Unload => "order:unload",
        OrderKind::Load => "order:load",
        OrderKind::LaunchMissile => "order:launch-nuke",
        OrderKind::Teleport | OrderKind::Gate => "order:teleport",
        OrderKind::Ferry => "order:ferry",
        OrderKind::Reclaim | OrderKind::Scrap => "order:reclaim",
        OrderKind::Deploy => "order:deploy",
        OrderKind::Repair | OrderKind::IdleEngineer => "order:repair",
        OrderKind::ToggleRepeat | OrderKind::PauseBuild | OrderKind::Ai => "order:production",
        OrderKind::ToggleRefuel => "order:refuel",
        OrderKind::Fog | OrderKind::Tether => "order:intel",
        OrderKind::MutateA
        | OrderKind::MutateB
        | OrderKind::Hardpoint0
        | OrderKind::Hardpoint1
        | OrderKind::Hardpoint2 => "order:activate-weapon",
    }
}

// --- Phase 142b original pictograms (no-install fallback for order icons) ---

pub(crate) struct Pic {
    px: [u8; 48 * 48 * 4],
}
impl Pic {
    pub(crate) fn new() -> Self {
        Self { px: [0; 48 * 48 * 4] }
    }
    pub(crate) fn set(&mut self, x: i32, y: i32, c: [u8; 4]) {
        if (0..48).contains(&x) && (0..48).contains(&y) {
            let i = ((y * 48 + x) * 4) as usize;
            self.px[i..i + 4].copy_from_slice(&c);
        }
    }
    pub(crate) fn line(&mut self, mut a: (i32, i32), b: (i32, i32), c: [u8; 4], thick: i32) {
        let (dx, dy) = ((b.0 - a.0).abs(), -(b.1 - a.1).abs());
        let (sx, sy) = (if a.0 < b.0 { 1 } else { -1 }, if a.1 < b.1 { 1 } else { -1 });
        let mut err = dx + dy;
        loop {
            for ox in -thick..=thick {
                for oy in -thick..=thick {
                    if ox * ox + oy * oy <= thick * thick {
                        self.set(a.0 + ox, a.1 + oy, c);
                    }
                }
            }
            if a == b {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                a.0 += sx;
            }
            if e2 <= dx {
                err += dx;
                a.1 += sy;
            }
        }
    }
    pub(crate) fn circle(&mut self, cx: i32, cy: i32, r: i32, c: [u8; 4], thick: i32) {
        for a in 0..360i32 {
            let (s, co) = ((a as f32).to_radians().sin(), (a as f32).to_radians().cos());
            for rr in (r - thick)..=(r + thick) {
                self.set(cx + (co * rr as f32) as i32, cy + (s * rr as f32) as i32, c);
            }
        }
    }
    pub(crate) fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: [u8; 4], fill: bool) {
        for yy in y..y + h {
            for xx in x..x + w {
                if fill || xx == x || xx == x + w - 1 || yy == y || yy == y + h - 1 {
                    self.set(xx, yy, c);
                }
            }
        }
    }
    pub(crate) fn tri(&mut self, a: (i32, i32), b: (i32, i32), c: (i32, i32), col: [u8; 4]) {
        let edge = |p: (i32, i32), q: (i32, i32), r: (i32, i32)| (r.0 - p.0) * (q.1 - p.1) - (r.1 - p.1) * (q.0 - p.0);
        let (x0, x1) = (a.0.min(b.0).min(c.0), a.0.max(b.0).max(c.0));
        let (y0, y1) = (a.1.min(b.1).min(c.1), a.1.max(b.1).max(c.1));
        for y in y0..=y1 {
            for x in x0..=x1 {
                let p = (x, y);
                let (d1, d2, d3) = (edge(a, b, p), edge(b, c, p), edge(c, a, p));
                if (d1 >= 0 && d2 >= 0 && d3 >= 0) || (d1 <= 0 && d2 <= 0 && d3 <= 0) {
                    self.set(x, y, col);
                }
            }
        }
    }
    pub(crate) fn arrow(&mut self, from: (i32, i32), to: (i32, i32), c: [u8; 4]) {
        self.line(from, to, c, 1);
        let ang = (to.1 - from.1) as f32;
        let angx = (to.0 - from.0) as f32;
        let base = f32::atan2(ang, angx);
        for d in [2.6f32, -2.6] {
            let a = base + d;
            self.line(to, (to.0 + (a.cos() * 9.0) as i32, to.1 + (a.sin() * 9.0) as i32), c, 1);
        }
    }
    pub(crate) fn img(self) -> RgbaImage {
        RgbaImage { width: 48, height: 48, pixels: self.px.to_vec() }
    }
}

/// Phase 142b: an original 48×48 pictogram for `kind` (arrow, crosshair,
/// loop, square, shield, wrench, recycle, bolt, missile, …) — never letters.
pub fn order_pictogram(kind: OrderKind) -> RgbaImage {
    let w: [u8; 4] = [235, 240, 245, 255];
    let a: [u8; 4] = [120, 200, 255, 255];
    let g: [u8; 4] = [120, 255, 150, 255];
    let y: [u8; 4] = [255, 210, 90, 255];
    let r: [u8; 4] = [255, 120, 100, 255];
    let mut p = Pic::new();
    match kind {
        OrderKind::Move => p.arrow((10, 32), (36, 16), a),
        OrderKind::Attack | OrderKind::AttackGround => {
            p.circle(24, 24, 13, r, 1);
            p.line((24, 4), (24, 16), r, 1);
            p.line((24, 32), (24, 44), r, 1);
            p.line((4, 24), (16, 24), r, 1);
            p.line((32, 24), (44, 24), r, 1);
            p.set(24, 24, r);
        }
        OrderKind::Patrol => {
            p.circle(24, 24, 13, a, 1);
            p.tri((36, 12), (42, 20), (30, 20), a);
        }
        OrderKind::Stop | OrderKind::Pause => p.rect(14, 14, 20, 20, r, false),
        OrderKind::Guard => {
            p.line((24, 6), (38, 12), g, 1);
            p.line((38, 12), (38, 26), g, 1);
            p.line((38, 26), (24, 42), g, 1);
            p.line((24, 42), (10, 26), g, 1);
            p.line((10, 26), (10, 12), g, 1);
            p.line((10, 12), (24, 6), g, 1);
        }
        OrderKind::Assist => {
            p.arrow((8, 14), (22, 24), g);
            p.arrow((40, 14), (26, 24), g);
            p.circle(24, 30, 4, g, 1);
        }
        OrderKind::Repair | OrderKind::IdleEngineer => {
            p.line((14, 34), (32, 16), y, 2);
            p.circle(35, 13, 6, y, 1);
            p.line((31, 17), (38, 10), [0, 0, 0, 0], 1);
        }
        OrderKind::Reclaim | OrderKind::Scrap => {
            p.circle(24, 18, 9, y, 1);
            p.tri((31, 10), (38, 16), (27, 17), y);
            p.circle(24, 32, 9, y, 1);
            p.tri((17, 40), (10, 34), (21, 33), y);
        }
        OrderKind::Load => {
            p.arrow((24, 6), (24, 28), a);
            p.line((10, 32), (38, 32), w, 1);
            p.line((10, 32), (14, 40), w, 1);
            p.line((38, 32), (34, 40), w, 1);
            p.line((14, 40), (34, 40), w, 1);
        }
        OrderKind::Unload => {
            p.arrow((24, 30), (24, 8), a);
            p.line((10, 36), (38, 36), w, 1);
            p.line((10, 36), (14, 44), w, 1);
            p.line((38, 36), (34, 44), w, 1);
        }
        OrderKind::Overcharge => {
            p.tri((26, 4), (14, 26), (22, 26), y);
            p.tri((22, 26), (18, 44), (34, 20), y);
            p.tri((34, 20), (26, 20), (22, 26), y);
        }
        OrderKind::LaunchMissile => {
            p.rect(20, 8, 8, 22, r, false);
            p.tri((20, 8), (28, 8), (24, 2), r);
            p.tri((20, 30), (16, 40), (20, 38), y);
            p.tri((28, 30), (32, 40), (28, 38), y);
        }
        OrderKind::ToggleShield => {
            p.circle(24, 26, 15, a, 1);
            p.line((9, 26), (39, 26), a, 1);
        }
        OrderKind::ToggleRefuel => {
            // SEB-6: fuel droplet (amber, like the unit-view fuel bar).
            p.circle(24, 30, 10, y, 1);
            p.tri((24, 6), (15, 25), (33, 25), y);
        }
        OrderKind::Teleport | OrderKind::Gate => {
            p.circle(24, 24, 14, [200, 150, 255, 255], 1);
            p.circle(24, 24, 7, [200, 150, 255, 255], 1);
            p.set(24, 24, w);
        }
        OrderKind::Ferry => {
            p.arrow((8, 36), (36, 12), a);
            p.circle(10, 38, 3, w, 1);
            p.circle(38, 10, 3, w, 1);
        }
        OrderKind::FireState => {
            p.tri((24, 6), (14, 30), (34, 30), r);
            p.tri((24, 20), (18, 40), (30, 40), y);
        }
        OrderKind::PauseBuild => {
            p.rect(16, 12, 6, 24, w, true);
            p.rect(26, 12, 6, 24, w, true);
        }
        OrderKind::ToggleRepeat => {
            p.circle(24, 24, 12, g, 1);
            p.tri((35, 14), (41, 22), (29, 21), g);
            p.tri((13, 34), (7, 26), (19, 27), g);
        }
        OrderKind::Fog => {
            p.circle(24, 24, 12, w, 1);
            p.circle(24, 24, 4, w, 1);
            p.line((12, 36), (36, 12), r, 1);
        }
        OrderKind::Ai => {
            p.rect(14, 14, 20, 20, a, false);
            for k in 0..3 {
                p.line((18 + k * 6, 14), (18 + k * 6, 8), a, 0);
                p.line((18 + k * 6, 34), (18 + k * 6, 40), a, 0);
            }
        }
        OrderKind::MutateA => {
            p.arrow((24, 38), (14, 12), y);
            p.arrow((24, 38), (34, 12), y);
        }
        OrderKind::MutateB => {
            p.arrow((24, 10), (14, 36), y);
            p.arrow((24, 10), (34, 36), y);
        }
        OrderKind::Tether => {
            p.circle(16, 24, 7, a, 1);
            p.circle(32, 24, 7, a, 1);
        }
        OrderKind::Deploy => {
            p.arrow((24, 6), (24, 30), g);
            p.line((8, 38), (40, 38), w, 1);
            p.line((16, 30), (24, 38), g, 1);
            p.line((32, 30), (24, 38), g, 1);
        }
        OrderKind::Hardpoint0 | OrderKind::Hardpoint1 | OrderKind::Hardpoint2 => {
            for yy in [14, 24, 34] {
                for xx in [14, 24, 34] {
                    p.circle(xx, yy, 3, y, 1);
                }
            }
        }
    }
    p.img()
}

/// Phase 142b: order icons for the HUD atlas — FA's
/// `orders/<stem>_btn_up.dds` from the install when available, the
/// original pictogram otherwise. One `(atlas id, 64×64 image)` per kind.
pub fn order_icons(game_dir: Option<&Path>) -> Vec<(String, RgbaImage)> {
    let mut fa: std::collections::HashMap<String, RgbaImage> = std::collections::HashMap::new();
    if let Some(dir) = game_dir {
        let stems: std::collections::HashSet<&str> = ORDER_KINDS.iter().map(|k| order_fa(*k).0).collect();
        let scd = crate::scd::gamedata_dir(dir).join("textures.scd");
        let files = crate::scd::read_scd_matching(&scd, |name| {
            let l = name.to_ascii_lowercase();
            stems.iter().any(|s| l.ends_with(&format!("game/orders/{s}_btn_up.dds")))
        });
        if let Ok(files) = files {
            for (name, bytes) in files {
                let l = name.to_ascii_lowercase();
                if let Some(stem) = stems.iter().find(|s| l.ends_with(&format!("game/orders/{s}_btn_up.dds")))
                    && let Ok(img) = decode_dds_rgba8(&bytes)
                {
                    fa.insert(stem.to_string(), resize_rgba_bilinear(&img, ICON_CELL as u32, ICON_CELL as u32));
                }
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    ORDER_KINDS
        .iter()
        .filter_map(|k| {
            let stem = order_fa(*k).0;
            if !seen.insert(stem) {
                return None;
            }
            let img = fa
                .get(stem)
                .cloned()
                .unwrap_or_else(|| resize_rgba_bilinear(&order_pictogram(*k), ICON_CELL as u32, ICON_CELL as u32));
            Some((format!("order:{stem}"), img))
        })
        .collect()
}

/// Phase 172: top-bar, idle-counter and alert-feed icons for the HUD atlas —
/// FA textures from `textures.scd` when present, crisp original pictograms
/// otherwise (so the HUD works identically under `FA_PATH=/nonexistent`).
pub fn hud_top_icons(game_dir: Option<&Path>) -> Vec<(String, RgbaImage)> {
    const FA_SPECS: &[(&str, &str)] = &[
        ("hud:mass", "common/game/resources/mass_btn_up.dds"),
        ("hud:energy", "common/game/resources/energy_btn_up.dds"),
        ("hud:time", "common/game/unit_view_icons/time.dds"),
        ("hud:units", "common/dialogs/score-overlay/tank_bmp.dds"),
        ("hud:alert_stall", "uef/game/resource-panel/alert-caution_bmp.dds"),
        ("hud:alert_attack", "uef/game/resource-panel/alert-icon_bmp.dds"),
    ];
    let mut fa: std::collections::HashMap<&'static str, RgbaImage> = std::collections::HashMap::new();
    if let Some(dir) = game_dir {
        let scd = crate::scd::gamedata_dir(dir).join("textures.scd");
        if let Ok(files) = crate::scd::read_scd_matching(&scd, |name| {
            let l = name.to_ascii_lowercase();
            FA_SPECS.iter().any(|(_, suffix)| l.ends_with(suffix))
        }) {
            for (name, bytes) in files {
                let l = name.to_ascii_lowercase();
                if let Some((id, _)) = FA_SPECS.iter().find(|(_, suffix)| l.ends_with(suffix))
                    && let Ok(img) = decode_dds_rgba8(&bytes)
                {
                    fa.insert(*id, resize_rgba_bilinear(&img, ICON_CELL as u32, ICON_CELL as u32));
                }
            }
        }
    }
    let all_ids = [
        "hud:mass",
        "hud:energy",
        "hud:time",
        "hud:units",
        "hud:idle_eng",
        "hud:idle_fac",
        "hud:alert_attack",
        "hud:alert_acu",
        "hud:alert_loss",
        "hud:alert_exp",
        "hud:alert_stall",
        "hud:alert_obj",
    ];
    all_ids
        .into_iter()
        .map(|id| {
            let img = fa
                .remove(id)
                .unwrap_or_else(|| resize_rgba_bilinear(&hud_top_pictogram(id), ICON_CELL as u32, ICON_CELL as u32));
            (id.to_string(), img)
        })
        .collect()
}

/// Original 48×48 fallback pictogram for a Phase 172 top-bar / alert icon.
pub fn hud_top_pictogram(id: &str) -> RgbaImage {
    let g: [u8; 4] = [130, 235, 110, 255];
    let gd: [u8; 4] = [70, 165, 65, 255];
    let y: [u8; 4] = [255, 212, 48, 255];
    let c: [u8; 4] = [65, 220, 255, 255];
    let o: [u8; 4] = [255, 165, 45, 255];
    let r: [u8; 4] = [255, 82, 72, 255];
    let m: [u8; 4] = [245, 80, 235, 255];
    let w: [u8; 4] = [235, 244, 252, 255];
    let mut p = Pic::new();
    match id {
        "hud:mass" => {
            // Faceted mass crystal / ingot
            p.tri((24, 6), (40, 20), (24, 24), g);
            p.tri((24, 6), (8, 20), (24, 24), gd);
            p.tri((8, 20), (40, 20), (24, 42), g);
            p.line((24, 6), (40, 20), w, 1);
            p.line((40, 20), (24, 42), w, 1);
            p.line((24, 42), (8, 20), w, 1);
            p.line((8, 20), (24, 6), w, 1);
        }
        "hud:energy" => {
            // Crisp lightning bolt
            p.tri((28, 4), (11, 26), (25, 26), y);
            p.tri((23, 22), (37, 22), (19, 44), y);
            p.line((28, 5), (12, 25), w, 1);
            p.line((36, 23), (20, 43), w, 1);
        }
        "hud:time" => {
            p.circle(24, 24, 16, c, 2);
            p.line((24, 24), (24, 13), w, 1);
            p.line((24, 24), (33, 28), c, 1);
        }
        "hud:units" => {
            // Compact tank silhouette (FA score-overlay tank_bmp fallback)
            p.rect(8, 24, 32, 12, o, true);
            p.rect(14, 16, 16, 10, o, true);
            p.line((28, 20), (42, 17), w, 2);
            p.rect(10, 36, 28, 4, w, true);
        }
        "hud:idle_eng" => {
            // Engineer wrench + chevron
            p.circle(16, 16, 7, c, 2);
            p.line((21, 21), (37, 37), c, 3);
            p.line((10, 10), (15, 15), [10, 16, 24, 255], 2);
            p.line((33, 39), (39, 33), w, 1);
        }
        "hud:idle_fac" => {
            // Factory sawtooth roof + bay
            p.rect(8, 22, 32, 18, y, true);
            p.tri((8, 22), (18, 10), (18, 22), y);
            p.tri((18, 22), (29, 10), (29, 22), y);
            p.tri((29, 22), (40, 10), (40, 22), y);
            p.rect(18, 28, 12, 12, [14, 20, 28, 255], true);
            p.rect(8, 22, 32, 18, w, false);
        }
        "hud:alert_attack" => {
            p.circle(24, 24, 14, r, 2);
            p.line((24, 4), (24, 15), r, 2);
            p.line((24, 33), (24, 44), r, 2);
            p.line((4, 24), (15, 24), r, 2);
            p.line((33, 24), (44, 24), r, 2);
            p.rect(21, 21, 6, 6, w, true);
        }
        "hud:alert_acu" => {
            // Shield / crest with alert exclamation
            p.tri((24, 5), (41, 14), (24, 43), r);
            p.tri((24, 5), (7, 14), (24, 43), r);
            p.rect(22, 13, 4, 14, w, true);
            p.rect(22, 31, 4, 4, w, true);
        }
        "hud:alert_loss" => {
            p.line((10, 10), (38, 38), o, 3);
            p.line((38, 10), (10, 38), o, 3);
            p.circle(24, 24, 17, r, 1);
        }
        "hud:alert_exp" => {
            // Diamond experimental marker with exclamation
            p.tri((24, 4), (43, 24), (24, 44), m);
            p.tri((24, 4), (5, 24), (24, 44), m);
            p.rect(22, 13, 4, 13, w, true);
            p.rect(22, 30, 4, 4, w, true);
        }
        "hud:alert_stall" => {
            // Warning triangle
            p.tri((24, 6), (42, 40), (6, 40), y);
            p.rect(22, 16, 4, 13, [20, 14, 10, 255], true);
            p.rect(22, 32, 4, 4, [20, 14, 10, 255], true);
        }
        _ => {
            // Objective star/diamond
            p.tri((24, 6), (38, 24), (24, 42), y);
            p.tri((24, 6), (10, 24), (24, 42), y);
            p.circle(24, 24, 6, w, 2);
        }
    }
    p.img()
}

/// Phase 142b: a distinct icon rendered from a unit mesh's own geometry:
/// top-down silhouette shaded by height, role glyph badge top-right and
/// tech bars bottom-left (like FA's build icons). Two different meshes
/// give different silhouettes.
pub fn mesh_icon(
    positions: &[[f32; 3]],
    indices: &[u32],
    tint: [f32; 4],
    spec: crate::strategic_icons::IconSpec,
    footprint: (f32, f32),
    weapons: u8,
    variant: u32,
) -> RgbaImage {
    let n = 64usize;
    let mut pixels = vec![0u8; n * n * 4];
    let set = |pixels: &mut Vec<u8>, x: i32, y: i32, c: [u8; 4]| {
        if (0..64).contains(&x) && (0..64).contains(&y) {
            let i = (y as usize * n + x as usize) * 4;
            pixels[i..i + 4].copy_from_slice(&c);
        }
    };
    if positions.len() >= 3 {
        let (mut x0, mut x1, mut y0, mut y1, mut z0, mut z1) =
            (f32::MAX, f32::MIN, f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for p in positions {
            x0 = x0.min(p[0]);
            x1 = x1.max(p[0]);
            y0 = y0.min(p[1]);
            y1 = y1.max(p[1]);
            z0 = z0.min(p[2]);
            z1 = z1.max(p[2]);
        }
        let (sx, sz, sy) = ((x1 - x0).max(1e-3), (z1 - z0).max(1e-3), (y1 - y0).max(1e-3));
        // Aspect-preserving top-down projection (a long hull stays long).
        let k = 52.0 / sx.max(sz);
        let proj =
            |p: [f32; 3]| (32.0 + (p[0] - (x0 + x1) * 0.5) * k, 30.0 + (p[2] - (z0 + z1) * 0.5) * k, (p[1] - y0) / sy);
        for t in indices.as_chunks::<3>().0 {
            let (a, b, c) = (positions[t[0] as usize], positions[t[1] as usize], positions[t[2] as usize]);
            let (pa, pb, pc) = (proj(a), proj(b), proj(c));
            let shade = 0.62 + 0.38 * ((pa.2 + pb.2 + pc.2) / 3.0);
            let col = [
                (tint[0] * 255.0 * shade) as u8,
                (tint[1] * 255.0 * shade) as u8,
                (tint[2] * 255.0 * shade) as u8,
                255,
            ];
            let edge =
                |p: (f32, f32), q: (f32, f32), r: (f32, f32)| (r.0 - p.0) * (q.1 - p.1) - (r.1 - p.1) * (q.0 - p.0);
            let (xa, xb) = (pa.0.min(pb.0).min(pc.0) as i32, pa.0.max(pb.0).max(pc.0) as i32);
            let (ya, yb) = (pa.1.min(pb.1).min(pc.1) as i32, pa.1.max(pb.1).max(pc.1) as i32);
            for yy in ya.clamp(0, 63)..=yb.clamp(0, 63) {
                for xx in xa.clamp(0, 63)..=xb.clamp(0, 63) {
                    let r = (xx as f32, yy as f32);
                    let (d1, d2, d3) = (
                        edge((pa.0, pa.1), (pb.0, pb.1), r),
                        edge((pb.0, pb.1), (pc.0, pc.1), r),
                        edge((pc.0, pc.1), (pa.0, pa.1), r),
                    );
                    if (d1 >= 0.0 && d2 >= 0.0 && d3 >= 0.0) || (d1 <= 0.0 && d2 <= 0.0 && d3 <= 0.0) {
                        set(&mut pixels, xx, yy, col);
                    }
                }
            }
        }
    }
    // Tech bars (bottom-left, white), as on FA build icons.
    for k in 0..spec.tier.min(3) as usize {
        for yy in 56..60 {
            for xx in (4 + k * 8)..(9 + k * 8) {
                set(&mut pixels, xx as i32, yy, [255, 255, 255, 255]);
            }
        }
    }
    // Role badge (top-right): the Phase 141 glyph bitmap in white on a plate.
    for yy in 3..17 {
        for xx in 47..61 {
            set(&mut pixels, xx, yy, [18, 22, 30, 230]);
        }
    }
    for (row, line) in spec.glyph.bitmap().iter().enumerate() {
        for (col, ch) in line.chars().enumerate() {
            if ch == '#' {
                for dy in 0..2 {
                    for dx in 0..2 {
                        set(&mut pixels, 49 + col as i32 * 2 + dx, 5 + row as i32 * 2 + dy, [255, 255, 255, 255]);
                    }
                }
            }
        }
    }
    // Variant stripe (bottom-centre): a stable 6-bit mark from the unit's
    // blueprint identity, so even reskins of one hull stay tellable apart.
    for k in 0..6 {
        let on = (variant >> k) & 1 == 1;
        for yy in 57..61 {
            for xx in (24 + k * 6)..(28 + k * 6) {
                set(&mut pixels, xx, yy, if on { [255, 255, 255, 255] } else { [40, 46, 56, 255] });
            }
        }
    }
    // Footprint frame + weapon pips: units sharing one hull in the content
    // pack still differ by their blueprint footprint and armament.
    let fw = (footprint.0.max(0.4) * 3.0).min(18.0) as i32;
    let fh = (footprint.1.max(0.4) * 3.0).min(18.0) as i32;
    for xx in 2..(2 + fw) {
        set(&mut pixels, xx, 61, [160, 170, 180, 255]);
        set(&mut pixels, xx, 61 - fh.min(8), [160, 170, 180, 255]);
    }
    for k in 0..weapons.min(6) as i32 {
        for yy in 3..6 {
            for xx in (3 + k * 5)..(6 + k * 5) {
                set(&mut pixels, xx, yy, [255, 180, 90, 255]);
            }
        }
    }
    // Domain marker (bottom-right): shape-specific pixel pattern, so two
    // units sharing a hull (e.g. a land crawler and its naval barge
    // variant) still get different icons.
    let shape_rows: &[&str] = match spec.shape {
        crate::strategic_icons::Shape::Ship | crate::strategic_icons::Shape::Sub => &[".#.", "###", ".#."],
        crate::strategic_icons::Shape::Fighter
        | crate::strategic_icons::Shape::Bomber
        | crate::strategic_icons::Shape::Gunship => &["..#..", ".###.", "#####"],
        crate::strategic_icons::Shape::Factory | crate::strategic_icons::Shape::Structure => {
            &["#####", "#...#", "#####"]
        }
        crate::strategic_icons::Shape::Commander | crate::strategic_icons::Shape::Experimental => {
            &["#...#", ".#.#.", "..#.."]
        }
        _ => &[".###.", "#...#", ".###."],
    };
    for (row, line) in shape_rows.iter().enumerate() {
        for (col, ch) in line.chars().enumerate() {
            if ch == '#' {
                set(&mut pixels, 50 + col as i32, 54 + row as i32, [255, 220, 120, 255]);
            }
        }
    }
    RgbaImage { width: n as u32, height: n as u32, pixels }
}

/// Phase 142b: append `extra` icons to a packed atlas (rebuilt with more
/// rows; ids keep their cells in order, so existing UVs stay valid).
pub fn extend_atlas(base: (RgbaImage, Vec<String>), extra: Vec<(String, RgbaImage)>) -> (RgbaImage, Vec<String>) {
    let (img, mut ids) = base;
    let mut cells: Vec<RgbaImage> = Vec::with_capacity(ids.len() + extra.len());
    // Recover base cells.
    for (slot, _) in ids.iter().enumerate() {
        let (cx, cy) = ((slot % ICON_COLS) * ICON_CELL, (slot / ICON_COLS) * ICON_CELL);
        let mut px = vec![0u8; ICON_CELL * ICON_CELL * 4];
        for y in 0..ICON_CELL {
            let src = (((cy + y) * img.width as usize) + cx) * 4;
            px[y * ICON_CELL * 4..(y + 1) * ICON_CELL * 4].copy_from_slice(&img.pixels[src..src + ICON_CELL * 4]);
        }
        cells.push(RgbaImage { width: ICON_CELL as u32, height: ICON_CELL as u32, pixels: px });
    }
    for (id, im) in extra {
        if !ids.contains(&id) {
            ids.push(id);
            cells.push(resize_rgba_bilinear(&im, ICON_CELL as u32, ICON_CELL as u32));
        }
    }
    let rows = cells.len().div_ceil(ICON_COLS).max(1);
    let (tw, th) = (ICON_COLS * ICON_CELL, rows * ICON_CELL);
    let mut pixels = vec![0u8; tw * th * 4];
    for (slot, cell) in cells.iter().enumerate() {
        let (cx, cy) = ((slot % ICON_COLS) * ICON_CELL, (slot / ICON_COLS) * ICON_CELL);
        for y in 0..ICON_CELL {
            let dst = (((cy + y) * tw) + cx) * 4;
            pixels[dst..dst + ICON_CELL * 4].copy_from_slice(&cell.pixels[y * ICON_CELL * 4..(y + 1) * ICON_CELL * 4]);
        }
    }
    (RgbaImage { width: tw as u32, height: th as u32, pixels }, ids)
}

/// UV rect `[u0, v0, u1, v1]` of `unit_type` in the bound atlas (`O(1)`, zero-alloc for ASCII).
pub fn icon_uv(unit_type: &str) -> Option<[f32; 4]> {
    let a = match THREAD_ATLAS.with(|t| t.borrow().clone()) {
        Some(own) => own?,
        None => ATLAS.read().ok()?.clone()?,
    };
    if unit_type.len() <= 64 && unit_type.is_ascii() {
        let mut buf = [0u8; 64];
        for (dst, &b) in buf.iter_mut().zip(unit_type.as_bytes()) {
            *dst = b.to_ascii_lowercase();
        }
        let key = std::str::from_utf8(&buf[..unit_type.len()]).ok()?;
        a.uv_map.get(key).copied()
    } else {
        a.uv_map.get(&unit_type.to_ascii_lowercase()).copied()
    }
}

// ---------------------------------------------------------------------------
// PlaySession glue
// ---------------------------------------------------------------------------

/// Engineering tech level of a builder unit (commanders: enhancement suite).
fn builder_tier(u: &crate::skirmish::Unit) -> u8 {
    if u.role == Role::Commander { u.enh.engineering_tier.max(1) } else { u.tier.clamp(1, 3) }
}

impl PlaySession {
    pub(crate) fn human_faction(&self) -> Option<usize> {
        self.world.army(self.human_army).map(|a| a.faction)
    }

    /// Selected own builders (commanders / engineers) not aboard a transport.
    pub fn selected_builders(&self) -> Vec<UnitId> {
        self.selected
            .iter()
            .copied()
            .filter(|id| {
                self.world
                    .unit(*id)
                    .is_some_and(|u| u.army == self.human_army && u.role.is_builder() && u.carried_by.is_none())
            })
            .collect()
    }

    /// The command card for the current selection.
    pub fn card_model(&self) -> CardModel {
        let Some(fi) = self.human_faction() else {
            return CardModel::empty();
        };
        let cat = self.world.catalog();
        let builders: Vec<&crate::skirmish::Unit> =
            self.selected_builders().into_iter().filter_map(|id| self.world.unit(id)).collect();
        let (all, source) = if !builders.is_empty() {
            (construction_options_for_units(cat, fi, &builders), CardSource::Construction)
        } else {
            let facs: Vec<&crate::skirmish::Unit> =
                self.selected_factories().into_iter().filter_map(|id| self.world.unit(id)).collect();
            if facs.is_empty() {
                return CardModel::empty();
            }
            (production_options_for_units(cat, fi, &facs), CardSource::Production)
        };
        CardModel::build(all, source, self.ui.card_tab, self.ui.card_group, self.ui.card_page)
    }

    /// Build rate used for tooltips (best selected builder / factory).
    pub fn card_build_rate(&self) -> i64 {
        self.selected
            .iter()
            .filter_map(|id| self.world.unit(*id))
            .filter(|u| u.army == self.human_army && (self.world.is_constructor(u) || self.world.is_producer(u)))
            .map(|u| {
                let base = self.world.catalog().get(&u.type_id).map(|t| t.build_rate).unwrap_or(0);
                if u.enh.build_rate > 0 { u.enh.build_rate } else { base }
            })
            .max()
            .unwrap_or(0)
    }

    /// Queued + in-progress count of `unit_type` over the selected factories.
    pub fn queued_count(&self, unit_type: &str) -> u32 {
        self.selected_factories()
            .iter()
            .filter_map(|id| self.world.unit(*id))
            .map(|u| {
                u.production.iter().filter(|t| *t == unit_type).count() as u32
                    + u32::from(u.build.as_ref().is_some_and(|j| j.unit_type == unit_type))
            })
            .sum()
    }

    /// Whether the card is populated (card grid hotkeys apply).
    pub fn card_active(&self) -> bool {
        !self.is_replay() && self.card_model().source.is_some()
    }

    pub fn set_card_tab(&mut self, tab: u8) {
        self.ui.card_tab = tab.clamp(1, 4);
        self.ui.card_group = None;
        self.ui.card_page = 0;
    }

    pub fn cycle_card_tab(&mut self) {
        let m = self.card_model();
        if m.source.is_some() {
            self.set_card_tab(m.next_tab());
            self.status_banner = format!("Command card: {}", tab_label(self.ui.card_tab));
        }
    }

    pub fn set_card_group(&mut self, idx: u8) {
        let m = self.card_model();
        self.ui.card_group = m.groups.get(idx as usize).copied();
        // Keep the effective tab so a fallback tab does not jump back.
        self.ui.card_tab = m.tab;
        self.ui.card_page = 0;
    }

    pub fn next_card_page(&mut self) {
        let m = self.card_model();
        self.ui.card_tab = m.tab;
        self.ui.card_group = m.group;
        self.ui.card_page = (m.page + 1) % m.pages.max(1);
    }

    /// Activates card entry `idx` of the current page. Construction: enter placement mode.
    /// Production: queue (`shift` = ×5) or, with `remove`, dequeue one (`shift` = 5).
    pub fn trigger_card_item(&mut self, idx: usize, shift: bool, remove: bool) {
        let m = self.card_model();
        let Some(item) = m.page_items().get(idx).cloned() else {
            return;
        };
        match m.source {
            Some(CardSource::Construction) => {
                if remove {
                    if self.build_mode.as_deref() == Some(item.unit_type.as_str()) {
                        self.build_mode = None;
                    }
                    return;
                }
                self.enter_build_mode(&item.unit_type);
            }
            Some(CardSource::Production) => {
                let count = if shift { 5 } else { 1 };
                if remove {
                    self.cancel_production(&item.unit_type, count);
                } else {
                    self.queue_production(&item.unit_type, count);
                }
            }
            None => {}
        }
    }

    /// Placement mode for structure `unit_type` (existing ghost / drag-line flow).
    pub fn enter_build_mode(&mut self, unit_type: &str) {
        self.attack_move_mode = false;
        self.ui.unload_mode = false;
        self.ui.order_mode = None;
        self.build_mode = Some(unit_type.to_string());
        let name = self
            .world
            .catalog()
            .get(unit_type)
            .map(|t| t.name.trim().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| unit_type.to_string());
        self.status_banner = format!("Place {name} (LMB place/ring, drag = row, Shift queue, RMB cancel)");
    }

    /// Queues `count` × `unit_type` on every selected factory able to build it.
    pub fn queue_production(&mut self, unit_type: &str, count: u32) {
        let Some(fi) = self.human_faction() else {
            return;
        };
        let cat = self.world.catalog();
        let Some(t) = cat.get(unit_type).cloned() else {
            return;
        };
        let facs: Vec<UnitId> = self
            .selected_factories()
            .into_iter()
            .filter(|id| self.world.unit(*id).is_some_and(|u| unit_can_produce(cat, fi, u, &t)))
            .collect();
        if facs.is_empty() {
            self.status_banner = format!("No selected factory can build {unit_type}");
            return;
        }
        for f in &facs {
            self.issue_local(Command::Produce { factory: *f, unit_type: unit_type.to_string(), count });
        }
        self.status_banner = format!("Queued {count}x {} on {} factory(s)", t.name.trim(), facs.len());
    }

    /// Removes `count` × `unit_type` from every selected factory queue holding it.
    pub fn cancel_production(&mut self, unit_type: &str, count: u32) {
        let facs: Vec<UnitId> = self
            .selected_factories()
            .into_iter()
            .filter(|id| {
                self.world.unit(*id).is_some_and(|u| {
                    u.production.iter().any(|t| t == unit_type)
                        || u.build.as_ref().is_some_and(|j| j.unit_type == unit_type)
                })
            })
            .collect();
        for f in &facs {
            self.issue_local(Command::CancelProduce { factory: *f, unit_type: unit_type.to_string(), count });
        }
        if !facs.is_empty() {
            self.status_banner = format!("Removed {count}x {unit_type} from queue");
        }
    }

    /// Primary selected factory (first with a queue, else first) for the queue panel.
    pub fn queue_panel_unit(&self) -> Option<UnitId> {
        let mut first_fac = None;
        for &id in &self.selected {
            let Some(u) = self.world.unit(id) else { continue };
            if u.army == self.human_army && self.world.is_producer(u) {
                if u.build.is_some() || !u.production.is_empty() {
                    return Some(id);
                }
                if first_fac.is_none() {
                    first_fac = Some(id);
                }
            }
        }
        first_fac
    }

    /// Queue entries of the queue-panel factory.
    pub fn queue_panel_entries(&self) -> Vec<QueueEntry> {
        let Some(u) = self.queue_panel_unit().and_then(|id| self.world.unit(id)) else {
            return Vec::new();
        };
        let upgrading = matches!(u.orders.front(), Some(UnitOrder::Upgrade(_)));
        let active = u.build.as_ref().filter(|_| !upgrading).map(|j| (j.unit_type.as_str(), j.progress_permille()));
        queue_entries(active, u.production.iter())
    }

    /// Click on queue entry `idx`: remove 1 / Shift 5 / Ctrl 50 of that type.
    pub fn trigger_queue_cancel(&mut self, idx: usize, shift: bool) {
        let Some(e) = self.queue_panel_entries().get(idx).cloned() else {
            return;
        };
        let Some(f) = self.queue_panel_unit() else {
            return;
        };
        let count = crate::interaction173::modifier_count(shift, self.ui.ctrl_held);
        self.issue_local(Command::CancelProduce { factory: f, unit_type: e.unit_type.clone(), count });
        self.status_banner = format!("Cancelled {count}x {}", e.unit_type);
    }

    /// `(target type, units)` of the upgrade button: selected own units sharing the first
    /// upgradable type (mex, factories, …), not already upgrading.
    pub fn upgrade_target(&self) -> Option<(String, Vec<UnitId>)> {
        let cat = self.world.catalog();
        let mut last_checked: Option<&str> = None;
        let first = self.selected.iter().filter_map(|id| self.world.unit(*id)).find(|u| {
            if u.army != self.human_army {
                return false;
            }
            if last_checked == Some(u.type_id.as_str()) {
                return false;
            }
            let ok = cat.get(&u.type_id).and_then(|t| t.upgrades_to.as_ref()).is_some_and(|x| cat.get(x).is_some());
            if !ok {
                last_checked = Some(u.type_id.as_str());
            }
            ok
        })?;
        let target = cat.get(&first.type_id)?.upgrades_to.clone()?;
        let target = cat.types.keys().find(|k| k.eq_ignore_ascii_case(&target)).cloned().unwrap_or(target);
        let units: Vec<UnitId> = self
            .selected
            .iter()
            .filter_map(|id| self.world.unit(*id))
            .filter(|u| u.army == self.human_army && u.type_id == first.type_id && u.carried_by.is_none())
            .map(|u| u.id)
            .collect();
        Some((target, units))
    }

    /// Upgrade progress (per-mille) of the first selected unit currently upgrading.
    pub fn upgrade_progress(&self) -> Option<(String, i64)> {
        self.selected.iter().filter_map(|id| self.world.unit(*id)).find_map(|u| match u.orders.front() {
            Some(UnitOrder::Upgrade(t)) if u.army == self.human_army => {
                Some((t.clone(), u.build.as_ref().map(|j| j.progress_permille()).unwrap_or(0)))
            }
            _ => None,
        })
    }

    /// Rules 63 (#123): why the upgrade button is off, when it is.
    pub fn upgrade_restricted(&self) -> bool {
        self.upgrade_target().is_some_and(|(t, _)| self.world.is_build_restricted(self.human_army, &t))
    }

    pub fn trigger_upgrade(&mut self) {
        let Some((target, units)) = self.upgrade_target() else {
            self.status_banner = "Nothing upgradable selected".to_string();
            return;
        };
        if self.world.is_build_restricted(self.human_army, &target) {
            self.status_banner = format!("Cannot upgrade to {target}: build-restricted");
            return;
        }
        let n = units.len();
        for u in units {
            self.issue_local(Command::Upgrade { unit: u, target_type: target.clone() });
        }
        self.status_banner = format!("Upgrading {n} unit(s) to {target}");
    }

    /// `(unit, rows)` of the enhancement panel: first selected own unit with enhancements.
    pub fn enhancement_panel(&self) -> Option<(UnitId, Vec<EnhRow>)> {
        let cat = self.world.catalog();
        let mut last_miss: Option<&str> = None;
        let u = self.selected.iter().filter_map(|id| self.world.unit(*id)).find(|u| {
            if u.army != self.human_army {
                return false;
            }
            if last_miss == Some(u.type_id.as_str()) {
                return false;
            }
            let ok = cat.get(&u.type_id).is_some_and(|t| t.ext.enhancements.iter().any(|e| !e.is_removal()));
            if !ok {
                last_miss = Some(u.type_id.as_str());
            }
            ok
        })?;
        let specs = &cat.get(&u.type_id)?.ext.enhancements;
        let active = match (u.orders.front(), u.build.as_ref()) {
            (Some(UnitOrder::Enhance(n)), Some(j)) if j.unit_type == *n => Some((n.as_str(), j.progress_permille())),
            (Some(UnitOrder::Enhance(n)), None) => Some((n.as_str(), 0)),
            _ => None,
        };
        Some((u.id, enhancement_rows(specs, &u.enh.installed, active)))
    }

    /// Phase 100: click on an enhancement row queues it (with whatever it needs first, FAF
    /// style); the queue sends it when the unit is free.
    pub fn trigger_enhance_row(&mut self, idx: usize) {
        let Some((unit, rows)) = self.enhancement_panel() else {
            return;
        };
        let Some(row) = rows.get(idx) else {
            return;
        };
        match row.state {
            EnhState::Installed => self.ui_error(format!("{} already installed", row.display)),
            EnhState::InProgress(p) => self.status_banner = format!("{} in progress ({}%)", row.display, p / 10),
            EnhState::Available | EnhState::Locked => {
                if self.ui.enh_queue.position(unit, &row.name).is_some() {
                    self.ui_error(format!("{} is already queued", row.display));
                } else {
                    self.queue_enhancement(unit, &row.name);
                }
            }
        }
    }

    /// Phase 100: RMB on an enhancement row cancels it when queued or being installed.
    pub fn cancel_enhance_row(&mut self, idx: usize) {
        let Some((unit, rows)) = self.enhancement_panel() else {
            return;
        };
        let Some(row) = rows.get(idx) else {
            return;
        };
        match self.ui.enh_queue.position(unit, &row.name) {
            Some(pos) => self.cancel_enhancement(unit, pos - 1),
            None if matches!(row.state, EnhState::InProgress(_)) => {
                self.issue_local(Command::Stop { units: vec![unit] });
                self.status_banner = format!("Cancelled {}", row.display);
            }
            None => self.ui_error(format!("{} is not queued", row.display)),
        }
    }

    // ----- orders -------------------------------------------------------------

    /// The active targeting mode (derived from the legacy attack-move / unload flags).
    pub fn current_order_mode(&self) -> Option<OrderKind> {
        if self.attack_move_mode {
            Some(OrderKind::Attack)
        } else if self.ui.unload_mode {
            Some(OrderKind::Unload)
        } else {
            self.ui.order_mode
        }
    }

    pub fn clear_order_mode(&mut self) {
        self.attack_move_mode = false;
        self.ui.unload_mode = false;
        self.ui.order_mode = None;
        self.ui.ferry_from = None;
        self.ui.template_mode = None;
    }

    fn selected_with(&self, pred: impl Fn(&crate::skirmish::Unit) -> bool) -> Vec<UnitId> {
        self.selected
            .iter()
            .copied()
            .filter(|id| {
                self.world.unit(*id).is_some_and(|u| u.army == self.human_army && u.carried_by.is_none() && pred(u))
            })
            .collect()
    }

    /// Loaded missile silos and (Phase 89) loaded enhancement launchers.
    fn selected_silos(&self) -> Vec<UnitId> {
        self.selected_with(|u| (u.role == Role::MissileSilo || u.enh.missile.is_some()) && u.silo_missiles > 0)
    }

    /// Phase 89: selected units able to teleport.
    fn selected_teleporters(&self) -> Vec<UnitId> {
        self.selected_with(|u| self.world.can_teleport(u))
    }

    /// Phase 126: selected units that may use Phase Gates (mobile, T1–T3, not naval).
    fn selected_gaters(&self) -> Vec<UnitId> {
        self.selected_with(|u| {
            u.speed > 0
                && !u.role.is_structure()
                && u.role != Role::Experimental
                && u.tier <= 3
                && u.domain != crate::flowfield::NavDomain::Naval
        })
    }

    /// Phase 126: selected network tether projectors (the Conduit).
    fn selected_tethers(&self) -> Vec<UnitId> {
        let cat = self.world.catalog();
        self.selected_with(|u| cat.get(&u.type_id).is_some_and(|t| t.ext.layer.field.tether.is_some()))
    }

    /// Phase 126: the player's live Phase Gates `(id, pos, network)`.
    fn own_gates(&self) -> Vec<(UnitId, (i64, i64), u16)> {
        let cat = self.world.catalog();
        self.world
            .units()
            .filter(|u| {
                u.alive
                    && u.army == self.human_army
                    && cat.get(&u.type_id).is_some_and(|t| t.ext.layer.field.phase_gate)
            })
            .map(|u| (u.id, (u.pos.x, u.pos.y), u.lay.field.net_id))
            .collect()
    }

    fn selected_passengers(&self) -> Vec<UnitId> {
        let cat = self.world.catalog();
        self.selected_with(|u| u.speed > 0 && cat.get(&u.type_id).is_some_and(|t| t.ext.transport_class > 0))
    }

    /// Order buttons for the selection with their highlighted state.
    /// Single-pass over `self.selected` with zero intermediate `Vec` allocations so
    /// selecting 2,000+ units never hitches HUD layout or hover tests.
    pub fn order_buttons(&self) -> Vec<(OrderKind, bool)> {
        let mode = self.current_order_mode();
        let mut out = Vec::with_capacity(20);
        if !self.is_replay() && !self.selected.is_empty() {
            let cat = self.world.catalog();
            let mut has_mobiles = false;
            let mut has_builders = false;
            let mut has_passengers = false;
            let mut has_transports = false;
            let mut has_commander = false;
            let mut has_oc = false;
            let mut has_silo = false;
            let mut has_teleport = false;
            let mut has_armed = false;
            let mut has_gunners = false;
            let mut holding_fire = false;
            let mut has_workers = false;
            let mut build_paused = false;
            let mut has_shields = false;
            let mut shield_on = false;
            let mut has_refuel = false;
            let mut refuel_on = false;
            let mut has_facs = false;
            let mut repeat_on = false;

            // Single-slot type cache eliminates redundant catalog lookups across 2,000 identical units.
            let mut cached_tid: Option<&str> = None;
            let mut cached_transport = false;
            let mut cached_carryable = false;

            for &id in &self.selected {
                let Some(u) = self.world.unit(id) else {
                    continue;
                };
                if u.army != self.human_army {
                    continue;
                }
                if u.shield_max_hp > 0 {
                    has_shields = true;
                    if u.shield_on {
                        shield_on = true;
                    }
                }
                // SEB-6: aircraft with a fuel tank show the auto-refuel toggle.
                if cat.get(&u.type_id).is_some_and(|t| t.ext.fuel_ticks > 0) {
                    has_refuel = true;
                    if u.auto_refuel {
                        refuel_on = true;
                    }
                }
                if self.world.is_producer(u) {
                    has_facs = true;
                    if u.repeat_queue {
                        repeat_on = true;
                    }
                }
                if u.carried_by.is_some() {
                    continue;
                }
                if u.speed > 0 {
                    has_mobiles = true;
                }
                if u.role.is_builder() {
                    has_builders = true;
                }
                if u.role == Role::Commander {
                    has_commander = true;
                }
                if self.world.can_overcharge(u) {
                    has_oc = true;
                }
                if u.role == Role::MissileSilo || u.enh.missile.is_some() {
                    has_silo = true;
                }
                if !has_teleport && (u.enh.teleport || cat.get(&u.type_id).is_some_and(|t| t.ext.teleport_cap)) {
                    has_teleport = true;
                }
                if u.can_fire_surface {
                    has_armed = true;
                }
                if !u.weapons.is_empty() {
                    has_gunners = true;
                    if u.fire_state != crate::skirmish::FireState::FireAtWill {
                        holding_fire = true;
                    }
                }
                if u.build.is_some() || !u.production.is_empty() || u.build_paused {
                    has_workers = true;
                    if u.build_paused {
                        build_paused = true;
                    }
                }
                if !has_transports || (u.speed > 0 && !has_passengers) {
                    if cached_tid != Some(u.type_id.as_str()) {
                        cached_tid = Some(u.type_id.as_str());
                        if let Some(t) = cat.get(&u.type_id) {
                            cached_transport = t.ext.transport.is_some();
                            cached_carryable = t.ext.transport_class > 0;
                        } else {
                            cached_transport = false;
                            cached_carryable = false;
                        }
                    }
                    if cached_transport {
                        has_transports = true;
                    }
                    if u.speed > 0 && cached_carryable {
                        has_passengers = true;
                    }
                }
                if has_mobiles
                    && has_builders
                    && has_passengers
                    && has_transports
                    && has_commander
                    && has_silo
                    && has_armed
                    && has_gunners
                    && holding_fire
                    && has_workers
                    && build_paused
                    && has_shields
                    && shield_on
                    && has_facs
                    && repeat_on
                    && has_refuel
                    && refuel_on
                {
                    break;
                }
            }

            let mut push = |k: OrderKind, show: bool| {
                if show {
                    out.push((k, mode == Some(k)));
                }
            };
            push(OrderKind::Move, has_mobiles);
            push(OrderKind::Attack, has_mobiles);
            push(OrderKind::Patrol, has_mobiles);
            push(OrderKind::Stop, true);
            push(OrderKind::Guard, has_mobiles);
            push(OrderKind::Assist, has_builders);
            push(OrderKind::Repair, has_builders);
            push(OrderKind::Reclaim, has_builders);
            push(OrderKind::Load, has_passengers);
            push(OrderKind::Unload, has_transports);
            push(OrderKind::Ferry, has_transports);
            push(OrderKind::Overcharge, has_oc);
            push(OrderKind::LaunchMissile, has_silo);
            push(OrderKind::Teleport, has_teleport);
            // Phase 124: fully charged mutating units.
            let can_mutate = self
                .selected
                .iter()
                .filter_map(|id| self.world.unit(*id))
                .any(|u| u.army == self.human_army && self.world.can_mutate(u));
            push(OrderKind::MutateA, can_mutate);
            push(OrderKind::MutateB, can_mutate);
            // Phase 126: Phase Gate transit (two own gates) and Conduit tethers.
            push(OrderKind::Gate, !self.selected_gaters().is_empty() && self.own_gates().len() >= 2);
            push(OrderKind::Tether, !self.selected_tethers().is_empty());
            push(OrderKind::AttackGround, has_armed);
            // Phase 125: deployable units, modular hardpoints, and salvage scrapper.
            if self.world.salvage_active() {
                let mut has_deploy = false;
                let mut any_deployed = false;
                let mut max_hp_opts = 0usize;
                let mut active_hp: Option<u8> = None;
                let mut can_scrap = false;
                let has_salv_rule = self.world.salvage_rule(self.human_army).is_some();
                for id in &self.selected {
                    let Some(u) = self.world.unit(*id).filter(|u| u.army == self.human_army) else {
                        continue;
                    };
                    if self.world.is_deployable(u) {
                        has_deploy = true;
                        any_deployed |= u.salv.deployed || (u.salv.deploy_timer > 0 && u.salv.deploy_target);
                    }
                    if let Some(hp) = self.world.catalog().get(&u.type_id).and_then(|t| t.ext.salv.hardpoints.as_ref())
                    {
                        max_hp_opts = max_hp_opts.max(hp.options.len());
                        active_hp.get_or_insert(u.salv.hardpoint);
                    }
                    if has_salv_rule && u.role != Role::Commander {
                        can_scrap = true;
                    }
                }
                if has_deploy {
                    out.push((OrderKind::Deploy, any_deployed));
                }
                if max_hp_opts >= 2 {
                    out.push((OrderKind::Hardpoint0, active_hp == Some(0)));
                    out.push((OrderKind::Hardpoint1, active_hp == Some(1)));
                }
                if max_hp_opts >= 3 {
                    out.push((OrderKind::Hardpoint2, active_hp == Some(2)));
                }
                if can_scrap {
                    out.push((OrderKind::Scrap, false));
                }
            }
            if has_gunners {
                out.push((OrderKind::FireState, holding_fire));
            }
            if has_workers {
                out.push((OrderKind::PauseBuild, build_paused));
            }
            if has_shields {
                out.push((OrderKind::ToggleShield, shield_on));
            }
            if has_facs {
                out.push((OrderKind::ToggleRepeat, repeat_on));
            }
            if has_refuel {
                out.push((OrderKind::ToggleRefuel, refuel_on));
            }
        }
        // The match pause (it shares the stop icon) stays off a unit's order bar: there a
        // pause button reads as "pause this unit" (owner report 2026-12-13). Space, the Esc
        // menu and the bar with nothing selected still pause the match.
        if self.is_replay() || self.selected.is_empty() {
            out.push((OrderKind::Pause, self.paused));
        }
        out.push((OrderKind::Fog, self.fog_of_war));
        if !self.is_replay() {
            out.push((OrderKind::Ai, self.spectate));
            out.push((OrderKind::IdleEngineer, false));
        }
        out
    }

    /// Order button / hotkey: toggles a targeting mode or runs an instant order.
    pub fn trigger_order(&mut self, kind: OrderKind) {
        if kind.is_targeted() {
            let was = self.current_order_mode() == Some(kind);
            self.build_mode = None;
            self.clear_order_mode();
            if was {
                self.status_banner = format!("Cancelled {}", kind.label());
                return;
            }
            match kind {
                OrderKind::Attack => self.attack_move_mode = true,
                OrderKind::Unload => {
                    self.trigger_unload_mode();
                    return;
                }
                _ => self.ui.order_mode = Some(kind),
            }
            self.status_banner = format!("{}: LMB target (Shift queue, RMB/Esc cancel)", kind.label());
            return;
        }
        match kind {
            OrderKind::Stop => self.trigger_stop(),
            OrderKind::ToggleShield => self.trigger_toggle_shield(),
            OrderKind::ToggleRefuel => self.trigger_toggle_refuel(),
            OrderKind::MutateA | OrderKind::MutateB => {
                let units = self.selected_with(|u| u.lay.cocoon.is_none());
                let units: Vec<_> = units
                    .into_iter()
                    .filter(|id| self.world.unit(*id).is_some_and(|u| self.world.can_mutate(u)))
                    .collect();
                if !units.is_empty() {
                    let branch = u8::from(kind == OrderKind::MutateB);
                    let n = units.len();
                    self.issue_local(Command::Mutate { units, branch });
                    self.status_banner = format!("Mutating {n} unit(s) ({})", if branch == 0 { "A" } else { "B" });
                }
            }
            OrderKind::Deploy => {
                let units: Vec<_> = self
                    .selected
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.world.unit(*id).is_some_and(|u| u.army == self.human_army && self.world.is_deployable(u))
                    })
                    .collect();
                if !units.is_empty() {
                    let any_deployed = units.iter().any(|id| {
                        self.world
                            .unit(*id)
                            .is_some_and(|u| u.salv.deployed || (u.salv.deploy_timer > 0 && u.salv.deploy_target))
                    });
                    let deployed = !any_deployed;
                    let n = units.len();
                    self.issue_local(Command::Deploy { units, deployed });
                    self.status_banner = format!("{} {n} unit(s)", if deployed { "Deploying" } else { "Folding" });
                }
            }
            OrderKind::Hardpoint0 | OrderKind::Hardpoint1 | OrderKind::Hardpoint2 => {
                let option = match kind {
                    OrderKind::Hardpoint0 => 0,
                    OrderKind::Hardpoint1 => 1,
                    _ => 2,
                };
                let units: Vec<_> = self
                    .selected
                    .iter()
                    .copied()
                    .filter(|id| {
                        self.world.unit(*id).is_some_and(|u| {
                            u.army == self.human_army
                                && self
                                    .world
                                    .catalog()
                                    .get(&u.type_id)
                                    .and_then(|t| t.ext.salv.hardpoints.as_ref())
                                    .is_some_and(|hp| (option as usize) < hp.options.len())
                        })
                    })
                    .collect();
                if !units.is_empty() {
                    let n = units.len();
                    self.issue_local(Command::SwapHardpoint { units, option });
                    self.status_banner = format!("Swapping hardpoint (slot {}) on {n} unit(s)", option + 1);
                }
            }
            OrderKind::Scrap => {
                let units = self.selected_with(|u| u.role != Role::Commander);
                if !units.is_empty() {
                    let n = units.len();
                    self.issue_local(Command::ScrapUnit { units });
                    self.status_banner = format!("Scrapped {n} unit(s)");
                }
            }
            OrderKind::ToggleRepeat => self.trigger_toggle_repeat(),
            OrderKind::Pause => self.toggle_pause(),
            OrderKind::Fog => self.trigger_hud_action(crate::hud::HudAction::ToggleFog, false),
            OrderKind::Ai => self.toggle_spectate(),
            OrderKind::IdleEngineer => self.trigger_hud_action(crate::hud::HudAction::IdleEngineer, false),
            OrderKind::FireState => {
                let units = self.selected_with(|u| !u.weapons.is_empty());
                let cur = units.first().and_then(|id| self.world.unit(*id)).map(|u| u.fire_state).unwrap_or_default();
                let state = cur.next();
                if !units.is_empty() {
                    self.issue_local(Command::SetFireState { units, state });
                    self.status_banner = format!("Fire state: {state:?}");
                }
            }
            OrderKind::PauseBuild => {
                let units = self.selected_with(|u| u.build.is_some() || !u.production.is_empty() || u.build_paused);
                let paused = !units.iter().any(|id| self.world.unit(*id).is_some_and(|u| u.build_paused));
                if !units.is_empty() {
                    self.issue_local(Command::SetBuildPaused { units, paused });
                    self.status_banner =
                        if paused { "Construction paused".into() } else { "Construction resumed".into() };
                }
            }
            _ => {}
        }
    }

    /// Resolves a map LMB click in a targeting mode (Move … LaunchMissile, except the legacy
    /// attack-move / unload flags). Returns `true` if consumed.
    pub fn handle_left_click_order(&mut self, p: (i64, i64), queue: bool, pick_radius: i64) -> bool {
        let Some(kind) = self.ui.order_mode else {
            return false;
        };
        let army = self.human_army;
        // Phase 36: ferry = two clicks (pick-up, then drop-off).
        if kind == OrderKind::Ferry {
            match self.ui.ferry_from.take() {
                None => {
                    self.ui.ferry_from = Some(p);
                    self.status_banner = "Ferry: now click the drop-off point".into();
                }
                Some(from) => {
                    let transports = self.selected_transports();
                    if !transports.is_empty() {
                        self.issue_local(Command::Ferry { transports, from, to: p, queue });
                        self.status_banner = "Ferry route set".into();
                    }
                    self.ui.order_mode = None;
                }
            }
            return true;
        }
        let mobiles = self.selected_with(|u| u.speed > 0);
        let builders = self.selected_builders();
        let ally_at = self.world.unit_at(p, pick_radius, Some(army), None);
        let enemy_at = self.world.unit_at(p, pick_radius, None, Some(army));
        let (cmd, banner): (Option<Command>, String) = match kind {
            OrderKind::Move => (
                (!mobiles.is_empty()).then_some(Command::Move { units: mobiles, x: p.0, y: p.1, queue }),
                "Move ordered".into(),
            ),
            OrderKind::Patrol => (
                (!mobiles.is_empty()).then_some(Command::Patrol { units: mobiles, x: p.0, y: p.1, queue }),
                "Patrol ordered".into(),
            ),
            OrderKind::AttackGround => {
                let armed = self.selected_with(|u| u.can_fire_surface);
                (
                    (!armed.is_empty()).then_some(Command::AttackGround { units: armed, x: p.0, y: p.1, queue }),
                    "Ground fire".into(),
                )
            }
            OrderKind::Assist => match ally_at {
                Some(t) if !builders.is_empty() => {
                    (Some(Command::Assist { units: builders, target: t, queue }), format!("Assisting #{t}"))
                }
                _ => (None, "Assist: click a friendly factory or builder".into()),
            },
            OrderKind::Guard => match ally_at
                .and_then(|t| self.world.unit(t))
                .map(|u| (u.id, u.role, (u.pos.x, u.pos.y)))
            {
                Some((t, role, _)) if (role.is_factory() || role.is_builder()) && !builders.is_empty() => {
                    (Some(Command::Assist { units: builders, target: t, queue }), format!("Guarding #{t}"))
                }
                Some((t, _, _)) if !mobiles.is_empty() => (
                    Some(Command::Guard { units: mobiles.into_iter().filter(|&m| m != t).collect(), target: t, queue }),
                    format!("Guarding #{t}"),
                ),
                _ => (None, "Guard: click a friendly unit".into()),
            },
            OrderKind::Repair => match ally_at {
                Some(t) if !builders.is_empty() => {
                    (Some(Command::Repair { units: builders, target: t, queue }), format!("Repairing #{t}"))
                }
                _ => (None, "Repair: click a friendly unit".into()),
            },
            OrderKind::Reclaim => {
                let at = self.world.wreck_at(p, pick_radius + 4 * SCALE).map(|(_, wp)| wp).unwrap_or(p);
                (
                    (!builders.is_empty()).then_some(Command::Reclaim { units: builders, x: at.0, y: at.1, queue }),
                    "Reclaiming".into(),
                )
            }
            OrderKind::Load => {
                let cat = self.world.catalog();
                let transport = ally_at.filter(|t| {
                    self.world.unit(*t).is_some_and(|u| cat.get(&u.type_id).is_some_and(|x| x.ext.transport.is_some()))
                });
                match transport {
                    Some(t) => {
                        let pax: Vec<UnitId> = self.selected_passengers().into_iter().filter(|&id| id != t).collect();
                        (
                            (!pax.is_empty()).then_some(Command::Load { units: pax, transport: t, queue }),
                            format!("Boarding #{t}"),
                        )
                    }
                    None => (None, "Load: click a friendly air transport".into()),
                }
            }
            OrderKind::Overcharge => {
                let acu = self.selected_with(|u| self.world.can_overcharge(u)).first().copied();
                match (acu, enemy_at) {
                    (Some(unit), Some(target)) => {
                        (Some(Command::Overcharge { unit, target }), format!("OVERCHARGE -> #{target}"))
                    }
                    _ => (None, "Overcharge: click an enemy unit".into()),
                }
            }
            OrderKind::LaunchMissile => match self.selected_silos().first().copied() {
                Some(unit) => {
                    // Rules 63 (#120): say so instead of launching out of range.
                    let in_range = self.world.unit(unit).is_some_and(|u| {
                        let range = if u.role == Role::MissileSilo {
                            self.world.catalog().get(&u.type_id).map_or(0, |t| t.missile_range)
                        } else {
                            u.enh.missile.as_ref().map_or(0, |m| m.range)
                        };
                        if range <= 0 {
                            return true;
                        }
                        let (dx, dy) = ((u.pos.x - p.0) as i128, (u.pos.y - p.1) as i128);
                        dx * dx + dy * dy <= (range as i128) * (range as i128)
                    });
                    if in_range {
                        (Some(Command::LaunchMissile { unit, x: p.0, y: p.1 }), "Missile launched".into())
                    } else {
                        (None, "Missile target out of range".into())
                    }
                }
                None => (None, "No loaded missile silo selected".into()),
            },
            OrderKind::Teleport => {
                let units = self.selected_teleporters();
                if units.is_empty() {
                    (None, "No unit with a teleporter selected".into())
                } else {
                    (Some(Command::Teleport { units, x: p.0, y: p.1 }), "Teleporting".into())
                }
            }
            OrderKind::Gate => {
                // Destination: the own gate nearest the click; departure: the gate of the same
                // network nearest the selection.
                let units = self.selected_gaters();
                let gates = self.own_gates();
                let d2 = |a: (i64, i64), b: (i64, i64)| {
                    let (x, y) = ((a.0 - b.0) as i128, (a.1 - b.1) as i128);
                    x * x + y * y
                };
                let to = gates.iter().min_by_key(|g| (d2(g.1, p), g.0)).copied();
                let centre = {
                    let ps: Vec<(i64, i64)> =
                        units.iter().filter_map(|id| self.world.unit(*id)).map(|u| (u.pos.x, u.pos.y)).collect();
                    let n = ps.len().max(1) as i64;
                    (ps.iter().map(|q| q.0).sum::<i64>() / n, ps.iter().map(|q| q.1).sum::<i64>() / n)
                };
                let from = to.and_then(|t| {
                    gates
                        .iter()
                        .filter(|g| g.0 != t.0 && g.2 != 0 && g.2 == t.2)
                        .min_by_key(|g| (d2(g.1, centre), g.0))
                        .copied()
                });
                match (units.is_empty(), from, to) {
                    (false, Some(f), Some(t)) => (
                        Some(Command::GateTransit { units, from_gate: f.0, to_gate: t.0, queue }),
                        format!("GATE #{} -> #{}", f.0, t.0),
                    ),
                    _ => (None, "Gate: click near a Phase Gate in the same network as another gate".into()),
                }
            }
            OrderKind::Tether => {
                let cat = self.world.catalog();
                let node = self
                    .world
                    .units()
                    .filter(|u| {
                        u.alive
                            && u.army == self.human_army
                            && cat.get(&u.type_id).is_some_and(|t| crate::skirmish::fields::field_radius_of(t, u) > 0)
                    })
                    .filter(|u| {
                        let (x, y) = ((u.pos.x - p.0) as i128, (u.pos.y - p.1) as i128);
                        x * x + y * y <= (12 * SCALE) as i128 * (12 * SCALE) as i128
                    })
                    .min_by_key(|u| {
                        let (x, y) = ((u.pos.x - p.0) as i128, (u.pos.y - p.1) as i128);
                        (x * x + y * y, u.id)
                    })
                    .map(|u| u.id);
                match (self.selected_tethers().first().copied(), node) {
                    (Some(unit), Some(target)) if unit != target => {
                        (Some(Command::TetherNode { unit, target }), format!("TETHER -> #{target}"))
                    }
                    _ => (None, "Tether: click a friendly node".into()),
                }
            }
            _ => (None, String::new()),
        };
        if let Some(c) = cmd {
            self.issue_local(c);
        }
        if !banner.is_empty() {
            self.status_banner = banner;
        }
        if !queue {
            self.ui.order_mode = None;
        }
        true
    }

    /// Picks the builder for a structure order: the first selected builder able to build
    /// `unit_type`, else any selected builder, else the commander.
    pub fn builder_for(&self, unit_type: &str) -> Option<UnitId> {
        let cat = self.world.catalog();
        let t = cat.get(unit_type);
        let fi = self.human_faction().unwrap_or(usize::MAX);
        let builders = self.selected_builders();
        builders
            .iter()
            .copied()
            .find(|id| t.is_some_and(|ut| self.world.unit(*id).is_some_and(|u| unit_can_build(cat, fi, u, ut))))
            .or_else(|| builders.first().copied())
            .or_else(|| self.world.commander_of(self.human_army).map(|u| u.id))
    }

    /// Hover text for a camera bookmark recall.
    pub fn apply_bookmark(&mut self, slot: usize, save: bool, cam: &mut OrbitCamera) -> bool {
        if save {
            self.ui.bookmarks.save(slot, cam);
            self.status_banner = format!("Camera bookmark {} saved", slot + 1);
            false
        } else if self.ui.bookmarks.recall(slot, cam) {
            self.status_banner = format!("Camera bookmark {}", slot + 1);
            true
        } else {
            self.status_banner = format!("Camera bookmark {} is empty (Ctrl+key saves)", slot + 1);
            false
        }
    }
}

/// Snapshot hook (`FARUST_SNAPSHOT_SELECT=acu|engineer|factory|enhance|card`): selects one
/// unit class, and for `factory` / `enhance` starts a short queue / enhancement on the
/// (throw-away) session clone so the panels show progress. Phase 101: `tlog` opens the
/// transmission log viewer with a few lines of Operation Black Day.
pub fn snapshot_select(s: &mut PlaySession, what: &str) -> bool {
    // Phase 100: several modes at once (`grid,talk,econ`).
    if what.contains(',') {
        let mut any = false;
        for w in what.split(',') {
            any |= snapshot_select(s, w.trim());
        }
        return any;
    }
    // Phase 264 stills: `none` clears the selection (nothing-selected HUD).
    if what == "none" {
        s.selected.clear();
        return true;
    }
    if snapshot_select_parity(s, what) {
        return true;
    }
    let army = s.human_army;
    let pick = |s: &PlaySession, f: &dyn Fn(&crate::skirmish::Unit) -> bool| {
        let mut v: Vec<&crate::skirmish::Unit> = s.world.units().filter(|u| u.army == army && f(u)).collect();
        v.sort_by_key(|u| (std::cmp::Reverse(u.tier), u.id));
        v.first().map(|u| u.id)
    };
    let id = match what {
        "acu" | "enhance" => pick(s, &|u| u.role == Role::Commander),
        "engineer" => pick(s, &|u| u.role == Role::Engineer).or_else(|| pick(s, &|u| u.role == Role::Commander)),
        "factory" => pick(s, &|u| u.role.is_factory()),
        _ => return false,
    };
    let Some(id) = id else {
        return false;
    };
    s.selected = vec![id];
    s.ui.card_tab = 1;
    match what {
        "factory" => {
            let m = s.card_model();
            let types: Vec<String> = m.items.iter().map(|i| i.unit_type.clone()).take(3).collect();
            for (k, t) in types.iter().enumerate() {
                s.world.issue(army, Command::Produce { factory: id, unit_type: t.clone(), count: [2, 5, 1][k % 3] });
            }
            if let Some(f) = s.world.unit(id)
                && f.production.is_empty()
            {
                for _ in 0..30 {
                    s.world.step();
                }
            }
            s.world.step();
            s.world.issue(army, Command::SetRepeat { factories: vec![id], enabled: true });
            for _ in 0..20 {
                s.world.step();
            }
        }
        "enhance" => {
            if let Some((_, rows)) = s.enhancement_panel()
                && let Some(r) = rows.iter().find(|r| r.state == EnhState::Available)
            {
                s.world.issue(army, Command::Enhance { unit: id, name: r.name.clone() });
                for _ in 0..40 {
                    s.world.step();
                }
            }
        }
        _ => {}
    }
    s.selected.retain(|u| s.world.unit(*u).is_some());
    true
}

/// Phase 100 snapshot modes: `grid` (a mixed army selected: selection grid), `queue` (the
/// commander with queued enhancements), `talk` (a transmission on screen: FA's text when the
/// install has it), `econ` (economy overlay over a small base).
fn snapshot_select_parity(s: &mut PlaySession, what: &str) -> bool {
    let army = s.human_army;
    let Some(acu) = s.world.commander_of(army).map(|u| (u.id, u.pos.x, u.pos.y)) else {
        return false;
    };
    let fac = s.world.army(army).map(|a| a.faction).and_then(|f| s.world.catalog().factions.get(f)).cloned();
    match what {
        "grid" => {
            let Some(f) = fac else { return false };
            let mut ids = vec![acu.0];
            let mut types: Vec<String> = f.land_units.iter().take(5).cloned().collect();
            types.push(f.engineer.clone());
            for (i, t) in types.iter().enumerate() {
                for k in 0..(1 + i % 3) {
                    let p = (acu.1 + (i as i64 * 4 - 10) * SCALE, acu.2 + (12 + k as i64 * 4) * SCALE);
                    if let Some(id) = s.world.spawn_unit(army, t, p) {
                        ids.push(id);
                    }
                }
            }
            s.selected = ids;
            true
        }
        "queue" => {
            s.selected = vec![acu.0];
            let Some((_, rows)) = s.enhancement_panel() else { return false };
            // The deepest chain first (its prerequisites are queued with it), then another slot.
            let mut want: Vec<String> = Vec::new();
            if let Some(r) = rows.iter().filter(|r| r.prerequisite.is_some()).max_by_key(|r| r.cost_mass) {
                want.push(r.name.clone());
                if let Some(o) = rows.iter().find(|o| o.slot != r.slot && o.state == EnhState::Available) {
                    want.push(o.name.clone());
                }
            }
            for n in want {
                s.queue_enhancement(acu.0, &n);
            }
            for _ in 0..30 {
                s.pump_enh_queue();
                s.step_sim();
            }
            true
        }
        "talk" => {
            let lib = crate::transmission::voice_library(None);
            let t = crate::transmission::Transmission::from_say(
                "[Fletcher]: You just gated into a hell of a mess, Colonel, but I'm glad you're here.",
                Some("X01_Fletcher_M01_03419"),
                &lib,
            );
            s.ui.transmissions.push(t);
            s.ui.transmissions.update(0.1, None);
            s.ui.transmissions.update(0.5, None);
            true
        }
        // Phase 101: the transmission log viewer with a few lines of Operation Black Day.
        "tlog" => {
            let lib = crate::transmission::voice_library(None);
            s.ui.transmissions.clear();
            s.ui.transmissions.log.clear();
            let lines = [
                (
                    0,
                    "[HQ]: Like Hall said, your first objective is to assault and destroy the two Order bases located to your north. HQ out.",
                    "X01_HQ_M01_02881",
                ),
                (
                    100,
                    "[Fletcher]: You just gated into a hell of a mess, Colonel, but I'm glad you're here.",
                    "X01_Fletcher_M01_03419",
                ),
                (
                    200,
                    "[HQ]: We're uploading the Percival schematic to your ACU; it's a siege assault bot modified to cross water. HQ out.",
                    "X01_HQ_M01_04230",
                ),
                (
                    450,
                    "[Gari]: On this day, the Coalition will fall. No one will escape our wrath.",
                    "X01_Gari_M01_04005",
                ),
                (3160, "[HQ]: Air defences at the LZ are up. HQ out.", "X01_HQ_M01_05103"),
            ];
            for (tick, text, cue) in lines {
                let t = crate::transmission::Transmission::from_say(text, Some(cue), &lib);
                s.ui.transmissions.push(crate::transmission::Transmission { tick, ..t });
                s.ui.transmissions.update(0.1, None);
                s.ui.transmissions.update(60.0, None);
            }
            s.ui.transmission_log = Some(0);
            true
        }
        "econ" => {
            let Some(f) = fac else { return false };
            for (i, t) in [&f.generator, &f.generator, &f.factory].iter().enumerate() {
                let p = (acu.1 + (i as i64 * 12 - 12) * SCALE, acu.2 - 16 * SCALE);
                s.world.spawn_unit(army, t, p);
            }
            let fid = s.world.units().find(|u| u.army == army && u.role.is_factory()).map(|u| u.id);
            if let Some(fid) = fid {
                let t = f.engineer.clone();
                s.world.issue(army, Command::Produce { factory: fid, unit_type: t, count: 3 });
            }
            s.world.issue(
                army,
                Command::Build {
                    builder: acu.0,
                    unit_type: f.generator.clone(),
                    x: acu.1 + 14 * SCALE,
                    y: acu.2 + 6 * SCALE,
                    queue: false,
                },
            );
            for _ in 0..25 {
                s.world.step();
            }
            s.ui.econ_overlay = true;
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::tests::{test_catalog, test_world};

    fn ids(v: &[CardItem]) -> Vec<&str> {
        v.iter().map(|i| i.unit_type.as_str()).collect()
    }

    /// Phase 175a: the allocation-free order icon id stays in step with [`order_fa`].
    #[test]
    fn order_icon_id_str_matches_order_fa() {
        use OrderKind::*;
        for k in [
            Move,
            Attack,
            Patrol,
            Stop,
            Assist,
            Guard,
            Repair,
            Reclaim,
            Load,
            Unload,
            Overcharge,
            LaunchMissile,
            ToggleShield,
            ToggleRepeat,
            ToggleRefuel,
            Pause,
            Fog,
            Ai,
            IdleEngineer,
            AttackGround,
            FireState,
            PauseBuild,
            Ferry,
            Teleport,
            MutateA,
            MutateB,
            Gate,
            Tether,
            Deploy,
            Hardpoint0,
            Hardpoint1,
            Hardpoint2,
            Scrap,
        ] {
            assert_eq!(order_icon_id_str(k), format!("order:{}", order_fa(k).0), "{k:?}");
        }
    }

    #[test]
    fn phase142b_order_pictograms_are_distinct_pictures_not_letters() {
        let mut seen = std::collections::HashSet::new();
        for k in [
            OrderKind::Move,
            OrderKind::Attack,
            OrderKind::Patrol,
            OrderKind::Stop,
            OrderKind::Guard,
            OrderKind::Repair,
            OrderKind::Reclaim,
            OrderKind::Overcharge,
            OrderKind::LaunchMissile,
            OrderKind::Teleport,
            OrderKind::ToggleRefuel,
        ] {
            let img = order_pictogram(k);
            assert_eq!((img.width, img.height), (48, 48));
            let lit = img.pixels.iter().filter(|p| **p > 0).count();
            assert!(lit > 100, "{k:?} pictogram nearly empty ({lit})");
            assert!(seen.insert(img.pixels.clone()), "{k:?} pictogram duplicates another");
        }
        // FA grid order for the common orders.
        let slots: Vec<u8> = [
            OrderKind::Move,
            OrderKind::Attack,
            OrderKind::Patrol,
            OrderKind::Stop,
            OrderKind::Guard,
            OrderKind::Repair,
        ]
        .iter()
        .map(|k| order_fa(*k).1)
        .collect();
        assert_eq!(slots, [1, 2, 3, 4, 5, 12]);
        // Without an install every kind still gets an atlas icon.
        let icons = order_icons(None);
        assert!(icons.len() >= 20 && icons.iter().all(|(_, i)| i.width == 64));
    }

    #[test]
    fn phase142b_mesh_icons_differ_per_mesh() {
        let box_mesh = |w: f32, h: f32, d: f32| -> (Vec<[f32; 3]>, Vec<u32>) {
            let p = vec![[0.0, 0.0, 0.0], [w, 0.0, 0.0], [w, h, d], [0.0, h, d], [0.0, 0.0, d], [w, 0.0, d]];
            (p, vec![0, 1, 2, 0, 2, 3, 0, 4, 5, 0, 5, 1])
        };
        let (p1, i1) = box_mesh(2.0, 1.0, 1.0);
        let (p2, i2) = box_mesh(0.7, 2.5, 0.6);
        let a = mesh_icon(
            &p1,
            &i1,
            [0.6, 0.65, 0.72, 1.0],
            crate::strategic_icons::IconSpec {
                shape: crate::strategic_icons::Shape::Land,
                glyph: crate::strategic_icons::Glyph::DirectFire,
                tier: 1,
            },
            (2.0, 1.0),
            1,
            0b101010,
        );
        let b = mesh_icon(
            &p2,
            &i2,
            [0.6, 0.65, 0.72, 1.0],
            crate::strategic_icons::IconSpec {
                shape: crate::strategic_icons::Shape::Land,
                glyph: crate::strategic_icons::Glyph::DirectFire,
                tier: 1,
            },
            (2.0, 1.0),
            1,
            0b101010,
        );
        assert_ne!(a.pixels, b.pixels, "different meshes must give different icons");
        let lit = a.pixels.chunks(4).filter(|p| p[3] > 0).count();
        assert!(lit > 50, "mesh icon nearly empty ({lit})");
    }

    #[test]
    fn construction_card_is_catalog_driven_with_tabs_and_groups() {
        let mut cat = test_catalog();
        // A T2 radar and an experimental make the T2 / EXP tabs non-empty.
        let mut rad2 = cat.get("RRAD").unwrap().clone();
        rad2.id = "RRAD2".into();
        rad2.tier = 2;
        cat.types.insert("RRAD2".into(), rad2);
        let mut exp = cat.get("RT").unwrap().clone();
        exp.id = "REXP".into();
        exp.role = Role::Experimental;
        exp.tier = 4;
        cat.types.insert("REXP".into(), exp);
        cat.factions[0].t2_pgen = "RRAD2".into(); // listed as buildable by the faction
        cat.factions[0].experimental = "REXP".into();

        let t1 = construction_options(&cat, 0, 1);
        // Factory first, then economy (mex before pgen by role code), defense, intel, shields.
        assert_eq!(ids(&t1), vec!["RF", "RM", "RP", "RPD", "RRAD", "RSH"]);
        assert_eq!(t1[0].group, CardGroup::Factories);
        assert_eq!(t1[1].group, CardGroup::Economy);
        assert_eq!(t1[3].group, CardGroup::Defense);
        assert_eq!(t1[4].group, CardGroup::Intel);
        assert_eq!(t1[5].group, CardGroup::Shields);
        // Upgrade-only T2 factory is not buildable; T2 / EXP need the tech level.
        assert!(!ids(&t1).contains(&"RF2"));
        let t3 = construction_options(&cat, 0, 3);
        assert!(ids(&t3).contains(&"RRAD2") && ids(&t3).contains(&"REXP"));
        assert!(!ids(&construction_options(&cat, 0, 2)).contains(&"REXP"));
        // The other faction never sees red's ids.
        assert!(construction_options(&cat, 1, 3).iter().all(|i| i.unit_type.starts_with('B')));

        let m = CardModel::build(t3.clone(), CardSource::Construction, 1, None, 0);
        assert_eq!(m.tab_counts, [6, 1, 0, 1]);
        assert_eq!(m.tab, 1);
        assert_eq!(
            m.groups,
            vec![CardGroup::Factories, CardGroup::Economy, CardGroup::Defense, CardGroup::Intel, CardGroup::Shields]
        );
        assert_eq!(m.page_items().len(), 6);
        assert_eq!(m.next_tab(), 2);
        // Empty T3 tab falls back to T1; EXP tab holds the experimental.
        assert_eq!(CardModel::build(t3.clone(), CardSource::Construction, 3, None, 0).tab, 1);
        let e = CardModel::build(t3.clone(), CardSource::Construction, 4, None, 0);
        assert_eq!(ids(e.page_items()), vec!["REXP"]);
        assert_eq!(e.next_tab(), 1);
        // Group filter.
        let g = CardModel::build(t3.clone(), CardSource::Construction, 1, Some(CardGroup::Economy), 0);
        assert_eq!(ids(g.page_items()), vec!["RM", "RP"]);
        // A group absent from the tab is ignored.
        assert_eq!(CardModel::build(t3, CardSource::Construction, 1, Some(CardGroup::Air), 0).group, None);
    }

    #[test]
    fn production_card_filters_by_factory_domain_and_tier_and_pages() {
        let cat = test_catalog();
        let land1 = production_options(&cat, 0, &[(Role::Factory, 1)]);
        assert_eq!(ids(&land1), vec!["RENG", "RA", "RT"], "engineers first, then by tier / cost / id");
        assert_eq!(land1[0].group, CardGroup::Engineers);
        assert!(land1[1..].iter().all(|i| i.group == CardGroup::Land));
        assert!(!ids(&land1).contains(&"RT2"), "T2 needs a T2 factory");
        assert!(!ids(&land1).contains(&"RAIR"), "air units need an air factory");
        let land2 = production_options(&cat, 0, &[(Role::Factory, 2)]);
        assert!(ids(&land2).contains(&"RT2"));
        let air = production_options(&cat, 0, &[(Role::AirFactory, 1)]);
        assert_eq!(ids(&air), vec!["RAIR"]);
        assert_eq!(air[0].group, CardGroup::Air);
        let both = production_options(&cat, 0, &[(Role::Factory, 1), (Role::AirFactory, 1)]);
        assert_eq!(both.len(), land1.len() + 1);

        // Paging: 17 items → 2 pages of 15.
        let many: Vec<CardItem> =
            (0..17).map(|i| CardItem { unit_type: format!("U{i:02}"), tier: 1, group: CardGroup::Land }).collect();
        let p0 = CardModel::build(many.clone(), CardSource::Production, 1, None, 0);
        assert_eq!((p0.pages, p0.page_items().len()), (2, 15));
        let p1 = CardModel::build(many.clone(), CardSource::Production, 1, None, 1);
        assert_eq!(ids(p1.page_items()), vec!["U15", "U16"]);
        assert_eq!(CardModel::build(many, CardSource::Production, 1, None, 9).page, 1);
    }

    #[test]
    fn queue_panel_model_groups_runs_and_leads_with_active_job() {
        let q: Vec<String> = ["T", "T", "A", "T", "T", "T"].iter().map(|s| s.to_string()).collect();
        let e = queue_entries(Some(("T", 420)), q.iter());
        assert_eq!(
            e,
            vec![
                QueueEntry { unit_type: "T".into(), count: 3, progress: Some(420) },
                QueueEntry { unit_type: "A".into(), count: 1, progress: None },
                QueueEntry { unit_type: "T".into(), count: 3, progress: None },
            ]
        );
        let e = queue_entries(Some(("A", 2000)), q.iter());
        assert_eq!(e[0], QueueEntry { unit_type: "A".into(), count: 1, progress: Some(1000) });
        assert_eq!(e[1].count, 2);
        assert!(queue_entries(None, std::iter::empty()).is_empty());
    }

    #[test]
    fn enhancement_rows_track_slots_prerequisites_and_progress() {
        let spec = |name: &str, slot: &str, pre: Option<&str>| EnhancementSpec {
            name: name.into(),
            display: format!("{name} Suite"),
            slot: slot.into(),
            prerequisite: pre.map(str::to_string),
            cost_mass: 1000 * SCALE,
            cost_energy: 20_000 * SCALE,
            build_work: 500,
            ..Default::default()
        };
        let mut rm = spec("AdvEngRemove", "LCH", Some("AdvEng"));
        rm.removes = vec!["AdvEng".into()];
        let specs = vec![
            spec("T3Eng", "LCH", Some("AdvEng")),
            spec("AdvEng", "LCH", None),
            rm,
            spec("Shield", "Back", None),
            spec("Gun", "RCH", None),
        ];
        let rows = enhancement_rows(&specs, &[], None);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["AdvEng", "T3Eng", "Gun", "Shield"],
            "slot order, then prerequisite depth; removals hidden"
        );
        assert_eq!(rows[0].state, EnhState::Available);
        assert_eq!(rows[1].state, EnhState::Locked);
        assert_eq!(rows[0].display, "AdvEng Suite");

        let inst = vec![("LCH".to_string(), "AdvEng".to_string())];
        let rows = enhancement_rows(&specs, &inst, Some(("Gun", 250)));
        let st = |n: &str| rows.iter().find(|r| r.name == n).unwrap().state;
        assert_eq!(st("AdvEng"), EnhState::Installed);
        assert_eq!(st("T3Eng"), EnhState::Available);
        assert_eq!(st("Gun"), EnhState::InProgress(250));
        assert_eq!(st("Shield"), EnhState::Available);
        let inst = vec![("LCH".to_string(), "T3Eng".to_string())];
        let rows = enhancement_rows(&specs, &inst, None);
        assert!(
            rows.iter().filter(|r| r.slot == "LCH").all(|r| r.state == EnhState::Installed),
            "whole chain installed"
        );
    }

    #[test]
    fn bookmarks_save_and_recall_camera() {
        let mut cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let mut b = Bookmarks::default();
        let mut probe = cam.clone();
        assert!(!b.recall(0, &mut probe));
        cam.target = [10.0, 2.0, 20.0];
        cam.yaw = 0.7;
        cam.distance = 80.0;
        assert!(b.save(1, &cam));
        assert!(!b.save(crate::keymap::BOOKMARKS, &cam), "out of range slot");
        cam.target = [0.0; 3];
        cam.yaw = 0.0;
        assert!(b.recall(1, &mut cam));
        assert_eq!(cam.target, [10.0, 2.0, 20.0]);
        assert_eq!(cam.yaw, 0.7);
        assert_eq!(b.get(1).unwrap().distance, 80.0);
        assert!(b.get(0).is_none());
        assert_eq!(edge_scroll_dir(1.0, 300.0, 800.0, 600.0, 4.0), (-1.0, 0.0));
        assert_eq!(edge_scroll_dir(799.0, 0.0, 800.0, 600.0, 4.0), (1.0, 1.0));
        assert_eq!(edge_scroll_dir(400.0, 599.0, 800.0, 600.0, 4.0), (0.0, -1.0));
        assert_eq!(edge_scroll_dir(400.0, 300.0, 800.0, 600.0, 4.0), (0.0, 0.0));
        assert_eq!(edge_scroll_dir(-5.0, 300.0, 800.0, 600.0, 4.0), (0.0, 0.0));
    }

    #[test]
    fn session_card_queue_cancel_and_upgrade_go_through_commands() {
        let mut w = test_world(7);
        let acu = w.commander_of(0).unwrap().id;
        let fac = w.spawn_unit(0, "RF", (70 * SCALE, 50 * SCALE)).unwrap();
        w.run(2);
        let mut s = PlaySession::new(w, 0, false, 1);
        s.selected = vec![acu];
        let m = s.card_model();
        assert_eq!(m.source, Some(CardSource::Construction));
        assert_eq!(ids(m.page_items())[0], "RF");
        s.trigger_card_item(1, false, false);
        assert_eq!(s.build_mode.as_deref(), Some("RM"));
        assert_eq!(s.builder_for("RM"), Some(acu));

        s.build_mode = None;
        s.selected = vec![fac];
        let m = s.card_model();
        assert_eq!(m.source, Some(CardSource::Production));
        let tank = m.page_items().iter().position(|i| i.unit_type == "RT").unwrap();
        s.trigger_card_item(tank, true, false); // Shift: x5
        s.step_sim();
        s.step_sim();
        assert_eq!(s.queued_count("RT"), 5);
        let entries = s.queue_panel_entries();
        assert_eq!(entries[0].unit_type, "RT");
        assert!(entries[0].progress.is_some());
        assert_eq!(entries.iter().map(|e| e.count).sum::<u32>(), 5);
        // Right-click on the card removes one; a queue click removes another.
        s.trigger_card_item(tank, false, true);
        s.step_sim();
        assert_eq!(s.queued_count("RT"), 4);
        s.trigger_queue_cancel(0, true);
        s.step_sim();
        assert_eq!(s.queued_count("RT"), 0, "shift-cancel removes the rest incl. the active job");
        assert!(s.world.unit(fac).unwrap().build.is_none());

        // Upgrade button: RF -> RF2.
        let (target, units) = s.upgrade_target().unwrap();
        assert_eq!((target.as_str(), units), ("RF2", vec![fac]));
        s.trigger_upgrade();
        s.step_sim();
        assert!(s.upgrade_progress().is_some_and(|(t, _)| t == "RF2"));

        // Orders: targeted modes toggle; Move clicks issue commands.
        s.selected = vec![acu];
        let kinds: Vec<OrderKind> = s.order_buttons().iter().map(|b| b.0).collect();
        assert!(kinds.contains(&OrderKind::Repair) && kinds.contains(&OrderKind::Overcharge));
        assert!(!kinds.contains(&OrderKind::ToggleRepeat));
        s.trigger_order(OrderKind::Move);
        assert_eq!(s.current_order_mode(), Some(OrderKind::Move));
        assert!(s.handle_left_click_order((90 * SCALE, 90 * SCALE), false, 2 * SCALE));
        assert_eq!(s.current_order_mode(), None);
        s.step_sim();
        assert!(matches!(s.world.unit(acu).unwrap().orders.front(), Some(UnitOrder::Move { .. })));
        s.trigger_order(OrderKind::Attack);
        assert!(s.attack_move_mode);
        s.trigger_order(OrderKind::Attack);
        assert!(!s.attack_move_mode, "second press cancels");
    }

    /// #123: the upgrade button reports a build-restricted target instead of
    /// issuing an order the sim would refuse.
    #[test]
    fn upgrade_button_says_when_the_target_is_build_restricted() {
        let mut w = test_world(7);
        let fac = w.spawn_unit(0, "RF", (70 * SCALE, 50 * SCALE)).unwrap();
        w.run(2);
        let mut s = PlaySession::new(w, 0, false, 1);
        s.selected = vec![fac];
        assert!(!s.upgrade_restricted());
        s.world.add_build_restriction(0, "RF2".into());
        assert!(s.upgrade_restricted());
        s.trigger_upgrade();
        assert!(s.status_banner.contains("build-restricted"), "{}", s.status_banner);
        s.step_sim();
        assert!(s.world.unit(fac).unwrap().orders.is_empty(), "no upgrade order was issued");
    }

    /// SEB-6: the order bar shows the auto-refuel toggle only for own aircraft
    /// with a fuel tank, and the button flips `SetAutoRefuel` through the sim.
    #[test]
    fn refuel_toggle_button_shows_for_aircraft_and_flips_auto_refuel() {
        use crate::pathfinding::PathGrid;
        use crate::skirmish::{ArmySetup, Skirmish};
        let mut cat = test_catalog();
        cat.types.get_mut("RAIR").unwrap().ext.fuel_ticks = 100;
        cat.types.get_mut("BAIR").unwrap().ext.fuel_ticks = 100;
        let mut w = Skirmish::new(
            cat,
            PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (20 * SCALE, 20 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
            ],
            909,
        )
        .unwrap();
        let tank = w.spawn_unit(0, "RT", (60 * SCALE, 60 * SCALE)).unwrap();
        let air = w.spawn_unit(0, "RAIR", (40 * SCALE, 100 * SCALE)).unwrap();
        let foe = w.spawn_unit(1, "BAIR", (200 * SCALE, 200 * SCALE)).unwrap();
        w.run(2);
        let mut s = PlaySession::new(w, 0, false, 1);
        let btn = |s: &PlaySession| s.order_buttons().iter().find(|b| b.0 == OrderKind::ToggleRefuel).map(|b| b.1);
        // Land units alone, and enemy aircraft, show no button.
        s.selected = vec![tank];
        assert_eq!(btn(&s), None);
        s.selected = vec![foe];
        assert_eq!(btn(&s), None);
        // Own aircraft: button, active (spawn default is auto-refuel on).
        s.selected = vec![air];
        assert_eq!(btn(&s), Some(true));
        assert!(s.world.unit(air).unwrap().auto_refuel);
        s.trigger_order(OrderKind::ToggleRefuel);
        s.step_sim();
        assert!(!s.world.unit(air).unwrap().auto_refuel);
        assert_eq!(btn(&s), Some(false));
        assert_eq!(s.status_banner, crate::loc::tr("hud.refuel_off", "Auto-refuel OFF"));
        s.trigger_order(OrderKind::ToggleRefuel);
        s.step_sim();
        assert!(s.world.unit(air).unwrap().auto_refuel);
        assert_eq!(btn(&s), Some(true));
        // Tooltip resolves in English and German.
        let (title, help) = OrderKind::ToggleRefuel.tooltip();
        assert!(title.contains("Refuel"), "{title:?}");
        assert!(help.contains("refuel"), "{help:?}");
        crate::loc::set_thread_language(Some("de"));
        let (dt, dh) = OrderKind::ToggleRefuel.tooltip();
        crate::loc::set_thread_language(None);
        assert!(dt.contains("Auftanken"), "{dt:?}");
        assert!(dh.contains("Auftanken"), "{dh:?}");
    }

    #[test]
    fn cancel_produce_command_is_replay_safe_and_owner_checked() {
        let mut w = test_world(8);
        let fac = w.spawn_unit(0, "RF", (70 * SCALE, 50 * SCALE)).unwrap();
        w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 3 });
        w.issue(0, Command::Produce { factory: fac, unit_type: "RA".into(), count: 2 });
        w.run(2);
        let u = w.unit(fac).unwrap();
        assert_eq!(u.build.as_ref().unwrap().unit_type, "RT");
        assert_eq!(u.production.len(), 4);
        // Wrong army is rejected.
        assert!(!w.apply_command_direct(1, Command::CancelProduce { factory: fac, unit_type: "RT".into(), count: 1 }));
        assert!(w.apply_command_direct(0, Command::CancelProduce { factory: fac, unit_type: "RA".into(), count: 1 }));
        let q: Vec<&str> = w.unit(fac).unwrap().production.iter().map(String::as_str).collect();
        assert_eq!(q, vec!["RT", "RT", "RA"]);
        assert!(w.apply_command_direct(0, Command::CancelProduce { factory: fac, unit_type: "RT".into(), count: 3 }));
        let u = w.unit(fac).unwrap();
        assert!(u.build.is_none());
        assert_eq!(u.production.iter().map(String::as_str).collect::<Vec<_>>(), vec!["RA"]);
        assert!(!w.apply_command_direct(0, Command::CancelProduce { factory: fac, unit_type: "RT".into(), count: 1 }));
    }

    #[test]
    fn tooltip_lists_cost_time_and_combat_stats() {
        let cat = test_catalog();
        let t = item_tooltip(&cat, "RT", 20);
        assert!(t[0].starts_with("RT (T1)"));
        assert!(t[2].contains("Mass 50") && t[2].contains("Energy 250") && t[2].contains("Time 1s"), "{t:?}");
        assert!(t[3].contains("DPS 25") && t[3].contains("Range 16"), "{t:?}");
        assert_eq!(item_tooltip(&cat, "NOPE", 1), vec!["NOPE".to_string()]);
    }

    #[test]
    fn roster_backed_card_exposes_roster_and_mod_units() {
        use crate::pathfinding::PathGrid;
        use crate::roster::{BuildGroup, BuildKind, BuildOption, Roster};
        use crate::skirmish::{ArmySetup, Skirmish};
        use std::sync::Arc;

        let mut cat = test_catalog();
        // Add a roster-only T1 defense unit and a mod-added T2 unit not listed in Faction.
        let mut rmod_bld = cat.get("RPD").unwrap().clone();
        rmod_bld.id = "RMOD_PD".into();
        cat.types.insert("RMOD_PD".into(), rmod_bld);
        let mut rmod_tank = cat.get("RT").unwrap().clone();
        rmod_tank.id = "RMOD_TANK".into();
        cat.types.insert("RMOD_TANK".into(), rmod_tank);

        let mut roster = Roster::default();
        roster.options.insert(
            "RENG".into(),
            vec![
                BuildOption { id: "RF".into(), tier: 1, kind: BuildKind::Build, group: BuildGroup::Factory },
                BuildOption { id: "RMOD_PD".into(), tier: 1, kind: BuildKind::Build, group: BuildGroup::Defense },
            ],
        );
        roster.options.insert(
            "RF".into(),
            vec![
                BuildOption { id: "RT".into(), tier: 1, kind: BuildKind::Produce, group: BuildGroup::Land },
                BuildOption { id: "RMOD_TANK".into(), tier: 1, kind: BuildKind::Produce, group: BuildGroup::Land },
            ],
        );
        cat.roster = Arc::new(roster);

        let mut w = Skirmish::new(
            cat,
            PathGrid::new(32, 32, 4 * SCALE),
            (128 * SCALE, 128 * SCALE),
            vec![(20 * SCALE, 20 * SCALE)],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (24 * SCALE, 24 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (100 * SCALE, 100 * SCALE), team: 1 },
            ],
            1,
        )
        .unwrap();
        let eng = w.spawn_unit(0, "RENG", (28 * SCALE, 28 * SCALE)).unwrap();
        let fac = w.spawn_unit(0, "RF", (32 * SCALE, 28 * SCALE)).unwrap();
        let mut s = PlaySession::new(w, 0, false, 1);

        s.selected = vec![eng];
        let m = s.card_model();
        assert_eq!(m.source, Some(CardSource::Construction));
        assert!(m.items.iter().any(|i| i.unit_type == "RMOD_PD"), "mod/roster structure should appear on card");

        s.selected = vec![fac];
        let m = s.card_model();
        assert_eq!(m.source, Some(CardSource::Production));
        assert!(m.items.iter().any(|i| i.unit_type == "RMOD_TANK"), "mod/roster unit should appear on factory card");
    }

    #[test]
    fn quantum_gate_only_shows_sacus_and_routes_production_correctly() {
        use crate::pathfinding::PathGrid;
        use crate::roster::{BuildGroup, BuildKind, BuildOption, Roster};
        use crate::skirmish::{ArmySetup, Skirmish};
        use std::sync::Arc;

        let mut cat = test_catalog();
        let mut gate = cat.get("RF").unwrap().clone();
        gate.id = "RGATE".into();
        gate.tier = 3;
        cat.types.insert("RGATE".into(), gate);
        let mut sacu = cat.get("RENG").unwrap().clone();
        sacu.id = "RSACU".into();
        sacu.tier = 3;
        cat.types.insert("RSACU".into(), sacu);

        let mut roster = Roster::default();
        roster.options.insert(
            "RF".into(),
            vec![BuildOption { id: "RT".into(), tier: 1, kind: BuildKind::Produce, group: BuildGroup::Land }],
        );
        roster.options.insert(
            "RGATE".into(),
            vec![BuildOption { id: "RSACU".into(), tier: 3, kind: BuildKind::Produce, group: BuildGroup::Engineer }],
        );
        cat.roster = Arc::new(roster);

        let mut w = Skirmish::new(
            cat,
            PathGrid::new(32, 32, 4 * SCALE),
            (128 * SCALE, 128 * SCALE),
            vec![(20 * SCALE, 20 * SCALE)],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (24 * SCALE, 24 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (100 * SCALE, 100 * SCALE), team: 1 },
            ],
            2,
        )
        .unwrap();
        let fac = w.spawn_unit(0, "RF", (32 * SCALE, 28 * SCALE)).unwrap();
        let gate_id = w.spawn_unit(0, "RGATE", (40 * SCALE, 28 * SCALE)).unwrap();
        let mut s = PlaySession::new(w, 0, false, 1);

        // Selecting only the Quantum Gate exposes only RSACU, never land tanks.
        s.selected = vec![gate_id];
        let m = s.card_model();
        assert_eq!(ids(&m.items), vec!["RSACU"]);
        assert_eq!(m.tab, 3);

        // Selecting both RF and RGATE and queuing RT routes RT only to RF, not RGATE.
        s.selected = vec![fac, gate_id];
        s.queue_production("RT", 2);
        s.step_sim();
        assert!(
            s.world.unit(fac).unwrap().build.is_some() || !s.world.unit(fac).unwrap().production.is_empty(),
            "land factory should receive RT order"
        );
        assert!(
            s.world.unit(gate_id).unwrap().build.is_none() && s.world.unit(gate_id).unwrap().production.is_empty(),
            "quantum gate must NOT receive RT order"
        );
    }

    #[test]
    fn commander_engineering_tier_caps_roster_builds() {
        use crate::pathfinding::PathGrid;
        use crate::roster::{BuildGroup, BuildKind, BuildOption, Roster};
        use crate::skirmish::{ArmySetup, EnhancementSpec, Skirmish};
        use std::sync::Arc;

        let mut cat = test_catalog();
        if let Some(rc) = cat.types.get_mut("RC") {
            rc.ext.enhancements.push(EnhancementSpec {
                name: "T2Eng".into(),
                display: "T2 Engineering".into(),
                slot: "LCH".into(),
                engineering_tier: 2,
                cost_mass: 10 * SCALE,
                cost_energy: 50 * SCALE,
                build_work: 5,
                ..Default::default()
            });
        }
        let mut rrad2 = cat.get("RRAD").unwrap().clone();
        rrad2.id = "RRAD2".into();
        rrad2.tier = 2;
        cat.types.insert("RRAD2".into(), rrad2);
        let mut rrad3 = cat.get("RRAD").unwrap().clone();
        rrad3.id = "RRAD3".into();
        rrad3.tier = 3;
        cat.types.insert("RRAD3".into(), rrad3);

        let mut roster = Roster::default();
        roster.options.insert(
            "RC".into(),
            vec![
                BuildOption { id: "RRAD".into(), tier: 1, kind: BuildKind::Build, group: BuildGroup::Intel },
                BuildOption { id: "RRAD2".into(), tier: 2, kind: BuildKind::Build, group: BuildGroup::Intel },
                BuildOption { id: "RRAD3".into(), tier: 3, kind: BuildKind::Build, group: BuildGroup::Intel },
            ],
        );
        cat.roster = Arc::new(roster);

        let w = Skirmish::new(
            cat,
            PathGrid::new(32, 32, 4 * SCALE),
            (128 * SCALE, 128 * SCALE),
            vec![(20 * SCALE, 20 * SCALE)],
            &[
                ArmySetup { name: "A".into(), faction: 0, start: (24 * SCALE, 24 * SCALE), team: 0 },
                ArmySetup { name: "B".into(), faction: 1, start: (100 * SCALE, 100 * SCALE), team: 1 },
            ],
            3,
        )
        .unwrap();
        let acu = w.commander_of(0).unwrap().id;
        let mut s = PlaySession::new(w, 0, false, 1);
        s.selected = vec![acu];

        // Un-enhanced commander (tier 1) must not see T2/T3 builds even if present in roster.options.
        let m1 = s.card_model();
        assert_eq!(m1.tab_counts[1], 0, "T2 tab should be empty for T1 ACU");
        assert_eq!(m1.tab_counts[2], 0, "T3 tab should be empty for T1 ACU");
        assert!(m1.items.iter().any(|i| i.unit_type == "RRAD"));

        // Upgrade commander engineering tier to T2 -> T2 visible, T3 still hidden.
        s.world.issue(0, Command::Enhance { unit: acu, name: "T2Eng".into() });
        s.world.run(20);
        assert_eq!(s.world.unit(acu).unwrap().enh.engineering_tier, 2);
        s.set_card_tab(2);
        let m2 = s.card_model();
        assert_eq!(ids(&m2.items), vec!["RRAD2"]);
        assert_eq!(m2.tab_counts[2], 0);
    }

    #[test]
    fn aa_fallback_icon_reads_aa_with_tier_pips() {
        // SEB-2: anti-air units (every T2 flak unit) get an "AA" tile instead of
        // falling into "DF", and the tech tier flows through to the pips.
        use crate::skirmish::Role;
        use crate::skirmish::tests::ty;
        let aa = ty("RAA", Role::AntiAir, 800, 0, 50, 48);
        assert_eq!(fallback_icon(&aa).monogram, "AA");
        assert_eq!(fallback_icon(&aa).tier, 1);
        let mut aa2 = ty("RAA2", Role::AntiAir, 800, 0, 50, 48);
        aa2.tier = 2;
        let fb2 = fallback_icon(&aa2);
        assert_eq!((fb2.monogram, fb2.tier), ("AA", 2), "T2 flak reads T2");
        let pd = ty("RPD", Role::PointDefense, 600, 0, 50, 26);
        assert_eq!(fallback_icon(&pd).monogram, "DF", "point defence unchanged");
    }
}
