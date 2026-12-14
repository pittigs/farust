//! Phase 109: deterministic offline replay clip renderer (PNG frame sequence + 48 kHz stereo
//! WAV audio mix + optional external `ffmpeg` video muxing).
//!
//! Determinism guarantees:
//! - Simulation steps strictly by exact frame game time (`from + frame_idx / fps`), never wall time.
//! - Shader clock (`GpuSceneResources::set_fixed_time`) and HUD clock (`ui_parity::set_fixed_ui_clock`)
//!   are pinned to `game_time_s` on every frame.
//! - `GpuSceneResources::enable_deterministic_mode` disables `atomicAdd`-ordered GPU unit/prop
//!   culling (using deterministic CPU culling) and uses the fixed-seed CPU particle pool.
//! - Render history and the CPU particle pool start fresh per clip (a new `UnitMeshCache`);
//!   particle randomness comes from the pool's fixed-seed xorshift and `vfx::hash32`, never wall time.
//! - `GameAudio::offline_opt` runs in deterministic sample steps (`BTreeMap` unit tracking, round-robin
//!   wave selection, zero wall-clock inputs).

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, mpsc};
use std::thread;

use crate::audio_play::GameAudio;
use crate::clip::camera_script::{CameraController, CameraScript};
use crate::clip::highlights::{DeathEvent, HighlightOptions};
use crate::jobs::{self, WorkerPool};
use crate::play::{self, PlaySession, UnitMeshCache};
use crate::replay::Replay;
use crate::sha256::{Sha256, hex as sha256_hex};
use crate::sim::TICK_HZ;
use crate::skirmish::{Catalog, MapContext, Skirmish};
use crate::viewer::{self, GpuSceneResources};
use crate::xact::{self, OUTPUT_SAMPLE_RATE};

/// JSON schema tag for `manifest.json` written alongside clip exports.
pub const CLIP_MANIFEST_SCHEMA: &str = "farust-clip-1";

/// Warm-up sim ticks stepped (CPU-only) right before `from_tick` so animations, trails, and
/// `RenderInterp` have valid history on frame 0.
const CLIP_WARMUP_TICKS: u64 = 10;

/// Supported external-mux video file extensions.
const VIDEO_EXTS: &[&str] = &["mp4", "mkv", "webm", "mov", "avi"];

/// Returns `true` when `path` looks like a video file target (by extension).
pub fn is_video_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| VIDEO_EXTS.iter().any(|ext| ext.eq_ignore_ascii_case(e)))
}

/// Searches `PATH` for a runnable system `ffmpeg` binary (external subprocess only; zero linked
/// encoder dependencies).
pub fn find_ffmpeg() -> Option<String> {
    let out = Command::new("ffmpeg").arg("-version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let first = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("ffmpeg").trim().to_string();
    Some(first)
}

/// Configuration for [`render_clip`].
#[derive(Debug, Clone)]
pub struct ClipRenderConfig {
    pub from_ms: u64,
    pub to_ms: u64,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub camera: CameraScript,
    pub hud: bool,
    pub caster_graphs: bool,
    pub out_path: PathBuf,
    /// Optional video mux target when `out_path` is a directory.
    pub mux_video: Option<PathBuf>,
    /// When `out_path` is a video file, keep the intermediate PNG + WAV staging directory.
    pub keep_frames: bool,
    /// Write `frame_XXXXXX.png` files (always `true` from CLI; tests may also inspect them).
    pub write_pngs: bool,
    /// Optional canonical `farust://clip/...` link embedded into `manifest.json`.
    pub clip_link: Option<String>,
    /// Simulation worker threads.
    pub threads: usize,
}

impl Default for ClipRenderConfig {
    fn default() -> Self {
        Self {
            from_ms: 0,
            to_ms: 10_000,
            fps: 30,
            width: 1280,
            height: 720,
            camera: CameraScript::default(),
            hud: true,
            caster_graphs: false,
            out_path: PathBuf::from("clip_out"),
            mux_video: None,
            keep_frames: false,
            write_pngs: true,
            clip_link: None,
            threads: jobs::default_thread_count(),
        }
    }
}

/// Deterministic render output summary and per-frame cryptographic hashes.
#[derive(Debug, Clone)]
pub struct ClipRenderReport {
    pub map_id: String,
    pub adapter: String,
    pub from_ms: u64,
    pub to_ms: u64,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub camera_spec: String,
    pub hud: bool,
    pub frames: u64,
    /// SHA-256 hex digest of every rendered RGBA8 frame in order.
    pub frame_hashes: Vec<String>,
    /// Aggregate SHA-256 hex digest across all raw RGBA8 frame bytes in order.
    pub frames_sha256: String,
    /// SHA-256 hex digest of the exported 48 kHz stereo S16 `audio.wav` bytes.
    pub audio_sha256: String,
    /// True if FA / content-pack sound banks were loaded (false = silent WAV fallback).
    pub audio_has_sound: bool,
    pub audio_seconds: f64,
    pub audio_peak: f32,
    pub frames_dir: Option<PathBuf>,
    pub wav_path: Option<PathBuf>,
    pub video_path: Option<PathBuf>,
    pub manifest_path: Option<PathBuf>,
    pub elapsed_ms: f64,
}

impl ClipRenderReport {
    pub fn manifest_json(&self, clip_link: Option<&str>) -> String {
        let mut out = String::with_capacity(512 + self.frame_hashes.len() * 68);
        let link_field = match clip_link {
            Some(l) => format!(",\"clip_link\":\"{}\"", json_escape(l)),
            None => String::new(),
        };
        let video_field = match &self.video_path {
            Some(v) => format!(",\"video\":\"{}\"", json_escape(&v.display().to_string())),
            None => String::new(),
        };
        out.push_str(&format!(
            "{{\"schema\":\"{CLIP_MANIFEST_SCHEMA}\",\"map_id\":\"{}\",\"adapter\":\"{}\",\"from_ms\":{},\"to_ms\":{},\"fps\":{},\"width\":{},\"height\":{},\"camera\":\"{}\",\"hud\":{},\"frames\":{},\"frames_sha256\":\"{}\",\"audio_sha256\":\"{}\",\"audio_has_sound\":{},\"audio_seconds\":{:.3},\"audio_peak\":{:.4}{link_field}{video_field},\"frame_hashes\":[",
            json_escape(&self.map_id),
            json_escape(&self.adapter),
            self.from_ms,
            self.to_ms,
            self.fps,
            self.width,
            self.height,
            json_escape(&self.camera_spec),
            self.hud,
            self.frames,
            self.frames_sha256,
            self.audio_sha256,
            self.audio_has_sound,
            self.audio_seconds,
            self.audio_peak,
        ));
        for (i, h) in self.frame_hashes.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(h);
            out.push('"');
        }
        out.push_str("]}");
        out
    }
}

/// Restores `ui_parity::set_fixed_ui_clock(None)` automatically when dropped.
struct FixedUiClockGuard;

impl FixedUiClockGuard {
    fn pin(secs: f32) -> Self {
        crate::ui_parity::set_fixed_ui_clock(Some(secs));
        Self
    }
}

impl Drop for FixedUiClockGuard {
    fn drop(&mut self) {
        crate::ui_parity::set_fixed_ui_clock(None);
    }
}

/// Reusable offscreen sRGB RGBA8 target + mapped readback buffer (allocated once per clip).
struct OffscreenReadback {
    resolve_tex: wgpu::Texture,
    resolve_view: wgpu::TextureView,
    readback_buf: wgpu::Buffer,
    width: u32,
    height: u32,
    unpadded_bpr: u32,
    padded_bpr: u32,
}

impl OffscreenReadback {
    fn new(device: &wgpu::Device, width: u32, height: u32) -> Self {
        let (resolve_tex, resolve_view) = viewer::create_attachment(
            device,
            width,
            height,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            "clip_offscreen_resolve",
        );
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let unpadded_bpr = width * 4;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let readback_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("clip_offscreen_readback"),
            size: u64::from(padded_bpr) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self { resolve_tex, resolve_view, readback_buf, width, height, unpadded_bpr, padded_bpr }
    }

    fn render_frame(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        resources: &mut GpuSceneResources,
        clear_color: [f64; 4],
    ) -> Result<Vec<u8>, String> {
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("clip_frame_encoder") });
        resources.encode_draw(&mut encoder, &self.resolve_view, clear_color);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.resolve_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.readback_buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_bpr),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d { width: self.width, height: self.height, depth_or_array_layers: 1 },
        );
        queue.submit(Some(encoder.finish()));

        let slice = self.readback_buf.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device.poll(wgpu::Maintain::Wait);
        rx.recv()
            .map_err(|e| format!("clip readback channel failed: {e}"))?
            .map_err(|e| format!("clip GPU buffer map failed: {e}"))?;

        let mapped = slice.get_mapped_range();
        let mut pixels = Vec::with_capacity((self.unpadded_bpr * self.height) as usize);
        if self.padded_bpr == self.unpadded_bpr {
            pixels.extend_from_slice(&mapped[..(self.unpadded_bpr * self.height) as usize]);
        } else {
            for row in 0..self.height as usize {
                let start = row * self.padded_bpr as usize;
                pixels.extend_from_slice(&mapped[start..start + self.unpadded_bpr as usize]);
            }
        }
        drop(mapped);
        self.readback_buf.unmap();
        Ok(pixels)
    }
}

/// Bounded parallel PNG writer pool so GPU rendering and lossless PNG encoding overlap without
/// unbounded RAM growth.
struct PngWriterPool {
    tx: Option<mpsc::SyncSender<(PathBuf, Vec<u8>)>>,
    err_rx: mpsc::Receiver<String>,
    handles: Vec<thread::JoinHandle<()>>,
}

impl PngWriterPool {
    fn new(workers: usize, width: u32, height: u32) -> Self {
        let n = workers.clamp(1, 8);
        let (tx, rx) = mpsc::sync_channel::<(PathBuf, Vec<u8>)>(n * 2);
        let (err_tx, err_rx) = mpsc::channel::<String>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        let mut handles = Vec::with_capacity(n);
        for idx in 0..n {
            let rx = Arc::clone(&rx);
            let err_tx = err_tx.clone();
            let h = thread::Builder::new()
                .name(format!("clip-png-{idx}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let Ok(g) = rx.lock() else { break };
                            g.recv().ok()
                        };
                        let Some((path, pixels)) = job else { break };
                        if let Err(e) = write_rgba_png_fast(&path, width, height, &pixels) {
                            let _ = err_tx.send(e);
                            break;
                        }
                    }
                })
                .expect("spawn clip png worker");
            handles.push(h);
        }
        Self { tx: Some(tx), err_rx, handles }
    }

    fn enqueue(&self, path: PathBuf, pixels: Vec<u8>) -> Result<(), String> {
        if let Ok(err) = self.err_rx.try_recv() {
            return Err(err);
        }
        if let Some(ref tx) = self.tx {
            tx.send((path, pixels)).map_err(|_| "PNG writer worker stopped unexpectedly".to_string())?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<(), String> {
        self.tx.take();
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
        if let Ok(err) = self.err_rx.try_recv() {
            return Err(err);
        }
        Ok(())
    }
}

fn write_rgba_png_fast(out_path: &Path, width: u32, height: u32, pixels: &[u8]) -> Result<(), String> {
    let file = File::create(out_path).map_err(|e| format!("failed to create {}: {e}", out_path.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), width, height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut writer = enc.write_header().map_err(|e| format!("png header error: {e}"))?;
    writer.write_image_data(pixels).map_err(|e| format!("png write error: {e}"))
}

/// Headless pre-scan of combat deaths in `[from_tick - 50, to_tick]` so `follow-fight`,
/// `fixed` (auto), and `orbit` (auto) frame the opening action from Frame 0.
fn prescan_clip_deaths(
    replay: &Replay,
    catalog: Catalog,
    map: &MapContext,
    from_tick: u64,
    to_tick: u64,
    threads: usize,
) -> Result<Vec<DeathEvent>, String> {
    let opts = HighlightOptions { threads, ..HighlightOptions::default() };
    let (all_deaths, _) = crate::clip::highlights::collect_replay_deaths(replay, catalog, map, opts.threads)?;
    let lo = from_tick.saturating_sub(5 * TICK_HZ);
    let hi = to_tick.saturating_add(5 * TICK_HZ);
    Ok(all_deaths.into_iter().filter(|d| d.tick >= lo && d.tick <= hi).collect())
}

fn needs_death_prescan(script: &CameraScript) -> bool {
    matches!(
        script,
        CameraScript::FollowFight { .. }
            | CameraScript::Fixed { target: None, .. }
            | CameraScript::Orbit { target: None, .. }
    )
}

fn verify_checkpoint_at(replay: &Replay, world: &Skirmish, cp_idx: &mut usize) -> Result<(), String> {
    while *cp_idx < replay.checkpoints.len() && replay.checkpoints[*cp_idx].tick < world.tick() {
        *cp_idx += 1;
    }
    while *cp_idx < replay.checkpoints.len() && replay.checkpoints[*cp_idx].tick == world.tick() {
        let cp = &replay.checkpoints[*cp_idx];
        let got = world.state_hash();
        if got != cp.hash {
            return Err(format!(
                "replay checkpoint desync at tick {}: expected {:016x}, got {:016x}",
                cp.tick, cp.hash, got
            ));
        }
        *cp_idx += 1;
    }
    Ok(())
}

/// Muxes `<frames_dir>/frame_%06d.png` and `<frames_dir>/audio.wav` into `out_video` via an
/// external `ffmpeg` subprocess.
pub fn mux_with_ffmpeg(frames_dir: &Path, fps: u32, out_video: &Path) -> Result<(), String> {
    if find_ffmpeg().is_none() {
        return Err(
            "system `ffmpeg` not found on PATH; pass a directory to `--out DIR` to export PNG frames + WAV without ffmpeg"
                .to_string(),
        );
    }
    if let Some(parent) = out_video.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let ext = out_video.extension().and_then(|e| e.to_str()).unwrap_or("mp4").to_ascii_lowercase();
    let frame_pattern = frames_dir.join("frame_%06d.png");
    let wav_path = frames_dir.join("audio.wav");

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-framerate"])
        .arg(fps.to_string())
        .arg("-i")
        .arg(&frame_pattern)
        .arg("-i")
        .arg(&wav_path)
        .args(["-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2"]);

    match ext.as_str() {
        "webm" => {
            cmd.args([
                "-c:v",
                "libvpx-vp9",
                "-crf",
                "30",
                "-b:v",
                "0",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "libopus",
                "-b:a",
                "160k",
            ]);
        }
        "mkv" => {
            cmd.args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "18", "-preset", "medium", "-c:a", "flac"]);
        }
        _ => {
            cmd.args([
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-crf",
                "18",
                "-preset",
                "medium",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart",
            ]);
        }
    }
    cmd.arg("-shortest").arg(out_video);

    let output = cmd.output().map_err(|e| format!("failed to invoke ffmpeg: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("ffmpeg mux failed ({}): {stderr}", output.status));
    }
    Ok(())
}

/// Renders a deterministic offline clip (PNG frames + 48 kHz stereo WAV + optional video mux).
pub fn render_clip(
    game_dir: Option<&Path>,
    replay: &Replay,
    catalog: Catalog,
    map: &MapContext,
    cfg: &ClipRenderConfig,
) -> Result<ClipRenderReport, String> {
    let t_start = std::time::Instant::now();

    if cfg.width == 0 || cfg.height == 0 {
        return Err("clip render dimensions must be non-zero".to_string());
    }
    if !(1..=120).contains(&cfg.fps) {
        return Err(format!("clip fps {} outside 1..=120", cfg.fps));
    }
    if cfg.to_ms <= cfg.from_ms {
        return Err(format!("clip --to ({} ms) must be greater than --from ({} ms)", cfg.to_ms, cfg.from_ms));
    }

    replay.header.check_rules("this replay")?;
    crate::mods::check_match(&replay.header.mods, &catalog.mods, "this replay")?;

    let from_tick = (cfg.from_ms * TICK_HZ) / 1000;
    let to_tick = (cfg.to_ms * TICK_HZ).div_ceil(1000);
    if from_tick >= replay.final_tick {
        return Err(format!(
            "clip --from ({:.1}s / tick {from_tick}) is at or past end of replay ({:.1}s / tick {})",
            cfg.from_ms as f64 / 1000.0,
            replay.final_tick as f64 / TICK_HZ as f64,
            replay.final_tick
        ));
    }

    // Decide output directory vs video file target and check ffmpeg availability up front.
    let direct_video = is_video_path(&cfg.out_path);
    let video_target = if direct_video { Some(cfg.out_path.clone()) } else { cfg.mux_video.clone() };
    if video_target.is_some() && find_ffmpeg().is_none() {
        return Err(
            "system `ffmpeg` not found on PATH; pass a directory to `--out DIR` to export PNG frames + WAV without ffmpeg"
                .to_string(),
        );
    }

    let (frames_dir, temp_staging) = if direct_video {
        let stem = cfg.out_path.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("clip");
        let parent = cfg.out_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let dir = parent.join(format!(".{stem}_frames_{}", std::process::id()));
        (dir, !cfg.keep_frames)
    } else {
        (cfg.out_path.clone(), false)
    };
    let need_disk_frames = cfg.write_pngs || video_target.is_some();
    if need_disk_frames || !temp_staging {
        fs::create_dir_all(&frames_dir).map_err(|e| format!("failed to create {}: {e}", frames_dir.display()))?;
    }

    // Optional fast pre-scan of combat deaths for `follow-fight` / auto-focused cameras.
    let clip_deaths = if needs_death_prescan(&cfg.camera) {
        prescan_clip_deaths(replay, catalog.clone(), map, from_tick, to_tick.min(replay.final_tick), cfg.threads)?
    } else {
        Vec::new()
    };

    // Pin UI clock deterministically for the duration of the clip render.
    let from_secs = cfg.from_ms as f64 / 1000.0;
    let _ui_guard = FixedUiClockGuard::pin(from_secs as f32);

    // Prepare unit meshes and fresh deterministic render/VFX state.
    // A fresh cache per clip: no render history or particle state carries over between renders.
    let meshes = UnitMeshCache::load(game_dir, &catalog);

    // Build replay world + PlaySession.
    let mut world = replay.header.build_world(catalog, map, "clip")?;
    if cfg.threads > 1 {
        world.set_worker_pool(Some(Arc::new(WorkerPool::new(cfg.threads))));
    }
    let mut session = PlaySession::new_replay(world, replay.clone(), 1);
    session.caster.graphs = cfg.caster_graphs;
    session.caster.pip = false;
    session.selected.clear();
    session.paused = false;
    session.speed = 1;

    // Initialize GPU device, scene, and deterministic offscreen renderer.
    let aspect = cfg.width as f32 / cfg.height as f32;
    let mut camera = play::initial_army_camera(&session.world, &map.scmap, 0, aspect);
    camera.set_aspect(cfg.width, cfg.height);
    let (scene, minimap_img) = play::build_terrain_loaded_scene(game_dir, map, camera.clone());
    let clear_color = scene.clear_color;

    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no compatible Vulkan/GPU adapter found".to_string())?;
    let adapter_info = adapter.get_info();
    let adapter_name = format!("{} ({:?})", adapter_info.name, adapter_info.backend);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .map_err(|e| format!("failed to create GPU device: {e}"))?;

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let msaa4_ok = viewer::hdr_msaa4_supported(&adapter);
    let mut resources =
        GpuSceneResources::new(&device, &queue, &scene, format, cfg.width, cfg.height, msaa4_ok, &camera);
    resources.enable_deterministic_mode(&device);
    resources.set_fixed_time(Some(from_secs as f32));
    if let Some(ref mm) = minimap_img {
        resources.set_minimap_texture(&device, &queue, mm);
    }
    resources.set_dynamic_decal_textures(&device, &queue, &crate::scene::load_dynamic_decal_textures(game_dir));
    drop(scene);
    play::upload_hud_icons(game_dir, &device, &queue, &mut resources, &session, &meshes);
    let templates = play::upload_unit_templates(&device, &queue, &resources, &meshes);
    let tree_sites = resources.tree_sites();
    // Phase 219: tarmac pads follow the warm-up steps too (build starts, deaths).
    session.decals.borrow_mut().pads.set_rules(meshes.living.tarmac_rules());

    // Advance headless from tick 0 -> from_tick (with a short CPU-only VFX/interp warm-up right
    // before from_tick so frame 0 has live trails, animations, decals, and felled trees).
    let warmup_start = from_tick.saturating_sub(CLIP_WARMUP_TICKS);
    let mut cp_idx = 0usize;
    while session.world.tick() < from_tick && session.world.result().is_none() {
        let in_warmup = session.world.tick() >= warmup_start;
        if in_warmup {
            session.interp.borrow_mut().capture_before_step(&session.world);
        }
        session.step_sim();
        verify_checkpoint_at(replay, &session.world, &mut cp_idx)?;
        session.decals.borrow_mut().observe(&session.world);
        if !tree_sites.is_empty() {
            session.trees.borrow_mut().observe(&session.world, &tree_sites);
        }
        if in_warmup {
            session.interp.borrow_mut().set_alpha(1.0);
            if resources.water2_active() {
                session.wakes.borrow_mut().observe(&session.world, session.fog_viewer());
            }
            let alive: Vec<&crate::skirmish::Unit> = session.world.units().collect();
            let interp = session.interp.borrow();
            meshes.living.begin_frame(&session.world, &alive, &interp, &map.scmap, session.fog_viewer(), 1.0);
        }
    }

    let mut props_hidden = 0usize;
    let gone = session.world.props_gone();
    if !gone.is_empty() {
        resources.hide_reclaimed_props(&queue, gone);
        props_hidden = gone.len();
    }

    // Initialize camera controller at clip start so frame 0's audio listener and view are framed.
    let mut cam_ctrl = CameraController::new(cfg.camera.clone(), &map.scmap, &session.world, &clip_deaths, from_secs);
    cam_ctrl.update(&mut camera, &session, &map.scmap, from_secs, 0.0);

    // Initialize deterministic offline audio mixer (graceful silent WAV fallback when no FA sounds).
    let mut audio = GameAudio::offline_opt(game_dir);
    let audio_has_sound = audio.is_some();
    if let Some(ga) = audio.as_mut() {
        ga.set_map(&map.scmap);
        ga.prime(&mut session);
        ga.set_listener_from_camera(&camera);
    }

    // Frame render + synchronized audio loop.
    let duration_ms = cfg.to_ms - cfg.from_ms;
    let n_frames = ((u128::from(duration_ms) * u128::from(cfg.fps) + 500) / 1000).max(1) as u64;
    let dt_s = 1.0_f32 / cfg.fps as f32;
    let readback = OffscreenReadback::new(&device, cfg.width, cfg.height);
    let png_pool = need_disk_frames.then(|| PngWriterPool::new(cfg.threads.min(4), cfg.width, cfg.height));

    let mut frame_hashes = Vec::with_capacity(n_frames as usize);
    let mut all_frames_hasher = Sha256::new();
    let total_audio_samples = (n_frames * u64::from(OUTPUT_SAMPLE_RATE)) / u64::from(cfg.fps);
    let mut pcm_f32: Vec<f32> = Vec::with_capacity((total_audio_samples as usize + 1024) * 2);
    let mut rendered_audio_samples = 0u64;

    for frame_idx in 0..n_frames {
        let game_time_s = from_secs + (frame_idx as f64) / f64::from(cfg.fps);
        let tick_pos = game_time_s * TICK_HZ as f64;
        let base_tick = tick_pos.floor() as u64;
        let alpha = (tick_pos - base_tick as f64).clamp(0.0, 1.0) as f32;
        let needed_tick = base_tick.saturating_add(1).min(replay.final_tick);

        // Step sim strictly by game time.
        while session.world.tick() < needed_tick && session.world.result().is_none() {
            if let Some(ga) = audio.as_mut() {
                ga.before_step(&session);
            }
            session.interp.borrow_mut().capture_before_step(&session.world);
            session.step_sim();
            verify_checkpoint_at(replay, &session.world, &mut cp_idx)?;
            session.decals.borrow_mut().observe(&session.world);
            if !tree_sites.is_empty() {
                session.trees.borrow_mut().observe(&session.world, &tree_sites);
            }
            if resources.water2_active() {
                session.wakes.borrow_mut().observe(&session.world, session.fog_viewer());
            }
            if let Some(ga) = audio.as_mut() {
                ga.after_step(&mut session, &camera);
            }
        }

        if session.world.result().is_none() && session.world.tick() == base_tick.saturating_add(1) {
            session.interp.borrow_mut().set_alpha(alpha);
        } else {
            session.interp.borrow_mut().set_alpha(1.0);
            if session.world.result().is_some() || session.world.tick() >= replay.final_tick {
                session.interp.borrow_mut().advance_post_sim(dt_s);
            }
        }

        // Advance camera deterministically for this frame.
        cam_ctrl.update(&mut camera, &session, &map.scmap, game_time_s, dt_s);
        if let Some(ga) = audio.as_ref() {
            ga.set_listener_from_camera(&camera);
        }

        // Pin all render clocks to exact game time.
        crate::ui_parity::set_fixed_ui_clock(Some(game_time_s as f32));
        resources.set_fixed_time(Some(game_time_s as f32));
        resources.update_camera(&queue, &camera);

        let gone = session.world.props_gone();
        if gone.len() != props_hidden {
            resources.hide_reclaimed_props(&queue, gone);
            props_hidden = gone.len();
        }

        play::upload_frame_resources(
            &device,
            &mut resources,
            &templates,
            &session,
            map,
            &meshes,
            &camera,
            cfg.width,
            cfg.height,
        );
        if !cfg.hud {
            resources.set_hud(&device, &[], &[], &[], &[], &[], &[], &[], &[]);
            resources.set_hud_dots(&device, &[]);
            resources.set_hud_ttf(&device, &[], &[]);
            resources.set_hud_glyphs(&device, &[], &[]);
        }

        let pixels = readback.render_frame(&device, &queue, &mut resources, clear_color)?;
        let digest = crate::sha256::digest(&pixels);
        all_frames_hasher.update(&pixels);
        frame_hashes.push(sha256_hex(&digest));

        if let Some(ref pool) = png_pool {
            let png_path = frames_dir.join(format!("frame_{frame_idx:06}.png"));
            pool.enqueue(png_path, pixels)?;
        }

        // Mix exact synchronized audio slice for this video frame.
        let target_samples = ((frame_idx + 1) * u64::from(OUTPUT_SAMPLE_RATE)) / u64::from(cfg.fps);
        let chunk = target_samples.saturating_sub(rendered_audio_samples) as usize;
        rendered_audio_samples = target_samples;
        if chunk > 0 {
            if let Some(ga) = audio.as_ref() {
                pcm_f32.extend(ga.render_pcm(chunk));
            } else {
                pcm_f32.resize(pcm_f32.len() + chunk * 2, 0.0);
            }
        }
    }

    if let Some(pool) = png_pool {
        pool.finish()?;
    }

    // Encode deterministic 48 kHz 16-bit stereo WAV.
    let audio_stats = crate::audio_play::pcm_stats(&pcm_f32);
    let pcm16: Vec<i16> = pcm_f32.iter().map(|&v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16).collect();
    let wav_bytes = xact::wav_bytes_i16(OUTPUT_SAMPLE_RATE, 2, &pcm16);
    let audio_sha256 = sha256_hex(&crate::sha256::digest(&wav_bytes));
    let wav_path = frames_dir.join("audio.wav");
    if need_disk_frames || !temp_staging {
        fs::write(&wav_path, &wav_bytes).map_err(|e| format!("failed to write {}: {e}", wav_path.display()))?;
    }

    // Optional external ffmpeg video muxing.
    let mut final_video: Option<PathBuf> = None;
    if let Some(ref vid) = video_target {
        mux_with_ffmpeg(&frames_dir, cfg.fps, vid)?;
        final_video = Some(vid.clone());
    }

    let frames_sha256 = sha256_hex(&all_frames_hasher.finish());
    let mut report = ClipRenderReport {
        map_id: replay.header.map_id.clone(),
        adapter: adapter_name,
        from_ms: cfg.from_ms,
        to_ms: cfg.to_ms,
        fps: cfg.fps,
        width: cfg.width,
        height: cfg.height,
        camera_spec: cfg.camera.to_spec(),
        hud: cfg.hud,
        frames: n_frames,
        frame_hashes,
        frames_sha256,
        audio_sha256,
        audio_has_sound,
        audio_seconds: audio_stats.seconds,
        audio_peak: audio_stats.peak,
        frames_dir: (!temp_staging).then(|| frames_dir.clone()),
        wav_path: (!temp_staging).then(|| wav_path.clone()),
        video_path: final_video,
        manifest_path: None,
        elapsed_ms: t_start.elapsed().as_secs_f64() * 1000.0,
    };

    if !temp_staging {
        let manifest_path = frames_dir.join("manifest.json");
        let manifest_json = report.manifest_json(cfg.clip_link.as_deref());
        fs::write(&manifest_path, manifest_json)
            .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;
        report.manifest_path = Some(manifest_path);
    } else {
        let _ = fs::remove_dir_all(&frames_dir);
    }

    Ok(report)
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
