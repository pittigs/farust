//! Phase 123: headless view of an imported content unit through the game's unit path —
//! `farust asset view PKG UNIT --snapshot OUT.png`.
//!
//! The unit is drawn exactly like a skirmish unit: one mesh template per LOD
//! ([`GpuSceneResources::create_mesh_template`] with the packed albedo + team mask and the
//! spec/glow map), GPU skinning from the rig's bone palette ([`crate::sca::UnitRig`] sampled from
//! the imported clips), one [`UnitDrawList`] record per army with the Phase 77 LOD chain and the
//! mesh → strategic-icon fade, and the strategic icon drawn by the HUD icon pass from the
//! package's `:rest` icon, tinted with the army colour. LOD choice is reported through the
//! culler's own predicate ([`CullView::emit`]).

use std::path::PathBuf;

use crate::asset_import::ContentUnit;
use crate::camera::OrbitCamera;
use crate::dds_decode::RgbaImage;
use crate::gpu_cull::{CullView, LodChain, NEVER, UnitDrawList};
use crate::scene::{GpuVertex, LoadedScene, PropMeshBatch};
use crate::viewer::{GpuMeshTemplate, GpuSceneResources, GpuUnitInstance};

/// Ground colour of the view (a neutral temperate tone).
pub const GROUND_RGB: [f32; 3] = [0.22, 0.25, 0.19];

/// What to render.
#[derive(Debug, Clone)]
pub struct ViewConfig {
    pub width: u32,
    pub height: u32,
    /// Camera distance to the target (also the LOD / icon-fade distance).
    pub distance: f32,
    pub pitch: f32,
    pub yaw: f32,
    /// Narrow the field of view so the unit fills the frame at any distance (LOD inspection);
    /// LOD selection still follows the real eye distance.
    pub telephoto: bool,
    /// One unit per army colour, side by side along X (empty = ground only, a reference image).
    pub armies: Vec<[f32; 3]>,
    pub spacing: f32,
    /// `idle`, `move`, `fire`, … (`None` = bind pose) and the clip time in seconds.
    pub clip: Option<String>,
    pub anim_time: f32,
    /// Phase 184: turret aim (yaw, pitch in radians) and recoil kick `0..=1` applied through
    /// the rig's weapon bones, as in play.
    pub aim: crate::sca::AimPose,
    /// Phase 184: ground colour (default [`GROUND_RGB`]; review sheets also use a light and a
    /// dark ground to check value contrast).
    pub ground: [f32; 3],
    /// Phase 188: content rim light on (the game's look) or off (the Phase 184 look).
    pub rim: bool,
    /// Phase 188: track travel in metres (tread bones scroll their UVs by it).
    pub tread_travel: f32,
}

impl Default for ViewConfig {
    fn default() -> Self {
        Self {
            width: 640,
            height: 400,
            distance: 3.0,
            pitch: 0.5,
            yaw: 0.6,
            telephoto: false,
            armies: vec![[0.478, 0.722, 0.180]],
            spacing: 1.2,
            clip: Some("idle".into()),
            anim_time: 0.0,
            aim: crate::sca::AimPose::default(),
            ground: GROUND_RGB,
            rim: true,
            tread_travel: 0.0,
        }
    }
}

/// A rendered view.
#[derive(Debug, Clone)]
pub struct ViewResult {
    pub image: RgbaImage,
    /// Per army: the LOD level drawn with the largest share of the dither range (`None` = no mesh).
    pub lod_levels: Vec<Option<usize>>,
    /// Mesh keep fraction and icon alpha of the camera distance.
    pub mesh_fade: f32,
    pub icon_alpha: f32,
    /// Screen position (pixels) of each unit.
    #[cfg_attr(not(test), allow(dead_code))]
    pub screen: Vec<[f32; 2]>,
    pub adapter: String,
}

fn ground_scene(camera: &OrbitCamera, ground_rgb: [f32; 3]) -> LoadedScene {
    let v = |p: [f32; 3]| GpuVertex { position: p, normal: [0.0, 1.0, 0.0], uv: [0.5, 0.5], color: [1.0; 4] };
    let s = 4000.0;
    let ground = vec![v([-s, 0.0, -s]), v([s, 0.0, -s]), v([s, 0.0, s]), v([-s, 0.0, s])];
    let inst = GpuUnitInstance::from_pos_yaw_scale(
        [0.0; 3],
        0.0,
        0.0,
        1.0,
        [ground_rgb[0], ground_rgb[1], ground_rgb[2], 0.0],
        [0.0; 4],
    );
    LoadedScene {
        title: "asset view".into(),
        vertices: vec![v([0.0, -5.0, 0.0]), v([1.0, -5.0, 0.0]), v([0.0, -5.0, 1.0])],
        indices: vec![0, 1, 2],
        overlay_vertices: Vec::new(),
        overlay_indices: Vec::new(),
        albedo: RgbaImage { width: 1, height: 1, pixels: vec![255; 4] },
        spec_glow: None,
        initial_camera: camera.clone(),
        clear_color: [0.42, 0.50, 0.58, 1.0],
        terrain_splat: None,
        water: None,
        sky_cube: None,
        sky_dome: None,
        prop_batches: vec![PropMeshBatch {
            label: "ground".into(),
            vertices: ground,
            indices: vec![0, 2, 1, 0, 3, 2],
            albedo: None,
            alpha_cutout: false,
            instances: vec![inst],
            bounds_min: [-s, 0.0, -s],
            bounds_max: [s, 0.0, s],
            ..Default::default()
        }],
        decal_batches: Vec::new(),
    }
}

/// The camera of a view config (target at the middle of the armies, at half the unit height).
pub fn view_camera(unit: &ContentUnit, cfg: &ViewConfig) -> OrbitCamera {
    let b = &unit.lods[0].0.bounds;
    let h = b.map_or(0.5, |b| b.max[1] - b.min[1]);
    let span = b.map_or(1.0, |b| (b.max[0] - b.min[0]).max(b.max[2] - b.min[2]).max(h));
    let mut c = OrbitCamera::for_map(100.0, 100.0, 0.0, cfg.width as f32 / cfg.height.max(1) as f32);
    c.target = [0.0, h * 0.5, 0.0];
    c.min_distance = 0.1;
    c.max_distance = 1.0e5;
    c.distance = cfg.distance;
    c.pitch = cfg.pitch;
    c.yaw = cfg.yaw;
    if cfg.telephoto {
        let frame = span * 1.6 + cfg.spacing * cfg.armies.len().saturating_sub(1) as f32;
        c.fov_y_radians = (2.0 * (frame * 0.5 / cfg.distance).atan()).clamp(0.002, 1.2);
    }
    c.z_near = (cfg.distance * 0.2).clamp(0.02, 50.0);
    c.z_far = cfg.distance * 4.0 + 2000.0;
    c
}

fn unit_positions(cfg: &ViewConfig) -> Vec<[f32; 3]> {
    let n = cfg.armies.len();
    (0..n).map(|i| [(i as f32 - (n - 1) as f32 * 0.5) * cfg.spacing, 0.0, 0.0]).collect()
}

/// Renders `unit` headlessly (GPU via [`crate::gpu_ctx`]).
pub fn render_view(unit: &ContentUnit, cfg: &ViewConfig) -> Result<ViewResult, String> {
    let (w, h) = (cfg.width.max(16), cfg.height.max(16));
    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no compatible GPU adapter found".to_string())?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .map_err(|e| format!("failed to create GPU device: {e}"))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let camera = view_camera(unit, cfg);
    let scene = ground_scene(&camera, cfg.ground);
    let mut res = GpuSceneResources::new_with_shadows(
        &device,
        &queue,
        &scene,
        format,
        w,
        h,
        crate::viewer::hdr_msaa4_supported(&adapter),
        &camera,
        crate::settings::ShadowQuality::High,
    );
    res.set_fixed_time(Some(1.0));

    // One template per LOD level (bind-pose vertices, bone index in color.w).
    let mut templates: std::collections::BTreeMap<String, GpuMeshTemplate> = Default::default();
    let mut list = UnitDrawList::default();
    let mut levels = Vec::new();
    for (k, (mesh, cutoff)) in unit.lods.iter().enumerate() {
        let key = format!("{}#lod{k}", unit.id);
        let verts: Vec<GpuVertex> = mesh
            .vertices
            .iter()
            .map(|v| GpuVertex {
                position: v.position,
                normal: v.normal,
                uv: v.uv0,
                color: [1.0, 1.0, 1.0, f32::from(v.bone_indices[0])],
            })
            .collect();
        let idx: Vec<u32> = mesh.indices.iter().map(|&i| u32::from(i)).collect();
        let t = res.create_mesh_template(
            &device,
            &queue,
            &verts,
            &idx,
            Some(&unit.albedo_team),
            Some(&unit.spec_glow),
            &key,
        );
        templates.insert(key.clone(), t);
        levels.push((list.batch(&key), if *cutoff > 0.0 { *cutoff } else { NEVER }));
    }
    let chain = LodChain::new(&levels);

    // Bone palettes: one block per army, posed from the requested clip.
    let rig = unit.rig();
    let bone_names: Vec<&str> = unit.bones.iter().map(|b| b.name.as_str()).collect();
    let extra_clip;
    let mut looping = !matches!(cfg.clip.as_deref(), Some("fire") | Some("death"));
    let clip = match cfg.clip.as_deref() {
        Some("idle") => rig.idle.as_ref(),
        Some("move") | Some("walk") => rig.walk.as_ref(),
        Some("build") => rig.work.as_ref().map(|(c, _)| c),
        Some("fire") => rig.fire.as_ref().map(|c| &c.clip),
        Some("death") => rig.death.first().map(|c| &c.clip),
        Some(other) => {
            if let Some((_, anim, lp)) = unit.clips.iter().find(|(n, _, _)| n == other) {
                extra_clip = crate::sca::AnimClip::new(anim.clone(), &bone_names);
                looping = *lp;
                extra_clip.as_ref()
            } else {
                return Err(format!("{} has no '{}' clip", unit.id, other));
            }
        }
        None => None,
    };
    if cfg.clip.is_some() && clip.is_none() {
        return Err(format!("{} has no '{}' clip", unit.id, cfg.clip.as_deref().unwrap_or("")));
    }
    let pose = rig.sample_pose(clip, cfg.anim_time, looping);
    let mut tread_phase = [0.0f32; 2];
    for t in &rig.controls.tread_bones {
        tread_phase[usize::from(t.side.min(1))] =
            (cfg.tread_travel * t.uv_per_unit / crate::content_look::TREAD_PERIOD_UV).rem_euclid(1.0);
    }
    let palette =
        rig.palette_from_pose_ex(&pose, crate::sca::ProceduralPose { aim: cfg.aim, tread_phase, ..Default::default() });
    let rim = if cfg.rim {
        crate::content_look::rim_weight(crate::content_look::flat_ground_darkness(cfg.ground))
    } else {
        0.0
    };
    let nb = palette.len();
    let b = unit.lods[0].0.bounds;
    let (center_y, radius, height) = b.map_or((0.5, 1.0, 1.0), |b| {
        let e = [b.max[0] - b.min[0], b.max[1] - b.min[1], b.max[2] - b.min[2]];
        ((b.min[1] + b.max[1]) * 0.5, 0.5 * (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt() + 0.05, e[1])
    });
    let mut all = Vec::with_capacity(nb * cfg.armies.len());
    let positions = unit_positions(cfg);
    for (i, (pos, rgb)) in positions.iter().zip(&cfg.armies).enumerate() {
        all.extend_from_slice(&palette);
        let mut inst = GpuUnitInstance::from_pos_yaw_scale(
            *pos,
            0.0,
            0.0,
            1.0,
            [rgb[0], rgb[1], rgb[2], 0.45],
            [1.0, 0.0, 0.0, 0.85],
        )
        .with_extra([(i * nb) as f32 + 1.0, height, 0.0, 0.0])
        .icon_faded();
        inst.fade[3] = rim;
        list.push(inst, [pos[0], pos[1] + center_y, pos[2]], radius, chain);
    }
    if !all.is_empty() {
        res.set_bone_palette(&device, &queue, &all);
    }

    // Phase 77 policy of the play path: one mesh → icon fade for every view.
    res.update_camera(&queue, &camera);
    let (mesh_fade, icon_alpha) = crate::mesh_lod::icon_fade(camera.distance);
    res.set_unit_mesh_fade(mesh_fade);
    let shadow: Vec<CullView> =
        res.shadow_cull_views(&camera).into_iter().map(|v| v.with_mesh_fade(mesh_fade)).collect();
    let vp = camera.view_proj_matrix();
    let view = CullView::new(&vp, camera.eye_position()).with_mesh_fade(mesh_fade);
    res.set_unit_draw_list(&device, &list, &templates, &view, &shadow, None, None);
    let lod_levels: Vec<Option<usize>> = list
        .records
        .iter()
        .map(|r| {
            let (e, n) = view.emit(r);
            e[..n]
                .iter()
                .max_by(|a, b| (a.2 - a.1).total_cmp(&(b.2 - b.1)))
                .and_then(|(batch, _, _)| levels.iter().position(|(lb, _)| lb == batch))
        })
        .collect();

    // Strategic icons (HUD pass), tinted with the army colour, over the unit's centre.
    let project = |p: [f32; 3]| -> Option<[f32; 2]> {
        let cx = vp[0][0] * p[0] + vp[1][0] * p[1] + vp[2][0] * p[2] + vp[3][0];
        let cy = vp[0][1] * p[0] + vp[1][1] * p[1] + vp[2][1] * p[2] + vp[3][1];
        let cw = vp[0][3] * p[0] + vp[1][3] * p[1] + vp[2][3] * p[2] + vp[3][3];
        (cw > 1e-4).then_some([cx / cw, cy / cw])
    };
    let ndc: Vec<Option<[f32; 2]>> = positions.iter().map(|p| project([p[0], p[1] + center_y, p[2]])).collect();
    if icon_alpha > 0.0 {
        // `:rest` and `:sel` cells 48 px apart: the transparent gutter keeps bilinear filtering
        // at the quad edge from picking up the neighbouring cell.
        const ATLAS_W: usize = 96;
        let mut atlas = RgbaImage { width: ATLAS_W as u32, height: 32, pixels: vec![0; ATLAS_W * 32 * 4] };
        for (k, icon) in [&unit.icon_rest, &unit.icon_sel].into_iter().enumerate() {
            for y in 0..32usize {
                for x in 0..32usize {
                    let s = (y * icon.width as usize + x) * 4;
                    let d = (y * ATLAS_W + k * 48 + x) * 4;
                    if x < icon.width as usize && y < icon.height as usize {
                        atlas.pixels[d..d + 4].copy_from_slice(&icon.pixels[s..s + 4]);
                        // Phase 141: the icon pass tints with FA's overlay blend (mid-grey =
                        // army colour); authored icons use a light fill (#E8EEF5), so map
                        // their light levels onto mid-grey (black ink stays black).
                        for c in &mut atlas.pixels[d..d + 3] {
                            *c = (u16::from(*c) * 141 / 255) as u8;
                        }
                    }
                }
            }
        }
        res.set_strategic_icons_texture(&device, &queue, &atlas);
        let icons: Vec<crate::mesh_lod::ScreenIcon> = ndc
            .iter()
            .zip(&cfg.armies)
            .filter_map(|(n, rgb)| {
                n.map(|ndc| crate::mesh_lod::ScreenIcon {
                    ndc,
                    uv: [0.0, 0.0, 32.0 / ATLAS_W as f32, 1.0],
                    color: [rgb[0], rgb[1], rgb[2], icon_alpha],
                    size: [32.0, 32.0],
                    count: 1,
                })
            })
            .collect();
        let stacked = crate::mesh_lod::declutter_icons(
            &icons,
            w as f32,
            h as f32,
            crate::mesh_lod::declutter_radius(camera.distance),
        );
        let (iv, ii) = crate::mesh_lod::icon_quads(&stacked, w as f32, h as f32, None);
        res.set_hud_strategic_icons(&device, &iv, &ii);
    }

    // Draw and read back.
    let (tex, tex_view) = crate::viewer::create_attachment(
        &device,
        w,
        h,
        format,
        1,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        "asset_view",
    );
    let padded = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("asset_view_readback"),
        size: u64::from(padded * h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("asset_view") });
    res.encode_draw(&mut enc, &tex_view, scene.clear_color);
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit(Some(enc.finish()));
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv().map_err(|e| format!("readback: {e}"))?.map_err(|e| format!("readback map: {e}"))?;
    let data = slice.get_mapped_range();
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for row in 0..h as usize {
        pixels.extend_from_slice(&data[row * padded as usize..row * padded as usize + (w * 4) as usize]);
    }
    drop(data);
    buf.unmap();
    let screen = ndc
        .iter()
        .map(|n| n.map_or([-1.0, -1.0], |n| [(n[0] * 0.5 + 0.5) * w as f32, (0.5 - n[1] * 0.5) * h as f32]))
        .collect();
    Ok(ViewResult {
        image: RgbaImage { width: w, height: h, pixels },
        lod_levels,
        mesh_fade,
        icon_alpha,
        screen,
        adapter: format!("{} ({:?})", info.name, info.backend),
    })
}

fn parse_rgb(s: &str) -> Result<[f32; 3], String> {
    let h = s.trim_start_matches('#');
    if h.len() != 6 {
        return Err(format!("colour '{s}' must be #RRGGBB"));
    }
    let v = u32::from_str_radix(h, 16).map_err(|_| format!("colour '{s}' must be #RRGGBB"))?;
    Ok([((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0])
}

/// `farust asset view PKG UNIT_ID [--distance D] [--pitch R] [--yaw R] [--anim CLIP] [--anim-time T]
/// [--armies '#RRGGBB,#RRGGBB'] [--telephoto] [--size WxH] --snapshot OUT.png`.
pub fn cmd_view(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust asset view PKG_DIR UNIT_ID [--distance D] [--pitch RAD] [--yaw RAD] [--anim idle|move|fire|build|deploy|swap_hardpoint|death|none] [--anim-time T] [--aim YAW_DEG[,PITCH_DEG]] [--shot SECS] [--armies '#7AB82E,#CC79A7'] [--spacing M] [--ground '#RRGGBB'] [--no-rim] [--tread METRES] [--telephoto] [--size WxH] --snapshot OUT.png";
    let pkg = args.get(3).filter(|a| !a.starts_with("--")).map(PathBuf::from).ok_or(usage)?;
    let id = args.get(4).filter(|a| !a.starts_with("--")).ok_or(usage)?;
    let out = crate::flag_str(args, "--snapshot").ok_or("asset view renders headless: pass --snapshot OUT.png")?;
    let unit = crate::asset_import::load_content_unit(&pkg, id)?;
    let f = |k: &str| -> Result<Option<f32>, String> {
        crate::flag_str(args, k).map(|s| s.parse::<f32>().map_err(|_| format!("invalid {k} '{s}'"))).transpose()
    };
    let mut cfg = ViewConfig::default();
    if let Some((w, h)) = crate::flag_str(args, "--size").and_then(|s| s.split_once(['x', 'X'])) {
        cfg.width = w.parse().map_err(|_| usage)?;
        cfg.height = h.parse().map_err(|_| usage)?;
    }
    cfg.distance = f("--distance")?.unwrap_or(cfg.distance);
    cfg.pitch = f("--pitch")?.unwrap_or(cfg.pitch);
    cfg.yaw = f("--yaw")?.unwrap_or(cfg.yaw);
    cfg.anim_time = f("--anim-time")?.unwrap_or(0.0);
    cfg.spacing = f("--spacing")?.unwrap_or(if cfg.distance > 300.0 { 40.0 } else { cfg.spacing });
    cfg.telephoto = crate::has_flag(args, "--telephoto");
    cfg.clip = match crate::flag_str(args, "--anim") {
        Some("none") => None,
        Some(c) => Some(c.to_string()),
        None => cfg.clip,
    };
    // Phase 184: turret aim and the recoil `SECS` after a shot (the play path's kick curve).
    if let Some(a) = crate::flag_str(args, "--aim") {
        let mut it = a.split(',').map(|v| v.trim().parse::<f32>().map_err(|_| format!("invalid --aim '{a}'")));
        cfg.aim.yaw = it.next().transpose()?.unwrap_or(0.0).to_radians();
        cfg.aim.pitch = it.next().transpose()?.unwrap_or(0.0).to_radians();
    }
    if let Some(t) = f("--shot")? {
        cfg.aim.recoil = crate::sca::recoil_curve(t, crate::asset_import::CONTENT_RECOIL_SECS);
    }
    if let Some(list) = crate::flag_str(args, "--armies") {
        cfg.armies = list.split(',').map(parse_rgb).collect::<Result<_, _>>()?;
    }
    if let Some(g) = crate::flag_str(args, "--ground") {
        cfg.ground = parse_rgb(g)?;
    }
    // Phase 188: `--no-rim` renders the Phase 184 look; `--tread M` scrolls tread bones by M metres.
    cfg.rim = !crate::has_flag(args, "--no-rim");
    cfg.tread_travel = f("--tread")?.unwrap_or(0.0);
    let r = render_view(&unit, &cfg)?;
    let png = crate::asset_import::png_bytes(&r.image)?;
    std::fs::write(out, png).map_err(|e| format!("cannot write {out}: {e}"))?;
    let lods: Vec<String> = r.lod_levels.iter().map(|l| l.map_or("-".into(), |l| format!("LOD{l}"))).collect();
    println!(
        "{out}: {} '{}' ({}, {} sound(s)) at {} m ({}), drawn {}, mesh fade {:.2}, icon {:.2} on {}",
        unit.id,
        unit.name,
        unit.faction,
        unit.audio.len(),
        cfg.distance,
        if cfg.telephoto { "telephoto" } else { "normal lens" },
        lods.join(" "),
        r.mesh_fade,
        r.icon_alpha,
        r.adapter
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content_pack::tests::Scratch;
    use std::path::Path;

    const SAMPLE_ID: &str = "bloom_gnat";

    fn repo_package() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content")
    }

    fn out_dir() -> PathBuf {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/asset_pipeline");
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn save(img: &RgbaImage, name: &str) {
        std::fs::write(out_dir().join(name), crate::asset_import::png_bytes(img).unwrap()).unwrap();
    }

    /// Pixels in a box around `c` that change when the army colours are swapped (`a` vs. `b`):
    /// the team-masked surfaces. Returns their count and the mean green-minus-red of `a` there
    /// (> 0 = a moss-green army, < 0 = a pink one).
    fn team_region(a: &RgbaImage, b: &RgbaImage, c: [f32; 2], half: i32) -> (usize, f32) {
        let (mut n, mut gr) = (0usize, 0.0f32);
        for y in (c[1] as i32 - half).max(0)..(c[1] as i32 + half).min(a.height as i32) {
            for x in (c[0] as i32 - half).max(0)..(c[0] as i32 + half).min(a.width as i32) {
                let o = ((y as u32 * a.width + x as u32) * 4) as usize;
                let d =
                    (0..3).map(|k| (i32::from(a.pixels[o + k]) - i32::from(b.pixels[o + k])).abs()).max().unwrap_or(0);
                if d > 24 {
                    n += 1;
                    gr += f32::from(a.pixels[o + 1]) - f32::from(a.pixels[o]);
                }
            }
        }
        (n, gr / n.max(1) as f32)
    }

    fn differing_in(a: &RgbaImage, b: &RgbaImage, c: [f32; 2], half: i32) -> usize {
        let mut n = 0;
        for y in (c[1] as i32 - half).max(0)..(c[1] as i32 + half).min(a.height as i32) {
            for x in (c[0] as i32 - half).max(0)..(c[0] as i32 + half).min(a.width as i32) {
                let o = ((y as u32 * a.width + x as u32) * 4) as usize;
                if (0..3).any(|k| (i32::from(a.pixels[o + k]) - i32::from(b.pixels[o + k])).abs() > 24) {
                    n += 1;
                }
            }
        }
        n
    }

    fn differing(a: &RgbaImage, b: &RgbaImage) -> usize {
        a.pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.pixels.as_chunks::<4>().0)
            .filter(|(p, q)| (0..3).map(|k| (i32::from(p[k]) - i32::from(q[k])).abs()).max().unwrap_or(0) > 24)
            .count()
    }

    fn assert_committed_unit_matches_fresh_import(
        pkg: &Path,
        id: &str,
        faction: &str,
        class: crate::asset_import::UnitClass,
        name: &str,
    ) {
        let src = pkg.join("src").join(faction).join(id);
        let fresh = crate::asset_import::import_unit_dir(&src, id, faction, class, name)
            .unwrap_or_else(|e| panic!("{id}: import failed: {e}"));
        assert!(fresh.files.len() >= 10, "{id}: {:?}", fresh.files.iter().map(|f| &f.0).collect::<Vec<_>>());
        for (rel, bytes) in &fresh.files {
            let committed =
                std::fs::read(pkg.join(rel)).unwrap_or_else(|e| panic!("{rel} not committed: {e} (re-run the import)"));
            if rel.ends_with(".scm") {
                let (a, b) =
                    (crate::scm::ScmMesh::parse(bytes).unwrap(), crate::scm::ScmMesh::parse(&committed).unwrap());
                assert_eq!(a.indices, b.indices, "{rel}");
                assert_eq!(a.vertices.len(), b.vertices.len(), "{rel}");
                for (x, y) in a.vertices.iter().zip(&b.vertices) {
                    for (p, q) in x.position.iter().chain(&x.normal).zip(y.position.iter().chain(&y.normal)) {
                        assert!((p - q).abs() < 1e-5, "{rel}");
                    }
                }
            } else if rel.ends_with(".sca") {
                let (a, b) = (
                    crate::sca::ScaAnimation::parse(bytes).unwrap(),
                    crate::sca::ScaAnimation::parse(&committed).unwrap(),
                );
                assert_eq!(a.frames.len(), b.frames.len(), "{rel}");
                for (fa, fb) in a.frames.iter().zip(&b.frames) {
                    for (pa, pb) in fa.bones.iter().zip(&fb.bones) {
                        for (p, q) in
                            pa.position.iter().chain(&pa.rotation_wxyz).zip(pb.position.iter().chain(&pb.rotation_wxyz))
                        {
                            assert!((p - q).abs() < 1e-5, "{rel}");
                        }
                    }
                }
            } else if rel.ends_with(".wav") {
                // Ogg decoding runs an IMDCT with libm sin/cos: allow an LSB or two across platforms.
                let (a, b) = (
                    crate::asset_import::decode_wav(bytes).unwrap(),
                    crate::asset_import::decode_wav(&committed).unwrap(),
                );
                assert_eq!(
                    (a.sample_rate, a.channels, a.samples.len()),
                    (b.sample_rate, b.channels, b.samples.len()),
                    "{rel}"
                );
                let worst = a.samples.iter().zip(&b.samples).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
                assert!(worst <= 2.0 / 32768.0, "{rel}: samples differ by {worst}");
            } else if rel.ends_with(".png") {
                // The pixels must match; the compressed bytes change with the png encoder's version.
                let (a, b) = (
                    crate::asset_import::decode_png(bytes).unwrap(),
                    crate::asset_import::decode_png(&committed).unwrap(),
                );
                assert_eq!((a.width, a.height), (b.width, b.height), "{rel}");
                assert!(a.pixels == b.pixels, "{rel}: pixels differ from a fresh import");
            } else {
                assert!(*bytes == committed, "{rel} differs from a fresh import (re-run `farust asset import`)");
            }
        }
        assert!(fresh.warnings.is_empty(), "{id} import warnings: {:#?}", fresh.warnings);
    }

    /// Re-importing the committed sources reproduces the committed engine files (SCM/SCA floats
    /// within 1e-5 and WAV samples within 2 LSB: transcendental functions in slerp and the Ogg
    /// decoder may differ by an ulp between platforms; PNGs pixel for pixel; everything else byte for byte).
    #[test]
    fn committed_sample_matches_a_fresh_import() {
        let pkg = repo_package();
        assert_committed_unit_matches_fresh_import(
            &pkg,
            SAMPLE_ID,
            "bloom",
            crate::asset_import::UnitClass::T1,
            "Gnat",
        );
        crate::content_pack::check_dir(&pkg).unwrap_or_else(|e| panic!("committed package fails `asset check`: {e}"));
    }

    /// Re-importing the committed Verdant Bloom core roster reproduces every committed engine
    /// file with zero pipeline warnings.
    #[test]
    fn committed_bloom_core_roster_matches_a_fresh_import() {
        use crate::asset_import::UnitClass;
        let pkg = repo_package();
        let roster = [
            ("bloom_gardener", UnitClass::Acu, "The Gardener"),
            ("bloom_seedling", UnitClass::T1, "Seedling"),
            ("bloom_land_nursery", UnitClass::Acu, "Land Nursery"),
            ("bloom_tap_root", UnitClass::T1, "Tap Root"),
            ("bloom_sun_spire", UnitClass::T1, "Sun Spire"),
            ("bloom_thornback", UnitClass::T1, "Thornback"),
            ("bloom_puffball", UnitClass::T1, "Puffball"),
            ("bloom_wasp", UnitClass::T1, "Wasp"),
        ];
        for (id, class, name) in roster {
            assert_committed_unit_matches_fresh_import(&pkg, id, "bloom", class, name);
        }
    }

    /// Phase 189: every committed content unit (all three rosters, 151 art units) re-imports
    /// from its sources to the committed files — the block-compressed textures byte for byte —
    /// with the class and name its blueprint records (what `farust asset reimport` uses).
    #[test]
    fn phase189_every_committed_unit_matches_a_fresh_import() {
        let pkg = repo_package();
        let ids = crate::art_audit::content_art_ids(&pkg).unwrap();
        assert!(ids.len() >= 151, "{}", ids.len());
        for id in &ids {
            let bp = crate::asset_import::find_unit_blueprint(&pkg, id).unwrap();
            let bp = crate::blueprint::parse_blueprint(&std::fs::read_to_string(bp).unwrap()).unwrap();
            let class =
                crate::asset_import::UnitClass::parse(bp.get("Import").unwrap().get_str("Class").unwrap()).unwrap();
            let (fac, name) = (bp.get_str("Faction").unwrap(), bp.get_str("Description").unwrap());
            assert_committed_unit_matches_fresh_import(&pkg, id, fac, class, name);
        }
    }

    /// Phase 123 exit: the Blender-convention sample goes through the pipeline, installs from a
    /// hash-verified bundle (a tampered file is refused), and renders through the unit path with
    /// LOD switches, two armies' team colours, an animated pose and the strategic icon.
    #[test]
    fn phase123_exit_install_and_render_sample_unit() {
        let pkg = repo_package();
        let s = Scratch::new("exit");
        let bundle = crate::content_pack::encode_bundle(&pkg).unwrap();
        let sha = crate::sha256::digest(&bundle);
        let mods = s.0.join("mods");
        let dest = crate::content_pack::install_bundle(&bundle, Some(&sha), &mods).unwrap();
        // Tampering with one byte of the albedo inside the bundle is refused.
        let tex = std::fs::read(pkg.join("factions/bloom/textures/bloom_gnat_Albedo.dds")).unwrap();
        // A 64-byte run of the albedo that occurs once in the bundle (flat texel runs can repeat
        // in other units' textures, and tampering there would blame the wrong file).
        let at = (200..tex.len() - 64)
            .step_by(64)
            .find_map(|o| {
                let run = &tex[o..o + 64];
                let mut hits = bundle.windows(64).enumerate().filter(|(_, w)| *w == run).map(|(i, _)| i);
                let first = hits.next()?;
                hits.next().is_none().then_some(first)
            })
            .expect("a unique albedo run in the bundle");
        let mut bad = bundle.clone();
        bad[at + 7] ^= 0x10;
        let err = crate::content_pack::install_bundle(&bad, None, &s.0.join("mods_bad")).unwrap_err();
        assert!(err.contains("bloom_gnat_Albedo.dds") && err.contains("hash"), "{err}");
        assert!(crate::content_pack::install_bundle(&bad, Some(&sha), &mods).unwrap_err().contains("expected hash"));
        let unit = crate::asset_import::load_content_unit(&dest, SAMPLE_ID).unwrap();
        assert_eq!(unit.lods.len(), 3);
        let tris: Vec<usize> = unit.lods.iter().map(|(m, _)| m.indices.len() / 3).collect();
        assert!(
            tris[0] <= 1500 && tris[1] <= 650 && tris[2] <= 250 && tris[0] > tris[1] && tris[1] > tris[2],
            "{tris:?}"
        );
        assert!(unit.clips.iter().any(|c| c.0 == "idle") && unit.clips.iter().any(|c| c.0 == "move"));

        // GPU part (skips without an adapter, like the other render tests).
        let probe = ViewConfig { width: 64, height: 64, clip: None, ..Default::default() };
        if let Err(e) = render_view(&unit, &probe) {
            eprintln!("skipping the render half of the Phase 123 exit test: {e}");
            return;
        }

        let swap = |cfg: &ViewConfig| ViewConfig { armies: cfg.armies.iter().rev().copied().collect(), ..cfg.clone() };
        let empty =
            |cfg: &ViewConfig| render_view(&unit, &ViewConfig { armies: Vec::new(), ..cfg.clone() }).unwrap().image;
        let moss = [0.478, 0.722, 0.180];
        let pink = [0.800, 0.475, 0.655];

        // 1. LOD switches: telephoto at three eye distances (T1 cutoffs 70 / 160 m); every level
        //    is drawn (pixels differ from the ground-only view) and carries the team colour
        //    (pixels change when the army colour changes).
        let mut lod_imgs = Vec::new();
        for (k, d) in [(0usize, 40.0f32), (1, 115.0), (2, 230.0)] {
            let cfg = ViewConfig {
                distance: d,
                telephoto: true,
                pitch: 0.8,
                armies: vec![moss],
                anim_time: 0.5,
                ..Default::default()
            };
            let r = render_view(&unit, &cfg).unwrap();
            save(&r.image, &format!("lod{k}_{d}m.png"));
            assert_eq!(r.lod_levels, vec![Some(k)], "at {d} m");
            assert!(r.mesh_fade > 0.99 && r.icon_alpha < 0.01);
            let drawn = differing(&r.image, &empty(&cfg));
            let team = differing(
                &r.image,
                &render_view(&unit, &ViewConfig { armies: vec![pink], ..cfg.clone() }).unwrap().image,
            );
            assert!(drawn > 3000 && team > 300, "LOD{k}: {drawn} unit pixels, {team} team-colour pixels");
            lod_imgs.push(r.image);
        }
        assert!(differing(&lod_imgs[0], &lod_imgs[1]) > 200 && differing(&lod_imgs[1], &lod_imgs[2]) > 200);

        // 2. Two armies, operational close-up: each unit carries its own army colour.
        let cfg = ViewConfig {
            distance: 2.6,
            pitch: 0.8,
            armies: vec![moss, pink],
            spacing: 1.0,
            anim_time: 1.0,
            ..Default::default()
        };
        let r = render_view(&unit, &cfg).unwrap();
        save(&r.image, "two_armies.png");
        assert_eq!(r.lod_levels, vec![Some(0), Some(0)]);
        let swapped = render_view(&unit, &swap(&cfg)).unwrap().image;
        for (i, want_green) in [(0usize, true), (1, false)] {
            let (n, green) = team_region(&r.image, &swapped, r.screen[i], 120);
            assert!(n > 200, "army {i}: only {n} team-colour pixels");
            assert_eq!(green > 0.0, want_green, "army {i} shows the other army's colour ({green})");
        }

        // 3. Animated pose: idle vs. move (two points of the stride) differ on the unit.
        let pose = |clip: &str, t: f32| {
            let cfg = ViewConfig {
                distance: 30.0,
                telephoto: true,
                pitch: 0.25,
                yaw: 1.2,
                clip: Some(clip.into()),
                anim_time: t,
                ..Default::default()
            };
            render_view(&unit, &cfg).unwrap().image
        };
        let (idle, walk_a, walk_b) = (pose("idle", 0.0), pose("move", 0.2), pose("move", 0.6));
        save(&idle, "pose_idle.png");
        save(&walk_a, "pose_move_a.png");
        save(&walk_b, "pose_move_b.png");
        assert!(differing(&idle, &walk_a) > 800, "move pose barely differs from idle");
        assert!(differing(&walk_a, &walk_b) > 800, "the walk cycle does not move");

        // 4. Strategic zoom: meshes faded out, the authored icon drawn over each unit in its
        //    army colour.
        let cfg =
            ViewConfig { distance: 480.0, armies: vec![moss, pink], spacing: 40.0, pitch: 1.1, ..Default::default() };
        let r = render_view(&unit, &cfg).unwrap();
        save(&r.image, "strategic.png");
        assert_eq!(r.lod_levels, vec![None, None], "meshes must be faded out at strategic zoom");
        assert!(r.icon_alpha > 0.99);
        let bare = empty(&cfg);
        let swapped = render_view(&unit, &swap(&cfg)).unwrap().image;
        for (i, want_green) in [(0usize, true), (1, false)] {
            let drawn = differing_in(&r.image, &bare, r.screen[i], 20);
            let (n, green) = team_region(&r.image, &swapped, r.screen[i], 20);
            assert!(drawn > 250 && n > 150, "army {i}: icon pixels {drawn}, tinted {n}");
            assert_eq!(green > 0.0, want_green, "army {i} icon tint ({green})");
        }
        // The authored icon's dark contour survives the tint.
        let c = r.screen[0];
        let dark = (-16..16)
            .flat_map(|dy| (-16..16).map(move |dx| (dx, dy)))
            .filter(|(dx, dy)| {
                let (x, y) = ((c[0] as i32 + dx) as u32, (c[1] as i32 + dy) as u32);
                let o = ((y * r.image.width + x) * 4) as usize;
                r.image.pixels[o..o + 3].iter().all(|&v| v < 48)
            })
            .count();
        assert!(dark > 40, "icon contour missing ({dark})");
    }

    /// Re-importing every committed Rustborn source (core roster and Phase 125 kit) reproduces the committed engine
    /// files with zero warnings and passes `asset check`.
    #[test]
    fn committed_rustborn_units_match_a_fresh_import() {
        use crate::asset_import::UnitClass;
        let pkg = repo_package();
        let units = [
            ("rustborn_foreman", UnitClass::Acu, "The Foreman"),
            ("rustborn_picker", UnitClass::T1, "Picker"),
            ("rustborn_land_crawler_t1", UnitClass::Acu, "Land Crawler T1"),
            ("rustborn_hauler", UnitClass::T1, "Hauler"),
            ("rustborn_refinery_crawler", UnitClass::T2, "Refinery Crawler"),
            ("rustborn_generator", UnitClass::T1, "Generator T1"),
            ("rustborn_clanker", UnitClass::T1, "Clanker"),
            ("rustborn_hopper", UnitClass::T1, "Hopper"),
            ("rustborn_tripod", UnitClass::T1, "Tripod"),
            // Phase 125 roster kit (src/rustborn/kit/author_rustborn_kit.py).
            ("rustborn_brawler", UnitClass::T2, "Brawler"),
            ("rustborn_bulldozer", UnitClass::T3, "Bulldozer"),
            ("rustborn_buzzard", UnitClass::T1, "Buzzard"),
            ("rustborn_dirty_bomb_silo", UnitClass::T3, "Dirty bomb silo"),
            ("rustborn_diver", UnitClass::T2, "Diver"),
            ("rustborn_dreadnought_scrap", UnitClass::Acu, "Dreadnought scrap"),
            ("rustborn_field_depot", UnitClass::T1, "Field depot"),
            ("rustborn_fuel_tank", UnitClass::T1, "Fuel tank"),
            ("rustborn_interceptor_battery", UnitClass::T3, "Interceptor battery"),
            ("rustborn_ironclad", UnitClass::T3, "Ironclad"),
            ("rustborn_junk_bomber", UnitClass::T2, "Junk bomber"),
            ("rustborn_junk_golem", UnitClass::T2, "Junk golem"),
            ("rustborn_junk_yard", UnitClass::T2, "Junk yard"),
            ("rustborn_kite", UnitClass::T1, "Kite"),
            ("rustborn_launch_rack", UnitClass::T2, "Launch rack"),
            ("rustborn_magnet_truck", UnitClass::T2, "Magnet truck"),
            ("rustborn_radar_mast", UnitClass::T1, "Radar mast"),
            ("rustborn_raft", UnitClass::T2, "Raft"),
            ("rustborn_rail_tripod", UnitClass::T2, "Rail tripod"),
            ("rustborn_ram_ship", UnitClass::T3, "Ram ship"),
            ("rustborn_rig_engineer", UnitClass::T3, "Rig engineer"),
            ("rustborn_rotor", UnitClass::T2, "Rotor"),
            ("rustborn_salvage_carrier", UnitClass::Acu, "Salvage carrier"),
            ("rustborn_scrap_buggy", UnitClass::T1, "Scrap buggy"),
            ("rustborn_scrap_leviathan", UnitClass::Experimental, "Scrap leviathan"),
            ("rustborn_scrap_wall", UnitClass::T1, "Scrap wall"),
            ("rustborn_skyhook_lifter", UnitClass::T1, "Skyhook lifter"),
            ("rustborn_slag_mortar", UnitClass::T1, "Slag mortar"),
            ("rustborn_smoke_truck", UnitClass::T2, "Smoke truck"),
            ("rustborn_tapper", UnitClass::T1, "Tapper"),
            ("rustborn_vulture", UnitClass::T3, "Vulture"),
            ("rustborn_wreck_cannon", UnitClass::T3, "Wreck cannon"),
        ];
        for (id, class, name) in units {
            let src = pkg.join("src/rustborn").join(id);
            let fresh = crate::asset_import::import_unit_dir(&src, id, "rustborn", class, name)
                .unwrap_or_else(|e| panic!("{id} import failed: {e}"));
            assert!(fresh.warnings.is_empty(), "{id} import warnings: {:#?}", fresh.warnings);
            for (rel, bytes) in &fresh.files {
                let committed = std::fs::read(pkg.join(rel))
                    .unwrap_or_else(|e| panic!("{rel} not committed: {e} (re-run the import)"));
                if rel.ends_with(".scm") {
                    let (a, b) =
                        (crate::scm::ScmMesh::parse(bytes).unwrap(), crate::scm::ScmMesh::parse(&committed).unwrap());
                    assert_eq!(a.indices, b.indices, "{rel}");
                    assert_eq!(a.vertices.len(), b.vertices.len(), "{rel}");
                    for (x, y) in a.vertices.iter().zip(&b.vertices) {
                        for (p, q) in x.position.iter().chain(&x.normal).zip(y.position.iter().chain(&y.normal)) {
                            assert!((p - q).abs() < 1e-5, "{rel}");
                        }
                    }
                } else if rel.ends_with(".sca") {
                    let (a, b) = (
                        crate::sca::ScaAnimation::parse(bytes).unwrap(),
                        crate::sca::ScaAnimation::parse(&committed).unwrap(),
                    );
                    assert_eq!(a.frames.len(), b.frames.len(), "{rel}");
                    for (fa, fb) in a.frames.iter().zip(&b.frames) {
                        for (pa, pb) in fa.bones.iter().zip(&fb.bones) {
                            for (p, q) in pa
                                .position
                                .iter()
                                .chain(&pa.rotation_wxyz)
                                .zip(pb.position.iter().chain(&pb.rotation_wxyz))
                            {
                                assert!((p - q).abs() < 1e-5, "{rel}");
                            }
                        }
                    }
                } else if rel.ends_with(".wav") {
                    let (a, b) = (
                        crate::asset_import::decode_wav(bytes).unwrap(),
                        crate::asset_import::decode_wav(&committed).unwrap(),
                    );
                    assert_eq!(
                        (a.sample_rate, a.channels, a.samples.len()),
                        (b.sample_rate, b.channels, b.samples.len()),
                        "{rel}"
                    );
                    let worst = a.samples.iter().zip(&b.samples).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
                    assert!(worst <= 2.0 / 32768.0, "{rel}: samples differ by {worst}");
                } else if rel.ends_with(".png") {
                    // The pixels must match; the compressed bytes change with the png encoder's version.
                    let (a, b) = (
                        crate::asset_import::decode_png(bytes).unwrap(),
                        crate::asset_import::decode_png(&committed).unwrap(),
                    );
                    assert_eq!((a.width, a.height), (b.width, b.height), "{rel}");
                    assert!(a.pixels == b.pixels, "{rel}: pixels differ from a fresh import");
                } else {
                    assert!(*bytes == committed, "{rel} differs from a fresh import (re-run `farust asset import`)");
                }
            }
        }
        crate::content_pack::check_dir(&pkg).unwrap_or_else(|e| panic!("committed package fails `asset check`: {e}"));
    }

    /// Re-importing the committed Lattice core roster reproduces every committed engine file with
    /// zero warnings, and each unit loads back through `load_content_unit`.
    #[test]
    fn committed_lattice_roster_matches_a_fresh_import() {
        use crate::asset_import::UnitClass;
        let pkg = repo_package();
        let units = [
            ("lattice_kernel", UnitClass::Acu, "The Kernel"),
            ("lattice_walker_node", UnitClass::T1, "Walker Node"),
            ("lattice_node_pylon", UnitClass::T1, "Node Pylon"),
            ("lattice_builder_swarm", UnitClass::Swarm, "Builder Swarm"),
            ("lattice_prism_drone", UnitClass::T1, "Prism Drone"),
            ("lattice_needle", UnitClass::T1, "Needle"),
            ("lattice_phase_gate", UnitClass::T3, "Phase Gate"),
            ("lattice_well", UnitClass::T2, "Lattice Well"),
            ("lattice_core", UnitClass::T1, "Core"),
        ];
        for (id, class, name) in units {
            assert_lattice_unit_matches_fresh_import(&pkg, id, class, name);
        }
        crate::content_pack::check_dir(&pkg).unwrap_or_else(|e| panic!("committed package fails `asset check`: {e}"));
    }

    /// Phase 126: every unit of the Lattice roster kit (`src/lattice/kit/author_lattice_kit.py`)
    /// re-imports with `--strict` (zero warnings) to the committed engine files, with the class
    /// the kit declares and the name its art blueprint carries.
    #[test]
    fn committed_lattice_kit_matches_a_fresh_import() {
        use crate::asset_import::UnitClass;
        let pkg = repo_package();
        let kit = std::fs::read_to_string(pkg.join("src/lattice/kit/author_lattice_kit.py")).unwrap();
        let body = &kit[kit.find("\nUNITS = {").unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        let mut n = 0;
        for line in body.lines() {
            let t = line.trim_start();
            let Some(rest) = t.strip_prefix("\"lattice_") else { continue };
            let id = format!("lattice_{}", &rest[..rest.find('"').unwrap()]);
            let fields: Vec<&str> = t.split('"').collect();
            // `"id": ("archetype", "class", ...`
            let class = match fields[5] {
                "swarm" => UnitClass::Swarm,
                "t1" => UnitClass::T1,
                "t2" => UnitClass::T2,
                "t3" => UnitClass::T3,
                "acu" => UnitClass::Acu,
                "experimental" => UnitClass::Experimental,
                c => panic!("{id}: unknown class {c}"),
            };
            let art = std::fs::read_to_string(pkg.join(format!("factions/lattice/units/{id}.bp"))).unwrap();
            let name = art.split("Description = '").nth(1).and_then(|r| r.split('\'').next()).unwrap().to_string();
            assert_lattice_unit_matches_fresh_import(&pkg, &id, class, &name);
            n += 1;
        }
        assert_eq!(n, 47, "kit unit count");
    }

    fn assert_lattice_unit_matches_fresh_import(
        pkg: &Path,
        id: &str,
        class: crate::asset_import::UnitClass,
        name: &str,
    ) {
        {
            let src = pkg.join("src/lattice").join(id);
            let fresh = crate::asset_import::import_unit_dir(&src, id, "lattice", class, name)
                .unwrap_or_else(|e| panic!("{id}: import failed: {e}"));
            assert!(fresh.warnings.is_empty(), "{id} import warnings: {:#?}", fresh.warnings);
            assert!(fresh.files.len() >= 10, "{id}: {:?}", fresh.files.iter().map(|f| &f.0).collect::<Vec<_>>());
            for (rel, bytes) in &fresh.files {
                let committed = std::fs::read(pkg.join(rel))
                    .unwrap_or_else(|e| panic!("{rel} not committed: {e} (re-run the import)"));
                if rel.ends_with(".scm") {
                    let (a, b) =
                        (crate::scm::ScmMesh::parse(bytes).unwrap(), crate::scm::ScmMesh::parse(&committed).unwrap());
                    assert_eq!(a.indices, b.indices, "{rel}");
                    assert_eq!(a.vertices.len(), b.vertices.len(), "{rel}");
                    for (x, y) in a.vertices.iter().zip(&b.vertices) {
                        for (p, q) in x.position.iter().chain(&x.normal).zip(y.position.iter().chain(&y.normal)) {
                            assert!((p - q).abs() < 1e-5, "{rel}");
                        }
                    }
                } else if rel.ends_with(".sca") {
                    let (a, b) = (
                        crate::sca::ScaAnimation::parse(bytes).unwrap(),
                        crate::sca::ScaAnimation::parse(&committed).unwrap(),
                    );
                    assert_eq!(a.frames.len(), b.frames.len(), "{rel}");
                    for (fa, fb) in a.frames.iter().zip(&b.frames) {
                        for (pa, pb) in fa.bones.iter().zip(&fb.bones) {
                            for (p, q) in pa
                                .position
                                .iter()
                                .chain(&pa.rotation_wxyz)
                                .zip(pb.position.iter().chain(&pb.rotation_wxyz))
                            {
                                assert!((p - q).abs() < 1e-5, "{rel}");
                            }
                        }
                    }
                } else if rel.ends_with(".wav") {
                    let (a, b) = (
                        crate::asset_import::decode_wav(bytes).unwrap(),
                        crate::asset_import::decode_wav(&committed).unwrap(),
                    );
                    assert_eq!(
                        (a.sample_rate, a.channels, a.samples.len()),
                        (b.sample_rate, b.channels, b.samples.len()),
                        "{rel}"
                    );
                    let worst = a.samples.iter().zip(&b.samples).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
                    assert!(worst <= 2.0 / 32768.0, "{rel}: samples differ by {worst}");
                } else if rel.ends_with(".png") {
                    // The pixels must match; the compressed bytes change with the png encoder's version.
                    let (a, b) = (
                        crate::asset_import::decode_png(bytes).unwrap(),
                        crate::asset_import::decode_png(&committed).unwrap(),
                    );
                    assert_eq!((a.width, a.height), (b.width, b.height), "{rel}");
                    assert!(a.pixels == b.pixels, "{rel}: pixels differ from a fresh import");
                } else {
                    assert!(*bytes == committed, "{rel} differs from a fresh import (re-run `farust asset import`)");
                }
            }
            let loaded = crate::asset_import::load_content_unit(pkg, id)
                .unwrap_or_else(|e| panic!("{id}: load_content_unit failed: {e}"));
            assert!(loaded.lods.len() >= 3, "{id}: expected >= 3 LODs");
            assert!(loaded.clips.iter().any(|c| c.0 == "idle"), "{id}: missing idle clip");
            assert!(loaded.clips.iter().any(|c| c.0 == "death"), "{id}: missing death clip");
        }
    }
}
