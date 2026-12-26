//! Construction site frame (render only, no sim state): while a structure is built, a thin
//! wire cage of the footprint's size and the finished height stands around it, with a brighter
//! ring at the progress slice and a drifting nano haze on its faces, densest at the slice. FA's UEF build cube is the model (`CreateBuildCubeThread`: a
//! cube around the footprint, the unit revealed from the bottom while a slice plane climbs);
//! the other factions get the same cage tinted in their build colour. The lines are
//! drawn through the alpha-blended overlay mesh (`viewer::set_soft_overlay`), so their alpha is
//! real opacity.

use crate::scene::GpuVertex;

/// One site under construction this frame (filled by `render_prep` while it places the ghost).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SiteFrame {
    /// Footprint centre on the ground, world metres.
    pub center: [f32; 3],
    /// Half footprint, metres (X, Z).
    pub half: [f32; 2],
    /// Drawn height of the finished structure, metres.
    pub height: f32,
    /// Build progress 0..1 (the slice stands at `progress * height`).
    pub progress: f32,
    /// FA shader family code (0 UEF, 1 Cybran, 2 Aeon, 3 Seraphim) or `None` for content.
    pub family: Option<u8>,
}

/// Cage colour (rgb) per family.
pub(crate) fn tint(family: Option<u8>) -> [f32; 3] {
    match family {
        Some(0) => [0.40, 0.88, 1.0],
        Some(1) => [1.0, 0.34, 0.16],
        Some(2) => [1.0, 0.82, 0.36],
        Some(3) => [0.82, 0.88, 1.0],
        _ => [0.80, 0.90, 0.95],
    }
}

/// Height of the slice plane above the ground (the shader cuts at the same `progress * height`).
pub(crate) fn slice_height(f: &SiteFrame) -> f32 {
    f.progress.clamp(0.0, 1.0) * f.height
}

/// A line of two crossed quads (visible from any side) of half width `w`.
fn line(v: &mut Vec<GpuVertex>, idx: &mut Vec<u32>, a: [f32; 3], b: [f32; 3], w: f32, col: [f32; 4]) {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 1e-4 {
        return;
    }
    let d = [d[0] / len, d[1] / len, d[2] / len];
    let up = if d[1].abs() > 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let cross =
        |p: [f32; 3], q: [f32; 3]| [p[1] * q[2] - p[2] * q[1], p[2] * q[0] - p[0] * q[2], p[0] * q[1] - p[1] * q[0]];
    let p1 = cross(d, up);
    let l1 = (p1[0] * p1[0] + p1[1] * p1[1] + p1[2] * p1[2]).sqrt().max(1e-6);
    let p1 = [p1[0] / l1 * w, p1[1] / l1 * w, p1[2] / l1 * w];
    let p2 = cross(d, p1);
    let l2 = (p2[0] * p2[0] + p2[1] * p2[1] + p2[2] * p2[2]).sqrt().max(1e-6);
    let p2 = [p2[0] / l2 * w, p2[1] / l2 * w, p2[2] / l2 * w];
    for p in [p1, p2] {
        let base = v.len() as u32;
        for (o, s) in [(a, -1.0), (a, 1.0), (b, 1.0), (b, -1.0)] {
            v.push(GpuVertex {
                position: [o[0] + p[0] * s, o[1] + p[1] * s, o[2] + p[2] * s],
                normal: [0.0, 1.0, 0.0],
                uv: [0.5, 0.5],
                color: col,
            });
        }
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

/// Columns and rows of one haze sheet (a face, or the slice plane).
const HAZE: (usize, usize) = (6, 6);

/// Haze density 0.55..=1.0 at a world point: a few slow waves that never line up, so the veil
/// drifts like fog instead of blinking.
fn haze_noise(p: [f32; 3], t: f32) -> f32 {
    let a = (p[0] * 1.3 + p[1] * 0.9 - t * 0.7).sin();
    let b = (p[2] * 1.7 - p[1] * 1.4 + t * 0.9).sin();
    let c = ((p[0] - p[2]) * 0.8 + p[1] * 2.1 - t * 1.3).sin();
    0.775 + 0.075 * (a + b + c)
}

/// Haze opacity of a cage face at height `k` (0 ground, 1 top) with the slice at `slice`: thick
/// round the slice, thinner over the finished part, fading out toward the top.
fn haze_alpha(k: f32, slice: f32) -> f32 {
    if k <= slice {
        let below = if slice > 1e-3 { k / slice } else { 1.0 };
        0.16 + 0.18 * below * below
    } else {
        let above = (k - slice) / (1.0 - slice).max(1e-3);
        0.29 * (1.0 - above).powf(1.4) + 0.05
    }
}

/// One translucent sheet spanned by `o + u * s + w * r` (`s`, `r` in 0..=1).
fn sheet(
    v: &mut Vec<GpuVertex>,
    idx: &mut Vec<u32>,
    (o, u, w): ([f32; 3], [f32; 3], [f32; 3]),
    rgb: [f32; 3],
    alpha: impl Fn([f32; 3], f32) -> f32,
) {
    let base = v.len() as u32;
    let (nx, ny) = HAZE;
    for j in 0..=ny {
        for i in 0..=nx {
            let (s, r) = (i as f32 / nx as f32, j as f32 / ny as f32);
            let p = [o[0] + u[0] * s + w[0] * r, o[1] + u[1] * s + w[1] * r, o[2] + u[2] * s + w[2] * r];
            v.push(GpuVertex {
                position: p,
                normal: [0.0, 1.0, 0.0],
                uv: [0.5, 0.5],
                color: [rgb[0], rgb[1], rgb[2], alpha(p, r)],
            });
        }
    }
    let row = nx as u32 + 1;
    for j in 0..ny as u32 {
        for i in 0..nx as u32 {
            let a = base + j * row + i;
            idx.extend_from_slice(&[a, a + 1, a + row + 1, a, a + row + 1, a + row]);
        }
    }
}

/// The veil of one site: four faces and a sheet at the slice.
fn append_haze(v: &mut Vec<GpuVertex>, idx: &mut Vec<u32>, f: &SiteFrame, time: f32) {
    // Deeper than the lines: five sheets of the bright line colour add up to plain white.
    let rgb = tint(f.family).map(|c| c * c * 0.55);
    let [cx, cy, cz] = f.center;
    let (hx, hz, h) = (f.half[0], f.half[1], f.height.max(0.5));
    let slice = f.progress.clamp(0.0, 1.0);
    let wall = |p: [f32; 3], r: f32| haze_alpha(r, slice) * haze_noise(p, time);
    let up = [0.0, h, 0.0];
    for (o, u) in [
        ([cx - hx, cy, cz - hz], [2.0 * hx, 0.0, 0.0]),
        ([cx - hx, cy, cz + hz], [2.0 * hx, 0.0, 0.0]),
        ([cx - hx, cy, cz - hz], [0.0, 0.0, 2.0 * hz]),
        ([cx + hx, cy, cz - hz], [0.0, 0.0, 2.0 * hz]),
    ] {
        sheet(v, idx, (o, u, up), rgb, wall);
    }
    let plane = ([cx - hx, cy + slice * h, cz - hz], [2.0 * hx, 0.0, 0.0], [0.0, 0.0, 2.0 * hz]);
    sheet(v, idx, plane, rgb, |p, _| 0.24 * haze_noise(p, time));
}

/// Appends one site's cage and its haze (`time` in sim seconds drives the drift): the 12 box edges, faint cell lines on the four faces, and a bright
/// ring at the slice. Lines per site stay below ~60 (a few hundred vertices).
pub(crate) fn append_site(v: &mut Vec<GpuVertex>, idx: &mut Vec<u32>, f: &SiteFrame, zoom_boost: f32, time: f32) {
    append_haze(v, idx, f, time);
    let rgb = tint(f.family);
    let w = (0.035 * zoom_boost.sqrt()).clamp(0.03, 0.09);
    let [cx, cy, cz] = f.center;
    let (x0, x1, z0, z1) = (cx - f.half[0], cx + f.half[0], cz - f.half[1], cz + f.half[1]);
    let top = cy + f.height.max(0.5);
    let edge = [rgb[0], rgb[1], rgb[2], 0.60];
    let faint = [rgb[0], rgb[1], rgb[2], 0.16];
    let corners = [(x0, z0), (x1, z0), (x1, z1), (x0, z1)];
    for (i, &(x, z)) in corners.iter().enumerate() {
        let (nx, nz) = corners[(i + 1) % 4];
        line(v, idx, [x, cy, z], [x, top, z], w, edge);
        line(v, idx, [x, cy, z], [nx, cy, nz], w, edge);
        line(v, idx, [x, top, z], [nx, top, nz], w, faint);
    }
    // Cell lines on the faces: at most 4 per axis, so a T3 site is not a net.
    let cells = |len: f32| (len.round() as i32).clamp(1, 4);
    let (ax, az) = (cells(x1 - x0), cells(z1 - z0));
    for k in 1..ax {
        let x = x0 + (x1 - x0) * k as f32 / ax as f32;
        line(v, idx, [x, cy, z0], [x, top, z0], w * 0.6, faint);
        line(v, idx, [x, cy, z1], [x, top, z1], w * 0.6, faint);
    }
    for k in 1..az {
        let z = z0 + (z1 - z0) * k as f32 / az as f32;
        line(v, idx, [x0, cy, z], [x0, top, z], w * 0.6, faint);
        line(v, idx, [x1, cy, z], [x1, top, z], w * 0.6, faint);
    }
    // The slice plane: a bright ring round the cage at `progress * height`.
    let sy = cy + slice_height(f);
    let ring = [(1.0 + rgb[0]) * 0.5, (1.0 + rgb[1]) * 0.5, (1.0 + rgb[2]) * 0.5, 0.9];
    for (i, &(x, z)) in corners.iter().enumerate() {
        let (nx, nz) = corners[(i + 1) % 4];
        line(v, idx, [x, sy, z], [nx, sy, nz], w * 1.3, ring);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(progress: f32) -> SiteFrame {
        SiteFrame { center: [10.0, 2.0, 5.0], half: [1.5, 1.5], height: 4.0, progress, family: Some(0) }
    }

    #[test]
    fn slice_follows_progress() {
        assert!((slice_height(&site(0.25)) - 1.0).abs() < 1e-6);
        assert!((slice_height(&site(0.5)) - 2.0).abs() < 1e-6);
        assert_eq!(slice_height(&site(1.4)), 4.0);
    }

    #[test]
    fn cage_is_bounded_and_alpha_is_translucent() {
        let (mut v, mut i) = (Vec::new(), Vec::new());
        append_site(&mut v, &mut i, &site(0.5), 1.0, 0.0);
        assert!(v.len() < 950 && !v.is_empty(), "{} vertices", v.len());
        assert!(i.iter().all(|&x| (x as usize) < v.len()));
        assert!(v.iter().all(|p| p.color[3] <= 0.9 && p.color[3] > 0.0));
        // The slice ring sits at progress * height above the ground and inside the box.
        let ys = v.iter().filter(|p| p.color[3] > 0.85).map(|p| p.position[1]);
        assert!(ys.clone().count() > 0);
        assert!(ys.into_iter().all(|y| y > 3.5 && y < 4.5), "ring at 2 + 0.5 * 4");
    }

    #[test]
    fn a_big_site_stays_cheap() {
        let (mut v, mut i) = (Vec::new(), Vec::new());
        let mut big = site(0.3);
        big.half = [6.0, 6.0];
        append_site(&mut v, &mut i, &big, 3.0, 0.0);
        assert!(v.len() < 1150, "{}", v.len());
    }

    #[test]
    fn haze_is_thickest_at_the_slice_and_never_opaque() {
        for slice in [0.0, 0.3, 0.7, 1.0] {
            let at = haze_alpha(slice, slice);
            for k in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let a = haze_alpha(k, slice);
                assert!(a > 0.0 && a <= at + 0.051 && a < 0.5, "{a} at {k}, slice {slice}");
            }
        }
        for t in 0..200 {
            let n = haze_noise([3.0, 1.0, 7.0], t as f32 * 0.37);
            assert!((0.54..=1.01).contains(&n), "{n}");
        }
    }
}
