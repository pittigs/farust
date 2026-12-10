//! Phase 77: mesh LOD & strategic zoom polish (render-only).
//!
//! - FA LOD chains: `Display.Mesh.LODs` of unit and prop blueprints ([`MeshLodSpec`](crate::scene::MeshLodSpec)) are
//!   loaded as up to [`crate::gpu_cull::MAX_LODS`] meshes per type and selected per instance
//!   by the Phase 74 culler (GPU indirect or the CPU fallback, same predicate).
//! - LOD switches and the prop hide distance cross-fade with a screen-space dither
//!   ([`dither_variant`], [`DITHER_WGSL`]): the outgoing and incoming levels keep complementary
//!   parts of the noise range, so a band shows exactly one mesh per pixel, no popping.
//! - Shadow cascades use coarser levels ([`SHADOW_LOD_SCALE`], hard switch: depth-only pass),
//!   the water reflection slightly coarser ones ([`REFLECTION_LOD_SCALE`], dithered).
//! - Mesh → strategic-icon cross-fade over a camera-distance band ([`icon_fade`]); icons of the
//!   same type and army that overlap on screen at full zoom-out merge into one icon with a
//!   count ([`declutter_icons`]).

/// LOD switch distance multiplier of the shadow cascades (coarser casters, no dither).
pub(crate) const SHADOW_LOD_SCALE: f32 = 2.0;

/// LOD switch distance multiplier of the water reflection view.
pub(crate) const REFLECTION_LOD_SCALE: f32 = 1.5;

/// The Phase 93 `lod_detail` setting (or `FARUST_LOD_BIAS=<f>`, which also takes values
/// outside the menu range: `0.001` = coarsest levels everywhere, `1000` = LOD0 everywhere;
/// hide distances unchanged) multiplies every view's LOD switch distance. Returns the matching
/// distance multiplier (`1 / bias`) the views' `lod_scale` is scaled by.
pub(crate) fn lod_bias() -> f32 {
    1.0 / crate::settings::lod_detail().max(1e-6)
}

/// Camera distance where strategic icons start to fade in and meshes start to dither out.
pub(crate) const ICON_FADE_START: f32 = 290.0;
/// Camera distance where meshes are gone (pure strategic view, the pre-phase switch was 340).
pub(crate) const ICON_FADE_END: f32 = 390.0;

/// Icon de-clutter: no merging below this camera distance, full merge radius from
/// [`DECLUTTER_FULL`] on.
pub(crate) const DECLUTTER_START: f32 = 450.0;
pub(crate) const DECLUTTER_FULL: f32 = 900.0;

/// Merge radius at full de-clutter, in icon widths. Phase 141: only icons that mostly cover
/// each other merge (FA itself never merges, it lets icons overlap): a formation keeps its
/// shape at full zoom-out and only true stacks turn into one icon with a count.
const DECLUTTER_MAX_RADIUS: f32 = 0.6;

/// `bench-render --sweep` hook: the camera `(eye, distance)` that LOD selection, the icon fade
/// and de-cluttering follow instead of the rendering camera (`None` = the rendering camera).
/// Rendering a step with the previous step's LOD camera isolates what the LOD / icon state change
/// alone does to the image.
static LOD_CAMERA: std::sync::Mutex<Option<([f32; 3], f32)>> = std::sync::Mutex::new(None);

#[allow(dead_code)] // bench-render --sweep
pub(crate) fn set_lod_camera(v: Option<([f32; 3], f32)>) {
    *LOD_CAMERA.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

/// Eye LOD distances are measured from (see [`set_lod_camera`]).
pub(crate) fn lod_eye(camera: &crate::camera::OrbitCamera) -> [f32; 3] {
    LOD_CAMERA.lock().unwrap_or_else(|e| e.into_inner()).map_or_else(|| camera.eye_position(), |(e, _)| e)
}

/// Camera distance the icon fade and de-cluttering follow (see [`set_lod_camera`]).
pub(crate) fn lod_distance(camera: &crate::camera::OrbitCamera) -> f32 {
    LOD_CAMERA.lock().unwrap_or_else(|e| e.into_inner()).map_or(camera.distance, |(_, d)| d)
}

/// `(mesh keep fraction g, icon alpha)` at camera distance `dist`: `g = 1` below
/// [`ICON_FADE_START`], `0` from [`ICON_FADE_END`], smoothstep between; icons fade in as
/// meshes fade out.
pub(crate) fn icon_fade(dist: f32) -> (f32, f32) {
    let t = ((dist - ICON_FADE_START) / (ICON_FADE_END - ICON_FADE_START)).clamp(0.0, 1.0);
    let s = t * t * (3.0 - 2.0 * t);
    (1.0 - s, s)
}

/// Shared WGSL: the dither test. `fade` = `[keep_lo, 1 - keep_hi, class, _]`; the noise is
/// interleaved gradient noise of the integer pixel (stable while the camera rests).
pub(crate) const DITHER_WGSL: &str = r#"
fn lod_dither_discard(frag: vec2<f32>, fade: vec4<f32>) -> bool {
    if (fade.x <= 0.0 && fade.y <= 0.0) {
        return false;
    }
    let p = floor(frag);
    let n = fract(52.9829189 * fract(0.06711056 * p.x + 0.00583715 * p.y));
    return n < fade.x || n >= 1.0 - fade.y;
}
"#;

fn replace_once(src: &str, from: &str, to: &str, what: &str) -> String {
    assert_eq!(src.matches(from).count(), 1, "LOD dither variant: '{what}' must occur exactly once");
    src.replacen(from, to, 1)
}

/// The instanced (props / units) shader with the Phase 77 dither: the instance `fade`
/// attribute (location 10) is passed flat to the fragment stage, which discards the pixels
/// outside the instance's keep range before anything else. Works on either shadow variant.
pub(crate) fn dither_variant(src: &str) -> String {
    let s = replace_once(
        src,
        "    @location(9) extra: vec4<f32>,\n};",
        "    @location(9) extra: vec4<f32>,\n    @location(10) fade: vec4<f32>,\n};",
        "VsIn extra",
    );
    let s = replace_once(
        &s,
        "    @location(6) local_y: f32,\n};",
        "    @location(6) local_y: f32,\n    @location(7) @interpolate(flat) fade: vec4<f32>,\n};",
        "VsOut local_y",
    );
    let s = replace_once(
        &s,
        "    out.local_y = lpos.y;\n",
        "    out.local_y = lpos.y;\n    out.fade = in.fade;\n",
        "vs fade",
    );
    let s = replace_once(&s, "@fragment\nfn fs_main(", &format!("{DITHER_WGSL}\n@fragment\nfn fs_main("), "fs_main");
    let f = s.find("fn fs_main(").expect("fs_main");
    let body = f + s[f..].find("{\n").expect("fs_main body") + 2;
    format!(
        "{}    if (lod_dither_discard(in.clip_pos.xy, in.fade)) {{\n        discard;\n    }}\n{}",
        &s[..body],
        &s[body..]
    )
}

/// 5×7 bitmap digits (rows top to bottom, bit 4 = left column).
const DIGITS_5X7: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
];

/// A `cell × cell` atlas tile with digit `d`: white glyph, dark outline, transparent elsewhere.
pub(crate) fn digit_tile(d: u8, cell: u32) -> crate::dds_decode::RgbaImage {
    let n = cell as usize;
    let glyph = DIGITS_5X7[usize::from(d.min(9))];
    let scale = (n / 8).max(1);
    let (gw, gh) = (5 * scale, 7 * scale);
    let (ox, oy) = ((n.saturating_sub(gw)) / 2, (n.saturating_sub(gh)) / 2);
    let on = |x: isize, y: isize| -> bool {
        if x < ox as isize || y < oy as isize {
            return false;
        }
        let (gx, gy) = ((x as usize - ox) / scale, (y as usize - oy) / scale);
        gx < 5 && gy < 7 && glyph[gy] & (0b10000 >> gx) != 0
    };
    let r = scale.div_ceil(2) as isize;
    let mut pixels = vec![0u8; n * n * 4];
    for y in 0..n {
        for x in 0..n {
            let (xi, yi) = (x as isize, y as isize);
            let px = if on(xi, yi) {
                [255, 255, 255, 255]
            } else if (-r..=r).any(|dy| (-r..=r).any(|dx| on(xi + dx, yi + dy))) {
                [0, 0, 0, 230]
            } else {
                [0, 0, 0, 0]
            };
            pixels[(y * n + x) * 4..(y * n + x) * 4 + 4].copy_from_slice(&px);
        }
    }
    crate::dds_decode::RgbaImage { width: cell, height: cell, pixels }
}

/// A strategic icon on screen: NDC centre, atlas uv, tint, size `[w, h]` in screen pixels
/// (Phase 141: FA's native texture size × the integer pixel scale), units it stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScreenIcon {
    pub ndc: [f32; 2],
    pub uv: [f32; 4],
    pub color: [f32; 4],
    pub size: [f32; 2],
    pub count: u32,
}

impl ScreenIcon {
    /// The larger side in pixels (merge radius unit).
    pub(crate) fn px(&self) -> f32 {
        self.size[0].max(self.size[1])
    }
}

/// Merge radius as a fraction of the icon size at camera distance `dist`: `0` below
/// [`DECLUTTER_START`], ramping to [`DECLUTTER_MAX_RADIUS`] at [`DECLUTTER_FULL`] (first only
/// icons that cover each other merge, at full zoom-out every icon within 1.5 widths).
pub(crate) fn declutter_radius(dist: f32) -> f32 {
    DECLUTTER_MAX_RADIUS * ((dist - DECLUTTER_START) / (DECLUTTER_FULL - DECLUTTER_START)).clamp(0.0, 1.0)
}

/// FA-style de-cluttering: icons of the same kind (atlas uv = unit icon + selection state)
/// and tint (army) whose screen positions lie within `radius × px` of a stack's first icon
/// join that stack; a stack is drawn once at its members' mean position with their count.
/// Greedy in input (unit) order through a pixel grid, so the result is deterministic and a
/// stack only changes when a member moves across the radius.
pub(crate) fn declutter_icons(icons: &[ScreenIcon], width: f32, height: f32, radius: f32) -> Vec<ScreenIcon> {
    if radius <= 0.0 || icons.len() < 2 {
        return icons.to_vec();
    }
    let to_px = |n: [f32; 2]| [(n[0] * 0.5 + 0.5) * width, (0.5 - n[1] * 0.5) * height];
    // (anchor px position, key, sum of ndc, members) per stack.
    struct Stack {
        anchor: [f32; 2],
        first: usize,
        sum: [f32; 2],
        count: u32,
    }
    let key = |i: &ScreenIcon| {
        let mut k = 0xcbf2_9ce4_8422_2325u64;
        for w in i.uv.iter().chain(&i.color).chain(&i.size) {
            k = (k ^ u64::from(w.to_bits())).wrapping_mul(0x0000_0100_0000_01b3);
        }
        k
    };
    let mut stacks: Vec<Stack> = Vec::new();
    let mut grid: std::collections::HashMap<(i32, i32, u64), Vec<u32>> = std::collections::HashMap::new();
    for (i, ic) in icons.iter().enumerate() {
        let r = (radius * ic.px()).max(1.0);
        let p = to_px(ic.ndc);
        let k = key(ic);
        let (cx, cy) = ((p[0] / r).floor() as i32, (p[1] / r).floor() as i32);
        let mut best: Option<(f32, u32)> = None;
        for gy in cy - 1..=cy + 1 {
            for gx in cx - 1..=cx + 1 {
                if let Some(list) = grid.get(&(gx, gy, k)) {
                    for &s in list {
                        let a = stacks[s as usize].anchor;
                        let d2 = (a[0] - p[0]).powi(2) + (a[1] - p[1]).powi(2);
                        if d2 < r * r && best.is_none_or(|(b, bs)| d2 < b || (d2 == b && s < bs)) {
                            best = Some((d2, s));
                        }
                    }
                }
            }
        }
        match best {
            Some((_, s)) => {
                let st = &mut stacks[s as usize];
                st.sum[0] += ic.ndc[0];
                st.sum[1] += ic.ndc[1];
                st.count += 1;
            }
            None => {
                grid.entry((cx, cy, k)).or_default().push(stacks.len() as u32);
                stacks.push(Stack { anchor: p, first: i, sum: ic.ndc, count: 1 });
            }
        }
    }
    stacks
        .iter()
        .map(|s| {
            let n = s.count as f32;
            ScreenIcon { ndc: [s.sum[0] / n, s.sum[1] / n], count: s.count, ..icons[s.first] }
        })
        .collect()
}

/// HUD quads (NDC) of `icons`, plus a count label (atlas digits `digit_uv[0..10]`) in the
/// lower-right corner of every stack of two or more. Phase 141: quads are snapped to whole
/// screen pixels so FA's pixel-art icons stay crisp (sampled texel-centred, nearest).
pub(crate) fn icon_quads(
    icons: &[ScreenIcon],
    width: f32,
    height: f32,
    digit_uv: Option<&[[f32; 4]; 10]>,
) -> (Vec<crate::viewer::HudVertex>, Vec<u32>) {
    let mut v = Vec::with_capacity(icons.len() * 4);
    let mut idx = Vec::with_capacity(icons.len() * 6);
    let (w, h) = (width.max(1.0), height.max(1.0));
    let mut labels: Vec<[f32; 4]> = Vec::new();
    // Pixel-space rect (left, top, width, height) → NDC quad.
    let mut quad = |l: f32, t: f32, qw: f32, qh: f32, uv: [f32; 4], color: [f32; 4]| {
        let base = v.len() as u32;
        let x0 = l / w * 2.0 - 1.0;
        let x1 = (l + qw) / w * 2.0 - 1.0;
        let y0 = 1.0 - t / h * 2.0;
        let y1 = 1.0 - (t + qh) / h * 2.0;
        for (x, y, u, vv) in
            [(x0, y0, uv[0], uv[1]), (x1, y0, uv[2], uv[1]), (x1, y1, uv[2], uv[3]), (x0, y1, uv[0], uv[3])]
        {
            v.push(crate::viewer::HudVertex { pos: [x, y], uv: [u, vv], color });
        }
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };
    for ic in icons {
        let cx = (ic.ndc[0] * 0.5 + 0.5) * w;
        let cy = (0.5 - ic.ndc[1] * 0.5) * h;
        let (iw, ih) = (ic.size[0].round().max(1.0), ic.size[1].round().max(1.0));
        let (l, t) = ((cx - iw * 0.5).round(), (cy - ih * 0.5).round());
        quad(l, t, iw, ih, ic.uv, ic.color);
        if ic.count < 2 {
            continue;
        }
        let Some(digits) = digit_uv else {
            continue;
        };
        // Square glyph cells (5×7 digit in a 32 px cell), right-aligned on the lower edge.
        let s = (ih * 0.75).round().max(10.0);
        let adv = (s * 0.6).round();
        let text = ic.count.min(9999).to_string();
        let label = [1.0, 1.0, 1.0, ic.color[3]];
        let right = l + iw + (0.3 * s).round();
        let mut top = t + ih - (0.55 * s).round();
        // Phase 141: stacks of two armies in melee sit on top of each other; nudge a label
        // down until it clears the labels already placed.
        let width = text.len() as f32 * adv + (s - adv);
        for _ in 0..4 {
            let r = [right - width, top, right, top + s * 0.8];
            if !labels.iter().any(|o: &[f32; 4]| r[0] < o[2] && o[0] < r[2] && r[1] < o[3] && o[1] < r[3]) {
                break;
            }
            top += (s * 0.8).round();
        }
        labels.push([right - width, top, right, top + s * 0.8]);
        for (k, ch) in text.bytes().rev().enumerate() {
            let d = usize::from(ch - b'0');
            let left = right - (k as f32 + 1.0) * adv - (s - adv) * 0.5;
            quad(left.round(), top, s, s, digits[d], label);
        }
    }
    (v, idx)
}

/// How a coarser LOD's skeleton maps onto the LOD0 rig (whose bone palette skins every level).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct BoneCompat {
    /// LOD bones matched by name (case-insensitive, `lodN_` prefix ignored).
    pub by_name: usize,
    /// LOD bones mapped to their nearest matched ancestor.
    pub by_parent: usize,
    /// LOD bones without a matched ancestor (skinned with the root).
    pub to_root: usize,
    /// Matched bones whose bind pose differs from the LOD0 bone (vertices re-bound).
    pub rebound: usize,
    /// Largest bind-pose difference among matched bones (max abs matrix element).
    pub max_bind_delta: f32,
}

impl BoneCompat {
    /// Every LOD bone found a LOD0 bone by name or through an ancestor.
    pub(crate) fn compatible(&self) -> bool {
        self.to_root == 0
    }
}

/// `name` (trimmed: some FA LOD bones carry tabs / spaces) without an FA `lod1_` prefix.
fn strip_lod_prefix(name: &str) -> &str {
    let name = name.trim();
    let b = name.as_bytes();
    if b.len() > 4 && b[..3].eq_ignore_ascii_case(b"lod") {
        let digits = b[3..].iter().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && b.get(3 + digits) == Some(&b'_') {
            return &name[4 + digits..];
        }
    }
    name
}

/// Same bone in two LOD skeletons (case-insensitive, `lodN_` prefix ignored).
pub(crate) fn same_bone(a: &str, b: &str) -> bool {
    strip_lod_prefix(a).eq_ignore_ascii_case(strip_lod_prefix(b))
}

/// Maps every bone of a coarser LOD's skeleton onto the LOD0 skeleton: by name (the `lodN_`
/// prefix FA puts on some LOD roots ignored), an unmatched root onto the LOD0 root (FA LOD roots
/// are often named after another unit), any other bone onto its nearest mapped ancestor.
/// [`BoneCompat::to_root`] counts non-root bones that end on the root (their part does not
/// articulate on that level).
pub(crate) fn map_lod_bones(lod: &[crate::scm::ScmBone], base: &[crate::scm::ScmBone]) -> (Vec<usize>, BoneCompat) {
    let mut st = BoneCompat::default();
    let base_root = base.iter().position(|b| b.parent_index < 0).unwrap_or(0);
    let named: Vec<Option<usize>> = lod
        .iter()
        .map(|b| {
            let n = strip_lod_prefix(&b.name);
            base.iter().position(|t| strip_lod_prefix(&t.name).eq_ignore_ascii_case(n))
        })
        .collect();
    let resolved = |i: usize| -> Option<usize> { named[i].or_else(|| (lod[i].parent_index < 0).then_some(base_root)) };
    let map = (0..lod.len())
        .map(|i| {
            if let Some(t) = named[i] {
                st.by_name += 1;
                let d = lod[i]
                    .inv_bind_pose
                    .iter()
                    .zip(&base[t].inv_bind_pose)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0f32, f32::max);
                st.max_bind_delta = st.max_bind_delta.max(d);
                if d > BIND_EPS {
                    st.rebound += 1;
                }
                return t;
            }
            if lod[i].parent_index < 0 {
                st.by_parent += 1;
                return base_root;
            }
            let mut p = lod[i].parent_index;
            let mut guard = 0;
            while p >= 0 && (p as usize) < lod.len() && guard < 256 {
                if let Some(t) = resolved(p as usize) {
                    if t == base_root {
                        st.to_root += 1;
                    } else {
                        st.by_parent += 1;
                    }
                    return t;
                }
                p = lod[p as usize].parent_index;
                guard += 1;
            }
            st.to_root += 1;
            base_root
        })
        .collect();
    (map, st)
}

const BIND_EPS: f32 = 1e-4;

/// Row-vector (DX) affine inverse of a row-major 4×4 (`[r0, r1, r2, r3]`, translation in `r3`).
fn affine_inverse(m: &[f32; 16]) -> [f32; 16] {
    let a = [[m[0], m[1], m[2]], [m[4], m[5], m[6]], [m[8], m[9], m[10]]];
    let det = a[0][0] * (a[1][1] * a[2][2] - a[1][2] * a[2][1]) - a[0][1] * (a[1][0] * a[2][2] - a[1][2] * a[2][0])
        + a[0][2] * (a[1][0] * a[2][1] - a[1][1] * a[2][0]);
    if det.abs() < 1e-12 {
        return [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
    }
    let id = 1.0 / det;
    let inv = [
        [
            (a[1][1] * a[2][2] - a[1][2] * a[2][1]) * id,
            (a[0][2] * a[2][1] - a[0][1] * a[2][2]) * id,
            (a[0][1] * a[1][2] - a[0][2] * a[1][1]) * id,
        ],
        [
            (a[1][2] * a[2][0] - a[1][0] * a[2][2]) * id,
            (a[0][0] * a[2][2] - a[0][2] * a[2][0]) * id,
            (a[0][2] * a[1][0] - a[0][0] * a[1][2]) * id,
        ],
        [
            (a[1][0] * a[2][1] - a[1][1] * a[2][0]) * id,
            (a[0][1] * a[2][0] - a[0][0] * a[2][1]) * id,
            (a[0][0] * a[1][1] - a[0][1] * a[1][0]) * id,
        ],
    ];
    let t = [m[12], m[13], m[14]];
    let ti = [
        -(t[0] * inv[0][0] + t[1] * inv[1][0] + t[2] * inv[2][0]),
        -(t[0] * inv[0][1] + t[1] * inv[1][1] + t[2] * inv[2][1]),
        -(t[0] * inv[0][2] + t[1] * inv[1][2] + t[2] * inv[2][2]),
    ];
    [
        inv[0][0], inv[0][1], inv[0][2], 0.0, inv[1][0], inv[1][1], inv[1][2], 0.0, inv[2][0], inv[2][1], inv[2][2],
        0.0, ti[0], ti[1], ti[2], 1.0,
    ]
}

fn mul_rows(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut o = [0.0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            o[r * 4 + c] = (0..4).map(|k| a[r * 4 + k] * b[k * 4 + c]).sum();
        }
    }
    o
}

/// Per LOD bone: the matrix that moves a vertex bound to it (LOD bind pose) into the bind pose
/// of its mapped LOD0 bone (`IB_lod · IB_base⁻¹`, row vectors), `None` when they agree.
pub(crate) fn rebind_matrices(
    lod: &[crate::scm::ScmBone],
    base: &[crate::scm::ScmBone],
    map: &[usize],
) -> Vec<Option<[f32; 16]>> {
    lod.iter()
        .zip(map)
        .map(|(b, &t)| {
            let tb = base.get(t)?;
            let d = b.inv_bind_pose.iter().zip(&tb.inv_bind_pose).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
            (d > BIND_EPS).then(|| mul_rows(&b.inv_bind_pose, &affine_inverse(&tb.inv_bind_pose)))
        })
        .collect()
}

/// Bounds mismatch of `pts` with the LOD0 box `lo..hi`: `Σ |Δmin| + |Δmax|` over the axes,
/// as a fraction of `span`.
pub(crate) fn bounds_error(pts: impl Iterator<Item = [f32; 3]>, lo: [f32; 3], hi: [f32; 3], span: f32) -> f32 {
    let (mut a, mut b) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
    for p in pts {
        for k in 0..3 {
            a[k] = a[k].min(p[k]);
            b[k] = b[k].max(p[k]);
        }
    }
    (0..3).map(|k| (a[k] - lo[k]).abs() + (b[k] - hi[k]).abs()).sum::<f32>() / span.max(1e-3)
}

/// Applies a [`rebind_matrices`] entry to a position (`w = 1`) or a direction (`w = 0`).
pub(crate) fn rebind_point(m: &Option<[f32; 16]>, p: [f32; 3], w: f32) -> [f32; 3] {
    match m {
        None => p,
        Some(m) => [
            p[0] * m[0] + p[1] * m[4] + p[2] * m[8] + w * m[12],
            p[0] * m[1] + p[1] * m[5] + p[2] * m[9] + w * m[13],
            p[0] * m[2] + p[1] * m[6] + p[2] * m[10] + w * m[14],
        ],
    }
}

/// `farust lod --coverage [GAME_DIR] [--map MAP]`: the Phase 77 LOD audit — unit chains loaded
/// from the blueprints (levels, triangles, bone mapping onto the LOD0 rig) and the map's prop
/// chains.
pub fn cmd_lod(args: &[String]) -> Result<(), String> {
    if !args.iter().any(|a| a == "--coverage" || a.eq_ignore_ascii_case("coverage")) {
        return Err("usage: farust lod --coverage [GAME_DIR] [--map MAP]".into());
    }
    let game_dir = args
        .iter()
        .enumerate()
        .skip(2)
        .find(|&(i, a)| {
            !a.starts_with("--") && !a.eq_ignore_ascii_case("coverage") && args.get(i - 1).is_none_or(|p| p != "--map")
        })
        .map(|(_, a)| std::path::PathBuf::from(a))
        .unwrap_or_else(crate::scd::default_game_dir);
    let map_name = crate::flag_str(args, "--map").unwrap_or("SCMP_001");
    let catalog = crate::skirmish::Catalog::load(&game_dir)?;
    let living = crate::render_prep::LivingBattlefield::load(Some(&game_dir), &catalog);
    let audits = living.lod_audit();
    let mut by_levels = [0usize; crate::gpu_cull::MAX_LODS + 1];
    let (mut tri0, mut tri1, mut chained) = (0usize, 0usize, 0usize);
    let (mut lv_name, mut lv_parent, mut lv_root, mut lv_rebound, mut rigged_chained, mut rigged_ok) =
        (0, 0, 0, 0, 0, 0);
    let mut skipped: std::collections::BTreeMap<&str, usize> = Default::default();
    let mut bp_more = 0usize;
    for a in &audits {
        by_levels[a.loaded_levels.min(crate::gpu_cull::MAX_LODS)] += 1;
        if a.bp_levels > a.loaded_levels && a.loaded_levels < crate::gpu_cull::MAX_LODS {
            bp_more += 1;
        }
        for (_, why) in &a.skipped {
            *skipped.entry(why).or_default() += 1;
        }
        if a.loaded_levels >= 2 {
            chained += 1;
            tri0 += a.triangles[0];
            tri1 += a.triangles[1];
            if a.rigged {
                rigged_chained += 1;
                rigged_ok += usize::from(a.bones.iter().all(BoneCompat::compatible));
            }
        }
        for b in &a.bones {
            if b.to_root > 0 {
                lv_root += 1;
            } else if b.by_parent > 0 {
                lv_parent += 1;
            } else {
                lv_name += 1;
            }
            lv_rebound += usize::from(b.rebound > 0);
        }
    }
    println!("units with render assets: {}", audits.len());
    println!(
        "  loaded LOD levels: 1: {}  2: {}  3: {}  4: {}  (blueprint lists more than loaded: {bp_more})",
        by_levels[1], by_levels[2], by_levels[3], by_levels[4]
    );
    for (why, n) in &skipped {
        println!("  skipped levels ({why}): {n}");
    }
    if chained > 0 {
        println!(
            "  chained units: {chained}, LOD0 {tri0} -> LOD1 {tri1} triangles ({:.1} % of LOD0)",
            100.0 * tri1 as f64 / tri0.max(1) as f64
        );
    }
    println!(
        "  coarser levels vs LOD0 rig: all bones by name {lv_name}, some via ancestor {lv_parent}, some on root {lv_root}; re-bound (bind pose differs) {lv_rebound}"
    );
    println!("  rigged units with a chain: {rigged_chained}, every level skinned by the LOD0 palette: {rigged_ok}");
    let deltas: Vec<f32> = audits.iter().flat_map(|a| a.bones.iter().map(|b| b.max_bind_delta)).collect();
    let bucket = |lo: f32, hi: f32| deltas.iter().filter(|&&d| d > lo && d <= hi).count();
    println!(
        "  bind-pose delta per level: <=1e-4 {}, <=1e-2 {}, <=0.1 {}, <=1 {}, >1 {}",
        bucket(-1.0, 1e-4),
        bucket(1e-4, 1e-2),
        bucket(1e-2, 0.1),
        bucket(0.1, 1.0),
        bucket(1.0, f32::INFINITY)
    );
    let used = audits.iter().flat_map(|a| a.rebind_used.iter()).filter(|&&u| u).count();
    let errs: Vec<f32> = audits.iter().flat_map(|a| a.bounds_err.iter().copied()).collect();
    let eb = |lo: f32, hi: f32| errs.iter().filter(|&&d| d > lo && d <= hi).count();
    println!(
        "  levels re-bound into the LOD0 bind pose (closer to LOD0's bounds): {used}; bounds mismatch vs LOD0 <=2 % {}, <=10 % {}, <=50 % {}, >50 % {}",
        eb(-1.0, 0.02),
        eb(0.02, 0.1),
        eb(0.1, 0.5),
        eb(0.5, f32::INFINITY)
    );
    if args.iter().any(|a| a == "--verbose") {
        for a in audits.iter().filter(|a| !a.unmatched.is_empty() || !a.skipped.is_empty()) {
            let um: Vec<String> = a.unmatched.iter().map(|(l, n, u)| format!("L{l}:{n}->{u}")).collect();
            println!("    {} rigged={} skipped={:?} unmatched [{}]", a.id, a.rigged, a.skipped, um.join(", "));
        }
        for a in audits.iter().filter(|a| a.bounds_err.iter().any(|&x| x > 0.1)) {
            println!("    {} bounds mismatch {:?} re-bound {:?}", a.id, a.bounds_err, a.rebind_used);
        }
    }
    let map = crate::skirmish::MapContext::load(&game_dir, map_name)?;
    let props = crate::scene::load_map_props(&game_dir, &map.scmap);
    let mut seen: std::collections::BTreeMap<&str, (usize, usize, f32, usize, usize)> = Default::default();
    for pb in &props {
        let key = if pb.mesh_key.is_empty() { pb.label.as_str() } else { pb.mesh_key.as_str() };
        let e = seen.entry(key).or_insert((
            1 + pb.lods.len(),
            0,
            pb.lods.last().map_or(pb.lod0_cutoff, |l| l.cutoff),
            pb.indices.len() / 3,
            pb.lods.last().map_or(pb.indices.len(), |l| l.indices.len()) / 3,
        ));
        e.1 += pb.instances.len();
    }
    let inst: usize = seen.values().map(|e| e.1).sum();
    let multi = seen.values().filter(|e| e.0 > 1).count();
    let hidden = seen.values().filter(|e| e.2 > 0.0).map(|e| e.1).sum::<usize>();
    let (t0, tl): (usize, usize) = seen.values().fold((0, 0), |(a, b), e| (a + e.3 * e.1, b + e.4 * e.1));
    println!(
        "map {map_name}: {} prop blueprints ({multi} with 2+ levels), {inst} instances ({hidden} with a hide distance); all at LOD0 {t0} triangles, all at the coarsest level {tl}",
        seen.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bone(name: &str, parent: i32, t: [f32; 3]) -> crate::scm::ScmBone {
        crate::scm::ScmBone {
            inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -t[0], -t[1], -t[2], 1.0],
            name: name.to_string(),
            parent_index: parent,
            position: t,
            rotation: [1.0, 0.0, 0.0, 0.0],
        }
    }

    /// FA LOD skeletons: `lod1_<ID>` roots match the LOD0 root, unknown bones fall back to an
    /// ancestor, differing bind poses re-bind the vertex so the LOD0 palette skins it in place.
    #[test]
    fn lod_bones_map_by_name_prefix_and_parent() {
        let base = vec![
            bone("UEL0201", -1, [0.0; 3]),
            bone("Turret", 0, [0.0, 1.0, 0.0]),
            bone("Turret_Barrel", 1, [0.0, 1.2, 0.5]),
        ];
        let lod = vec![
            bone("lod1_UEL0201", -1, [0.0; 3]),
            bone("turret", 0, [0.0, 1.1, 0.0]),
            bone("Barrel_Tip", 1, [0.0, 1.2, 0.9]),
        ];
        let (map, st) = map_lod_bones(&lod, &base);
        assert_eq!(map, vec![0, 1, 1]);
        assert_eq!((st.by_name, st.by_parent, st.to_root, st.rebound), (2, 1, 0, 1));
        assert!(st.compatible() && (st.max_bind_delta - 0.1).abs() < 1e-5);
        // A vertex bound to the LOD turret (bind height 1.1) moves into the LOD0 turret's frame.
        let rb = rebind_matrices(&lod, &base, &map);
        assert!(rb[0].is_none());
        let p = rebind_point(&rb[1], [0.0, 1.6, 0.0], 1.0);
        assert!((p[1] - 1.5).abs() < 1e-5, "{p:?}");
        // Skinning with the LOD0 bind pose then reproduces the LOD pose: 1.5 - 1.0 == 1.6 - 1.1.
        // An unknown root maps onto the LOD0 root; an unknown child of it ends on the root too
        // (no articulation), a tab-padded name still matches.
        let orphan = vec![
            bone("lod1_OtherUnit", -1, [0.0; 3]),
            bone("Spinner", 0, [0.0; 3]),
            bone("Turret\t", 0, [0.0, 1.0, 0.0]),
        ];
        let (m2, st2) = map_lod_bones(&orphan, &base);
        assert_eq!(m2, vec![0, 0, 1]);
        assert_eq!((st2.by_name, st2.by_parent, st2.to_root), (1, 1, 1));
        assert!(!st2.compatible());
    }

    #[test]
    fn affine_inverse_roundtrips() {
        let (s, c) = 0.6f32.sin_cos();
        let m = [c, 0.0, -s, 0.0, 0.0, 1.0, 0.0, 0.0, s, 0.0, c, 0.0, 3.0, -2.0, 5.0, 1.0];
        let p = mul_rows(&m, &affine_inverse(&m));
        for (i, v) in p.iter().enumerate() {
            let want = if i % 5 == 0 { 1.0 } else { 0.0 };
            assert!((v - want).abs() < 1e-5, "{p:?}");
        }
    }

    fn sicon(x: f32, y: f32, kind: f32, army: f32) -> ScreenIcon {
        ScreenIcon {
            ndc: [x, y],
            uv: [kind, 0.0, kind + 0.1, 0.1],
            color: [army, 0.0, 0.0, 1.0],
            size: [22.0, 22.0],
            count: 1,
        }
    }

    /// Overlapping icons of one kind and army stack (count, mean position); other kinds,
    /// other armies and icons farther than the radius stay apart; no radius = no merging.
    #[test]
    fn declutter_merges_overlapping_icons_of_one_kind_and_army() {
        let (w, h) = (1000.0, 1000.0);
        let px = |p: f32| p / w * 2.0;
        let icons = vec![
            sicon(0.0, 0.0, 0.1, 1.0),
            sicon(px(10.0), 0.0, 0.1, 1.0),
            sicon(px(5.0), px(8.0), 0.1, 1.0),
            sicon(px(5.0), 0.0, 0.2, 1.0),
            sicon(px(5.0), 0.0, 0.1, 0.5),
            sicon(px(60.0), 0.0, 0.1, 1.0),
        ];
        let out = declutter_icons(&icons, w, h, 0.9);
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].count, 3);
        assert!((out[0].ndc[0] - px(5.0)).abs() < 1e-6 && (out[0].ndc[1] - px(8.0) / 3.0).abs() < 1e-6);
        assert!(out[1..].iter().all(|i| i.count == 1));
        assert_eq!(declutter_icons(&icons, w, h, 0.0), icons);
        assert_eq!(declutter_radius(DECLUTTER_START - 1.0), 0.0);
        assert!((declutter_radius(DECLUTTER_FULL + 1.0) - DECLUTTER_MAX_RADIUS).abs() < 1e-6);
        // A stack of 12 draws the icon plus two digit glyphs.
        let digits = [[0.0, 0.0, 1.0, 1.0]; 10];
        let mut stack = icons[0];
        stack.count = 12;
        let (v, i) = icon_quads(&[stack, icons[5]], w, h, Some(&digits));
        assert_eq!((v.len(), i.len()), (4 * 4, 6 * 4));
    }

    /// Phase 141: icon quads land on whole pixels at their native size, and the count labels
    /// of two overlapping stacks (two armies in melee) do not overlap.
    #[test]
    fn icon_quads_snap_to_pixels_and_keep_stack_labels_apart() {
        let (w, h) = (800.0, 600.0);
        let mut a = sicon(0.0013, 0.0021, 0.1, 1.0);
        a.size = [16.0, 12.0];
        a.count = 95;
        let mut b = a;
        b.color = [0.0, 0.0, 1.0, 1.0];
        b.ndc = [a.ndc[0] + 4.0 / w * 2.0, a.ndc[1]];
        b.count = 97;
        let digits = [[0.0, 0.0, 1.0, 1.0]; 10];
        let (v, i) = icon_quads(&[a, b], w, h, Some(&digits));
        assert_eq!((v.len(), i.len()), (6 * 4, 6 * 6));
        let px = |k: usize| ((v[k].pos[0] + 1.0) * 0.5 * w, (1.0 - v[k].pos[1]) * 0.5 * h);
        for q in [0usize, 12] {
            let (x0, y0) = px(q);
            let (x1, y1) = px(q + 2);
            assert!((x0 - x0.round()).abs() < 1e-3 && (y0 - y0.round()).abs() < 1e-3, "{x0} {y0}");
            assert!(((x1 - x0) - 16.0).abs() < 1e-3 && ((y1 - y0) - 12.0).abs() < 1e-3);
        }
        let span = |r: std::ops::Range<usize>| {
            let ys: Vec<f32> = r.map(|k| px(k).1).collect();
            (ys.iter().copied().fold(f32::INFINITY, f32::min), ys.iter().copied().fold(f32::NEG_INFINITY, f32::max))
        };
        let (a0, a1) = span(4..12);
        let (b0, b1) = span(16..24);
        assert!(b0 >= a0 + (a1 - a0) * 0.75 || a0 >= b0 + (b1 - b0) * 0.75, "labels overlap: {a0}..{a1} vs {b0}..{b1}");
    }

    #[test]
    fn digit_tiles_have_glyph_and_outline() {
        for d in 0..10 {
            let t = digit_tile(d, 32);
            let white = t.pixels.chunks(4).filter(|p| p == &[255, 255, 255, 255]).count();
            let dark = t.pixels.chunks(4).filter(|p| p[3] == 230).count();
            assert!(white > 40 && dark > white / 2, "digit {d}: {white} / {dark}");
        }
    }

    #[test]
    fn icon_fade_band_is_monotonic_and_complementary() {
        assert_eq!(icon_fade(0.0), (1.0, 0.0));
        assert_eq!(icon_fade(ICON_FADE_END + 1.0), (0.0, 1.0));
        let mut prev = 1.0;
        for k in 0..=100 {
            let d = ICON_FADE_START + (ICON_FADE_END - ICON_FADE_START) * k as f32 / 100.0;
            let (g, a) = icon_fade(d);
            assert!(g <= prev + 1e-6 && (g + a - 1.0).abs() < 1e-6);
            prev = g;
        }
    }

    #[test]
    fn dither_variant_opens_fs_main_and_passes_fade_flat() {
        for on in [false, true] {
            let (_, inst, _) = crate::viewer::shadow_variant_sources(on);
            let v = dither_variant(&inst);
            assert!(v.contains("@location(10) fade: vec4<f32>,"));
            assert!(v.contains("@interpolate(flat) fade"));
            assert!(v.contains("out.fade = in.fade;"));
            let fs = v.find("fn fs_main(").unwrap();
            let d = v.find("if (lod_dither_discard(in.clip_pos.xy, in.fade))").unwrap();
            assert!(d > fs && d - fs < 160, "dither must open fs_main");
            // The water reflection variant still applies on top.
            let r = crate::water::reflection_variant(&v, 3);
            assert!(r.contains("lod_dither_discard"));
        }
    }
}
