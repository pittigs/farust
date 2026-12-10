//! Phase 169: Frontier Rift menu backdrops (replacing the original game's front-end art).
//!
//! Until Phase 169 the menu drew `textures/ui/common/scx_menu/campaign-select/bg.dds` from the
//! FA install: the original game's three faction banners under the Frontier Rift name. The
//! menu now draws its own scenes, chosen with `menu_backdrop` (Options → Interface):
//!
//! - **horizon** (default, the most neutral): the logo's scene (Phase 166) — a planet's edge
//!   with a gold rim and the rift of light rising from it, under a field of stars;
//! - **emblems**: the same horizon, dimmed, with the seven factions' emblems in an arc
//!   (generated sigils in each faction's colour; the content pipeline has unit icons only);
//! - **battle**: a frame of the newest local replay rendered by the engine
//!   ([`start_battle_render`]: the Phase 109 clip renderer, cached as a PNG), drifting slowly;
//!   low-end mode, no replay, no game data or a failed render show a painted still
//!   ([`battle_still`]).
//!
//! The scenes are painted on the CPU once per process at [`W`]×[`H`] (cover-scaled to the
//! window) and need no files. Sub-screens draw the horizon under their darker chrome.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc;

use crate::dds_decode::RgbaImage;
use crate::settings::MenuBackdrop;

/// Size the scenes are painted at (16:9; cover-scaled).
pub const W: u32 = 960;
pub const H: u32 = 540;

/// Image-store keys (the horizon is also every sub-screen's `bg`).
pub const KEY_HORIZON: &str = "bg";
pub const KEY_EMBLEMS: &str = "fr_bg_emblems";
pub const KEY_BATTLE_STILL: &str = "fr_bg_battle_still";
pub const KEY_BATTLE: &str = "fr_bg_battle";

/// The image key a backdrop draws (`battle_ready` = the engine render is loaded).
pub fn key_for(b: MenuBackdrop, battle_ready: bool) -> &'static str {
    match b {
        MenuBackdrop::Horizon => KEY_HORIZON,
        MenuBackdrop::Emblems => KEY_EMBLEMS,
        MenuBackdrop::Battle if battle_ready => KEY_BATTLE,
        MenuBackdrop::Battle => KEY_BATTLE_STILL,
    }
}

type Rgb = [f32; 3];

fn hex(v: u32) -> Rgb {
    [((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0]
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn add(a: Rgb, b: Rgb, k: f32) -> Rgb {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k]
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Small deterministic hash (stars, noise).
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

fn rnd(i: u32, salt: u32) -> f32 {
    (hash(i.wrapping_mul(2654435761).wrapping_add(salt)) & 0xffff) as f32 / 65535.0
}

/// Value noise in `0..1` on a `cell`-pixel grid.
fn noise(x: f32, y: f32, cell: f32, salt: u32) -> f32 {
    let (fx, fy) = (x / cell, y / cell);
    let (ix, iy) = (fx.floor() as i32, fy.floor() as i32);
    let (tx, ty) = (smooth(0.0, 1.0, fx - ix as f32), smooth(0.0, 1.0, fy - iy as f32));
    let v = |a: i32, b: i32| rnd((a as u32).wrapping_mul(73_856_093) ^ (b as u32).wrapping_mul(19_349_663), salt);
    let top = v(ix, iy) + (v(ix + 1, iy) - v(ix, iy)) * tx;
    let bot = v(ix, iy + 1) + (v(ix + 1, iy + 1) - v(ix, iy + 1)) * tx;
    top + (bot - top) * ty
}

struct Canvas {
    px: Vec<Rgb>,
}

impl Canvas {
    fn new() -> Self {
        Self { px: vec![[0.0; 3]; (W * H) as usize] }
    }

    fn at(&mut self, x: i32, y: i32) -> Option<&mut Rgb> {
        (x >= 0 && y >= 0 && (x as u32) < W && (y as u32) < H).then(|| &mut self.px[(y as u32 * W + x as u32) as usize])
    }

    /// Soft additive dot.
    fn glow(&mut self, cx: f32, cy: f32, r: f32, col: Rgb, k: f32) {
        let ext = (r * 3.0).ceil() as i32;
        for dy in -ext..=ext {
            for dx in -ext..=ext {
                let (x, y) = (cx as i32 + dx, cy as i32 + dy);
                let d2 = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)) / (r * r);
                if let Some(p) = self.at(x, y) {
                    *p = add(*p, col, k * (-d2).exp());
                }
            }
        }
    }

    fn into_image(self) -> RgbaImage {
        let mut pixels = Vec::with_capacity((W * H * 4) as usize);
        for p in self.px {
            for c in p {
                // The colours are sRGB values already; a soft shoulder keeps glows from clipping.
                let v = if c <= 0.8 { c } else { 0.8 + 0.2 * (1.0 - (-(c - 0.8) * 5.0).exp()) };
                let v = v.clamp(0.0, 1.0);
                pixels.push((v * 255.0 + 0.5) as u8);
            }
            pixels.push(255);
        }
        RgbaImage { width: W, height: H, pixels }
    }
}

/// Where the rift rises (fraction of the width): between the menu column and the side panel.
const RIFT_X: f32 = 0.585;
/// Horizon height at the rift (fraction of the height).
const HORIZON_Y: f32 = 0.66;
/// Planet radius in pixels (a gentle curve across the width).
const PLANET_R: f32 = 2600.0;

/// Paints the horizon scene into `cv` (`dim` scales the rift and rim, `stars` on / off).
fn paint_horizon(cv: &mut Canvas, dim: f32) {
    let sky_top = hex(0x070a10);
    let sky_low = hex(0x161d29);
    let warm = hex(0x3a2416);
    let rim = hex(0xffb347);
    let beam_hot = hex(0xfff6d8);
    let beam = hex(0xff5a1f);
    let ground_hi = hex(0x34404d);
    let ground_lo = hex(0x0b1018);
    let (wf, hf) = (W as f32, H as f32);
    let (rx, hy) = (wf * RIFT_X, hf * HORIZON_Y);
    let (pcx, pcy) = (rx, hy + PLANET_R);
    for y in 0..H {
        for x in 0..W {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = ((fx - pcx).powi(2) + (fy - pcy).powi(2)).sqrt() - PLANET_R;
            let mut c;
            if d > 0.0 {
                // Sky: dark at the top, a little lighter and warmer towards the horizon.
                c = mix(sky_top, sky_low, smooth(0.0, hy, fy));
                c = mix(c, warm, 0.55 * (-(d / 90.0)).exp() * (-((fx - rx).abs() / 420.0)).exp());
                // Faint haze bands.
                c = add(c, sky_low, 0.25 * noise(fx, fy * 2.5, 140.0, 7) * smooth(hy * 0.2, hy, fy));
                // Atmosphere glow above the rim.
                c = add(c, rim, dim * 0.55 * (-(d / 7.0)).exp());
                c = add(c, rim, dim * 0.10 * (-(d / 55.0)).exp());
            } else {
                // Planet: lit along the rim, darker further down, some surface texture.
                let depth = -d;
                c = mix(ground_hi, ground_lo, smooth(0.0, 170.0, depth));
                let tex = noise(fx, fy * 3.0, 38.0, 11) * 0.5 + noise(fx, fy * 2.0, 9.0, 13) * 0.5;
                c = mix(c, ground_lo, 0.35 * tex);
                c = add(c, rim, dim * 0.9 * (-(depth / 2.2)).exp());
                // The crack under the rift.
                let wob = (noise(0.0, fy, 18.0, 17) - 0.5) * 14.0;
                let crack = (-((fx - rx - wob).abs() / (1.2 + depth * 0.012))).exp() * (-(depth / 120.0)).exp();
                c = add(c, beam, dim * 0.7 * crack);
            }
            // The rift: a narrow beam rising from the horizon, white-hot at its core.
            if fy < hy + 2.0 {
                let up = (hy - fy).max(0.0);
                let width = 2.0 + up * 0.012;
                let fade = (-(up / (hf * 0.32))).exp();
                let k = (-((fx - rx).abs() / width)).exp() * fade;
                c = add(c, beam, dim * 1.6 * k);
                c = add(c, beam_hot, dim * 1.4 * (-((fx - rx).abs() / (width * 0.35))).exp() * fade);
                c = add(c, beam, dim * 0.12 * (-((fx - rx).abs() / 60.0)).exp() * fade);
            }
            cv.px[(y * W + x) as usize] = c;
        }
    }
    // Stars (none near the beam, fewer near the horizon).
    let white = hex(0xcfd8e3);
    for i in 0..900u32 {
        let (sx, sy) = (rnd(i, 1) * wf, rnd(i, 2) * hy * 0.95);
        let dist = ((sx - pcx).powi(2) + (sy - pcy).powi(2)).sqrt() - PLANET_R;
        if dist < 12.0 || (sx - rx).abs() < 14.0 {
            continue;
        }
        let b = rnd(i, 3).powf(3.0) * (1.0 - smooth(hy * 0.55, hy, sy) * 0.8);
        let tint = mix(white, rim, rnd(i, 4) * 0.3);
        if b > 0.75 {
            cv.glow(sx, sy, 1.1, tint, b * 1.4);
        } else if let Some(p) = cv.at(sx as i32, sy as i32) {
            *p = add(*p, tint, b * 0.9 + 0.05);
        }
    }
}

/// The horizon scene (default backdrop; sub-screens draw it under their chrome).
pub fn horizon() -> RgbaImage {
    static IMG: OnceLock<RgbaImage> = OnceLock::new();
    IMG.get_or_init(|| {
        let mut cv = Canvas::new();
        paint_horizon(&mut cv, 1.0);
        cv.into_image()
    })
    .clone()
}

/// `(faction key, colour)` of the seven factions, in lobby order.
pub const FACTION_COLOURS: [(&str, u32); 7] = [
    ("uef", 0x3d7bdc),
    ("aeon", 0x5fd06a),
    ("cybran", 0xd8413a),
    ("seraphim", 0xf0d36a),
    ("bloom", 0x4fd8a0),
    ("lattice", 0x7fb8ff),
    ("rustborn", 0xd9822b),
];

/// Signed distance of sigil `i` at local point `(x, y)` (unit circle around the emblem centre;
/// negative inside the shape).
fn sigil(i: usize, x: f32, y: f32) -> f32 {
    let r = (x * x + y * y).sqrt();
    let a = y.atan2(x);
    match i {
        // UEF: chevron.
        0 => {
            let up = (x.abs() * 0.9 + y * 0.6) - 0.35;
            let cut = -(x.abs() * 0.9 + y * 0.6 - 0.05);
            up.max(cut).max(y.abs() - 0.55)
        }
        // Aeon: crescent.
        1 => (r - 0.55).max(-(((x - 0.22).powi(2) + (y + 0.08).powi(2)).sqrt() - 0.45)),
        // Cybran: three spokes.
        2 => {
            let q = std::f32::consts::FRAC_PI_2;
            let k = ((a - q) * 3.0 / std::f32::consts::TAU).round() * std::f32::consts::TAU / 3.0 + q;
            let (c, s) = (k.cos(), k.sin());
            let (px, py) = (x * c + y * s, -x * s + y * c);
            (py.abs() - 0.09).max(px - 0.6).max(-px - 0.1).min(r - 0.2)
        }
        // Seraphim: four-pointed star.
        3 => (x.abs().sqrt() + y.abs().sqrt()) - 0.85,
        // Bloom: six petals.
        4 => {
            let k = (a * 6.0 / std::f32::consts::TAU).round() * std::f32::consts::TAU / 6.0;
            let (px, py) = (x - 0.38 * k.cos(), y - 0.38 * k.sin());
            ((px * px + py * py).sqrt() - 0.17).min(r - 0.16)
        }
        // Lattice: hexagon outline.
        5 => {
            let hexd = |s: f32| {
                let (qx, qy) = (x.abs(), y.abs());
                (qx * 0.866 + qy * 0.5).max(qy) - s
            };
            hexd(0.58).max(-hexd(0.4)).min(hexd(0.16))
        }
        // Rustborn: cog.
        _ => {
            let teeth = 0.06 * (a * 8.0).cos().signum();
            (r - 0.5 - teeth).max(-(r - 0.2))
        }
    }
}

/// The emblems scene: the horizon, dimmed, with the factions' sigils in an arc.
pub fn emblems() -> RgbaImage {
    static IMG: OnceLock<RgbaImage> = OnceLock::new();
    IMG.get_or_init(|| {
        let mut cv = Canvas::new();
        paint_horizon(&mut cv, 0.55);
        for p in &mut cv.px {
            *p = [p[0] * 0.8, p[1] * 0.8, p[2] * 0.8];
        }
        let (wf, hf) = (W as f32, H as f32);
        // A shallow arc across the top right, beside the title (the menu panels sit below).
        let (cx, top) = (wf * 0.695, hf * 0.10);
        let n = FACTION_COLOURS.len();
        let size = 21.0;
        for (i, (_, col)) in FACTION_COLOURS.iter().enumerate() {
            let t = (i as f32 - (n - 1) as f32 * 0.5) / ((n - 1) as f32 * 0.5);
            let (ex, ey) = (cx + t * 225.0, top + t * t * 19.0);
            let col = hex(*col);
            let ext = (size * 1.6) as i32;
            for dy in -ext..=ext {
                for dx in -ext..=ext {
                    let (x, y) = (ex as i32 + dx, ey as i32 + dy);
                    let (lx, ly) = ((x as f32 + 0.5 - ex) / size, (y as f32 + 0.5 - ey) / size);
                    let r = (lx * lx + ly * ly).sqrt();
                    let Some(p) = cv.at(x, y) else { continue };
                    // Disc, ring, glow, then the sigil.
                    let disc = 1.0 - smooth(0.95, 1.0, r);
                    *p = mix(*p, hex(0x0b1018), disc * 0.85);
                    let ring = 1.0 - smooth(0.0, 0.06, (r - 0.95).abs());
                    *p = add(*p, col, ring * 0.9);
                    *p = add(*p, col, 0.18 * (-((r - 1.0).max(0.0) / 0.18)).exp() * (1.0 - disc));
                    let s = sigil(i, lx, -ly);
                    let ink = 1.0 - smooth(-0.02, 0.03, s);
                    *p = mix(*p, add(col, [0.2, 0.2, 0.2], 1.0), ink * disc);
                }
            }
        }
        cv.into_image()
    })
    .clone()
}

/// The battle still (low-end / no replay): dusk over a ridge line with artillery flashes and
/// tracer arcs, the rift far behind.
pub fn battle_still() -> RgbaImage {
    static IMG: OnceLock<RgbaImage> = OnceLock::new();
    IMG.get_or_init(|| {
        let mut cv = Canvas::new();
        let (wf, hf) = (W as f32, H as f32);
        let rx = wf * RIFT_X;
        let sky_top = hex(0x0a0e16);
        let dusk = hex(0x4a2a18);
        let ground = hex(0x10151c);
        let ridge =
            |x: f32| hf * 0.62 + (noise(x, 0.0, 120.0, 21) - 0.5) * 70.0 + (noise(x, 0.0, 30.0, 23) - 0.5) * 16.0;
        let near = |x: f32| hf * 0.78 + (noise(x, 5.0, 200.0, 25) - 0.5) * 60.0;
        for y in 0..H {
            for x in 0..W {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let mut c = mix(sky_top, dusk, smooth(hf * 0.1, hf * 0.62, fy) * 0.8);
                c = add(c, hex(0xff5a1f), 0.9 * (-((fx - rx).abs() / 2.5)).exp() * smooth(hf * 0.05, hf * 0.6, fy));
                c = add(c, hex(0xfff6d8), 0.6 * (-((fx - rx).abs() / 0.9)).exp() * smooth(hf * 0.05, hf * 0.6, fy));
                if fy > ridge(fx) {
                    let t = noise(fx, fy * 1.6, 30.0, 27);
                    c = mix(hex(0x1b222c), ground, 0.5 + 0.5 * t);
                }
                if fy > near(fx) {
                    c = mix(hex(0x0b0f14), hex(0x161c24), noise(fx, fy, 26.0, 29));
                }
                cv.px[(y * W + x) as usize] = c;
            }
        }
        // Flashes along the ridge and tracer arcs between them.
        let flash = hex(0xffb347);
        for i in 0..26u32 {
            let x = rnd(i, 31) * wf;
            let y = ridge(x) - 2.0 - rnd(i, 32) * 10.0;
            cv.glow(x, y, 2.0 + rnd(i, 33) * 5.0, flash, 0.8 + rnd(i, 34));
            cv.glow(x, y - 6.0, 14.0 + rnd(i, 35) * 16.0, hex(0xff5a1f), 0.10);
        }
        for i in 0..14u32 {
            let (x0, x1) = (rnd(i, 41) * wf, rnd(i, 42) * wf);
            let (y0, y1) = (ridge(x0), ridge(x1));
            let peak = 40.0 + rnd(i, 43) * 120.0;
            for s in 0..160 {
                let t = s as f32 / 159.0;
                let x = x0 + (x1 - x0) * t;
                let y = y0 + (y1 - y0) * t - peak * 4.0 * t * (1.0 - t);
                if let Some(p) = cv.at(x as i32, y as i32) {
                    *p = add(*p, flash, 0.10 + 0.25 * t);
                }
            }
        }
        cv.into_image()
    })
    .clone()
}

/// Where the engine-rendered battle frame of `replay` is cached.
pub fn battle_cache_path(replay: &Path) -> PathBuf {
    let stem = replay.file_stem().and_then(|s| s.to_str()).unwrap_or("replay");
    crate::savegame::data_dir("cache").join(format!("menu-backdrop-{stem}.png"))
}

/// Renders one frame of `replay` (60 % into the match, no HUD, the fight-following camera)
/// with the clip renderer into [`battle_cache_path`] on a worker thread.
pub fn start_battle_render(game_dir: PathBuf, replay: PathBuf) -> mpsc::Receiver<Result<PathBuf, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(render_battle_frame(&game_dir, &replay));
    });
    rx
}

/// The blocking body of [`start_battle_render`] (snapshots call it directly).
pub fn render_battle_frame(game_dir: &Path, replay_path: &Path) -> Result<PathBuf, String> {
    let out = battle_cache_path(replay_path);
    if out.is_file() {
        return Ok(out);
    }
    let rep = crate::replay::Replay::load(replay_path)?;
    let catalog = if rep.header.mods.is_empty() {
        crate::skirmish::Catalog::load(game_dir)?
    } else {
        crate::skirmish::Catalog::load_with_mods(game_dir, &crate::faction::mods_with_content(None))?
    };
    let map = crate::skirmish::MapContext::load(game_dir, &rep.header.map_id)?;
    let total_ms = rep.final_tick * 1000 / crate::sim::TICK_HZ;
    let from_ms = (total_ms * 6 / 10).max(1);
    let staging = std::env::temp_dir().join(format!("farust-menu-backdrop-{}", std::process::id()));
    let cfg = crate::clip::render::ClipRenderConfig {
        from_ms,
        to_ms: from_ms + 100,
        fps: 10,
        width: 1920,
        height: 1080,
        hud: false,
        out_path: staging.clone(),
        threads: 2,
        ..Default::default()
    };
    let res = crate::clip::render::render_clip(Some(game_dir), &rep, catalog, &map, &cfg);
    let frame = staging.join("frame_000000.png");
    let copied = res.and_then(|_| {
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::copy(&frame, &out).map_err(|e| format!("{}: {e}", frame.display()))
    });
    let _ = std::fs::remove_dir_all(&staging);
    copied.map(|_| out)
}

/// UV window of the slow camera drift over the battle frame at `t` seconds (`[u0, v0, u1,
/// v1]`, a 92 % crop panning back and forth over about two minutes). Still under reduced
/// motion.
pub fn drift_uv(t: f64, reduced_motion: bool) -> [f32; 4] {
    let crop = 0.92f32;
    let (ox, oy) = if reduced_motion {
        (0.5, 0.5)
    } else {
        let p = (t * std::f64::consts::TAU / 120.0) as f32;
        (0.5 + 0.5 * p.sin(), 0.5 + 0.3 * (p * 0.7).cos())
    };
    let (u0, v0) = ((1.0 - crop) * ox, (1.0 - crop) * oy);
    [u0, v0, u0 + crop, v0 + crop]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean(img: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> f32 {
        let mut s = 0.0;
        let mut n = 0.0;
        for y in y0..y1 {
            for x in x0..x1 {
                let i = ((y * img.width + x) * 4) as usize;
                s += f32::from(img.pixels[i]) + f32::from(img.pixels[i + 1]) + f32::from(img.pixels[i + 2]);
                n += 3.0;
            }
        }
        s / n
    }

    #[test]
    fn backdrops_paint_their_scene_deterministically() {
        for (img, again) in [(horizon(), horizon()), (emblems(), emblems()), (battle_still(), battle_still())] {
            assert_eq!((img.width, img.height), (W, H));
            assert_eq!(img.pixels.len(), (W * H * 4) as usize);
            assert_eq!(img.pixels, again.pixels, "painted once, identical");
            // Dark enough for white menu text over most of the picture.
            assert!(mean(&img, 0, 0, W / 3, H) < 70.0, "left third stays dark");
        }
        let h = horizon();
        let rx = (W as f32 * RIFT_X) as u32;
        let hy = (H as f32 * HORIZON_Y) as u32;
        assert!(mean(&h, rx - 1, hy - 60, rx + 2, hy - 20) > 150.0, "the rift is bright");
        assert!(mean(&h, 10, 10, 60, 60) < 30.0, "the sky corner is dark");
        assert_ne!(emblems().pixels, h.pixels);
        assert_eq!(key_for(MenuBackdrop::Battle, false), KEY_BATTLE_STILL);
        assert_eq!(key_for(MenuBackdrop::Battle, true), KEY_BATTLE);
        assert_eq!(key_for(MenuBackdrop::default(), true), KEY_HORIZON);
    }

    #[test]
    fn drift_stays_inside_the_frame_and_stops_under_reduced_motion() {
        for i in 0..240 {
            let uv = drift_uv(f64::from(i) * 0.5, false);
            assert!(uv[0] >= 0.0 && uv[1] >= 0.0 && uv[2] <= 1.0 + 1e-6 && uv[3] <= 1.0 + 1e-6, "{uv:?}");
        }
        assert_ne!(drift_uv(0.0, false), drift_uv(30.0, false));
        assert_eq!(drift_uv(0.0, true), drift_uv(77.0, true));
    }
}
