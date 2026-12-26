//! Phase 220: evidence frames (`farust shield-fx snapshot`) and the frame-time bench
//! (`farust shield-fx bench`) for FA shields. Both use the real renderer and FA's data; the
//! frames contain FA art and stay outside the repository. `FARUST_SHIELD_FX=0` gives "before".

use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::sim::SCALE;
use crate::skirmish::{Command, MapContext, Skirmish, UnitId};

/// T2 and T3 shield generators per FA faction (Cybran T3 = the end of the ED1–ED5 chain).
pub const SHIELDS: [(&str, &str, &str); 4] = [
    ("uef", "UEB4202", "UEB4301"),
    ("aeon", "UAB4202", "UAB4301"),
    ("cybran", "URB4202", "URB4207"),
    ("seraphim", "XSB4202", "XSB4301"),
];

fn at(c: (i64, i64), dx: f32, dz: f32) -> (i64, i64) {
    (c.0 + (dx * SCALE as f32) as i64, c.1 + (dz * SCALE as f32) as i64)
}

/// Keeps both armies' stores full (shields stay powered; the bench is about the look).
fn top_up(w: &mut Skirmish) {
    for a in 0..2 {
        w.bench_set_resources(a, 50_000 * SCALE, 90_000 * SCALE);
    }
}

/// A world on `map_id` with army 0 = `faction`, army 1 = UEF, no commanders.
fn base_world(game_dir: &Path, map_id: &str, faction: &str) -> Result<(Skirmish, MapContext, (i64, i64)), String> {
    let cat = crate::skirmish::Catalog::load(game_dir)?;
    let map = MapContext::load(game_dir, map_id)?;
    let fi = cat.faction_index(faction).ok_or_else(|| format!("faction {faction} not loaded"))?;
    let fe = cat.faction_index("uef").unwrap_or(0);
    let mut w = Skirmish::on_map(cat, &map, &[(0, fi), (1, fe)], 7)?;
    w.remove_initial_commander(0);
    w.remove_initial_commander(1);
    let centre = (map.size.0 / 2, map.size.1 / 2);
    // Power out of view: stores are capped by storage, so the shields need real income.
    for k in 0..4 {
        let _ = w.spawn_unit(0, "UEB1301", at(centre, -30.0 + k as f32 * 20.0, -95.0));
    }
    let _ = w.spawn_unit(0, "UEB1106", at(centre, 50.0, -95.0));
    let _ = w.spawn_unit(0, "UEB1105", at(centre, 58.0, -95.0));
    let _ = w.spawn_unit(0, "UEB1105", at(centre, 66.0, -95.0));
    Ok((w, map, centre))
}

/// `n` attackers of army 1 on a ring of radius `r` around `c`, each ordered onto `targets`.
fn ring_attackers(w: &mut Skirmish, c: (i64, i64), r: f32, n: usize, kind: &str, targets: &[UnitId]) -> Vec<UnitId> {
    let mut out = Vec::new();
    for k in 0..n {
        let a = k as f32 / n as f32 * std::f32::consts::TAU + 0.3;
        if let Some(id) = w.spawn_unit(1, kind, at(c, r * a.cos(), r * a.sin())) {
            out.push(id);
            if let Some(&t) = targets.get(k % targets.len().max(1)) {
                w.issue(1, Command::Attack { units: vec![id], target: t, queue: false });
            }
        }
    }
    out
}

struct Shooter<'a> {
    game_dir: &'a Path,
    map: &'a MapContext,
    meshes: &'a crate::play::UnitMeshCache,
    size: (u32, u32),
    out: PathBuf,
    tag: String,
}

impl Shooter<'_> {
    fn tick(&self, w: &Skirmish) {
        let interp = crate::interp::RenderInterp::default();
        let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
        self.meshes.living.begin_frame(w, &alive, &interp, &self.map.scmap, None, 1.0);
    }

    fn snap(&self, w: &Skirmish, focus: (i64, i64), dist: f32, name: &str) -> Result<PathBuf, String> {
        let mut s = crate::play::PlaySession::new(w.clone(), 0, false, 1);
        s.ais.clear();
        s.selected.clear();
        s.fog_of_war = false;
        let aspect = self.size.0 as f32 / self.size.1 as f32;
        let scmap = &self.map.scmap;
        let mut cam = crate::play::initial_army_camera(&s.world, scmap, 0, aspect);
        let (cx, cz) = (focus.0 as f32 / SCALE as f32, focus.1 as f32 / SCALE as f32);
        cam.target = [cx, crate::play::sample_terrain_y(scmap, cx, cz), cz];
        cam.distance = dist;
        cam.pitch = 0.85;
        cam.yaw = 0.35;
        cam.min_distance = cam.min_distance.min(dist);
        cam.max_distance = cam.max_distance.max(dist);
        let path = self.out.join(format!("{name}_{}.png", self.tag));
        crate::play::render_skirmish_snapshot_fixed(
            Some(self.game_dir),
            &s,
            self.map,
            self.meshes,
            self.size.0,
            self.size.1,
            &path,
            Some(cam),
            Some(w.tick() as f32 / 10.0),
        )?;
        Ok(path)
    }
}

/// `farust shield-fx snapshot [GAME_DIR] [--out DIR] [--size WxH] [--map ID] [--only NAME]`.
pub fn snapshot_cmd(game_dir: &Path, flag: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
    // SAFETY: set before any thread of this command starts.
    unsafe {
        std::env::set_var("FARUST_PARTICLES", "cpu");
    }
    let size = flag("--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((800, 500));
    let out = PathBuf::from(flag("--out").unwrap_or_else(|| "shield-fx".into()));
    let tag =
        flag("--tag").unwrap_or_else(|| if crate::shield_fx::enabled() { "after".into() } else { "before".into() });
    let map_id = flag("--map").unwrap_or_else(|| "SCMP_001".into());
    let only = flag("--only");
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let want = |n: &str| only.as_deref().is_none_or(|o| n.contains(o));

    for (faction, t2, t3) in SHIELDS {
        if !want(faction) {
            continue;
        }
        let (mut w, map, c) = base_world(game_dir, &map_id, faction)?;
        let meshes = crate::play::UnitMeshCache::load(Some(game_dir), w.catalog());
        let sh = Shooter { game_dir, map: &map, meshes: &meshes, size, out: out.clone(), tag: tag.clone() };
        let g2 = w.spawn_unit(0, t2, at(c, -22.0, 0.0)).ok_or(t2.to_string())?;
        let g3 = w.spawn_unit(0, t3, at(c, 24.0, 0.0)).ok_or(t3.to_string())?;
        let _ = w.spawn_unit(0, "UEB1101", at(c, -22.0, 6.0));
        w.rebuild_spatial();
        ring_attackers(&mut w, at(c, -22.0, 0.0), 30.0, 5, "UEL0202", &[g2]);
        ring_attackers(&mut w, at(c, 24.0, 0.0), 38.0, 6, "UEL0202", &[g3]);
        let mut frames = Vec::new();
        let mut downed = false;
        let mut down_at = None;
        for k in 0..900u32 {
            top_up(&mut w);
            w.step();
            sh.tick(&w);
            let hit = w.unit(g2).is_some_and(|u| u.shield_hp < u.shield_max_hp);
            let first = k == 40 || (hit && frames.is_empty());
            let next = !frames.is_empty() && frames.len() < 4 && k % 2 == 0;
            if first || next {
                frames.push(sh.snap(&w, c, 105.0, &format!("{faction}_t2t3_fire_{:03}", frames.len()))?);
            }
            // Down and back: knock the T2 shield to 1 hp once it is under fire.
            if frames.len() >= 4 && !downed {
                if let Some(u) = w.bench_unit_mut(g2) {
                    u.shield_hp = 1;
                }
                downed = true;
            }
            if downed && down_at.is_none() && w.unit(g2).is_some_and(|u| u.shield_recharge_cd > 0) {
                down_at = Some(k);
                frames.push(sh.snap(&w, at(c, -22.0, 0.0), 70.0, &format!("{faction}_t2_down"))?);
                // Shorten the charge-up so the strip shows the return (bench only).
                if let Some(u) = w.bench_unit_mut(g2) {
                    u.shield_recharge_cd = 4;
                }
            }
            if let Some(d) = down_at {
                if k == d + 3 {
                    frames.push(sh.snap(&w, at(c, -22.0, 0.0), 70.0, &format!("{faction}_t2_down_b"))?);
                }
                if k == d + 6 {
                    frames.push(sh.snap(&w, at(c, -22.0, 0.0), 70.0, &format!("{faction}_t2_back"))?);
                    break;
                }
            }
        }
        let strip = out.join(format!("{faction}_shields_{tag}.png"));
        crate::weapon_fire::compose(&frames, &strip)?;
        for f in &frames {
            let _ = std::fs::remove_file(f);
        }
        println!("{} ({} frames, down at {:?})", strip.display(), frames.len(), down_at);
    }

    // Personal shields (UEF Titan, Aeon Obsidian) under fire, and a half-built T2 shield.
    if want("personal") {
        let (mut w, map, c) = base_world(game_dir, &map_id, "uef")?;
        let meshes = crate::play::UnitMeshCache::load(Some(game_dir), w.catalog());
        let sh = Shooter { game_dir, map: &map, meshes: &meshes, size, out: out.clone(), tag: tag.clone() };
        let titan = w.spawn_unit(0, "UEL0303", at(c, -4.0, 0.0)).ok_or("UEL0303")?;
        let obsidian = w.spawn_unit(0, "UAL0202", at(c, 4.0, 0.0)).ok_or("UAL0202")?;
        for id in [titan, obsidian] {
            w.bench_hold(id, w.unit(id).map(|u| (u.pos.x, u.pos.y)).unwrap_or(c), None, false);
        }
        w.rebuild_spatial();
        ring_attackers(&mut w, c, 24.0, 4, "UEL0201", &[titan, obsidian]);
        let mut frames = Vec::new();
        for k in 0..400u32 {
            top_up(&mut w);
            w.step();
            sh.tick(&w);
            let hit = [titan, obsidian].iter().any(|&id| w.unit(id).is_some_and(|u| u.shield_hp < u.shield_max_hp));
            if k == 5 || (hit && frames.len() < 3 && k % 3 == 0) {
                frames.push(sh.snap(&w, c, 28.0, &format!("personal_{:03}", frames.len()))?);
            }
            if frames.len() >= 3 {
                break;
            }
        }
        let strip = out.join(format!("personal_shields_{tag}.png"));
        crate::weapon_fire::compose(&frames, &strip)?;
        for f in &frames {
            let _ = std::fs::remove_file(f);
        }
        println!("{}", strip.display());
    }
    if want("halfbuilt") {
        let (mut w, map, c) = base_world(game_dir, &map_id, "uef")?;
        let meshes = crate::play::UnitMeshCache::load(Some(game_dir), w.catalog());
        let sh = Shooter { game_dir, map: &map, meshes: &meshes, size, out: out.clone(), tag: tag.clone() };
        let eng = w.spawn_unit(0, "UEL0208", at(c, -6.0, 0.0)).ok_or("UEL0208")?;
        // A finished neighbour on one side, the half-built one on the other.
        let _ = w.spawn_unit(0, "UEB4202", at(c, -30.0, 0.0));
        w.rebuild_spatial();
        let site = at(c, 4.0, 0.0);
        w.issue(0, Command::Build { builder: eng, unit_type: "UEB4202".into(), x: site.0, y: site.1, queue: false });
        let mut shot = None;
        for _ in 0..3000u32 {
            top_up(&mut w);
            w.step();
            sh.tick(&w);
            let p = w.unit(eng).and_then(|u| u.build.as_ref()).map_or(0, |j| j.progress_permille());
            if p >= 500 {
                shot = Some(sh.snap(&w, at(c, -8.0, 0.0), 80.0, "halfbuilt_t2")?);
                let bubbles = meshes.living.debug_shield_centers().len() + meshes.living.debug_fa_shield_count();
                println!("half-built UEB4202 at {p}‰: {bubbles} bubble(s) drawn (the finished neighbour's)");
                break;
            }
        }
        if let Some(p) = shot {
            println!("{}", p.display());
        } else {
            println!("half-built: the engineer never reached 50 %");
        }
    }
    Ok(())
}

/// One timed frame loop: `(cpu prep ms, whole frame ms)` per frame.
fn time_frames(
    game_dir: &Path,
    map: &MapContext,
    world: Skirmish,
    focus: (i64, i64),
    frames: usize,
    size: (u32, u32),
) -> Result<(Vec<f64>, Vec<f64>, usize, usize), String> {
    use crate::play::{self, PlaySession, UnitMeshCache};
    use crate::viewer::{self, GpuSceneResources};
    let meshes = UnitMeshCache::load(Some(game_dir), world.catalog());
    let mut session = PlaySession::new(world, 0, true, 1);
    session.ais.clear();
    session.selected.clear();
    session.fog_of_war = false;
    let (width, height) = size;
    let aspect = width as f32 / height as f32;
    let mut camera = play::initial_army_camera(&session.world, &map.scmap, 0, aspect);
    let (cx, cz) = (focus.0 as f32 / SCALE as f32, focus.1 as f32 / SCALE as f32);
    camera.target = [cx, play::sample_terrain_y(&map.scmap, cx, cz), cz];
    camera.distance = 150.0;
    camera.pitch = 0.9;
    camera.set_aspect(width, height);
    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no GPU adapter".to_string())?;
    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor { label: Some("shield_fx_bench"), ..wgpu::DeviceDescriptor::default() },
        None,
    ))
    .map_err(|e| format!("cannot create a GPU device: {e}"))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let msaa4_ok = viewer::hdr_msaa4_supported(&adapter);
    let (_t, resolve_view) = viewer::create_attachment(
        &device,
        width,
        height,
        format,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
        "shield_fx_bench_resolve",
    );
    let (scene, _minimap) = play::build_terrain_loaded_scene(Some(game_dir), map, camera.clone());
    let s = crate::settings::active().unwrap_or_default();
    let mut resources = GpuSceneResources::new_with_shadows(
        &device,
        &queue,
        &scene,
        format,
        width,
        height,
        msaa4_ok,
        &camera,
        s.shadow_quality,
    );
    resources.set_water_quality(&device, s.water_quality);
    let templates = play::upload_unit_templates(&device, &queue, &resources, &meshes);
    let (mut cpu, mut all) = (Vec::new(), Vec::new());
    let (mut peak_bubbles, mut peak_impacts) = (0, 0);
    const WARMUP: usize = 20;
    for f in 0..frames + WARMUP {
        if f % 6 == 0 {
            top_up(&mut session.world);
            session.interp.borrow_mut().capture_before_step(&session.world);
            session.world.step();
        }
        session.interp.borrow_mut().set_alpha((f % 6) as f32 / 6.0);
        let t0 = Instant::now();
        play::upload_frame_resources(
            &device,
            &mut resources,
            &templates,
            &session,
            map,
            &meshes,
            &camera,
            width,
            height,
        );
        let t1 = Instant::now();
        resources.update_camera(&queue, &camera);
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("shield_fx_bench") });
        resources.encode_draw(&mut encoder, &resolve_view, scene.clear_color);
        queue.submit(Some(encoder.finish()));
        device.poll(wgpu::Maintain::Wait);
        if f >= WARMUP {
            cpu.push((t1 - t0).as_secs_f64() * 1000.0);
            all.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        peak_bubbles =
            peak_bubbles.max(meshes.living.debug_fa_shield_count() + meshes.living.debug_shield_centers().len());
        peak_impacts = peak_impacts.max(meshes.living.debug_shield_impacts());
    }
    Ok((cpu, all, peak_bubbles, peak_impacts))
}

/// The 20-bubble base: five T2 / T3 generators per FA faction in a tight 4 × 5 grid (every
/// bubble overlaps its neighbours), 40 UEF tanks around it; `shields = false` puts power
/// generators on the same spots (the "no shields" scene).
pub fn bench_world(game_dir: &Path, shields: bool) -> Result<(Skirmish, MapContext, (i64, i64)), String> {
    let (mut w, map, c) = base_world(game_dir, "SCMP_001", "uef")?;
    let mut targets = Vec::new();
    for (row, (_, t2, t3)) in SHIELDS.iter().enumerate() {
        for col in 0..5 {
            let kind = if !shields {
                "UEB1101"
            } else if col % 2 == 0 {
                t2
            } else {
                t3
            };
            let p = at(c, (col as f32 - 2.0) * 14.0, (row as f32 - 1.5) * 14.0);
            if let Some(id) = w.spawn_unit(0, kind, p) {
                targets.push(id);
            }
        }
    }
    w.rebuild_spatial();
    ring_attackers(&mut w, c, 62.0, 40, "UEL0202", &targets);
    Ok((w, map, c))
}

/// `farust shield-fx bench [GAME_DIR] [--frames N] [--size WxH]`.
pub fn bench_cmd(game_dir: &Path, flag: &dyn Fn(&str) -> Option<String>, quick: bool) -> Result<(), String> {
    let frames = flag("--frames").and_then(|f| f.parse().ok()).unwrap_or(if quick { 60 } else { 240 });
    let size = flag("--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?))))
        .unwrap_or((1280, 720));
    let mode = if crate::shield_fx::enabled() { "after (FA shields)" } else { "before (FARUST_SHIELD_FX=0)" };
    println!("shield-fx bench, {mode}, {frames} frames at {}x{}", size.0, size.1);
    println!("scene | cpu prep mean / p90 ms | frame mean / p90 ms | gpu+submit mean ms | bubbles | impacts peak");
    for shields in [true, false] {
        let (mut w, map, c) = bench_world(game_dir, shields)?;
        // Let the tanks close in and open fire before timing.
        for _ in 0..60 {
            top_up(&mut w);
            w.step();
        }
        let (cpu, all, bubbles, impacts) = time_frames(game_dir, &map, w, c, frames, size)?;
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        let p90 = |v: &[f64]| crate::profiler::percentile(v, 90.0);
        println!(
            "{} | {:.2} / {:.2} | {:.2} / {:.2} | {:.2} | {bubbles} | {impacts}",
            if shields { "20 bubbles under fire" } else { "no shields (same fight)" },
            mean(&cpu),
            p90(&cpu),
            mean(&all),
            p90(&all),
            mean(&all) - mean(&cpu),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On FA data, through the real frame builder: a half-built T2 shield draws no bubble (its
    /// finished neighbour does); a collapsed shield draws none until its charge-up ends, then
    /// pops back with impact sections on the next hits; a personal shield is a phase shell,
    /// never a bubble.
    #[test]
    fn phase220_half_built_down_and_personal_shields_on_fa_data() {
        let game_dir = crate::scd::default_game_dir();
        if !crate::shield_fx::enabled() || !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
            return crate::test_support::skip::skip_no_fa();
        }
        let Ok((mut w, map, c)) = base_world(&game_dir, "SCMP_001", "uef") else {
            return crate::test_support::skip::skip_no_fa();
        };
        let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), w.catalog());
        let living = &meshes.living;
        let frame = |w: &Skirmish| {
            let interp = crate::interp::RenderInterp::default();
            let alive: Vec<&crate::skirmish::Unit> = w.units().collect();
            living.begin_frame(w, &alive, &interp, &map.scmap, None, 1.0);
        };
        let eng = w.spawn_unit(0, "UEL0208", at(c, -6.0, 0.0)).unwrap();
        let done = w.spawn_unit(0, "UEB4202", at(c, -40.0, 0.0)).unwrap();
        let titan = w.spawn_unit(0, "UEL0303", at(c, -40.0, 30.0)).unwrap();
        w.rebuild_spatial();
        let site = at(c, 6.0, 0.0);
        w.issue(0, Command::Build { builder: eng, unit_type: "UEB4202".into(), x: site.0, y: site.1, queue: false });
        let mut half = false;
        for _ in 0..3000 {
            top_up(&mut w);
            w.step();
            frame(&w);
            let p = w.unit(eng).and_then(|u| u.build.as_ref()).map_or(0, |j| j.progress_permille());
            if (400..900).contains(&p) {
                half = true;
                // Only the finished generator's bubble and the Titan's shell.
                assert_eq!(w.units().filter(|u| u.type_id == "UEB4202").count(), 1, "the site is no unit yet");
                assert_eq!(living.debug_fa_shield_count(), 2);
                assert!(living.debug_shield_centers().is_empty(), "no procedural dome for FA shields");
                break;
            }
        }
        assert!(half, "the engineer reached half way");
        // Down: no bubble while recharging; back once the charge-up ends.
        if let Some(u) = w.bench_unit_mut(done) {
            u.shield_hp = 0;
            u.shield_recharge_cd = 3;
            u.shield_refill = true;
        }
        frame(&w);
        assert_eq!(living.debug_fa_shield_count(), 1, "collapsed: only the Titan's shell");
        for _ in 0..6 {
            top_up(&mut w);
            w.step();
        }
        frame(&w);
        assert!(w.unit(done).is_some_and(|u| u.shield_recharge_cd == 0 && u.shield_hp > 0));
        assert_eq!(living.debug_fa_shield_count(), 2, "back up");
        let _ = titan;
    }
}
