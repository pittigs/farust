//! Phase 11 clean-room Supreme Commander `.sca` (v5) skeletal animation parser,
//! keyframe SLERP sampler, and hierarchical GPU skinning matrix builder.

use crate::scm::ScmMesh;

const MAGIC: &[u8; 4] = b"ANIM";
const HEADER_SIZE: usize = 36;
const BONE_POSE_SIZE: usize = 28;

/// Local bone translation and orientation quaternion `[w, x, y, z]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaBonePose {
    pub position: [f32; 3],
    pub rotation_wxyz: [f32; 4],
}

impl Default for ScaBonePose {
    fn default() -> Self {
        Self { position: [0.0, 0.0, 0.0], rotation_wxyz: [1.0, 0.0, 0.0, 0.0] }
    }
}

/// Single keyframe in an `.sca` animation.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ScaFrame {
    pub time: f32,
    pub flags: u32,
    pub bones: Vec<ScaBonePose>,
}

/// Parsed `.sca` v5 skeletal animation.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ScaAnimation {
    pub version: u32,
    pub duration: f32,
    pub bone_names: Vec<String>,
    pub parent_links: Vec<i32>,
    pub root_delta: ScaBonePose,
    pub frames: Vec<ScaFrame>,
}

/// Borrowed skeleton bone descriptor decoupled from mesh normalization so `.sca`
/// poses can be retargeted onto any skeleton.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct SkinBoneRef<'a> {
    pub name: &'a str,
    pub parent_index: i32,
    pub position: [f32; 3],
    pub rotation_wxyz: [f32; 4],
    pub inv_bind_pose: [f32; 16],
}

#[inline]
fn read_u32(data: &[u8], off: usize) -> Result<u32, String> {
    let bytes: [u8; 4] = data
        .get(off..off + 4)
        .ok_or_else(|| format!("SCA truncated reading u32 at {off}"))?
        .try_into()
        .map_err(|_| format!("SCA slice error at {off}"))?;
    Ok(u32::from_le_bytes(bytes))
}

#[inline]
fn read_i32(data: &[u8], off: usize) -> Result<i32, String> {
    let bytes: [u8; 4] = data
        .get(off..off + 4)
        .ok_or_else(|| format!("SCA truncated reading i32 at {off}"))?
        .try_into()
        .map_err(|_| format!("SCA slice error at {off}"))?;
    Ok(i32::from_le_bytes(bytes))
}

#[inline]
fn read_f32(data: &[u8], off: usize) -> Result<f32, String> {
    Ok(f32::from_bits(read_u32(data, off)?))
}

fn read_pose(data: &[u8], off: usize) -> Result<ScaBonePose, String> {
    Ok(ScaBonePose {
        position: [read_f32(data, off)?, read_f32(data, off + 4)?, read_f32(data, off + 8)?],
        rotation_wxyz: [
            read_f32(data, off + 12)?,
            read_f32(data, off + 16)?,
            read_f32(data, off + 20)?,
            read_f32(data, off + 24)?,
        ],
    })
}

impl ScaAnimation {
    /// Parses a Supreme Commander `.sca` skeletal animation binary payload.
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() < HEADER_SIZE {
            return Err(format!("SCA too short: expected >= {HEADER_SIZE} bytes, got {}", data.len()));
        }
        if &data[0..4] != MAGIC {
            return Err(format!("invalid SCA magic: {:?}", &data[0..4]));
        }
        let version = read_u32(data, 4)?;
        if version != 5 {
            return Err(format!("unsupported SCA version {version} (expected 5)"));
        }
        let num_frames = read_u32(data, 8)? as usize;
        // Corrupt durations (NaN/inf/negative) would make `clamp(0.0, duration)` panic downstream.
        let duration = read_f32(data, 12)?;
        let duration = if duration.is_finite() && duration >= 0.0 { duration } else { 0.0 };
        let num_bones = read_u32(data, 16)? as usize;
        let names_off = read_u32(data, 20)? as usize;
        let links_off = read_u32(data, 24)? as usize;
        let anim_off = read_u32(data, 28)? as usize;
        let frame_size = read_u32(data, 32)? as usize;

        if names_off > links_off || links_off > data.len() || anim_off > data.len() {
            return Err("invalid SCA section offsets".to_string());
        }
        let min_frame_size = 8usize
            .checked_add(num_bones.checked_mul(BONE_POSE_SIZE).ok_or_else(|| "SCA bone count overflow".to_string())?)
            .ok_or_else(|| "SCA frame size overflow".to_string())?;
        if frame_size < min_frame_size {
            return Err(format!("invalid SCA frame_size {frame_size} < {min_frame_size}"));
        }

        // Every bone needs a 4-byte parent link inside the file: bounds `num_bones` by the input
        // size before anything is allocated per bone.
        if num_bones.checked_mul(4).and_then(|b| b.checked_add(links_off)).is_none_or(|end| end > data.len()) {
            return Err("SCA links section truncated".to_string());
        }

        // Parse NUL-terminated bone names in names_off..links_off
        let names_slice = &data[names_off..links_off];
        let mut bone_names = Vec::with_capacity(num_bones);
        let mut cursor = 0usize;
        for _ in 0..num_bones {
            if cursor >= names_slice.len() {
                bone_names.push(String::new());
                continue;
            }
            let rel_end = names_slice[cursor..].iter().position(|&b| b == 0).unwrap_or(names_slice.len() - cursor);
            let s: String = names_slice[cursor..cursor + rel_end].iter().map(|&b| char::from(b)).collect();
            bone_names.push(s);
            cursor += rel_end + 1;
        }

        let links_bytes = num_bones.checked_mul(4).ok_or_else(|| "SCA links overflow".to_string())?;
        if links_off + links_bytes > data.len() {
            return Err("SCA links section truncated".to_string());
        }
        let mut parent_links = Vec::with_capacity(num_bones);
        for i in 0..num_bones {
            parent_links.push(read_i32(data, links_off + i * 4)?);
        }

        if anim_off + BONE_POSE_SIZE > data.len() {
            return Err("SCA root delta truncated".to_string());
        }
        let root_delta = read_pose(data, anim_off)?;

        let frames_start = anim_off + BONE_POSE_SIZE;
        let total_frame_bytes =
            num_frames.checked_mul(frame_size).ok_or_else(|| "SCA frames size overflow".to_string())?;
        if frames_start + total_frame_bytes > data.len() {
            return Err("SCA frames data truncated".to_string());
        }

        let mut frames = Vec::with_capacity(num_frames);
        for fi in 0..num_frames {
            let base = frames_start + fi * frame_size;
            let time = read_f32(data, base)?;
            let flags = read_u32(data, base + 4)?;
            let mut bones = Vec::with_capacity(num_bones);
            for bi in 0..num_bones {
                bones.push(read_pose(data, base + 8 + bi * BONE_POSE_SIZE)?);
            }
            frames.push(ScaFrame { time, flags, bones });
        }

        Ok(Self { version, duration, bone_names, parent_links, root_delta, frames })
    }

    #[allow(dead_code)]
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    #[allow(dead_code)]
    pub fn bone_count(&self) -> usize {
        self.bone_names.len()
    }

    /// Samples local bone poses at `time_sec` using linear position interpolation and shortest-arc SLERP.
    #[allow(dead_code)]
    pub fn sample_local(&self, time_sec: f32, looping: bool) -> Vec<ScaBonePose> {
        let mut out = Vec::new();
        self.sample_local_into(time_sec, looping, &mut out);
        out
    }

    /// Phase 74: [`Self::sample_local`] into a reused vector (`out` is replaced).
    pub fn sample_local_into(&self, time_sec: f32, looping: bool, out: &mut Vec<ScaBonePose>) {
        out.clear();
        let nbones = self.bone_names.len();
        if self.frames.is_empty() {
            out.resize(nbones, ScaBonePose::default());
            return;
        }
        if self.frames.len() == 1 || self.duration <= 1e-6 {
            out.extend_from_slice(&self.frames[0].bones);
            return;
        }

        let t = if looping {
            let m = time_sec.rem_euclid(self.duration);
            if m.is_finite() { m } else { 0.0 }
        } else {
            time_sec.clamp(0.0, self.duration)
        };

        let last = self.frames.len() - 1;
        let (f0_idx, f1_idx, alpha) = if t >= self.frames[last].time {
            (last, last, 0.0)
        } else {
            let mut idx0 = 0usize;
            for i in 0..last {
                if self.frames[i + 1].time >= t {
                    idx0 = i;
                    break;
                }
            }
            let idx1 = (idx0 + 1).min(last);
            let t0 = self.frames[idx0].time;
            let t1 = self.frames[idx1].time;
            let span = (t1 - t0).max(1e-6);
            (idx0, idx1, ((t - t0) / span).clamp(0.0, 1.0))
        };

        let f0 = &self.frames[f0_idx].bones;
        let f1 = &self.frames[f1_idx].bones;
        out.extend((0..nbones).map(|bi| {
            let p0 = f0.get(bi).copied().unwrap_or_default();
            let p1 = f1.get(bi).copied().unwrap_or(p0);
            ScaBonePose {
                position: [
                    p0.position[0] + (p1.position[0] - p0.position[0]) * alpha,
                    p0.position[1] + (p1.position[1] - p0.position[1]) * alpha,
                    p0.position[2] + (p1.position[2] - p0.position[2]) * alpha,
                ],
                rotation_wxyz: slerp_wxyz(p0.rotation_wxyz, p1.rotation_wxyz, alpha),
            }
        }));
    }

    /// Maps each target skeleton bone name to an optional index in this `.sca`'s bone table.
    #[allow(dead_code)]
    pub fn build_bone_remap(&self, target_bone_names: &[&str]) -> Vec<Option<usize>> {
        target_bone_names
            .iter()
            .map(|tname| self.bone_names.iter().position(|sname| sname.eq_ignore_ascii_case(tname)))
            .collect()
    }
}

#[inline]
pub fn normalize_wxyz(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n > 1e-6 { [q[0] / n, q[1] / n, q[2] / n, q[3] / n] } else { [1.0, 0.0, 0.0, 0.0] }
}

/// Shortest-arc spherical linear interpolation for quaternions ordered `[w, x, y, z]`.
pub fn slerp_wxyz(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let qa = normalize_wxyz(a);
    let mut qb = normalize_wxyz(b);
    let mut dot = qa[0] * qb[0] + qa[1] * qb[1] + qa[2] * qb[2] + qa[3] * qb[3];
    if dot < 0.0 {
        dot = -dot;
        qb = [-qb[0], -qb[1], -qb[2], -qb[3]];
    }
    if dot > 0.9995 {
        return normalize_wxyz([
            qa[0] + (qb[0] - qa[0]) * t,
            qa[1] + (qb[1] - qa[1]) * t,
            qa[2] + (qb[2] - qa[2]) * t,
            qa[3] + (qb[3] - qa[3]) * t,
        ]);
    }
    let theta_0 = dot.clamp(-1.0, 1.0).acos();
    let theta = theta_0 * t;
    let sin_theta = theta.sin();
    let sin_theta_0 = theta_0.sin();
    let s0 = theta.cos() - dot * sin_theta / sin_theta_0;
    let s1 = sin_theta / sin_theta_0;
    [s0 * qa[0] + s1 * qb[0], s0 * qa[1] + s1 * qb[1], s0 * qa[2] + s1 * qb[2], s0 * qa[3] + s1 * qb[3]]
}

#[inline]
pub fn mat4_identity() -> [[f32; 4]; 4] {
    [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]
}

/// Column-major 4x4 matrix multiply (`a * b`).
#[inline]
pub fn mat4_mul(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            out[c][r] = a[0][r] * b[c][0] + a[1][r] * b[c][1] + a[2][r] * b[c][2] + a[3][r] * b[c][3];
        }
    }
    out
}

/// Column-major 4x4 matrix for local translation `pos` and quaternion `[w, x, y, z]`.
pub fn mat4_from_trs_wxyz(pos: [f32; 3], rot_wxyz: [f32; 4]) -> [[f32; 4]; 4] {
    let [w, x, y, z] = normalize_wxyz(rot_wxyz);
    let xx = x * x;
    let yy = y * y;
    let zz = z * z;
    let xy = x * y;
    let xz = x * z;
    let yz = y * z;
    let wx = w * x;
    let wy = w * y;
    let wz = w * z;

    [
        [1.0 - 2.0 * (yy + zz), 2.0 * (xy + wz), 2.0 * (xz - wy), 0.0],
        [2.0 * (xy - wz), 1.0 - 2.0 * (xx + zz), 2.0 * (yz + wx), 0.0],
        [2.0 * (xz + wy), 2.0 * (yz - wx), 1.0 - 2.0 * (xx + yy), 0.0],
        [pos[0], pos[1], pos[2], 1.0],
    ]
}

#[inline]
pub fn mat4_rot_y(rad: f32) -> [[f32; 4]; 4] {
    let (s, c) = rad.sin_cos();
    [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [0.0, 0.0, 0.0, 1.0]]
}

#[inline]
pub fn mat4_rot_x(rad: f32) -> [[f32; 4]; 4] {
    let (s, c) = rad.sin_cos();
    [[1.0, 0.0, 0.0, 0.0], [0.0, c, s, 0.0], [0.0, -s, c, 0.0], [0.0, 0.0, 0.0, 1.0]]
}

#[inline]
pub fn mat4_rot_z(rad: f32) -> [[f32; 4]; 4] {
    let (s, c) = rad.sin_cos();
    [[c, s, 0.0, 0.0], [-s, c, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]
}

#[inline]
fn inv_bind_to_col_mat4(raw: &[f32; 16]) -> [[f32; 4]; 4] {
    // `.scm` stores inverse bind pose as 4 DX rows [r0, r1, r2, r3=(tx,ty,tz,1)].
    // Viewed as 4 WGSL columns, `v_col' = M_col * v_col` matches `v_row' = v_row * M_row`.
    [
        [raw[0], raw[1], raw[2], raw[3]],
        [raw[4], raw[5], raw[6], raw[7]],
        [raw[8], raw[9], raw[10], raw[11]],
        [raw[12], raw[13], raw[14], raw[15]],
    ]
}

/// Convenience wrapper building skinning matrices directly from an [`ScmMesh`].
#[allow(dead_code)]
pub fn compute_scm_skin_matrices(
    mesh: &ScmMesh,
    anim: Option<(&ScaAnimation, &[Option<usize>], f32)>,
    turret_yaw: Option<(&str, f32)>,
    turret_pitch: Option<(&str, f32)>,
    norm_offset: [f32; 3],
    norm_scale: f32,
) -> Vec<[[f32; 4]; 4]> {
    let refs: Vec<SkinBoneRef<'_>> = mesh
        .bones
        .iter()
        .map(|b| SkinBoneRef {
            name: &b.name,
            parent_index: b.parent_index,
            position: b.position,
            rotation_wxyz: b.rotation,
            inv_bind_pose: b.inv_bind_pose,
        })
        .collect();
    compute_skin_matrices(&refs, anim, turret_yaw, turret_pitch, norm_offset, norm_scale)
}

/// Computes GPU-ready column-major skinning matrices in normalized mesh vertex space:
/// `N * GlobalPose[b] * InvBindPose[b] * N^{-1}`, where `N` maps raw SCM space to normalized space
/// via `p_norm = (p_raw - norm_offset) * norm_scale`.
#[allow(dead_code)]
pub fn compute_skin_matrices(
    bones: &[SkinBoneRef<'_>],
    anim: Option<(&ScaAnimation, &[Option<usize>], f32)>,
    turret_yaw: Option<(&str, f32)>,
    turret_pitch: Option<(&str, f32)>,
    norm_offset: [f32; 3],
    norm_scale: f32,
) -> Vec<[[f32; 4]; 4]> {
    let n = bones.len();
    if n == 0 {
        return Vec::new();
    }

    let sampled = anim.map(|(a, _, t)| a.sample_local(t, true));
    let mut local_mats = Vec::with_capacity(n);

    for (i, b) in bones.iter().enumerate() {
        let bind = ScaBonePose { position: b.position, rotation_wxyz: b.rotation_wxyz };
        let pose = match (anim, sampled.as_ref()) {
            (Some((_, remap, _)), Some(poses)) => match remap.get(i).copied() {
                Some(Some(sca_bi)) => poses.get(sca_bi).copied().unwrap_or(bind),
                _ => bind,
            },
            _ => bind,
        };

        let mut m = mat4_from_trs_wxyz(pose.position, pose.rotation_wxyz);
        if let Some((yaw_bone, rad)) = turret_yaw
            && rad.abs() > 1e-4
            && b.name.eq_ignore_ascii_case(yaw_bone)
        {
            let r = mat4_rot_y(rad);
            m = mat4_mul(&m, &r);
        }
        if let Some((pitch_bone, rad)) = turret_pitch
            && rad.abs() > 1e-4
            && b.name.eq_ignore_ascii_case(pitch_bone)
        {
            let r = mat4_rot_x(rad);
            m = mat4_mul(&m, &r);
        }
        local_mats.push(m);
    }
    skin_from_local_mats(bones, &local_mats, norm_offset, norm_scale)
}

/// Resolves the bone hierarchy over per-bone local matrices and returns normalized-space skinning
/// matrices `N * Global[b] * InvBind[b] * N^{-1}`.
fn skin_from_local_mats(
    bones: &[SkinBoneRef<'_>],
    local_mats: &[[[f32; 4]; 4]],
    norm_offset: [f32; 3],
    norm_scale: f32,
) -> Vec<[[f32; 4]; 4]> {
    let n = bones.len().min(local_mats.len());
    let mut out = vec![mat4_identity(); n];
    skin_from_local_mats_into(bones, local_mats, norm_offset, norm_scale, &mut out);
    out
}

/// Phase 74: what skinning reads of a bone (lets the rig skin its own `ScmBone`s without
/// building a `SkinBoneRef` list per pose).
trait SkinBone {
    fn parent(&self) -> i32;
    fn inv_bind(&self) -> &[f32; 16];
}

impl SkinBone for SkinBoneRef<'_> {
    fn parent(&self) -> i32 {
        self.parent_index
    }
    fn inv_bind(&self) -> &[f32; 16] {
        &self.inv_bind_pose
    }
}

impl SkinBone for crate::scm::ScmBone {
    fn parent(&self) -> i32 {
        self.parent_index
    }
    fn inv_bind(&self) -> &[f32; 16] {
        &self.inv_bind_pose
    }
}

/// Phase 74: per-thread scratch of [`skin_from_local_mats_into`] (globals, visit marks).
type SkinScratch = (Vec<[[f32; 4]; 4]>, Vec<u8>);

thread_local! {
    static SKIN_SCRATCH: std::cell::RefCell<SkinScratch> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// Phase 74: [`skin_from_local_mats`] writing the `min(bones, locals)` matrices into `out`
/// (each written once, never read back: `out` may be a mapped GPU staging buffer).
fn skin_from_local_mats_into<B: SkinBone>(
    bones: &[B],
    local_mats: &[[[f32; 4]; 4]],
    norm_offset: [f32; 3],
    norm_scale: f32,
    out: &mut [[[f32; 4]; 4]],
) {
    SKIN_SCRATCH.with(|sc| match sc.try_borrow_mut() {
        Ok(mut sc) => {
            let (globals, visited) = &mut *sc;
            skin_with_scratch(bones, local_mats, norm_offset, norm_scale, out, globals, visited);
        }
        Err(_) => skin_with_scratch(bones, local_mats, norm_offset, norm_scale, out, &mut Vec::new(), &mut Vec::new()),
    });
}

fn skin_with_scratch<B: SkinBone>(
    bones: &[B],
    local_mats: &[[[f32; 4]; 4]],
    norm_offset: [f32; 3],
    norm_scale: f32,
    out: &mut [[[f32; 4]; 4]],
    globals: &mut Vec<[[f32; 4]; 4]>,
    visited: &mut Vec<u8>,
) {
    let n = bones.len().min(local_mats.len()).min(out.len());
    globals.clear();
    globals.resize(n, mat4_identity());
    visited.clear();
    visited.resize(n, 0);
    fn resolve<B: SkinBone>(
        idx: usize,
        bones: &[B],
        locals: &[[[f32; 4]; 4]],
        globals: &mut [[[f32; 4]; 4]],
        visited: &mut [u8],
    ) {
        if visited[idx] == 2 {
            return;
        }
        if visited[idx] == 1 {
            // Cycle guard
            globals[idx] = locals[idx];
            visited[idx] = 2;
            return;
        }
        visited[idx] = 1;
        let p = bones[idx].parent();
        if p >= 0 && (p as usize) < bones.len() && (p as usize) != idx {
            let pi = p as usize;
            resolve(pi, bones, locals, globals, visited);
            globals[idx] = mat4_mul(&globals[pi], &locals[idx]);
        } else {
            globals[idx] = locals[idx];
        }
        visited[idx] = 2;
    }

    let bones = &bones[..n];
    for i in 0..n {
        resolve(i, bones, local_mats, globals, visited);
    }

    let s = if norm_scale.is_finite() && norm_scale.abs() > 1e-6 { norm_scale } else { 1.0 };
    let inv_s = 1.0 / s;
    // N: p_norm = (p_raw - c) * s
    let norm_m = [
        [s, 0.0, 0.0, 0.0],
        [0.0, s, 0.0, 0.0],
        [0.0, 0.0, s, 0.0],
        [-norm_offset[0] * s, -norm_offset[1] * s, -norm_offset[2] * s, 1.0],
    ];
    // N^{-1}: p_raw = p_norm / s + c
    let norm_inv = [
        [inv_s, 0.0, 0.0, 0.0],
        [0.0, inv_s, 0.0, 0.0],
        [0.0, 0.0, inv_s, 0.0],
        [norm_offset[0], norm_offset[1], norm_offset[2], 1.0],
    ];

    for (i, o) in out[..n].iter_mut().enumerate() {
        let inv_b = inv_bind_to_col_mat4(bones[i].inv_bind());
        let skin_raw = mat4_mul(&globals[i], &inv_b);
        let tmp = mat4_mul(&norm_m, &skin_raw);
        *o = mat4_mul(&tmp, &norm_inv);
    }
}

// ---------------------------------------------------------------------------
// Phase 11 in-game unit rig: clip selection, time wrapping, bone retargeting
// ---------------------------------------------------------------------------

/// Which skeletal clip a unit plays this frame (purely visual; derived from read-only sim state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimMode {
    /// Bind pose (no clip, or no matching clip).
    Rest,
    /// Looping `Display.AnimationIdle` clip.
    Idle,
    /// Looping `Display.AnimationWalk` clip.
    Walk,
}

/// Phase 151: scale on every walk stride (`f32` bits, `1.0` in play). `farust motion-audit`
/// replays walkers at nearby scales to check the shipped stride plants the feet best.
pub static WALK_STRIDE_SCALE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

/// Picks the clip for a unit: walk while moving (if present), idle otherwise (if present), else rest.
pub fn select_anim_mode(moving: bool, has_walk: bool, has_idle: bool) -> AnimMode {
    if moving && has_walk {
        AnimMode::Walk
    } else if has_idle {
        AnimMode::Idle
    } else {
        AnimMode::Rest
    }
}

/// Wraps `t` into `[0, duration)`; non-finite inputs or degenerate durations map to `0`.
pub fn wrap_anim_time(t: f32, duration: f32) -> f32 {
    if !t.is_finite() || !duration.is_finite() || duration <= 1e-6 {
        return 0.0;
    }
    let m = t.rem_euclid(duration);
    if m.is_finite() && m < duration { m } else { 0.0 }
}

/// Maps every `target` bone name to the index of the same-named (case-insensitive) `source` bone.
pub fn remap_bones_by_name(target: &[&str], source: &[&str]) -> Vec<Option<usize>> {
    target.iter().map(|t| source.iter().position(|s| s.eq_ignore_ascii_case(t))).collect()
}

/// Wraps an angle in radians into `(-PI, PI]`.
pub fn wrap_angle_pi(a: f32) -> f32 {
    if !a.is_finite() {
        return 0.0;
    }
    let tau = std::f32::consts::TAU;
    let mut r = (a + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
    if r <= -std::f32::consts::PI {
        r += tau;
    }
    r
}

/// A looping `.sca` clip retargeted onto a rig skeleton (`remap[rig_bone] = sca_bone`).
#[derive(Debug, Clone)]
pub struct AnimClip {
    pub anim: ScaAnimation,
    pub remap: Vec<Option<usize>>,
}

impl AnimClip {
    /// Builds a clip for `rig_bone_names`; returns `None` when no bone matches by name.
    pub fn new(anim: ScaAnimation, rig_bone_names: &[&str]) -> Option<Self> {
        let src: Vec<&str> = anim.bone_names.iter().map(String::as_str).collect();
        let remap = remap_bones_by_name(rig_bone_names, &src);
        if remap.iter().all(Option::is_none) || anim.frames.is_empty() {
            return None;
        }
        Some(Self { anim, remap })
    }

    pub fn duration(&self) -> f32 {
        self.anim.duration
    }
}

/// Procedural weapon pose layered over the sampled clip (Phase 17).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AimPose {
    /// Turret yaw relative to the hull, radians (positive turns +Z toward +X).
    pub yaw: f32,
    /// Barrel elevation, radians (positive = up).
    pub pitch: f32,
    /// Recoil kick `0..=1`, scaling each rack's `RackRecoilDistance`.
    pub recoil: f32,
}

impl AimPose {
    pub fn is_neutral(&self) -> bool {
        self.yaw.abs() < 1e-3 && self.pitch.abs() < 1e-3 && self.recoil.abs() < 1e-3
    }
}

/// Phase 210: idle gates (`structure_idle::Gate`: always, active, stopped), each with its own
/// clocks.
pub const IDLE_GATES: usize = 3;

/// Phase 194: max weapons with their own aim pose (battleships carry nine).
pub const MAX_WEAPON_AIM: usize = 16;

/// Procedural pose layered over sampled clips (Phase 17 aim/recoil + Phase 61 wheels, spinners,
/// factory doors, landing gear and VTOL engine nacelles).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ProceduralPose {
    pub aim: AimPose,
    /// Phase 194: aim per weapon (index = the weapon's order in `WeaponDisplayInfo`), for the
    /// bones wired to that weapon; `weapon_aim_mask` bit `i` marks slot `i` as live. Ships aim
    /// their main guns, AA and anti-torpedo turrets at different targets, so one shared
    /// [`Self::aim`] pointed every turret of a battleship at the same thing.
    pub weapon_aim: [AimPose; MAX_WEAPON_AIM],
    pub weapon_aim_mask: u16,
    /// Monotonic shot index used to alternate multi-barrel recoil racks.
    pub shot_seq: u32,
    /// Cumulative wheel rotation angle (radians, around local X).
    pub wheel_angle: f32,
    /// Cumulative radar/spinner/rotor rotation angle (radians, around local Y).
    pub spinner_angle: f32,
    /// Procedural factory/transport door opening fraction `0..=1`.
    pub door_open: f32,
    /// Procedural landing gear deployment fraction `0..=1` (`0` = retracted, `1` = extended).
    pub gear_deploy: f32,
    /// VTOL engine nacelle tilt (radians, around local X).
    pub nacelle_tilt: f32,
    /// Phase 179: structure idle clocks (seconds, slowed by spin-up / spin-down) per gate
    /// (`[Always, Active]`), driving [`RigBoneControls::idle_bones`] rotators and ping-pong
    /// sliders.
    pub idle_clock: [f32; IDLE_GATES],
    /// Phase 179: seconds each gate has been running (counts back down when it stops), driving
    /// held sliders and turn-once rotators.
    pub idle_open: [f32; IDLE_GATES],
    /// Phase 188: tread scroll phase (in pattern periods, `0..1`) of the −X and +X tracks.
    pub tread_phase: [f32; 2],
    /// The army's stored `[mass, energy]` as a fraction of its storage, for
    /// [`IdleMotion::Storage`] bones (`None`: drawn full).
    pub storage: Option<[f32; 2]>,
}

impl ProceduralPose {
    pub fn is_neutral(&self) -> bool {
        self.aim.is_neutral()
            && self.weapon_aim.iter().all(|a| a.is_neutral())
            && self.wheel_angle.abs() < 1e-3
            && self.spinner_angle.abs() < 1e-3
            && self.door_open.abs() < 1e-3
            && self.gear_deploy.abs() < 1e-3
            && self.nacelle_tilt.abs() < 1e-3
            && self.idle_clock.iter().chain(&self.idle_open).all(|v| v.abs() < 1e-4)
            && self.tread_phase.iter().all(|v| v.abs() < 1e-5)
            && self.storage.is_none()
    }
}

/// Phase 179: how one idle bone moves (FA `CreateRotator` / `CreateSlider`, `Display.IdleLife`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IdleMotion {
    /// Spins about a local axis (`0` x, `1` y, `2` z) at `rad_per_sec`.
    Spin { axis: u8, rad_per_sec: f32 },
    /// Turns once to `goal_rad` at `rad_per_sec` and holds.
    Turn { axis: u8, rad_per_sec: f32, goal_rad: f32 },
    /// Swings between rest and `amp_rad` and back, once every `period` seconds.
    Sweep { axis: u8, amp_rad: f32, period: f32 },
    /// Sits between `empty` and `full` (raw mesh units, bone-local) by the army's stored
    /// mass (`energy = false`) or energy.
    Storage { energy: bool, empty: [f32; 3], full: [f32; 3] },
    /// Slides to `goal` (raw mesh units, bone-local) at `speed` units/s and holds.
    Hold { goal: [f32; 3], speed: f32 },
    /// Glides between rest and `goal` at `speed` units/s.
    PingPong { goal: [f32; 3], speed: f32 },
}

/// Phase 179: an idle-animated rig bone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IdleBone {
    pub bone: usize,
    pub motion: IdleMotion,
    /// Gate index (`0` always, `1` only while active, `2` only while standing still).
    pub gate: u8,
}

impl IdleBone {
    /// Local transform this bone adds at clocks `clock` / `open` (`None`: rest).
    pub fn local_mat(
        &self,
        clock: [f32; IDLE_GATES],
        open: [f32; IDLE_GATES],
        storage: Option<[f32; 2]>,
    ) -> Option<[[f32; 4]; 4]> {
        let g = usize::from(self.gate).min(IDLE_GATES - 1);
        let rot = |axis: u8, a: f32| match axis {
            0 => mat4_rot_x(a),
            1 => mat4_rot_y(a),
            _ => mat4_rot_z(a),
        };
        let slide = |goal: [f32; 3], k: f32| {
            let mut t = mat4_identity();
            t[3][0] = goal[0] * k;
            t[3][1] = goal[1] * k;
            t[3][2] = goal[2] * k;
            t
        };
        match self.motion {
            IdleMotion::Spin { axis, rad_per_sec } => {
                let a = (clock[g] * rad_per_sec).rem_euclid(std::f32::consts::TAU);
                (a.abs() > 1e-5 && a.is_finite()).then(|| rot(axis, a))
            }
            IdleMotion::Storage { energy, empty, full } => {
                let k = storage.map_or(1.0, |s| s[usize::from(energy)]).clamp(0.0, 1.0);
                let o = [0, 1, 2].map(|i| empty[i] + (full[i] - empty[i]) * k);
                (o.iter().any(|v| v.abs() > 1e-6) && o.iter().all(|v| v.is_finite())).then(|| slide(o, 1.0))
            }
            IdleMotion::Sweep { axis, amp_rad, period } => {
                let a = amp_rad * 0.5 * (1.0 - (clock[g] * std::f32::consts::TAU / period.max(1e-3)).cos());
                (a.abs() > 1e-5 && a.is_finite()).then(|| rot(axis, a))
            }
            IdleMotion::Turn { axis, rad_per_sec, goal_rad } => {
                let a = (open[g] * rad_per_sec.abs()).min(goal_rad.abs()) * goal_rad.signum();
                (a.abs() > 1e-5 && a.is_finite()).then(|| rot(axis, a))
            }
            IdleMotion::Hold { goal, speed } => {
                let len = (goal[0] * goal[0] + goal[1] * goal[1] + goal[2] * goal[2]).sqrt().max(1e-6);
                let k = (open[g] * speed / len).clamp(0.0, 1.0);
                (k > 1e-5).then(|| slide(goal, k))
            }
            IdleMotion::PingPong { goal, speed } => {
                let len = (goal[0] * goal[0] + goal[1] * goal[1] + goal[2] * goal[2]).sqrt().max(1e-6);
                let phase = clock[g] * speed / len;
                let k = 0.5 - 0.5 * (phase * std::f32::consts::PI).cos();
                (k > 1e-5 && k.is_finite()).then(|| slide(goal, k))
            }
        }
    }
}

/// Weapon, construction, transport and procedural bones resolved to rig bone indices once per unit type.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RigBoneControls {
    pub yaw_bones: Vec<usize>,
    pub pitch_bones: Vec<usize>,
    /// Phase 194: `(bone, weapon slot)` for yaw / pitch bones that belong to one weapon, and
    /// `(yaw bone, bind-pose facing offset in radians from the hull forward)` so a stern
    /// turret's rest facing is backwards, not forwards.
    pub yaw_bone_weapon: Vec<(usize, u8)>,
    pub pitch_bone_weapon: Vec<(usize, u8)>,
    pub muzzle_bone_weapon: Vec<(usize, u8)>,
    pub yaw_bone_bind: Vec<(usize, f32)>,
    /// `(rack bone, RackRecoilDistance)` in raw mesh units along the bone's local Z.
    pub recoil_bones: Vec<(usize, f32)>,
    /// Resolved weapon muzzle bone indices (for exact world-space flashes, beams and tracers).
    pub muzzle_bones: Vec<usize>,
    /// Resolved `General.BuildBones.BuildEffectBones` indices (engineer / ACU / factory build nozzles).
    pub build_effect_bones: Vec<usize>,
    /// Resolved `General.BuildBones.BuildAttachBone` index (factory build pad anchor).
    pub build_attach_bone: Option<usize>,
    /// Resolved transport / air-staging attach-point bones `(bone_idx, size_class 1..=3)`.
    pub transport_attach_bones: Vec<(usize, u8)>,
    /// Procedural rotating wheel bones on ground vehicles (`Wheel*`).
    pub wheel_bones: Vec<usize>,
    /// Procedural rotating radar/dish/spinner/blade bones (`Spinner*`, `Radar*`, `Blade*`).
    pub spinner_bones: Vec<usize>,
    /// Procedural factory/hatch door bones `(bone_idx, side_sign: -1 left / +1 right / 0 lift)`.
    pub door_bones: Vec<(usize, f32)>,
    /// Procedural landing-gear / strut / leg bones on aircraft without dedicated takeoff/land clips.
    pub gear_bones: Vec<usize>,
    /// Procedural VTOL engine nacelle bones (`Jet_*`, `*Engine*` on non-winged aircraft).
    pub nacelle_bones: Vec<usize>,
    /// Phase 179: structure idle rotators and sliders (FA unit scripts, `Display.IdleLife`).
    pub idle_bones: Vec<IdleBone>,
    /// Phase 188: scrolling tread bones of content rigs (never set for FA units).
    pub tread_bones: Vec<TreadControl>,
    /// Phase 212: wheel bones `Display.IdleLife.Wheels` declares (they roll like name-rule
    /// wheels but are not moved by their name).
    pub declared_wheels: Vec<usize>,
}

/// Phase 188: one scrolling tread bone (`crate::content_look::tread_bones`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TreadControl {
    pub bone: usize,
    /// `0` = hull side −X, `1` = +X (the two tracks run at different speeds in a turn).
    pub side: u8,
    /// U per raw mesh unit along the belt.
    pub uv_per_unit: f32,
    /// Lateral position (raw mesh X).
    pub side_x: f32,
}

/// Smoothstep crossfade weight of the *new* clip `elapsed` seconds into a `duration` fade.
pub fn crossfade_weight(elapsed: f32, duration: f32) -> f32 {
    if !elapsed.is_finite() || duration <= 1e-6 {
        return 1.0;
    }
    let x = (elapsed / duration).clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Per-bone blend `a -> b` (`w = 0` keeps `a`): lerped translation, shortest-arc SLERP rotation.
#[cfg_attr(not(test), allow(dead_code))] // the renderer blends into reused buffers (`blend_poses_into`)
pub fn blend_poses(a: &[ScaBonePose], b: &[ScaBonePose], w: f32) -> Vec<ScaBonePose> {
    let mut out = Vec::with_capacity(a.len().min(b.len()));
    blend_poses_into(a, b, w, &mut out);
    out
}

/// Phase 74: [`blend_poses`] into a reused vector (`out` is replaced).
pub fn blend_poses_into(a: &[ScaBonePose], b: &[ScaBonePose], w: f32, out: &mut Vec<ScaBonePose>) {
    let w = if w.is_finite() { w.clamp(0.0, 1.0) } else { 1.0 };
    out.clear();
    out.extend(a.iter().zip(b.iter()).map(|(pa, pb)| ScaBonePose {
        position: [
            pa.position[0] + (pb.position[0] - pa.position[0]) * w,
            pa.position[1] + (pb.position[1] - pa.position[1]) * w,
            pa.position[2] + (pb.position[2] - pa.position[2]) * w,
        ],
        rotation_wxyz: slerp_wxyz(pa.rotation_wxyz, pb.rotation_wxyz, w),
    }));
}

/// Barrel recoil curve `t` seconds after a shot: instant kick to `1`, quadratic ease back to rest
/// over `return_secs`, `0` before the shot or once settled.
pub fn recoil_curve(t: f32, return_secs: f32) -> f32 {
    if !t.is_finite() || t < 0.0 || return_secs <= 1e-6 || t >= return_secs {
        return 0.0;
    }
    let r = 1.0 - t / return_secs;
    r * r
}

/// Moves `current` toward `target` by at most `max_step` (angles wrapped into `(-PI, PI]`).
pub fn slew_angle(current: f32, target: f32, max_step: f32) -> f32 {
    let d = wrap_angle_pi(target - current);
    let step = max_step.max(0.0);
    if d.abs() <= step { wrap_angle_pi(target) } else { wrap_angle_pi(current + step * d.signum()) }
}

/// Barrel elevation (radians, positive up) to hit a point `dy` above the muzzle at horizontal
/// distance `dist`. Indirect-fire weapons use the launch slope of the render arc
/// `y = 4 t (1 - t) * arc_height` (`dy/dx = 4 * arc_height / dist + dy / dist` at `t = 0`).
pub fn aim_pitch(dist: f32, dy: f32, arc_height: f32, min_pitch: f32, max_pitch: f32) -> f32 {
    let d = dist.max(1e-3);
    let slope = if arc_height > 0.0 { 4.0 * arc_height / d + dy / d } else { dy / d };
    let p = slope.atan();
    if p.is_finite() { p.clamp(min_pitch.min(max_pitch), max_pitch) } else { 0.0 }
}

/// A one-shot clip (`AnimationDeath[]` entry) with its playback rate.
#[derive(Debug, Clone)]
pub struct OneShotClip {
    pub clip: AnimClip,
    pub rate: f32,
}

impl OneShotClip {
    /// Real seconds the clip takes at its rate.
    pub fn play_secs(&self) -> f32 {
        self.clip.duration() / self.rate.max(1e-3)
    }
}

/// Owned skeleton + normalization + clips for one unit type, producing GPU bone palettes.
#[derive(Debug, Clone)]
pub struct UnitRig {
    pub bones: Vec<crate::scm::ScmBone>,
    /// `p_norm = (p_raw - norm_offset) * norm_scale` (must match the uploaded template vertices).
    pub norm_offset: [f32; 3],
    pub norm_scale: f32,
    pub walk: Option<AnimClip>,
    pub idle: Option<AnimClip>,
    /// Clip-seconds advanced per real second while walking (`MaxSpeed / AnimationWalkRate`).
    pub walk_rate: f32,
    /// Phase 151: ground distance per walk-clip second in template units (FA's
    /// `AnimationWalkRate` converted from FA's mesh scale into this template's); `0` = unknown
    /// (the clip then plays at the constant `walk_rate`).
    pub walk_stride: f32,
    /// Phase 151: the walk clip's own foot slip at `walk_stride` (`None`: not measured / the
    /// clip plants no foot).
    pub walk_clip_slip: Option<f32>,
    /// Phase 151: bones the walk clip moves across the body (legs), sorted.
    pub walk_foot_bones: Vec<u32>,
    /// Turret yaw/pitch, rack recoil, muzzle, build, transport and procedural bones.
    pub controls: RigBoneControls,
    /// `Display.AnimationDeath[]` clips.
    pub death: Vec<OneShotClip>,
    /// Structure/engineer work clip: `AnimationBuild` (looping for factories, one-shot open/close for engineers)
    /// or `AnimationOpen` (`looping = false`: opens, holds while working, closes in reverse).
    pub work: Option<(AnimClip, bool)>,
    /// One-shot weapon firing clip (`Display.AnimationFire`, `Weapon[].AnimationFire`, `*_afire.sca`, `*_attack*.sca`).
    pub fire: Option<OneShotClip>,
    /// Weapon unpack clip (`Weapon[].WeaponUnpackAnimation`, plus rate) opened while engaging.
    pub weapon_unpack: Option<(AnimClip, f32)>,
    /// One-shot reload clip (`Display.AnimationReload`, `Weapon[].AnimationReload`, `*_aload.sca`, `*_areload.sca`).
    pub reload: Option<AnimClip>,
    /// Per-produced-unit factory launch platform / door clip (`Display.AnimationFinishBuildLand`, factory `*_aopen.sca`).
    pub door: Option<AnimClip>,
    /// In-place structure upgrade clip (`Display.AnimationUpgrade`).
    pub upgrade: Option<AnimClip>,
    /// Continuous active structure loop (`Display.AnimationActivate`, `*_apump.sca`).
    pub activate: Option<AnimClip>,
    /// Aircraft landing gear / landing clip `(clip, reverse_to_deploy)`.
    /// When `reverse_to_deploy` is true (e.g. `UEA0104_atakeoff01.sca`), `t=0` is landed and `t=dur` is airborne.
    pub land: Option<(AnimClip, bool)>,
    /// Aircraft takeoff clip (`Display.AnimationTakeOff`, `*_atakeoff*.sca`): `t=0` landed -> `t=dur` stowed.
    pub takeoff: Option<AnimClip>,
    /// Air transport bay / clamp open clip (`Display.AnimationOpen` / `Display.AnimationPermOpen`).
    pub transport_open: Option<AnimClip>,
    /// Amphibious water-mode clip (`Display.AnimationWater`, e.g. `*_awheels.sca`).
    pub water: Option<AnimClip>,
    /// Phase 179: structure idle clip played forward once and held while running, reversed
    /// when stopped (`IdleLife.open_clip`, e.g. UEB1102's hydrocarbon plant opening).
    pub hold_open: Option<AnimClip>,
}

impl UnitRig {
    /// A rig without clips or weapon controls.
    pub fn new(bones: Vec<crate::scm::ScmBone>, norm_offset: [f32; 3], norm_scale: f32) -> Self {
        Self {
            bones,
            norm_offset,
            norm_scale,
            walk: None,
            idle: None,
            walk_rate: 1.0,
            walk_stride: 0.0,
            walk_clip_slip: None,
            walk_foot_bones: Vec::new(),
            controls: RigBoneControls::default(),
            death: Vec::new(),
            work: None,
            fire: None,
            weapon_unpack: None,
            reload: None,
            door: None,
            upgrade: None,
            activate: None,
            land: None,
            takeoff: None,
            transport_open: None,
            water: None,
            hold_open: None,
        }
    }

    /// Resolves weapon bone names (case-insensitive, deduplicated) onto rig bone indices.
    /// Recoil distances are clamped to 15% of `span_raw` (the mesh footprint in raw units).
    #[allow(dead_code)]
    pub fn set_weapon_bones(&mut self, yaw: &[&str], pitch: &[&str], recoil: &[(&str, f32)], span_raw: f32) {
        self.set_weapon_bones_ex(yaw, pitch, recoil, &[], span_raw);
    }

    /// Resolves weapon yaw, pitch, rack recoil and muzzle bone names onto rig bone indices.
    pub fn set_weapon_bones_ex(
        &mut self,
        yaw: &[&str],
        pitch: &[&str],
        recoil: &[(&str, f32)],
        muzzles: &[&str],
        span_raw: f32,
    ) {
        let find = |n: &str| self.bones.iter().position(|b| b.name.eq_ignore_ascii_case(n));
        let c = &mut self.controls;
        c.yaw_bones.clear();
        c.pitch_bones.clear();
        c.recoil_bones.clear();
        c.muzzle_bones.clear();
        for n in yaw {
            if let Some(i) = find(n)
                && !c.yaw_bones.contains(&i)
            {
                c.yaw_bones.push(i);
            }
        }
        for n in pitch {
            if let Some(i) = find(n)
                && !c.pitch_bones.contains(&i)
                && !c.yaw_bones.contains(&i)
            {
                c.pitch_bones.push(i);
            }
        }
        let lim = (span_raw.abs() * 0.15).max(1e-3);
        for &(n, d) in recoil {
            if let Some(i) = find(n)
                && d.abs() > 1e-4
                && !c.recoil_bones.iter().any(|(b, _)| *b == i)
            {
                c.recoil_bones.push((i, d.clamp(-lim, lim)));
            }
        }
        for n in muzzles {
            if let Some(i) = find(n)
                && !c.muzzle_bones.contains(&i)
            {
                c.muzzle_bones.push(i);
            }
        }
        if c.muzzle_bones.is_empty() {
            for (i, b) in self.bones.iter().enumerate() {
                if b.name.to_ascii_lowercase().contains("muzzle") {
                    c.muzzle_bones.push(i);
                }
            }
        }
    }

    /// Phase 194: bind-pose facing of bone `idx` as a yaw offset from the hull forward (+Z),
    /// from the bind rotations of its ancestor chain.
    pub fn bone_bind_yaw(&self, idx: usize) -> f32 {
        let mut chain = Vec::new();
        let mut cur = idx;
        while cur < self.bones.len() && !chain.contains(&cur) {
            chain.push(cur);
            let p = self.bones[cur].parent_index;
            if p < 0 || p as usize >= self.bones.len() || p as usize == cur {
                break;
            }
            cur = p as usize;
        }
        let mut global = mat4_identity();
        for &bi in chain.iter().rev() {
            let b = &self.bones[bi];
            global = mat4_mul(&global, &mat4_from_trs_wxyz(b.position, b.rotation));
        }
        // Local +Z in world space (the third basis vector, read as in `skin_point`).
        let f = [global[2][0], global[2][1], global[2][2]];
        if f[0].abs() + f[2].abs() < 1e-6 { 0.0 } else { f[0].atan2(f[2]) }
    }

    /// Phase 194: wires each weapon's yaw / pitch bones to its slot (the weapon's order in the
    /// caller's weapon list, capped at [`MAX_WEAPON_AIM`]) and records bind facings.
    pub fn set_weapon_aim_bones(&mut self, weapons: &[(Option<&str>, Option<&str>, Vec<&str>)]) {
        let find = |n: &str| self.bones.iter().position(|b| b.name.eq_ignore_ascii_case(n));
        let bind: Vec<(usize, f32)> = self.controls.yaw_bones.iter().map(|&b| (b, self.bone_bind_yaw(b))).collect();
        let c = &mut self.controls;
        c.yaw_bone_bind = bind;
        c.yaw_bone_weapon.clear();
        c.pitch_bone_weapon.clear();
        c.muzzle_bone_weapon.clear();
        for (wi, (yaw, pitch, muzzles)) in weapons.iter().enumerate().take(MAX_WEAPON_AIM) {
            if let Some(i) = yaw.and_then(find) {
                c.yaw_bone_weapon.push((i, wi as u8));
            }
            if let Some(i) = pitch.and_then(find)
                && !c.yaw_bone_weapon.iter().any(|(b, _)| *b == i)
            {
                c.pitch_bone_weapon.push((i, wi as u8));
            }
            for n in muzzles {
                if let Some(i) = find(n) {
                    c.muzzle_bone_weapon.push((i, wi as u8));
                }
            }
        }
    }

    /// Phase 194: bind facing offset of the weapon slot's yaw bone, if wired.
    pub fn weapon_bind_yaw(&self, slot: usize) -> Option<f32> {
        let &(bone, _) = self.controls.yaw_bone_weapon.iter().find(|(_, w)| *w as usize == slot)?;
        self.controls.yaw_bone_bind.iter().find(|(b, _)| *b == bone).map(|(_, o)| *o)
    }

    /// Resolves `General.BuildBones.BuildEffectBones` and `BuildAttachBone` onto rig bone indices.
    pub fn set_build_bones(&mut self, effect_bones: &[&str], attach_bone: Option<&str>) {
        let find = |n: &str| self.bones.iter().position(|b| b.name.eq_ignore_ascii_case(n));
        let c = &mut self.controls;
        c.build_effect_bones.clear();
        for n in effect_bones {
            if let Some(i) = find(n)
                && !c.build_effect_bones.contains(&i)
            {
                c.build_effect_bones.push(i);
            }
        }
        c.build_attach_bone = attach_bone.and_then(find).or_else(|| {
            self.bones.iter().position(|b| {
                let l = b.name.to_ascii_lowercase();
                l == "attachpoint" || l == "build_point" || l == "buildpoint"
            })
        });
    }

    /// Scans skeleton bone names once at load time to populate procedural wheel, radar/spinner,
    /// factory door, landing-gear, VTOL nacelle and transport attach-point bone controls.
    ///
    /// Phase 210: `by_name = false` (FA units) keeps only the transport attach points. FA moves
    /// none of these bones by their name: spinners and dishes turn from the unit script (the
    /// Phase 179 extractor), wheels and landing gear from clips (`AnimationWalk`,
    /// `AnimationWater` `*_awheels.sca`, `AnimationLand` / `AnimationTakeOff`), and nothing
    /// tilts engine nacelles or opens factory doors without a clip.
    pub fn detect_procedural_bones(
        &mut self,
        is_air: bool,
        is_winged: bool,
        is_factory: bool,
        is_transport_or_staging: bool,
        is_land_vehicle: bool,
        by_name: bool,
    ) {
        let c = &mut self.controls;
        c.transport_attach_bones.clear();
        c.wheel_bones.clear();
        c.declared_wheels.clear();
        c.spinner_bones.clear();
        c.door_bones.clear();
        c.gear_bones.clear();
        c.nacelle_bones.clear();

        let has_air_gear_clip = self.land.is_some() || self.takeoff.is_some();
        for (i, b) in self.bones.iter().enumerate() {
            if i == 0 {
                continue;
            }
            let l = b.name.to_ascii_lowercase();
            // Transport / air-staging attach slots.
            if is_transport_or_staging
                && (l.contains("attachpoint") || l.contains("attach_point") || l.starts_with("attach"))
                && !l.contains("special")
            {
                let class = if l.contains("lrg") || l.contains("large") {
                    3
                } else if l.contains("med") || l.contains("medium") {
                    2
                } else {
                    1
                };
                c.transport_attach_bones.push((i, class));
            }
            if !by_name {
                continue;
            }
            // Ground vehicle rotating wheels: one bone per wheel only. A plural bone
            // (`L_Wheels`, `Wheels_Right` on the UEF engineers) carries a whole row of
            // wheels around one pivot, so spinning it swings the row like a paddle.
            if is_land_vehicle
                && (l.contains("wheel") || l.contains("tire"))
                && !l.contains("wheels")
                && !l.contains("tires")
            {
                c.wheel_bones.push(i);
            }
            // Radar dishes, spinners, turbine blades (never hijack weapon yaw/pitch/recoil bones).
            // `blade` / `rotor` only on aircraft: a bulldozer's `blade` is no propeller.
            if (l.contains("spinner")
                || l.contains("radar")
                || (is_air && (l.contains("blade") || l.contains("rotor"))))
                && !c.yaw_bones.contains(&i)
                && !c.pitch_bones.contains(&i)
            {
                c.spinner_bones.push(i);
            }
            // Procedural factory door / slider / pad / hatch / pod / ring / arm bones when no dedicated door clip exists.
            if is_factory
                && self.door.is_none()
                && (l.contains("door")
                    || l.contains("hatch")
                    || l.contains("slider")
                    || l.contains("pad_")
                    || l.contains("platform")
                    || l.contains("lifter")
                    || l.contains("gate")
                    || l.contains("ramp")
                    || l.contains("bay_")
                    || l.starts_with("pod")
                    || l.contains("panel")
                    || l.starts_with("ring0")
                    || l == "dock"
                    || l.ends_with("_arm")
                    || l.contains("_arm0")
                    || l.starts_with("arm0")
                    || l.starts_with("arm_"))
                && !l.contains("muzzle")
                && !l.contains("refpoint")
                && !l.contains("_fx")
            {
                let sign = if l.contains("left") || l.ends_with("_l") || l.ends_with("01") {
                    -1.0
                } else if l.contains("right") || l.ends_with("_r") || l.ends_with("02") {
                    1.0
                } else {
                    0.0
                };
                c.door_bones.push((i, sign));
            }
            // Procedural landing gear / struts / legs on air units without dedicated takeoff/land clips.
            if is_air
                && !has_air_gear_clip
                && (l.contains("gear")
                    || l.contains("landing")
                    || l.contains("strut")
                    || l.contains("skid")
                    || l.contains("_leg")
                    || l.starts_with("leg"))
            {
                c.gear_bones.push(i);
            }
            // Procedural VTOL engine nacelles on non-winged aircraft (gunships / transports).
            if is_air
                && !is_winged
                && (l.contains("jet_") || l.ends_with("_jet") || l.contains("engine") || l.contains("thruster"))
                && !l.contains("exhaust")
                && !c.yaw_bones.contains(&i)
            {
                c.nacelle_bones.push(i);
            }
        }
        // Sort transport attach points stably: small first, then medium, then large.
        c.transport_attach_bones.sort_by_key(|&(idx, cls)| (cls, idx));
    }

    pub fn has_turret(&self) -> bool {
        !self.controls.yaw_bones.is_empty() || !self.controls.pitch_bones.is_empty()
    }

    pub fn is_animated(&self) -> bool {
        self.walk.is_some()
            || self.idle.is_some()
            || self.has_turret()
            || !self.controls.recoil_bones.is_empty()
            || !self.death.is_empty()
            || self.work.is_some()
            || self.fire.is_some()
            || self.weapon_unpack.is_some()
            || self.reload.is_some()
            || self.door.is_some()
            || self.upgrade.is_some()
            || self.activate.is_some()
            || self.land.is_some()
            || self.takeoff.is_some()
            || self.transport_open.is_some()
            || self.water.is_some()
            || self.hold_open.is_some()
            || !self.controls.wheel_bones.is_empty()
            || !self.controls.spinner_bones.is_empty()
            || !self.controls.door_bones.is_empty()
            || !self.controls.gear_bones.is_empty()
            || !self.controls.nacelle_bones.is_empty()
            || !self.controls.idle_bones.is_empty()
    }

    /// Phase 179: resolves idle rotators / sliders onto rig bones (case-insensitive names,
    /// `""` = the root bone). Bones the idle bones take over stop spinning as procedural
    /// `Spinner*` / `Radar*` bones. Returns how many items resolved.
    pub fn set_idle_bones(&mut self, life: &crate::structure_idle::IdleLife, mesh_per_m: f32) -> usize {
        use crate::structure_idle::{Axis, SlideMode};
        let find = |n: &str| {
            if n.is_empty() {
                (!self.bones.is_empty()).then_some(0)
            } else {
                self.bones.iter().position(|b| b.name.trim().eq_ignore_ascii_case(n))
            }
        };
        let mut out = Vec::new();
        let mut resolved = 0usize;
        for r in &life.rotators {
            let Some(bone) = find(&r.bone) else { continue };
            resolved += 1;
            let axis = match r.axis {
                Axis::X => 0,
                Axis::Y => 1,
                Axis::Z => 2,
            };
            let rad = r.speed.to_radians();
            let motion = match (r.sweep, r.goal) {
                // Ramp up and down each way: 2 × sweep / speed per leg, two legs per swing.
                (Some(sw), _) => IdleMotion::Sweep {
                    axis,
                    amp_rad: sw.to_radians(),
                    period: (4.0 * sw.abs() / r.speed.abs().max(1e-3)).clamp(0.2, 600.0),
                },
                (None, Some(g)) => IdleMotion::Turn { axis, rad_per_sec: rad, goal_rad: g.to_radians() },
                (None, None) => IdleMotion::Spin { axis, rad_per_sec: rad },
            };
            out.push(IdleBone { bone, motion, gate: r.gate.index() as u8 });
        }
        for sl in &life.sliders {
            let Some(bone) = find(&sl.bone) else { continue };
            resolved += 1;
            let motion = match sl.mode {
                SlideMode::Hold => IdleMotion::Hold { goal: sl.goal, speed: sl.speed },
                SlideMode::PingPong => IdleMotion::PingPong { goal: sl.goal, speed: sl.speed },
            };
            out.push(IdleBone { bone, motion, gate: sl.gate.index() as u8 });
        }
        // FA gives storage offsets in metres: the rig poses raw mesh units.
        let k = if mesh_per_m.is_finite() && mesh_per_m > 0.0 { mesh_per_m } else { 1.0 };
        for st in &life.storage {
            let Some(bone) = find(&st.bone) else { continue };
            resolved += 1;
            let motion =
                IdleMotion::Storage { energy: st.energy, empty: st.empty.map(|v| v * k), full: st.full.map(|v| v * k) };
            out.push(IdleBone { bone, motion, gate: 0 });
        }
        // A bone the idle life declares moves only as declared: no name rule on top (Phase 210).
        let taken = |b: &usize| !out.iter().any(|i| i.bone == *b);
        let c = &mut self.controls;
        c.spinner_bones.retain(taken);
        c.wheel_bones.retain(taken);
        c.gear_bones.retain(taken);
        c.nacelle_bones.retain(taken);
        c.door_bones.retain(|(b, _)| taken(b));
        c.idle_bones = out;
        resolved + self.apply_declared_motion(life)
    }

    /// Phase 212: applies `life`'s declared wheels (`Wheels`: roll with the ground speed, like
    /// the wheel name rule) and clip-only bones (`ClipOnly`: no rule moves them) and takes them
    /// out of every name list. Idempotent; returns how many declared bones resolved. Whether
    /// the wheels roll is the motion model's call (only tracked / wheeled land units roll).
    pub fn apply_declared_motion(&mut self, life: &crate::structure_idle::IdleLife) -> usize {
        let find = |n: &str| self.bones.iter().position(|b| b.name.trim().eq_ignore_ascii_case(n.trim()));
        let wheels: Vec<usize> = life.wheels.iter().filter_map(|n| find(n)).collect();
        let still: Vec<usize> = life.clip_only.iter().filter_map(|n| find(n)).collect();
        let free = |b: &usize| !wheels.contains(b) && !still.contains(b);
        let c = &mut self.controls;
        c.spinner_bones.retain(free);
        c.wheel_bones.retain(free);
        c.gear_bones.retain(free);
        c.nacelle_bones.retain(free);
        c.door_bones.retain(|(b, _)| free(b));
        c.idle_bones.retain(|ib| !still.contains(&ib.bone));
        c.wheel_bones.extend(wheels.iter().copied());
        c.declared_wheels = wheels;
        c.declared_wheels.len() + still.len()
    }

    /// Phase 210: bones moved only because of their name (`(bone, rule)`: `spinner`, `wheel`,
    /// `door`, `gear`, `nacelle`). Empty for FA units; for content units these are the bones
    /// their blueprint should declare in `Display.IdleLife`.
    pub fn name_motion_bones(&self) -> Vec<(usize, &'static str)> {
        let c = &self.controls;
        let mut out: Vec<(usize, &'static str)> = Vec::new();
        out.extend(c.spinner_bones.iter().map(|&b| (b, "spinner")));
        out.extend(c.wheel_bones.iter().filter(|b| !c.declared_wheels.contains(b)).map(|&b| (b, "wheel")));
        out.extend(c.door_bones.iter().map(|&(b, _)| (b, "door")));
        out.extend(c.gear_bones.iter().map(|&b| (b, "gear")));
        out.extend(c.nacelle_bones.iter().map(|&b| (b, "nacelle")));
        out
    }

    /// Computes a bone's normalized template-space position with `aim` applied along its ancestor
    /// chain. Zero heap allocations (walks at most 24 ancestors on the stack).
    pub fn bone_norm_pos(&self, bone_idx: usize, aim: AimPose) -> [f32; 3] {
        if bone_idx >= self.bones.len() {
            return [0.0; 3];
        }
        let mut chain = [0usize; 24];
        let mut depth = 0usize;
        let mut cur = bone_idx;
        while depth < chain.len() {
            chain[depth] = cur;
            depth += 1;
            let p = self.bones[cur].parent_index;
            if p < 0 || (p as usize) >= self.bones.len() || (p as usize) == cur {
                break;
            }
            let pi = p as usize;
            if chain[..depth].contains(&pi) {
                break;
            }
            cur = pi;
        }
        let yaw = wrap_angle_pi(aim.yaw);
        let mut global = mat4_identity();
        for k in (0..depth).rev() {
            let bi = chain[k];
            let b = &self.bones[bi];
            let mut m = mat4_from_trs_wxyz(b.position, b.rotation);
            if yaw.abs() > 1e-4 && self.controls.yaw_bones.contains(&bi) {
                m = mat4_mul(&m, &mat4_rot_y(yaw));
            }
            if aim.pitch.abs() > 1e-4 && self.controls.pitch_bones.contains(&bi) {
                m = mat4_mul(&m, &mat4_rot_x(-aim.pitch));
            }
            if aim.recoil.abs() > 1e-4
                && let Some((_, d)) = self.controls.recoil_bones.iter().find(|(rb, _)| *rb == bi)
            {
                let mut t = mat4_identity();
                t[3][2] = d * aim.recoil;
                m = mat4_mul(&m, &t);
            }
            global = mat4_mul(&global, &m);
        }
        let raw = [global[3][0], global[3][1], global[3][2]];
        [
            (raw[0] - self.norm_offset[0]) * self.norm_scale,
            (raw[1] - self.norm_offset[1]) * self.norm_scale,
            (raw[2] - self.norm_offset[2]) * self.norm_scale,
        ]
    }

    pub fn mode_for(&self, moving: bool) -> AnimMode {
        select_anim_mode(moving, self.walk.is_some(), self.idle.is_some())
    }

    pub fn clip_for(&self, mode: AnimMode) -> Option<&AnimClip> {
        match mode {
            AnimMode::Walk => self.walk.as_ref(),
            AnimMode::Idle => self.idle.as_ref(),
            AnimMode::Rest => None,
        }
    }

    /// Bind-pose local transforms of every rig bone.
    pub fn bind_pose(&self) -> Vec<ScaBonePose> {
        self.bones.iter().map(|b| ScaBonePose { position: b.position, rotation_wxyz: b.rotation }).collect()
    }

    /// Local pose of every rig bone for `clip` at clip time `t` (bones the clip does not drive keep
    /// their bind pose). `looping = false` clamps `t` into the clip (one-shot death/open clips).
    pub fn sample_pose(&self, clip: Option<&AnimClip>, t: f32, looping: bool) -> Vec<ScaBonePose> {
        let mut pose = self.bind_pose();
        if let Some(c) = clip {
            let sampled = c.anim.sample_local(t, looping);
            for (i, p) in pose.iter_mut().enumerate() {
                if let Some(Some(si)) = c.remap.get(i).copied()
                    && let Some(s) = sampled.get(si)
                {
                    *p = *s;
                }
            }
        }
        pose
    }

    /// Phase 74: [`Self::sample_pose`] into reused vectors (`out` is replaced, `scratch` holds
    /// the clip's own bone samples).
    pub fn sample_pose_into(
        &self,
        clip: Option<&AnimClip>,
        t: f32,
        looping: bool,
        out: &mut Vec<ScaBonePose>,
        scratch: &mut Vec<ScaBonePose>,
    ) {
        out.clear();
        out.extend(self.bones.iter().map(|b| ScaBonePose { position: b.position, rotation_wxyz: b.rotation }));
        if let Some(c) = clip {
            c.anim.sample_local_into(t, looping, scratch);
            for (i, p) in out.iter_mut().enumerate() {
                if let Some(Some(si)) = c.remap.get(i).copied()
                    && let Some(s) = scratch.get(si)
                {
                    *p = *s;
                }
            }
        }
    }

    /// Skinning palette for a local `pose` with weapon `aim` layered on top: yaw about the yaw
    /// bones' local Y, elevation about the pitch bones' local X, recoil along the racks' local Z.
    pub fn palette_from_pose(&self, pose: &[ScaBonePose], aim: AimPose) -> Vec<[[f32; 4]; 4]> {
        self.palette_from_pose_ex(pose, ProceduralPose { aim, ..ProceduralPose::default() })
    }

    /// Extended skinning palette with procedural layers (alternating multi-barrel recoil, wheels,
    /// rotating radar/spinners, procedural factory doors, landing gear, and VTOL nacelles).
    pub fn palette_from_pose_ex(&self, pose: &[ScaBonePose], pp: ProceduralPose) -> Vec<[[f32; 4]; 4]> {
        let mut out = vec![mat4_identity(); self.bones.len()];
        self.palette_from_pose_ex_into(pose, pp, &mut out);
        out
    }

    /// Phase 74: [`Self::palette_from_pose_ex`] written into `out` (one matrix per rig bone,
    /// `out.len() >= self.bones.len()`), e.g. straight into the GPU staging buffer.
    pub fn palette_from_pose_ex_into(&self, pose: &[ScaBonePose], pp: ProceduralPose, out: &mut [[[f32; 4]; 4]]) {
        let aim = pp.aim;
        let yaw = wrap_angle_pi(aim.yaw);
        // Phase 194: the (few) bones with their own weapon aim, resolved once per pose; the
        // bone loop below scans this tiny list instead of the unit-wide aim only.
        let mut bone_aim = [(0u16, 0.0f32, 0.0f32); MAX_WEAPON_AIM * 2];
        let mut bone_aim_n = 0usize;
        if pp.weapon_aim_mask != 0 {
            for &(b, w) in self.controls.yaw_bone_weapon.iter().chain(&self.controls.pitch_bone_weapon) {
                if pp.weapon_aim_mask & (1u16 << w) != 0 && bone_aim_n < bone_aim.len() {
                    let a = pp.weapon_aim[usize::from(w)];
                    if let Some(e) = bone_aim[..bone_aim_n].iter_mut().find(|e| e.0 as usize == b) {
                        e.1 = wrap_angle_pi(a.yaw);
                        e.2 = a.pitch;
                    } else {
                        bone_aim[bone_aim_n] = (b as u16, wrap_angle_pi(a.yaw), a.pitch);
                        bone_aim_n += 1;
                    }
                }
            }
        }
        let recoil_n = self.controls.recoil_bones.len();
        let active_recoil_slot = if recoil_n > 1 { Some((pp.shot_seq as usize) % recoil_n) } else { None };
        let locals: Vec<[[f32; 4]; 4]> = (0..self.bones.len())
            .map(|i| {
                let p = pose
                    .get(i)
                    .copied()
                    .unwrap_or(ScaBonePose { position: self.bones[i].position, rotation_wxyz: self.bones[i].rotation });
                let mut m = mat4_from_trs_wxyz(p.position, p.rotation_wxyz);
                // Phase 194: a bone wired to a weapon with its own aim uses that aim, not the
                // unit-wide one (a battleship's AA must not follow its main guns).
                let own = bone_aim[..bone_aim_n].iter().find(|e| e.0 as usize == i);
                let yaw_i = own.map_or(yaw, |e| e.1);
                let pitch_i = own.map_or(aim.pitch, |e| e.2);
                if yaw_i.abs() > 1e-4 && self.controls.yaw_bones.contains(&i) {
                    m = mat4_mul(&m, &mat4_rot_y(yaw_i));
                }
                if pitch_i.abs() > 1e-4 && self.controls.pitch_bones.contains(&i) {
                    // `mat4_rot_x(+a)` dips local +Z; elevation is the opposite rotation.
                    m = mat4_mul(&m, &mat4_rot_x(-pitch_i));
                }
                if aim.recoil.abs() > 1e-4
                    && let Some((slot, (_, d))) =
                        self.controls.recoil_bones.iter().enumerate().find(|(_, (b, _))| *b == i)
                {
                    let scale = match active_recoil_slot {
                        Some(act) if act != slot => 0.15,
                        _ => 1.0,
                    };
                    let mut t = mat4_identity();
                    t[3][2] = d * aim.recoil * scale;
                    m = mat4_mul(&m, &t);
                }
                if pp.wheel_angle.abs() > 1e-4 && self.controls.wheel_bones.contains(&i) {
                    m = mat4_mul(&m, &mat4_rot_x(pp.wheel_angle));
                }
                if pp.spinner_angle.abs() > 1e-4 && self.controls.spinner_bones.contains(&i) {
                    m = mat4_mul(&m, &mat4_rot_y(pp.spinner_angle));
                }
                if pp.door_open > 1e-3
                    && let Some(&(_, sign)) = self.controls.door_bones.iter().find(|(b, _)| *b == i)
                {
                    let k = pp.door_open.clamp(0.0, 1.0);
                    if sign.abs() > 0.5 {
                        // Left/right factory pads/doors swing outward cleanly.
                        m = mat4_mul(&m, &mat4_rot_z(sign * k * 0.45));
                    } else {
                        // Center platform / ramp dips/raises slightly along local Y.
                        let mut t = mat4_identity();
                        t[3][1] = -0.18 * k;
                        m = mat4_mul(&m, &t);
                    }
                }
                if pp.gear_deploy < 0.999 && self.controls.gear_bones.contains(&i) {
                    // Retract landing gear/struts backward as gear_deploy goes 1 -> 0.
                    let stow = (1.0 - pp.gear_deploy.clamp(0.0, 1.0)) * 1.15;
                    m = mat4_mul(&m, &mat4_rot_x(stow));
                }
                if pp.nacelle_tilt.abs() > 1e-4 && self.controls.nacelle_bones.contains(&i) {
                    m = mat4_mul(&m, &mat4_rot_x(pp.nacelle_tilt));
                }
                // Phase 179: idle rotators / sliders (several may drive one bone: UAB1301's
                // sphere spins on three axes).
                for ib in self.controls.idle_bones.iter().filter(|ib| ib.bone == i) {
                    if let Some(l) = ib.local_mat(pp.idle_clock, pp.idle_open, pp.storage) {
                        m = mat4_mul(&m, &l);
                    }
                }
                m
            })
            .collect();
        skin_from_local_mats_into(&self.bones, &locals, self.norm_offset, self.norm_scale, out);
        // Phase 188: the tread scroll rides in the matrix's fourth row, which skinning never
        // reads (`(bm * p).xyz`); the instanced shader shifts U by it.
        for t in &self.controls.tread_bones {
            if let Some(m) = out.get_mut(t.bone) {
                m[0][3] = crate::content_look::tread_offset(pp.tread_phase[usize::from(t.side.min(1))]);
            }
        }
    }

    /// Phase 151: advances the walk clock `walk_t` (clip seconds) by `dt` at `ground_speed`
    /// (world units / s) for an instance drawn at `inst_scale`: FA plays the walk clip at
    /// `speed / AnimationWalkRate`, so the feet keep pace with the ground at any speed.
    pub fn advance_walk(&self, walk_t: f32, ground_speed: f32, inst_scale: f32, dt: f32) -> f32 {
        let Some(c) = self.walk.as_ref() else {
            return 0.0;
        };
        let mul = f32::from_bits(WALK_STRIDE_SCALE.load(std::sync::atomic::Ordering::Relaxed));
        let stride = self.walk_stride * inst_scale * mul;
        let rate = if stride > 1e-4 && ground_speed.is_finite() {
            (ground_speed / stride).clamp(0.0, 8.0)
        } else {
            self.walk_rate
        };
        wrap_anim_time(walk_t + rate * dt.max(0.0), c.duration())
    }

    /// Phase 151: walk clip time from the speed-driven walk clock plus the per-unit `phase`.
    pub fn walk_clip_time(&self, walk_t: f32, phase: f32) -> f32 {
        match self.walk.as_ref() {
            Some(c) => {
                let d = c.duration();
                wrap_anim_time(walk_t + phase.clamp(0.0, 1.0) * d, d)
            }
            None => 0.0,
        }
    }

    /// Clip time for `mode` at render time `t_sec` with a per-unit `phase` in `[0, 1)`.
    pub fn clip_time(&self, mode: AnimMode, t_sec: f32, phase: f32) -> f32 {
        let (clip, rate) = match mode {
            AnimMode::Walk => (self.walk.as_ref(), self.walk_rate),
            AnimMode::Idle => (self.idle.as_ref(), 1.0),
            AnimMode::Rest => (None, 0.0),
        };
        let Some(c) = clip else {
            return 0.0;
        };
        let d = c.duration();
        wrap_anim_time(t_sec * rate + phase.clamp(0.0, 1.0) * d, d)
    }

    /// Skinning palette (one matrix per rig bone) for `mode` at clip time `clip_t`
    /// plus a relative turret yaw in radians.
    #[allow(dead_code)]
    pub fn palette(&self, mode: AnimMode, clip_t: f32, turret_yaw: f32) -> Vec<[[f32; 4]; 4]> {
        let pose = self.sample_pose(self.clip_for(mode), clip_t, true);
        self.palette_from_pose(&pose, AimPose { yaw: turret_yaw, ..AimPose::default() })
    }
}

/// CPU rigid skinning (`.scm` vertices use their first bone index) of a single position.
pub fn skin_point(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0],
        m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1],
        m[0][2] * p[0] + m[1][2] * p[1] + m[2][2] * p[2] + m[3][2],
    ]
}

/// CPU rigid skinning of a direction vector (ignores translation).
pub fn skin_dir(m: &[[f32; 4]; 4], d: [f32; 3]) -> [f32; 3] {
    [
        m[0][0] * d[0] + m[1][0] * d[1] + m[2][0] * d[2],
        m[0][1] * d[0] + m[1][1] * d[1] + m[2][1] * d[2],
        m[0][2] * d[0] + m[1][2] * d[1] + m[2][2] * d[2],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_bones_spin_turn_and_slide_on_their_own_clocks() {
        let spin = IdleBone { bone: 0, motion: IdleMotion::Spin { axis: 2, rad_per_sec: 1.0 }, gate: 1 };
        // Gate 1 reads the active clock only: a paused unit (active clock 0) rests.
        assert!(spin.local_mat([5.0, 0.0, 0.0], [0.0; 3], None).is_none());
        let m = spin.local_mat([0.0, std::f32::consts::FRAC_PI_2, 0.0], [0.0; 3], None).unwrap();
        assert!((m[0][1].abs() - 1.0).abs() < 1e-5, "{m:?}");
        let sweep = IdleBone { bone: 0, motion: IdleMotion::Sweep { axis: 0, amp_rad: -0.8, period: 12.0 }, gate: 0 };
        // Rest at the start and after a full swing, the far end half way.
        assert!(sweep.local_mat([0.0; 3], [0.0; 3], None).is_none());
        assert!(sweep.local_mat([12.0, 0.0, 0.0], [0.0; 3], None).is_none());
        let far = sweep.local_mat([6.0, 0.0, 0.0], [0.0; 3], None).unwrap();
        assert!((far[1][1] - (0.8f32).cos()).abs() < 1e-5, "{far:?}");
        let tank = IdleBone {
            bone: 0,
            motion: IdleMotion::Storage { energy: true, empty: [0.0, 0.0, -4.0], full: [0.0; 3] },
            gate: 0,
        };
        // Full stores (or no reading) rest; 25 % energy sits three quarters of the way down.
        assert!(tank.local_mat([0.0; 3], [0.0; 3], None).is_none());
        assert!(tank.local_mat([0.0; 3], [0.0; 3], Some([0.0, 1.0])).is_none());
        let low = tank.local_mat([0.0; 3], [0.0; 3], Some([1.0, 0.25])).unwrap();
        assert!((low[3][2] + 3.0).abs() < 1e-5, "{low:?}");
        let turn =
            IdleBone { bone: 0, motion: IdleMotion::Turn { axis: 1, rad_per_sec: 1.0, goal_rad: -0.5 }, gate: 0 };
        let a = turn.local_mat([0.0; 3], [9.0, 0.0, 0.0], None).unwrap();
        let b = turn.local_mat([0.0; 3], [0.5, 0.0, 0.0], None).unwrap();
        assert_eq!(a, b, "turns hold at the goal");
        let hold = IdleBone { bone: 0, motion: IdleMotion::Hold { goal: [0.0, 2.0, 0.0], speed: 1.0 }, gate: 0 };
        assert!((hold.local_mat([0.0; 3], [1.0, 0.0, 0.0], None).unwrap()[3][1] - 1.0).abs() < 1e-5);
        assert!((hold.local_mat([0.0; 3], [30.0, 0.0, 0.0], None).unwrap()[3][1] - 2.0).abs() < 1e-5);
        let pp = IdleBone { bone: 0, motion: IdleMotion::PingPong { goal: [0.0, 0.0, 1.0], speed: 1.0 }, gate: 0 };
        assert!((pp.local_mat([1.0, 0.0, 0.0], [0.0; 3], None).unwrap()[3][2] - 1.0).abs() < 1e-5);
        assert!(pp.local_mat([2.0, 0.0, 0.0], [0.0; 3], None).is_none(), "back at rest after a full cycle");
    }

    fn build_synthetic_sca() -> Vec<u8> {
        let mut out = Vec::new();
        let names = b"Root\0Turret\0";
        let names_off = 36u32;
        let links_off = names_off + names.len() as u32;
        let anim_off = links_off + 8;
        let frame_size = 8 + 2 * 28u32;

        out.extend_from_slice(b"ANIM");
        out.extend_from_slice(&5u32.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes()); // frames
        out.extend_from_slice(&1.0f32.to_le_bytes()); // duration
        out.extend_from_slice(&2u32.to_le_bytes()); // bones
        out.extend_from_slice(&names_off.to_le_bytes());
        out.extend_from_slice(&links_off.to_le_bytes());
        out.extend_from_slice(&anim_off.to_le_bytes());
        out.extend_from_slice(&frame_size.to_le_bytes());

        out.extend_from_slice(names);
        out.extend_from_slice(&(-1i32).to_le_bytes());
        out.extend_from_slice(&0i32.to_le_bytes());

        // Root delta
        for v in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0] {
            out.extend_from_slice(&v.to_le_bytes());
        }

        // Frame 0 at t=0.0
        out.extend_from_slice(&0.0f32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for v in [
            0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, // Root
            0.0f32, 2.0, 0.0, 1.0, 0.0, 0.0, 0.0, // Turret
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }

        // Frame 1 at t=1.0: Turret moves +2m in X and rotates 90 deg around Y (w=c=0.7071, y=0.7071)
        let s = std::f32::consts::FRAC_1_SQRT_2;
        out.extend_from_slice(&1.0f32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for v in [
            0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, // Root
            2.0f32, 2.0, 0.0, s, 0.0, s, 0.0, // Turret
        ] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    #[test]
    fn parses_synthetic_sca_and_interpolates_slerp() {
        let bytes = build_synthetic_sca();
        let sca = ScaAnimation::parse(&bytes).expect("parse synthetic sca");
        assert_eq!(sca.version, 5);
        assert_eq!(sca.bone_names, vec!["Root", "Turret"]);
        assert_eq!(sca.parent_links, vec![-1, 0]);
        assert_eq!(sca.frame_count(), 2);

        let mid = sca.sample_local(0.5, false);
        assert!((mid[1].position[0] - 1.0).abs() < 1e-4);
        assert!((mid[1].position[1] - 2.0).abs() < 1e-4);
        let q = mid[1].rotation_wxyz;
        // 45 deg around Y: cos(22.5)=0.9239, sin(22.5)=0.3827
        assert!((q[0] - 0.9239).abs() < 1e-3);
        assert!((q[2] - 0.3827).abs() < 1e-3);
    }

    #[test]
    fn rejects_invalid_or_truncated_sca() {
        assert!(ScaAnimation::parse(b"NOPE0000").is_err());
        let mut bad = build_synthetic_sca();
        bad.truncate(40);
        assert!(ScaAnimation::parse(&bad).is_err());
    }

    #[test]
    fn skin_matrices_rest_is_identity_and_turret_propagates_to_child() {
        // Bone 0 at (0, 1, 0); Bone 1 (Turret) child at +(0, 1, 0) -> bind global (0, 2, 0);
        // Bone 2 (Muzzle) child of Turret at +(0, 0, 1) -> bind global (0, 2, 1).
        let bones = vec![
            SkinBoneRef {
                name: "Hull",
                parent_index: -1,
                position: [0.0, 1.0, 0.0],
                rotation_wxyz: [1.0, 0.0, 0.0, 0.0],
                inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -1.0, 0.0, 1.0],
            },
            SkinBoneRef {
                name: "Turret",
                parent_index: 0,
                position: [0.0, 1.0, 0.0],
                rotation_wxyz: [1.0, 0.0, 0.0, 0.0],
                inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -2.0, 0.0, 1.0],
            },
            SkinBoneRef {
                name: "Muzzle",
                parent_index: 1,
                position: [0.0, 0.0, 1.0],
                rotation_wxyz: [1.0, 0.0, 0.0, 0.0],
                inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -2.0, -1.0, 1.0],
            },
        ];

        // Rest pose must be identity even with normalization offset & scale
        let rest = compute_skin_matrices(&bones, None, None, None, [1.0, 0.5, -2.0], 0.5);
        for (bi, m) in rest.iter().enumerate() {
            for (c, col) in m.iter().enumerate() {
                for (r, &v) in col.iter().enumerate() {
                    let expected = if c == r { 1.0 } else { 0.0 };
                    assert!((v - expected).abs() < 1e-4, "bone {bi} [{c}][{r}] = {v} != {expected}");
                }
            }
        }

        // Rotate Turret +90 deg around Y (unit scale at origin): Muzzle at bind (0, 2, 1) -> (1, 2, 0)
        let rot = compute_skin_matrices(
            &bones,
            None,
            Some(("turret", std::f32::consts::FRAC_PI_2)),
            None,
            [0.0, 0.0, 0.0],
            1.0,
        );
        let m = &rot[2];
        let vx = m[0][0] * 0.0 + m[1][0] * 2.0 + m[2][0] * 1.0 + m[3][0];
        let vy = m[0][1] * 0.0 + m[1][1] * 2.0 + m[2][1] * 1.0 + m[3][1];
        let vz = m[0][2] * 0.0 + m[1][2] * 2.0 + m[2][2] * 1.0 + m[3][2];
        assert!((vx - 1.0).abs() < 1e-4 && (vy - 2.0).abs() < 1e-4 && vz.abs() < 1e-4);
    }

    #[test]
    fn anim_mode_selection_and_time_wrapping() {
        assert_eq!(select_anim_mode(true, true, true), AnimMode::Walk);
        assert_eq!(select_anim_mode(true, false, true), AnimMode::Idle);
        assert_eq!(select_anim_mode(false, true, true), AnimMode::Idle);
        assert_eq!(select_anim_mode(false, true, false), AnimMode::Rest);
        assert_eq!(select_anim_mode(true, false, false), AnimMode::Rest);

        assert!((wrap_anim_time(2.5, 1.0) - 0.5).abs() < 1e-5);
        assert!((wrap_anim_time(-0.25, 1.0) - 0.75).abs() < 1e-5);
        assert_eq!(wrap_anim_time(3.0, 0.0), 0.0);
        assert_eq!(wrap_anim_time(f32::NAN, 1.0), 0.0);
        assert_eq!(wrap_anim_time(f32::INFINITY, 2.0), 0.0);
        let w = wrap_anim_time(1e9, 2.53);
        assert!((0.0..2.53).contains(&w));

        let pi = std::f32::consts::PI;
        assert!((wrap_angle_pi(3.0 * pi) - pi).abs() < 1e-4);
        assert!((wrap_angle_pi(-pi / 2.0) + pi / 2.0).abs() < 1e-5);
        assert!((wrap_angle_pi(2.0 * pi + 0.1) - 0.1).abs() < 1e-4);
    }

    #[test]
    fn bone_remap_by_name_is_case_insensitive() {
        let target = ["UEL0001", "Torso", "Head", "Missing"];
        let source = ["torso", "uel0001", "HEAD"];
        assert_eq!(remap_bones_by_name(&target, &source), vec![Some(1), Some(0), Some(2), None]);
        let sca = ScaAnimation::parse(&build_synthetic_sca()).unwrap();
        assert!(AnimClip::new(sca.clone(), &["Nope"]).is_none());
        let clip = AnimClip::new(sca, &["turret", "root"]).unwrap();
        assert_eq!(clip.remap, vec![Some(1), Some(0)]);
    }

    #[test]
    fn unit_rig_walk_palette_differs_from_rest_and_loops() {
        let id = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mk = |name: &str, parent: i32, pos: [f32; 3], inv_t: [f32; 3]| crate::scm::ScmBone {
            inv_bind_pose: [
                id[0], id[1], id[2], id[3], id[4], id[5], id[6], id[7], id[8], id[9], id[10], id[11], inv_t[0],
                inv_t[1], inv_t[2], 1.0,
            ],
            name: name.to_string(),
            parent_index: parent,
            position: pos,
            rotation: [1.0, 0.0, 0.0, 0.0],
        };
        let bones =
            vec![mk("Root", -1, [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]), mk("Turret", 0, [0.0, 2.0, 0.0], [0.0, -2.0, 0.0])];
        let sca = ScaAnimation::parse(&build_synthetic_sca()).unwrap();
        let clip = AnimClip::new(sca, &["Root", "Turret"]).unwrap();
        let mut rig = UnitRig::new(bones, [0.0; 3], 1.0);
        rig.walk = Some(clip);
        rig.walk_rate = 2.0;
        assert!(rig.is_animated());
        assert_eq!(rig.mode_for(true), AnimMode::Walk);
        assert_eq!(rig.mode_for(false), AnimMode::Rest);

        // walk_rate 2 => 0.25 s render time = 0.5 s clip time; phase 0.5 adds half a cycle.
        assert!((rig.clip_time(AnimMode::Walk, 0.25, 0.0) - 0.5).abs() < 1e-5);
        assert!((rig.clip_time(AnimMode::Walk, 0.25, 0.5) - 0.0).abs() < 1e-5);
        assert_eq!(rig.clip_time(AnimMode::Rest, 5.0, 0.3), 0.0);

        let rest = rig.palette(AnimMode::Rest, 0.0, 0.0);
        let walk = rig.palette(AnimMode::Walk, 0.5, 0.0);
        // Bind-pose vertex on the turret bone at (0, 2, 0): rest keeps it, mid-walk moves +1 in X.
        let r = skin_point(&rest[1], [0.0, 2.0, 0.0]);
        let w = skin_point(&walk[1], [0.0, 2.0, 0.0]);
        assert!(r[0].abs() < 1e-4 && (r[1] - 2.0).abs() < 1e-4);
        assert!((w[0] - 1.0).abs() < 1e-3 && (w[1] - 2.0).abs() < 1e-3);
        // Clip time 0 equals the first keyframe (bind-equivalent here).
        let start = rig.palette(AnimMode::Walk, 0.0, 0.0);
        let s0 = skin_point(&start[1], [0.0, 2.0, 1.0]);
        assert!(s0[0].abs() < 1e-4 && (s0[2] - 1.0).abs() < 1e-4);
        // Normals ignore translation.
        let n = skin_dir(&walk[1], [0.0, 0.0, 1.0]);
        assert!((n[0] * n[0] + n[1] * n[1] + n[2] * n[2] - 1.0).abs() < 1e-3);
    }

    /// Hull (root) -> Turret (yaw, at y=2) -> Barrel (pitch + recoil rack, at +z 1 from turret).
    fn turret_rig() -> UnitRig {
        let mk = |name: &str, parent: i32, pos: [f32; 3], g: [f32; 3]| crate::scm::ScmBone {
            inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -g[0], -g[1], -g[2], 1.0],
            name: name.to_string(),
            parent_index: parent,
            position: pos,
            rotation: [1.0, 0.0, 0.0, 0.0],
        };
        let bones = vec![
            mk("Hull", -1, [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            mk("Turret", 0, [0.0, 2.0, 0.0], [0.0, 2.0, 0.0]),
            mk("Turret_Barrel", 1, [0.0, 0.0, 1.0], [0.0, 2.0, 1.0]),
        ];
        let mut rig = UnitRig::new(bones, [0.0; 3], 1.0);
        rig.set_weapon_bones(&["turret", "Missing"], &["TURRET_BARREL", "Turret"], &[("Turret_Barrel", -2.0)], 10.0);
        rig
    }

    #[test]
    fn weapon_bones_resolve_and_recoil_clamps() {
        let rig = turret_rig();
        assert_eq!(rig.controls.yaw_bones, vec![1]);
        // `Turret` is already a yaw bone, so it is not also pitched.
        assert_eq!(rig.controls.pitch_bones, vec![2]);
        // -2 exceeds 15% of a 10-unit span and is clamped to -1.5.
        assert_eq!(rig.controls.recoil_bones, vec![(2, -1.5)]);
        assert!(rig.has_turret() && rig.is_animated());
    }

    #[test]
    fn turret_pitch_raises_barrel_and_recoil_slides_back() {
        let rig = turret_rig();
        let rest = rig.palette_from_pose(&rig.bind_pose(), AimPose::default());
        let tip = [0.0, 2.0, 3.0]; // barrel vertex 2 units in front of the barrel pivot (0, 2, 1)
        let r = skin_point(&rest[2], tip);
        assert!((r[1] - 2.0).abs() < 1e-4 && (r[2] - 3.0).abs() < 1e-4);

        // +30 deg elevation lifts the muzzle: y = 2 + 2 sin 30 = 3, z = 1 + 2 cos 30.
        let up = rig.palette_from_pose(&rig.bind_pose(), AimPose { pitch: 30f32.to_radians(), ..AimPose::default() });
        let p = skin_point(&up[2], tip);
        assert!((p[1] - 3.0).abs() < 1e-3, "pitched tip {p:?}");
        assert!((p[2] - (1.0 + 2.0 * 30f32.to_radians().cos())).abs() < 1e-3);
        // Pitch never moves the turret ring itself.
        let ring = skin_point(&up[1], [0.5, 2.0, 0.0]);
        assert!((ring[1] - 2.0).abs() < 1e-4);

        // Full recoil slides the barrel 1.5 units back along its local Z.
        let kick = rig.palette_from_pose(&rig.bind_pose(), AimPose { recoil: 1.0, ..AimPose::default() });
        let k = skin_point(&kick[2], tip);
        assert!((k[2] - 1.5).abs() < 1e-4 && (k[1] - 2.0).abs() < 1e-4);

        // Yaw +90 deg swings the barrel tip from +Z to +X.
        let yawed =
            rig.palette_from_pose(&rig.bind_pose(), AimPose { yaw: std::f32::consts::FRAC_PI_2, ..AimPose::default() });
        let y = skin_point(&yawed[2], tip);
        assert!((y[0] - 3.0).abs() < 1e-3 && y[2].abs() < 1e-3);
    }

    #[test]
    fn aim_pitch_direct_and_ballistic() {
        // Direct fire at a target 10 up over 10 across = 45 deg.
        let p = aim_pitch(10.0, 10.0, 0.0, -0.5, 1.5);
        assert!((p - std::f32::consts::FRAC_PI_4).abs() < 1e-4);
        // Downhill shots dip, but not below the minimum.
        assert!((aim_pitch(10.0, -100.0, 0.0, -0.3, 1.0) + 0.3).abs() < 1e-6);
        // Ballistic arc of height d/4 launches at 45 deg on flat ground.
        let b = aim_pitch(40.0, 0.0, 10.0, -0.3, 1.5);
        assert!((b - std::f32::consts::FRAC_PI_4).abs() < 1e-4);
        // Clamped by the turret's pitch range.
        assert!((aim_pitch(1.0, 50.0, 0.0, -0.3, 0.5) - 0.5).abs() < 1e-6);
        assert_eq!(aim_pitch(0.0, 0.0, 0.0, -0.3, 0.5), 0.0);
    }

    #[test]
    fn recoil_curve_kicks_and_settles() {
        assert_eq!(recoil_curve(-0.01, 0.4), 0.0);
        assert_eq!(recoil_curve(0.0, 0.4), 1.0);
        assert!((recoil_curve(0.2, 0.4) - 0.25).abs() < 1e-6);
        assert_eq!(recoil_curve(0.4, 0.4), 0.0);
        assert_eq!(recoil_curve(f32::NAN, 0.4), 0.0);
        // Monotonically decreasing after the kick.
        let mut last = 1.0;
        for i in 1..40 {
            let v = recoil_curve(i as f32 * 0.01, 0.4);
            assert!(v <= last);
            last = v;
        }
    }

    #[test]
    fn crossfade_and_pose_blend() {
        assert_eq!(crossfade_weight(0.0, 0.2), 0.0);
        assert!((crossfade_weight(0.1, 0.2) - 0.5).abs() < 1e-6);
        assert_eq!(crossfade_weight(0.5, 0.2), 1.0);
        assert_eq!(crossfade_weight(0.1, 0.0), 1.0);
        assert!(crossfade_weight(0.05, 0.2) < 0.5);

        let a = vec![ScaBonePose { position: [0.0, 0.0, 0.0], rotation_wxyz: [1.0, 0.0, 0.0, 0.0] }];
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let b = vec![ScaBonePose { position: [2.0, 4.0, 0.0], rotation_wxyz: [s, 0.0, s, 0.0] }];
        let mid = blend_poses(&a, &b, 0.5);
        assert!((mid[0].position[0] - 1.0).abs() < 1e-6 && (mid[0].position[1] - 2.0).abs() < 1e-6);
        // Halfway between identity and 90 deg about Y = 45 deg.
        assert!((mid[0].rotation_wxyz[0] - 0.9239).abs() < 1e-3);
        assert_eq!(blend_poses(&a, &b, 0.0)[0].position, [0.0, 0.0, 0.0]);
        assert_eq!(blend_poses(&a, &b, 1.0)[0].position, [2.0, 4.0, 0.0]);
    }

    #[test]
    fn slew_angle_limits_rate_and_wraps() {
        assert!((slew_angle(0.0, 1.0, 0.25) - 0.25).abs() < 1e-6);
        assert!((slew_angle(0.0, 0.1, 0.25) - 0.1).abs() < 1e-6);
        // Shortest way round across +-PI.
        let pi = std::f32::consts::PI;
        let s = slew_angle(pi - 0.1, -pi + 0.1, 0.05);
        assert!((s - (pi - 0.05)).abs() < 1e-4);
    }

    #[test]
    fn one_shot_clip_clamps_and_reports_duration() {
        let sca = ScaAnimation::parse(&build_synthetic_sca()).unwrap();
        let clip = AnimClip::new(sca, &["Turret"]).unwrap();
        let death = OneShotClip { clip: clip.clone(), rate: 2.0 };
        assert!((death.play_secs() - 0.5).abs() < 1e-6);
        let mut rig = UnitRig::new(
            vec![crate::scm::ScmBone {
                inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0],
                name: "Turret".into(),
                parent_index: -1,
                position: [0.0, 2.0, 0.0],
                rotation: [1.0, 0.0, 0.0, 0.0],
            }],
            [0.0; 3],
            1.0,
        );
        rig.death.push(death);
        // Past the end a one-shot holds its last frame (x = 2) instead of wrapping to 0.
        let held = rig.sample_pose(Some(&clip), 5.0, false);
        assert!((held[0].position[0] - 2.0).abs() < 1e-4);
        let wrapped = rig.sample_pose(Some(&clip), 5.0, true);
        assert!(wrapped[0].position[0].abs() < 1e-4);
    }

    #[test]
    fn bone_norm_pos_tracks_muzzle_through_yaw_pitch_and_recoil() {
        let mk = |name: &str, parent: i32, pos: [f32; 3], g: [f32; 3]| crate::scm::ScmBone {
            inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -g[0], -g[1], -g[2], 1.0],
            name: name.to_string(),
            parent_index: parent,
            position: pos,
            rotation: [1.0, 0.0, 0.0, 0.0],
        };
        let bones = vec![
            mk("Hull", -1, [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
            mk("Turret", 0, [0.0, 2.0, 0.0], [0.0, 2.0, 0.0]),
            mk("Turret_Barrel", 1, [0.0, 0.0, 1.0], [0.0, 2.0, 1.0]),
            mk("Turret_Muzzle", 2, [0.0, 0.0, 2.0], [0.0, 2.0, 3.0]),
        ];
        let mut rig = UnitRig::new(bones, [0.0, 0.0, 0.0], 0.5);
        rig.set_weapon_bones_ex(&["Turret"], &["Turret_Barrel"], &[("Turret_Barrel", -1.0)], &["Turret_Muzzle"], 10.0);
        assert_eq!(rig.controls.muzzle_bones, vec![3]);

        // Rest: raw (0, 2, 3) * 0.5 = (0, 1, 1.5).
        let p0 = rig.bone_norm_pos(3, AimPose::default());
        assert!(p0[0].abs() < 1e-4 && (p0[1] - 1.0).abs() < 1e-4 && (p0[2] - 1.5).abs() < 1e-4);

        // +90 deg yaw rotates muzzle to raw (3, 2, 0) * 0.5 = (1.5, 1.0, 0.0).
        let py = rig.bone_norm_pos(3, AimPose { yaw: std::f32::consts::FRAC_PI_2, ..AimPose::default() });
        assert!((py[0] - 1.5).abs() < 1e-3 && (py[1] - 1.0).abs() < 1e-3 && py[2].abs() < 1e-3);

        // Full recoil slides barrel -1.0 along Z: raw (0, 2, 2) * 0.5 = (0, 1, 1).
        let pr = rig.bone_norm_pos(3, AimPose { recoil: 1.0, ..AimPose::default() });
        assert!(pr[0].abs() < 1e-4 && (pr[1] - 1.0).abs() < 1e-4 && (pr[2] - 1.0).abs() < 1e-4);
    }

    /// Phase 194: two turrets of one hull aim independently, and a stern turret's bind facing
    /// is backwards.
    #[test]
    fn per_weapon_aim_turns_only_its_own_turret() {
        let mk = |name: &str, parent: i32, pos: [f32; 3], g: [f32; 3], rot: [f32; 4]| crate::scm::ScmBone {
            inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -g[0], -g[1], -g[2], 1.0],
            name: name.to_string(),
            parent_index: parent,
            position: pos,
            rotation: rot,
        };
        let id = [1.0, 0.0, 0.0, 0.0];
        let flip = [0.0, 0.0, 1.0, 0.0]; // 180 deg about Y (wxyz)
        let bones = vec![
            mk("Hull", -1, [0.0; 3], [0.0; 3], id),
            mk("FrontTurret", 0, [0.0, 1.0, 2.0], [0.0, 1.0, 2.0], id),
            mk("FrontMuzzle", 1, [0.0, 0.0, 2.0], [0.0, 1.0, 4.0], id),
            mk("BackTurret", 0, [0.0, 1.0, -2.0], [0.0, 1.0, -2.0], flip),
            mk("BackMuzzle", 3, [0.0, 0.0, 2.0], [0.0, 1.0, -4.0], id),
        ];
        let mut rig = UnitRig::new(bones, [0.0; 3], 1.0);
        rig.set_weapon_bones_ex(&["FrontTurret", "BackTurret"], &[], &[], &["FrontMuzzle", "BackMuzzle"], 10.0);
        rig.set_weapon_aim_bones(&[
            (Some("FrontTurret"), None, vec!["FrontMuzzle"]),
            (Some("BackTurret"), None, vec!["BackMuzzle"]),
        ]);
        assert!(rig.weapon_bind_yaw(0).is_some_and(|o| o.abs() < 1e-3), "{:?}", rig.weapon_bind_yaw(0));
        assert!(
            (rig.weapon_bind_yaw(1).unwrap_or(0.0).abs() - std::f32::consts::PI).abs() < 1e-3,
            "{:?}",
            rig.weapon_bind_yaw(1)
        );
        assert_eq!(rig.controls.muzzle_bone_weapon, vec![(2, 0), (4, 1)]);

        let mut weapon_aim = [AimPose::default(); MAX_WEAPON_AIM];
        weapon_aim[0] = AimPose { yaw: std::f32::consts::FRAC_PI_2, ..AimPose::default() };
        let pal = rig.palette_from_pose_ex(
            &rig.bind_pose(),
            ProceduralPose { weapon_aim, weapon_aim_mask: 0b11, ..ProceduralPose::default() },
        );
        // Front muzzle swings about its turret at (0,1,2): (0,1,4) -> (2,1,2); the stern
        // muzzle stays aft at (0,1,-4).
        let front = skin_point(&pal[2], [0.0, 1.0, 4.0]);
        let back = skin_point(&pal[4], [0.0, 1.0, -4.0]);
        assert!((front[0] - 2.0).abs() < 1e-3 && (front[2] - 2.0).abs() < 1e-3, "{front:?}");
        assert!(back[0].abs() < 1e-3 && (back[2] + 4.0).abs() < 1e-3, "{back:?}");
    }

    #[test]
    fn procedural_bones_and_alternating_recoil_work() {
        let mk = |name: &str, parent: i32, pos: [f32; 3], g: [f32; 3]| crate::scm::ScmBone {
            inv_bind_pose: [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -g[0], -g[1], -g[2], 1.0],
            name: name.to_string(),
            parent_index: parent,
            position: pos,
            rotation: [1.0, 0.0, 0.0, 0.0],
        };
        let bones = vec![
            mk("Root", -1, [0.0; 3], [0.0; 3]),
            mk("Barrel_L", 0, [-1.0, 1.0, 0.0], [-1.0, 1.0, 0.0]),
            mk("Barrel_R", 0, [1.0, 1.0, 0.0], [1.0, 1.0, 0.0]),
            mk("Wheel01", 0, [0.0, 0.5, 1.0], [0.0, 0.5, 1.0]),
            mk("Radar_Dish", 0, [0.0, 3.0, 0.0], [0.0, 3.0, 0.0]),
            mk("Pad_Left", 0, [-2.0, 0.0, 0.0], [-2.0, 0.0, 0.0]),
            mk("Attachpoint_Med_01", 0, [0.0, -1.0, 0.0], [0.0, -1.0, 0.0]),
            mk("Build_Muzzle", 0, [0.0, 2.0, 1.0], [0.0, 2.0, 1.0]),
        ];
        let mut rig = UnitRig::new(bones, [0.0; 3], 1.0);
        rig.set_weapon_bones_ex(&[], &[], &[("Barrel_L", -1.0), ("Barrel_R", -1.0)], &[], 10.0);
        rig.set_build_bones(&["Build_Muzzle"], Some("Attachpoint_Med_01"));
        rig.detect_procedural_bones(false, false, true, true, true, true);
        assert_eq!(rig.controls.wheel_bones, vec![3]);
        // A bone holding a whole row of wheels never spins (UEL0208 `L_Wheels`).
        let mut row = UnitRig::new(
            vec![mk("Root", -1, [0.0; 3], [0.0; 3]), mk("L_Wheels", 0, [1.0, 0.5, 0.0], [1.0, 0.5, 0.0])],
            [0.0; 3],
            1.0,
        );
        row.detect_procedural_bones(false, false, false, false, true, true);
        assert!(row.controls.wheel_bones.is_empty());
        // A dozer's `blade` is no propeller (Rustborn bulldozer); an aircraft's still spins.
        let dozer = || {
            UnitRig::new(
                vec![mk("root", -1, [0.0; 3], [0.0; 3]), mk("blade", 0, [0.0, 0.2, 0.6], [0.0, 0.2, 0.6])],
                [0.0; 3],
                1.0,
            )
        };
        let mut land = dozer();
        land.detect_procedural_bones(false, false, false, false, true, true);
        assert!(land.controls.spinner_bones.is_empty());
        let mut air = dozer();
        air.detect_procedural_bones(true, false, false, false, false, true);
        assert_eq!(air.controls.spinner_bones, vec![1]);
        // Phase 210: an FA unit moves no bone by its name, only transport slots stay.
        let mut fa = UnitRig::new(rig.bones.clone(), [0.0; 3], 1.0);
        fa.detect_procedural_bones(true, false, true, true, true, false);
        assert!(fa.name_motion_bones().is_empty(), "{:?}", fa.name_motion_bones());
        assert_eq!(fa.controls.transport_attach_bones, vec![(6, 2)]);
        assert_eq!(rig.controls.spinner_bones, vec![4]);
        assert_eq!(rig.controls.door_bones, vec![(5, -1.0)]);
        assert_eq!(rig.controls.transport_attach_bones, vec![(6, 2)]);
        assert_eq!(rig.controls.build_effect_bones, vec![7]);
        assert_eq!(rig.controls.build_attach_bone, Some(6));

        // Alternating recoil: shot_seq=0 kicks Barrel_L fully and Barrel_R lightly; shot_seq=1 swaps.
        let p0 = rig.palette_from_pose_ex(
            &rig.bind_pose(),
            ProceduralPose {
                aim: AimPose { recoil: 1.0, ..AimPose::default() },
                shot_seq: 0,
                door_open: 1.0,
                ..ProceduralPose::default()
            },
        );
        let p1 = rig.palette_from_pose_ex(
            &rig.bind_pose(),
            ProceduralPose {
                aim: AimPose { recoil: 1.0, ..AimPose::default() },
                shot_seq: 1,
                door_open: 0.0,
                ..ProceduralPose::default()
            },
        );
        let l0 = skin_point(&p0[1], [-1.0, 1.0, 2.0]);
        let r0 = skin_point(&p0[2], [1.0, 1.0, 2.0]);
        let l1 = skin_point(&p1[1], [-1.0, 1.0, 2.0]);
        let r1 = skin_point(&p1[2], [1.0, 1.0, 2.0]);
        assert!(l0[2] < r0[2] - 0.5, "shot 0 kicks left barrel harder: {l0:?} vs {r0:?}");
        assert!(r1[2] < l1[2] - 0.5, "shot 1 kicks right barrel harder: {l1:?} vs {r1:?}");
        // Procedural door swings Pad_Left when door_open=1.
        let d_open = skin_point(&p0[5], [-2.0, 1.0, 0.0]);
        let d_closed = skin_point(&p1[5], [-2.0, 1.0, 0.0]);
        assert!((d_open[0] - d_closed[0]).abs() > 0.2);
    }
}
