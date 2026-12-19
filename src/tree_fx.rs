//! Phase 153: trees that fall and burn.
//!
//! FA's tree props (`ScriptClass = 'Tree'`, 50 HP, `/lua/proptree.lua`) are knocked over by
//! blasts and set on fire by them; big units crush them. farust's sim keeps map props only as
//! reclaim sources (Phase 34) and has no prop damage, so this is a **render-only** echo of
//! those events: [`TreeFx`] *observes* the world tick by tick (splash shells landing, large
//! wrecks appearing, commanders exploding, experimentals walking) the way the decal tracker
//! does, and decides which trees near those events fall and which burn. Every choice is a pure
//! function of the observed event and a fixed hash, nothing is fed back, and a fallen tree
//! keeps its reclaim value exactly as before (the sim never knows it fell).
//!
//! The renderer hides a felled tree's static prop record and draws a posed copy instead
//! (`fell_instance`): it tips over its base away from the event, easing in like a falling
//! trunk, and chars while it burns ([`pose`]); burning trees emit fire and smoke particles.

use std::collections::{BTreeMap, BTreeSet};

use crate::skirmish::{Skirmish, UnitId};

/// One tree site: world position, `.scmap` position bits (the reclaim / prop key) and height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TreeSite {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub key: (u32, u32),
    pub height: f32,
}

/// Whether a prop blueprint / mesh key is a tree (FA keeps trees under `.../Props/Trees/`).
pub fn is_tree_prop(mesh_key: &str) -> bool {
    let k = mesh_key.to_ascii_lowercase();
    k.contains("/trees/") || k.contains("/tree/") || k.contains("pine") || k.contains("palm")
}

const CELL: f32 = 16.0;

/// The trees of a map on a grid for radius queries.
#[derive(Debug, Clone, Default)]
pub struct TreeSites {
    sites: Vec<TreeSite>,
    cells: BTreeMap<(i32, i32), Vec<u32>>,
}

impl TreeSites {
    pub fn new(sites: Vec<TreeSite>) -> Self {
        let mut cells: BTreeMap<(i32, i32), Vec<u32>> = BTreeMap::new();
        for (i, s) in sites.iter().enumerate() {
            cells.entry(((s.x / CELL).floor() as i32, (s.z / CELL).floor() as i32)).or_default().push(i as u32);
        }
        Self { sites, cells }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.sites.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    pub fn get(&self, key: (u32, u32)) -> Option<&TreeSite> {
        // Few queries per frame (felled trees only): a linear scan of the cell holding it.
        self.sites.iter().find(|s| s.key == key)
    }

    /// Trees within `r` of (x, z), in a stable order.
    pub fn within(&self, x: f32, z: f32, r: f32) -> Vec<&TreeSite> {
        let (c0x, c0z) = (((x - r) / CELL).floor() as i32, ((z - r) / CELL).floor() as i32);
        let (c1x, c1z) = (((x + r) / CELL).floor() as i32, ((z + r) / CELL).floor() as i32);
        let mut out = Vec::new();
        for cz in c0z..=c1z {
            for cx in c0x..=c1x {
                if let Some(ids) = self.cells.get(&(cx, cz)) {
                    for &i in ids {
                        let s = &self.sites[i as usize];
                        if (s.x - x).powi(2) + (s.z - z).powi(2) <= r * r {
                            out.push(s);
                        }
                    }
                }
            }
        }
        out
    }
}

/// One felled tree as the renderer poses it: (prop key, fall direction, tilt, char).
pub type TreePose = ((u32, u32), [f32; 2], f32, f32);

/// A felled tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Felled {
    /// Unit vector (x, z) the tree falls towards.
    pub dir: [f32; 2],
    /// Tick of the event, plus a per-tree delay (ticks) so a stand does not drop in lockstep.
    pub tick: u64,
    pub delay: f32,
    pub burn: bool,
}

/// Fall duration (ticks): a 10–20 m trunk takes about a second to hit the ground.
pub const FALL_TICKS: f32 = 11.0;
/// Final tilt (radians): the crown rests on the ground, not quite horizontal.
pub const FALL_ANGLE: f32 = 1.42;
/// How long a tree burns (ticks), and how fast it chars.
pub const BURN_TICKS: u64 = 220;
const CHAR_TICKS: f32 = 90.0;
/// Most felled trees remembered (oldest dropped: they reappear standing, as after a seek).
pub const MAX_FELLED: usize = 4096;

/// Tilt, char amount (0..1, the instanced shader's wreck char) and whether still burning at
/// `now` (ticks, fractional with the render interpolation).
pub fn pose(f: &Felled, now: f32) -> (f32, f32, bool) {
    let t = now - f.tick as f32 - f.delay;
    let s = (t / FALL_TICKS).clamp(0.0, 1.0);
    // Gravity: the angle accelerates (s²), with a tiny settle at the end.
    let angle = FALL_ANGLE * s * s;
    if !f.burn {
        return (angle, 0.0, false);
    }
    let bt = now - f.tick as f32;
    let char_amt = (bt / CHAR_TICKS).clamp(0.0, 1.0) * 0.85;
    (angle, char_amt, bt >= 0.0 && bt < BURN_TICKS as f32)
}

/// The rows (3 × 4, row-major, translation in `.w`) of a prop instance tipped over its base by
/// `angle` towards `dir` (Rodrigues about the horizontal axis `up × dir`).
pub fn fell_rows(rows: [[f32; 4]; 3], dir: [f32; 2], angle: f32) -> [[f32; 4]; 3] {
    let (s, c) = angle.sin_cos();
    let k = [dir[1], 0.0, -dir[0]];
    // R = c·I + s·[k]x + (1 - c)·k kᵀ
    let kx = [[0.0, -k[2], k[1]], [k[2], 0.0, -k[0]], [-k[1], k[0], 0.0]];
    let r: [[f32; 3]; 3] = std::array::from_fn(|i| {
        std::array::from_fn(|j| c * f32::from(i == j) + s * kx[i][j] + (1.0 - c) * k[i] * k[j])
    });
    std::array::from_fn(|i| {
        let mut row = [0.0; 4];
        for (j, v) in row.iter_mut().take(3).enumerate() {
            *v = (0..3).map(|m| r[i][m] * rows[m][j]).sum();
        }
        row[3] = rows[i][3];
        row
    })
}

/// Deterministic hash to `0..1`.
fn hash01(a: u32, b: u32, salt: u32) -> f32 {
    crate::shore_waves::hash01(a ^ salt.rotate_left(16), i64::from(b), salt)
}

/// Render-only tracker of felled / burning trees.
#[derive(Debug, Clone, Default)]
pub struct TreeFx {
    pub felled: BTreeMap<(u32, u32), Felled>,
    order: std::collections::VecDeque<(u32, u32)>,
    last_tick: u64,
    started: bool,
    shells: BTreeMap<u32, (f32, f32, f32)>,
    wrecks_seen: BTreeSet<UnitId>,
    /// SEB-10: entries of `Skirmish::props_destroyed` consumed so far.
    destroyed_seen: usize,
    cmdr_last: BTreeMap<crate::skirmish::ArmyId, (f32, f32)>,
    /// Fire / smoke emission points of the last observed tick (taken by the renderer).
    fires: Vec<([f32; 3], f32)>,
    /// Bumped whenever the felled set changes.
    pub revision: u64,
    /// Whether the last uploaded pose still moved (the renderer uploads one settled pose more).
    pub was_animating: bool,
}

impl TreeFx {
    /// Fells the trees within `r` of (x, z): they fall away from the point; those within
    /// `burn_r` burn (all of them for fire-heavy events, otherwise about half).
    pub(crate) fn blast(&mut self, sites: &TreeSites, x: f32, z: f32, r: f32, burn_r: f32, tick: u64) -> bool {
        let mut changed = false;
        for s in sites.within(x, z, r) {
            if self.felled.contains_key(&s.key) {
                continue;
            }
            let (dx, dz) = (s.x - x, s.z - z);
            let len = (dx * dx + dz * dz).sqrt();
            let h = hash01(s.key.0, s.key.1, 7);
            let dir = if len > 0.05 {
                [dx / len, dz / len]
            } else {
                let a = h * std::f32::consts::TAU;
                [a.cos(), a.sin()]
            };
            let burn = len <= burn_r && hash01(s.key.0, s.key.1, 11) < 0.6;
            self.felled.insert(s.key, Felled { dir, tick, delay: h * 3.0 + len * 0.15, burn });
            self.order.push_back(s.key);
            changed = true;
        }
        while self.order.len() > MAX_FELLED {
            if let Some(k) = self.order.pop_front() {
                self.felled.remove(&k);
            }
        }
        changed
    }

    /// Catches up with `w` (no-op while the tick stands; a backward jump — replay seek,
    /// quickload — clears everything, like the decal tracker).
    pub fn observe(&mut self, w: &Skirmish, sites: &TreeSites) {
        let tick = w.tick();
        if tick < self.last_tick {
            *self = Self { revision: self.revision + 1, ..Self::default() };
        }
        if self.started && tick == self.last_tick {
            return;
        }
        let first = !self.started;
        self.started = true;
        self.last_tick = tick;
        self.fires.clear();
        let s = crate::sim::SCALE as f32;
        let mut changed = false;

        // Splash shells that landed this tick.
        let now: BTreeMap<u32, (f32, f32, f32)> = w
            .projectiles()
            .filter(|p| p.splash_radius > 0)
            .map(|p| (p.id, (p.target.x as f32 / s, p.target.y as f32 / s, p.splash_radius as f32 / s)))
            .collect();
        let landed: Vec<(f32, f32, f32)> =
            self.shells.iter().filter(|(id, _)| !now.contains_key(id)).map(|(_, v)| *v).collect();
        self.shells = now;
        if !sites.is_empty() {
            for (x, z, splash) in landed {
                let r = (splash * 1.1 + 0.5).clamp(1.0, 30.0);
                changed |= self.blast(sites, x, z, r, r * 0.6, tick);
            }
        }

        // Large wrecks (structures, experimentals) knock over the trees around them.
        let mut wrecks = Vec::new();
        for wr in w.wrecks() {
            if self.wrecks_seen.insert(wr.id) && !first {
                let r = w.catalog().get(&wr.type_id).map_or(1.0, |t| t.radius as f32 / s);
                wrecks.push((wr.pos.x as f32 / s, wr.pos.y as f32 / s, r));
            }
        }
        if self.wrecks_seen.len() > 8192 {
            let live: BTreeSet<UnitId> = w.wrecks().map(|wr| wr.id).collect();
            self.wrecks_seen.retain(|id| live.contains(id));
        }
        for (x, z, r) in wrecks {
            if r >= 1.5 && !sites.is_empty() {
                changed |= self.blast(sites, x, z, (r * 2.2).min(40.0), r * 1.2, tick);
            }
        }

        // A commander's death nuke flattens and burns everything near it.
        for a in w.armies() {
            if let Some(c) = w.commander_of(a.id) {
                self.cmdr_last.insert(a.id, (c.pos.x as f32 / s, c.pos.y as f32 / s));
            }
        }
        let gone: Vec<_> = self.cmdr_last.keys().filter(|a| w.commander_of(**a).is_none()).copied().collect();
        for a in gone {
            if let Some((x, z)) = self.cmdr_last.remove(&a)
                && !first
                && !sites.is_empty()
            {
                changed |= self.blast(sites, x, z, 32.0, 24.0, tick);
            }
        }

        // Experimentals and other big walkers crush the trees in their path (FA's
        // `Gen_Tree_Crush`); they fall in the walking direction, nothing burns.
        if !sites.is_empty() {
            for u in w.units().filter(|u| u.alive && u.moving && u.carried_by.is_none()) {
                let r = u.radius as f32 / s;
                if r < 2.5 || u.domain != crate::flowfield::NavDomain::Land {
                    continue;
                }
                let (x, z) = (u.pos.x as f32 / s, u.pos.y as f32 / s);
                // `heading_mrad` is `atan2(dx, dz)`.
                let h = u.heading_mrad as f32 / 1000.0;
                let (fx, fz) = (h.sin(), h.cos());
                for site in sites.within(x, z, r) {
                    if self.felled.contains_key(&site.key) {
                        continue;
                    }
                    // Mostly forward, a little away from the hull's centre line.
                    let (dx, dz) = (site.x - x, site.z - z);
                    let side = (dx * fz - dz * fx).signum() * 0.35;
                    let d = [fx - fz * side, fz + fx * side];
                    let l = d[0].hypot(d[1]).max(1e-4);
                    let h = hash01(site.key.0, site.key.1, 13);
                    let felled = Felled { dir: [d[0] / l, d[1] / l], tick, delay: h * 1.5, burn: false };
                    self.felled.insert(site.key, felled);
                    self.order.push_back(site.key);
                    changed = true;
                }
            }
        }

        // SEB-10: props the sim destroyed by weapons fell exactly where the sim
        // says. This also covers beams and other impacts the shell echo misses;
        // reclaimed props hide instead and never land here.
        if !sites.is_empty() {
            let destroyed = w.props_destroyed();
            for &(x, z) in &destroyed[self.destroyed_seen.min(destroyed.len())..] {
                changed |= self.blast(sites, x as f32 / s, z as f32 / s, 1.0, 0.75, tick);
            }
            self.destroyed_seen = destroyed.len();
        }

        // Fire and smoke from the burning trees (one emission per tree per tick).
        let now_f = tick as f32;
        for (key, f) in &self.felled {
            let (angle, _, burning) = pose(f, now_f);
            if !burning {
                continue;
            }
            if let Some(site) = sites.get(*key) {
                // Along the (tilting) trunk, a third of the way up.
                let up = site.height * 0.35;
                let (sa, ca) = angle.sin_cos();
                let p = [site.x + f.dir[0] * up * sa, site.y + up * ca + 0.3, site.z + f.dir[1] * up * sa];
                let fade = 1.0 - (now_f - f.tick as f32) / BURN_TICKS as f32;
                self.fires.push((p, fade.clamp(0.0, 1.0)));
            }
        }
        if changed {
            self.revision += 1;
        }
    }

    /// Takes this tick's fire emission points (empty on later frames of the same tick).
    pub fn take_fires(&mut self) -> Vec<([f32; 3], f32)> {
        std::mem::take(&mut self.fires)
    }

    /// Whether any tree is still moving or burning at `now` (ticks).
    pub fn animating(&self, now: f32) -> bool {
        self.felled.values().any(|f| {
            let (a, _, burning) = pose(f, now);
            burning || a < FALL_ANGLE - 1e-4
        })
    }

    /// `(prop key, fall direction, tilt, char)` of every felled tree at `now` (ticks).
    pub fn poses(&self, now: f32) -> Vec<TreePose> {
        self.felled
            .iter()
            .map(|(k, f)| {
                let (a, c, _) = pose(f, now);
                (*k, f.dir, a, c)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(rows: &[[f32; 4]; 3], v: [f32; 3]) -> [f32; 3] {
        std::array::from_fn(|i| rows[i][0] * v[0] + rows[i][1] * v[1] + rows[i][2] * v[2] + rows[i][3])
    }

    #[test]
    fn felled_tree_tips_over_its_base_towards_the_fall_direction() {
        let base = [[0.05, 0.0, 0.0, 10.0], [0.0, 0.05, 0.0, 2.0], [0.0, 0.0, 0.05, 30.0]];
        let dir = [0.6, 0.8];
        let rows = fell_rows(base, dir, std::f32::consts::FRAC_PI_2);
        // The base stays put; the crown (mesh-local up 200 = 10 m) lies 10 m along `dir`.
        assert_eq!(apply(&rows, [0.0; 3]), [10.0, 2.0, 30.0]);
        let top = apply(&rows, [0.0, 200.0, 0.0]);
        assert!((top[0] - 16.0).abs() < 1e-3 && (top[1] - 2.0).abs() < 1e-3 && (top[2] - 38.0).abs() < 1e-3, "{top:?}");
        // Angle 0 is the identity.
        assert_eq!(fell_rows(base, dir, 0.0), base);
        // Scale is kept (rotation only).
        let col = |j: usize| (rows[0][j].powi(2) + rows[1][j].powi(2) + rows[2][j].powi(2)).sqrt();
        assert!((col(0) - 0.05).abs() < 1e-6 && (col(1) - 0.05).abs() < 1e-6 && (col(2) - 0.05).abs() < 1e-6);
    }

    #[test]
    fn pose_eases_down_then_chars_and_stops_burning() {
        let f = Felled { dir: [1.0, 0.0], tick: 100, delay: 2.0, burn: true };
        assert_eq!(pose(&f, 101.0).0, 0.0, "still standing during the delay");
        let mid = pose(&f, 102.0 + FALL_TICKS * 0.5).0;
        assert!(mid > 0.0 && mid < FALL_ANGLE * 0.5, "accelerating fall ({mid})");
        assert!((pose(&f, 200.0).0 - FALL_ANGLE).abs() < 1e-6);
        assert!(pose(&f, 150.0).2 && !pose(&f, 100.0 + BURN_TICKS as f32 + 1.0).2);
        assert!(pose(&f, 400.0).1 > 0.8, "charred");
        let cold = Felled { burn: false, ..f };
        assert_eq!(pose(&cold, 400.0).1, 0.0);
        assert!(!pose(&cold, 150.0).2);
    }

    #[test]
    fn sites_answer_radius_queries() {
        let sites = TreeSites::new(
            (0..100)
                .map(|i| TreeSite {
                    x: (i % 10) as f32 * 5.0,
                    y: 0.0,
                    z: (i / 10) as f32 * 5.0,
                    key: (i, 0),
                    height: 10.0,
                })
                .collect(),
        );
        assert_eq!(sites.len(), 100);
        let near = sites.within(20.0, 20.0, 5.1);
        assert_eq!(near.len(), 5, "centre + 4 neighbours");
        assert!(sites.within(500.0, 500.0, 10.0).is_empty());
        assert_eq!(sites.get((42, 0)).map(|s| (s.x, s.z)), Some((10.0, 20.0)));
    }

    /// SEB-10: the render follows the sim — a sim-destroyed prop fells its tree.
    #[test]
    fn observe_fells_sim_destroyed_props() {
        let s = crate::sim::SCALE;
        let mut w = crate::skirmish::tests::test_world(1);
        w.set_props(vec![crate::skirmish::MapProp {
            pos: (100 * s, 100 * s),
            mass: 10 * s,
            energy: 0,
            src_xz: (7, 7),
        }]);
        let arty = w.spawn_unit(0, "RA", (100 * s, 80 * s)).unwrap();
        w.issue(0, crate::skirmish::Command::AttackGround { units: vec![arty], x: 100 * s, y: 100 * s, queue: false });
        w.run(80);
        assert_eq!(w.props_destroyed(), &[(100 * s, 100 * s)]);
        let sites = TreeSites::new(vec![TreeSite { x: 100.0, y: 0.0, z: 100.0, key: (7, 7), height: 10.0 }]);
        let mut fx = TreeFx::default();
        fx.observe(&w, &sites);
        assert!(fx.felled.contains_key(&(7, 7)), "sim-destroyed tree felled");
        // Second observe consumes nothing new (and reclaimed props never land here).
        let n = fx.felled.len();
        fx.observe(&w, &sites);
        assert_eq!(fx.felled.len(), n);
    }

    #[test]
    fn blast_fells_trees_away_from_the_point_once() {
        let sites = TreeSites::new(vec![
            TreeSite { x: 12.0, y: 0.0, z: 10.0, key: (1, 1), height: 10.0 },
            TreeSite { x: 10.0, y: 0.0, z: 7.0, key: (2, 2), height: 10.0 },
            TreeSite { x: 30.0, y: 0.0, z: 10.0, key: (3, 3), height: 10.0 },
        ]);
        let mut fx = TreeFx::default();
        assert!(fx.blast(&sites, 10.0, 10.0, 4.0, 2.0, 50));
        assert_eq!(fx.felled.len(), 2);
        assert_eq!(fx.felled[&(1, 1)].dir, [1.0, 0.0]);
        assert_eq!(fx.felled[&(2, 2)].dir, [0.0, -1.0]);
        assert!(!fx.blast(&sites, 10.0, 10.0, 4.0, 2.0, 60), "already felled");
        assert_eq!(fx.felled[&(1, 1)].tick, 50);
    }

    /// Artillery shells landing in a stand of trees fell and burn some of them; observing
    /// changes nothing in the sim (same state hash as an unobserved twin run).
    #[test]
    fn artillery_fells_and_burns_trees_without_touching_the_sim() {
        let setup = || {
            let mut w = crate::skirmish::tests::test_world(5);
            let tanks: Vec<UnitId> =
                (0..6).map(|i| w.spawn_unit(0, "RA", (60_000 + i * 3_000, 60_000)).unwrap()).collect();
            for i in 0..6 {
                w.spawn_unit(1, "BT", (60_000 + i * 3_000, 110_000)).unwrap();
            }
            w.issue(0, crate::skirmish::Command::Move { units: tanks, x: 70_000, y: 85_000, queue: false });
            w
        };
        // A stand of trees all over the target area (2 m apart).
        let mut sites = Vec::new();
        for i in 0..40u32 {
            for j in 0..30u32 {
                let (x, z) = (40.0 + i as f32 * 2.0, 90.0 + j as f32 * 2.0);
                sites.push(TreeSite { x, y: 0.0, z, key: (x.to_bits(), z.to_bits()), height: 12.0 });
            }
        }
        let sites = TreeSites::new(sites);
        let mut observed = setup();
        let mut twin = setup();
        let mut fx = TreeFx::default();
        let mut fires = 0usize;
        for _ in 0..600 {
            observed.step();
            twin.step();
            fx.observe(&observed, &sites);
            fires += fx.take_fires().len();
        }
        assert!(!fx.felled.is_empty(), "shells landing among trees fell some");
        assert!(fx.felled.values().any(|f| f.burn), "and set some on fire");
        assert!(fx.felled.values().any(|f| !f.burn), "not every felled tree burns");
        assert!(fires > 0, "burning trees emit fire / smoke");
        assert!(fx.felled.len() < sites.len(), "only trees near the impacts");
        assert_eq!(observed.state_hash(), twin.state_hash(), "render-only: the sim is untouched");
        // Observing the same tick again changes nothing; a seek back clears the trees.
        let rev = fx.revision;
        fx.observe(&observed, &sites);
        assert_eq!(fx.revision, rev);
        let early = setup();
        fx.observe(&early, &sites);
        assert!(fx.felled.is_empty());
    }

    #[test]
    fn tree_props_are_recognised() {
        assert!(is_tree_prop("/env/evergreen/props/trees/pine06_prop.bp"));
        assert!(is_tree_prop("env/tropical/props/trees/groups/palm01_group.bp"));
        assert!(!is_tree_prop("/env/evergreen/props/rocks/rock01_prop.bp"));
    }
}
