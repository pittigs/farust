//! Phase 111: pad button glyphs for prompts, tooltips and hint bars.
//!
//! Every glyph is plain geometry drawn at run time — generic letters in coloured circles
//! (A / B / X / Y), or plain cross / circle / square / triangle shapes for PlayStation-style
//! pads ([`crate::pad_input::GlyphStyle`]) — never a copy of any platform's button art.
//! The drawing goes through [`GlyphSink`], so the menus ([`Canvas`]) and the match HUD
//! (`hud_parity::Draw`) share one implementation.

use super::{Canvas, Rect, bold};
use crate::gamepad::PadButton;
use crate::pad_input::GlyphStyle;

/// A promptable pad control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Button(PadButton),
    LeftTrigger,
    RightTrigger,
    /// Left / right stick (tilt, not click).
    LeftStickMove,
    RightStickMove,
    /// The whole D-pad (any direction).
    Dpad,
}

/// What a glyph is drawn with.
pub trait GlyphSink {
    fn fill(&mut self, r: [f32; 4], c: [f32; 4]);
    fn seg(&mut self, a: (f32, f32), b: (f32, f32), t: f32, c: [f32; 4]);
    /// Short centred label (1–2 characters) inside a glyph.
    fn label(&mut self, cx: f32, cy: f32, px: f32, s: &str, c: [f32; 4]);
}

/// Bumper / trigger caps: generic abbreviations, the same in every language.
const CAP_LB: &str = "LB";
const CAP_RB: &str = "RB";
const CAP_LT: &str = "LT";
const CAP_RT: &str = "RT";
const RIM: [f32; 4] = [0.86, 0.89, 0.92, 1.0];
const BODY: [f32; 4] = [0.03, 0.035, 0.045, 1.0];

fn face_colour(b: PadButton, style: GlyphStyle) -> [f32; 4] {
    match (style, b) {
        // Linear colours dark enough for a light letter at 4.5 : 1 (green, red, blue, amber).
        (GlyphStyle::Letters, PadButton::South) => [0.027, 0.205, 0.031, 1.0],
        (GlyphStyle::Letters, PadButton::East) => [0.565, 0.021, 0.021, 1.0],
        (GlyphStyle::Letters, PadButton::West) => [0.007, 0.127, 0.527, 1.0],
        (GlyphStyle::Letters, PadButton::North) => [0.266, 0.102, 0.0, 1.0],
        (GlyphStyle::Shapes, PadButton::South) => [0.50, 0.66, 0.96, 1.0],
        (GlyphStyle::Shapes, PadButton::East) => [0.95, 0.42, 0.42, 1.0],
        (GlyphStyle::Shapes, PadButton::West) => [0.92, 0.55, 0.85, 1.0],
        (GlyphStyle::Shapes, PadButton::North) => [0.38, 0.84, 0.70, 1.0],
        _ => RIM,
    }
}

/// Filled disc from horizontal spans.
fn disc(s: &mut dyn GlyphSink, cx: f32, cy: f32, r: f32, c: [f32; 4]) {
    let n = (r * 1.5).ceil().max(4.0) as i32;
    for k in 0..n {
        let y0 = -r + 2.0 * r * k as f32 / n as f32;
        let y1 = -r + 2.0 * r * (k + 1) as f32 / n as f32;
        let ym = (y0 + y1) * 0.5;
        let half = (r * r - ym * ym).max(0.0).sqrt();
        s.fill([cx - half, cy + y0, 2.0 * half, y1 - y0 + 0.35], c);
    }
}

/// Circle outline from segments.
fn ring(s: &mut dyn GlyphSink, cx: f32, cy: f32, r: f32, t: f32, c: [f32; 4]) {
    let n = 20;
    for k in 0..n {
        let a0 = k as f32 / n as f32 * std::f32::consts::TAU;
        let a1 = (k + 1) as f32 / n as f32 * std::f32::consts::TAU;
        s.seg((cx + a0.cos() * r, cy + a0.sin() * r), (cx + a1.cos() * r, cy + a1.sin() * r), t, c);
    }
}

/// Width of a glyph drawn at height `size`.
pub fn glyph_width(g: Glyph, size: f32) -> f32 {
    match g {
        Glyph::Button(PadButton::LeftShoulder | PadButton::RightShoulder)
        | Glyph::LeftTrigger
        | Glyph::RightTrigger => size * 1.5,
        Glyph::Button(PadButton::Back | PadButton::Start) => size * 1.3,
        _ => size,
    }
}

/// Draws `g` with its top-left at `(x, y)`, `size` px tall; returns its width.
pub fn draw_glyph(s: &mut dyn GlyphSink, g: Glyph, x: f32, y: f32, size: f32, style: GlyphStyle) -> f32 {
    let w = glyph_width(g, size);
    let (cx, cy) = (x + w * 0.5, y + size * 0.5);
    let r = size * 0.5;
    match g {
        Glyph::Button(b @ (PadButton::South | PadButton::East | PadButton::West | PadButton::North)) => {
            let col = face_colour(b, style);
            match style {
                GlyphStyle::Letters => {
                    disc(s, cx, cy, r, col);
                    let l = match b {
                        PadButton::South => "A",
                        PadButton::East => "B",
                        PadButton::West => "X",
                        _ => "Y",
                    };
                    s.label(cx, cy, size * 0.62, l, RIM);
                }
                GlyphStyle::Shapes => {
                    disc(s, cx, cy, r, BODY);
                    let k = r * 0.46;
                    let t = (size * 0.11).max(1.2);
                    match b {
                        PadButton::South => {
                            s.seg((cx - k, cy - k), (cx + k, cy + k), t, col);
                            s.seg((cx - k, cy + k), (cx + k, cy - k), t, col);
                        }
                        PadButton::East => ring(s, cx, cy, k, t, col),
                        PadButton::West => {
                            let q = k * 0.9;
                            s.seg((cx - q, cy - q), (cx + q, cy - q), t, col);
                            s.seg((cx + q, cy - q), (cx + q, cy + q), t, col);
                            s.seg((cx + q, cy + q), (cx - q, cy + q), t, col);
                            s.seg((cx - q, cy + q), (cx - q, cy - q), t, col);
                        }
                        _ => {
                            let (top, bl, br) = ((cx, cy - k), (cx - k, cy + k * 0.75), (cx + k, cy + k * 0.75));
                            s.seg(top, bl, t, col);
                            s.seg(bl, br, t, col);
                            s.seg(br, top, t, col);
                        }
                    }
                }
            }
        }
        Glyph::Button(b @ (PadButton::LeftShoulder | PadButton::RightShoulder)) => {
            s.fill([x, y + size * 0.18, w, size * 0.64], RIM);
            s.fill([x + 1.0, y + size * 0.18 + 1.0, w - 2.0, size * 0.64 - 2.0], BODY);
            // Button caps, the same in every language (not UI copy).
            let cap = if b == PadButton::LeftShoulder { CAP_LB } else { CAP_RB };
            s.label(cx, cy, size * 0.5, cap, RIM);
        }
        Glyph::LeftTrigger | Glyph::RightTrigger => {
            s.fill([x + w * 0.08, y, w * 0.84, size], RIM);
            s.fill([x + w * 0.08 + 1.0, y + 1.0, w * 0.84 - 2.0, size - 2.0], BODY);
            let cap = if g == Glyph::LeftTrigger { CAP_LT } else { CAP_RT };
            s.label(cx, cy, size * 0.5, cap, RIM);
        }
        Glyph::Button(PadButton::Back) => {
            // Two overlapping windows ("view").
            let q = size * 0.22;
            disc(s, cx, cy, r, BODY);
            for (dx, dy) in [(-q * 0.5, -q * 0.5), (q * 0.5, q * 0.5)] {
                let (x0, y0) = (cx + dx - q, cy + dy - q * 0.8);
                s.seg((x0, y0), (x0 + 2.0 * q, y0), 1.3, RIM);
                s.seg((x0 + 2.0 * q, y0), (x0 + 2.0 * q, y0 + 1.6 * q), 1.3, RIM);
                s.seg((x0 + 2.0 * q, y0 + 1.6 * q), (x0, y0 + 1.6 * q), 1.3, RIM);
                s.seg((x0, y0 + 1.6 * q), (x0, y0), 1.3, RIM);
            }
        }
        Glyph::Button(PadButton::Start) => {
            // Three lines ("menu").
            disc(s, cx, cy, r, BODY);
            let q = size * 0.24;
            for k in -1..=1 {
                let yy = cy + k as f32 * q * 0.8;
                s.seg((cx - q, yy), (cx + q, yy), 1.4, RIM);
            }
        }
        Glyph::Button(PadButton::LeftStick | PadButton::RightStick) | Glyph::LeftStickMove | Glyph::RightStickMove => {
            let left = matches!(g, Glyph::LeftStickMove | Glyph::Button(PadButton::LeftStick));
            disc(s, cx, cy, r, BODY);
            ring(s, cx, cy, r * 0.82, 1.4, RIM);
            s.label(cx, cy, size * 0.5, if left { "L" } else { "R" }, RIM);
            if matches!(g, Glyph::Button(_)) {
                // Click: a dot under the letter.
                s.fill([cx - 1.2, cy + r * 0.52, 2.4, 2.4], RIM);
            }
        }
        Glyph::Dpad
        | Glyph::Button(PadButton::DpadUp | PadButton::DpadDown | PadButton::DpadLeft | PadButton::DpadRight) => {
            let a = size * 0.18;
            s.fill([cx - a, y, 2.0 * a, size], RIM);
            s.fill([x + (w - size) * 0.5, cy - a, size, 2.0 * a], RIM);
            s.fill([cx - a + 1.0, y + 1.0, 2.0 * a - 2.0, size - 2.0], BODY);
            s.fill([x + (w - size) * 0.5 + 1.0, cy - a + 1.0, size - 2.0, 2.0 * a - 2.0], BODY);
            let arm = match g {
                Glyph::Button(PadButton::DpadUp) => Some([cx - a + 1.0, y + 1.0, 2.0 * a - 2.0, r - a]),
                Glyph::Button(PadButton::DpadDown) => Some([cx - a + 1.0, cy + a, 2.0 * a - 2.0, r - a - 1.0]),
                Glyph::Button(PadButton::DpadLeft) => Some([x + 1.0, cy - a + 1.0, r - a, 2.0 * a - 2.0]),
                Glyph::Button(PadButton::DpadRight) => Some([cx + a, cy - a + 1.0, r - a - 1.0, 2.0 * a - 2.0]),
                _ => None,
            };
            if let Some(arm) = arm {
                s.fill(arm, [0.47, 0.86, 0.96, 1.0]);
            }
        }
    }
    w
}

impl GlyphSink for Canvas<'_> {
    fn fill(&mut self, r: [f32; 4], c: [f32; 4]) {
        self.rect(Rect::new(r[0], r[1], r[2], r[3]), c);
    }

    fn seg(&mut self, a: (f32, f32), b: (f32, f32), t: f32, c: [f32; 4]) {
        self.line(a, b, t, c);
    }

    fn label(&mut self, cx: f32, cy: f32, px: f32, s: &str, c: [f32; 4]) {
        let st = bold(px.max(8.0));
        let w = self.fonts.measure(st, s);
        let h = self.fonts.line_height(st);
        self.text(cx - w * 0.5, cy - h * 0.5, st, s, c);
    }
}

impl Canvas<'_> {
    /// Draws a pad glyph (last pad's style) with its top-left at `(x, y)`; returns its width.
    pub fn pad_glyph(&mut self, g: Glyph, x: f32, y: f32, size: f32) -> f32 {
        draw_glyph(self, g, x, y, size, crate::pad_input::glyph_style())
    }

    /// A row of `(glyph, label)` prompts right-aligned to `right` at `y`; returns its rect.
    pub fn pad_prompts(&mut self, right: f32, y: f32, items: &[(Glyph, String)]) -> Rect {
        let size = 20.0;
        let st = bold(13.0);
        let widths: Vec<f32> =
            items.iter().map(|(g, l)| glyph_width(*g, size) + 6.0 + self.fonts.measure(st, l)).collect();
        let total: f32 = widths.iter().sum::<f32>() + 18.0 * items.len().saturating_sub(1) as f32;
        let mut x = right - total;
        let r = Rect::new(x - 8.0, y - 4.0, total + 16.0, size + 8.0);
        self.rect(r, [0.02, 0.03, 0.045, 0.86]);
        for ((g, l), w) in items.iter().zip(widths) {
            let gw = self.pad_glyph(*g, x, y, size);
            let lh = self.fonts.line_height(st);
            self.text(x + gw + 6.0, y + (size - lh) * 0.5, st, l, super::theme::TEXT);
            x += w + 18.0;
        }
        r
    }
}

impl Canvas<'_> {
    /// [`Canvas::tooltip`] with a pad glyph where the keyboard hint goes.
    pub fn tooltip_glyph(&mut self, anchor: Rect, text: &str, glyph: Option<Glyph>) {
        let size = 18.0;
        let maxw = 360.0f32.min(self.w - 16.0);
        let key_w = glyph.map_or(0.0, |g| glyph_width(g, size) + 14.0);
        let lines = self.fonts.wrap(super::body(14.0), text, maxw - 20.0 - key_w);
        let tw = lines.iter().map(|l| self.measure(super::body(14.0), l)).fold(0.0, f32::max);
        let w = (tw + 20.0 + key_w).min(maxw);
        let h = (lines.len().max(1) as f32 * 18.0 + 12.0).max(size + 12.0);
        let y = if anchor.bottom() + 6.0 + h <= self.h - 4.0 { anchor.bottom() + 6.0 } else { anchor.y - 6.0 - h };
        let x = anchor.x.clamp(4.0, (self.w - w - 4.0).max(4.0));
        let r = Rect::new(x, y.max(4.0), w, h);
        self.rect(r, [0.015, 0.02, 0.03, 0.97]);
        let acc = self.accent();
        self.outline(r, 1.0, acc);
        for (i, l) in lines.iter().enumerate() {
            self.text(r.x + 10.0, r.y + 6.0 + i as f32 * 18.0 + 1.0, super::body(14.0), l, super::theme::TEXT);
        }
        if let Some(g) = glyph {
            self.pad_glyph(g, r.right() - key_w + 4.0, r.y + 6.0, size);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Count {
        fills: usize,
        segs: usize,
        labels: Vec<String>,
    }

    impl GlyphSink for Count {
        fn fill(&mut self, _: [f32; 4], _: [f32; 4]) {
            self.fills += 1;
        }
        fn seg(&mut self, _: (f32, f32), _: (f32, f32), _: f32, _: [f32; 4]) {
            self.segs += 1;
        }
        fn label(&mut self, _: f32, _: f32, _: f32, s: &str, _: [f32; 4]) {
            self.labels.push(s.to_string());
        }
    }

    #[test]
    fn every_glyph_draws_in_both_styles_and_shapes_have_no_letters() {
        let mut all: Vec<Glyph> = PadButton::ALL.iter().map(|b| Glyph::Button(*b)).collect();
        all.extend([Glyph::LeftTrigger, Glyph::RightTrigger, Glyph::LeftStickMove, Glyph::RightStickMove, Glyph::Dpad]);
        for style in [GlyphStyle::Letters, GlyphStyle::Shapes] {
            for g in &all {
                let mut c = Count::default();
                let w = draw_glyph(&mut c, *g, 0.0, 0.0, 20.0, style);
                assert!(w >= 20.0 && c.fills + c.segs > 0, "{g:?} {style:?}");
            }
        }
        let mut c = Count::default();
        draw_glyph(&mut c, Glyph::Button(PadButton::South), 0.0, 0.0, 20.0, GlyphStyle::Letters);
        assert_eq!(c.labels, vec!["A"]);
        let mut c = Count::default();
        for b in [PadButton::South, PadButton::East, PadButton::West, PadButton::North] {
            draw_glyph(&mut c, Glyph::Button(b), 0.0, 0.0, 20.0, GlyphStyle::Shapes);
        }
        assert!(c.labels.is_empty(), "shapes are geometry only");
    }
}
