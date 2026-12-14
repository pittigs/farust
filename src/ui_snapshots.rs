//! Phase 176: `farust ui-snapshots` — the snapshot regression suite for the menus and the HUD.
//!
//! Every menu state of the UI audit (each `ScreenId`, each Options tab, lobby and first-run
//! states, the F9 note box) and every in-match HUD state (`HUD/{Modern,Classic}/*`) is drawn
//! at three window sizes in two languages on the CPU rasteriser (no GPU, no FA install: the
//! game folder is always `/nonexistent`, so the 3x5 fallback font and the bundled Noto
//! subsets draw the text). Each frame is box-filtered down to a thumbnail [`THUMB_W`] px wide
//! and compared with the approved thumbnail in `docs/ui-snapshots/<lang>/<WxH>/<state>.png`
//! with the Phase 147 tolerance (mean channel difference < 6, < 5 % of pixels changed by more
//! than 16). `--write-approved` records a new approved set; `--check` fails on any state over
//! the tolerance, any missing approved file and (for a full run) any approved file no state
//! draws any more. Failures are written to `--out` as `<state>.now.png`, `<state>.approved.png`
//! and `<state>.diff.png`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::dds_decode::RgbaImage;

/// Window sizes of the suite (physical px).
pub const SIZES: [(u32, u32); 3] = [(1920, 1080), (2560, 1440), (1280, 800)];
/// Languages of the suite.
pub const LANGS: [&str; 2] = ["us", "de"];
/// Thumbnail width, px (height keeps the aspect ratio).
pub const THUMB_W: u32 = 480;
/// Thumbnails keep 32 levels per channel (error at most 4 of 255): the starfield backdrop
/// noise then compresses to about half the size.
pub const POSTERIZE_MASK: u8 = !7;
/// Phase 147 tolerance: mean absolute channel difference must stay below this.
pub const MAX_MEAN: f64 = 6.0;
/// Phase 147 tolerance: fraction of pixels changed by more than 16 in a channel.
pub const MAX_CHANGED: f64 = 0.05;
/// Default approved set.
pub const APPROVED_DIR: &str = "docs/ui-snapshots";

/// One drawn and shrunk state.
pub struct Shot {
    pub state: String,
    pub lang: String,
    pub size: (u32, u32),
    pub thumb: RgbaImage,
}

impl Shot {
    /// Path of this shot below an approved / output folder.
    pub fn rel_path(&self) -> PathBuf {
        PathBuf::from(&self.lang)
            .join(format!("{}x{}", self.size.0, self.size.1))
            .join(format!("{}.png", crate::ui_audit::file_safe(&self.state)))
    }
}

/// Box filter (area average) of `img` down to `tw` x `th`, colour posterized to 32 levels.
pub fn downscale(img: &RgbaImage, tw: u32, th: u32) -> RgbaImage {
    let (w, h) = (img.width as usize, img.height as usize);
    let (tw_u, th_u) = (tw as usize, th as usize);
    let mut out = Vec::with_capacity(tw_u * th_u * 4);
    for ty in 0..th_u {
        let y0 = ty * h / th_u;
        let y1 = ((ty + 1) * h / th_u).max(y0 + 1).min(h);
        for tx in 0..tw_u {
            let x0 = tx * w / tw_u;
            let x1 = ((tx + 1) * w / tw_u).max(x0 + 1).min(w);
            let mut acc = [0u32; 4];
            for y in y0..y1 {
                let row = &img.pixels[(y * w + x0) * 4..(y * w + x1) * 4];
                for px in row.as_chunks::<4>().0 {
                    for c in 0..4 {
                        acc[c] += u32::from(px[c]);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            for (c, a) in acc.into_iter().enumerate() {
                let v = ((a + n / 2) / n) as u8;
                out.push(if c == 3 { v } else { (v & POSTERIZE_MASK) | 4 });
            }
        }
    }
    RgbaImage { width: tw, height: th, pixels: out }
}

/// Thumbnail size for a window size and thumbnail width.
pub fn thumb_size(size: (u32, u32), tw: u32) -> (u32, u32) {
    let tw = tw.min(size.0);
    (tw, ((u64::from(tw) * u64::from(size.1) + u64::from(size.0) / 2) / u64::from(size.0)) as u32)
}

/// Writes an opaque thumbnail as an RGB PNG (best compression: the approved set is in git).
pub fn save_rgb_png(img: &RgbaImage, out: &Path) -> Result<(), String> {
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let rgb: Vec<u8> = img.pixels.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let file = std::fs::File::create(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Best);
    enc.set_adaptive_filter(png::AdaptiveFilterType::Adaptive);
    enc.write_header().and_then(|mut w| w.write_image_data(&rgb)).map_err(|e| format!("png write error: {e}"))
}

/// Draws every wanted state (`only`: state ids or prefixes, empty = all) and hands each
/// thumbnail to `each`. The FA install is never read.
pub fn draw_all(
    thumb_w: u32,
    only: &[String],
    langs: &[String],
    sizes: &[(u32, u32)],
    each: &mut dyn FnMut(Shot),
) -> Result<usize, String> {
    draw_all_in(Path::new("/nonexistent"), Some(thumb_w), only, langs, sizes, each)
}

/// [`draw_all`] with the game folder `game_dir`; `thumb_w: None` hands over the full frame
/// (`--review`, never compared or approved).
pub fn draw_all_in(
    game_dir: &Path,
    thumb_w: Option<u32>,
    only: &[String],
    langs: &[String],
    sizes: &[(u32, u32)],
    each: &mut dyn FnMut(Shot),
) -> Result<usize, String> {
    let game_dir = game_dir.to_path_buf();
    let mut n = 0usize;
    let mut shoot = |state: String, lang: String, size: (u32, u32), img: RgbaImage| {
        let thumb = match thumb_w {
            Some(w) => {
                let (tw, th) = thumb_size(size, w);
                downscale(&img, tw, th)
            }
            None => img,
        };
        each(Shot { state, lang, size, thumb });
        n += 1;
    };
    crate::menu::audit_states(&game_dir, only, langs, sizes, &mut |st| {
        if st.id.starts_with("Pad/") {
            return;
        }
        let img = crate::ui_audit::rasterize(&st.batches, st.fonts, st.images, st.size.0, st.size.1);
        shoot(st.id, st.lang, st.size, img);
    })?;
    crate::ui_audit::hud_audit_states(&game_dir, only, langs, sizes, &mut |st| {
        if st.id.contains("/Pad") {
            return;
        }
        let img = crate::ui_audit::rasterize(&st.batches, st.fonts, st.images, st.size.0, st.size.1);
        shoot(st.id, st.lang, st.size, img);
    })?;
    Ok(n)
}

/// Visual diff: the approved image dimmed, changed pixels in magenta.
fn diff_image(a: &RgbaImage, b: &RgbaImage) -> RgbaImage {
    let mut px = Vec::with_capacity(a.pixels.len());
    for (x, y) in a.pixels.as_chunks::<4>().0.iter().zip(b.pixels.as_chunks::<4>().0) {
        let changed = (0..3).any(|c| (i32::from(x[c]) - i32::from(y[c])).unsigned_abs() > 16);
        if changed {
            px.extend_from_slice(&[255, 0, 255, 255]);
        } else {
            px.extend_from_slice(&[y[0] / 3, y[1] / 3, y[2] / 3, 255]);
        }
    }
    RgbaImage { width: a.width, height: a.height, pixels: px }
}

/// Every approved PNG below `dir` (relative paths).
fn approved_files(dir: &Path) -> BTreeSet<PathBuf> {
    fn walk(root: &Path, d: &Path, out: &mut BTreeSet<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(root, &p, out);
            } else if p.extension().is_some_and(|x| x == "png")
                && let Ok(rel) = p.strip_prefix(root)
            {
                out.insert(rel.to_path_buf());
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, dir, &mut out);
    out
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].as_str())
}

/// `farust ui-snapshots --check|--write-approved [--dir DIR] [--out DIR] [--screens ID,..]
/// [--lang us,de] [--size WxH,..] [--width PX]`.
pub fn cmd_ui_snapshots(args: &[String]) -> Result<(), String> {
    // Same fixed per-user folders as `ui-audit` (screens show them).
    // SAFETY: set before any thread of this command starts; the CLI reads it on this thread.
    unsafe {
        std::env::set_var("XDG_DATA_HOME", "/home/player/.local/share");
        std::env::set_var("XDG_CONFIG_HOME", "/home/player/.config");
        std::env::set_var("FA_PATH", "/nonexistent");
    }
    let write = args.iter().any(|a| a == "--write-approved");
    let check = args.iter().any(|a| a == "--check");
    let review = flag(args, "--review").map(PathBuf::from);
    if usize::from(write) + usize::from(check) + usize::from(review.is_some()) != 1 {
        return Err("usage: farust ui-snapshots --check|--write-approved|--review DIR [--game-dir DIR] [--dir DIR] [--out DIR] [--screens ID,..] [--lang us,de] [--size WxH,..] [--width PX]".into());
    }
    let dir = PathBuf::from(flag(args, "--dir").unwrap_or(APPROVED_DIR));
    let out = PathBuf::from(flag(args, "--out").unwrap_or("target/ui-snapshots"));
    let only: Vec<String> = flag(args, "--screens")
        .map(|s| s.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    let langs: Vec<String> = flag(args, "--lang")
        .map(|s| s.split(',').map(|l| crate::loc::normalize_lang(l.trim())).collect())
        .unwrap_or_else(|| LANGS.iter().map(|s| s.to_string()).collect());
    let sizes: Vec<(u32, u32)> = match flag(args, "--size") {
        Some(s) => s
            .split(',')
            .map(|p| {
                let (w, h) = p.trim().split_once('x').ok_or_else(|| format!("invalid --size '{p}' (use WxH)"))?;
                Ok((
                    w.parse().map_err(|_| format!("invalid --size '{p}'"))?,
                    h.parse().map_err(|_| format!("invalid --size '{p}'"))?,
                ))
            })
            .collect::<Result<_, String>>()?,
        None => SIZES.to_vec(),
    };
    // `--width N`: review copies at another width (never into the approved set's default).
    let thumb_w: u32 = match flag(args, "--width") {
        Some(v) => v.parse().map_err(|_| format!("invalid --width '{v}'"))?,
        None => THUMB_W,
    };
    if let Some(review) = review {
        return review_stills(&review, flag(args, "--game-dir"), &only, &langs, &sizes);
    }
    let full =
        only.is_empty() && flag(args, "--lang").is_none() && flag(args, "--size").is_none() && thumb_w == THUMB_W;
    let t0 = std::time::Instant::now();
    let mut drawn: BTreeSet<PathBuf> = BTreeSet::new();
    let mut failures: Vec<String> = Vec::new();
    let mut err: Option<String> = None;
    let mut worst = (0.0f64, 0.0f64);
    if check {
        let _ = std::fs::remove_dir_all(&out);
    }
    let n = draw_all(thumb_w, &only, &langs, &sizes, &mut |shot| {
        let rel = shot.rel_path();
        if !drawn.insert(rel.clone()) {
            err.get_or_insert(format!("two states share the file name {}", rel.display()));
            return;
        }
        if write {
            if let Err(e) = save_rgb_png(&shot.thumb, &dir.join(&rel)) {
                err.get_or_insert(e);
            }
            return;
        }
        let ap = dir.join(&rel);
        let verdict = if !ap.exists() {
            Err("no approved snapshot".to_string())
        } else {
            match crate::playtest::decode_png(&ap) {
                Ok((w, h, px)) => {
                    let approved = RgbaImage { width: w, height: h, pixels: px };
                    match crate::playtest::compare_rgba(
                        w,
                        h,
                        &approved.pixels,
                        shot.thumb.width,
                        shot.thumb.height,
                        &shot.thumb.pixels,
                    ) {
                        Ok(d) => {
                            worst.0 = worst.0.max(d.mean_abs);
                            worst.1 = worst.1.max(d.frac_changed);
                            if d.mean_abs < MAX_MEAN && d.frac_changed < MAX_CHANGED {
                                Ok(())
                            } else {
                                let stem = out.join(rel.with_extension(""));
                                let _ = save_rgb_png(&shot.thumb, &stem.with_extension("now.png"));
                                let _ = save_rgb_png(&approved, &stem.with_extension("approved.png"));
                                let _ =
                                    save_rgb_png(&diff_image(&shot.thumb, &approved), &stem.with_extension("diff.png"));
                                Err(format!(
                                    "mean {:.2} (max {MAX_MEAN}), {:.2} % changed (max {:.0} %)",
                                    d.mean_abs,
                                    d.frac_changed * 100.0,
                                    MAX_CHANGED * 100.0
                                ))
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
                Err(e) => Err(e),
            }
        };
        if let Err(why) = verdict {
            let _ = save_rgb_png(&shot.thumb, &out.join(&rel).with_extension("now.png"));
            failures.push(format!("{} [{}] {}x{}: {why}", shot.state, shot.lang, shot.size.0, shot.size.1));
        }
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    let on_disk = approved_files(&dir);
    let stale: Vec<&PathBuf> = if full { on_disk.difference(&drawn).collect() } else { Vec::new() };
    if write {
        if full {
            for s in &stale {
                std::fs::remove_file(dir.join(s)).map_err(|e| format!("cannot remove {}: {e}", s.display()))?;
            }
        }
        let bytes: u64 =
            approved_files(&dir).iter().filter_map(|p| std::fs::metadata(dir.join(p)).ok()).map(|m| m.len()).sum();
        println!(
            "ui-snapshots: {n} snapshots written to {} ({} removed, {:.1} MB in the set) in {:.1}s",
            dir.display(),
            if full { stale.len() } else { 0 },
            bytes as f64 / 1e6,
            t0.elapsed().as_secs_f32()
        );
        return Ok(());
    }
    for s in &stale {
        failures.push(format!("{}: approved snapshot no state draws any more", s.display()));
    }
    println!(
        "ui-snapshots: {n} snapshots checked against {} in {:.1}s (worst: mean {:.2}, {:.2} % changed)",
        dir.display(),
        t0.elapsed().as_secs_f32(),
        worst.0,
        worst.1 * 100.0
    );
    if failures.is_empty() {
        println!("ui-snapshots: all within the Phase 147 tolerance");
        Ok(())
    } else {
        Err(format!(
            "ui-snapshots: {} snapshot(s) off the approved set (images in {}; approve a deliberate change with --write-approved):\n  {}",
            failures.len(),
            out.display(),
            failures.join("\n  ")
        ))
    }
}

/// `--review DIR`: full-size, lossless stills of the wanted states for a review (evidence for
/// a look change), drawn with `game_dir` (default: no FA install, like the approved set).
fn review_stills(
    out: &Path,
    game_dir: Option<&str>,
    only: &[String],
    langs: &[String],
    sizes: &[(u32, u32)],
) -> Result<(), String> {
    let gd = PathBuf::from(game_dir.unwrap_or("/nonexistent"));
    let mut err: Option<String> = None;
    let n = draw_all_in(&gd, None, only, langs, sizes, &mut |shot| {
        if let Err(e) = save_rgb_png(&shot.thumb, &out.join(shot.rel_path())) {
            err.get_or_insert(e);
        }
    })?;
    if let Some(e) = err {
        return Err(e);
    }
    println!("ui-snapshots: {n} review stills written to {} (game folder {})", out.display(), gd.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_averages_boxes() {
        let mut px = Vec::new();
        for y in 0..4u8 {
            for x in 0..4u8 {
                let v = if (x / 2 + y / 2) % 2 == 0 { 0 } else { 200 };
                px.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let img = RgbaImage { width: 4, height: 4, pixels: px };
        let t = downscale(&img, 2, 2);
        assert_eq!(t.pixels, vec![4, 4, 4, 255, 204, 204, 204, 255, 204, 204, 204, 255, 4, 4, 4, 255]);
        assert_eq!(thumb_size((1920, 1080), THUMB_W), (480, 270));
        assert_eq!(thumb_size((1280, 800), THUMB_W), (480, 300));
        assert_eq!(thumb_size((2560, 1440), THUMB_W), (480, 270));
    }

    #[test]
    fn suite_draws_the_same_pixels_twice() {
        let only = vec!["Main".to_string(), "HUD/Modern/Match".to_string()];
        let langs = vec!["de".to_string()];
        let mut a: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        draw_all(THUMB_W, &only, &langs, &[(1280, 800)], &mut |s| a.push((s.rel_path(), s.thumb.pixels))).unwrap();
        let mut b: Vec<(PathBuf, Vec<u8>)> = Vec::new();
        draw_all(THUMB_W, &only, &langs, &[(1280, 800)], &mut |s| b.push((s.rel_path(), s.thumb.pixels))).unwrap();
        assert!(a.iter().any(|(p, _)| p.ends_with("Main.png")));
        assert!(a.iter().any(|(p, _)| p.ends_with("HUD_Modern_Match.png")));
        assert_eq!(a.len(), b.len());
        for ((pa, xa), (pb, xb)) in a.iter().zip(&b) {
            assert_eq!(pa, pb);
            assert!(xa == xb, "{} differs between two draws", pa.display());
        }
    }
}
