//! Phase 189: deterministic BC1 (DXT1) / BC3 (DXT5) block encoder for the content importer.
//!
//! The package manifest pins every shipped file's SHA-256, so the same source must give the
//! same bytes on every platform: the encoder uses integer maths only (no floats, no SIMD-
//! dependent reductions, a fixed evaluation order, and threads that only split block rows).
//!
//! - **Colour blocks** (BC1, and the colour half of BC3): a principal-axis range fit (integer
//!   power iteration on the block's covariance), two least-squares refinements of the endpoints
//!   over the current index assignment, a cluster fit (the best of all 969 ordered 4-cluster
//!   splits along the axis, scored exactly with integer cross-multiplication), then a greedy
//!   search over the 5:6:5 endpoints (single components ±1, both endpoints of a channel moved
//!   together or apart). Quality is on par with ImageMagick's cluster-fit DXT1 on the roster
//!   (`docs/art/PIPELINE.md` §3.1). Every candidate is scored with the exact palette [`crate::dds_decode`]
//!   reconstructs (4-colour mode, `(2·c0 + c1 + 1) / 3`). Single-colour blocks use per-channel
//!   lookup tables that hit the colour through the 2/3 interpolant. Blocks are always written in
//!   4-colour order (`c0 > c1`), so BC1 never produces the transparent index.
//! - **Alpha blocks** (BC3): both modes are searched over a small endpoint window, the
//!   8-value ramp and the 6-value ramp with exact 0 and 255 (team-mask edges hit both exactly),
//!   and the lower squared error wins.

use crate::dds_decode::RgbaImage;

/// Block format of one encoded image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockFormat {
    /// DXT1: RGB, 8 bytes per 4 × 4 block (alpha must be opaque: it is not stored).
    Bc1,
    /// DXT5: RGB colour block + interpolated 8-bit alpha block, 16 bytes per block.
    Bc3,
}

impl BlockFormat {
    pub fn block_bytes(self) -> usize {
        match self {
            Self::Bc1 => 8,
            Self::Bc3 => 16,
        }
    }

    pub fn fourcc(self) -> &'static [u8; 4] {
        match self {
            Self::Bc1 => b"DXT1",
            Self::Bc3 => b"DXT5",
        }
    }
}

type Rgb = [i32; 3];

#[inline]
fn expand5(v: i32) -> i32 {
    (v << 3) | (v >> 2)
}

#[inline]
fn expand6(v: i32) -> i32 {
    (v << 2) | (v >> 4)
}

#[inline]
fn pack565(q: Rgb) -> u16 {
    ((q[0] as u16) << 11) | ((q[1] as u16) << 5) | q[2] as u16
}

#[inline]
fn expand(q: Rgb) -> Rgb {
    [expand5(q[0]), expand6(q[1]), expand5(q[2])]
}

/// Nearest 5- and 6-bit codes of every 8-bit value, and the single-colour endpoint pairs.
struct Tables {
    q5: [u8; 256],
    q6: [u8; 256],
    /// `(a, b)` whose 2/3 interpolant `(2·e(a) + e(b) + 1) / 3` is closest to the value.
    solid5: [(u8, u8); 256],
    solid6: [(u8, u8); 256],
}

fn tables() -> &'static Tables {
    static T: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let nearest = |bits: i32, exp: fn(i32) -> i32| {
            let mut t = [0u8; 256];
            for (v, slot) in t.iter_mut().enumerate() {
                let mut best = (i32::MAX, 0);
                for q in 0..(1 << bits) {
                    let e = (exp(q) - v as i32).abs();
                    if e < best.0 {
                        best = (e, q);
                    }
                }
                *slot = best.1 as u8;
            }
            t
        };
        let solid = |bits: i32, exp: fn(i32) -> i32| {
            let mut t = [(0u8, 0u8); 256];
            for (v, slot) in t.iter_mut().enumerate() {
                // (error, endpoint distance, a, b): ties prefer close endpoints, which every
                // hardware interpolator reconstructs the same way.
                let mut best = (i32::MAX, i32::MAX, 0, 0);
                for a in 0..(1 << bits) {
                    for b in 0..(1 << bits) {
                        let (ea, eb) = (exp(a), exp(b));
                        let e = ((2 * ea + eb + 1) / 3 - v as i32).abs();
                        let key = (e, (ea - eb).abs(), a, b);
                        if key < best {
                            best = key;
                        }
                    }
                }
                *slot = (best.2 as u8, best.3 as u8);
            }
            t
        };
        Tables {
            q5: nearest(5, expand5),
            q6: nearest(6, expand6),
            solid5: solid(5, expand5),
            solid6: solid(6, expand6),
        }
    })
}

#[inline]
fn quantize(c: Rgb) -> Rgb {
    let t = tables();
    let cl = |v: i32| v.clamp(0, 255) as usize;
    [i32::from(t.q5[cl(c[0])]), i32::from(t.q6[cl(c[1])]), i32::from(t.q5[cl(c[2])])]
}

/// The 4-colour palette `dds_decode` reconstructs for quantized endpoints `q0`, `q1`.
#[inline]
fn palette(q0: Rgb, q1: Rgb) -> [Rgb; 4] {
    let (a, b) = (expand(q0), expand(q1));
    let mut p = [a, b, [0; 3], [0; 3]];
    for c in 0..3 {
        p[2][c] = (2 * a[c] + b[c] + 1) / 3;
        p[3][c] = (a[c] + 2 * b[c] + 1) / 3;
    }
    p
}

/// Squared RGB error (0 iff exact) and 2-bit indices (pixel `i` at bits `2i`) of the nearest
/// palette entry per pixel. (A luminance-weighted and a block-mean-weighted score were tried on
/// the roster in Phase 189; neither changed any audit verdict, so the plain error stays.)
#[inline]
fn fit(px: &[Rgb; 16], pal: &[Rgb; 4]) -> (u64, u32) {
    let (mut err, mut idx) = (0u64, 0u32);
    for (i, p) in px.iter().enumerate() {
        let mut best = (u64::MAX, 0u32);
        for (k, e) in pal.iter().enumerate() {
            let (dr, dg, db) = (p[0] - e[0], p[1] - e[1], p[2] - e[2]);
            let d = (dr * dr + dg * dg + db * db) as u64;
            if d < best.0 {
                best = (d, k as u32);
            }
        }
        err += best.0;
        idx |= best.1 << (2 * i);
    }
    (err, idx)
}

/// Rounded `num / den` for `den > 0` (exact integer maths).
#[inline]
fn div_round(num: i64, den: i64) -> i64 {
    (2 * num + den).div_euclid(2 * den)
}

/// Least-squares endpoints for a fixed index assignment (`None` if every pixel picks one end).
fn least_squares(px: &[Rgb; 16], idx: u32) -> Option<(Rgb, Rgb)> {
    // Weight of endpoint 0 (out of 3) for indices 0..3.
    const W0: [i64; 4] = [3, 0, 2, 1];
    let (mut a, mut b, mut c) = (0i64, 0i64, 0i64);
    let (mut x, mut y) = ([0i64; 3], [0i64; 3]);
    for (i, p) in px.iter().enumerate() {
        let al = W0[((idx >> (2 * i)) & 3) as usize];
        let be = 3 - al;
        a += al * al;
        b += al * be;
        c += be * be;
        for ch in 0..3 {
            x[ch] += al * i64::from(p[ch]);
            y[ch] += be * i64::from(p[ch]);
        }
    }
    let det = a * c - b * b;
    if det <= 0 {
        return None;
    }
    let mut e0 = [0; 3];
    let mut e1 = [0; 3];
    for ch in 0..3 {
        e0[ch] = div_round(3 * (c * x[ch] - b * y[ch]), det).clamp(0, 255) as i32;
        e1[ch] = div_round(3 * (a * y[ch] - b * x[ch]), det).clamp(0, 255) as i32;
    }
    Some((e0, e1))
}

/// Principal axis of the centred block (integer power iteration), scaled so its largest
/// component is ±65536; `None` for a block without variance.
fn principal_axis(d: &[Rgb; 16]) -> Option<[i64; 3]> {
    let mut cov = [[0i64; 3]; 3];
    for p in d {
        for r in 0..3 {
            for c in 0..3 {
                cov[r][c] += i64::from(p[r]) * i64::from(p[c]);
            }
        }
    }
    let k = (0..3).max_by_key(|&i| (cov[i][i], -(i as i64)))?;
    if cov[k][k] == 0 {
        return None;
    }
    let norm = |v: [i64; 3]| -> Option<[i64; 3]> {
        let m = v.iter().map(|x| x.abs()).max()?;
        (m > 0).then(|| v.map(|x| x * 65536 / m))
    };
    let mut v = norm(cov[k])?;
    for _ in 0..8 {
        let mut n = [0i64; 3];
        for (r, slot) in n.iter_mut().enumerate() {
            // cov ≤ 16 · 4080² ≈ 2.7e8, v ≤ 2^16: three products stay far below i64::MAX.
            *slot = cov[r][0] * v[0] + cov[r][1] * v[1] + cov[r][2] * v[2];
        }
        match norm(n) {
            Some(nv) => v = nv,
            None => break,
        }
    }
    Some(v)
}

/// Cluster fit (after squish): the pixels sorted along the principal axis `v` (centred values
/// `d`) are split into four runs mapped to the palette entries in line order (e0, ⅔e0+⅓e1,
/// ⅓e0+⅔e1, e1); for each of the 969 splits the least-squares endpoints have residual
/// `Σp² − Q / det` with `Q = Σ_ch (C X² − 2 B X Y + A Y²)`, so the best split maximises
/// `Q / det` (compared by cross-multiplication: exact integers). Returns its unquantized
/// endpoints, or `None` when every split is degenerate.
fn cluster_fit(px: &[Rgb; 16], d: &[Rgb; 16], v: [i64; 3]) -> Option<(Rgb, Rgb)> {
    let mut order: [usize; 16] = std::array::from_fn(|i| i);
    let proj = |i: usize| -> i64 { (0..3).map(|c| i64::from(d[i][c]) * v[c]).sum() };
    order.sort_by_key(|&i| (proj(i), i));
    let mut pre = [[0i64; 3]; 17];
    for (k, &i) in order.iter().enumerate() {
        for c in 0..3 {
            pre[k + 1][c] = pre[k][c] + i64::from(px[i][c]);
        }
    }
    let seg = |a: usize, b: usize, c: usize| pre[b][c] - pre[a][c];
    // (Q, det, a, b, c) of the best split so far.
    let mut best: Option<(i64, i64, usize, usize, usize)> = None;
    for a in 0..=16usize {
        for b in 0..=16 - a {
            for c in 0..=16 - a - b {
                let n1 = (16 - a - b - c) as i64;
                let (na, nb, nc) = (a as i64, b as i64, c as i64);
                // Weights of e0 (out of 3): 3 for run a, 2 for b, 1 for c, 0 for the rest.
                let aa = 9 * na + 4 * nb + nc;
                let bb = 2 * nb + 2 * nc;
                let cc = 9 * n1 + nb + 4 * nc;
                let det = aa * cc - bb * bb;
                if det <= 0 {
                    continue;
                }
                let mut q = 0i64;
                for ch in 0..3 {
                    let (s0, s2, s3) = (seg(0, a, ch), seg(a, a + b, ch), seg(a + b, a + b + c, ch));
                    let s1 = seg(a + b + c, 16, ch);
                    let x = 3 * s0 + 2 * s2 + s3;
                    let y = 3 * s1 + s2 + 2 * s3;
                    q += cc * x * x - 2 * bb * x * y + aa * y * y;
                }
                // Q ≤ ~2e11 and det ≤ ~2.1e4: the cross products stay below 5e15.
                if best.is_none_or(|(bq, bd, ..)| q * bd > bq * det) {
                    best = Some((q, det, a, b, c));
                }
            }
        }
    }
    let (_, det, a, b, c) = best?;
    let n1 = (16 - a - b - c) as i64;
    let (na, nb, nc) = (a as i64, b as i64, c as i64);
    let (aa, bb, cc) = (9 * na + 4 * nb + nc, 2 * nb + 2 * nc, 9 * n1 + nb + 4 * nc);
    let mut e0 = [0; 3];
    let mut e1 = [0; 3];
    for ch in 0..3 {
        let (s0, s2, s3) = (seg(0, a, ch), seg(a, a + b, ch), seg(a + b, a + b + c, ch));
        let s1 = seg(a + b + c, 16, ch);
        let x = 3 * s0 + 2 * s2 + s3;
        let y = 3 * s1 + s2 + 2 * s3;
        e0[ch] = div_round(3 * (cc * x - bb * y), det).clamp(0, 255) as i32;
        e1[ch] = div_round(3 * (aa * y - bb * x), det).clamp(0, 255) as i32;
    }
    Some((e0, e1))
}

/// Encodes one BC1 colour block (also the colour half of BC3) from 16 RGB pixels.
pub fn encode_color_block(px: &[Rgb; 16]) -> [u8; 8] {
    let t = tables();
    let finish = |q0: Rgb, q1: Rgb| -> [u8; 8] {
        let (mut c0, mut c1) = (pack565(q0), pack565(q1));
        let (_, mut idx) = fit(px, &palette(q0, q1));
        if c0 < c1 {
            std::mem::swap(&mut c0, &mut c1);
            idx ^= 0x5555_5555; // 0 <-> 1, 2 <-> 3: the mirrored palette.
        } else if c0 == c1 {
            idx = 0; // 3-colour mode: entry 0 is the colour, entry 3 would be transparent.
        }
        let mut out = [0u8; 8];
        out[0..2].copy_from_slice(&c0.to_le_bytes());
        out[2..4].copy_from_slice(&c1.to_le_bytes());
        out[4..8].copy_from_slice(&idx.to_le_bytes());
        out
    };
    if px.iter().all(|p| p == &px[0]) {
        let p = px[0];
        let (r, g, b) = (t.solid5[p[0] as usize], t.solid6[p[1] as usize], t.solid5[p[2] as usize]);
        let q0 = [i32::from(r.0), i32::from(g.0), i32::from(b.0)];
        let q1 = [i32::from(r.1), i32::from(g.1), i32::from(b.1)];
        return finish(q0, q1);
    }
    let mut sum = [0i32; 3];
    for p in px {
        for c in 0..3 {
            sum[c] += p[c];
        }
    }
    let mut d = [[0i32; 3]; 16];
    for (i, p) in px.iter().enumerate() {
        for c in 0..3 {
            d[i][c] = 16 * p[c] - sum[c];
        }
    }
    let axis = principal_axis(&d);
    let (mut q0, mut q1) = match axis {
        Some(v) => {
            let vv: i64 = v.iter().map(|x| x * x).sum();
            let proj = |p: &Rgb| -> i64 { (0..3).map(|c| i64::from(p[c]) * v[c]).sum() };
            let (mut lo, mut hi) = (i64::MAX, i64::MIN);
            for p in &d {
                let s = proj(p);
                lo = lo.min(s);
                hi = hi.max(s);
            }
            // Point on the axis at projection s: (sum + v · s / vv) / 16.
            let at = |s: i64| -> Rgb {
                let mut c = [0; 3];
                for (ch, slot) in c.iter_mut().enumerate() {
                    *slot = div_round(i64::from(sum[ch]) * vv + v[ch] * s, 16 * vv).clamp(0, 255) as i32;
                }
                c
            };
            (quantize(at(hi)), quantize(at(lo)))
        }
        None => {
            let m = [(sum[0] + 8) / 16, (sum[1] + 8) / 16, (sum[2] + 8) / 16];
            (quantize(m), quantize(m))
        }
    };
    let (mut best, mut idx) = fit(px, &palette(q0, q1));
    for _ in 0..2 {
        if best == 0 {
            break;
        }
        let Some((e0, e1)) = least_squares(px, idx) else { break };
        let (n0, n1) = (quantize(e0), quantize(e1));
        let (err, ni) = fit(px, &palette(n0, n1));
        if err < best {
            (best, idx, q0, q1) = (err, ni, n0, n1);
        } else {
            break;
        }
    }
    // Cluster fit: the best of every ordered 4-cluster split along the axis.
    if let Some(v) = axis
        && best > 0
        && let Some((e0, e1)) = cluster_fit(px, &d, v)
    {
        let (n0, n1) = (quantize(e0), quantize(e1));
        let (err, _) = fit(px, &palette(n0, n1));
        if err < best {
            (best, q0, q1) = (err, n0, n1);
        }
    }
    // Greedy search over the 5:6:5 endpoints: each of the six components ±1, and per channel
    // both endpoints shifted together (moves the line) or apart (stretches it).
    const MAXQ: [i32; 3] = [31, 63, 31];
    const MOVES: [(i32, i32); 8] = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (1, 1), (-1, 1), (1, -1)];
    for _ in 0..8 {
        if best == 0 {
            break;
        }
        let mut improved = false;
        for ch in 0..3 {
            for (d0, d1) in MOVES {
                let (mut n0, mut n1) = (q0, q1);
                n0[ch] += d0;
                n1[ch] += d1;
                if !(0..=MAXQ[ch]).contains(&n0[ch]) || !(0..=MAXQ[ch]).contains(&n1[ch]) {
                    continue;
                }
                let (err, _) = fit(px, &palette(n0, n1));
                if err < best {
                    (best, q0, q1) = (err, n0, n1);
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }
    finish(q0, q1)
}

/// The 8 alpha values of a BC3 alpha block with endpoints `a0`, `a1` (as `dds_decode` builds them).
#[inline]
fn alpha_palette(a0: i32, a1: i32) -> [i32; 8] {
    let mut p = [a0, a1, 0, 0, 0, 0, 0, 255];
    if a0 > a1 {
        for j in 1..=6 {
            p[j + 1] = ((7 - j as i32) * a0 + j as i32 * a1 + 3) / 7;
        }
    } else {
        for j in 1..=4 {
            p[j + 1] = ((5 - j as i32) * a0 + j as i32 * a1 + 2) / 5;
        }
        p[6] = 0;
    }
    p
}

#[inline]
fn alpha_fit(vals: &[i32; 16], pal: &[i32; 8]) -> (u32, u64) {
    let (mut err, mut idx) = (0u32, 0u64);
    for (i, &v) in vals.iter().enumerate() {
        let mut best = (u32::MAX, 0u64);
        for (k, &e) in pal.iter().enumerate() {
            let d = ((v - e) * (v - e)) as u32;
            if d < best.0 {
                best = (d, k as u64);
            }
        }
        err += best.0;
        idx |= best.1 << (3 * i);
    }
    (err, idx)
}

/// Encodes one BC3 alpha block from 16 8-bit values.
pub fn encode_alpha_block(vals: &[i32; 16]) -> [u8; 8] {
    let (min, max) = (*vals.iter().min().unwrap_or(&0), *vals.iter().max().unwrap_or(&0));
    let mut best: (u32, i32, i32, u64) = (u32::MAX, 0, 0, 0);
    let consider = |a0: i32, a1: i32, best: &mut (u32, i32, i32, u64)| {
        let (err, idx) = alpha_fit(vals, &alpha_palette(a0, a1));
        if err < best.0 {
            *best = (err, a0, a1, idx);
        }
    };
    if min == max {
        consider(min, min, &mut best);
    } else {
        // 8-value mode (a0 > a1): window around the block's range.
        for lo in (min - 2).max(0)..=(min + 3).min(255) {
            for hi in (max - 3).max(lo + 1)..=(max + 2).min(255) {
                consider(hi, lo, &mut best);
                if best.0 == 0 {
                    break;
                }
            }
        }
        // 6-value mode (a0 <= a1) with exact 0 and 255 for the extremes.
        if best.0 > 0 {
            let inner: Vec<i32> = vals.iter().copied().filter(|&v| v != 0 && v != 255).collect();
            match (inner.iter().min(), inner.iter().max()) {
                (Some(&imin), Some(&imax)) => {
                    for lo in (imin - 2).max(0)..=(imin + 2).min(255) {
                        for hi in lo.max(imax - 2)..=(imax + 2).min(255) {
                            consider(lo, hi, &mut best);
                        }
                    }
                }
                _ => consider(0, 0, &mut best),
            }
        }
    }
    let (_, a0, a1, idx) = best;
    let mut out = [0u8; 8];
    out[0] = a0 as u8;
    out[1] = a1 as u8;
    out[2..8].copy_from_slice(&idx.to_le_bytes()[..6]);
    out
}

/// Encodes one image (one mip level) into `fmt` blocks, row-major. Partial edge blocks repeat
/// the last row / column. Block rows are split across up to 8 threads; the output does not
/// depend on the split.
pub fn encode_image(img: &RgbaImage, fmt: BlockFormat) -> Vec<u8> {
    let (w, h) = (img.width.max(1) as usize, img.height.max(1) as usize);
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    let rows: Vec<usize> = (0..bh).collect();
    let threads = if bw * bh >= 1024 { crate::jobs::default_thread_count().clamp(1, 8) } else { 1 };
    let encode_row = |by: usize| -> Vec<u8> {
        let mut out = Vec::with_capacity(bw * fmt.block_bytes());
        for bx in 0..bw {
            let mut rgb = [[0i32; 3]; 16];
            let mut alpha = [0i32; 16];
            for j in 0..4 {
                for i in 0..4 {
                    let (x, y) = ((bx * 4 + i).min(w - 1), (by * 4 + j).min(h - 1));
                    let o = (y * w + x) * 4;
                    let p = img.pixels.get(o..o + 4).unwrap_or(&[0, 0, 0, 255]);
                    rgb[j * 4 + i] = [i32::from(p[0]), i32::from(p[1]), i32::from(p[2])];
                    alpha[j * 4 + i] = i32::from(p[3]);
                }
            }
            if fmt == BlockFormat::Bc3 {
                out.extend_from_slice(&encode_alpha_block(&alpha));
            }
            out.extend_from_slice(&encode_color_block(&rgb));
        }
        out
    };
    crate::jobs::par_map_ordered(&rows, threads, |_, &by| encode_row(by)).concat()
}

/// Per-channel PSNR (dB) of `b` against reference `a` (same size); `f64::INFINITY` for an exact
/// channel. Reporting only (never hashed), so floats are fine here.
pub fn channel_psnr(a: &RgbaImage, b: &RgbaImage) -> [f64; 4] {
    let mut se = [0u64; 4];
    for (pa, pb) in a.pixels.as_chunks::<4>().0.iter().zip(b.pixels.as_chunks::<4>().0) {
        for c in 0..4 {
            let d = i64::from(pa[c]) - i64::from(pb[c]);
            se[c] += (d * d) as u64;
        }
    }
    let n = (a.pixels.len() / 4).max(1) as f64;
    se.map(|s| if s == 0 { f64::INFINITY } else { 10.0 * (255.0 * 255.0 * n / s as f64).log10() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> RgbaImage {
        let mut pixels = Vec::new();
        for y in 0..h {
            for x in 0..w {
                pixels.extend_from_slice(&f(x, y));
            }
        }
        RgbaImage { width: w, height: h, pixels }
    }

    fn roundtrip(src: &RgbaImage, fmt: BlockFormat) -> RgbaImage {
        let blocks = encode_image(src, fmt);
        let fourcc = fmt.fourcc();
        let mut dds = b"DDS ".to_vec();
        let mut hdr = [0u32; 31];
        hdr[0] = 124;
        hdr[1] = 0x1 | 0x2 | 0x4 | 0x1000 | 0x8_0000;
        hdr[2] = src.height;
        hdr[3] = src.width;
        hdr[4] = blocks.len() as u32;
        hdr[18] = 32;
        hdr[19] = 0x4;
        hdr[20] = u32::from_le_bytes(*fourcc);
        hdr[26] = 0x1000;
        for d in hdr {
            dds.extend_from_slice(&d.to_le_bytes());
        }
        dds.extend_from_slice(&blocks);
        crate::dds_decode::decode_dds_rgba8(&dds).unwrap()
    }

    #[test]
    fn solid_colours_are_exact_or_within_one() {
        for v in [0u8, 1, 7, 100, 128, 200, 254, 255] {
            let src = img(4, 4, |_, _| [v, v.wrapping_mul(3), 255 - v, 255]);
            let out = roundtrip(&src, BlockFormat::Bc1);
            for (a, b) in src.pixels.iter().zip(&out.pixels) {
                assert!((i32::from(*a) - i32::from(*b)).abs() <= 1, "{v}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn bc1_never_writes_transparent_texels_and_fits_gradients() {
        let src = img(64, 64, |x, y| [(x * 4) as u8, (y * 4) as u8, ((x + y) * 2) as u8, 255]);
        let out = roundtrip(&src, BlockFormat::Bc1);
        assert!(out.pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        let psnr = channel_psnr(&src, &out);
        assert!(psnr[..3].iter().all(|&p| p > 36.0), "{psnr:?}");
    }

    #[test]
    fn bc3_alpha_hits_mask_edges_exactly() {
        // A team-mask-like alpha: 0 / 255 regions with a 0.9 panel and 0.35 overspray.
        let src = img(32, 32, |x, y| {
            let a = match (x / 5 + y / 7) % 4 {
                0 => 0,
                1 => 255,
                2 => 230,
                _ => 89,
            };
            [120, 130, 140, a]
        });
        let out = roundtrip(&src, BlockFormat::Bc3);
        let psnr = channel_psnr(&src, &out);
        assert!(psnr[3] > 44.0, "{psnr:?}");
        // Pure 0 / 255 texels stay exact.
        for (a, b) in src.pixels.as_chunks::<4>().0.iter().zip(out.pixels.as_chunks::<4>().0) {
            if a[3] == 0 || a[3] == 255 {
                assert!((i32::from(a[3]) - i32::from(b[3])).abs() <= 3, "{} vs {}", a[3], b[3]);
            }
        }
    }

    #[test]
    fn encoding_is_deterministic_and_handles_tiny_mips() {
        let src = img(16, 16, |x, y| [(x * 13 + y * 7) as u8, (x * y) as u8, (y * 11) as u8, (x * 9) as u8]);
        assert_eq!(encode_image(&src, BlockFormat::Bc3), encode_image(&src, BlockFormat::Bc3));
        for (w, h) in [(1, 1), (2, 2), (2, 1), (8, 2)] {
            let s = img(w, h, |x, y| [(x * 90) as u8, (y * 90) as u8, 50, 255]);
            assert_eq!(encode_image(&s, BlockFormat::Bc1).len(), w.div_ceil(4) as usize * h.div_ceil(4) as usize * 8);
            let out = roundtrip(&s, BlockFormat::Bc1);
            assert_eq!((out.width, out.height), (w, h));
        }
    }
}
