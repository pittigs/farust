//! Per-viewer memory of enemy structures for display (Forged Alliance's "last seen" buildings).
//!
//! Render-only: lives in the play session, never in the sim world, and never feeds back into
//! the simulation. An enemy immobile structure that was visible to the viewing army is kept
//! here with the data needed to draw a dimmed copy once it leaves view. The memory is
//! corrected only by sight: a spot in view that no longer holds the structure drops it; a
//! structure that dies, upgrades or is captured out of sight changes nothing on screen.
//!
//! The viewed army (observer / replay perspective switch) owns the memory: switching the
//! viewer starts it empty, which is the simpler of the two options.

use crate::skirmish::{ArmyId, Role, Skirmish, Unit, UnitId};
use std::collections::BTreeMap;

/// What the viewer last saw of one enemy structure.
#[derive(Debug, Clone)]
pub struct Remembered {
    pub id: UnitId,
    pub type_id: String,
    pub army: ArmyId,
    pub role: Role,
    /// Sim position and footprint radius (sim units).
    pub x: i64,
    pub y: i64,
    pub radius: i64,
    /// Drawn height above the terrain when last seen (footprint drop), metres.
    pub dy: f32,
    /// Drawn heading (structures render at heading 0, as live).
    pub yaw: f32,
    /// In view this frame: drawn live, not as a memory.
    pub live: bool,
}

#[derive(Debug, Default, Clone)]
pub struct FogMemory {
    viewer: Option<ArmyId>,
    items: BTreeMap<UnitId, Remembered>,
    rev: u64,
    /// Fingerprint of the ids drawn as memories (a flip changes the minimap).
    ghost_sig: u64,
}

impl FogMemory {
    /// Bumps when the remembered set (or what is drawn from it) changed: the minimap cache key.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Structures currently out of sight (the ones drawn as memories), in id order.
    pub fn ghosts(&self) -> impl Iterator<Item = &Remembered> {
        self.items.values().filter(|r| !r.live)
    }

    /// SEB-141: ids of every remembered structure. A remembered structure that is now only a
    /// radar blip is drawn as its ghost alone; the blip is skipped (main view and minimap).
    pub fn remembered_ids(&self) -> std::collections::HashSet<UnitId> {
        self.items.keys().copied().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// One frame: `seen` are the enemy immobile structures visible to `viewer` right now,
    /// with their drawn lift above the terrain. With no fog (`viewer == None`) nothing is kept.
    pub fn update<'a>(
        &mut self,
        world: &Skirmish,
        viewer: Option<ArmyId>,
        seen: impl IntoIterator<Item = (&'a Unit, f32)>,
    ) {
        if viewer != self.viewer || viewer.is_none() {
            if !self.items.is_empty() {
                self.items.clear();
                self.rev += 1;
            }
            self.viewer = viewer;
        }
        let Some(viewer) = viewer else { return };
        for r in self.items.values_mut() {
            r.live = false;
        }
        let mut changed = false;
        for (u, dy) in seen {
            match self.items.get_mut(&u.id) {
                Some(r) if r.type_id == u.type_id && r.army == u.army && r.x == u.pos.x && r.y == u.pos.y => {
                    r.live = true;
                    if (r.dy - dy).abs() > 1e-3 {
                        r.dy = dy;
                    }
                }
                _ => {
                    self.items.insert(
                        u.id,
                        Remembered {
                            id: u.id,
                            type_id: u.type_id.clone(),
                            army: u.army,
                            role: u.role,
                            x: u.pos.x,
                            y: u.pos.y,
                            radius: u.radius,
                            dy,
                            yaw: 0.0,
                            live: true,
                        },
                    );
                    changed = true;
                }
            }
        }
        // Corrections come only from looking at the place. A unit still in the world is
        // never judged by its (hidden) state: only captured structures, which the viewer's
        // side owns and shows live, are dropped; a unit gone from the world is dropped once
        // its spot is in view.
        let mut drop_ids: Vec<UnitId> = Vec::new();
        for r in self.items.values().filter(|r| !r.live) {
            match world.unit(r.id) {
                Some(u) => {
                    if world.are_allies(viewer, u.army) {
                        drop_ids.push(r.id);
                    }
                }
                None => {
                    if spot_in_view(world, viewer, r) {
                        drop_ids.push(r.id);
                    }
                }
            }
        }
        for id in drop_ids {
            self.items.remove(&id);
            changed = true;
        }
        let sig = self
            .items
            .values()
            .filter(|r| !r.live)
            .fold(0u64, |a, r| a.wrapping_add((u64::from(r.id) + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
        if changed || sig != self.ghost_sig {
            self.ghost_sig = sig;
            self.rev += 1;
        }
    }
}

/// Whether the viewer's side has vision (or omni) over the footprint of `r` right now: the
/// same distance test [`Skirmish::intel_visibility`] applies to a live structure there.
fn spot_in_view(world: &Skirmish, viewer: ArmyId, r: &Remembered) -> bool {
    world.units().any(|u| {
        if !world.are_allies(viewer, u.army) || u.carried_by.is_some() {
            return false;
        }
        let dx = (u.pos.x - r.x) as i128;
        let dy = (u.pos.y - r.y) as i128;
        let d2 = dx * dx + dy * dy;
        let vis = (u.vision_radius + r.radius) as i128;
        if d2 <= vis * vis {
            return true;
        }
        let omni = (u.omni_radius + r.radius) as i128;
        u.omni_radius > 0 && !u.maint_stalled && d2 <= omni * omni
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_world;

    /// Enemy (army 1) factory "BF" at `x`, a scout of army 0 at `scout_x` (vision radius is
    /// whatever the test catalog gives "RT").
    fn setup(scout_x: i64) -> (Skirmish, UnitId, UnitId) {
        let mut w = test_world(7);
        let fac = w.spawn_unit(1, "BF", (120 * SCALE, 120 * SCALE)).unwrap();
        let scout = w.spawn_unit(0, "RT", (scout_x * SCALE, 120 * SCALE)).unwrap();
        (w, fac, scout)
    }

    fn seen_of(w: &Skirmish) -> Vec<(&Unit, f32)> {
        w.units()
            .filter(|u| u.army == 1 && u.is_immobile_structure())
            .filter(|u| w.intel_visibility(0, u) == crate::skirmish::IntelVisibility::Visible)
            .map(|u| (u, 0.0))
            .collect()
    }

    fn step(m: &mut FogMemory, w: &Skirmish) {
        m.update(w, Some(0), seen_of(w));
    }

    #[test]
    fn seen_structure_stays_listed_after_vision_is_lost() {
        let (mut w, fac, scout) = setup(110);
        let mut m = FogMemory::default();
        step(&mut m, &w);
        assert_eq!(m.ghosts().count(), 0, "in view: drawn live, not as a memory");
        assert_eq!(m.len(), 1);
        w.script_destroy_unit(scout);
        step(&mut m, &w);
        let g: Vec<_> = m.ghosts().collect();
        assert_eq!(g.len(), 1, "out of sight: kept as a memory");
        assert_eq!(g[0].id, fac);
        assert_eq!((g[0].x, g[0].y), (120 * SCALE, 120 * SCALE));
    }

    #[test]
    fn removed_after_the_spot_is_seen_empty() {
        let (mut w, fac, scout) = setup(110);
        let mut m = FogMemory::default();
        step(&mut m, &w);
        w.script_destroy_unit(scout);
        w.script_destroy_unit(fac);
        step(&mut m, &w);
        assert_eq!(m.ghosts().count(), 1, "died unseen: the display does not change");
        // A new scout looks at the empty spot.
        let _s2 = w.spawn_unit(0, "RT", (115 * SCALE, 120 * SCALE)).unwrap();
        step(&mut m, &w);
        assert!(m.is_empty(), "spot seen empty: memory dropped");
    }

    #[test]
    fn unchanged_when_the_structure_dies_unseen() {
        let (mut w, fac, scout) = setup(110);
        let mut m = FogMemory::default();
        step(&mut m, &w);
        w.script_destroy_unit(scout);
        step(&mut m, &w);
        let rev = m.rev();
        w.script_kill_unit(fac, Some(1), None);
        w.script_destroy_unit(fac);
        for _ in 0..3 {
            step(&mut m, &w);
        }
        assert_eq!(m.rev(), rev, "nothing changed for the viewer");
        assert_eq!(m.ghosts().count(), 1);
    }

    #[test]
    fn mobile_units_are_not_remembered_and_fog_off_keeps_nothing() {
        let (mut w, _fac, scout) = setup(110);
        let tank = w.spawn_unit(1, "BT", (118 * SCALE, 120 * SCALE)).unwrap();
        let mut m = FogMemory::default();
        step(&mut m, &w);
        assert!(m.ghosts().all(|g| g.id != tank) && m.len() == 1, "only the structure is kept");
        w.script_destroy_unit(scout);
        step(&mut m, &w);
        assert!(m.ghosts().all(|g| g.id != tank));
        m.update(&w, None, seen_of(&w));
        assert!(m.is_empty(), "no fog of war: nothing remembered");
    }

    #[test]
    fn switching_the_viewer_starts_empty() {
        let (w, _fac, _scout) = setup(110);
        let mut m = FogMemory::default();
        step(&mut m, &w);
        assert_eq!(m.len(), 1);
        m.update(&w, Some(1), std::iter::empty());
        assert!(m.is_empty());
    }
}
