//! Phase 159: FA's Aeon build "mercury pool" (render only, no sim state).
//!
//! FA (`lua/EffectUtilities.lua` in `lua.scd`) spawns one mesh under every Aeon build:
//! - `CreateAeonBuildBaseThread` — an Aeon structure being built (not an in-place upgrade,
//!   `defaultunits.lua` `StructureUnit.StartBeingBuiltEffects`): 0.1 s after the start a
//!   `/effects/entities/AeonBuildEffect/AeonBuildEffect01_proj.bp` at the unit's position,
//!   `SetScale(sx, sy * 1.5, sz)` with `sx`/`sz` = `Physics.MeshExtentsX/Z` (else
//!   `Footprint.SizeX/Z * 0.5`) and `sy` = `MeshExtentsY` (else `sx + sz`). It stays until the
//!   unit is complete, then `SetScaleVelocity(-0.6, -0.6, -0.6)` for 0.5 s and is destroyed.
//! - `CreateAeonFactoryBuildingEffects` — an Aeon land / air / naval factory (`aeonunits.lua`
//!   `A*FactoryUnit.StartBuildFx`; not the quantum gate): the same mesh 0.05 below the build
//!   bone, `SetScale(sx, 1, sz)` with the unit's extents (`mul` 1), shrinking the same way
//!   from 80 % complete.
//!
//! The mesh (`AeonBuildEffect01_lod0.scm`, 667 vertices): a 1.54 m wide liquid top 0.07 to
//! 0.22 m high over a bowl reaching 0.89 m down (below the ground). FA draws it opaque with
//! its `AeonBuildPuddle` shader (`effects/mesh.fx`): the grey albedo (mean 0.51) lit at 0.6 ×
//! the unit light, an environment reflection weighted by `SpecTeam.r` (0.13) and blobby sun
//! highlights weighted by `SpecTeam.g`; no team colour, no glow; `LODCutoff` 350.
//! Not drawn: the slow UV drift (`texcoord += time × (-0.002, 0.0042)`), the two
//! `aeon_being_built_ambient_0x` particle emitters on the pool, and FA's slider that sinks the
//! unit being built into the pool.

use std::collections::BTreeMap;

/// `effects.scd` paths of the pool mesh and its textures (lower case).
pub const MESH: &str = "effects/entities/aeonbuildeffect/aeonbuildeffect01_lod0.scm";
pub const ALBEDO: &str = "effects/entities/aeonbuildeffect/aeonbuildeffect01_albedo.dds";
pub const SPECTEAM: &str = "effects/entities/aeonbuildeffect/aeonbuildeffect01_specteam.dds";
/// Mesh template key of the pool.
pub const KEY: &str = "fx#aeon_build_pool";
/// `AeonBuildEffect01_proj.bp` `Display.Mesh.LODs[1].LODCutoff`.
pub const LOD_CUTOFF: f32 = 350.0;
/// `WaitSeconds(0.1)` before `CreateAeonBuildBaseThread` spawns the pool.
pub const START_DELAY: f32 = 0.1;
/// `SetScaleVelocity(-0.6, -0.6, -0.6)` for `WaitSeconds(0.5)`, then `Destroy()`.
pub const SHRINK_VELOCITY: f32 = 0.6;
pub const SHRINK_SECS: f32 = 0.5;
/// `CreateAeonFactoryBuildingEffects` starts the shrink at `GetFractionComplete() >= 0.8`.
pub const FACTORY_SHRINK_AT: f32 = 0.8;
/// FA's Aeon quantum gate (`AQuantumGateUnit`) builds without the factory pool.
const QUANTUM_GATE: &str = "UAB0304";
/// `AeonBuildPuddlePS`: `light = 0.6 * lightMultiplier * light + ...` (units: 1 ×).
pub const LIGHT_FACTOR: f32 = 0.6;
/// Procedural pool (no install mesh): FA's albedo mean (0.51 sRGB) × [`LIGHT_FACTOR`] in linear
/// light, a touch cooler like the sky it reflects; and the instance specular strength.
pub const FALLBACK_RGB: [f32; 3] = [0.075, 0.08, 0.09];
pub const SPECULAR: f32 = 0.9;

/// Which of FA's two pool threads a build runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolKind {
    /// `CreateAeonBuildBaseThread` (an Aeon structure going up).
    Structure,
    /// `CreateAeonFactoryBuildingEffects` (an Aeon factory producing).
    Factory,
}

/// The pool is drawn (`FARUST_AEON_POOL=0` turns it off, for before / after shots).
pub fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("FARUST_AEON_POOL").map_or(true, |v| v.trim() != "0"))
}

fn is_aeon(id: &str) -> bool {
    crate::effects::Faction::from_unit_id(id) == crate::effects::Faction::Aeon
}

/// The pool FA draws for a build job: `builder` builds `built`; `fixed_factory` = the builder
/// is a static factory; `upgrading` = an in-place upgrade. Content factions are not Aeon here
/// (their `Effects = 'aeon'` only picks the weapon-effect style), so they draw no pool.
pub fn pool_kind(
    builder: &str,
    fixed_factory: bool,
    upgrading: bool,
    built: &str,
    built_is_structure: bool,
) -> Option<PoolKind> {
    if upgrading {
        return None;
    }
    if fixed_factory {
        return (is_aeon(builder) && !builder.eq_ignore_ascii_case(QUANTUM_GATE)).then_some(PoolKind::Factory);
    }
    (built_is_structure && is_aeon(built)).then_some(PoolKind::Structure)
}

/// FA's `SetScale` of the pool for the unit being built: `mesh_extents` =
/// `Physics.MeshExtentsX/Y/Z`, `footprint` = `Footprint.SizeX/Z`.
pub fn pool_scale(kind: PoolKind, mesh_extents: [Option<f32>; 3], footprint: [f32; 2]) -> [f32; 3] {
    let mul = match kind {
        PoolKind::Structure => 0.5,
        PoolKind::Factory => 1.0,
    };
    let sx = mesh_extents[0].unwrap_or(footprint[0] * mul);
    let sz = mesh_extents[2].unwrap_or(footprint[1] * mul);
    let sy = mesh_extents[1].unwrap_or(sx + sz);
    match kind {
        PoolKind::Structure => [sx, sy * 1.5, sz],
        PoolKind::Factory => [sx, 1.0, sz],
    }
}

/// The pool `secs` after its shrink started (`None` once FA has destroyed it).
pub fn shrunk(scale: [f32; 3], secs: f32) -> Option<[f32; 3]> {
    if secs >= SHRINK_SECS {
        return None;
    }
    let d = SHRINK_VELOCITY * secs.max(0.0);
    let s = scale.map(|c| (c - d).max(0.0));
    (s[0] > 0.0 && s[2] > 0.0).then_some(s)
}

/// One pool this frame: world position (mesh origin) and per-axis scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PoolDraw {
    pub pos: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Debug, Clone)]
struct PoolState {
    pos: [f32; 3],
    scale: [f32; 3],
    born: f32,
    end: Option<f32>,
    seen: u64,
}

/// Per build site, the pool's life across frames (the shrink outlives the build job).
#[derive(Debug, Clone, Default)]
pub struct PoolTracker {
    sites: BTreeMap<(i64, i64, String), PoolState>,
}

impl PoolTracker {
    /// Records the build at `site` this frame (`frame` numbers frames, `now` in seconds).
    /// A build first seen part-way (a loaded game, a snapshot) has its pool already there.
    #[allow(clippy::too_many_arguments)]
    pub fn observe(
        &mut self,
        site: (i64, i64, &str),
        kind: PoolKind,
        pos: [f32; 3],
        scale: [f32; 3],
        progress: f32,
        now: f32,
        frame: u64,
    ) {
        let key = (site.0, site.1, site.2.to_string());
        let st = self.sites.entry(key).or_insert_with(|| {
            let born = if progress >= 0.05 { now - 2.0 * START_DELAY } else { now };
            // Joined after the factory shrink: that pool is long gone.
            let end = (kind == PoolKind::Factory && progress >= FACTORY_SHRINK_AT + 0.05).then_some(now - SHRINK_SECS);
            PoolState { pos, scale, born, end, seen: frame }
        });
        st.pos = pos;
        st.scale = scale;
        st.seen = frame;
        if st.end.is_none() && kind == PoolKind::Factory && progress >= FACTORY_SHRINK_AT {
            st.end = Some(now);
        }
    }

    /// The pools to draw this frame. A site not observed this frame has finished (or was
    /// cancelled): its pool shrinks for [`SHRINK_SECS`], then the site is forgotten.
    pub fn draws(&mut self, now: f32, frame: u64) -> Vec<PoolDraw> {
        let mut out = Vec::new();
        self.sites.retain(|_, st| {
            if st.seen != frame && st.end.is_none() {
                st.end = Some(now);
            }
            if now < st.born {
                // Time ran backwards (replay seek): start over.
                st.born = now;
            }
            if now - st.born < START_DELAY {
                return true;
            }
            let scale = match st.end {
                None => Some(st.scale),
                Some(e) => shrunk(st.scale, now - e),
            };
            if let Some(scale) = scale {
                out.push(PoolDraw { pos: st.pos, scale });
                true
            } else {
                st.seen == frame
            }
        });
        out
    }

    /// Sites tracked (drawn, waiting or shrinking).
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.sites.len()
    }
}

/// Procedural pool when the install's mesh is missing: FA's footprint (radius 0.77, a liquid
/// top 0.07 to 0.22 high with low ripples, sides down to 0.25 below the ground).
pub fn procedural_mesh() -> (Vec<crate::scene::GpuVertex>, Vec<u32>) {
    const RINGS: usize = 10;
    const SEGS: usize = 40;
    const R: f32 = 0.77;
    let height = |r: f32, a: f32| -> f32 {
        let t = (r / R).clamp(0.0, 1.0);
        let dome = 0.07 + 0.1 * (1.0 - t * t).max(0.0).sqrt();
        let ripple = 0.025 * ((a * 3.0).sin() * (r * 9.0).cos() + 0.6 * (a * 5.0 + 1.3).cos() * (r * 5.0).sin());
        dome + ripple * t.min(1.0 - t) * 2.0
    };
    let edge = |a: f32| R * (1.0 + 0.06 * (a * 3.0 + 0.4).sin() + 0.04 * (a * 7.0).cos());
    let mut pos: Vec<[f32; 3]> = vec![[0.0, height(0.0, 0.0), 0.0]];
    for ring in 1..=RINGS {
        for s in 0..SEGS {
            let a = s as f32 / SEGS as f32 * std::f32::consts::TAU;
            let r = edge(a) * ring as f32 / RINGS as f32;
            pos.push([r * a.cos(), height(r * R / edge(a), a), r * a.sin()]);
        }
    }
    // Skirt: the rim folds down below the ground.
    for s in 0..SEGS {
        let a = s as f32 / SEGS as f32 * std::f32::consts::TAU;
        let r = edge(a) * 1.02;
        pos.push([r * a.cos(), -0.25, r * a.sin()]);
    }
    let ring_start = |ring: usize| 1 + (ring - 1) * SEGS;
    let mut idx: Vec<u32> = Vec::new();
    for s in 0..SEGS {
        let n = (s + 1) % SEGS;
        idx.extend([0, (ring_start(1) + n) as u32, (ring_start(1) + s) as u32]);
    }
    for ring in 1..=RINGS {
        let (a0, a1) = (ring_start(ring), ring_start(ring + 1));
        for s in 0..SEGS {
            let n = (s + 1) % SEGS;
            let (p, q, r, t) = ((a0 + s) as u32, (a0 + n) as u32, (a1 + s) as u32, (a1 + n) as u32);
            idx.extend([p, q, t, p, t, r]);
        }
    }
    // Smooth normals from the faces.
    let mut nrm = vec![[0.0f32; 3]; pos.len()];
    for t in idx.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| pos[i as usize]);
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        for &i in t {
            for k in 0..3 {
                nrm[i as usize][k] += n[k];
            }
        }
    }
    let verts = pos
        .iter()
        .zip(&nrm)
        .map(|(&p, n)| {
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
            let n = [n[0] / l, n[1] / l, n[2] / l];
            // Winding faces up: flip normals that point down on the top.
            let n = if p[1] > 0.0 && n[1] < 0.0 { n.map(|c| -c) } else { n };
            crate::scene::GpuVertex {
                position: p,
                normal: n,
                uv: [p[0] / (2.0 * R) + 0.5, p[2] / (2.0 * R) + 0.5],
                color: [1.0, 1.0, 1.0, 0.0],
            }
        })
        .collect();
    (verts, idx)
}

// ---------------------------------------------------------------------------------------------
// `farust aeon-pool snapshot`: before / after evidence
// ---------------------------------------------------------------------------------------------

/// `farust aeon-pool snapshot [GAME_DIR] [--out DIR] [--map M] [--size WxH] [--distance M]
/// [--tag NAME]`: an Aeon T1 engineer building a T1 power generator and an Aeon land factory
/// building a T1 tank, each at about half done, written as `aeon_<scene>_<tag>.png`
/// (`FARUST_AEON_POOL=0` renders the same scenes without the pool).
pub fn cmd(args: &[String]) -> Result<(), String> {
    use crate::sim::{SCALE, TICK_HZ};
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if args.get(2).map(String::as_str) != Some("snapshot") {
        return Err(
            "usage: farust aeon-pool snapshot [GAME_DIR] [--out DIR] [--map M] [--size WxH] [--distance M] [--tag NAME]"
                .into(),
        );
    }
    let game_dir = (3..args.len())
        .find(|&i| !args[i].starts_with("--") && !args[i - 1].starts_with("--"))
        .map(|i| std::path::PathBuf::from(&args[i]))
        .unwrap_or_else(crate::scd::default_game_dir);
    let out = std::path::PathBuf::from(flag("--out").unwrap_or_else(|| "docs/phase159".into()));
    let map_id = flag("--map").unwrap_or_else(|| "SCMP_001".into());
    let size = flag("--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((960, 600));
    let distance = flag("--distance").and_then(|d| d.parse::<f32>().ok());
    let tag = flag("--tag").unwrap_or_else(|| if enabled() { "after".into() } else { "before".into() });
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let cat = crate::skirmish::Catalog::load(&game_dir)?;
    let map = crate::skirmish::MapContext::load(&game_dir, &map_id)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), &cat);
    let fi = cat.faction_index("aeon").ok_or("no aeon faction")?;
    for scene in ["engineer_t1pgen", "landfactory_t1tank"] {
        let mut w = crate::skirmish::Skirmish::on_map(cat.clone(), &map, &[(0, fi), (1, fi)], 7)?;
        let f = w.faction(0).cloned().ok_or("faction")?;
        let ap = w.commander_of(0).ok_or("ACU")?.pos;
        let (focus, selected, target_ratio) = if scene == "engineer_t1pgen" {
            let site = w.snap_build_pos(&f.generator, ap.x + 14 * SCALE, ap.y + 6 * SCALE);
            let eng = w
                .spawn_unit(0, &f.engineer, (site.0 - 3 * SCALE, site.1 + 3 * SCALE))
                .ok_or("cannot spawn engineer")?;
            w.issue(
                0,
                crate::skirmish::Command::Build {
                    builder: eng,
                    unit_type: f.generator.clone(),
                    x: site.0,
                    y: site.1,
                    queue: false,
                },
            );
            (site, eng, 0.5)
        } else {
            let fpos = w.snap_build_pos(&f.factory, ap.x + 20 * SCALE, ap.y + 4 * SCALE);
            let fac = w.spawn_unit(0, &f.factory, fpos).ok_or("cannot spawn factory")?;
            // The T1 tank (Aurora), else the first land unit of the roster.
            let tank = f
                .land_units
                .iter()
                .find(|u| u.eq_ignore_ascii_case("UAL0201"))
                .or(f.land_units.first())
                .cloned()
                .ok_or("no land unit")?;
            w.issue(0, crate::skirmish::Command::Produce { factory: fac, unit_type: tank, count: 1 });
            // Below FA's 80 % factory shrink.
            (fpos, fac, 0.45)
        };
        // Run until the job is about `target_ratio` done (resources topped up).
        for _ in 0..120 * TICK_HZ {
            let (m, e) = w.army(0).map_or((0, 0), |a| (a.mass_cap, a.energy_cap));
            w.bench_set_resources(0, m, e);
            w.step();
            let done = w
                .units()
                .filter(|u| u.alive && u.army == 0)
                .filter_map(|u| u.build.as_ref())
                .map(|j| j.progress_permille() as f32 / 1000.0)
                .fold(0.0f32, f32::max);
            if done >= target_ratio {
                break;
            }
        }
        let mut s = crate::play::PlaySession::new(w, 0, false, 1);
        s.ais.clear();
        s.selected = vec![selected];
        let aspect = size.0 as f32 / size.1 as f32;
        let mut cam = crate::play::initial_army_camera(&s.world, &map.scmap, 0, aspect);
        let (cx, cz) = (focus.0 as f32 / SCALE as f32, focus.1 as f32 / SCALE as f32);
        cam.target = [cx, crate::play::sample_terrain_y(&map.scmap, cx, cz), cz];
        cam.distance = distance.unwrap_or(if scene == "engineer_t1pgen" { 18.0 } else { 26.0 });
        cam.min_distance = cam.min_distance.min(8.0).min(cam.distance);
        cam.max_distance = cam.max_distance.max(cam.distance);
        let path = out.join(format!("aeon_{scene}_{tag}.png"));
        crate::play::render_skirmish_snapshot(Some(&game_dir), &s, &map, &meshes, size.0, size.1, &path, Some(cam))?;
        println!("{}", path.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_kind_follows_fa_classes() {
        // Aeon engineer / ACU building an Aeon structure: `CreateAeonBuildBaseThread`.
        assert_eq!(pool_kind("UAL0105", false, false, "UAB1101", true), Some(PoolKind::Structure));
        assert_eq!(pool_kind("UAL0001", false, false, "UAB0101", true), Some(PoolKind::Structure));
        // Aeon factory producing: `CreateAeonFactoryBuildingEffects`.
        assert_eq!(pool_kind("UAB0101", true, false, "UAL0201", false), Some(PoolKind::Factory));
        // Upgrades, other factions, the quantum gate and content factions: none.
        assert_eq!(pool_kind("UAB1101", false, true, "UAB1201", true), None);
        assert_eq!(pool_kind("UEL0105", false, false, "UEB1101", true), None);
        assert_eq!(pool_kind("UEB0101", true, false, "UEL0201", false), None);
        assert_eq!(pool_kind("UAB0304", true, false, "UAL0301", false), None);
        assert_eq!(pool_kind("bloom_arborist", false, false, "bloom_sun_spire", true), None);
    }

    #[test]
    fn pool_scale_is_fa_set_scale() {
        // UAB1101: MeshExtents 1 / 0.75 / 1 → SetScale(1, 1.125, 1).
        assert_eq!(pool_scale(PoolKind::Structure, [Some(1.0), Some(0.75), Some(1.0)], [2.0, 2.0]), [1.0, 1.125, 1.0]);
        // UAL0201 in a factory: MeshExtents 0.75 / 0.5 / 0.8 → SetScale(0.75, 1, 0.8).
        assert_eq!(pool_scale(PoolKind::Factory, [Some(0.75), Some(0.5), Some(0.8)], [1.0, 1.0]), [0.75, 1.0, 0.8]);
        // No extents: footprint × mul, sy = sx + sz.
        assert_eq!(pool_scale(PoolKind::Structure, [None; 3], [2.0, 4.0]), [1.0, 4.5, 2.0]);
        assert_eq!(pool_scale(PoolKind::Factory, [None; 3], [1.0, 1.0]), [1.0, 1.0, 1.0]);
    }

    #[test]
    fn pool_shrinks_by_fa_scale_velocity_then_goes() {
        let s = [2.0, 1.5, 2.0];
        assert_eq!(shrunk(s, 0.0), Some(s));
        let half = shrunk(s, 0.25).unwrap();
        assert!((half[0] - 1.85).abs() < 1e-5 && (half[1] - 1.35).abs() < 1e-5);
        assert_eq!(shrunk(s, SHRINK_SECS), None);
        // A pool smaller than the shrink vanishes early.
        assert_eq!(shrunk([0.2, 1.0, 0.2], 0.4), None);
    }

    #[test]
    fn tracker_lifecycle() {
        let mut t = PoolTracker::default();
        let site = (10, 20, "UAB1101");
        let (pos, scale) = ([1.0, 2.0, 3.0], [1.0, 1.125, 1.0]);
        // A fresh build waits FA's 0.1 s.
        t.observe(site, PoolKind::Structure, pos, scale, 0.0, 0.0, 1);
        assert!(t.draws(0.0, 1).is_empty());
        t.observe(site, PoolKind::Structure, pos, scale, 0.01, 0.15, 2);
        assert_eq!(t.draws(0.15, 2), vec![PoolDraw { pos, scale }]);
        // Complete (the job is gone): shrinks for 0.5 s, then the site is forgotten.
        let d = t.draws(1.0, 3);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].scale, scale);
        assert!(t.draws(1.25, 4)[0].scale[0] < 1.0);
        assert!(t.draws(1.6, 5).is_empty());
        assert_eq!(t.len(), 0);

        // A factory pool shrinks from 80 % while the job still runs, then stays gone.
        let fsite = (0, 0, "UAL0201");
        t.observe(fsite, PoolKind::Factory, pos, [0.75, 1.0, 0.8], 0.3, 5.3, 10);
        assert_eq!(t.draws(5.3, 10).len(), 1, "joined part-way: already there");
        t.observe(fsite, PoolKind::Factory, pos, [0.75, 1.0, 0.8], 0.81, 6.0, 11);
        assert_eq!(t.draws(6.0, 11).len(), 1);
        t.observe(fsite, PoolKind::Factory, pos, [0.75, 1.0, 0.8], 0.9, 6.6, 12);
        assert!(t.draws(6.6, 12).is_empty());
        assert_eq!(t.len(), 1, "kept while the job runs so it is not re-created");
        assert!(t.draws(7.0, 13).is_empty());
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn procedural_pool_matches_fa_mesh_bounds() {
        let (v, i) = procedural_mesh();
        assert!(!v.is_empty() && i.len() % 3 == 0);
        assert!(i.iter().all(|&k| (k as usize) < v.len()));
        let max_r = v.iter().map(|v| v.position[0].hypot(v.position[2])).fold(0.0f32, f32::max);
        let max_y = v.iter().map(|v| v.position[1]).fold(f32::MIN, f32::max);
        assert!((0.7..0.9).contains(&max_r), "{max_r}");
        assert!((0.15..0.25).contains(&max_y), "{max_y}");
        // The top faces up.
        assert!(v[0].normal[1] > 0.9);
    }
}
