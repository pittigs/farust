//! Phase 109: Clips & video export.
//!
//! - [`highlights`]: deterministic replay highlight finder (big fights by mass destroyed per
//!   window, experimental deaths, ACU deaths) — `farust highlights <REPLAY>`.
//! - [`camera_script`]: deterministic offline camera modes (`follow-fight`, `fixed`, `orbit`,
//!   `follow:<ID|acu:A>`, smoothstepped `script:...` keyframes).
//! - [`link`]: shareable replay-vault clip links (`farust://clip/<ID>?from=...&to=...&cam=...`)
//!   and persistent vault clip store (`clips.farust-clips`).
//! - [`render`]: deterministic fixed-frame-rate offline replay renderer (PNG frame sequence +
//!   synchronized 48 kHz stereo WAV + optional external `ffmpeg` video muxing) — `farust clip ...`.

pub mod camera_script;
pub mod highlights;
pub mod link;
pub mod render;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::achievements::load_for_replay;
use crate::clip::camera_script::CameraScript;
use crate::clip::highlights::{HighlightOptions, find_highlights, format_highlights_json, format_highlights_text};
use crate::clip::link::{ClipLink, ClipStore, ReplayRef, replay_ref_for_file};
use crate::clip::render::{ClipRenderConfig, render_clip};
use crate::jobs;
use crate::rendezvous;
use crate::replay::{Replay, read_record_file};
use crate::sim::TICK_HZ;
use crate::vault::{self, VaultIndex};

/// Parses a clip timestamp into integer milliseconds.
///
/// Accepts:
/// - decimal seconds (`"120"`, `"45.5"`, `"90s"`)
/// - `mm:ss[.fff]` or `hh:mm:ss[.fff]` (`"2:00"`, `"01:30.5"`, `"1:05:10"`)
/// - explicit simulation ticks with a `t` suffix (`"1200t"` → 120 000 ms)
pub fn parse_time_ms(raw: &str) -> Result<u64, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty timestamp".to_string());
    }
    if let Some(ticks_str) = s.strip_suffix('t').or_else(|| s.strip_suffix('T')) {
        let ticks: u64 = ticks_str.trim().parse().map_err(|_| format!("invalid tick timestamp '{raw}'"))?;
        return ticks.checked_mul(1000 / TICK_HZ).ok_or_else(|| format!("timestamp '{raw}' overflow"));
    }
    if s.contains(':') {
        let parts: Vec<&str> = s.split(':').collect();
        if parts.len() != 2 && parts.len() != 3 {
            return Err(format!("invalid timestamp '{raw}' (expected seconds or mm:ss[.fff])"));
        }
        let secs_f: f64 = parts.last().unwrap().parse().map_err(|_| format!("invalid seconds in timestamp '{raw}'"))?;
        if !secs_f.is_finite() || secs_f < 0.0 || secs_f >= 60.0 {
            return Err(format!("seconds out of range 0..60 in timestamp '{raw}'"));
        }
        let (h, m) = if parts.len() == 3 {
            let h: u64 = parts[0].parse().map_err(|_| format!("invalid hours in '{raw}'"))?;
            let m: u64 = parts[1].parse().map_err(|_| format!("invalid minutes in '{raw}'"))?;
            if m >= 60 {
                return Err(format!("minutes out of range 0..60 in '{raw}'"));
            }
            (h, m)
        } else {
            let m: u64 = parts[0].parse().map_err(|_| format!("invalid minutes in '{raw}'"))?;
            (0, m)
        };
        let base_s = h.checked_mul(3600).and_then(|v| v.checked_add(m.checked_mul(60)?)).ok_or("timestamp overflow")?;
        let ms = base_s
            .checked_mul(1000)
            .and_then(|v| v.checked_add((secs_f * 1000.0).round() as u64))
            .ok_or("timestamp overflow")?;
        return Ok(ms);
    }
    let clean = s.strip_suffix('s').or_else(|| s.strip_suffix('S')).unwrap_or(s).trim();
    let secs: f64 = clean.parse().map_err(|_| format!("invalid timestamp '{raw}'"))?;
    if !secs.is_finite() || secs < 0.0 || secs > 86_400.0 * 7.0 {
        return Err(format!("timestamp '{raw}' out of range"));
    }
    Ok((secs * 1000.0).round() as u64)
}

fn parse_size(raw: &str) -> Result<(u32, u32), String> {
    let (w, h) = raw
        .split_once('x')
        .or_else(|| raw.split_once('X'))
        .ok_or_else(|| format!("invalid --size '{raw}' (expected WxH, e.g. 1280x720)"))?;
    let w: u32 = w.trim().parse().map_err(|_| format!("invalid width in --size '{raw}'"))?;
    let h: u32 = h.trim().parse().map_err(|_| format!("invalid height in --size '{raw}'"))?;
    if w == 0 || h == 0 || w > 7680 || h > 4320 {
        return Err(format!("--size {w}x{h} outside 1..=7680 x 1..=4320"));
    }
    Ok((w, h))
}

// ---------------------------------------------------------------------------
// CLI: `farust highlights <REPLAY> [GAME_DIR] ...`
// ---------------------------------------------------------------------------

pub fn cmd_highlights(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust highlights <REPLAY> [GAME_DIR] [--top N] [--window SECS] [--min-mass M] [--threads N] [--links] [--vault DIR] [--json]";

    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);
    let json = has("--json");
    let emit_links = has("--links");
    let vault_dir = flag("--vault").map(PathBuf::from).unwrap_or_else(vault::default_vault_dir);

    let mut opts = HighlightOptions::default();
    if let Some(t) = flag("--top") {
        opts.top = t.parse().map_err(|_| format!("invalid --top '{t}'"))?;
    }
    if let Some(w) = flag("--window") {
        let secs: f64 = w.parse().map_err(|_| format!("invalid --window '{w}'"))?;
        if !secs.is_finite() || secs <= 0.0 || secs > 600.0 {
            return Err(format!("--window {secs} outside 0..=600 seconds"));
        }
        opts.window_ticks = ((secs * TICK_HZ as f64).round() as u64).max(1);
    }
    if let Some(m) = flag("--min-mass") {
        opts.min_mass = m.parse::<i64>().map_err(|_| format!("invalid --min-mass '{m}'"))?.max(1);
    }
    if let Some(th) = flag("--threads") {
        opts.threads = th.parse::<usize>().map_err(|_| format!("invalid --threads '{th}'"))?.max(1);
    }

    let mut pos = Vec::new();
    let mut i = 2usize;
    while i < args.len() {
        let a = &args[i];
        if matches!(a.as_str(), "--json" | "--links") {
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            i += 2;
            continue;
        }
        pos.push(a.as_str());
        i += 1;
    }

    let replay_arg = pos.first().copied().ok_or(USAGE)?;
    let replay_path = Path::new(replay_arg);
    let game_dir = pos.get(1).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);

    let rep = Replay::load(replay_path)?;
    if let Some(msg) = crate::legacy::refusal(replay_path, rep.header.rules) {
        return Err(msg);
    }
    let (catalog, map) = load_for_replay(&rep, &game_dir)?;
    let report = find_highlights(&rep, catalog, &map, &opts)?;

    let links: Option<Vec<String>> = if emit_links {
        let rref = replay_ref_for_file(replay_path, &vault_dir)?;
        Some(
            report
                .highlights
                .iter()
                .map(|h| {
                    ClipLink {
                        replay: rref.clone(),
                        from_ms: h.from_tick * (1000 / TICK_HZ),
                        to_ms: h.to_tick * (1000 / TICK_HZ),
                        camera: CameraScript::default(),
                        fps: Some(30),
                        title: Some(h.kind.label().to_string()),
                    }
                    .to_uri()
                })
                .collect(),
        )
    } else {
        None
    };

    if json {
        println!("{}", format_highlights_json(&report, links.as_deref()));
    } else {
        print!("{}", format_highlights_text(&report, replay_arg, links.as_deref()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// CLI: `farust clip ...`
// ---------------------------------------------------------------------------

pub fn cmd_clip(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage:\n  farust clip <REPLAY|CLIP_LINK> [GAME_DIR] --from T --to T [--fps 30] [--size WxH] [--camera follow-fight|fixed|orbit|follow:ID|follow:acu:A|script:...] [--no-hud] [--caster-graphs] [--keep-frames] [--mux FILE] [--threads N] [--vault DIR] [--rendezvous HOST:PORT] --out DIR|FILE\n  farust clip link <REPLAY> --from T --to T [--camera SPEC] [--fps N] [--title TEXT] [--vault DIR] [--upload [--rendezvous HOST:PORT]]\n  farust clip list [--vault DIR] [--replay FILE|CODE]";

    let Some(sub) = args.get(2).map(String::as_str) else {
        return Err(USAGE.to_string());
    };
    match sub {
        "link" => return cmd_clip_link(args),
        "list" => return cmd_clip_list(args),
        "--help" | "-h" | "help" => {
            println!("{USAGE}");
            return Ok(());
        }
        _ => {}
    }

    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);

    let mut pos = Vec::new();
    let mut i = 2usize;
    while i < args.len() {
        let a = &args[i];
        if matches!(a.as_str(), "--no-hud" | "--hud" | "--caster-graphs" | "--keep-frames" | "--json") {
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            i += 2;
            continue;
        }
        pos.push(a.as_str());
        i += 1;
    }

    let target = pos.first().copied().ok_or(USAGE)?;
    let game_dir = pos.get(1).map(PathBuf::from).unwrap_or_else(crate::scd::default_game_dir);
    let vault_dir = flag("--vault").map(PathBuf::from).unwrap_or_else(vault::default_vault_dir);
    let rv_addr = flag("--rendezvous").unwrap_or_else(|| crate::settings::effective_rendezvous(None));

    let (replay_path, parsed_link): (PathBuf, Option<ClipLink>) = if ClipLink::is_clip_uri(target) {
        let link = ClipLink::parse(target)?;
        let p = link.resolve_replay(&vault_dir, Some(&rv_addr), Duration::from_secs(15))?;
        (p, Some(link))
    } else {
        (PathBuf::from(target), None)
    };

    let from_ms = match flag("--from") {
        Some(s) => parse_time_ms(&s)?,
        None => parsed_link
            .as_ref()
            .map(|l| l.from_ms)
            .ok_or("missing required --from T (or pass a farust://clip/... link)")?,
    };
    let to_ms = match flag("--to") {
        Some(s) => parse_time_ms(&s)?,
        None => {
            parsed_link.as_ref().map(|l| l.to_ms).ok_or("missing required --to T (or pass a farust://clip/... link)")?
        }
    };
    let fps: u32 = match flag("--fps") {
        Some(s) => s.parse().map_err(|_| format!("invalid --fps '{s}'"))?,
        None => parsed_link.as_ref().and_then(|l| l.fps).unwrap_or(30),
    };
    let (width, height) = match flag("--size") {
        Some(s) => parse_size(&s)?,
        None => (1280, 720),
    };
    let camera = match flag("--camera") {
        Some(s) => CameraScript::parse(&s)?,
        None => parsed_link.as_ref().map(|l| l.camera.clone()).unwrap_or_default(),
    };
    let out_path = flag("--out").map(PathBuf::from).ok_or("missing required --out DIR|FILE")?;
    let mux_video = flag("--mux").map(PathBuf::from);
    let threads = flag("--threads")
        .map(|s| s.parse::<usize>().map_err(|_| format!("invalid --threads '{s}'")))
        .transpose()?
        .unwrap_or_else(jobs::default_thread_count)
        .max(1);

    let rep = Replay::load(&replay_path)?;
    if let Some(msg) = crate::legacy::refusal(&replay_path, rep.header.rules) {
        return Err(msg);
    }
    let (catalog, map) = load_for_replay(&rep, &game_dir)?;

    let clip_link = parsed_link.map(|l| l.to_uri()).or_else(|| {
        replay_ref_for_file(&replay_path, &vault_dir).ok().map(|replay| {
            ClipLink { replay, from_ms, to_ms, camera: camera.clone(), fps: Some(fps), title: None }.to_uri()
        })
    });

    let cfg = ClipRenderConfig {
        from_ms,
        to_ms,
        fps,
        width,
        height,
        camera,
        hud: !has("--no-hud"),
        caster_graphs: has("--caster-graphs"),
        out_path,
        mux_video,
        keep_frames: has("--keep-frames"),
        write_pngs: true,
        clip_link: clip_link.clone(),
        threads,
    };

    let report = render_clip(Some(&game_dir), &rep, catalog, &map, &cfg)?;

    if has("--json") {
        println!("{}", report.manifest_json(clip_link.as_deref()));
    } else {
        println!(
            "clip rendered: {} frames ({}x{} @ {} fps, {:.2}s..{:.2}s) on {} in {:.1}s",
            report.frames,
            report.width,
            report.height,
            report.fps,
            report.from_ms as f64 / 1000.0,
            report.to_ms as f64 / 1000.0,
            report.adapter,
            report.elapsed_ms / 1000.0,
        );
        println!("camera:        {}", report.camera_spec);
        println!("frames sha256: {}", report.frames_sha256);
        println!(
            "audio sha256:  {} ({:.2}s, peak {:.3}, {})",
            report.audio_sha256,
            report.audio_seconds,
            report.audio_peak,
            if report.audio_has_sound { "FA audio mix" } else { "silent fallback" }
        );
        if let Some(ref d) = report.frames_dir {
            println!("frames dir:    {}", d.display());
        }
        if let Some(ref w) = report.wav_path {
            println!("audio file:    {}", w.display());
        }
        if let Some(ref v) = report.video_path {
            println!("video file:    {}", v.display());
        }
        if let Some(ref l) = clip_link {
            println!("clip link:     {l}");
        }
    }
    Ok(())
}

fn cmd_clip_link(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: farust clip link <REPLAY> --from T --to T [--camera SPEC] [--fps N] [--title TEXT] [--vault DIR] [--upload [--rendezvous HOST:PORT]]";
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let has = |k: &str| args.iter().any(|a| a == k);

    let mut pos = Vec::new();
    let mut i = 3usize;
    while i < args.len() {
        let a = &args[i];
        if a == "--upload" {
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            i += 2;
            continue;
        }
        pos.push(a.as_str());
        i += 1;
    }

    let replay_path = Path::new(pos.first().copied().ok_or(USAGE)?);
    let from_ms = parse_time_ms(&flag("--from").ok_or("missing required --from T")?)?;
    let to_ms = parse_time_ms(&flag("--to").ok_or("missing required --to T")?)?;
    if to_ms <= from_ms {
        return Err(format!("--to ({to_ms} ms) must be greater than --from ({from_ms} ms)"));
    }
    let camera = match flag("--camera") {
        Some(s) => CameraScript::parse(&s)?,
        None => CameraScript::default(),
    };
    let fps: Option<u32> = flag("--fps")
        .map(|s| {
            let v: u32 = s.parse().map_err(|_| format!("invalid --fps '{s}'"))?;
            if !(1..=120).contains(&v) {
                return Err(format!("--fps {v} outside 1..=120"));
            }
            Ok(v)
        })
        .transpose()?;
    let title = flag("--title");
    let vault_dir = flag("--vault").map(PathBuf::from).unwrap_or_else(vault::default_vault_dir);

    // Validate the replay file before creating or uploading a link.
    let bytes = read_record_file(replay_path)?;
    let _rep = Replay::from_bytes(&bytes)?;

    let replay_ref = if has("--upload") {
        let rv_addr = flag("--rendezvous").unwrap_or_else(|| crate::settings::effective_rendezvous(None));
        let up = rendezvous::upload_replay(&rv_addr, &bytes, Duration::from_secs(15))?;
        if let Some(fname) = replay_path.file_name().and_then(|s| s.to_str()) {
            let mut idx = VaultIndex::load_or_empty(&vault_dir);
            if idx.set_share_code(fname, &up.code) {
                let _ = idx.save(&vault_dir);
            }
        }
        ReplayRef::ShareCode(up.code)
    } else {
        replay_ref_for_file(replay_path, &vault_dir)?
    };

    let link = ClipLink { replay: replay_ref, from_ms, to_ms, camera, fps, title };
    let uri = link.to_uri();

    let mut store = ClipStore::load_or_empty(&vault_dir);
    let added = store.add(link);
    store.save(&vault_dir)?;

    println!("{uri}");
    eprintln!(
        "{} in replay vault ({})",
        if added { "saved clip link" } else { "clip link already saved" },
        vault_dir.join(link::CLIPS_FILE).display()
    );
    Ok(())
}

fn cmd_clip_list(args: &[String]) -> Result<(), String> {
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    let vault_dir = flag("--vault").map(PathBuf::from).unwrap_or_else(vault::default_vault_dir);
    let filter_ref = match flag("--replay") {
        Some(r) => {
            let p = Path::new(&r);
            if p.is_file() { Some(replay_ref_for_file(p, &vault_dir)?) } else { Some(ReplayRef::parse(&r)?) }
        }
        None => None,
    };

    let store = ClipStore::load_or_empty(&vault_dir);
    let shown: Vec<&ClipLink> =
        store.clips.iter().filter(|c| filter_ref.as_ref().is_none_or(|f| &c.replay == f)).collect();
    if shown.is_empty() {
        println!("No saved clip links in vault ({}).", vault_dir.display());
        return Ok(());
    }
    println!("Saved clip links ({} in {}):", shown.len(), vault_dir.display());
    for (i, c) in shown.iter().enumerate() {
        let title = c.title.as_deref().unwrap_or("-");
        println!(
            "  {:>2}. {}  [{:.1}s..{:.1}s, {:.1}s]  {}",
            i + 1,
            c.to_uri(),
            c.start_secs(),
            c.end_secs(),
            c.duration_secs(),
            title
        );
    }
    Ok(())
}
