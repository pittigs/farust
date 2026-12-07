//! Phase 148: FA reference set & side-by-side harness.
//!
//! [`SHOTS`] is the 60-situation capture list of `docs/REFERENCE-SHOTS.md` in
//! code form. The owner takes each shot once in real Forged Alliance and puts
//! the PNG under `<user data dir>/farust/reference/` (FA output stays outside
//! the repository; only hashes and measured numbers ever come back).
//! `farust side-by-side SHOT_ID` renders the same map/camera in farust,
//! writes both images next to each other and reports measurable differences:
//! panel rectangles and icon size (layout shots), mean/percentile luminance
//! and colour (look shots), stage timing and peak radius from frame
//! differences (sequences). Camera match is by landmarks, so the report
//! states the scale difference and rescales before comparing; it never
//! claims pixel equality.
//!
//! Nothing here touches the sim: the farust side is a headless snapshot of a
//! fresh tick-0 skirmish, exactly like `farust play --snapshot`.

use std::path::{Path, PathBuf};

/// Zoom landmark of a shot (see the capture rules in `docs/REFERENCE-SHOTS.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zoom {
    /// Wheel fully in.
    Close,
    /// The ACU is about one sixth of the screen height tall.
    Play,
    /// First zoom step at which the ACU turns into its strategic icon.
    Icon,
    /// Wheel fully out.
    Map,
}

impl Zoom {
    pub fn label(self) -> &'static str {
        match self {
            Zoom::Close => "Z-close",
            Zoom::Play => "Z-play",
            Zoom::Icon => "Z-icon",
            Zoom::Map => "Z-map",
        }
    }

    /// Camera distance (world units) matching the landmark on a map of span
    /// `map_span`. `Icon` is FA's `IconFadeInZoom` (130); `Play` stays on the
    /// mesh side of it; `Map` frames the whole map like `OrbitCamera::for_map`.
    pub fn distance(self, map_span: f32) -> f32 {
        match self {
            Zoom::Close => 30.0,
            Zoom::Play => 80.0,
            Zoom::Icon => 130.0,
            Zoom::Map => map_span.max(64.0) * 1.25,
        }
    }
}

/// What a shot is compared for (drives which numbers the report leads with).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotKind {
    /// Panel rectangles, icon size, HUD coverage vs farust's `HudLayout`.
    Layout,
    /// Luminance / colour statistics of terrain and units.
    Look,
    /// Stage durations and peak radius from frame differences.
    Sequence,
}

impl ShotKind {
    pub fn label(self) -> &'static str {
        match self {
            ShotKind::Layout => "layout",
            ShotKind::Look => "look",
            ShotKind::Sequence => "sequence",
        }
    }
}

/// One named situation of the capture list. Mirrors one row of
/// `docs/REFERENCE-SHOTS.md`; a test keeps the two in sync by id.
#[derive(Debug, Clone, Copy)]
pub struct Shot {
    pub id: &'static str,
    /// Stock map id (`SCMP_009`, …) the shot is taken on.
    pub map: &'static str,
    /// Faction key of army 1 (`uef`, `cybran`, `aeon`, `seraphim`) or `any`.
    pub faction: &'static str,
    /// Exact setup line from the capture list (short form).
    pub setup: &'static str,
    pub zoom: Zoom,
    /// Camera detail beyond the zoom landmark (may be empty).
    pub camera: &'static str,
    pub kind: ShotKind,
    /// Frame sequence (`<ID>_000.png`, `_001.png`, …) instead of one PNG.
    pub sequence: bool,
    /// Phase(s) that cite this shot in their exit, e.g. `"140, 149"`.
    pub phase: &'static str,
}

#[allow(clippy::too_many_arguments)] // one argument per capture-list column, by design
const fn s(
    id: &'static str,
    map: &'static str,
    faction: &'static str,
    setup: &'static str,
    zoom: Zoom,
    camera: &'static str,
    kind: ShotKind,
    sequence: bool,
    phase: &'static str,
) -> Shot {
    Shot { id, map, faction, setup, zoom, camera, kind, sequence, phase }
}

/// The 60-shot capture list (batch 1: R-01…R-15, batch 2: R-16…R-60).
pub const SHOTS: &[Shot] = &[
    // Batch 1 — the phases awaiting sign-off.
    s("R-01", "SCMP_009", "uef", "tick 0, ACU selected", Zoom::Play, "on the ACU", ShotKind::Layout, false, "142"),
    s(
        "R-02",
        "SCMP_009",
        "uef",
        "one T1 engineer selected, T1 build tab open",
        Zoom::Play,
        "",
        ShotKind::Layout,
        false,
        "142",
    ),
    s(
        "R-03",
        "SCMP_009",
        "uef",
        "land factory selected with five units queued",
        Zoom::Play,
        "",
        ShotKind::Layout,
        false,
        "142",
    ),
    s(
        "R-04",
        "SCMP_009",
        "uef",
        "ACU and a land factory on flat ground, paused",
        Zoom::Close,
        "camera low",
        ShotKind::Look,
        false,
        "139",
    ),
    s(
        "R-05",
        "SCMP_009",
        "uef",
        "10 T1 tanks (UEL0201) on open ground, 3 damaged, 5 selected",
        Zoom::Play,
        "",
        ShotKind::Look,
        false,
        "140, 149",
    ),
    s("R-06", "SCMP_009", "uef", "same group as R-05", Zoom::Icon, "", ShotKind::Look, false, "141"),
    s("R-07", "SCMP_009", "uef", "10 minutes into a match against one AI", Zoom::Map, "", ShotKind::Look, false, "141"),
    s(
        "R-08",
        "SCMP_001",
        "uef",
        "T1 power generator flush against a land factory that is building",
        Zoom::Play,
        "",
        ShotKind::Look,
        false,
        "145",
    ),
    s(
        "R-09",
        "SCMP_001",
        "uef",
        "T1 mass storage flush against a working extractor, extractor selected",
        Zoom::Play,
        "",
        ShotKind::Layout,
        false,
        "145",
    ),
    s(
        "R-10",
        "SCMP_001",
        "uef",
        "engineer selected, T1 generator ghost held next to the factory, not yet placed",
        Zoom::Play,
        "",
        ShotKind::Look,
        false,
        "143, 145",
    ),
    s(
        "R-11",
        "SCMP_013",
        "any",
        "tick 0, nothing selected",
        Zoom::Play,
        "on the start position",
        ShotKind::Look,
        false,
        "146",
    ),
    s(
        "R-12",
        "SCMP_023",
        "any",
        "tick 0, nothing selected",
        Zoom::Play,
        "on the start position",
        ShotKind::Look,
        false,
        "146",
    ),
    s(
        "R-13",
        "SCMP_009",
        "any",
        "tick 0, nothing selected",
        Zoom::Play,
        "on the start position",
        ShotKind::Look,
        false,
        "146",
    ),
    s(
        "R-14",
        "SCMP_013",
        "uef",
        "UEF vs UEF, your ACU killed next to five enemy T1 tanks (Ctrl+K works)",
        Zoom::Play,
        "ACU centred",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-15",
        "SCMP_013",
        "uef",
        "UEF T1 tank shooting a Cybran T1 tank until it dies",
        Zoom::Close,
        "",
        ShotKind::Sequence,
        true,
        "144",
    ),
    // Batch 2 — HUD skins and details.
    s("R-16", "SCMP_009", "cybran", "tick 0, ACU selected", Zoom::Play, "on the ACU", ShotKind::Layout, false, "142"),
    s("R-17", "SCMP_009", "aeon", "tick 0, ACU selected", Zoom::Play, "on the ACU", ShotKind::Layout, false, "142"),
    s("R-18", "SCMP_009", "seraphim", "tick 0, ACU selected", Zoom::Play, "on the ACU", ShotKind::Layout, false, "142"),
    s("R-19", "SCMP_009", "uef", "30 mixed units selected at once", Zoom::Play, "", ShotKind::Layout, false, "142"),
    s(
        "R-20",
        "SCMP_009",
        "uef",
        "vs one AI, 5 minutes in, score panel collapsed",
        Zoom::Play,
        "",
        ShotKind::Layout,
        false,
        "142",
    ),
    s(
        "R-21",
        "SCMP_009",
        "uef",
        "same match as R-20, score panel open",
        Zoom::Play,
        "",
        ShotKind::Layout,
        false,
        "142",
    ),
    s(
        "R-22",
        "SCMP_009",
        "uef",
        "engineer selected, build tooltip shown (second frame R-22_001.png: order tooltip)",
        Zoom::Play,
        "",
        ShotKind::Layout,
        false,
        "142",
    ),
    s("R-23", "SCMP_009", "any", "pause menu open (Esc)", Zoom::Play, "", ShotKind::Layout, false, "142"),
    // Batch 2 — bases, each faction at T1/T2/T3.
    s(
        "R-24",
        "SCMP_009",
        "uef",
        "T1 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-25",
        "SCMP_009",
        "uef",
        "T2 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-26",
        "SCMP_009",
        "uef",
        "T3 base with shield up, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-27",
        "SCMP_009",
        "cybran",
        "T1 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-28",
        "SCMP_009",
        "cybran",
        "T2 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-29",
        "SCMP_009",
        "cybran",
        "T3 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-30",
        "SCMP_009",
        "aeon",
        "T1 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-31",
        "SCMP_009",
        "aeon",
        "T2 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-32",
        "SCMP_009",
        "aeon",
        "T3 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-33",
        "SCMP_009",
        "seraphim",
        "T1 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-34",
        "SCMP_009",
        "seraphim",
        "T2 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    s(
        "R-35",
        "SCMP_009",
        "seraphim",
        "T3 base, about 15 structures, paused",
        Zoom::Play,
        "over the base",
        ShotKind::Look,
        false,
        "140, 153",
    ),
    // Batch 2 — zoom ladder on one battle.
    s(
        "R-36",
        "SCMP_009",
        "uef",
        "200-unit battle mid-map, paused mid-fight",
        Zoom::Close,
        "on the front line",
        ShotKind::Look,
        false,
        "140, 141",
    ),
    s("R-37", "SCMP_009", "uef", "same battle as R-36, same centre", Zoom::Play, "", ShotKind::Look, false, "140, 141"),
    s("R-38", "SCMP_009", "uef", "same battle as R-36, same centre", Zoom::Icon, "", ShotKind::Look, false, "140, 141"),
    s("R-39", "SCMP_009", "uef", "same battle as R-36", Zoom::Map, "", ShotKind::Look, false, "140, 141"),
    // Batch 2 — weapon impacts and deaths (sequences).
    s(
        "R-40",
        "SCMP_009",
        "uef",
        "T1 mobile artillery shelling open ground",
        Zoom::Close,
        "on the impact point",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-41",
        "SCMP_009",
        "cybran",
        "T2 mobile missile launcher firing at a building",
        Zoom::Close,
        "on the target",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-42",
        "SCMP_009",
        "uef",
        "T3 heavy artillery shelling open ground",
        Zoom::Play,
        "on the impact point",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-43",
        "SCMP_009",
        "uef",
        "T1 bomber run over five enemy T1 tanks",
        Zoom::Play,
        "targets centred",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-44",
        "SCMP_009",
        "cybran",
        "T2 gunship killing one UEF T1 tank",
        Zoom::Close,
        "on the tank",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-45",
        "SCMP_009",
        "aeon",
        "T1 attack submarine torpedoing a UEF T1 frigate, south sea",
        Zoom::Play,
        "on the frigate",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-46",
        "SCMP_009",
        "aeon",
        "T2 shield generator under T1 artillery fire",
        Zoom::Close,
        "on the shield",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-47",
        "SCMP_009",
        "cybran",
        "T2 tactical missile hitting a T1 factory",
        Zoom::Play,
        "on the factory",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-48",
        "SCMP_009",
        "uef",
        "T3 heavy assault bot (UEL0303) killed by point defence",
        Zoom::Close,
        "",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-49",
        "SCMP_009",
        "cybran",
        "experimental (URL0401 Monkeylord) killed by concentrated fire",
        Zoom::Play,
        "",
        ShotKind::Sequence,
        true,
        "144",
    ),
    s(
        "R-50",
        "SCMP_009",
        "uef",
        "strategic nuke (UEB2305) impact on open ground",
        Zoom::Play,
        "impact centred",
        ShotKind::Sequence,
        true,
        "144",
    ),
    // Batch 2 — remaining terrain tilesets.
    s(
        "R-51",
        "SCMP_015",
        "any",
        "tick 0, nothing selected (desert tileset)",
        Zoom::Play,
        "on the start position",
        ShotKind::Look,
        false,
        "146",
    ),
    s(
        "R-52",
        "SCMP_017",
        "any",
        "tick 0, nothing selected (red barrens tileset)",
        Zoom::Play,
        "on the start position",
        ShotKind::Look,
        false,
        "146",
    ),
    s(
        "R-53",
        "X1MP_017",
        "any",
        "tick 0, nothing selected (tropical tileset)",
        Zoom::Play,
        "on the start position",
        ShotKind::Look,
        false,
        "146",
    ),
    s(
        "R-54",
        "X1MP_006",
        "any",
        "tick 0, nothing selected (geothermal tileset)",
        Zoom::Play,
        "on the start position",
        ShotKind::Look,
        false,
        "146",
    ),
    s(
        "R-55",
        "X1MP_009",
        "any",
        "tick 0, nothing selected (crystalline tileset)",
        Zoom::Play,
        "on the start position",
        ShotKind::Look,
        false,
        "146",
    ),
    // Batch 2 — water, sky, motion.
    s(
        "R-56",
        "SCMP_009",
        "any",
        "shoreline south of start 1, nothing selected",
        Zoom::Close,
        "camera low",
        ShotKind::Look,
        false,
        "153",
    ),
    s(
        "R-57",
        "SCMP_009",
        "uef",
        "T1 frigate moving in the south sea",
        Zoom::Play,
        "following the ship",
        ShotKind::Look,
        false,
        "153",
    ),
    s(
        "R-58",
        "SCMP_009",
        "any",
        "camera tilted up towards the horizon",
        Zoom::Play,
        "tilted",
        ShotKind::Look,
        false,
        "153",
    ),
    s(
        "R-59",
        "SCMP_009",
        "uef",
        "column of 10 T1 tanks ordered 90 degrees sideways on flat ground",
        Zoom::Play,
        "column centred",
        ShotKind::Sequence,
        true,
        "151",
    ),
    s(
        "R-60",
        "SCMP_009",
        "uef",
        "one T1 bomber: attack pass, turn, landing approach to an air staging pad",
        Zoom::Play,
        "following the bomber",
        ShotKind::Sequence,
        true,
        "151",
    ),
];

/// Normalises a user-typed shot id: `r-05`, `R05`, `5` and `R-05` all mean
/// `R-05`. Returns `None` for anything that is not `R-` plus a number.
pub fn normalize_id(raw: &str) -> Option<String> {
    let t = raw.trim().to_ascii_uppercase();
    let digits = t.strip_prefix("R-").or_else(|| t.strip_prefix('R')).unwrap_or(&t);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u32 = digits.parse().ok()?;
    Some(format!("R-{n:02}"))
}

/// Finds a shot by id (any spelling [`normalize_id`] accepts).
pub fn find_shot(raw: &str) -> Option<&'static Shot> {
    let id = normalize_id(raw)?;
    SHOTS.iter().find(|shot| shot.id == id)
}

/// Directory the owner's FA captures live in (created on demand by callers).
pub fn reference_dir() -> PathBuf {
    crate::savegame::data_dir("reference")
}

/// Where shot `shot`'s FA image is expected under `dir`. Sequences use the
/// first frame (`<ID>_000.png`); [`seq_frame_paths`] lists them all.
pub fn fa_path_in(dir: &Path, shot: &Shot) -> PathBuf {
    if shot.sequence { dir.join(format!("{}_000.png", shot.id)) } else { dir.join(format!("{}.png", shot.id)) }
}

/// All existing sequence frames of `shot` under `dir`, in capture order
/// (`<ID>_000.png`, `_001.png`, …; stops at the first gap). For stills this
/// is the single `<ID>.png` when present.
pub fn seq_frame_paths(dir: &Path, shot: &Shot) -> Vec<PathBuf> {
    if !shot.sequence {
        let p = fa_path_in(dir, shot);
        return if p.is_file() { vec![p] } else { Vec::new() };
    }
    let mut out = Vec::new();
    for i in 0..10_000 {
        let p = dir.join(format!("{}_{i:03}.png", shot.id));
        if !p.is_file() {
            break;
        }
        out.push(p);
    }
    out
}

/// SHA-256 of a file's bytes, hex (the only thing about an FA image that may
/// be quoted in the repository).
pub fn file_sha256(path: &Path) -> Result<String, String> {
    let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(crate::sha256::hex(&crate::sha256::digest(&data)))
}

// ---------------------------------------------------------------------------
// Image statistics (pure math on RGBA8 slices; no game data, no GPU)
// ---------------------------------------------------------------------------

fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// WCAG relative luminance of one sRGB8 pixel.
fn pixel_luminance(px: &[u8; 4]) -> f64 {
    let l = |k: usize| srgb_to_linear(f64::from(px[k]) / 255.0);
    0.2126 * l(0) + 0.7152 * l(1) + 0.0722 * l(2)
}

/// Colour and luminance statistics of one image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageStats {
    pub width: u32,
    pub height: u32,
    /// Mean colour, averaged in linear light, back in sRGB `0..1`.
    pub mean_rgb: [f64; 3],
    /// Mean WCAG relative luminance.
    pub mean_lum: f64,
    /// Luminance percentiles (`0..1` luminance, from a 256-bin histogram).
    pub lum_p10: f64,
    pub lum_p50: f64,
    pub lum_p90: f64,
}

/// Statistics of tightly packed RGBA8 pixels. Alpha is ignored (screenshots
/// are opaque); an empty slice yields zeroed stats of the given size.
pub fn image_stats(width: u32, height: u32, rgba: &[u8]) -> ImageStats {
    let px = rgba.as_chunks::<4>().0;
    if px.is_empty() {
        return ImageStats {
            width,
            height,
            mean_rgb: [0.0; 3],
            mean_lum: 0.0,
            lum_p10: 0.0,
            lum_p50: 0.0,
            lum_p90: 0.0,
        };
    }
    let mut lin = [0.0f64; 3];
    let mut lum_sum = 0.0f64;
    let mut hist = [0u64; 256];
    for p in px {
        for k in 0..3 {
            lin[k] += srgb_to_linear(f64::from(p[k]) / 255.0);
        }
        let lum = pixel_luminance(p);
        lum_sum += lum;
        hist[(lum.clamp(0.0, 1.0) * 255.0) as usize] += 1;
    }
    let n = px.len() as f64;
    let percentile = |q: f64| -> f64 {
        let target = (q * n).max(1.0);
        let mut acc = 0.0f64;
        for (bin, &count) in hist.iter().enumerate() {
            acc += count as f64;
            if acc >= target {
                return bin as f64 / 255.0;
            }
        }
        1.0
    };
    ImageStats {
        width,
        height,
        mean_rgb: lin.map(|a| linear_to_srgb(a / n)),
        mean_lum: lum_sum / n,
        lum_p10: percentile(0.10),
        lum_p50: percentile(0.50),
        lum_p90: percentile(0.90),
    }
}

/// Difference between two images' statistics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatsDiff {
    /// `farust − FA` per channel, sRGB `0..1`.
    pub d_mean_rgb: [f64; 3],
    /// CIEDE2000 between the two mean colours (the Phase 140 measure family).
    pub mean_delta_e: f32,
    /// `farust − FA` mean luminance.
    pub d_mean_lum: f64,
    /// WCAG contrast ratio of the two mean colours (`1..=21`).
    pub lum_ratio: f64,
    /// `farust − FA` for the p10/p50/p90 luminance percentiles.
    pub d_lum_p: [f64; 3],
}

/// Compares the statistics of the farust image `mine` against the FA image `fa`.
pub fn compare_stats(mine: &ImageStats, fa: &ImageStats) -> StatsDiff {
    let lab = |rgb: [f64; 3]| crate::colorblind::lab(rgb.map(|c| c as f32));
    let hi = mine.mean_lum.max(fa.mean_lum);
    let lo = mine.mean_lum.min(fa.mean_lum);
    StatsDiff {
        d_mean_rgb: [
            mine.mean_rgb[0] - fa.mean_rgb[0],
            mine.mean_rgb[1] - fa.mean_rgb[1],
            mine.mean_rgb[2] - fa.mean_rgb[2],
        ],
        mean_delta_e: crate::colorblind::delta_e2000(lab(mine.mean_rgb), lab(fa.mean_rgb)),
        d_mean_lum: mine.mean_lum - fa.mean_lum,
        lum_ratio: (hi + 0.05) / (lo + 0.05),
        d_lum_p: [mine.lum_p10 - fa.lum_p10, mine.lum_p50 - fa.lum_p50, mine.lum_p90 - fa.lum_p90],
    }
}

/// Nearest-neighbour resample of RGBA8 pixels to `(tw, th)`. Used to bring
/// the two sides to a common size before the pixel-difference numbers; the
/// report always states the scale that was applied.
pub fn resample_rgba(sw: u32, sh: u32, src: &[u8], tw: u32, th: u32) -> Vec<u8> {
    if sw == 0 || sh == 0 || tw == 0 || th == 0 || src.len() < (sw as usize * sh as usize * 4) {
        return Vec::new();
    }
    if sw == tw && sh == th {
        return src[..sw as usize * sh as usize * 4].to_vec();
    }
    let mut out = vec![0u8; tw as usize * th as usize * 4];
    for y in 0..th {
        let sy = (y as u64 * sh as u64 / th as u64) as usize;
        for x in 0..tw {
            let sx = (x as u64 * sw as u64 / tw as u64) as usize;
            let from = (sy * sw as usize + sx) * 4;
            let to = (y as usize * tw as usize + x as usize) * 4;
            out[to..to + 4].copy_from_slice(&src[from..from + 4]);
        }
    }
    out
}

/// Pixel difference of two same-size RGBA images (see
/// [`crate::playtest::compare_rgba`] for the identical measure on files).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelDiff {
    /// Mean absolute per-channel difference, `0..=255`.
    pub mean_abs: f64,
    /// Fraction of pixels with any channel off by more than 16.
    pub frac_changed: f64,
}

/// [`PixelDiff`] of `a` vs `b`, resampling `b` onto `a`'s size when needed.
/// The returned scale is `b_width / a_width` (how much bigger the FA image
/// is than the farust one when `a` is farust). `None` on empty input.
pub fn pixel_diff_scaled(aw: u32, ah: u32, a: &[u8], bw: u32, bh: u32, b: &[u8]) -> Option<(PixelDiff, f64)> {
    if aw == 0 || ah == 0 || bw == 0 || bh == 0 {
        return None;
    }
    let b_fit;
    let b_px: &[u8] = if bw == aw && bh == ah {
        b
    } else {
        b_fit = resample_rgba(bw, bh, b, aw, ah);
        &b_fit
    };
    let (pa, pb) = (a.as_chunks::<4>().0, b_px.as_chunks::<4>().0);
    let n = pa.len().min(pb.len());
    if n == 0 {
        return None;
    }
    let mut sum = 0u64;
    let mut changed = 0u64;
    for i in 0..n {
        let mut px_changed = false;
        for c in 0..4 {
            let d = (i32::from(pa[i][c]) - i32::from(pb[i][c])).unsigned_abs();
            sum += u64::from(d);
            px_changed |= d > 16;
        }
        changed += u64::from(px_changed);
    }
    Some((
        PixelDiff { mean_abs: sum as f64 / (n as f64 * 4.0), frac_changed: changed as f64 / n as f64 },
        f64::from(bw) / f64::from(aw),
    ))
}

/// The two sides next to each other at a common height (the smaller height,
/// nearest-neighbour), FA left, farust right, `gap` black pixels between.
/// Returns `(width, height, RGBA8)`.
pub fn compose_side_by_side(fa: (u32, u32, &[u8]), mine: (u32, u32, &[u8]), gap: u32) -> Option<(u32, u32, Vec<u8>)> {
    let h = fa.1.min(mine.1);
    if h == 0 || fa.0 == 0 || mine.0 == 0 {
        return None;
    }
    let scale_w = |w: u32, hh: u32| ((u64::from(w) * u64::from(h)) / u64::from(hh)).max(1) as u32;
    let (fw, mw) = (scale_w(fa.0, fa.1), scale_w(mine.0, mine.1));
    let fa_px = resample_rgba(fa.0, fa.1, fa.2, fw, h);
    let my_px = resample_rgba(mine.0, mine.1, mine.2, mw, h);
    if fa_px.is_empty() || my_px.is_empty() {
        return None;
    }
    let w = fw + gap + mw;
    let mut out = vec![0u8; w as usize * h as usize * 4];
    // Opaque black gap (alpha included); image rows overwrite their spans.
    for px in out.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    let blit = |out: &mut [u8], src: &[u8], sw: u32, x0: u32| {
        for y in 0..h as usize {
            let from = y * sw as usize * 4;
            let to = (y * w as usize + x0 as usize) * 4;
            out[to..to + sw as usize * 4].copy_from_slice(&src[from..from + sw as usize * 4]);
        }
    };
    blit(&mut out, &fa_px, fw, 0);
    blit(&mut out, &my_px, mw, fw + gap);
    Some((w, h, out))
}

// ---------------------------------------------------------------------------
// Sequence analysis: stage timing and peak radius from frame differences
// ---------------------------------------------------------------------------

/// One decoded frame (`width`, `height`, RGBA8).
pub type Frame = (u32, u32, Vec<u8>);

/// Timing and size of the visible action in a frame sequence, measured
/// against the first (calm) frame with the [`PixelDiff`] change test.
#[derive(Debug, Clone, PartialEq)]
pub struct SeqReport {
    pub frames: usize,
    /// Changed-pixel fraction of each frame vs frame 0 (frame 0 is 0).
    pub changed_frac: Vec<f64>,
    /// First frame whose changed fraction exceeds [`SEQ_ACTIVE_FRAC`].
    pub first_active: Option<usize>,
    /// Last frame above the threshold (the show is over after it).
    pub last_active: Option<usize>,
    /// Peak changed fraction and the frame it happens on.
    pub peak_frac: f64,
    pub peak_frame: usize,
    /// Peak radius in pixels: half the diagonal of the changed-pixel
    /// bounding box on the peak frame (0 when nothing changed).
    pub peak_radius_px: f64,
}

/// Changed fraction above which a frame counts as "the effect is on screen".
pub const SEQ_ACTIVE_FRAC: f64 = 0.001;

/// Analyses `frames` (all resampled onto frame 0's size). Needs at least two
/// frames; with fewer (or an empty frame 0) the report says so via `frames`
/// and zeroed peaks.
pub fn sequence_report(frames: &[Frame]) -> SeqReport {
    let mut rep = SeqReport {
        frames: frames.len(),
        changed_frac: vec![0.0; frames.len()],
        first_active: None,
        last_active: None,
        peak_frac: 0.0,
        peak_frame: 0,
        peak_radius_px: 0.0,
    };
    let Some((w, h, base)) = frames.first() else {
        return rep;
    };
    if *w == 0 || *h == 0 || base.is_empty() {
        return rep;
    }
    let mut peak_bbox: Option<(u32, u32, u32, u32)> = None;
    for (i, (fw, fh, px)) in frames.iter().enumerate().skip(1) {
        let fitted;
        let px: &[u8] = if fw == w && fh == h {
            px
        } else {
            fitted = resample_rgba(*fw, *fh, px, *w, *h);
            &fitted
        };
        let (pa, pb) = (base.as_chunks::<4>().0, px.as_chunks::<4>().0);
        let n = pa.len().min(pb.len());
        if n == 0 {
            continue;
        }
        let mut changed = 0u64;
        let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
        for (idx, (a, b)) in pa.iter().zip(pb).enumerate().take(n) {
            if (0..4).any(|c| (i32::from(a[c]) - i32::from(b[c])).unsigned_abs() > 16) {
                changed += 1;
                let (x, y) = (idx as u32 % w, idx as u32 / w);
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
        let frac = changed as f64 / n as f64;
        rep.changed_frac[i] = frac;
        if frac > SEQ_ACTIVE_FRAC {
            if rep.first_active.is_none() {
                rep.first_active = Some(i);
            }
            rep.last_active = Some(i);
        }
        if frac > rep.peak_frac {
            rep.peak_frac = frac;
            rep.peak_frame = i;
            peak_bbox = (changed > 0).then_some((x0, y0, x1, y1));
        }
    }
    if let Some((x0, y0, x1, y1)) = peak_bbox {
        let (dx, dy) = (f64::from(x1 - x0 + 1), f64::from(y1 - y0 + 1));
        rep.peak_radius_px = (dx * dx + dy * dy).sqrt() / 2.0;
    }
    rep
}

// ---------------------------------------------------------------------------
// Layout comparison: farust panel rectangles
// ---------------------------------------------------------------------------

/// One HUD panel rectangle in physical pixels (`x, y, w, h`).
#[derive(Debug, Clone, PartialEq)]
pub struct PanelRect {
    pub name: &'static str,
    pub rect: [f32; 4],
}

/// Panel rectangles of a farust [`crate::hud::HudLayout`], converted from
/// logical to physical pixels with the layout's scale. Layout shots compare
/// these numbers against the FA image (measured there by eye/tool; the
/// harness reports the farust side exactly and the FA size alongside).
pub fn panel_rects(layout: &crate::hud::HudLayout) -> Vec<PanelRect> {
    let s = layout.scale;
    let phys = |r: [f32; 4]| [r[0] * s, r[1] * s, r[2] * s, r[3] * s];
    let mut out = vec![
        PanelRect { name: "minimap", rect: phys(layout.minimap) },
        PanelRect { name: "orders", rect: phys(layout.orders_panel) },
        PanelRect { name: "build-card", rect: phys(layout.card.panel) },
        PanelRect { name: "bottom-cluster", rect: phys(layout.cluster) },
    ];
    for (i, r) in layout.top_panels.iter().enumerate() {
        out.push(PanelRect { name: if i == 0 { "economy" } else { "score/clock" }, rect: phys(*r) });
    }
    if let Some(q) = &layout.queue {
        out.push(PanelRect { name: "queue", rect: phys(q.panel) });
    }
    if let Some(uv) = &layout.unit_view {
        out.push(PanelRect { name: "unit-view", rect: phys(uv.panel) });
    }
    out
}

/// First build-slot size (physical px) of the layout, or `None` with no card.
pub fn icon_size_px(layout: &crate::hud::HudLayout) -> Option<(f32, f32)> {
    layout.card.slots.first().map(|r| (r[2] * layout.scale, r[3] * layout.scale))
}

/// Share of a `w`×`h` screen covered by `rects` (overlaps counted twice, so
/// pass disjoint panels — `bottom-cluster` already contains card+orders).
pub fn hud_coverage(rects: &[[f32; 4]], w: f32, h: f32) -> f64 {
    if w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    let area: f64 = rects.iter().map(|r| f64::from(r[2].max(0.0)) * f64::from(r[3].max(0.0))).sum();
    area / (f64::from(w) * f64::from(h))
}

// ---------------------------------------------------------------------------
// Comparison report
// ---------------------------------------------------------------------------

/// One side of a comparison (decoded + measured).
#[derive(Debug, Clone)]
pub struct SideReport {
    /// File the pixels came from (rendered snapshots: the written PNG).
    pub path: PathBuf,
    pub sha256: String,
    pub stats: ImageStats,
}

/// Everything `side-by-side` measured for one shot. `fa`/`mine`/`diff` are
/// `None` when that input was unavailable; `notes` says why in plain words.
#[derive(Debug, Clone)]
pub struct Comparison {
    pub shot: &'static Shot,
    /// Expected FA location (also set when the file is missing).
    pub fa_expected: PathBuf,
    pub fa: Option<SideReport>,
    /// Sequence analysis of the FA frames (sequence shots with ≥1 frame).
    pub fa_seq: Option<SeqReport>,
    pub mine: Option<SideReport>,
    /// Farust panel rectangles (layout shots rendered by the harness).
    pub panels: Vec<PanelRect>,
    pub icon_px: Option<(f32, f32)>,
    pub diff: Option<StatsDiff>,
    pub pixel: Option<(PixelDiff, f64)>,
    /// Written side-by-side PNG, when both sides were present.
    pub pair_out: Option<PathBuf>,
    pub notes: Vec<String>,
}

impl Comparison {
    /// `true` when the owner's FA capture is still missing.
    pub fn awaiting_owner(&self) -> bool {
        self.fa.is_none()
    }

    /// Human-readable report (also the `.txt` written under `compare/`).
    pub fn to_text(&self) -> String {
        let shot = self.shot;
        let mut t = String::new();
        t.push_str(&format!(
            "{}  {}  map {}  faction {}  {}  phase {}\n",
            shot.id,
            shot.kind.label(),
            shot.map,
            shot.faction,
            shot.zoom.label(),
            shot.phase
        ));
        t.push_str(&format!("setup:   {}\n", shot.setup));
        if !shot.camera.is_empty() {
            t.push_str(&format!("camera:  {} ({})\n", shot.zoom.label(), shot.camera));
        }
        match &self.fa {
            Some(fa) => {
                t.push_str(&format!("FA:      {} ({}x{})\n", fa.path.display(), fa.stats.width, fa.stats.height));
                t.push_str(&format!("  sha256 {}\n", fa.sha256));
                t.push_str(&format!("  {}\n", stats_line("mean", &fa.stats)));
            }
            None => {
                t.push_str(&format!("FA:      MISSING — awaiting owner capture at {}\n", self.fa_expected.display()));
            }
        }
        if let Some(seq) = &self.fa_seq {
            t.push_str(&format!(
                "  sequence: {} frames, active {}..={}, peak {:.2}% changed at frame {}, peak radius {:.0} px\n",
                seq.frames,
                seq.first_active.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                seq.last_active.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                seq.peak_frac * 100.0,
                seq.peak_frame,
                seq.peak_radius_px,
            ));
        }
        match &self.mine {
            Some(mine) => {
                t.push_str(&format!("farust:  {} ({}x{})\n", mine.path.display(), mine.stats.width, mine.stats.height));
                t.push_str(&format!("  sha256 {}\n", mine.sha256));
                t.push_str(&format!("  {}\n", stats_line("mean", &mine.stats)));
            }
            None => t.push_str("farust:  (not rendered — see notes)\n"),
        }
        if !self.panels.is_empty() {
            t.push_str("farust panels (physical px, x y w h):\n");
            for p in &self.panels {
                t.push_str(&format!(
                    "  {:<14} {:7.0} {:7.0} {:7.0} {:7.0}\n",
                    p.name, p.rect[0], p.rect[1], p.rect[2], p.rect[3]
                ));
            }
            if let Some(mine) = &self.mine {
                let disjoint: Vec<[f32; 4]> = self
                    .panels
                    .iter()
                    .filter(|p| {
                        matches!(p.name, "minimap" | "bottom-cluster" | "economy" | "score/clock" | "unit-view")
                    })
                    .map(|p| p.rect)
                    .collect();
                let cov = hud_coverage(&disjoint, mine.stats.width as f32, mine.stats.height as f32);
                t.push_str(&format!("  HUD coverage (disjoint panels): {:.1}%\n", cov * 100.0));
            }
            if let Some((w, h)) = self.icon_px {
                t.push_str(&format!("  build icon slot: {w:.0}x{h:.0} px\n"));
            }
        }
        if let Some(d) = &self.diff {
            t.push_str(&format!(
                "diff (farust - FA): mean RGB {:+.3} {:+.3} {:+.3}, mean dE2000 {:.2}, mean luminance {:+.3} (ratio {:.2}), lum p10/p50/p90 {:+.3} {:+.3} {:+.3}\n",
                d.d_mean_rgb[0], d.d_mean_rgb[1], d.d_mean_rgb[2], d.mean_delta_e, d.d_mean_lum, d.lum_ratio, d.d_lum_p[0], d.d_lum_p[1], d.d_lum_p[2],
            ));
        }
        if let Some((px, scale)) = &self.pixel {
            t.push_str(&format!(
                "pixels (FA rescaled x{:.3} onto farust): mean abs diff {:.2}/255, {:.1}% pixels changed — landmark-matched, not pixel equality\n",
                1.0 / scale.max(f64::EPSILON),
                px.mean_abs,
                px.frac_changed * 100.0,
            ));
        }
        if let Some(out) = &self.pair_out {
            t.push_str(&format!("pair:    {} (FA left, farust right)\n", out.display()));
        }
        for n in &self.notes {
            t.push_str(&format!("note:    {n}\n"));
        }
        t
    }

    /// The same numbers as JSON (hashes and measures only — safe to file).
    pub fn to_json(&self) -> String {
        let shot = self.shot;
        let side = |s: &Option<SideReport>| -> String {
            match s {
                Some(s) => format!(
                    "{{\"path\":{},\"sha256\":\"{}\",\"width\":{},\"height\":{},\"mean_rgb\":[{:.4},{:.4},{:.4}],\"mean_lum\":{:.4},\"lum_p10\":{:.4},\"lum_p50\":{:.4},\"lum_p90\":{:.4}}}",
                    json_str(&s.path.display().to_string()),
                    s.sha256,
                    s.stats.width,
                    s.stats.height,
                    s.stats.mean_rgb[0],
                    s.stats.mean_rgb[1],
                    s.stats.mean_rgb[2],
                    s.stats.mean_lum,
                    s.stats.lum_p10,
                    s.stats.lum_p50,
                    s.stats.lum_p90,
                ),
                None => "null".to_string(),
            }
        };
        let diff = match &self.diff {
            Some(d) => format!(
                "{{\"d_mean_rgb\":[{:.4},{:.4},{:.4}],\"mean_delta_e\":{:.3},\"d_mean_lum\":{:.4},\"lum_ratio\":{:.4},\"d_lum_p10\":{:.4},\"d_lum_p50\":{:.4},\"d_lum_p90\":{:.4}}}",
                d.d_mean_rgb[0],
                d.d_mean_rgb[1],
                d.d_mean_rgb[2],
                d.mean_delta_e,
                d.d_mean_lum,
                d.lum_ratio,
                d.d_lum_p[0],
                d.d_lum_p[1],
                d.d_lum_p[2],
            ),
            None => "null".to_string(),
        };
        let pixel = match &self.pixel {
            Some((px, scale)) => format!(
                "{{\"mean_abs\":{:.3},\"frac_changed\":{:.4},\"fa_over_farust_scale\":{:.4}}}",
                px.mean_abs, px.frac_changed, scale
            ),
            None => "null".to_string(),
        };
        let seq = match &self.fa_seq {
            Some(s) => format!(
                "{{\"frames\":{},\"first_active\":{},\"last_active\":{},\"peak_frac\":{:.4},\"peak_frame\":{},\"peak_radius_px\":{:.1}}}",
                s.frames,
                s.first_active.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
                s.last_active.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
                s.peak_frac,
                s.peak_frame,
                s.peak_radius_px,
            ),
            None => "null".to_string(),
        };
        let panels: Vec<String> = self
            .panels
            .iter()
            .map(|p| {
                format!(
                    "{{\"name\":\"{}\",\"rect\":[{:.1},{:.1},{:.1},{:.1}]}}",
                    p.name, p.rect[0], p.rect[1], p.rect[2], p.rect[3]
                )
            })
            .collect();
        let notes: Vec<String> = self.notes.iter().map(|n| json_str(n)).collect();
        format!(
            "{{\"shot\":\"{}\",\"kind\":\"{}\",\"map\":\"{}\",\"faction\":\"{}\",\"zoom\":\"{}\",\"phase\":\"{}\",\"awaiting_owner\":{},\"fa_expected\":{},\"fa\":{},\"fa_sequence\":{},\"farust\":{},\"panels\":[{}],\"icon_px\":{},\"diff\":{},\"pixel\":{},\"pair\":{},\"notes\":[{}]}}",
            shot.id,
            shot.kind.label(),
            shot.map,
            shot.faction,
            shot.zoom.label(),
            shot.phase,
            self.awaiting_owner(),
            json_str(&self.fa_expected.display().to_string()),
            side(&self.fa),
            seq,
            side(&self.mine),
            panels.join(","),
            self.icon_px.map(|(w, h)| format!("[{w:.1},{h:.1}]")).unwrap_or_else(|| "null".into()),
            diff,
            pixel,
            self.pair_out.as_ref().map(|p| json_str(&p.display().to_string())).unwrap_or_else(|| "null".into()),
            notes.join(","),
        )
    }
}

fn stats_line(what: &str, s: &ImageStats) -> String {
    format!(
        "{what} RGB {:.3} {:.3} {:.3}, luminance {:.3} (p10 {:.3} p50 {:.3} p90 {:.3})",
        s.mean_rgb[0], s.mean_rgb[1], s.mean_rgb[2], s.mean_lum, s.lum_p10, s.lum_p50, s.lum_p90
    )
}

/// Minimal JSON string escaping (the codebase hand-writes JSON elsewhere too).
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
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
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// Rendering the farust side
// ---------------------------------------------------------------------------

/// Rendered farust side: decoded pixels plus the layout numbers.
struct Rendered {
    frame: Frame,
    panels: Vec<PanelRect>,
    icon_px: Option<(f32, f32)>,
}

/// Renders shot `shot`'s map/camera headless to `out_png` (tick 0, start
/// position 1, shader clock pinned like the playtest reproducer) and returns
/// the decoded frame + HUD layout. Needs a game install and a GPU; callers
/// turn an `Err` into a report note, never a crash.
fn render_farust_side(shot: &Shot, game_dir: &Path, size: (u32, u32), out_png: &Path) -> Result<Rendered, String> {
    let catalog = crate::skirmish::Catalog::load(game_dir)?;
    let own_key = if shot.faction == "any" { "uef" } else { shot.faction };
    let foe_key = if own_key == "cybran" { "uef" } else { "cybran" };
    let own = catalog.faction_index(own_key).ok_or_else(|| format!("unknown faction '{own_key}'"))?;
    let foe = catalog.faction_index(foe_key).ok_or_else(|| format!("unknown faction '{foe_key}'"))?;
    let map = crate::skirmish::MapContext::load(game_dir, shot.map)?;
    let armies: Vec<(usize, usize)> = if map.starts.len() >= 2 { vec![(0, own), (1, foe)] } else { vec![(0, own)] };
    let world = crate::skirmish::Skirmish::on_map(catalog, &map, &armies, crate::sim::DEFAULT_SEED)?;
    let mut session = crate::play::PlaySession::new(world, 0, false, 1);
    // Layout shots show the HUD *with* a selection, like the capture list.
    if shot.kind == ShotKind::Layout
        && let Some(acu) = session.world.commander_of(0)
    {
        session.selected = vec![acu.id];
    }
    let (w, h) = size;
    let layout = crate::hud::HudLayout::compute(&session, w, h);
    let panels = panel_rects(&layout);
    let icon_px = icon_size_px(&layout);
    let aspect = w as f32 / h as f32;
    let span = map.scmap.map_width.max(map.scmap.map_height);
    let mut cam = crate::play::initial_army_camera(&session.world, &map.scmap, 0, aspect);
    cam.distance = shot.zoom.distance(span);
    if shot.zoom == Zoom::Map {
        let (cx, cz) = (map.scmap.map_width * 0.5, map.scmap.map_height * 0.5);
        cam.target = [cx, crate::play::sample_terrain_y(&map.scmap, cx, cz), cz];
    }
    let meshes = crate::play::UnitMeshCache::load(Some(game_dir), session.world.catalog());
    if let Some(parent) = out_png.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    crate::play::render_skirmish_snapshot_fixed(
        Some(game_dir),
        &session,
        &map,
        &meshes,
        w,
        h,
        out_png,
        Some(cam),
        Some(1.0),
    )?;
    let frame = crate::playtest::decode_png(out_png)?;
    Ok(Rendered { frame, panels, icon_px })
}

/// Loads one PNG side (decode + hash + stats).
fn load_side(path: &Path) -> Result<(SideReport, Frame), String> {
    let sha256 = file_sha256(path)?;
    let frame = crate::playtest::decode_png(path)?;
    let stats = image_stats(frame.0, frame.1, &frame.2);
    Ok((SideReport { path: path.to_path_buf(), sha256, stats }, frame))
}

// ---------------------------------------------------------------------------
// CLI: farust side-by-side <SHOT_ID|list|all>
// ---------------------------------------------------------------------------

const USAGE: &str = "usage: farust side-by-side <SHOT_ID|list|all> [GAME_DIR] [--fa FILE] [--farust FILE] [--out FILE.png] [--report FILE] [--size WxH] [--json] [--no-render]";

fn flag_val<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].as_str())
}

/// First positional argument at or after `start` that is not a flag value.
fn positional(args: &[String], start: usize) -> Option<PathBuf> {
    const WITH_VALUE: [&str; 5] = ["--fa", "--farust", "--out", "--report", "--size"];
    let mut i = start;
    while i < args.len() {
        let a = &args[i];
        if WITH_VALUE.contains(&a.as_str()) {
            i += 2;
        } else if a.starts_with("--") {
            i += 1;
        } else {
            return Some(PathBuf::from(a));
        }
    }
    None
}

fn parse_size(args: &[String]) -> Result<(u32, u32), String> {
    match flag_val(args, "--size") {
        None => Ok((1920, 1080)),
        Some(s) => {
            let (w, h) = s.split_once('x').ok_or_else(|| format!("invalid --size '{s}' (want WxH)"))?;
            let w: u32 = w.parse().map_err(|_| format!("invalid --size '{s}'"))?;
            let h: u32 = h.parse().map_err(|_| format!("invalid --size '{s}'"))?;
            if w < 64 || h < 64 {
                return Err(format!("--size '{s}' is too small (min 64x64)"));
            }
            Ok((w, h))
        }
    }
}

/// Compares one shot. Missing FA captures and unavailable renders become
/// report notes; only caller errors (unknown id, unreadable named files,
/// bad flags) are `Err`.
#[allow(clippy::too_many_arguments)]
fn compare_one(
    shot: &'static Shot,
    ref_dir: &Path,
    game_dir: &Path,
    fa_override: Option<&Path>,
    farust_override: Option<&Path>,
    out_override: Option<&Path>,
    size: (u32, u32),
    no_render: bool,
) -> Result<Comparison, String> {
    let compare_dir = ref_dir.join("compare");
    let mut notes: Vec<String> = Vec::new();

    // FA side.
    let fa_expected = fa_override.map_or_else(|| fa_path_in(ref_dir, shot), Path::to_path_buf);
    let mut fa: Option<SideReport> = None;
    let mut fa_frame: Option<Frame> = None;
    let mut fa_seq: Option<SeqReport> = None;
    if let Some(path) = fa_override {
        // Named explicitly: unreadable is a caller error.
        let (side, frame) = load_side(path)?;
        fa = Some(side);
        fa_frame = Some(frame);
    } else if shot.sequence {
        let paths = seq_frame_paths(ref_dir, shot);
        if paths.is_empty() {
            notes.push(format!("awaiting owner: no FA frames yet (expected {} ...)", fa_expected.display()));
        } else {
            let mut frames: Vec<Frame> = Vec::new();
            for p in paths.iter().take(600) {
                match crate::playtest::decode_png(p) {
                    Ok(f) => frames.push(f),
                    Err(e) => {
                        notes.push(format!("skipped unreadable FA frame {}: {e}", p.display()));
                        break;
                    }
                }
            }
            if paths.len() > 600 {
                notes.push(format!("sequence capped at 600 of {} frames", paths.len()));
            }
            if let Some(first) = frames.first() {
                let sha256 = file_sha256(&paths[0]).unwrap_or_default();
                let stats = image_stats(first.0, first.1, &first.2);
                fa_seq = Some(sequence_report(&frames));
                fa = Some(SideReport { path: paths[0].clone(), sha256, stats });
                fa_frame = Some((first.0, first.1, first.2.clone()));
                notes.push("sequence compared against its first (calm) FA frame; farust effect timing comes from `farust effects strip`".to_string());
            }
        }
    } else if fa_expected.is_file() {
        match load_side(&fa_expected) {
            Ok((side, frame)) => {
                fa = Some(side);
                fa_frame = Some(frame);
            }
            Err(e) => notes.push(format!("FA image present but unreadable: {e}")),
        }
    } else {
        notes.push(format!("awaiting owner: capture this shot in FA and save it as {}", fa_expected.display()));
    }

    // Farust side.
    let mut mine: Option<SideReport> = None;
    let mut my_frame: Option<Frame> = None;
    let mut panels: Vec<PanelRect> = Vec::new();
    let mut icon_px: Option<(f32, f32)> = None;
    if let Some(path) = farust_override {
        let (side, frame) = load_side(path)?;
        mine = Some(side);
        my_frame = Some(frame);
        notes.push(
            "farust side is the supplied --farust PNG (no panel rectangles without a live HUD layout)".to_string(),
        );
    } else if no_render {
        notes.push("farust render skipped (--no-render)".to_string());
    } else {
        let out_png = compare_dir.join(format!("{}-farust.png", shot.id));
        match render_farust_side(shot, game_dir, size, &out_png) {
            Ok(r) => {
                let sha256 = file_sha256(&out_png).unwrap_or_default();
                let stats = image_stats(r.frame.0, r.frame.1, &r.frame.2);
                mine = Some(SideReport { path: out_png, sha256, stats });
                panels = r.panels;
                icon_px = r.icon_px;
                my_frame = Some(r.frame);
                notes.push("farust side: tick-0 start view at the shot's zoom landmark; staged mid-match setups (queues, damage, links, battles) are approximated".to_string());
            }
            Err(e) => notes.push(format!("farust render unavailable: {e}")),
        }
    }

    // Differences + pair image (only with both sides).
    let mut diff = None;
    let mut pixel = None;
    let mut pair_out = None;
    if let (Some(fa_side), Some(my_side), Some(ff), Some(mf)) = (&fa, &mine, &fa_frame, &my_frame) {
        diff = Some(compare_stats(&my_side.stats, &fa_side.stats));
        pixel = pixel_diff_scaled(mf.0, mf.1, &mf.2, ff.0, ff.1, &ff.2);
        let out =
            out_override.map_or_else(|| compare_dir.join(format!("{}-side-by-side.png", shot.id)), Path::to_path_buf);
        match compose_side_by_side((ff.0, ff.1, &ff.2), (mf.0, mf.1, &mf.2), 8) {
            Some((w, h, px)) => match crate::playtest::encode_png(w, h, &px) {
                Ok(bytes) => {
                    let write = out
                        .parent()
                        .map(std::fs::create_dir_all)
                        .transpose()
                        .and_then(|_| std::fs::write(&out, &bytes));
                    match write {
                        Ok(()) => pair_out = Some(out),
                        Err(e) => notes.push(format!("cannot write pair image {}: {e}", out.display())),
                    }
                }
                Err(e) => notes.push(format!("cannot encode pair image: {e}")),
            },
            None => notes.push("cannot compose the side-by-side image (empty side)".to_string()),
        }
    }

    Ok(Comparison { shot, fa_expected, fa, fa_seq, mine, panels, icon_px, diff, pixel, pair_out, notes })
}

/// `farust side-by-side ...` — see [`USAGE`]. A missing FA capture is an
/// "awaiting owner" report with exit 0; an unknown id or a bad file the user
/// named is an error.
pub fn cmd_side_by_side(args: &[String]) -> Result<(), String> {
    let target = args.get(2).map(String::as_str).unwrap_or("");
    let ref_dir = reference_dir();
    if target.eq_ignore_ascii_case("list") {
        println!("reference dir: {}", ref_dir.display());
        for shot in SHOTS {
            let frames = seq_frame_paths(&ref_dir, shot);
            let state = if frames.is_empty() {
                "awaiting owner".to_string()
            } else if shot.sequence {
                format!("{} frames", frames.len())
            } else {
                "present".to_string()
            };
            println!(
                "{}  {:<9} {:<7} {:<9} phase {:<8} [{}] {}",
                shot.id,
                shot.map,
                shot.zoom.label(),
                shot.kind.label(),
                shot.phase,
                state,
                shot.setup,
            );
        }
        let have = SHOTS.iter().filter(|s| !seq_frame_paths(&ref_dir, s).is_empty()).count();
        println!("{have} of {} FA captures present", SHOTS.len());
        return Ok(());
    }
    if target.is_empty() {
        return Err(USAGE.to_string());
    }
    let json = args.iter().any(|a| a == "--json");
    let no_render = args.iter().any(|a| a == "--no-render");
    let size = parse_size(args)?;
    let game_dir = positional(args, 3).unwrap_or_else(crate::platform::default_game_dir);
    let fa_override = flag_val(args, "--fa").map(PathBuf::from);
    let farust_override = flag_val(args, "--farust").map(PathBuf::from);
    let out_override = flag_val(args, "--out").map(PathBuf::from);
    let report_file = flag_val(args, "--report").map(PathBuf::from);

    let wanted: Vec<&'static Shot> = if target.eq_ignore_ascii_case("all") {
        if fa_override.is_some() || farust_override.is_some() || out_override.is_some() {
            return Err("--fa/--farust/--out name single files; use them with one SHOT_ID, not 'all'".to_string());
        }
        SHOTS.iter().collect()
    } else {
        vec![
            find_shot(target)
                .ok_or_else(|| format!("unknown shot id '{target}' (want R-01..R-60, 'list' or 'all')"))?,
        ]
    };

    let mut comparisons: Vec<Comparison> = Vec::new();
    for shot in wanted {
        comparisons.push(compare_one(
            shot,
            &ref_dir,
            &game_dir,
            fa_override.as_deref(),
            farust_override.as_deref(),
            out_override.as_deref(),
            size,
            no_render,
        )?);
    }

    if json {
        let body: Vec<String> = comparisons.iter().map(Comparison::to_json).collect();
        println!("[{}]", body.join(","));
    } else {
        let text: Vec<String> = comparisons.iter().map(Comparison::to_text).collect();
        print!("{}", text.join("\n"));
        // File the same text next to the pair images (hashes + numbers only).
        let report_path = report_file
            .unwrap_or_else(|| ref_dir.join("compare").join(format!("{}-report.txt", comparisons[0].shot.id)));
        if comparisons.len() == 1 {
            let write = report_path
                .parent()
                .map(std::fs::create_dir_all)
                .transpose()
                .and_then(|_| std::fs::write(&report_path, text.join("\n")));
            match write {
                Ok(()) => println!("report:  {}", report_path.display()),
                Err(e) => eprintln!("note: cannot write report {}: {e}", report_path.display()),
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests (synthetic pixels only — no game data, no GPU)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            out.extend_from_slice(&px);
        }
        out
    }

    #[test]
    fn shot_list_is_sixty_sequential_unique_ids() {
        assert_eq!(SHOTS.len(), 60);
        for (i, shot) in SHOTS.iter().enumerate() {
            assert_eq!(shot.id, format!("R-{:02}", i + 1), "ids are R-01..R-60 in order");
            assert!(
                !shot.map.is_empty() && !shot.setup.is_empty() && !shot.phase.is_empty(),
                "{} is fully specified",
                shot.id
            );
            assert!(matches!(shot.faction, "uef" | "cybran" | "aeon" | "seraphim" | "any"), "{} faction", shot.id);
            assert_eq!(shot.sequence, shot.kind == ShotKind::Sequence, "{} sequence flag matches kind", shot.id);
        }
        // Batch split and the groups the plan names.
        assert_eq!(SHOTS[..15].iter().filter(|s| s.sequence).count(), 2, "batch 1 sequences: R-14, R-15");
        assert_eq!(SHOTS.iter().filter(|s| s.sequence).count(), 15, "2 + 8 impacts + 3 deaths + 2 motion");
        assert_eq!(SHOTS.iter().filter(|s| s.kind == ShotKind::Layout).count(), 12, "R-01..03, R-09, R-16..23");
        // Every FA faction gets T1/T2/T3 base shots (R-24..R-35).
        for (k, key) in ["uef", "cybran", "aeon", "seraphim"].iter().enumerate() {
            let base = &SHOTS[23 + k * 3..26 + k * 3];
            assert!(base.iter().all(|s| s.faction == *key), "{key} base block");
            assert!(base[0].setup.contains("T1") && base[1].setup.contains("T2") && base[2].setup.contains("T3"));
        }
        // Zoom ladder covers all four landmarks (R-36..R-39).
        let ladder: Vec<Zoom> = SHOTS[35..39].iter().map(|s| s.zoom).collect();
        assert_eq!(ladder, vec![Zoom::Close, Zoom::Play, Zoom::Icon, Zoom::Map]);
    }

    #[test]
    fn every_shot_id_appears_in_the_capture_list_doc() {
        let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/REFERENCE-SHOTS.md"))
            .expect("docs/REFERENCE-SHOTS.md exists");
        for shot in SHOTS {
            assert!(doc.contains(shot.id), "{} missing from docs/REFERENCE-SHOTS.md", shot.id);
            assert!(doc.contains(shot.map), "{}: map {} missing from the doc", shot.id, shot.map);
        }
        assert!(doc.contains("side-by-side"), "doc names the harness");
    }

    #[test]
    fn id_spellings_normalize_and_unknown_ids_miss() {
        for raw in ["R-05", "r-05", "R05", "r5", "5", "05", " R-5 "] {
            assert_eq!(find_shot(raw).map(|s| s.id), Some("R-05"), "{raw:?}");
        }
        assert_eq!(find_shot("R-60").map(|s| s.id), Some("R-60"));
        for raw in ["R-00", "R-61", "R-", "R-x", "shot 5", "", "R-05x"] {
            assert!(find_shot(raw).is_none(), "{raw:?} must not resolve");
        }
    }

    #[test]
    fn fa_paths_follow_still_and_sequence_naming() {
        let dir = std::env::temp_dir().join(format!("farust-ref-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let still = find_shot("R-05").unwrap();
        let seq = find_shot("R-14").unwrap();
        assert_eq!(fa_path_in(&dir, still), dir.join("R-05.png"));
        assert_eq!(fa_path_in(&dir, seq), dir.join("R-14_000.png"));
        assert!(seq_frame_paths(&dir, seq).is_empty(), "nothing captured yet");
        for name in ["R-14_000.png", "R-14_001.png", "R-14_003.png", "R-05.png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        // Stops at the first gap (_002 missing), like a stopped capture.
        assert_eq!(seq_frame_paths(&dir, seq).len(), 2);
        assert_eq!(seq_frame_paths(&dir, still), vec![dir.join("R-05.png")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stats_of_solid_colours_are_exact() {
        let black = image_stats(2, 2, &solid(2, 2, [0, 0, 0, 255]));
        assert_eq!(black.mean_rgb, [0.0; 3]);
        assert_eq!(black.mean_lum, 0.0);
        assert_eq!((black.lum_p10, black.lum_p50, black.lum_p90), (0.0, 0.0, 0.0));
        let white = image_stats(2, 2, &solid(2, 2, [255, 255, 255, 255]));
        assert!(white.mean_rgb.iter().all(|c| (c - 1.0).abs() < 1e-9));
        assert!((white.mean_lum - 1.0).abs() < 1e-9);
        assert_eq!(white.lum_p50, 1.0);
        // Half black, half white: linear mean is 0.5 -> sRGB ~0.735, lum 0.5.
        let mut half = solid(2, 1, [0, 0, 0, 255]);
        half.extend_from_slice(&solid(2, 1, [255, 255, 255, 255]));
        let half = image_stats(2, 2, &half);
        assert!((half.mean_lum - 0.5).abs() < 1e-9);
        assert!((half.mean_rgb[0] - 0.7354).abs() < 0.001, "linear-light mean, got {}", half.mean_rgb[0]);
        assert!(half.lum_p10 < 0.01 && half.lum_p90 > 0.99, "percentiles split the two halves");
        // Empty input is zeroed, not NaN.
        let empty = image_stats(4, 4, &[]);
        assert_eq!(empty.mean_lum, 0.0);
    }

    #[test]
    fn compare_stats_signs_and_extremes() {
        let black = image_stats(1, 1, &solid(1, 1, [0, 0, 0, 255]));
        let white = image_stats(1, 1, &solid(1, 1, [255, 255, 255, 255]));
        let same = compare_stats(&black, &black);
        assert_eq!(same.d_mean_lum, 0.0);
        assert_eq!(same.mean_delta_e, 0.0);
        assert_eq!(same.lum_ratio, 1.0);
        let bw = compare_stats(&white, &black); // farust white vs FA black
        assert!((bw.d_mean_lum - 1.0).abs() < 1e-9);
        assert!((bw.lum_ratio - 21.0).abs() < 0.01, "WCAG black/white ratio, got {}", bw.lum_ratio);
        assert!(bw.mean_delta_e > 99.0, "dE2000 black/white ~100, got {}", bw.mean_delta_e);
        assert!(bw.d_mean_rgb.iter().all(|d| *d > 0.99));
        let wb = compare_stats(&black, &white);
        assert!((wb.d_mean_lum + 1.0).abs() < 1e-9, "sign flips with argument order");
    }

    #[test]
    fn pixel_diff_and_resample_scale() {
        let a = solid(2, 2, [10, 20, 30, 255]);
        let (d, scale) = pixel_diff_scaled(2, 2, &a, 2, 2, &a).unwrap();
        assert_eq!((d.mean_abs, d.frac_changed, scale), (0.0, 0.0, 1.0));
        // FA side twice as wide, one channel off by 40 everywhere.
        let b = solid(4, 4, [50, 20, 30, 255]);
        let (d, scale) = pixel_diff_scaled(2, 2, &a, 4, 4, &b).unwrap();
        assert_eq!(scale, 2.0);
        assert_eq!(d.mean_abs, 10.0, "40 on one of four channels");
        assert_eq!(d.frac_changed, 1.0);
        // A difference of exactly the tolerance (16) does not count as changed.
        let c = solid(2, 2, [26, 20, 30, 255]);
        let (d, _) = pixel_diff_scaled(2, 2, &a, 2, 2, &c).unwrap();
        assert_eq!(d.frac_changed, 0.0);
        assert!(pixel_diff_scaled(0, 2, &a, 2, 2, &a).is_none());
        // Resample keeps the top-left texel grid (nearest neighbour).
        let mut src = Vec::new();
        for v in [0u8, 40, 80, 120] {
            src.extend_from_slice(&[v, v, v, 255]);
        }
        let small = resample_rgba(2, 2, &src, 1, 1);
        assert_eq!(small, vec![0, 0, 0, 255]);
        assert!(resample_rgba(2, 2, &src, 0, 1).is_empty());
    }

    #[test]
    fn compose_places_fa_left_and_farust_right() {
        let fa = solid(4, 2, [200, 0, 0, 255]);
        let mine = solid(2, 4, [0, 0, 200, 255]);
        let (w, h, px) = compose_side_by_side((4, 2, &fa), (2, 4, &mine), 1).unwrap();
        // Common height 2: FA stays 4 wide, farust scales 2x4 -> 1x2.
        assert_eq!((w, h), (4 + 1 + 1, 2));
        let at = |x: u32, y: u32| -> [u8; 4] { px[((y * w + x) * 4) as usize..][..4].try_into().unwrap() };
        assert_eq!(at(0, 0), [200, 0, 0, 255], "FA on the left");
        assert_eq!(at(4, 1), [0, 0, 0, 255], "opaque black gap");
        assert_eq!(at(5, 1), [0, 0, 200, 255], "farust on the right");
        assert!(compose_side_by_side((0, 2, &fa), (2, 4, &mine), 1).is_none());
    }

    #[test]
    fn sequence_timing_and_peak_radius() {
        // 4x4 calm frame, then a growing white block, then calm again.
        let calm = (4, 4, solid(4, 4, [0, 0, 0, 255]));
        let mut mid = solid(4, 4, [0, 0, 0, 255]);
        for y in 1..3 {
            for x in 1..3 {
                let i = (y * 4 + x) * 4;
                mid[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let frames = vec![calm.clone(), (4, 4, mid), (4, 4, solid(4, 4, [255, 255, 255, 255])), calm];
        let rep = sequence_report(&frames);
        assert_eq!(rep.frames, 4);
        assert_eq!(rep.changed_frac[0], 0.0);
        assert_eq!(rep.changed_frac[1], 4.0 / 16.0);
        assert_eq!(rep.changed_frac[2], 1.0);
        assert_eq!(rep.changed_frac[3], 0.0);
        assert_eq!(rep.first_active, Some(1));
        assert_eq!(rep.last_active, Some(2), "calm again after the peak");
        assert_eq!(rep.peak_frame, 2);
        // Peak bbox is the whole 4x4 frame: radius = sqrt(32)/2.
        assert!((rep.peak_radius_px - 32f64.sqrt() / 2.0).abs() < 1e-9);
        // Degenerate inputs stay zeroed instead of panicking.
        assert_eq!(sequence_report(&[]).frames, 0);
        let one = sequence_report(&[frames[0].clone()]);
        assert_eq!((one.peak_frac, one.first_active), (0.0, None));
    }

    #[test]
    fn hud_coverage_is_area_fraction() {
        assert_eq!(hud_coverage(&[[0.0, 0.0, 960.0, 540.0]], 1920.0, 1080.0), 0.25);
        assert_eq!(hud_coverage(&[], 1920.0, 1080.0), 0.0);
        assert_eq!(hud_coverage(&[[0.0, 0.0, 10.0, 10.0]], 0.0, 1080.0), 0.0);
    }

    #[test]
    fn zoom_distances_match_the_landmarks() {
        assert!(Zoom::Close.distance(512.0) < Zoom::Play.distance(512.0));
        assert!(Zoom::Play.distance(512.0) < Zoom::Icon.distance(512.0), "play zoom stays on meshes");
        assert_eq!(Zoom::Icon.distance(512.0), 130.0, "FA IconFadeInZoom");
        assert_eq!(Zoom::Map.distance(512.0), 640.0);
        assert_eq!(Zoom::Map.distance(10.0), 80.0, "tiny maps still frame (span floor 64)");
    }

    #[test]
    fn missing_fa_capture_is_awaiting_owner_not_an_error() {
        let dir = std::env::temp_dir().join(format!("farust-ref-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shot = find_shot("R-11").unwrap();
        let cmp = compare_one(shot, &dir, Path::new("."), None, None, None, (320, 200), true).unwrap();
        assert!(cmp.awaiting_owner());
        assert!(cmp.fa.is_none() && cmp.mine.is_none() && cmp.diff.is_none() && cmp.pair_out.is_none());
        assert!(cmp.notes.iter().any(|n| n.contains("awaiting owner")), "notes: {:?}", cmp.notes);
        assert!(cmp.to_text().contains("MISSING — awaiting owner"));
        let json = cmp.to_json();
        assert!(json.contains("\"awaiting_owner\":true") && json.contains("\"shot\":\"R-11\""), "{json}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_png_pair_compares_without_game_data() {
        let dir = std::env::temp_dir().join(format!("farust-ref-pair-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fa_path = dir.join("fa.png");
        let my_path = dir.join("mine.png");
        let out_path = dir.join("pair.png");
        std::fs::write(&fa_path, crate::playtest::encode_png(4, 4, &solid(4, 4, [0, 0, 0, 255])).unwrap()).unwrap();
        std::fs::write(&my_path, crate::playtest::encode_png(4, 4, &solid(4, 4, [255, 255, 255, 255])).unwrap())
            .unwrap();
        let shot = find_shot("R-13").unwrap();
        let cmp =
            compare_one(shot, &dir, Path::new("."), Some(&fa_path), Some(&my_path), Some(&out_path), (320, 200), false)
                .unwrap();
        assert!(!cmp.awaiting_owner());
        let fa = cmp.fa.as_ref().unwrap();
        assert_eq!(fa.sha256.len(), 64);
        assert_eq!(fa.sha256, file_sha256(&fa_path).unwrap(), "report carries the file hash, not the image");
        let diff = cmp.diff.unwrap();
        assert!((diff.d_mean_lum - 1.0).abs() < 1e-9);
        let (px, scale) = cmp.pixel.unwrap();
        assert_eq!((px.mean_abs, px.frac_changed, scale), (191.25, 1.0, 1.0), "RGB at 255, alpha equal");
        assert_eq!(cmp.pair_out.as_deref(), Some(out_path.as_path()));
        let (w, h, _) = crate::playtest::decode_png(&out_path).unwrap();
        assert_eq!((w, h), (4 + 8 + 4, 4), "FA + gap + farust");
        // A named-but-missing file is a caller error, unlike a missing capture.
        let err = compare_one(
            shot,
            &dir,
            Path::new("."),
            Some(&dir.join("nope.png")),
            Some(&my_path),
            None,
            (320, 200),
            false,
        );
        assert!(err.is_err(), "explicit --fa must exist");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
