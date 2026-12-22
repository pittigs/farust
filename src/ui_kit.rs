//! Phase 20 front-end UI kit shared by the main menu, options, replay browser and lobbies.
//!
//! - [`Fonts`]: glyph atlas baked from the interface fonts: the bundled Noto Sans (`ui_font=noto`,
//!   the default) or the FA install's TrueType fonts (`ui_font=fa` and the Classic theme:
//!   `fonts/ARIAL*.TTF`, `fonts/zeroes_3.ttf`; Noto Sans when the install has none).
//!   [`Fonts::fallback`] is the HUD 3x5 glyph font (tests).
//! - [`ImageStore`]: named RGBA images (FA menu textures from `textures.scd`, map previews).
//! - [`Canvas`]: immediate-mode 2D draw list (rects, text, images, widgets) in window pixels,
//!   batched per texture in painter's order.
//! - [`UiRenderer`]: one textured-quad pipeline drawing a canvas to any view; used by the
//!   window ([`WindowGpu`]) and offscreen PNG snapshots ([`render_png`]).
//! - Phase 168: [`DrawLog`] (an auditing canvas records every text draw call and fill; see
//!   `farust ui-audit`) and the keyboard focus model ([`Focus`], [`focus_step`],
//!   [`Canvas::focus_ring`]).
//! - Phase 170: widget kit II ([`widgets`]: text field, search field, scroll list, sortable
//!   table, dropdown, slider with numeric entry, toggle, tabs, modal dialog, toasts,
//!   tooltips), per-character font fallback for CJK / Arabic ([`glyphs`]) and right-to-left
//!   shaping ([`bidi`]).

pub mod bidi;
pub mod glyphs;
pub mod osk;
pub mod pad_glyphs;
pub mod widgets;
#[allow(unused_imports)]
pub use widgets::*;

use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;

use wgpu::util::DeviceExt;
use winit::dpi::PhysicalSize;
use winit::event_loop::ActiveEventLoop;
use winit::window::Window;

use crate::dds_decode::{RgbaImage, decode_dds_rgba8};
use crate::hud::draw_text;
use crate::ttf::{AtlasFace, AtlasGlyph, Font, build_atlas};
use crate::viewer::HudVertex;

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn inset(&self, d: f32) -> Self {
        Self::new(self.x + d, self.y + d, (self.w - 2.0 * d).max(0.0), (self.h - 2.0 * d).max(0.0))
    }

    #[allow(dead_code)]
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

/// First widget whose rect contains the point (later widgets win ties, like painting).
#[allow(dead_code)]
pub fn hit_test<A: Copy>(widgets: &[(Rect, A)], x: f32, y: f32) -> Option<A> {
    widgets.iter().rev().find(|(r, _)| r.contains(x, y)).map(|(_, a)| *a)
}

// ---------------------------------------------------------------------------
// Theme (faction-neutral FA look: gunmetal panels, cyan energy accents, gold titles)
// ---------------------------------------------------------------------------

pub mod theme {
    pub const TEXT: [f32; 4] = [0.88, 0.91, 0.93, 1.0];
    pub const DIM: [f32; 4] = [0.56, 0.63, 0.69, 1.0];
    // Phase 176: FAINT lifted to 4.5 : 1 on the panel fill (it was 3.9 : 1).
    pub const FAINT: [f32; 4] = [0.46, 0.51, 0.56, 1.0];
    pub const ACCENT: [f32; 4] = [0.47, 0.86, 0.96, 1.0];
    pub const GOLD: [f32; 4] = [0.95, 0.82, 0.48, 1.0];
    pub const PANEL: [f32; 4] = [0.035, 0.05, 0.07, 0.90];
    pub const PANEL_HI: [f32; 4] = [0.07, 0.10, 0.13, 0.92];
    pub const BORDER: [f32; 4] = [0.27, 0.34, 0.40, 1.0];
    // Phase 170 (U-15 / U-16): selected rows, active tabs and primary buttons dark enough
    // for TEXT at 4.5 : 1 and DIM at 4.5 : 1 on selected rows (WCAG, linear light).
    pub const ROW_SEL: [f32; 4] = [0.045, 0.15, 0.18, 0.95];
    pub const ROW_SEL_END: [f32; 4] = [0.02, 0.06, 0.075, 0.85];
    // Phase 176: darker so warning colours (bad / gold) keep 4.5 : 1 on a hovered row.
    pub const ROW_HOVER: [f32; 4] = [0.05, 0.09, 0.12, 0.95];
    // Phase 176: DIM on a plain button / card at 4.5 : 1 (was 4.3 : 1).
    pub const BTN: [f32; 4] = [0.07, 0.10, 0.13, 0.96];
    // Phase 176: hover / active buttons and tabs dark enough for TEXT at 4.5 : 1 (the
    // lighter top of the gradient was 3.0 : 1).
    pub const BTN_HOVER: [f32; 4] = [0.06, 0.12, 0.155, 0.98];
    pub const BTN_PRIMARY: [f32; 4] = [0.025, 0.12, 0.065, 0.97];
    pub const BTN_PRIMARY_HOVER: [f32; 4] = [0.03, 0.14, 0.075, 0.98];
    pub const FIELD: [f32; 4] = [0.015, 0.02, 0.03, 0.95];
    pub const SLOT_COLORS: [[f32; 4]; 8] = [
        [0.22, 0.56, 0.98, 1.0],
        [0.94, 0.24, 0.22, 1.0],
        [0.20, 0.84, 0.44, 1.0],
        [0.96, 0.80, 0.22, 1.0],
        [0.80, 0.40, 0.95, 1.0],
        [0.98, 0.55, 0.15, 1.0],
        [0.30, 0.90, 0.92, 1.0],
        [0.90, 0.90, 0.90, 1.0],
    ];

    /// Phase 90: lobby / roster slot colour for the active colour-blind setting.
    pub fn slot_color(i: usize) -> [f32; 4] {
        if crate::settings::colorblind() {
            crate::colorblind::rgba(crate::colorblind::COLORBLIND_TEAMS[i % 8], 1.0)
        } else {
            SLOT_COLORS[i % 8]
        }
    }

    /// Phase 90: "good" / "bad" status colours (colour-blind mode: sky blue / orange).
    pub fn good() -> [f32; 4] {
        crate::colorblind::rgba(crate::colorblind::hud_palette().good, 1.0)
    }

    pub fn bad() -> [f32; 4] {
        crate::colorblind::rgba(crate::colorblind::hud_palette().bad, 1.0)
    }
}

// ---------------------------------------------------------------------------
// Phase 27 Classic FA Faction Palettes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClassicPalette {
    pub name: &'static str,
    pub panel_top: [f32; 4],
    pub panel_bot: [f32; 4],
    pub header_bg: [f32; 4],
    pub border_outer: [f32; 4],
    pub border_inner: [f32; 4],
    pub bracket: [f32; 4],
    pub btn: [f32; 4],
    pub btn_hover: [f32; 4],
    pub btn_active: [f32; 4],
    pub accent: [f32; 4],
    pub title_gold: [f32; 4],
}

impl ClassicPalette {
    /// Phase 128: derives a full UI palette from a faction `Theme` definition (used by non-FA
    /// factions; FA factions keep their hand-tuned palettes below).
    pub fn from_theme(name: &'static str, t: crate::faction::Theme) -> Self {
        let shade = |c: [f32; 4], k: f32, a: f32| [(c[0] * k).min(1.0), (c[1] * k).min(1.0), (c[2] * k).min(1.0), a];
        Self {
            name,
            panel_top: shade(t.panel_bg, 1.45, t.panel_bg[3].max(0.90)),
            panel_bot: [t.panel_bg[0], t.panel_bg[1], t.panel_bg[2], t.panel_bg[3].max(0.86)],
            header_bg: shade(t.primary, 0.30, 0.96),
            border_outer: t.border,
            border_inner: shade(t.border, 0.55, 0.85),
            bracket: t.primary,
            btn: shade(t.primary, 0.20, 0.96),
            btn_hover: shade(t.primary, 0.32, 0.98),
            btn_active: shade(t.primary, 0.50, 0.98),
            accent: t.accent,
            title_gold: t.accent,
        }
    }

    /// Phase 128: palette of a faction definition — hand-tuned FA palette for the four FA
    /// built-ins, custom `Theme`-tinted palette for original / mod factions.
    pub fn for_faction_def(d: &crate::faction::FactionDef) -> Self {
        if d.is_builtin() {
            return Self::for_faction_key(&d.key);
        }
        if let Some(t) = d.theme {
            let tag = match d.key.as_str() {
                "bloom" => "BLOOM",
                "rustborn" => "RUSTBORN",
                "lattice" => "LATTICE",
                _ => "CUSTOM",
            };
            return Self::from_theme(tag, t);
        }
        Self::for_faction_key(if d.base.is_empty() { &d.key } else { &d.base })
    }

    /// Phase 122 / 128: palette of a catalog faction — FA factions keep their hand-tuned
    /// palettes; original / mod factions use their `Theme` colours and panel tint.
    pub fn for_faction(f: &crate::skirmish::Faction) -> Self {
        if let Some(d) = f.def.as_deref() {
            return Self::for_faction_def(d);
        }
        Self::for_faction_key(f.theme_key())
    }

    /// Phase 128: returns `Some(palette)` ONLY for non-FA factions that declare a custom `Theme`
    /// (`None` for the four FA factions, which fall back to the stock FA Modern look).
    pub fn custom_tint_for_faction(f: &crate::skirmish::Faction) -> Option<Self> {
        let d = f.def.as_deref()?;
        if d.is_builtin() || d.theme.is_none() {
            return None;
        }
        Some(Self::for_faction_def(d))
    }

    pub fn for_faction_key(key: &str) -> Self {
        match key.trim().to_ascii_lowercase().as_str() {
            "bloom" => Self::from_theme(
                "BLOOM",
                crate::faction::Theme {
                    primary: [0x7A as f32 / 255.0, 0xB8 as f32 / 255.0, 0x2E as f32 / 255.0, 1.0],
                    border: [0x98 as f32 / 255.0, 0xD4 as f32 / 255.0, 0x4A as f32 / 255.0, 1.0],
                    accent: [0xE2 as f32 / 255.0, 0xC0 as f32 / 255.0, 0x44 as f32 / 255.0, 1.0],
                    panel_bg: [0x11 as f32 / 255.0, 0x16 as f32 / 255.0, 0x0D as f32 / 255.0, 0xE0 as f32 / 255.0],
                },
            ),
            "rustborn" => Self::from_theme(
                "RUSTBORN",
                crate::faction::Theme {
                    primary: [0xDE as f32 / 255.0, 0x6A as f32 / 255.0, 0x26 as f32 / 255.0, 1.0],
                    border: [0xED as f32 / 255.0, 0x8E as f32 / 255.0, 0x45 as f32 / 255.0, 1.0],
                    accent: [0xF2 as f32 / 255.0, 0xB6 as f32 / 255.0, 0x3D as f32 / 255.0, 1.0],
                    panel_bg: [0x16 as f32 / 255.0, 0x12 as f32 / 255.0, 0x10 as f32 / 255.0, 0xE0 as f32 / 255.0],
                },
            ),
            "lattice" => Self::from_theme(
                "LATTICE",
                crate::faction::Theme {
                    primary: [0x84 as f32 / 255.0, 0x64 as f32 / 255.0, 0xFF as f32 / 255.0, 1.0],
                    border: [0xA6 as f32 / 255.0, 0x8C as f32 / 255.0, 0xFF as f32 / 255.0, 1.0],
                    accent: [0xEC as f32 / 255.0, 0xE8 as f32 / 255.0, 0xFF as f32 / 255.0, 1.0],
                    panel_bg: [0x0D as f32 / 255.0, 0x0C as f32 / 255.0, 0x18 as f32 / 255.0, 0xE0 as f32 / 255.0],
                },
            ),
            "aeon" => Self {
                name: "AEON",
                panel_top: [0.05, 0.15, 0.10, 0.94],
                panel_bot: [0.02, 0.07, 0.05, 0.95],
                header_bg: [0.08, 0.25, 0.16, 0.96],
                border_outer: [0.38, 0.84, 0.56, 1.0],
                border_inner: [0.62, 0.56, 0.24, 0.85],
                bracket: [0.94, 0.84, 0.44, 0.95],
                btn: [0.06, 0.18, 0.12, 0.96],
                btn_hover: [0.11, 0.30, 0.20, 0.98],
                btn_active: [0.16, 0.46, 0.30, 0.98],
                accent: [0.52, 0.95, 0.68, 1.0],
                title_gold: [0.98, 0.90, 0.54, 1.0],
            },
            "cybran" => Self {
                name: "CYBRAN",
                panel_top: [0.15, 0.05, 0.05, 0.94],
                panel_bot: [0.07, 0.02, 0.02, 0.95],
                header_bg: [0.28, 0.07, 0.07, 0.96],
                border_outer: [0.90, 0.24, 0.18, 1.0],
                border_inner: [0.48, 0.12, 0.10, 0.85],
                bracket: [1.0, 0.42, 0.32, 0.95],
                btn: [0.18, 0.06, 0.06, 0.96],
                btn_hover: [0.32, 0.10, 0.10, 0.98],
                btn_active: [0.52, 0.14, 0.12, 0.98],
                accent: [1.0, 0.38, 0.28, 1.0],
                title_gold: [1.0, 0.78, 0.36, 1.0],
            },
            "seraphim" => Self {
                name: "SERAPHIM",
                panel_top: [0.15, 0.11, 0.04, 0.94],
                panel_bot: [0.07, 0.05, 0.02, 0.95],
                header_bg: [0.28, 0.20, 0.06, 0.96],
                border_outer: [0.96, 0.74, 0.22, 1.0],
                border_inner: [0.54, 0.38, 0.12, 0.85],
                bracket: [1.0, 0.86, 0.42, 0.95],
                btn: [0.18, 0.13, 0.05, 0.96],
                btn_hover: [0.32, 0.23, 0.08, 0.98],
                btn_active: [0.50, 0.36, 0.10, 0.98],
                accent: [1.0, 0.82, 0.32, 1.0],
                title_gold: [1.0, 0.90, 0.50, 1.0],
            },
            _ => Self {
                name: "UEF",
                panel_top: [0.07, 0.13, 0.22, 0.94],
                panel_bot: [0.03, 0.06, 0.11, 0.95],
                header_bg: [0.10, 0.22, 0.38, 0.96],
                border_outer: [0.28, 0.62, 0.94, 1.0],
                border_inner: [0.14, 0.32, 0.52, 0.85],
                bracket: [0.52, 0.82, 1.0, 0.95],
                btn: [0.08, 0.16, 0.26, 0.96],
                btn_hover: [0.14, 0.28, 0.46, 0.98],
                btn_active: [0.18, 0.44, 0.72, 0.98],
                accent: [0.45, 0.82, 1.0, 1.0],
                title_gold: [0.98, 0.86, 0.44, 1.0],
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontKind {
    Body,
    Bold,
    Title,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyle {
    pub font: FontKind,
    pub px: f32,
}

pub const fn body(px: f32) -> TextStyle {
    TextStyle { font: FontKind::Body, px }
}

pub const fn bold(px: f32) -> TextStyle {
    TextStyle { font: FontKind::Bold, px }
}

pub const fn title(px: f32) -> TextStyle {
    TextStyle { font: FontKind::Title, px }
}

pub struct Fonts {
    pub atlas: std::sync::Arc<RgbaImage>,
    faces: Vec<(FontKind, AtlasFace)>,
    white_uv: [f32; 2],
    /// Phase 90: physical pixels per logical UI pixel the text is rasterised for (`f32`
    /// bits). Faces are picked for `px * raster`, so scaled-up UI text samples a larger
    /// baked face instead of magnifying a small one; metrics stay in logical pixels.
    raster: std::sync::atomic::AtomicU32,
    /// Phase 168: while an auditing canvas draws, [`Fonts::fit`] notes `shortened -> full`
    /// for every string it truncated, so the audit can report clipped text.
    fit_log: std::sync::Mutex<Option<HashMap<String, String>>>,
    /// Phase 170: fonts for characters the primary font lacks (system CJK font when
    /// enabled, then the bundled CJK and Arabic subsets), see [`glyphs`].
    supplements: Vec<&'static Font>,
    /// Phase 170: fallback glyphs rasterised so far ([`Tex::Glyphs`]).
    glyph_cache: std::sync::Mutex<glyphs::GlyphCache>,
    /// Phase 175b: measured text widths per (font, size, string), shared by every menu
    /// frame (cleared when full; menu strings repeat every frame).
    measure_cache: std::sync::Mutex<std::collections::HashMap<u64, (String, f32)>>,
    /// The typeface that was asked for (`settings::ui_font` at load time; the menu reloads
    /// when it changes) and the one that drew ([`FontFamily`]).
    requested: crate::settings::UiFont,
    family: FontFamily,
}

/// The typeface a [`Fonts`] draws with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFamily {
    /// The bundled Noto Sans (Regular body, Bold bold, Medium titles).
    Noto,
    /// The FA install's Arial / Arial Bold / zeroes_3.
    Fa,
    /// The 3x5 HUD glyph font ([`Fonts::fallback`]).
    Fallback3x5,
}

impl FontFamily {
    /// Label in `ui-audit` reports and baselines.
    pub fn key(self) -> &'static str {
        match self {
            Self::Noto => "noto",
            Self::Fa => "fa",
            Self::Fallback3x5 => "fallback",
        }
    }
}

/// Body / bold / title pixel sizes baked into the atlas. Phase 90: the larger faces serve UI
/// scales up to 200 %.
const BODY_PX: [f32; 8] = [11.0, 13.0, 15.0, 17.0, 20.0, 24.0, 30.0, 36.0];
const BOLD_PX: [f32; 8] = [12.0, 14.0, 16.0, 19.0, 22.0, 26.0, 32.0, 40.0];
const TITLE_PX: [f32; 7] = [16.0, 20.0, 26.0, 34.0, 46.0, 60.0, 72.0];
/// Noto Sans bakes the sizes the screens and the HUD use most at UI scale 1, 1.5 and 2 exactly
/// (body 10 / 12 / 13 / 14, bold 10 / 11 / 13 ...), so the common labels are drawn 1:1
/// instead of resampled from a neighbouring size.
const NOTO_BODY_PX: [f32; 15] =
    [10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 17.0, 18.0, 20.0, 21.0, 24.0, 26.0, 28.0, 30.0, 36.0];
const NOTO_BOLD_PX: [f32; 15] =
    [10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 19.0, 21.0, 22.0, 24.0, 26.0, 28.0, 32.0, 40.0];

/// Line box of the Noto Sans body and bold faces, in em: the layout boxes of every screen
/// were tuned for a line with this ascent and descent (Noto's own 1.069 / 0.293 leaves room
/// for stacked Vietnamese accents the interface never draws, and would push every label
/// 0.16 em down). Cap heights match (0.714 em), so sizes stay comparable.
const NOTO_BODY_LINE: (f32, f32) = (0.905, 0.212);
/// Line box of the Noto Sans title face, in em (the title boxes were tuned for this).
const NOTO_TITLE_LINE: (f32, f32) = (0.756, 0.195);

/// A baked atlas: image, faces, white texel.
/// The image is shared: the Noto atlas is baked once per process and every [`Fonts`] points
/// at the same 16 MiB of pixels instead of holding a copy.
type BakedAtlas = (std::sync::Arc<RgbaImage>, Vec<(FontKind, AtlasFace)>, [f32; 2]);

fn bake(specs: &[(FontKind, &Font, f32)]) -> BakedAtlas {
    let atlas_specs: Vec<(&Font, f32)> = specs.iter().map(|(_, f, px)| (*f, *px)).collect();
    let (atlas, faces, white_uv) = build_atlas(&atlas_specs, 2048);
    (std::sync::Arc::new(atlas), specs.iter().map(|(k, _, _)| *k).zip(faces).collect(), white_uv)
}

fn face_specs<'f>(
    (body_f, body_px): (&'f Font, &[f32]),
    (bold_f, bold_px): (&'f Font, &[f32]),
    title_f: &'f Font,
) -> Vec<(FontKind, &'f Font, f32)> {
    let mut specs: Vec<(FontKind, &Font, f32)> = Vec::new();
    specs.extend(body_px.iter().map(|px| (FontKind::Body, body_f, *px)));
    specs.extend(bold_px.iter().map(|px| (FontKind::Bold, bold_f, *px)));
    specs.extend(TITLE_PX.iter().map(|px| (FontKind::Title, title_f, *px)));
    specs
}

/// The Noto Sans atlas, baked once per process (it never changes).
fn noto_atlas() -> Option<&'static BakedAtlas> {
    static ATLAS: std::sync::OnceLock<Option<BakedAtlas>> = std::sync::OnceLock::new();
    ATLAS
        .get_or_init(|| {
            let (mut regular, mut medium, mut bold) = glyphs::noto_ui_faces()?;
            for (f, (asc, desc)) in
                [(&mut regular, NOTO_BODY_LINE), (&mut bold, NOTO_BODY_LINE), (&mut medium, NOTO_TITLE_LINE)]
            {
                f.ascender = asc * f.units_per_em;
                f.descender = -desc * f.units_per_em;
            }
            Some(bake(&face_specs((&regular, &NOTO_BODY_PX), (&bold, &NOTO_BOLD_PX), &medium)))
        })
        .as_ref()
}

/// Where a character's glyph comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
enum GlyphSrc {
    /// The primary TrueType atlas (or its `?`).
    Primary,
    /// The 3x5 HUD glyph font (no TrueType faces loaded).
    Fallback3x5,
    /// Fallback font `i` of [`Fonts::supplements`].
    Supplement(usize),
    /// No font has it (drawn as the primary `?`).
    Missing,
}

impl Fonts {
    /// HUD glyph font only (no TrueType faces).
    pub fn fallback() -> Self {
        Self {
            atlas: std::sync::Arc::new(RgbaImage { width: 4, height: 4, pixels: vec![255; 64] }),
            faces: Vec::new(),
            white_uv: [0.5, 0.5],
            raster: std::sync::atomic::AtomicU32::new(1.0f32.to_bits()),
            fit_log: std::sync::Mutex::new(None),
            supplements: glyphs::fallback_fonts(),
            glyph_cache: std::sync::Mutex::new(glyphs::GlyphCache::default()),
            measure_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            requested: crate::settings::UiFont::Noto,
            family: FontFamily::Fallback3x5,
        }
    }

    fn from_baked(
        (atlas, faces, white_uv): BakedAtlas,
        requested: crate::settings::UiFont,
        family: FontFamily,
    ) -> Self {
        Self {
            atlas,
            faces,
            white_uv,
            raster: std::sync::atomic::AtomicU32::new(1.0f32.to_bits()),
            fit_log: std::sync::Mutex::new(None),
            supplements: glyphs::fallback_fonts(),
            glyph_cache: std::sync::Mutex::new(glyphs::GlyphCache::default()),
            measure_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            requested,
            family,
        }
    }

    /// The interface fonts the settings ask for ([`crate::settings::ui_font`]).
    pub fn load(game_dir: &Path) -> Self {
        Self::load_with(game_dir, crate::settings::ui_font())
    }

    /// `noto`: the bundled Noto Sans. `fa`: the FA install's fonts, or Noto Sans when the
    /// install has none (the 3x5 glyph font only if the bundled faces failed to parse).
    pub fn load_with(game_dir: &Path, want: crate::settings::UiFont) -> Self {
        if want == crate::settings::UiFont::Fa
            && let Some(baked) = Self::bake_fa(game_dir)
        {
            return Self::from_baked(baked, want, FontFamily::Fa);
        }
        match noto_atlas() {
            Some(baked) => Self::from_baked(baked.clone(), want, FontFamily::Noto),
            None => Self { requested: want, ..Self::fallback() },
        }
    }

    /// The typeface that was asked for when these fonts were loaded.
    pub fn requested(&self) -> crate::settings::UiFont {
        self.requested
    }

    /// The typeface that draws.
    pub fn family(&self) -> FontFamily {
        self.family
    }

    /// Bakes the FA install's fonts (`None` without `fonts/ARIAL.TTF`).
    fn bake_fa(game_dir: &Path) -> Option<BakedAtlas> {
        let dir = game_dir.join("fonts");
        let files: Vec<_> =
            std::fs::read_dir(&dir).map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).collect()).unwrap_or_default();
        let load = |name: &str| -> Option<Font> {
            let p =
                files.iter().find(|p| p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(name)))?;
            Font::parse(std::fs::read(p).ok()?).ok()
        };
        let body_f = load("ARIAL.TTF")?;
        let bold_f = load("ARIALBD.TTF");
        let title_f = load("zeroes_3.ttf");
        let bold_ref = bold_f.as_ref().unwrap_or(&body_f);
        let title_ref = title_f.as_ref().unwrap_or(bold_ref);
        Some(bake(&face_specs((&body_f, &BODY_PX), (bold_ref, &BOLD_PX), title_ref)))
    }

    pub fn white_uv(&self) -> [f32; 2] {
        self.white_uv
    }

    /// Phase 90: sets the UI scale text is rasterised for (see [`Fonts::raster`]).
    pub fn set_raster_scale(&self, scale: f32) {
        let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        self.raster.store(s.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }

    pub fn raster_scale(&self) -> f32 {
        f32::from_bits(self.raster.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Appends TrueType textured quads for `s` at `(x, y)` into raw HUD vertex/index buffers
    /// (for in-match HUD tooltips / stats cards using `self.atlas`). Returns advance width.
    #[allow(clippy::too_many_arguments)]
    pub fn push_hud_text(
        &self,
        verts: &mut Vec<HudVertex>,
        idx: &mut Vec<u32>,
        x: f32,
        y: f32,
        st: TextStyle,
        s: &str,
        color: [f32; 4],
        screen_w: f32,
        screen_h: f32,
    ) -> f32 {
        let Some(face) = self.face(st.font, st.px) else {
            return 0.0;
        };
        let k = st.px / face.px;
        let base = (y + face.ascent * k).round();
        let mut pen = x;
        for ch in s.chars() {
            // U-35: characters the face lacks come from the fallback fonts (glyph cache
            // texture, marked UVs); everything else is laid out exactly as before.
            let (g, gk, marked) = match self.source(Some(face), ch) {
                GlyphSrc::Supplement(i) => {
                    let (g, gk, _) = self.supplement_glyph(i, ch, st);
                    (g, gk, true)
                }
                _ => (*face.glyph(ch), k, false),
            };
            if g.width > 0.0 {
                let rx = (pen + g.left * gk).round();
                let ry = base + g.top * gk;
                let rw = g.width * gk;
                let rh = g.height * gk;
                let uv = if marked { glyph_layer_uv(g.uv) } else { g.uv };
                push_glyph_quad(verts, idx, [rx, ry, rw, rh], uv, color, screen_w, screen_h);
            }
            pen += g.advance * gk;
        }
        pen - x
    }

    /// U-35: the fallback glyph for `c` at `px` logical pixels when no primary font draws
    /// it: `(glyph in raster px, raster -> logical scale, fallback ascent in logical px)`, or
    /// `None` when no fallback font has it either. Used by the HUD's 3x5 text path.
    pub fn fallback_glyph(&self, c: char, px: f32) -> Option<(AtlasGlyph, f32, f32)> {
        let i = self.supplements.iter().position(|f| f.glyph_index(c) != 0)?;
        Some(self.supplement_glyph(i, c, body(px)))
    }

    /// U-35: how often the fallback glyph cache was emptied (cached glyph UVs from before a
    /// reset are stale).
    pub fn glyph_cache_resets(&self) -> u64 {
        self.glyph_cache.lock().map_or(0, |g| g.resets)
    }

    #[allow(dead_code)]
    pub fn has_faces(&self) -> bool {
        !self.faces.is_empty()
    }

    fn face(&self, kind: FontKind, px: f32) -> Option<&AtlasFace> {
        let px = px * self.raster_scale();
        let pick = |want: Option<FontKind>| {
            self.faces
                .iter()
                .filter(|(k, _)| want.is_none_or(|w| *k == w))
                .min_by(|a, b| (a.1.px - px).abs().total_cmp(&(b.1.px - px).abs()))
                .map(|(_, f)| f)
        };
        pick(Some(kind)).or_else(|| pick(None))
    }

    fn fallback_scale(px: f32) -> f32 {
        (px / 7.0).round().max(1.0)
    }

    /// Width of `s` as drawn (right-to-left text is shaped first, see [`bidi`]).
    pub fn measure(&self, st: TextStyle, s: &str) -> f32 {
        if bidi::needs_bidi(s) {
            return self.measure_visual(st, &bidi::visual(s).text());
        }
        self.measure_visual(st, s)
    }

    /// Width of an already shaped / reordered string.
    pub fn measure_visual(&self, st: TextStyle, s: &str) -> f32 {
        // Phase 175b: menu frames re-measure the same strings every frame; cache them.
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (match st.font {
            FontKind::Body => 0u8,
            FontKind::Bold => 1,
            FontKind::Title => 2,
        })
        .hash(&mut hasher);
        st.px.to_bits().hash(&mut hasher);
        s.hash(&mut hasher);
        let key = hasher.finish();
        if let Ok(cache) = self.measure_cache.lock()
            && let Some((text, w)) = cache.get(&key)
            && text == s
        {
            return *w;
        }
        let face = self.face(st.font, st.px);
        let w: f32 = s.chars().map(|c| self.advance(face, st, c)).sum();
        if let Ok(mut cache) = self.measure_cache.lock() {
            if cache.len() >= 2048 {
                cache.clear();
            }
            cache.insert(key, (s.to_string(), w));
        }
        w
    }

    /// Advance of one character in logical px.
    fn advance(&self, face: Option<&AtlasFace>, st: TextStyle, c: char) -> f32 {
        match self.source(face, c) {
            GlyphSrc::Primary | GlyphSrc::Missing => match face {
                Some(f) => f.glyph(c).advance * st.px / f.px,
                None => 4.0 * Self::fallback_scale(st.px),
            },
            GlyphSrc::Fallback3x5 => 4.0 * Self::fallback_scale(st.px),
            GlyphSrc::Supplement(i) => {
                let f = self.supplements[i];
                f.advance(f.glyph_index(c)) * st.px / f.units_per_em
            }
        }
    }

    /// Which font draws `c` (primary face `face`, or the 3x5 font when `None`).
    fn source(&self, face: Option<&AtlasFace>, c: char) -> GlyphSrc {
        let primary = match face {
            Some(f) => f.has(c),
            None => crate::hud::has_3x5_glyph(c),
        };
        if primary || c.is_whitespace() || c.is_control() || matches!(c as u32, 0x200B..=0x200F | 0xFE00..=0xFE0F) {
            return if face.is_some() { GlyphSrc::Primary } else { GlyphSrc::Fallback3x5 };
        }
        match self.supplements.iter().position(|f| f.glyph_index(c) != 0) {
            Some(i) => GlyphSrc::Supplement(i),
            None => GlyphSrc::Missing,
        }
    }

    /// Phase 170: characters of `s` no loaded font can draw (shown as `?`): the audit's
    /// `missing_glyph` check.
    pub fn missing_glyphs(&self, st: TextStyle, s: &str) -> Vec<char> {
        let face = self.face(st.font, st.px);
        let mut out: Vec<char> = Vec::new();
        let shaped = if bidi::needs_bidi(s) { bidi::visual(s).text() } else { s.to_string() };
        for c in shaped.chars() {
            if self.source(face, c) == GlyphSrc::Missing && !out.contains(&c) {
                out.push(c);
            }
        }
        out
    }

    /// A fallback glyph: metrics in physical raster px, the scale to logical px, and the
    /// fallback font's ascent in logical px.
    fn supplement_glyph(&self, i: usize, c: char, st: TextStyle) -> (AtlasGlyph, f32, f32) {
        let raster = self.raster_scale();
        let px = glyphs::raster_px(st.px * raster);
        let f = self.supplements[i];
        let g = match self.glyph_cache.lock() {
            Ok(mut cache) => cache.get(i as u8, f, c, px),
            Err(_) => AtlasGlyph::default(),
        };
        let k = st.px / f32::from(px);
        (g, k, f.ascender / f.units_per_em * st.px)
    }

    /// Phase 170: the fallback glyph cache texture and its generation (renderers re-upload
    /// it when the generation changes).
    pub fn with_glyph_cache<R>(&self, f: impl FnOnce(&RgbaImage, u64) -> R) -> Option<R> {
        let g = self.glyph_cache.lock().ok()?;
        Some(f(&g.image, g.generation))
    }

    /// Visual line height (ascent + descent) at `st`.
    pub fn line_height(&self, st: TextStyle) -> f32 {
        match self.face(st.font, st.px) {
            Some(face) => (face.ascent + face.descent) * st.px / face.px,
            None => 5.0 * Self::fallback_scale(st.px),
        }
    }

    /// Truncates `s` with "..." so it fits `max_w` pixels.
    pub fn fit(&self, st: TextStyle, s: &str, max_w: f32) -> String {
        if self.measure(st, s) <= max_w {
            return s.to_string();
        }
        let mut out = String::new();
        for c in s.chars() {
            out.push(c);
            if self.measure(st, &format!("{out}...")) > max_w {
                out.pop();
                break;
            }
        }
        out.push_str("...");
        if let Ok(mut g) = self.fit_log.lock()
            && let Some(log) = g.as_mut()
        {
            log.insert(out.clone(), s.to_string());
        }
        out
    }

    /// Like [`Self::fit`] for a file path: keeps the END (the folder the player is picking)
    /// and cuts the beginning, "...ds/common/Supreme Commander Forged Alliance".
    pub fn fit_path(&self, st: TextStyle, s: &str, max_w: f32) -> String {
        if self.measure(st, s) <= max_w {
            return s.to_string();
        }
        let chars: Vec<char> = s.chars().collect();
        let mut keep = 0;
        while keep < chars.len() {
            let tail: String = chars[chars.len() - keep - 1..].iter().collect();
            if self.measure(st, &format!("...{tail}")) > max_w {
                break;
            }
            keep += 1;
        }
        let tail: String = chars[chars.len() - keep..].iter().collect();
        let out = format!("...{tail}");
        if let Ok(mut g) = self.fit_log.lock()
            && let Some(log) = g.as_mut()
        {
            log.insert(out.clone(), s.to_string());
        }
        out
    }

    /// Phase 170: fits `s` into `max_w` by shrinking the font first (down to `min_px`, at
    /// most to 75 %) and only then shortening it with "...".
    pub fn fit_shrink(&self, st: TextStyle, s: &str, max_w: f32, min_px: f32) -> (TextStyle, String) {
        let w = self.measure(st, s);
        if w <= max_w || max_w <= 0.0 {
            return (st, s.to_string());
        }
        let floor = min_px.max(st.px * 0.75).min(st.px);
        let px = (st.px * max_w / w).floor().max(floor);
        let small = TextStyle { px, ..st };
        if self.measure(small, s) <= max_w {
            return (small, s.to_string());
        }
        (small, self.fit(small, s, max_w))
    }

    /// Phase 170: word-wraps `s` into lines no wider than `max_w` (explicit newlines kept;
    /// CJK text breaks between any two characters; a word wider than a line is split).
    pub fn wrap(&self, st: TextStyle, s: &str, max_w: f32) -> Vec<String> {
        let mut out = Vec::new();
        for para in s.split('\n') {
            let mut line = String::new();
            // Tokens: words with their trailing space, or single CJK characters.
            let mut tokens: Vec<String> = Vec::new();
            let mut cur = String::new();
            for c in para.chars() {
                let cjk = matches!(c as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF00..=0xFFEF);
                if cjk {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                    tokens.push(c.to_string());
                } else {
                    cur.push(c);
                    if c == ' ' {
                        tokens.push(std::mem::take(&mut cur));
                    }
                }
            }
            if !cur.is_empty() {
                tokens.push(cur);
            }
            for tok in tokens {
                let cand = format!("{line}{tok}");
                if line.is_empty() || self.measure(st, cand.trim_end()) <= max_w {
                    line = cand;
                } else {
                    out.push(line.trim_end().to_string());
                    line = tok;
                }
                // A single token wider than the line: split it by characters.
                while self.measure(st, line.trim_end()) > max_w && line.chars().count() > 1 {
                    let mut head = String::new();
                    for c in line.chars() {
                        head.push(c);
                        if self.measure(st, &head) > max_w {
                            head.pop();
                            break;
                        }
                    }
                    if head.is_empty() {
                        break;
                    }
                    line = line[head.len()..].to_string();
                    out.push(head);
                }
            }
            out.push(line.trim_end().to_string());
        }
        out
    }

    /// Phase 168: starts (`true`) or stops noting truncations (see `fit_log`).
    pub fn set_fit_log(&self, on: bool) {
        if let Ok(mut g) = self.fit_log.lock() {
            *g = on.then(HashMap::new);
        }
    }

    /// Phase 168: the full string `shown` was truncated from, while the fit log is on.
    pub fn fitted_from(&self, shown: &str) -> Option<String> {
        self.fit_log.lock().ok()?.as_ref()?.get(shown).cloned()
    }
}

/// U-35: HUD quads whose texture is the fallback glyph cache ([`Tex::Glyphs`]) instead of the
/// font atlas carry both UV components with the sign bit set (`-0.0` included), so they can
/// travel through the HUD's TrueType / 3x5 layers (layout cache, panel slides, occlusion)
/// and be split into their own layer at the end ([`glyph_cache_uv`]). Exactly reversible.
pub fn glyph_layer_uv(uv: [f32; 4]) -> [f32; 4] {
    [-uv[0], -uv[1], -uv[2], -uv[3]]
}

/// U-35: the glyph cache UV of a vertex marked by [`glyph_layer_uv`], or `None`.
#[inline]
pub fn glyph_cache_uv(uv: [f32; 2]) -> Option<[f32; 2]> {
    (uv[0].is_sign_negative() && uv[1].is_sign_negative()).then(|| [-uv[0], -uv[1]])
}

/// One textured glyph quad (`r` = x, y, w, h in logical px; `uv` = u0, v0, u1, v1).
#[allow(clippy::too_many_arguments)]
pub fn push_glyph_quad(
    verts: &mut Vec<HudVertex>,
    idx: &mut Vec<u32>,
    r: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
    screen_w: f32,
    screen_h: f32,
) {
    let [rx, ry, rw, rh] = r;
    let ndc = |px: f32, py: f32| [2.0 * px / screen_w - 1.0, 1.0 - 2.0 * py / screen_h];
    let vbase = verts.len() as u32;
    verts.extend_from_slice(&[
        HudVertex { pos: ndc(rx, ry), uv: [uv[0], uv[1]], color },
        HudVertex { pos: ndc(rx + rw, ry), uv: [uv[2], uv[1]], color },
        HudVertex { pos: ndc(rx + rw, ry + rh), uv: [uv[2], uv[3]], color },
        HudVertex { pos: ndc(rx, ry + rh), uv: [uv[0], uv[3]], color },
    ]);
    idx.extend_from_slice(&[vbase, vbase + 1, vbase + 2, vbase, vbase + 2, vbase + 3]);
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct ImageStore {
    images: HashMap<String, Arc<RgbaImage>>,
}

impl ImageStore {
    pub fn insert(&mut self, name: &str, img: RgbaImage) {
        self.images.insert(name.to_string(), Arc::new(img));
    }

    pub fn get(&self, name: &str) -> Option<&Arc<RgbaImage>> {
        self.images.get(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.images.contains_key(name)
    }

    /// Loads DDS textures from `gamedata/textures.scd` in one archive pass:
    /// `wanted` maps store names to inner paths (case-insensitive). Returns how many loaded.
    pub fn load_scd_textures(&mut self, game_dir: &Path, wanted: &[(&str, &str)]) -> usize {
        let scd = crate::scd::gamedata_dir(game_dir).join("textures.scd");
        let lower: Vec<String> = wanted.iter().map(|(_, p)| p.to_ascii_lowercase()).collect();
        let Ok(files) = crate::scd::read_scd_matching(&scd, |n| lower.iter().any(|w| n.eq_ignore_ascii_case(w))) else {
            return 0;
        };
        let mut n = 0;
        for (path, bytes) in files {
            let Ok(img) = decode_dds_rgba8(&bytes) else {
                continue;
            };
            let img = Arc::new(img);
            for (name, inner) in wanted {
                if inner.eq_ignore_ascii_case(&path) {
                    self.images.insert(name.to_string(), img.clone());
                    n += 1;
                }
            }
        }
        n
    }
}

// ---------------------------------------------------------------------------
// Canvas
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tex {
    Atlas,
    Image(String),
    /// Phase 170: the fallback glyph cache ([`Fonts::with_glyph_cache`]).
    Glyphs,
}

pub struct Batch {
    pub tex: Tex,
    pub verts: Vec<HudVertex>,
    pub idx: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Visual state of a clickable widget.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WState {
    pub hover: bool,
    pub active: bool,
    pub disabled: bool,
    pub primary: bool,
}

pub struct Canvas<'a> {
    /// Logical size (physical pixels / [`Canvas::scale`]); every layout works in these units.
    pub w: f32,
    pub h: f32,
    /// Phase 90 UI scale: physical pixels per logical pixel.
    pub scale: f32,
    pub fonts: &'a Fonts,
    pub images: &'a ImageStore,
    pub hover: Option<(f32, f32)>,
    pub classic: Option<ClassicPalette>,
    pub batches: Vec<Batch>,
    /// Phase 168: `Some` on an auditing canvas: every text draw call and fill is recorded.
    pub log: Option<Box<DrawLog>>,
    /// Box handed to the text being drawn by [`Canvas::text_in`] (audit only).
    pending_bounds: Option<Rect>,
    /// Phase 176: the next text is a disabled widget's label (see [`TextRec::inactive`]).
    pending_inactive: bool,
    /// Phase 169: breadcrumb trail drawn before the header title by [`Canvas::chrome`]
    /// (`PLAY › CAMPAIGN ›`; the screen's own title follows it).
    pub crumb: Option<String>,
    /// Phase 175b: pressed widget rect (x, y, w, h) and its current press inset in
    /// logical px (`None` = no press animation this frame; always `None` in audits).
    pub press: Option<([f32; 4], f32)>,
}

// ---------------------------------------------------------------------------
// Phase 168: draw-call recorder (`farust ui-audit`)
// ---------------------------------------------------------------------------

/// One text draw call on an auditing canvas (logical pixels).
#[derive(Debug, Clone, PartialEq)]
pub struct TextRec {
    pub text: String,
    /// Ink box: pen position, measured advance and line height.
    pub rect: Rect,
    /// The box the caller laid the text into ([`Canvas::text_in`] and every widget), if any.
    pub bounds: Option<Rect>,
    pub px: f32,
    pub bold: bool,
    /// Text colour as drawn (linear, like the shader).
    pub color: [f32; 4],
    /// Opaque colour under the text centre: every fill drawn before it, composited over
    /// [`CLEAR`].
    pub background: [f32; 4],
    /// The full string when [`Fonts::fit`] shortened it with "...".
    pub truncated_from: Option<String>,
    /// Phase 176: the label of a disabled widget (WCAG exempts inactive controls from the
    /// contrast rule; the audit still checks it for clipping and overlap).
    pub inactive: bool,
}

/// One filled area (rect, gradient, image) with its mean colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FillRec {
    pub rect: Rect,
    pub color: [f32; 4],
}

/// Everything an auditing canvas drew, in painter's order.
#[derive(Debug, Clone, Default)]
pub struct DrawLog {
    pub texts: Vec<TextRec>,
    pub fills: Vec<FillRec>,
    /// Text indices where a modal layer starts (a dimming fill over the whole canvas).
    pub layers: Vec<usize>,
    /// Phase 170: every `< value >` cycler drawn: its rect and how many values it cycles.
    pub cyclers: Vec<(Rect, usize)>,
    /// Phase 170: dropdown fields drawn.
    pub dropdowns: usize,
}

impl DrawLog {
    /// Opaque colour at `(x, y)` from the fills recorded so far, over [`CLEAR`].
    pub fn background_at(&self, x: f32, y: f32) -> [f32; 4] {
        let mut c = [CLEAR[0] as f32, CLEAR[1] as f32, CLEAR[2] as f32, 1.0];
        for f in self.fills.iter().filter(|f| f.rect.contains(x, y)) {
            let a = f.color[3].clamp(0.0, 1.0);
            for i in 0..3 {
                c[i] = f.color[i] * a + c[i] * (1.0 - a);
            }
        }
        c
    }
}

/// WCAG relative luminance of a linear colour (the UI shader blends in linear space).
pub fn luminance(c: [f32; 4]) -> f32 {
    0.2126 * c[0].clamp(0.0, 1.0) + 0.7152 * c[1].clamp(0.0, 1.0) + 0.0722 * c[2].clamp(0.0, 1.0)
}

/// WCAG contrast ratio of `fg` (alpha-composited) over the opaque `bg`.
pub fn contrast_ratio(fg: [f32; 4], bg: [f32; 4]) -> f32 {
    let a = fg[3].clamp(0.0, 1.0);
    let over = [fg[0] * a + bg[0] * (1.0 - a), fg[1] * a + bg[1] * (1.0 - a), fg[2] * a + bg[2] * (1.0 - a), 1.0];
    let (l1, l2) = (luminance(over), luminance(bg));
    (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
}

// ---------------------------------------------------------------------------
// Phase 168: keyboard focus model
// ---------------------------------------------------------------------------
//
// A screen's interactive widgets are its `(Rect, A)` list (the same list hit-testing uses);
// focus is the *action* of the focused widget, not an index, so it survives a relayout.
//
// - Tab / Shift+Tab: [`FocusMove::Next`] / [`FocusMove::Prev`] in reading order (rows top
//   to bottom, left to right inside a row), wrapping.
// - Arrow keys: [`FocusMove::Up`] / `Down` / `Left` / `Right` to the nearest widget in that
//   direction (no wrap; stays put at an edge).
// - Enter / Space: the screen activates the focused widget exactly like a click on it.
// - Esc: the screen's back action (unchanged).
//
// Screens keep a [`Focus<A>`] and draw [`Canvas::focus_ring`] around the focused rect.
// The controller (Phase 111) maps the d-pad and A / B onto the same moves.

/// A focus move (key press).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusMove {
    Next,
    Prev,
    Up,
    Down,
    Left,
    Right,
}

/// Keyboard focus on a screen: the focused widget's action, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Focus<A> {
    pub current: Option<A>,
}

impl<A> Default for Focus<A> {
    fn default() -> Self {
        Self { current: None }
    }
}

impl<A: Copy + PartialEq> Focus<A> {
    /// The focused widget in `widgets` (`None` when nothing is focused or it is gone).
    pub fn get(&self, widgets: &[(Rect, A)]) -> Option<(Rect, A)> {
        let cur = self.current?;
        widgets.iter().find(|(_, a)| *a == cur).copied()
    }

    /// Applies a move; returns the newly focused widget.
    pub fn apply(&mut self, widgets: &[(Rect, A)], mv: FocusMove) -> Option<(Rect, A)> {
        self.current = focus_step(widgets, self.current, mv);
        self.get(widgets)
    }

    pub fn clear(&mut self) {
        self.current = None;
    }
}

/// Indices of `widgets` in reading order (rows of 8 logical px, then x); duplicate actions
/// (one action drawn as two rects) keep their first rect only.
pub fn focus_order<A: PartialEq>(widgets: &[(Rect, A)]) -> Vec<usize> {
    let mut idx: Vec<usize> =
        (0..widgets.len()).filter(|&i| !widgets[..i].iter().any(|(_, a)| *a == widgets[i].1)).collect();
    idx.sort_by(|&a, &b| {
        let (ra, rb) = (widgets[a].0, widgets[b].0);
        let (ya, yb) = ((ra.y / 8.0).floor(), (rb.y / 8.0).floor());
        ya.total_cmp(&yb).then(ra.x.total_cmp(&rb.x))
    });
    idx
}

/// The action focused after `mv` from `current` (see the module notes above).
pub fn focus_step<A: Copy + PartialEq>(widgets: &[(Rect, A)], current: Option<A>, mv: FocusMove) -> Option<A> {
    let order = focus_order(widgets);
    if order.is_empty() {
        return None;
    }
    let pos = current.and_then(|c| order.iter().position(|&i| widgets[i].1 == c));
    let n = order.len();
    match (mv, pos) {
        (FocusMove::Next, None) => Some(widgets[order[0]].1),
        (FocusMove::Prev, None) => Some(widgets[order[n - 1]].1),
        (FocusMove::Next, Some(p)) => Some(widgets[order[(p + 1) % n]].1),
        (FocusMove::Prev, Some(p)) => Some(widgets[order[(p + n - 1) % n]].1),
        // Arrows with nothing focused start at the first widget.
        (_, None) => Some(widgets[order[0]].1),
        (dir, Some(p)) => {
            let from = widgets[order[p]].0;
            let (fx, fy) = from.center();
            let mut best: Option<(f32, usize)> = None;
            for &i in &order {
                if i == order[p] {
                    continue;
                }
                let r = widgets[i].0;
                let (cx, cy) = r.center();
                // Primary distance must point the right way past the current rect's edge
                // (half-way overlap allowed); the cross-axis offset costs double.
                let (primary, cross) = match dir {
                    FocusMove::Up if r.bottom() <= from.y + from.h * 0.5 => (fy - cy, (cx - fx).abs()),
                    FocusMove::Down if r.y >= from.bottom() - from.h * 0.5 => (cy - fy, (cx - fx).abs()),
                    FocusMove::Left if r.right() <= from.x + from.w * 0.5 => (fx - cx, (cy - fy).abs()),
                    FocusMove::Right if r.x >= from.right() - from.w * 0.5 => (cx - fx, (cy - fy).abs()),
                    _ => continue,
                };
                if primary <= 0.0 {
                    continue;
                }
                let score = primary + 2.0 * cross;
                if best.is_none_or(|(b, _)| score < b) {
                    best = Some((score, i));
                }
            }
            Some(best.map_or(widgets[order[p]].1, |(_, i)| widgets[i].1))
        }
    }
}

impl<'a> Canvas<'a> {
    pub fn new(w: f32, h: f32, fonts: &'a Fonts, images: &'a ImageStore, hover: Option<(f32, f32)>) -> Self {
        let classic = if crate::settings::ui_theme() == crate::settings::UiTheme::Classic {
            Some(ClassicPalette::for_faction_key(crate::settings::input_settings().faction_key()))
        } else {
            None
        };
        fonts.set_raster_scale(1.0);
        Self {
            w,
            h,
            scale: 1.0,
            fonts,
            images,
            hover,
            classic,
            batches: Vec::new(),
            log: None,
            pending_bounds: None,
            pending_inactive: false,
            crumb: None,
            press: None,
        }
    }

    /// Phase 175b: lengths of every batch now (for menu-motion post-transforms).
    pub fn batch_mark(&self) -> crate::menu_motion::BatchMark {
        self.batches.iter().map(|b| (b.verts.len(), b.idx.len())).collect()
    }

    /// Phase 90: a canvas for a `phys_w`×`phys_h` target drawn at UI `scale`: the logical
    /// size is `phys / scale` and `hover` is in logical pixels.
    pub fn new_scaled(
        phys_w: f32,
        phys_h: f32,
        scale: f32,
        fonts: &'a Fonts,
        images: &'a ImageStore,
        hover: Option<(f32, f32)>,
    ) -> Self {
        let s = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
        let mut c = Self::new(phys_w / s, phys_h / s, fonts, images, hover);
        c.scale = s;
        fonts.set_raster_scale(s);
        c
    }

    /// Rounds a logical coordinate to the physical pixel grid.
    fn snap(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }

    /// Phase 168: turns this canvas into an auditing one (see [`DrawLog`]).
    pub fn start_log(&mut self) {
        self.log = Some(Box::default());
        self.fonts.set_fit_log(true);
    }

    /// Phase 168: ends recording and returns the log.
    pub fn take_log(&mut self) -> DrawLog {
        self.fonts.set_fit_log(false);
        self.log.take().map(|b| *b).unwrap_or_default()
    }

    fn log_fill(&mut self, r: Rect, color: [f32; 4]) {
        let full = r.w * r.h >= self.w * self.h * 0.95 && color[3] >= 0.4;
        if let Some(log) = self.log.as_mut() {
            log.fills.push(FillRec { rect: r, color });
            if full && !log.texts.is_empty() && log.layers.last() != Some(&log.texts.len()) {
                log.layers.push(log.texts.len());
            }
        }
    }

    /// Phase 168: the keyboard focus indicator around `r` (drawn on top of the widget).
    pub fn focus_ring(&mut self, r: Rect) {
        if self.clean_look() {
            // Phase 265: the one accent marks keyboard and pad focus.
            self.rounded_outline(r.inset(-3.0), crate::clean_tokens::RADIUS_CONTROL, 2.0, crate::clean_tokens::ACCENT);
            return;
        }
        let col = self.classic.map_or(theme::GOLD, |p| p.title_gold);
        self.outline(r.inset(-3.0), 2.0, col);
        self.outline(r.inset(-5.0), 1.0, [0.0, 0.0, 0.0, 0.8]);
    }

    pub fn set_classic(&mut self, pal: Option<ClassicPalette>) {
        self.classic = pal;
    }

    pub fn is_hover(&self, r: Rect) -> bool {
        self.hover.is_some_and(|(x, y)| r.contains(x, y))
    }

    fn batch(&mut self, tex: Tex) -> &mut Batch {
        if self.batches.last().is_none_or(|b| b.tex != tex) {
            self.batches.push(Batch { tex, verts: Vec::new(), idx: Vec::new() });
        }
        self.batches.last_mut().expect("batch")
    }

    fn ndc(&self, x: f32, y: f32) -> [f32; 2] {
        [2.0 * x / self.w - 1.0, 1.0 - 2.0 * y / self.h]
    }

    /// Quad with per-corner colors (top-left, top-right, bottom-right, bottom-left).
    pub fn quad4(&mut self, tex: Tex, r: Rect, uv: [f32; 4], c: [[f32; 4]; 4]) {
        let p =
            [self.ndc(r.x, r.y), self.ndc(r.x + r.w, r.y), self.ndc(r.x + r.w, r.y + r.h), self.ndc(r.x, r.y + r.h)];
        let b = self.batch(tex);
        let base = b.verts.len() as u32;
        b.verts.extend_from_slice(&[
            HudVertex { pos: p[0], uv: [uv[0], uv[1]], color: c[0] },
            HudVertex { pos: p[1], uv: [uv[2], uv[1]], color: c[1] },
            HudVertex { pos: p[2], uv: [uv[2], uv[3]], color: c[2] },
            HudVertex { pos: p[3], uv: [uv[0], uv[3]], color: c[3] },
        ]);
        b.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn white_uv(&self) -> [f32; 4] {
        let [u, v] = self.fonts.white_uv;
        [u, v, u, v]
    }

    /// Phase 265: the Clean look (Modern theme + `clean` finish, the
    /// default). Classic and the other finishes keep their own chrome.
    pub(crate) fn clean_look(&self) -> bool {
        self.classic.is_none()
            && crate::settings::ui_theme() == crate::settings::UiTheme::Modern
            && crate::settings::hud_finish() == crate::settings::HudFinish::Clean
    }

    /// Phase 265: a filled rect with rounded corners (3 segments per
    /// corner, a fan like the HUD's `push_rounded_rect`).
    pub fn rounded_rect(&mut self, r: Rect, radius: f32, color: [f32; 4]) {
        self.log_fill(r, color);
        let rad = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.0);
        if rad <= 0.5 {
            self.rect(r, color);
            return;
        }
        let corners = [
            (r.x + r.w - rad, r.y + rad, -90.0f32),
            (r.x + r.w - rad, r.y + r.h - rad, 0.0),
            (r.x + rad, r.y + r.h - rad, 90.0),
            (r.x + rad, r.y + rad, 180.0),
        ];
        let mut pts: Vec<(f32, f32)> = Vec::with_capacity(16);
        for (cx, cy, start) in corners {
            for k in 0..=3 {
                let a = (start + k as f32 * 30.0).to_radians();
                pts.push((cx + rad * a.cos(), cy + rad * a.sin()));
            }
        }
        let uv = self.white_uv();
        let pos: Vec<[f32; 2]> = pts.iter().map(|(px, py)| self.ndc(*px, *py)).collect();
        let b = self.batch(Tex::Atlas);
        let base = b.verts.len() as u32;
        for p in pos {
            b.verts.push(HudVertex { pos: p, uv: [uv[0], uv[1]], color });
        }
        for k in 1..pts.len() - 1 {
            b.idx.extend_from_slice(&[base, base + k as u32, base + k as u32 + 1]);
        }
    }

    /// Phase 265: the hairline outline of a rounded rect.
    pub fn rounded_outline(&mut self, r: Rect, radius: f32, t: f32, color: [f32; 4]) {
        // The audit logs fills; note the outline's top edge like `outline`.
        self.log_fill(Rect::new(r.x, r.y, r.w, t), color);
        let rad = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.0);
        if rad <= 0.5 {
            self.outline(r, t, color);
            return;
        }
        let corners = [
            (r.x + r.w - rad, r.y + rad, -90.0f32),
            (r.x + r.w - rad, r.y + r.h - rad, 0.0),
            (r.x + rad, r.y + r.h - rad, 90.0),
            (r.x + rad, r.y + rad, 180.0),
        ];
        let mut pts: Vec<(f32, f32)> = Vec::with_capacity(16);
        for (cx, cy, start) in corners {
            for k in 0..=3 {
                let a = (start + k as f32 * 30.0).to_radians();
                pts.push((cx + rad * a.cos(), cy + rad * a.sin()));
            }
        }
        for k in 0..pts.len() {
            let a = pts[k];
            let b = pts[(k + 1) % pts.len()];
            self.line(a, b, t, color);
        }
    }

    pub fn rect(&mut self, r: Rect, color: [f32; 4]) {
        self.log_fill(r, color);
        let uv = self.white_uv();
        self.quad4(Tex::Atlas, r, uv, [color; 4]);
    }

    pub fn gradient_v(&mut self, r: Rect, top: [f32; 4], bottom: [f32; 4]) {
        self.log_fill(r, mix4(top, bottom));
        let uv = self.white_uv();
        self.quad4(Tex::Atlas, r, uv, [top, top, bottom, bottom]);
    }

    pub fn gradient_h(&mut self, r: Rect, left: [f32; 4], right: [f32; 4]) {
        self.log_fill(r, mix4(left, right));
        let uv = self.white_uv();
        self.quad4(Tex::Atlas, r, uv, [left, right, right, left]);
    }

    pub fn outline(&mut self, r: Rect, t: f32, color: [f32; 4]) {
        self.rect(Rect::new(r.x, r.y, r.w, t), color);
        self.rect(Rect::new(r.x, r.bottom() - t, r.w, t), color);
        self.rect(Rect::new(r.x, r.y + t, t, r.h - 2.0 * t), color);
        self.rect(Rect::new(r.right() - t, r.y + t, t, r.h - 2.0 * t), color);
    }

    /// Straight line segment in logical pixels (rotated quad using the atlas white pixel).
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), thickness: f32, color: [f32; 4]) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx.hypot(dy);
        if len <= 1e-4 {
            return;
        }
        let hw = thickness * 0.5;
        let (nx, ny) = (-dy / len * hw, dx / len * hw);
        let uv = self.fonts.white_uv;
        let p = [
            self.ndc(a.0 + nx, a.1 + ny),
            self.ndc(b.0 + nx, b.1 + ny),
            self.ndc(b.0 - nx, b.1 - ny),
            self.ndc(a.0 - nx, a.1 - ny),
        ];
        let batch = self.batch(Tex::Atlas);
        let base = batch.verts.len() as u32;
        batch.verts.extend_from_slice(&[
            HudVertex { pos: p[0], uv, color },
            HudVertex { pos: p[1], uv, color },
            HudVertex { pos: p[2], uv, color },
            HudVertex { pos: p[3], uv, color },
        ]);
        batch.idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// FA-style corner brackets.
    pub fn brackets(&mut self, r: Rect, len: f32, t: f32, color: [f32; 4]) {
        let l = len.min(r.w * 0.5).min(r.h * 0.5);
        for (cx, cy, sx, sy) in [
            (r.x, r.y, 1.0, 1.0),
            (r.right(), r.y, -1.0, 1.0),
            (r.right(), r.bottom(), -1.0, -1.0),
            (r.x, r.bottom(), 1.0, -1.0),
        ] {
            let hx = if sx > 0.0 { cx } else { cx - l };
            let vy = if sy > 0.0 { cy } else { cy - l };
            let hy = if sy > 0.0 { cy } else { cy - t };
            let vx = if sx > 0.0 { cx } else { cx - t };
            self.rect(Rect::new(hx, hy, l, t), color);
            self.rect(Rect::new(vx, vy, t, l), color);
        }
    }

    pub fn image_size(&self, name: &str) -> Option<(f32, f32)> {
        self.images.get(name).map(|i| (i.width as f32, i.height as f32))
    }

    /// Draws a stored image; returns `false` (drawing nothing) when it is missing.
    pub fn image(&mut self, name: &str, r: Rect, color: [f32; 4]) -> bool {
        self.image_uv(name, r, [0.0, 0.0, 1.0, 1.0], color)
    }

    pub fn image_uv(&mut self, name: &str, r: Rect, uv: [f32; 4], color: [f32; 4]) -> bool {
        if !self.images.contains(name) {
            return false;
        }
        if self.log.is_some()
            && let Some(img) = self.images.get(name)
        {
            let m = image_mean(img);
            self.log_fill(r, [m[0] * color[0], m[1] * color[1], m[2] * color[2], m[3] * color[3]]);
        }
        self.quad4(Tex::Image(name.to_string()), r, uv, [color; 4]);
        true
    }

    /// Image scaled to cover `r` (cropped, aspect preserved).
    pub fn image_cover(&mut self, name: &str, r: Rect, color: [f32; 4]) -> bool {
        let Some((iw, ih)) = self.image_size(name) else {
            return false;
        };
        let (ra, ia) = (r.w / r.h.max(1.0), iw / ih.max(1.0));
        let uv = if ia > ra {
            let f = ra / ia;
            [(1.0 - f) * 0.5, 0.0, (1.0 + f) * 0.5, 1.0]
        } else {
            let f = ia / ra;
            [0.0, (1.0 - f) * 0.5, 1.0, (1.0 + f) * 0.5]
        };
        self.image_uv(name, r, uv, color)
    }

    pub fn measure(&self, st: TextStyle, s: &str) -> f32 {
        self.fonts.measure(st, s)
    }

    /// Draws `s` with its top-left at `(x, y)`; returns the advance width. Right-to-left
    /// text is shaped and reordered for drawing ([`bidi`]).
    pub fn text(&mut self, x: f32, y: f32, st: TextStyle, s: &str, color: [f32; 4]) -> f32 {
        if bidi::needs_bidi(s) {
            let v = bidi::visual(s).text();
            return self.text_visual(x, y, st, s, &v, color);
        }
        self.text_visual(x, y, st, s, s, color)
    }

    /// Draws `shown` (already in drawing order) and records it for the audit as `logical`.
    /// Each character comes from the primary font, the 3x5 font, or a fallback font.
    pub(crate) fn text_visual(
        &mut self,
        x: f32,
        y: f32,
        st: TextStyle,
        logical: &str,
        shown: &str,
        color: [f32; 4],
    ) -> f32 {
        let _p = crate::profiler::scope("menu.text");
        let bounds = self.pending_bounds.take();
        let inactive = std::mem::take(&mut self.pending_inactive);
        if self.log.is_some() && !shown.trim().is_empty() {
            let rect = Rect::new(x, y, self.fonts.measure_visual(st, shown), self.fonts.line_height(st));
            let truncated_from = self.fonts.fitted_from(logical).or_else(|| self.fonts.fitted_from(shown));
            if let Some(log) = self.log.as_mut() {
                let (cx, cy) = rect.center();
                let background = log.background_at(cx, cy);
                log.texts.push(TextRec {
                    text: logical.to_string(),
                    rect,
                    bounds,
                    px: st.px,
                    bold: st.font != FontKind::Body,
                    color,
                    background,
                    truncated_from,
                    inactive,
                });
            }
        }
        let fonts = self.fonts;
        let face = fonts.face(st.font, st.px);
        let fscale = Fonts::fallback_scale(st.px);
        let lh = fonts.line_height(st);
        let base = match face {
            Some(f) => self.snap(y + f.ascent * st.px / f.px),
            None => self.snap(y + lh * 0.5 + 0.36 * st.px),
        };
        let mut pen = x;
        // Consecutive 3x5 characters are drawn as one run.
        let mut run = String::new();
        let mut run_x = x;
        for ch in shown.chars() {
            let src = fonts.source(face, ch);
            let in_run = face.is_none() && matches!(src, GlyphSrc::Fallback3x5 | GlyphSrc::Missing);
            if !in_run && !run.is_empty() {
                self.text_3x5(run_x, y, fscale, &std::mem::take(&mut run), color);
            }
            match (src, face) {
                (GlyphSrc::Supplement(i), _) => {
                    let (g, k, _) = fonts.supplement_glyph(i, ch, st);
                    if g.width > 0.0 {
                        let r = Rect::new(self.snap(pen + g.left * k), base + g.top * k, g.width * k, g.height * k);
                        self.quad4(Tex::Glyphs, r, g.uv, [color; 4]);
                    }
                    pen += g.advance * k;
                }
                (_, Some(f)) => {
                    let k = st.px / f.px;
                    let g = *f.glyph(ch);
                    if g.width > 0.0 {
                        let r = Rect::new(self.snap(pen + g.left * k), base + g.top * k, g.width * k, g.height * k);
                        self.quad4(Tex::Atlas, r, g.uv, [color; 4]);
                    }
                    pen += g.advance * k;
                }
                (_, None) => {
                    if run.is_empty() {
                        run_x = pen;
                    }
                    run.push(if src == GlyphSrc::Missing { '?' } else { ch });
                    pen += 4.0 * fscale;
                }
            }
        }
        if !run.is_empty() {
            self.text_3x5(run_x, y, fscale, &run, color);
        }
        pen - x
    }

    /// A run of 3x5 HUD glyphs.
    fn text_3x5(&mut self, x: f32, y: f32, scale: f32, s: &str, color: [f32; 4]) {
        let (mut v, mut i) = (Vec::new(), Vec::new());
        draw_text(&mut v, &mut i, x.round(), y.round(), scale, s, color, self.w, self.h);
        let uv = self.fonts.white_uv;
        let b = self.batch(Tex::Atlas);
        let base = b.verts.len() as u32;
        b.verts.extend(v.into_iter().map(|mut vx| {
            vx.uv = uv;
            vx
        }));
        b.idx.extend(i.into_iter().map(|ix| ix + base));
    }

    /// Text vertically centered in `r` with horizontal alignment.
    pub fn text_in(&mut self, r: Rect, st: TextStyle, s: &str, color: [f32; 4], align: Align) {
        let tw = self.measure(st, s);
        let lh = self.fonts.line_height(st);
        let x = match align {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - tw) * 0.5,
            Align::Right => r.right() - tw,
        };
        self.pending_bounds = Some(r);
        self.text(x, r.y + (r.h - lh) * 0.5, st, s, color);
    }

    /// Phase 176: like [`Canvas::text_in`] but a label too wide for `r` (even shrunk to
    /// 85 %) wraps onto two lines centred in `r` (the second shortened if it must be).
    pub fn text_in_2lines(&mut self, r: Rect, st: TextStyle, s: &str, color: [f32; 4], align: Align) {
        let (one, t) = self.fonts.fit_shrink(st, s, r.w, (st.px * 0.85).max(10.0));
        if t == s {
            self.text_in(r, one, s, color, align);
            return;
        }
        let mut small = TextStyle { px: (st.px * 0.85).max(10.0).min(st.px), ..st };
        // Two lines may overhang the box by 2 px at either edge, no more.
        let lh2 = 2.0 * self.fonts.line_height(small);
        if lh2 > r.h + 4.0 {
            small.px = (small.px * (r.h + 4.0) / lh2).max(9.0);
        }
        let lines = self.fonts.wrap(small, s, r.w);
        if lines.len() < 2 {
            // Fits on one line at the smaller size.
            let (one, t) = self.fonts.fit_shrink(small, s, r.w, small.px);
            self.text_in(r, one, &t, color, align);
            return;
        }
        let lh = self.fonts.line_height(small);
        let first = lines[0].trim_end().to_string();
        let rest = s.strip_prefix(first.as_str()).map_or_else(|| lines[1..].join(" "), |x| x.trim_start().to_string());
        let second = self.fonts.fit(small, &rest, r.w);
        let y0 = r.y + (r.h - 2.0 * lh) * 0.5;
        self.text_in(Rect::new(r.x, y0, r.w, lh), small, &first, color, align);
        self.text_in(Rect::new(r.x, y0 + lh, r.w, lh), small, &second, color, align);
    }

    // ---- widgets -------------------------------------------------------------

    /// Dark translucent panel with border, top highlight and corner brackets.
    pub fn panel(&mut self, r: Rect) {
        if let Some(pal) = self.classic {
            self.gradient_v(r, pal.panel_top, pal.panel_bot);
            self.outline(r, 2.0, pal.border_outer);
            self.outline(r.inset(3.0), 1.0, pal.border_inner);
            self.rect(Rect::new(r.x + 2.0, r.y + 2.0, r.w - 4.0, 1.0), pal.accent);
            self.brackets(r.inset(-2.0), 18.0, 2.5, pal.bracket);
            return;
        }
        if self.clean_look() {
            // Phase 265: Clean panel — translucent token panel, rounded,
            // hairline border only (no brackets, no top highlight).
            let ct = crate::clean_tokens::tokens();
            self.rounded_rect(
                r,
                crate::clean_tokens::RADIUS_PANEL,
                crate::clean_tokens::with_alpha(ct.panel, ct.panel_alpha),
            );
            self.rounded_outline(r, crate::clean_tokens::RADIUS_PANEL, 1.0, ct.border);
            return;
        }
        self.gradient_v(r, theme::PANEL_HI, theme::PANEL);
        self.outline(r, 1.0, theme::BORDER);
        self.rect(Rect::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, 1.0), [0.45, 0.55, 0.62, 0.35]);
        self.brackets(r.inset(-3.0), 14.0, 2.0, [0.50, 0.62, 0.70, 0.9]);
    }

    /// Panel with a header strip and a gold title.
    pub fn titled_panel(&mut self, r: Rect, title_text: &str) -> Rect {
        self.panel(r);
        let hdr = Rect::new(r.x + 1.0, r.y + 1.0, r.w - 2.0, 30.0);
        if let Some(pal) = self.classic {
            let chdr = Rect::new(r.x + 2.0, r.y + 2.0, r.w - 4.0, 30.0);
            self.gradient_h(chdr, pal.header_bg, pal.panel_bot);
            self.rect(Rect::new(r.x + 2.0, chdr.bottom(), r.w - 4.0, 1.5), pal.border_outer);
            self.text_in(
                Rect::new(r.x + 14.0, chdr.y, hdr.w - 20.0, chdr.h),
                bold(16.0),
                title_text,
                pal.title_gold,
                Align::Left,
            );
            return Rect::new(r.x + 12.0, chdr.bottom() + 10.0, r.w - 24.0, r.h - chdr.h - 22.0);
        }
        if self.clean_look() {
            // Phase 265: no header strip in Clean; the title sits on the panel.
            self.text_in(
                Rect::new(r.x + 14.0, hdr.y, hdr.w - 20.0, hdr.h),
                bold(crate::clean_tokens::PX_TITLE),
                title_text,
                crate::clean_tokens::TEXT,
                Align::Left,
            );
            return Rect::new(r.x + 12.0, hdr.bottom() + 10.0, r.w - 24.0, r.h - hdr.h - 22.0);
        }
        self.gradient_h(hdr, [0.10, 0.17, 0.21, 0.95], [0.04, 0.06, 0.08, 0.0]);
        self.rect(Rect::new(r.x + 1.0, hdr.bottom(), r.w - 2.0, 1.0), [0.47, 0.86, 0.96, 0.35]);
        self.text_in(
            Rect::new(r.x + 14.0, hdr.y, hdr.w - 20.0, hdr.h),
            bold(16.0),
            title_text,
            theme::GOLD,
            Align::Left,
        );
        Rect::new(r.x + 12.0, hdr.bottom() + 10.0, r.w - 24.0, r.h - hdr.h - 22.0)
    }

    pub fn button(&mut self, r: Rect, label: &str, st: WState) {
        // Phase 175b: button press animation (shrinks toward the press, back in 150 ms).
        let r = match self.press {
            Some((p, inset)) if inset > 0.0 && p == [r.x, r.y, r.w, r.h] => r.inset(inset),
            _ => r,
        };
        if let Some(pal) = self.classic {
            let bg = if st.disabled {
                [0.05, 0.06, 0.07, 0.9]
            } else if st.primary {
                if st.hover { pal.btn_active } else { pal.header_bg }
            } else if st.hover || st.active {
                pal.btn_hover
            } else {
                pal.btn
            };
            let top = [bg[0] * 1.45 + 0.03, bg[1] * 1.45 + 0.03, bg[2] * 1.45 + 0.03, bg[3]];
            self.gradient_v(r, top, bg);
            let border = if st.disabled {
                [0.18, 0.20, 0.22, 1.0]
            } else if st.hover || st.active {
                pal.bracket
            } else {
                pal.border_outer
            };
            self.outline(r, 1.5, border);
            self.outline(r.inset(2.0), 1.0, pal.border_inner);
            if !st.disabled && (st.hover || st.active || st.primary) {
                self.rect(Rect::new(r.x + 3.0, r.y + 2.0, r.w - 6.0, 1.0), pal.accent);
            }
            let color = if st.disabled {
                theme::FAINT
            } else if st.primary {
                pal.title_gold
            } else {
                theme::TEXT
            };
            let px = (r.h * 0.48).clamp(12.0, 22.0);
            // Phase 170 (U-08): shrink the font before shortening the label.
            let (sty, label) = self.fonts.fit_shrink(bold(px), label, r.w - 12.0, 10.0);
            self.pending_inactive = st.disabled;
            self.text_in(r, sty, &label, color, Align::Center);
            return;
        }
        if self.clean_look() {
            // Phase 265: Clean button — raised surface, accent only for
            // the primary action, rounded at the control radius.
            let ct = crate::clean_tokens::tokens();
            let bg = if st.disabled {
                ct.field
            } else if st.primary {
                ct.accent
            } else if st.hover || st.active {
                ct.hover
            } else {
                ct.raised
            };
            self.rounded_rect(r, crate::clean_tokens::RADIUS_CONTROL, bg);
            if !st.primary {
                self.rounded_outline(r, crate::clean_tokens::RADIUS_CONTROL, 1.0, ct.border);
            }
            let color = if st.disabled {
                ct.text_tertiary
            } else if st.primary {
                ct.on_accent
            } else {
                ct.text_primary
            };
            let px = (r.h * 0.48).clamp(12.0, 22.0);
            let (sty, label) = self.fonts.fit_shrink(bold(px), label, r.w - 10.0, 10.0);
            self.pending_inactive = st.disabled;
            self.text_in(r, sty, &label, color, Align::Center);
            return;
        }
        let bg = if st.disabled {
            [0.05, 0.06, 0.07, 0.9]
        } else if st.primary {
            if st.hover { theme::BTN_PRIMARY_HOVER } else { theme::BTN_PRIMARY }
        } else if st.hover || st.active {
            theme::BTN_HOVER
        } else {
            theme::BTN
        };
        let top = [bg[0] * 1.6 + 0.02, bg[1] * 1.6 + 0.02, bg[2] * 1.6 + 0.02, bg[3]];
        self.gradient_v(r, top, bg);
        let border = if st.disabled {
            [0.18, 0.20, 0.22, 1.0]
        } else if st.hover || st.active {
            theme::ACCENT
        } else {
            theme::BORDER
        };
        self.outline(r, 1.0, border);
        if !st.disabled && (st.hover || st.active) {
            self.rect(Rect::new(r.x + 2.0, r.bottom() - 3.0, r.w - 4.0, 1.0), [0.47, 0.86, 0.96, 0.6]);
        }
        let color = if st.disabled { theme::FAINT } else { theme::TEXT };
        let px = (r.h * 0.48).clamp(12.0, 22.0);
        let (sty, label) = self.fonts.fit_shrink(bold(px), label, r.w - 10.0, 10.0);
        self.pending_inactive = st.disabled;
        self.text_in(r, sty, &label, color, Align::Center);
    }

    /// `< VALUE >` selector cycling through `count` values (Phase 170: only for ≤ 3 values;
    /// longer lists use [`Canvas::dropdown`]; the audit counts the rest as
    /// `cycler_over_3`).
    pub fn cycler(&mut self, r: Rect, value: &str, count: usize, st: WState) {
        if let Some(log) = self.log.as_mut() {
            log.cyclers.push((r, count));
        }
        if let Some(pal) = self.classic {
            self.rect(r, if st.hover && !st.disabled { pal.btn_hover } else { pal.btn });
            self.outline(r, 1.5, if st.hover && !st.disabled { pal.bracket } else { pal.border_outer });
            let arrow = if st.disabled { theme::FAINT } else { pal.title_gold };
            let px = (r.h * 0.55).clamp(11.0, 17.0);
            self.pending_inactive = st.disabled;
            self.text_in(Rect::new(r.x + 6.0, r.y, 12.0, r.h), bold(px), "<", arrow, Align::Left);
            self.pending_inactive = st.disabled;
            self.text_in(Rect::new(r.right() - 18.0, r.y, 12.0, r.h), bold(px), ">", arrow, Align::Right);
            let (vs, v) = self.fonts.fit_shrink(body(px), value, r.w - 36.0, 10.0);
            let col = if st.disabled { theme::DIM } else { theme::TEXT };
            self.pending_inactive = st.disabled;
            self.text_in(r, vs, &v, col, Align::Center);
            return;
        }
        self.rect(r, if st.hover && !st.disabled { theme::BTN_HOVER } else { theme::FIELD });
        self.outline(r, 1.0, if st.hover && !st.disabled { theme::ACCENT } else { theme::BORDER });
        let arrow = if st.disabled { theme::FAINT } else { theme::ACCENT };
        let px = (r.h * 0.55).clamp(11.0, 17.0);
        self.pending_inactive = st.disabled;
        self.text_in(Rect::new(r.x + 6.0, r.y, 12.0, r.h), bold(px), "<", arrow, Align::Left);
        self.pending_inactive = st.disabled;
        self.text_in(Rect::new(r.right() - 18.0, r.y, 12.0, r.h), bold(px), ">", arrow, Align::Right);
        let (vs, v) = self.fonts.fit_shrink(body(px), value, r.w - 36.0, 10.0);
        let col = if st.disabled { theme::DIM } else { theme::TEXT };
        self.pending_inactive = st.disabled;
        self.text_in(r, vs, &v, col, Align::Center);
    }

    pub fn checkbox(&mut self, r: Rect, on: bool, st: WState) {
        let b = Rect::new(r.x, r.y + (r.h - 18.0) * 0.5, 18.0, 18.0);
        let (acc, brd) = match self.classic {
            Some(pal) => (pal.accent, if st.hover { pal.bracket } else { pal.border_outer }),
            None => (theme::ACCENT, if st.hover { theme::ACCENT } else { theme::BORDER }),
        };
        self.rect(b, theme::FIELD);
        self.outline(b, 1.0, brd);
        if on {
            self.rect(b.inset(4.0), acc);
        }
        let label = if on { crate::loc::tr("ui.on", "ON") } else { crate::loc::tr("ui.off", "OFF") };
        self.text_in(
            Rect::new(b.right() + 10.0, r.y, 60.0, r.h),
            body(15.0),
            &label,
            if on { theme::TEXT } else { theme::DIM },
            Align::Left,
        );
    }

    /// Single-line text field with caret when focused (Phase 170: drawn by
    /// [`Canvas::text_edit`]; menu fields pass their edit state through `MenuState::field`).
    pub fn text_field(&mut self, r: Rect, text: &str, focused: bool, placeholder: &str, st: WState) {
        let e = focused.then(|| TextEdit::new(text, CharFilter::Text, usize::MAX));
        self.text_edit(r, text, e.as_ref(), placeholder, None, st);
    }

    /// Selection / hover highlight behind a list row.
    pub fn list_row(&mut self, r: Rect, selected: bool, hovered: bool) {
        if let Some(pal) = self.classic {
            if selected {
                self.gradient_h(r, pal.btn_active, pal.panel_bot);
                self.rect(Rect::new(r.x, r.y, 3.0, r.h), pal.bracket);
            } else if hovered {
                self.rect(r, pal.btn_hover);
            }
            return;
        }
        if self.clean_look() {
            // Phase 265: selected and hovered rows share the hover surface;
            // selection also carries the accent bar (not colour alone).
            let ct = crate::clean_tokens::tokens();
            if selected {
                self.rounded_rect(r, crate::clean_tokens::RADIUS_CONTROL, ct.hover);
                self.rect(Rect::new(r.x, r.y + 4.0, 2.0, (r.h - 8.0).max(0.0)), ct.accent);
            } else if hovered {
                self.rounded_rect(
                    r,
                    crate::clean_tokens::RADIUS_CONTROL,
                    crate::clean_tokens::with_alpha(ct.hover, 0.6),
                );
            }
            return;
        }
        if selected {
            self.gradient_h(r, theme::ROW_SEL, theme::ROW_SEL_END);
            self.rect(Rect::new(r.x, r.y, 2.0, r.h), theme::ACCENT);
        } else if hovered {
            self.rect(r, theme::ROW_HOVER);
        }
    }

    /// Small `label` (dim) left of a control area; returns the control rect.
    #[allow(dead_code)]
    pub fn labeled_row(&mut self, r: Rect, label: &str, label_w: f32) -> Rect {
        self.text_in(Rect::new(r.x, r.y, label_w, r.h), bold(14.0), label, theme::DIM, Align::Left);
        Rect::new(r.x + label_w, r.y, r.w - label_w, r.h)
    }
}

// ---------------------------------------------------------------------------
// Phase 92: built-in directory browser (folder picker without a native dialog)
// ---------------------------------------------------------------------------

/// Clicks on a [`DirBrowser`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirBrowserAction {
    /// Open the `i`-th listed sub-folder.
    Open(usize),
    /// Go to the parent folder.
    Up,
    /// Jump to the `i`-th quick place.
    Place(usize),
    /// Scroll the folder list by rows.
    Scroll(i32),
}

/// Texts the browser draws (passed in so callers localize them).
pub struct DirBrowserLabels<'a> {
    pub up: &'a str,
    pub places: &'a str,
    pub empty: &'a str,
    pub prev: &'a str,
    pub more: &'a str,
}

/// A folder picker: the current folder's sub-folders (hidden ones skipped, case-insensitive
/// order), a parent button, quick places (home, Steam libraries, drives) and scrolling.
/// Listing never panics; unreadable folders show their error instead of entries.
#[derive(Debug, Clone)]
pub struct DirBrowser {
    pub cwd: std::path::PathBuf,
    pub entries: Vec<String>,
    pub scroll: usize,
    pub error: Option<String>,
    pub places: Vec<(String, std::path::PathBuf)>,
    /// List rows visible at the last layout (scroll clamping).
    pub visible_rows: std::cell::Cell<usize>,
}

pub const DIR_ROW_H: f32 = 28.0;
const DIR_PLACES_W: f32 = 250.0;

impl DirBrowser {
    /// Opens at `start`, or its nearest existing ancestor (or the first place).
    pub fn new(start: &Path, places: Vec<(String, std::path::PathBuf)>) -> Self {
        let mut b = Self {
            cwd: std::path::PathBuf::new(),
            entries: Vec::new(),
            scroll: 0,
            error: None,
            places,
            visible_rows: std::cell::Cell::new(12),
        };
        let dir = start
            .ancestors()
            .find(|p| !p.as_os_str().is_empty() && p.is_dir())
            .map(Path::to_path_buf)
            .or_else(|| b.places.first().map(|(_, p)| p.clone()))
            .unwrap_or_else(|| std::path::PathBuf::from("/"));
        b.open(&dir);
        b
    }

    pub fn open(&mut self, dir: &Path) {
        self.cwd = dir.to_path_buf();
        self.scroll = 0;
        self.entries.clear();
        self.error = None;
        match std::fs::read_dir(dir) {
            Ok(rd) => {
                let mut v: Vec<String> = rd
                    .flatten()
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| !n.starts_with('.') && !n.starts_with('$'))
                    .collect();
                v.sort_by_key(|n| n.to_lowercase());
                self.entries = v;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    pub fn apply(&mut self, a: DirBrowserAction) {
        match a {
            DirBrowserAction::Open(i) => {
                if let Some(name) = self.entries.get(i).cloned() {
                    let p = self.cwd.join(name);
                    self.open(&p);
                }
            }
            DirBrowserAction::Up => {
                if let Some(p) = self.cwd.parent().map(Path::to_path_buf) {
                    self.open(&p);
                }
            }
            DirBrowserAction::Place(i) => {
                if let Some((_, p)) = self.places.get(i).cloned() {
                    self.open(&p);
                }
            }
            DirBrowserAction::Scroll(d) => self.scroll_by(d),
        }
    }

    pub fn scroll_by(&mut self, d: i32) {
        let max = self.entries.len().saturating_sub(self.visible_rows.get().max(1));
        self.scroll = (self.scroll as i64 + d as i64).clamp(0, max as i64) as usize;
    }

    /// (list panel, places panel) inside `r`.
    fn panels(r: Rect) -> (Rect, Rect) {
        let pw = DIR_PLACES_W.min(r.w * 0.35);
        (Rect::new(r.x, r.y, r.w - pw - 16.0, r.h), Rect::new(r.right() - pw, r.y, pw, r.h))
    }

    /// Clickable areas inside `r` (the whole browser region).
    pub fn widgets(&self, r: Rect) -> Vec<(Rect, DirBrowserAction)> {
        let (list, places) = Self::panels(r);
        let mut out = Vec::new();
        let top = list.y + 40.0;
        out.push((Rect::new(list.x + 10.0, list.y + 6.0, 150.0, 28.0), DirBrowserAction::Up));
        let rows = (((list.bottom() - 40.0) - top) / DIR_ROW_H).floor().max(1.0) as usize;
        self.visible_rows.set(rows);
        for (k, i) in (self.scroll..self.entries.len()).take(rows).enumerate() {
            out.push((
                Rect::new(list.x + 8.0, top + k as f32 * DIR_ROW_H, list.w - 16.0, DIR_ROW_H - 2.0),
                DirBrowserAction::Open(i),
            ));
        }
        let by = list.bottom() - 36.0;
        if self.scroll > 0 {
            out.push((Rect::new(list.x + 8.0, by, 110.0, 28.0), DirBrowserAction::Scroll(-(rows as i32))));
        }
        if self.scroll + rows < self.entries.len() {
            out.push((Rect::new(list.right() - 118.0, by, 110.0, 28.0), DirBrowserAction::Scroll(rows as i32)));
        }
        let mut y = places.y + 40.0;
        for i in 0..self.places.len() {
            if y + DIR_ROW_H > places.bottom() - 6.0 {
                break;
            }
            out.push((Rect::new(places.x + 8.0, y, places.w - 16.0, DIR_ROW_H - 2.0), DirBrowserAction::Place(i)));
            y += DIR_ROW_H;
        }
        out
    }

    pub fn draw(&self, c: &mut Canvas, r: Rect, labels: &DirBrowserLabels) {
        let (list, places) = Self::panels(r);
        c.panel(list);
        c.panel(places);
        let path = self.cwd.display().to_string();
        let path_r = Rect::new(list.x + 172.0, list.y + 6.0, list.w - 182.0, 28.0);
        let shown = c.fonts.fit(bold(14.0), &path, path_r.w);
        c.text_in(path_r, bold(14.0), &shown, theme::ACCENT, Align::Left);
        c.text_in(
            Rect::new(places.x + 12.0, places.y + 6.0, places.w - 24.0, 28.0),
            bold(14.0),
            labels.places,
            theme::DIM,
            Align::Left,
        );
        for (wr, a) in self.widgets(r) {
            let hover = c.is_hover(wr);
            match a {
                DirBrowserAction::Up => c.button(wr, labels.up, WState { hover, ..Default::default() }),
                DirBrowserAction::Scroll(d) => {
                    c.button(wr, if d < 0 { labels.prev } else { labels.more }, WState { hover, ..Default::default() })
                }
                DirBrowserAction::Open(i) => {
                    c.list_row(wr, false, hover);
                    let name = c.fonts.fit(
                        body(15.0),
                        &format!("{}{}", self.entries[i], std::path::MAIN_SEPARATOR),
                        wr.w - 16.0,
                    );
                    c.text_in(
                        Rect::new(wr.x + 8.0, wr.y, wr.w - 16.0, wr.h),
                        body(15.0),
                        &name,
                        theme::TEXT,
                        Align::Left,
                    );
                }
                DirBrowserAction::Place(i) => {
                    let (name, p) = &self.places[i];
                    c.list_row(wr, *p == self.cwd, hover);
                    let t = c.fonts.fit(body(14.0), name, wr.w - 16.0);
                    c.text_in(Rect::new(wr.x + 8.0, wr.y, wr.w - 16.0, wr.h), body(14.0), &t, theme::TEXT, Align::Left);
                }
            }
        }
        if let Some(ref e) = self.error {
            let t = c.fonts.fit(body(15.0), e, list.w - 24.0);
            c.text_in(
                Rect::new(list.x + 12.0, list.y + 44.0, list.w - 24.0, 26.0),
                body(15.0),
                &t,
                theme::bad(),
                Align::Left,
            );
        } else if self.entries.is_empty() {
            c.text_in(
                Rect::new(list.x + 12.0, list.y + 44.0, list.w - 24.0, 26.0),
                body(15.0),
                labels.empty,
                theme::DIM,
                Align::Left,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Screen frame (header / content / footer) shared by every sub-screen
// ---------------------------------------------------------------------------

pub const HEADER_H: f32 = 66.0;
pub const FOOTER_H: f32 = 64.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub header: Rect,
    pub content: Rect,
    pub footer: Rect,
}

impl Frame {
    pub fn new(w: f32, h: f32) -> Self {
        let cw = (w - 48.0).clamp(200.0, 1500.0);
        let cx = ((w - cw) * 0.5).round();
        Self {
            header: Rect::new(0.0, 0.0, w, HEADER_H),
            content: Rect::new(cx, HEADER_H + 16.0, cw, (h - HEADER_H - FOOTER_H - 30.0).max(100.0)),
            footer: Rect::new(0.0, h - FOOTER_H, w, FOOTER_H),
        }
    }

    /// Footer button slot: `i`-th from the left (`right = false`) or right edge.
    pub fn footer_button(&self, i: usize, right: bool, width: f32) -> Rect {
        let y = self.footer.y + (FOOTER_H - 40.0) * 0.5;
        let step = width + 12.0;
        if right {
            Rect::new(self.content.right() - width - i as f32 * step, y, width, 40.0)
        } else {
            Rect::new(self.content.x + i as f32 * step, y, width, 40.0)
        }
    }
}

impl Canvas<'_> {
    /// Full-window FA backdrop: the menu background art (darkened) plus vignette.
    pub fn backdrop(&mut self, dim: f32) {
        let full = Rect::new(0.0, 0.0, self.w, self.h);
        if let Some(pal) = self.classic {
            let shade = [dim * 0.96, dim * 1.0, dim * 1.08, 1.0];
            if !self.image_cover("bg_classic", full, shade) && !self.image_cover("bg", full, shade) {
                self.gradient_v(full, pal.panel_top, [0.01, 0.015, 0.025, 1.0]);
            }
            let edge = [0.0, 0.0, 0.0, 0.78];
            let clear = [0.0, 0.0, 0.0, 0.0];
            let vw = (self.w * 0.20).min(280.0);
            self.gradient_h(Rect::new(0.0, 0.0, vw, self.h), edge, clear);
            self.gradient_h(Rect::new(self.w - vw, 0.0, vw, self.h), clear, edge);
            self.gradient_v(Rect::new(0.0, self.h - 160.0, self.w, 160.0), clear, [0.0, 0.0, 0.0, 0.65]);
            return;
        }
        let shade = [dim, dim * 1.04, dim * 1.1, 1.0];
        if !self.image_cover("bg", full, shade) {
            self.gradient_v(full, [0.04, 0.06, 0.09, 1.0], [0.01, 0.012, 0.02, 1.0]);
        }
        let edge = [0.0, 0.0, 0.0, 0.75];
        let clear = [0.0, 0.0, 0.0, 0.0];
        let vw = (self.w * 0.18).min(260.0);
        self.gradient_h(Rect::new(0.0, 0.0, vw, self.h), edge, clear);
        self.gradient_h(Rect::new(self.w - vw, 0.0, vw, self.h), clear, edge);
        self.gradient_v(Rect::new(0.0, self.h - 160.0, self.w, 160.0), clear, [0.0, 0.0, 0.0, 0.6]);
    }

    /// Sub-screen chrome: header strip with title / subtitle and the footer bar.
    pub fn chrome(&mut self, f: &Frame, title_text: &str, subtitle: &str) {
        if let Some(pal) = self.classic {
            let full = Rect::new(0.0, 0.0, self.w, self.h);
            let shade = [0.46, 0.48, 0.52, 1.0];
            if !self.image_cover("bg_classic_sub", full, shade)
                && !self.image_cover("bg_classic", full, shade)
                && !self.image_cover("bg", full, shade)
            {
                self.gradient_v(full, pal.panel_top, pal.panel_bot);
            }
            self.gradient_v(f.header, pal.header_bg, pal.panel_bot);
            self.rect(Rect::new(0.0, f.header.bottom() - 3.0, self.w, 2.0), pal.border_outer);
            self.rect(Rect::new(0.0, f.header.bottom() - 1.0, self.w, 1.0), pal.border_inner);
            let tx = f.content.x;
            self.rect(Rect::new(tx, 16.0, 5.0, 34.0), pal.bracket);
            self.chrome_titles(f, title_text, subtitle, pal.title_gold, pal.accent);
            self.gradient_v(f.footer, pal.panel_top, pal.panel_bot);
            self.rect(Rect::new(0.0, f.footer.y, self.w, 2.0), pal.border_outer);
            return;
        }
        self.backdrop(0.42);
        if self.clean_look() {
            // Phase 265: flat token header and footer, hairline only.
            let ct = crate::clean_tokens::tokens();
            self.rect(f.header, crate::clean_tokens::with_alpha(ct.panel, 0.95));
            self.rect(Rect::new(0.0, f.header.bottom() - 1.0, self.w, 1.0), ct.border);
            let tx = f.content.x;
            self.rect(Rect::new(tx, 18.0, 4.0, 30.0), ct.accent);
            self.chrome_titles(f, title_text, subtitle, ct.text_primary, ct.text_secondary);
            self.rect(f.footer, crate::clean_tokens::with_alpha(ct.panel, 0.95));
            self.rect(Rect::new(0.0, f.footer.y, self.w, 1.0), ct.border);
            return;
        }
        self.gradient_v(f.header, [0.02, 0.03, 0.04, 0.96], [0.04, 0.06, 0.08, 0.92]);
        self.rect(Rect::new(0.0, f.header.bottom() - 2.0, self.w, 1.0), [0.47, 0.86, 0.96, 0.55]);
        self.gradient_v(
            Rect::new(0.0, f.header.bottom() - 1.0, self.w, 8.0),
            [0.47, 0.86, 0.96, 0.18],
            [0.47, 0.86, 0.96, 0.0],
        );
        let tx = f.content.x;
        self.rect(Rect::new(tx, 18.0, 4.0, 30.0), theme::ACCENT);
        self.chrome_titles(f, title_text, subtitle, theme::TEXT, theme::DIM);
        self.gradient_v(f.footer, [0.03, 0.04, 0.05, 0.90], [0.01, 0.015, 0.02, 0.97]);
        self.rect(Rect::new(0.0, f.footer.y, self.w, 1.0), [0.27, 0.34, 0.40, 1.0]);
    }

    /// Phase 170 (U-10 / U-24): the header title and subtitle share the header width; each
    /// shrinks its font (to 22 / 11 px) before it is shortened.
    fn chrome_titles(&mut self, f: &Frame, title_text: &str, subtitle: &str, tcol: [f32; 4], scol: [f32; 4]) {
        // Phase 111: with a pad as the last input the button prompts take the subtitle's
        // place at the right of the header.
        let pad = crate::pad_input::pad_active();
        let subtitle = if pad { "" } else { subtitle };
        let mut tx = f.content.x + 16.0;
        let mut max_title =
            if subtitle.is_empty() && !pad { f.content.w - 16.0 } else { (f.content.w * 0.6).min(900.0) };
        // Phase 169: the breadcrumb trail (`PLAY › `) in front of the title. It only takes
        // room the title and the subtitle leave free (at most a third of the title's room)
        // and is left out rather than shortened.
        if let Some(crumb) = self.crumb.clone().filter(|c| !c.is_empty()) {
            let st = bold(17.0);
            let tw = self.measure(title(34.0), title_text);
            let sub_w = if subtitle.is_empty() { 0.0 } else { self.measure(body(15.0), subtitle) + 24.0 };
            let free = (f.content.right() - tx - tw - sub_w).min(max_title - tw) - 10.0;
            let room = (max_title * 0.34).min(free);
            let (cst, ct) = self.fonts.fit_shrink(st, &crumb, room.max(1.0), 12.0);
            let cw = self.measure(cst, &ct);
            if ct == crumb && cw <= room {
                // Each level is its own label (the audit then matches it against its loc
                // string), the `›` separators are drawn between them.
                let mut x = tx;
                for (i, part) in crumb.trim_end_matches(" ›").split(" › ").enumerate() {
                    if i > 0 {
                        x += self.measure(cst, " ");
                    }
                    let pw = self.measure(cst, part);
                    self.text_in(Rect::new(x, 8.0, pw + 2.0, 50.0), cst, part, scol, Align::Left);
                    x += pw + self.measure(cst, " ");
                    let sw = self.measure(cst, "›");
                    self.text_in(Rect::new(x, 8.0, sw + 2.0, 50.0), cst, "›", scol, Align::Left);
                    x += sw;
                }
                tx += cw + 10.0;
                max_title = (max_title - cw - 10.0).max(80.0);
            }
        }
        let (tst, tt) = self.fonts.fit_shrink(title(34.0), title_text, max_title, 22.0);
        let tw = self.measure(tst, &tt);
        self.text_in(Rect::new(tx, 8.0, max_title, 50.0), tst, &tt, tcol, Align::Left);
        if !subtitle.is_empty() {
            let sx = tx + tw + 24.0;
            let r = Rect::new(sx, 8.0, (f.content.right() - sx).max(40.0), 50.0);
            let (sst, ss) = self.fonts.fit_shrink(body(15.0), subtitle, r.w, 11.0);
            self.text_in(r, sst, &ss, scol, Align::Right);
        }
    }

    /// One-line status text in the footer, centered between the footer buttons.
    pub fn footer_status(&mut self, f: &Frame, text: &str, color: [f32; 4]) {
        self.footer_status_between(f, 190.0, 230.0, text, color);
    }

    /// Phase 176: the footer status between `left` px of left buttons and `right` px of
    /// right buttons; a long status shrinks before it is shortened.
    pub fn footer_status_between(&mut self, f: &Frame, left: f32, right: f32, text: &str, color: [f32; 4]) {
        let r = Rect::new(f.content.x + left, f.footer.y, (f.content.w - left - right).max(50.0), f.footer.h);
        let (st, t) = self.fonts.fit_shrink(body(15.0), text, r.w, 12.0);
        self.text_in(r, st, &t, color, Align::Center);
    }

    /// Full-screen "loading" overlay.
    #[allow(dead_code)]
    pub fn loading_overlay(&mut self, headline: &str, detail: &str) {
        self.rect(Rect::new(0.0, 0.0, self.w, self.h), [0.0, 0.0, 0.0, 0.72]);
        let r = Rect::new(self.w * 0.5 - 260.0, self.h * 0.5 - 70.0, 520.0, 140.0);
        self.panel(r);
        self.text_in(Rect::new(r.x, r.y + 18.0, r.w, 50.0), title(34.0), headline, theme::ACCENT, Align::Center);
        self.text_in(Rect::new(r.x, r.y + 80.0, r.w, 30.0), body(15.0), detail, theme::DIM, Align::Center);
    }
}

// ---------------------------------------------------------------------------
// Renderer
// ---------------------------------------------------------------------------

pub(crate) const UI_SHADER: &str = r#"
struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};
@vertex
fn vs_main(@location(0) pos: vec2<f32>, @location(1) uv: vec2<f32>, @location(2) color: vec4<f32>) -> VOut {
    var o: VOut;
    o.pos = vec4<f32>(pos, 0.0, 1.0);
    o.uv = uv;
    o.color = color;
    return o;
}
@group(0) @binding(0) var t_img: texture_2d<f32>;
@group(0) @binding(1) var s_img: sampler;
@fragment
fn fs_main(i: VOut) -> @location(0) vec4<f32> {
    return textureSample(t_img, s_img, i.uv) * i.color;
}
"#;

pub struct UiRenderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    atlas: wgpu::BindGroup,
    images: HashMap<String, wgpu::BindGroup>,
    /// Phase 170: the fallback glyph cache texture and the generation it holds.
    glyphs: Option<(wgpu::Texture, wgpu::BindGroup, u64)>,
}

impl UiRenderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat, fonts: &Fonts) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui_shader"),
            source: wgpu::ShaderSource::Wgsl(UI_SHADER.into()),
        });
        let tex_entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ui_bgl"),
            entries: &[
                tex_entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                tex_entry(1, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui_pl"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let vlayout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<HudVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4],
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui_pipeline"),
            layout: Some(&pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[vlayout],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ui_sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let atlas = Self::bind_image(device, queue, &layout, &sampler, &fonts.atlas);
        Self { pipeline, layout, sampler, atlas, images: HashMap::new(), glyphs: None }
    }

    /// Phase 170: uploads the fallback glyph cache when it changed since the last frame.
    fn sync_glyphs(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, fonts: &Fonts) {
        let have = self.glyphs.as_ref().map(|g| g.2);
        let Some(Some((pixels, gen_))) =
            fonts.with_glyph_cache(|img, g| (have != Some(g)).then(|| (img.pixels.clone(), g)))
        else {
            return;
        };
        let n = glyphs::CACHE_SIZE;
        let size = wgpu::Extent3d { width: n, height: n, depth_or_array_layers: 1 };
        if self.glyphs.is_none() {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ui_glyph_cache"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ui_glyph_bg"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            self.glyphs = Some((tex, bg, u64::MAX));
        }
        if let Some((tex, _, g)) = self.glyphs.as_mut() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &pixels,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4 * n), rows_per_image: Some(n) },
                size,
            );
            *g = gen_;
        }
    }

    fn bind_image(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        img: &RgbaImage,
    ) -> wgpu::BindGroup {
        let size = wgpu::Extent3d { width: img.width.max(1), height: img.height.max(1), depth_or_array_layers: 1 };
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui_tex"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &img.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * size.width),
                rows_per_image: Some(size.height),
            },
            size,
        );
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui_bg"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
            ],
        })
    }

    /// Drops a cached image texture (call when a store image under `name` changes).
    #[allow(dead_code)]
    pub fn forget(&mut self, name: &str) {
        self.images.remove(name);
    }

    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        canvas: &Canvas,
        clear: [f64; 3],
    ) {
        self.draw_with_load(
            device,
            queue,
            target,
            canvas,
            wgpu::LoadOp::Clear(wgpu::Color { r: clear[0], g: clear[1], b: clear[2], a: 1.0 }),
        );
    }

    /// Draws `canvas` composited on top of an already-rendered target (preserving its contents).
    pub fn draw_overlay(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        canvas: &Canvas,
    ) {
        self.draw_with_load(device, queue, target, canvas, wgpu::LoadOp::Load);
    }

    fn draw_with_load(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        canvas: &Canvas,
        load: wgpu::LoadOp<wgpu::Color>,
    ) {
        if canvas.batches.iter().any(|b| b.tex == Tex::Glyphs) {
            self.sync_glyphs(device, queue, canvas.fonts);
        }
        for b in &canvas.batches {
            if let Tex::Image(name) = &b.tex
                && !self.images.contains_key(name)
                && let Some(img) = canvas.images.get(name)
            {
                let bg = Self::bind_image(device, queue, &self.layout, &self.sampler, img);
                self.images.insert(name.clone(), bg);
            }
        }
        let mut verts: Vec<HudVertex> = Vec::new();
        let mut idx: Vec<u32> = Vec::new();
        let mut ranges = Vec::with_capacity(canvas.batches.len());
        for b in &canvas.batches {
            let base = verts.len() as u32;
            let start = idx.len() as u32;
            verts.extend_from_slice(&b.verts);
            idx.extend(b.idx.iter().map(|i| i + base));
            ranges.push((start, idx.len() as u32));
        }
        let buffers = (!idx.is_empty()).then(|| {
            (
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("ui_vb"),
                    contents: bytemuck::cast_slice(&verts),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("ui_ib"),
                    contents: bytemuck::cast_slice(&idx),
                    usage: wgpu::BufferUsages::INDEX,
                }),
            )
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("ui_enc") });
        {
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("ui_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            if let Some((vb, ib)) = &buffers {
                rp.set_pipeline(&self.pipeline);
                rp.set_vertex_buffer(0, vb.slice(..));
                rp.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                for (b, (s, e)) in canvas.batches.iter().zip(ranges) {
                    let group = match &b.tex {
                        Tex::Atlas => &self.atlas,
                        Tex::Glyphs => match &self.glyphs {
                            Some((_, g, _)) => g,
                            None => continue,
                        },
                        Tex::Image(name) => match self.images.get(name) {
                            Some(g) => g,
                            None => continue,
                        },
                    };
                    if e > s {
                        rp.set_bind_group(0, group, &[]);
                        rp.draw_indexed(s..e, 0, 0..1);
                    }
                }
            }
        }
        queue.submit(Some(enc.finish()));
    }
}

pub const CLEAR: [f64; 3] = [0.008, 0.011, 0.016];

fn mix4(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5, (a[2] + b[2]) * 0.5, (a[3] + b[3]) * 0.5]
}

/// Mean colour of an sRGB image in linear units (sampled on a coarse grid).
fn image_mean(img: &RgbaImage) -> [f32; 4] {
    let (w, h) = (img.width as usize, img.height as usize);
    if w == 0 || h == 0 || img.pixels.len() < w * h * 4 {
        return [0.0; 4];
    }
    let step = ((w * h) / 4096).max(1);
    let (mut acc, mut n) = ([0.0f32; 4], 0.0f32);
    for i in (0..w * h).step_by(step) {
        let p = &img.pixels[i * 4..i * 4 + 4];
        for c in 0..3 {
            acc[c] += srgb_to_linear(p[c]);
        }
        acc[3] += f32::from(p[3]) / 255.0;
        n += 1.0;
    }
    acc.map(|v| v / n)
}

/// sRGB byte to linear (the UI textures are sampled as `Rgba8UnormSrgb`).
pub fn srgb_to_linear(v: u8) -> f32 {
    let c = f32::from(v) / 255.0;
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// Linear to an sRGB byte (the render target is `Rgba8UnormSrgb`).
pub fn linear_to_srgb(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

/// Renders a canvas offscreen and writes it as a lossless RGBA PNG (Phase 168, H-35: review
/// snapshots are never colour-reduced; see `farust snapshot-archive` for archive copies);
/// returns the adapter description.
pub fn render_png(
    width: u32,
    height: u32,
    out: &Path,
    fonts: &Fonts,
    images: &ImageStore,
    build: impl FnOnce(&mut Canvas),
) -> Result<String, String> {
    let (img, adapter) = render_rgba(width, height, fonts, images, build)?;
    save_png(&img, out)?;
    Ok(adapter)
}

/// Renders a canvas offscreen into an RGBA image (Phase 168: also the menu F9 screenshot);
/// returns it with the adapter description.
pub fn render_rgba(
    width: u32,
    height: u32,
    fonts: &Fonts,
    images: &ImageStore,
    build: impl FnOnce(&mut Canvas),
) -> Result<(RgbaImage, String), String> {
    let instance = crate::gpu_ctx::instance();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
    }))
    .ok_or_else(|| "no GPU adapter for UI snapshot".to_string())?;
    let info = adapter.get_info();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
        .map_err(|e| format!("failed to request GPU device: {e}"))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let extent = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ui_snap"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let mut r = UiRenderer::new(&device, &queue, format, fonts);
    // Phase 90: snapshots honour the UI scale like the window does.
    let scale = crate::settings::ui_scale_for(width, height);
    let mut canvas = Canvas::new_scaled(width as f32, height as f32, scale, fonts, images, None);
    build(&mut canvas);
    r.draw(&device, &queue, &view, &canvas, CLEAR);

    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let bpr = width * 4;
    let padded = bpr.div_ceil(align) * align;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("ui_readback"),
        size: u64::from(padded) * u64::from(height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(height),
            },
        },
        extent,
    );
    queue.submit(Some(enc.finish()));
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    device.poll(wgpu::Maintain::Wait);
    rx.recv()
        .map_err(|e| format!("readback channel failed: {e}"))?
        .map_err(|e| format!("GPU buffer map failed: {e}"))?;
    let mapped = slice.get_mapped_range();
    let mut pixels = Vec::with_capacity((bpr * height) as usize);
    for row in 0..height as usize {
        let s = row * padded as usize;
        pixels.extend_from_slice(&mapped[s..s + bpr as usize]);
    }
    drop(mapped);
    buf.unmap();
    Ok((RgbaImage { width, height, pixels }, format!("{} ({:?})", info.name, info.backend)))
}

pub fn save_png(img: &RgbaImage, out: &Path) -> Result<(), String> {
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let file = File::create(out).map_err(|e| format!("failed to create {}: {e}", out.display()))?;
    let mut enc = png::Encoder::new(BufWriter::new(file), img.width, img.height);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut w| w.write_image_data(&img.pixels)).map_err(|e| format!("png write error: {e}"))
}

// ---------------------------------------------------------------------------
// Window
// ---------------------------------------------------------------------------

pub struct WindowGpu {
    pub window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub config: wgpu::SurfaceConfiguration,
    renderer: UiRenderer,
    pub adapter_name: String,
}

impl WindowGpu {
    /// Opens a window honoring the active settings (fullscreen, vsync).
    pub fn create(event_loop: &ActiveEventLoop, title: &str, size: (u32, u32), fonts: &Fonts) -> Result<Self, String> {
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(PhysicalSize::new(size.0, size.1))
            .with_min_inner_size(PhysicalSize::new(800u32, 600u32));
        let attrs = crate::branding::apply_window_attrs(crate::settings::apply_window_attrs(attrs));
        let window = Arc::new(event_loop.create_window(attrs).map_err(|e| format!("failed to create window: {e}"))?);
        let instance = crate::gpu_ctx::instance();
        let surface =
            instance.create_surface(window.clone()).map_err(|e| format!("failed to create wgpu surface: {e}"))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .or_else(|| {
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(&surface),
                force_fallback_adapter: true,
            }))
        })
        .ok_or_else(|| "no compatible GPU adapter for the menu window".to_string())?;
        let info = adapter.get_info();
        let adapter_name = format!("{} ({:?})", info.name, info.backend);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None))
            .map_err(|e| format!("failed to request GPU device: {e}"))?;
        let caps = surface.get_capabilities(&adapter);
        let format = caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]);
        let inner = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: inner.width.max(1),
            height: inner.height.max(1),
            present_mode: crate::settings::present_mode(),
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);
        let renderer = UiRenderer::new(&device, &queue, format, fonts);
        Ok(Self { window, surface, device, queue, config, renderer, adapter_name })
    }

    pub fn wait_idle(&self) {
        self.device.poll(wgpu::Maintain::Wait);
    }

    pub fn size(&self) -> (f32, f32) {
        (self.config.width as f32, self.config.height as f32)
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w > 0 && h > 0 {
            self.config.width = w;
            self.config.height = h;
            self.surface.configure(&self.device, &self.config);
        }
    }

    /// Phase 92: re-uploads the glyph atlas (fonts of a newly picked game folder) and drops
    /// cached image textures.
    pub fn reload_fonts(&mut self, fonts: &Fonts) {
        self.renderer = UiRenderer::new(&self.device, &self.queue, self.config.format, fonts);
    }

    /// Applies vsync changes from the active settings.
    pub fn reconfigure(&mut self) {
        self.config.present_mode = crate::settings::present_mode();
        self.surface.configure(&self.device, &self.config);
    }

    pub fn render(&mut self, canvas: &Canvas) {
        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(_) => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.renderer.draw(&self.device, &self.queue, &view, canvas, CLEAR);
        frame.present();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_prefers_topmost_widget() {
        let ws = [(Rect::new(0.0, 0.0, 100.0, 100.0), 1), (Rect::new(10.0, 10.0, 20.0, 20.0), 2)];
        assert_eq!(hit_test(&ws, 15.0, 15.0), Some(2));
        assert_eq!(hit_test(&ws, 50.0, 50.0), Some(1));
        assert_eq!(hit_test(&ws, 150.0, 50.0), None);
    }

    #[test]
    fn canvas_batches_by_texture_in_paint_order() {
        let fonts = Fonts::fallback();
        let mut store = ImageStore::default();
        store.insert("img", RgbaImage { width: 1, height: 1, pixels: vec![255; 4] });
        let mut c = Canvas::new(800.0, 600.0, &fonts, &store, Some((5.0, 5.0)));
        c.rect(Rect::new(0.0, 0.0, 10.0, 10.0), theme::TEXT);
        c.text(0.0, 0.0, body(14.0), "HI", theme::TEXT);
        assert!(c.image("img", Rect::new(0.0, 0.0, 4.0, 4.0), theme::TEXT));
        assert!(!c.image("missing", Rect::new(0.0, 0.0, 4.0, 4.0), theme::TEXT));
        c.button(
            Rect::new(0.0, 0.0, 100.0, 30.0),
            "OK",
            WState { hover: c.is_hover(Rect::new(0.0, 0.0, 10.0, 10.0)), ..Default::default() },
        );
        let kinds: Vec<_> = c.batches.iter().map(|b| b.tex.clone()).collect();
        assert_eq!(kinds, vec![Tex::Atlas, Tex::Image("img".into()), Tex::Atlas]);
        assert!(
            c.batches
                .iter()
                .all(|b| b.idx.len() % 6 == 0 && b.verts.iter().all(|v| v.pos.iter().all(|p| p.is_finite())))
        );
        assert_eq!(fonts.measure(body(14.0), "ABC"), 3.0 * 4.0 * 2.0);
    }

    #[test]
    fn noto_draws_without_the_fa_install() {
        let t0 = std::time::Instant::now();
        let nowhere = Path::new("/nonexistent");
        for want in crate::settings::UiFont::ALL {
            let f = Fonts::load_with(nowhere, want);
            assert_eq!((f.family(), f.requested()), (FontFamily::Noto, want), "no install: Noto for {want:?}");
            assert!(!f.faces.is_empty());
        }
        let f = Fonts::load_with(nowhere, crate::settings::UiFont::Noto);
        let used = (0..f.atlas.height as usize)
            .rev()
            .find(|y| {
                (0..f.atlas.width as usize).any(|x| f.atlas.pixels[(y * f.atlas.width as usize + x) * 4 + 3] != 0)
            })
            .unwrap_or(0);
        eprintln!("noto atlas {}x{} ({used} rows used) in {:?}", f.atlas.width, f.atlas.height, t0.elapsed());
        assert!(f.atlas.width <= 2048 && f.atlas.height <= 4096, "{}x{}", f.atlas.width, f.atlas.height);
        // Every face draws Latin, German, Polish, Czech and Russian letters itself.
        for st in [body(13.0), bold(13.0), title(34.0)] {
            assert!(f.missing_glyphs(st, "Größe ŁÓDŹ Příliš Шрифт €").is_empty());
            let face = f.face(st.font, st.px).expect("face");
            assert!("AäłřЖ€".chars().all(|c| face.has(c)), "{st:?}");
        }
        // Tabular figures: the economy bar's numbers line up.
        let w0 = f.measure(body(14.0), "0");
        assert!("123456789".chars().all(|c| (f.measure(body(14.0), &c.to_string()) - w0).abs() < 1e-3));
        // The layout line box (cap height as before, baseline at 0.905 em).
        assert!((f.line_height(body(13.0)) - 13.0 * (0.905 + 0.212)).abs() < 0.01);
        // Bold is heavier and a little wider; CJK still comes from the fallback subset.
        assert!(f.measure(bold(14.0), "Interface") > f.measure(body(14.0), "Interface"));
        assert!(f.missing_glyphs(body(14.0), "设置 설정").is_empty());
    }
}

/// Phase 90: shared checks for the UI-scale layout sweeps (menu and HUD tests).
#[cfg(test)]
pub mod layout_check {
    use crate::settings::UiScale;

    /// Window sizes every layout is checked at.
    pub const RESOLUTIONS: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];
    /// UI scale settings checked at every resolution.
    pub const SCALES: [UiScale; 6] = [
        UiScale::Auto,
        UiScale::Percent(75),
        UiScale::Percent(100),
        UiScale::Percent(125),
        UiScale::Percent(150),
        UiScale::Percent(200),
    ];
    /// Smallest side of any clickable target, in physical pixels.
    pub const MIN_HIT_PX: f32 = 14.0;

    /// `[x, y, w, h]` lies inside a `w`×`h` canvas (half a pixel of slack).
    pub fn inside(r: [f32; 4], w: f32, h: f32) -> bool {
        r[0] >= -0.5 && r[1] >= -0.5 && r[0] + r[2] <= w + 0.5 && r[1] + r[3] <= h + 0.5
    }

    /// Overlap of more than a pixel in both directions.
    pub fn overlap(a: [f32; 4], b: [f32; 4]) -> bool {
        let ix = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
        let iy = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
        ix > 1.0 && iy > 1.0
    }

    /// Every problem of a list of named rects: off-canvas, too small (`targets` only, at
    /// `scale`) and pairwise overlaps.
    pub fn problems(rects: &[(String, [f32; 4])], w: f32, h: f32, scale: f32, targets: bool) -> Vec<String> {
        let mut out = Vec::new();
        for (n, r) in rects {
            if !inside(*r, w, h) {
                out.push(format!("{n} {r:?} off the {w:.0}x{h:.0} canvas"));
            }
            if targets && r[2].min(r[3]) * scale < MIN_HIT_PX {
                out.push(format!("{n} {r:?} smaller than {MIN_HIT_PX}px at scale {scale}"));
            }
        }
        // A target nested completely inside another (a toggle inside its list row) is a
        // deliberate priority target, not a collision.
        let contains = |o: [f32; 4], i: [f32; 4]| {
            i[0] >= o[0] - 0.5
                && i[1] >= o[1] - 0.5
                && i[0] + i[2] <= o[0] + o[2] + 0.5
                && i[1] + i[3] <= o[1] + o[3] + 0.5
        };
        for (i, (na, a)) in rects.iter().enumerate() {
            for (nb, b) in &rects[i + 1..] {
                if overlap(*a, *b) && !contains(*a, *b) && !contains(*b, *a) {
                    out.push(format!("{na} {a:?} overlaps {nb} {b:?}"));
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod phase168_tests {
    use super::*;

    fn grid() -> Vec<(Rect, u8)> {
        // Two rows of two buttons, listed out of reading order, plus a duplicate action.
        vec![
            (Rect::new(200.0, 100.0, 80.0, 30.0), 2),
            (Rect::new(10.0, 100.0, 80.0, 30.0), 1),
            (Rect::new(10.0, 200.0, 80.0, 30.0), 3),
            (Rect::new(200.0, 200.0, 80.0, 30.0), 4),
            (Rect::new(200.0, 203.0, 80.0, 30.0), 4),
        ]
    }

    #[test]
    fn tab_walks_reading_order_and_wraps() {
        let w = grid();
        let mut f = Focus::default();
        let mut seen = Vec::new();
        for _ in 0..5 {
            seen.push(f.apply(&w, FocusMove::Next).unwrap().1);
        }
        assert_eq!(seen, vec![1, 2, 3, 4, 1]);
        assert_eq!(f.apply(&w, FocusMove::Prev).unwrap().1, 4);
        f.clear();
        assert_eq!(f.apply(&w, FocusMove::Prev).unwrap().1, 4);
        assert_eq!(focus_step::<u8>(&[], None, FocusMove::Next), None);
    }

    #[test]
    fn arrows_move_to_the_nearest_widget_and_stop_at_edges() {
        let w = grid();
        assert_eq!(focus_step(&w, Some(1), FocusMove::Right), Some(2));
        assert_eq!(focus_step(&w, Some(1), FocusMove::Down), Some(3));
        assert_eq!(focus_step(&w, Some(4), FocusMove::Up), Some(2));
        assert_eq!(focus_step(&w, Some(4), FocusMove::Left), Some(3));
        assert_eq!(focus_step(&w, Some(1), FocusMove::Up), Some(1), "edge: stays");
        assert_eq!(focus_step(&w, None, FocusMove::Down), Some(1), "arrows start at the first widget");
        // A focused action that vanished (relayout) restarts the chain.
        assert_eq!(focus_step(&w, Some(9), FocusMove::Next), Some(1));
    }

    #[test]
    fn fit_path_keeps_the_end_of_a_path() {
        let fonts = Fonts::fallback();
        let st = body(14.0);
        let path = "/home/player/.local/share/Steam/steamapps/common/Supreme Commander Forged Alliance";
        let w = fonts.measure(st, path) * 0.6;
        let out = fonts.fit_path(st, path, w);
        assert!(out.starts_with("...") && out.ends_with("Forged Alliance"), "{out}");
        assert!(fonts.measure(st, &out) <= w);
        assert_eq!(fonts.fit_path(st, path, 1.0e6), path);
    }

    #[test]
    fn auditing_canvas_records_text_boxes_backgrounds_and_truncation() {
        let fonts = Fonts::fallback();
        let images = ImageStore::default();
        let mut c = Canvas::new(400.0, 200.0, &fonts, &images, None);
        c.start_log();
        c.rect(Rect::new(0.0, 0.0, 400.0, 200.0), [0.0, 0.0, 0.0, 1.0]);
        c.button(Rect::new(10.0, 10.0, 60.0, 30.0), "A VERY LONG BUTTON LABEL", WState::default());
        c.text(10.0, 100.0, body(14.0), "plain", [1.0; 4]);
        c.focus_ring(Rect::new(10.0, 10.0, 60.0, 30.0));
        let log = c.take_log();
        let button = &log.texts[0];
        assert!(button.text.ends_with("..."), "{}", button.text);
        assert_eq!(button.truncated_from.as_deref(), Some("A VERY LONG BUTTON LABEL"));
        assert_eq!(button.bounds, Some(Rect::new(10.0, 10.0, 60.0, 30.0)));
        let plain = &log.texts[1];
        assert_eq!((plain.text.as_str(), plain.bounds, plain.truncated_from.clone()), ("plain", None, None));
        assert_eq!(plain.background, [0.0, 0.0, 0.0, 1.0]);
        assert!(contrast_ratio(plain.color, plain.background) > 20.0);
        assert!(contrast_ratio([0.02, 0.02, 0.02, 1.0], [0.0, 0.0, 0.0, 1.0]) < 2.0);
        // Logging off: nothing recorded, no fit notes.
        assert!(c.log.is_none() && fonts.fitted_from(&button.text).is_none());
        assert_eq!(linear_to_srgb(srgb_to_linear(200)), 200);
    }
}
