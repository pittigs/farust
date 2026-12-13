//! Phase 184: art standard audit (`farust art-audit`).
//!
//! Scores how much detail and motion a unit's art carries, with numbers, so the original
//! factions can be held to the bar the Forged Alliance roster sets (FA is only the bar: nothing
//! of FA's art is copied or stored; the repo keeps the derived numbers only).
//!
//! Per unit (LOD0 mesh in its bind pose, the albedo / normal maps, the clips and bones):
//!
//! * **hard edges**: share of the mesh's interior edges that are a crease (faces meet at 20° or
//!   more) *and* shaded hard (the two faces' vertex normals split there). A smooth-shaded blob
//!   reads near 0, a flat-shaded panelled hull high;
//! * **triangles** of LOD0;
//! * **silhouette**: mean over three orthographic views (top, side, front, rasterised at
//!   160 px) of the concavity `1 - area / convex hull area` plus the outline roughness
//!   `manhattan perimeter / bounding-box perimeter - 1`: barrels, legs, gaps, notches and fins
//!   raise it, an ellipsoid stays near 0;
//! * **texture detail**: the albedo resampled to 256² and high-passed (`|Y - mean3x3(Y)|`, in
//!   8-bit luminance levels) over the texels the mesh's UVs cover (the unit shader draws no
//!   normal map, so panel lines must live in the albedo); the normal map's high-pass is reported
//!   next to it;
//! * **weapon geometry** (armed units): share of triangles skinned to weapon bones (turret,
//!   pitch, barrel / rack, muzzle and their children);
//! * **animation coverage**: move (mobile: a move cycle or FA's procedural motion; content move
//!   clips must also move the mesh visibly, see [`MOVE_AMP_MIN`]), turret aim (a yaw bone with
//!   geometry), recoil or a fire clip, build (builders and factories: a build clip and build
//!   bones), death clip.
//!
//! Thresholds per role bucket (land, structure, air, naval) come from the FA roster
//! ([`pass_bar`]): the surface-detail checks the owner's report is about (hard shading, texture
//! detail) pass at the FA **median** of the bucket (a typical FA unit); the shape checks that
//! vary with a unit's concept (silhouette, weapon share) and the triangle floor pass at the FA
//! **lower quartile** (FA's own UEF T1 tank sits below the silhouette quartile). An animation
//! check is required where at least half of the bucket's FA units have it (move and death are
//! always required of content units: ART_STYLE §7.2). Without the FA install the numbers stored
//! in `data/art_audit/thresholds.json` are used (numbers only).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::blueprint::Value;
use crate::dds_decode::RgbaImage;
use crate::scm::ScmMesh;
use crate::sim_profile::Json;

/// Repo copy of the FA-derived thresholds (`--write-thresholds` refreshes it).
pub const THRESHOLDS_PATH: &str = "data/art_audit/thresholds.json";
const THRESHOLDS_BUILTIN: &str = include_str!("../data/art_audit/thresholds.json");
/// A content move clip must move some vertex at least this fraction of the unit's largest
/// extent (about 1 px for a T1 unit at play zoom is 0.05).
pub const MOVE_AMP_MIN: f32 = 0.05;
/// Crease angle (degrees) between two faces for an edge to count as an edge at all.
const CREASE_DEG: f32 = 20.0;
/// Vertex normals that differ by more than this (degrees) across a crease are split (hard).
const SPLIT_DEG: f32 = 12.0;
const SIL_RES: usize = 160;
const TEX_RES: usize = 256;

/// Role bucket thresholds are derived per.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bucket {
    Land,
    Structure,
    Air,
    Naval,
}

impl Bucket {
    pub const ALL: [Bucket; 4] = [Bucket::Land, Bucket::Structure, Bucket::Air, Bucket::Naval];
    pub fn key(self) -> &'static str {
        match self {
            Bucket::Land => "land",
            Bucket::Structure => "structure",
            Bucket::Air => "air",
            Bucket::Naval => "naval",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.key() == s)
    }
}

/// What a unit is, from its gameplay blueprint's categories and weapons.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Traits {
    pub bucket: Bucket,
    /// 1–3, 4 experimental, 5 commander.
    pub tier: u8,
    pub armed: bool,
    pub builder: bool,
    pub factory: bool,
    pub mobile: bool,
}

/// Classifies a unit blueprint (FA or content gameplay blueprint).
pub fn traits_of(bp: &Value) -> Traits {
    let cats: BTreeSet<String> =
        bp.get("Categories").map(|c| c.string_list()).unwrap_or_default().into_iter().collect();
    let has = |c: &str| cats.contains(c);
    let structure = has("STRUCTURE");
    let bucket = if structure {
        Bucket::Structure
    } else if has("AIR") {
        Bucket::Air
    } else if has("NAVAL") && !has("LAND") {
        Bucket::Naval
    } else {
        Bucket::Land
    };
    // FA's ACUs (and the content commanders) carry `COMMAND`, not `COMMANDER`.
    let commander = has("COMMAND") || has("COMMANDER") || has("SUBCOMMANDER");
    let tier = if commander {
        5
    } else if has("EXPERIMENTAL") {
        4
    } else if has("TECH3") {
        3
    } else if has("TECH2") {
        2
    } else {
        1
    };
    let armed = bp.get("Weapon").map(|w| w.table_list()).unwrap_or_default().iter().any(|w| {
        let cat = w.get_str("WeaponCategory").unwrap_or("");
        let label = w.get_str("Label").unwrap_or("").to_ascii_lowercase();
        cat != "Death"
            && !label.contains("death")
            && !label.contains("suicide")
            && !label.contains("teleport")
            && w.get_bool("DummyWeapon") != Some(true)
    });
    Traits {
        bucket,
        tier,
        armed,
        builder: has("ENGINEER") || commander || has("ENGINEERSTATION"),
        factory: has("FACTORY") && structure,
        mobile: !structure,
    }
}

/// Animation coverage (`None` = the check does not apply to the unit).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AnimCoverage {
    pub move_: Option<bool>,
    /// Largest vertex excursion of the move clip over the unit's largest extent (content units).
    pub move_amp: Option<f32>,
    pub aim: Option<bool>,
    pub fire: Option<bool>,
    pub build: Option<bool>,
    pub death: bool,
}

impl AnimCoverage {
    fn letters(&self) -> String {
        let l = |c: char, v: Option<bool>| match v {
            Some(true) => c,
            Some(false) => '-',
            None => '.',
        };
        [l('M', self.move_), l('A', self.aim), l('F', self.fire), l('B', self.build), l('D', Some(self.death))]
            .into_iter()
            .collect()
    }
}

/// Mesh numbers of one LOD0.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeshMetrics {
    pub tris: usize,
    pub hard_edge: f32,
    pub crease: f32,
    pub silhouette: f32,
}

/// One audited unit.
#[derive(Debug, Clone)]
pub struct ArtRow {
    pub id: String,
    /// `fa` or `content`.
    pub source: &'static str,
    pub faction: String,
    pub traits: Traits,
    pub mesh: MeshMetrics,
    pub tex_size: u32,
    pub tex_detail: f32,
    pub normal_detail: Option<f32>,
    /// Armed units: share of triangles on weapon bones.
    pub weapon_share: Option<f32>,
    pub anim: AnimCoverage,
    pub look: LookMetrics,
    /// Phase 210: content bones a Phase 61 name rule picks (`(bone, rule)`) that the blueprint's
    /// `Display.IdleLife` does not declare (a lint: declare them). Phase 212: the renderer no
    /// longer moves content bones by name, so such a bone stays still. Empty for FA.
    pub name_moved: Vec<(String, &'static str)>,
    /// Phase 212: armed content units only (empty otherwise).
    pub aim: AimBones,
}

/// Phase 212: what an armed content unit aims with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AimBones {
    /// Turret groups of the rig (`turret[_NN]` bones).
    pub turrets: usize,
    /// Weapons whose `TurretBoneYaw` / `TurretBonePitch` names something other than the rig's
    /// `turret*` / `turret_pitch*` bones although the rig has a turret (`"Label -> bone"`):
    /// in FA terms the hull (`body`) or a missing bone would slew to aim.
    pub wrong: Vec<String>,
    /// Armed but no turret bone in the rig: fixed guns, the hull aims (listed, not a failure).
    pub fixed_mount: bool,
}

/// Phase 212: checks the blueprint's weapon aim bones against the rig's reserved turret bones.
pub fn aim_bones(bp: &Value, names: &[&str], traits: &Traits) -> AimBones {
    if !traits.armed {
        return AimBones::default();
    }
    let [yaw, pitch, ..] = crate::asset_import::reserved_bones(names);
    let is = |set: &[usize], b: &str| set.iter().any(|&i| names[i].eq_ignore_ascii_case(b.trim()));
    let mut weapons = bp.get("Weapon").map(|w| w.table_list()).unwrap_or_default();
    if let Some(h) = bp.get("Hardpoints").and_then(|h| h.get("Options")) {
        for o in h.table_list() {
            weapons.extend(o.get("Weapon").map(|w| w.table_list()).unwrap_or_default());
        }
    }
    let mut wrong = Vec::new();
    if !yaw.is_empty() {
        for w in weapons {
            let label = w.get_str("Label").unwrap_or("?");
            for (key, set) in [("TurretBoneYaw", &yaw), ("TurretBonePitch", &pitch)] {
                if let Some(b) = w.get_str(key).filter(|b| !is(set, b)) {
                    let msg = format!("{label} {key} '{b}'");
                    if !wrong.contains(&msg) {
                        wrong.push(msg);
                    }
                }
            }
        }
    }
    AimBones { turrets: yaw.len(), wrong, fixed_mount: yaw.is_empty() }
}

/// Phase 210: bones of a content rig moved by the name rules (`sca::detect_procedural_bones`)
/// and not taken over by the blueprint's `Display.IdleLife`. The renderer's flags are read
/// from the blueprint here (`farust anim --coverage` lists the exact runtime set).
pub fn name_moved_bones(rig: &crate::sca::UnitRig, bp: &Value, traits: &Traits) -> Vec<(String, &'static str)> {
    let mut rig = rig.clone();
    let cats: BTreeSet<String> =
        bp.get("Categories").map(|c| c.string_list()).unwrap_or_default().into_iter().collect();
    let is_air = traits.bucket == Bucket::Air;
    let winged = bp.get("Air").and_then(|a| a.get_bool("Winged")).unwrap_or(false);
    let transport = cats.contains("TRANSPORTATION") || cats.contains("AIRSTAGINGPLATFORM");
    let hover = bp.get("Physics").and_then(|p| p.get_str("MotionType")) == Some("RULEUMT_Hover");
    // Content land units roll `wheel_*` bones even with a move clip (`render_prep`'s content
    // wheel branch), so the walk clip does not exempt them here (Phase 212).
    let land_vehicle = traits.mobile && traits.bucket == Bucket::Land && !hover;
    rig.detect_procedural_bones(is_air, winged, traits.factory, transport, land_vehicle, true);
    if let Some(life) = crate::structure_idle::from_blueprint(bp) {
        rig.set_idle_bones(&life, 1.0);
    }
    rig.name_motion_bones()
        .into_iter()
        .map(|(b, rule)| (rig.bones.get(b).map_or_else(String::new, |x| x.name.trim().to_string()), rule))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Mesh metrics
// ---------------------------------------------------------------------------------------------

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn unit3(a: [f32; 3]) -> Option<[f32; 3]> {
    let l = dot3(a, a).sqrt();
    (l > 1e-12).then(|| [a[0] / l, a[1] / l, a[2] / l])
}

/// Hard-edge and crease shares of a triangle list (`positions`, `normals`, `tris`).
pub fn edge_metrics(positions: &[[f32; 3]], normals: &[[f32; 3]], tris: &[[u32; 3]]) -> (f32, f32) {
    if positions.is_empty() || tris.is_empty() {
        return (0.0, 0.0);
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let span = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max).max(1e-6);
    let eps = span * 1e-4;
    let mut weld: HashMap<[i64; 3], u32> = HashMap::new();
    let wid: Vec<u32> = positions
        .iter()
        .map(|p| {
            let key = [(p[0] / eps).round() as i64, (p[1] / eps).round() as i64, (p[2] / eps).round() as i64];
            let n = weld.len() as u32;
            *weld.entry(key).or_insert(n)
        })
        .collect();
    // Edge (welded ids, low first) -> (face normal, vertex index at low id, at high id) per face.
    type Side = ([f32; 3], u32, u32);
    let mut edges: HashMap<(u32, u32), Vec<Side>> = HashMap::new();
    for t in tris {
        let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
        if a >= positions.len() || b >= positions.len() || c >= positions.len() {
            continue;
        }
        let w = [wid[a], wid[b], wid[c]];
        if w[0] == w[1] || w[1] == w[2] || w[0] == w[2] {
            continue;
        }
        let Some(nf) = unit3(cross3(sub3(positions[b], positions[a]), sub3(positions[c], positions[a]))) else {
            continue;
        };
        for (i, j) in [(0usize, 1usize), (1, 2), (2, 0)] {
            let (vi, vj) = (t[i], t[j]);
            let (key, side) = if w[i] < w[j] { ((w[i], w[j]), (nf, vi, vj)) } else { ((w[j], w[i]), (nf, vj, vi)) };
            edges.entry(key).or_default().push(side);
        }
    }
    let (cos_crease, cos_split) = (CREASE_DEG.to_radians().cos(), SPLIT_DEG.to_radians().cos());
    let (mut interior, mut crease, mut hard) = (0usize, 0usize, 0usize);
    for sides in edges.values() {
        if sides.len() != 2 {
            continue;
        }
        interior += 1;
        let (a, b) = (sides[0], sides[1]);
        if dot3(a.0, b.0) > cos_crease {
            continue;
        }
        crease += 1;
        let n = |v: u32| normals.get(v as usize).copied().and_then(unit3).unwrap_or([0.0, 1.0, 0.0]);
        if dot3(n(a.1), n(b.1)) < cos_split || dot3(n(a.2), n(b.2)) < cos_split {
            hard += 1;
        }
    }
    if interior == 0 {
        return (0.0, 0.0);
    }
    (hard as f32 / interior as f32, crease as f32 / interior as f32)
}

fn fill_tri(mask: &mut [bool], res: usize, a: [f32; 2], b: [f32; 2], c: [f32; 2]) {
    let minx = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
    let maxx = (a[0].max(b[0]).max(c[0]).ceil() as isize).clamp(0, res as isize - 1) as usize;
    let miny = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
    let maxy = (a[1].max(b[1]).max(c[1]).ceil() as isize).clamp(0, res as isize - 1) as usize;
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area.abs() < 1e-9 {
        return;
    }
    let ef = |p: [f32; 2], q: [f32; 2], x: f32, y: f32| (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]);
    for y in miny..=maxy {
        for x in minx..=maxx {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let (w0, w1, w2) = (ef(b, c, px, py), ef(c, a, px, py), ef(a, b, px, py));
            let inside = if area > 0.0 {
                w0 >= -1e-4 && w1 >= -1e-4 && w2 >= -1e-4
            } else {
                w0 <= 1e-4 && w1 <= 1e-4 && w2 <= 1e-4
            };
            if inside {
                mask[y * res + x] = true;
            }
        }
    }
}

/// Concavity + outline roughness of a filled raster (`res`²).
fn raster_shape(mask: &[bool], res: usize) -> f32 {
    let area = mask.iter().filter(|&&m| m).count();
    if area == 0 {
        return 0.0;
    }
    let at = |x: isize, y: isize| {
        x >= 0 && y >= 0 && (x as usize) < res && (y as usize) < res && mask[y as usize * res + x as usize]
    };
    let (mut perim, mut pts) = (0usize, Vec::new());
    let (mut x0, mut x1, mut y0, mut y1) = (usize::MAX, 0usize, usize::MAX, 0usize);
    for y in 0..res {
        let mut first = None;
        let mut last = 0;
        for x in 0..res {
            if !mask[y * res + x] {
                continue;
            }
            first.get_or_insert(x);
            last = x;
            let (xi, yi) = (x as isize, y as isize);
            perim += [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().filter(|(dx, dy)| !at(xi + dx, yi + dy)).count();
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
        }
        if let Some(f) = first {
            for (px, py) in [(f, y), (f, y + 1), (last + 1, y), (last + 1, y + 1)] {
                pts.push((px as f64, py as f64));
            }
        }
    }
    // Monotone-chain convex hull area.
    pts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    pts.dedup();
    let crossz = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut hull: Vec<(f64, f64)> = Vec::new();
    for &p in pts.iter().chain(pts.iter().rev().skip(1)) {
        while hull.len() >= 2 && crossz(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    let mut hull_area = 0.0;
    for i in 0..hull.len().saturating_sub(1) {
        hull_area += hull[i].0 * hull[i + 1].1 - hull[i + 1].0 * hull[i].1;
    }
    let hull_area = (hull_area * 0.5).abs().max(area as f64);
    let bbox_perim = 2.0 * ((x1 + 1 - x0) + (y1 + 1 - y0)) as f64;
    let concavity = 1.0 - area as f64 / hull_area;
    let rough = (perim as f64 / bbox_perim - 1.0).max(0.0);
    (concavity + rough) as f32
}

/// Mean silhouette score of three orthographic views of the triangles.
pub fn silhouette_score(positions: &[[f32; 3]], tris: &[[u32; 3]]) -> f32 {
    if positions.is_empty() || tris.is_empty() {
        return 0.0;
    }
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in positions {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let mut total = 0.0;
    for (u, v) in [(0usize, 2usize), (2, 1), (0, 1)] {
        let ext = (hi[u] - lo[u]).max(hi[v] - lo[v]).max(1e-6);
        let s = (SIL_RES as f32 - 4.0) / ext;
        let map = |p: [f32; 3]| [2.0 + (p[u] - lo[u]) * s, 2.0 + (p[v] - lo[v]) * s];
        let mut mask = vec![false; SIL_RES * SIL_RES];
        for t in tris {
            let (Some(a), Some(b), Some(c)) =
                (positions.get(t[0] as usize), positions.get(t[1] as usize), positions.get(t[2] as usize))
            else {
                continue;
            };
            fill_tri(&mut mask, SIL_RES, map(*a), map(*b), map(*c));
        }
        total += raster_shape(&mask, SIL_RES);
    }
    total / 3.0
}

/// Mesh numbers of an SCM LOD0.
pub fn mesh_metrics(scm: &ScmMesh) -> MeshMetrics {
    let positions: Vec<[f32; 3]> = scm.vertices.iter().map(|v| v.position).collect();
    let normals: Vec<[f32; 3]> = scm.vertices.iter().map(|v| v.normal).collect();
    let tris: Vec<[u32; 3]> =
        scm.indices.as_chunks::<3>().0.iter().map(|c| [u32::from(c[0]), u32::from(c[1]), u32::from(c[2])]).collect();
    let (hard_edge, crease) = edge_metrics(&positions, &normals, &tris);
    MeshMetrics { tris: tris.len(), hard_edge, crease, silhouette: silhouette_score(&positions, &tris) }
}

// ---------------------------------------------------------------------------------------------
// Texture metrics
// ---------------------------------------------------------------------------------------------

/// Texels (at `TEX_RES`²) the mesh's UV0 triangles cover.
fn uv_mask(scm: &ScmMesh) -> Vec<bool> {
    let mut mask = vec![false; TEX_RES * TEX_RES];
    let r = TEX_RES as f32;
    for c in scm.indices.as_chunks::<3>().0 {
        let uv = |i: u16| scm.vertices.get(usize::from(i)).map(|v| v.uv0);
        let (Some(a), Some(b), Some(cc)) = (uv(c[0]), uv(c[1]), uv(c[2])) else { continue };
        // Tiled UVs: shift the triangle into the unit square by its first corner.
        let (ox, oy) = (a[0].floor(), a[1].floor());
        let m = |p: [f32; 2]| [(p[0] - ox) * r, (p[1] - oy) * r];
        fill_tri(&mut mask, TEX_RES, m(a), m(b), m(cc));
    }
    if !mask.iter().any(|&m| m) {
        mask.iter_mut().for_each(|m| *m = true);
    }
    mask
}

/// One channel of `img` (`ch` 0..3, or 4 = luminance) resampled to `TEX_RES`² (box filter
/// down, bilinear up).
fn resample_channel(img: &RgbaImage, ch: usize) -> Vec<f32> {
    let (w, h) = (img.width.max(1) as usize, img.height.max(1) as usize);
    let get = |x: usize, y: usize| -> f32 {
        let o = (y.min(h - 1) * w + x.min(w - 1)) * 4;
        let px = &img.pixels[o..o + 4];
        if ch == 4 {
            0.2126 * f32::from(px[0]) + 0.7152 * f32::from(px[1]) + 0.0722 * f32::from(px[2])
        } else {
            f32::from(px[ch])
        }
    };
    let mut out = vec![0.0f32; TEX_RES * TEX_RES];
    for ty in 0..TEX_RES {
        for tx in 0..TEX_RES {
            out[ty * TEX_RES + tx] = if w >= TEX_RES && h >= TEX_RES {
                let (fx, fy) = (w / TEX_RES, h / TEX_RES);
                let mut s = 0.0;
                for y in 0..fy {
                    for x in 0..fx {
                        s += get(tx * fx + x, ty * fy + y);
                    }
                }
                s / (fx * fy) as f32
            } else {
                let u = ((tx as f32 + 0.5) / TEX_RES as f32 * w as f32 - 0.5).max(0.0);
                let v = ((ty as f32 + 0.5) / TEX_RES as f32 * h as f32 - 0.5).max(0.0);
                let (x0, y0) = (u.floor() as usize, v.floor() as usize);
                let (ax, ay) = (u - x0 as f32, v - y0 as f32);
                let top = get(x0, y0) * (1.0 - ax) + get(x0 + 1, y0) * ax;
                let bot = get(x0, y0 + 1) * (1.0 - ax) + get(x0 + 1, y0 + 1) * ax;
                top * (1.0 - ay) + bot * ay
            };
        }
    }
    out
}

/// Mean `|x - mean3x3(x)|` over the masked texels.
fn high_pass(ch: &[f32], mask: &[bool]) -> f32 {
    let r = TEX_RES as isize;
    let (mut sum, mut n) = (0.0f64, 0usize);
    for y in 0..r {
        for x in 0..r {
            let i = (y * r + x) as usize;
            if !mask[i] {
                continue;
            }
            let mut s = 0.0;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    s += ch[((y + dy).clamp(0, r - 1) * r + (x + dx).clamp(0, r - 1)) as usize];
                }
            }
            sum += f64::from((ch[i] - s / 9.0).abs());
            n += 1;
        }
    }
    if n == 0 { 0.0 } else { (sum / n as f64) as f32 }
}

/// Albedo luminance high-pass over the UV-covered texels.
pub fn texture_detail(albedo: &RgbaImage, scm: &ScmMesh) -> f32 {
    high_pass(&resample_channel(albedo, 4), &uv_mask(scm))
}

/// Normal-map high-pass (mean of the two tangent channels; DXT5nm maps keep X in alpha).
pub fn normal_detail(normals: &RgbaImage, scm: &ScmMesh) -> f32 {
    let mask = uv_mask(scm);
    let g = high_pass(&resample_channel(normals, 1), &mask);
    let r = high_pass(&resample_channel(normals, 0), &mask);
    let a = high_pass(&resample_channel(normals, 3), &mask);
    (g + r.max(a)) * 0.5
}

// ---------------------------------------------------------------------------------------------
// Look metrics (value structure, colour, play-zoom readability)
// ---------------------------------------------------------------------------------------------

/// Side of the close look render (the unit's bounding sphere fills ~92 % of it).
const LOOK_RES: usize = 192;
/// Play-zoom size: the close render box-filtered down by this factor (32 px across, about a
/// T1 unit at the start-of-match zoom on 1080p).
const LOOK_DOWN: usize = 6;
/// Ground luminances (display values) the play-zoom contrast is measured against: a light
/// (desert, snow) and a dark (lava, forest) ground.
pub const LOOK_GROUNDS: [f32; 2] = [0.70, 0.20];
/// Army colour of the look render (linear, as the engine passes `team_color`): FA's army blue.
const LOOK_TEAM: [f32; 3] = [0.19, 0.44, 0.90];

/// How a unit reads under the game's own lighting, from a CPU render of LOD0 (bind pose,
/// three-quarter view from 50° up, the map default `ScMapLighting` through the unit shader's
/// FA light model, ACES tone map; no shadows, specular or glow).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LookMetrics {
    /// Display luminance (0–1) percentiles over the unit's pixels.
    pub lum_p10: f32,
    pub lum_p50: f32,
    pub lum_p90: f32,
    /// Share of the unit's pixels darker than 0.25 / brighter than 0.92 outside the army
    /// colour (blown out; the army colour's brightness is the engine's, not the art's).
    pub dark: f32,
    pub blown: f32,
    /// Mean chroma of the army-colour pixels (mask ≥ 0.5): how saturated the team colour
    /// reads under the light (full masks on sun-facing tops wash out toward white).
    pub team_chroma: f32,
    /// Mean chroma (max − min channel, display values) outside the team colour.
    pub chroma: f32,
    /// Army-colour share: the mean team mask over the unit's pixels (the shader lerps the
    /// albedo to the army colour by the mask, FA masks are graded).
    pub team: f32,
    /// Play zoom: mean `|Y − mean of 4 neighbours|` (8-bit levels) over interior pixels of the
    /// 32 px render: the value blocks that survive the distance (fine noise averages out).
    pub play_detail: f32,
    /// Play zoom: mean `|pixel − ground|` over the unit's pixels, the worse of a light and a
    /// dark ground ([`LOOK_GROUNDS`]).
    pub ground_contrast: f32,
}

impl LookMetrics {
    pub fn lum_range(&self) -> f32 {
        self.lum_p90 - self.lum_p10
    }
}

fn sample_rgba(tex: &RgbaImage, u: f32, v: f32) -> [f32; 4] {
    let (w, h) = (tex.width.max(1) as usize, tex.height.max(1) as usize);
    if tex.pixels.len() < w * h * 4 {
        return [0.5, 0.5, 0.5, 0.0];
    }
    let fx = (u - u.floor()) * w as f32 - 0.5;
    let fy = (v - v.floor()) * h as f32 - 0.5;
    let (x0, y0) = (fx.floor(), fy.floor());
    let (ax, ay) = (fx - x0, fy - y0);
    let wrap = |i: f32, n: usize| (i as isize).rem_euclid(n as isize) as usize;
    let at = |x: f32, y: f32, c: usize| f32::from(tex.pixels[(wrap(y, h) * w + wrap(x, w)) * 4 + c]) / 255.0;
    let mut out = [0.0; 4];
    for (c, o) in out.iter_mut().enumerate() {
        let top = at(x0, y0, c) * (1.0 - ax) + at(x0 + 1.0, y0, c) * ax;
        let bot = at(x0, y0 + 1.0, c) * (1.0 - ax) + at(x0 + 1.0, y0 + 1.0, c) * ax;
        *o = top * (1.0 - ay) + bot * ay;
    }
    out
}

/// The unit shader's lit colour (display values) of a texel `albedo` (sRGB bytes / 255,
/// `a` = team mask) on a surface with `ndotl`, under the default map lighting, plus the Phase 188
/// content rim light at factor `rim` (the shader's rim factor times the instance weight, `0` =
/// none): linear albedo times the sun tint, added before tone mapping as
/// `content_look::RIM_WGSL` does.
pub fn look_shade_rim(albedo: [f32; 4], ndotl: f32, rim: f32) -> [f32; 3] {
    let l = crate::scmap::ScMapLighting::default();
    let sun_max = l.sun_color.iter().fold(0.001f32, |a, &v| a.max(v));
    let exposure = crate::viewer::exposure_from_lighting(l.lighting_multiplier);
    let m = albedo[3].clamp(0.0, 1.0);
    let mut out = [0.0; 3];
    for c in 0..3 {
        let pre = l.sun_color[c] * ndotl.max(0.0) + l.sun_ambience[c];
        let light = l.lighting_multiplier * pre + l.shadow_fill_color[c] * (1.0 - pre);
        let lin = albedo[c].max(0.0).powf(2.2) * (1.0 - m) + LOOK_TEAM[c] * m;
        let lit_g = lin.powf(1.0 / 2.2) * light.max(0.0);
        let rim_add = lin * (l.sun_color[c] / sun_max) * rim.max(0.0);
        out[c] = crate::viewer::aces_tonemap_scalar((lit_g.powf(2.2) + rim_add) * exposure).powf(1.0 / 2.2);
    }
    out
}

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// CPU look render of LOD0: per pixel `Some((display rgb, team mask))` or `None` (background),
/// with the Phase 188 content rim light at instance weight `rim_weight` (`0` = none).
pub fn look_render_rim(scm: &ScmMesh, tex: &RgbaImage, res: usize, rim_weight: f32) -> Vec<Option<([f32; 3], f32)>> {
    let mut out = vec![None; res * res];
    let Some(b) = scm.bounds else { return out };
    let c = [(b.min[0] + b.max[0]) * 0.5, (b.min[1] + b.max[1]) * 0.5, (b.min[2] + b.max[2]) * 0.5];
    let radius = 0.5 * dot3(sub3(b.max, b.min), sub3(b.max, b.min)).sqrt().max(1e-6);
    let (yaw, el) = (0.7f32, 50f32.to_radians());
    let fwd = [-el.cos() * yaw.sin(), -el.sin(), -el.cos() * yaw.cos()];
    let right = unit3(cross3(fwd, [0.0, 1.0, 0.0])).unwrap_or([1.0, 0.0, 0.0]);
    let up = cross3(right, fwd);
    let scale = res as f32 * 0.46 / radius;
    let proj = |p: [f32; 3]| {
        let d = sub3(p, c);
        [res as f32 * 0.5 + dot3(d, right) * scale, res as f32 * 0.5 - dot3(d, up) * scale, dot3(d, fwd)]
    };
    let sun = unit3(crate::scmap::ScMapLighting::default().sun_direction).unwrap_or([0.0, 1.0, 0.0]);
    let pv: Vec<[f32; 3]> = scm.vertices.iter().map(|v| proj(v.position)).collect();
    let mut zbuf = vec![f32::MAX; res * res];
    let mut hit = vec![(usize::MAX, [0.0f32; 3]); res * res];
    for (ti, t) in scm.indices.as_chunks::<3>().0.iter().enumerate() {
        let idx = [usize::from(t[0]), usize::from(t[1]), usize::from(t[2])];
        if idx.iter().any(|&i| i >= pv.len()) {
            continue;
        }
        let (a, bb, cc) = (pv[idx[0]], pv[idx[1]], pv[idx[2]]);
        let area = (bb[0] - a[0]) * (cc[1] - a[1]) - (bb[1] - a[1]) * (cc[0] - a[0]);
        if area.abs() < 1e-9 {
            continue;
        }
        let x0 = a[0].min(bb[0]).min(cc[0]).floor().max(0.0) as usize;
        let x1 = (a[0].max(bb[0]).max(cc[0]).ceil() as isize).clamp(0, res as isize - 1) as usize;
        let y0 = a[1].min(bb[1]).min(cc[1]).floor().max(0.0) as usize;
        let y1 = (a[1].max(bb[1]).max(cc[1]).ceil() as isize).clamp(0, res as isize - 1) as usize;
        let ef = |p: [f32; 3], q: [f32; 3], x: f32, y: f32| (q[0] - p[0]) * (y - p[1]) - (q[1] - p[1]) * (x - p[0]);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let w = [ef(bb, cc, px, py) / area, ef(cc, a, px, py) / area, ef(a, bb, px, py) / area];
                if w.iter().any(|&k| k < -1e-5) {
                    continue;
                }
                let z = w[0] * a[2] + w[1] * bb[2] + w[2] * cc[2];
                let i = y * res + x;
                if z < zbuf[i] {
                    zbuf[i] = z;
                    hit[i] = (ti, w);
                }
            }
        }
    }
    let tris = scm.indices.as_chunks::<3>().0;
    for (i, (ti, w)) in hit.into_iter().enumerate() {
        if ti == usize::MAX {
            continue;
        }
        let t = tris[ti];
        let vs = [&scm.vertices[usize::from(t[0])], &scm.vertices[usize::from(t[1])], &scm.vertices[usize::from(t[2])]];
        let mut uv = [0.0f32; 2];
        let mut n = [0.0f32; 3];
        // Tiled UVs: interpolate relative to the first corner's tile.
        let (ou, ov) = (vs[0].uv0[0].floor(), vs[0].uv0[1].floor());
        for k in 0..3 {
            uv[0] += w[k] * (vs[k].uv0[0] - ou);
            uv[1] += w[k] * (vs[k].uv0[1] - ov);
            for j in 0..3 {
                n[j] += w[k] * vs[k].normal[j];
            }
        }
        let mut n = unit3(n).unwrap_or([0.0, 1.0, 0.0]);
        if dot3(n, fwd) > 0.0 {
            n = [-n[0], -n[1], -n[2]];
        }
        let texel = sample_rgba(tex, uv[0], uv[1]);
        let rim =
            if rim_weight > 0.0 { crate::content_look::rim_factor(-dot3(n, fwd), n[1]) * rim_weight } else { 0.0 };
        out[i] = Some((look_shade_rim(texel, dot3(n, sun), rim), texel[3]));
    }
    out
}

/// [`LookMetrics`] of LOD0 with its packed albedo + team mask (`a`).
pub fn look_metrics(scm: &ScmMesh, tex: &RgbaImage) -> LookMetrics {
    look_metrics_rim(scm, tex, 0.0)
}

/// Phase 188: `art-audit --rim` scores content units with the rim light at its strongest (the
/// darkest ground) to show it keeps them under the brightness caps.
static CONTENT_RIM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// [`look_metrics`] with the content rim light at instance weight `rim_weight`.
pub fn look_metrics_rim(scm: &ScmMesh, tex: &RgbaImage, rim_weight: f32) -> LookMetrics {
    let img = look_render_rim(scm, tex, LOOK_RES, rim_weight);
    let px: Vec<&([f32; 3], f32)> = img.iter().flatten().collect();
    if px.is_empty() {
        return LookMetrics::default();
    }
    let n = px.len() as f32;
    let lums: Vec<f32> = px.iter().map(|(c, _)| luma(*c)).collect();
    let non_team: Vec<f32> = px
        .iter()
        .filter(|(_, m)| *m < 0.5)
        .map(|(c, _)| c.iter().fold(0.0f32, |a, &v| a.max(v)) - c.iter().fold(1.0f32, |a, &v| a.min(v)))
        .collect();
    // Play zoom: box-filter down, keep coverage.
    let pr = LOOK_RES / LOOK_DOWN;
    let mut play = vec![(0.0f32, 0.0f32); pr * pr];
    for y in 0..pr {
        for x in 0..pr {
            let (mut s, mut k) = (0.0, 0usize);
            for dy in 0..LOOK_DOWN {
                for dx in 0..LOOK_DOWN {
                    if let Some((c, _)) = img[(y * LOOK_DOWN + dy) * LOOK_RES + x * LOOK_DOWN + dx] {
                        s += luma(c);
                        k += 1;
                    }
                }
            }
            let cov = k as f32 / (LOOK_DOWN * LOOK_DOWN) as f32;
            play[y * pr + x] = (if k > 0 { s / k as f32 } else { 0.0 }, cov);
        }
    }
    let (mut det, mut dn) = (0.0f32, 0usize);
    for y in 1..pr - 1 {
        for x in 1..pr - 1 {
            let full = |i: usize| play[i].1 > 0.999;
            let i = y * pr + x;
            let nb = [i - 1, i + 1, i - pr, i + pr];
            if !full(i) || !nb.iter().all(|&j| full(j)) {
                continue;
            }
            let mean = nb.iter().map(|&j| play[j].0).sum::<f32>() / 4.0;
            det += (play[i].0 - mean).abs() * 255.0;
            dn += 1;
        }
    }
    let contrast = |g: f32| {
        let v: Vec<f32> =
            play.iter().filter(|(_, c)| *c >= 0.5).map(|(l, c)| ((l * c + g * (1.0 - c)) - g).abs()).collect();
        if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 }
    };
    LookMetrics {
        lum_p10: quantile(lums.clone(), 0.1),
        lum_p50: quantile(lums.clone(), 0.5),
        lum_p90: quantile(lums.clone(), 0.9),
        dark: lums.iter().filter(|&&l| l < 0.25).count() as f32 / n,
        blown: px.iter().filter(|(c, m)| *m < 0.5 && luma(*c) > 0.92).count() as f32 / n,
        team_chroma: {
            let t: Vec<f32> = px
                .iter()
                .filter(|(_, m)| *m >= 0.5)
                .map(|(c, _)| c.iter().fold(0.0f32, |a, &v| a.max(v)) - c.iter().fold(1.0f32, |a, &v| a.min(v)))
                .collect();
            if t.is_empty() { 0.0 } else { t.iter().sum::<f32>() / t.len() as f32 }
        },
        chroma: if non_team.is_empty() { 0.0 } else { non_team.iter().sum::<f32>() / non_team.len() as f32 },
        team: px.iter().map(|(_, m)| m.clamp(0.0, 1.0)).sum::<f32>() / n,
        play_detail: if dn == 0 { 0.0 } else { det / dn as f32 },
        ground_contrast: LOOK_GROUNDS.iter().map(|&g| contrast(g)).fold(f32::MAX, f32::min),
    }
}

// ---------------------------------------------------------------------------------------------
// Bones and animation
// ---------------------------------------------------------------------------------------------

/// Share of triangles skinned to `bones` or their descendants.
fn bone_tri_share(scm: &ScmMesh, bones: &BTreeSet<usize>) -> f32 {
    if bones.is_empty() || scm.indices.is_empty() {
        return 0.0;
    }
    let n = scm.bones.len();
    let mut set = vec![false; n];
    for i in 0..n {
        let mut b = i as i32;
        let mut guard = 0;
        while b >= 0 && (b as usize) < n && guard < 64 {
            if bones.contains(&(b as usize)) {
                set[i] = true;
                break;
            }
            b = scm.bones[b as usize].parent_index;
            guard += 1;
        }
    }
    let total = scm.indices.len() / 3;
    let on = scm
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|c| {
            let v = &scm.vertices[usize::from(c[0]).min(scm.vertices.len() - 1)];
            set.get(usize::from(v.bone_indices[0])).copied().unwrap_or(false)
        })
        .count();
    on as f32 / total as f32
}

fn bone_index(scm: &ScmMesh, name: &str) -> Option<usize> {
    scm.bones.iter().position(|b| b.name.eq_ignore_ascii_case(name))
}

/// Largest vertex excursion of `clip` (over the mesh's largest extent).
fn clip_amplitude(scm: &ScmMesh, rig: &crate::sca::UnitRig, clip: &crate::sca::AnimClip) -> f32 {
    let Some(b) = scm.bounds else { return 0.0 };
    let span = (0..3).map(|k| b.max[k] - b.min[k]).fold(0.0f32, f32::max).max(1e-6);
    let dur = clip.duration().max(1e-3);
    let bind = rig.palette_from_pose(&rig.bind_pose(), crate::sca::AimPose::default());
    let mut best = 0.0f32;
    for k in 0..12 {
        let t = dur * k as f32 / 12.0;
        let pose = rig.sample_pose(Some(clip), t, true);
        let pal = rig.palette_from_pose(&pose, crate::sca::AimPose::default());
        for v in &scm.vertices {
            let bi = usize::from(v.bone_indices[0]);
            let (Some(m), Some(m0)) = (pal.get(bi), bind.get(bi)) else { continue };
            let (p, p0) = (crate::sca::skin_point(m, v.position), crate::sca::skin_point(m0, v.position));
            best = best.max(dot3(sub3(p, p0), sub3(p, p0)).sqrt());
        }
    }
    best / span
}

// ---------------------------------------------------------------------------------------------
// Content units
// ---------------------------------------------------------------------------------------------

/// Gameplay blueprints of a content package: `(unit id, art id, root)`.
fn content_blueprints(pkg: &Path) -> Vec<(String, String, Value)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(pkg.join("units")) else { return out };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for d in dirs {
        let Some(id) = d.file_name().map(|s| s.to_string_lossy().into_owned()) else { continue };
        let Ok(text) = std::fs::read_to_string(d.join(format!("{id}_unit.bp"))) else { continue };
        let Ok(bp) = crate::blueprint::parse_blueprint(&text) else { continue };
        let Some(art) = bp.get("Display").and_then(|d| d.get_str("ContentUnit")).map(str::to_string) else {
            continue;
        };
        out.push((id, art, bp));
    }
    out
}

/// Audits one content unit (`art` id in package `pkg`, classified by gameplay blueprint `bp`).
pub fn audit_content_unit(pkg: &Path, id: &str, art: &str, bp: &Value) -> Result<ArtRow, String> {
    let cu = crate::asset_import::load_content_unit(pkg, art)?;
    let scm = &cu.lods.first().ok_or("no LOD0")?.0;
    let traits = traits_of(bp);
    let mesh = mesh_metrics(scm);
    let tex_detail = texture_detail(&cu.albedo_team, scm);
    // The normal map is not part of `ContentUnit` (the unit shader draws none): read LOD0's.
    let normal_detail = crate::asset_import::find_unit_blueprint(pkg, art)
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| crate::blueprint::parse_blueprint(&t).ok())
        .and_then(|b| {
            let lods = b.get("Display")?.get("Mesh")?.get("LODs")?.table_list().first().copied().cloned()?;
            let p = lods.get_str("NormalsName")?.to_string();
            let bytes = std::fs::read(pkg.join(p)).ok()?;
            crate::dds_decode::decode_dds_rgba8(&bytes).ok()
        })
        .map(|n| normal_detail(&n, scm));
    let names: Vec<&str> = scm.bones.iter().map(|b| b.name.as_str()).collect();
    let [yaw, pitch, recoil, muzzle, build] = crate::asset_import::reserved_bones(&names);
    let has_geo = |bones: &[usize]| bone_tri_share(scm, &bones.iter().copied().collect()) > 0.0;
    let weapon_share = traits.armed.then(|| {
        let set: BTreeSet<usize> = yaw.iter().chain(&pitch).chain(&recoil).chain(&muzzle).copied().collect();
        bone_tri_share(scm, &set)
    });
    let rig = cu.rig();
    let name_moved = name_moved_bones(&rig, bp, &traits);
    let aim = aim_bones(bp, &names, &traits);
    let clip = |n: &str| cu.clips.iter().any(|(c, _, _)| c == n || c.starts_with(&format!("{n}.")));
    let move_amp = traits.mobile.then(|| rig.walk.as_ref().map_or(0.0, |c| clip_amplitude(scm, &rig, c)));
    let anim = AnimCoverage {
        move_: move_amp.map(|a| a >= MOVE_AMP_MIN),
        move_amp,
        aim: traits.armed.then(|| !yaw.is_empty() && has_geo(&yaw)),
        fire: traits.armed.then(|| clip("fire") || (!recoil.is_empty() && has_geo(&recoil))),
        build: (traits.builder || traits.factory).then(|| clip("build") && !build.is_empty()),
        death: clip("death"),
    };
    Ok(ArtRow {
        id: id.to_string(),
        source: "content",
        faction: cu.faction.clone(),
        traits,
        mesh,
        tex_size: cu.albedo_team.width,
        tex_detail,
        normal_detail,
        weapon_share,
        anim,
        look: look_metrics_rim(
            scm,
            &cu.albedo_team,
            f32::from_bits(CONTENT_RIM.load(std::sync::atomic::Ordering::Relaxed)),
        ),
        name_moved,
        aim,
    })
}

/// Every unit of a content package (gameplay blueprints with `Display.ContentUnit`).
pub fn audit_content(pkg: &Path, only: Option<&BTreeSet<String>>) -> Vec<Result<ArtRow, (String, String)>> {
    let bps = content_blueprints(pkg);
    let bps: Vec<_> = bps.into_iter().filter(|(id, _, _)| only.is_none_or(|o| o.contains(id))).collect();
    let threads = crate::jobs::default_thread_count().min(8);
    crate::jobs::par_map_ordered(&bps, threads, |_, (id, art, bp)| {
        audit_content_unit(pkg, id, art, bp).map_err(|e| (id.clone(), e))
    })
}

// ---------------------------------------------------------------------------------------------
// FA units (local install only; nothing of them is stored)
// ---------------------------------------------------------------------------------------------

fn lc_norm(p: &str) -> String {
    p.replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

fn fa_faction(bp: &Value) -> Option<&'static str> {
    let cats = bp.get("Categories").map(|c| c.string_list()).unwrap_or_default();
    let has = |c: &str| cats.iter().any(|x| x == c);
    if has("INSIGNIFICANTUNIT") || has("OPERATION") || has("CIVILIAN") {
        return None;
    }
    if !(has("COMMANDER") || cats.iter().any(|c| c.starts_with("BUILTBY"))) {
        return None;
    }
    ["UEF", "CYBRAN", "AEON", "SERAPHIM"].into_iter().find(|f| has(f))
}

/// Audits the buildable FA roster from `units.scd` (read-only).
pub fn audit_fa(game_dir: &Path, only: Option<&BTreeSet<String>>) -> Result<Vec<ArtRow>, String> {
    let scd = crate::scd::gamedata_dir(game_dir).join("units.scd");
    if !scd.is_file() {
        return Err(format!("no units.scd under {}", game_dir.display()));
    }
    let roots = crate::skirmish::Catalog::read_blueprints(game_dir)?;
    let mut units: Vec<(String, &'static str, &Value, crate::scene::UnitDisplayInfo)> = Vec::new();
    let mut wanted = BTreeSet::new();
    for (id, bp) in &roots {
        if only.is_some_and(|o| !o.contains(&id.to_ascii_lowercase()) && !o.contains(id)) {
            continue;
        }
        let Some(fac) = fa_faction(bp) else { continue };
        let info = crate::scene::parse_unit_display_info(bp);
        let l = id.to_ascii_lowercase();
        let spec = info.lods.first();
        let mesh = spec.and_then(|s| s.mesh.as_deref()).map(lc_norm).unwrap_or(format!("units/{l}/{l}_lod0.scm"));
        let albedo = spec.and_then(|s| s.albedo.as_deref()).map(lc_norm).unwrap_or(format!("units/{l}/{l}_albedo.dds"));
        let spec_p =
            spec.and_then(|s| s.specular.as_deref()).map(lc_norm).unwrap_or(format!("units/{l}/{l}_specteam.dds"));
        wanted.extend([mesh, albedo, spec_p, format!("units/{l}/{l}_normalsts.dds")]);
        units.push((id.clone(), fac, bp, info));
    }
    let names: Vec<String> =
        crate::scd::list_scd(&scd).map_err(|e| e.to_string())?.into_iter().map(|e| lc_norm(&e.name)).collect();
    let files: HashMap<String, Vec<u8>> = crate::scd::read_scd_matching(&scd, |n| wanted.contains(&lc_norm(n)))
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(k, v)| (lc_norm(&k), v))
        .collect();
    let threads = crate::jobs::default_thread_count().min(8);
    let rows = crate::jobs::par_map_ordered(&units, threads, |_, (id, fac, bp, info)| {
        let l = id.to_ascii_lowercase();
        let spec = info.lods.first();
        let mesh_p = spec.and_then(|s| s.mesh.as_deref()).map(lc_norm).unwrap_or(format!("units/{l}/{l}_lod0.scm"));
        let alb_p = spec.and_then(|s| s.albedo.as_deref()).map(lc_norm).unwrap_or(format!("units/{l}/{l}_albedo.dds"));
        let scm = ScmMesh::parse(files.get(&mesh_p)?).ok().filter(|m| !m.indices.is_empty())?;
        let albedo = crate::dds_decode::decode_dds_rgba8(files.get(&alb_p)?).ok()?;
        let spec_p =
            spec.and_then(|s| s.specular.as_deref()).map(lc_norm).unwrap_or(format!("units/{l}/{l}_specteam.dds"));
        let spec_img = files.get(&spec_p).and_then(|b| crate::dds_decode::decode_dds_rgba8(b).ok());
        let packed = crate::scene::pack_albedo_team_mask(albedo.clone(), spec_img.as_ref());
        let look = look_metrics(&scm, &packed);
        let normal_detail = files
            .get(&format!("units/{l}/{l}_normalsts.dds"))
            .and_then(|b| crate::dds_decode::decode_dds_rgba8(b).ok())
            .map(|n| normal_detail(&n, &scm));
        let traits = traits_of(bp);
        let mut weapon_bones = BTreeSet::new();
        let (mut aim, mut fire) = (false, info.fire_anim.is_some());
        for w in &info.weapons {
            let yaw = w.yaw_bone.as_deref().and_then(|b| bone_index(&scm, b));
            if let Some(y) = yaw {
                weapon_bones.insert(y);
                aim |= bone_tri_share(&scm, &BTreeSet::from([y])) > 0.0;
            }
            weapon_bones.extend(w.pitch_bone.as_deref().and_then(|b| bone_index(&scm, b)));
            for r in &w.rack_bones {
                if let Some(i) = bone_index(&scm, r) {
                    weapon_bones.insert(i);
                    fire |= w.recoil_distance.abs() > 1e-4;
                }
            }
            weapon_bones.extend(w.muzzle_bones.iter().filter_map(|m| bone_index(&scm, m)));
            fire |= w.fire_anim.is_some();
        }
        let dir = format!("units/{l}/");
        let folder = |pat: &[&str]| {
            names.iter().any(|n| n.starts_with(&dir) && n.ends_with(".sca") && pat.iter().any(|p| n.contains(p)))
        };
        fire |= folder(&["_afire", "_attack"]);
        let wheels = scm.bones.iter().any(|b| {
            let n = b.name.to_ascii_lowercase();
            n.contains("wheel") || n.contains("track") || n.contains("tread")
        });
        let anim = AnimCoverage {
            move_: traits.mobile.then(|| {
                info.walk_anim.is_some()
                    || info.has_treads
                    || info.has_hover_fx
                    || wheels
                    || traits.bucket == Bucket::Air
                    || traits.bucket == Bucket::Naval
            }),
            move_amp: None,
            aim: traits.armed.then_some(aim),
            fire: traits.armed.then_some(fire),
            build: (traits.builder || traits.factory)
                .then(|| info.build_anim.is_some() || !info.build_effect_bones.is_empty() || folder(&["_abuild"])),
            death: !info.death_anims.is_empty(),
        };
        let mesh = mesh_metrics(&scm);
        Some(ArtRow {
            id: l.clone(),
            source: "fa",
            faction: fac.to_ascii_lowercase(),
            traits,
            mesh,
            tex_size: albedo.width,
            tex_detail: texture_detail(&albedo, &scm),
            normal_detail,
            weapon_share: traits.armed.then(|| bone_tri_share(&scm, &weapon_bones)),
            anim,
            look,
            name_moved: Vec::new(),
            aim: AimBones::default(),
        })
    });
    Ok(rows.into_iter().flatten().collect())
}

// ---------------------------------------------------------------------------------------------
// Thresholds
// ---------------------------------------------------------------------------------------------

/// Numeric metrics thresholds are kept for.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bar {
    pub tris: f32,
    pub hard_edge: f32,
    pub silhouette: f32,
    pub tex_detail: f32,
    pub weapon_share: f32,
    // Look metrics ([`LookMetrics`]).
    pub lum_p50: f32,
    pub lum_range: f32,
    pub dark: f32,
    pub blown: f32,
    pub chroma: f32,
    pub team: f32,
    pub team_chroma: f32,
    pub play_detail: f32,
    pub ground_contrast: f32,
}

/// `(json key, getter, setter)` of every [`Bar`] field, in file order.
type BarField = (&'static str, fn(&Bar) -> f32, fn(&mut Bar, f32), fn(&ArtRow) -> Option<f32>);
const BAR_FIELDS: [BarField; 14] = [
    ("tris", |b| b.tris, |b, v| b.tris = v, |r| Some(r.mesh.tris as f32)),
    ("hard_edge", |b| b.hard_edge, |b, v| b.hard_edge = v, |r| Some(r.mesh.hard_edge)),
    ("silhouette", |b| b.silhouette, |b, v| b.silhouette = v, |r| Some(r.mesh.silhouette)),
    ("tex_detail", |b| b.tex_detail, |b, v| b.tex_detail = v, |r| Some(r.tex_detail)),
    ("weapon_share", |b| b.weapon_share, |b, v| b.weapon_share = v, |r| r.weapon_share),
    ("lum_p50", |b| b.lum_p50, |b, v| b.lum_p50 = v, |r| Some(r.look.lum_p50)),
    ("lum_range", |b| b.lum_range, |b, v| b.lum_range = v, |r| Some(r.look.lum_range())),
    ("dark", |b| b.dark, |b, v| b.dark = v, |r| Some(r.look.dark)),
    ("blown", |b| b.blown, |b, v| b.blown = v, |r| Some(r.look.blown)),
    ("chroma", |b| b.chroma, |b, v| b.chroma = v, |r| Some(r.look.chroma)),
    ("team", |b| b.team, |b, v| b.team = v, |r| Some(r.look.team)),
    // Over the units that show army colour at all.
    (
        "team_chroma",
        |b| b.team_chroma,
        |b, v| b.team_chroma = v,
        |r| (r.look.team_chroma > 0.0).then_some(r.look.team_chroma),
    ),
    ("play_detail", |b| b.play_detail, |b, v| b.play_detail = v, |r| Some(r.look.play_detail)),
    ("ground_contrast", |b| b.ground_contrast, |b, v| b.ground_contrast = v, |r| Some(r.look.ground_contrast)),
];

/// FA numbers of one bucket.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BucketBar {
    pub n: usize,
    pub p25: Bar,
    pub p50: Bar,
    pub p75: Bar,
    pub p90: Bar,
    /// Share of the bucket's FA units (where the check applies) that have the animation.
    pub anim_share: BTreeMap<String, f32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Thresholds {
    pub source: String,
    pub buckets: BTreeMap<Bucket, BucketBar>,
    pub pilots: Vec<String>,
}

fn quantile(mut v: Vec<f32>, q: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    let pos = q * (v.len() - 1) as f32;
    let (i, f) = (pos.floor() as usize, pos - pos.floor());
    v[i] + (v[(i + 1).min(v.len() - 1)] - v[i]) * f
}

/// Derives the per-bucket bars from FA rows.
pub fn derive_thresholds(fa: &[ArtRow], pilots: Vec<String>) -> Thresholds {
    let mut buckets = BTreeMap::new();
    for b in Bucket::ALL {
        let rows: Vec<&ArtRow> = fa.iter().filter(|r| r.traits.bucket == b).collect();
        if rows.is_empty() {
            continue;
        }
        let bar = |q: f32| {
            let mut b = Bar::default();
            for (_, _, set, get) in BAR_FIELDS {
                set(&mut b, quantile(rows.iter().filter_map(|r| get(r)).collect(), q));
            }
            b
        };
        let share = |f: fn(&AnimCoverage) -> Option<bool>| {
            let v: Vec<bool> = rows.iter().filter_map(|r| f(&r.anim)).collect();
            if v.is_empty() { 0.0 } else { v.iter().filter(|&&x| x).count() as f32 / v.len() as f32 }
        };
        let mut anim_share = BTreeMap::new();
        anim_share.insert("move".to_string(), share(|a| a.move_));
        anim_share.insert("aim".to_string(), share(|a| a.aim));
        anim_share.insert("fire".to_string(), share(|a| a.fire));
        anim_share.insert("build".to_string(), share(|a| a.build));
        anim_share.insert("death".to_string(), share(|a| Some(a.death)));
        buckets.insert(
            b,
            BucketBar { n: rows.len(), p25: bar(0.25), p50: bar(0.5), p75: bar(0.75), p90: bar(0.9), anim_share },
        );
    }
    Thresholds { source: format!("FA install, {} buildable units", fa.len()), buckets, pilots }
}

fn r4(x: f32) -> f32 {
    (x * 10000.0).round() / 10000.0
}

impl Thresholds {
    pub fn to_json(&self) -> String {
        let bar = |b: &Bar| {
            let kv: Vec<String> = BAR_FIELDS
                .iter()
                .map(|(k, get, _, _)| {
                    if *k == "tris" { format!("\"{k}\":{}", get(b).round()) } else { format!("\"{k}\":{}", r4(get(b))) }
                })
                .collect();
            format!("{{{}}}", kv.join(","))
        };
        let mut s = String::from("{\n  \"format\": \"farust-art-audit-2\",\n");
        let _ = writeln!(s, "  \"source\": \"{}\",", self.source.replace('"', "'"));
        let _ = writeln!(
            s,
            "  \"rule\": \"pass bar: hard_edge and tex_detail at the bucket's FA p50, tris floor, silhouette and weapon_share at its p25; tris also within the ART_STYLE 1.4 budget; an animation is required where anim_share >= 0.5 (move and death always for content units)\","
        );
        let pilots: Vec<String> = self.pilots.iter().map(|p| format!("\"{p}\"")).collect();
        let _ = writeln!(s, "  \"pilots\": [{}],", pilots.join(", "));
        s.push_str("  \"buckets\": {\n");
        let n = self.buckets.len();
        for (i, (b, bb)) in self.buckets.iter().enumerate() {
            let anim: Vec<String> = bb.anim_share.iter().map(|(k, v)| format!("\"{k}\":{}", r4(*v))).collect();
            let _ = write!(
                s,
                "    \"{}\": {{\"n\": {}, \"p25\": {}, \"p50\": {}, \"p75\": {}, \"p90\": {}, \"anim_share\": {{{}}}}}",
                b.key(),
                bb.n,
                bar(&bb.p25),
                bar(&bb.p50),
                bar(&bb.p75),
                bar(&bb.p90),
                anim.join(",")
            );
            s.push_str(if i + 1 < n { ",\n" } else { "\n" });
        }
        s.push_str("  }\n}\n");
        s
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let j = Json::parse(text)?;
        if j.get("format").and_then(Json::str) != Some("farust-art-audit-2") {
            return Err("not a farust-art-audit-2 thresholds file".into());
        }
        let bar = |o: Option<&Json>| -> Bar {
            let mut b = Bar::default();
            for (k, _, set, _) in BAR_FIELDS {
                set(&mut b, o.and_then(|o| o.get(k)).and_then(Json::num).unwrap_or(0.0) as f32);
            }
            b
        };
        let mut buckets = BTreeMap::new();
        if let Some(Json::Obj(kv)) = j.get("buckets") {
            for (k, v) in kv {
                let Some(b) = Bucket::parse(k) else { continue };
                let mut anim_share = BTreeMap::new();
                if let Some(Json::Obj(a)) = v.get("anim_share") {
                    for (ak, av) in a {
                        anim_share.insert(ak.clone(), av.num().unwrap_or(0.0) as f32);
                    }
                }
                buckets.insert(
                    b,
                    BucketBar {
                        n: v.get("n").and_then(Json::num).unwrap_or(0.0) as usize,
                        p25: bar(v.get("p25")),
                        p50: bar(v.get("p50")),
                        p75: bar(v.get("p75")),
                        p90: bar(v.get("p90")),
                        anim_share,
                    },
                );
            }
        }
        Ok(Self {
            source: j.get("source").and_then(Json::str).unwrap_or("").to_string(),
            buckets,
            pilots: j
                .get("pilots")
                .map(|p| p.arr().iter().filter_map(|x| x.str().map(str::to_string)).collect())
                .unwrap_or_default(),
        })
    }

    /// The thresholds stored in the repo (the file next to the binary's sources, else the copy
    /// compiled in).
    pub fn stored() -> Result<Self, String> {
        match std::fs::read_to_string(THRESHOLDS_PATH) {
            Ok(t) => Self::parse(&t),
            Err(_) => Self::parse(THRESHOLDS_BUILTIN),
        }
    }
}

/// ART_STYLE §1.4 LOD0 triangle budget of a unit.
pub fn tri_budget(t: &Traits) -> usize {
    match t.tier {
        5 => 8_000,
        4 => 25_000,
        _ if t.factory => 8_000,
        3 => 4_500,
        2 => 2_800,
        _ => 1_500,
    }
}

/// The pass bar (floors) of a bucket: FA median for hard shading, texture detail, colour,
/// army colour and the play-zoom checks; FA lower quartile for the triangle floor, silhouette,
/// weapon share and the dark share. `lum_p50` and `blown` are caps (see [`cap_bar`]).
pub fn pass_bar(bb: &BucketBar) -> Bar {
    Bar {
        tris: bb.p25.tris,
        hard_edge: bb.p50.hard_edge,
        silhouette: bb.p25.silhouette,
        tex_detail: bb.p50.tex_detail,
        weapon_share: bb.p25.weapon_share,
        lum_p50: 0.0,
        lum_range: bb.p25.lum_range,
        dark: bb.p25.dark,
        blown: 0.0,
        chroma: bb.p50.chroma,
        team: bb.p50.team,
        team_chroma: bb.p25.team_chroma,
        play_detail: bb.p50.play_detail,
        ground_contrast: bb.p50.ground_contrast,
    }
}

/// Upper limits of a bucket: median luminance at FA's upper quartile (lighter than three FA
/// units in four fails: washed out), blown-out share and texture detail at FA's 90th
/// percentile (texture detail above it is speckle, not structure).
pub fn cap_bar(bb: &BucketBar) -> Bar {
    Bar { lum_p50: bb.p75.lum_p50, blown: bb.p90.blown, tex_detail: bb.p90.tex_detail, ..Bar::default() }
}

/// Failed checks of `row` against `th` (empty = pass).
pub fn failures(row: &ArtRow, th: &Thresholds) -> Vec<String> {
    let mut out = Vec::new();
    let Some(bb) = th.buckets.get(&row.traits.bucket) else {
        return vec![format!("no FA bar for bucket {}", row.traits.bucket.key())];
    };
    let p = &pass_bar(bb);
    let m = &row.mesh;
    if (m.tris as f32) < p.tris {
        out.push(format!("tris {} < {}", m.tris, p.tris.round()));
    }
    if m.tris > tri_budget(&row.traits) {
        out.push(format!("tris {} > budget {}", m.tris, tri_budget(&row.traits)));
    }
    if m.hard_edge < p.hard_edge {
        out.push(format!("hard edges {:.3} < {:.3}", m.hard_edge, p.hard_edge));
    }
    if m.silhouette < p.silhouette {
        out.push(format!("silhouette {:.3} < {:.3}", m.silhouette, p.silhouette));
    }
    if row.tex_detail < p.tex_detail {
        out.push(format!("texture detail {:.2} < {:.2}", row.tex_detail, p.tex_detail));
    }
    let cap = cap_bar(bb);
    if cap.tex_detail > 0.0 && row.tex_detail > cap.tex_detail {
        out.push(format!("texture noise {:.2} > {:.2}", row.tex_detail, cap.tex_detail));
    }
    let l = &row.look;
    if cap.lum_p50 > 0.0 && l.lum_p50 > cap.lum_p50 {
        out.push(format!("too light: median {:.2} > {:.2}", l.lum_p50, cap.lum_p50));
    }
    if l.lum_range() < p.lum_range {
        out.push(format!("value range {:.2} < {:.2}", l.lum_range(), p.lum_range));
    }
    if l.dark < p.dark {
        out.push(format!("dark share {:.2} < {:.2}", l.dark, p.dark));
    }
    if l.blown > cap.blown.max(0.005) {
        out.push(format!("blown out {:.3} > {:.3}", l.blown, cap.blown.max(0.005)));
    }
    if l.chroma < p.chroma {
        out.push(format!("colour {:.3} < {:.3}", l.chroma, p.chroma));
    }
    if l.team < p.team {
        out.push(format!("army colour {:.3} < {:.3}", l.team, p.team));
    }
    if l.team_chroma < p.team_chroma {
        out.push(format!("army colour washed out {:.3} < {:.3}", l.team_chroma, p.team_chroma));
    }
    if l.play_detail < p.play_detail {
        out.push(format!("play-zoom detail {:.1} < {:.1}", l.play_detail, p.play_detail));
    }
    if l.ground_contrast < p.ground_contrast {
        out.push(format!("ground contrast {:.3} < {:.3}", l.ground_contrast, p.ground_contrast));
    }
    if let Some(w) = row.weapon_share
        && w < p.weapon_share
    {
        out.push(format!("weapon geometry {:.3} < {:.3}", w, p.weapon_share));
    }
    let need = |k: &str| bb.anim_share.get(k).copied().unwrap_or(0.0) >= 0.5;
    let a = &row.anim;
    let content = row.source == "content";
    if a.move_ == Some(false) && (content || need("move")) {
        out.push(match a.move_amp {
            Some(amp) => format!("move cycle amplitude {amp:.3} < {MOVE_AMP_MIN}"),
            None => "no move motion".into(),
        });
    }
    if a.aim == Some(false) && need("aim") {
        out.push("no turret aim".into());
    }
    if a.fire == Some(false) && need("fire") {
        out.push("no recoil / fire clip".into());
    }
    if a.build == Some(false) && need("build") {
        out.push("no build clip / build bones".into());
    }
    if !a.death && (content || need("death")) {
        out.push("no death clip".into());
    }
    // Phase 212: a content rig with a turret aims with it, never with its hull.
    for w in &row.aim.wrong {
        out.push(format!("aims with a non-turret bone ({w})"));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------------------------

fn row_json(r: &ArtRow, fails: &[String]) -> String {
    let opt = |v: Option<f32>| v.map_or("null".to_string(), |x| format!("{}", r4(x)));
    let ob = |v: Option<bool>| v.map_or("null".to_string(), |x| x.to_string());
    format!(
        "{{\"id\":\"{}\",\"source\":\"{}\",\"faction\":\"{}\",\"bucket\":\"{}\",\"tier\":{},\"tris\":{},\"hard_edge\":{},\"crease\":{},\"silhouette\":{},\"tex_size\":{},\"tex_detail\":{},\"normal_detail\":{},\"weapon_share\":{},\"anim\":{{\"move\":{},\"move_amp\":{},\"aim\":{},\"fire\":{},\"build\":{},\"death\":{}}},\"look\":{{\"lum_p10\":{},\"lum_p50\":{},\"lum_p90\":{},\"dark\":{},\"blown\":{},\"chroma\":{},\"team\":{},\"team_chroma\":{},\"play_detail\":{},\"ground_contrast\":{}}},\"pass\":{},\"fails\":[{}],\"name_moved\":[{}]}}",
        r.id,
        r.source,
        r.faction,
        r.traits.bucket.key(),
        r.traits.tier,
        r.mesh.tris,
        r4(r.mesh.hard_edge),
        r4(r.mesh.crease),
        r4(r.mesh.silhouette),
        r.tex_size,
        r4(r.tex_detail),
        opt(r.normal_detail),
        opt(r.weapon_share),
        ob(r.anim.move_),
        opt(r.anim.move_amp),
        ob(r.anim.aim),
        ob(r.anim.fire),
        ob(r.anim.build),
        r.anim.death,
        r4(r.look.lum_p10),
        r4(r.look.lum_p50),
        r4(r.look.lum_p90),
        r4(r.look.dark),
        r4(r.look.blown),
        r4(r.look.chroma),
        r4(r.look.team),
        r4(r.look.team_chroma),
        r4(r.look.play_detail),
        r4(r.look.ground_contrast),
        fails.is_empty(),
        fails.iter().map(|f| format!("\"{}\"", f.replace('"', "'"))).collect::<Vec<_>>().join(","),
        r.name_moved.iter().map(|(b, k)| format!("\"{}:{k}\"", b.replace('"', "'"))).collect::<Vec<_>>().join(",")
    )
}

fn row_line(r: &ArtRow, fails: &[String]) -> String {
    format!(
        "{:<28} {:<7} {:<9} {:<9} {:>6} {:>6.3} {:>6.3} {:>5} {:>6.2} {:>6} {:>6} {:>5.2} {:>5.2} {:>5.2} {:>5.2} {:>5.1} {:>5.3}  {}  {}",
        r.id,
        r.source,
        r.faction,
        r.traits.bucket.key(),
        r.mesh.tris,
        r.mesh.hard_edge,
        r.mesh.silhouette,
        r.tex_size,
        r.tex_detail,
        r.weapon_share.map_or("-".to_string(), |w| format!("{w:.3}")),
        r.anim.move_amp.map_or("-".to_string(), |a| format!("{a:.3}")),
        r.look.lum_p50,
        r.look.dark,
        r.look.chroma,
        r.look.team,
        r.look.play_detail,
        r.look.ground_contrast,
        r.anim.letters(),
        if fails.is_empty() { "PASS".to_string() } else { format!("FAIL: {}", fails.join("; ")) }
    )
}

const HEADER: &str = "unit                         source  faction   bucket      tris   hard   silh   tex detail weapon movamp lum50  dark color  team  play gcont  MAFBD  result";

/// `farust art-audit [GAME_DIR] [--pkg DIR] [--units a,b|--pilots] [--faction F] [--no-fa]
/// [--fa-rows] [--json] [--check] [--thresholds FILE] [--write-thresholds FILE]`.
/// Phase 189: art ids of the committed content units (`factions/*/units/*.bp`), sorted.
pub fn content_art_ids(pkg: &Path) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    let fdir = pkg.join("factions");
    let factions = std::fs::read_dir(&fdir).map_err(|e| format!("{}: {e}", fdir.display()))?;
    for f in factions.flatten() {
        let Ok(units) = std::fs::read_dir(f.path().join("units")) else { continue };
        for u in units.flatten() {
            let name = u.file_name().to_string_lossy().into_owned();
            if let Some(id) = name.strip_suffix(".bp") {
                ids.push(id.to_string());
            }
        }
    }
    ids.sort();
    Ok(ids)
}

/// Phase 189: `art-audit --textures` — per-channel PSNR of every shipped content texture
/// against its uncompressed source (all mips of at least 16 px), with the importer's floors.
pub fn texture_audit(
    pkg: &Path,
    units: Option<&BTreeSet<String>>,
    faction: Option<&str>,
    check: bool,
) -> Result<(), String> {
    let ids: Vec<String> = content_art_ids(pkg)?
        .into_iter()
        .filter(|id| units.is_none_or(|u| u.contains(id)))
        .filter(|id| faction.is_none_or(|f| id.starts_with(f)))
        .collect();
    let threads = crate::jobs::default_thread_count().min(8);
    let rows =
        crate::jobs::par_map_ordered(&ids, threads, |_, id| crate::asset_import::committed_texture_quality(pkg, id));
    // (faction, map, channel) -> [(worst PSNR, mean abs error)] per unit.
    type ChannelKey = (String, &'static str, &'static str);
    let mut by_channel: BTreeMap<ChannelKey, Vec<(f64, f64)>> = BTreeMap::new();
    let mut fails = Vec::new();
    println!(
        "art-audit --textures: floors {:.0} dB colour / {:.0} dB team mask / {:.0} dB normal (worst of mip 0 and every mip >= {} px)",
        crate::asset_import::PSNR_FLOOR_COLOR,
        crate::asset_import::PSNR_FLOOR_TEAM,
        crate::asset_import::PSNR_FLOOR_NORMAL,
        crate::asset_import::QUALITY_MIN_MIP
    );
    let exceptions = crate::asset_import::uncompressed_albedo_ids(
        &pkg.join("src").join(crate::asset_import::UNCOMPRESSED_ALBEDO_LIST),
    )
    .unwrap_or_default();
    if !exceptions.is_empty() {
        println!(
            "albedo shipped uncompressed (src/{}): {}",
            crate::asset_import::UNCOMPRESSED_ALBEDO_LIST,
            exceptions.join(", ")
        );
    }
    println!("{:<34} {:>8} {:>8} {:>8} {:>8}  worst channel", "unit", "albedo", "spec", "team", "normal");
    for (id, r) in ids.iter().zip(rows) {
        let q = match r {
            Ok(q) => q,
            Err(e) => {
                fails.push(format!("{id}: {e}"));
                continue;
            }
        };
        let fac = id.split('_').next().unwrap_or("").to_string();
        let worst = |pred: &dyn Fn(&crate::asset_import::ChannelQuality) -> bool| {
            q.channels.iter().filter(|c| pred(c)).map(|c| c.psnr.min(c.worst_mip)).fold(f64::INFINITY, f64::min)
        };
        let f = |v: f64| if v.is_finite() { format!("{v:.1}") } else { "exact".into() };
        let low = q
            .channels
            .iter()
            .min_by(|a, b| (a.psnr.min(a.worst_mip) - a.floor).total_cmp(&(b.psnr.min(b.worst_mip) - b.floor)))
            .map(|c| format!("{} {} {:.1} (mae {:.2})", c.map, c.channel, c.psnr.min(c.worst_mip), c.mean_abs))
            .unwrap_or_default();
        println!(
            "{:<34} {:>8} {:>8} {:>8} {:>8}  {low}",
            id,
            f(worst(&|c| c.map == "albedo")),
            f(worst(&|c| c.map == "spec_team" && c.channel != "team")),
            f(worst(&|c| c.channel == "team")),
            f(worst(&|c| c.map == "normal")),
        );
        for c in &q.channels {
            by_channel.entry((fac.clone(), c.map, c.channel)).or_default().push((c.psnr.min(c.worst_mip), c.mean_abs));
            if !c.pass() {
                fails.push(format!("{id}: {} {} {:.1} dB < {:.0}", c.map, c.channel, c.psnr.min(c.worst_mip), c.floor));
            }
        }
    }
    println!("per faction and channel: min / median PSNR (dB), max mean abs error (8-bit steps)");
    for ((fac, map, ch), mut v) in by_channel {
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mae = v.iter().map(|x| x.1).fold(0.0, f64::max);
        let f = |x: f64| if x.is_finite() { format!("{x:.1}") } else { "exact".into() };
        println!("  {fac:<9} {map:<9} {ch:<6} {:>6} / {:>6}  mae {mae:.2}", f(v[0].0), f(v[v.len() / 2].0));
    }
    println!(
        "textures: {}/{} units pass",
        ids.len() - fails.iter().map(|f| f.split(':').next()).collect::<BTreeSet<_>>().len(),
        ids.len()
    );
    for f in &fails {
        println!("  FAIL {f}");
    }
    if check && !fails.is_empty() {
        return Err(format!("art-audit --textures: {} channel(s) below the compression floor", fails.len()));
    }
    Ok(())
}

pub fn cmd_art_audit(args: &[String]) -> Result<(), String> {
    let usage = "usage: farust art-audit [GAME_DIR] [--pkg DIR] [--units ID,..|--pilots] [--faction F] [--no-fa] [--fa-rows] [--rim] [--json] [--check] [--thresholds FILE] [--write-thresholds FILE] [--textures]";
    let mut game_dir = None;
    let mut textures = false;
    let mut pkg = PathBuf::from("content/farust-content");
    let (mut json, mut check, mut no_fa, mut fa_rows, mut pilots) = (false, false, false, false, false);
    let (mut units, mut faction, mut th_file, mut write_th) = (None::<BTreeSet<String>>, None::<String>, None, None);
    let mut i = 2;
    while i < args.len() {
        let next = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i).cloned().ok_or_else(|| usage.to_string())
        };
        match args[i].as_str() {
            "--json" => json = true,
            "--check" => check = true,
            "--no-fa" => no_fa = true,
            "--fa-rows" => fa_rows = true,
            "--pilots" => pilots = true,
            // Phase 189: block-compression error of the shipped textures against their sources.
            "--textures" => textures = true,
            // Phase 188: content units scored with the rim light at full (darkest-ground) weight.
            "--rim" => {
                CONTENT_RIM.store(crate::content_look::rim_weight(1.0).to_bits(), std::sync::atomic::Ordering::Relaxed)
            }
            "--pkg" => pkg = PathBuf::from(next(&mut i)?),
            "--units" => {
                units = Some(next(&mut i)?.split(',').map(|s| s.trim().to_ascii_lowercase()).collect());
            }
            "--faction" => faction = Some(next(&mut i)?.to_ascii_lowercase()),
            "--thresholds" => th_file = Some(PathBuf::from(next(&mut i)?)),
            "--write-thresholds" => write_th = Some(PathBuf::from(next(&mut i)?)),
            a if !a.starts_with("--") => game_dir = Some(PathBuf::from(a)),
            a => return Err(format!("art-audit: unknown flag {a}\n{usage}")),
        }
        i += 1;
    }
    if textures {
        return texture_audit(&pkg, units.as_ref(), faction.as_deref(), check);
    }
    let stored = match &th_file {
        Some(p) => Thresholds::parse(&std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?)?,
        None => Thresholds::stored()?,
    };
    if pilots {
        units = Some(stored.pilots.iter().cloned().collect());
    }
    let game_dir = game_dir.unwrap_or_else(crate::scd::default_game_dir);
    let fa_available = !no_fa && crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file();
    let fa = if fa_available { audit_fa(&game_dir, None)? } else { Vec::new() };
    if write_th.is_some() && fa.is_empty() {
        return Err("art-audit --write-thresholds needs the FA install".into());
    }
    let th = if fa.is_empty() { stored.clone() } else { derive_thresholds(&fa, stored.pilots.clone()) };
    if let Some(p) = &write_th {
        if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        std::fs::write(p, th.to_json()).map_err(|e| format!("{}: {e}", p.display()))?;
        eprintln!("art-audit: wrote {} ({})", p.display(), th.source);
    }
    let content: Vec<ArtRow> = {
        let mut rows = Vec::new();
        for r in audit_content(&pkg, units.as_ref()) {
            match r {
                Ok(row) => rows.push(row),
                Err((id, e)) => eprintln!("art-audit: {id}: {e}"),
            }
        }
        rows.retain(|r| faction.as_deref().is_none_or(|f| r.faction.starts_with(f)));
        rows
    };
    let fa_shown: Vec<&ArtRow> =
        fa.iter().filter(|r| fa_rows || units.as_ref().is_some_and(|u| u.contains(&r.id))).collect();
    let results: Vec<(&ArtRow, Vec<String>)> =
        fa_shown.iter().copied().chain(content.iter()).map(|r| (r, failures(r, &th))).collect();
    let content_fails = results.iter().filter(|(r, f)| r.source == "content" && !f.is_empty()).count();
    if json {
        let buckets: Vec<String> = th
            .buckets
            .iter()
            .map(|(b, bb)| {
                format!(
                    "\"{}\":{{\"n\":{},\"pass_bar\":{{\"tris\":{},\"hard_edge\":{},\"silhouette\":{},\"tex_detail\":{},\"weapon_share\":{}}}}}",
                    b.key(),
                    bb.n,
                    pass_bar(bb).tris,
                    r4(pass_bar(bb).hard_edge),
                    r4(pass_bar(bb).silhouette),
                    r4(pass_bar(bb).tex_detail),
                    r4(pass_bar(bb).weapon_share)
                )
            })
            .collect();
        let rows: Vec<String> = results.iter().map(|(r, f)| row_json(r, f)).collect();
        println!(
            "{{\"format\":\"farust-art-audit-report-1\",\"thresholds_from\":\"{}\",\"buckets\":{{{}}},\"rows\":[{}],\"content_units\":{},\"content_fails\":{}}}",
            if fa.is_empty() { "stored" } else { "fa" },
            buckets.join(","),
            rows.join(","),
            content.len(),
            content_fails
        );
    } else {
        println!(
            "art-audit: thresholds from {} ({})",
            if fa.is_empty() { THRESHOLDS_PATH } else { "the FA install" },
            th.source
        );
        println!(
            "FA numbers per bucket (p25 / p50; pass bar: hard, tex, colour, army colour, play detail and ground contrast at p50, tris / silhouette / weapon / dark share at p25; caps: median luminance p75, blown and tex p90):"
        );
        for (b, bb) in &th.buckets {
            println!(
                "  {:<9} n={:<3} tris {:>5}/{:<5} hard {:.3}/{:.3} silh {:.3}/{:.3} tex {:.2}/{:.2} weapon {:.3}/{:.3}  anim share {}",
                b.key(),
                bb.n,
                bb.p25.tris.round(),
                bb.p50.tris.round(),
                bb.p25.hard_edge,
                bb.p50.hard_edge,
                bb.p25.silhouette,
                bb.p50.silhouette,
                bb.p25.tex_detail,
                bb.p50.tex_detail,
                bb.p25.weapon_share,
                bb.p50.weapon_share,
                bb.anim_share.iter().map(|(k, v)| format!("{k} {:.0}%", v * 100.0)).collect::<Vec<_>>().join(", ")
            );
            println!(
                "  {:<9}       look: lum50 {:.2}/{:.2}/{:.2} (p25/p50/p75) dark {:.2}/{:.2} color {:.3}/{:.3} team {:.3}/{:.3} play {:.1}/{:.1} gcont {:.3}/{:.3} blown p90 {:.3} tex p90 {:.2}",
                "",
                bb.p25.lum_p50,
                bb.p50.lum_p50,
                bb.p75.lum_p50,
                bb.p25.dark,
                bb.p50.dark,
                bb.p25.chroma,
                bb.p50.chroma,
                bb.p25.team,
                bb.p50.team,
                bb.p25.play_detail,
                bb.p50.play_detail,
                bb.p25.ground_contrast,
                bb.p50.ground_contrast,
                bb.p90.blown,
                bb.p90.tex_detail
            );
        }
        // Compare at the precision the file stores (the JSON rounds every number).
        let rounded = Thresholds::parse(&th.to_json()).map(|t| t.buckets).unwrap_or_default();
        if !fa.is_empty() && stored.buckets != rounded {
            println!("  (the FA numbers differ from {THRESHOLDS_PATH}: refresh it with --write-thresholds)");
        }
        println!("{HEADER}");
        for (r, f) in &results {
            println!("{}", row_line(r, f));
        }
        // Phase 212: what the armed content units aim with.
        let armed: Vec<&ArtRow> = content.iter().filter(|r| r.traits.armed).collect();
        let fixed: Vec<&str> = armed.iter().filter(|r| r.aim.fixed_mount).map(|r| r.id.as_str()).collect();
        let wrong = armed.iter().filter(|r| !r.aim.wrong.is_empty()).count();
        println!(
            "aim: {} armed content units, {} aim with their turret bones, {wrong} with a non-turret bone, {} fixed mounts (no turret bone: the hull aims): {}",
            armed.len(),
            armed.len() - fixed.len() - wrong,
            fixed.len(),
            if fixed.is_empty() { "-".to_string() } else { fixed.join(", ") }
        );
        // Phase 210: name-moved bones are a lint, not a failure.
        for r in &content {
            for (bone, rule) in &r.name_moved {
                println!(
                    "LINT {:<28} bone '{bone}' looks like a {rule} but Display.IdleLife does not declare it (Wheels, ClipOnly, Rotators): it stays still",
                    r.id
                );
            }
        }
        let content_pass = content.len() - content_fails;
        println!("content: {content_pass}/{} pass", content.len());
    }
    if check && content_fails > 0 {
        return Err(format!("art-audit: {content_fails} content unit(s) below the art standard"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type Soup = (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[u32; 3]>);

    fn cube(flat: bool) -> Soup {
        let c = |x: f32, y: f32, z: f32| [x, y, z];
        let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
            ([1.0, 0.0, 0.0], [c(1., -1., -1.), c(1., 1., -1.), c(1., 1., 1.), c(1., -1., 1.)]),
            ([-1.0, 0.0, 0.0], [c(-1., -1., 1.), c(-1., 1., 1.), c(-1., 1., -1.), c(-1., -1., -1.)]),
            ([0.0, 1.0, 0.0], [c(-1., 1., -1.), c(-1., 1., 1.), c(1., 1., 1.), c(1., 1., -1.)]),
            ([0.0, -1.0, 0.0], [c(-1., -1., 1.), c(-1., -1., -1.), c(1., -1., -1.), c(1., -1., 1.)]),
            ([0.0, 0.0, 1.0], [c(-1., -1., 1.), c(1., -1., 1.), c(1., 1., 1.), c(-1., 1., 1.)]),
            ([0.0, 0.0, -1.0], [c(1., -1., -1.), c(-1., -1., -1.), c(-1., 1., -1.), c(1., 1., -1.)]),
        ];
        let (mut p, mut n, mut t) = (Vec::new(), Vec::new(), Vec::new());
        for (fnrm, q) in faces {
            let b = p.len() as u32;
            for v in q {
                p.push(v);
                n.push(if flat { fnrm } else { unit3(v).unwrap() });
            }
            t.push([b, b + 1, b + 2]);
            t.push([b, b + 2, b + 3]);
        }
        (p, n, t)
    }

    #[test]
    fn flat_cube_is_hard_smooth_cube_is_not() {
        let (p, n, t) = cube(true);
        let (hard, crease) = edge_metrics(&p, &n, &t);
        // 12 cube edges of 18 interior edges are creases (the 6 face diagonals are flat).
        assert!((crease - 12.0 / 18.0).abs() < 1e-4, "crease {crease}");
        assert!((hard - crease).abs() < 1e-4, "hard {hard}");
        let (p, n, t) = cube(false);
        let (hard, crease) = edge_metrics(&p, &n, &t);
        assert!(hard < 1e-4 && (crease - 12.0 / 18.0).abs() < 1e-4);
    }

    #[test]
    fn silhouette_convex_low_notched_high() {
        let (p, _, t) = cube(true);
        let convex = silhouette_score(&p, &t);
        assert!(convex < 0.02, "cube silhouette {convex}");
        // An L of two boxes reads concave.
        let (mut p2, _, t2) = cube(true);
        let mut t2 = t2;
        let off = p2.len() as u32;
        let (q, _, tq) = cube(true);
        p2.extend(q.iter().map(|v| [v[0] * 0.3 + 1.3, v[1] * 0.3 + 0.7, v[2] * 3.0]));
        t2.extend(tq.iter().map(|x| [x[0] + off, x[1] + off, x[2] + off]));
        let l = silhouette_score(&p2, &t2);
        assert!(l > convex + 0.05, "L silhouette {l}");
    }

    #[test]
    fn content_bone_convention() {
        let names = ["root", "body", "turret", "turret_pitch", "barrel_01", "muzzle_01", "build_01", "turret_x"];
        let [y, p, r, m, b] = crate::asset_import::reserved_bones(&names);
        assert_eq!((y, p, r, m, b), (vec![2], vec![3], vec![4], vec![5], vec![6]));
    }

    #[test]
    fn thresholds_round_trip_and_stored_file_parses() {
        let th = Thresholds::stored().expect("stored thresholds parse");
        assert!(!th.buckets.is_empty(), "stored thresholds have buckets");
        assert_eq!(th.pilots.len(), 9, "nine Phase 184 pilot units");
        let again = Thresholds::parse(&th.to_json()).unwrap();
        assert_eq!(again.pilots, th.pilots);
        assert_eq!(again.buckets.len(), th.buckets.len());
    }

    /// Phase 184 exit: the nine pilot units meet the stored FA-derived bar (no FA data needed).
    #[test]
    fn phase184_pilot_units_pass_the_art_standard() {
        let pkg = Path::new("content/farust-content");
        if !pkg.join("package.toml").is_file() {
            eprintln!("skipping: no content package");
            return;
        }
        let th = Thresholds::stored().unwrap();
        let only: BTreeSet<String> = th.pilots.iter().cloned().collect();
        let rows = audit_content(pkg, Some(&only));
        assert_eq!(rows.len(), 9, "all nine pilots load");
        for r in rows {
            let r = r.unwrap_or_else(|(id, e)| panic!("{id}: {e}"));
            let f = failures(&r, &th);
            assert!(f.is_empty(), "{}: {}", r.id, f.join("; "));
        }
    }
}
