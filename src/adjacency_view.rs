//! Phase 145: adjacency made visible.
//!
//! Forged Alliance draws a link effect between two touching structures as soon as one gives
//! the other an adjacency bonus (`lua/sim/AdjacencyBuffFunctions.lua` L13–17 →
//! `StructureUnit:CreateAdjacentEffect` → `lua/EffectUtilities.lua` `CreateAdjacencyBeams`
//! L801ff.: one hub on each building's mesh edge facing the other, faction beam
//! `/effects/emitters/adjacency_<faction>_beam_01_emit.bp` between them, node meshes in the
//! gap). This module is the farust counterpart, render / UI only — nothing here is hashed,
//! sent over the network or read by the sim:
//!
//! - [`flush_snap`]: hand placement snaps to a flush position next to a structure it would
//!   exchange a bonus with (factories included), so the edge-contact rule is met without
//!   pixel-precise aiming.
//! - [`append_link_effects`]: the always-on link between every own / allied giver–receiver pair,
//!   with FA's per-faction beam colour read from the install (original colours without one).
//! - [`placement_lines`], [`unit_view_lines`], [`army_adj_gain`]: the placement ghost text
//!   ("-1.56% E build for Land Factory"), the unit view's given / received list with numbers,
//!   and the economy bar's adjacency saving per second.
//! - `farust adjacency repro|snapshot`: the scripted reproduction through the interactive
//!   session and the offscreen pair snapshots under `docs/phase145/`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::play::{PlaySession, append_beam, sample_terrain_y};
use crate::scene::GpuVertex;
use crate::scmap::ScMap;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::adjacency::{AdjPair, AdjPairEffect, adjacency_pairs, exchanges_adjacency};
use crate::skirmish::{AdjAffect, AdjLink, AdjState, ArmyId, RectBox, Role, Skirmish, Unit, UnitId, UnitType};

// ---------------------------------------------------------------------------
// Flush snapping (input side)
// ---------------------------------------------------------------------------

/// Largest gap (milli) between a grid-snapped placement and a bonus partner's edge that hand
/// placement closes. FA's build grid is 1 m, so a cursor half a cell off used to leave a
/// one-cell gap (no contact, no bonus) — the Phase 145 reproduction measured 6 of 21 cursor
/// positions within ±1 m of the flush spot next to a land factory ending in a gap and 5 blocked.
pub const FLUSH_MAGNET: i64 = SCALE * 3 / 2;

/// Phase 145: snaps a single hand placement of `btype` to a flush site against an own structure
/// it would exchange an FA adjacency bonus with (either direction; factories included).
///
/// `grid` is the plain grid-snapped site for `cursor`. Returns `None` (keep `grid`) when the grid
/// site already touches a bonus partner and is free, or when no partner side lies within
/// [`FLUSH_MAGNET`] of it. Otherwise the candidate on the partner side nearest the cursor wins:
/// flush on the perpendicular axis, the along-edge coordinate kept on the grid and pulled in by
/// whole cells until the shared edge is positive. Blocked sites (terrain, structures, queued
/// builds in `queued`) are skipped.
pub fn flush_snap(
    world: &Skirmish,
    army: ArmyId,
    btype: &str,
    cursor: (i64, i64),
    grid: (i64, i64),
    queued: &[RectBox],
) -> Option<(i64, i64)> {
    let bt = world.catalog().get(btype)?;
    if !bt.role.is_structure() || matches!(bt.role, Role::Extractor | Role::Hydro) {
        return None;
    }
    let table = &world.catalog().adjacency;
    let half = bt.box_half();
    let free = |p: (i64, i64)| {
        let b = RectBox::from_center(p.0, p.1, half);
        world.site_is_free(btype, p.0, p.1) && !queued.iter().any(|q| q.overlaps(&b))
    };
    let gbox = RectBox::from_center(grid.0, grid.1, half);
    let reach = 2 * SCALE + FLUSH_MAGNET;
    let partners: Vec<RectBox> = world
        .units()
        .filter(|u| u.alive && u.army == army && u.role.is_structure() && u.carried_by.is_none())
        .filter(|u| {
            let b = u.footprint_box();
            gbox.x0 <= b.x1 + reach && gbox.x1 >= b.x0 - reach && gbox.z0 <= b.z1 + reach && gbox.z1 >= b.z0 - reach
        })
        .filter(|u| world.catalog().get(&u.type_id).is_some_and(|ut| exchanges_adjacency(table, bt, ut)))
        .map(Unit::footprint_box)
        .collect();
    if partners.is_empty() || (partners.iter().any(|p| gbox.touches_edge(p)) && free(grid)) {
        return None;
    }
    let (hx, hz) = half;
    // Along-edge coordinate pulled inside `(lo, hi)` (exclusive) in whole cells (keeps grid parity).
    let pull = |v: i64, lo: i64, hi: i64| -> Option<i64> {
        if hi <= lo {
            return None;
        }
        let mut v = v;
        if v <= lo {
            v += (lo - v) / SCALE * SCALE + SCALE;
        }
        if v >= hi {
            v -= (v - hi) / SCALE * SCALE + SCALE;
        }
        (v > lo && v < hi).then_some(v)
    };
    let mut best: Option<(i128, (i64, i64))> = None;
    for p in &partners {
        // (gap of the grid site to this side, flush coordinate, along-edge coordinate, own half)
        // for the partner's east, west, south (+z) and north (-z) sides.
        let sides = [
            (gbox.x0 - p.x1, p.x1 + hx, pull(grid.1, p.z0 - hz, p.z1 + hz), hx),
            (p.x0 - gbox.x1, p.x0 - hx, pull(grid.1, p.z0 - hz, p.z1 + hz), hx),
            (gbox.z0 - p.z1, p.z1 + hz, pull(grid.0, p.x0 - hx, p.x1 + hx), hz),
            (p.z0 - gbox.z1, p.z0 - hz, pull(grid.0, p.x0 - hx, p.x1 + hx), hz),
        ];
        for (k, (gap, flush, along, own_half)) in sides.into_iter().enumerate() {
            let Some(along) = along else {
                continue;
            };
            if gap < -own_half || gap > FLUSH_MAGNET {
                continue;
            }
            // The grid site must face this side (not merely sit off a corner).
            let along_grid = if k < 2 { grid.1 } else { grid.0 };
            if (along - along_grid).abs() > FLUSH_MAGNET {
                continue;
            }
            let c = if k < 2 { (flush, along) } else { (along, flush) };
            if !free(c) {
                continue;
            }
            let (dx, dz) = ((c.0 - cursor.0) as i128, (c.1 - cursor.1) as i128);
            let d2 = dx * dx + dz * dz;
            if best.is_none_or(|(bd, bp)| (d2, c) < (bd, bp)) {
                best = Some((d2, c));
            }
        }
    }
    best.map(|(_, c)| c)
}

// ---------------------------------------------------------------------------
// Link effect (render side)
// ---------------------------------------------------------------------------

/// The FA factions' adjacency effect families (`CreateAdjacencyBeams` picks by the receiver's
/// `General.FactionName`); content factions use [`LinkFaction::Other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkFaction {
    Uef,
    Cybran,
    Aeon,
    Seraphim,
    Other,
}

impl LinkFaction {
    pub const ALL: [Self; 5] = [Self::Uef, Self::Cybran, Self::Aeon, Self::Seraphim, Self::Other];

    pub fn of(t: &UnitType) -> Self {
        let has = |c: &str| t.ext.categories.iter().any(|x| x.eq_ignore_ascii_case(c));
        if has("UEF") {
            Self::Uef
        } else if has("CYBRAN") {
            Self::Cybran
        } else if has("AEON") {
            Self::Aeon
        } else if has("SERAPHIM") {
            Self::Seraphim
        } else {
            Self::Other
        }
    }

    /// FA beam blueprint of this faction (Seraphim draws node emitters only, no beam).
    pub const fn fa_beam(self) -> Option<&'static str> {
        match self {
            Self::Uef => Some("effects/emitters/adjacency_uef_beam_01_emit.bp"),
            Self::Cybran => Some("effects/emitters/adjacency_cybran_beam_01_emit.bp"),
            Self::Aeon => Some("effects/emitters/adjacency_aeon_beam_01_emit.bp"),
            Self::Seraphim | Self::Other => None,
        }
    }

    /// Original colours (used without an install, for Seraphim and for content factions).
    pub const fn fallback_rgb(self) -> [f32; 3] {
        match self {
            Self::Uef => [0.35, 0.55, 1.0],
            Self::Cybran => [1.0, 0.35, 0.30],
            Self::Aeon => [0.30, 0.75, 1.0],
            Self::Seraphim => [1.0, 0.92, 0.55],
            Self::Other => [0.40, 1.0, 0.75],
        }
    }

    /// FA beam `Thickness` (world units, full width) of the faction's link: the stock
    /// `adjacency_<faction>_beam_01_emit.bp` values (UEF 0.015, Cybran 0.025, Aeon 0.05);
    /// Seraphim draws no beam (node emitters only) and content factions borrow Cybran's.
    pub const fn fallback_thickness(self) -> f32 {
        match self {
            Self::Uef => 0.015,
            Self::Cybran | Self::Other => 0.025,
            Self::Aeon => 0.05,
            Self::Seraphim => 0.02,
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Uef => 0,
            Self::Cybran => 1,
            Self::Aeon => 2,
            Self::Seraphim => 3,
            Self::Other => 4,
        }
    }
}

/// Link hue and wire thickness per faction from the FA beam blueprint (`StartColor`,
/// `Thickness`) in `effects.scd` under `game_dir`. The hue is normalised to full brightness (FA
/// blends its beams additively over a texture at alpha 0.1–0.5; farust draws flat alpha-blended
/// quads, so the brightness and alpha are ours). Without an install: [`LinkFaction`] fallbacks.
pub fn load_link_style(game_dir: &Path) -> [LinkStyle; 5] {
    let mut t = LinkFaction::ALL.map(|f| LinkStyle { rgb: f.fallback_rgb(), thickness: f.fallback_thickness() });
    let effects = crate::scd::gamedata_dir(game_dir).join("effects.scd");
    if !effects.is_file() {
        return t;
    }
    for f in LinkFaction::ALL {
        let Some(path) = f.fa_beam() else {
            continue;
        };
        let Ok((_, bytes)) = crate::scd::read_scd_file_ci(&effects, path) else {
            continue;
        };
        if let Ok(crate::effects::EffectBp::Beam(b)) =
            crate::effects::parse_effect_blueprint(&String::from_utf8_lossy(&bytes))
        {
            let c = b.start_color;
            let m = c[0].max(c[1]).max(c[2]);
            if m > 0.0 {
                t[f.index()].rgb = [c[0] / m, c[1] / m, c[2] / m];
            }
            if b.thickness.is_finite() && b.thickness > 0.0 {
                t[f.index()].thickness = b.thickness;
            }
        }
    }
    t
}

/// Phase 159: one faction's link look: hue and FA beam thickness (world units, full width).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinkStyle {
    pub rgb: [f32; 3],
    pub thickness: f32,
}

fn link_style_table() -> &'static [LinkStyle; 5] {
    static TABLE: OnceLock<[LinkStyle; 5]> = OnceLock::new();
    TABLE.get_or_init(|| load_link_style(&crate::scd::default_game_dir()))
}

/// Link colour of a pair (receiver's faction, as in FA) with alpha `a`.
pub fn link_color(receiver: &UnitType, a: f32) -> [f32; 4] {
    let c = link_style_table()[LinkFaction::of(receiver).index()].rgb;
    [c[0], c[1], c[2], a]
}

/// FA wire thickness of a pair's link (receiver's faction).
pub fn link_thickness(receiver: &UnitType) -> f32 {
    link_style_table()[LinkFaction::of(receiver).index()].thickness
}

/// FA's hub placement (`CreateAdjacencyBeams` L877–975, simplified): each hub sits on the
/// building's *mesh* edge (`SizeX/SizeZ * 0.5` from its centre, never outside its box) facing
/// the other building, along the middle of the shared box edge. Returns `None` when the boxes
/// do not share an edge. Positions are milli-units `(x, z)`.
pub fn link_hubs(
    a: RectBox,
    a_mesh_half: (i64, i64),
    b: RectBox,
    b_mesh_half: (i64, i64),
) -> Option<((i64, i64), (i64, i64))> {
    if !a.touches_edge(&b) {
        return None;
    }
    let ac = ((a.x0 + a.x1) / 2, (a.z0 + a.z1) / 2);
    let bc = ((b.x0 + b.x1) / 2, (b.z0 + b.z1) / 2);
    let clamp_half = |mesh: i64, box_half: i64| mesh.clamp(SCALE / 4, box_half.max(SCALE / 4));
    let (ahx, ahz) = (clamp_half(a_mesh_half.0, (a.x1 - a.x0) / 2), clamp_half(a_mesh_half.1, (a.z1 - a.z0) / 2));
    let (bhx, bhz) = (clamp_half(b_mesh_half.0, (b.x1 - b.x0) / 2), clamp_half(b_mesh_half.1, (b.z1 - b.z0) / 2));
    if a.x1 == b.x0 || a.x0 == b.x1 {
        let zm = (a.z0.max(b.z0) + a.z1.min(b.z1)) / 2;
        let s = if a.x1 == b.x0 { 1 } else { -1 };
        Some(((ac.0 + s * ahx, zm), (bc.0 - s * bhx, zm)))
    } else {
        let xm = (a.x0.max(b.x0) + a.x1.min(b.x1)) / 2;
        let s = if a.z1 == b.z0 { 1 } else { -1 };
        Some(((xm, ac.1 + s * ahz), (xm, bc.1 - s * bhz)))
    }
}

fn mesh_half(t: &UnitType) -> (i64, i64) {
    (t.size[0] / 2, t.size[2] / 2)
}

/// Phase 159: half-width (world units) of a link's core wire: FA's beam `thickness` (full
/// width), never thinner than ~1.5 px at the current zoom so the wire does not alias away, and at
/// most 0.06 m — FA draws these as fine wires, not bars. `emphasis` widens hovered / selected links.
pub fn link_half_width(thickness: f32, zoom_boost: f32, emphasis: f32) -> f32 {
    let floor = 0.018 * zoom_boost.max(1.0).sqrt();
    (thickness * 0.5).max(floor).min(0.06) * emphasis
}

/// Draws one link the way FA's `CreateAdjacencyBeams` does: a fine wire between the two hubs just
/// above the ground (FA: hub height + 0.05, in the gap between the meshes) with a faint glow
/// around it, and a small node at each hub — the receiver's node larger, so the direction of the
/// bonus still reads at a glance. `thickness` is the faction's FA beam thickness ([`link_thickness`]).
#[allow(clippy::too_many_arguments)] // mirrors the other overlay helpers' (verts, indices, scmap, ...) shape
pub fn append_link(
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    scmap: &ScMap,
    giver_hub: (f32, f32),
    receiver_hub: (f32, f32),
    color: [f32; 4],
    thickness: f32,
    zoom_boost: f32,
    emphasis: f32,
) {
    let w = link_half_width(thickness, zoom_boost, emphasis);
    let lift = 0.12;
    let p = |x: f32, z: f32| [x, sample_terrain_y(scmap, x, z) + lift, z];
    let (g, r) = (giver_hub, receiver_hub);
    let (dx, dz) = (r.0 - g.0, r.1 - g.1);
    let len = (dx * dx + dz * dz).sqrt();
    // Subdivide per metre so the wire follows uneven ground.
    let n = (len.ceil() as usize).clamp(1, 16);
    let glow = [color[0], color[1], color[2], color[3] * 0.22];
    let core = [color[0] * 0.6 + 0.4, color[1] * 0.6 + 0.4, color[2] * 0.6 + 0.4, color[3]];
    for k in 0..n {
        let (t0, t1) = (k as f32 / n as f32, (k + 1) as f32 / n as f32);
        let a = p(g.0 + dx * t0, g.1 + dz * t0);
        let b = p(g.0 + dx * t1, g.1 + dz * t1);
        append_beam(verts, indices, a, b, w * 2.5, glow);
        append_beam(verts, indices, [a[0], a[1] + 0.01, a[2]], [b[0], b[1] + 0.01, b[2]], w, core);
    }
    // Nodes: small crossing bars at each hub (FA's node meshes); the receiver's 1.5× larger.
    for (c, s) in [(g, 1.0f32), (r, 1.5f32)] {
        let half = (w * 3.0).max(0.07) * s;
        let y = sample_terrain_y(scmap, c.0, c.1) + lift + 0.02;
        append_beam(verts, indices, [c.0 - half, y, c.1], [c.0 + half, y, c.1], half * 0.35, core);
        append_beam(verts, indices, [c.0, y + 0.01, c.1 - half], [c.0, y + 0.01, c.1 + half], half * 0.35, core);
    }
}

/// Hub pair of a live giver → receiver pair, at the units' current box positions (milli).
pub fn pair_hubs(world: &Skirmish, giver: UnitId, receiver: UnitId) -> Option<((i64, i64), (i64, i64))> {
    let (g, r) = (world.unit(giver)?, world.unit(receiver)?);
    let (gt, rt) = (world.catalog().get(&g.type_id)?, world.catalog().get(&r.type_id)?);
    link_hubs(g.footprint_box(), mesh_half(gt), r.footprint_box(), mesh_half(rt))
}

/// Hub pair between a candidate site of `btype` at `pos` and live unit `other`
/// (candidate hub first).
pub fn candidate_hubs(
    world: &Skirmish,
    btype: &str,
    pos: (i64, i64),
    other: UnitId,
) -> Option<((i64, i64), (i64, i64))> {
    let bt = world.catalog().get(btype)?;
    let o = world.unit(other)?;
    let ot = world.catalog().get(&o.type_id)?;
    link_hubs(RectBox::from_center(pos.0, pos.1, bt.box_half()), mesh_half(bt), o.footprint_box(), mesh_half(ot))
}

fn milli_f(p: (i64, i64)) -> (f32, f32) {
    (p.0 as f32 / SCALE as f32, p.1 as f32 / SCALE as f32)
}

/// Phase 145: the always-on FA link effect between every giver → receiver pair the viewer may
/// see (own and allied structures; every army when spectating or watching a replay). Pairs
/// that exchange bonuses both ways are drawn once. Pairs touching the hovered or a selected
/// structure are drawn wider and brighter.
pub fn append_link_effects(
    session: &PlaySession,
    scmap: &ScMap,
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    zoom_boost: f32,
) {
    let world = &session.world;
    let see_all = session.spectate || session.is_replay();
    let pairs = session.hud_cache.borrow_mut().adjacency_pairs(world);
    let mut drawn: std::collections::BTreeSet<(UnitId, UnitId)> = std::collections::BTreeSet::new();
    for p in pairs.iter() {
        let key = (p.giver.min(p.receiver), p.giver.max(p.receiver));
        if drawn.contains(&key) {
            continue;
        }
        let (Some(g), Some(r)) = (world.unit(p.giver), world.unit(p.receiver)) else {
            continue;
        };
        if !see_all && !world.are_allies(session.human_army, r.army) {
            continue;
        }
        let Some(rt) = world.catalog().get(&r.type_id) else {
            continue;
        };
        let Some((gh, rh)) = pair_hubs(world, g.id, r.id) else {
            continue;
        };
        drawn.insert(key);
        let focus =
            [p.giver, p.receiver].iter().any(|id| session.ui.hover_unit == Some(*id) || session.selected.contains(id));
        let (alpha, emphasis) = if focus { (0.95, 1.5) } else { (0.78, 1.0) };
        append_link(
            verts,
            indices,
            scmap,
            milli_f(gh),
            milli_f(rh),
            link_color(rt, alpha),
            link_thickness(rt),
            zoom_boost,
            emphasis,
        );
    }
}

/// Phase 145: the placement ghost's links: from each candidate site to the touching structures
/// it would give to / receive from, in FA's link style (candidate hub on the candidate's edge).
pub fn append_candidate_links(
    session: &PlaySession,
    scmap: &ScMap,
    verts: &mut Vec<GpuVertex>,
    indices: &mut Vec<u32>,
    zoom_boost: f32,
    btype: &str,
    per_site: &[((i64, i64), Vec<AdjLink>)],
) {
    let world = &session.world;
    let Some(bt) = world.catalog().get(btype) else {
        return;
    };
    for (pos, links) in per_site {
        for link in links {
            let Some((ch, oh)) = candidate_hubs(world, btype, *pos, link.neighbour_id) else {
                continue;
            };
            let receiver_t = if link.incoming { bt } else { world.catalog().get(&link.neighbour_type).unwrap_or(bt) };
            let (gh, rh) = if link.incoming { (oh, ch) } else { (ch, oh) };
            append_link(
                verts,
                indices,
                scmap,
                milli_f(gh),
                milli_f(rh),
                link_color(receiver_t, 0.9),
                link_thickness(receiver_t),
                zoom_boost,
                1.3,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Text: placement ghost, unit view, economy bar
// ---------------------------------------------------------------------------

fn display_name(world: &Skirmish, type_id: &str) -> String {
    let fb = world.catalog().get(type_id).map(|t| t.name.as_str()).unwrap_or(type_id);
    crate::loc::unit_display_name(type_id, fb)
}

/// Sums per-affect deltas over `effects`, dropping zero totals (ordered by affect).
fn sum_effects<'a>(effects: impl IntoIterator<Item = &'a AdjPairEffect>) -> Vec<(AdjAffect, i64)> {
    let mut t: BTreeMap<AdjAffect, i64> = BTreeMap::new();
    for e in effects {
        *t.entry(e.affect).or_insert(0) += e.delta_ppm;
    }
    t.into_iter().filter(|&(_, d)| d != 0).collect()
}

fn fmt_effects(effects: &[(AdjAffect, i64)]) -> String {
    effects.iter().map(|&(a, d)| crate::ui_parity::fmt_adj_delta(a, d)).collect::<Vec<_>>().join(", ")
}

/// `"+0.31 E/s"` / `"+12 M/s"` style per-second saving text (empty when both round to 0).
pub fn fmt_gain(mass: f32, energy: f32) -> String {
    let one = |v: f32, tag: &str| {
        let sign = if v < 0.0 { "-" } else { "+" };
        if v.abs() < 0.005 {
            None
        } else if v.abs() < 10.0 {
            Some(format!("{sign}{:.2} {tag}/s", v.abs()))
        } else {
            Some(format!("{sign}{:.0} {tag}/s", v.abs()))
        }
    };
    [one(mass, "M"), one(energy, "E")].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// Net per-second resource effect of changing unit `u`'s adjacency state from `from` to `to`
/// (income gained + drain saved), as `(mass, energy)`.
fn econ_gain(world: &Skirmish, u: &Unit, from: &AdjState, to: &AdjState) -> (f32, f32) {
    let a = crate::ui_parity::unit_econ_with(world, u, from);
    let b = crate::ui_parity::unit_econ_with(world, u, to);
    (b.mass_net() - a.mass_net(), b.energy_net() - a.energy_net())
}

/// Types of the structures currently giving `id` a bonus (one entry per giver), minus `skip`.
fn giver_types(world: &Skirmish, id: UnitId, skip: Option<UnitId>) -> Vec<&UnitType> {
    crate::skirmish::unit_adjacency_links(world, id)
        .into_iter()
        .filter(|l| l.incoming && Some(l.neighbour_id) != skip)
        .filter_map(|l| world.catalog().get(&l.neighbour_type))
        .collect()
}

type ByType = BTreeMap<String, (Vec<UnitId>, Vec<AdjPairEffect>)>;

fn by_type_parts(world: &Skirmish, map: &ByType, word: &str) -> Vec<String> {
    map.iter()
        .filter_map(|(tid, (ids, effs))| {
            let s = sum_effects(effs);
            if s.is_empty() {
                return None;
            }
            let n = if ids.len() > 1 { format!("{}x ", ids.len()) } else { String::new() };
            Some(format!("{} {word} {n}{}", fmt_effects(&s), display_name(world, tid)))
        })
        .collect()
}

/// Phase 145: the placement ghost text for `per_site` links of a candidate `btype` (one line
/// per direction): `"ADJ: -1.56% E build for Land Factory (+0.31 E/s now)"`,
/// `"ADJ: +12.5% E output from Energy Storage"`. Bonuses for the same neighbour type are summed
/// (a ring of four storages around one extractor reads `+50% M output`). The "now" figure is
/// what the receivers' current work would save or gain per second once the building stands.
pub fn placement_lines(world: &Skirmish, btype: &str, per_site: &[((i64, i64), Vec<AdjLink>)]) -> Vec<String> {
    let Some(bt) = world.catalog().get(btype) else {
        return Vec::new();
    };
    let lbl = crate::loc::tr("ui.adj.label", "ADJ");
    let mut out_by_type: ByType = BTreeMap::new();
    let mut in_by_type: ByType = BTreeMap::new();
    let mut new_givers: BTreeMap<UnitId, usize> = BTreeMap::new();
    for (_, links) in per_site {
        for l in links {
            let map = if l.incoming { &mut in_by_type } else { &mut out_by_type };
            let e = map.entry(l.neighbour_type.clone()).or_default();
            if !e.0.contains(&l.neighbour_id) {
                e.0.push(l.neighbour_id);
            }
            e.1.extend(l.effects.iter().copied());
            if !l.incoming {
                *new_givers.entry(l.neighbour_id).or_insert(0) += 1;
            }
        }
    }
    let mut lines = Vec::new();
    let parts = by_type_parts(world, &out_by_type, &crate::loc::tr("ui.adj.for", "for"));
    if !parts.is_empty() {
        // What the receivers' current work gains once the candidate(s) stand.
        let (mut gm, mut ge) = (0.0f32, 0.0f32);
        for (&rid, &count) in &new_givers {
            let Some(r) = world.unit(rid) else {
                continue;
            };
            let Some(rt) = world.catalog().get(&r.type_id) else {
                continue;
            };
            let mut givers = giver_types(world, rid, None);
            givers.extend(std::iter::repeat_n(bt, count));
            let to = world.catalog().adjacency.compute_state(rt, &givers);
            let (m, e) = econ_gain(world, r, &r.adj, &to);
            gm += m;
            ge += e;
        }
        let now = fmt_gain(gm, ge);
        let tail =
            if now.is_empty() { String::new() } else { format!(" ({now} {})", crate::loc::tr("ui.adj.now", "now")) };
        lines.push(format!("{lbl}: {}{tail}", parts.join("; ")));
    }
    let parts = by_type_parts(world, &in_by_type, &crate::loc::tr("ui.adj.from", "from"));
    if !parts.is_empty() {
        lines.push(format!("{lbl}: {}", parts.join("; ")));
    }
    lines
}

/// Phase 145: the unit view's adjacency list for structure `id`: one line per neighbour type
/// it receives from (`"from 2x T1 Power Generator: -3.13% E build"`), one per type it gives to
/// (`"to Land Factory: -1.56% E build"`), and what that is worth per second right now
/// (`"ADJ now: +0.31 E/s"` — own production / drain for a receiver, the receivers' for a giver).
pub fn unit_view_lines(world: &Skirmish, id: UnitId) -> Vec<String> {
    let Some(u) = world.unit(id) else {
        return Vec::new();
    };
    let links = crate::skirmish::unit_adjacency_links(world, id);
    if links.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for incoming in [true, false] {
        let mut by_type: BTreeMap<&str, (usize, Vec<AdjPairEffect>)> = BTreeMap::new();
        for l in links.iter().filter(|l| l.incoming == incoming) {
            let e = by_type.entry(l.neighbour_type.as_str()).or_default();
            e.0 += 1;
            e.1.extend(l.effects.iter().copied());
        }
        let word = if incoming { crate::loc::tr("ui.adj.from", "from") } else { crate::loc::tr("ui.adj.to", "to") };
        for (tid, (n, effs)) in by_type {
            let s = sum_effects(&effs);
            if s.is_empty() {
                continue;
            }
            let count = if n > 1 { format!("{n}x ") } else { String::new() };
            lines.push(format!("{word} {count}{}: {}", display_name(world, tid), fmt_effects(&s)));
        }
    }
    // Worth per second now: own flows, plus the receivers' flows this structure improves.
    let (mut gm, mut ge) = econ_gain(world, u, &AdjState::NEUTRAL, &u.adj);
    let mut receivers: Vec<UnitId> = links.iter().filter(|l| !l.incoming).map(|l| l.neighbour_id).collect();
    receivers.sort_unstable();
    receivers.dedup();
    for rid in receivers {
        let Some(r) = world.unit(rid) else {
            continue;
        };
        let Some(rt) = world.catalog().get(&r.type_id) else {
            continue;
        };
        let without = world.catalog().adjacency.compute_state(rt, &giver_types(world, rid, Some(id)));
        let (m, e) = econ_gain(world, r, &without, &r.adj);
        gm += m;
        ge += e;
    }
    let now = fmt_gain(gm, ge);
    if !now.is_empty() {
        lines.push(format!("{} {}: {now}", crate::loc::tr("ui.adj.label", "ADJ"), crate::loc::tr("ui.adj.now", "now")));
    }
    lines
}

/// Phase 145: what adjacency is worth to `army` right now, per second `(mass, energy)`:
/// production gained plus drain saved over every unit, against the same units without any
/// adjacency bonus. Shown next to the economy bar figures (which already include it).
pub fn army_adj_gain(world: &Skirmish, army: ArmyId) -> (f32, f32) {
    let (mut m, mut e) = (0.0f32, 0.0f32);
    for u in world.units().filter(|u| u.army == army && !u.adj.is_neutral()) {
        let (dm, de) = econ_gain(world, u, &AdjState::NEUTRAL, &u.adj);
        m += dm;
        e += de;
    }
    (m, e)
}

/// Economy bar suffix for one resource (`" ADJ+0.31"`), empty when adjacency is worth nothing.
pub fn bar_suffix(gain_per_s: f32) -> String {
    if gain_per_s.abs() < 0.05 {
        return String::new();
    }
    let lbl = crate::loc::tr("ui.adj.label", "ADJ");
    let a = gain_per_s.abs();
    let num = if a < 100.0 { format!("{a:.1}") } else { format!("{a:.0}") };
    format!(" {lbl}{}{num}", if gain_per_s < 0.0 { "-" } else { "+" })
}

/// The cached pair list type stored in the HUD cache.
pub type PairList = std::sync::Arc<Vec<AdjPair>>;

/// Builds the pair list for the HUD cache (see `HudCache::adjacency_pairs`).
pub fn build_pair_list(world: &Skirmish) -> PairList {
    std::sync::Arc::new(adjacency_pairs(world))
}

// ---------------------------------------------------------------------------
// Scripted reproduction & CLI: `farust adjacency repro | snapshot`
// ---------------------------------------------------------------------------

/// Economy bar figures as the top bar shows them (per second): gross income and drain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BarNumbers {
    pub mass_in: f32,
    pub mass_out: f32,
    pub energy_in: f32,
    pub energy_out: f32,
}

impl BarNumbers {
    pub fn of(session: &PlaySession) -> Self {
        let e = crate::ui_parity::army_econ(&session.world, session.human_army);
        let a = session.world.army(session.human_army);
        let per_s = |m: i64| m as f32 * TICK_HZ as f32 / SCALE as f32;
        Self {
            mass_in: a.map_or(0.0, |a| per_s(a.income_mass + e.upkeep_mass_tick)),
            mass_out: e.mass_out,
            energy_in: a.map_or(0.0, |a| per_s(a.income_energy + e.upkeep_energy_tick)),
            energy_out: e.energy_out,
        }
    }
}

impl std::fmt::Display for BarNumbers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "M +{:.2} -{:.2} | E +{:.2} -{:.2}", self.mass_in, self.mass_out, self.energy_in, self.energy_out)
    }
}

/// One step of the scripted reproduction.
#[derive(Debug, Clone)]
pub struct ReproStep {
    pub label: String,
    pub bar: BarNumbers,
    /// The receiver's own flow `(mass in, mass out, energy in, energy out)` per second.
    pub receiver: (f32, f32, f32, f32),
    /// The receiver's multiplier for the affect under test (ppm).
    pub adj_ppm: i64,
    /// The economy bar's adjacency suffix for `(mass, energy)`.
    pub bar_adj: (String, String),
}

/// Result of [`repro_faction`] for one faction.
#[derive(Debug, Clone)]
pub struct ReproReport {
    pub faction: String,
    pub factory: String,
    pub generator: String,
    pub extractor: String,
    pub storage: String,
    pub steps: Vec<ReproStep>,
    /// Hand-placement sweep around the flush spot east of the factory, cursor −1 m … +1 m in
    /// 0.1 m steps: `(flush, gap, blocked)` counts with the plain grid snap and with
    /// [`PlaySession::snap_single_build_pos`] (what the ghost and a click use).
    pub sweep_grid: (u32, u32, u32),
    pub sweep_session: (u32, u32, u32),
    pub pgen_touches: bool,
    pub storage_touches: bool,
    /// Where the same two aims landed with the pre-Phase-145 snap: `"flush"`, `"gap N m"` or
    /// `"blocked"`.
    pub pgen_aim_before: String,
    pub storage_aim_before: String,
    /// Placement ghost text while hovering the pgen site / storage site.
    pub pgen_ghost: Vec<String>,
    pub storage_ghost: Vec<String>,
    /// Unit view adjacency lines of the factory / extractor with their giver standing.
    pub factory_view: Vec<String>,
    pub extractor_view: Vec<String>,
}

#[cfg(test)]
impl ReproReport {
    pub fn step(&self, label_prefix: &str) -> Option<&ReproStep> {
        self.steps.iter().find(|s| s.label.starts_with(label_prefix))
    }
}

fn steps_until_new(session: &mut PlaySession, btype: &str, max_ticks: u32) -> Option<UnitId> {
    let before: Vec<UnitId> =
        session.world.units().filter(|u| u.army == session.human_army && u.type_id == btype).map(|u| u.id).collect();
    for _ in 0..max_ticks {
        top_up(session);
        session.step_sim();
        if let Some(u) = session
            .world
            .units()
            .find(|u| u.army == session.human_army && u.type_id == btype && !before.contains(&u.id))
        {
            return Some(u.id);
        }
    }
    None
}

/// Where a click at `aim` would have put `btype` with the pre-Phase-145 snap, relative to `anchor`.
fn aim_outcome(session: &PlaySession, btype: &str, aim: (i64, i64), anchor: RectBox) -> String {
    let Some(t) = session.world.catalog().get(btype) else {
        return String::new();
    };
    let p = session.snap_single_build_pos_with(btype, aim, false);
    let b = RectBox::from_center(p.0, p.1, t.box_half());
    if !session.world.site_is_free(btype, p.0, p.1) {
        "blocked".into()
    } else if b.touches_edge(&anchor) {
        "flush".into()
    } else {
        let gap = (b.x0 - anchor.x1).max(anchor.x0 - b.x1).max(b.z0 - anchor.z1).max(anchor.z0 - b.z1);
        format!("gap {:.1} m", gap as f64 / SCALE as f64)
    }
}

/// Keeps the human army's storage full so construction never stalls while the factory
/// produces: the reproduction measures flows (what the economy bar shows), not stalls.
fn top_up(session: &mut PlaySession) {
    if let Some((m, e)) = session.world.army(session.human_army).map(|a| (a.mass_cap, a.energy_cap)) {
        session.world.bench_set_resources(session.human_army, m, e);
    }
}

/// Steps until factory `fac` has an engineer on the line (between two engineers it briefly
/// drains nothing, which would read as a change in the numbers).
fn until_building(session: &mut PlaySession, fac: UnitId) {
    for _ in 0..200 {
        if session.world.unit(fac).is_none_or(|u| u.build.is_some()) {
            return;
        }
        top_up(session);
        session.step_sim();
    }
}

fn unit_flow(session: &PlaySession, id: UnitId) -> (f32, f32, f32, f32) {
    session.world.unit(id).map_or((0.0, 0.0, 0.0, 0.0), |u| {
        let e = crate::ui_parity::unit_econ(&session.world, u);
        (e.mass_in, e.mass_out, e.energy_in, e.energy_out)
    })
}

/// Cursor sweep −1 m … +1 m (0.1 m steps) around the flush spot east of `anchor`, 0.3 m off
/// its centre line: `(flush, gap, blocked)` counts, with the Phase 145 flush snap (`flush`) or
/// the snap as it was before (ring-slot magnet + grid).
pub fn sweep_flush(session: &PlaySession, btype: &str, anchor: RectBox, flush: bool) -> (u32, u32, u32) {
    let Some(t) = session.world.catalog().get(btype) else {
        return (0, 0, 0);
    };
    let (hx, _) = t.box_half();
    let (mut n_flush, mut n_gap, mut n_blocked) = (0, 0, 0);
    for j in -10..=10 {
        let cur = (anchor.x1 + hx + j * SCALE / 10, (anchor.z0 + anchor.z1) / 2 + 300);
        let p = session.snap_single_build_pos_with(btype, cur, flush);
        let b = RectBox::from_center(p.0, p.1, t.box_half());
        if !session.world.site_is_free(btype, p.0, p.1) {
            n_blocked += 1;
        } else if b.touches_edge(&anchor) {
            n_flush += 1;
        } else {
            n_gap += 1;
        }
    }
    (n_flush, n_gap, n_blocked)
}

/// Phase 145: the scripted reproduction through the interactive session path
/// ([`PlaySession::issue_left_click_action`] with the build mode set, then `step_sim`, the same
/// calls a mouse click and the frame loop make): the ACU builds a land factory, the factory
/// produces engineers, the ACU places a T1 power generator aimed at "just right of the
/// factory" (0.7 m out, 0.3 m off the centre line), then an extractor and a mass storage aimed
/// beside the extractor's east side; the generator and the storage are destroyed at the end.
/// The economy bar numbers are recorded at every step.
pub fn repro_faction(world: Skirmish, faction: &str) -> Result<ReproReport, String> {
    let mut s = PlaySession::new(world, 0, false, 1);
    s.ais.clear();
    let f = s.world.faction(0).cloned().ok_or("no faction")?;
    let acu = s.world.commander_of(0).ok_or("no ACU")?.id;
    let ap = s.world.commander_of(0).ok_or("no ACU")?.pos;
    let mut steps = Vec::new();
    let record = |steps: &mut Vec<ReproStep>, s: &PlaySession, label: &str, rid: UnitId, affect: AdjAffect| {
        let (gm, ge) = army_adj_gain(&s.world, s.human_army);
        steps.push(ReproStep {
            label: label.to_string(),
            bar: BarNumbers::of(s),
            receiver: unit_flow(s, rid),
            adj_ppm: s.world.unit(rid).map_or(crate::skirmish::ADJ_PPM, |u| u.adj.get(affect)),
            bar_adj: (bar_suffix(gm), bar_suffix(ge)),
        });
    };
    top_up(&mut s);
    // 1. Land factory, 16 m east of the ACU.
    s.selected = vec![acu];
    s.build_mode = Some(f.factory.clone());
    s.issue_left_click_action((ap.x + 16 * SCALE, ap.y), false, 2 * SCALE);
    let fac = steps_until_new(&mut s, &f.factory, 6_000).ok_or("factory never finished")?;
    let fb = s.world.unit(fac).ok_or("factory")?.footprint_box();
    record(&mut steps, &s, "factory built, idle", fac, AdjAffect::EnergyActive);
    s.issue_local(crate::skirmish::Command::Produce { factory: fac, unit_type: f.engineer.clone(), count: 50 });
    for _ in 0..TICK_HZ {
        top_up(&mut s);
        s.step_sim();
    }
    until_building(&mut s, fac);
    record(&mut steps, &s, "factory producing engineers", fac, AdjAffect::EnergyActive);
    let sweep_grid = sweep_flush(&s, &f.generator, fb, false);
    let sweep_session = sweep_flush(&s, &f.generator, fb, true);
    // 2. T1 power generator aimed 0.7 m beyond the flush spot east of the factory.
    let phx = s.world.catalog().get(&f.generator).ok_or("pgen type")?.box_half().0;
    let aim = (fb.x1 + phx + 700, (fb.z0 + fb.z1) / 2 + 300);
    s.selected = vec![acu];
    s.build_mode = Some(f.generator.clone());
    let (per_site, _) = s.build_adjacency_preview(aim, &f.generator);
    let pgen_ghost = placement_lines(&s.world, &f.generator, &per_site);
    let pgen_aim_before = aim_outcome(&s, &f.generator, aim, fb);
    s.issue_left_click_action(aim, false, 2 * SCALE);
    let pg = steps_until_new(&mut s, &f.generator, 6_000).ok_or("pgen never finished")?;
    s.step_sim();
    until_building(&mut s, fac);
    let pgen_touches = s.world.unit(pg).is_some_and(|u| u.footprint_box().touches_edge(&fb));
    record(&mut steps, &s, "T1 pgen placed by hand next to the factory", fac, AdjAffect::EnergyActive);
    let factory_view = unit_view_lines(&s.world, fac);
    // 3. Extractor on the nearest free mass point, then a storage aimed beside its east side
    //    (not on it: a click on the extractor rings all four slots).
    s.selected = vec![acu];
    s.build_mode = Some(f.extractor.clone());
    let mut pts: Vec<(i64, i64)> = s.world.mass_points().to_vec();
    pts.sort_by_key(|p| ((p.0 - ap.x) as i128).pow(2) + ((p.1 - ap.y) as i128).pow(2));
    let mp = pts.into_iter().find_map(|p| s.world.snap_extractor(p.0, p.1).map(|(_, q)| q)).ok_or("no mass point")?;
    s.issue_left_click_action(mp, false, 2 * SCALE);
    let mex = steps_until_new(&mut s, &f.extractor, 6_000).ok_or("mex never finished")?;
    for _ in 0..5 {
        s.step_sim();
    }
    let mb = s.world.unit(mex).ok_or("mex")?.footprint_box();
    record(&mut steps, &s, "T1 extractor built", mex, AdjAffect::MassProduction);
    let shx = s.world.catalog().get(&f.mass_storage).ok_or("storage type")?.box_half().0;
    let aim = (mb.x1 + shx + 600, (mb.z0 + mb.z1) / 2 - 200);
    s.selected = vec![acu];
    s.build_mode = Some(f.mass_storage.clone());
    let (per_site, _) = s.build_adjacency_preview(aim, &f.mass_storage);
    let storage_ghost = placement_lines(&s.world, &f.mass_storage, &per_site);
    let storage_aim_before = aim_outcome(&s, &f.mass_storage, aim, mb);
    s.issue_left_click_action(aim, false, 2 * SCALE);
    let st = steps_until_new(&mut s, &f.mass_storage, 6_000).ok_or("storage never finished")?;
    s.step_sim();
    let storage_touches = s.world.unit(st).is_some_and(|u| u.footprint_box().touches_edge(&mb));
    record(&mut steps, &s, "mass storage placed by hand next to the extractor", mex, AdjAffect::MassProduction);
    let extractor_view = unit_view_lines(&s.world, mex);
    // 4. Givers destroyed (FA removes the buff in `OnNotAdjacentTo`).
    s.world.bench_unit_mut(pg).ok_or("pgen")?.hp = 0;
    s.step_sim();
    s.step_sim();
    until_building(&mut s, fac);
    record(&mut steps, &s, "pgen destroyed", fac, AdjAffect::EnergyActive);
    s.world.bench_unit_mut(st).ok_or("storage")?.hp = 0;
    s.step_sim();
    s.step_sim();
    record(&mut steps, &s, "storage destroyed", mex, AdjAffect::MassProduction);
    Ok(ReproReport {
        faction: faction.to_string(),
        factory: f.factory,
        generator: f.generator,
        extractor: f.extractor,
        storage: f.mass_storage,
        steps,
        sweep_grid,
        sweep_session,
        pgen_touches,
        storage_touches,
        pgen_aim_before,
        storage_aim_before,
        pgen_ghost,
        storage_ghost,
        factory_view,
        extractor_view,
    })
}

pub fn render_repro(r: &ReproReport) -> String {
    let mut s = format!(
        "{} ({} factory, {} pgen, {} mex, {} storage)\n  hand placement, cursor -1..+1 m around the flush spot east of the factory (flush/gap/blocked): grid snap {}/{}/{}, session snap {}/{}/{}\n  pgen touches factory: {} (pre-145 snap of the same click: {})   storage touches extractor: {} (pre-145: {})\n  ghost (pgen): {}\n  ghost (storage): {}\n  unit view (factory): {}\n  unit view (extractor): {}\n",
        r.faction,
        r.factory,
        r.generator,
        r.extractor,
        r.storage,
        r.sweep_grid.0,
        r.sweep_grid.1,
        r.sweep_grid.2,
        r.sweep_session.0,
        r.sweep_session.1,
        r.sweep_session.2,
        r.pgen_touches,
        r.pgen_aim_before,
        r.storage_touches,
        r.storage_aim_before,
        r.pgen_ghost.join(" / "),
        r.storage_ghost.join(" / "),
        r.factory_view.join(" | "),
        r.extractor_view.join(" | "),
    );
    for st in &r.steps {
        s.push_str(&format!(
            "  {:<50} bar {} [{}|{}]  receiver M +{:.2} -{:.2} E +{:.2} -{:.2}  adj {:+.4}%\n",
            st.label,
            st.bar,
            st.bar_adj.0.trim(),
            st.bar_adj.1.trim(),
            st.receiver.0,
            st.receiver.1,
            st.receiver.2,
            st.receiver.3,
            (st.adj_ppm - crate::skirmish::ADJ_PPM) as f64 / 10_000.0
        ));
    }
    s
}

fn flag<'a>(args: &'a [String], f: &str) -> Option<&'a str> {
    args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn game_dir_arg(args: &[String]) -> PathBuf {
    (3..args.len())
        .find(|&i| !args[i].starts_with("--") && !args[i - 1].starts_with("--"))
        .map(|i| PathBuf::from(&args[i]))
        .unwrap_or_else(crate::scd::default_game_dir)
}

/// `farust adjacency repro [GAME_DIR] [--map M] [--factions uef,cybran,..]` and
/// `farust adjacency snapshot [GAME_DIR] [--out DIR] [--map M] [--size WxH]`.
pub fn cmd(args: &[String]) -> Result<(), String> {
    let sub = args.get(2).map(String::as_str).unwrap_or("");
    let game_dir = game_dir_arg(args);
    let map_id = flag(args, "--map").unwrap_or("SCMP_001");
    match sub {
        "repro" => {
            let cat = crate::skirmish::Catalog::load(&game_dir)?;
            let map = crate::skirmish::MapContext::load(&game_dir, map_id)?;
            let facs = flag(args, "--factions").unwrap_or("uef,cybran,aeon,seraphim");
            for key in facs.split(',').map(str::trim).filter(|k| !k.is_empty()) {
                let fi = cat.faction_index(key).ok_or_else(|| format!("unknown faction '{key}'"))?;
                let w = Skirmish::on_map(cat.clone(), &map, &[(0, fi), (1, fi)], 7)?;
                print!("{}", render_repro(&repro_faction(w, key)?));
            }
            Ok(())
        }
        "snapshot" => {
            let out = PathBuf::from(flag(args, "--out").unwrap_or("docs/phase145"));
            let size = flag(args, "--size")
                .and_then(|s| s.split_once('x'))
                .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
            snapshots(&game_dir, map_id, &out, size.unwrap_or((480, 300)))
        }
        _ => Err(
            "usage: farust adjacency repro|snapshot [GAME_DIR] [--map M] [--factions F,..] [--out DIR] [--size WxH]"
                .into(),
        ),
    }
}

type Pick = fn(&crate::skirmish::Faction) -> String;

/// One snapshot scene: faction, giver and receiver pickers, givers placed, file name.
struct PairScene {
    faction: &'static str,
    giver: Pick,
    receiver: Pick,
    count: usize,
    file: &'static str,
}

const SCENES: &[PairScene] = &[
    PairScene {
        faction: "uef",
        giver: |f| f.generator.clone(),
        receiver: |f| f.factory.clone(),
        count: 3,
        file: "uef_t1pgen_landfactory.png",
    },
    PairScene {
        faction: "cybran",
        giver: |f| f.mass_storage.clone(),
        receiver: |f| f.extractor.clone(),
        count: 4,
        file: "cybran_massstorage_extractor.png",
    },
    PairScene {
        faction: "aeon",
        giver: |f| f.energy_storage.clone(),
        receiver: |f| f.generator.clone(),
        count: 2,
        file: "aeon_energystorage_t1pgen.png",
    },
    PairScene {
        faction: "seraphim",
        giver: |f| f.t2_pgen.clone(),
        receiver: |f| f.factory.clone(),
        count: 1,
        file: "seraphim_t2pgen_landfactory.png",
    },
    PairScene {
        faction: "uef",
        giver: |f| f.generator.clone(),
        receiver: |f| f.shield.clone(),
        count: 4,
        file: "uef_t1pgen_shield.png",
    },
];

fn snapshots(game_dir: &Path, map_id: &str, out: &Path, size: (u32, u32)) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let cat = crate::skirmish::Catalog::load(game_dir)?;
    let map = crate::skirmish::MapContext::load(game_dir, map_id)?;
    let meshes = crate::play::UnitMeshCache::load(Some(game_dir), &cat);
    for sc in SCENES {
        let fi = cat.faction_index(sc.faction).ok_or_else(|| format!("unknown faction {}", sc.faction))?;
        let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, fi), (1, fi)], 7)?;
        let f = w.faction(0).cloned().ok_or("faction")?;
        let (gt, rt) = ((sc.giver)(&f), (sc.receiver)(&f));
        let ap = w.commander_of(0).ok_or("ACU")?.pos;
        let rpos = w.snap_build_pos(&rt, ap.x + 20 * SCALE, ap.y + 4 * SCALE);
        let rid = w.spawn_unit(0, &rt, rpos).ok_or_else(|| format!("cannot spawn {rt}"))?;
        let mut placed = 0;
        let mut giver_sum = (0i64, 0i64);
        // Camera-facing side first (the snapshot camera looks from +z): south, then east / west.
        let mut slots = w.adjacency_ring_slots(rid, &gt);
        slots.sort_by_key(|&((x, z), _)| (std::cmp::Reverse(z), (x - rpos.0).abs()));
        for (p, ok) in slots {
            if placed >= sc.count {
                break;
            }
            if ok && w.spawn_unit(0, &gt, p).is_some() {
                placed += 1;
                giver_sum = (giver_sum.0 + p.0, giver_sum.1 + p.1);
            }
        }
        // A factory receiver produces engineers, so the economy bar shows the saving (ADJ+).
        if w.unit(rid).is_some_and(|u| u.role.is_factory()) {
            w.issue(0, crate::skirmish::Command::Produce { factory: rid, unit_type: f.engineer.clone(), count: 5 });
        }
        for _ in 0..3 * TICK_HZ {
            let (m, e) = w.army(0).map_or((0, 0), |a| (a.mass_cap, a.energy_cap));
            w.bench_set_resources(0, m, e);
            w.step();
        }
        let mut s = PlaySession::new(w, 0, false, 1);
        s.ais.clear();
        s.selected = vec![rid];
        let aspect = size.0 as f32 / size.1 as f32;
        let mut cam = crate::play::initial_army_camera(&s.world, &map.scmap, 0, aspect);
        // Frame both: aim between the receiver and the givers' centre (they sit on its
        // camera-facing side), distance from the two box widths.
        let width_m = |t: &str| s.world.catalog().get(t).map_or(2.0, |t| t.box_size().0 as f32 / SCALE as f32);
        let span = width_m(&rt) + width_m(&gt);
        let n = placed.max(1) as i64;
        let mid = if placed > 0 { ((rpos.0 + giver_sum.0 / n) / 2, (rpos.1 + giver_sum.1 / n) / 2) } else { rpos };
        let (cx, cz) = (mid.0 as f32 / SCALE as f32, mid.1 as f32 / SCALE as f32);
        cam.target = [cx, sample_terrain_y(&map.scmap, cx, cz), cz];
        cam.distance = (8.0 + 0.9 * span).max(14.0);
        cam.min_distance = cam.min_distance.min(10.0);
        let path = out.join(sc.file);
        crate::play::render_skirmish_snapshot(Some(game_dir), &s, &map, &meshes, size.0, size.1, &path, Some(cam))?;
        println!("{} ({gt} x{placed} -> {rt}): {}", path.display(), unit_view_lines(&s.world, rid).join(" | "));
    }
    // The ghost text is small: render that one a little larger.
    ghost_snapshot(game_dir, &cat, &map, &meshes, out, (size.0 * 5 / 4, size.1 * 5 / 4))
}

/// The placement ghost: UEF land factory producing, ACU in T1 power generator build mode with
/// the cursor 0.7 m beyond the flush spot east of the factory — the ghost snaps flush, the link
/// is drawn and the text names the receiver and the saving now.
fn ghost_snapshot(
    game_dir: &Path,
    cat: &crate::skirmish::Catalog,
    map: &crate::skirmish::MapContext,
    meshes: &crate::play::UnitMeshCache,
    out: &Path,
    size: (u32, u32),
) -> Result<(), String> {
    let fi = cat.faction_index("uef").ok_or("uef")?;
    let mut w = Skirmish::on_map(cat.clone(), map, &[(0, fi), (1, fi)], 7)?;
    let f = w.faction(0).cloned().ok_or("faction")?;
    let acu = w.commander_of(0).ok_or("ACU")?.id;
    let ap = w.commander_of(0).ok_or("ACU")?.pos;
    let fpos = w.snap_build_pos(&f.factory, ap.x + 20 * SCALE, ap.y + 4 * SCALE);
    let fac = w.spawn_unit(0, &f.factory, fpos).ok_or("factory")?;
    w.issue(0, crate::skirmish::Command::Produce { factory: fac, unit_type: f.engineer.clone(), count: 5 });
    for _ in 0..3 * TICK_HZ {
        let (m, e) = w.army(0).map_or((0, 0), |a| (a.mass_cap, a.energy_cap));
        w.bench_set_resources(0, m, e);
        w.step();
    }
    let fb = w.unit(fac).ok_or("factory")?.footprint_box();
    let mut s = PlaySession::new(w, 0, false, 1);
    s.ais.clear();
    s.selected = vec![acu];
    s.build_mode = Some(f.generator.clone());
    let phx = s.world.catalog().get(&f.generator).ok_or("pgen")?.box_half().0;
    let aim = (fb.x1 + phx + 700, (fb.z0 + fb.z1) / 2 + 300);
    let (ax, az) = (aim.0 as f32 / SCALE as f32, aim.1 as f32 / SCALE as f32);
    let ay = sample_terrain_y(&map.scmap, ax, az);
    s.hover_world = Some([ax, ay, az]);
    let aspect = size.0 as f32 / size.1 as f32;
    let mut cam = crate::play::initial_army_camera(&s.world, &map.scmap, 0, aspect);
    // Aim point left of / above the screen centre so the cursor text clears the HUD panels.
    let (cx, cz) = (ax + 4.0, az + 2.5);
    cam.target = [cx, sample_terrain_y(&map.scmap, cx, cz), cz];
    cam.distance = 20.0;
    cam.min_distance = cam.min_distance.min(10.0);
    cam.set_aspect(size.0, size.1);
    // The cursor sits on the aim point (projected), so the HUD draws the ghost text there.
    let m = cam.view_proj_matrix();
    let clip: [f32; 4] = std::array::from_fn(|r| m[0][r] * ax + m[1][r] * ay + m[2][r] * az + m[3][r]);
    if clip[3] > 0.0 {
        let (nx, ny) = (clip[0] / clip[3], clip[1] / clip[3]);
        s.ui.cursor_px = Some(((nx * 0.5 + 0.5) * size.0 as f32, (0.5 - ny * 0.5) * size.1 as f32));
    }
    let path = out.join("uef_ghost_t1pgen_landfactory.png");
    crate::play::render_skirmish_snapshot(Some(game_dir), &s, map, meshes, size.0, size.1, &path, Some(cam))?;
    let (per_site, _) = s.build_adjacency_preview(aim, &f.generator);
    println!("{} (ghost): {}", path.display(), placement_lines(&s.world, &f.generator, &per_site).join(" / "));
    Ok(())
}

#[cfg(test)]
#[path = "adjacency_view_tests.rs"]
mod tests;
