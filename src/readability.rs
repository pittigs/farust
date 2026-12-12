//! Phase 140: unit readability.
//!
//! Two parts:
//!
//! * **Army colours** ([`assign_army_colours`]): every army in a match gets its own colour.
//!   An army keeps its faction's colour (UEF blue, Cybran red, Aeon green, Seraphim gold, a
//!   content faction's `Theme`) unless an earlier army already holds a colour too close to it
//!   (mirror matches, a content faction whose colour sits next to an FA one); it then takes
//!   the first free entry of the audited slot palette ([`crate::colorblind::STANDARD`]). The
//!   colour-blind mode keeps its per-slot Okabe–Ito colours.
//! * **`farust readability-audit`** ([`cmd_readability_audit`]): renders a representative unit
//!   set of every faction (mirror match: army A and army B of the same faction) on the terrain
//!   types of the stock maps at the start-of-match camera distance, offscreen, and measures
//!   unit vs terrain and army A vs army B with CIEDE2000 (plus the WCAG luminance ratio as a
//!   reported column), for normal vision and (with the colour-blind palette) the three
//!   simulated deficiencies.
//!
//! Frames per scene: what the player sees (standard and colour-blind palette), the same two
//! with army A's and army B's colours swapped, a mask frame (unit meshes untextured magenta,
//! no bloom: their exact pixels, each given to the nearest projected unit centre) and the
//! ground without units. Unit vs terrain compares each unit pixel with the ground pixel it
//! hides; army A vs B compares each unit pixel with itself in the swapped frame.

use std::path::PathBuf;

use crate::colorblind::{self, Cvd};

/// Minimum CIEDE2000 distance between two armies' colours in one match (normal vision).
/// Twice the colour-alone minimum of the HUD audit ([`colorblind::MIN_TEAM_DE`]): on a unit
/// the team colour covers only the masked panels, so the palette colours need headroom.
pub const MIN_ARMY_DE: f32 = 20.0;

/// Gate: median over a unit's pixels of CIEDE2000(unit pixel, the ground pixel it hides) —
/// [`Contrast::px_de`]. 10 is the project's colour-alone minimum ([`colorblind::MIN_TEAM_DE`],
/// about five just-noticeable differences), now required of half of every unit's pixels
/// against its own ground; it sits above the median unit-width self-difference of the stock
/// terrains (≈ 6). Reasoning and the measured spread: Phase 140 entry in `docs/PLAN.md`.
pub const MIN_UNIT_DE: f32 = 10.0;

/// Gate: army A vs army B on one unit ([`team_change`]; normal vision with the standard
/// palette, each deficiency with the colour-blind palette), for art with team panels.
pub const MIN_RENDERED_ARMY_DE: f32 = 10.0;

/// Phase 140: selection ring line width and health bar height never drop below these many
/// screen pixels (at 1080 lines; scaled with the viewport height).
pub const MIN_RING_PX: f32 = 2.0;
pub const MIN_RING_RADIUS_PX: f32 = 7.0;
pub const MIN_BAR_H_PX: f32 = 3.0;
pub const MIN_BAR_W_PX: f32 = 18.0;
/// Phase 172: FA's `unit-over/health-bars-back-1_bmp.dds` is 76×8 px.
pub const FA_MAX_BAR_W_PX: f32 = 76.0;

// ---------------------------------------------------------------------------
// Army colours
// ---------------------------------------------------------------------------

/// The colour a faction asks for: the four FA factions keep their established tints (slots
/// 1–4 of the standard palette), a content faction its `Theme` primary (or, when that is
/// nearly grey, its most saturated theme colour).
pub fn faction_team_colour(f: &crate::skirmish::Faction) -> Option<[f32; 3]> {
    let std = colorblind::STANDARD.teams;
    match f.key.as_str() {
        "uef" => return Some(std[0]),
        "cybran" => return Some(std[1]),
        "aeon" => return Some(std[2]),
        "seraphim" => return Some(std[3]),
        _ => {}
    }
    let t = f.def.as_deref()?.theme?;
    let rgb = |c: [f32; 4]| [c[0], c[1], c[2]];
    let sat = |c: [f32; 3]| {
        let mx = c[0].max(c[1]).max(c[2]);
        let mn = c[0].min(c[1]).min(c[2]);
        if mx <= 0.0 { 0.0 } else { (mx - mn) / mx * mx }
    };
    let primary = rgb(t.primary);
    if sat(primary) >= 0.3 {
        return Some(primary);
    }
    [primary, rgb(t.border), rgb(t.accent)].into_iter().max_by(|a, b| sat(*a).total_cmp(&sat(*b)))
}

/// Colour per army slot (`0..8`). `armies` lists the slots in play with the colour each one's
/// faction asks for; slots not in play get their palette entry.
pub fn assign_army_colours(armies: &[(usize, Option<[f32; 3]>)], colorblind_mode: bool) -> [[f32; 3]; 8] {
    if colorblind_mode {
        return colorblind::COLORBLIND_TEAMS;
    }
    let palette = colorblind::STANDARD.teams;
    let mut out = palette;
    let mut taken: Vec<[f32; 3]> = Vec::with_capacity(8);
    let mut slots: Vec<(usize, Option<[f32; 3]>)> = armies.iter().copied().filter(|(s, _)| *s < 8).collect();
    slots.sort_by_key(|(s, _)| *s);
    slots.dedup_by_key(|(s, _)| *s);
    let free =
        |c: [f32; 3], taken: &[[f32; 3]]| taken.iter().all(|t| colorblind::distance(c, *t, Cvd::Normal) >= MIN_ARMY_DE);
    for (slot, want) in slots {
        let pick = want
            .filter(|c| free(*c, &taken))
            .or_else(|| (0..8).map(|k| palette[(slot + k) % 8]).find(|c| free(*c, &taken)));
        // More armies than well separated colours: the palette entry farthest from the rest.
        let pick = pick.unwrap_or_else(|| {
            palette
                .into_iter()
                .max_by(|a, b| {
                    let d = |c: [f32; 3]| {
                        taken.iter().map(|t| colorblind::distance(c, *t, Cvd::Normal)).fold(f32::MAX, f32::min)
                    };
                    d(*a).total_cmp(&d(*b))
                })
                .unwrap_or(palette[slot])
        });
        out[slot] = pick;
        taken.push(pick);
    }
    out
}

/// The army colours of a match (see [`assign_army_colours`]).
pub fn army_palette(world: &crate::skirmish::Skirmish, colorblind_mode: bool) -> [[f32; 3]; 8] {
    let cat = world.catalog();
    let armies: Vec<(usize, Option<[f32; 3]>)> = world
        .armies()
        .iter()
        .map(|a| (usize::from(a.id), cat.factions.get(a.faction).and_then(faction_team_colour)))
        .collect();
    assign_army_colours(&armies, colorblind_mode)
}

// ---------------------------------------------------------------------------
// Overlay sizes in screen pixels
// ---------------------------------------------------------------------------

/// World units per screen pixel at `pos` for `camera` and a viewport `viewport_h` pixels high.
pub fn world_per_px(camera: &crate::camera::OrbitCamera, pos: [f32; 3], viewport_h: f32) -> f32 {
    let eye = camera.eye_position();
    let d = ((pos[0] - eye[0]).powi(2) + (pos[1] - eye[1]).powi(2) + (pos[2] - eye[2]).powi(2)).sqrt().max(0.1);
    2.0 * d * (camera.fov_y_radians * 0.5).tan() / viewport_h.max(1.0)
}

/// Pixel floors scaled to the viewport (`MIN_*_PX` are for 1080 lines; never below 1 px).
pub fn px_floor(min_px_at_1080: f32, viewport_h: f32) -> f32 {
    (min_px_at_1080 * viewport_h / 1080.0).max(min_px_at_1080.min(1.0))
}

/// World sizes of a unit's selection ring and health bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlaySizes {
    pub ring_radius: f32,
    pub ring_width: f32,
    pub bar_width: f32,
    pub bar_height: f32,
}

/// Phase 149: health / build bar geometry of a unit, FA-style: thin, anchored
/// at the unit's drawn base, never wider than the unit's projected footprint
/// (the Phase 140 pixel minimum still applies when the unit projects smaller
/// than the minimum — the bar then equals that minimum, by design).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BarLayout {
    /// Bar width in world metres.
    pub width: f32,
    /// Bar height in world metres.
    pub height: f32,
    /// Phase 172: thin army-coloured frame thickness around the bar (world m).
    pub frame_w: f32,
    pub frame_h: f32,
    /// Phase 172: FA-sized thin shield bar height stacked directly above health (world m).
    pub shield_height: f32,
    /// Vertical spacing between stacked bars (health -> shield -> build, world m).
    pub stack_gap: f32,
    /// Y offset of the bar's bottom edge above the unit's drawn base (world m).
    pub y_offset: f32,
    /// Bar width in screen pixels.
    pub width_px: f32,
    /// The unit footprint's projected width in screen pixels.
    pub projected_px: f32,
}

/// Phase 175a: frame-invariant camera/viewport terms hoisted out of the per-unit
/// readability-bar and selection-ring loops (matches [`bar_layout`] and [`overlay_sizes`]
/// bit-for-bit without per-unit `tan`/`cos`/`RwLock` work).
#[derive(Debug, Clone, Copy)]
pub struct BarLayoutCtx {
    eye: [f32; 3],
    two_tan_half_fov: f32,
    viewport_h: f32,
    min_w_px: f32,
    fa_cap_px: f32,
    min_h_px: f32,
    frame_px: f32,
    min_ring_r_px: f32,
    min_ring_w_px: f32,
    flat: f32,
    upright: f32,
}

impl BarLayoutCtx {
    pub fn new(camera: &crate::camera::OrbitCamera, viewport_h: f32) -> Self {
        let vh = viewport_h.max(1.0);
        let min_w_px = px_floor(MIN_BAR_W_PX, viewport_h);
        let fa_cap_px =
            px_floor(crate::hud_alerts::active_unit_bar_w().max(FA_MAX_BAR_W_PX * 0.5), viewport_h).max(min_w_px);
        Self {
            eye: camera.eye_position(),
            two_tan_half_fov: 2.0 * (camera.fov_y_radians * 0.5).tan(),
            viewport_h: vh,
            min_w_px,
            fa_cap_px,
            min_h_px: px_floor(MIN_BAR_H_PX, viewport_h),
            frame_px: px_floor(1.1, viewport_h),
            min_ring_r_px: px_floor(MIN_RING_RADIUS_PX, viewport_h),
            min_ring_w_px: px_floor(MIN_RING_PX, viewport_h),
            flat: camera.pitch.sin().abs().max(0.2),
            upright: camera.pitch.cos().abs().max(0.2),
        }
    }

    #[inline]
    pub fn world_per_px(&self, pos: [f32; 3]) -> f32 {
        let dx = pos[0] - self.eye[0];
        let dy = pos[1] - self.eye[1];
        let dz = pos[2] - self.eye[2];
        let d = (dx * dx + dy * dy + dz * dz).sqrt().max(0.1);
        d * self.two_tan_half_fov / self.viewport_h
    }

    #[inline]
    pub fn bar_layout(&self, pos: [f32; 3], footprint_w_m: f32) -> BarLayout {
        let wpp = self.world_per_px(pos);
        let projected_px = (footprint_w_m.max(0.1) / wpp.max(1e-6)).max(0.0);
        let width_px = (projected_px * 0.92).clamp(self.min_w_px, self.fa_cap_px).min(projected_px.max(self.min_w_px));
        let height = (self.min_h_px * wpp / self.upright).max(0.06);
        let frame_w = (self.frame_px * wpp).max(0.025);
        let frame_h = (self.frame_px * wpp / self.upright).max(0.025);
        let shield_height = (height * 0.72).max(0.045);
        let stack_gap = (frame_h * 2.0 + 0.04).max(0.08);
        BarLayout {
            width: width_px * wpp,
            height,
            frame_w,
            frame_h,
            shield_height,
            stack_gap,
            y_offset: 0.22,
            width_px,
            projected_px,
        }
    }

    #[inline]
    pub fn overlay_sizes(&self, pos: [f32; 3], radius_m: f32, zoom_boost: f32) -> OverlaySizes {
        let wpp = self.world_per_px(pos);
        let zb = zoom_boost.max(1.0).sqrt();
        let ring_radius = (radius_m.max(1.2) + 0.55 * zb).max(self.min_ring_r_px * wpp);
        let ring_width = (0.35 * zb).max(self.min_ring_w_px * wpp / self.flat).min(ring_radius * 0.5);
        let bar_width = (radius_m * 1.6).clamp(2.2, 8.0).max(self.min_w_px * wpp);
        let bar_height = (0.45 * zb).max(self.min_h_px * wpp / self.upright);
        OverlaySizes { ring_radius, ring_width, bar_width, bar_height }
    }
}

/// Phase 149/172 bar layout from the Phase 139 render footprint and FA's
/// `unit-over/health-bars-back-1_bmp.dds` (76×8): `footprint_w_m` is the
/// unit's drawn width (blueprint `SizeX` × render scale), `pos` its drawn
/// base. Width stays within both the projected footprint and FA's 76 px cap.
#[cfg(test)] // the render loop uses [`BarLayoutCtx`]; this stays the tested reference
pub fn bar_layout(
    camera: &crate::camera::OrbitCamera,
    pos: [f32; 3],
    viewport_h: f32,
    footprint_w_m: f32,
) -> BarLayout {
    let wpp = world_per_px(camera, pos, viewport_h);
    let projected_px = (footprint_w_m.max(0.1) / wpp.max(1e-6)).max(0.0);
    let min_w_px = px_floor(MIN_BAR_W_PX, viewport_h);
    let fa_cap_px = px_floor(crate::hud_alerts::active_fa_metrics().unit_bar_w.max(FA_MAX_BAR_W_PX * 0.5), viewport_h)
        .max(min_w_px);
    // 92 % of the projected footprint, capped at FA's 76 px texture width and floored at MIN_BAR_W_PX.
    let width_px = (projected_px * 0.92).clamp(min_w_px, fa_cap_px).min(projected_px.max(min_w_px));
    let upright = camera.pitch.cos().abs().max(0.2);
    let height = (px_floor(MIN_BAR_H_PX, viewport_h) * wpp / upright).max(0.06);
    let frame_w = (px_floor(1.1, viewport_h) * wpp).max(0.025);
    let frame_h = (px_floor(1.1, viewport_h) * wpp / upright).max(0.025);
    let shield_height = (height * 0.72).max(0.045);
    let stack_gap = (frame_h * 2.0 + 0.04).max(0.08);
    BarLayout {
        width: width_px * wpp,
        height,
        frame_w,
        frame_h,
        shield_height,
        stack_gap,
        y_offset: 0.22,
        width_px,
        projected_px,
    }
}

/// Phase 140: the selection ring / health bar sizes of a unit at `pos` (render radius
/// `radius_m`): the world sizes used so far, raised so that on screen the ring line is at least
/// [`MIN_RING_PX`] wide (the flat ring is foreshortened by the camera pitch), the ring at least
/// [`MIN_RING_RADIUS_PX`] in radius and the bar at least [`MIN_BAR_W_PX`] × [`MIN_BAR_H_PX`]
/// (the upright bar is foreshortened by the pitch's cosine; it faces the camera sideways).
#[cfg(test)] // the render loop uses [`BarLayoutCtx`]; this stays the tested reference
pub fn overlay_sizes(
    camera: &crate::camera::OrbitCamera,
    pos: [f32; 3],
    viewport_h: f32,
    radius_m: f32,
    zoom_boost: f32,
) -> OverlaySizes {
    let wpp = world_per_px(camera, pos, viewport_h);
    let zb = zoom_boost.max(1.0).sqrt();
    let flat = camera.pitch.sin().abs().max(0.2);
    let upright = camera.pitch.cos().abs().max(0.2);
    let ring_radius = (radius_m.max(1.2) + 0.55 * zb).max(px_floor(MIN_RING_RADIUS_PX, viewport_h) * wpp);
    let ring_width = (0.35 * zb).max(px_floor(MIN_RING_PX, viewport_h) * wpp / flat).min(ring_radius * 0.5);
    let bar_width = (radius_m * 1.6).clamp(2.2, 8.0).max(px_floor(MIN_BAR_W_PX, viewport_h) * wpp);
    let bar_height = (0.45 * zb).max(px_floor(MIN_BAR_H_PX, viewport_h) * wpp / upright);
    OverlaySizes { ring_radius, ring_width, bar_width, bar_height }
}

// ---------------------------------------------------------------------------
// Colour metrics
// ---------------------------------------------------------------------------

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// WCAG 2 relative luminance of an sRGB colour.
pub fn rel_luminance(rgb: [f32; 3]) -> f32 {
    let l = rgb.map(srgb_to_linear);
    0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
}

/// WCAG 2 contrast ratio (`1..=21`).
pub fn wcag_ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (la, lb) = (rel_luminance(a), rel_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Mean of sRGB8 pixels, averaged in linear light (what the eye integrates over a small
/// object), returned as sRGB `0..1`.
pub fn mean_srgb(px: &[[u8; 3]]) -> [f32; 3] {
    if px.is_empty() {
        return [0.0; 3];
    }
    let mut acc = [0.0f64; 3];
    for p in px {
        for k in 0..3 {
            acc[k] += f64::from(srgb_to_linear(f32::from(p[k]) / 255.0));
        }
    }
    let n = px.len() as f64;
    acc.map(|a| linear_to_srgb((a / n) as f32))
}

/// Army A vs army B on one unit: the 95th percentile over its pixels of CIEDE2000 between the
/// frame as rendered and the same frame with the two armies' colours swapped (same geometry,
/// light and ground; only the team colour differs), seen with `cvd`.
pub fn team_change(px: &[[u8; 3]], swapped: &[[u8; 3]], cvd: Cvd) -> f32 {
    let mut v: Vec<f32> =
        px.iter().zip(swapped).map(|(a, b)| colorblind::delta_e2000(lab8(*a, cvd), lab8(*b, cvd))).collect();
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[(v.len() * 95 / 100).min(v.len() - 1)]
}

/// Unit vs background numbers for one vision type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contrast {
    /// Gate: median over the unit's pixels of CIEDE2000(unit pixel, the terrain pixel it
    /// covers): how far a typical pixel of the unit is from the ground it hides.
    pub px_de: f32,
    /// CIEDE2000 of the mean unit colour vs the mean covered terrain colour (silhouette).
    pub de: f32,
    /// WCAG ratio of the two means.
    pub lum_ratio: f32,
}

fn lab8(p: [u8; 3], cvd: Cvd) -> [f32; 3] {
    colorblind::lab(colorblind::simulate(p.map(|c| f32::from(c) / 255.0), cvd))
}

/// Median of `v` (0 when empty).
fn median(mut v: Vec<f32>) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// [`Contrast`] of unit pixels vs the terrain pixels at the same places, seen with `cvd`.
pub fn contrast(unit: &[[u8; 3]], bg: &[[u8; 3]], cvd: Cvd) -> Contrast {
    let (um, bm) = (mean_srgb(unit), mean_srgb(bg));
    let (u, b) = (colorblind::simulate(um, cvd), colorblind::simulate(bm, cvd));
    let px_de =
        median(unit.iter().zip(bg).map(|(a, b)| colorblind::delta_e2000(lab8(*a, cvd), lab8(*b, cvd))).collect());
    Contrast { px_de, de: colorblind::delta_e2000(colorblind::lab(u), colorblind::lab(b)), lum_ratio: wcag_ratio(u, b) }
}

/// Terrain noise floor: median CIEDE2000 between each pixel and the one `dx` pixels to its
/// right (what the ground differs from itself over about one unit width).
pub fn terrain_noise(bg: &[[u8; 3]], bg_shifted: &[[u8; 3]]) -> f32 {
    median(
        bg.iter()
            .zip(bg_shifted)
            .map(|(a, b)| colorblind::delta_e2000(lab8(*a, Cvd::Normal), lab8(*b, Cvd::Normal)))
            .collect(),
    )
}

/// Team colour on a unit counts only where FA's own art has team panels: at least this share
/// of the albedo carries the `SpecTeam` mask (Seraphim art has none, Cybran T1 about 2 %).
pub const MIN_TEAM_COVER: f32 = 0.05;

// ---------------------------------------------------------------------------
// Audit: scene setup
// ---------------------------------------------------------------------------

/// Stock maps audited by default: one per FA terrain tileset (`env/<tileset>/layers`).
pub const DEFAULT_MAPS: &[&str] = &[
    "SCMP_009", // Seton's Clutch: evergreen
    "SCMP_015", // Fields of Isis: desert
    "SCMP_017", // Syrtis Major: red barrens
    "SCMP_022", // Arctic Refuge: tundra (snow)
    "SCMP_023", // Varga Pass: lava
    "X1MP_017", // Eye of the Storm: tropical
    "X1MP_006", // Daroza's Sanctuary: geothermal
    "X1MP_009", // Liberiam Battles: crystalline
];

/// Mesh layer camera distance: the farthest zoom without strategic icons (Phase 141 fades FA's
/// icons in from `0.8 × IconFadeInZoom` = 104 to 130 and draws meshes at their true size), so
/// the worst case of unit meshes the player reads as meshes.
pub const MESH_DISTANCE: f32 = 100.0;
/// Icon layer camera distances: the start-of-match camera ([`crate::play::initial_army_camera`],
/// icons fully in, true-size meshes under them) and the pure strategic view (meshes faded out
/// from 390, still below the de-clutter merging from 450).
pub const ICON_DISTANCES: [f32; 2] = [220.0, 400.0];
const AUDIT_PITCH: f32 = 0.95;
const AUDIT_YAW: f32 = 0.55;
/// Grid spacing of the unit line-up (world units).
const SPACING: f32 = 13.0;
const COLS: usize = 5;

/// Terrain tileset of a map (the `env/<name>/` folder most of its albedo strata come from).
pub fn tileset(scmap: &crate::scmap::ScMap) -> String {
    tileset_of(scmap.terrain_textures.iter().flat_map(|tt| tt.strata_albedo.iter().map(|s| s.path.as_str())))
}

fn tileset_of<'a>(paths: impl Iterator<Item = &'a str>) -> String {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for path in paths {
        let p = path.replace('\\', "/").to_ascii_lowercase();
        if let Some(i) = p.find("env/") {
            let rest = &p[i + 4..];
            if let Some(name) = rest.split('/').next().filter(|n| !n.is_empty() && *n != "common") {
                *counts.entry(name.to_string()).or_default() += 1;
            }
        }
    }
    counts.into_iter().max_by_key(|(_, n)| *n).map(|(k, _)| k).unwrap_or_else(|| "unknown".into())
}

/// Short name of a stratum texture (`eg_grass001`).
fn stratum_name(scmap: &crate::scmap::ScMap, layer: usize) -> String {
    scmap
        .terrain_textures
        .as_ref()
        .and_then(|tt| tt.strata_albedo.get(layer))
        .map(|s| {
            let p = s.path.replace('\\', "/");
            let f = p.rsplit('/').next().unwrap_or(&p).to_ascii_lowercase();
            f.trim_end_matches(".dds").trim_end_matches("_albedo").to_string()
        })
        .unwrap_or_else(|| format!("layer{layer}"))
}

/// Decoded blend masks of a map (`texturemap0`, `texturemap1`).
struct Splat {
    tm0: crate::dds_decode::RgbaImage,
    tm1: Option<crate::dds_decode::RgbaImage>,
    /// Layers `1..=8` with a texture (the shader skips empty ones whatever their mask says).
    active: [bool; 8],
}

impl Splat {
    fn load(scmap: &crate::scmap::ScMap) -> Option<Self> {
        let tt = scmap.terrain_textures.as_ref()?;
        let tm0 = crate::dds_decode::decode_dds_rgba8(&tt.texturemap0_dds).ok()?;
        let tm1 = (!tt.texturemap1_dds.is_empty())
            .then(|| crate::dds_decode::decode_dds_rgba8(&tt.texturemap1_dds).ok())
            .flatten();
        let active = std::array::from_fn(|k| tt.strata_albedo.get(k + 1).is_some_and(|s| !s.path.trim().is_empty()));
        Some(Self { tm0, tm1, active })
    }

    /// Visible weight of each of the 9 blended layers at map uv (the terrain shader blends
    /// layer 0, then layers 1..8 over it in order).
    fn weights(&self, u: f32, v: f32) -> [f32; 9] {
        let px = |img: &crate::dds_decode::RgbaImage| -> [f32; 4] {
            let x = ((u * img.width as f32) as usize).min(img.width as usize - 1);
            let y = ((v * img.height as f32) as usize).min(img.height as usize - 1);
            let i = (y * img.width as usize + x) * 4;
            [0, 1, 2, 3].map(|k| f32::from(img.pixels[i + k]) / 255.0)
        };
        let a = px(&self.tm0);
        let b = self.tm1.as_ref().map(px).unwrap_or([0.0; 4]);
        let blend = [a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3]];
        let mut w = [0.0f32; 9];
        w[0] = 1.0;
        for (k, &t) in blend.iter().enumerate() {
            let t = if self.active[k] { t } else { 0.0 };
            for wj in w.iter_mut().take(k + 1) {
                *wj *= 1.0 - t;
            }
            w[k + 1] = t;
        }
        w
    }
}

/// One audited terrain spot.
#[derive(Debug, Clone)]
struct Spot {
    center: (f32, f32),
    terrain: String,
}

/// Picks up to `n` flat dry spots with different dominant strata, away from the start
/// positions (their commanders would join the line-up).
fn pick_spots(map: &crate::skirmish::MapContext, starts: &[(f32, f32)], n: usize) -> Vec<Spot> {
    let sc = &map.scmap;
    let splat = Splat::load(sc);
    let water = if sc.water.has_water { sc.water.elevation } else { f32::NEG_INFINITY };
    let (half_w, half_d) = (SPACING * COLS as f32 * 0.5 + 6.0, SPACING * 2.0 + 6.0);
    let step = (sc.map_width.min(sc.map_height) / 24.0).max(8.0);
    let mut cands: Vec<(usize, f32, f32, (f32, f32))> = Vec::new();
    let mut z = half_d + 8.0;
    while z < sc.map_height - half_d - 8.0 {
        let mut x = half_w + 8.0;
        while x < sc.map_width - half_w - 8.0 {
            let ok_start = starts.iter().all(|s| (s.0 - x).hypot(s.1 - z) > 70.0);
            if ok_start {
                let (mut lo, mut hi) = (f32::MAX, f32::MIN);
                let mut dry = true;
                for gz in 0..=6 {
                    for gx in 0..=8 {
                        let px = x - half_w + 2.0 * half_w * gx as f32 / 8.0;
                        let pz = z - half_d + 2.0 * half_d * gz as f32 / 6.0;
                        let h = crate::play::sample_terrain_y(sc, px, pz);
                        dry &= h > water + 0.6;
                        lo = lo.min(h);
                        hi = hi.max(h);
                    }
                }
                if dry && hi - lo < 7.0 {
                    let (layer, share) = splat
                        .as_ref()
                        .map(|s| {
                            let mut acc = [0.0f32; 9];
                            for gz in 0..=4 {
                                for gx in 0..=4 {
                                    let px = x - half_w + 2.0 * half_w * gx as f32 / 4.0;
                                    let pz = z - half_d + 2.0 * half_d * gz as f32 / 4.0;
                                    let w = s.weights(px / sc.map_width, pz / sc.map_height);
                                    for k in 0..9 {
                                        acc[k] += w[k];
                                    }
                                }
                            }
                            let (k, v) = acc
                                .iter()
                                .enumerate()
                                .max_by(|a, b| a.1.total_cmp(b.1))
                                .map(|(k, v)| (k, *v / 25.0))
                                .unwrap_or((0, 1.0));
                            (k, v)
                        })
                        .unwrap_or((0, 1.0));
                    cands.push((layer, share, hi - lo, (x, z)));
                }
            }
            x += step;
        }
        z += step;
    }
    // Per layer: the purest, flattest spot; layers by how many spots they dominate.
    // layer -> (spots it dominates, best score, best centre)
    type LayerBest = (usize, f32, (f32, f32));
    let mut by_layer: std::collections::BTreeMap<usize, LayerBest> = Default::default();
    for (layer, share, relief, c) in cands {
        let score = share - relief * 0.02;
        let e = by_layer.entry(layer).or_insert((0, f32::MIN, c));
        e.0 += 1;
        if score > e.1 {
            (e.1, e.2) = (score, c);
        }
    }
    let mut layers: Vec<(usize, usize, (f32, f32))> =
        by_layer.into_iter().map(|(l, (cnt, _, c))| (l, cnt, c)).collect();
    layers.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let ts = tileset(sc);
    layers
        .into_iter()
        .take(n)
        .map(|(layer, _, center)| Spot { center, terrain: format!("{ts}/{}", stratum_name(sc, layer)) })
        .collect()
}

/// The representative unit set of a faction: commander, engineer, two T1 land units, T2 and
/// T3 land, an aircraft, land factory, power generator and point defence.
pub fn representative_units(f: &crate::skirmish::Faction, cat: &crate::skirmish::Catalog) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |id: &str| {
        if !id.is_empty() && cat.get(id).is_some() && !out.iter().any(|o| o == id) {
            out.push(id.to_string());
        }
    };
    push(&f.commander);
    push(&f.engineer);
    let combat = |ids: &[String]| -> Vec<String> {
        ids.iter()
            .filter(|id| cat.get(id).is_some_and(|t| !t.weapons.is_empty() && !t.role.is_builder()))
            .cloned()
            .collect()
    };
    for id in combat(&f.land_units).iter().take(2) {
        push(id);
    }
    if let Some(id) = combat(&f.t2_land_units).first() {
        push(id);
    }
    if let Some(id) = combat(&f.t3_land_units).first() {
        push(id);
    }
    if let Some(id) = f.air_units.first() {
        push(id);
    }
    push(&f.factory);
    push(&f.generator);
    push(&f.point_defense);
    out
}

// ---------------------------------------------------------------------------
// Audit: rendering and measuring
// ---------------------------------------------------------------------------

/// Measured numbers of one unit in one scene.
#[derive(Debug, Clone)]
pub struct UnitRow {
    /// `mesh@100`, `icon@220`, `icon@400`: what is measured, at which camera distance.
    pub layer: String,
    pub map: String,
    pub terrain: String,
    pub faction: String,
    pub unit: String,
    pub army: u8,
    pub pixels: usize,
    /// Share of the unit's albedo under FA's team mask (`SpecTeam.a`).
    pub team_cover: f32,
    /// Terrain noise floor under the unit ([`terrain_noise`]).
    pub terrain_noise: f32,
    /// Normal vision, standard palette; then protan / deutan / tritan with the colour-blind
    /// palette.
    pub vs_terrain: [Contrast; 4],
    /// Army A vs army B ([`team_change`], same four columns).
    pub vs_other_army: Option<[f32; 4]>,
}

impl UnitRow {
    pub fn ok(&self) -> bool {
        self.terrain_ok() && self.army_ok()
    }

    pub fn terrain_ok(&self) -> bool {
        self.vs_terrain.iter().all(|c| c.px_de >= MIN_UNIT_DE)
    }

    /// Army A vs B: always for icons (tinted with the army colour); for meshes only on art with
    /// team panels ([`MIN_TEAM_COVER`]).
    pub fn army_ok(&self) -> bool {
        (self.is_mesh() && self.team_cover < MIN_TEAM_COVER)
            || self.vs_other_army.is_none_or(|d| d.iter().all(|&x| x >= MIN_RENDERED_ARMY_DE))
    }

    pub fn is_mesh(&self) -> bool {
        self.layer.starts_with("mesh")
    }
}

struct Frame {
    px: Vec<u8>,
}

impl Frame {
    fn rgb(&self, i: usize) -> [u8; 3] {
        [self.px[i * 4], self.px[i * 4 + 1], self.px[i * 4 + 2]]
    }
}

fn project(camera: &crate::camera::OrbitCamera, p: [f32; 3], w: u32, h: u32) -> Option<(f32, f32)> {
    let m = camera.view_proj_matrix();
    // Column-major `[[f32; 4]; 4]` (cols), clip = M * p.
    let clip = [0, 1, 2, 3].map(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
    if clip[3] <= 1e-4 {
        return None;
    }
    let (nx, ny) = (clip[0] / clip[3], clip[1] / clip[3]);
    Some(((nx * 0.5 + 0.5) * w as f32, (0.5 - ny * 0.5) * h as f32))
}

/// Sandbox match of two allied armies of faction `fi` (allied so the line-up does not open
/// fire: beams and shield flashes would leak into the unit masks).
fn line_up_world(
    catalog: &crate::skirmish::Catalog,
    map: &crate::skirmish::MapContext,
    fi: usize,
) -> Result<crate::skirmish::Skirmish, String> {
    use crate::skirmish::{GameOptions, Skirmish, VictoryCondition};
    let mut setups = Skirmish::on_map_setups(map, &[(0, fi), (1, fi)])?;
    for s in &mut setups {
        s.team = 0;
    }
    let mut w = Skirmish::new(catalog.clone(), map.grid.clone(), map.size, map.mass_points.clone(), &setups, 1)?;
    w.attach_map(map);
    Ok(w.with_options(GameOptions { victory: VictoryCondition::Sandbox, ..Default::default() }))
}

/// Settings the audit renders with: defaults (shadows high, bloom, FXAA as shipped), the
/// colour-blind palette on or off, independent of the user's `settings.ini`.
fn audit_settings_bf(colorblind_mode: bool, outline: bool, battlefield: bool) -> crate::settings::Settings {
    crate::settings::Settings {
        colorblind: colorblind_mode,
        unit_outline: outline,
        battlefield_symbols: battlefield,
        ..Default::default()
    }
}

/// The mask pass: no bloom (a magenta halo would widen every silhouette).
fn mask_settings() -> crate::settings::Settings {
    crate::settings::Settings { bloom: false, ..Default::default() }
}

struct GpuCtx {
    device: wgpu::Device,
    queue: wgpu::Queue,
    msaa4_ok: bool,
    adapter: wgpu::Adapter,
}

fn gpu() -> Result<GpuCtx, String> {
    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no compatible Vulkan/GPU adapter found".to_string())?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .map_err(|e| format!("failed to create GPU device: {e}"))?;
    let msaa4_ok = crate::viewer::hdr_msaa4_supported(&adapter);
    Ok(GpuCtx { device, queue, msaa4_ok, adapter })
}

/// Options of one audit run.
#[derive(Debug, Clone)]
pub struct AuditOptions {
    pub game_dir: PathBuf,
    pub maps: Vec<String>,
    pub spots_per_map: usize,
    pub width: u32,
    pub height: u32,
    /// Mesh layer camera distance ([`MESH_DISTANCE`]).
    pub distance: f32,
    /// Icon layer camera distances ([`ICON_DISTANCES`]; empty = no icon layer).
    pub icon_distances: Vec<f32>,
    /// Writes `<dir>/<map>_<spot>_<faction>.png` (the player's view) when set.
    pub snapshot_dir: Option<PathBuf>,
    /// Only these faction keys (empty = all in the catalog).
    pub factions: Vec<String>,
    /// Render with the `unit_outline` option on.
    pub outline: bool,
    /// Phase 149: render with battlefield symbols on (mesh-layer rescue report).
    pub battlefield_symbols: bool,
    /// Also write the colour-blind, mask and ground frames next to each snapshot.
    pub all_frames: bool,
}

/// Renders and measures every (map, spot, faction) scene.
/// Rows for every placed unit of one measured layer; units with fewer than 4 pixels go to
/// `skipped` with the reason.
#[allow(clippy::too_many_arguments)] // one scene's frames and metadata
fn layer_rows(
    layer: &str,
    head: (&str, &str, &str),
    placed: &[(crate::skirmish::UnitId, u8, String)],
    unit_px: &[Vec<usize>],
    frames: [&Frame; 5],
    w: u32,
    meshes: &crate::play::UnitMeshCache,
    skipped: &mut Vec<String>,
) -> Vec<UnitRow> {
    let [std, cb, std_sw, cb_sw, bg_f] = frames;
    let (map_id, terrain, faction) = head;
    let mut out = Vec::new();
    for (pi, (_, army, t)) in placed.iter().enumerate() {
        let idx = &unit_px[pi];
        if idx.len() < 4 {
            skipped.push(format!("{layer} {map_id} {terrain} {faction}:{t} army {army}: {} px", idx.len()));
            continue;
        }
        let ua: Vec<[u8; 3]> = idx.iter().map(|&i| std.rgb(i)).collect();
        let ucb: Vec<[u8; 3]> = idx.iter().map(|&i| cb.rgb(i)).collect();
        let bg: Vec<[u8; 3]> = idx.iter().map(|&i| bg_f.rgb(i)).collect();
        // Noise floor: the ground vs itself one unit width (>= 8 px) to the right.
        let (xs, xe) = idx.iter().fold((usize::MAX, 0), |(lo, hi), &i| {
            let x = i % w as usize;
            (lo.min(x), hi.max(x))
        });
        let dx = (xe.saturating_sub(xs) + 1).max(8);
        let bg_shift: Vec<[u8; 3]> =
            idx.iter().map(|&i| bg_f.rgb(if i % w as usize + dx < w as usize { i + dx } else { i - dx })).collect();
        let sw: Vec<[u8; 3]> = idx.iter().map(|&i| std_sw.rgb(i)).collect();
        let sw_cb: Vec<[u8; 3]> = idx.iter().map(|&i| cb_sw.rgb(i)).collect();
        out.push(UnitRow {
            layer: layer.to_string(),
            map: map_id.to_string(),
            terrain: terrain.to_string(),
            faction: faction.to_string(),
            unit: t.clone(),
            army: *army,
            pixels: idx.len(),
            team_cover: meshes.team_mask_coverage(t).unwrap_or(0.0),
            terrain_noise: terrain_noise(&bg, &bg_shift),
            vs_terrain: [
                contrast(&ua, &bg, Cvd::Normal),
                contrast(&ucb, &bg, Cvd::Protanopia),
                contrast(&ucb, &bg, Cvd::Deuteranopia),
                contrast(&ucb, &bg, Cvd::Tritanopia),
            ],
            vs_other_army: Some([
                team_change(&ua, &sw, Cvd::Normal),
                team_change(&ucb, &sw_cb, Cvd::Protanopia),
                team_change(&ucb, &sw_cb, Cvd::Deuteranopia),
                team_change(&ucb, &sw_cb, Cvd::Tritanopia),
            ]),
        });
    }
    out
}

/// Gives each pixel passing `is_unit` to the nearest projected centre `(unit, x, y, radius)`
/// within that centre's radius (a unit that is not drawn collects nothing from its neighbours).
fn assign_pixels(
    w: u32,
    h: u32,
    centres: &[(usize, f32, f32, f32)],
    n: usize,
    is_unit: impl Fn(usize) -> bool,
) -> Vec<Vec<usize>> {
    let mut unit_px: Vec<Vec<usize>> = vec![Vec::new(); n];
    for i in 0..(w * h) as usize {
        if !is_unit(i) {
            continue;
        }
        let (x, y) = ((i % w as usize) as f32 + 0.5, (i / w as usize) as f32 + 0.5);
        if let Some((pi, _, _)) = centres
            .iter()
            .map(|(pi, sx, sy, r)| (*pi, (sx - x).hypot(sy - y), *r))
            .filter(|(_, d, r)| d <= r)
            .min_by(|a, b| a.1.total_cmp(&b.1))
        {
            unit_px[pi].push(i);
        }
    }
    unit_px
}

/// Result of [`run_audit`]: measured rows and the units that could not be measured.
pub struct AuditResult {
    pub rows: Vec<UnitRow>,
    pub placed: usize,
    pub skipped: Vec<String>,
}

/// Renders and measures every (map, spot, faction) scene: the mesh layer at
/// [`AuditOptions::distance`] and the icon layer at each [`AuditOptions::icon_distances`].
pub fn run_audit(opts: &AuditOptions) -> Result<AuditResult, String> {
    use crate::sim::SCALE;
    use crate::skirmish::{Catalog, MapContext, Skirmish};
    let mods = crate::mods::active()?;
    let catalog = Catalog::load_with_mods(&opts.game_dir, &mods)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&opts.game_dir), &catalog);
    let g = gpu()?;
    let (w, h) = (opts.width, opts.height);
    let scale_f = SCALE as f32;
    let mut rows = Vec::new();
    let mut skipped = Vec::new();
    let mut placed_total = 0usize;
    let factions: Vec<usize> = (0..catalog.factions.len())
        .filter(|&i| opts.factions.is_empty() || opts.factions.iter().any(|k| k == &catalog.factions[i].key))
        .collect();
    crate::play::AUDIT_HIDE_UNIT_OVERLAYS.store(true, std::sync::atomic::Ordering::Relaxed);
    let prev_settings = crate::settings::active();
    crate::settings::set_active(Some(audit_settings_bf(false, opts.outline, opts.battlefield_symbols)));
    let result = (|| -> Result<(), String> {
        for map_id in &opts.maps {
            let map = MapContext::load(&opts.game_dir, map_id)?;
            let probe = Skirmish::on_map(catalog.clone(), &map, &[(0, 0), (1, 0)], 1)?;
            let starts: Vec<(f32, f32)> =
                probe.armies().iter().map(|a| (a.start.0 as f32 / scale_f, a.start.1 as f32 / scale_f)).collect();
            let spots = pick_spots(&map, &starts, opts.spots_per_map);
            if spots.is_empty() {
                eprintln!("readability-audit: {map_id}: no flat dry spot found");
                skipped.push(format!("{map_id}: no flat dry spot (80 x 55 m, 70 m from the starts)"));
                continue;
            }
            let aspect = w as f32 / h as f32;
            let cam0 = crate::play::initial_army_camera(&probe, &map.scmap, 0, aspect);
            let (scene, _mm) = crate::play::build_terrain_loaded_scene(Some(&opts.game_dir), &map, cam0.clone());
            let format = wgpu::TextureFormat::Rgba8UnormSrgb;
            let mut res =
                crate::viewer::GpuSceneResources::new(&g.device, &g.queue, &scene, format, w, h, g.msaa4_ok, &cam0);
            res.enable_gpu_culling(&g.adapter, &g.device);
            // Same shader clock in every frame of a scene (water, shields): frames compare 1:1.
            res.set_fixed_time(Some(10.0));
            res.set_dynamic_decal_textures(
                &g.device,
                &g.queue,
                &crate::scene::load_dynamic_decal_textures(Some(&opts.game_dir)),
            );
            let templates = crate::play::upload_unit_templates(&g.device, &g.queue, &res, &meshes);
            let shadows = crate::settings::shadow_quality();
            for (si, spot) in spots.iter().enumerate() {
                let (cx, cz) = spot.center;
                let cy = crate::play::sample_terrain_y(&map.scmap, cx, cz);
                if let Some(g) = res.ground_luma() {
                    // Phase 188: what the content rim light reads under this line-up.
                    eprintln!(
                        "readability-audit: {map_id} spot {si} ({}): ground darkness {:.2} (lit Y {:.4}), content rim weight {:.3}",
                        spot.terrain,
                        g.darkness_at(cx, cz),
                        g.y_at(cx, cz),
                        crate::content_look::rim_weight(g.darkness_at(cx, cz))
                    );
                }
                let cam_at = |dist: f32| {
                    let mut cam = cam0.clone();
                    cam.target = [cx, cy, cz];
                    cam.distance = dist;
                    cam.max_distance = cam.max_distance.max(dist * 1.5);
                    cam.pitch = AUDIT_PITCH;
                    cam.yaw = AUDIT_YAW;
                    cam.set_aspect(w, h);
                    cam
                };
                // Background: no units, no shadows.
                let empty = {
                    let world = line_up_world(&catalog, &map, 0)?;
                    let mut s = crate::play::PlaySession::new(world, 0, true, 1);
                    s.fog_of_war = false;
                    s
                };
                for fi in &factions {
                    let fi = *fi;
                    let fac = &catalog.factions[fi];
                    let types = representative_units(fac, &catalog);
                    let mut world = line_up_world(&catalog, &map, fi)?;
                    // Army A: rows 0-1, army B: rows 2-3 (same column = same unit type).
                    let mut placed: Vec<(crate::skirmish::UnitId, u8, String)> = Vec::new();
                    for army in 0..2u8 {
                        for (k, t) in types.iter().enumerate() {
                            let col = (k % COLS) as f32 - (COLS as f32 - 1.0) * 0.5;
                            let row = (k / COLS) as f32 + 2.0 * f32::from(army) - 1.5;
                            let (x, z) = (cx + col * SPACING, cz + row * SPACING);
                            let pos = ((x * scale_f) as i64, (z * scale_f) as i64);
                            match world.spawn_unit(army, t, pos) {
                                Some(id) => placed.push((id, army, t.clone())),
                                None => skipped.push(format!("{map_id} {}:{t}: spawn refused", fac.key)),
                            }
                        }
                    }
                    placed_total += placed.len();
                    let mut session = crate::play::PlaySession::new(world, 0, true, 1);
                    session.fog_of_war = false;
                    for _ in 0..3 {
                        session.interp.borrow_mut().capture_before_step(&session.world);
                        session.world.step();
                    }
                    let m_fresh = meshes.clone();
                    // `icons = false` removes the strategic icon overlay from the frame.
                    let draw = |sess: &crate::play::PlaySession,
                                res: &mut crate::viewer::GpuSceneResources,
                                cam: &crate::camera::OrbitCamera,
                                icons: bool| {
                        crate::play::upload_frame_resources(
                            &g.device, res, &templates, sess, &map, &m_fresh, cam, w, h,
                        );
                        res.set_hud(&g.device, &[], &[], &[], &[], &[], &[], &[], &[]);
                        res.set_hud_dots(&g.device, &[]);
                        res.set_hud_ttf(&g.device, &[], &[]);
                        res.set_hud_glyphs(&g.device, &[], &[]);
                        if !icons {
                            res.set_hud_strategic_icons(&g.device, &[], &[]);
                        }
                        res.update_camera(&g.queue, cam);
                        // Twice: the first frame settles shadow cascades / half-rate passes.
                        let _ = crate::play::render_to_rgba(&g.device, &g.queue, res, w, h, scene.clear_color)?;
                        crate::play::render_to_rgba(&g.device, &g.queue, res, w, h, scene.clear_color)
                            .map(|px| Frame { px })
                    };
                    // Player view in both palettes, then the same two with the army colours
                    // swapped (per pixel exactly what the army colour changes).
                    let views = |res: &mut crate::viewer::GpuSceneResources,
                                 cam: &crate::camera::OrbitCamera,
                                 icons: bool|
                     -> Result<[Frame; 4], String> {
                        let swap = &crate::play::AUDIT_SWAP_ARMY_COLOURS;
                        crate::settings::set_active(Some(audit_settings_bf(
                            false,
                            opts.outline,
                            opts.battlefield_symbols,
                        )));
                        let std = draw(&session, res, cam, icons)?;
                        crate::settings::set_active(Some(audit_settings_bf(
                            true,
                            opts.outline,
                            opts.battlefield_symbols,
                        )));
                        let cb = draw(&session, res, cam, icons)?;
                        swap.store(true, std::sync::atomic::Ordering::Relaxed);
                        let cb_sw = draw(&session, res, cam, icons);
                        crate::settings::set_active(Some(audit_settings_bf(
                            false,
                            opts.outline,
                            opts.battlefield_symbols,
                        )));
                        let std_sw = draw(&session, res, cam, icons);
                        swap.store(false, std::sync::atomic::Ordering::Relaxed);
                        Ok([std, cb, std_sw?, cb_sw?])
                    };
                    // `(unit, x, y, radius px)`: meshes within their footprint (+ height), icons
                    // within 0.45 grid steps (their size is fixed in pixels).
                    let centres_at = |cam: &crate::camera::OrbitCamera, icon_anchor: bool| {
                        let interp = session.interp.borrow();
                        let wpp = world_per_px(cam, [cx, cy, cz], h as f32);
                        let mut centres: Vec<(usize, f32, f32, f32)> = Vec::new();
                        for (pi, (id, _, t)) in placed.iter().enumerate() {
                            let Some(u) = session.world.unit(*id) else { continue };
                            let vis = interp.unit_visual(u);
                            // The renderer's own placement (aircraft altitude, hover bob, ...).
                            let living = &m_fresh.living;
                            let (lift, pos_ovr, _) = living.unit_render_pose_override(u, vis, living.frame_time());
                            let ht = catalog.get(t).map(|ty| ty.size[1] as f32 / scale_f).unwrap_or(1.0).min(6.0);
                            let (x, base_y, z) = match pos_ovr {
                                Some(p) => (p[0], p[1], p[2]),
                                None => {
                                    let (x, z) = (vis.xz[0], vis.xz[1]);
                                    (x, crate::play::sample_terrain_y(&map.scmap, x, z) + lift, z)
                                }
                            };
                            // Icons hang at the unit's anchor + 0.5 (`play.rs`), meshes centre higher.
                            let y = base_y + if icon_anchor { 0.5 } else { ht * 0.5 };
                            let foot =
                                catalog.get(t).map(|ty| ty.size[0].max(ty.size[2]) as f32 / scale_f).unwrap_or(1.0);
                            let r_world = if icon_anchor {
                                SPACING * 0.45
                            } else {
                                (foot * 0.8 + ht * 0.6 + 1.5).min(SPACING * 0.55)
                            };
                            if let Some((sx, sy)) = project(cam, [x, y, z], w, h) {
                                centres.push((pi, sx, sy, r_world / wpp));
                            }
                        }
                        centres
                    };
                    let head = (map_id.as_str(), spot.terrain.as_str(), fac.key.as_str());
                    let snap = |suffix: &str, f: &Frame| -> Result<(), String> {
                        if let Some(dir) = &opts.snapshot_dir {
                            let name = format!("{}_{}_{}{suffix}.png", map_id.to_ascii_lowercase(), si, fac.key);
                            crate::play::write_rgba_png(&dir.join(name), w, h, &f.px)?;
                        }
                        Ok(())
                    };

                    // 1. Mesh layer: no icons at this zoom (also removed from the frame).
                    let cam = cam_at(opts.distance);
                    let [m_std, m_cb, m_std_sw, m_cb_sw] = views(&mut res, &cam, false)?;
                    res.set_shadow_quality(&g.device, crate::settings::ShadowQuality::Off);
                    crate::play::AUDIT_MASK_UNITS.store(true, std::sync::atomic::Ordering::Relaxed);
                    crate::settings::set_active(Some(mask_settings()));
                    res.sync_render_settings(&g.device, &g.queue);
                    let mask = draw(&session, &mut res, &cam, false);
                    crate::play::AUDIT_MASK_UNITS.store(false, std::sync::atomic::Ordering::Relaxed);
                    crate::settings::set_active(Some(audit_settings_bf(false, opts.outline, opts.battlefield_symbols)));
                    res.sync_render_settings(&g.device, &g.queue);
                    let mask = mask?;
                    // Centres from the renderer's poses of this session (before the empty one).
                    let centres = centres_at(&cam, false);
                    let ground = draw(&empty, &mut res, &cam, false)?;
                    res.set_shadow_quality(&g.device, shadows);
                    snap("", &m_std)?;
                    if opts.all_frames {
                        snap("_cb", &m_cb)?;
                        snap("_mask", &mask)?;
                        snap("_bg", &ground)?;
                    }
                    let unit_px = assign_pixels(w, h, &centres, placed.len(), |i| {
                        // Magenta: red and blue well above green (no terrain or effect is).
                        let p = mask.rgb(i).map(i32::from);
                        p[0] - p[1] >= 60 && p[2] - p[1] >= 60
                    });
                    let layer = format!("mesh@{}", opts.distance);
                    let mesh_rows = layer_rows(
                        &layer,
                        head,
                        &placed,
                        &unit_px,
                        [&m_std, &m_cb, &m_std_sw, &m_cb_sw, &ground],
                        w,
                        &meshes,
                        &mut skipped,
                    );
                    eprintln!(
                        "readability-audit: {map_id} spot {si} ({}) {} {layer}: {} of {} units measured",
                        spot.terrain,
                        fac.key,
                        mesh_rows.len(),
                        placed.len()
                    );
                    rows.extend(mesh_rows);

                    // 2. Icon layer: icon pixels = where the frame differs from the same frame
                    // without the icon overlay (drawn after tone mapping, so nothing else moves);
                    // compared with the ground without units.
                    for &dist in &opts.icon_distances {
                        let cam = cam_at(dist);
                        let [i_std, i_cb, i_std_sw, i_cb_sw] = views(&mut res, &cam, true)?;
                        let no_icons = draw(&session, &mut res, &cam, false)?;
                        let centres = centres_at(&cam, true);
                        // An icon is read against the ground around it (its own mesh is under it).
                        let ground_i = draw(&empty, &mut res, &cam, false)?;
                        if dist == opts.icon_distances[0] {
                            snap(&format!("_icons{dist}"), &i_std)?;
                        }
                        let unit_px = assign_pixels(w, h, &centres, placed.len(), |i| {
                            let (a, b) = (i_std.rgb(i), no_icons.rgb(i));
                            (0..3).any(|k| a[k].abs_diff(b[k]) > 24)
                        });
                        let layer = format!("icon@{dist}");
                        let icon_rows = layer_rows(
                            &layer,
                            head,
                            &placed,
                            &unit_px,
                            [&i_std, &i_cb, &i_std_sw, &i_cb_sw, &ground_i],
                            w,
                            &meshes,
                            &mut skipped,
                        );
                        eprintln!(
                            "readability-audit: {map_id} spot {si} ({}) {} {layer}: {} of {} units measured",
                            spot.terrain,
                            fac.key,
                            icon_rows.len(),
                            placed.len()
                        );
                        rows.extend(icon_rows);
                    }
                }
            }
        }
        Ok(())
    })();
    crate::settings::set_active(prev_settings);
    crate::play::AUDIT_HIDE_UNIT_OVERLAYS.store(false, std::sync::atomic::Ordering::Relaxed);
    result.map(|()| AuditResult { rows, placed: placed_total, skipped })
}

/// Per-terrain worst case summary lines.
fn summarize(rows: &[UnitRow]) -> Vec<String> {
    let mut out = Vec::new();
    let mut terrains: Vec<(String, String, String)> =
        rows.iter().map(|r| (r.layer.clone(), r.map.clone(), r.terrain.clone())).collect();
    terrains.sort();
    terrains.dedup();
    for (layer, map, terrain) in terrains {
        let rs: Vec<&UnitRow> =
            rows.iter().filter(|r| r.layer == layer && r.map == map && r.terrain == terrain).collect();
        let worst = |k: usize| {
            rs.iter()
                .min_by(|a, b| a.vs_terrain[k].px_de.total_cmp(&b.vs_terrain[k].px_de))
                .map(|r| (r.vs_terrain[k].px_de, format!("{}:{}", r.faction, r.unit)))
                .unwrap_or((0.0, String::new()))
        };
        let med = |k: usize| {
            let mut v: Vec<f32> = rs.iter().map(|r| r.vs_terrain[k].px_de).collect();
            v.sort_by(f32::total_cmp);
            v.get(v.len() / 2).copied().unwrap_or(0.0)
        };
        let lum_med = {
            let mut v: Vec<f32> = rs.iter().map(|r| r.vs_terrain[0].lum_ratio).collect();
            v.sort_by(f32::total_cmp);
            v.get(v.len() / 2).copied().unwrap_or(0.0)
        };
        let army_min = rs
            .iter()
            .filter(|r| !r.is_mesh() || r.team_cover >= MIN_TEAM_COVER)
            .filter_map(|r| r.vs_other_army.map(|d| (d, format!("{}:{}", r.faction, r.unit))))
            .min_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        let army_min_cb = rs
            .iter()
            .filter(|r| !r.is_mesh() || r.team_cover >= MIN_TEAM_COVER)
            .filter_map(|r| r.vs_other_army.map(|d| d[1..].iter().copied().fold(f32::MAX, f32::min)))
            .fold(f32::MAX, f32::min);
        let fails = rs.iter().filter(|r| !r.ok()).count();
        let (w0, w0u) = worst(0);
        let cb_min = (1..4).map(|k| worst(k).0).fold(f32::MAX, f32::min);
        out.push(format!(
            "  {layer:<9} {map:<9} {terrain:<28} units {:>3}  vs-terrain dE00 median {:>5.1} min {:>5.1} ({w0u})  cvd min {:>5.1}  lum-ratio median {:>4.2}  army A-B min {:>5.1}{} cvd {:>5.1}  {}",
            rs.len(),
            med(0),
            w0,
            cb_min,
            lum_med,
            army_min.as_ref().map_or(0.0, |a| a.0[0]),
            army_min.as_ref().map_or(String::new(), |a| format!(" ({})", a.1)),
            if army_min_cb == f32::MAX { 0.0 } else { army_min_cb },
            if fails == 0 { "OK".to_string() } else { format!("{fails} below") }
        ));
    }
    out
}

fn rows_json(res: &AuditResult) -> String {
    let rows = &res.rows;
    let mut s = String::from("{\"format\":\"farust-readability-audit-2\",");
    s.push_str(&format!("\"placed\":{},\"skipped\":{:?},", res.placed, res.skipped));
    s.push_str(&format!(
        "\"thresholds\":{{\"unit_vs_terrain_de00\":{MIN_UNIT_DE},\"army_vs_army_de00\":{MIN_RENDERED_ARMY_DE},\"palette_army_de00\":{MIN_ARMY_DE}}},\"rows\":["
    ));
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let vt: Vec<String> = Cvd::ALL
            .iter()
            .zip(r.vs_terrain.iter())
            .map(|(cvd, c)| {
                format!(
                    "\"{}\":{{\"px_de\":{:.2},\"de\":{:.2},\"lum_ratio\":{:.3}}}",
                    cvd.name(),
                    c.px_de,
                    c.de,
                    c.lum_ratio
                )
            })
            .collect();
        let va = r.vs_other_army.map_or("null".to_string(), |d| {
            format!(
                "{{{}}}",
                Cvd::ALL
                    .iter()
                    .zip(d.iter())
                    .map(|(c, v)| format!("\"{}\":{v:.2}", c.name()))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        });
        s.push_str(&format!(
            "{{\"layer\":\"{}\",\"map\":\"{}\",\"terrain\":\"{}\",\"faction\":\"{}\",\"unit\":\"{}\",\"army\":{},\"pixels\":{},\"team_cover\":{:.3},\"terrain_noise\":{:.2},\"vs_terrain\":{{{}}},\"vs_other_army\":{},\"ok\":{}}}",
            r.layer,
            r.map,
            r.terrain,
            r.faction,
            r.unit,
            r.army,
            r.pixels,
            r.team_cover,
            r.terrain_noise,
            vt.join(","),
            va,
            r.ok()
        ));
    }
    s.push_str("]}");
    s
}

// ---------------------------------------------------------------------------
// Phase 149: symbol-tile contrast audit (CPU, no GPU)
// ---------------------------------------------------------------------------

/// Phase 149: one symbol tile's contrast numbers (CIEDE2000, normal vision).
#[derive(Debug, Clone)]
pub struct SymbolRow {
    pub unit: String,
    pub callsign: String,
    /// Median ΔE00 of symbol-fill pixels vs the tile background.
    pub symbol_vs_tile: f32,
    /// ΔE00 of the tile background vs the modern panel colour.
    pub tile_vs_panel: f32,
    /// Median ΔE00 between army A's and army B's tiles over symbol pixels.
    pub army_ab: f32,
}

impl SymbolRow {
    pub fn ok(&self) -> bool {
        self.symbol_vs_tile >= MIN_UNIT_DE && self.tile_vs_panel >= MIN_UNIT_DE && self.army_ab >= MIN_RENDERED_ARMY_DE
    }
}

/// Phase 149: checks every catalog unit's panel symbol tile like Phase 140
/// checked icons: symbol vs tile, tile vs panel, army A vs army B. Army
/// colours are the first two standard palette entries.
pub fn symbol_tile_rows(catalog: &crate::skirmish::Catalog) -> Vec<SymbolRow> {
    let panel: [f32; 3] = [0.04, 0.06, 0.10];
    let armies = [colorblind::STANDARD.teams[0], colorblind::STANDARD.teams[1]];
    let types: Vec<&crate::skirmish::UnitType> = catalog.types.values().collect();
    let callsigns = crate::strategic_icons::assign_callsigns(&types);
    // Faction tint per type via the id prefix (content) or FA style.
    let bg_of = |t: &crate::skirmish::UnitType| {
        let f = if t.id.to_lowercase().starts_with("bloom") {
            "bloom"
        } else if t.id.to_lowercase().starts_with("lattice") {
            "lattice"
        } else if t.id.to_lowercase().starts_with("rustborn") {
            "rustborn"
        } else {
            ""
        };
        crate::command_card::faction_tile_bg(f)
    };
    let de = |a: [u8; 3], b: [f32; 3]| {
        colorblind::delta_e2000(colorblind::lab(a.map(|c| f32::from(c) / 255.0)), colorblind::lab(b))
    };
    let mut out = Vec::new();
    for t in types {
        let bg = bg_of(t);
        let bgf = [f32::from(bg[0]) / 255.0, f32::from(bg[1]) / 255.0, f32::from(bg[2]) / 255.0];
        let cs = callsigns.get(&t.id).cloned().unwrap_or_else(|| crate::strategic_icons::callsign(&t.name, &t.id));
        let tile_a = crate::command_card::symbol_icon(t, armies[0], bg, &cs);
        let tile_b = crate::command_card::symbol_icon(t, armies[1], bg, &cs);
        let mut vs_tile: Vec<f32> = Vec::new();
        let mut ab: Vec<f32> = Vec::new();
        for (pa, pb) in tile_a.pixels.chunks(4).zip(tile_b.pixels.chunks(4)) {
            let a3 = [pa[0], pa[1], pa[2]];
            // Symbol pixels: the army-coloured fill (close to army A's
            // colour), not the black ink, white bars or callsign.
            if de(a3, armies[0]) < 25.0 {
                vs_tile.push(de(a3, bgf));
                ab.push(de(a3, [f32::from(pb[0]) / 255.0, f32::from(pb[1]) / 255.0, f32::from(pb[2]) / 255.0]));
            }
        }
        out.push(SymbolRow {
            unit: t.id.clone(),
            callsign: cs,
            symbol_vs_tile: median(vs_tile),
            tile_vs_panel: de([bg[0], bg[1], bg[2]], panel),
            army_ab: median(ab),
        });
    }
    out
}

/// `farust readability-audit [GAME_DIR] [--json] [--map MAP]... [--spots N] [--size WxH]
/// [--distance D] [--icon-distances A,B] [--factions a,b] [--snapshots DIR [--all-frames]]
/// [--outline] [--survey]`.
pub fn cmd_readability_audit(args: &[String]) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps: Vec<String> = Vec::new();
    let mut json = false;
    let mut survey = false;
    let mut outline = false;
    let mut symbols = false;
    let mut battlefield = false;
    let mut all_frames = false;
    let mut spots = 2usize;
    let (mut width, mut height) = (1920u32, 1080u32);
    let mut distance = MESH_DISTANCE;
    let mut icon_distances = ICON_DISTANCES.to_vec();
    let mut snapshot_dir = None;
    let mut factions = Vec::new();
    let mut it = args.iter().skip(2);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--survey" => survey = true,
            "--outline" => outline = true,
            "--symbols" => symbols = true,
            "--battlefield-symbols" => battlefield = true,
            "--all-frames" => all_frames = true,
            "--map" => maps.extend(it.next().ok_or("--map needs a map id")?.split(',').map(str::to_string)),
            "--spots" => spots = it.next().and_then(|v| v.parse().ok()).ok_or("--spots needs a number")?,
            "--distance" => distance = it.next().and_then(|v| v.parse().ok()).ok_or("--distance needs a number")?,
            "--icon-distances" => {
                icon_distances = it
                    .next()
                    .ok_or("--icon-distances needs a list")?
                    .split(',')
                    .filter(|v| !v.trim().is_empty())
                    .map(|v| v.trim().parse::<f32>().map_err(|_| format!("bad distance {v}")))
                    .collect::<Result<_, _>>()?
            }
            "--snapshots" => snapshot_dir = Some(PathBuf::from(it.next().ok_or("--snapshots needs a directory")?)),
            "--factions" => {
                factions = it.next().ok_or("--factions needs a list")?.split(',').map(str::to_string).collect()
            }
            "--size" => {
                let v = it.next().ok_or("--size needs WxH")?;
                let (a, b) = v.split_once('x').ok_or("--size needs WxH")?;
                width = a.parse().map_err(|_| "--size needs WxH")?;
                height = b.parse().map_err(|_| "--size needs WxH")?;
            }
            s if s.starts_with("--") => return Err(format!("readability-audit: unknown flag {s}")),
            s => game_dir = Some(PathBuf::from(s)),
        }
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    if survey {
        for m in crate::scenario::list_maps(&game_dir)? {
            if let Ok(ctx) = crate::skirmish::MapContext::load(&game_dir, &m.id) {
                let l = &ctx.scmap.lighting;
                println!(
                    "{:<10} {:<14} {:<22} mult {:.2} sun {:?} ambience {:?} fill {:?}",
                    m.id,
                    tileset(&ctx.scmap),
                    ctx.map_name,
                    l.lighting_multiplier,
                    l.sun_color,
                    l.sun_ambience,
                    l.shadow_fill_color
                );
            }
        }
        return Ok(());
    }
    if maps.is_empty() {
        maps = DEFAULT_MAPS.iter().map(|s| s.to_string()).collect();
    }
    if symbols {
        // Phase 149: CPU symbol-tile audit (no GPU, works without an install
        // for the synthetic/content catalogs the caller loaded via mods).
        let mods = crate::mods::active()?;
        let catalog = crate::skirmish::Catalog::load_with_mods(&game_dir, &mods)?;
        let rows = symbol_tile_rows(&catalog);
        let fails = rows.iter().filter(|r| !r.ok()).count();
        println!(
            "symbol-tile audit: {} tiles checked (symbol vs tile, tile vs panel, army A vs B; gates dE00 >= {MIN_UNIT_DE} / {MIN_RENDERED_ARMY_DE})",
            rows.len()
        );
        for r in rows.iter().filter(|r| !r.ok()).take(12) {
            println!(
                "  below: {} ({}) symbol-vs-tile {:.1} tile-vs-panel {:.1} army-AB {:.1}",
                r.unit, r.callsign, r.symbol_vs_tile, r.tile_vs_panel, r.army_ab
            );
        }
        println!(
            "symbol tiles: {}",
            if fails == 0 { "every tile above the gates".to_string() } else { format!("{fails} tile(s) below a gate") }
        );
        if fails > 0 {
            return Err(format!("{fails} symbol tile(s) below the gates"));
        }
        return Ok(());
    }
    let opts = AuditOptions {
        game_dir: game_dir.clone(),
        maps,
        spots_per_map: spots,
        width,
        height,
        distance,
        icon_distances,
        snapshot_dir,
        factions,
        outline,
        battlefield_symbols: battlefield,
        all_frames,
    };
    let res = run_audit(&opts)?;
    let rows = &res.rows;
    let fails = rows.iter().filter(|r| !r.ok()).count();
    if json {
        println!("{}", rows_json(&res));
    } else {
        let layers = 1 + opts.icon_distances.len();
        println!(
            "readability audit: {} units placed x {layers} layers (meshes at camera distance {}, icons at {:?}), {} measured, {}x{}; gates: vs terrain dE00 >= {MIN_UNIT_DE}, army A vs B dE00 >= {MIN_RENDERED_ARMY_DE} (normal: standard palette; protan / deutan / tritan: colour-blind palette)",
            res.placed,
            opts.distance,
            opts.icon_distances,
            rows.len(),
            opts.width,
            opts.height
        );
        for s in &res.skipped {
            println!("  skipped: {s}");
        }
        for l in summarize(rows) {
            println!("{l}");
        }
        let mut worst: Vec<&UnitRow> = rows.iter().filter(|r| !r.ok()).collect();
        worst.sort_by(|a, b| a.vs_terrain[0].px_de.total_cmp(&b.vs_terrain[0].px_de));
        for r in worst.iter().take(12) {
            println!(
                "  below: {} {} {} {}:{} army {} dE00 normal {:.1} protan {:.1} deutan {:.1} tritan {:.1} lum {:.2} army-AB {}",
                r.layer,
                r.map,
                r.terrain,
                r.faction,
                r.unit,
                r.army,
                r.vs_terrain[0].px_de,
                r.vs_terrain[1].px_de,
                r.vs_terrain[2].px_de,
                r.vs_terrain[3].px_de,
                r.vs_terrain[0].lum_ratio,
                r.vs_other_army.map_or("-".into(), |d| format!("{:.1}/{:.1}/{:.1}/{:.1}", d[0], d[1], d[2], d[3]))
            );
        }
        if battlefield {
            // Phase 149: mesh renders below the gate whose unit's strategic
            // icon (icon layer, same unit) passes are rescued by the
            // battlefield symbol the player actually sees at close zoom.
            let rescued = rows
                .iter()
                .filter(|r| r.is_mesh() && !r.ok())
                .filter(|m| rows.iter().any(|i| !i.is_mesh() && i.unit == m.unit && i.faction == m.faction && i.ok()))
                .count();
            let mesh_below = rows.iter().filter(|r| r.is_mesh() && !r.ok()).count();
            println!(
                "battlefield symbols: {rescued} of {mesh_below} mesh render(s) below the gate are rescued by a passing strategic/battlefield symbol"
            );
        }
        println!(
            "readability: {}",
            if fails == 0 {
                "every unit above the gates".to_string()
            } else {
                format!("{fails} unit render(s) below a gate")
            }
        );
    }
    if fails > 0 { Err(format!("{fails} unit render(s) below the readability gates")) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;
    use crate::skirmish::{ArmySetup, Catalog, Faction, Skirmish};

    fn world_with(factions: &[&str], armies: &[usize]) -> Skirmish {
        let mut cat = crate::skirmish::tests::test_catalog();
        for (i, k) in factions.iter().enumerate() {
            cat.factions[i].key = (*k).to_string();
        }
        let setups: Vec<ArmySetup> = armies
            .iter()
            .enumerate()
            .map(|(i, &f)| ArmySetup {
                name: format!("A{i}"),
                faction: f,
                start: ((40 + 60 * i as i64) * SCALE, 50 * SCALE),
                team: i as u8,
            })
            .collect();
        Skirmish::new(
            cat,
            crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE),
            (256 * SCALE, 256 * SCALE),
            vec![],
            &setups,
            1,
        )
        .unwrap()
    }

    fn content_factions() -> Vec<Faction> {
        let m = crate::mods::Mod::load_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content/farust-content"),
        )
        .expect("content package");
        crate::faction::mod_factions(&[m]).expect("content factions").iter().map(Faction::from_def).collect()
    }

    fn assert_distinct(p: &[[f32; 3]], what: &str) {
        for i in 0..p.len() {
            for j in i + 1..p.len() {
                let d = colorblind::distance(p[i], p[j], Cvd::Normal);
                assert!(d >= MIN_ARMY_DE, "{what}: armies {i} and {j} only dE00 {d:.1} apart");
            }
        }
    }

    #[test]
    fn thresholds_are_pinned() {
        assert_eq!(MIN_UNIT_DE, 10.0);
        assert_eq!(MIN_RENDERED_ARMY_DE, 10.0);
        assert_eq!(MIN_ARMY_DE, 20.0);
        assert_eq!(MIN_TEAM_COVER, 0.05);
        const { assert!(MIN_UNIT_DE >= colorblind::MIN_TEAM_DE) };
        assert_eq!((MIN_RING_PX, MIN_RING_RADIUS_PX, MIN_BAR_H_PX, MIN_BAR_W_PX), (2.0, 7.0, 3.0, 18.0));
    }

    /// The reported bug: a content faction on army 1 and UEF on army 2 (or a mirror match) gave
    /// both armies the same blue in game, on the minimap and in the scoreboard.
    #[test]
    fn every_army_gets_its_own_colour() {
        // Mirror matches of every FA faction.
        for k in ["uef", "cybran", "aeon", "seraphim"] {
            let w = world_with(&[k, k], &[0, 0]);
            let p = crate::play::army_palette(&w);
            assert_distinct(&p[..2], &format!("{k} mirror"));
            assert_eq!(crate::play::army_rgb(&w, 0), p[0]);
            assert_eq!(crate::play::army_rgb(&w, 1), p[1]);
        }
        // A faction without colour of its own on army 1 next to UEF (the old code gave both
        // `0.22, 0.56, 0.98`).
        let w = world_with(&["rustborn", "uef"], &[0, 1]);
        assert_distinct(&crate::play::army_palette(&w)[..2], "content + uef");
        // Eight armies of one faction.
        let p =
            assign_army_colours(&(0..8).map(|s| (s, Some(colorblind::STANDARD.teams[0]))).collect::<Vec<_>>(), false);
        assert_distinct(&p, "8 x uef");
        // FA factions keep their established colours when they do not collide.
        let p = assign_army_colours(
            &[(0, Some(colorblind::STANDARD.teams[1])), (1, Some(colorblind::STANDARD.teams[0]))],
            false,
        );
        assert_eq!(p[0], colorblind::STANDARD.teams[1]);
        assert_eq!(p[1], colorblind::STANDARD.teams[0]);
        // Colour-blind mode: the audited per-slot Okabe–Ito colours.
        assert_eq!(assign_army_colours(&[(0, Some([1.0, 0.0, 0.0])), (1, None)], true), colorblind::COLORBLIND_TEAMS);
    }

    #[test]
    fn all_seven_factions_pair_up_with_distinct_colours() {
        let mut facs: Vec<Faction> = ["uef", "cybran", "aeon", "seraphim"]
            .iter()
            .map(|k| Faction { key: (*k).to_string(), ..Faction::default() })
            .collect();
        let content = content_factions();
        assert_eq!(content.len(), 3, "bloom, lattice, rustborn");
        for f in &content {
            let c = faction_team_colour(f).expect("content factions have a theme colour");
            let sat = c.iter().copied().fold(0.0f32, f32::max) - c.iter().copied().fold(1.0f32, f32::min);
            assert!(sat > 0.25, "{}: team colour {c:?} is nearly grey", f.key);
        }
        facs.extend(content);
        for a in &facs {
            for b in &facs {
                let p = assign_army_colours(&[(0, faction_team_colour(a)), (1, faction_team_colour(b))], false);
                assert_distinct(&p[..2], &format!("{} vs {}", a.key, b.key));
            }
        }
        // A seven-army free-for-all of all seven factions.
        let all: Vec<(usize, Option<[f32; 3]>)> =
            facs.iter().enumerate().map(|(i, f)| (i, faction_team_colour(f))).collect();
        assert_distinct(&assign_army_colours(&all, false)[..7], "seven factions");
    }

    #[test]
    fn unit_tint_is_the_army_colour_in_linear_light() {
        let t = crate::play::unit_team_tint([0.22, 0.56, 0.98]);
        assert!((t[0] - 0.0399).abs() < 1e-3 && (t[1] - 0.2747).abs() < 1e-3 && (t[2] - 0.9560).abs() < 1e-3, "{t:?}");
        assert_eq!(t[3], 0.45);
        assert_eq!(crate::play::TEAM_MASK_STRENGTH, 1.0, "FA lerps the albedo fully to the team colour");
    }

    #[test]
    fn contrast_metrics_behave() {
        let grey = vec![[128u8, 128, 128]; 16];
        let c = contrast(&grey, &grey, Cvd::Normal);
        assert_eq!((c.px_de, c.de), (0.0, 0.0));
        assert!((c.lum_ratio - 1.0).abs() < 1e-6);
        let black = vec![[0u8, 0, 0]; 16];
        let white = vec![[255u8, 255, 255]; 16];
        let c = contrast(&black, &white, Cvd::Normal);
        assert!(c.px_de > 90.0 && (c.lum_ratio - 21.0).abs() < 0.01, "{c:?}");
        // Half the pixels like the ground, half far off: the median follows the majority.
        let mut mixed = grey.clone();
        for p in mixed.iter_mut().take(9) {
            *p = [20, 20, 20];
        }
        assert!(contrast(&mixed, &grey, Cvd::Normal).px_de > MIN_UNIT_DE);
        assert_eq!(team_change(&grey, &grey, Cvd::Normal), 0.0);
        // One changed pixel of 40 stays under the 95th percentile; a team panel of 4 does not.
        let grey40 = vec![[128u8, 128, 128]; 40];
        let mut red = grey40.clone();
        red[0] = [200, 30, 30];
        assert_eq!(team_change(&grey40, &red, Cvd::Normal), 0.0);
        for p in red.iter_mut().take(4) {
            *p = [200, 30, 30];
        }
        assert!(team_change(&grey40, &red, Cvd::Normal) > MIN_RENDERED_ARMY_DE);
        // Mean in linear light: black + white averages to sRGB ~0.735, not 0.5.
        let m = mean_srgb(&[[0, 0, 0], [255, 255, 255]]);
        assert!((m[0] - 0.735).abs() < 0.01, "{m:?}");
        // Red / green collapse for deuteranopes.
        let r = vec![[200u8, 60, 50]; 4];
        let g = vec![[110u8, 140, 50]; 4];
        assert!(contrast(&r, &g, Cvd::Deuteranopia).px_de < contrast(&r, &g, Cvd::Normal).px_de * 0.6);
    }

    #[test]
    fn overlays_keep_their_pixel_floors_at_every_zoom() {
        for (dist, h) in [(40.0, 1080.0), (220.0, 1080.0), (290.0, 1080.0), (220.0, 2160.0), (220.0, 720.0)] {
            let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
            cam.target = [256.0, 20.0, 256.0];
            cam.distance = dist;
            cam.pitch = 0.95;
            let pos = cam.target;
            let zb = (dist / 320.0).clamp(1.0, 3.2);
            for radius in [0.3, 1.0, 4.0] {
                let ov = overlay_sizes(&cam, pos, h, radius, zb);
                let wpp = world_per_px(&cam, pos, h);
                let px = |v: f32| v / wpp;
                assert!(
                    px(ov.ring_width * cam.pitch.sin()) >= px_floor(MIN_RING_PX, h) - 1e-3,
                    "{dist} {h} {radius} {ov:?}"
                );
                assert!(px(ov.ring_radius) >= px_floor(MIN_RING_RADIUS_PX, h) - 1e-3);
                assert!(px(ov.bar_height * cam.pitch.cos()) >= px_floor(MIN_BAR_H_PX, h) - 1e-3);
                assert!(px(ov.bar_width) >= px_floor(MIN_BAR_W_PX, h) - 1e-3);
                assert!(ov.ring_width <= ov.ring_radius * 0.5 + 1e-6);
            }
        }
        // Close up the old world sizes stay (no change to the look when they are big enough).
        let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
        cam.distance = 30.0;
        cam.pitch = 0.95;
        let ov = overlay_sizes(&cam, cam.target, 1080.0, 2.0, 1.0);
        assert_eq!((ov.ring_radius, ov.bar_width), (2.0 + 0.55, 3.2));
    }

    /// Phase 175a: the hoisted per-frame context is bit-identical to the per-unit reference
    /// functions (same vertices, so the 3D bars and rings stay pixel-identical).
    #[test]
    fn phase175_bar_layout_ctx_matches_reference_bit_for_bit() {
        for (dist, pitch, yaw) in [(30.0f32, 0.95f32, 0.0f32), (85.0, 0.9, 0.5), (260.0, 1.2, 2.0), (900.0, 0.4, -1.0)]
        {
            for h in [720.0f32, 1080.0, 1440.0, 2160.0] {
                let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
                cam.distance = dist;
                cam.pitch = pitch;
                cam.yaw = yaw;
                let ctx = BarLayoutCtx::new(&cam, h);
                for (dx, dz) in [(0.0f32, 0.0f32), (37.5, -12.25), (-140.0, 90.0)] {
                    let pos = [cam.target[0] + dx, cam.target[1] + 1.5, cam.target[2] + dz];
                    for foot in [0.3f32, 1.0, 4.5, 18.0] {
                        let (a, b) = (bar_layout(&cam, pos, h, foot), ctx.bar_layout(pos, foot));
                        let bits = |l: BarLayout| {
                            [l.width, l.height, l.frame_w, l.frame_h, l.shield_height, l.stack_gap, l.width_px]
                                .map(f32::to_bits)
                        };
                        assert_eq!(bits(a), bits(b), "bar dist={dist} h={h} foot={foot}");
                        for zb in [1.0f32, 2.5] {
                            let (a, b) = (overlay_sizes(&cam, pos, h, foot, zb), ctx.overlay_sizes(pos, foot, zb));
                            assert_eq!(a, b, "ring dist={dist} h={h} r={foot} zb={zb}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn phase149_bars_stay_at_the_base_within_the_projected_footprint() {
        // Small / large units, a structure and (via a tall footprint) an
        // aircraft at three zooms: bar rect vs the unit's projected rect.
        for dist in [40.0f32, 130.0, 400.0] {
            for (name, foot) in [("small", 1.2f32), ("large", 6.0), ("structure", 16.0), ("aircraft", 4.0)] {
                let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
                cam.distance = dist;
                cam.pitch = 0.95;
                let b = bar_layout(&cam, cam.target, 1080.0, foot);
                assert!(
                    b.width_px <= b.projected_px.max(px_floor(MIN_BAR_W_PX, 1080.0)) + 1e-3,
                    "{name}@{dist}: bar {}px wider than projected {}px",
                    b.width_px,
                    b.projected_px
                );
                assert!(b.width_px >= px_floor(MIN_BAR_W_PX, 1080.0) - 1e-3, "{name}@{dist}: pixel minimum");
                // Anchored at the base: a fixed small offset, never the radius.
                assert!(b.y_offset < 0.5, "{name}@{dist}: bar floats {} m above the base", b.y_offset);
                assert!(b.height < b.width, "{name}@{dist}: bar must stay thin");
            }
        }
        // A large structure must not get the old radius-wide bar.
        let mut cam = crate::camera::OrbitCamera::for_map(512.0, 512.0, 20.0, 16.0 / 9.0);
        cam.distance = 130.0;
        cam.pitch = 0.95;
        let b = bar_layout(&cam, cam.target, 1080.0, 16.0);
        assert!(b.width <= 16.0, "structure bar {} m", b.width);
    }

    #[test]
    fn phase149_symbol_tiles_pass_contrast_on_synthetic_catalog() {
        let cat = crate::skirmish::tests::test_catalog();
        let rows = symbol_tile_rows(&cat);
        assert_eq!(rows.len(), cat.types.len());
        for r in &rows {
            assert!(r.symbol_vs_tile > 0.0, "{}: no symbol pixels measured", r.unit);
            assert!(!r.callsign.is_empty(), "{}", r.unit);
        }
        // Tile backgrounds are dark tints: they must stand off the panel.
        assert!(rows.iter().all(|r| r.tile_vs_panel >= MIN_UNIT_DE), "{rows:?}");
    }

    #[test]
    fn shader_families_follow_fa_art_ids() {
        use crate::scene::{ShaderFamily as F, shader_family};
        assert_eq!(shader_family("uel0201"), F::Unit);
        assert_eq!(shader_family("XEL0305"), F::Unit);
        assert_eq!(shader_family("url0107"), F::Insect);
        assert_eq!(shader_family("ual0201"), F::Aeon);
        assert_eq!(shader_family("xsl0201"), F::Seraphim);
        assert_eq!(shader_family("BLOOM_SEEDLING"), F::Unit);
        assert_eq!(shader_family("rustborn_brawler"), F::Unit);
        let cat = Catalog::default();
        assert_eq!(crate::play::unit_light_model(&cat, "URL0107"), -1.0);
        assert_eq!(crate::play::unit_light_model(&cat, "UEL0201"), 0.0);
    }

    #[test]
    fn seraphim_albedo_gets_fa_falloff_and_reflection_baked_in() {
        use crate::dds_decode::RgbaImage;
        // Dark albedo (FA's Seraphim art averages sRGB 36) with a falloff weight in alpha.
        let albedo = RgbaImage { width: 2, height: 1, pixels: vec![36, 37, 31, 255, 36, 37, 31, 0] };
        let spec = RgbaImage { width: 2, height: 1, pixels: vec![186, 149, 2, 0, 0, 149, 2, 0] };
        let s = crate::scene::pack_unit_albedo(albedo.clone(), Some(&spec), "xsl0201");
        assert!(s.pixels[0] > 200, "full falloff weight lifts the panel to silver: {:?}", &s.pixels[..4]);
        assert!(s.pixels[4] == 36, "no falloff, no reflection: unchanged");
        assert_eq!(s.pixels[3], 0, "alpha is the (empty) team mask afterwards");
        // Other factions: unchanged packing.
        assert_eq!(
            crate::scene::pack_unit_albedo(albedo.clone(), Some(&spec), "uel0201"),
            crate::scene::pack_albedo_team_mask(albedo, Some(&spec))
        );
    }

    #[test]
    fn unit_shader_is_fa_compute_light_in_gamma_space() {
        let (_, inst, _) = crate::viewer::shadow_variant_sources(true);
        for needle in [
            "let pre_light = u.sun_color.rgb * (ndotl * shadow * sun_k) + u.unit_light.rgb;",
            "let light = u.sun_dir.w * pre_light + u.ambient_color.rgb * (vec3<f32>(1.0) - pre_light);",
            "var lit_g = base_g * max(light, vec3<f32>(0.0));",
            "var lit = pow(lit_g, vec3<f32>(2.2))",
            "let sun_k = select(1.0, 2.0, in.flags.y < -0.5);",
        ] {
            assert!(inst.contains(needle), "instanced shader lost: {needle}");
        }
        // The rim is gated on the setting (0 = off) and on team-masked meshes.
        assert!(inst.contains("if (u.unit_light.w > 0.0 && in.flags.w > 0.5 && in.flags.z < 0.5)"));
        assert_eq!(crate::settings::unit_outline_strength(), 0.0, "off by default");
    }

    #[test]
    fn layers_gate_army_colour_and_pixels_stay_with_their_unit() {
        let c = Contrast { px_de: 20.0, de: 20.0, lum_ratio: 2.0 };
        let mut r = UnitRow {
            layer: format!("mesh@{MESH_DISTANCE}"),
            map: "M".into(),
            terrain: "t".into(),
            faction: "seraphim".into(),
            unit: "XSL0201".into(),
            army: 0,
            pixels: 50,
            team_cover: 0.0,
            terrain_noise: 3.0,
            vs_terrain: [c; 4],
            vs_other_army: Some([0.0; 4]),
        };
        // A mesh without team panels (FA's Seraphim art) is not gated on army colour ...
        assert!(r.is_mesh() && r.ok());
        // ... its strategic icon always is (icons are tinted with the army colour).
        r.layer = format!("icon@{}", ICON_DISTANCES[0]);
        assert!(!r.is_mesh() && !r.ok());
        r.vs_other_army = Some([30.0; 4]);
        assert!(r.ok());
        // The icon layer starts where Phase 141's icons are fully in; the mesh layer is below
        // their fade-in.
        assert!(crate::strategic_icons::icon_alpha(MESH_DISTANCE) == 0.0);
        assert!(ICON_DISTANCES.iter().all(|&d| crate::strategic_icons::icon_alpha(d) == 1.0));
        const { assert!(ICON_DISTANCES[1] < crate::mesh_lod::DECLUTTER_START, "no icon stacking in the audit") };

        // Pixel assignment: a unit that is not drawn (past its LOD cutoff) collects nothing
        // from a neighbour's pixels; each pixel goes to the nearest centre within its radius.
        let (w, h) = (40u32, 1u32);
        let drawn = |i: usize| (20..30).contains(&i);
        let px = assign_pixels(w, h, &[(0, 5.5, 0.5, 6.0), (1, 25.5, 0.5, 6.0)], 2, drawn);
        assert!(px[0].is_empty(), "{:?}", px[0]);
        assert_eq!(px[1], (20..30).collect::<Vec<_>>());
    }

    #[test]
    fn representative_set_and_terrain_helpers() {
        let cat = crate::skirmish::tests::test_catalog();
        let set = representative_units(&cat.factions[0], &cat);
        assert_eq!(set.first().map(String::as_str), Some("RC"), "commander first");
        assert!(
            set.contains(&"RENG".to_string()) && set.contains(&"RF".to_string()) && set.contains(&"RAIR".to_string())
        );
        assert!(set.len() >= 8);
        let paths = [
            "/env/evergreen2/layers/eg_grass001_albedo.dds",
            "/env/Evergreen2/layers/x.dds",
            "",
            "/env/evergreen/layers/macrotexture000_albedo.dds",
        ];
        assert_eq!(tileset_of(paths.into_iter()), "evergreen2");
        assert_eq!(tileset_of(std::iter::empty()), "unknown");
        assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![]), 0.0);
    }
}
