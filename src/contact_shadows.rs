//! Phase 153: contact shadows for the shadows-off path.
//!
//! With `shadow_quality = off` (the LOW preset) nothing grounds a unit or a tree: no cascade,
//! no shadow, so units read as floating over the terrain. This adds the cheapest grounding
//! there is: a soft dark blob draped on the terrain under every visible land unit and under
//! the trees near the camera, drawn through the alpha-blended decal pipeline with FA's
//! `scorch_mark` footprint texture (the Phase 41 footprint kind). Built per frame on the CPU
//! (9 vertices per blob), capped, render only. With shadows on, the cascades already give
//! units and props their contact, so this is skipped.

use crate::scene::GpuVertex;
use crate::scmap::ScMap;

/// Most blobs per frame (units first, then trees nearest the camera target).
pub const MAX_BLOBS: usize = 3_000;
/// Trees farther than this from the camera target get no blob (m).
pub const TREE_RADIUS: f32 = 140.0;
/// Blob opacity under units and trees.
pub const UNIT_ALPHA: f32 = 0.62;
pub const TREE_ALPHA: f32 = 0.42;

/// One blob: centre (x, z), radii along / across the heading, heading (radians), opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blob {
    pub x: f32,
    pub z: f32,
    pub rx: f32,
    pub rz: f32,
    pub yaw: f32,
    pub alpha: f32,
}

/// Terrain-draped 3 × 3 quads for `blobs`, sitting just above the ground (under the decals of
/// kind 0..3, which add `0.06 + kind × 0.01`).
pub fn geometry(blobs: &[Blob], scmap: &ScMap) -> (Vec<GpuVertex>, Vec<u32>) {
    let mut v = Vec::with_capacity(blobs.len() * 9);
    let mut idx = Vec::with_capacity(blobs.len() * 24);
    for b in blobs.iter().take(MAX_BLOBS) {
        let (sy, cy) = b.yaw.sin_cos();
        let base = v.len() as u32;
        for iz in 0..3u32 {
            let vv = iz as f32 * 0.5;
            let lz = (vv - 0.5) * 2.0 * b.rz;
            for ix in 0..3u32 {
                let u = ix as f32 * 0.5;
                let lx = (u - 0.5) * 2.0 * b.rx;
                let wx = b.x + lx * cy + lz * sy;
                let wz = b.z - lx * sy + lz * cy;
                v.push(GpuVertex {
                    position: [wx, crate::scene::sample_scmap_height(scmap, wx, wz) + 0.05, wz],
                    normal: crate::scene::sample_scmap_normal(scmap, wx, wz),
                    uv: [u, vv],
                    color: [0.0, 0.0, 0.0, b.alpha],
                });
            }
        }
        for iz in 0..2u32 {
            for ix in 0..2u32 {
                let c00 = base + iz * 3 + ix;
                idx.extend_from_slice(&[c00, c00 + 3, c00 + 1, c00 + 1, c00 + 3, c00 + 4]);
            }
        }
    }
    (v, idx)
}

/// Horizontal offset (x, z) of a contact blob for an object `height` tall under the map's sun
/// (`sun_dir` points towards the sun): the blob leans the way the shadow falls, a fraction
/// of the shadow length, so it reads as the shadow's foot rather than a stain.
pub fn sun_offset(sun_dir: [f32; 3], height: f32) -> [f32; 2] {
    let len = (sun_dir[0] * sun_dir[0] + sun_dir[1] * sun_dir[1] + sun_dir[2] * sun_dir[2]).sqrt();
    if !len.is_finite() || len < 1e-4 {
        return [0.0, 0.0];
    }
    let l = sun_dir.map(|v| v / len);
    let k = height.max(0.0) * 0.3 / l[1].max(0.35);
    [-l[0] * k, -l[2] * k]
}

/// Blobs under trees within [`TREE_RADIUS`] of `focus`, nearest first, after `units` blobs,
/// up to [`MAX_BLOBS`] in all.
pub fn with_trees(
    mut units: Vec<Blob>,
    sites: &crate::tree_fx::TreeSites,
    focus: [f32; 2],
    sun_dir: [f32; 3],
) -> Vec<Blob> {
    if units.len() >= MAX_BLOBS {
        units.truncate(MAX_BLOBS);
        return units;
    }
    let mut trees: Vec<(f32, Blob)> = sites
        .within(focus[0], focus[1], TREE_RADIUS)
        .into_iter()
        .map(|s| {
            let d = (s.x - focus[0]).powi(2) + (s.z - focus[1]).powi(2);
            let r = (s.height * 0.22).clamp(0.8, 4.0);
            let o = sun_offset(sun_dir, s.height * 0.5);
            (d, Blob { x: s.x + o[0], z: s.z + o[1], rx: r, rz: r, yaw: 0.0, alpha: TREE_ALPHA })
        })
        .collect();
    trees.sort_by(|a, b| a.0.total_cmp(&b.0));
    let room = MAX_BLOBS - units.len();
    units.extend(trees.into_iter().take(room).map(|(_, b)| b));
    units
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blobs_drape_and_cap() {
        let scmap = &crate::pick_tests::flat_scmap();
        let b = Blob { x: 50.0, z: 50.0, rx: 2.0, rz: 1.0, yaw: 0.0, alpha: 0.5 };
        let (v, i) = geometry(&[b], scmap);
        assert_eq!((v.len(), i.len()), (9, 24));
        assert!(v.iter().all(|v| v.color == [0.0, 0.0, 0.0, 0.5]));
        let xs: Vec<f32> = v.iter().map(|v| v.position[0]).collect();
        assert!((xs.iter().cloned().fold(f32::MIN, f32::max) - 52.0).abs() < 1e-4, "rx along x at yaw 0");
        let many = vec![b; MAX_BLOBS + 50];
        assert_eq!(geometry(&many, scmap).0.len(), MAX_BLOBS * 9);
    }

    #[test]
    fn trees_fill_up_nearest_first() {
        let sites = crate::tree_fx::TreeSites::new(
            (0..50)
                .map(|i| crate::tree_fx::TreeSite { x: i as f32 * 4.0, y: 0.0, z: 0.0, key: (i, 0), height: 10.0 })
                .collect(),
        );
        let out = with_trees(Vec::new(), &sites, [0.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(out.len(), 36, "trees within {TREE_RADIUS} m");
        assert!(out.windows(2).all(|w| w[0].x <= w[1].x), "nearest first");
        let full = vec![Blob { x: 0.0, z: 0.0, rx: 1.0, rz: 1.0, yaw: 0.0, alpha: 1.0 }; MAX_BLOBS];
        assert_eq!(with_trees(full, &sites, [0.0, 0.0], [0.0, 1.0, 0.0]).len(), MAX_BLOBS);
    }

    #[test]
    fn blobs_lean_away_from_the_sun() {
        assert_eq!(sun_offset([0.0, 1.0, 0.0], 10.0), [0.0, 0.0], "noon: straight under");
        let o = sun_offset([0.6, 0.8, 0.0], 10.0);
        assert!(o[0] < -1.0 && o[1].abs() < 1e-6, "sun in +x: blob towards -x ({o:?})");
        assert_eq!(sun_offset([0.0; 3], 10.0), [0.0, 0.0]);
    }
}
