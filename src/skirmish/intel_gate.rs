//! Rules 54 (SEB-139): automatic target acquisition needs intel.
//!
//! FA only lets a weapon pick a target its army knows about: a unit the army (or an ally
//! sharing intel) sees, or a radar / sonar blip. Before rules 54 every weapon acquired any
//! enemy in range, so artillery fired into the fog with no scout or radar in sight.
//!
//! [`Skirmish::intel_masks`] computes, for every spatial snapshot entry, the armies with intel
//! on it — bit for bit what [`Skirmish::intel_visibility`] answers (!= `Hidden`), only in one
//! pass over the sensors instead of one scan per (viewer, target). The snapshot's
//! `hidden_from` then refuses entries without the firer's bit, which gates weapon acquisition,
//! attack-move / patrol acquisition and guard engagement alike. Explicit orders (attack a
//! unit, attack ground, missile launch) are not gated: a player or AI can only aim them at
//! what it knows of, and ground fire is by definition aimed at a place.

use super::*;

impl Skirmish {
    /// Per entry of `snaps` (the snapshot being built, aligned with `self.spatial`), the
    /// armies (bit = army id) that see the unit or hold it as a radar / sonar blip.
    pub(super) fn intel_masks(&self, snaps: &[UnitSpatialSnap]) -> Vec<u16> {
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
        snap.binary_search_by_key(&id, |s| s.id).is_ok_and(|i| (snap[i].intel >> (army & 15)) & 1 == 1)
    }
}
