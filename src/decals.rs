//! Phase 41: dynamic terrain marks — craters under fresh wrecks, scorch marks where splash
//! shells land and tank treads behind moving land units. (Phase 159 dropped the scorch-star
//! "footprint" under structures: not FA's pad; its texture still serves the contact shadows.)
//!
//! Render-only: the tracker *observes* the world frame by frame (new wrecks, vanished
//! projectiles, unit movement) and never feeds anything back into the sim. Each kind lives
//! in a fixed-size ring ([`BUDGET`]), so long battles stay within a bounded decal count;
//! timed marks fade out over [`LIFE_TICKS`].

use std::collections::{BTreeMap, VecDeque};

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

/// The 3×3 terrain-draped corners (position, normal) of one mark, row by row.
type Drape = [([f32; 3], [f32; 3]); 9];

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
    /// The wreck ids of the last observed tick, ascending (the sim keeps wrecks in a
    /// BTreeMap): a wreck missing here is new.
    wrecks_seen: Vec<UnitId>,
    scratch_wrecks: Vec<UnitId>,
    /// Phase 144: last seen commander position per army (for the death-nuke scorch).
    cmdr_last: BTreeMap<crate::skirmish::ArmyId, (f32, f32)>,
    /// Splash shells in flight: (id, (target x, z, splash radius)), ascending id.
    shells: Vec<(u32, (f32, f32, f32))>,
    /// Last tread spot per live land unit: (id, (x, z)), ascending id.
    tread_last: Vec<(UnitId, (f32, f32))>,
    /// Phase 207: strategic missiles in flight: (id, (target x, z, army, flight fraction)),
    /// ascending id.
    nukes: Vec<(u32, (f32, f32, crate::skirmish::ArmyId, f32))>,
    /// Scratch buffers reused every tick (no per-tick allocation).
    scratch_shells: Vec<(u32, (f32, f32, f32))>,
    scratch_treads: Vec<(UnitId, (f32, f32))>,
    /// Phase 207: nuke marks waiting for their FA delay: (due tick, kind, mark).
    nuke_due: Vec<(u64, usize, Mark)>,
    /// Phase 219: FA's tarmac pads under structures (drawn by their own textures).
    pub pads: crate::tarmacs::PadTracker,
    /// Bumped whenever the visible decal set changes (adds / expiry / fade step).
    pub revision: u64,
    /// The [`Self::revision`] at which each kind last changed, so the renderer rebuilds only
    /// the kinds that did.
    pub kind_rev: [u64; KINDS],
    /// Kinds changed during the current [`Self::observe`] (bit per kind).
    dirty: u32,
    /// Per kind: the terrain-draped corners of the marks drawn last time (in mark order), so
    /// a rebuild samples the height map only for new marks.
    geo_cache: [Vec<(Mark, Drape)>; KINDS],
}

/// Calls `f` for every entry of `old` whose id is missing from `now` (both ascending by id).
fn vanished<T>(old: &[(u32, T)], now: &[(u32, T)], mut f: impl FnMut(&(u32, T))) {
    let mut j = 0usize;
    for e in old {
        while j < now.len() && now[j].0 < e.0 {
            j += 1;
        }
        if now.get(j).is_none_or(|n| n.0 != e.0) {
            f(e);
        }
    }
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
        self.dirty |= 1 << kind;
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
            let revision = self.revision + 1;
            *self = Self { revision, kind_rev: [revision; KINDS], pads, ..Self::default() };
        }
        if tick == self.last_tick && tick != 0 {
            return;
        }
        let first = self.last_tick == 0 && self.revision == 0;
        self.last_tick = tick;
        self.dirty = 0;
        let s = crate::sim::SCALE as f32;
        let mut changed = false;

        // Craters under new wrecks (not for the wrecks that already existed on first sight).
        let fa_deaths = crate::death_fx::enabled();
        // One merge walk of this tick's wrecks against the last tick's finds the new ones; the
        // seen list then becomes this tick's (so gone wrecks drop out).
        let mut seen_now = std::mem::take(&mut self.scratch_wrecks);
        seen_now.clear();
        let mut new_wrecks = Vec::new();
        {
            let mut si = 0usize;
            for wr in w.wrecks() {
                while si < self.wrecks_seen.len() && self.wrecks_seen[si] < wr.id {
                    si += 1;
                }
                if self.wrecks_seen.get(si) != Some(&wr.id) && !first {
                    new_wrecks.push(wr);
                }
                seen_now.push(wr.id);
            }
        }
        self.scratch_wrecks = std::mem::replace(&mut self.wrecks_seen, seen_now);
        if fa_deaths {
            // Phase 217: FA leaves no crater when a unit dies; its scalable explosion burns one
            // scorch on the `Land` layer, sized and timed by FA's rules.
            for &wr in &new_wrecks {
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
        for &wr in new_wrecks.iter().filter(|_| !fa_deaths) {
            let id = wr.id;
            let r = w.catalog().get(&wr.type_id).map_or(1.0, |t| t.radius as f32 / s);
            let (x, z, r) = (wr.pos.x as f32 / s, wr.pos.y as f32 / s, (r * 3.5).clamp(2.5, 16.0));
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

        // Phase 207: a strategic missile that landed leaves its controller's permanent decals;
        // one shot down mid-air (vanished before 80 % of its flight, the renderer's rule) none.
        let staged = crate::nuke_fx::enabled();
        if staged {
            let now: Vec<(u32, (f32, f32, crate::skirmish::ArmyId, f32))> = w
                .projectiles()
                .filter(|p| p.is_nuke())
                .map(|p| {
                    let frac = p.ticks_lived as f32 / p.total_ticks.max(1) as f32;
                    (p.id, (p.target.x as f32 / s, p.target.y as f32 / s, p.army, frac))
                })
                .collect();
            let mut landed = Vec::new();
            vanished(&self.nukes, &now, |e| landed.push(*e));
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
        // Both lists ascend by id (the sim keeps projectiles in a BTreeMap), so the shells that
        // vanished fall out of one merge walk.
        let mut now = std::mem::take(&mut self.scratch_shells);
        now.clear();
        now.extend(
            w.projectiles()
                .filter(|p| p.splash_radius > 0 && !p.target_air && !(staged && p.is_nuke()))
                .map(|p| (p.id, (p.target.x as f32 / s, p.target.y as f32 / s, p.splash_radius as f32 / s))),
        );
        let old = std::mem::replace(&mut self.shells, now);
        let mut scorches = Vec::new();
        vanished(&old, &self.shells, |&(id, (x, z, splash))| {
            scorches.push(Mark {
                x,
                z,
                radius: (splash * 2.0).clamp(2.0, 30.0),
                yaw: (id % 628) as f32 / 100.0,
                born: tick,
            });
        });
        self.scratch_shells = old;
        changed |= !scorches.is_empty();
        for m in scorches {
            self.push(SCORCH, m);
        }

        // Treads behind moving land units. One merge walk over the live units (ascending id)
        // and the last tread spots (ascending id) keeps the spot of every live unit, so the
        // spots of dead units drop out.
        let old = std::mem::take(&mut self.tread_last);
        let mut next = std::mem::take(&mut self.scratch_treads);
        next.clear();
        let mut treads = Vec::new();
        let mut oi = 0usize;
        for u in w.units().filter(|u| u.alive) {
            while oi < old.len() && old[oi].0 < u.id {
                oi += 1;
            }
            let prev = old.get(oi).filter(|e| e.0 == u.id).map(|e| e.1);
            let walks = u.moving && u.domain == NavDomain::Land && u.carried_by.is_none();
            let (x, z) = (u.pos.x as f32 / s, u.pos.y as f32 / s);
            match prev {
                Some((px, pz)) if walks && ((x - px).powi(2) + (z - pz).powi(2)).sqrt() >= TREAD_SPACING => {
                    let yaw = (x - px).atan2(z - pz);
                    treads.push(Mark { x, z, radius: (u.radius as f32 / s * 1.6).clamp(0.6, 4.0), yaw, born: tick });
                    next.push((u.id, (x, z)));
                }
                Some(p) => next.push((u.id, p)),
                None if walks => next.push((u.id, (x, z))),
                None => {}
            }
        }
        self.tread_last = next;
        self.scratch_treads = old;
        changed |= !treads.is_empty();
        for m in treads {
            self.push(TREAD, m);
        }

        // Phase 159: no mark under live structures any more. The Phase 41 "footprint" drew FA's
        // `_global/scorch_mark.dds` (a burnt-earth star) at 55 % under every structure; FA's
        // own pad is the blueprint's `Display.Tarmacs` decal (Phase 219, `self.pads`). The
        // kind and its texture stay: the Phase 153 contact shadows use them.

        // Expiry.
        let fade_step = tick.is_multiple_of(5);
        for (k, (q, &life)) in self.marks.iter_mut().zip(LIFE_TICKS.iter()).enumerate() {
            if life == 0 {
                continue;
            }
            let before = q.len();
            q.retain(|m| tick.saturating_sub(m.born) < life);
            // Aging marks fade: their alpha steps every fifth tick.
            if q.len() != before || (fade_step && !q.is_empty()) {
                self.dirty |= 1 << k;
            }
        }
        if changed || self.dirty != 0 || fade_step {
            self.revision += 1;
            for k in 0..KINDS {
                if self.dirty & (1 << k) != 0 {
                    self.kind_rev[k] = self.revision;
                }
            }
        }
    }

    #[cfg(test)]
    pub fn total(&self) -> usize {
        self.marks.iter().map(VecDeque::len).sum()
    }

    /// Terrain-draped 3×3 quads for every mark of `kind`, alpha fading with age.
    pub fn geometry(&mut self, kind: usize, scmap: &ScMap) -> (Vec<GpuVertex>, Vec<u32>) {
        let marks = &self.marks[kind];
        let mut v = Vec::with_capacity(marks.len() * 9);
        let mut idx = Vec::with_capacity(marks.len() * 24);
        // Marks keep their order (pushed at the back, dropped from the front or by age), so
        // the cache of the last build is walked once alongside them.
        let old = std::mem::take(&mut self.geo_cache[kind]);
        let mut cache = Vec::with_capacity(marks.len());
        let mut oi = 0usize;
        for m in marks {
            let alpha = match LIFE_TICKS[kind] {
                0 if kind >= NUKE_BASE => 0.95,
                0 => 0.55,
                life => {
                    let age = self.last_tick.saturating_sub(m.born) as f32 / life as f32;
                    (1.0 - age).clamp(0.0, 1.0).powf(0.7)
                }
            };
            // A miss (a new mark) leaves the walk where it was; new marks come last, so the
            // scan on a miss covers only what is left of the cache.
            let hit = old[oi..].iter().position(|(c, _)| c == m).map(|j| {
                oi += j + 1;
                old[oi - 1].1
            });
            let corners = hit.unwrap_or_else(|| Self::drape(kind, m, scmap));
            cache.push((*m, corners));
            let base = v.len() as u32;
            for (c, &(position, normal)) in corners.iter().enumerate() {
                v.push(GpuVertex {
                    position,
                    normal,
                    uv: [(c % 3) as f32 * 0.5, (c / 3) as f32 * 0.5],
                    color: [1.0, 1.0, 1.0, alpha],
                });
            }
            for iz in 0..2u32 {
                for ix in 0..2u32 {
                    let c00 = base + iz * 3 + ix;
                    idx.extend_from_slice(&[c00, c00 + 3, c00 + 1, c00 + 1, c00 + 3, c00 + 4]);
                }
            }
        }
        self.geo_cache[kind] = cache;
        (v, idx)
    }

    /// The 3×3 terrain-draped corners (position, normal) of mark `m` of `kind`, row by row.
    fn drape(kind: usize, m: &Mark, scmap: &ScMap) -> Drape {
        let (sy, cy) = m.yaw.sin_cos();
        let (sx, sz) = if kind == TREAD { (m.radius, m.radius * 0.6) } else { (m.radius * 2.0, m.radius * 2.0) };
        let mut out = [([0.0; 3], [0.0; 3]); 9];
        for iz in 0..3usize {
            let lz = (iz as f32 * 0.5 - 0.5) * sz;
            for ix in 0..3usize {
                let lx = (ix as f32 * 0.5 - 0.5) * sx;
                let wx = m.x + lx * cy + lz * sy;
                let wz = m.z - lx * sy + lz * cy;
                out[iz * 3 + ix] = (
                    [wx, crate::scene::sample_scmap_height(scmap, wx, wz) + 0.06 + kind as f32 * 0.01, wz],
                    crate::scene::sample_scmap_normal(scmap, wx, wz),
                );
            }
        }
        out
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
        t.nukes.push((id + 1_000, (10.0, 10.0, 0, 0.3)));
        t.nukes.sort_by_key(|e| e.0);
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

    #[test]
    fn cached_geometry_matches_a_fresh_build_and_only_changed_kinds_move() {
        let scmap = crate::ground_audit::synthetic_scmap(8.0);
        let mut w = crate::skirmish::tests::test_world(5);
        let mut t = DecalTracker::default();
        let tanks: Vec<UnitId> = (0..6).map(|i| w.spawn_unit(0, "RA", (60_000 + i * 3_000, 60_000)).unwrap()).collect();
        for i in 0..6 {
            w.spawn_unit(1, "BT", (60_000 + i * 3_000, 110_000)).unwrap();
        }
        w.spawn_unit(0, "RP", (40_000, 60_000)).unwrap();
        w.issue(0, crate::skirmish::Command::Move { units: tanks, x: 70_000, y: 85_000, queue: false });
        let mut uploaded = [u64::MAX; KINDS];
        for _ in 0..120 {
            w.step();
            t.observe(&w);
            // As the renderer does: rebuild (through the cache) only the kinds that moved.
            for k in 0..KINDS {
                if uploaded[k] != t.kind_rev[k] {
                    let _ = t.geometry(k, &scmap);
                    uploaded[k] = t.kind_rev[k];
                }
            }
        }
        assert!(!t.marks[TREAD].is_empty(), "the tanks left treads");
        let mut fresh = t.clone();
        fresh.geo_cache = Default::default();
        for k in 0..KINDS {
            let (a, b) = (t.geometry(k, &scmap), fresh.geometry(k, &scmap));
            assert_eq!(format!("{a:?}"), format!("{b:?}"), "kind {k}");
        }
        // A tick that changes nothing of a permanent kind leaves its revision alone.
        let nuke_rev = t.kind_rev[NUKE_BASE];
        w.step();
        t.observe(&w);
        assert_eq!(t.kind_rev[NUKE_BASE], nuke_rev);
    }

    #[test]
    fn many_wrecks_are_not_scorched_again() {
        let mut w = crate::skirmish::tests::test_world(5);
        let mut t = DecalTracker::default();
        for i in 0..6 {
            w.spawn_unit(0, "RA", (60_000 + i * 3_000, 60_000)).unwrap();
            w.spawn_unit(1, "BT", (60_000 + i * 3_000, 70_000)).unwrap();
        }
        let mut wrecks = 0;
        for _ in 0..600 {
            w.step();
            t.observe(&w);
            wrecks = w.wrecks().count();
            if wrecks > 0 {
                break;
            }
        }
        assert!(wrecks > 0, "the fight left a wreck");
        // Gone wrecks are forgotten and the live ones stay known (before, past 512 remembered
        // wrecks under FA deaths, the whole set was wiped and every wreck burned its scorch
        // again on the next tick).
        t.wrecks_seen.extend((0..4 * BUDGET[CRATER] as u32 + 8).map(|k| u32::MAX - k));
        t.wrecks_seen.sort_unstable();
        let due = t.nuke_due.len();
        w.step();
        t.observe(&w);
        assert_eq!(t.wrecks_seen, w.wrecks().map(|wr| wr.id).collect::<Vec<_>>());
        w.step();
        t.observe(&w);
        assert!(t.nuke_due.len() <= due, "no second scorch for the known wrecks");
    }
}
