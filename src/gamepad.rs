//! Phase 90 gamepad camera & cursor.
//!
//! Split in two halves so the mapping is testable without a device:
//!
//! - [`PadState`] is a backend-neutral snapshot (6 normalised axes + a button bitmask).
//!   [`PadConfig::frame`] turns the previous and current snapshot into one [`PadFrame`]:
//!   camera pan (left stick), cursor motion (right stick), zoom (triggers), orbit
//!   (shoulders) and button edges mapped through the rebindable [`PadMap`] onto
//!   [`PadBinding`]s (`select` = left click, `command` = right click, or any key-map
//!   [`crate::keymap::Action`]). Radial deadzone with rescaling, squared response curve.
//! - [`Gamepads`] polls the first connected pad through a dependency-free native backend:
//!   Linux evdev (`/dev/input/event*` with the gamepad capability bits, `EVIOCGABS` ranges,
//!   hot-plug rescans), Windows XInput (`xinput1_4.dll` / `xinput9_1_0.dll`, loaded at
//!   runtime). Other platforms report "no backend" and the game runs keyboard + mouse only.
//!
//! Presentation/input only: nothing here touches the simulation.

use std::time::{Duration, Instant};

use crate::keymap::Action as KeyAction;

/// Logical pad buttons (Xbox layout names; `South` = A, `East` = B, `West` = X, `North` = Y).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PadButton {
    South,
    East,
    West,
    North,
    LeftShoulder,
    RightShoulder,
    Back,
    Start,
    LeftStick,
    RightStick,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
}

impl PadButton {
    pub const ALL: [PadButton; 14] = [
        PadButton::South,
        PadButton::East,
        PadButton::West,
        PadButton::North,
        PadButton::LeftShoulder,
        PadButton::RightShoulder,
        PadButton::Back,
        PadButton::Start,
        PadButton::LeftStick,
        PadButton::RightStick,
        PadButton::DpadUp,
        PadButton::DpadDown,
        PadButton::DpadLeft,
        PadButton::DpadRight,
    ];

    pub fn bit(self) -> u16 {
        1 << (self as u16)
    }

    /// Settings id (`pad.<id>`).
    pub fn id(self) -> &'static str {
        match self {
            PadButton::South => "a",
            PadButton::East => "b",
            PadButton::West => "x",
            PadButton::North => "y",
            PadButton::LeftShoulder => "lb",
            PadButton::RightShoulder => "rb",
            PadButton::Back => "back",
            PadButton::Start => "start",
            PadButton::LeftStick => "ls",
            PadButton::RightStick => "rs",
            PadButton::DpadUp => "dpad_up",
            PadButton::DpadDown => "dpad_down",
            PadButton::DpadLeft => "dpad_left",
            PadButton::DpadRight => "dpad_right",
        }
    }

    pub fn by_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.id().eq_ignore_ascii_case(id.trim()))
    }
}

/// Axis slots of [`PadState::axes`]: sticks are `-1..=1` (up / right positive), triggers `0..=1`.
pub const AXIS_LX: usize = 0;
pub const AXIS_LY: usize = 1;
pub const AXIS_RX: usize = 2;
pub const AXIS_RY: usize = 3;
pub const AXIS_LT: usize = 4;
pub const AXIS_RT: usize = 5;

/// Backend-neutral pad snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PadState {
    pub axes: [f32; 6],
    pub buttons: u16,
}

impl PadState {
    pub fn pressed(&self, b: PadButton) -> bool {
        self.buttons & b.bit() != 0
    }

    #[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
    pub fn with_button(mut self, b: PadButton, down: bool) -> Self {
        if down {
            self.buttons |= b.bit();
        } else {
            self.buttons &= !b.bit();
        }
        self
    }
}

/// What a pad button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadBinding {
    /// Left click at the cursor (box-select while held and moved).
    Select,
    /// Right click at the cursor (context command).
    Command,
    /// Phase 111: hold for the radial build menu (categories → units / structures).
    BuildRadial,
    /// Phase 111: hold for the radial order menu (move / attack / patrol / assist / reclaim / stop).
    OrderRadial,
    /// Phase 111: select the next non-empty control group (and centre on it).
    CycleGroup,
    /// The same action as the key binding.
    Key(KeyAction),
}

impl PadBinding {
    /// The pad-only bindings (not key actions), in pad-bindings-screen order.
    pub const PAD_ONLY: [PadBinding; 5] = [
        PadBinding::Select,
        PadBinding::Command,
        PadBinding::BuildRadial,
        PadBinding::OrderRadial,
        PadBinding::CycleGroup,
    ];

    pub fn to_setting(self) -> String {
        match self {
            PadBinding::Select => "select".to_string(),
            PadBinding::Command => "command".to_string(),
            PadBinding::BuildRadial => "build_radial".to_string(),
            PadBinding::OrderRadial => "order_radial".to_string(),
            PadBinding::CycleGroup => "cycle_group".to_string(),
            PadBinding::Key(a) => crate::keymap::info(a).map(|i| i.id.clone()).unwrap_or_default(),
        }
    }

    /// Localized label (pad bindings screen, pad overlay).
    pub fn label_lang(self, lang: &str) -> String {
        let (k, fb) = match self {
            PadBinding::Select => ("pad.bind.select", "Select / click"),
            PadBinding::Command => ("pad.bind.command", "Command (right click)"),
            PadBinding::BuildRadial => ("pad.bind.build_radial", "Build menu (hold)"),
            PadBinding::OrderRadial => ("pad.bind.order_radial", "Order menu (hold)"),
            PadBinding::CycleGroup => ("pad.bind.cycle_group", "Next control group"),
            PadBinding::Key(a) => {
                return crate::keymap::info(a)
                    .map(|i| crate::keymap::localized_label_lang(i, lang))
                    .unwrap_or_default();
            }
        };
        crate::loc::tr_lang(lang, k, fb)
    }

    pub fn parse(v: &str) -> Result<Option<Self>, String> {
        let t = v.trim();
        if t.is_empty() {
            return Ok(None);
        }
        match t.to_ascii_lowercase().as_str() {
            "select" => Ok(Some(PadBinding::Select)),
            "command" => Ok(Some(PadBinding::Command)),
            "build_radial" => Ok(Some(PadBinding::BuildRadial)),
            "order_radial" => Ok(Some(PadBinding::OrderRadial)),
            "cycle_group" => Ok(Some(PadBinding::CycleGroup)),
            _ => crate::keymap::action_by_id(t).map(|a| Some(PadBinding::Key(a))).ok_or_else(|| {
                format!("'{t}' is not select, command, build_radial, order_radial, cycle_group or a key action id")
            }),
        }
    }
}

/// Rebindable button → [`PadBinding`] table, parallel to [`PadButton::ALL`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadMap {
    binds: [Option<PadBinding>; 14],
}

impl Default for PadMap {
    /// Phase 111 layout: A select, B command, X build menu, Y order menu (both held),
    /// shoulders orbit, Back the pad help overlay, Start the pause menu, L3 commander,
    /// R3 all of the selected type, D-pad idle engineer / factories / next group / last alert.
    fn default() -> Self {
        use KeyAction as K;
        use PadBinding as P;
        Self {
            binds: [
                Some(P::Select),                    // A
                Some(P::Command),                   // B
                Some(P::BuildRadial),               // X
                Some(P::OrderRadial),               // Y
                Some(P::Key(K::OrbitLeft)),         // LB
                Some(P::Key(K::OrbitRight)),        // RB
                Some(P::Key(K::HotkeyOverlay)),     // Back
                Some(P::Key(K::CancelOrMenu)),      // Start
                Some(P::Key(K::SelectAcu)),         // L3
                Some(P::Key(K::SelectSameTypeMap)), // R3
                Some(P::Key(K::IdleEngineer)),      // D-pad up
                Some(P::Key(K::SelectFactories)),   // D-pad down
                Some(P::CycleGroup),                // D-pad left
                Some(P::Key(K::JumpLastAlert)),     // D-pad right
            ],
        }
    }
}

impl PadMap {
    /// The Phase 90 default layout (settings files written before Phase 111 hold it
    /// verbatim; [`crate::settings::Settings::parse`] upgrades an untouched copy).
    pub fn phase90_default() -> Self {
        use KeyAction as K;
        use PadBinding as P;
        Self {
            binds: [
                Some(P::Select),
                Some(P::Command),
                Some(P::Key(K::Stop)),
                Some(P::Key(K::CenterSelection)),
                Some(P::Key(K::OrbitLeft)),
                Some(P::Key(K::OrbitRight)),
                Some(P::Key(K::ScoreScreen)),
                Some(P::Key(K::CancelOrMenu)),
                Some(P::Key(K::SelectAcu)),
                Some(P::Key(K::SelectArmy)),
                Some(P::Key(K::IdleEngineer)),
                Some(P::Key(K::SelectFactories)),
                Some(P::Key(K::Group(1))),
                Some(P::Key(K::Group(2))),
            ],
        }
    }

    fn idx(b: PadButton) -> usize {
        PadButton::ALL.iter().position(|x| *x == b).unwrap_or(0)
    }

    pub fn get(&self, b: PadButton) -> Option<PadBinding> {
        self.binds[Self::idx(b)]
    }

    pub fn set(&mut self, b: PadButton, v: Option<PadBinding>) {
        self.binds[Self::idx(b)] = v;
    }

    pub fn set_from_setting(&mut self, id: &str, value: &str) -> Result<(), String> {
        let b = PadButton::by_id(id).ok_or_else(|| format!("unknown pad button '{id}'"))?;
        let v = PadBinding::parse(value)?;
        self.set(b, v);
        Ok(())
    }

    pub fn get_setting(&self, id: &str) -> Option<String> {
        let b = PadButton::by_id(id)?;
        Some(self.get(b).map(PadBinding::to_setting).unwrap_or_default())
    }

    pub fn to_settings(&self) -> Vec<(String, String)> {
        PadButton::ALL
            .iter()
            .map(|b| (format!("pad.{}", b.id()), self.get(*b).map(PadBinding::to_setting).unwrap_or_default()))
            .collect()
    }
}

/// Everything [`PadConfig::frame`] needs from the settings.
#[derive(Debug, Clone, PartialEq)]
pub struct PadConfig {
    pub enabled: bool,
    /// Radial stick deadzone `0..=0.6`.
    pub deadzone: f32,
    /// Speed multiplier for camera pan and cursor (`1.0` = 100 %).
    pub speed: f32,
    pub invert_y: bool,
    pub map: PadMap,
}

impl Default for PadConfig {
    fn default() -> Self {
        Self::from_settings(&crate::settings::Settings::default())
    }
}

/// Cursor speed at full right-stick deflection and 100 % speed, logical px / s.
pub const CURSOR_PX_PER_SEC: f32 = 1100.0;
/// Camera pan at full left-stick deflection (same units as `SmoothCamera::pan_smooth`).
pub const PAN_PER_SEC: f32 = 1.4;
/// Zoom factor per second at full trigger (`>1` zooms out).
pub const ZOOM_PER_SEC: f32 = 2.2;

/// One polled step of pad input, ready to apply to the camera / cursor / actions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PadFrame {
    /// Camera pan (right, forward) in `pan_smooth` units for this step.
    pub pan: (f32, f32),
    /// Multiplicative zoom for this step (`1.0` = none, `>1` = out).
    pub zoom: f32,
    /// Cursor motion in logical UI pixels for this step (y down).
    pub cursor: (f32, f32),
    /// Bindings whose button went down / up this step.
    pub pressed: Vec<PadBinding>,
    pub released: Vec<PadBinding>,
    /// Phase 111: raw button edges (menus, radial menus) and the held buttons.
    pub buttons_down: Vec<PadButton>,
    pub buttons_up: Vec<PadButton>,
    /// The button behind each entry of `pressed` (same order).
    pub pressed_buttons: Vec<PadButton>,
    pub held: u16,
    /// Phase 111: both sticks after the deadzone (x right, y up; no curve, no speed) and
    /// the triggers (`0..=1`), for radial menus and menu navigation.
    pub left: (f32, f32),
    pub right: (f32, f32),
    pub triggers: (f32, f32),
}

impl PadFrame {
    pub fn is_idle(&self) -> bool {
        self.pan == (0.0, 0.0)
            && (self.zoom - 1.0).abs() < 1e-6
            && self.cursor == (0.0, 0.0)
            && self.pressed.is_empty()
            && self.released.is_empty()
            && self.buttons_down.is_empty()
            && self.buttons_up.is_empty()
    }

    /// Whether this step carries any deliberate input (a button edge, a stick or trigger
    /// past the deadzone): the "last input was a pad" signal for glyph prompts.
    pub fn is_active(&self) -> bool {
        !self.buttons_down.is_empty()
            || self.held != 0
            || self.left != (0.0, 0.0)
            || self.right != (0.0, 0.0)
            || self.triggers.0 > 0.3
            || self.triggers.1 > 0.3
    }
}

/// Radial deadzone: inside `dz` → 0, outside rescaled to start at 0 so there is no jump.
pub fn radial_deadzone(x: f32, y: f32, dz: f32) -> (f32, f32) {
    let m = (x * x + y * y).sqrt();
    if m <= dz || m <= 1e-6 {
        return (0.0, 0.0);
    }
    let mag = ((m - dz) / (1.0 - dz).max(1e-3)).min(1.0);
    (x / m * mag, y / m * mag)
}

/// Squared response curve keeping direction (fine control near the centre).
fn curve(x: f32, y: f32) -> (f32, f32) {
    let m = (x * x + y * y).sqrt();
    (x * m, y * m)
}

impl PadConfig {
    pub fn from_settings(s: &crate::settings::Settings) -> Self {
        Self {
            enabled: s.gamepad,
            deadzone: f32::from(s.pad_deadzone.min(crate::settings::PAD_DEADZONE_MAX)) / 100.0,
            speed: f32::from(s.pad_speed) / 100.0,
            invert_y: s.pad_invert_y,
            map: s.pad.clone(),
        }
    }

    /// Maps `prev` → `cur` over `dt` seconds.
    pub fn frame(&self, prev: &PadState, cur: &PadState, dt: f32) -> PadFrame {
        let mut f = PadFrame { zoom: 1.0, ..Default::default() };
        if !self.enabled {
            return f;
        }
        let dt = dt.clamp(0.0, 0.25);
        let (lx, ly) = curve_dz(cur.axes[AXIS_LX], cur.axes[AXIS_LY], self.deadzone);
        let (rx, ry) = curve_dz(cur.axes[AXIS_RX], cur.axes[AXIS_RY], self.deadzone);
        let ly = if self.invert_y { -ly } else { ly };
        f.pan = (lx * PAN_PER_SEC * self.speed * dt, ly * PAN_PER_SEC * self.speed * dt);
        // Stick up (positive) moves the cursor up the screen (y down).
        f.cursor = (rx * CURSOR_PX_PER_SEC * self.speed * dt, -ry * CURSOR_PX_PER_SEC * self.speed * dt);
        let trig = |v: f32| {
            if v > self.deadzone * 0.5 { (v - self.deadzone * 0.5) / (1.0 - self.deadzone * 0.5) } else { 0.0 }
        };
        let zoom_in = trig(cur.axes[AXIS_RT].clamp(0.0, 1.0));
        let zoom_out = trig(cur.axes[AXIS_LT].clamp(0.0, 1.0));
        f.zoom = ZOOM_PER_SEC.powf((zoom_out - zoom_in) * dt);
        f.left = radial_deadzone(cur.axes[AXIS_LX].clamp(-1.0, 1.0), cur.axes[AXIS_LY].clamp(-1.0, 1.0), self.deadzone);
        f.right =
            radial_deadzone(cur.axes[AXIS_RX].clamp(-1.0, 1.0), cur.axes[AXIS_RY].clamp(-1.0, 1.0), self.deadzone);
        f.triggers = (cur.axes[AXIS_LT].clamp(0.0, 1.0), cur.axes[AXIS_RT].clamp(0.0, 1.0));
        f.held = cur.buttons;
        for b in PadButton::ALL {
            let (was, is) = (prev.pressed(b), cur.pressed(b));
            if was == is {
                continue;
            }
            if is {
                f.buttons_down.push(b);
            } else {
                f.buttons_up.push(b);
            }
            if let Some(bind) = self.map.get(b) {
                if is {
                    f.pressed.push(bind);
                    f.pressed_buttons.push(b);
                } else {
                    f.released.push(bind);
                }
            }
        }
        f
    }
}

fn curve_dz(x: f32, y: f32, dz: f32) -> (f32, f32) {
    let (x, y) = radial_deadzone(x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0), dz);
    curve(x, y)
}

/// Normalises a raw axis value from `[min, max]` to `-1..=1` (sticks) or `0..=1` (triggers).
#[cfg_attr(not(any(target_os = "linux", windows, test)), allow(dead_code))]
pub fn normalize_axis(v: i32, min: i32, max: i32, trigger: bool) -> f32 {
    if max <= min {
        return 0.0;
    }
    let t = (v.clamp(min, max) - min) as f32 / (max - min) as f32;
    if trigger { t } else { t * 2.0 - 1.0 }
}

// ---------------------------------------------------------------------------
// Polling front-end
// ---------------------------------------------------------------------------

/// The first connected pad, polled once per frame.
pub struct Gamepads {
    backend: backend::Backend,
    prev: PadState,
    last_poll: Option<Instant>,
    /// Name of the connected pad (for the status line / log).
    pub name: Option<String>,
}

impl Default for Gamepads {
    fn default() -> Self {
        Self::new()
    }
}

impl Gamepads {
    pub fn new() -> Self {
        Self { backend: backend::Backend::new(), prev: PadState::default(), last_poll: None, name: None }
    }

    /// Human-readable backend name (`evdev`, `xinput`, `none`).
    pub fn backend_name(&self) -> &'static str {
        backend::NAME
    }

    /// Polls the device and maps the change since the last call. `None` while no pad is
    /// connected (or the backend is unavailable).
    pub fn poll(&mut self, cfg: &PadConfig) -> Option<PadFrame> {
        let now = Instant::now();
        let dt = self.last_poll.map_or(Duration::ZERO, |t| now - t).as_secs_f32();
        self.last_poll = Some(now);
        if !cfg.enabled {
            return None;
        }
        let Some(cur) = self.backend.poll() else {
            self.prev = PadState::default();
            self.name = None;
            return None;
        };
        self.name = self.backend.name();
        let f = cfg.frame(&self.prev, &cur, dt);
        self.prev = cur;
        Some(f)
    }
}

/// `farust gamepad [--seconds N]`: prints the backend, the connected pad and live mapped
/// frames (diagnostics for deadzones and bindings).
pub fn cmd_gamepad(args: &[String]) -> Result<(), String> {
    let secs: f32 = args
        .iter()
        .position(|a| a == "--seconds")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(5.0);
    let s = crate::settings::input_settings();
    let cfg = PadConfig::from_settings(&s);
    let mut pads = Gamepads::new();
    println!("gamepad backend: {}", pads.backend_name());
    println!(
        "settings: enabled={} deadzone={:.2} speed={:.2} invert_y={}",
        cfg.enabled, cfg.deadzone, cfg.speed, cfg.invert_y
    );
    for (k, v) in cfg.map.to_settings() {
        println!("  {k} = {v}");
    }
    let start = Instant::now();
    let mut announced = false;
    while start.elapsed().as_secs_f32() < secs {
        let f = pads.poll(&PadConfig { enabled: true, ..cfg.clone() });
        if let Some(name) = &pads.name
            && !announced
        {
            println!("connected: {name}");
            announced = true;
        }
        if let Some(f) = f
            && !f.is_idle()
        {
            println!(
                "pan=({:+.3},{:+.3}) zoom={:.3} cursor=({:+.1},{:+.1}) pressed={:?} released={:?}",
                f.pan.0, f.pan.1, f.zoom, f.cursor.0, f.cursor.1, f.pressed, f.released
            );
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    if !announced {
        println!("no gamepad connected");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Backends
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
mod backend {
    //! Linux evdev: no udev / libc crate needed. A device qualifies when its
    //! `capabilities/key` bitmap in sysfs has `BTN_GAMEPAD` (0x130); events are read
    //! non-blocking from `/dev/input/eventN` (readable for the seat user via logind ACLs).
    use super::*;
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::os::unix::io::AsRawFd;
    use std::path::{Path, PathBuf};

    pub const NAME: &str = "evdev";

    const EV_KEY: u16 = 1;
    const EV_ABS: u16 = 3;
    const BTN_GAMEPAD: usize = 0x130;
    const O_NONBLOCK: i32 = 0o4000;

    unsafe extern "C" {
        fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
    }

    struct Device {
        file: File,
        name: String,
        /// `(min, max)` per evdev ABS code we use.
        ranges: [(i32, i32); 0x12],
        state: PadState,
    }

    pub struct Backend {
        dev: Option<Device>,
        next_scan: Instant,
    }

    fn test_bit(words: &[u64], bit: usize) -> bool {
        words.get(bit / 64).is_some_and(|w| w >> (bit % 64) & 1 == 1)
    }

    /// Parses a sysfs capability bitmap (`"1f0000 0 0 0 0"`, most significant word first,
    /// `unsigned long` words).
    pub(super) fn parse_caps(s: &str) -> Vec<u64> {
        let words: Vec<u64> = s.split_whitespace().rev().map(|w| u64::from_str_radix(w, 16).unwrap_or(0)).collect();
        if usize::BITS == 64 {
            return words;
        }
        // 32-bit kernels: pairs of 32-bit words.
        words.chunks(2).map(|c| c[0] | c.get(1).map_or(0, |h| h << 32)).collect()
    }

    fn sysfs_is_gamepad(event_dir: &Path) -> bool {
        std::fs::read_to_string(event_dir.join("device/capabilities/key"))
            .is_ok_and(|s| test_bit(&parse_caps(&s), BTN_GAMEPAD))
    }

    /// `EVIOCGABS(code)` = `_IOR('E', 0x40 + code, struct input_absinfo)` (generic ioctl
    /// encoding; architectures with another encoding keep the default ranges).
    fn abs_range(file: &File, code: usize) -> Option<(i32, i32)> {
        if !cfg!(any(
            target_arch = "x86_64",
            target_arch = "x86",
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "riscv64"
        )) {
            return None;
        }
        let mut info = [0i32; 6];
        let size = std::mem::size_of_val(&info) as std::ffi::c_ulong;
        let req: std::ffi::c_ulong =
            (2 << 30) | (size << 16) | ((b'E' as std::ffi::c_ulong) << 8) | (0x40 + code as std::ffi::c_ulong);
        // SAFETY: EVIOCGABS writes exactly one `struct input_absinfo` (6 × i32) into `info`.
        let r = unsafe { ioctl(file.as_raw_fd(), req, info.as_mut_ptr()) };
        (r >= 0 && info[2] > info[1]).then_some((info[1], info[2]))
    }

    fn open(event_dir: &Path, node: &Path) -> Option<Device> {
        let file = std::fs::OpenOptions::new().read(true).custom_flags(O_NONBLOCK).open(node).ok()?;
        let name = std::fs::read_to_string(event_dir.join("device/name")).unwrap_or_default().trim().to_string();
        let mut ranges = [(-32768, 32767); 0x12];
        ranges[2] = (0, 255);
        ranges[5] = (0, 255);
        ranges[9] = (0, 255);
        ranges[10] = (0, 255);
        ranges[0x10] = (-1, 1);
        ranges[0x11] = (-1, 1);
        for (code, r) in ranges.iter_mut().enumerate() {
            if let Some(got) = abs_range(&file, code) {
                *r = got;
            }
        }
        Some(Device { file, name, ranges, state: PadState::default() })
    }

    fn scan() -> Option<Device> {
        let mut dirs: Vec<PathBuf> = std::fs::read_dir("/sys/class/input")
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("event")))
            .collect();
        dirs.sort();
        dirs.into_iter().filter(|d| sysfs_is_gamepad(d)).find_map(|d| {
            let node = Path::new("/dev/input").join(d.file_name()?);
            open(&d, &node)
        })
    }

    /// Applies one evdev event to `st`.
    pub(super) fn apply_event(st: &mut PadState, ranges: &[(i32, i32); 0x12], ty: u16, code: u16, value: i32) {
        if ty == EV_KEY {
            let b = match code {
                0x130 => Some(PadButton::South),
                0x131 => Some(PadButton::East),
                // Xbox-style pads report X as BTN_X (0x133, alias BTN_NORTH) and Y as BTN_Y.
                0x133 => Some(PadButton::West),
                0x134 => Some(PadButton::North),
                0x136 => Some(PadButton::LeftShoulder),
                0x137 => Some(PadButton::RightShoulder),
                0x13a => Some(PadButton::Back),
                0x13b => Some(PadButton::Start),
                0x13d => Some(PadButton::LeftStick),
                0x13e => Some(PadButton::RightStick),
                0x220 => Some(PadButton::DpadUp),
                0x221 => Some(PadButton::DpadDown),
                0x222 => Some(PadButton::DpadLeft),
                0x223 => Some(PadButton::DpadRight),
                // Digital triggers (pads without analog ones).
                0x138 => {
                    st.axes[AXIS_LT] = if value != 0 { 1.0 } else { 0.0 };
                    None
                }
                0x139 => {
                    st.axes[AXIS_RT] = if value != 0 { 1.0 } else { 0.0 };
                    None
                }
                _ => None,
            };
            if let Some(b) = b {
                *st = st.with_button(b, value != 0);
            }
        } else if ty == EV_ABS && (code as usize) < ranges.len() {
            let (lo, hi) = ranges[code as usize];
            match code {
                0 => st.axes[AXIS_LX] = normalize_axis(value, lo, hi, false),
                1 => st.axes[AXIS_LY] = -normalize_axis(value, lo, hi, false),
                3 => st.axes[AXIS_RX] = normalize_axis(value, lo, hi, false),
                4 => st.axes[AXIS_RY] = -normalize_axis(value, lo, hi, false),
                2 | 10 => st.axes[AXIS_LT] = normalize_axis(value, lo, hi, true),
                5 | 9 => st.axes[AXIS_RT] = normalize_axis(value, lo, hi, true),
                0x10 => {
                    *st = st.with_button(PadButton::DpadLeft, value < 0).with_button(PadButton::DpadRight, value > 0)
                }
                0x11 => *st = st.with_button(PadButton::DpadUp, value < 0).with_button(PadButton::DpadDown, value > 0),
                _ => {}
            }
        }
    }

    impl Backend {
        pub fn new() -> Self {
            Self { dev: None, next_scan: Instant::now() }
        }

        pub fn name(&self) -> Option<String> {
            self.dev.as_ref().map(|d| d.name.clone())
        }

        pub fn poll(&mut self) -> Option<PadState> {
            if self.dev.is_none() {
                if Instant::now() < self.next_scan {
                    return None;
                }
                self.next_scan = Instant::now() + Duration::from_secs(2);
                self.dev = scan();
            }
            let dev = self.dev.as_mut()?;
            let ev_size = 2 * std::mem::size_of::<std::ffi::c_long>() + 8;
            let mut buf = [0u8; 64 * 24];
            let chunk = (buf.len() / ev_size) * ev_size;
            loop {
                match dev.file.read(&mut buf[..chunk]) {
                    Ok(0) => break,
                    Ok(n) => {
                        for ev in buf[..n].chunks_exact(ev_size) {
                            let o = ev_size - 8;
                            let ty = u16::from_ne_bytes([ev[o], ev[o + 1]]);
                            let code = u16::from_ne_bytes([ev[o + 2], ev[o + 3]]);
                            let value = i32::from_ne_bytes([ev[o + 4], ev[o + 5], ev[o + 6], ev[o + 7]]);
                            apply_event(&mut dev.state, &dev.ranges, ty, code, value);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        // Unplugged (ENODEV): rescan later.
                        self.dev = None;
                        return None;
                    }
                }
            }
            Some(dev.state)
        }
    }
}

#[cfg(windows)]
mod backend {
    //! Windows XInput, loaded at runtime (no import library needed).
    use super::*;
    use std::ffi::c_void;

    pub const NAME: &str = "xinput";

    #[repr(C)]
    #[derive(Default)]
    struct XInputGamepad {
        buttons: u16,
        left_trigger: u8,
        right_trigger: u8,
        thumb_lx: i16,
        thumb_ly: i16,
        thumb_rx: i16,
        thumb_ry: i16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct XInputState {
        packet: u32,
        pad: XInputGamepad,
    }

    type GetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryA(name: *const u8) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }

    pub struct Backend {
        get_state: Option<GetState>,
        user: Option<u32>,
        next_scan: Instant,
    }

    impl Backend {
        pub fn new() -> Self {
            let mut get_state = None;
            for dll in [&b"xinput1_4.dll\0"[..], b"xinput1_3.dll\0", b"xinput9_1_0.dll\0"] {
                // SAFETY: NUL-terminated names; the returned pointer is checked for null and
                // has the documented `XInputGetState` signature.
                unsafe {
                    let m = LoadLibraryA(dll.as_ptr());
                    if m.is_null() {
                        continue;
                    }
                    let p = GetProcAddress(m, c"XInputGetState".as_ptr().cast());
                    if !p.is_null() {
                        get_state = Some(std::mem::transmute::<*mut c_void, GetState>(p));
                        break;
                    }
                }
            }
            Self { get_state, user: None, next_scan: Instant::now() }
        }

        pub fn name(&self) -> Option<String> {
            self.user.map(|u| format!("XInput controller {}", u + 1))
        }

        fn read(&self, user: u32) -> Option<XInputGamepad> {
            let f = self.get_state?;
            let mut st = XInputState::default();
            // SAFETY: `st` is a valid, writable XINPUT_STATE.
            (unsafe { f(user, &mut st) } == 0).then_some(st.pad)
        }

        pub fn poll(&mut self) -> Option<PadState> {
            if self.user.is_none() {
                if Instant::now() < self.next_scan {
                    return None;
                }
                self.next_scan = Instant::now() + Duration::from_secs(2);
                self.user = (0..4).find(|u| self.read(*u).is_some());
            }
            let Some(g) = self.user.and_then(|u| self.read(u)) else {
                self.user = None;
                return None;
            };
            let mut s = PadState::default();
            s.axes[AXIS_LX] = normalize_axis(i32::from(g.thumb_lx), -32768, 32767, false);
            s.axes[AXIS_LY] = normalize_axis(i32::from(g.thumb_ly), -32768, 32767, false);
            s.axes[AXIS_RX] = normalize_axis(i32::from(g.thumb_rx), -32768, 32767, false);
            s.axes[AXIS_RY] = normalize_axis(i32::from(g.thumb_ry), -32768, 32767, false);
            s.axes[AXIS_LT] = f32::from(g.left_trigger) / 255.0;
            s.axes[AXIS_RT] = f32::from(g.right_trigger) / 255.0;
            const MAP: [(u16, PadButton); 14] = [
                (0x0001, PadButton::DpadUp),
                (0x0002, PadButton::DpadDown),
                (0x0004, PadButton::DpadLeft),
                (0x0008, PadButton::DpadRight),
                (0x0010, PadButton::Start),
                (0x0020, PadButton::Back),
                (0x0040, PadButton::LeftStick),
                (0x0080, PadButton::RightStick),
                (0x0100, PadButton::LeftShoulder),
                (0x0200, PadButton::RightShoulder),
                (0x1000, PadButton::South),
                (0x2000, PadButton::East),
                (0x4000, PadButton::West),
                (0x8000, PadButton::North),
            ];
            for (mask, b) in MAP {
                s = s.with_button(b, g.buttons & mask != 0);
            }
            Some(s)
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod backend {
    //! No native backend on this platform yet (macOS: IOKit HID is a leftover).
    use super::*;

    pub const NAME: &str = "none";

    pub struct Backend;

    impl Backend {
        pub fn new() -> Self {
            Backend
        }

        pub fn name(&self) -> Option<String> {
            None
        }

        pub fn poll(&mut self) -> Option<PadState> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> PadConfig {
        PadConfig { enabled: true, deadzone: 0.2, speed: 1.0, invert_y: false, map: PadMap::default() }
    }

    #[test]
    fn deadzone_swallows_drift_and_rescales_without_a_jump() {
        assert_eq!(radial_deadzone(0.1, -0.1, 0.2), (0.0, 0.0));
        let (x, _) = radial_deadzone(0.21, 0.0, 0.2);
        assert!(x > 0.0 && x < 0.02, "{x}");
        let (x, y) = radial_deadzone(1.0, 0.0, 0.2);
        assert!((x - 1.0).abs() < 1e-6 && y == 0.0);
        // Diagonal keeps direction.
        let (x, y) = radial_deadzone(0.6, 0.6, 0.2);
        assert!((x - y).abs() < 1e-6 && x > 0.0);
        let idle = PadState { axes: [0.15, -0.12, 0.1, 0.05, 0.05, 0.0], buttons: 0 };
        assert!(cfg().frame(&PadState::default(), &idle, 0.016).is_idle());
    }

    #[test]
    fn sticks_triggers_and_buttons_map_to_camera_cursor_and_bindings() {
        let c = cfg();
        let cur = PadState { axes: [1.0, 0.0, 0.0, 1.0, 0.0, 1.0], buttons: PadButton::South.bit() };
        let f = c.frame(&PadState::default(), &cur, 0.1);
        assert!((f.pan.0 - PAN_PER_SEC * 0.1).abs() < 1e-5 && f.pan.1 == 0.0, "{:?}", f.pan);
        assert!(f.cursor.0 == 0.0 && (f.cursor.1 + CURSOR_PX_PER_SEC * 0.1).abs() < 1e-3, "stick up = cursor up");
        assert!(f.zoom < 1.0, "right trigger zooms in");
        assert_eq!(f.pressed, vec![PadBinding::Select]);
        // Held: no new edge; release produces the release edge.
        let f2 = c.frame(&cur, &cur, 0.1);
        assert!(f2.pressed.is_empty() && f2.released.is_empty());
        let f3 = c.frame(&cur, &PadState::default(), 0.1);
        assert_eq!(f3.released, vec![PadBinding::Select]);
        // Left trigger zooms out, invert flips the pan's forward axis, speed scales.
        let lt = PadState { axes: [0.0, 1.0, 0.0, 0.0, 1.0, 0.0], buttons: 0 };
        let mut inv = cfg();
        inv.invert_y = true;
        inv.speed = 2.0;
        let f4 = inv.frame(&PadState::default(), &lt, 0.1);
        assert!(f4.zoom > 1.0);
        assert!((f4.pan.1 + PAN_PER_SEC * 0.2).abs() < 1e-5, "{:?}", f4.pan);
        // Disabled config maps nothing.
        let off = PadConfig { enabled: false, ..cfg() };
        assert!(off.frame(&PadState::default(), &cur, 0.1).is_idle());
    }

    #[test]
    fn pad_map_round_trips_through_settings_and_rejects_garbage() {
        let mut s = crate::settings::Settings::default();
        s.set("pad.x", "select_acu").unwrap();
        s.set("pad.start", "").unwrap();
        s.set("pad.y", "command").unwrap();
        assert!(s.set("pad.zz", "select").is_err());
        assert!(s.set("pad.a", "no_such_action").is_err());
        assert_eq!(s.pad.get(PadButton::West), Some(PadBinding::Key(KeyAction::SelectAcu)));
        assert_eq!(s.pad.get(PadButton::Start), None);
        let text = s.to_ini();
        assert!(text.contains("\npad.x=select_acu\n") && text.contains("\npad.start=\n"), "{text}");
        let (back, w) = crate::settings::Settings::parse(&text);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(back.pad, s.pad);
        // Every default binding is a real key action or select / command.
        for b in PadButton::ALL {
            let v = PadMap::default().get_setting(b.id()).unwrap();
            assert!(PadBinding::parse(&v).unwrap().is_some(), "{} -> {v}", b.id());
        }
    }

    #[test]
    fn axis_normalisation() {
        assert_eq!(normalize_axis(-32768, -32768, 32767, false), -1.0);
        assert_eq!(normalize_axis(32767, -32768, 32767, false), 1.0);
        assert!(normalize_axis(0, -32768, 32767, false).abs() < 1e-4);
        assert_eq!(normalize_axis(255, 0, 255, true), 1.0);
        assert_eq!(normalize_axis(5, 3, 3, true), 0.0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn evdev_events_and_capability_bitmaps_decode() {
        // BTN_GAMEPAD (0x130) lives in word 4 (bits 256..319): 0x130 - 256 = 48.
        let caps = backend::parse_caps("7cdb000000000000 0 0 0 0");
        assert!(caps.len() == 5 && caps[4] >> 48 & 1 == 1, "{caps:x?}");
        let mut ranges = [(-32768, 32767); 0x12];
        ranges[5] = (0, 1023);
        ranges[0x11] = (-1, 1);
        let mut st = PadState::default();
        backend::apply_event(&mut st, &ranges, 1, 0x130, 1);
        backend::apply_event(&mut st, &ranges, 3, 1, -32768); // left stick fully up
        backend::apply_event(&mut st, &ranges, 3, 5, 1023); // right trigger
        backend::apply_event(&mut st, &ranges, 3, 0x11, -1); // hat up
        assert!(st.pressed(PadButton::South) && st.pressed(PadButton::DpadUp));
        assert!((st.axes[AXIS_LY] - 1.0).abs() < 1e-6 && (st.axes[AXIS_RT] - 1.0).abs() < 1e-6);
        backend::apply_event(&mut st, &ranges, 3, 0x11, 0);
        backend::apply_event(&mut st, &ranges, 1, 0x130, 0);
        assert!(!st.pressed(PadButton::South) && !st.pressed(PadButton::DpadUp));
    }
}
