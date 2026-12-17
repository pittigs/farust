//! Phase 170: per-character font fallback.
//!
//! Neither the interface fonts (Noto Sans, or the FA install's Arial) nor the 3x5 HUD glyph
//! font has CJK or Arabic glyphs (U-26: cn / tw / kr menus drew `???`). Every character the
//! primary font lacks is drawn from a fallback font instead, in this order:
//!
//! 1. a TrueType CJK font found on the system (window builds only, see
//!    [`enable_system_fallback`]; the audit and tests never use it),
//! 2. the bundled Noto Sans subset: Latin Extended-A / B and Greek (Polish and Czech letters
//!    the 3x5 font lacks),
//! 3. the bundled Noto Sans CJK SC subset (`assets/fonts/`, SIL OFL 1.1): every character of
//!    the loc tables plus Latin, Greek, Cyrillic, CJK punctuation, fullwidth forms and
//!    Hangul jamo,
//! 4. the bundled Noto Sans Arabic subset (letters and Presentation Forms-B, see
//!    [`super::bidi`]).
//!
//! Fallback glyphs are rasterised on first use into one 1024x1024 cache texture
//! ([`Tex::Glyphs`](super::Tex::Glyphs)); the renderers re-upload it when its generation
//! changes.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::dds_decode::RgbaImage;
use crate::ttf::{AtlasGlyph, Font};

const LATIN_TTF: &[u8] = include_bytes!("../../assets/fonts/NotoSans-UI-subset.ttf");
/// The interface title and bold faces of `ui_font=noto` (same characters as [`LATIN_TTF`]).
const LATIN_MEDIUM_TTF: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Medium-UI-subset.ttf");
const LATIN_BOLD_TTF: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Bold-UI-subset.ttf");
const CJK_TTF: &[u8] = include_bytes!("../../assets/fonts/NotoSansCJK-UI-subset.ttf");
const ARABIC_TTF: &[u8] = include_bytes!("../../assets/fonts/NotoSansArabic-UI-subset.ttf");

/// Side of the square glyph cache texture.
pub const CACHE_SIZE: u32 = 1024;

/// SEB-47: whether the bundled fallback fonts can draw `c` (language-roster and
/// coverage gate: runtime text falls back to these fonts, not just the baked atlas).
pub fn bundled_has_char(c: char) -> bool {
    c.is_ascii() || bundled_fallbacks().iter().any(|f| f.glyph_index(c) != 0)
}

/// The bundled fallback fonts (Latin, CJK and Arabic subsets), parsed once.
pub fn bundled_fallbacks() -> &'static [Font] {
    static FONTS: OnceLock<Vec<Font>> = OnceLock::new();
    FONTS.get_or_init(|| {
        [LATIN_TTF, CJK_TTF, ARABIC_TTF].iter().filter_map(|b| Font::parse(b.to_vec()).ok()).collect::<Vec<_>>()
    })
}

/// The bundled Noto Sans interface faces (`ui_font=noto`): Regular, Medium and Bold, freshly
/// parsed (callers adjust their line metrics).
pub fn noto_ui_faces() -> Option<(Font, Font, Font)> {
    let p = |b: &[u8]| Font::parse(b.to_vec()).ok();
    Some((p(LATIN_TTF)?, p(LATIN_MEDIUM_TTF)?, p(LATIN_BOLD_TTF)?))
}

/// System font files tried for CJK text outside the bundled subset (TrueType outlines only:
/// the CFF Noto CJK `.ttc` files are skipped by the parser).
const SYSTEM_CJK: [(&str, usize); 9] = [
    ("C:\\Windows\\Fonts\\msyh.ttc", 0),
    ("C:\\Windows\\Fonts\\malgun.ttf", 0),
    ("C:\\Windows\\Fonts\\simsun.ttc", 0),
    ("/usr/share/fonts/wenquanyi/wqy-zenhei/wqy-zenhei.ttc", 0),
    ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
    ("/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc", 0),
    ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
    ("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf", 0),
    ("/System/Library/Fonts/Supplemental/Arial Unicode.ttf", 0),
];

/// A system CJK font (first of [`SYSTEM_CJK`] that parses), loaded once.
pub fn system_cjk_font() -> Option<&'static Font> {
    static FONT: OnceLock<Option<Font>> = OnceLock::new();
    FONT.get_or_init(|| {
        if std::env::var_os("FARUST_NO_SYSTEM_FONTS").is_some() {
            return None;
        }
        SYSTEM_CJK.iter().find_map(|(p, i)| {
            let f = Font::parse_index(std::fs::read(p).ok()?, *i).ok()?;
            (f.glyph_index('中') != 0).then_some(f)
        })
    })
    .as_ref()
}

static SYSTEM_FALLBACK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lets fonts loaded from now on also use a TrueType CJK font installed on the system
/// (before the bundled subset), so IME input outside the bundled characters shows. The game
/// window calls it; the audit and the tests never do, so their counts match on every machine.
pub fn enable_system_fallback() {
    SYSTEM_FALLBACK.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The fallback fonts in lookup order.
pub fn fallback_fonts() -> Vec<&'static Font> {
    let mut v: Vec<&'static Font> = Vec::new();
    if SYSTEM_FALLBACK.load(std::sync::atomic::Ordering::Relaxed)
        && let Some(f) = system_cjk_font()
    {
        v.push(f);
    }
    v.extend(bundled_fallbacks().iter());
    v
}

/// Physical pixel size a fallback glyph is rasterised at (a small set keeps the cache small).
pub fn raster_px(phys: f32) -> u16 {
    const SIZES: [u16; 15] = [9, 10, 11, 12, 13, 14, 16, 18, 20, 22, 26, 30, 36, 46, 60];
    let p = phys.max(6.0);
    *SIZES.iter().min_by(|a, b| (f32::from(**a) - p).abs().total_cmp(&(f32::from(**b) - p).abs())).unwrap_or(&14)
}

/// Fallback glyphs rasterised so far (white, coverage in alpha).
pub struct GlyphCache {
    pub image: RgbaImage,
    /// Bumped whenever the image changes (renderers re-upload it).
    pub generation: u64,
    /// U-35: bumped whenever the cache was full and started over (UVs handed out before are
    /// stale; the HUD text layout cache drops its entries).
    pub resets: u64,
    glyphs: HashMap<(u8, char, u16), AtlasGlyph>,
    x: u32,
    y: u32,
    shelf: u32,
}

impl Default for GlyphCache {
    fn default() -> Self {
        let n = (CACHE_SIZE * CACHE_SIZE) as usize;
        let mut pixels = Vec::with_capacity(n * 4);
        for _ in 0..n {
            pixels.extend_from_slice(&[255, 255, 255, 0]);
        }
        Self {
            image: RgbaImage { width: CACHE_SIZE, height: CACHE_SIZE, pixels },
            generation: 0,
            resets: 0,
            glyphs: HashMap::new(),
            x: 0,
            y: 0,
            shelf: 0,
        }
    }
}

impl GlyphCache {
    /// Number of glyphs baked.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.glyphs.len()
    }

    /// The glyph for `c` of fallback font `fi` at `px` physical pixels (metrics in those
    /// pixels, `uv` in the cache texture), rasterised on first use.
    pub fn get(&mut self, fi: u8, font: &Font, c: char, px: u16) -> AtlasGlyph {
        if let Some(g) = self.glyphs.get(&(fi, c, px)) {
            return *g;
        }
        let bm = font.rasterize(c, f32::from(px));
        let (w, h) = (bm.width as u32, bm.height as u32);
        let mut g = AtlasGlyph {
            advance: bm.advance,
            left: bm.left as f32,
            top: bm.top as f32,
            width: bm.width as f32,
            height: bm.height as f32,
            uv: [0.0; 4],
        };
        if w > 0 && h > 0 && w + 2 < CACHE_SIZE && h + 2 < CACHE_SIZE {
            if self.x + w + 1 > CACHE_SIZE {
                self.x = 0;
                self.y += self.shelf + 1;
                self.shelf = 0;
            }
            if self.y + h + 1 > CACHE_SIZE {
                // Full: start over (glyphs already handed out this frame keep stale UVs
                // for one frame).
                self.glyphs.clear();
                for p in self.image.pixels.as_chunks_mut::<4>().0 {
                    p[3] = 0;
                }
                self.x = 0;
                self.y = 0;
                self.shelf = 0;
                self.resets += 1;
            }
            let (gx, gy) = (self.x, self.y);
            for r in 0..h {
                for col in 0..w {
                    let a = bm.coverage[(r * w + col) as usize];
                    let i = (((gy + r) * CACHE_SIZE + gx + col) * 4 + 3) as usize;
                    self.image.pixels[i] = a;
                }
            }
            let s = CACHE_SIZE as f32;
            g.uv = [gx as f32 / s, gy as f32 / s, (gx + w) as f32 / s, (gy + h) as f32 / s];
            self.x += w + 1;
            self.shelf = self.shelf.max(h);
            self.generation += 1;
        } else {
            g.width = 0.0;
            g.height = 0.0;
        }
        self.glyphs.insert((fi, c, px), g);
        g
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_cover_every_loc_string() {
        let fonts = bundled_fallbacks();
        assert_eq!(fonts.len(), 3, "the bundled subsets parse");
        let mut missing = Vec::new();
        for lang in crate::loc::FA_LANGUAGES {
            let path = format!("{}/data/loc/farust/{lang}.lua", env!("CARGO_MANIFEST_DIR"));
            let text = std::fs::read_to_string(&path).unwrap();
            for c in text.chars().filter(|c| !c.is_ascii() && !c.is_whitespace()) {
                if fonts.iter().all(|f| f.glyph_index(c) == 0) && !missing.contains(&(lang, c)) {
                    missing.push((lang, c));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "characters missing from the assets/fonts subsets (run scripts/fonts/make_ui_fallback_fonts.py): {missing:?}"
        );
        assert_ne!(fonts[0].glyph_index('Ł'), 0, "Polish letters");
        assert_ne!(fonts[2].glyph_index('\u{FE8D}'), 0, "Arabic presentation forms");
    }

    #[test]
    fn cache_bakes_once_and_bumps_generation() {
        let f = &bundled_fallbacks()[1];
        let mut c = GlyphCache::default();
        let g = c.get(1, f, '中', 16);
        assert!(g.width > 4.0 && g.height > 4.0 && g.advance > 10.0, "{g:?}");
        let gen1 = c.generation;
        let again = c.get(1, f, '中', 16);
        assert_eq!(again.uv, g.uv);
        assert_eq!(c.generation, gen1, "no re-bake");
        let ix = ((g.uv[1] * CACHE_SIZE as f32) as u32 * CACHE_SIZE + (g.uv[0] * CACHE_SIZE as f32) as u32) as usize;
        let lit = (0..(g.height as usize))
            .flat_map(|r| (0..(g.width as usize)).map(move |x| (r, x)))
            .filter(|(r, x)| c.image.pixels[(ix + r * CACHE_SIZE as usize + x) * 4 + 3] > 128)
            .count();
        assert!(lit > 20, "glyph coverage copied into the cache ({lit})");
        assert_eq!(raster_px(14.8), 14);
        assert_eq!(raster_px(15.2), 16);
        assert_eq!(raster_px(100.0), 60);
    }

    #[test]
    fn ttc_collections_parse_by_index() {
        // A two-font collection built from the bundled subset.
        let ttf = CJK_TTF.to_vec();
        let mut ttc = b"ttcf".to_vec();
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&1u32.to_be_bytes());
        ttc.extend_from_slice(&16u32.to_be_bytes());
        // Table offsets inside a collection are absolute: shift every record by 16.
        let mut body = ttf.clone();
        let n = u16::from_be_bytes([ttf[4], ttf[5]]) as usize;
        for i in 0..n {
            let o = 12 + i * 16 + 8;
            let v = u32::from_be_bytes([ttf[o], ttf[o + 1], ttf[o + 2], ttf[o + 3]]) + 16;
            body[o..o + 4].copy_from_slice(&v.to_be_bytes());
        }
        ttc.extend_from_slice(&body);
        let f = Font::parse_index(ttc.clone(), 0).unwrap();
        assert_ne!(f.glyph_index('한'), 0);
        assert!(Font::parse_index(ttc, 1).is_err());
    }
}
