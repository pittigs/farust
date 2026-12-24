//! Rules 54 (SEB-139): automatic target acquisition needs intel.
//!
//! FA only lets a weapon pick a target its army knows about: a unit the army (or an ally
//! sharing intel) sees, or a radar / sonar blip. Before rules 54 every weapon acquired any
//! enemy in range, so artillery fired into the fog with no scout or radar in sight.
//!
//! [`IntelOracle`] answers, for every spatial snapshot entry, the armies with intel on it —
//! bit for bit what [`Skirmish::intel_visibility`] answers (!= `Hidden`). Every spatial
//! rebuild gathers the sensors; an entry's sight / radar bits are worked out the first time an
//! acquisition query reaches it and kept (a pure function of the rebuild's state, so the
//! worker that computes it does not matter). Acquisition refuses entries without the firer's
//! bit, which gates weapon acquisition, attack-move / patrol acquisition and guard engagement
//! alike. Explicit orders (attack a
//! unit, attack ground, missile launch) are not gated: a player or AI can only aim them at
//! what it knows of, and ground fire is by definition aimed at a place.

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

/// Plain-sight sensors up to this range are found through the spatial grid around each
/// target; longer sight (and every radar, sonar and omni sensor) goes on a short list.
const GRID_SIGHT_MAX: i64 = 48 * SCALE;

/// Cache flag: the entry's sensor bits are known (the low 16 bits).
const KNOWN: u32 = 1 << 16;

/// One snapshot entry's sensors (stalled ones already zeroed) and the armies it informs.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sensor {
    am: u16,
    /// Senses by plain sight only, at most [`GRID_SIGHT_MAX`] (found through the grid).
    short: bool,
    x: i64,
    y: i64,
    vision: i64,
    omni: i64,
    radar: i64,
    sonar: i64,
}

impl Sensor {
    pub(super) fn of(u: &Unit, am: u16) -> Self {
        let omni = if u.maint_stalled { 0 } else { u.omni_radius };
        let radar = if u.maint_stalled { 0 } else { u.radar_radius };
        let sonar = if u.maint_stalled { 0 } else { u.sonar_radius };
        let vision = u.vision_radius;
        Sensor {
            am,
            short: am != 0 && vision > 0 && vision <= GRID_SIGHT_MAX && omni == 0 && radar == 0 && sonar == 0,
            x: u.pos.x,
            y: u.pos.y,
            vision,
            omni,
            radar,
            sonar,
        }
    }

    fn senses(&self) -> bool {
        self.am != 0 && self.vision.max(self.omni).max(self.radar).max(self.sonar) > 0
    }
}

/// Rules 54: who has intel on each entry of one spatial snapshot (see the module docs).
#[derive(Debug, Default)]
pub(super) struct IntelOracle {
    /// False after a rebuild without intel: nothing is known to anyone.
    on: bool,
    allies: [u16; MAX_ARMIES],
    all: u16,
    full: u16,
    by_team: bool,
    short_max: i64,
    sens: Vec<Sensor>,
    long: Vec<u32>,
    /// Remote-view and control-field bits per entry (set at the rebuild; empty when none).
    extra: Vec<u16>,
    cache: Vec<AtomicU32>,
}

impl IntelOracle {
    /// An oracle for a rebuild without intel.
    pub(super) fn off() -> Self {
        Self::default()
    }

    /// Whether `army` has intel on entry `i` of `snaps` (the snapshot this oracle was built
    /// with, and its grid).
    #[inline]
    pub(super) fn has(&self, i: usize, army: ArmyId, snaps: &[UnitSpatialSnap], grid: &SpatialGrid) -> bool {
        if !self.on {
            return false;
        }
        let bit = 1u16 << (army & 15);
        self.base(i, &snaps[i]) & bit != 0 || self.mask(i, snaps, grid) & bit != 0
    }

    #[inline]
    fn base(&self, i: usize, o: &UnitSpatialSnap) -> u16 {
        self.allies.get(o.army as usize).copied().unwrap_or(0) | self.full | self.extra.get(i).copied().unwrap_or(0)
    }

    /// Entry `i`'s full mask (base and sensor bits), worked out on first use.
    fn mask(&self, i: usize, snaps: &[UnitSpatialSnap], grid: &SpatialGrid) -> u16 {
        let c = self.cache[i].load(Ordering::Relaxed);
        if c & KNOWN != 0 {
            return c as u16;
        }
        let m = self.compute(i, snaps, grid);
        self.cache[i].store(KNOWN | m as u32, Ordering::Relaxed);
        m
    }

    /// Target-centric: an entry only needs the bits of the armies not allied to it. Plain
    /// sight from short sensors is looked up in the grid around the target and stops once
    /// every needed bit is set; the few long-sighted, radar, sonar and omni sensors are
    /// checked from a list for the bits still missing. Bit for bit the sensor-centric
    /// [`Skirmish::intel_masks_reference`]: a search stops only once nothing can be added.
    fn compute(&self, i: usize, snaps: &[UnitSpatialSnap], grid: &SpatialGrid) -> u16 {
        let o = &snaps[i];
        let mut m = self.base(i, o);
        let need = self.all & !self.allies.get(o.army as usize).copied().unwrap_or(0);
        if m & need == need {
            return m;
        }
        let op = (o.x, o.y);
        // A sensor `s` sees `o` by plain sight (the reference's vision test).
        let sight = |s: &Sensor, d2: i128| !o.cloaked && d2 <= ((s.vision + o.radius) as i128).pow(2);
        if !o.cloaked && self.short_max > 0 {
            let probe = |j: u32| {
                let s = &self.sens[j as usize];
                if !s.short || s.am & need & !m == 0 {
                    return false;
                }
                if sight(s, dist_sq(op, (s.x, s.y))) {
                    m |= s.am;
                    return m & need == need;
                }
                false
            };
            let r = self.short_max + o.radius;
            if self.by_team {
                grid.any_enemy_in_radius(o.x, o.y, r, o.team, probe);
            } else {
                grid.any_in_radius(o.x, o.y, r, probe);
            }
            if m & need == need {
                return m;
            }
        }
        for &j in &self.long {
            let s = &self.sens[j as usize];
            if s.am & need & !m == 0 {
                continue;
            }
            let d2 = dist_sq(op, (s.x, s.y));
            let within = |r: i64| r > 0 && d2 <= ((r + o.radius) as i128).pow(2);
            let seen = (s.omni > 0 && within(s.omni))
                || sight(s, d2)
                || (!o.radar_stealth && within(s.radar))
                || (!o.radar_stealth && o.domain == NavDomain::Naval && within(s.sonar));
            if seen {
                m |= s.am;
                if m & need == need {
                    break;
                }
            }
        }
        m
    }
}

impl Skirmish {
    /// Per army, the armies allied to it (bit = army id; itself included).
    pub(super) fn intel_allies(&self) -> [u16; MAX_ARMIES] {
        let n_armies = self.armies.len().min(MAX_ARMIES);
        let mut allies = [0u16; MAX_ARMIES];
        for (a, m) in allies.iter_mut().enumerate().take(n_armies) {
            for b in 0..n_armies {
                if self.are_allies(a as ArmyId, b as ArmyId) {
                    *m |= 1 << b;
                }
            }
        }
        allies
    }

    /// The first (sensor-centric) form of [`Self::intel_masks`], kept as the reference the
    /// fast form is tested against (`intel_masks_fast_form_equals_the_reference`).
    #[cfg(test)]
    pub(super) fn intel_masks_reference(&self, snaps: &[UnitSpatialSnap]) -> Vec<u16> {
        let n_armies = self.armies.len().min(MAX_ARMIES);
        let allies: Vec<u16> = (0..n_armies)
            .map(|a| {
                (0..n_armies).filter(|&b| self.are_allies(a as ArmyId, b as ArmyId)).fold(0u16, |m, b| m | (1 << b))
            })
            .collect();
        let ally_mask = |army: ArmyId| allies.get(army as usize).copied().unwrap_or(0);
        // Own and allied units are always known (and everything to a measuring harness).
        let mut mask: Vec<u16> = snaps.iter().map(|s| ally_mask(s.army) | self.full_intel).collect();
        if snaps.is_empty() {
            return mask;
        }
        let all: u16 = allies.iter().fold(0, |m, a| m | a);
        let max_r = snaps.iter().map(|s| s.radius).max().unwrap_or(0);
        let grid = &*self.spatial;
        let cell = grid.cell_size().max(1);
        let by_team = self.alliances.is_none();
        // Visits every entry whose centre may lie within `r` (+ its radius) of `c`; huge radii
        // (T3 radar, omni) scan the snapshot instead of thousands of empty cells.
        let visit = |c: (i64, i64), r: i64, team: u8, f: &mut dyn FnMut(usize)| {
            let span = (2 * (r + max_r)) / cell + 1;
            if (span as i128) * (span as i128) > snaps.len() as i128 {
                (0..snaps.len()).for_each(&mut *f);
            } else if by_team {
                grid.for_each_enemy_in_radius(c.0, c.1, r + max_r, team, |i| f(i as usize));
            } else {
                grid.for_each_in_radius(c.0, c.1, r + max_r, |i| f(i as usize));
            }
        };
        for u in self.units.values() {
            if !u.alive || u.carried_by.is_some() {
                continue;
            }
            let am = ally_mask(u.army);
            if am == 0 {
                continue;
            }
            let team = self.armies.get(u.army as usize).map(|a| a.team).unwrap_or(u.army);
            let p = (u.pos.x, u.pos.y);
            let omni = if u.maint_stalled { 0 } else { u.omni_radius };
            let radar = if u.maint_stalled { 0 } else { u.radar_radius };
            let sonar = if u.maint_stalled { 0 } else { u.sonar_radius };
            let reach = u.vision_radius.max(omni).max(radar).max(sonar);
            if reach > 0 {
                visit(p, reach, team, &mut |i| {
                    let o = &snaps[i];
                    if mask[i] & am == am {
                        return;
                    }
                    let d2 = dist_sq(p, (o.x, o.y));
                    let within = |r: i64| r > 0 && d2 <= ((r + o.radius) as i128).pow(2);
                    // Vision has no `r > 0` test in `intel_visibility` (a 0 sight still
                    // sees a target whose radius covers the sensor).
                    let seen = (omni > 0 && within(omni))
                        || (!o.cloaked && d2 <= ((u.vision_radius + o.radius) as i128).pow(2))
                        || (!o.radar_stealth && within(radar))
                        || (!o.radar_stealth && o.domain == NavDomain::Naval && within(sonar));
                    if seen {
                        mask[i] |= am;
                    }
                });
            }
            // SEB-9: an Eye's satellite sees around its target (plain vision).
            if let Some(rp) = u.remote_view
                && !u.maint_stalled
                && let Some(rv) = self.catalog.get(&u.type_id).and_then(|t| t.ext.remote_viewing)
            {
                visit(rp, rv.radius, team, &mut |i| {
                    let o = &snaps[i];
                    if !o.cloaked && dist_sq(rp, (o.x, o.y)) <= ((rv.radius + o.radius) as i128).pow(2) {
                        mask[i] |= am;
                    }
                });
            }
        }
        // Phase 126: live control fields (and Listening Arrays) detect what stands in them.
        if self.fields().is_some() {
            for a in 0..n_armies {
                let bit = 1u16 << a;
                for (i, o) in snaps.iter().enumerate() {
                    if mask[i] & bit == 0 && self.field_detects(a as ArmyId, (o.x, o.y)) {
                        mask[i] |= bit;
                    }
                }
            }
        }
        debug_assert!(mask.iter().all(|m| m & !(all | self.full_intel) == 0));
        mask
    }

    /// The oracle for a fresh snapshot: `sens` holds [`Sensor::of`] per entry (the snapshot
    /// holds exactly the live, uncarried units, in id order) with `allies` from
    /// [`Self::intel_allies`].
    pub(super) fn intel_oracle(
        &self,
        snaps: &[UnitSpatialSnap],
        sens: Vec<Sensor>,
        allies: [u16; MAX_ARMIES],
    ) -> IntelOracle {
        debug_assert_eq!(sens.len(), snaps.len());
        let n_armies = self.armies.len().min(MAX_ARMIES);
        let all: u16 = allies.iter().fold(0, |m, a| m | a);
        let mut short_max = 0i64;
        let mut long: Vec<u32> = Vec::new();
        for (i, s) in sens.iter().enumerate() {
            if s.short {
                short_max = short_max.max(s.vision);
            } else if s.senses() {
                long.push(i as u32);
            }
        }
        // SEB-9: an Eye's satellite sees around its target (plain vision).
        let mut extra: Vec<u16> = Vec::new();
        for u in self
            .units
            .values()
            .filter(|u| u.remote_view.is_some() && u.alive && u.carried_by.is_none() && !u.maint_stalled)
        {
            let (Some(rp), Some(rv)) = (u.remote_view, self.catalog.get(&u.type_id).and_then(|t| t.ext.remote_viewing))
            else {
                continue;
            };
            extra.resize(snaps.len(), 0);
            let am = allies.get(u.army as usize).copied().unwrap_or(0);
            for (i, o) in snaps.iter().enumerate() {
                if !o.cloaked && dist_sq(rp, (o.x, o.y)) <= ((rv.radius + o.radius) as i128).pow(2) {
                    extra[i] |= am;
                }
            }
        }
        // Phase 126: live control fields (and Listening Arrays) detect what stands in them.
        if let Some(fl) = self.fields() {
            extra.resize(snaps.len(), 0);
            self.field_detect_masks(fl, snaps, n_armies, &mut extra);
        }
        IntelOracle {
            on: true,
            allies,
            all,
            full: self.full_intel,
            by_team: self.alliances.is_none(),
            short_max,
            sens,
            long,
            extra,
            cache: (0..snaps.len()).map(|_| AtomicU32::new(0)).collect(),
        }
    }

    /// Every entry's mask at once (the equivalence tests).
    #[cfg(test)]
    pub(super) fn intel_masks(&self, snaps: &[UnitSpatialSnap]) -> Vec<u16> {
        let allies = self.intel_allies();
        let sens: Vec<Sensor> = self
            .units
            .values()
            .filter(|u| u.alive && u.carried_by.is_none())
            .map(|u| Sensor::of(u, allies.get(u.army as usize).copied().unwrap_or(0)))
            .collect();
        let oracle = self.intel_oracle(snaps, sens, allies);
        (0..snaps.len()).map(|i| oracle.mask(i, snaps, &self.spatial)).collect()
    }

    /// Sets, per entry, the bits of the armies whose (allied) control field or Listening
    /// Array detects it: bit for bit [`Self::field_detects`] for every (army, entry), with the
    /// field-detecting armies and the detector units gathered once instead of per query.
    fn field_detect_masks(
        &self,
        fl: &fields::FieldLayerState,
        snaps: &[UnitSpatialSnap],
        n_armies: usize,
        mask: &mut [u16],
    ) {
        // The viewers a detector of army `x` informs: every `a` with `are_allies(a, x)`.
        let viewers =
            |x: ArmyId| (0..n_armies).filter(|&a| self.are_allies(a as ArmyId, x)).fold(0u16, |m, a| m | (1 << a));
        // Armies whose own field detects, and the armies allied to them (who share it).
        let field_armies: Vec<ArmyId> =
            fl.grids.keys().copied().filter(|&a| self.field_rule(a).is_some_and(|r| r.field_detect)).collect();
        // Listening Arrays: (armies allied to its owner, centre, radius²).
        let mut detectors: Vec<(u16, (i64, i64), i128)> = Vec::new();
        for u in self.units.values() {
            if !u.alive || u.carried_by.is_some() || u.stunned > 0 || u.maint_stalled {
                continue;
            }
            if let Some(t) = self.catalog.get(&u.type_id) {
                let r = t.ext.layer.field.detect_radius;
                if r > 0 {
                    let am = viewers(u.army);
                    detectors.push((am, (u.pos.x, u.pos.y), (r as i128) * (r as i128)));
                }
            }
        }
        if field_armies.is_empty() && detectors.is_empty() {
            return;
        }
        let field_armies: Vec<(ArmyId, u16)> = field_armies.into_iter().map(|a| (a, viewers(a))).collect();
        for (i, o) in snaps.iter().enumerate() {
            let p = (o.x, o.y);
            let mut m = 0u16;
            for &(fa, am) in &field_armies {
                if am & !(mask[i] | m) != 0 && self.field_net_at(fa, p) != 0 {
                    m |= am;
                }
            }
            for &(am, c, r2) in &detectors {
                if am & !(mask[i] | m) != 0 && dist_sq(c, p) <= r2 {
                    m |= am;
                }
            }
            mask[i] |= m;
        }
    }

    /// Rules 54: gives every army intel on every unit (weapon-parity and balance harnesses
    /// that measure weapons, never a game). Takes effect at the next spatial rebuild.
    pub fn grant_full_intel_for_harness(&mut self) {
        self.full_intel = u16::MAX;
        self.rebuild_spatial();
    }

    /// Rules 54: whether `army` currently has intel (sight or a radar / sonar blip) on `id`,
    /// as automatic acquisition sees it. False for units not in the spatial snapshot.
    pub fn army_has_intel_on(&self, army: ArmyId, id: UnitId) -> bool {
        // The snapshot is built in ascending `UnitId` order.
        let snap = &self.spatial_snap;
        snap.binary_search_by_key(&id, |s| s.id).is_ok_and(|i| self.intel_oracle.has(i, army, snap, &self.spatial))
    }
}
