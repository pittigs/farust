//! Phase 109: deterministic camera scripts for offline clip rendering and shareable clip links.
//!
//! Every mode steps purely from simulation/game time (`dt = 1.0 / fps`) with zero wall-clock
//! input so repeated renders produce bit-identical camera matrices on every frame.

use crate::camera::OrbitCamera;
use crate::clip::highlights::DeathEvent;
use crate::play::{PlaySession, sample_terrain_y};
use crate::scmap::ScMap;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{ArmyId, Role, Skirmish, UnitId};

/// Default camera angles (degrees) and framing distances (meters).
pub const DEFAULT_YAW_DEG: f32 = 0.0;
pub const DEFAULT_PITCH_DEG: f32 = 45.0;
pub const DEFAULT_FIXED_DIST: f32 = 140.0;
pub const DEFAULT_ORBIT_DIST: f32 = 130.0;
pub const DEFAULT_ORBIT_RATE_DEG_S: f32 = 10.0;
pub const DEFAULT_FOLLOW_DIST: f32 = 95.0;

/// Maximum keyframes accepted in a parsed camera script (bounds untrusted clip links).
pub const MAX_KEYFRAMES: usize = 256;

/// One keyframe in a `CameraScript::Keyframes` camera path.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraKeyframe {
    /// Seconds relative to the start of the clip (`>= 0.0`).
    pub time_s: f32,
    /// Target X in world meters.
    pub x: f32,
    /// Target Z in world meters.
    pub z: f32,
    /// Orbit distance in meters.
    pub distance: f32,
    /// Orbit yaw in degrees.
    pub yaw_deg: f32,
    /// Orbit pitch in degrees (`5..=86`).
    pub pitch_deg: f32,
}

/// Canonical, serializable camera program for a clip.
#[derive(Debug, Clone, PartialEq)]
pub enum CameraScript {
    /// Smoothly tracks active combat centroids across `[from, to]` using pre-scanned deaths
    /// (falling back to the armies' frontline if no deaths occur in the window).
    FollowFight { distance: Option<f32>, yaw_deg: f32, pitch_deg: f32 },
    /// Static camera looking at `target` (or the fight/frontline focus if `None`).
    Fixed { target: Option<(f32, f32)>, distance: f32, yaw_deg: f32, pitch_deg: f32 },
    /// Constant-speed orbit around `target` (or the fight/frontline focus if `None`).
    Orbit { target: Option<(f32, f32)>, distance: f32, yaw_deg: f32, pitch_deg: f32, rate_deg_s: f32 },
    /// Tracks a specific unit id (holding its final spot if destroyed).
    FollowUnit { unit_id: UnitId, distance: f32, yaw_deg: f32, pitch_deg: f32 },
    /// Tracks an army's commander (holding its final spot if destroyed).
    FollowAcu { army: ArmyId, distance: f32, yaw_deg: f32, pitch_deg: f32 },
    /// Explicit smoothstepped keyframes (sorted ascending by `time_s`).
    Keyframes(Vec<CameraKeyframe>),
}

impl Default for CameraScript {
    fn default() -> Self {
        Self::FollowFight { distance: None, yaw_deg: DEFAULT_YAW_DEG, pitch_deg: DEFAULT_PITCH_DEG }
    }
}

fn parse_finite(s: &str, label: &str) -> Result<f32, String> {
    let v: f32 = s.trim().parse().map_err(|_| format!("invalid {label} '{s}'"))?;
    if !v.is_finite() {
        return Err(format!("non-finite {label} '{s}'"));
    }
    Ok(v)
}

fn parse_dist(s: &str) -> Result<f32, String> {
    let d = parse_finite(s, "distance")?;
    if !(10.0..=2500.0).contains(&d) {
        return Err(format!("camera distance {d} outside 10..=2500 m"));
    }
    Ok(d)
}

fn parse_pitch(s: &str) -> Result<f32, String> {
    let p = parse_finite(s, "pitch")?;
    if !(5.0..=86.0).contains(&p) {
        return Err(format!("camera pitch {p} outside 5..=86 degrees"));
    }
    Ok(p)
}

fn fmt_num(v: f32) -> String {
    // Round to 2 decimal places and trim trailing zeros so specs are compact and canonical.
    let r = (v * 100.0).round() / 100.0;
    let r = if r == 0.0 { 0.0 } else { r };
    let s = format!("{r:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" { "0".to_string() } else { s.to_string() }
}

impl CameraScript {
    /// Parses a CLI / clip-link camera specification:
    /// - `follow-fight` | `follow-fight:DIST[,YAW,PITCH]`
    /// - `fixed` | `fixed:X,Z[,DIST[,YAW,PITCH]]`
    /// - `orbit` | `orbit:X,Z,DIST[,YAW,PITCH,RATE]`
    /// - `follow:<UNIT_ID>[,DIST[,YAW,PITCH]]`
    /// - `follow:acu:<ARMY>[,DIST[,YAW,PITCH]]`
    /// - `script:T,X,Z,DIST,YAW,PITCH;...`
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("empty camera specification".to_string());
        }
        let (mode, rest) = match trimmed.split_once(':') {
            Some((m, r)) => (m.trim().to_ascii_lowercase(), Some(r.trim())),
            None => (trimmed.to_ascii_lowercase(), None),
        };
        match mode.as_str() {
            "follow-fight" | "fight" | "auto" => {
                let Some(r) = rest.filter(|s| !s.is_empty()) else {
                    return Ok(Self::default());
                };
                let parts: Vec<&str> = r.split(',').collect();
                match parts.len() {
                    1 => Ok(Self::FollowFight {
                        distance: Some(parse_dist(parts[0])?),
                        yaw_deg: DEFAULT_YAW_DEG,
                        pitch_deg: DEFAULT_PITCH_DEG,
                    }),
                    3 => Ok(Self::FollowFight {
                        distance: Some(parse_dist(parts[0])?),
                        yaw_deg: parse_finite(parts[1], "yaw")?,
                        pitch_deg: parse_pitch(parts[2])?,
                    }),
                    _ => Err("expected follow-fight[:DIST[,YAW,PITCH]]".to_string()),
                }
            }
            "fixed" => {
                let Some(r) = rest.filter(|s| !s.is_empty()) else {
                    return Ok(Self::Fixed {
                        target: None,
                        distance: DEFAULT_FIXED_DIST,
                        yaw_deg: DEFAULT_YAW_DEG,
                        pitch_deg: DEFAULT_PITCH_DEG,
                    });
                };
                let parts: Vec<&str> = r.split(',').collect();
                match parts.len() {
                    2 => Ok(Self::Fixed {
                        target: Some((parse_finite(parts[0], "x")?, parse_finite(parts[1], "z")?)),
                        distance: DEFAULT_FIXED_DIST,
                        yaw_deg: DEFAULT_YAW_DEG,
                        pitch_deg: DEFAULT_PITCH_DEG,
                    }),
                    3 => Ok(Self::Fixed {
                        target: Some((parse_finite(parts[0], "x")?, parse_finite(parts[1], "z")?)),
                        distance: parse_dist(parts[2])?,
                        yaw_deg: DEFAULT_YAW_DEG,
                        pitch_deg: DEFAULT_PITCH_DEG,
                    }),
                    5 => Ok(Self::Fixed {
                        target: Some((parse_finite(parts[0], "x")?, parse_finite(parts[1], "z")?)),
                        distance: parse_dist(parts[2])?,
                        yaw_deg: parse_finite(parts[3], "yaw")?,
                        pitch_deg: parse_pitch(parts[4])?,
                    }),
                    _ => Err("expected fixed[:X,Z[,DIST[,YAW,PITCH]]]".to_string()),
                }
            }
            "orbit" => {
                let Some(r) = rest.filter(|s| !s.is_empty()) else {
                    return Ok(Self::Orbit {
                        target: None,
                        distance: DEFAULT_ORBIT_DIST,
                        yaw_deg: DEFAULT_YAW_DEG,
                        pitch_deg: 42.0,
                        rate_deg_s: DEFAULT_ORBIT_RATE_DEG_S,
                    });
                };
                let parts: Vec<&str> = r.split(',').collect();
                match parts.len() {
                    2 => Ok(Self::Orbit {
                        target: Some((parse_finite(parts[0], "x")?, parse_finite(parts[1], "z")?)),
                        distance: DEFAULT_ORBIT_DIST,
                        yaw_deg: DEFAULT_YAW_DEG,
                        pitch_deg: 42.0,
                        rate_deg_s: DEFAULT_ORBIT_RATE_DEG_S,
                    }),
                    3 => Ok(Self::Orbit {
                        target: Some((parse_finite(parts[0], "x")?, parse_finite(parts[1], "z")?)),
                        distance: parse_dist(parts[2])?,
                        yaw_deg: DEFAULT_YAW_DEG,
                        pitch_deg: 42.0,
                        rate_deg_s: DEFAULT_ORBIT_RATE_DEG_S,
                    }),
                    6 => Ok(Self::Orbit {
                        target: Some((parse_finite(parts[0], "x")?, parse_finite(parts[1], "z")?)),
                        distance: parse_dist(parts[2])?,
                        yaw_deg: parse_finite(parts[3], "yaw")?,
                        pitch_deg: parse_pitch(parts[4])?,
                        rate_deg_s: parse_finite(parts[5], "orbit rate")?,
                    }),
                    _ => Err("expected orbit[:X,Z[,DIST[,YAW,PITCH,RATE]]]".to_string()),
                }
            }
            "follow" | "follow-unit" => {
                let r =
                    rest.filter(|s| !s.is_empty()).ok_or("expected follow:<UNIT_ID|acu:ARMY>[,DIST[,YAW,PITCH]]")?;
                if let Some(acu_rest) = r.strip_prefix("acu:").or_else(|| r.strip_prefix("ACU:")) {
                    let parts: Vec<&str> = acu_rest.split(',').collect();
                    let army: ArmyId = parts[0].trim().parse().map_err(|_| format!("invalid army '{}'", parts[0]))?;
                    let (distance, yaw_deg, pitch_deg) = parse_follow_tail(&parts[1..])?;
                    return Ok(Self::FollowAcu { army, distance, yaw_deg, pitch_deg });
                }
                let parts: Vec<&str> = r.split(',').collect();
                let unit_id: UnitId = parts[0].trim().parse().map_err(|_| format!("invalid unit id '{}'", parts[0]))?;
                let (distance, yaw_deg, pitch_deg) = parse_follow_tail(&parts[1..])?;
                Ok(Self::FollowUnit { unit_id, distance, yaw_deg, pitch_deg })
            }
            "follow-acu" => {
                let r = rest.filter(|s| !s.is_empty()).ok_or("expected follow-acu:<ARMY>[,DIST[,YAW,PITCH]]")?;
                let parts: Vec<&str> = r.split(',').collect();
                let army: ArmyId = parts[0].trim().parse().map_err(|_| format!("invalid army '{}'", parts[0]))?;
                let (distance, yaw_deg, pitch_deg) = parse_follow_tail(&parts[1..])?;
                Ok(Self::FollowAcu { army, distance, yaw_deg, pitch_deg })
            }
            "script" | "keyframes" => {
                let r = rest.filter(|s| !s.is_empty()).ok_or("expected script:T,X,Z,DIST,YAW,PITCH;...")?;
                let mut frames = Vec::new();
                for seg in r.split(';') {
                    let seg = seg.trim();
                    if seg.is_empty() {
                        continue;
                    }
                    if frames.len() >= MAX_KEYFRAMES {
                        return Err(format!("camera script exceeds maximum of {MAX_KEYFRAMES} keyframes"));
                    }
                    let parts: Vec<&str> = seg.split(',').collect();
                    if parts.len() != 6 {
                        return Err(format!("invalid keyframe '{seg}' (expected T,X,Z,DIST,YAW,PITCH)"));
                    }
                    let time_s = parse_finite(parts[0], "time")?;
                    if time_s < 0.0 {
                        return Err(format!("negative keyframe time {time_s}"));
                    }
                    frames.push(CameraKeyframe {
                        time_s,
                        x: parse_finite(parts[1], "x")?,
                        z: parse_finite(parts[2], "z")?,
                        distance: parse_dist(parts[3])?,
                        yaw_deg: parse_finite(parts[4], "yaw")?,
                        pitch_deg: parse_pitch(parts[5])?,
                    });
                }
                if frames.is_empty() {
                    return Err("camera script has no keyframes".to_string());
                }
                for w in frames.windows(2) {
                    if w[1].time_s < w[0].time_s {
                        return Err("camera script keyframe times must be non-decreasing".to_string());
                    }
                }
                Ok(Self::Keyframes(frames))
            }
            other => {
                Err(format!("unknown camera mode '{other}' (expected follow-fight, fixed, orbit, follow, or script)"))
            }
        }
    }

    /// Formats the camera script into its canonical compact specification string.
    pub fn to_spec(&self) -> String {
        match self {
            Self::FollowFight { distance: None, yaw_deg, pitch_deg }
                if (*yaw_deg - DEFAULT_YAW_DEG).abs() < 0.01 && (*pitch_deg - DEFAULT_PITCH_DEG).abs() < 0.01 =>
            {
                "follow-fight".to_string()
            }
            Self::FollowFight { distance, yaw_deg, pitch_deg } => {
                let d = distance.unwrap_or(130.0);
                if (*yaw_deg - DEFAULT_YAW_DEG).abs() < 0.01 && (*pitch_deg - DEFAULT_PITCH_DEG).abs() < 0.01 {
                    format!("follow-fight:{}", fmt_num(d))
                } else {
                    format!("follow-fight:{},{},{}", fmt_num(d), fmt_num(*yaw_deg), fmt_num(*pitch_deg))
                }
            }
            Self::Fixed { target: None, .. } => "fixed".to_string(),
            Self::Fixed { target: Some((x, z)), distance, yaw_deg, pitch_deg } => format!(
                "fixed:{},{},{},{},{}",
                fmt_num(*x),
                fmt_num(*z),
                fmt_num(*distance),
                fmt_num(*yaw_deg),
                fmt_num(*pitch_deg)
            ),
            Self::Orbit { target: None, .. } => "orbit".to_string(),
            Self::Orbit { target: Some((x, z)), distance, yaw_deg, pitch_deg, rate_deg_s } => format!(
                "orbit:{},{},{},{},{},{}",
                fmt_num(*x),
                fmt_num(*z),
                fmt_num(*distance),
                fmt_num(*yaw_deg),
                fmt_num(*pitch_deg),
                fmt_num(*rate_deg_s)
            ),
            Self::FollowUnit { unit_id, distance, yaw_deg, pitch_deg } => {
                if (*distance - DEFAULT_FOLLOW_DIST).abs() < 0.01
                    && (*yaw_deg - DEFAULT_YAW_DEG).abs() < 0.01
                    && (*pitch_deg - DEFAULT_PITCH_DEG).abs() < 0.01
                {
                    format!("follow:{unit_id}")
                } else {
                    format!("follow:{unit_id},{},{},{}", fmt_num(*distance), fmt_num(*yaw_deg), fmt_num(*pitch_deg))
                }
            }
            Self::FollowAcu { army, distance, yaw_deg, pitch_deg } => {
                if (*distance - DEFAULT_FOLLOW_DIST).abs() < 0.01
                    && (*yaw_deg - DEFAULT_YAW_DEG).abs() < 0.01
                    && (*pitch_deg - DEFAULT_PITCH_DEG).abs() < 0.01
                {
                    format!("follow:acu:{army}")
                } else {
                    format!("follow:acu:{army},{},{},{}", fmt_num(*distance), fmt_num(*yaw_deg), fmt_num(*pitch_deg))
                }
            }
            Self::Keyframes(frames) => {
                let parts: Vec<String> = frames
                    .iter()
                    .map(|k| {
                        format!(
                            "{},{},{},{},{},{}",
                            fmt_num(k.time_s),
                            fmt_num(k.x),
                            fmt_num(k.z),
                            fmt_num(k.distance),
                            fmt_num(k.yaw_deg),
                            fmt_num(k.pitch_deg)
                        )
                    })
                    .collect();
                format!("script:{}", parts.join(";"))
            }
        }
    }

    /// World focus hint `(x_milli, z_milli)` for jumping directly to this clip in the interactive
    /// replay viewer when no pre-scanned deaths are available.
    pub fn focus_hint_milli(&self) -> Option<(i64, i64)> {
        match self {
            Self::Fixed { target: Some((x, z)), .. } | Self::Orbit { target: Some((x, z)), .. } => {
                Some(((*x * SCALE as f32).round() as i64, (*z * SCALE as f32).round() as i64))
            }
            Self::Keyframes(frames) => {
                frames.first().map(|k| ((k.x * SCALE as f32).round() as i64, (k.z * SCALE as f32).round() as i64))
            }
            _ => None,
        }
    }
}

fn parse_follow_tail(tail: &[&str]) -> Result<(f32, f32, f32), String> {
    match tail.len() {
        0 => Ok((DEFAULT_FOLLOW_DIST, DEFAULT_YAW_DEG, DEFAULT_PITCH_DEG)),
        1 => Ok((parse_dist(tail[0])?, DEFAULT_YAW_DEG, DEFAULT_PITCH_DEG)),
        3 => Ok((parse_dist(tail[0])?, parse_finite(tail[1], "yaw")?, parse_pitch(tail[2])?)),
        _ => Err("expected optional [,DIST[,YAW,PITCH]]".to_string()),
    }
}

// ---------------------------------------------------------------------------
// Deterministic offline camera controller
// ---------------------------------------------------------------------------

/// Drives an [`OrbitCamera`] strictly from game time and deterministic sim observations.
pub struct CameraController {
    script: CameraScript,
    bounds: (f32, f32),
    from_secs: f64,
    clip_deaths: Vec<(f64, f32, f32, f32)>, // (game_secs, x_m, z_m, mass_weight)
    anchor_xz: (f32, f32),
    cur_xz: (f32, f32),
    cur_dist: f32,
    initialized: bool,
}

impl CameraController {
    pub fn new(
        script: CameraScript,
        scmap: &ScMap,
        world: &Skirmish,
        clip_deaths: &[DeathEvent],
        from_secs: f64,
    ) -> Self {
        let bounds = (scmap.map_width.max(32.0), scmap.map_height.max(32.0));
        let deaths: Vec<(f64, f32, f32, f32)> = clip_deaths
            .iter()
            .map(|d| {
                (
                    d.tick as f64 / TICK_HZ as f64,
                    d.pos.0 as f32 / SCALE as f32,
                    d.pos.1 as f32 / SCALE as f32,
                    (d.mass_milli.max(SCALE) as f32 / SCALE as f32)
                        * if d.is_acu() {
                            8.0
                        } else if d.is_experimental() {
                            4.0
                        } else {
                            1.0
                        },
                )
            })
            .collect();
        let anchor_xz = weighted_death_centroid(&deaths).unwrap_or_else(|| frontline_focus(world, bounds));
        Self {
            script,
            bounds,
            from_secs,
            clip_deaths: deaths,
            anchor_xz,
            cur_xz: anchor_xz,
            cur_dist: DEFAULT_FIXED_DIST,
            initialized: false,
        }
    }

    /// Evaluates/advances the camera for frame time `game_secs` with fixed frame step `dt_s`.
    pub fn update(
        &mut self,
        camera: &mut OrbitCamera,
        session: &PlaySession,
        scmap: &ScMap,
        game_secs: f64,
        dt_s: f32,
    ) {
        let rel_s = (game_secs - self.from_secs).max(0.0) as f32;
        camera.strategic_tilt = true;
        match self.script.clone() {
            CameraScript::FollowFight { distance, yaw_deg, pitch_deg } => {
                let (desired_xz, spread_m) = self.fight_target_at(game_secs, &session.world);
                let desired_dist = distance.unwrap_or_else(|| (spread_m * 2.4).clamp(85.0, 210.0));
                if !self.initialized {
                    self.cur_xz = desired_xz;
                    self.cur_dist = desired_dist;
                    self.initialized = true;
                } else {
                    let k = 1.0 - (-dt_s.max(0.0) * 2.2).exp();
                    self.cur_xz.0 += (desired_xz.0 - self.cur_xz.0) * k;
                    self.cur_xz.1 += (desired_xz.1 - self.cur_xz.1) * k;
                    self.cur_dist += (desired_dist - self.cur_dist) * k;
                }
                self.apply_pose(camera, scmap, self.cur_xz, self.cur_dist, yaw_deg, pitch_deg);
            }
            CameraScript::Fixed { target, distance, yaw_deg, pitch_deg } => {
                let xz = target.unwrap_or(self.anchor_xz);
                self.cur_xz = xz;
                self.cur_dist = distance;
                self.initialized = true;
                self.apply_pose(camera, scmap, xz, distance, yaw_deg, pitch_deg);
            }
            CameraScript::Orbit { target, distance, yaw_deg, pitch_deg, rate_deg_s } => {
                let xz = target.unwrap_or(self.anchor_xz);
                self.cur_xz = xz;
                self.cur_dist = distance;
                self.initialized = true;
                let yaw = yaw_deg + rate_deg_s * rel_s;
                self.apply_pose(camera, scmap, xz, distance, yaw, pitch_deg);
            }
            CameraScript::FollowUnit { unit_id, distance, yaw_deg, pitch_deg } => {
                let desired = session.world.unit(unit_id).map(|u| session.unit_visual_xz(u)).unwrap_or(self.cur_xz);
                self.track_smooth(desired, distance, dt_s, 6.0);
                self.apply_pose(camera, scmap, self.cur_xz, self.cur_dist, yaw_deg, pitch_deg);
            }
            CameraScript::FollowAcu { army, distance, yaw_deg, pitch_deg } => {
                let desired = session
                    .world
                    .units()
                    .find(|u| u.alive && u.army == army && u.role == Role::Commander)
                    .map(|u| session.unit_visual_xz(u))
                    .unwrap_or(self.cur_xz);
                self.track_smooth(desired, distance, dt_s, 5.0);
                self.apply_pose(camera, scmap, self.cur_xz, self.cur_dist, yaw_deg, pitch_deg);
            }
            CameraScript::Keyframes(ref frames) => {
                let (xz, dist, yaw_deg, pitch_deg) = eval_keyframes(frames, rel_s);
                self.cur_xz = xz;
                self.cur_dist = dist;
                self.initialized = true;
                self.apply_pose(camera, scmap, xz, dist, yaw_deg, pitch_deg);
            }
        }
    }

    fn track_smooth(&mut self, desired: (f32, f32), distance: f32, dt_s: f32, rate: f32) {
        if !self.initialized {
            self.cur_xz = desired;
            self.cur_dist = distance;
            self.initialized = true;
        } else {
            let k = 1.0 - (-dt_s.max(0.0) * rate).exp();
            self.cur_xz.0 += (desired.0 - self.cur_xz.0) * k;
            self.cur_xz.1 += (desired.1 - self.cur_xz.1) * k;
            self.cur_dist += (distance - self.cur_dist) * k;
        }
    }

    fn apply_pose(
        &self,
        camera: &mut OrbitCamera,
        scmap: &ScMap,
        xz: (f32, f32),
        dist: f32,
        yaw_deg: f32,
        pitch_deg: f32,
    ) {
        let x = xz.0.clamp(0.0, self.bounds.0);
        let z = xz.1.clamp(0.0, self.bounds.1);
        let y = sample_terrain_y(scmap, x, z);
        camera.target = [x, y, z];
        camera.distance = dist.clamp(camera.min_distance, camera.max_distance);
        camera.yaw = yaw_deg.to_radians();
        camera.pitch = pitch_deg.clamp(5.0, 86.0).to_radians();
    }

    /// Computes desired `(x, z)` and spread radius (m) at `game_secs` from pre-scanned deaths.
    fn fight_target_at(&self, game_secs: f64, world: &Skirmish) -> ((f32, f32), f32) {
        if !self.clip_deaths.is_empty() {
            // Look 4 s back and 6 s ahead with a smooth Gaussian temporal weight.
            let mut sx = 0.0f64;
            let mut sz = 0.0f64;
            let mut sw = 0.0f64;
            let mut active: Vec<(f32, f32)> = Vec::new();
            for &(t, x, z, w) in &self.clip_deaths {
                let dt = t - game_secs;
                if (-4.5..=6.5).contains(&dt) {
                    let g = (-(dt * dt) / 14.0).exp() * f64::from(w);
                    sx += f64::from(x) * g;
                    sz += f64::from(z) * g;
                    sw += g;
                    active.push((x, z));
                }
            }
            if sw > 1e-6 {
                let cx = (sx / sw) as f32;
                let cz = (sz / sw) as f32;
                let mut max_r = 35.0f32;
                for (x, z) in active {
                    max_r = max_r.max((x - cx).hypot(z - cz));
                }
                return ((cx, cz), max_r.clamp(35.0, 95.0));
            }
            // No death in the immediate window: bias toward the nearest upcoming death (or
            // most recent death if after the last death) so camera glides cleanly into clashes.
            let nearest = self
                .clip_deaths
                .iter()
                .min_by(|a, b| {
                    let da = (a.0 - game_secs).abs();
                    let db = (b.0 - game_secs).abs();
                    da.total_cmp(&db)
                })
                .copied();
            if let Some((_, x, z, _)) = nearest {
                return ((x, z), 55.0);
            }
        }
        (frontline_focus(world, self.bounds), 55.0)
    }
}

fn weighted_death_centroid(deaths: &[(f64, f32, f32, f32)]) -> Option<(f32, f32)> {
    let (mut sx, mut sz, mut sw) = (0.0f64, 0.0f64, 0.0f64);
    for &(_, x, z, w) in deaths {
        sx += f64::from(x) * f64::from(w);
        sz += f64::from(z) * f64::from(w);
        sw += f64::from(w);
    }
    (sw > 1e-6).then_some(((sx / sw) as f32, (sz / sw) as f32))
}

fn frontline_focus(world: &Skirmish, bounds: (f32, f32)) -> (f32, f32) {
    let scale = SCALE as f32;
    let mut sum_x = 0.0f64;
    let mut sum_z = 0.0f64;
    let mut count = 0u64;
    for u in world.units().filter(|u| u.alive && !u.role.is_structure()) {
        sum_x += f64::from(u.pos.x as f32 / scale);
        sum_z += f64::from(u.pos.y as f32 / scale);
        count += 1;
    }
    if count > 0 {
        ((sum_x / count as f64) as f32, (sum_z / count as f64) as f32)
    } else {
        (bounds.0 * 0.5, bounds.1 * 0.5)
    }
}

fn eval_keyframes(frames: &[CameraKeyframe], t: f32) -> ((f32, f32), f32, f32, f32) {
    debug_assert!(!frames.is_empty());
    if frames.len() == 1 || t <= frames[0].time_s {
        let k = &frames[0];
        return ((k.x, k.z), k.distance, k.yaw_deg, k.pitch_deg);
    }
    let last = frames.last().unwrap();
    if t >= last.time_s {
        return ((last.x, last.z), last.distance, last.yaw_deg, last.pitch_deg);
    }
    let idx = frames.partition_point(|k| k.time_s <= t).saturating_sub(1);
    let a = &frames[idx];
    let b = &frames[(idx + 1).min(frames.len() - 1)];
    let span = (b.time_s - a.time_s).max(1e-5);
    let u = ((t - a.time_s) / span).clamp(0.0, 1.0);
    let s = u * u * (3.0 - 2.0 * u);
    let x = a.x + (b.x - a.x) * s;
    let z = a.z + (b.z - a.z) * s;
    let dist = a.distance + (b.distance - a.distance) * s;
    // Shortest angular interpolation in degrees.
    let mut dy = (b.yaw_deg - a.yaw_deg) % 360.0;
    if dy > 180.0 {
        dy -= 360.0;
    } else if dy < -180.0 {
        dy += 360.0;
    }
    let yaw = a.yaw_deg + dy * s;
    let pitch = a.pitch_deg + (b.pitch_deg - a.pitch_deg) * s;
    ((x, z), dist, yaw, pitch)
}
