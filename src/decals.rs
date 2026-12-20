//! Phase 41: dynamic terrain marks — craters under fresh wrecks, scorch marks where splash
//! shells land and tank treads behind moving land units. (Phase 159 dropped the scorch-star
//! "footprint" under structures: not FA's pad; its texture still serves the contact shadows.)
//!
//! Render-only: the tracker *observes* the world frame by frame (new wrecks, vanished
//! projectiles, unit movement) and never feeds anything back into the sim. Each kind lives
//! in a fixed-size ring ([`BUDGET`]), so long battles stay within a bounded decal count;
//! timed marks fade out over [`LIFE_TICKS`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::flowfield::NavDomain;
use crate::scene::GpuVertex;
use crate::scmap::ScMap;
use crate::skirmish::{Skirmish, UnitId};

/// Decal kinds (index into the per-kind arrays).
pub const SCORCH: usize = 0;
pub const CRATER: usize = 1;
pub const TREAD: usize = 2;
pub const FOOTPRINT: usize = 3;
/// Phase 219: FA's tarmac pads are not a ring kind any more ([`crate::tarmacs::PadTracker`]).
/// Phase 207: FA's permanent strategic-nuke marks (`CreateDecal(.., duration 0, ..)` in the
/// nuke controllers), one kind per texture; from `NUKE_BASE`.
pub const NUKE_BASE: usize = 4;
pub const NUKE_PATHS: [&str; 4] = [
    "env/Common/decals/crater01_albedo.dds",
    "env/Common/decals/nuke_scorch_003_albedo.dds",
    "env/Common/decals/nuke_scorch_001_albedo.dds",
    "env/Common/decals/Scorch_012_albedo.dds",
];
/// The FA texture names in [`crate::nuke_fx::decals`], in [`NUKE_PATHS`] order.
const NUKE_NAMES: [&str; 4] = ["crater01", "nuke_scorch_003", "nuke_scorch_001", "scorch_012"];
/// Phase 217: FA's death scorches (`CreateScorchMarkDecal` / `Splat` pick one of ten
/// `scorch_00N_albedo` textures), one kind per texture; from `DEATH_SCORCH_BASE`.
pub const DEATH_SCORCH_BASE: usize = NUKE_BASE + NUKE_PATHS.len();
pub const DEATH_SCORCH_PATHS: [&str; 10] = [
    "env/Common/decals/Scorch_001_albedo.dds",
    "env/Common/decals/Scorch_002_albedo.dds",
    "env/Common/decals/Scorch_003_albedo.dds",
    "env/Common/decals/Scorch_004_albedo.dds",
    "env/Common/decals/Scorch_005_albedo.dds",
    "env/Common/decals/Scorch_006_albedo.dds",
    "env/Common/decals/Scorch_007_albedo.dds",
    "env/Common/decals/Scorch_008_albedo.dds",
    "env/Common/decals/Scorch_009_albedo.dds",
    "env/Common/decals/Scorch_010_albedo.dds",
];
/// Phase 217: FA rolls each death scorch's life in `Random(300, 600)` s; a kind has one
/// lifetime here, so the death scorches live FA's mean, 450 s.
pub const DEATH_SCORCH_LIFE_TICKS: u64 = 4_500;
pub const KINDS: usize = DEATH_SCORCH_BASE + DEATH_SCORCH_PATHS.len();

/// Max live marks per kind.
pub const BUDGET: [usize; KINDS] = {
    let mut b = [96usize; KINDS];
    b[SCORCH] = 256;
    b[CRATER] = 128;
    b[TREAD] = 384;
    b[FOOTPRINT] = 512;
    let mut i = 0;
    while i < DEATH_SCORCH_PATHS.len() {
        b[DEATH_SCORCH_BASE + i] = 64;
        i += 1;
    }
    b
};
/// Lifetime per kind in sim ticks (0 = while the source exists).
pub const LIFE_TICKS: [u64; KINDS] = {
    let mut l = [0u64; KINDS];
    l[SCORCH] = 1_800;
    l[CRATER] = 3_000;
    l[TREAD] = 150;
    let mut i = 0;
    while i < DEATH_SCORCH_PATHS.len() {
        l[DEATH_SCORCH_BASE + i] = DEATH_SCORCH_LIFE_TICKS;
        i += 1;
    }
    l
};
/// FA textures per kind (case-insensitive inside `env.scd` / `textures.scd`).
pub const TEXTURES: [&str; KINDS] = {
    let mut t = [""; KINDS];
    t[SCORCH] = "env/Common/decals/Scorch_001_albedo.dds";
    t[CRATER] = "env/Common/decals/crater01_albedo.dds";
    t[TREAD] = "textures/tilesets/_global/tank_treads.dds";
    t[FOOTPRINT] = "textures/tilesets/_global/scorch_mark.dds";
    let mut i = 0;
    while i < NUKE_PATHS.len() {
        t[NUKE_BASE + i] = NUKE_PATHS[i];
        i += 1;
    }
    let mut i = 0;
    while i < DEATH_SCORCH_PATHS.len() {
        t[DEATH_SCORCH_BASE + i] = DEATH_SCORCH_PATHS[i];
        i += 1;
    }
    t
};

/// Phase 207: a strategic missile that vanishes after this fraction of its flight landed (the
/// renderer's rule in `render_prep`); earlier it was shot down.
pub const NUKE_REACHED_FRAC: f32 = 0.8;
/// Distance (map units) a land unit travels between two tread marks.
const TREAD_SPACING: f32 = 2.5;

/// Phase 94: live marks of `kind` allowed now ([`BUDGET`] × the low-end budget scale).
pub fn budget(kind: usize) -> usize {
    let s = crate::low_end::fx_scale();
    if s >= 1.0 { BUDGET[kind] } else { ((BUDGET[kind] as f32 * s) as usize).max(16) }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mark {
    pub x: f32,
    pub z: f32,
    pub radius: f32,
    pub yaw: f32,
    pub born: u64,
}

#[derive(Debug, Clone, Default)]
pub struct DecalTracker {
    pub marks: [VecDeque<Mark>; KINDS],
    last_tick: u64,
    wrecks_seen: BTreeSet<UnitId>,
    /// Phase 144: last seen commander position per army (for the death-nuke scorch).
    cmdr_last: BTreeMap<crate::skirmish::ArmyId, (f32, f32)>,
    /// Splash shells in flight: id → (target x, z, splash radius).
    shells: BTreeMap<u32, (f32, f32, f32)>,
    tread_last: BTreeMap<UnitId, (f32, f32)>,
    /// Phase 207: strategic missiles in flight: id → (target x, z, army, flight fraction).
    nukes: BTreeMap<u32, (f32, f32, crate::skirmish::ArmyId, f32)>,
    /// Phase 207: nuke marks waiting for their FA delay: (due tick, kind, mark).
    nuke_due: Vec<(u64, usize, Mark)>,
    /// Phase 219: FA's tarmac pads under structures (drawn by their own textures).
    pub pads: crate::tarmacs::PadTracker,
    /// Bumped whenever the visible decal set changes (adds / expiry / fade step).
    pub revision: u64,
}

impl DecalTracker {
    /// Phase 207: queues FA's permanent decals of `look`'s nuke at `(x, z)`, each after its
    /// delay (`size` is FA's full width).
    fn queue_nuke(&mut self, look: crate::nuke_fx::NukeLook, x: f32, z: f32, tick: u64, seed: u32) {
        for d in crate::nuke_fx::decals(look) {
            let Some(i) = NUKE_NAMES.iter().position(|n| n.eq_ignore_ascii_case(d.texture)) else {
                continue;
            };
            let due = tick + (d.at * 10.0).round() as u64;
            let yaw = (seed % 628) as f32 / 100.0;
            self.nuke_due.push((due, NUKE_BASE + i, Mark { x, z, radius: d.size * 0.5, yaw, born: due }));
        }
    }

    fn push(&mut self, kind: usize, m: Mark) {
        let cap = budget(kind);
        let q = &mut self.marks[kind];
        while q.len() >= cap {
            q.pop_front();
        }
        q.push_back(m);
    }

    /// Catches up with `w` (a no-op when the tick has not advanced; a backward jump — replay
    /// seek, quickload — clears everything).
    pub fn observe(&mut self, w: &Skirmish) {
        let tick = w.tick();
        if tick < self.last_tick {
            let mut pads = std::mem::take(&mut self.pads);
            pads.reset();
            *self = Self { revision: self.revision + 1, pads, ..Self::default() };
        }
        if tick == self.last_tick && tick != 0 {
            return;
        }
        let first = self.last_tick == 0 && self.revision == 0;
        self.last_tick = tick;
        let s = crate::sim::SCALE as f32;
        let mut changed = false;

        // Craters under new wrecks (not for the wrecks that already existed on first sight).
        let fa_deaths = crate::death_fx::enabled();
        let wrecks: Vec<(UnitId, f32, f32, f32)> = w
            .wrecks()
            .filter(|_| !fa_deaths)
            .map(|wr| {
                let r = w.catalog().get(&wr.type_id).map_or(1.0, |t| t.radius as f32 / s);
                (wr.id, wr.pos.x as f32 / s, wr.pos.y as f32 / s, (r * 3.5).clamp(2.5, 16.0))
            })
            .collect();
        if fa_deaths {
            // Phase 217: FA leaves no crater when a unit dies; its scalable explosion burns one
            // scorch on the `Land` layer, sized and timed by FA's rules.
            for wr in w.wrecks() {
                if !self.wrecks_seen.insert(wr.id) || first {
                    continue;
                }
                let Some(t) = w.catalog().get(&wr.type_id) else { continue };
                // FA's `Land` layer only: no scorch for ships, nor where land units cannot
                // stand (deep water: hover / seabed / sinking deaths). Shallow water is land.
                let (cx, cz) = w.grid().world_to_cell(wr.pos.x, wr.pos.y);
                if t.domain == crate::flowfield::NavDomain::Naval
                    || (w.is_water_at((wr.pos.x, wr.pos.y)) && w.grid().is_blocked(cx, cz))
                {
                    continue;
                }
                let size = crate::death_fx::size_or_radius(t.size.map(|v| v as f32 / s), t.radius as f32 / s);
                let m = crate::death_fx::scorch_mark(wr.id, size, t.role.is_structure());
                let due = tick + (m.delay * 10.0).round() as u64;
                let kind = DEATH_SCORCH_BASE + m.texture.min(DEATH_SCORCH_PATHS.len() - 1);
                let (x, z) = (wr.pos.x as f32 / s, wr.pos.y as f32 / s);
                self.nuke_due.push((due, kind, Mark { x, z, radius: m.width * 0.5, yaw: m.heading, born: due }));
            }
        }
        for &(id, x, z, r) in &wrecks {
            if self.wrecks_seen.insert(id) && !first {
                self.push(CRATER, Mark { x, z, radius: r, yaw: (id % 628) as f32 / 100.0, born: tick });
                // Phase 144: large wrecks (structures, experimentals) also burn a scorch
                // mark into the ground; small mobiles only crater.
                if r >= 6.0 {
                    self.push(
                        SCORCH,
                        Mark { x, z, radius: (r * 1.25).clamp(4.0, 34.0), yaw: (id % 628) as f32 / 100.0, born: tick },
                    );
                }
                changed = true;
            }
        }

        // Phase 219: FA's tarmac pads (build start, upgrades, death).
        self.pads.observe(w, tick);

        // Phase 144: a commander leaves no wreck in the sim, so without this its death
        // nuke left no ground mark at all. Track each army's ACU while it lives; when it
        // vanishes, stamp the large scorch + crater of the Death Nuke at its last spot.
        for a in w.armies() {
            if let Some(c) = w.commander_of(a.id) {
                self.cmdr_last.insert(a.id, (c.pos.x as f32 / s, c.pos.y as f32 / s));
            }
        }
        let gone_cmdrs: Vec<crate::skirmish::ArmyId> =
            self.cmdr_last.keys().filter(|a| w.commander_of(**a).is_none()).copied().collect();
        for a in gone_cmdrs {
            if let Some((x, z)) = self.cmdr_last.remove(&a)
                && !first
            {
                if crate::nuke_fx::enabled() {
                    // Phase 207: FA's ACU death weapons run the faction's nuke controller, so
                    // the commander leaves that controller's permanent decals.
                    self.queue_nuke(crate::nuke_fx::NukeLook::of_army(w, a), x, z, tick, u32::from(a) + 40);
                } else {
                    self.push(SCORCH, Mark { x, z, radius: 30.0, yaw: 0.4, born: tick });
                    self.push(CRATER, Mark { x, z, radius: 22.0, yaw: 0.4, born: tick });
                    changed = true;
                }
            }
        }
        if self.wrecks_seen.len() > 4 * BUDGET[CRATER] {
            let live: BTreeSet<UnitId> = wrecks.iter().map(|w| w.0).collect();
            self.wrecks_seen.retain(|id| live.contains(id));
        }

        // Phase 207: a strategic missile that landed leaves its controller's permanent decals;
        // one shot down mid-air (vanished before 80 % of its flight, the renderer's rule) none.
        let staged = crate::nuke_fx::enabled();
        if staged {
            let now: BTreeMap<u32, (f32, f32, crate::skirmish::ArmyId, f32)> = w
                .projectiles()
                .filter(|p| p.is_nuke)
                .map(|p| {
                    let frac = p.ticks_lived as f32 / p.total_ticks.max(1) as f32;
                    (p.id, (p.target.x as f32 / s, p.target.y as f32 / s, p.army, frac))
                })
                .collect();
            let landed: Vec<(u32, (f32, f32, crate::skirmish::ArmyId, f32))> =
                self.nukes.iter().filter(|(id, _)| !now.contains_key(id)).map(|(id, v)| (*id, *v)).collect();
            for (id, (x, z, army, frac)) in landed {
                if frac >= NUKE_REACHED_FRAC {
                    self.queue_nuke(crate::nuke_fx::NukeLook::of_army(w, army), x, z, tick, id);
                }
            }
            self.nukes = now;
        }
        // A finished game stops the sim tick (the deciding ACU death): stamp what is pending.
        let over = w.result().is_some();
        let due: Vec<(u64, usize, Mark)> = self
            .nuke_due
            .iter()
            .filter(|d| d.0 <= tick || over)
            .map(|&(t, k, m)| (t, k, Mark { born: t.min(tick), ..m }))
            .collect();
        if !due.is_empty() {
            self.nuke_due.retain(|d| d.0 > tick && !over);
            for (_, kind, m) in due {
                self.push(kind, m);
            }
            changed = true;
        }

        // Scorch where splash shells vanished. AA flak bursts detonate in the
        // air and never mark the ground (SEB-3).
        let now: BTreeMap<u32, (f32, f32, f32)> = w
            .projectiles()
            .filter(|p| p.splash_radius > 0 && !p.target_air && !(staged && p.is_nuke))
            .map(|p| (p.id, (p.target.x as f32 / s, p.target.y as f32 / s, p.splash_radius as f32 / s)))
            .collect();
        let landed: Vec<(u32, (f32, f32, f32))> =
            self.shells.iter().filter(|(id, _)| !now.contains_key(id)).map(|(id, v)| (*id, *v)).collect();
        for (id, (x, z, splash)) in landed {
            self.push(
                SCORCH,
                Mark { x, z, radius: (splash * 2.0).clamp(2.0, 30.0), yaw: (id % 628) as f32 / 100.0, born: tick },
            );
            changed = true;
        }
        self.shells = now;

        // Treads behind moving land units.
        for u in w.units().filter(|u| u.alive && u.moving && u.domain == NavDomain::Land && u.carried_by.is_none()) {
            let (x, z) = (u.pos.x as f32 / s, u.pos.y as f32 / s);
            match self.tread_last.get(&u.id).copied() {
                Some((px, pz)) if ((x - px).powi(2) + (z - pz).powi(2)).sqrt() >= TREAD_SPACING => {
                    let yaw = (x - px).atan2(z - pz);
                    self.push(
                        TREAD,
                        Mark { x, z, radius: (u.radius as f32 / s * 1.6).clamp(0.6, 4.0), yaw, born: tick },
                    );
                    self.tread_last.insert(u.id, (x, z));
                    changed = true;
                }
                Some(_) => {}
                None => {
                    self.tread_last.insert(u.id, (x, z));
                }
            }
        }
        // Keep the tread state of every live unit (`w.unit` only yields live units, and every
        // unit that moved above is one of them).
        self.tread_last.retain(|id, _| w.unit(*id).is_some());

        // Phase 159: no mark under live structures any more. The Phase 41 "footprint" drew FA's
        // `_global/scorch_mark.dds` (a burnt-earth star) at 55 % under every structure; FA's
        // own pad is the blueprint's `Display.Tarmacs` decal (Phase 219, `self.pads`). The
        // kind and its texture stay: the Phase 153 contact shadows use them.

        // Expiry.
        for (q, &life) in self.marks.iter_mut().zip(LIFE_TICKS.iter()) {
            if life == 0 {
                continue;
            }
            let before = q.len();
            q.retain(|m| tick.saturating_sub(m.born) < life);
            changed |= q.len() != before;
        }
        if changed || tick.is_multiple_of(5) {
            self.revision += 1;
        }
    }

    #[cfg(test)]
    pub fn total(&self) -> usize {
        self.marks.iter().map(VecDeque::len).sum()
    }

    /// Terrain-draped 3×3 quads for every mark of `kind`, alpha fading with age.
    pub fn geometry(&self, kind: usize, scmap: &ScMap) -> (Vec<GpuVertex>, Vec<u32>) {
        let marks = &self.marks[kind];
        let mut v = Vec::with_capacity(marks.len() * 9);
        let mut idx = Vec::with_capacity(marks.len() * 24);
        for m in marks {
            let alpha = match LIFE_TICKS[kind] {
                0 if kind >= NUKE_BASE => 0.95,
                0 => 0.55,
                life => {
                    let age = self.last_tick.saturating_sub(m.born) as f32 / life as f32;
                    (1.0 - age).clamp(0.0, 1.0).powf(0.7)
                }
            };
            let (sy, cy) = m.yaw.sin_cos();
            let (sx, sz) = if kind == TREAD { (m.radius, m.radius * 0.6) } else { (m.radius * 2.0, m.radius * 2.0) };
            let base = v.len() as u32;
            for iz in 0..3u32 {
                let vv = iz as f32 * 0.5;
                let lz = (vv - 0.5) * sz;
                for ix in 0..3u32 {
                    let u = ix as f32 * 0.5;
                    let lx = (u - 0.5) * sx;
                    let wx = m.x + lx * cy + lz * sy;
                    let wz = m.z - lx * sy + lz * cy;
                    v.push(GpuVertex {
                        position: [
                            wx,
                            crate::scene::sample_scmap_height(scmap, wx, wz) + 0.06 + kind as f32 * 0.01,
                            wz,
                        ],
                        normal: crate::scene::sample_scmap_normal(scmap, wx, wz),
                        uv: [u, vv],
                        color: [1.0, 1.0, 1.0, alpha],
                    });
                }
            }
            for iz in 0..2u32 {
                for ix in 0..2u32 {
                    let c00 = base + iz * 3 + ix;
                    idx.extend_from_slice(&[c00, c00 + 3, c00 + 1, c00 + 1, c00 + 3, c00 + 4]);
                }
            }
        }
        (v, idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_respect_budgets_and_marks_expire() {
        let mut t = DecalTracker::default();
        for i in 0..(BUDGET[SCORCH] + 50) {
            t.push(SCORCH, Mark { x: i as f32, z: 0.0, radius: 1.0, yaw: 0.0, born: 10 });
        }
        assert_eq!(t.marks[SCORCH].len(), BUDGET[SCORCH], "oldest marks are recycled");
        assert_eq!(t.marks[SCORCH][0].x, 50.0);
    }

    #[test]
    fn aa_flak_bursts_leave_no_ground_scorch() {
        // SEB-3: a flak burst detonates in the air and marks no ground; a ground
        // burst at the same spot still scorches (positive control).
        let mut w = crate::skirmish::tests::test_world(5);
        let mut t = DecalTracker::default();
        t.observe(&w);
        let at = (100 * crate::sim::SCALE, 50 * crate::sim::SCALE);
        w.test_spawn_shell(0, at, true);
        for _ in 0..14 {
            w.step();
            t.observe(&w);
        }
        assert!(w.projectiles().next().is_none(), "AA shell landed");
        assert!(t.marks[SCORCH].is_empty(), "airbursts scorch no ground");
        w.test_spawn_shell(0, at, false);
        for _ in 0..14 {
            w.step();
            t.observe(&w);
        }
        assert!(!t.marks[SCORCH].is_empty(), "ground bursts still scorch");
    }

    #[test]
    fn phase207_landed_nuke_leaves_fa_decals_and_intercepted_none() {
        let mut w = crate::skirmish::tests::test_world(5);
        let mut t = DecalTracker::default();
        t.observe(&w);
        w.step();
        t.observe(&w);
        let id = w.bench_spawn_nuke(0, (40_000, 60_000), (100_000, 60_000));
        // A second missile "vanishes" at 30 % of its flight: shot down, no mark.
        t.nukes.insert(id + 1_000, (10.0, 10.0, 0, 0.3));
        let mut landed_at = None;
        for _ in 0..600 {
            w.step();
            t.observe(&w);
            if landed_at.is_none() && !w.projectiles().any(|p| p.id == id) {
                landed_at = Some(w.tick());
            }
            if landed_at.is_some_and(|l| w.tick() >= l + 12) {
                break;
            }
        }
        assert!(landed_at.is_some(), "the missile lands");
        // Test armies have no FA faction key: the UEF look (crater01 50 m + nuke_scorch_003 60 m).
        let crater = &t.marks[NUKE_BASE];
        let scorch = &t.marks[NUKE_BASE + 1];
        assert_eq!((crater.len(), scorch.len()), (1, 1), "one crater and one scorch");
        assert_eq!((crater[0].radius, scorch[0].radius), (25.0, 30.0));
        assert!((crater[0].x - 100.0).abs() < 0.01 && (crater[0].z - 60.0).abs() < 0.01);
        assert_eq!(crater[0].born, landed_at.unwrap() + 8, "FA stamps them 0.8 s after impact");
        assert_eq!(LIFE_TICKS[NUKE_BASE], 0, "permanent");
        assert!(!t.marks[SCORCH].iter().any(|m| m.radius >= 30.0), "no old splash scorch for the nuke");
        assert!(t.marks[NUKE_BASE + 2].is_empty() && t.marks[NUKE_BASE + 3].is_empty());
        assert!(t.marks[NUKE_BASE..].iter().all(|q| q.iter().all(|m| m.x > 50.0)), "intercepted: no mark");
    }

    #[test]
    fn battle_leaves_craters_scorches_and_treads_within_budget() {
        let mut w = crate::skirmish::tests::test_world(5);
        let mut t = DecalTracker::default();
        let tanks: Vec<UnitId> = (0..6).map(|i| w.spawn_unit(0, "RA", (60_000 + i * 3_000, 60_000)).unwrap()).collect();
        let foes: Vec<UnitId> = (0..6).map(|i| w.spawn_unit(1, "BT", (60_000 + i * 3_000, 110_000)).unwrap()).collect();
        let _ = foes;
        w.spawn_unit(0, "RP", (40_000, 60_000)).unwrap();
        w.issue(0, crate::skirmish::Command::Move { units: tanks.clone(), x: 70_000, y: 85_000, queue: false });
        for _ in 0..600 {
            w.step();
            t.observe(&w);
        }
        // Phase 217: FA's death scorch (one of ten textures, after the death's own delay)
        // instead of the Phase 144 crater.
        let death_scorches: usize = (DEATH_SCORCH_BASE..KINDS).map(|k| t.marks[k].len()).sum();
        if crate::death_fx::enabled() {
            assert!(death_scorches > 0, "deaths leave FA scorches");
            assert!(t.marks[CRATER].is_empty(), "FA leaves no crater under a wreck");
        } else {
            assert!(!t.marks[CRATER].is_empty(), "wrecks leave craters");
        }
        assert!(!t.marks[SCORCH].is_empty(), "artillery shells leave scorch marks");
        assert!(t.total() <= BUDGET.iter().sum::<usize>());
        assert!(t.marks[FOOTPRINT].is_empty(), "Phase 159: no scorch-star pad under structures");
        let rev = t.revision;
        t.observe(&w);
        assert_eq!(t.revision, rev, "observing the same tick twice changes nothing");
    }
}
