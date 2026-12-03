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
//!   unit vs terrain and army A vs army B with CIEDE2000 and the WCAG luminance ratio, for
//!   normal vision and (with the colour-blind palette) the three simulated deficiencies.
//!
//! Unit pixels are found without an id buffer: the scene is drawn once with units and
//! shadows (what the player sees), once with units and without shadows, and once without
//! units and without shadows (the background). Pixels where the last two differ are unit
//! pixels; each is given to the nearest projected unit centre.

use std::path::PathBuf;

use crate::colorblind::{self, Cvd};

/// Minimum CIEDE2000 distance between two armies' colours in one match (normal vision).
/// Twice the colour-alone minimum of the HUD audit ([`colorblind::MIN_TEAM_DE`]): on a unit
/// the team colour covers only the masked panels, so the palette colours need headroom.
pub const MIN_ARMY_DE: f32 = 20.0;

/// Gate: CIEDE2000 between a unit's mean rendered colour and the mean colour of the terrain it
/// covers. See the Phase 140 entry in `docs/PLAN.md` for how the value was chosen.
pub const MIN_UNIT_DE: f32 = 12.0;

/// Gate: CIEDE2000 between the team-coloured parts of army A's and army B's copy of the same
/// unit on the same terrain (normal vision with the standard palette; each deficiency with the
/// colour-blind palette).
pub const MIN_RENDERED_ARMY_DE: f32 = 10.0;

/// Phase 140: selection ring line width and health bar height never drop below these many
/// screen pixels (at 1080 lines; scaled with the viewport height).
pub const MIN_RING_PX: f32 = 2.0;
pub const MIN_RING_RADIUS_PX: f32 = 7.0;
pub const MIN_BAR_H_PX: f32 = 3.0;
pub const MIN_BAR_W_PX: f32 = 18.0;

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

/// The team-coloured part of a unit: mean of the most chromatic quarter of its pixels.
pub fn team_signature(px: &[[u8; 3]]) -> [f32; 3] {
    if px.is_empty() {
        return [0.0; 3];
    }
    let mut by_chroma: Vec<(f32, [u8; 3])> = px
        .iter()
        .map(|p| {
            let lab = colorblind::lab(p.map(|c| f32::from(c) / 255.0));
            (lab[1].hypot(lab[2]), *p)
        })
        .collect();
    by_chroma.sort_by(|a, b| b.0.total_cmp(&a.0));
    let n = by_chroma.len().div_ceil(4);
    let top: Vec<[u8; 3]> = by_chroma[..n].iter().map(|(_, p)| *p).collect();
    mean_srgb(&top)
}

/// Unit vs background numbers for one vision type.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contrast {
    pub de: f32,
    pub lum_ratio: f32,
}

/// [`Contrast`] of the mean unit colour vs the mean background colour, seen with `cvd`.
pub fn contrast(unit: [f32; 3], bg: [f32; 3], cvd: Cvd) -> Contrast {
    let (u, b) = (colorblind::simulate(unit, cvd), colorblind::simulate(bg, cvd));
    Contrast { de: colorblind::delta_e2000(colorblind::lab(u), colorblind::lab(b)), lum_ratio: wcag_ratio(u, b) }
}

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

/// Camera distance of the audit: the start-of-match camera ([`crate::play::initial_army_camera`]),
/// below the mesh → icon fade band, so units show as meshes.
pub const AUDIT_DISTANCE: f32 = 220.0;
const AUDIT_PITCH: f32 = 0.95;
const AUDIT_YAW: f32 = 0.55;
/// Grid spacing of the unit line-up (world units).
const SPACING: f32 = 13.0;
const COLS: usize = 5;

/// Terrain tileset of a map (the `env/<name>/` folder most of its albedo strata come from).
pub fn tileset(scmap: &crate::scmap::ScMap) -> String {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    if let Some(tt) = &scmap.terrain_textures {
        for s in &tt.strata_albedo {
            let p = s.path.replace('\\', "/").to_ascii_lowercase();
            if let Some(i) = p.find("env/") {
                let rest = &p[i + 4..];
                if let Some(name) = rest.split('/').next().filter(|n| !n.is_empty() && *n != "common") {
                    *counts.entry(name.to_string()).or_default() += 1;
                }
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
    let mut by_layer: std::collections::BTreeMap<usize, (usize, (f32, f32, (f32, f32)))> = Default::default();
    for (layer, share, relief, c) in cands {
        let score = share - relief * 0.02;
        let e = by_layer.entry(layer).or_insert((0, (f32::MIN, 0.0, c)));
        e.0 += 1;
        if score > e.1.0 {
            e.1 = (score, relief, c);
        }
    }
    let mut layers: Vec<(usize, usize, (f32, f32))> =
        by_layer.into_iter().map(|(l, (cnt, (_, _, c)))| (l, cnt, c)).collect();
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
    pub map: String,
    pub terrain: String,
    pub faction: String,
    pub unit: String,
    pub army: u8,
    pub pixels: usize,
    /// Normal vision, standard palette; then protan / deutan / tritan with the colour-blind
    /// palette.
    pub vs_terrain: [Contrast; 4],
    /// Army A vs army B team-colour distance (same four columns); set on army A's rows.
    pub vs_other_army: Option<[f32; 4]>,
}

impl UnitRow {
    pub fn ok(&self) -> bool {
        self.vs_terrain.iter().all(|c| c.de >= MIN_UNIT_DE)
            && self.vs_other_army.is_none_or(|d| d.iter().all(|&x| x >= MIN_RENDERED_ARMY_DE))
    }
}

struct Frame {
    w: u32,
    h: u32,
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
fn audit_settings(colorblind_mode: bool) -> crate::settings::Settings {
    crate::settings::Settings { colorblind: colorblind_mode, ..Default::default() }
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
    pub distance: f32,
    /// Writes `<dir>/<map>_<spot>_<faction>.png` (the player's view) when set.
    pub snapshot_dir: Option<PathBuf>,
    /// Only these faction keys (empty = all in the catalog).
    pub factions: Vec<String>,
}

/// Renders and measures every (map, spot, faction) scene.
pub fn run_audit(opts: &AuditOptions) -> Result<Vec<UnitRow>, String> {
    use crate::sim::SCALE;
    use crate::skirmish::{Catalog, MapContext, Skirmish};
    let mods = crate::mods::active()?;
    let catalog = Catalog::load_with_mods(&opts.game_dir, &mods)?;
    let meshes = crate::play::UnitMeshCache::load(Some(&opts.game_dir), &catalog);
    let g = gpu()?;
    let (w, h) = (opts.width, opts.height);
    let scale_f = SCALE as f32;
    let mut rows = Vec::new();
    let factions: Vec<usize> = (0..catalog.factions.len())
        .filter(|&i| opts.factions.is_empty() || opts.factions.iter().any(|k| k == &catalog.factions[i].key))
        .collect();
    crate::play::AUDIT_HIDE_UNIT_OVERLAYS.store(true, std::sync::atomic::Ordering::Relaxed);
    let prev_settings = crate::settings::active();
    crate::settings::set_active(Some(audit_settings(false)));
    let result = (|| -> Result<(), String> {
        for map_id in &opts.maps {
            let map = MapContext::load(&opts.game_dir, map_id)?;
            let probe = Skirmish::on_map(catalog.clone(), &map, &[(0, 0), (1, 0)], 1)?;
            let starts: Vec<(f32, f32)> =
                probe.armies().iter().map(|a| (a.start.0 as f32 / scale_f, a.start.1 as f32 / scale_f)).collect();
            let spots = pick_spots(&map, &starts, opts.spots_per_map);
            if spots.is_empty() {
                eprintln!("readability-audit: {map_id}: no flat dry spot found");
                continue;
            }
            let aspect = w as f32 / h as f32;
            let cam0 = crate::play::initial_army_camera(&probe, &map.scmap, 0, aspect);
            let (scene, _mm) = crate::play::build_terrain_loaded_scene(Some(&opts.game_dir), &map, cam0.clone());
            let format = wgpu::TextureFormat::Rgba8UnormSrgb;
            let mut res =
                crate::viewer::GpuSceneResources::new(&g.device, &g.queue, &scene, format, w, h, g.msaa4_ok, &cam0);
            res.enable_gpu_culling(&g.adapter, &g.device);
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
                let mut cam = cam0.clone();
                cam.target = [cx, cy, cz];
                cam.distance = opts.distance;
                cam.pitch = AUDIT_PITCH;
                cam.yaw = AUDIT_YAW;
                cam.set_aspect(w, h);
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
                            if let Some(id) = world.spawn_unit(army, t, pos) {
                                placed.push((id, army, t.clone()));
                            }
                        }
                    }
                    let mut session = crate::play::PlaySession::new(world, 0, true, 1);
                    session.fog_of_war = false;
                    for _ in 0..3 {
                        session.interp.borrow_mut().capture_before_step(&session.world);
                        session.world.step();
                    }
                    let m_fresh = meshes.clone();
                    let draw =
                        |sess: &crate::play::PlaySession, res: &mut crate::viewer::GpuSceneResources| {
                            crate::play::upload_frame_resources(
                                &g.device, res, &templates, sess, &map, &m_fresh, &cam, w, h,
                            );
                            res.set_hud(&g.device, &[], &[], &[], &[], &[], &[], &[], &[]);
                            res.set_hud_dots(&g.device, &[]);
                            res.set_hud_ttf(&g.device, &[], &[]);
                            res.update_camera(&g.queue, &cam);
                            // Twice: the first frame settles shadow cascades / half-rate passes.
                            let _ = crate::play::render_to_rgba(&g.device, &g.queue, res, w, h, scene.clear_color)?;
                            crate::play::render_to_rgba(&g.device, &g.queue, res, w, h, scene.clear_color)
                                .map(|px| Frame { w, h, px })
                        };
                    // A: what the player sees (standard palette), A': colour-blind palette.
                    crate::settings::set_active(Some(audit_settings(false)));
                    let a_std = draw(&session, &mut res)?;
                    crate::settings::set_active(Some(audit_settings(true)));
                    let a_cb = draw(&session, &mut res)?;
                    crate::settings::set_active(Some(audit_settings(false)));
                    // B / C: shadows off, with and without units.
                    res.set_shadow_quality(&g.device, crate::settings::ShadowQuality::Off);
                    let b = draw(&session, &mut res)?;
                    let c = draw(&empty, &mut res)?;
                    res.set_shadow_quality(&g.device, shadows);
                    if let Some(dir) = &opts.snapshot_dir {
                        let name = format!("{}_{}_{}.png", map_id.to_ascii_lowercase(), si, fac.key);
                        crate::play::write_rgba_png(&dir.join(name), w, h, &a_std.px)?;
                    }
                    // Projected centres.
                    let interp = session.interp.borrow();
                    let mut centres: Vec<(usize, f32, f32)> = Vec::new();
                    for (pi, (id, _, t)) in placed.iter().enumerate() {
                        let Some(u) = session.world.unit(*id) else { continue };
                        let vis = interp.unit_visual(u);
                        let lift = crate::render_prep::LivingBattlefield::unit_lift_visual(u, vis, 0.0);
                        let ht = catalog.get(t).map(|ty| ty.size[1] as f32 / scale_f).unwrap_or(1.0).min(6.0);
                        let (x, z) = (vis.xz[0], vis.xz[1]);
                        let y = crate::play::sample_terrain_y(&map.scmap, x, z) + lift + ht * 0.5;
                        if let Some((sx, sy)) = project(&cam, [x, y, z], w, h) {
                            centres.push((pi, sx, sy));
                        }
                    }
                    drop(interp);
                    let wpp = world_per_px(&cam, [cx, cy, cz], h as f32);
                    let max_r = SPACING * 0.55 / wpp;
                    let mut unit_px: Vec<Vec<usize>> = vec![Vec::new(); placed.len()];
                    for i in 0..(w * h) as usize {
                        let (pb, pc) = (b.rgb(i), c.rgb(i));
                        let diff = (0..3).map(|k| (i32::from(pb[k]) - i32::from(pc[k])).abs()).max().unwrap_or(0);
                        if diff <= 6 {
                            continue;
                        }
                        let (x, y) = ((i % w as usize) as f32 + 0.5, (i / w as usize) as f32 + 0.5);
                        if let Some(&(pi, d)) = centres
                            .iter()
                            .map(|(pi, sx, sy)| (pi, (sx - x).hypot(sy - y)))
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                            .as_ref()
                            .filter(|(_, d)| *d <= max_r)
                        {
                            let _ = d;
                            unit_px[*pi].push(i);
                        }
                    }
                    let mut fac_rows: Vec<UnitRow> = Vec::new();
                    let mut sig: std::collections::HashMap<(u8, String), ([f32; 3], [f32; 3])> = Default::default();
                    for (pi, (_, army, t)) in placed.iter().enumerate() {
                        let idx = &unit_px[pi];
                        if idx.len() < 4 {
                            continue;
                        }
                        let ua: Vec<[u8; 3]> = idx.iter().map(|&i| a_std.rgb(i)).collect();
                        let ucb: Vec<[u8; 3]> = idx.iter().map(|&i| a_cb.rgb(i)).collect();
                        let bg: Vec<[u8; 3]> = idx.iter().map(|&i| c.rgb(i)).collect();
                        let (um, ucm, bm) = (mean_srgb(&ua), mean_srgb(&ucb), mean_srgb(&bg));
                        let vs_terrain = [
                            contrast(um, bm, Cvd::Normal),
                            contrast(ucm, bm, Cvd::Protanopia),
                            contrast(ucm, bm, Cvd::Deuteranopia),
                            contrast(ucm, bm, Cvd::Tritanopia),
                        ];
                        sig.insert((*army, t.clone()), (team_signature(&ua), team_signature(&ucb)));
                        fac_rows.push(UnitRow {
                            map: map_id.clone(),
                            terrain: spot.terrain.clone(),
                            faction: fac.key.clone(),
                            unit: t.clone(),
                            army: *army,
                            pixels: idx.len(),
                            vs_terrain,
                            vs_other_army: None,
                        });
                    }
                    for r in fac_rows.iter_mut().filter(|r| r.army == 0) {
                        if let (Some(a), Some(b)) = (sig.get(&(0, r.unit.clone())), sig.get(&(1, r.unit.clone()))) {
                            r.vs_other_army = Some([
                                colorblind::distance(a.0, b.0, Cvd::Normal),
                                colorblind::distance(a.1, b.1, Cvd::Protanopia),
                                colorblind::distance(a.1, b.1, Cvd::Deuteranopia),
                                colorblind::distance(a.1, b.1, Cvd::Tritanopia),
                            ]);
                        }
                    }
                    eprintln!(
                        "readability-audit: {map_id} spot {si} ({}) {}: {} units measured",
                        spot.terrain,
                        fac.key,
                        fac_rows.len()
                    );
                    rows.extend(fac_rows);
                }
            }
        }
        Ok(())
    })();
    crate::settings::set_active(prev_settings);
    crate::play::AUDIT_HIDE_UNIT_OVERLAYS.store(false, std::sync::atomic::Ordering::Relaxed);
    result.map(|()| rows)
}

/// Per-terrain worst case summary lines.
fn summarize(rows: &[UnitRow]) -> Vec<String> {
    let mut out = Vec::new();
    let mut terrains: Vec<(String, String)> = rows.iter().map(|r| (r.map.clone(), r.terrain.clone())).collect();
    terrains.dedup();
    terrains.sort();
    terrains.dedup();
    for (map, terrain) in terrains {
        let rs: Vec<&UnitRow> = rows.iter().filter(|r| r.map == map && r.terrain == terrain).collect();
        let worst = |k: usize| {
            rs.iter()
                .min_by(|a, b| a.vs_terrain[k].de.total_cmp(&b.vs_terrain[k].de))
                .map(|r| (r.vs_terrain[k].de, format!("{}:{}", r.faction, r.unit)))
                .unwrap_or((0.0, String::new()))
        };
        let med = |k: usize| {
            let mut v: Vec<f32> = rs.iter().map(|r| r.vs_terrain[k].de).collect();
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
            .filter_map(|r| r.vs_other_army.map(|d| (d, format!("{}:{}", r.faction, r.unit))))
            .min_by(|a, b| a.0[0].total_cmp(&b.0[0]));
        let army_min_cb = rs
            .iter()
            .filter_map(|r| r.vs_other_army.map(|d| d[1..].iter().copied().fold(f32::MAX, f32::min)))
            .fold(f32::MAX, f32::min);
        let fails = rs.iter().filter(|r| !r.ok()).count();
        let (w0, w0u) = worst(0);
        let cb_min = (1..4).map(|k| worst(k).0).fold(f32::MAX, f32::min);
        out.push(format!(
            "  {map:<9} {terrain:<28} units {:>3}  unit-vs-terrain dE00 median {:>5.1} min {:>5.1} ({w0u})  cvd min {:>5.1}  lum-ratio median {:>4.2}  army A-B min {:>5.1}{} cvd {:>5.1}  {}",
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

fn rows_json(rows: &[UnitRow]) -> String {
    let mut s = String::from("{\"format\":\"farust-readability-audit-1\",");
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
            .map(|(cvd, c)| format!("\"{}\":{{\"de\":{:.2},\"lum_ratio\":{:.3}}}", cvd.name(), c.de, c.lum_ratio))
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
            "{{\"map\":\"{}\",\"terrain\":\"{}\",\"faction\":\"{}\",\"unit\":\"{}\",\"army\":{},\"pixels\":{},\"vs_terrain\":{{{}}},\"vs_other_army\":{},\"ok\":{}}}",
            r.map,
            r.terrain,
            r.faction,
            r.unit,
            r.army,
            r.pixels,
            vt.join(","),
            va,
            r.ok()
        ));
    }
    s.push_str("]}");
    s
}

/// `farust readability-audit [GAME_DIR] [--json] [--map MAP]... [--spots N] [--size WxH]
/// [--distance D] [--factions a,b] [--snapshots DIR] [--survey]`.
pub fn cmd_readability_audit(args: &[String]) -> Result<(), String> {
    let mut game_dir: Option<PathBuf> = None;
    let mut maps: Vec<String> = Vec::new();
    let mut json = false;
    let mut survey = false;
    let mut spots = 2usize;
    let (mut width, mut height) = (1920u32, 1080u32);
    let mut distance = AUDIT_DISTANCE;
    let mut snapshot_dir = None;
    let mut factions = Vec::new();
    let mut it = args.iter().skip(2);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => json = true,
            "--survey" => survey = true,
            "--map" => maps.extend(it.next().ok_or("--map needs a map id")?.split(',').map(str::to_string)),
            "--spots" => spots = it.next().and_then(|v| v.parse().ok()).ok_or("--spots needs a number")?,
            "--distance" => distance = it.next().and_then(|v| v.parse().ok()).ok_or("--distance needs a number")?,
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
    let opts = AuditOptions { game_dir, maps, spots_per_map: spots, width, height, distance, snapshot_dir, factions };
    let rows = run_audit(&opts)?;
    let fails = rows.iter().filter(|r| !r.ok()).count();
    if json {
        println!("{}", rows_json(&rows));
    } else {
        println!(
            "readability audit: {} unit renders, camera distance {}, {}x{}; gates: unit vs terrain dE00 >= {MIN_UNIT_DE}, army A vs B dE00 >= {MIN_RENDERED_ARMY_DE} (normal: standard palette; protan / deutan / tritan: colour-blind palette)",
            rows.len(),
            opts.distance,
            opts.width,
            opts.height
        );
        for l in summarize(&rows) {
            println!("{l}");
        }
        let mut worst: Vec<&UnitRow> = rows.iter().filter(|r| !r.ok()).collect();
        worst.sort_by(|a, b| a.vs_terrain[0].de.total_cmp(&b.vs_terrain[0].de));
        for r in worst.iter().take(12) {
            println!(
                "  below: {} {} {}:{} army {} dE00 normal {:.1} protan {:.1} deutan {:.1} tritan {:.1} lum {:.2} army-AB {}",
                r.map,
                r.terrain,
                r.faction,
                r.unit,
                r.army,
                r.vs_terrain[0].de,
                r.vs_terrain[1].de,
                r.vs_terrain[2].de,
                r.vs_terrain[3].de,
                r.vs_terrain[0].lum_ratio,
                r.vs_other_army.map_or("-".into(), |d| format!("{:.1}/{:.1}/{:.1}/{:.1}", d[0], d[1], d[2], d[3]))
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
