/// Phase 141: top-down-ish pitch of the fully zoomed-out strategic view (~81°).
pub const STRATEGIC_PITCH: f32 = 1.42;

/// Orbit and strategic-zoom camera producing column-major matrices for WebGPU (`[0, 1]` depth).
#[derive(Debug, Clone)]
pub struct OrbitCamera {
    pub target: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub min_distance: f32,
    pub max_distance: f32,
    pub fov_y_radians: f32,
    pub aspect: f32,
    pub z_near: f32,
    pub z_far: f32,
    /// Phase 141: FA's strategic tilt — zooming out far pitches the view towards top-down so
    /// the whole map fits (see [`OrbitCamera::effective_pitch`]); `pitch` stays the user's.
    pub strategic_tilt: bool,
}

impl OrbitCamera {
    /// Frames an axis-aligned bounding box from a 3/4 hero angle (used for unit meshes).
    pub fn for_bounds(min: [f32; 3], max: [f32; 3], aspect: f32) -> Self {
        let center = [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5, (min[2] + max[2]) * 0.5];
        let half_extents = [(max[0] - min[0]) * 0.5, (max[1] - min[1]) * 0.5, (max[2] - min[2]) * 0.5];
        let radius = half_extents[0].hypot(half_extents[1]).hypot(half_extents[2]).max(0.25);

        Self {
            target: center,
            yaw: 0.60,
            pitch: 0.38,
            distance: radius * 2.3,
            min_distance: (radius * 0.15).max(0.05),
            max_distance: radius * 25.0,
            fov_y_radians: 45.0_f32.to_radians(),
            aspect: aspect.max(0.1),
            z_near: (radius * 0.02).max(0.01),
            z_far: (radius * 60.0).max(100.0),
            strategic_tilt: false,
        }
    }

    /// Frames a map of size `(map_width, map_height)` at strategic zoom around `focus_y`.
    pub fn for_map(map_width: f32, map_height: f32, focus_y: f32, aspect: f32) -> Self {
        let span = map_width.max(map_height).max(64.0);

        Self {
            target: [map_width * 0.5, focus_y, map_height * 0.5],
            yaw: 0.0,
            pitch: 1.12,
            distance: span * 1.25,
            min_distance: 4.0,
            max_distance: span * 3.5,
            fov_y_radians: 45.0_f32.to_radians(),
            aspect: aspect.max(0.1),
            z_near: 1.0,
            z_far: span * 6.0,
            strategic_tilt: false,
        }
    }

    /// Updates the viewport aspect ratio when both dimensions are non-zero.
    pub fn set_aspect(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.aspect = width as f32 / height as f32;
        }
    }

    /// Rotates the camera around `target` by `(delta_yaw, delta_pitch)` in radians,
    /// clamping `pitch` to `[-1.52, 1.52]` to avoid pole singularities.
    pub fn orbit(&mut self, delta_yaw: f32, delta_pitch: f32) {
        self.yaw += delta_yaw;
        self.pitch = (self.pitch + delta_pitch).clamp(-1.52, 1.52);
    }

    /// Translates `target` along the horizontal XZ camera basis derived from `yaw`.
    ///
    /// Both `right_delta` and `forward_delta` are expressed as fractions of the
    /// current `distance` (for example, `0.05` pans by 5% of `self.distance`).
    pub fn pan(&mut self, right_delta: f32, forward_delta: f32) {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let right = [cos_yaw, 0.0, -sin_yaw];
        let forward = [-sin_yaw, 0.0, -cos_yaw];
        let scale = self.distance;

        self.target[0] += (right[0] * right_delta + forward[0] * forward_delta) * scale;
        self.target[2] += (right[2] * right_delta + forward[2] * forward_delta) * scale;
    }

    /// Adjusts `distance` exponentially by `wheel_steps` (positive zooms in, negative zooms out),
    /// clamping to `[min_distance, max_distance]`.
    pub fn zoom(&mut self, wheel_steps: f32) {
        self.distance = (self.distance * 0.85_f32.powf(wheel_steps)).clamp(self.min_distance, self.max_distance);
    }

    /// Pitch the view uses: `pitch`, or with [`Self::strategic_tilt`] blended towards
    /// top-down ([`STRATEGIC_PITCH`]) between 18 % and 60 % of the zoom range (at least 250 world
    /// units: normal play zoom keeps the user's angle), continuous in the distance.
    pub fn effective_pitch(&self) -> f32 {
        if !self.strategic_tilt || self.pitch >= STRATEGIC_PITCH {
            return self.pitch;
        }
        let d0 = (self.max_distance * 0.18).max(250.0);
        let d1 = (self.max_distance * 0.6).max(d0 + 1.0);
        let t = ((self.distance - d0) / (d1 - d0)).clamp(0.0, 1.0);
        let k = t * t * (3.0 - 2.0 * t);
        self.pitch + (STRATEGIC_PITCH - self.pitch) * k
    }

    /// Computes the world-space camera position (`+Y` up, right-handed).
    pub fn eye_position(&self) -> [f32; 3] {
        let pitch = self.effective_pitch();
        let cp = pitch.cos();
        [
            self.target[0] + self.distance * cp * self.yaw.sin(),
            self.target[1] + self.distance * pitch.sin(),
            self.target[2] + self.distance * cp * self.yaw.cos(),
        ]
    }

    /// Phase 141: NDC of world point `p` (`None` behind the camera).
    pub fn project_ndc(&self, p: [f32; 3]) -> Option<[f32; 2]> {
        let m = self.view_proj_matrix();
        let x = m[0][0] * p[0] + m[1][0] * p[1] + m[2][0] * p[2] + m[3][0];
        let y = m[0][1] * p[0] + m[1][1] * p[1] + m[2][1] * p[2] + m[3][1];
        let w = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
        (w > 1e-5).then_some([x / w, y / w])
    }

    /// Returns the column-major right-handed view matrix (`m[col][row]`).
    pub fn view_matrix(&self) -> [[f32; 4]; 4] {
        look_at_rh(self.eye_position(), self.target, [0.0, 1.0, 0.0])
    }

    /// Returns the column-major right-handed WebGPU perspective matrix with `[0, 1]` depth.
    pub fn proj_matrix(&self) -> [[f32; 4]; 4] {
        let f = 1.0 / (0.5 * self.fov_y_radians).tan();
        let aspect = self.aspect.max(1e-6);
        let depth_inv = 1.0 / (self.z_near - self.z_far);

        [
            [f / aspect, 0.0, 0.0, 0.0],
            [0.0, f, 0.0, 0.0],
            [0.0, 0.0, self.z_far * depth_inv, -1.0],
            [0.0, 0.0, (self.z_near * self.z_far) * depth_inv, 0.0],
        ]
    }

    /// Returns `proj_matrix() * view_matrix()` in column-major layout (`m[col][row]`).
    pub fn view_proj_matrix(&self) -> [[f32; 4]; 4] {
        mul_mat4(self.proj_matrix(), self.view_matrix())
    }

    /// Casts a world-space ray `(origin, unit_dir)` from normalized device
    /// coordinates `(ndc_x, ndc_y)` in `[-1, 1]^2` (`+Y` up, `+X` right).
    pub fn screen_ray(&self, ndc_x: f32, ndc_y: f32) -> ([f32; 3], [f32; 3]) {
        let eye = self.eye_position();
        let forward = normalize3_or(sub3(self.target, eye), [0.0, 0.0, -1.0]);
        let right_raw = cross3(forward, [0.0, 1.0, 0.0]);
        let right = if dot3(right_raw, right_raw) > 1e-12 {
            normalize3_or(right_raw, [1.0, 0.0, 0.0])
        } else {
            normalize3_or(cross3(forward, [0.0, 0.0, -1.0]), [1.0, 0.0, 0.0])
        };
        let up = cross3(right, forward);
        let tan_half_y = (0.5 * self.fov_y_radians).tan();
        let tan_half_x = tan_half_y * self.aspect.max(1e-6);
        let sx = ndc_x * tan_half_x;
        let sy = ndc_y * tan_half_y;
        let dir = normalize3_or(
            [
                forward[0] + right[0] * sx + up[0] * sy,
                forward[1] + right[1] * sx + up[1] * sy,
                forward[2] + right[2] * sx + up[2] * sy,
            ],
            forward,
        );
        (eye, dir)
    }

    /// Intersects the ray through `(ndc_x, ndc_y)` with the horizontal plane
    /// `y = plane_y`, returning the hit point when in front of the camera.
    pub fn ray_plane_y(&self, ndc_x: f32, ndc_y: f32, plane_y: f32) -> Option<[f32; 3]> {
        let (eye, dir) = self.screen_ray(ndc_x, ndc_y);
        if dir[1].abs() <= 1e-6 {
            return None;
        }
        let t = (plane_y - eye[1]) / dir[1];
        if t <= 0.0 {
            return None;
        }
        Some([eye[0] + dir[0] * t, plane_y, eye[2] + dir[2] * t])
    }
}

/// Keyboard pan/orbit direction tracked for continuous smooth camera motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraKey {
    PanLeft,
    PanRight,
    PanUp,
    PanDown,
    OrbitLeft,
    OrbitRight,
}

/// Frame-rate-independent exponential smoothing controller for [`OrbitCamera`] (Phase 62).
///
/// - Zoom interpolates in log-distance space so zooming feels uniform from close-up to
///   strategic zoom.
/// - Keyboard pan / orbit keys drive continuous smooth targets (no OS key-repeat stutter),
///   with a small immediate first-frame impulse so input→screen response stays ≤ 1 frame.
/// - RMB drag / MMB drag can update directly via `pan_immediate` / `orbit_immediate` so
///   terrain stays tightly locked under the cursor.
#[derive(Debug, Clone)]
pub struct SmoothCamera {
    pub desired_target: [f32; 3],
    pub desired_distance: f32,
    pub desired_yaw: f32,
    pub desired_pitch: f32,
    pan_left: bool,
    pan_right: bool,
    pan_up: bool,
    pan_down: bool,
    orbit_left: bool,
    orbit_right: bool,
    /// Phase 141: cursor-anchored zoom — the ground point `p` under the cursor stays under it:
    /// while the anchor holds, `target_xz = p + (distance / d0) · (t0 - p)` (a homothety about
    /// `p`, which keeps the eye → `p` direction and so `p`'s screen position).
    zoom_anchor: Option<ZoomAnchor>,
    /// Phase 144: explosion camera shake (world-unit amplitude, decaying; render-only).
    shake_amp: f32,
    shake_phase: f32,
    /// Phase 207: FA `ShakeCamera` interval — a floor `(amp, left s, total s)` fading linearly.
    shake_hold: (f32, f32, f32),
}

/// See [`SmoothCamera::add_zoom_at`]: world point `p` stays at screen position `ndc`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ZoomAnchor {
    p: [f32; 3],
    ndc: [f32; 2],
    bounds: (f32, f32),
}

impl ZoomAnchor {
    /// Target `[x, z]` that puts `p` back on `ndc` for `cam`'s distance and orientation: shift
    /// the camera horizontally so the ray through `ndc` meets `p` (clamped to the map).
    fn target_for(&self, cam: &OrbitCamera) -> [f32; 2] {
        let (eye, r) = cam.screen_ray(self.ndc[0], self.ndc[1]);
        if r[1].abs() < 1e-5 {
            return [cam.target[0], cam.target[2]];
        }
        let s = (self.p[1] - eye[1]) / r[1];
        let hit = [eye[0] + s * r[0], eye[2] + s * r[2]];
        [
            (cam.target[0] + self.p[0] - hit[0]).clamp(0.0, self.bounds.0.max(1.0)),
            (cam.target[2] + self.p[2] - hit[1]).clamp(0.0, self.bounds.1.max(1.0)),
        ]
    }
}

impl SmoothCamera {
    /// Exponential decay rates (1/s): crisp, responsive, zero overshoot.
    const PAN_LAMBDA: f32 = 20.0;
    const ZOOM_LAMBDA: f32 = 18.0;
    const ORBIT_LAMBDA: f32 = 22.0;
    const KEY_PAN_SPEED: f32 = 1.05;
    const KEY_ORBIT_SPEED: f32 = 1.85;
    const TAP_PAN_IMPULSE: f32 = 0.025;
    const TAP_ORBIT_IMPULSE: f32 = 0.035;

    pub fn new(cam: &OrbitCamera) -> Self {
        Self {
            desired_target: cam.target,
            desired_distance: cam.distance,
            desired_yaw: cam.yaw,
            desired_pitch: cam.pitch,
            pan_left: false,
            pan_right: false,
            pan_up: false,
            pan_down: false,
            orbit_left: false,
            orbit_right: false,
            zoom_anchor: None,
            shake_amp: 0.0,
            shake_phase: 0.0,
            shake_hold: (0.0, 0.0, 0.0),
        }
    }

    /// Phase 144: kicks the explosion shake (a larger kick replaces a smaller one).
    pub fn kick_shake(&mut self, amp: f32) {
        if amp.is_finite() && amp > self.shake_amp {
            self.shake_amp = amp.clamp(0.0, 8.0);
        }
    }

    /// Phase 207: a shake held for `secs` (FA `ShakeCamera`'s interval), fading linearly to
    /// zero over that time; a stronger hold replaces a weaker one.
    pub fn hold_shake(&mut self, amp: f32, secs: f32) {
        if !amp.is_finite() || !secs.is_finite() || amp <= 0.0 || secs <= 0.0 {
            return;
        }
        let amp = amp.clamp(0.0, 8.0);
        let (a, left, total) = self.shake_hold;
        if amp >= a * (left / total.max(1e-3)).max(0.0) {
            self.shake_hold = (amp, secs, secs);
        }
        self.kick_shake(amp);
    }

    /// Phase 144: current shake offset; decays over ~1.2 s. Zero when settled.
    pub fn shake_offset(&mut self, dt: f32) -> [f32; 3] {
        let (a, left, total) = self.shake_hold;
        if left > 0.0 {
            let left = (left - dt.max(0.0)).max(0.0);
            self.shake_hold.1 = left;
            self.shake_amp = self.shake_amp.max(a * left / total.max(1e-3));
        }
        if self.shake_amp <= 0.01 {
            self.shake_amp = 0.0;
            return [0.0; 3];
        }
        self.shake_phase += dt.max(0.0);
        self.shake_amp *= (-dt.max(0.0) * 2.6).exp();
        let t = self.shake_phase;
        [
            self.shake_amp * (t * 43.0).sin(),
            self.shake_amp * 0.6 * (t * 37.0 + 1.3).sin(),
            self.shake_amp * (t * 51.0 + 2.1).sin(),
        ]
    }

    /// Immediately synchronizes desired targets to `cam` (no glide).
    pub fn sync_from(&mut self, cam: &OrbitCamera) {
        self.zoom_anchor = None;
        self.desired_target = cam.target;
        self.desired_distance = cam.distance.clamp(cam.min_distance, cam.max_distance);
        self.desired_yaw = cam.yaw;
        self.desired_pitch = cam.pitch.clamp(-1.52, 1.52);
    }

    /// Clears all held movement keys (e.g., on focus loss, opening chat or pause menu).
    pub fn clear_keys(&mut self) {
        self.pan_left = false;
        self.pan_right = false;
        self.pan_up = false;
        self.pan_down = false;
        self.orbit_left = false;
        self.orbit_right = false;
    }

    /// Queues an exponential zoom step (`wheel_steps > 0` zooms in) and applies an
    /// immediate partial step so the very next frame reflects the wheel input.
    pub fn add_zoom(&mut self, cam: &mut OrbitCamera, wheel_steps: f32) {
        if wheel_steps == 0.0 {
            return;
        }
        self.desired_distance =
            (self.desired_distance * 0.85_f32.powf(wheel_steps)).clamp(cam.min_distance, cam.max_distance);
        // Immediate 1-frame kick (~26%, matching a 16.67ms step at ZOOM_LAMBDA=18) so
        // the very first rendered frame after a wheel notch already moves smoothly.
        let alpha = 1.0 - (-Self::ZOOM_LAMBDA * (1.0 / 60.0)).exp();
        let ln_cur = cam.distance.max(1e-4).ln();
        let ln_dst = self.desired_distance.max(1e-4).ln();
        cam.distance = (ln_cur + (ln_dst - ln_cur) * alpha).exp().clamp(cam.min_distance, cam.max_distance);
    }

    /// Phase 141: [`Self::add_zoom`] anchored on the ground point `anchor` (`[x, z]`) under the
    /// cursor (FA's zoom-to-cursor): one continuous motion from ground level to the whole map
    /// that keeps that point under the cursor. `None` zooms about the screen centre.
    pub fn add_zoom_at(
        &mut self,
        cam: &mut OrbitCamera,
        wheel_steps: f32,
        anchor: Option<[f32; 3]>,
        bounds: (f32, f32),
    ) {
        if wheel_steps == 0.0 {
            return;
        }
        self.zoom_anchor = anchor.and_then(|p| cam.project_ndc(p).map(|ndc| ZoomAnchor { p, ndc, bounds }));
        self.add_zoom(cam, wheel_steps);
        if let Some(a) = self.zoom_anchor {
            let mut end = cam.clone();
            end.distance = self.desired_distance;
            end.pitch = self.desired_pitch;
            end.yaw = self.desired_yaw;
            let d = a.target_for(&end);
            self.desired_target[0] = d[0];
            self.desired_target[2] = d[1];
            let now = a.target_for(cam);
            cam.target[0] = now[0];
            cam.target[2] = now[1];
        }
    }

    /// Smoothly translates the desired target along the camera's XZ basis, clamped to map bounds.
    pub fn pan_smooth(&mut self, cam: &OrbitCamera, right_delta: f32, forward_delta: f32, bounds: (f32, f32)) {
        self.zoom_anchor = None;
        let (sin_yaw, cos_yaw) = self.desired_yaw.sin_cos();
        let scale = self.desired_distance.max(cam.min_distance);
        let dx = (cos_yaw * right_delta - sin_yaw * forward_delta) * scale;
        let dz = (-sin_yaw * right_delta - cos_yaw * forward_delta) * scale;
        self.desired_target[0] = (self.desired_target[0] + dx).clamp(0.0, bounds.0.max(1.0));
        self.desired_target[2] = (self.desired_target[2] + dz).clamp(0.0, bounds.1.max(1.0));
    }

    /// Immediate drag-pan (RMB drag) keeping terrain locked under the cursor without lag.
    pub fn pan_immediate(&mut self, cam: &mut OrbitCamera, right_delta: f32, forward_delta: f32, bounds: (f32, f32)) {
        self.zoom_anchor = None;
        cam.pan(right_delta, forward_delta);
        cam.target[0] = cam.target[0].clamp(0.0, bounds.0.max(1.0));
        cam.target[2] = cam.target[2].clamp(0.0, bounds.1.max(1.0));
        self.desired_target[0] = cam.target[0];
        self.desired_target[2] = cam.target[2];
    }

    /// Immediate drag-orbit (MMB drag) keeping desired orientation synchronized.
    pub fn orbit_immediate(&mut self, cam: &mut OrbitCamera, delta_yaw: f32, delta_pitch: f32) {
        cam.orbit(delta_yaw, delta_pitch);
        self.desired_yaw = cam.yaw;
        self.desired_pitch = cam.pitch;
    }

    /// Phase 72 follow camera: keeps gliding the target onto a (moving) world point every
    /// frame; zoom and orbit stay under user control.
    pub fn follow(&mut self, cam: &OrbitCamera, point: [f32; 3], bounds: (f32, f32)) {
        self.glide_to(cam, point, None, None, bounds);
    }

    /// Smoothly glides the camera to a world point (and optional distance / orientation).
    pub fn glide_to(
        &mut self,
        cam: &OrbitCamera,
        target: [f32; 3],
        distance: Option<f32>,
        yaw_pitch: Option<(f32, f32)>,
        bounds: (f32, f32),
    ) {
        self.zoom_anchor = None;
        self.desired_target =
            [target[0].clamp(0.0, bounds.0.max(1.0)), target[1], target[2].clamp(0.0, bounds.1.max(1.0))];
        if let Some(d) = distance {
            self.desired_distance = d.clamp(cam.min_distance, cam.max_distance);
        }
        if let Some((y, p)) = yaw_pitch {
            self.desired_yaw = y;
            self.desired_pitch = p.clamp(-1.52, 1.52);
        }
    }

    /// Updates a held pan/orbit key. On a fresh press, applies a small immediate impulse
    /// so frame 1 already responds without waiting for the next `about_to_wait`.
    pub fn set_key(&mut self, key: CameraKey, pressed: bool, cam: &mut OrbitCamera, bounds: (f32, f32)) -> bool {
        let slot = match key {
            CameraKey::PanLeft => &mut self.pan_left,
            CameraKey::PanRight => &mut self.pan_right,
            CameraKey::PanUp => &mut self.pan_up,
            CameraKey::PanDown => &mut self.pan_down,
            CameraKey::OrbitLeft => &mut self.orbit_left,
            CameraKey::OrbitRight => &mut self.orbit_right,
        };
        let fresh_press = pressed && !*slot;
        *slot = pressed;
        if fresh_press {
            match key {
                CameraKey::PanLeft => self.pan_smooth(cam, -Self::TAP_PAN_IMPULSE, 0.0, bounds),
                CameraKey::PanRight => self.pan_smooth(cam, Self::TAP_PAN_IMPULSE, 0.0, bounds),
                CameraKey::PanUp => self.pan_smooth(cam, 0.0, Self::TAP_PAN_IMPULSE, bounds),
                CameraKey::PanDown => self.pan_smooth(cam, 0.0, -Self::TAP_PAN_IMPULSE, bounds),
                CameraKey::OrbitLeft => self.desired_yaw -= Self::TAP_ORBIT_IMPULSE,
                CameraKey::OrbitRight => self.desired_yaw += Self::TAP_ORBIT_IMPULSE,
            }
            // Apply a tiny immediate 1-frame interpolation so the next redraw visibly moves.
            self.step_lerp(cam, 1.0 / 60.0, None);
            return true;
        }
        false
    }

    pub fn any_key_held(&self) -> bool {
        self.pan_left || self.pan_right || self.pan_up || self.pan_down || self.orbit_left || self.orbit_right
    }

    /// True while keys are held or `cam` is still gliding toward desired targets.
    pub fn is_active(&self, cam: &OrbitCamera) -> bool {
        if self.any_key_held() {
            return true;
        }
        let dx = self.desired_target[0] - cam.target[0];
        let dy = self.desired_target[1] - cam.target[1];
        let dz = self.desired_target[2] - cam.target[2];
        let d_dist = (self.desired_distance - cam.distance).abs();
        let d_yaw = (self.desired_yaw - cam.yaw).abs();
        let d_pitch = (self.desired_pitch - cam.pitch).abs();
        (dx * dx + dy * dy + dz * dz) > 1e-4
            || d_dist > 1e-2 * cam.distance.max(1.0) * 1e-2
            || d_yaw > 1e-4
            || d_pitch > 1e-4
    }

    /// Advances held keys and smoothly interpolates `cam` over `dt` seconds.
    /// Returns `true` if `cam` changed this step.
    pub fn step(
        &mut self,
        cam: &mut OrbitCamera,
        dt: f32,
        bounds: (f32, f32),
        sample_y: impl Fn(f32, f32) -> f32,
    ) -> bool {
        let dt = dt.clamp(0.0, 0.1);
        if dt <= 0.0 {
            return false;
        }
        let pan_x = (if self.pan_right { 1.0 } else { 0.0 }) - (if self.pan_left { 1.0 } else { 0.0 });
        let pan_y = (if self.pan_up { 1.0 } else { 0.0 }) - (if self.pan_down { 1.0 } else { 0.0 });
        if pan_x != 0.0 || pan_y != 0.0 {
            let norm = if pan_x != 0.0 && pan_y != 0.0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
            // Phase 93: Options -> Camera -> Scroll speed.
            let s = Self::KEY_PAN_SPEED * crate::settings::camera_speeds().0 * dt * norm;
            self.pan_smooth(cam, pan_x * s, pan_y * s, bounds);
        }
        let orb = (if self.orbit_right { 1.0 } else { 0.0 }) - (if self.orbit_left { 1.0 } else { 0.0 });
        if orb != 0.0 {
            self.desired_yaw += orb * Self::KEY_ORBIT_SPEED * dt;
        }
        // Phase 144: a live shake keeps the camera stepping even when otherwise settled;
        // the offset rides on the smoothed target (desired target is never moved).
        let shaking = self.shake_amp > 0.01;
        if !self.is_active(cam) && !shaking {
            return false;
        }
        let ty = sample_y(self.desired_target[0], self.desired_target[2]);
        self.step_lerp(cam, dt, Some(ty));
        if shaking {
            let off = self.shake_offset(dt);
            cam.target[0] += off[0];
            cam.target[1] += off[1];
            cam.target[2] += off[2];
        }
        true
    }

    fn step_lerp(&mut self, cam: &mut OrbitCamera, dt: f32, target_y: Option<f32>) {
        if let Some(y) = target_y {
            self.desired_target[1] = y;
        }
        let a_pan = 1.0 - (-Self::PAN_LAMBDA * dt).exp();
        let a_zoom = 1.0 - (-Self::ZOOM_LAMBDA * dt).exp();
        let a_orb = 1.0 - (-Self::ORBIT_LAMBDA * dt).exp();

        for i in 0..3 {
            let d = self.desired_target[i] - cam.target[i];
            if d.abs() < 5e-3 {
                cam.target[i] = self.desired_target[i];
            } else {
                cam.target[i] += d * a_pan;
            }
        }

        let ln_cur = cam.distance.max(1e-4).ln();
        let ln_dst = self.desired_distance.clamp(cam.min_distance, cam.max_distance).max(1e-4).ln();
        if (ln_dst - ln_cur).abs() < 1e-4 {
            cam.distance = self.desired_distance.clamp(cam.min_distance, cam.max_distance);
        } else {
            cam.distance = (ln_cur + (ln_dst - ln_cur) * a_zoom).exp().clamp(cam.min_distance, cam.max_distance);
        }
        let dy = self.desired_yaw - cam.yaw;
        if dy.abs() < 1e-4 {
            cam.yaw = self.desired_yaw;
        } else {
            cam.yaw += dy * a_orb;
        }

        let dp = self.desired_pitch - cam.pitch;
        if dp.abs() < 1e-4 {
            cam.pitch = self.desired_pitch;
        } else {
            cam.pitch = (cam.pitch + dp * a_orb).clamp(-1.52, 1.52);
        }

        // Phase 141: an anchored zoom places the target from distance and orientation, so the
        // anchor stays on its pixel on every frame of the glide (also through the tilt).
        if let Some(a) = self.zoom_anchor {
            let t = a.target_for(cam);
            cam.target[0] = t[0];
            cam.target[2] = t[1];
            if (cam.distance - self.desired_distance).abs() <= 1e-4 * self.desired_distance.max(1.0) {
                self.zoom_anchor = None;
            }
        }
    }
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn normalize3_or(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len_sq = dot3(v, v);
    if len_sq > 1e-12 {
        let inv = 1.0 / len_sq.sqrt();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

fn look_at_rh(eye: [f32; 3], center: [f32; 3], up: [f32; 3]) -> [[f32; 4]; 4] {
    let f = normalize3_or(sub3(center, eye), [0.0, 0.0, -1.0]);
    let s_raw = cross3(f, up);
    let s = if dot3(s_raw, s_raw) > 1e-12 {
        normalize3_or(s_raw, [1.0, 0.0, 0.0])
    } else {
        normalize3_or(cross3(f, [0.0, 0.0, -1.0]), [1.0, 0.0, 0.0])
    };
    let u = cross3(s, f);

    [
        [s[0], u[0], -f[0], 0.0],
        [s[1], u[1], -f[1], 0.0],
        [s[2], u[2], -f[2], 0.0],
        [-dot3(s, eye), -dot3(u, eye), dot3(f, eye), 1.0],
    ]
}

fn mul_mat4(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0_f32; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            out[col][row] =
                a[0][row] * b[col][0] + a[1][row] * b[col][1] + a[2][row] * b[col][2] + a[3][row] * b[col][3];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transform_point_ndc(m: [[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
        let mut clip = [0.0_f32; 4];
        let v = [p[0], p[1], p[2], 1.0];
        for row in 0..4 {
            clip[row] = m[0][row] * v[0] + m[1][row] * v[1] + m[2][row] * v[2] + m[3][row] * v[3];
        }
        assert!(clip[3] > 0.0, "expected positive clip.w, got {}", clip[3]);
        [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]]
    }

    #[test]
    fn target_projects_to_ndc_center_with_valid_webgpu_depth() {
        let cam = OrbitCamera::for_bounds([-2.0, 0.0, -1.5], [4.0, 3.0, 2.5], 16.0 / 9.0);
        let vp = cam.view_proj_matrix();
        let ndc = transform_point_ndc(vp, cam.target);

        assert!(ndc[0].abs() < 1e-5, "expected x_ndc ~ 0, got {}", ndc[0]);
        assert!(ndc[1].abs() < 1e-5, "expected y_ndc ~ 0, got {}", ndc[1]);
        assert!(ndc[2] > 0.0 && ndc[2] < 1.0, "expected z_ndc in (0, 1), got {}", ndc[2]);
    }

    #[test]
    fn closer_point_has_smaller_ndc_depth_than_target() {
        let cam = OrbitCamera::for_map(512.0, 512.0, 20.0, 1.6);
        let vp = cam.view_proj_matrix();
        let eye = cam.eye_position();
        let midpoint = [(eye[0] + cam.target[0]) * 0.5, (eye[1] + cam.target[1]) * 0.5, (eye[2] + cam.target[2]) * 0.5];

        let target_ndc = transform_point_ndc(vp, cam.target);
        let closer_ndc = transform_point_ndc(vp, midpoint);

        assert!(closer_ndc[0].abs() < 1e-5);
        assert!(closer_ndc[1].abs() < 1e-5);
        assert!(closer_ndc[2] > 0.0 && closer_ndc[2] < 1.0);
        assert!(
            closer_ndc[2] < target_ndc[2],
            "expected closer z_ndc ({}) < target z_ndc ({})",
            closer_ndc[2],
            target_ndc[2]
        );
    }

    #[test]
    fn near_and_far_planes_map_to_zero_and_one_in_ndc() {
        let cam = OrbitCamera::for_bounds([-1.0, -1.0, -1.0], [1.0, 1.0, 1.0], 1.5);
        let eye = cam.eye_position();
        let forward = normalize3_or(sub3(cam.target, eye), [0.0, 0.0, -1.0]);
        let near_pt =
            [eye[0] + forward[0] * cam.z_near, eye[1] + forward[1] * cam.z_near, eye[2] + forward[2] * cam.z_near];
        let far_pt =
            [eye[0] + forward[0] * cam.z_far, eye[1] + forward[1] * cam.z_far, eye[2] + forward[2] * cam.z_far];

        let vp = cam.view_proj_matrix();
        let near_ndc = transform_point_ndc(vp, near_pt);
        let far_ndc = transform_point_ndc(vp, far_pt);

        assert!(near_ndc[2].abs() < 1e-5, "expected near z_ndc ~ 0, got {}", near_ndc[2]);
        assert!((far_ndc[2] - 1.0).abs() < 1e-5, "expected far z_ndc ~ 1, got {}", far_ndc[2]);
    }

    #[test]
    fn orbit_clamps_pitch_and_accumulates_yaw() {
        let mut cam = OrbitCamera::for_bounds([-1.0; 3], [1.0; 3], 1.0);
        let initial_yaw = cam.yaw;

        cam.orbit(0.75, 10.0);
        assert!((cam.yaw - (initial_yaw + 0.75)).abs() < 1e-6);
        assert!((cam.pitch - 1.52).abs() < 1e-6);

        cam.orbit(-1.25, -20.0);
        assert!((cam.yaw - (initial_yaw - 0.5)).abs() < 1e-6);
        assert!((cam.pitch - (-1.52)).abs() < 1e-6);
    }

    #[test]
    fn zoom_scales_exponentially_and_clamps_to_limits() {
        let mut cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.0);
        let start_dist = cam.distance;

        cam.zoom(1.0);
        assert!((cam.distance - start_dist * 0.85).abs() < 1e-4);

        cam.zoom(1000.0);
        assert!((cam.distance - cam.min_distance).abs() < 1e-6);

        cam.zoom(-1000.0);
        assert!((cam.distance - cam.max_distance).abs() < 1e-6);
    }

    #[test]
    fn pan_moves_target_in_horizontal_yaw_basis_scaled_by_distance() {
        let mut cam = OrbitCamera::for_map(100.0, 200.0, 15.0, 1.0);
        cam.yaw = 0.0;
        cam.distance = 100.0;
        let orig = cam.target;

        // At yaw = 0, camera is at +Z looking toward -Z: right is +X, forward is -Z.
        cam.pan(0.10, 0.25);
        assert!((cam.target[0] - (orig[0] + 10.0)).abs() < 1e-5);
        assert!((cam.target[1] - orig[1]).abs() < 1e-6);
        assert!((cam.target[2] - (orig[2] - 25.0)).abs() < 1e-5);

        // Rotate yaw by +pi/2: camera is at +X looking toward -X: right is -Z, forward is -X.
        cam.target = orig;
        cam.yaw = core::f32::consts::FRAC_PI_2;
        cam.pan(0.10, 0.20);
        assert!((cam.target[0] - (orig[0] - 20.0)).abs() < 1e-4);
        assert!((cam.target[1] - orig[1]).abs() < 1e-6);
        assert!((cam.target[2] - (orig[2] - 10.0)).abs() < 1e-4);
    }

    #[test]
    fn for_bounds_and_for_map_and_set_aspect_follow_specifications() {
        let unit_cam = OrbitCamera::for_bounds([0.0, 0.0, 0.0], [0.0, 0.0, 0.0], 0.0);
        assert_eq!(unit_cam.target, [0.0, 0.0, 0.0]);
        assert!((unit_cam.distance - 0.25 * 2.3).abs() < 1e-6);
        assert!((unit_cam.min_distance - 0.05).abs() < 1e-6);
        assert!((unit_cam.max_distance - 0.25 * 25.0).abs() < 1e-6);
        assert!((unit_cam.aspect - 0.1).abs() < 1e-6);
        assert!((unit_cam.z_near - 0.01).abs() < 1e-6);
        assert!((unit_cam.z_far - 100.0).abs() < 1e-6);

        let mut map_cam = OrbitCamera::for_map(32.0, 48.0, 12.5, 0.02);
        // span clamps up to 64.0
        assert_eq!(map_cam.target, [16.0, 12.5, 24.0]);
        assert!((map_cam.distance - 64.0 * 1.25).abs() < 1e-5);
        assert!((map_cam.min_distance - 4.0).abs() < 1e-6);
        assert!((map_cam.max_distance - 64.0 * 3.5).abs() < 1e-5);
        assert!((map_cam.pitch - 1.12).abs() < 1e-6);
        assert!((map_cam.z_near - 1.0).abs() < 1e-6);
        assert!((map_cam.z_far - 64.0 * 6.0).abs() < 1e-5);
        assert!((map_cam.aspect - 0.1).abs() < 1e-6);

        map_cam.set_aspect(0, 1080);
        assert!((map_cam.aspect - 0.1).abs() < 1e-6);
        map_cam.set_aspect(1920, 1080);
        assert!((map_cam.aspect - (1920.0 / 1080.0)).abs() < 1e-6);
    }

    #[test]
    fn screen_ray_inverts_view_proj_across_corners() {
        let cam = OrbitCamera::for_map(1024.0, 1024.0, 22.0, 16.0 / 9.0);
        let vp = cam.view_proj_matrix();
        for (nx, ny) in [(0.0, 0.0), (-0.6, 0.4), (0.75, -0.5)] {
            let (eye, dir) = cam.screen_ray(nx, ny);
            let p = [eye[0] + dir[0] * 120.0, eye[1] + dir[1] * 120.0, eye[2] + dir[2] * 120.0];
            let ndc = transform_point_ndc(vp, p);
            assert!(
                (ndc[0] - nx).abs() < 1e-4 && (ndc[1] - ny).abs() < 1e-4,
                "expected ({nx}, {ny}), got ({}, {})",
                ndc[0],
                ndc[1]
            );
        }
    }

    #[test]
    fn ray_plane_y_hits_target_plane_at_center() {
        let mut cam = OrbitCamera::for_map(512.0, 512.0, 26.0, 1.5);
        cam.yaw = 0.4;
        cam.pitch = 0.9;
        let hit = cam.ray_plane_y(0.0, 0.0, cam.target[1]).expect("expected plane hit");
        assert!((hit[0] - cam.target[0]).abs() < 1e-3);
        assert!((hit[1] - cam.target[1]).abs() < 1e-3);
        assert!((hit[2] - cam.target[2]).abs() < 1e-3);
    }

    #[test]
    fn phase207_held_shake_lasts_its_interval_then_settles() {
        let cam = OrbitCamera::for_map(1024.0, 1024.0, 22.0, 16.0 / 9.0);
        let mut sc = SmoothCamera::new(&cam);
        sc.hold_shake(2.0, 5.0);
        let mut t = 0.0;
        let mut late = 0.0f32;
        while t < 6.0 {
            let o = sc.shake_offset(0.05);
            if (3.0..4.0).contains(&t) {
                late = late.max(o[0].abs().max(o[2].abs()));
            }
            t += 0.05;
        }
        assert!(late > 0.2, "still shaking 3-4 s into a 5 s hold ({late})");
        for _ in 0..200 {
            sc.shake_offset(0.05);
        }
        assert_eq!(sc.shake_offset(0.05), [0.0; 3], "settled after the hold");
    }

    #[test]
    fn camera_shake_kicks_decays_and_never_moves_the_desired_target() {
        // Phase 144: a kicked shake offsets the rendered target, then settles to zero
        // without drifting the player's desired target.
        let mut cam = OrbitCamera::for_map(512.0, 512.0, 0.0, 1.0);
        let mut sc = SmoothCamera::new(&cam);
        assert_eq!(sc.shake_offset(0.016), [0.0; 3]);
        sc.kick_shake(3.0);
        let mut max_off = 0.0f32;
        for _ in 0..90 {
            let _ = sc.step(&mut cam, 1.0 / 60.0, (512.0, 512.0), |_, _| 0.0);
            let d = (cam.target[0] - sc.desired_target[0]).abs() + (cam.target[2] - sc.desired_target[2]).abs();
            max_off = max_off.max(d);
        }
        assert!(max_off > 0.5, "shake visibly offsets the camera ({max_off})");
        for _ in 0..240 {
            let _ = sc.step(&mut cam, 1.0 / 60.0, (512.0, 512.0), |_, _| 0.0);
        }
        let settled = (cam.target[0] - sc.desired_target[0]).abs() + (cam.target[2] - sc.desired_target[2]).abs();
        assert!(settled < 0.05, "camera settles back on the desired target ({settled})");
    }

    #[test]
    fn smooth_camera_zoom_and_pan_are_monotonic_clamped_and_settle() {
        let mut cam = OrbitCamera::for_map(512.0, 512.0, 20.0, 1.6);
        let start_dist = cam.distance;
        let mut smooth = SmoothCamera::new(&cam);
        assert!(!smooth.is_active(&cam));

        // Zoom in 3 notches: immediate frame-1 response, then smooth monotonic convergence.
        smooth.add_zoom(&mut cam, 3.0);
        assert!(cam.distance < start_dist, "zoom responds immediately on frame 1");
        assert!(cam.distance > smooth.desired_distance, "still smoothly converging");
        let mut prev_d = cam.distance;
        for _ in 0..60 {
            smooth.step(&mut cam, 1.0 / 60.0, (512.0, 512.0), |_, _| 20.0);
            assert!(cam.distance <= prev_d + 1e-5, "zoom must not overshoot");
            prev_d = cam.distance;
        }
        assert!((cam.distance - smooth.desired_distance).abs() < 0.05);
        assert!(!smooth.is_active(&cam), "camera settles cleanly");

        // Held pan key responds on first press and glides cleanly, clamped to map bounds.
        let x0 = cam.target[0];
        assert!(smooth.set_key(CameraKey::PanRight, true, &mut cam, (512.0, 512.0)));
        assert!(cam.target[0] > x0, "pan key responds on first frame");
        for _ in 0..30 {
            smooth.step(&mut cam, 1.0 / 60.0, (512.0, 512.0), |_, _| 20.0);
        }
        smooth.set_key(CameraKey::PanRight, false, &mut cam, (512.0, 512.0));
        for _ in 0..60 {
            smooth.step(&mut cam, 1.0 / 60.0, (512.0, 512.0), |_, _| 20.0);
        }
        assert!(cam.target[0] <= 512.0 && cam.target[0] > x0);
        assert!(!smooth.is_active(&cam));
    }

    #[test]
    fn smooth_camera_exponential_smoothing_is_framerate_independent() {
        let mut cam_60 = OrbitCamera::for_map(512.0, 512.0, 20.0, 1.6);
        let mut cam_120 = cam_60.clone();
        let mut s60 = SmoothCamera::new(&cam_60);
        let mut s120 = SmoothCamera::new(&cam_120);
        s60.glide_to(&cam_60, [400.0, 20.0, 120.0], Some(90.0), None, (512.0, 512.0));
        s120.glide_to(&cam_120, [400.0, 20.0, 120.0], Some(90.0), None, (512.0, 512.0));
        for _ in 0..6 {
            s60.step(&mut cam_60, 1.0 / 60.0, (512.0, 512.0), |_, _| 20.0);
        }
        for _ in 0..12 {
            s120.step(&mut cam_120, 1.0 / 120.0, (512.0, 512.0), |_, _| 20.0);
        }
        assert!((cam_60.target[0] - cam_120.target[0]).abs() < 0.05);
        assert!((cam_60.distance - cam_120.distance).abs() < 0.05);
    }

    /// Phase 141: zooming at the cursor keeps the ground point under it on the same pixel for
    /// every frame of the glide, from ground level out to the whole map.
    #[test]
    fn anchored_zoom_keeps_cursor_point_fixed_on_screen() {
        let mut cam = OrbitCamera::for_map(1024.0, 1024.0, 0.0, 16.0 / 9.0);
        cam.target = [500.0, 0.0, 500.0];
        cam.pitch = 0.95;
        cam.distance = 20.0;
        cam.strategic_tilt = true;
        let mut smooth = SmoothCamera::new(&cam);
        // Near the screen centre, so the target never reaches the map edge (where the clamp
        // intentionally wins over the anchor).
        let p = [501.0, 0.0, 499.0];
        let ndc = |c: &OrbitCamera| c.project_ndc(p).unwrap();
        let start = ndc(&cam);
        let bounds = (1024.0, 1024.0);
        for _ in 0..24 {
            let notch = ndc(&cam);
            smooth.add_zoom_at(&mut cam, -1.5, Some(p), bounds);
            for _ in 0..20 {
                smooth.step(&mut cam, 1.0 / 60.0, bounds, |_, _| 0.0);
                let now = ndc(&cam);
                // Within a notch: sub-pixel (1e-3 NDC ≈ 1 px at 1920); over the whole zoom-out
                // the f32 re-anchoring may add up to a few pixels.
                assert!((now[0] - notch[0]).abs() < 1e-3 && (now[1] - notch[1]).abs() < 1e-3, "{now:?} vs {notch:?}");
                assert!((now[0] - start[0]).abs() < 5e-3 && (now[1] - start[1]).abs() < 5e-3, "{now:?} vs {start:?}");
            }
        }
        assert!(cam.distance > 500.0, "zoomed out to the map: {}", cam.distance);
        assert!(cam.effective_pitch() > cam.pitch + 0.1, "strategic tilt towards top-down");
        // A pan cancels the anchor; centre zoom (no anchor) still works.
        smooth.pan_smooth(&cam, 0.01, 0.0, bounds);
        let d = smooth.desired_distance;
        smooth.add_zoom_at(&mut cam, 1.0, None, bounds);
        assert!(smooth.desired_distance < d);
    }

    /// Phase 141: the strategic tilt leaves normal play zoom alone, reaches near top-down at
    /// full zoom-out and is continuous.
    #[test]
    fn strategic_tilt_is_continuous_and_reaches_top_down() {
        let mut cam = OrbitCamera::for_map(1024.0, 1024.0, 0.0, 1.6);
        cam.pitch = 0.95;
        cam.distance = 200.0;
        assert_eq!(cam.effective_pitch(), 0.95, "off by default");
        cam.strategic_tilt = true;
        assert_eq!(cam.effective_pitch(), 0.95, "play zoom keeps the user's angle");
        cam.distance = cam.max_distance;
        assert!((cam.effective_pitch() - STRATEGIC_PITCH).abs() < 1e-5);
        let mut prev = 0.0;
        let n = 400;
        for k in 0..=n {
            cam.distance = 100.0 + (cam.max_distance - 100.0) * k as f32 / n as f32;
            let p = cam.effective_pitch();
            assert!(p >= prev - 1e-6 && (k == 0 || p - prev < 0.02), "jump at {k}");
            prev = p;
        }
    }
}
