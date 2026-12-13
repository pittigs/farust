//! Phase 198: the visible commander upgrade entry point.
//!
//! FA shows the ACU's enhancements next to the construction tabs; before this phase farust
//! only opened its enhancement panel with the K key. This module holds what the HUD needs to
//! make the panel usable without prior knowledge:
//!
//! - the **Upgrades tab** beside the tech tabs of the command card whenever the selection
//!   holds a unit with an `Enhancements` table ([`PlaySession::upgrades_unit`]);
//! - per enhancement an **effect kind** (icon) and a **one-line summary** built from the
//!   blueprint data ([`EnhKind`], [`effect_summary`]), so content factions get the same
//!   panel as FA without extra strings;
//! - the reason a row is locked ([`lock_reason`]) and the removal an installed row offers
//!   ([`removal_for`]);
//! - keyboard (`K` opens / closes, `Shift+K` chooses, `K` installs the chosen row) and the
//!   gamepad radial entry (see [`crate::pad_match`]).
//!
//! Presentation only: enhancements reach the simulation as ordinary `Command::Enhance`
//! commands through the Phase 100 client queue.

use crate::command_card::{EnhRow, EnhState};
use crate::dds_decode::RgbaImage;
use crate::play::PlaySession;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{BuffAffect, BuffMod, Catalog, EnhancementSpec, UnitId, UnitType, buff_calc};

/// What an enhancement mainly does (picks its icon).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EnhKind {
    Engineering,
    Weapon,
    Missile,
    Shield,
    Armor,
    Economy,
    Intel,
    Stealth,
    Teleport,
    Field,
    Removal,
    Other,
}

impl EnhKind {
    pub const ALL: [EnhKind; 12] = [
        EnhKind::Engineering,
        EnhKind::Weapon,
        EnhKind::Missile,
        EnhKind::Shield,
        EnhKind::Armor,
        EnhKind::Economy,
        EnhKind::Intel,
        EnhKind::Stealth,
        EnhKind::Teleport,
        EnhKind::Field,
        EnhKind::Removal,
        EnhKind::Other,
    ];

    /// Atlas id of the original pictogram.
    pub fn icon_id(self) -> &'static str {
        match self {
            EnhKind::Engineering => "enh:kind-engineering",
            EnhKind::Weapon => "enh:kind-weapon",
            EnhKind::Missile => "enh:kind-missile",
            EnhKind::Shield => "enh:kind-shield",
            EnhKind::Armor => "enh:kind-armor",
            EnhKind::Economy => "enh:kind-economy",
            EnhKind::Intel => "enh:kind-intel",
            EnhKind::Stealth => "enh:kind-stealth",
            EnhKind::Teleport => "enh:kind-teleport",
            EnhKind::Field => "enh:kind-field",
            EnhKind::Removal => "enh:kind-removal",
            EnhKind::Other => "enh:kind-other",
        }
    }

    /// Tint of the icon and of its no-atlas fallback tile.
    pub fn tint(self) -> [f32; 4] {
        match self {
            EnhKind::Engineering => [1.0, 0.80, 0.30, 1.0],
            EnhKind::Weapon => [1.0, 0.45, 0.38, 1.0],
            EnhKind::Missile => [1.0, 0.58, 0.25, 1.0],
            EnhKind::Shield => [0.45, 0.80, 1.0, 1.0],
            EnhKind::Armor => [0.55, 0.95, 0.60, 1.0],
            EnhKind::Economy => [0.72, 0.95, 0.40, 1.0],
            EnhKind::Intel => [0.40, 0.95, 0.95, 1.0],
            EnhKind::Stealth => [0.75, 0.62, 1.0, 1.0],
            EnhKind::Teleport => [0.95, 0.55, 1.0, 1.0],
            EnhKind::Field => [0.55, 1.0, 0.82, 1.0],
            EnhKind::Removal => [0.70, 0.72, 0.76, 1.0],
            EnhKind::Other => [0.85, 0.88, 0.92, 1.0],
        }
    }

    /// The kind of `spec` on unit type `t`.
    pub fn of(cat: &Catalog, t: &UnitType, spec: &EnhancementSpec) -> Self {
        if spec.is_removal() {
            return EnhKind::Removal;
        }
        let mods = spec_mods(cat, spec);
        let has = |a: BuffAffect| mods.iter().any(|m| m.affect == a);
        if spec.engineering_tier > 0 {
            EnhKind::Engineering
        } else if spec.teleport {
            EnhKind::Teleport
        } else if spec.shield.is_some() {
            EnhKind::Shield
        } else if t.ext.enh_missiles.iter().any(|(e, _)| *e == spec.name) {
            EnhKind::Missile
        } else if t.ext.enh_weapons.iter().any(|(e, _)| *e == spec.name)
            || [BuffAffect::Damage, BuffAffect::DamageRadius, BuffAffect::MaxRadius, BuffAffect::RateOfFire]
                .into_iter()
                .any(has)
        {
            EnhKind::Weapon
        } else if spec.cloak
            || spec.radar_stealth
            || spec.jammer_radius > 0
            || spec.stealth_field_radius > 0
            || spec.cloak_field_radius > 0
        {
            EnhKind::Stealth
        } else if has(BuffAffect::MassProduction) || has(BuffAffect::EnergyProduction) || spec.salv.hold_cap > 0 {
            EnhKind::Economy
        } else if !spec.auras.is_empty() || spec.layer != Default::default() {
            EnhKind::Field
        } else if has(BuffAffect::VisionRadius) || has(BuffAffect::OmniRadius) || has(BuffAffect::RadarRadius) {
            EnhKind::Intel
        } else if has(BuffAffect::BuildRate) || spec.salv.reclaim_mult_pct > 0 {
            EnhKind::Engineering
        } else if has(BuffAffect::MaxHealth) || has(BuffAffect::Regen) || has(BuffAffect::RegenPercent) {
            EnhKind::Armor
        } else {
            EnhKind::Other
        }
    }
}

/// Every buff modifier an installed `spec` applies to its unit.
fn spec_mods(cat: &Catalog, spec: &EnhancementSpec) -> Vec<BuffMod> {
    spec.buffs.iter().filter_map(|r| cat.resolve_buff(r)).flat_map(|d| d.mods.clone()).collect()
}

/// `v` (milli) as a short number: whole when it is one, else one decimal.
fn num(v: i64) -> String {
    if v % SCALE == 0 { (v / SCALE).to_string() } else { format!("{:.1}", v as f64 / SCALE as f64) }
}

/// One-line, localized summary of what `spec` does on unit type `t` ("Builds T2, build rate
/// 40, +3000 health"), built from the parsed blueprint data.
pub fn effect_summary(cat: &Catalog, t: &UnitType, spec: &EnhancementSpec) -> String {
    let tr = crate::loc::tr;
    let mut parts: Vec<String> = Vec::new();
    if spec.is_removal() {
        let what = spec.prerequisite.as_deref().or(spec.removes.first().map(String::as_str)).unwrap_or("");
        let name = t
            .ext
            .enhancement(what)
            .map(|s| crate::loc::enhancement_name(&t.id, &s.name, &s.display))
            .unwrap_or_else(|| what.to_string());
        return capitalize(&tr("enh.sum.removes", "removes {name} and frees the slot").replace("{name}", &name));
    }
    let mods = spec_mods(cat, spec);
    let of = |a: BuffAffect| mods.iter().filter(move |m| m.affect == a);
    let any = |a: BuffAffect| of(a).next().is_some();
    if spec.engineering_tier > 0 {
        parts.push(tr("enh.sum.tech", "builds T{t}").replace("{t}", &spec.engineering_tier.to_string()));
    }
    if any(BuffAffect::BuildRate) {
        let new = buff_calc(t.build_rate * SCALE, of(BuffAffect::BuildRate));
        if new != t.build_rate * SCALE {
            parts.push(tr("enh.sum.build_rate", "build rate {v}").replace("{v}", &num(new)));
        }
    }
    let hp = buff_calc(t.max_hp, of(BuffAffect::MaxHealth)) - t.max_hp;
    if hp != 0 {
        parts.push(tr("enh.sum.health", "{v} health").replace("{v}", &format!("{}{}", sign(hp), num(hp.abs()))));
    }
    if any(BuffAffect::RegenPercent) {
        parts.push(tr("enh.sum.regen_pct", "faster repair"));
    } else if any(BuffAffect::Regen) {
        let r = buff_calc(t.ext.regen_per_sec, of(BuffAffect::Regen)) - t.ext.regen_per_sec;
        if r != 0 {
            parts.push(tr("enh.sum.regen", "{v} hp/s").replace("{v}", &format!("{}{}", sign(r), num(r.abs()))));
        }
    }
    if let Some(sh) = &spec.shield {
        let key =
            if sh.personal { ("enh.sum.pshield", "personal shield {v}") } else { ("enh.sum.shield", "shield {v}") };
        parts.push(tr(key.0, key.1).replace("{v}", &num(sh.max_hp)));
    }
    if spec.teleport {
        parts.push(tr("enh.sum.teleport", "teleporter"));
    }
    if let Some((_, m)) = t.ext.enh_missiles.iter().find(|(e, _)| *e == spec.name) {
        parts.push(if m.nuke {
            tr("enh.sum.nuke", "tactical nuke launcher")
        } else {
            tr("enh.sum.missile", "tactical missile launcher")
        });
    }
    if let Some((_, w)) = t.ext.enh_weapons.iter().find(|(e, _)| *e == spec.name) {
        parts.push(tr("enh.sum.weapon", "new weapon, range {v}").replace("{v}", &num(w.range)));
    }
    if any(BuffAffect::Damage) {
        let base = t.weapons.first().map_or(0, |w| w.damage);
        let d = buff_calc(base, of(BuffAffect::Damage)) - base;
        if d > 0 {
            parts.push(tr("enh.sum.damage", "+{v} damage").replace("{v}", &num(d)));
        } else {
            parts.push(tr("enh.sum.damage_more", "more damage"));
        }
    }
    if any(BuffAffect::MaxRadius) {
        let base = t.weapons.first().map_or(0, |w| w.range);
        let r = buff_calc(base, of(BuffAffect::MaxRadius));
        if r > 0 && r != base {
            parts.push(tr("enh.sum.range", "range {v}").replace("{v}", &num(r)));
        }
    }
    if any(BuffAffect::RateOfFire) {
        parts.push(tr("enh.sum.rof", "faster fire"));
    }
    if any(BuffAffect::MoveMult) {
        parts.push(tr("enh.sum.speed", "faster movement"));
    }
    let per_sec = |v: i64| v * TICK_HZ as i64;
    let mass = buff_calc(per_sec(t.mass_per_tick), of(BuffAffect::MassProduction)) - per_sec(t.mass_per_tick);
    if mass > 0 {
        parts.push(tr("enh.sum.mass", "+{v} mass/s").replace("{v}", &num(mass)));
    }
    let energy = buff_calc(per_sec(t.energy_per_tick), of(BuffAffect::EnergyProduction)) - per_sec(t.energy_per_tick);
    if energy > 0 {
        parts.push(tr("enh.sum.energy", "+{v} energy/s").replace("{v}", &num(energy)));
    }
    if any(BuffAffect::VisionRadius) || any(BuffAffect::OmniRadius) || any(BuffAffect::RadarRadius) {
        let omni = buff_calc(t.ext.intel.omni_radius, of(BuffAffect::OmniRadius));
        let vis = buff_calc(t.vision_radius, of(BuffAffect::VisionRadius));
        parts.push(tr("enh.sum.intel", "sensor range {v}").replace("{v}", &num(omni.max(vis))));
    }
    if spec.cloak {
        parts.push(tr("enh.sum.cloak", "cloak"));
    } else if spec.radar_stealth {
        parts.push(tr("enh.sum.stealth", "radar stealth"));
    }
    if spec.jammer_radius > 0 {
        parts.push(tr("enh.sum.jammer", "radar jammer"));
    }
    if spec.stealth_field_radius > 0 || spec.cloak_field_radius > 0 {
        parts.push(tr("enh.sum.stealth_field", "stealth field for nearby units"));
    }
    if !spec.auras.is_empty() {
        parts.push(tr("enh.sum.aura", "field that helps nearby units"));
    }
    let l = &spec.layer;
    if l.root_reach > 0 {
        parts.push(tr("enh.sum.reach", "root reach {v}").replace("{v}", &num(l.root_reach)));
    }
    if l.build_range > 0 {
        parts.push(tr("enh.sum.build_range", "build range {v}").replace("{v}", &num(l.build_range)));
    }
    if l.spore_radius > 0 {
        parts.push(tr("enh.sum.spore", "spore cloud"));
    }
    if l.field.field_radius > 0 {
        parts.push(tr("enh.sum.field_radius", "field radius {v}").replace("{v}", &num(l.field.field_radius)));
    }
    if l.field.add_supply > 0 {
        parts.push(tr("enh.sum.field_supply", "+{v} field supply").replace("{v}", &l.field.add_supply.to_string()));
    }
    if l.field.residual_ticks > 0 {
        let s = (l.field.residual_ticks as u64).div_ceil(TICK_HZ);
        parts.push(tr("enh.sum.field_residual", "field lingers {v} s").replace("{v}", &s.to_string()));
    }
    if l.field.drone_spawner.is_some() {
        parts.push(tr("enh.sum.drones", "spawns drones"));
    }
    if spec.salv.hold_cap > 0 {
        parts.push(tr("enh.sum.hold", "salvage hold {v}").replace("{v}", &num(spec.salv.hold_cap)));
    }
    if spec.salv.reclaim_mult_pct > 0 {
        parts.push(tr("enh.sum.reclaim", "faster reclaim"));
    }
    if parts.is_empty() {
        parts.push(tr("enh.sum.special", "special ability"));
    }
    capitalize(&parts.join(", "))
}

fn sign(v: i64) -> &'static str {
    if v < 0 { "-" } else { "+" }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// Seconds `spec` takes on a unit building at `rate` work per tick (FA: `BuildTime / BuildRate`).
pub fn build_secs(build_work: i64, rate: i64) -> i64 {
    let per_s = rate.max(1) * TICK_HZ as i64;
    (build_work + per_s - 1) / per_s
}

/// Why `row` is locked on a unit whose slots hold `installed`, localized. `None` when it can
/// be queued without extra steps.
pub fn lock_reason(t: &UnitType, row: &EnhRow, installed: &[(String, String)]) -> Option<String> {
    if row.state != EnhState::Locked {
        return None;
    }
    let specs = &t.ext.enhancements;
    let name_of = |n: &str| {
        t.ext.enhancement(n).map(|s| crate::loc::enhancement_name(&t.id, &s.name, &s.display)).unwrap_or(n.to_string())
    };
    match crate::ui_parity::plan_enhancement(specs, installed, &row.name) {
        Some(plan) => {
            let before: Vec<&String> = plan.iter().filter(|n| **n != row.name).collect();
            if let Some(rm) = before.first().and_then(|n| t.ext.enhancement(n)).filter(|s| s.is_removal()) {
                let cur = rm.prerequisite.as_deref().unwrap_or("");
                Some(crate::loc::tr("enh.lock.swap", "Replaces {name} in this slot").replace("{name}", &name_of(cur)))
            } else {
                let list: Vec<String> = before.iter().map(|n| name_of(n)).collect();
                Some(crate::loc::tr("enh.lock.needs", "Needs {name} first").replace("{name}", &list.join(" + ")))
            }
        }
        None => {
            let cur = installed.iter().find(|(s, _)| *s == row.slot).map(|(_, n)| n.as_str());
            Some(match cur {
                Some(c) => crate::loc::tr("enh.lock.slot", "Slot taken by {name}").replace("{name}", &name_of(c)),
                None => crate::loc::tr("enh.lock.unavailable", "Not available"),
            })
        }
    }
}

/// The removal enhancement an installed `row` offers (FA `...Remove`), when `row` is the
/// enhancement currently in its slot.
pub fn removal_for<'a>(t: &'a UnitType, row: &EnhRow, installed: &[(String, String)]) -> Option<&'a EnhancementSpec> {
    if row.state != EnhState::Installed || !installed.iter().any(|(s, n)| *s == row.slot && *n == row.name) {
        return None;
    }
    t.ext.enhancements.iter().find(|s| s.is_removal() && s.prerequisite.as_deref() == Some(row.name.as_str()))
}

/// A row the player can act on (install / queue).
pub fn actionable(t: &UnitType, row: &EnhRow, installed: &[(String, String)]) -> bool {
    match row.state {
        EnhState::Available => true,
        EnhState::Locked => crate::ui_parity::plan_enhancement(&t.ext.enhancements, installed, &row.name).is_some(),
        _ => false,
    }
}

impl PlaySession {
    /// Phase 198: the first own selected unit with enhancements (shows the Upgrades tab).
    pub fn upgrades_unit(&self) -> Option<UnitId> {
        let cat = self.world.catalog();
        self.selected.iter().filter_map(|id| self.world.unit(*id)).find_map(|u| {
            (u.army == self.human_army
                && u.alive
                && cat.get(&u.type_id).is_some_and(|t| t.ext.enhancements.iter().any(|e| !e.is_removal())))
            .then_some(u.id)
        })
    }

    /// Phase 198: the Upgrades tab (or `K`): opens / closes the enhancement panel.
    pub fn toggle_upgrades(&mut self) {
        if self.upgrades_unit().is_none() {
            self.ui_error(crate::loc::tr("enh.banner.none", "Select a commander to see its upgrades"));
            return;
        }
        self.ui.enh_open = !self.ui.enh_open;
        self.ui.enh_focus = None;
        self.ui_sound(if self.ui.enh_open {
            crate::ui_parity::UiSound::MenuOpen
        } else {
            crate::ui_parity::UiSound::MenuClose
        });
    }

    /// Phase 198: `K` (`cycle = false`) and `Shift+K` (`cycle = true`). `Shift+K` opens the
    /// panel and moves the keyboard choice to the next row that can be installed; `K` installs
    /// the chosen row, or opens / closes the panel when nothing is chosen.
    pub fn upgrades_key(&mut self, cycle: bool) {
        let Some((unit, rows)) = self.enhancement_panel() else {
            self.ui_error(crate::loc::tr("enh.banner.none", "Select a commander to see its upgrades"));
            return;
        };
        let Some(u) = self.world.unit(unit) else { return };
        let installed = u.enh.installed.clone();
        let Some(t) = self.world.catalog().get(&u.type_id).cloned() else { return };
        let open = |rows: &[EnhRow], i: usize| {
            actionable(&t, &rows[i], &installed) && self.ui.enh_queue.position(unit, &rows[i].name).is_none()
        };
        if cycle {
            self.ui.enh_open = true;
            let n = rows.len();
            let start = self.ui.enh_focus.map_or(0, |f| f + 1);
            let next = (0..n).map(|k| (start + k) % n).find(|&i| open(&rows, i));
            self.ui.enh_focus = next;
            match next {
                Some(i) => {
                    let r = &rows[i];
                    let name = crate::loc::enhancement_name(&t.id, &r.name, &r.display);
                    let key = crate::keymap::active_arc().label(crate::keymap::Action::Enhance).unwrap_or_default();
                    self.status_banner =
                        crate::loc::tr("enh.banner.chosen", "{name}: {m} mass, {e} energy - {key} installs")
                            .replace("{name}", &name)
                            .replace("{m}", &(r.cost_mass / SCALE).to_string())
                            .replace("{e}", &(r.cost_energy / SCALE).to_string())
                            .replace("{key}", &key);
                    self.ui_sound(crate::ui_parity::UiSound::EnhanceRollover);
                }
                None => self.ui_error(crate::loc::tr("enh.banner.all_done", "No more upgrades to install")),
            }
            return;
        }
        match self.ui.enh_focus.filter(|&i| self.ui.enh_open && i < rows.len() && open(&rows, i)) {
            Some(i) => {
                self.ui.enh_focus = None;
                self.trigger_enhance_row(i);
            }
            None => self.toggle_upgrades(),
        }
    }

    /// Phase 198: the Remove button of an installed row queues its removal enhancement.
    pub fn remove_enhancement_row(&mut self, idx: usize) {
        let Some((unit, rows)) = self.enhancement_panel() else { return };
        let Some(row) = rows.get(idx) else { return };
        let Some(u) = self.world.unit(unit) else { return };
        let rm = self
            .world
            .catalog()
            .get(&u.type_id)
            .and_then(|t| removal_for(t, row, &u.enh.installed))
            .map(|s| s.name.clone());
        match rm {
            Some(n) => {
                self.queue_enhancement(unit, &n);
            }
            None => self.ui_error(crate::loc::tr("enh.banner.no_remove", "This upgrade cannot be removed")),
        }
    }
}

/// Original 48×48 pictograms for every [`EnhKind`] plus FA's own enhancement buttons
/// (`textures/ui/common/game/<faction>-enhancements/<icon>_btn_up.dds`, ids
/// `enh:<faction>/<icon>`) when the install is present.
pub fn enhancement_icons(game_dir: Option<&std::path::Path>) -> Vec<(String, RgbaImage)> {
    let cell = crate::command_card::ICON_CELL as u32;
    let mut out: Vec<(String, RgbaImage)> = EnhKind::ALL
        .iter()
        .map(|k| (k.icon_id().to_string(), crate::dds_decode::resize_rgba_bilinear(&kind_pictogram(*k), cell, cell)))
        .collect();
    out.push(("enh:tab".to_string(), crate::dds_decode::resize_rgba_bilinear(&tab_pictogram(), cell, cell)));
    if let Some(dir) = game_dir {
        let scd = crate::scd::gamedata_dir(dir).join("textures.scd");
        let is_btn = |l: &str| l.contains("-enhancements/") && l.ends_with("_btn_up.dds");
        if let Ok(files) = crate::scd::read_scd_matching(&scd, |name| is_btn(&name.to_ascii_lowercase())) {
            for (name, bytes) in files {
                let l = name.replace('\\', "/").to_ascii_lowercase();
                let Some((dir, file)) = l.rsplit_once('/') else { continue };
                let faction = dir.rsplit('/').next().unwrap_or("").trim_end_matches("-enhancements");
                let icon = file.trim_end_matches("_btn_up.dds");
                if let Ok(img) = crate::dds_decode::decode_dds_rgba8(&bytes) {
                    out.push((
                        format!("enh:{faction}/{icon}"),
                        crate::dds_decode::resize_rgba_bilinear(&img, cell, cell),
                    ));
                }
            }
        }
    }
    out
}

/// FA's enhancement button id for `unit_id`'s enhancement `key` (`enh:<faction>/<icon>`).
pub fn fa_icon_id(unit_id: &str, key: &str) -> Option<String> {
    let icon = crate::loc::enhancement_icon(unit_id, key)?;
    let faction = match unit_id.get(..2)?.to_ascii_uppercase().as_str() {
        "UE" => "uef",
        "UR" => "cybran",
        "UA" => "aeon",
        "XS" => "seraphim",
        _ => return None,
    };
    Some(format!("enh:{faction}/{icon}"))
}

/// Original pictogram of `kind` (never letters, never FA art).
pub fn kind_pictogram(kind: EnhKind) -> RgbaImage {
    use crate::command_card::Pic;
    let t = kind.tint();
    let c = [(t[0] * 255.0) as u8, (t[1] * 255.0) as u8, (t[2] * 255.0) as u8, 255];
    let w: [u8; 4] = [235, 242, 250, 255];
    let mut p = Pic::new();
    match kind {
        EnhKind::Engineering => {
            // Wrench over a tech chevron.
            p.circle(16, 16, 7, c, 2);
            p.line((21, 21), (38, 38), c, 3);
            p.line((10, 10), (15, 15), [10, 16, 24, 255], 2);
            p.line((26, 12), (34, 6), w, 1);
            p.line((34, 6), (42, 12), w, 1);
        }
        EnhKind::Weapon => {
            p.circle(24, 24, 13, c, 1);
            p.line((24, 4), (24, 16), c, 1);
            p.line((24, 32), (24, 44), c, 1);
            p.line((4, 24), (16, 24), c, 1);
            p.line((32, 24), (44, 24), c, 1);
            p.circle(24, 24, 2, w, 1);
        }
        EnhKind::Missile => {
            p.line((10, 38), (34, 14), c, 3);
            p.tri((34, 8), (40, 14), (31, 17), w);
            p.line((8, 32), (16, 40), c, 1);
        }
        EnhKind::Shield => {
            p.circle(24, 26, 16, c, 2);
            p.rect(6, 30, 36, 14, [0, 0, 0, 0], true);
            p.rect(14, 34, 20, 4, w, true);
        }
        EnhKind::Armor => {
            p.tri((24, 6), (40, 14), (24, 42), c);
            p.tri((24, 6), (8, 14), (24, 42), c);
            p.line((24, 14), (24, 34), w, 1);
            p.line((16, 24), (32, 24), w, 1);
        }
        EnhKind::Economy => {
            p.tri((16, 8), (26, 20), (6, 20), [130, 235, 110, 255]);
            p.tri((6, 20), (26, 20), (16, 34), [70, 165, 65, 255]);
            p.tri((34, 12), (24, 30), (32, 30), [255, 212, 48, 255]);
            p.tri((30, 26), (40, 26), (28, 42), [255, 212, 48, 255]);
        }
        EnhKind::Intel => {
            p.circle(24, 24, 16, c, 1);
            p.circle(24, 24, 9, c, 1);
            p.line((24, 24), (36, 14), w, 1);
            p.circle(24, 24, 1, w, 1);
        }
        EnhKind::Stealth => {
            p.circle(24, 24, 14, c, 1);
            p.line((10, 38), (38, 10), w, 2);
            p.circle(24, 24, 4, c, 2);
        }
        EnhKind::Teleport => {
            p.circle(24, 24, 15, c, 1);
            p.circle(24, 24, 9, c, 1);
            p.arrow((10, 38), (38, 10), w);
        }
        EnhKind::Field => {
            p.circle(24, 24, 18, c, 1);
            for (x, y) in [(24, 12), (14, 30), (34, 30)] {
                p.rect(x - 3, y - 3, 6, 6, w, true);
            }
        }
        EnhKind::Removal => {
            p.line((12, 12), (36, 36), c, 3);
            p.line((36, 12), (12, 36), c, 3);
        }
        EnhKind::Other => {
            p.rect(10, 10, 28, 28, c, false);
            p.rect(18, 18, 12, 12, w, true);
        }
    }
    p.img()
}

/// Up-arrow pictogram of the Upgrades tab (`enh:tab`).
pub fn tab_pictogram() -> RgbaImage {
    let mut p = crate::command_card::Pic::new();
    let c: [u8; 4] = [255, 214, 90, 255];
    p.tri((24, 4), (42, 22), (6, 22), c);
    p.rect(17, 22, 14, 10, c, true);
    p.rect(17, 36, 14, 4, c, true);
    p.rect(17, 43, 14, 3, c, true);
    p.img()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skirmish::{ShieldSpec, UnitTypeExt};

    fn unit(enh: Vec<EnhancementSpec>) -> UnitType {
        let mut t = crate::skirmish::tests::test_catalog().get("RC").unwrap().clone();
        t.ext = UnitTypeExt { enhancements: enh, ..t.ext.clone() };
        t
    }

    #[test]
    fn kinds_and_summaries_follow_the_blueprint_data() {
        let cat = crate::skirmish::tests::test_catalog();
        let eng = EnhancementSpec {
            name: "Eng".into(),
            slot: "LCH".into(),
            engineering_tier: 2,
            cost_mass: SCALE,
            cost_energy: SCALE,
            build_work: 10,
            ..Default::default()
        };
        let sh = EnhancementSpec {
            name: "Sh".into(),
            slot: "RCH".into(),
            shield: Some(ShieldSpec {
                max_hp: 2000 * SCALE,
                radius: 0,
                regen_per_tick: 0,
                upkeep_per_tick: 0,
                personal: false,
                timing: Default::default(),
            }),
            ..Default::default()
        };
        let rm = EnhancementSpec {
            name: "EngRemove".into(),
            slot: "LCH".into(),
            prerequisite: Some("Eng".into()),
            removes: vec!["Eng".into()],
            ..Default::default()
        };
        let t = unit(vec![eng.clone(), sh.clone(), rm.clone()]);
        assert_eq!(EnhKind::of(&cat, &t, &eng), EnhKind::Engineering);
        assert_eq!(EnhKind::of(&cat, &t, &sh), EnhKind::Shield);
        assert_eq!(EnhKind::of(&cat, &t, &rm), EnhKind::Removal);
        assert_eq!(effect_summary(&cat, &t, &eng), "Builds T2");
        assert_eq!(effect_summary(&cat, &t, &sh), "Shield 2000");
        assert!(effect_summary(&cat, &t, &rm).starts_with("Removes Eng"));
        assert_eq!(build_secs(600, 10), 6);
        assert_eq!(build_secs(601, 10), 7);
        let icons = enhancement_icons(None);
        assert_eq!(icons.len(), EnhKind::ALL.len() + 1);
        assert!(icons.iter().all(|(_, i)| i.width as usize == crate::command_card::ICON_CELL));
    }

    /// Phase 198: the Upgrades tab is in the command card at every size, scale and theme
    /// whenever the selection holds a unit with enhancements, and it opens the panel.
    #[test]
    fn upgrades_tab_is_visible_clickable_and_opens_the_panel() {
        use crate::hud::{HudAction, HudLayout};
        use crate::settings::UiTheme;
        let (mut s, acu) = crate::ui_parity::test_session_with_acu_enhancements();
        s.selected = vec![acu];
        for theme in [UiTheme::Modern, UiTheme::Classic] {
            for (w, h) in [(1280, 720), (1280, 800), (1920, 1080), (2560, 1440), (3840, 2160)] {
                for scale in [1.0, 1.25, 1.5, 2.0] {
                    let l = HudLayout::compute_scaled(&s, w, h, theme, scale);
                    let tab = l.card.upgrades.expect("Upgrades tab");
                    let p = l.card.panel;
                    assert!(tab[0] >= p[0] && tab[0] + tab[2] <= p[0] + p[2] + 0.5, "{theme:?} {w}x{h}@{scale}");
                    assert!(tab[2] >= 24.0 && tab[3] >= 24.0, "touch target");
                    for (r, _) in &l.card.tabs {
                        assert!(r[0] + r[2] <= tab[0], "tech tabs stay left of the Upgrades tab");
                    }
                    if let Some(pg) = l.card.page {
                        assert!(pg[1] > tab[1] + tab[3] - 0.5 || pg[0] >= tab[0] + tab[2], "page button clear");
                    }
                    let (cx, cy) = ((tab[0] + tab[2] * 0.5) * l.scale, (tab[1] + tab[3] * 0.5) * l.scale);
                    assert_eq!(l.hit_test_button(cx, cy), Some(HudAction::ToggleUpgrades));
                    assert!(!crate::hud::hud_tooltip(&s, &l, HudAction::ToggleUpgrades).is_empty());
                }
            }
        }
        s.trigger_hud_action(HudAction::ToggleUpgrades, false);
        assert!(s.ui.enh_open);
        let l = HudLayout::compute(&s, 1920, 1080);
        let e = l.enh.as_ref().expect("panel open");
        assert_eq!(e.row_h, 46.0, "full rows fit at 1080p");
        // Grouped by slot, left arm first.
        assert_eq!(crate::command_card::slot_order(&e.headers[0].1), 0);
        s.trigger_hud_action(HudAction::ToggleUpgrades, false);
        assert!(!s.ui.enh_open && HudLayout::compute(&s, 1920, 1080).enh.is_none());
        // No unit with enhancements selected: no tab.
        s.selected.clear();
        assert!(HudLayout::compute(&s, 1920, 1080).card.upgrades.is_none());
    }

    /// Phase 198: K opens / closes, Shift+K chooses a row, K installs it; Remove and cancel.
    #[test]
    fn keys_choose_and_install_and_buttons_remove_and_cancel() {
        use crate::hud::{HudAction, HudLayout};
        let (mut s, acu) = crate::ui_parity::test_session_with_acu_enhancements();
        s.selected = vec![acu];
        s.trigger_hud_action(HudAction::EnhanceNext, false);
        assert!(s.ui.enh_open && s.ui.enh_queue.queued(acu).is_empty(), "K only opens");
        s.trigger_hud_action(HudAction::EnhanceNext, false);
        assert!(!s.ui.enh_open, "K again closes");
        s.trigger_hud_action(HudAction::EnhanceNext, true);
        let rows = s.enhancement_panel().unwrap().1;
        let f = s.ui.enh_focus.expect("Shift+K chooses");
        assert!(s.ui.enh_open && rows[f].state == EnhState::Available);
        s.trigger_hud_action(HudAction::EnhanceNext, true);
        let f2 = s.ui.enh_focus.unwrap();
        assert_ne!(f, f2, "Shift+K moves on");
        let name = rows[f2].name.clone();
        s.trigger_hud_action(HudAction::EnhanceNext, false);
        assert_eq!(s.ui.enh_queue.queued(acu).first(), Some(&name), "K installs the chosen row");
        assert!(s.ui.enh_open && s.ui.enh_focus.is_none());
        // The queued row offers a cancel button.
        let l = HudLayout::compute(&s, 1920, 1080);
        let e = l.enh.as_ref().unwrap();
        let (_, idx) = *e.cancel.first().expect("cancel button");
        assert_eq!(rows[idx].name, name);
        s.trigger_hud_action(HudAction::EnhCancel(idx as u16), false);
        assert!(s.ui.enh_queue.queued(acu).is_empty(), "cancelled");
        // An installed enhancement with a removal offers Remove, which queues the removal.
        s.world.script_apply_enhancement(acu, "AdvancedEngineering");
        let l = HudLayout::compute(&s, 1920, 1080);
        let e = l.enh.as_ref().unwrap();
        let (_, idx) = *e.remove.first().expect("Remove button");
        let rows = s.enhancement_panel().unwrap().1;
        assert_eq!(rows[idx].name, "AdvancedEngineering");
        let tip = crate::hud::hud_tooltip(&s, &l, HudAction::EnhRemove(idx as u16));
        assert!(tip[0].contains("AdvancedEngineering"), "{tip:?}");
        s.trigger_hud_action(HudAction::EnhRemove(idx as u16), false);
        assert_eq!(s.ui.enh_queue.queued(acu), vec!["AdvancedEngineeringRemove".to_string()]);
        // Locked rows explain themselves: ShieldGeneratorField needs Shield first.
        let u = s.world.unit(acu).unwrap();
        let t = s.world.catalog().get(&u.type_id).unwrap().clone();
        let row = rows.iter().find(|r| r.name == "ShieldGeneratorField").unwrap();
        assert_eq!(lock_reason(&t, row, &u.enh.installed).as_deref(), Some("Needs Shield first"));
        let alloc = rows.iter().find(|r| r.name == "ResourceAllocation").unwrap();
        assert_eq!(
            lock_reason(&t, alloc, &u.enh.installed).as_deref(),
            Some("Replaces AdvancedEngineering in this slot")
        );
    }
}
