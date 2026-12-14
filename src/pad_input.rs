//! Phase 111: controller input shared by the menus and the match.
//!
//! - **Last input device.** [`note_pad`] / [`note_keyboard_mouse`] record which device the
//!   player used last; [`pad_active`] makes tooltips and hints show pad button glyphs
//!   instead of key names while the pad is in use.
//! - **Glyph style.** Generic letters in circles (A / B / X / Y) by default; plain geometric
//!   shapes (cross / circle / square / triangle) when the connected pad's name says it is a
//!   PlayStation-style pad ([`GlyphStyle::for_pad_name`]). Both are drawn from geometry
//!   (`ui_kit::pad_glyphs`), never from any platform's button art.
//! - **Menu navigation.** [`MenuPadMapper`] turns pad frames into [`PadNav`] steps: the D-pad
//!   and the left stick move the focus (with a key-repeat style delay), A activates, B goes
//!   back (= Esc), LB / RB switch tabs, the triggers page lists, Start goes to the main
//!   menu, Y opens the on-screen keyboard on a focused text field. The menus dispatch these
//!   into the existing focus chain (`ui_kit::Focus`), so no screen has pad-specific code.
//!
//! Presentation / input only: nothing here touches the simulation.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::gamepad::{PadButton, PadFrame};
use crate::ui_kit::FocusMove;

// ---------------------------------------------------------------------------
// Last input device and glyph style
// ---------------------------------------------------------------------------

/// 0 = keyboard / mouse, 1 = pad (letters), 2 = pad (shapes).
static LAST_INPUT: AtomicU8 = AtomicU8::new(0);

thread_local! {
    /// Test / audit override of [`LAST_INPUT`] (`u8::MAX` = none).
    static FORCED: std::cell::Cell<u8> = const { std::cell::Cell::new(u8::MAX) };
}

/// How pad buttons are drawn in prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GlyphStyle {
    /// Letters in coloured circles (A green, B red, X blue, Y yellow).
    #[default]
    Letters,
    /// Plain geometric shapes (cross, circle, square, triangle).
    Shapes,
}

impl GlyphStyle {
    /// Shapes for pads whose name says PlayStation / DualShock / DualSense / Sony.
    pub fn for_pad_name(name: Option<&str>) -> Self {
        let n = name.unwrap_or_default().to_ascii_lowercase();
        if ["playstation", "dualshock", "dualsense", "sony", "ps4", "ps5"].iter().any(|k| n.contains(k)) {
            GlyphStyle::Shapes
        } else {
            GlyphStyle::Letters
        }
    }
}

/// The player used the pad (`style` from the connected pad's name).
pub fn note_pad(style: GlyphStyle) {
    LAST_INPUT.store(if style == GlyphStyle::Shapes { 2 } else { 1 }, Ordering::Relaxed);
}

/// The player used the keyboard or mouse.
pub fn note_keyboard_mouse() {
    LAST_INPUT.store(0, Ordering::Relaxed);
}

fn last() -> u8 {
    let f = FORCED.with(|c| c.get());
    if f != u8::MAX { f } else { LAST_INPUT.load(Ordering::Relaxed) }
}

/// Whether the last input came from a pad (prompts show pad glyphs).
pub fn pad_active() -> bool {
    last() != 0
}

/// The glyph style of the last pad used.
pub fn glyph_style() -> GlyphStyle {
    if last() == 2 { GlyphStyle::Shapes } else { GlyphStyle::Letters }
}

/// Forces the input device on this thread (tests, `ui-audit` pad states); `None` clears it.
pub fn force_on_thread(pad: Option<GlyphStyle>) {
    FORCED.with(|c| {
        c.set(match pad {
            None => u8::MAX,
            Some(GlyphStyle::Letters) => 1,
            Some(GlyphStyle::Shapes) => 2,
        })
    });
}

/// Localized name of a button (pad bindings screen, pad overlay).
pub fn button_label_lang(b: PadButton, lang: &str) -> String {
    let (k, fb) = match b {
        PadButton::South => ("pad.btn.a", "A button"),
        PadButton::East => ("pad.btn.b", "B button"),
        PadButton::West => ("pad.btn.x", "X button"),
        PadButton::North => ("pad.btn.y", "Y button"),
        PadButton::LeftShoulder => ("pad.btn.lb", "Left bumper"),
        PadButton::RightShoulder => ("pad.btn.rb", "Right bumper"),
        PadButton::Back => ("pad.btn.back", "Back / View"),
        PadButton::Start => ("pad.btn.start", "Start / Menu"),
        PadButton::LeftStick => ("pad.btn.ls", "Left stick click"),
        PadButton::RightStick => ("pad.btn.rs", "Right stick click"),
        PadButton::DpadUp => ("pad.btn.up", "D-pad up"),
        PadButton::DpadDown => ("pad.btn.down", "D-pad down"),
        PadButton::DpadLeft => ("pad.btn.left", "D-pad left"),
        PadButton::DpadRight => ("pad.btn.right", "D-pad right"),
    };
    crate::loc::tr_lang(lang, k, fb)
}

// ---------------------------------------------------------------------------
// Menu navigation
// ---------------------------------------------------------------------------

/// One menu navigation step from the pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadNav {
    /// D-pad / left stick: move the focus.
    Move(FocusMove),
    /// A: activate the focused widget.
    Activate,
    /// B: back (the same as Esc).
    Back,
    /// LB / RB: previous / next tab.
    Tab(i32),
    /// LT / RT: page the list up / down.
    Page(i32),
    /// Start: the main menu.
    Home,
    /// Y: on-screen keyboard for the focused text field.
    Keyboard,
}

/// First repeat after a held direction, then the repeat interval (seconds).
pub const REPEAT_DELAY: f32 = 0.38;
pub const REPEAT_EVERY: f32 = 0.11;
/// Stick deflection that counts as a direction press.
const STICK_PRESS: f32 = 0.55;
/// Trigger pull that counts as a page press.
const TRIGGER_PRESS: f32 = 0.6;

/// Maps pad frames to menu navigation with key-repeat on held directions.
#[derive(Debug, Clone, Default)]
pub struct MenuPadMapper {
    held_dir: Option<FocusMove>,
    held_for: f32,
    next_repeat: f32,
    trig: (bool, bool),
}

impl MenuPadMapper {
    /// The direction the D-pad or the left stick points to (D-pad first).
    fn direction(f: &PadFrame) -> Option<FocusMove> {
        let held = |b: PadButton| f.held & b.bit() != 0;
        if held(PadButton::DpadUp) {
            return Some(FocusMove::Up);
        }
        if held(PadButton::DpadDown) {
            return Some(FocusMove::Down);
        }
        if held(PadButton::DpadLeft) {
            return Some(FocusMove::Left);
        }
        if held(PadButton::DpadRight) {
            return Some(FocusMove::Right);
        }
        let (x, y) = f.left;
        if x.hypot(y) < STICK_PRESS {
            return None;
        }
        Some(if y.abs() >= x.abs() {
            if y > 0.0 { FocusMove::Up } else { FocusMove::Down }
        } else if x > 0.0 {
            FocusMove::Right
        } else {
            FocusMove::Left
        })
    }

    /// The navigation steps of one frame `dt` seconds after the previous one.
    pub fn step(&mut self, f: &PadFrame, dt: f32) -> Vec<PadNav> {
        let mut out = Vec::new();
        // Directions: a new direction fires at once, a held one repeats.
        match Self::direction(f) {
            Some(d) if self.held_dir != Some(d) => {
                self.held_dir = Some(d);
                self.held_for = 0.0;
                self.next_repeat = REPEAT_DELAY;
                out.push(PadNav::Move(d));
            }
            Some(d) => {
                self.held_for += dt.clamp(0.0, 0.25);
                while self.held_for >= self.next_repeat {
                    self.next_repeat += REPEAT_EVERY;
                    out.push(PadNav::Move(d));
                }
            }
            None => self.held_dir = None,
        }
        for b in &f.buttons_down {
            match b {
                PadButton::South => out.push(PadNav::Activate),
                PadButton::East => out.push(PadNav::Back),
                PadButton::North => out.push(PadNav::Keyboard),
                PadButton::LeftShoulder => out.push(PadNav::Tab(-1)),
                PadButton::RightShoulder => out.push(PadNav::Tab(1)),
                PadButton::Start => out.push(PadNav::Home),
                _ => {}
            }
        }
        let (lt, rt) = (f.triggers.0 > TRIGGER_PRESS, f.triggers.1 > TRIGGER_PRESS);
        if lt && !self.trig.0 {
            out.push(PadNav::Page(-1));
        }
        if rt && !self.trig.1 {
            out.push(PadNav::Page(1));
        }
        self.trig = (lt, rt);
        out
    }
}

/// Test helpers: pad states that press one button / tilt one stick.
#[cfg(test)]
pub mod script {
    use crate::gamepad::{AXIS_LT, AXIS_LX, AXIS_LY, AXIS_RT, PadButton, PadState};

    pub fn press(b: PadButton) -> PadState {
        PadState::default().with_button(b, true)
    }

    pub fn left(x: f32, y: f32) -> PadState {
        let mut s = PadState::default();
        s.axes[AXIS_LX] = x;
        s.axes[AXIS_LY] = y;
        s
    }

    pub fn triggers(lt: f32, rt: f32) -> PadState {
        let mut s = PadState::default();
        s.axes[AXIS_LT] = lt;
        s.axes[AXIS_RT] = rt;
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamepad::{PadConfig, PadMap, PadState};

    fn cfg() -> PadConfig {
        PadConfig { enabled: true, deadzone: 0.2, speed: 1.0, invert_y: false, map: PadMap::default() }
    }

    fn run(m: &mut MenuPadMapper, prev: &mut PadState, cur: PadState, dt: f32) -> Vec<PadNav> {
        let f = cfg().frame(prev, &cur, dt);
        *prev = cur;
        m.step(&f, dt)
    }

    #[test]
    fn dpad_stick_buttons_and_triggers_map_to_menu_steps_with_repeat() {
        let mut m = MenuPadMapper::default();
        let mut prev = PadState::default();
        assert_eq!(
            run(&mut m, &mut prev, script::press(PadButton::DpadDown), 0.016),
            vec![PadNav::Move(FocusMove::Down)]
        );
        // Held: nothing until the repeat delay, then one step per interval.
        assert!(run(&mut m, &mut prev, script::press(PadButton::DpadDown), 0.2).is_empty());
        assert_eq!(
            run(&mut m, &mut prev, script::press(PadButton::DpadDown), 0.2),
            vec![PadNav::Move(FocusMove::Down)]
        );
        assert_eq!(run(&mut m, &mut prev, script::press(PadButton::DpadDown), 0.11).len(), 1);
        assert!(run(&mut m, &mut prev, PadState::default(), 0.016).is_empty());
        assert_eq!(run(&mut m, &mut prev, script::left(-0.9, 0.1), 0.016), vec![PadNav::Move(FocusMove::Left)]);
        assert_eq!(run(&mut m, &mut prev, script::left(0.0, 0.9), 0.016), vec![PadNav::Move(FocusMove::Up)]);
        assert!(run(&mut m, &mut prev, script::left(0.3, 0.0), 0.016).is_empty(), "small tilt is no press");
        for (b, n) in [
            (PadButton::South, PadNav::Activate),
            (PadButton::East, PadNav::Back),
            (PadButton::North, PadNav::Keyboard),
            (PadButton::LeftShoulder, PadNav::Tab(-1)),
            (PadButton::RightShoulder, PadNav::Tab(1)),
            (PadButton::Start, PadNav::Home),
        ] {
            assert_eq!(run(&mut m, &mut prev, script::press(b), 0.016), vec![n], "{b:?}");
            assert!(run(&mut m, &mut prev, PadState::default(), 0.016).is_empty());
        }
        assert_eq!(run(&mut m, &mut prev, script::triggers(0.0, 1.0), 0.016), vec![PadNav::Page(1)]);
        assert!(run(&mut m, &mut prev, script::triggers(0.0, 1.0), 0.016).is_empty(), "held trigger pages once");
        assert_eq!(run(&mut m, &mut prev, script::triggers(1.0, 0.0), 0.016), vec![PadNav::Page(-1)]);
    }

    #[test]
    fn glyph_style_and_last_input() {
        assert_eq!(
            GlyphStyle::for_pad_name(Some("Sony Interactive Entertainment Wireless Controller")),
            GlyphStyle::Shapes
        );
        assert_eq!(GlyphStyle::for_pad_name(Some("DualSense Wireless Controller")), GlyphStyle::Shapes);
        assert_eq!(GlyphStyle::for_pad_name(Some("Microsoft X-Box 360 pad")), GlyphStyle::Letters);
        assert_eq!(GlyphStyle::for_pad_name(None), GlyphStyle::Letters);
        force_on_thread(Some(GlyphStyle::Shapes));
        assert!(pad_active() && glyph_style() == GlyphStyle::Shapes);
        force_on_thread(None);
        for b in PadButton::ALL {
            assert!(!button_label_lang(b, "de").is_empty());
        }
    }
}
