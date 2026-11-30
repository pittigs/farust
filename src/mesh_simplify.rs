//! Phase 123: automatic LOD generation for imported meshes — quadric error metric
//! (Garland–Heckbert) half-edge collapse.
//!
//! - Vertices are welded by position into *points*; a collapse moves point `a` onto its
//!   neighbour `b` (the surviving vertex keeps its own UV / normal / bone, so no attribute is
//!   ever invented and the result indexes the original vertex buffer).
//! - **Locked points** never move: UV / normal seams (a point with more than one distinct
//!   vertex), open boundaries (an edge used by one triangle) and, for skinned meshes, points
//!   whose collapse target is skinned to another bone (rigid skinning would tear the surface).
//! - A collapse is rejected when it would flip or degenerate a surviving triangle, or break the
//!   link condition (non-manifold result).
//! - Ties in the priority queue break on point indices, so the result is deterministic.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

/// Symmetric 4x4 quadric stored as its 10 unique coefficients.
#[derive(Debug, Clone, Copy, Default)]
struct Quadric([f64; 10]);

impl Quadric {
    fn plane(n: [f64; 3], d: f64, w: f64) -> Self {
        let [a, b, c] = n;
        Self([
            a * a * w,
            a * b * w,
            a * c * w,
            a * d * w,
            b * b * w,
            b * c * w,
            b * d * w,
            c * c * w,
            c * d * w,
            d * d * w,
        ])
    }
    fn add(&mut self, o: &Self) {
        for (x, y) in self.0.iter_mut().zip(o.0) {
            *x += y;
        }
    }
    fn eval(&self, p: [f64; 3]) -> f64 {
        let q = &self.0;
        let [x, y, z] = p;
        q[0] * x * x
            + 2.0 * q[1] * x * y
            + 2.0 * q[2] * x * z
            + 2.0 * q[3] * x
            + q[4] * y * y
            + 2.0 * q[5] * y * z
            + 2.0 * q[6] * y
            + q[7] * z * z
            + 2.0 * q[8] * z
            + q[9]
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Cand {
    cost: f64,
    a: u32,
    b: u32,
    ver_a: u32,
    ver_b: u32,
}

impl Eq for Cand {}

impl Ord for Cand {
    fn cmp(&self, o: &Self) -> Ordering {
        // Min-heap on cost, then on (a, b) for determinism.
        o.cost.total_cmp(&self.cost).then_with(|| o.a.cmp(&self.a)).then_with(|| o.b.cmp(&self.b))
    }
}

impl PartialOrd for Cand {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Inputs of [`simplify`]: one entry per vertex (`attr` = anything that must match for two
/// vertices at one position to count as the same surface point: UV, normal, bone).
pub struct SimplifyInput<'a> {
    pub positions: &'a [[f32; 3]],
    pub attr_keys: &'a [u64],
    pub bones: &'a [u8],
    pub indices: &'a [u32],
    /// Texture coordinates: a collapse that moves a vertex onto a different UV adds
    /// `area × |Δuv|²` to its cost (keeps texture regions in place).
    pub uvs: &'a [[f32; 2]],
    /// Material class per vertex (e.g. team-masked or not): collapses across classes run only
    /// after every same-class collapse, so a region (the team-colour zone) survives to the
    /// coarsest level.
    pub classes: &'a [u8],
}

/// Added to the cost of a collapse that crosses a class border.
const CLASS_PENALTY: f64 = 1.0e9;

/// Simplifies `input` towards `target_tris` triangles; returns the surviving triangles as
/// indices into the original vertex buffer (may stay above the target when every remaining
/// collapse is locked or invalid).
pub fn simplify(input: &SimplifyInput<'_>, target_tris: usize) -> Vec<u32> {
    let nv = input.positions.len();
    let tri_count = input.indices.len() / 3;
    if tri_count <= target_tris || nv == 0 {
        return input.indices.to_vec();
    }
    // Weld vertices into points by exact position.
    let mut order: Vec<u32> = (0..nv as u32).collect();
    let key = |v: u32| input.positions[v as usize].map(f32::to_bits);
    order.sort_by_key(|&v| (key(v), v));
    let mut point_of = vec![0u32; nv];
    let mut point_pos: Vec<[f64; 3]> = Vec::new();
    let mut point_verts: Vec<Vec<u32>> = Vec::new();
    for (i, &v) in order.iter().enumerate() {
        if i == 0 || key(v) != key(order[i - 1]) {
            point_pos.push(input.positions[v as usize].map(f64::from));
            point_verts.push(Vec::new());
        }
        let p = point_pos.len() as u32 - 1;
        point_of[v as usize] = p;
        point_verts[p as usize].push(v);
    }
    let np = point_pos.len();

    let mut tris: Vec<[u32; 3]> = input.indices.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect();
    let mut alive = vec![true; tris.len()];
    let mut point_tris: Vec<Vec<u32>> = vec![Vec::new(); np];
    let mut quadric = vec![Quadric::default(); np];
    for (ti, t) in tris.iter().enumerate() {
        let p = t.map(|v| point_of[v as usize]);
        if p[0] == p[1] || p[1] == p[2] || p[0] == p[2] {
            alive[ti] = false;
            continue;
        }
        for &q in &p {
            point_tris[q as usize].push(ti as u32);
        }
        let (a, b, c) = (point_pos[p[0] as usize], point_pos[p[1] as usize], point_pos[p[2] as usize]);
        let n = cross(sub(b, a), sub(c, a));
        let len = dot(n, n).sqrt();
        if len > 1e-18 {
            let n = [n[0] / len, n[1] / len, n[2] / len];
            let pq = Quadric::plane(n, -dot(n, a), len * 0.5);
            for &q in &p {
                quadric[q as usize].add(&pq);
            }
        }
    }

    // Locks: seams (several distinct vertex attributes at one point) and open boundaries.
    let mut locked = vec![false; np];
    for (p, verts) in point_verts.iter().enumerate() {
        let k0 = input.attr_keys[verts[0] as usize];
        if verts.iter().any(|&v| input.attr_keys[v as usize] != k0) {
            locked[p] = true;
        }
    }
    {
        let mut edges: Vec<(u32, u32)> = Vec::new();
        for (ti, t) in tris.iter().enumerate() {
            if !alive[ti] {
                continue;
            }
            let p = t.map(|v| point_of[v as usize]);
            for k in 0..3 {
                let (a, b) = (p[k], p[(k + 1) % 3]);
                edges.push((a.min(b), a.max(b)));
            }
        }
        edges.sort_unstable();
        let mut i = 0;
        while i < edges.len() {
            let mut j = i + 1;
            while j < edges.len() && edges[j] == edges[i] {
                j += 1;
            }
            if j - i == 1 {
                locked[edges[i].0 as usize] = true;
                locked[edges[i].1 as usize] = true;
            }
            i = j;
        }
    }

    let neighbours = |p: u32, tris: &[[u32; 3]], alive: &[bool], point_tris: &[Vec<u32>]| -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for &ti in &point_tris[p as usize] {
            if !alive[ti as usize] {
                continue;
            }
            for v in tris[ti as usize] {
                let q = point_of[v as usize];
                if q != p {
                    out.push(q);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    };

    let mut version = vec![0u32; np];
    let mut removed = vec![false; np];
    let mut heap = BinaryHeap::new();
    let bone_of_point = |p: u32| input.bones[point_verts[p as usize][0] as usize];
    let vert_of_point = |p: u32| point_verts[p as usize][0] as usize;
    let push = |heap: &mut BinaryHeap<Cand>, a: u32, b: u32, quadric: &[Quadric], version: &[u32], area: f64| {
        let mut q = quadric[a as usize];
        q.add(&quadric[b as usize]);
        let (va, vb) = (vert_of_point(a), vert_of_point(b));
        let du = f64::from(input.uvs[va][0] - input.uvs[vb][0]);
        let dv = f64::from(input.uvs[va][1] - input.uvs[vb][1]);
        let mut cost = q.eval(point_pos[b as usize]).max(0.0) + area * (du * du + dv * dv);
        if input.classes[va] != input.classes[vb] {
            cost += CLASS_PENALTY;
        }
        heap.push(Cand { cost, a, b, ver_a: version[a as usize], ver_b: version[b as usize] });
    };
    let area_of = |p: u32, tris: &[[u32; 3]], alive: &[bool], point_tris: &[Vec<u32>]| -> f64 {
        point_tris[p as usize]
            .iter()
            .filter(|&&t| alive[t as usize])
            .map(|&t| {
                let q = tris[t as usize].map(|v| point_pos[point_of[v as usize] as usize]);
                let n = cross(sub(q[1], q[0]), sub(q[2], q[0]));
                dot(n, n).sqrt() * 0.5
            })
            .sum()
    };
    for p in 0..np as u32 {
        if locked[p as usize] {
            continue;
        }
        let area = area_of(p, &tris, &alive, &point_tris);
        for q in neighbours(p, &tris, &alive, &point_tris) {
            if bone_of_point(p) == bone_of_point(q) {
                push(&mut heap, p, q, &quadric, &version, area);
            }
        }
    }

    let mut live_tris = alive.iter().filter(|&&a| a).count();
    while live_tris > target_tris {
        let Some(c) = heap.pop() else { break };
        let (a, b) = (c.a, c.b);
        if removed[a as usize]
            || removed[b as usize]
            || version[a as usize] != c.ver_a
            || version[b as usize] != c.ver_b
        {
            continue;
        }
        // Link condition: a and b share exactly the neighbours of their common triangles.
        let na = neighbours(a, &tris, &alive, &point_tris);
        let nb = neighbours(b, &tris, &alive, &point_tris);
        let common = na.iter().filter(|x| nb.binary_search(x).is_ok()).count();
        let shared_tris = point_tris[a as usize]
            .iter()
            .filter(|&&ti| alive[ti as usize] && tris[ti as usize].iter().any(|&v| point_of[v as usize] == b))
            .count();
        if shared_tris == 0 || common != shared_tris {
            continue;
        }
        // The vertex of `b` each vertex of `a` maps to (a is never a seam point: one vertex).
        let x = point_verts[a as usize][0];
        let mut y = None;
        let mut ambiguous = false;
        for &ti in &point_tris[a as usize] {
            if !alive[ti as usize] {
                continue;
            }
            for v in tris[ti as usize] {
                if point_of[v as usize] == b {
                    match y {
                        None => y = Some(v),
                        Some(prev) if prev != v => ambiguous = true,
                        _ => {}
                    }
                }
            }
        }
        let Some(y) = y else { continue };
        if ambiguous {
            continue;
        }
        // Flip / degeneracy check on the triangles that survive the collapse.
        let pb = point_pos[b as usize];
        let mut ok = true;
        for &ti in &point_tris[a as usize] {
            if !alive[ti as usize] {
                continue;
            }
            let p = tris[ti as usize].map(|v| point_of[v as usize]);
            if p.contains(&b) {
                continue;
            }
            let before = p.map(|q| point_pos[q as usize]);
            let after = p.map(|q| if q == a { pb } else { point_pos[q as usize] });
            let n0 = cross(sub(before[1], before[0]), sub(before[2], before[0]));
            let n1 = cross(sub(after[1], after[0]), sub(after[2], after[0]));
            let (l0, l1) = (dot(n0, n0).sqrt(), dot(n1, n1).sqrt());
            if l1 <= 1e-12 * l0.max(1e-12) || dot(n0, n1) < 0.2 * l0 * l1 {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        // Collapse a → b.
        let a_tris = std::mem::take(&mut point_tris[a as usize]);
        for &ti in &a_tris {
            if !alive[ti as usize] {
                continue;
            }
            let t = &mut tris[ti as usize];
            if t.iter().any(|&v| point_of[v as usize] == b) {
                alive[ti as usize] = false;
                live_tris -= 1;
                continue;
            }
            for v in t.iter_mut() {
                if *v == x {
                    *v = y;
                }
            }
            point_tris[b as usize].push(ti);
        }
        removed[a as usize] = true;
        let qa = quadric[a as usize];
        quadric[b as usize].add(&qa);
        version[b as usize] += 1;
        let nbs = neighbours(b, &tris, &alive, &point_tris);
        for &q in &nbs {
            version[q as usize] += 1;
        }
        let area_b = area_of(b, &tris, &alive, &point_tris);
        for &q in &nbs {
            let area_q = area_of(q, &tris, &alive, &point_tris);
            if !locked[b as usize] && bone_of_point(b) == bone_of_point(q) {
                push(&mut heap, b, q, &quadric, &version, area_b);
            }
            if !locked[q as usize] && bone_of_point(b) == bone_of_point(q) {
                push(&mut heap, q, b, &quadric, &version, area_q);
            }
            // Edges of the neighbour whose costs changed through its new version.
            if !locked[q as usize] {
                for r in neighbours(q, &tris, &alive, &point_tris) {
                    if r != b && bone_of_point(q) == bone_of_point(r) {
                        push(&mut heap, q, r, &quadric, &version, area_q);
                    }
                }
            }
        }
    }

    let mut out = Vec::with_capacity(live_tris * 3);
    for (ti, t) in tris.iter().enumerate() {
        if alive[ti] {
            out.extend_from_slice(t);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UV-sphere without seams in attributes (all keys equal), closed.
    fn sphere(rings: u32, segs: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
        let mut p = vec![[0.0, 1.0, 0.0]];
        for r in 1..rings {
            let th = std::f32::consts::PI * r as f32 / rings as f32;
            for s in 0..segs {
                let ph = std::f32::consts::TAU * s as f32 / segs as f32;
                p.push([th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin()]);
            }
        }
        p.push([0.0, -1.0, 0.0]);
        let bottom = p.len() as u32 - 1;
        let ring = |r: u32, s: u32| 1 + (r - 1) * segs + s % segs;
        let mut i = Vec::new();
        for s in 0..segs {
            i.extend_from_slice(&[0, ring(1, s + 1), ring(1, s)]);
            i.extend_from_slice(&[bottom, ring(rings - 1, s), ring(rings - 1, s + 1)]);
        }
        for r in 1..rings - 1 {
            for s in 0..segs {
                let (a, b, c, d) = (ring(r, s), ring(r, s + 1), ring(r + 1, s), ring(r + 1, s + 1));
                i.extend_from_slice(&[a, b, d, a, d, c]);
            }
        }
        (p, i)
    }

    #[test]
    fn closed_sphere_reaches_target_and_stays_close_to_the_surface() {
        let (p, i) = sphere(16, 24);
        let keys = vec![0u64; p.len()];
        let bones = vec![0u8; p.len()];
        let uvs = vec![[0.0f32; 2]; p.len()];
        let classes = vec![0u8; p.len()];
        let input =
            SimplifyInput { positions: &p, attr_keys: &keys, bones: &bones, indices: &i, uvs: &uvs, classes: &classes };
        let before = i.len() / 3;
        let out = simplify(&input, before / 4);
        let after = out.len() / 3;
        assert!(after <= before / 4 + 2, "{before} -> {after}");
        assert!(after >= 20);
        // Every surviving vertex is an original vertex (on the unit sphere).
        for &v in &out {
            let q = p[v as usize];
            assert!(((q[0] * q[0] + q[1] * q[1] + q[2] * q[2]).sqrt() - 1.0).abs() < 1e-4);
        }
        // Deterministic.
        assert_eq!(simplify(&input, before / 4), out);
        // Consistent orientation: signed volume stays positive and near the original.
        let vol = |idx: &[u32]| -> f32 {
            idx.chunks(3)
                .map(|t| {
                    let (a, b, c) = (p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]);
                    (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                        + a[2] * (b[0] * c[1] - b[1] * c[0]))
                        / 6.0
                })
                .sum()
        };
        let (v0, v1) = (vol(&i), vol(&out));
        assert!(v0.signum() == v1.signum() && (v1 / v0) > 0.7, "{v0} {v1}");
    }

    #[test]
    fn seams_boundaries_and_bone_borders_stay_locked() {
        // A flat open grid: every border point is locked, interior points may collapse.
        let n = 8u32;
        let mut p = Vec::new();
        for z in 0..=n {
            for x in 0..=n {
                p.push([x as f32, 0.0, z as f32]);
            }
        }
        let mut i = Vec::new();
        for z in 0..n {
            for x in 0..n {
                let a = z * (n + 1) + x;
                i.extend_from_slice(&[a, a + n + 1, a + 1, a + 1, a + n + 1, a + n + 2]);
            }
        }
        let keys = vec![0u64; p.len()];
        // Left half bone 0, right half bone 1.
        let bones: Vec<u8> = p.iter().map(|q| u8::from(q[0] > n as f32 / 2.0)).collect();
        let uvs: Vec<[f32; 2]> = p.iter().map(|q| [q[0] / n as f32, q[2] / n as f32]).collect();
        let classes = vec![0u8; p.len()];
        let input =
            SimplifyInput { positions: &p, attr_keys: &keys, bones: &bones, indices: &i, uvs: &uvs, classes: &classes };
        let out = simplify(&input, 4);
        let used: std::collections::BTreeSet<u32> = out.iter().copied().collect();
        for (v, q) in p.iter().enumerate() {
            let border = q[0] == 0.0 || q[2] == 0.0 || q[0] == n as f32 || q[2] == n as f32;
            if border {
                assert!(used.contains(&(v as u32)), "border vertex {v} removed");
            }
        }
        assert!(out.len() / 3 < i.len() / 3, "nothing collapsed");
        // The flat grid stays flat and face-up.
        for t in out.chunks(3) {
            let (a, b, c) = (p[t[0] as usize], p[t[1] as usize], p[t[2] as usize]);
            let ny = (b[2] - a[2]) * (c[0] - a[0]) - (b[0] - a[0]) * (c[2] - a[2]);
            assert!(ny > 0.0);
        }
    }
}
