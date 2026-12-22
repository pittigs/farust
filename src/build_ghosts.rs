//! SEB-24 (Phase 60 open note): FA's translucent ghost of a structure that is being placed or
//! has been queued: the unit's own mesh in a see-through look, green where the site is free and
//! red where it is blocked, instead of only a footprint box.
//!
//! Render only. The sites are the ones the placement overlay (`play::append_build_placement_ghost`)
//! and the queued-build overlay (`pending_orders::append_pending_overlays`) already compute; this
//! module only turns them into translucent mesh instances (the ghost pass of Phase 202). Where a
//! type has no mesh, the footprint overlay stays the whole ghost.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::play::PlaySession;
use crate::skirmish::Role;

/// Alpha scale of the hover ghost / of a queued ghost (`extra.y` of the instance).
const HOVER_ALPHA: f32 = 1.0;
const QUEUED_ALPHA: f32 = 0.62;

/// `extra.z` codes of the placement ghost look (read by [`WGSL_BRANCH`]): free / blocked.
pub(crate) const CODE_FREE: f32 = -8.0;
pub(crate) const CODE_BLOCKED: f32 = -9.0;

/// Set by [`push_meshes`] each frame: the hover ghost is drawn as a mesh, so the footprint
/// overlay thins its filled cells to a faint floor tint.
static HOVER_MESH: AtomicBool = AtomicBool::new(false);

/// Alpha factor of the filled footprint cells of the placement overlay: full without a mesh
/// ghost, faint with one.
pub(crate) fn cell_fill_scale() -> f32 {
    if HOVER_MESH.load(Ordering::Relaxed) { 0.4 } else { 1.0 }
}

fn to_milli(p: [f32; 3]) -> (i64, i64) {
    let k = crate::sim::SCALE as f64;
    ((p[0] as f64 * k).round() as i64, (p[2] as f64 * k).round() as i64)
}

/// One ghost to draw.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GhostSite {
    pub unit_type: String,
    pub pos: (i64, i64),
    pub ok: bool,
    pub queued: bool,
}

/// The sites the placement overlay shows under the cursor now (same rules as
/// `play::append_build_placement_ghost`), plus the queued builds the player has not started yet.
pub(crate) fn sites(session: &PlaySession) -> Vec<GhostSite> {
    let world = &session.world;
    let mut out = Vec::new();
    let mut add = |ty: &str, pos: (i64, i64), ok: bool, queued: bool| {
        out.push(GhostSite { unit_type: ty.to_string(), pos, ok, queued });
    };
    if let (Some(btype), Some(hover), None) = (&session.build_mode, session.hover_world, session.ui.build_drag) {
        let hx = to_milli(hover);
        let role = world.catalog().get(btype).map(|t| t.role);
        if role == Some(Role::Extractor) {
            match world.snap_extractor(hx.0, hx.1) {
                Some((_, p)) => add(btype, p, true, false),
                None => add(btype, world.snap_build_pos(btype, hx.0, hx.1), false, false),
            }
        } else if role == Some(Role::Hydro) {
            match world.snap_hydro(hx.0, hx.1) {
                Some((_, p)) => add(btype, p, true, false),
                None => add(btype, world.snap_build_pos(btype, hx.0, hx.1), false, false),
            }
        } else if let Some(anchor_id) = session.adjacency_hover_anchor(hx, btype) {
            for ((sx, sz), ok) in session.adjacency_ring_preview(anchor_id, btype) {
                let free = world.site_cell_grid(btype, sx, sz).is_some_and(|g| g.all_free());
                add(btype, (sx, sz), ok && free, false);
            }
        } else {
            let (sx, sz) = session.snap_single_build_pos(btype, hx);
            let free = world.site_cell_grid(btype, sx, sz).is_some_and(|g| g.all_free());
            add(btype, (sx, sz), free, false);
        }
    }
    if session.build_mode.is_none()
        && let Some(hover) = session.hover_world.filter(|_| session.ui.template_mode.is_some())
    {
        let at = to_milli(hover);
        for (ty, (x, y)) in session.template_preview_sites(at) {
            let free = world.site_cell_grid(&ty, x, y).is_some_and(|g| g.all_free());
            add(&ty, (x, y), free, false);
        }
    }
    if !session.spectate && session.replay.is_none() {
        for g in session.pending.persistent_build_ghosts_cached(world, session.human_army) {
            add(&g.unit_type, (g.x, g.y), true, true);
        }
    }
    out
}

/// Pushes this frame's ghost meshes into the translucent list. Returns whether the hover ghost
/// is a mesh (the footprint overlay then draws a quieter fill).
pub(crate) fn push_meshes(
    session: &PlaySession,
    scmap: &crate::scmap::ScMap,
    living: &crate::render_prep::LivingBattlefield,
    batches: &mut crate::gpu_cull::UnitDrawList,
    zoom_boost: f32,
    has_texture: &dyn Fn(&str) -> bool,
) -> bool {
    let rs = zoom_boost.max(1.0).powf(0.45);
    let scale = crate::sim::SCALE as f32;
    let mut hover_mesh = false;
    for s in sites(session) {
        let (wx, wz) = (s.pos.0 as f32 / scale, s.pos.1 as f32 / scale);
        let wy = crate::play::sample_terrain_y(scmap, wx, wz);
        let ok = living.push_site_ghost(
            batches,
            session.world.catalog(),
            &s.unit_type,
            [wx, wy, wz],
            rs,
            if has_texture(&s.unit_type) { 1.0 } else { 0.0 },
            if s.ok { CODE_FREE } else { CODE_BLOCKED },
            if s.queued { QUEUED_ALPHA } else { HOVER_ALPHA },
        );
        hover_mesh |= ok && !s.queued;
    }
    HOVER_MESH.store(hover_mesh, Ordering::Relaxed);
    hover_mesh
}

/// The fragment branch of the ghost look (`extra.z` = [`CODE_FREE`] / [`CODE_BLOCKED`], `extra.y`
/// the alpha scale): the lit unit in desaturated form, tinted green or red, with a bright facing
/// rim, returned translucent by the ghost pass. Inserted before the fog of the instanced shader.
pub(crate) fn placement_ghost_variant(src: &str) -> String {
    let from = "    let dist = length(u.eye_pos.xyz - in.world_pos);\n    let fog_start";
    assert_eq!(src.matches(from).count(), 1, "SEB-24 variant: the fog anchor must occur once");
    src.replacen(from, &format!("{WGSL_BRANCH}{from}"), 1)
}

const WGSL_BRANCH: &str = "    if (in.extra.z < -7.5 && in.extra.z > -9.5) {
        // SEB-24: FA's translucent placement ghost, green where the site is free, red where it is not.
        let free = in.extra.z > -8.5;
        let tint = select(vec3<f32>(1.0, 0.22, 0.18), vec3<f32>(0.22, 1.0, 0.42), free);
        let grey = vec3<f32>(dot(lit, vec3<f32>(0.3, 0.59, 0.11)));
        let rim = pow(clamp(1.0 - max(dot(n, v), 0.0), 0.0, 1.0), 1.6);
        let gcol = mix(grey, tint, 0.55) * 0.9 + tint * (rim * 0.55 + 0.06);
        return vec4<f32>(gcol, clamp((0.36 + 0.34 * rim) * in.extra.y, 0.0, 0.85));
    }
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variant_lands_before_the_fog_and_validates() {
        for on in [false, true] {
            let (_, i, _) = crate::viewer::shadow_variant_sources(on);
            let base = crate::construction_style::construction_variant(&crate::content_look::rim_variant(
                &crate::mesh_lod::dither_variant(&i),
            ));
            let s = placement_ghost_variant(&base);
            assert!(s.find("SEB-24: FA's translucent").unwrap() < s.find("let fog_start").unwrap());
            let looks = crate::build_looks::build_look_variant(&s);
            assert!(looks.contains("SEB-24"));
        }
    }
}
