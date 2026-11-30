//! Phase 123: a small clean-room glTF 2.0 reader for the original-asset pipeline
//! (`farust asset import`).
//!
//! Reads `.gltf` (JSON with external `.bin` files or base64 `data:` URIs) and `.glb` (binary
//! container) files: buffers, buffer views, accessors (every component type, normalized
//! integers, byte strides), nodes (TRS or `matrix`), meshes and primitives, skins and
//! animations. Materials, images, cameras and extensions are not interpreted (textures ship as
//! separate PNG/KTX2 files, see `docs/art/PIPELINE.md`). Sparse accessors and
//! `extensionsRequired` are rejected with a clear error. JSON goes through the engine's minimal
//! reader ([`crate::sim_profile::Json`]); no third-party crate is involved.

use std::path::Path;

use crate::sim_profile::Json;

/// Largest accepted input (`.glb` or `.gltf` plus buffers), guarding allocations on bad files.
const MAX_INPUT_BYTES: usize = 256 * 1024 * 1024;

/// A glTF node (local transform, children, attached mesh / skin).
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub name: String,
    pub children: Vec<usize>,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    /// Translation, rotation `[x, y, z, w]` (glTF order) and scale; `matrix` nodes are
    /// decomposed into these at load.
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// One mesh primitive: attribute accessors by semantic name, optional index accessor.
#[derive(Debug, Clone, PartialEq)]
pub struct Primitive {
    pub attributes: Vec<(String, usize)>,
    pub indices: Option<usize>,
    pub mode: u32,
    pub material: Option<usize>,
}

impl Primitive {
    pub fn attribute(&self, name: &str) -> Option<usize> {
        self.attributes.iter().find(|(k, _)| k == name).map(|(_, v)| *v)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    pub name: String,
    pub primitives: Vec<Primitive>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skin {
    pub name: String,
    pub joints: Vec<usize>,
    pub inverse_bind_matrices: Option<usize>,
}

/// Animated property of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelPath {
    Translation,
    Rotation,
    Scale,
    Weights,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interpolation {
    Linear,
    Step,
    CubicSpline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Channel {
    pub sampler: usize,
    pub node: usize,
    pub path: ChannelPath,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnimSampler {
    pub input: usize,
    pub output: usize,
    pub interpolation: Interpolation,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    pub name: String,
    pub channels: Vec<Channel>,
    pub samplers: Vec<AnimSampler>,
}

#[derive(Debug, Clone, PartialEq)]
struct BufferView {
    buffer: usize,
    offset: usize,
    length: usize,
    stride: Option<usize>,
}

#[derive(Debug, Clone, PartialEq)]
struct Accessor {
    view: Option<usize>,
    offset: usize,
    component_type: u32,
    normalized: bool,
    count: usize,
    components: usize,
}

/// A parsed glTF asset with its binary buffers loaded.
#[derive(Debug, Clone, PartialEq)]
pub struct Gltf {
    pub nodes: Vec<Node>,
    pub meshes: Vec<Mesh>,
    pub skins: Vec<Skin>,
    pub animations: Vec<Animation>,
    /// Root nodes of the default scene (all parentless nodes when the file has no scene).
    pub scene_roots: Vec<usize>,
    /// `asset.generator`, for import reports.
    pub generator: String,
    buffers: Vec<Vec<u8>>,
    views: Vec<BufferView>,
    accessors: Vec<Accessor>,
}

fn num(j: &Json, key: &str) -> Option<f64> {
    j.get(key).and_then(Json::num)
}

fn idx(j: &Json, key: &str) -> Result<Option<usize>, String> {
    match j.get(key) {
        None => Ok(None),
        Some(v) => match v.num() {
            Some(n) if n >= 0.0 && n.fract() == 0.0 && n < 1e9 => Ok(Some(n as usize)),
            _ => Err(format!("'{key}' must be a non-negative integer index")),
        },
    }
}

fn name_of(j: &Json) -> String {
    j.get("name").and_then(Json::str).unwrap_or("").to_string()
}

fn floats<const N: usize>(j: &Json, key: &str, default: [f32; N]) -> Result<[f32; N], String> {
    let Some(v) = j.get(key) else {
        return Ok(default);
    };
    let a = v.arr();
    if a.len() != N {
        return Err(format!("'{key}' must have {N} numbers"));
    }
    let mut out = default;
    for (o, x) in out.iter_mut().zip(a) {
        let f = x.num().ok_or_else(|| format!("'{key}' must hold numbers"))? as f32;
        if !f.is_finite() {
            return Err(format!("'{key}' holds a non-finite number"));
        }
        *o = f;
    }
    Ok(out)
}

/// Standard base64 (RFC 4648, padding optional, whitespace ignored).
pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return Err(format!("invalid base64 character '{}'", c as char)),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

/// Column-major 4x4 matrix → translation, rotation `[x, y, z, w]`, scale (sign of a negative
/// determinant goes into the X scale).
pub fn decompose(m: &[f32; 16]) -> ([f32; 3], [f32; 4], [f32; 3]) {
    let col = |c: usize| [m[c * 4], m[c * 4 + 1], m[c * 4 + 2]];
    let len = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let (c0, c1, c2) = (col(0), col(1), col(2));
    let det = c0[0] * (c1[1] * c2[2] - c1[2] * c2[1]) - c1[0] * (c0[1] * c2[2] - c0[2] * c2[1])
        + c2[0] * (c0[1] * c1[2] - c0[2] * c1[1]);
    let mut s = [len(c0), len(c1), len(c2)];
    if det < 0.0 {
        s[0] = -s[0];
    }
    let n = |v: [f32; 3], l: f32| if l.abs() > 1e-12 { [v[0] / l, v[1] / l, v[2] / l] } else { [0.0; 3] };
    let r = [n(c0, s[0]), n(c1, s[1]), n(c2, s[2])];
    // Rotation matrix (columns r[0..3]) → quaternion.
    let (m00, m11, m22) = (r[0][0], r[1][1], r[2][2]);
    let tr = m00 + m11 + m22;
    let q = if tr > 0.0 {
        let k = (tr + 1.0).sqrt() * 2.0;
        [(r[1][2] - r[2][1]) / k, (r[2][0] - r[0][2]) / k, (r[0][1] - r[1][0]) / k, 0.25 * k]
    } else if m00 > m11 && m00 > m22 {
        let k = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
        [0.25 * k, (r[1][0] + r[0][1]) / k, (r[2][0] + r[0][2]) / k, (r[1][2] - r[2][1]) / k]
    } else if m11 > m22 {
        let k = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
        [(r[1][0] + r[0][1]) / k, 0.25 * k, (r[2][1] + r[1][2]) / k, (r[2][0] - r[0][2]) / k]
    } else {
        let k = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
        [(r[2][0] + r[0][2]) / k, (r[2][1] + r[1][2]) / k, 0.25 * k, (r[0][1] - r[1][0]) / k]
    };
    let ql = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt().max(1e-12);
    ([m[12], m[13], m[14]], [q[0] / ql, q[1] / ql, q[2] / ql, q[3] / ql], s)
}

/// Column-major matrix of translation, rotation `[x, y, z, w]` and scale.
pub fn compose(t: [f32; 3], q: [f32; 4], s: [f32; 3]) -> [f32; 16] {
    let [x, y, z, w] = q;
    let (xx, yy, zz, xy, xz, yz, wx, wy, wz) = (x * x, y * y, z * z, x * y, x * z, y * z, w * x, w * y, w * z);
    [
        (1.0 - 2.0 * (yy + zz)) * s[0],
        2.0 * (xy + wz) * s[0],
        2.0 * (xz - wy) * s[0],
        0.0,
        2.0 * (xy - wz) * s[1],
        (1.0 - 2.0 * (xx + zz)) * s[1],
        2.0 * (yz + wx) * s[1],
        0.0,
        2.0 * (xz + wy) * s[2],
        2.0 * (yz - wx) * s[2],
        (1.0 - 2.0 * (xx + yy)) * s[2],
        0.0,
        t[0],
        t[1],
        t[2],
        1.0,
    ]
}

/// Column-major `a * b`.
pub fn mat_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut o = [0.0f32; 16];
    for c in 0..4 {
        for r in 0..4 {
            o[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    o
}

/// Inverse of an affine column-major matrix (rotation/scale + translation).
pub fn affine_inverse(m: &[f32; 16]) -> [f32; 16] {
    let a = |r: usize, c: usize| m[c * 4 + r];
    let det = a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1)) - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
        + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
    let inv_det = if det.abs() > 1e-20 { 1.0 / det } else { 0.0 };
    let mut i3 = [[0.0f32; 3]; 3];
    i3[0][0] = (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1)) * inv_det;
    i3[0][1] = (a(0, 2) * a(2, 1) - a(0, 1) * a(2, 2)) * inv_det;
    i3[0][2] = (a(0, 1) * a(1, 2) - a(0, 2) * a(1, 1)) * inv_det;
    i3[1][0] = (a(1, 2) * a(2, 0) - a(1, 0) * a(2, 2)) * inv_det;
    i3[1][1] = (a(0, 0) * a(2, 2) - a(0, 2) * a(2, 0)) * inv_det;
    i3[1][2] = (a(0, 2) * a(1, 0) - a(0, 0) * a(1, 2)) * inv_det;
    i3[2][0] = (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0)) * inv_det;
    i3[2][1] = (a(0, 1) * a(2, 0) - a(0, 0) * a(2, 1)) * inv_det;
    i3[2][2] = (a(0, 0) * a(1, 1) - a(0, 1) * a(1, 0)) * inv_det;
    let t = [m[12], m[13], m[14]];
    let mut o = [0.0f32; 16];
    for r in 0..3 {
        for c in 0..3 {
            o[c * 4 + r] = i3[r][c];
        }
        o[12 + r] = -(i3[r][0] * t[0] + i3[r][1] * t[1] + i3[r][2] * t[2]);
    }
    o[15] = 1.0;
    o
}

/// Transforms point `p` by column-major `m`.
pub fn transform_point(m: &[f32; 16], p: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r])
}

fn safe_relative(uri: &str) -> bool {
    !uri.is_empty()
        && !uri.contains("..")
        && !uri.starts_with('/')
        && !uri.starts_with('\\')
        && !uri.contains(':')
        && !uri.contains('\0')
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(hex) = b.get(i + 1..i + 3)
            && let Ok(v) = u8::from_str_radix(std::str::from_utf8(hex).unwrap_or("zz"), 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Gltf {
    /// Loads a `.gltf` or `.glb` file (external buffers resolved next to it).
    pub fn load(path: &Path) -> Result<Self, String> {
        let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if meta.len() as usize > MAX_INPUT_BYTES {
            return Err(format!("{} is larger than {} MiB", path.display(), MAX_INPUT_BYTES >> 20));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        Self::parse(&bytes, path.parent()).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Parses glTF bytes (GLB container or JSON text); `base_dir` resolves external URIs
    /// (`None` = external buffers are an error).
    pub fn parse(bytes: &[u8], base_dir: Option<&Path>) -> Result<Self, String> {
        if bytes.starts_with(b"glTF") {
            return Self::parse_glb(bytes, base_dir);
        }
        let text =
            std::str::from_utf8(bytes).map_err(|_| "not a glTF file (neither GLB nor UTF-8 JSON)".to_string())?;
        Self::parse_json(text.trim_start_matches('\u{feff}'), None, base_dir)
    }

    fn parse_glb(bytes: &[u8], base_dir: Option<&Path>) -> Result<Self, String> {
        let u32_at = |o: usize| -> Result<u32, String> {
            bytes
                .get(o..o + 4)
                .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .ok_or_else(|| "GLB truncated".to_string())
        };
        let version = u32_at(4)?;
        if version != 2 {
            return Err(format!("GLB container version {version} is not supported (glTF 2.0 only)"));
        }
        let total = (u32_at(8)? as usize).min(bytes.len());
        let mut pos = 12;
        let (mut json, mut bin) = (None, None);
        while pos + 8 <= total {
            let len = u32_at(pos)? as usize;
            let kind = u32_at(pos + 4)?;
            let start = pos + 8;
            let end = start.checked_add(len).filter(|&e| e <= total).ok_or("GLB chunk runs past the file end")?;
            match kind {
                0x4E4F_534A if json.is_none() => {
                    json = Some(std::str::from_utf8(&bytes[start..end]).map_err(|_| "GLB JSON chunk is not UTF-8")?)
                }
                0x004E_4942 if bin.is_none() => bin = Some(bytes[start..end].to_vec()),
                _ => {}
            }
            pos = end + ((4 - len % 4) % 4);
        }
        let json = json.ok_or("GLB has no JSON chunk")?;
        Self::parse_json(json.trim_end_matches([' ', '\0']), bin, base_dir)
    }

    fn parse_json(text: &str, glb_bin: Option<Vec<u8>>, base_dir: Option<&Path>) -> Result<Self, String> {
        let j = Json::parse(text).map_err(|e| format!("invalid glTF JSON: {e}"))?;
        let asset = j.get("asset").ok_or("missing 'asset' (not a glTF 2.0 file)")?;
        let version = asset.get("version").and_then(Json::str).unwrap_or("");
        if !version.starts_with("2.") {
            return Err(format!("glTF version '{version}' is not supported (export glTF 2.0)"));
        }
        if let Some(req) = j.get("extensionsRequired")
            && !req.arr().is_empty()
        {
            let names: Vec<&str> = req.arr().iter().filter_map(Json::str).collect();
            return Err(format!(
                "required glTF extensions are not supported: {} (turn off Draco / mesh compression / KHR texture transforms in the exporter)",
                names.join(", ")
            ));
        }
        let generator = asset.get("generator").and_then(Json::str).unwrap_or("").to_string();

        let mut glb_bin = glb_bin;
        let mut buffers = Vec::new();
        for (i, b) in j.get("buffers").map(Json::arr).unwrap_or(&[]).iter().enumerate() {
            let len = num(b, "byteLength").ok_or_else(|| format!("buffer {i} has no byteLength"))? as usize;
            if len > MAX_INPUT_BYTES {
                return Err(format!("buffer {i} is larger than {} MiB", MAX_INPUT_BYTES >> 20));
            }
            let data = match b.get("uri").and_then(Json::str) {
                None => glb_bin.take().ok_or_else(|| format!("buffer {i} has no uri and there is no GLB BIN chunk"))?,
                Some(uri) if uri.starts_with("data:") => {
                    let (_, payload) = uri
                        .split_once(";base64,")
                        .ok_or_else(|| format!("buffer {i}: only base64 data URIs are supported"))?;
                    base64_decode(payload).map_err(|e| format!("buffer {i}: {e}"))?
                }
                Some(uri) => {
                    let rel = percent_decode(uri);
                    if !safe_relative(&rel) {
                        return Err(format!("buffer {i}: uri '{uri}' must be a relative path next to the glTF file"));
                    }
                    let dir = base_dir.ok_or_else(|| format!("buffer {i}: external uri '{uri}' needs a file path"))?;
                    std::fs::read(dir.join(&rel)).map_err(|e| format!("buffer {i}: cannot read '{rel}': {e}"))?
                }
            };
            if data.len() < len {
                return Err(format!("buffer {i} holds {} bytes, byteLength says {len}", data.len()));
            }
            buffers.push(data);
        }

        let mut views = Vec::new();
        for (i, v) in j.get("bufferViews").map(Json::arr).unwrap_or(&[]).iter().enumerate() {
            let buffer = idx(v, "buffer")?.ok_or_else(|| format!("bufferView {i} has no buffer"))?;
            let offset = num(v, "byteOffset").unwrap_or(0.0) as usize;
            let length = num(v, "byteLength").ok_or_else(|| format!("bufferView {i} has no byteLength"))? as usize;
            let stride = num(v, "byteStride").map(|s| s as usize);
            let blen =
                buffers.get(buffer).map(Vec::len).ok_or_else(|| format!("bufferView {i}: buffer {buffer} missing"))?;
            if offset.checked_add(length).is_none_or(|e| e > blen) {
                return Err(format!("bufferView {i} runs past the end of buffer {buffer}"));
            }
            if stride.is_some_and(|s| !(4..=252).contains(&s)) {
                return Err(format!("bufferView {i} has an invalid byteStride"));
            }
            views.push(BufferView { buffer, offset, length, stride });
        }

        let mut accessors = Vec::new();
        for (i, a) in j.get("accessors").map(Json::arr).unwrap_or(&[]).iter().enumerate() {
            if a.get("sparse").is_some() {
                return Err(format!(
                    "accessor {i} is sparse; sparse accessors are not supported (apply shape keys / disable sparse export)"
                ));
            }
            let components = match a.get("type").and_then(Json::str).unwrap_or("") {
                "SCALAR" => 1,
                "VEC2" => 2,
                "VEC3" => 3,
                "VEC4" => 4,
                "MAT2" => 4,
                "MAT3" => 9,
                "MAT4" => 16,
                t => return Err(format!("accessor {i} has unknown type '{t}'")),
            };
            let component_type = num(a, "componentType").unwrap_or(0.0) as u32;
            if !matches!(component_type, 5120 | 5121 | 5122 | 5123 | 5125 | 5126) {
                return Err(format!("accessor {i} has unknown componentType {component_type}"));
            }
            accessors.push(Accessor {
                view: idx(a, "bufferView")?,
                offset: num(a, "byteOffset").unwrap_or(0.0) as usize,
                component_type,
                normalized: matches!(a.get("normalized"), Some(Json::Bool(true))),
                count: num(a, "count").ok_or_else(|| format!("accessor {i} has no count"))? as usize,
                components,
            });
        }

        let mut nodes = Vec::new();
        for (i, n) in j.get("nodes").map(Json::arr).unwrap_or(&[]).iter().enumerate() {
            let (mut translation, mut rotation, mut scale) = (
                floats(n, "translation", [0.0; 3])?,
                floats(n, "rotation", [0.0, 0.0, 0.0, 1.0])?,
                floats(n, "scale", [1.0; 3])?,
            );
            if n.get("matrix").is_some() {
                let m = floats::<16>(n, "matrix", [0.0; 16])?;
                (translation, rotation, scale) = decompose(&m);
            }
            let children = n
                .get("children")
                .map(Json::arr)
                .unwrap_or(&[])
                .iter()
                .map(|c| {
                    c.num()
                        .filter(|v| *v >= 0.0)
                        .map(|v| v as usize)
                        .ok_or_else(|| format!("node {i}: bad child index"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            nodes.push(Node {
                name: name_of(n),
                children,
                mesh: idx(n, "mesh")?,
                skin: idx(n, "skin")?,
                translation,
                rotation,
                scale,
            });
        }
        let node_count = nodes.len();
        let mut parent = vec![None; node_count];
        for (i, n) in nodes.iter().enumerate() {
            for &c in &n.children {
                if c >= node_count {
                    return Err(format!("node {i} has child {c} which does not exist"));
                }
                if parent[c].replace(i).is_some() {
                    return Err(format!("node {c} has two parents"));
                }
            }
        }
        // Cycle check: walk up from every node at most `node_count` steps.
        for start in 0..node_count {
            let (mut at, mut steps) = (start, 0);
            while let Some(p) = parent[at] {
                at = p;
                steps += 1;
                if steps > node_count {
                    return Err("the node hierarchy contains a cycle".into());
                }
            }
        }

        let mut meshes = Vec::new();
        for (i, m) in j.get("meshes").map(Json::arr).unwrap_or(&[]).iter().enumerate() {
            let mut primitives = Vec::new();
            for p in m.get("primitives").map(Json::arr).unwrap_or(&[]) {
                let mut attributes = Vec::new();
                if let Some(Json::Obj(kv)) = p.get("attributes") {
                    for (k, v) in kv {
                        let a = v.num().filter(|x| *x >= 0.0).ok_or_else(|| format!("mesh {i}: bad attribute {k}"))?
                            as usize;
                        attributes.push((k.clone(), a));
                    }
                }
                primitives.push(Primitive {
                    attributes,
                    indices: idx(p, "indices")?,
                    mode: num(p, "mode").unwrap_or(4.0) as u32,
                    material: idx(p, "material")?,
                });
            }
            meshes.push(Mesh { name: name_of(m), primitives });
        }

        let mut skins = Vec::new();
        for (i, s) in j.get("skins").map(Json::arr).unwrap_or(&[]).iter().enumerate() {
            let joints = s
                .get("joints")
                .map(Json::arr)
                .unwrap_or(&[])
                .iter()
                .map(|v| v.num().filter(|x| *x >= 0.0 && (*x as usize) < node_count).map(|x| x as usize))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| format!("skin {i} references a joint node that does not exist"))?;
            skins.push(Skin { name: name_of(s), joints, inverse_bind_matrices: idx(s, "inverseBindMatrices")? });
        }

        let mut animations = Vec::new();
        for (i, a) in j.get("animations").map(Json::arr).unwrap_or(&[]).iter().enumerate() {
            let mut samplers = Vec::new();
            for s in a.get("samplers").map(Json::arr).unwrap_or(&[]) {
                let interpolation = match s.get("interpolation").and_then(Json::str).unwrap_or("LINEAR") {
                    "LINEAR" => Interpolation::Linear,
                    "STEP" => Interpolation::Step,
                    "CUBICSPLINE" => Interpolation::CubicSpline,
                    other => return Err(format!("animation {i}: unknown interpolation '{other}'")),
                };
                samplers.push(AnimSampler {
                    input: idx(s, "input")?.ok_or_else(|| format!("animation {i}: sampler without input"))?,
                    output: idx(s, "output")?.ok_or_else(|| format!("animation {i}: sampler without output"))?,
                    interpolation,
                });
            }
            let mut channels = Vec::new();
            for c in a.get("channels").map(Json::arr).unwrap_or(&[]) {
                let target = c.get("target").ok_or_else(|| format!("animation {i}: channel without target"))?;
                let Some(node) = idx(target, "node")? else {
                    continue; // targets an extension; ignored
                };
                let path = match target.get("path").and_then(Json::str).unwrap_or("") {
                    "translation" => ChannelPath::Translation,
                    "rotation" => ChannelPath::Rotation,
                    "scale" => ChannelPath::Scale,
                    "weights" => ChannelPath::Weights,
                    other => return Err(format!("animation {i}: unknown channel path '{other}'")),
                };
                let sampler = idx(c, "sampler")?.ok_or_else(|| format!("animation {i}: channel without sampler"))?;
                if sampler >= samplers.len() || node >= node_count {
                    return Err(format!("animation {i}: channel references a missing sampler or node"));
                }
                channels.push(Channel { sampler, node, path });
            }
            animations.push(Animation { name: name_of(a), channels, samplers });
        }

        let scene_index = idx(&j, "scene")?.unwrap_or(0);
        let scene_roots = match j.get("scenes").map(Json::arr).and_then(|s| s.get(scene_index)) {
            Some(s) => s
                .get("nodes")
                .map(Json::arr)
                .unwrap_or(&[])
                .iter()
                .filter_map(|n| n.num().map(|v| v as usize))
                .collect(),
            None => (0..node_count).filter(|&n| parent[n].is_none()).collect(),
        };

        let g = Self { nodes, meshes, skins, animations, scene_roots, generator, buffers, views, accessors };
        g.check_indices()?;
        Ok(g)
    }

    fn check_indices(&self) -> Result<(), String> {
        let na = self.accessors.len();
        for (i, n) in self.nodes.iter().enumerate() {
            if n.mesh.is_some_and(|m| m >= self.meshes.len()) || n.skin.is_some_and(|s| s >= self.skins.len()) {
                return Err(format!("node {i} references a missing mesh or skin"));
            }
        }
        for m in &self.meshes {
            for p in &m.primitives {
                if p.attributes.iter().any(|(_, a)| *a >= na) || p.indices.is_some_and(|a| a >= na) {
                    return Err(format!("mesh '{}' references a missing accessor", m.name));
                }
            }
        }
        for s in &self.skins {
            if s.inverse_bind_matrices.is_some_and(|a| a >= na) {
                return Err(format!("skin '{}' references a missing accessor", s.name));
            }
        }
        for a in &self.animations {
            if a.samplers.iter().any(|s| s.input >= na || s.output >= na) {
                return Err(format!("animation '{}' references a missing accessor", a.name));
            }
        }
        for (i, a) in self.accessors.iter().enumerate() {
            let Some(v) = a.view else { continue };
            let view = self.views.get(v).ok_or_else(|| format!("accessor {i} references a missing bufferView"))?;
            let comp = match a.component_type {
                5120 | 5121 => 1,
                5122 | 5123 => 2,
                _ => 4,
            };
            let elem = comp * a.components;
            let stride = view.stride.unwrap_or(elem);
            if a.count > 0
                && a.count
                    .checked_sub(1)
                    .and_then(|n| n.checked_mul(stride))
                    .and_then(|n| n.checked_add(a.offset + elem))
                    .is_none_or(|need| need > view.length)
            {
                return Err(format!("accessor {i} runs past the end of its bufferView"));
            }
        }
        Ok(())
    }

    /// Parent of every node (`None` for roots).
    pub fn parents(&self) -> Vec<Option<usize>> {
        let mut parent = vec![None; self.nodes.len()];
        for (i, n) in self.nodes.iter().enumerate() {
            for &c in &n.children {
                parent[c] = Some(i);
            }
        }
        parent
    }

    /// World (scene-space) matrix of every node for the given local TRS overrides.
    pub fn world_matrices_with(&self, local: &[([f32; 3], [f32; 4], [f32; 3])]) -> Vec<[f32; 16]> {
        let parent = self.parents();
        let mut world: Vec<Option<[f32; 16]>> = vec![None; self.nodes.len()];
        fn resolve(
            i: usize,
            parent: &[Option<usize>],
            local: &[([f32; 3], [f32; 4], [f32; 3])],
            world: &mut [Option<[f32; 16]>],
        ) -> [f32; 16] {
            if let Some(m) = world[i] {
                return m;
            }
            let (t, r, s) = local[i];
            let l = compose(t, r, s);
            let m = match parent[i] {
                Some(p) => mat_mul(&resolve(p, parent, local, world), &l),
                None => l,
            };
            world[i] = Some(m);
            m
        }
        (0..self.nodes.len()).map(|i| resolve(i, &parent, local, &mut world)).collect()
    }

    /// Rest-pose local TRS of every node.
    pub fn rest_locals(&self) -> Vec<([f32; 3], [f32; 4], [f32; 3])> {
        self.nodes.iter().map(|n| (n.translation, n.rotation, n.scale)).collect()
    }

    /// Reads accessor `a` as floats (normalized integers mapped to `[0, 1]` / `[-1, 1]`),
    /// `count * components` values.
    pub fn read_floats(&self, a: usize) -> Result<Vec<f32>, String> {
        self.read_components(a, true)
    }

    /// Reads an integer accessor (indices, joints) as `u32`.
    pub fn read_uints(&self, a: usize) -> Result<Vec<u32>, String> {
        let acc = self.accessors.get(a).ok_or_else(|| format!("accessor {a} missing"))?;
        if acc.component_type == 5126 {
            return Err(format!("accessor {a} holds floats where integers are required"));
        }
        Ok(self.read_components(a, false)?.into_iter().map(|v| v as u32).collect())
    }

    fn read_components(&self, a: usize, normalize: bool) -> Result<Vec<f32>, String> {
        let acc = self.accessors.get(a).ok_or_else(|| format!("accessor {a} missing"))?;
        let comp_size = match acc.component_type {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            _ => 4,
        };
        let total =
            acc.count.checked_mul(acc.components).filter(|&t| t <= MAX_INPUT_BYTES / 4).ok_or("accessor too large")?;
        let Some(view_i) = acc.view else {
            return Ok(vec![0.0; total]); // glTF: no bufferView = all zeros
        };
        let view = &self.views[view_i];
        let elem = comp_size * acc.components;
        let stride = view.stride.unwrap_or(elem);
        if acc.count > 0 {
            let need = acc.offset + stride * (acc.count - 1) + elem;
            if need > view.length {
                return Err(format!("accessor {a} runs past the end of its bufferView"));
            }
        }
        let buf = &self.buffers[view.buffer][view.offset..view.offset + view.length];
        let mut out = Vec::with_capacity(total);
        for e in 0..acc.count {
            let base = acc.offset + e * stride;
            for c in 0..acc.components {
                let o = base + c * comp_size;
                let b = &buf[o..o + comp_size];
                let v = match acc.component_type {
                    5120 => {
                        let x = f32::from(b[0] as i8);
                        if normalize && acc.normalized { (x / 127.0).max(-1.0) } else { x }
                    }
                    5121 => {
                        let x = f32::from(b[0]);
                        if normalize && acc.normalized { x / 255.0 } else { x }
                    }
                    5122 => {
                        let x = f32::from(i16::from_le_bytes([b[0], b[1]]));
                        if normalize && acc.normalized { (x / 32767.0).max(-1.0) } else { x }
                    }
                    5123 => {
                        let x = f32::from(u16::from_le_bytes([b[0], b[1]]));
                        if normalize && acc.normalized { x / 65535.0 } else { x }
                    }
                    5125 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32,
                    _ => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                };
                out.push(v);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a minimal `.gltf` JSON with one embedded buffer from `(bytes, json-fragment)` parts.
    pub(crate) fn embed(buffer: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in buffer.chunks(3) {
            let n = (u32::from(c[0]) << 16)
                | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
                | u32::from(*c.get(2).unwrap_or(&0));
            s.push(T[(n >> 18) as usize & 63] as char);
            s.push(T[(n >> 12) as usize & 63] as char);
            s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
            s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
        format!("data:application/octet-stream;base64,{s}")
    }

    fn triangle_gltf() -> String {
        let mut buf = Vec::new();
        for p in [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
            for v in p {
                buf.extend_from_slice(&v.to_le_bytes());
            }
        }
        for i in [0u16, 1, 2, 0] {
            buf.extend_from_slice(&i.to_le_bytes());
        }
        format!(
            r#"{{"asset":{{"version":"2.0","generator":"test"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"name":"tri","mesh":0,"translation":[1,2,3]}}],
            "meshes":[{{"name":"m","primitives":[{{"attributes":{{"POSITION":0}},"indices":1}}]}}],
            "buffers":[{{"byteLength":{},"uri":"{}"}}],
            "bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":6}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},
                         {{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}}]}}"#,
            buf.len(),
            embed(&buf)
        )
    }

    #[test]
    fn parses_embedded_gltf_and_glb_identically() {
        let text = triangle_gltf();
        let g = Gltf::parse(text.as_bytes(), None).unwrap();
        assert_eq!(g.nodes[0].translation, [1.0, 2.0, 3.0]);
        assert_eq!(g.read_floats(0).unwrap()[3..6], [1.0, 0.0, 0.0]);
        assert_eq!(g.read_uints(1).unwrap(), vec![0, 1, 2]);
        assert_eq!(g.scene_roots, vec![0]);
        // The same document as a GLB with the buffer in the BIN chunk.
        let raw = Gltf::parse(text.as_bytes(), None).unwrap().buffers[0].clone();
        let json = text.replace(&format!(",\"uri\":\"{}\"", embed(&raw)), "");
        let mut jb = json.into_bytes();
        while !jb.len().is_multiple_of(4) {
            jb.push(b' ');
        }
        let mut bin = raw.clone();
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let mut glb = b"glTF".to_vec();
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&((12 + 8 + jb.len() + 8 + bin.len()) as u32).to_le_bytes());
        glb.extend_from_slice(&(jb.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"JSON");
        glb.extend_from_slice(&jb);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(b"BIN\0");
        glb.extend_from_slice(&bin);
        let g2 = Gltf::parse(&glb, None).unwrap();
        assert_eq!(g2.read_floats(0).unwrap(), g.read_floats(0).unwrap());
        assert_eq!(g2.nodes, g.nodes);
    }

    #[test]
    fn rejects_bad_files_with_clear_errors() {
        let ok = triangle_gltf();
        let e = |s: &str| Gltf::parse(s.as_bytes(), None).unwrap_err();
        assert!(e(&ok.replace("\"2.0\"", "\"1.0\"")).contains("version"));
        assert!(
            e(&ok.replace("\"asset\"", "\"extensionsRequired\":[\"KHR_draco_mesh_compression\"],\"asset\""))
                .contains("Draco")
        );
        assert!(
            e(&ok.replace("\"count\":3,\"type\":\"VEC3\"", "\"count\":9,\"type\":\"VEC3\"")).contains("past the end")
        );
        assert!(e(&ok.replace("\"mesh\":0", "\"mesh\":7")).contains("missing mesh"));
        assert!(e(&ok.replace("\"translation\":[1,2,3]", "\"children\":[0]")).contains("cycle"));
        assert!(Gltf::parse(b"glTF\x01\0\0\0", None).unwrap_err().contains("version"));
        assert!(
            e("{\"asset\":{\"version\":\"2.0\"},\"buffers\":[{\"byteLength\":4,\"uri\":\"../x.bin\"}]}")
                .contains("relative")
        );
    }

    #[test]
    fn decompose_inverts_compose() {
        let q = {
            let (s, c) = (0.3f32.sin(), 0.3f32.cos());
            [0.0, s, 0.0, c]
        };
        let m = compose([1.0, -2.0, 0.5], q, [2.0, 2.0, 2.0]);
        let (t, r, s) = decompose(&m);
        assert!((t[1] + 2.0).abs() < 1e-5 && (s[0] - 2.0).abs() < 1e-5);
        assert!((r[1] - q[1]).abs() < 1e-5 && (r[3] - q[3]).abs() < 1e-5);
        let inv = affine_inverse(&m);
        let id = mat_mul(&m, &inv);
        for (k, v) in id.iter().enumerate() {
            let want = if k % 5 == 0 { 1.0 } else { 0.0 };
            assert!((v - want).abs() < 1e-5, "{k}: {v}");
        }
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
    }
}
