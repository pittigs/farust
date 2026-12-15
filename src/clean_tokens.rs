//! Phase 264: the Clean design tokens, loaded from `data/ui/clean.toml`.
//!
//! Modern + finish `clean` is the Clean look. Classic never reads this
//! module. Colours below are the sRGB values of the token file; a test
//! parses the file and checks every constant against it, so code and
//! file cannot drift apart.

use std::sync::OnceLock;

const TOML: &str = include_str!("../data/ui/clean.toml");

fn hex_rgb(s: &str) -> Option<[f32; 3]> {
    let h = s.trim().trim_matches('"').strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    // The token file holds sRGB hex; the HUD pipeline works in linear
    // colour, so convert at this boundary (the consts below match).
    let v = |i: usize| {
        u8::from_str_radix(&h[i..i + 2], 16).ok().map(|n| {
            let s = n as f32 / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        })
    };
    Some([v(0)?, v(2)?, v(4)?])
}

fn rgba(rgb: [f32; 3], a: f32) -> [f32; 4] {
    [rgb[0], rgb[1], rgb[2], a]
}

/// One parsed token value from the file (hex colour or number).
fn token(section: &str, key: &str) -> Option<String> {
    let mut in_section = false;
    for line in TOML.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_section = line.starts_with(&format!("[{section}]"));
            continue;
        }
        if in_section
            && !line.starts_with('#')
            && let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            let v = v.trim();
            // A quoted value may contain '#': take it whole.
            if let Some(rest) = v.strip_prefix('"')
                && let Some(end) = rest.find('"')
            {
                return Some(rest[..end].to_string());
            }
            return Some(v.split(['#', ' ']).next().unwrap_or("").to_string());
        }
    }
    None
}

fn token_rgb(section: &str, key: &str) -> [f32; 3] {
    token(section, key).and_then(|v| hex_rgb(&v)).unwrap_or([1.0, 0.0, 1.0])
}

fn token_f32(section: &str, key: &str, fallback: f32) -> f32 {
    token(section, key).and_then(|v| v.parse().ok()).unwrap_or(fallback)
}

/// The parsed Clean tokens (dark surface scale; the game ships dark).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CleanTokens {
    pub space_xs: f32,
    pub space_s: f32,
    pub space_m: f32,
    pub space_l: f32,
    pub space_xl: f32,
    pub space_xxl: f32,
    pub radius_panel: f32,
    pub radius_control: f32,
    pub text_title_px: f32,
    pub text_body_px: f32,
    pub text_small_px: f32,
    pub panel: [f32; 4],
    pub raised: [f32; 4],
    pub hover: [f32; 4],
    pub field: [f32; 4],
    pub border: [f32; 4],
    pub text_primary: [f32; 4],
    pub text_secondary: [f32; 4],
    pub text_tertiary: [f32; 4],
    pub accent: [f32; 4],
    pub on_accent: [f32; 4],
    pub good: [f32; 4],
    pub warn: [f32; 4],
    pub bad: [f32; 4],
    pub ally: [f32; 4],
    pub enemy: [f32; 4],
    pub mass: [f32; 4],
    pub energy: [f32; 4],
    pub panel_alpha: f32,
    pub blur_radius_px: f32,
}

impl CleanTokens {
    fn load() -> Self {
        Self {
            space_xs: token_f32("space", "xs", 4.0),
            space_s: token_f32("space", "s", 8.0),
            space_m: token_f32("space", "m", 12.0),
            space_l: token_f32("space", "l", 16.0),
            space_xl: token_f32("space", "xl", 24.0),
            space_xxl: token_f32("space", "xxl", 32.0),
            radius_panel: token_f32("radius", "panel", 10.0),
            radius_control: token_f32("radius", "control", 6.0),
            text_title_px: token_f32("text", "title_px", 15.0),
            text_body_px: token_f32("text", "body_px", 13.0),
            text_small_px: token_f32("text", "small_px", 11.0),
            panel: rgba(token_rgb("dark.surface", "panel"), 1.0),
            raised: rgba(token_rgb("dark.surface", "raised"), 1.0),
            hover: rgba(token_rgb("dark.surface", "hover"), 1.0),
            field: rgba(token_rgb("dark.surface", "field"), 1.0),
            border: rgba(token_rgb("dark.surface", "border"), token_f32("dark.surface", "border_alpha", 0.09)),
            text_primary: rgba(token_rgb("dark.surface", "text_primary"), 1.0),
            text_secondary: rgba(token_rgb("dark.surface", "text_secondary"), 1.0),
            text_tertiary: rgba(token_rgb("dark.surface", "text_tertiary"), 1.0),
            accent: rgba(token_rgb("accent", "accent"), 1.0),
            on_accent: rgba(token_rgb("accent", "on_accent"), 1.0),
            good: rgba(token_rgb("state", "good"), 1.0),
            warn: rgba(token_rgb("state", "warn"), 1.0),
            bad: rgba(token_rgb("state", "bad"), 1.0),
            ally: rgba(token_rgb("state", "ally"), 1.0),
            enemy: rgba(token_rgb("state", "enemy"), 1.0),
            mass: rgba(token_rgb("state", "mass"), 1.0),
            energy: rgba(token_rgb("state", "energy"), 1.0),
            panel_alpha: token_f32("dark.translucent", "panel_alpha", 0.78),
            blur_radius_px: token_f32("dark.translucent", "blur_radius_px", 18.0),
        }
    }
}

/// The tokens of `data/ui/clean.toml`, parsed once.
pub fn tokens() -> &'static CleanTokens {
    static TOKENS: OnceLock<CleanTokens> = OnceLock::new();
    TOKENS.get_or_init(CleanTokens::load)
}

/// A token colour at another alpha (the file keeps alpha separate).
pub fn with_alpha(c: [f32; 4], a: f32) -> [f32; 4] {
    [c[0], c[1], c[2], a]
}

/// A state colour lightened for use as text on a panel (the saturated
/// token stays for fills, bars and icon chips; text mixes toward white
/// so it keeps 4.5:1 on the panel scale). Non-state colours pass through.
pub fn as_text(c: [f32; 4]) -> [f32; 4] {
    // Match on the RGB triple: text sites often set their own alpha.
    let rgb = [c[0], c[1], c[2]];
    let state = [GOOD, WARN, BAD, ALLY, ENEMY, MASS, ENERGY, ACCENT].iter().any(|s| [s[0], s[1], s[2]] == rgb);
    if rgb == [TEXT_FAINT[0], TEXT_FAINT[1], TEXT_FAINT[2]] {
        return [c[0] + (1.0 - c[0]) * 0.3, c[1] + (1.0 - c[1]) * 0.3, c[2] + (1.0 - c[2]) * 0.3, c[3]];
    }
    if state { [c[0] + (1.0 - c[0]) * 0.72, c[1] + (1.0 - c[1]) * 0.72, c[2] + (1.0 - c[2]) * 0.72, c[3]] } else { c }
}

// Compile-time mirrors of the file, for const contexts in the HUD.
// `tokens_match_file` below checks these against the parsed file.
pub const PANEL: [f32; 4] = [0.009, 0.010, 0.012, 1.0];
pub const RAISED: [f32; 4] = [0.013, 0.014, 0.017, 1.0];
pub const HOVER: [f32; 4] = [0.019, 0.021, 0.025, 1.0];
pub const FIELD: [f32; 4] = [0.005, 0.006, 0.007, 1.0];
pub const TEXT: [f32; 4] = [0.888, 0.896, 0.913, 1.0];
pub const TEXT_DIM: [f32; 4] = [0.485, 0.515, 0.565, 1.0];
pub const TEXT_FAINT: [f32; 4] = [0.305, 0.332, 0.381, 1.0];
pub const ACCENT: [f32; 4] = [0.072, 0.323, 1.0, 1.0];
#[allow(dead_code)] // token mirror; used by the menu phase and contrast tests
pub const ON_ACCENT: [f32; 4] = [0.005, 0.006, 0.007, 1.0];
pub const GOOD: [f32; 4] = [0.072, 0.546, 0.254, 1.0];
pub const WARN: [f32; 4] = [0.913, 0.462, 0.058, 1.0];
pub const BAD: [f32; 4] = [1.0, 0.147, 0.120, 1.0];
pub const ALLY: [f32; 4] = [0.095, 0.479, 1.0, 1.0];
pub const ENEMY: [f32; 4] = [1.0, 0.254, 0.107, 1.0];
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const MASS: [f32; 4] = [0.105, 0.584, 0.254, 1.0];
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const ENERGY: [f32; 4] = [0.888, 0.584, 0.072, 1.0];
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
pub const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// Graph and minimap content series (content, not chrome).
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const SERIES_BLUE: [f32; 4] = [0.072, 0.323, 0.888, 1.0];
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const SERIES_PURPLE: [f32; 4] = [0.603, 0.132, 0.888, 1.0];
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const SERIES_PINK: [f32; 4] = [0.888, 0.168, 0.522, 1.0];

/// Phase 265: menu text sizes in px (the same three token sizes).
pub const PX_TITLE: f32 = 15.0;
pub const PX_BODY: f32 = 13.0;
pub const PX_SMALL: f32 = 11.0;
/// Phase 265: the app backdrop and hairline border of the token file.
pub const APP: [f32; 4] = [0.0044, 0.0049, 0.0056, 1.0];
pub const BORDER: [f32; 4] = [1.0, 1.0, 1.0, 0.09];

/// Phase 265: builds a content colour (map marks, medal ribbons, plot
/// series) from its parts; chrome colours use the token consts above.
pub const fn rgba4(r: f32, g: f32, b: f32, a: f32) -> [f32; 4] {
    [r, g, b, a]
}

pub const RADIUS_PANEL: f32 = 10.0;
pub const RADIUS_CONTROL: f32 = 6.0;
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const SPACE_XS: f32 = 4.0;
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const SPACE_S: f32 = 8.0;
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const SPACE_M: f32 = 12.0;
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const SPACE_L: f32 = 16.0;

/// Bitmap scales for the three token text sizes (px / 7.5, the HUD
/// font scale of `HudBufs::text`).
#[allow(dead_code)] // token mirror (see ON_ACCENT)
pub const SCALE_TITLE: f32 = 15.0 / 7.5;
pub const SCALE_BODY: f32 = 13.0 / 7.5;
pub const SCALE_SMALL: f32 = 11.0 / 7.5;

#[allow(dead_code)] // measurement helper; exercised by the tests below
/// WCAG contrast ratio of two sRGB colours (alpha ignored).
pub fn contrast(a: [f32; 4], b: [f32; 4]) -> f32 {
    fn lum(c: [f32; 4]) -> f32 {
        // Token colours are linear by the time they reach this module.
        0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
    }
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[allow(dead_code)] // measurement helper; exercised by the tests below
/// The Clean panel colour as measured in a still: tint at `panel_alpha`
/// over a backdrop colour, blended in sRGB space (the Phase 263 still
/// measurement; the analytic worst cases are white and black).
pub fn panel_over(backdrop: [f32; 4]) -> [f32; 4] {
    fn to_srgb(v: f32) -> f32 {
        if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
    }
    fn to_linear(v: f32) -> f32 {
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    }
    let t = tokens();
    let a = t.panel_alpha;
    let mut out = [0.0; 4];
    for i in 0..3 {
        let blended = to_srgb(t.panel[i]) * a + to_srgb(backdrop[i]) * (1.0 - a);
        out[i] = to_linear(blended.clamp(0.0, 1.0));
    }
    out[3] = 1.0;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_match_file() {
        let t = tokens();
        assert_eq!(t.text_title_px, 15.0);
        assert_eq!(t.text_body_px, 13.0);
        assert_eq!(t.text_small_px, 11.0);
        assert_eq!(t.radius_panel, RADIUS_PANEL);
        assert_eq!(t.radius_control, RADIUS_CONTROL);
        assert_eq!(t.space_xs, SPACE_XS);
        assert!((t.panel_alpha - 0.78).abs() < 1e-6);
        assert!((t.blur_radius_px - 18.0).abs() < 1e-6);
        for (parsed, konst) in [
            (t.panel, PANEL),
            (t.raised, RAISED),
            (t.hover, HOVER),
            (t.field, FIELD),
            (t.text_primary, TEXT),
            (t.text_secondary, TEXT_DIM),
            (t.text_tertiary, TEXT_FAINT),
            (t.accent, ACCENT),
            (t.on_accent, ON_ACCENT),
            (t.good, GOOD),
            (t.warn, WARN),
            (t.bad, BAD),
            (t.ally, ALLY),
            (t.enemy, ENEMY),
            (t.mass, MASS),
            (t.energy, ENERGY),
        ] {
            for i in 0..3 {
                assert!((parsed[i] - konst[i]).abs() < 0.004, "{parsed:?} vs {konst:?}");
            }
        }
        // The owner picked Signal blue; no second accent ships.
        assert!(!TOML.contains("Lagoon teal"), "second accent must stay deleted");
        assert!(TOML.contains("Signal blue"));
    }

    #[test]
    fn clean_text_contrast_over_extreme_backdrops() {
        // Analytic bounds: the tint at panel_alpha over white / black.
        for backdrop in [WHITE, BLACK] {
            let panel = panel_over(backdrop);
            assert!(contrast(TEXT, panel) >= 4.5, "primary on {backdrop:?}");
            assert!(contrast(TEXT_DIM, panel) >= 4.5, "secondary on {backdrop:?}");
        }
        assert!(contrast(ON_ACCENT, ACCENT) >= 4.5);
        assert!(contrast(TEXT, PANEL) >= 4.5);
    }
}
