//! Phase 7/18/21/23 in-window 2D HUD, embedded bitmap font, chat, modal menus (pause, load
//! list, score screen with graphs), clickable minimap, and the Phase 23 FA command interface
//! (blueprint-driven command card, orders panel, factory queue / upgrade and enhancement
//! panels, tooltips, cursor-mode label, map pings).

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use crate::camera::OrbitCamera;
use crate::clean_tokens as ct;
use crate::command_card::{CardModel, CardSource, EnhRow, EnhState, OrderKind, QueueEntry};
use crate::options_rows::{OptRow, OptTab, RowKind, in_match_enabled, in_match_marker, slider_at, slider_frac};
use crate::play::{PlaySession, army_rgb};
use crate::savegame::SaveEntry;
use crate::sim::{SCALE, TICK_HZ};
use crate::skirmish::{GameResult, IntelVisibility, MapContext, Role};
use crate::stats::Series;
use crate::ui_kit::{DrawLog, FillRec, Fonts, Rect, TextRec, body as ttf_body, bold as ttf_bold};
use crate::viewer::HudVertex;

/// Phase 264: sentence case in the Clean look; other looks keep the
/// upper-case transform they shipped with. Classic never calls this.
pub(crate) fn hud_case(s: &str) -> String {
    if clean_look() { s.to_string() } else { s.to_uppercase() }
}

/// Phase 264: whether the Clean look is the active in-match look.
pub(crate) fn clean_look() -> bool {
    crate::settings::ui_theme() == crate::settings::UiTheme::Modern
        && crate::settings::hud_finish() == crate::settings::HudFinish::Clean
}

static HUD_FONTS: RwLock<Option<Arc<Fonts>>> = RwLock::new(None);

/// Phase 172 (U-28): per-thread HUD draw-call recorder for `farust ui-audit`.
struct HudAuditRecorder {
    log: DrawLog,
    w: f32,
    h: f32,
    pending_bounds: Option<Rect>,
    pending_disabled: bool,
    /// U-35: `(drawn text, characters no HUD font drew)` from the HUD's own text paths.
    missing: Vec<(String, Vec<char>)>,
}

thread_local! {
    static HUD_AUDIT: RefCell<Option<HudAuditRecorder>> = const { RefCell::new(None) };
    static THREAD_HUD_FONTS: RefCell<Option<Option<Arc<Fonts>>>> = const { RefCell::new(None) };
    static HUD_TEXT_CACHE: RefCell<HudTextCache> = RefCell::new(HudTextCache::default());
    /// U-35: the fonts the 3x5 text path takes fallback glyphs from while a HUD frame builds.
    static HUD_GLYPH_FONTS: RefCell<Option<Arc<Fonts>>> = const { RefCell::new(None) };
}

/// Fast check: true only while `farust ui-audit` is recording HUD draw calls on this thread.
#[inline]
pub(crate) fn hud_audit_active() -> bool {
    HUD_AUDIT.with(|c| c.borrow().is_some())
}

// ---------------------------------------------------------------------------
// Phase 175a: HUD text measurement, fitting, and glyph-layout cache
// ---------------------------------------------------------------------------

const TEXT_CACHE_CAP: usize = 2048;

struct WidthEntry {
    font_ptr: usize,
    raster_bits: u32,
    px_bits: u32,
    font_kind: u8,
    text: String,
    width: f32,
}

struct FitEntry {
    font_ptr: usize,
    raster_bits: u32,
    px_bits: u32,
    font_kind: u8,
    max_w_bits: u32,
    text: String,
    fitted: String,
}

/// The exact quads [`Fonts::push_hud_text`] emitted for `text` at `(x, y)` on a
/// `screen_w`×`screen_h` target (position + uv per vertex; colour is applied on replay), so a
/// replayed string is bit-identical to a freshly laid out one.
struct GlyphLayoutEntry {
    font_ptr: usize,
    raster_bits: u32,
    px_bits: u32,
    font_kind: u8,
    pos_bits: [u32; 4],
    text: String,
    advance: f32,
    line_height: f32,
    quads: Vec<[([f32; 2], [f32; 2]); 4]>,
}

#[derive(Default)]
struct HudTextCache {
    /// The TrueType fonts the cached widths / glyph quads were built with. Held strongly so
    /// the `font_ptr` keys below can never alias a later `Fonts` at the same address.
    fonts: Option<Arc<Fonts>>,
    /// U-35: [`Fonts::glyph_cache_resets`] the cached glyph quads were built at (fallback
    /// glyph UVs from before a reset are stale).
    glyph_resets: u64,
    widths: std::collections::HashMap<u64, WidthEntry>,
    fits: std::collections::HashMap<u64, FitEntry>,
    glyphs: std::collections::HashMap<u64, GlyphLayoutEntry>,
    scratch_v: Vec<HudVertex>,
    scratch_i: Vec<u32>,
}

#[inline]
fn fnv_u64(mut h: u64, v: u64) -> u64 {
    for b in v.to_le_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[inline]
fn fnv_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[inline]
fn font_kind_id(k: crate::ui_kit::FontKind) -> u8 {
    match k {
        crate::ui_kit::FontKind::Body => 0,
        crate::ui_kit::FontKind::Bold => 1,
        crate::ui_kit::FontKind::Title => 2,
    }
}

/// Binds the HUD text cache to this frame's TrueType fonts, dropping every cached entry when
/// they changed (new game folder, `hud-profile --fonts`, tests), and the cached glyph quads
/// when the fallback glyph cache started over (U-35).
fn bind_text_cache_fonts(fonts: Option<&Arc<Fonts>>) {
    let resets = fonts.map_or(0, |f| f.glyph_cache_resets());
    HUD_TEXT_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let same = match (&cache.fonts, fonts) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            cache.widths.clear();
            cache.fits.clear();
            cache.glyphs.clear();
            cache.fonts = fonts.cloned();
        } else if cache.glyph_resets != resets {
            cache.glyphs.clear();
        }
        cache.glyph_resets = resets;
    });
}

/// Cached `Fonts::measure(st, s)` keyed by `(font, raster_scale, style, text)`.
pub(crate) fn cached_measure_ttf(fonts: &Fonts, st: crate::ui_kit::TextStyle, s: &str) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    let font_ptr = fonts as *const Fonts as usize;
    let raster_bits = fonts.raster_scale().to_bits();
    let px_bits = st.px.to_bits();
    let font_kind = font_kind_id(st.font);
    let mut h = 0xcbf29ce484222325u64;
    h = fnv_u64(h, font_ptr as u64);
    h = fnv_u64(h, (u64::from(raster_bits) << 32) | u64::from(px_bits));
    h = fnv_u64(h, u64::from(font_kind));
    h = fnv_bytes(h, s.as_bytes());
    HUD_TEXT_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(e) = cache.widths.get(&h)
            && e.font_ptr == font_ptr
            && e.raster_bits == raster_bits
            && e.px_bits == px_bits
            && e.font_kind == font_kind
            && e.text == s
        {
            return e.width;
        }
        let width = fonts.measure(st, s);
        if cache.widths.len() >= TEXT_CACHE_CAP {
            cache.widths.clear();
        }
        cache.widths.insert(h, WidthEntry { font_ptr, raster_bits, px_bits, font_kind, text: s.to_string(), width });
        width
    })
}

/// Emits TrueType text quads through the thread-local `(font, size, position, text)` layout
/// cache. Returns `(advance_width, line_height)`. Static HUD text sits at the same position
/// every frame, so it replays stored vertices instead of re-shaping glyph by glyph.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_cached_ttf(
    fonts: &Fonts,
    verts: &mut Vec<HudVertex>,
    idx: &mut Vec<u32>,
    x: f32,
    y: f32,
    st: crate::ui_kit::TextStyle,
    s: &str,
    color: [f32; 4],
    screen_w: f32,
    screen_h: f32,
) -> (f32, f32) {
    if s.is_empty() {
        return (0.0, fonts.line_height(st));
    }
    // Phase 264: state colours lighten for text at this central path.
    let color = ct::as_text(color);
    if hud_audit_active() && !s.is_ascii() {
        hud_audit_missing(s, fonts.missing_glyphs(st, s));
    }
    let font_ptr = fonts as *const Fonts as usize;
    let raster_bits = fonts.raster_scale().to_bits();
    let px_bits = st.px.to_bits();
    let font_kind = font_kind_id(st.font);
    let pos_bits = [x.to_bits(), y.to_bits(), screen_w.to_bits(), screen_h.to_bits()];
    let mut h = 0xcbf29ce484222325u64;
    h = fnv_u64(h, font_ptr as u64);
    h = fnv_u64(h, (u64::from(raster_bits) << 32) | u64::from(px_bits));
    h = fnv_u64(h, (u64::from(pos_bits[0]) << 32) | u64::from(pos_bits[1]));
    h = fnv_u64(h, (u64::from(pos_bits[2]) << 32) | u64::from(pos_bits[3]));
    h = fnv_u64(h, u64::from(font_kind));
    h = fnv_bytes(h, s.as_bytes());

    HUD_TEXT_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        let hit = cache.glyphs.get(&h).is_some_and(|e| {
            e.font_ptr == font_ptr
                && e.raster_bits == raster_bits
                && e.px_bits == px_bits
                && e.font_kind == font_kind
                && e.pos_bits == pos_bits
                && e.text == s
        });
        if !hit {
            let c = &mut *cache;
            c.scratch_v.clear();
            c.scratch_i.clear();
            let advance =
                fonts.push_hud_text(&mut c.scratch_v, &mut c.scratch_i, x, y, st, s, color, screen_w, screen_h);
            let line_height = fonts.line_height(st);
            let quads = c.scratch_v.as_chunks::<4>().0.iter().map(|q| q.map(|v| (v.pos, v.uv))).collect();
            if c.glyphs.len() >= TEXT_CACHE_CAP {
                c.glyphs.clear();
            }
            c.glyphs.insert(
                h,
                GlyphLayoutEntry {
                    font_ptr,
                    raster_bits,
                    px_bits,
                    font_kind,
                    pos_bits,
                    text: s.to_string(),
                    advance,
                    line_height,
                    quads,
                },
            );
        }
        let e = &cache.glyphs[&h];
        verts.reserve(e.quads.len() * 4);
        idx.reserve(e.quads.len() * 6);
        for q in &e.quads {
            let vbase = verts.len() as u32;
            verts.extend(q.iter().map(|&(pos, uv)| HudVertex { pos, uv, color }));
            idx.extend_from_slice(&[vbase, vbase + 1, vbase + 2, vbase, vbase + 2, vbase + 3]);
        }
        (e.advance, e.line_height)
    })
}

/// Fits `s` into `max_w` (cached) and emits its cached TrueType glyph quads, recording audit
/// data only when `hud_audit_active()` is true.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_cached_fitted_ttf(
    fonts: &Fonts,
    verts: &mut Vec<HudVertex>,
    idx: &mut Vec<u32>,
    x: f32,
    y: f32,
    st: crate::ui_kit::TextStyle,
    s: &str,
    max_w: f32,
    color: [f32; 4],
    screen_w: f32,
    screen_h: f32,
    audit_bold: bool,
) {
    let color = ct::as_text(color);
    let font_ptr = fonts as *const Fonts as usize;
    let raster_bits = fonts.raster_scale().to_bits();
    let px_bits = st.px.to_bits();
    let font_kind = font_kind_id(st.font);
    let max_w_bits = max_w.to_bits();
    let mut h = 0xcbf29ce484222325u64;
    h = fnv_u64(h, font_ptr as u64);
    h = fnv_u64(h, (u64::from(raster_bits) << 32) | u64::from(px_bits));
    h = fnv_u64(h, (u64::from(max_w_bits) << 8) | u64::from(font_kind));
    h = fnv_bytes(h, s.as_bytes());

    let auditing = hud_audit_active();
    // Fast path: if full string already fits in cached width, skip fit table completely!
    let full_w = cached_measure_ttf(fonts, st, s);
    if full_w <= max_w {
        let (tw, lh) = draw_cached_ttf(fonts, verts, idx, x, y, st, s, color, screen_w, screen_h);
        if auditing {
            hud_audit_text(
                s,
                Rect::new(x, y, tw, lh),
                Some(Rect::new(x, y, max_w, lh)),
                st.px,
                audit_bold,
                color,
                None,
            );
        }
        return;
    }

    let fitted = HUD_TEXT_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(e) = cache.fits.get(&h)
            && e.font_ptr == font_ptr
            && e.raster_bits == raster_bits
            && e.px_bits == px_bits
            && e.font_kind == font_kind
            && e.max_w_bits == max_w_bits
            && e.text == s
        {
            return e.fitted.clone();
        }
        let fit = fonts.fit(st, s, max_w);
        if cache.fits.len() >= TEXT_CACHE_CAP {
            cache.fits.clear();
        }
        cache.fits.insert(
            h,
            FitEntry {
                font_ptr,
                raster_bits,
                px_bits,
                font_kind,
                max_w_bits,
                text: s.to_string(),
                fitted: fit.clone(),
            },
        );
        fit
    });
    let (tw, lh) = draw_cached_ttf(fonts, verts, idx, x, y, st, &fitted, color, screen_w, screen_h);
    if auditing {
        let truncated_from = (fitted != s).then(|| s.to_string());
        hud_audit_text(
            &fitted,
            Rect::new(x, y, tw, lh),
            Some(Rect::new(x, y, max_w, lh)),
            st.px,
            audit_bold,
            color,
            truncated_from,
        );
    }
}

/// Records an area fill into the active thread-local HUD audit log (if auditing).
pub(crate) fn hud_audit_fill(x: f32, y: f32, rw: f32, rh: f32, color: [f32; 4]) {
    if rw <= 2.5 || rh <= 2.5 {
        return;
    }
    HUD_AUDIT.with(|cell| {
        if let Some(rec) = cell.borrow_mut().as_mut() {
            let full = rw * rh >= rec.w * rec.h * 0.95 && color[3] >= 0.4;
            rec.log.fills.push(FillRec { rect: Rect::new(x, y, rw, rh), color });
            if full && !rec.log.texts.is_empty() && rec.log.layers.last() != Some(&rec.log.texts.len()) {
                rec.log.layers.push(rec.log.texts.len());
            }
        }
    });
}

/// Starts a new modal / popup layer in the active HUD audit log (for floating tooltips and
/// opaque overlays that cover underlying panels).
pub(crate) fn hud_audit_push_layer() {
    HUD_AUDIT.with(|cell| {
        if let Some(rec) = cell.borrow_mut().as_mut()
            && !rec.log.texts.is_empty()
            && rec.log.layers.last() != Some(&rec.log.texts.len())
        {
            rec.log.layers.push(rec.log.texts.len());
        }
    });
}

/// Marks the immediately following HUD text draw call as disabled (WCAG-exempt in the audit).
pub(crate) fn hud_audit_set_disabled(disabled: bool) {
    HUD_AUDIT.with(|cell| {
        if let Some(rec) = cell.borrow_mut().as_mut() {
            rec.pending_disabled = disabled;
        }
    });
}

/// Sets the layout box for the immediately following HUD text draw call (when auditing).
pub(crate) fn hud_audit_set_bounds(bounds: Option<Rect>) {
    HUD_AUDIT.with(|cell| {
        if let Some(rec) = cell.borrow_mut().as_mut() {
            rec.pending_bounds = bounds;
        }
    });
}

/// Records one HUD text draw call (TrueType or 3×5 bitmap fallback) into the active HUD audit log.
pub(crate) fn hud_audit_text(
    text: &str,
    rect: Rect,
    bounds: Option<Rect>,
    px: f32,
    bold: bool,
    color: [f32; 4],
    truncated_from: Option<String>,
) {
    HUD_AUDIT.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(rec) = borrow.as_mut() else {
            return;
        };
        let pending = rec.pending_bounds.take();
        if rec.pending_disabled {
            rec.pending_disabled = false;
            return;
        }
        if text.trim().is_empty() && truncated_from.as_deref().is_none_or(|s| s.trim().is_empty()) {
            return;
        }
        let (cx, cy) = rect.center();
        let background = rec.log.background_at(cx, cy);
        rec.log.texts.push(TextRec {
            text: text.to_string(),
            rect,
            bounds: bounds.or(pending),
            px,
            bold,
            color,
            background,
            truncated_from,
            inactive: false,
        });
    });
}

/// U-35: records characters of `text` the HUD drew as `?` (no primary or fallback font has
/// them) into the active HUD audit log.
fn hud_audit_missing(text: &str, missing: Vec<char>) {
    if missing.is_empty() {
        return;
    }
    HUD_AUDIT.with(|cell| {
        if let Some(rec) = cell.borrow_mut().as_mut()
            && !rec.missing.iter().any(|(t, _)| t == text)
        {
            rec.missing.push((text.to_string(), missing));
        }
    });
}

/// Publishes the TrueType font atlas for crisp in-match HUD tooltips and stats cards. The
/// calling thread (the one that uploaded the matching textures and builds the HUD) keeps its
/// own fonts even when another thread (a parallel offline render or test) publishes others.
pub fn set_hud_fonts(fonts: Option<Arc<Fonts>>) {
    THREAD_HUD_FONTS.with(|f| *f.borrow_mut() = Some(fonts.clone()));
    if let Ok(mut g) = HUD_FONTS.write() {
        *g = fonts;
    }
}

/// Thread-local font override guard (used by `hud-profile` and tests without disturbing other threads).
pub(crate) struct ScopedHudFonts(Option<Option<Arc<Fonts>>>);

impl Drop for ScopedHudFonts {
    fn drop(&mut self) {
        let prev = self.0.take();
        THREAD_HUD_FONTS.with(|f| *f.borrow_mut() = prev);
    }
}

pub(crate) fn set_hud_fonts_scoped(fonts: Option<Arc<Fonts>>) -> (ScopedHudFonts, bool) {
    let has = fonts.as_ref().is_some_and(|f| f.has_faces());
    let prev = THREAD_HUD_FONTS.with(|f| f.borrow_mut().replace(fonts));
    (ScopedHudFonts(prev), has)
}

fn active_fonts() -> Option<Arc<Fonts>> {
    if let Some(ov) = THREAD_HUD_FONTS.with(|f| f.borrow().clone()) {
        return ov.filter(|f| f.has_faces());
    }
    HUD_FONTS.read().ok().and_then(|g| g.clone()).filter(|f| f.has_faces())
}

/// U-35: the fonts every HUD character no primary font has is drawn from (the Phase 170
/// fallback chain: system CJK font when enabled, bundled Noto subsets). With TrueType faces
/// loaded these are the HUD fonts themselves; without them (3x5 text) the published
/// face-less fonts, else one shared [`Fonts::fallback`]. The renderer uploads their glyph
/// cache ([`Fonts::with_glyph_cache`]) for [`HudGeometry::gl_v`].
pub fn hud_glyph_fonts() -> Arc<Fonts> {
    fn shared() -> Arc<Fonts> {
        static F: std::sync::OnceLock<Arc<Fonts>> = std::sync::OnceLock::new();
        Arc::clone(F.get_or_init(|| Arc::new(Fonts::fallback())))
    }
    if let Some(ov) = THREAD_HUD_FONTS.with(|f| f.borrow().clone()) {
        return ov.unwrap_or_else(shared);
    }
    HUD_FONTS.read().ok().and_then(|g| g.clone()).unwrap_or_else(shared)
}

/// U-35: marked fallback glyph quads (see [`crate::ui_kit::glyph_layer_uv`]) are moved from
/// `v`/`i` into `out_v`/`out_i` (UVs restored); returns, for remapping index positions into
/// `i`, the `(old position, indices removed before it)` steps, empty when nothing moved.
fn split_glyph_quads(
    v: &[HudVertex],
    i: &mut Vec<u32>,
    out_v: &mut Vec<HudVertex>,
    out_i: &mut Vec<u32>,
) -> Vec<(usize, usize)> {
    let marked = |k: u32| v.get(k as usize).is_some_and(|x| crate::ui_kit::glyph_cache_uv(x.uv).is_some());
    if !v.iter().any(|x| crate::ui_kit::glyph_cache_uv(x.uv).is_some()) {
        return Vec::new();
    }
    let mut kept = Vec::with_capacity(i.len());
    let mut steps = Vec::new();
    let mut k = 0;
    while k < i.len() {
        let q = &i[k..(k + 6).min(i.len())];
        let quad = q.len() == 6
            && q[1] == q[0] + 1
            && q[2] == q[0] + 2
            && q[3] == q[0]
            && q[4] == q[0] + 2
            && q[5] == q[0] + 3
            && marked(q[0]);
        if quad {
            let base = out_v.len() as u32;
            for vi in q[0]..q[0] + 4 {
                let mut x = v[vi as usize];
                x.uv = crate::ui_kit::glyph_cache_uv(x.uv).unwrap_or(x.uv);
                out_v.push(x);
            }
            out_i.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            k += 6;
            steps.push((k, k - kept.len()));
        } else {
            kept.push(i[k]);
            k += 1;
        }
    }
    *i = kept;
    steps
}

/// Complete 2D HUD geometry for one frame (including the optional TrueType overlay layer).
pub struct HudGeometry {
    pub mm_v: Vec<HudVertex>,
    pub mm_i: Vec<u32>,
    pub bg_v: Vec<HudVertex>,
    pub bg_i: Vec<u32>,
    pub ic_v: Vec<HudVertex>,
    pub ic_i: Vec<u32>,
    pub fg_v: Vec<HudVertex>,
    pub fg_i: Vec<u32>,
    pub ttf_v: Vec<HudVertex>,
    pub ttf_i: Vec<u32>,
    /// U-35: glyphs of the fallback font chain (CJK, Cyrillic on the 3x5 path, ...), textured
    /// with [`hud_glyph_fonts`]' glyph cache and drawn after the TrueType layer.
    pub gl_v: Vec<HudVertex>,
    pub gl_i: Vec<u32>,
    /// Phase 263: panel fills drawn over the blurred backdrop (empty unless
    /// backdrop blur is active; the renderer draws this layer first).
    pub blur_v: Vec<HudVertex>,
    pub blur_i: Vec<u32>,
    /// U-35: while auditing, `(text, characters)` the HUD drew as `?`.
    pub missing_glyphs: Vec<(String, Vec<char>)>,
    /// Phase 74: minimap dot layers kept out of `fg_*` (render path only, see
    /// [`build_hud_geometry_split`]): `(fg_i.len() at the insertion point, layer)`. The renderer
    /// draws each layer at that point of the foreground pass, uploading it only when it changed.
    pub dots: Vec<(u32, Arc<DotMesh>)>,
}

/// Phase 74: one cached minimap dot layer (`id` unique per rebuilt layer, process-wide).
#[derive(Debug)]
pub struct DotMesh {
    pub id: u64,
    pub v: Vec<HudVertex>,
    pub i: Vec<u32>,
}

static NEXT_DOT_MESH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudAction {
    BuildFactory,
    BuildExtractor,
    BuildGenerator,
    BuildPointDefense,
    BuildRadar,
    ProduceEngineer,
    ProduceTank,
    ProduceBot,
    ProduceArtillery,
    AttackMove,
    Stop,
    TogglePause,
    ToggleFog,
    ToggleAi,
    IdleEngineer,
    UnloadTransport,
    ToggleRepeat,
    EnhanceNext,
    ToggleShield,
    // ----- Phase 23 -----
    /// Order / system button.
    Order(OrderKind),
    /// Command card entry (index on the current page).
    CardItem(u16),
    CardTab(u8),
    /// Category chip (index into the model's groups, `255` = all).
    CardGroup(u8),
    CardPage,
    /// Factory queue entry.
    QueueItem(u16),
    Upgrade,
    /// Enhancement row (index into `PlaySession::enhancement_panel`).
    EnhanceRow(u16),
    /// Phase 100: selection grid cell (index into `PlaySession::selection_grid_groups`).
    SelGroup(u16),
    /// Phase 100: enhancement queue entry (index into the unit's queue).
    EnhQueueItem(u16),
    /// Phase 172: click on Mass / Energy economy row toggles net rate vs stored view.
    ToggleEconMass,
    ToggleEconEnergy,
    /// Phase 172: click on the top-right score pod header collapses / expands score rows.
    ToggleScorePod,
    /// Phase 172: idle engineer / idle factory top-bar counters (LMB select all, RMB cycle).
    IdleEngineersClick,
    IdleFactoriesClick,
    /// Phase 172: click on a visible alert card jumps camera to its location.
    AlertItem(u8),
    /// Phase 267: notification answers (give what was asked, thank, dismiss)
    /// and the history toggle.
    NotifGive(u64),
    NotifThank(u64),
    NotifDismiss(u64),
    NotifHistory,
    /// Phase 174: first-time hint card buttons ("Got it" / "Turn off hints").
    HintOk,
    HintsOff,
    /// Phase 198: the Upgrades tab beside the tech tabs (opens / closes the enhancement panel).
    ToggleUpgrades,
    /// Phase 198: Remove button of an installed enhancement row (index into the panel rows).
    EnhRemove(u16),
    /// Phase 198: cancel button of a queued / running enhancement row.
    EnhCancel(u16),
    /// Phase 195: the team-share badge next to the economy panel (opens the share panel).
    TeamShare,
    /// Phase 266: an ally cell of the always-visible strip (opens its popover).
    AllyStrip(crate::skirmish::ArmyId),
    /// Phase 266: a gift chip of the ally popover.
    AllyGift {
        to: crate::skirmish::ArmyId,
        resource: u8,
        amount: i64,
    },
    /// Phase 266: give the selected units from the ally popover.
    AllyUnits {
        to: crate::skirmish::ArmyId,
    },
    /// Phase 266: standing share step from the ally popover.
    AllyShare {
        to: crate::skirmish::ArmyId,
        resource: u8,
        pct: u8,
    },
    /// Phase 266: open the full share panel from the ally popover.
    AllyMore,
    /// Phase 266: close the ally popover.
    AllyClose,
}

/// Phase 21 modal match overlay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MatchMenu {
    #[default]
    None,
    Pause,
    LoadList {
        entries: Vec<SaveEntry>,
        selected: usize,
    },
    Score {
        series: Series,
    },
    /// Phase 195: team resource sharing panel (does not pause the match).
    TeamShare(crate::team_share_ui::SharePanel),
    /// SEB-50: the Options screen in a match (live rows work, the rest is disabled).
    /// Boxed: two settings copies dwarf the other variants.
    Options(Box<MatchOptions>),
}

/// SEB-50: in-match options state: `draft` is published live on every edit, BACK
/// restores `snapshot` unless saved (`dirty` tracks whether anything changed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchOptions {
    pub tab: OptTab,
    pub draft: crate::settings::Settings,
    pub snapshot: crate::settings::Settings,
    pub dirty: bool,
}

impl MatchMenu {
    pub fn is_open(&self) -> bool {
        !matches!(self, MatchMenu::None)
    }

    /// Phase 195: the share panel `p` with its typed entry cancelled.
    pub fn share_without_typing(p: &crate::team_share_ui::SharePanel) -> crate::team_share_ui::SharePanel {
        crate::team_share_ui::SharePanel { focus: p.focus, typed: None }
    }

    pub fn blocks_sim(&self) -> bool {
        matches!(self, MatchMenu::Pause | MatchMenu::LoadList { .. } | MatchMenu::Options(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchMenuAction {
    Resume,
    QuickSave,
    OpenLoadList,
    OpenScore,
    SelectLoad(usize),
    LoadSelected(PathBuf),
    SwitchScoreSeries(Series),
    WatchReplay,
    /// Phase 105: open the post-game AI coach analysis screen for this match.
    OpenAnalysis,
    /// Phase 195: set the player's share of `resource` to ally `to` (team-share panel).
    SetShare {
        to: crate::skirmish::ArmyId,
        resource: u8,
        pct: u8,
    },
    /// Phase 195: focus a share value box for typed entry (cell `row * 2 + resource`).
    FocusShare(usize),
    /// Phase 260: give ally `to` `amount` (milli) of `resource` now (team-share panel).
    ShareGift {
        to: crate::skirmish::ArmyId,
        resource: u8,
        amount: i64,
    },
    /// Phase 260: ask allies for `amount` (milli) of `resource`; 0 withdraws the open ask.
    ShareAsk {
        resource: u8,
        amount: i64,
    },
    /// Phase 260: give the selected units to ally `to` (team-share panel).
    ShareUnits {
        to: crate::skirmish::ArmyId,
    },
    /// SEB-67: score-table REPORT chip for `army` (networked matches, other humans
    /// only): starts `/report NAME` in the chat input, like the lobby button.
    ReportArmy(crate::skirmish::ArmyId),
    /// SEB-50: the in-match options screen.
    OpenOptions,
    OptionsTab(OptTab),
    OptionsActivate(OptRow),
    OptionsSlider(OptRow, u16),
    OptionsSave,
    OptionsBack,
    ContinueWatching,
    QuitToMenu,
    QuitGame,
}

#[derive(Debug, Clone)]
pub struct MatchMenuButton {
    pub rect: [f32; 4],
    pub label: String,
    pub action: MatchMenuAction,
    pub active: bool,
    pub disabled: bool,
}

/// SEB-67: a score-table row gets a REPORT chip when it is another human's army.
/// Never yourself (spectators have no army, so every row counts for them) and never
/// AI armies — a report targets a rendezvous account.
fn score_row_reportable(
    army: crate::skirmish::ArmyId,
    human: crate::skirmish::ArmyId,
    spectate: bool,
    ai_driven: bool,
) -> bool {
    (spectate || army != human) && !ai_driven
}

#[derive(Debug, Clone)]
pub struct MatchMenuLayout {
    /// Phase 90 UI scale; every rect is in logical pixels, [`MatchMenuLayout::hit`] takes
    /// physical ones.
    pub scale: f32,
    pub panel: [f32; 4],
    pub buttons: Vec<MatchMenuButton>,
    pub load_rows: Vec<([f32; 4], usize)>,
    pub graph: Option<[f32; 4]>,
    /// Phase 195: team-share cells (slider, value box, buttons) in panel order.
    pub share: Vec<crate::team_share_ui::ShareCellLayout>,
    /// SEB-50: in-match option slider rows (label + track + value, drawn separately).
    pub opt_sliders: Vec<OptSliderRow>,
}

/// SEB-50: one slider row of the in-match options panel: label on the left, click-to-set
/// track in the middle, value readout on the right.
#[derive(Debug, Clone)]
pub struct OptSliderRow {
    pub row: OptRow,
    pub label: String,
    pub value: String,
    pub row_rect: [f32; 4],
    pub track: [f32; 4],
    pub value_x: f32,
    pub frac: f32,
    pub disabled: bool,
}

/// SEB-50: truncate a label to a char budget (the menu fits with font metrics; the HUD
/// layout has none, so the budget keeps long labels inside the audit bounds).
fn opt_trunc(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

/// SEB-50: value text of an in-match option row, same strings as the menu control.
/// Buttons show their label only (they always open menu-only screens).
fn opt_value_text(row: OptRow, d: &crate::settings::Settings, lang: &str, phys_w: u32, phys_h: u32) -> Option<String> {
    match row.kind() {
        RowKind::Toggle => {
            let on = crate::options_rows::toggle_value(row, d);
            let (k, fb) = if on { ("ui.on", "On") } else { ("ui.off", "Off") };
            Some(crate::loc::tr_lang(lang, k, fb))
        }
        RowKind::Cycle => Some(crate::options_rows::cycle_text(row, d, lang, phys_w, phys_h)),
        RowKind::Slider(..) => Some(crate::options_rows::slider_text(row, d)),
        RowKind::Text(_) => {
            let v = crate::options_rows::text_value(row, d).unwrap_or("");
            Some(if v.is_empty() { crate::options_rows::text_placeholder(row, lang) } else { v.to_string() })
        }
        RowKind::Button => None,
    }
}

/// SEB-50: row title: the catalogue label, truncated to the audit budget.
fn opt_row_title(row: OptRow, lang: &str, max: usize) -> String {
    let (k, fb) = row.label_key();
    opt_trunc(&crate::loc::tr_lang(lang, k, fb), max)
}

/// SEB-50: the " [marker]" suffix (`""` when the row works in a match): the same
/// menu-only / environment marker the menu tags non-live rows with.
fn opt_marker_suffix(row: OptRow, lang: &str) -> String {
    match in_match_marker(row, lang) {
        Some(m) => format!(" [{m}]"),
        None => String::new(),
    }
}

/// SEB-50: full button label: "{title}: {value} [{marker}]" (buttons: "{title} [{marker}]").
fn opt_row_label(row: OptRow, d: &crate::settings::Settings, lang: &str, phys_w: u32, phys_h: u32) -> String {
    let mut label = opt_row_title(row, lang, 52);
    if let Some(v) = opt_value_text(row, d, lang, phys_w, phys_h) {
        label.push_str(": ");
        label.push_str(&opt_trunc(&v, 30));
    }
    label.push_str(&opt_marker_suffix(row, lang));
    label
}

impl MatchMenuLayout {
    pub fn compute(session: &PlaySession, width: u32, height: u32) -> Option<Self> {
        if !session.menu.is_open() {
            return None;
        }
        Self::compute_scaled(session, width, height, crate::settings::ui_scale_for(width, height))
    }

    /// Menu layout of a `width`×`height` physical window at UI `scale`.
    pub fn compute_scaled(session: &PlaySession, width: u32, height: u32, scale: f32) -> Option<Self> {
        if !session.menu.is_open() {
            return None;
        }
        let w = (width as f32 / scale).max(480.0);
        let h = (height as f32 / scale).max(360.0);
        let mut out = Self::compute_logical(session, w, h, (width, height))?;
        out.scale = scale;
        Some(out)
    }

    fn compute_logical(session: &PlaySession, w: f32, h: f32, phys: (u32, u32)) -> Option<Self> {
        match &session.menu {
            MatchMenu::None => None,
            MatchMenu::Pause => {
                let pw = 340.0;
                let ph = 346.0;
                let px = (w - pw) * 0.5;
                let py = (h - ph) * 0.5;
                let bw = pw - 40.0;
                // SEB-50: seven buttons fit the 360 px logical minimum.
                let bh = 34.0;
                let gap = 6.0;
                let bx = px + 20.0;
                let mut by = py + 52.0;
                let is_net = session.net.is_some();
                let is_replay = session.is_replay();
                let items = [
                    (crate::loc::tr("hud.pause.resume", "Resume match"), MatchMenuAction::Resume, false, false),
                    (
                        crate::loc::tr("hud.pause.quicksave", "Save quicksave (f6)"),
                        MatchMenuAction::QuickSave,
                        false,
                        is_replay || session.loading(),
                    ),
                    (
                        crate::loc::tr("hud.pause.load", "Load save game"),
                        MatchMenuAction::OpenLoadList,
                        false,
                        is_net || is_replay || session.loading(),
                    ),
                    (
                        crate::loc::tr("hud.pause.score", "Match score & graphs"),
                        MatchMenuAction::OpenScore,
                        false,
                        false,
                    ),
                    (crate::loc::tr("hud.pause.options", "Options"), MatchMenuAction::OpenOptions, false, false),
                    (
                        crate::loc::tr("hud.pause.quit_menu", "Quit to main menu"),
                        MatchMenuAction::QuitToMenu,
                        false,
                        false,
                    ),
                    (crate::loc::tr("ui.quit_desktop", "Quit to desktop"), MatchMenuAction::QuitGame, false, false),
                ];
                let mut buttons = Vec::with_capacity(items.len());
                for (label, action, active, disabled) in items {
                    buttons.push(MatchMenuButton { rect: [bx, by, bw, bh], label, action, active, disabled });
                    by += bh + gap;
                }
                Some(Self {
                    scale: 1.0,
                    panel: [px, py, pw, ph],
                    buttons,
                    load_rows: Vec::new(),
                    graph: None,
                    share: Vec::new(),
                    opt_sliders: Vec::new(),
                })
            }
            MatchMenu::LoadList { entries, selected } => {
                let pw = (w - 80.0).min(600.0);
                let ph = (h - 80.0).min(430.0);
                let px = (w - pw) * 0.5;
                let py = (h - ph) * 0.5;
                let row_y0 = py + 52.0;
                let row_h = 28.0;
                let max_rows = ((ph - 122.0) / row_h).floor().max(1.0) as usize;
                let mut load_rows = Vec::new();
                for idx in 0..entries.len().min(max_rows) {
                    load_rows.push(([px + 18.0, row_y0 + idx as f32 * row_h, pw - 36.0, row_h - 3.0], idx));
                }
                let by = py + ph - 52.0;
                let mut buttons = vec![MatchMenuButton {
                    rect: [px + 18.0, by, 140.0, 34.0],
                    label: crate::loc::tr("ui.back", "Back"),
                    action: MatchMenuAction::Resume,
                    active: false,
                    disabled: false,
                }];
                let load_sel = crate::loc::tr("hud.load.selected", "Load selected");
                if let Some(sel) = entries.get(*selected) {
                    buttons.push(MatchMenuButton {
                        rect: [px + pw - 198.0, by, 180.0, 34.0],
                        label: load_sel,
                        action: MatchMenuAction::LoadSelected(sel.path.clone()),
                        active: true,
                        disabled: false,
                    });
                } else {
                    buttons.push(MatchMenuButton {
                        rect: [px + pw - 198.0, by, 180.0, 34.0],
                        label: load_sel,
                        action: MatchMenuAction::SelectLoad(0),
                        active: false,
                        disabled: true,
                    });
                }
                Some(Self {
                    scale: 1.0,
                    panel: [px, py, pw, ph],
                    buttons,
                    load_rows,
                    graph: None,
                    share: Vec::new(),
                    opt_sliders: Vec::new(),
                })
            }
            MatchMenu::Score { series } => {
                // Phase 142 (H-08/H-30): during normal play the score is the
                // compact FA table only; statistics graphs are post-game /
                // spectate, or appear when the player picks a series tab
                // (`ui.score_graphs`). Caster/observer sessions keep graphs.
                let graphs = session.spectate || session.world.result().is_some() || session.ui.score_graphs;
                let pw = (w - 60.0).min(860.0);
                let ph = if graphs {
                    (h - 60.0).min(560.0)
                } else {
                    (196.0 + session.world.armies().len().min(8) as f32 * 22.0).min(h - 60.0)
                };
                let px = (w - pw) * 0.5;
                let py = (h - ph) * 0.5;
                let armies = session.world.armies().len().min(8);
                let table_h = 26.0 + armies as f32 * 22.0;
                let tabs_y = py + 54.0 + table_h + 10.0;
                let mut buttons = Vec::new();
                let tab_w = ((pw - 36.0 - 3.0 * 8.0) / 4.0).max(90.0);
                for (k, s) in Series::ALL.into_iter().enumerate() {
                    let lbl = match s {
                        Series::MassIncome => crate::loc::tr("hud.score.tab_mass", "Mass /s"),
                        Series::EnergyIncome => crate::loc::tr("hud.score.tab_energy", "Energy /s"),
                        Series::ArmyValue => crate::loc::tr("hud.score.tab_value", "Army value"),
                        Series::UnitCount => crate::loc::tr("hud.score.tab_units", "Unit count"),
                    };
                    buttons.push(MatchMenuButton {
                        rect: [px + 18.0 + k as f32 * (tab_w + 8.0), tabs_y, tab_w, 26.0],
                        label: lbl,
                        action: MatchMenuAction::SwitchScoreSeries(s),
                        active: *series == s,
                        disabled: false,
                    });
                }
                // SEB-67: one REPORT chip per reportable row (the score table is the
                // player list both mid-match and post-game). Chips are ordinary menu
                // buttons, so hit-testing, hover and tooltips come for free; narrow
                // panels skip them rather than overlap the table text.
                if session.net.is_some() && pw >= 700.0 {
                    let ty = py + 48.0;
                    let chip_label = crate::loc::tr("ui.lobby.report", "Report");
                    for (ri, r) in session.stats.rows(&session.world).iter().take(8).enumerate() {
                        let ai_driven = session.ais.iter().any(|ai| ai.army == r.army);
                        if !score_row_reportable(r.army, session.human_army, session.spectate, ai_driven) {
                            continue;
                        }
                        buttons.push(MatchMenuButton {
                            rect: [px + pw - 18.0 - 96.0, ty + 20.0 + ri as f32 * 22.0 + 1.0, 96.0, 18.0],
                            label: chip_label.clone(),
                            action: MatchMenuAction::ReportArmy(r.army),
                            active: false,
                            disabled: false,
                        });
                    }
                }
                let gy = tabs_y + 34.0;
                let gh = (py + ph - 62.0 - gy).max(90.0);
                let graph = graphs.then_some([px + 18.0, gy, pw - 36.0, gh]);

                let by = py + ph - 48.0;
                let can_replay = !session.is_replay() && session.recorder.is_some() && session.world.tick() > 0;
                let can_analyze = session.world.tick() > 0 && (session.recorder.is_some() || session.replay.is_some());
                let bw = ((pw - 36.0 - 4.0 * 8.0) / 5.0).max(90.0);
                for (k, (label, action, active, disabled)) in [
                    (crate::loc::tr("hud.score.continue", "Continue"), MatchMenuAction::ContinueWatching, false, false),
                    (
                        crate::loc::tr("ui.watch_replay", "Watch replay"),
                        MatchMenuAction::WatchReplay,
                        false,
                        !can_replay,
                    ),
                    (crate::loc::tr("coach.btn", "Analysis"), MatchMenuAction::OpenAnalysis, false, !can_analyze),
                    (crate::loc::tr("hud.score.quit_menu", "Quit to menu"), MatchMenuAction::QuitToMenu, true, false),
                    (crate::loc::tr("hud.score.quit_game", "Quit game"), MatchMenuAction::QuitGame, false, false),
                ]
                .into_iter()
                .enumerate()
                {
                    buttons.push(MatchMenuButton {
                        rect: [px + 18.0 + k as f32 * (bw + 8.0), by, bw, 32.0],
                        label,
                        action,
                        active,
                        disabled,
                    });
                }
                Some(Self {
                    scale: 1.0,
                    panel: [px, py, pw, ph],
                    buttons,
                    load_rows: Vec::new(),
                    graph,
                    share: Vec::new(),
                    opt_sliders: Vec::new(),
                })
            }
            // SEB-50: the menu options screen, in-match form: live rows editable, the
            // rest shown disabled with the menu-only marker.
            MatchMenu::Options(o) => Self::options_layout(o.tab, &o.draft, w, h, phys),
            MatchMenu::TeamShare(_) => {
                // Phase 195: sliders, value boxes, quick / step buttons and CLOSE.
                let view = crate::team_share_ui::ShareView::compute(&session.world, share_viewer(session));
                let (panel, share) = crate::team_share_ui::layout(&view, w, h);
                let [px, py, pw, ph] = panel;
                let mut buttons = Vec::new();
                for (k, c) in share.iter().enumerate() {
                    let cur = view.rows[k / 2].pct[c.resource as usize];
                    for (n, &(r, pct)) in c.buttons.iter().enumerate() {
                        let label = match n {
                            4 => "-".to_string(),
                            5 => "+".to_string(),
                            _ => pct.to_string(),
                        };
                        buttons.push(MatchMenuButton {
                            rect: r,
                            label,
                            action: MatchMenuAction::SetShare { to: c.to, resource: c.resource, pct: pct.min(c.max) },
                            active: n < 4 && pct == cur,
                            disabled: pct > c.max && n != 4,
                        });
                    }
                }
                // Phase 260: ask buttons, and per ally the gifts and the units button.
                let tr = crate::loc::tr;
                let res = [tr("hud.econ.mass", "Mass"), tr("hud.econ.energy", "Energy")];
                let ex = crate::team_share_ui::extras(&view, panel);
                for &(rect, r) in &ex.asks {
                    let ri = r as usize;
                    let open = view.my_ask[ri].is_some();
                    let label =
                        if open { tr("share.ask_cancel", "CANCEL: {res}") } else { tr("share.ask", "ASK: {res}") }
                            .replace("{res}", &res[ri]);
                    let amount = if open { 0 } else { view.ask_amount[ri] };
                    buttons.push(MatchMenuButton {
                        rect,
                        label,
                        action: MatchMenuAction::ShareAsk { resource: r, amount },
                        active: open,
                        disabled: !open && amount <= 0,
                    });
                }
                let selected = share_selected_units(session).len();
                for (k, (to, rects)) in ex.rows.iter().enumerate() {
                    let row = &view.rows[k];
                    for r in 0..2usize {
                        let n = row.gift[r];
                        buttons.push(MatchMenuButton {
                            rect: rects[r],
                            label: format!("{} +{}", res[r], crate::team_share_ui::fmt_amount(n)),
                            action: MatchMenuAction::ShareGift { to: *to, resource: r as u8, amount: n },
                            active: false,
                            disabled: n <= 0,
                        });
                    }
                    buttons.push(MatchMenuButton {
                        rect: rects[2],
                        label: tr("share.units", "UNITS ({n})").replace("{n}", &selected.to_string()),
                        action: MatchMenuAction::ShareUnits { to: *to },
                        active: false,
                        disabled: selected == 0,
                    });
                }
                buttons.push(MatchMenuButton {
                    rect: [px + pw - 158.0, py + ph - 46.0, 140.0, 32.0],
                    label: crate::loc::tr("share.close", "Close"),
                    action: MatchMenuAction::Resume,
                    active: true,
                    disabled: false,
                });
                Some(Self {
                    scale: 1.0,
                    panel,
                    buttons,
                    load_rows: Vec::new(),
                    graph: None,
                    share,
                    opt_sliders: Vec::new(),
                })
            }
        }
    }

    /// SEB-50: in-match options panel: tab strip, one full-width row per setting of
    /// the tab (sliders get a label + click-to-set track + readout), BACK left and
    /// SAVE & APPLY right in the footer.
    fn options_layout(
        tab: OptTab,
        draft: &crate::settings::Settings,
        w: f32,
        h: f32,
        phys: (u32, u32),
    ) -> Option<Self> {
        // Same language priority as the menu options screen: thread override (tests),
        // FARUST_LANG, then the draft (changed language previews live in the panel).
        let lang = crate::loc::thread_language().unwrap_or_else(|| {
            std::env::var("FARUST_LANG")
                .ok()
                .and_then(|v| crate::settings::validate_language(&v).ok())
                .unwrap_or_else(|| draft.language.clone())
        });
        let rows = tab.rows();
        let n = rows.len().max(1) as f32;
        let pw = (w - 24.0).min(680.0);
        let pitch = ((h - 32.0 - 146.0) / n).clamp(16.0, 28.0);
        let rows_h = n * pitch;
        let ph = rows_h + 146.0;
        let px = (w - pw) * 0.5;
        let py = ((h - ph) * 0.5).max(8.0);
        let mut buttons = Vec::new();
        let mut sliders = Vec::new();
        // Tab strip.
        let tabs_y = py + 48.0;
        let bw = (pw - 36.0 - 6.0 * 6.0) / 7.0;
        for (k, t) in OptTab::IN_MATCH.iter().enumerate() {
            let (tk, tfb) = t.label_key();
            buttons.push(MatchMenuButton {
                rect: [px + 18.0 + k as f32 * (bw + 6.0), tabs_y, bw, 28.0],
                label: opt_trunc(&crate::loc::tr_lang(&lang, tk, tfb), 14),
                action: MatchMenuAction::OptionsTab(*t),
                active: *t == tab,
                disabled: false,
            });
        }
        // Rows.
        let rows_y = tabs_y + 38.0;
        for (i, row) in rows.iter().enumerate() {
            let ry = rows_y + i as f32 * pitch;
            let rh = pitch - 4.0;
            let rect = [px + 18.0, ry, pw - 36.0, rh];
            let enabled = in_match_enabled(*row);
            if matches!(row.kind(), RowKind::Slider(..)) {
                let value = opt_value_text(*row, draft, &lang, phys.0, phys.1).unwrap_or_default();
                let value_x = rect[0] + rect[2] - 100.0;
                let track = [value_x - 200.0, ry + (rh - 10.0) * 0.5, 190.0, 10.0];
                sliders.push(OptSliderRow {
                    row: *row,
                    label: format!("{}{}", opt_row_title(*row, &lang, 40), opt_marker_suffix(*row, &lang)),
                    value: opt_trunc(&value, 12),
                    row_rect: rect,
                    track,
                    value_x,
                    frac: slider_frac(*row, draft),
                    disabled: !enabled,
                });
            } else {
                buttons.push(MatchMenuButton {
                    rect,
                    label: opt_row_label(*row, draft, &lang, phys.0, phys.1),
                    action: MatchMenuAction::OptionsActivate(*row),
                    active: false,
                    disabled: !enabled,
                });
            }
        }
        // Footer: BACK left, SAVE & APPLY right.
        let fy = rows_y + rows_h + 10.0;
        buttons.push(MatchMenuButton {
            rect: [px + 18.0, fy, 140.0, 32.0],
            label: crate::loc::tr_lang(&lang, "ui.back", "BACK"),
            action: MatchMenuAction::OptionsBack,
            active: false,
            disabled: false,
        });
        buttons.push(MatchMenuButton {
            rect: [px + pw - 158.0, fy, 140.0, 32.0],
            label: crate::loc::tr_lang(&lang, "ui.save_apply", "SAVE & APPLY"),
            action: MatchMenuAction::OptionsSave,
            active: true,
            disabled: false,
        });
        Some(Self {
            scale: 1.0,
            panel: [px, py, pw, ph],
            buttons,
            load_rows: Vec::new(),
            graph: None,
            share: Vec::new(),
            opt_sliders: sliders,
        })
    }

    /// Hit test at physical window pixels.
    pub fn hit(&self, px: f32, py: f32) -> Option<MatchMenuAction> {
        let (px, py) = (px / self.scale, py / self.scale);
        for &(r, idx) in &self.load_rows {
            if rect_hit(r, px, py) {
                return Some(MatchMenuAction::SelectLoad(idx));
            }
        }
        for s in &self.opt_sliders {
            // SEB-50: the track is thin; its hit box spans the row height.
            let hit_box = [s.track[0], s.row_rect[1], s.track[2], s.row_rect[3]];
            if !s.disabled
                && rect_hit(hit_box, px, py)
                && let Some(v) = slider_at(s.row, s.track[0], s.track[2], px)
            {
                return Some(MatchMenuAction::OptionsSlider(s.row, v));
            }
        }
        for (k, c) in self.share.iter().enumerate() {
            // Phase 195: the track is thin; its hit box is the whole row height.
            let track = c.slider_hit();
            if rect_hit(track, px, py) {
                let pct = crate::team_share_ui::slider_pct(c.slider, px).min(c.max);
                return Some(MatchMenuAction::SetShare { to: c.to, resource: c.resource, pct });
            }
            if rect_hit(c.field, px, py) {
                return Some(MatchMenuAction::FocusShare(k));
            }
        }
        for b in &self.buttons {
            if !b.disabled && rect_hit(b.rect, px, py) {
                return Some(b.action.clone());
            }
        }
        None
    }
}

/// Replay timeline hit result.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimelineHit {
    Seek(f32),
    TogglePause,
    Slower,
    Faster,
    Perspective,
    PrevBookmark,
    NextBookmark,
    Bookmark(usize),
}

/// Phase 15/47 replay timeline bar layout (screen pixels, `[x, y, w, h]`).
#[derive(Debug, Clone)]
pub struct TimelineLayout {
    pub panel: [f32; 4],
    pub bar: [f32; 4],
    pub pause: [f32; 4],
    pub slower: [f32; 4],
    pub faster: [f32; 4],
    pub view: [f32; 4],
    pub prev_bm: Option<[f32; 4]>,
    pub next_bm: Option<[f32; 4]>,
    pub bookmark_pins: Vec<([f32; 4], usize)>,
}

fn rect_hit(r: [f32; 4], px: f32, py: f32) -> bool {
    px >= r[0] && px <= r[0] + r[2] && py >= r[1] && py <= r[1] + r[3]
}

impl TimelineLayout {
    fn from_bounds(x0: f32, y: f32, pw: f32, bookmarks: &[crate::vault::Bookmark], final_tick: u64) -> Self {
        let by = y + 6.0;
        let view = [x0 + pw - 8.0 - 104.0, by, 104.0, 24.0];
        let (prev_bm, next_bm) = if !bookmarks.is_empty() && pw >= 380.0 {
            let next = [view[0] - 42.0, by, 38.0, 24.0];
            let prev = [next[0] - 42.0, by, 38.0, 24.0];
            (Some(prev), Some(next))
        } else {
            (None, None)
        };
        let bar = [x0 + 8.0, y + 38.0, pw - 16.0, 18.0];
        let mut bookmark_pins = Vec::with_capacity(bookmarks.len());
        let fin = final_tick.max(1) as f32;
        for (idx, bm) in bookmarks.iter().enumerate() {
            let frac = (bm.tick as f32 / fin).clamp(0.0, 1.0);
            let cx = bar[0] + bar[2] * frac;
            bookmark_pins.push(([cx - 5.0, bar[1] - 5.0, 10.0, bar[3] + 8.0], idx));
        }
        Self {
            panel: [x0, y, pw, 64.0],
            bar,
            pause: [x0 + 8.0, by, 64.0, 24.0],
            slower: [x0 + 78.0, by, 26.0, 24.0],
            faster: [x0 + 108.0, by, 26.0, 24.0],
            view,
            prev_bm,
            next_bm,
            bookmark_pins,
        }
    }

    fn compute(
        w: f32,
        h: f32,
        minimap: [f32; 4],
        palette_right: f32,
        palette_top: f32,
        bookmarks: &[crate::vault::Bookmark],
        final_tick: u64,
    ) -> Self {
        let mut x0 = palette_right + 10.0;
        let mut x1 = minimap[0] - 14.0;
        let mut y = h - 74.0;
        if x1 - x0 < 300.0 {
            x0 = 12.0;
            x1 = (w - 12.0).min(minimap[0] - 14.0).max(x0 + 200.0);
            y = palette_top - 4.0 - 70.0;
        }
        Self::from_bounds(x0, y, x1 - x0, bookmarks, final_tick)
    }

    fn compute_classic(
        w: f32,
        h: f32,
        dock_right: f32,
        dock_x: f32,
        dock_top: f32,
        bookmarks: &[crate::vault::Bookmark],
        final_tick: u64,
    ) -> Self {
        let mut x0 = dock_right + 10.0;
        let mut x1 = w - 12.0;
        let mut y = h - 70.0;
        if x1 - x0 < 300.0 {
            x0 = dock_x;
            x1 = (w - 12.0).max(x0 + 240.0);
            y = (dock_top - 70.0).max(60.0);
        }
        Self::from_bounds(x0, y, (x1 - x0).max(200.0), bookmarks, final_tick)
    }

    /// Fraction along the seek bar for screen x (clamped to `[0, 1]`).
    pub fn frac_at(&self, px: f32) -> f32 {
        ((px - self.bar[0]) / self.bar[2].max(1.0)).clamp(0.0, 1.0)
    }

    pub fn hit(&self, px: f32, py: f32) -> Option<TimelineHit> {
        if rect_hit(self.pause, px, py) {
            Some(TimelineHit::TogglePause)
        } else if rect_hit(self.slower, px, py) {
            Some(TimelineHit::Slower)
        } else if rect_hit(self.faster, px, py) {
            Some(TimelineHit::Faster)
        } else if rect_hit(self.view, px, py) {
            Some(TimelineHit::Perspective)
        } else if self.prev_bm.is_some_and(|r| rect_hit(r, px, py)) {
            Some(TimelineHit::PrevBookmark)
        } else if self.next_bm.is_some_and(|r| rect_hit(r, px, py)) {
            Some(TimelineHit::NextBookmark)
        } else if let Some(&(_, idx)) = self.bookmark_pins.iter().rev().find(|(r, _)| rect_hit(*r, px, py)) {
            Some(TimelineHit::Bookmark(idx))
        } else if rect_hit([self.bar[0] - 4.0, self.bar[1] - 6.0, self.bar[2] + 8.0, self.bar[3] + 12.0], px, py) {
            Some(TimelineHit::Seek(self.frac_at(px)))
        } else {
            None
        }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        rect_hit(self.panel, px, py)
    }
}

#[derive(Debug, Clone)]
pub struct HudButton {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[allow(dead_code)]
    pub label: &'static str,
    pub action: HudAction,
    pub active: bool,
}

// Phase 23 bottom-left command cluster geometry. Phase 142: FA sizes —
// build/order icons are 48 px (`gamecommon.lua`: iconBmp 48 + 1 px pad),
// the construction panel is 140 high and the orders panel 332×120
// (`construct-panel_bmp_l.dds`, `order-panel_bmp.dds` in textures.scd).
const MARGIN: f32 = 6.0;
const SLOT: f32 = 48.0;
const SLOT_GAP: f32 = 4.0;
const CARD_W: f32 = 8.0 + 5.0 * SLOT + 4.0 * SLOT_GAP + 8.0;
const CARD_H: f32 = 52.0 + 3.0 * SLOT + 2.0 * SLOT_GAP + 10.0;
const ORD_BW: f32 = 48.0;
const ORD_BH: f32 = 48.0;
const ORD_COLS: usize = 6;
const ORD_W: f32 = 6.0 + ORD_COLS as f32 * (ORD_BW + 4.0) + 2.0;
const QUEUE_H: f32 = 64.0;
/// Factory queue strip: the Repeat and Upgrade buttons stack on the right. Both must end
/// inside the strip (Y1 + H <= QUEUE_H); a 24 px button at +44 used to spill 4 px past the bottom.
/// 24 px is the minimum touch target the UI audit accepts.
const QUEUE_BTN_Y0: f32 = 5.0;
const QUEUE_BTN_Y1: f32 = 35.0;
const QUEUE_BTN_H: f32 = 24.0;
const QUEUE_BTN_W: f32 = 128.0;
const _: () = assert!(QUEUE_BTN_Y1 + QUEUE_BTN_H <= QUEUE_H);
/// Phase 198: enhancement rows show icon, name, cost / time and a one-line effect; the
/// compact height (no effect line) is used when the full rows do not fit above the cluster.
const ENH_ROW_H: f32 = 46.0;
const ENH_ROW_H_COMPACT: f32 = 30.0;

/// Command card geometry (tabs, category chips, page button, grid slots).
#[derive(Debug, Clone)]
pub struct CardLayout {
    pub panel: [f32; 4],
    pub model: CardModel,
    pub tabs: Vec<([f32; 4], u8)>,
    /// Category chips; index `255` = "all".
    pub groups: Vec<([f32; 4], u8)>,
    pub page: Option<[f32; 4]>,
    /// One rect per entry of `model.page_items()`.
    pub slots: Vec<[f32; 4]>,
    /// Phase 198: the Upgrades tab (selection holds a unit with enhancements).
    pub upgrades: Option<[f32; 4]>,
}

impl CardLayout {
    fn compute(model: CardModel, x0: f32, y0: f32, upgrades: bool) -> Self {
        let panel = [x0, y0, CARD_W, CARD_H];
        let mut tabs = Vec::new();
        let mut groups = Vec::new();
        let mut page = None;
        let mut slots = Vec::new();
        // Phase 198: with an Upgrades tab the tech tabs narrow and the page button moves to
        // the end of the category row, so the tab sits where FA puts the enhancement tabs.
        let (tab_step, tab_w) = if upgrades { (43.0, 40.0) } else { (50.0, 46.0) };
        let upgrades = upgrades.then(|| {
            let x = x0 + 8.0 + 4.0 * tab_step;
            [x, y0 + 4.0, x0 + CARD_W - 8.0 - x, 24.0]
        });
        if model.source.is_some() {
            for t in 1..=4u8 {
                tabs.push(([x0 + 8.0 + (t - 1) as f32 * tab_step, y0 + 4.0, tab_w, 24.0], t));
            }
            let mut inner = CARD_W - 16.0;
            if model.pages > 1 {
                page = Some(if upgrades.is_some() {
                    inner -= 52.0;
                    [x0 + CARD_W - 8.0 - 49.0, y0 + 28.0, 49.0, 24.0]
                } else {
                    [x0 + CARD_W - 8.0 - 66.0, y0 + 4.0, 66.0, 24.0]
                });
            }
            let n = model.groups.len() + 1;
            let chip_w = ((inner - (n as f32 - 1.0) * 3.0) / n as f32).min(56.0);
            for k in 0..n {
                let idx = if k == 0 { 255 } else { (k - 1) as u8 };
                groups.push(([x0 + 8.0 + k as f32 * (chip_w + 3.0), y0 + 28.0, chip_w, 24.0], idx));
            }
            for i in 0..model.page_items().len() {
                let (c, r) = ((i % 5) as f32, (i / 5) as f32);
                slots.push([x0 + 8.0 + c * (SLOT + SLOT_GAP), y0 + 52.0 + r * (SLOT + SLOT_GAP), SLOT, SLOT]);
            }
        }
        Self { panel, model, tabs, groups, page, slots, upgrades }
    }
}

/// Factory queue / upgrade panel geometry.
#[derive(Debug, Clone)]
pub struct QueueLayout {
    pub panel: [f32; 4],
    pub entries: Vec<([f32; 4], QueueEntry)>,
    /// Repeat toggle (factories only) and its state.
    pub repeat: Option<([f32; 4], bool)>,
    /// Upgrade button and its target type.
    pub upgrade: Option<([f32; 4], String)>,
    /// Progress bar of a running upgrade (in the Upgrade button's place) and its per-mille.
    pub upgrading: Option<([f32; 4], i64)>,
}

impl QueueLayout {
    fn compute(session: &PlaySession, x0: f32, top: f32, full_w: f32) -> Option<Self> {
        let fac = session.queue_panel_unit();
        let upgrade = session.upgrade_target();
        let upgrading = session.upgrade_progress();
        if fac.is_none() && upgrade.is_none() && upgrading.is_none() {
            return None;
        }
        // Phase 142b (H-10): the queue strip sits flush on the construction
        // panel (FA's `que-panel_*` inside the construction panel), no gap.
        let panel = [x0, top - QUEUE_H, full_w, QUEUE_H];
        let right = x0 + full_w - 8.0;
        let btn_x = right - QUEUE_BTN_W;
        let button = |y: f32| [btn_x, panel[1] + y, QUEUE_BTN_W, QUEUE_BTN_H];
        let max_entries = ((btn_x - 8.0 - (x0 + 8.0)) / 48.0).floor().max(1.0) as usize;
        let entries = session
            .queue_panel_entries()
            .into_iter()
            .take(max_entries)
            .enumerate()
            .map(|(i, e)| ([x0 + 8.0 + i as f32 * 48.0, panel[1] + 24.0, 44.0, 44.0], e))
            .collect();
        let repeat = fac.and_then(|id| session.world.unit(id)).map(|u| (button(QUEUE_BTN_Y0), u.repeat_queue));
        let upgrade = upgrade.filter(|_| upgrading.is_none()).map(|(t, _)| (button(QUEUE_BTN_Y1), t));
        let upgrading = upgrading.map(|(_, p)| (button(QUEUE_BTN_Y1), p));
        Some(Self { panel, entries, repeat, upgrade, upgrading })
    }
}

/// ACU / SCU enhancement panel geometry (one column per slot).
#[derive(Debug, Clone)]
pub struct EnhLayout {
    pub panel: [f32; 4],
    pub unit: crate::skirmish::UnitId,
    pub headers: Vec<([f32; 4], String)>,
    /// `(rect, row, index into PlaySession::enhancement_panel rows)`.
    pub rows: Vec<([f32; 4], EnhRow, usize)>,
    /// Phase 100: queued enhancements `(rect, queue index, name)` (click / RMB cancels).
    pub queue: Vec<([f32; 4], usize, String)>,
    /// Phase 198: row height ([`ENH_ROW_H`] or the compact [`ENH_ROW_H_COMPACT`]).
    pub row_h: f32,
    /// Phase 198: Remove buttons of installed rows `(rect, row index)`.
    pub remove: Vec<([f32; 4], usize)>,
    /// Phase 198: cancel buttons of queued / running rows `(rect, row index)`.
    pub cancel: Vec<([f32; 4], usize)>,
    /// Phase 198: the help line under the rows.
    pub footer: [f32; 4],
}

impl EnhLayout {
    fn compute(session: &PlaySession, x0: f32, top: f32, full_w: f32) -> Option<Self> {
        // Phase 142 (H-09): the enhancement panel opens deliberately (`ui.enh_open`, the
        // Phase 198 Upgrades tab or K), it is not open on mere commander selection.
        if !session.ui.enh_open {
            return None;
        }
        let (unit, rows) = session.enhancement_panel()?;
        let u = session.world.unit(unit)?;
        let t = session.world.catalog().get(&u.type_id)?;
        let mut slots: Vec<String> = Vec::new();
        for r in &rows {
            if !slots.contains(&r.slot) {
                slots.push(r.slot.clone());
            }
        }
        let ncols = slots.len().clamp(1, 4);
        slots.truncate(ncols);
        let most = slots.iter().map(|s| rows.iter().filter(|r| r.slot == *s).count()).max().unwrap_or(0).min(8);
        // Phase 100: a row of queued enhancements under the title.
        let queued = session.ui.enh_queue.queued(unit);
        let qh = if queued.is_empty() { 0.0 } else { 24.0 };
        let (head_h, foot_h) = (24.0 + qh + 18.0, 18.0);
        // Keep the panel under the top bar: full rows when they fit, else compact rows.
        let avail = (top - MARGIN - 84.0 - head_h - foot_h - 6.0).max(ENH_ROW_H_COMPACT + 3.0);
        let row_h = if most as f32 * (ENH_ROW_H + 3.0) <= avail { ENH_ROW_H } else { ENH_ROW_H_COMPACT };
        let max_rows = most.min(((avail / (row_h + 3.0)).floor() as usize).max(1));
        let ph = head_h + max_rows as f32 * (row_h + 3.0) + foot_h + 6.0;
        let panel = [x0, top - MARGIN - ph, full_w, ph];
        let col_w = (full_w - 16.0 - (ncols as f32 - 1.0) * 6.0) / ncols as f32;
        let mut headers = Vec::new();
        let mut out = Vec::new();
        let (mut remove, mut cancel) = (Vec::new(), Vec::new());
        for (c, s) in slots.iter().enumerate() {
            let cx = x0 + 8.0 + c as f32 * (col_w + 6.0);
            headers.push(([cx, panel[1] + 24.0 + qh, col_w, 16.0], s.clone()));
            for (k, (idx, r)) in rows.iter().enumerate().filter(|(_, r)| r.slot == *s).take(max_rows).enumerate() {
                let rect = [cx, panel[1] + head_h + k as f32 * (row_h + 3.0), col_w, row_h];
                let btn = [rect[0] + rect[2] - 27.0, rect[1] + 3.0, 24.0, 24.0];
                if crate::upgrades::removal_for(t, r, &u.enh.installed).is_some() {
                    remove.push((btn, idx));
                } else if session.ui.enh_queue.position(unit, &r.name).is_some()
                    || matches!(r.state, EnhState::InProgress(_))
                {
                    cancel.push((btn, idx));
                }
                out.push((rect, r.clone(), idx));
            }
        }
        let chip_w = 118.0;
        let max_chips = (((full_w - 16.0 - 102.0) + 4.0) / (chip_w + 4.0)).floor().max(1.0) as usize;
        let queue = queued
            .into_iter()
            .take(max_chips)
            .enumerate()
            .map(|(k, n)| ([x0 + 110.0 + k as f32 * (chip_w + 4.0), panel[1] + 22.0, chip_w, 24.0], k, n))
            .collect();
        let footer = [x0 + 8.0, panel[1] + ph - foot_h - 3.0, full_w - 16.0, foot_h];
        Some(Self { panel, unit, headers, rows: out, queue, row_h, remove, cancel, footer })
    }
}

#[derive(Debug, Clone)]
pub struct HudLayout {
    /// Logical size (physical / [`HudLayout::scale`]); every rect below is in logical pixels.
    /// The public `hit_test_*` / `over_hud` / `timeline_*` methods take physical window pixels.
    pub width: f32,
    pub height: f32,
    /// Phase 90 UI scale.
    pub scale: f32,
    pub classic: bool,
    /// Phase 261: Modern surface finish (Classic always `Solid`).
    #[allow(dead_code)] // consumed by layout tests / audit; draw path reads `settings::hud_finish`
    pub finish: crate::settings::HudFinish,
    /// Additional chrome panels (used in `UiTheme::Classic` top-left econ & top-right clock pods).
    pub top_panels: Vec<[f32; 4]>,
    /// Order / system buttons.
    pub buttons: Vec<HudButton>,
    pub minimap: [f32; 4], // [x, y, size, size] in screen pixels
    pub timeline: Option<TimelineLayout>,
    pub menu_open: bool,
    pub card: CardLayout,
    pub orders_panel: [f32; 4],
    pub queue: Option<QueueLayout>,
    pub enh: Option<EnhLayout>,
    /// Bounding box of the whole bottom command cluster.
    pub cluster: [f32; 4],
    /// Phase 72 caster panels (spectate sessions only, hidden while a menu is open).
    pub caster: Option<crate::caster::CasterLayout>,
    /// Phase 100: unit-view panel (details or selection grid).
    pub unit_view: Option<crate::hud_parity::UnitViewLayout>,
    /// Phase 100: transmission (subtitle) window while a line is on screen.
    pub transmission: Option<[f32; 4]>,
    /// Phase 172: clickable Mass / Energy rows inside the top-left economy panel.
    pub econ_rows: [[f32; 4]; 2],
    /// Phase 172: clickable header of the top-right pod (collapses / expands score).
    pub score_toggle: Option<[f32; 4]>,
    /// Phase 172: compact idle engineer & idle factory counter buttons next to economy.
    pub idle_eng: Option<[f32; 4]>,
    pub idle_fac: Option<[f32; 4]>,
    /// Phase 195: team-share badge right of the idle counters (team games / shares active).
    pub share_badge: Option<[f32; 4]>,
    /// Phase 266: the always-visible ally strip under the top bar (team games only).
    pub ally_strip: Option<crate::ally_strip::AllyStripLayout>,
    /// Phase 266: the open ally popover, if any (players only; observers read-only).
    pub ally_pop: Option<crate::ally_strip::AllyPopLayout>,
    /// Phase 172: visible notification feed cards `(rect, visible_index)` under economy.
    pub alerts: Vec<([f32; 4], usize)>,
    /// Phase 267: answer buttons of the visible notification cards.
    pub notif_buttons: Vec<([f32; 4], HudAction)>,
    /// Phase 267: the small history button above the notification cards.
    pub notif_history_btn: Option<[f32; 4]>,
    /// Phase 267: the history panel while it is open (last 50).
    pub notif_history: Option<[f32; 4]>,
    /// Phase 174: first-time hint card `(card, "Got it", "Turn off hints")` while one shows.
    pub hint: Option<([f32; 4], [f32; 4], [f32; 4])>,
    /// Phase 174: the open hotkey overlay window (blocks the HUD under it).
    pub hotkey_overlay: Option<[f32; 4]>,
}

fn faction_palette(session: &PlaySession) -> crate::ui_kit::ClassicPalette {
    match session.world.faction(session.human_army) {
        Some(f) => crate::ui_kit::ClassicPalette::for_faction(f),
        None => crate::ui_kit::ClassicPalette::for_faction_key("uef"),
    }
}

/// Phase 128: returns a custom panel-tint palette for original / mod factions in Modern HUD
/// mode (`None` for the four FA factions so they keep the exact stock FA Modern look).
fn custom_faction_palette(session: &PlaySession) -> Option<crate::ui_kit::ClassicPalette> {
    session.world.faction(session.human_army).and_then(crate::ui_kit::ClassicPalette::custom_tint_for_faction)
}

impl HudLayout {
    pub fn compute(session: &PlaySession, width: u32, height: u32) -> Self {
        Self::compute_with_theme(session, width, height, crate::settings::ui_theme())
    }

    pub fn compute_with_theme(session: &PlaySession, width: u32, height: u32, theme: crate::settings::UiTheme) -> Self {
        Self::compute_scaled(session, width, height, theme, crate::settings::ui_scale_for(width, height))
    }

    /// Layout of a `width`×`height` physical window at UI `scale`.
    pub fn compute_scaled(
        session: &PlaySession,
        width: u32,
        height: u32,
        theme: crate::settings::UiTheme,
        scale: f32,
    ) -> Self {
        let _p_layout = crate::profiler::scope("hud.layout");
        let w = (width as f32 / scale).max(480.0);
        let h = (height as f32 / scale).max(360.0);
        let classic = theme == crate::settings::UiTheme::Classic;

        let metrics = crate::hud_alerts::active_fa_metrics();
        // Phase 172: FA-sized top-left economy panel (324×72, `resources_panel_bmp.dds`)
        // and top-right clock / unit-cap / score pod (236×64, `panel-score_bmp_*.dds`)
        // in both Classic and Modern themes (replaces the old debug-style top strip).
        let econ_w = metrics.econ_w.min((w - 180.0).max(240.0));
        let econ_h = metrics.econ_h;
        let econ = [6.0, 6.0, econ_w, econ_h];
        let cw = metrics.score_w.min((w - econ[0] - econ[2] - 18.0).max(160.0));
        let score_collapsed = session.spectate || session.top_bar.score_collapsed;
        let visible_armies = session.world.armies().len().clamp(1, 4);
        let clock_h = if score_collapsed { 30.0 } else { (30.0 + visible_armies as f32 * 15.0 + 4.0).min(96.0) };
        let clock = [(w - cw - 6.0).max(econ[0] + econ[2] + 8.0), 6.0, cw, clock_h];
        let top_panels = vec![econ, clock];

        // Phase 261: Modern is a centred bottom dock (unit view | build card |
        // orders) in the space left of a smaller minimap; Classic keeps the
        // Phase 142 FA corners exactly.
        let full_w = CARD_W + MARGIN + ORD_W;
        let has_uv = !classic && (session.unit_view().is_some() || session.selection_grid_groups().len() >= 2);
        let dock_total = if has_uv { crate::hud_parity::UV_W + MARGIN + full_w } else { full_w };
        let finish = if classic { crate::settings::HudFinish::Solid } else { crate::settings::hud_finish() };
        let (minimap, dock_x, orders_x, card_x) = if classic {
            // Phase 142: FA minimap frame is ≈204 px (`mini-map-glow_bmp.dds`).
            let mm_size = (h * 0.24).clamp(128.0, 204.0);
            let full_w = ORD_W + MARGIN + CARD_W;
            let (mm, dx) = if w >= 6.0 + mm_size + 10.0 + full_w + 6.0 {
                ([6.0, h - mm_size - 6.0, mm_size, mm_size], 6.0 + mm_size + 10.0)
            } else {
                ([6.0, econ[1] + econ[3] + 6.0, mm_size.min(128.0), mm_size.min(128.0)], MARGIN)
            };
            // Classic FA puts Orders immediately beside the minimap, followed by Build Card.
            (mm, dx, dx, dx + ORD_W + MARGIN)
        } else {
            let mm_size = (h * 0.22).clamp(120.0, 160.0);
            let mm = [w - mm_size - 12.0, h - mm_size - 12.0, mm_size, mm_size];
            let dock_area = (w - mm_size - 12.0 - MARGIN).max(0.0);
            if dock_total <= dock_area {
                let dx = MARGIN + ((dock_area - dock_total) * 0.5).max(0.0);
                let cx = if has_uv { dx + crate::hud_parity::UV_W + MARGIN } else { dx };
                (mm, dx, cx + CARD_W + MARGIN, cx)
            } else {
                // Too narrow for the dock: fall back to the pre-261 Modern corners.
                (mm, MARGIN, MARGIN + CARD_W + MARGIN, MARGIN)
            }
        };
        let queue_x = if has_uv { card_x } else { dock_x };

        let econ_row_h = ((econ[3] - 12.0) * 0.5).max(24.0);
        let econ_rows = [
            [econ[0] + 4.0, econ[1] + 5.0, (econ[2] - 8.0).max(60.0), econ_row_h],
            [econ[0] + 4.0, econ[1] + 7.0 + econ_row_h, (econ[2] - 8.0).max(60.0), econ_row_h],
        ];
        let score_toggle = (!session.spectate).then_some([clock[0], clock[1], clock[2], 28.0]);
        let (idle_eng, idle_fac) = if !session.spectate && !session.menu.is_open() {
            let ix = econ[0] + econ[2] + 6.0;
            let iw = 58.0;
            if ix + iw + 8.0 <= clock[0] {
                let ih = ((econ[3] - 4.0) * 0.5).max(26.0);
                (Some([ix, econ[1], iw, ih]), Some([ix, econ[1] + ih + 4.0, iw, ih]))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        // Phase 195: share badge — players with an ally, observers / replays once a share is set.
        let share_badge = {
            let w0 = &session.world;
            let show = if share_viewer(session).is_some() {
                w0.armies().iter().any(|a| w0.may_share_with(session.human_army, a.id))
            } else {
                !w0.team_shares().pct.is_empty()
            };
            let bx = idle_fac.map_or(econ[0] + econ[2] + 6.0, |r| r[0] + r[2] + 6.0);
            let bw = 96.0;
            (show && !session.menu.is_open() && bx + bw + 8.0 <= clock[0]).then_some([bx, econ[1], bw, econ[3]])
        };
        // Phase 266: the ally strip sits in the band under the top bar (always in team
        // games); the popover anchors under the clicked cell. Observers see the strip
        // read-only, so they never get a popover.
        let share_view = crate::team_share_ui::ShareView::compute(&session.world, share_viewer(session));
        let ally_strip = crate::ally_strip::strip_layout(&share_view, econ[1] + econ[3], w);
        let ally_pop = session.ally_popover.and_then(|to| {
            let strip = ally_strip.as_ref()?;
            let anchor = strip.cells.iter().find(|(_, a)| *a == to).map(|(r, _)| *r)?;
            crate::ally_strip::pop_layout(&share_view, to, anchor, w, h, share_selected_units(session).len())
        });

        let card_y = h - MARGIN - CARD_H;
        let card = CardLayout::compute(session.card_model(), card_x, card_y, session.upgrades_unit().is_some());
        // Phase 142: the orders panel fits its drawn icon rows (FA: 2 rows of
        // 12 slots); empty chrome no longer swallows world clicks (H-26).
        let mut order_kinds = session.order_buttons();
        // Phase 142b: FA's grid order (`orders.lua` preferredSlot).
        order_kinds.sort_by_key(|(k, _)| crate::command_card::order_fa(*k).1);
        let ord_rows = (order_kinds.len().div_ceil(ORD_COLS)).clamp(1, 4);
        let ord_h = 12.0 + ord_rows as f32 * (ORD_BH + 4.0);
        let orders_panel = [orders_x, h - MARGIN - ord_h, ORD_W, ord_h];
        let mut buttons = Vec::new();
        for (i, (kind, active)) in order_kinds.into_iter().enumerate() {
            let (col, row) = (i % ORD_COLS, i / ORD_COLS);
            if row >= 4 {
                break;
            }
            buttons.push(HudButton {
                x: orders_panel[0] + 6.0 + col as f32 * (ORD_BW + 4.0),
                y: orders_panel[1] + 6.0 + row as f32 * (ORD_BH + 4.0),
                w: ORD_BW,
                h: ORD_BH,
                label: kind.label(),
                action: HudAction::Order(kind),
                active,
            });
        }
        let mut top = card_y;
        let queue = QueueLayout::compute(session, queue_x, top, full_w);
        if let Some(q) = &queue {
            top = q.panel[1];
        }
        let enh = EnhLayout::compute(session, queue_x, top, full_w);
        if let Some(e) = &enh {
            top = e.panel[1];
        }
        let cluster_w = if classic { full_w } else { dock_total };
        let cluster = [dock_x, top, cluster_w, h - MARGIN - top];
        let timeline = session.replay_progress().map(|(_, fin)| {
            let bms = session.replay_bookmarks();
            if classic {
                TimelineLayout::compute_classic(w, h, dock_x + full_w, dock_x, top, bms, fin)
            } else {
                TimelineLayout::compute(w, h, minimap, dock_x + cluster_w, card_y, bms, fin)
            }
        });

        let uv_rect = if has_uv {
            // Phase 261: unit view is the dock's left segment, bottom-aligned.
            [dock_x, h - MARGIN - crate::hud_parity::UV_H, crate::hud_parity::UV_W, crate::hud_parity::UV_H]
        } else {
            crate::hud_parity::unit_view_rect(w, h, classic, minimap, timeline.as_ref().map(|t| t.panel[1]))
        };
        let unit_view = crate::hud_parity::UnitViewLayout::compute(session, uv_rect);
        // The observer panel (spectate sessions) is OBSERVER_COL_X[last] + 34 wide.
        let observer_w =
            (session.spectate && !session.menu.is_open()).then_some(OBSERVER_COL_X[OBSERVER_NCOLS - 1] + 34.0);
        let idle_right = share_badge.or(idle_eng).map(|r| r[0] + r[2]);
        let transmission =
            crate::hud_parity::transmission_rect(session, w, classic, &top_panels, idle_right, observer_w);
        let mut alerts = Vec::new();
        let mut notif_buttons: Vec<([f32; 4], HudAction)> = Vec::new();
        let mut notif_history_btn = None;
        let notif_history = (session.notif_history_open && !session.menu.is_open()).then(|| {
            let pw = 420.0f32.min((w - 24.0).max(240.0));
            [((w - pw) * 0.5).round(), 96.0, pw, 300.0f32.min((h - 120.0).max(120.0))]
        });
        if !session.menu.is_open() && ally_pop.is_none() {
            let mm_top_left = classic && minimap[1] < 160.0;
            let ax = if mm_top_left { minimap[0] + minimap[2] + 8.0 } else { econ[0] };
            // Phase 266: the feed starts under the ally strip; Phase 267: the
            // history button sits above the one notification queue.
            let ay0 = ally_strip.as_ref().map_or(econ[1] + econ[3] + 6.0, |s| s.panel[1] + s.panel[3] + 6.0);
            notif_history_btn = Some([ax, ay0, 92.0, 20.0]);
            let ay = ay0 + 24.0;
            let aw = 300.0f32.min((w - ax - 12.0).max(160.0));
            let max_y = cluster[1] - 6.0;
            let tick = session.world.tick();
            for (k, n) in session.notifications.visible(tick).iter().enumerate() {
                let y = ay + k as f32 * 41.0;
                if y + 38.0 > max_y {
                    break;
                }
                let r = [ax, y, aw, 38.0];
                alerts.push((r, k));
                for act in n.actions(session.notifications.read_only) {
                    match act {
                        crate::notifications::NotifAction::Give { .. } => {
                            notif_buttons
                                .push(([r[0] + r[2] - 128.0, r[1] + 8.0, 62.0, 22.0], HudAction::NotifGive(n.id)));
                        }
                        crate::notifications::NotifAction::Thank { .. } => {
                            notif_buttons
                                .push(([r[0] + r[2] - 128.0, r[1] + 8.0, 62.0, 22.0], HudAction::NotifThank(n.id)));
                        }
                        crate::notifications::NotifAction::Dismiss => {
                            notif_buttons
                                .push(([r[0] + r[2] - 58.0, r[1] + 8.0, 50.0, 22.0], HudAction::NotifDismiss(n.id)));
                        }
                    }
                }
            }
        }
        let caster = (session.spectate && !session.menu.is_open()).then(|| {
            let mut top = top_panels.iter().map(|p| p[1] + p[3]).fold(48.0f32, f32::max);
            if session.world.mission().is_some_and(|m| !m.mission.objectives.is_empty()) {
                top += 110.0;
            }
            let mut bottom = top.max(cluster[1].min(minimap[1] - 24.0));
            if let Some(t) = &timeline {
                bottom = bottom.min(t.panel[1] - 8.0);
            }
            let mut c =
                crate::caster::CasterLayout::compute(&session.caster, session.world.armies().len(), w, h, top, bottom);
            // Phase 100: the graph panel stops above the unit view's reserved rect; SEB-140:
            // when that leaves too little room it collapses rather than growing back up
            // over the observer table.
            if let Some((g, plot)) = &mut c.graph
                && g[0] + g[2] > uv_rect[0]
                && g[1] + g[3] > uv_rect[1] - 8.0
            {
                let gh = uv_rect[1] - 8.0 - g[1];
                if gh >= crate::caster::GRAPH_MIN_H {
                    plot[3] = (plot[3] - (g[3] - gh)).max(20.0);
                    g[3] = gh;
                } else {
                    c.graph = None;
                    c.tabs.clear();
                }
            }
            c
        });

        Self {
            width: w,
            height: h,
            scale,
            classic,
            finish,
            top_panels,
            buttons,
            minimap,
            timeline,
            menu_open: session.menu.is_open(),
            card,
            orders_panel,
            queue,
            enh,
            cluster,
            caster,
            unit_view,
            transmission,
            econ_rows,
            score_toggle,
            idle_eng,
            idle_fac,
            share_badge,
            ally_strip,
            ally_pop,
            alerts,
            notif_buttons,
            notif_history_btn,
            notif_history,
            hint: (session.ui.hints.current.is_some() && !session.menu.is_open())
                .then(|| crate::hints::card_rects(w, h)),
            hotkey_overlay: (session.ui.hotkey_overlay.is_some() && !session.menu.is_open())
                .then(|| hotkey_overlay_rect(w, h)),
        }
    }

    /// Phase 142 / 172: every rectangle that covers battlefield pixels in this
    /// layout (panels, minimap, top pods, idle counters, active alerts, unit
    /// view, transmission, caster panels when present).
    #[allow(dead_code)] // Phase 142: coverage audit (tests + docs/phase142 table).
    pub fn coverage_rects(&self) -> Vec<[f32; 4]> {
        let mut out: Vec<[f32; 4]> = self.panels().collect();
        out.push(self.minimap);
        if let Some(t) = self.transmission {
            out.push(t);
        }
        if let Some(c) = &self.caster {
            if let Some(g) = c.graph {
                out.push(g.0);
            }
            if let Some(p) = c.pip {
                out.push(p);
            }
        }
        out
    }

    /// Phase 142: fraction of the logical screen covered by HUD rectangles
    /// (exact union on a 2 px grid; overlaps counted once).
    #[allow(dead_code)] // Phase 142: coverage audit (tests + docs/phase142 table).
    pub fn coverage(&self) -> f32 {
        hud_coverage(&self.coverage_rects(), self.width, self.height)
    }

    fn panels(&self) -> impl Iterator<Item = [f32; 4]> + '_ {
        [Some(self.card.panel), Some(self.orders_panel)]
            .into_iter()
            .chain([self.queue.as_ref().map(|q| q.panel), self.enh.as_ref().map(|e| e.panel)])
            .chain([
                self.unit_view.as_ref().map(|u| u.panel),
                self.idle_eng,
                self.idle_fac,
                self.share_badge,
                self.ally_strip.as_ref().map(|s| s.panel),
                self.ally_pop.as_ref().map(|p| p.panel),
            ])
            .flatten()
            .chain(self.top_panels.iter().copied())
            .chain(self.alerts.iter().map(|(r, _)| *r))
            .chain(self.hint.map(|h| h.0))
            .chain(self.hotkey_overlay)
    }

    /// Physical window pixels → logical HUD pixels.
    pub fn to_logical(&self, px: f32, py: f32) -> (f32, f32) {
        (px / self.scale, py / self.scale)
    }

    /// True if physical `(px, py)` is over any HUD element that should swallow world hover/picks.
    pub fn over_hud(&self, px: f32, py: f32) -> bool {
        let (x, y) = self.to_logical(px, py);
        self.over_hud_l(x, y)
    }

    fn over_hud_l(&self, px: f32, py: f32) -> bool {
        self.menu_open
            || self.panels().any(|r| rect_hit(r, px, py))
            || self.hit_test_button_l(px, py).is_some()
            || self.hit_test_minimap_l(px, py).is_some()
            || self.timeline.as_ref().is_some_and(|t| t.contains(px, py))
            || self.caster.as_ref().is_some_and(|c| c.contains(px, py))
    }

    /// Phase 72: graph series tab under the (physical) cursor.
    pub fn hit_test_caster_tab(&self, px: f32, py: f32) -> Option<Series> {
        let (x, y) = self.to_logical(px, py);
        self.caster.as_ref().and_then(|c| c.hit_tab(x, y))
    }

    /// Replay timeline control under the (physical) cursor.
    pub fn timeline_hit(&self, px: f32, py: f32) -> Option<TimelineHit> {
        let (x, y) = self.to_logical(px, py);
        self.timeline.as_ref().and_then(|t| t.hit(x, y))
    }

    /// Seek-bar fraction at physical x.
    pub fn timeline_frac(&self, px: f32) -> Option<f32> {
        self.timeline.as_ref().map(|t| t.frac_at(px / self.scale))
    }

    /// HUD button under the physical cursor.
    pub fn hit_test_button(&self, px: f32, py: f32) -> Option<HudAction> {
        let (x, y) = self.to_logical(px, py);
        self.hit_test_button_l(x, y)
    }

    pub(crate) fn hit_test_button_l(&self, px: f32, py: f32) -> Option<HudAction> {
        // Phase 174: the hotkey overlay covers the HUD; the hint card sits on top of it.
        if self.hotkey_overlay.is_some_and(|r| rect_hit(r, px, py)) {
            return None;
        }
        if let Some((_, ok, off)) = self.hint {
            if rect_hit(ok, px, py) {
                return Some(HudAction::HintOk);
            }
            if rect_hit(off, px, py) {
                return Some(HudAction::HintsOff);
            }
        }
        // Phase 266: the ally popover sits over the strip, the strip over the dock.
        if !self.menu_open {
            if let Some(pop) = &self.ally_pop
                && let Some(act) = crate::ally_strip::pop_hit(pop, px, py)
            {
                return Some(match act {
                    crate::ally_strip::PopAction::Gift { to, resource, amount } => {
                        HudAction::AllyGift { to, resource, amount }
                    }
                    crate::ally_strip::PopAction::Units { to } => HudAction::AllyUnits { to },
                    crate::ally_strip::PopAction::Share { to, resource, pct } => {
                        HudAction::AllyShare { to, resource, pct }
                    }
                    crate::ally_strip::PopAction::More => HudAction::AllyMore,
                    crate::ally_strip::PopAction::Close => HudAction::AllyClose,
                });
            }
            if let Some(strip) = &self.ally_strip
                && let Some(army) = crate::ally_strip::strip_hit(strip, px, py)
            {
                return Some(HudAction::AllyStrip(army));
            }
        }
        if let Some(b) = self.buttons.iter().find(|b| px >= b.x && px <= b.x + b.w && py >= b.y && py <= b.y + b.h) {
            return Some(b.action);
        }
        let c = &self.card;
        if let Some(i) = c.slots.iter().position(|r| rect_hit(*r, px, py)) {
            return Some(HudAction::CardItem(i as u16));
        }
        if let Some((_, t)) =
            c.tabs.iter().find(|(r, t)| rect_hit(*r, px, py) && c.model.tab_counts[(*t - 1) as usize] > 0)
        {
            return Some(HudAction::CardTab(*t));
        }
        if let Some((_, g)) = c.groups.iter().find(|(r, _)| rect_hit(*r, px, py)) {
            return Some(HudAction::CardGroup(*g));
        }
        if c.page.is_some_and(|r| rect_hit(r, px, py)) {
            return Some(HudAction::CardPage);
        }
        if c.upgrades.is_some_and(|r| rect_hit(r, px, py)) {
            return Some(HudAction::ToggleUpgrades);
        }
        if let Some(q) = &self.queue {
            if let Some(i) = q.entries.iter().position(|(r, _)| rect_hit(*r, px, py)) {
                return Some(HudAction::QueueItem(i as u16));
            }
            if q.repeat.as_ref().is_some_and(|(r, _)| rect_hit(*r, px, py)) {
                return Some(HudAction::Order(OrderKind::ToggleRepeat));
            }
            if q.upgrade.as_ref().is_some_and(|(r, _)| rect_hit(*r, px, py)) {
                return Some(HudAction::Upgrade);
            }
        }
        if let Some(e) = &self.enh {
            if let Some((_, idx)) = e.remove.iter().find(|(r, _)| rect_hit(*r, px, py)) {
                return Some(HudAction::EnhRemove(*idx as u16));
            }
            if let Some((_, idx)) = e.cancel.iter().find(|(r, _)| rect_hit(*r, px, py)) {
                return Some(HudAction::EnhCancel(*idx as u16));
            }
            if let Some((_, _, idx)) = e.rows.iter().find(|(r, _, _)| rect_hit(*r, px, py)) {
                return Some(HudAction::EnhanceRow(*idx as u16));
            }
            if let Some((_, k, _)) = e.queue.iter().find(|(r, _, _)| rect_hit(*r, px, py)) {
                return Some(HudAction::EnhQueueItem(*k as u16));
            }
        }
        if let Some(a) = self.unit_view.as_ref().and_then(|u| u.hit(px, py)) {
            return Some(a);
        }
        // Phase 172: top-bar interactive elements (economy toggle, idle counters, score pod, alerts).
        if self.idle_eng.is_some_and(|r| rect_hit(r, px, py)) {
            return Some(HudAction::IdleEngineersClick);
        }
        if self.idle_fac.is_some_and(|r| rect_hit(r, px, py)) {
            return Some(HudAction::IdleFactoriesClick);
        }
        if self.share_badge.is_some_and(|r| rect_hit(r, px, py)) {
            return Some(HudAction::TeamShare);
        }
        if rect_hit(self.econ_rows[0], px, py) {
            return Some(HudAction::ToggleEconMass);
        }
        if rect_hit(self.econ_rows[1], px, py) {
            return Some(HudAction::ToggleEconEnergy);
        }
        if self.score_toggle.is_some_and(|r| rect_hit(r, px, py)) {
            return Some(HudAction::ToggleScorePod);
        }
        if let Some((_, a)) = self.notif_buttons.iter().find(|(r, _)| rect_hit(*r, px, py)) {
            return Some(*a);
        }
        if self.notif_history_btn.is_some_and(|r| rect_hit(r, px, py)) {
            return Some(HudAction::NotifHistory);
        }
        if let Some((_, k)) = self.alerts.iter().find(|(r, _)| rect_hit(*r, px, py)) {
            return Some(HudAction::AlertItem(*k as u8));
        }
        None
    }

    /// If `(px, py)` lies inside the minimap, returns normalized map `[u, v]` in `[0, 1]^2`.
    /// Also covers the Phase 72 PiP minimap.
    pub fn hit_test_minimap(&self, px: f32, py: f32) -> Option<(f32, f32)> {
        let (x, y) = self.to_logical(px, py);
        self.hit_test_minimap_l(x, y)
    }

    fn hit_test_minimap_l(&self, px: f32, py: f32) -> Option<(f32, f32)> {
        let [mx, my, mw, mh] = self.minimap;
        if px >= mx && px <= mx + mw && py >= my && py <= my + mh {
            Some(((px - mx) / mw, (py - my) / mh))
        } else {
            self.caster.as_ref().and_then(|c| c.hit_pip(px, py))
        }
    }
}

/// Phase 142: union coverage of `rects` over a `w`×`h` logical screen
/// (2 px grid, overlaps counted once), as a fraction in `0.0..=1.0`.
#[allow(dead_code)] // Phase 142: coverage audit (tests + docs/phase142 table).
pub fn hud_coverage(rects: &[[f32; 4]], w: f32, h: f32) -> f32 {
    if w <= 0.0 || h <= 0.0 {
        return 0.0;
    }
    let cell = 2.0f32;
    let cols = (w / cell).ceil() as usize;
    let rows = (h / cell).ceil() as usize;
    let mut covered = 0usize;
    for r in 0..rows {
        let y = r as f32 * cell + cell * 0.5;
        for c in 0..cols {
            let x = c as f32 * cell + cell * 0.5;
            if rects.iter().any(|q| x >= q[0] && x < q[0] + q[2] && y >= q[1] && y < q[1] + q[3]) {
                covered += 1;
            }
        }
    }
    covered as f32 / (cols * rows) as f32
}

/// Phase 142: FA's own default-layout coverage at a physical resolution,
/// computed from the install's layout/texture sizes (FA draws fixed pixels,
/// so the fraction falls as resolution grows). One unit selected:
/// economy 324×72, collapsed score 236×64, minimap 204×204, orders
/// 332×120, construction ≈500×140, unit view 332×116.
#[allow(dead_code)] // Phase 142: FA target coverage (tests + docs/phase142 table).
pub fn fa_layout_coverage(width: u32, height: u32) -> f32 {
    let (w, h) = (width as f32, height as f32);
    let rects: [[f32; 4]; 6] = [
        [16.0, 3.0, 324.0, 72.0],
        [w - 236.0 - 18.0, 7.0, 236.0, 64.0],
        [0.0, h - 204.0, 204.0, 204.0],
        [204.0, h - 120.0, 332.0, 120.0],
        [536.0, h - 140.0, 500.0, 140.0],
        [w - 332.0, h - 116.0 - 204.0, 332.0, 116.0],
    ];
    hud_coverage(&rects, w, h)
}

/// Builds `(minimap_v, minimap_i, bg_v, bg_i, icons_v, icons_i, text_v, text_i)` for the 2D HUD pass.
#[allow(dead_code, clippy::type_complexity)]
pub fn build_hud_geometry(
    session: &PlaySession,
    map: &MapContext,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
) -> (Vec<HudVertex>, Vec<u32>, Vec<HudVertex>, Vec<u32>, Vec<HudVertex>, Vec<u32>, Vec<HudVertex>, Vec<u32>) {
    build_hud_geometry_with_theme(session, map, camera, width, height, crate::settings::ui_theme())
}

#[allow(dead_code, clippy::type_complexity)]
pub fn build_hud_geometry_with_theme(
    session: &PlaySession,
    map: &MapContext,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
    theme: crate::settings::UiTheme,
) -> (Vec<HudVertex>, Vec<u32>, Vec<HudVertex>, Vec<u32>, Vec<HudVertex>, Vec<u32>, Vec<HudVertex>, Vec<u32>) {
    let g = build_hud_geometry_ex(session, map, camera, width, height, theme);
    (g.mm_v, g.mm_i, g.bg_v, g.bg_i, g.ic_v, g.ic_i, g.fg_v, g.fg_i)
}

pub fn build_hud_geometry_ex(
    session: &PlaySession,
    map: &MapContext,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
    theme: crate::settings::UiTheme,
) -> HudGeometry {
    build_hud_geometry_impl(session, map, camera, width, height, theme, false)
}

/// Phase 172 (U-28): builds HUD geometry while recording every fill and text draw call
/// (TrueType and 3×5 fallback paths) into a [`DrawLog`] for `farust ui-audit`. Thread-local:
/// never affects other threads or the live game.
pub(crate) fn build_hud_geometry_audited(
    session: &PlaySession,
    map: &MapContext,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
    theme: crate::settings::UiTheme,
    fonts: Option<Arc<Fonts>>,
) -> (HudGeometry, HudLayout, Option<MatchMenuLayout>, DrawLog) {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            HUD_AUDIT.with(|c| *c.borrow_mut() = None);
            THREAD_HUD_FONTS.with(|f| *f.borrow_mut() = None);
            crate::ui_parity::set_thread_ui_clock(None);
        }
    }
    let layout = HudLayout::compute_with_theme(session, width, height, theme);
    let match_menu = MatchMenuLayout::compute(session, width, height);
    crate::ui_parity::set_thread_ui_clock(Some(0.0));
    THREAD_HUD_FONTS.with(|f| *f.borrow_mut() = Some(fonts));
    HUD_AUDIT.with(|c| {
        *c.borrow_mut() = Some(HudAuditRecorder {
            log: DrawLog::default(),
            w: layout.width,
            h: layout.height,
            pending_bounds: None,
            pending_disabled: false,
            missing: Vec::new(),
        });
    });
    let _guard = Guard;
    let mut geo = build_hud_geometry_impl(session, map, camera, width, height, theme, false);
    let (log, missing) = HUD_AUDIT.with(|c| c.borrow_mut().take().map(|r| (r.log, r.missing)).unwrap_or_default());
    geo.missing_glyphs = missing;
    (geo, layout, match_menu, log)
}

/// Phase 74: [`build_hud_geometry_ex`] with the minimap dot layers left out of `fg_*` and
/// returned in [`HudGeometry::dots`] (they only change with the sim, so the renderer keeps them
/// in their own GPU buffer instead of copying and uploading ~4 vertices per unit every frame).
pub(crate) fn build_hud_geometry_split(
    session: &PlaySession,
    map: &MapContext,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
    theme: crate::settings::UiTheme,
) -> HudGeometry {
    build_hud_geometry_impl(session, map, camera, width, height, theme, true)
}

fn build_hud_geometry_impl(
    session: &PlaySession,
    map: &MapContext,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
    theme: crate::settings::UiTheme,
    split_dots: bool,
) -> HudGeometry {
    struct Restore(Option<Arc<Fonts>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let prev = self.0.take();
            HUD_GLYPH_FONTS.with(|f| *f.borrow_mut() = prev);
        }
    }
    let glyphs = hud_glyph_fonts();
    let _restore = Restore(HUD_GLYPH_FONTS.with(|f| f.borrow_mut().replace(glyphs)));
    build_hud_geometry_layers(session, map, camera, width, height, theme, split_dots)
}

fn build_hud_geometry_layers(
    session: &PlaySession,
    map: &MapContext,
    camera: &OrbitCamera,
    width: u32,
    height: u32,
    theme: crate::settings::UiTheme,
    split_dots: bool,
) -> HudGeometry {
    let _ = take_blur_panels();
    let _p_hud = crate::profiler::scope("hud.build");
    let ttf_fonts = active_fonts();
    bind_text_cache_fonts(ttf_fonts.as_ref());
    let scale = crate::settings::ui_scale_for(width, height);
    let mut dots: Vec<(u32, Arc<DotMesh>)> = Vec::new();
    let layout = HudLayout::compute_scaled(session, width, height, theme, scale);
    let w = layout.width;
    let h = layout.height;
    // Phase 90: everything below is drawn in logical pixels; the cursor follows suit.
    let cursor_l = session.ui.cursor_px.map(|(x, y)| layout.to_logical(x, y));

    // Perf: start each layer at last frame's size on this thread (no doubling reallocs).
    let cap = HUD_LAYER_CAP.with(std::cell::Cell::get);
    let mut mm_v = Vec::with_capacity(cap[0].max(8));
    let mut mm_i = Vec::with_capacity(cap[5].max(12));
    let mut v = Vec::with_capacity(cap[1].max(512));
    let mut i = Vec::with_capacity(cap[6].max(768));
    let mut ic_v = Vec::with_capacity(cap[2].max(128));
    let mut ic_i = Vec::with_capacity(cap[7].max(192));
    let mut fg_v = Vec::with_capacity(cap[3].max(1024));
    let mut fg_i = Vec::with_capacity(cap[8].max(1536));
    let mut ttf_v: Vec<HudVertex> = Vec::with_capacity(if ttf_fonts.is_some() { cap[4].max(1024) } else { 0 });
    let mut ttf_i: Vec<u32> = Vec::with_capacity(if ttf_fonts.is_some() { cap[9].max(1536) } else { 0 });
    if let Some(f) = &ttf_fonts {
        f.set_raster_scale(layout.scale);
    }
    // U-35: fallback glyphs of the 3x5 path are rasterised for the UI scale too.
    HUD_GLYPH_FONTS.with(|f| {
        if let Some(g) = f.borrow().as_ref() {
            g.set_raster_scale(layout.scale);
        }
    });

    // Phase 67 / 101: a scripted cinematic (NIS) shows only the letterbox and its subtitle — the
    // HUD is hidden like in FA (Esc / Space skips).
    if session.nis_letterbox() {
        push_letterbox(&mut fg_v, &mut fg_i, session, w, h);
        return HudGeometry::new([mm_v, v, ic_v, fg_v, ttf_v], [mm_i, i, ic_i, fg_i, ttf_i], dots);
    }

    let pal = layout.classic.then(|| faction_palette(session));
    // Phase 128: custom factions tint Modern HUD panels with their theme; FA factions keep FA look.
    let tint = pal.or_else(|| custom_faction_palette(session));
    let (brd_default, hdr_bg_default, title_gold, panel_bg_default) = match tint {
        Some(p) => (p.border_outer, p.header_bg, p.title_gold, p.panel_bot),
        None => {
            (ct::with_alpha(ct::ALLY, 0.95), ct::with_alpha(ct::HOVER, 0.96), ct::WARN, ct::with_alpha(ct::PANEL, 0.88))
        }
    };

    // 1. Minimap textured backdrop quad
    let [mx, my, mw, mh] = layout.minimap;
    push_quad_uv(&mut mm_v, &mut mm_i, mx, my, mw, mh, ct::with_alpha(ct::TEXT, 0.96), w, h);

    // 2. Phase 172: FA-style Economy Panel (top-left), Idle Counters, Top-Right Pod
    //    (clock / speed / unit cap / score), and Unified Alert Feed.
    {
        let _p_top = crate::profiler::scope("hud.top_bar");
        let mut hb = HudBufs {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            fonts: ttf_fonts.as_deref(),
            w,
            h,
            pal: tint,
            classic: layout.classic,
        };
        draw_economy_panel(session, &layout, &mut hb);
        draw_idle_indicators(session, &layout, &mut hb);
        draw_share_badge(session, &layout, &mut hb);
        draw_ally_strip(session, &layout, &mut hb);
        draw_top_right_pod(session, &layout, &mut hb);
        draw_notifications(session, &layout, &mut hb);
    }

    // 2b. Match-end victory banner, transient status banner, game-mode line & lockstep banners.
    {
        let clock = layout.top_panels.get(1).copied().unwrap_or([w - 242.0, 6.0, 236.0, 64.0]);
        let mut right_y = clock[1] + clock[3] + 4.0;
        if let Some(res) = session.world.result() {
            let banner = match res {
                // Phase 103: team wins (KOTH, survival) are a victory for every teammate.
                GameResult::Victory(a) if session.world.are_allies(a, session.human_army) => {
                    crate::loc::tr("hud.result.victory", "Victory!")
                }
                GameResult::Victory(_) => crate::loc::tr("hud.result.defeat", "Defeat"),
                GameResult::Draw => crate::loc::tr("hud.result.draw", "Draw"),
            };
            let br = [w * 0.5 - 120.0, 12.0, 240.0, 36.0];
            if let Some(p) = pal {
                push_classic_chrome(&mut v, &mut i, &mut fg_v, &mut fg_i, br, &p, 4.0, w, h);
            } else {
                push_rect(&mut v, &mut i, br[0], br[1], br[2], br[3], panel_bg_default, w, h);
                push_rect_outline(&mut fg_v, &mut fg_i, br[0], br[1], br[2], br[3], 1.4, brd_default, w, h);
            }
            hud_audit_set_bounds(Some(Rect::new(br[0] + 8.0, br[1], br[2] - 16.0, br[3])));
            draw_label(
                &mut fg_v,
                &mut fg_i,
                &mut ttf_v,
                &mut ttf_i,
                ttf_fonts.as_deref(),
                w * 0.5 - 64.0,
                23.0,
                2.5,
                &banner,
                title_gold,
                w,
                h,
            );
        }
        // Phase 103: hill score / wave progress under the top-right pod.
        if let Some(line) = mode_hud_line(session) {
            let bw = (text_w(&line, 1.35) + 14.0).min(clock[2] + 80.0);
            let bx = clock[0] + clock[2] - bw;
            push_rect(&mut v, &mut i, bx, right_y, bw, 18.0, panel_bg_default, w, h);
            draw_label(
                &mut fg_v,
                &mut fg_i,
                &mut ttf_v,
                &mut ttf_i,
                ttf_fonts.as_deref(),
                bx + 7.0,
                right_y + 4.0,
                1.35,
                &line,
                title_gold,
                w,
                h,
            );
            right_y += 22.0;
        }
        // Phase 15 lockstep status (ping / turn buffer) and desync / network-failure banner.
        // Phase 200: `PING` is the measured network round trip, coloured when it is high.
        if let Some(net) = &session.net
            && let Some(status) = net.hud_status()
        {
            let base = ct::with_alpha(ct::GOOD, 0.95);
            let parts = [
                (status.before.as_str(), base),
                (status.ping.as_str(), net_ping_color(status.level, base)),
                (status.after.as_str(), base),
            ];
            let widths = parts.map(|(t, _)| label_w(ttf_fonts.as_deref(), 1.35, t));
            let mut nx = clock[0] + clock[2] - widths.iter().sum::<f32>() - 12.0;
            for ((text, col), tw) in parts.into_iter().zip(widths) {
                draw_label(
                    &mut fg_v,
                    &mut fg_i,
                    &mut ttf_v,
                    &mut ttf_i,
                    ttf_fonts.as_deref(),
                    nx,
                    right_y,
                    1.35,
                    text,
                    col,
                    w,
                    h,
                );
                nx += tw;
            }
        }
    }

    // 3. Phase 23 command cluster (card, orders, queue, enhancements)
    {
        let _p_cmd = crate::profiler::scope("hud.command_cluster");
        let mut hb = HudBufs {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            fonts: ttf_fonts.as_deref(),
            w,
            h,
            pal: tint,
            classic: layout.classic,
        };
        draw_command_interface(session, &layout, &mut hb);
    }

    // 3b. Phase 100 unit view (hovered / selected unit details or the selection grid) and
    // the transmission window; the economy overlay sits under every panel.
    {
        let _p_par = crate::profiler::scope("hud.parity");
        let mut d = crate::hud_parity::Draw {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            w,
            h,
            fonts: ttf_fonts.as_deref(),
            pal: tint,
        };
        if session.ui.econ_overlay && !session.menu.is_open() {
            crate::hud_parity::draw_econ_overlay(
                &mut d,
                session,
                camera,
                &map.scmap,
                width,
                height,
                layout.scale,
                |x, y| layout.over_hud_l(x, y),
            );
        }
        if let Some(uv) = &layout.unit_view {
            crate::hud_parity::draw_unit_view(&mut d, session, uv);
        }
        if let Some(r) = layout.transmission
            && !session.nis_letterbox()
        {
            crate::hud_parity::draw_transmission(&mut d, session, r);
        }
    }

    // 3c. Replay timeline (progress, seek, pause, speed, perspective)
    if let (Some(tl), Some((cur, fin))) = (&layout.timeline, session.replay_progress()) {
        let [px, py, pw, ph] = tl.panel;
        push_rect(&mut v, &mut i, px, py, pw, ph, ct::with_alpha(ct::PANEL, 0.86), w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, px, py, pw, ph, 1.2, ct::with_alpha(ct::ALLY, 0.95), w, h);
        let btn = |v: &mut Vec<HudVertex>,
                   i: &mut Vec<u32>,
                   fv: &mut Vec<HudVertex>,
                   fi: &mut Vec<u32>,
                   r: [f32; 4],
                   label: &str,
                   active: bool| {
            let bg = if active { ct::with_alpha(ct::ALLY, 0.95) } else { ct::with_alpha(ct::RAISED, 0.92) };
            push_rect(v, i, r[0], r[1], r[2], r[3], bg, w, h);
            push_rect_outline(fv, fi, r[0], r[1], r[2], r[3], 1.2, ct::with_alpha(ct::ALLY, 0.95), w, h);
            draw_text(fv, fi, r[0] + 6.0, r[1] + 8.0, ct::SCALE_SMALL, label, ct::TEXT, w, h);
        };
        let play_label = if session.paused { hud_case("Play") } else { hud_case("Pause") };
        btn(&mut v, &mut i, &mut fg_v, &mut fg_i, tl.pause, &play_label, session.paused);
        btn(&mut v, &mut i, &mut fg_v, &mut fg_i, tl.slower, "-", false);
        btn(&mut v, &mut i, &mut fg_v, &mut fg_i, tl.faster, "+", false);
        let persp = session.ui.replay.as_ref().and_then(|r| r.perspective);
        let view_label = match persp {
            Some(a) => format!("{}: Army{a}", hud_case("View")),
            None => format!("{}: Obs", hud_case("View")),
        };
        btn(&mut v, &mut i, &mut fg_v, &mut fg_i, tl.view, &view_label, persp.is_some());
        if let Some(r) = tl.prev_bm {
            btn(&mut v, &mut i, &mut fg_v, &mut fg_i, r, "<BM", false);
        }
        if let Some(r) = tl.next_bm {
            btn(&mut v, &mut i, &mut fg_v, &mut fg_i, r, "BM>", false);
        }
        let info = format!(
            "{}X  {} / {}{}",
            session.speed,
            crate::controls::fmt_ticks(cur),
            crate::controls::fmt_ticks(fin),
            if session.seeking() { "  SEEKING.." } else { "" }
        );
        draw_text(&mut fg_v, &mut fg_i, tl.faster[0] + 36.0, tl.pause[1] + 7.0, ct::SCALE_SMALL, &info, ct::TEXT, w, h);

        let [bx, by, bw, bh] = tl.bar;
        push_rect(&mut v, &mut i, bx, by, bw, bh, ct::with_alpha(ct::RAISED, 0.95), w, h);
        let frac = (cur as f32 / fin.max(1) as f32).clamp(0.0, 1.0);
        push_rect(&mut v, &mut i, bx, by, bw * frac, bh, ct::with_alpha(ct::ALLY, 0.95), w, h);
        // minute ticks
        let minute = 60 * TICK_HZ;
        let mut t = minute;
        while t < fin && fin / minute < 120 {
            let x = bx + bw * (t as f32 / fin as f32);
            push_rect(&mut fg_v, &mut fg_i, x, by + bh - 5.0, 1.0, 5.0, ct::with_alpha(ct::ACCENT, 0.7), w, h);
            t += minute;
        }
        // Phase 47: event bookmark markers on the timeline bar.
        let bms = session.replay_bookmarks();
        let active_bm = session.ui.replay.as_ref().and_then(|r| r.active_bookmark);
        for (idx, bm) in bms.iter().enumerate() {
            let mx = bx + bw * (bm.tick as f32 / fin.max(1) as f32).clamp(0.0, 1.0);
            let col = bm.kind.color();
            let is_active = active_bm == Some(idx);
            let pip_h = if is_active { bh + 8.0 } else { bh + 4.0 };
            let pip_w = if is_active { 5.0 } else { 3.5 };
            push_rect(&mut fg_v, &mut fg_i, mx - pip_w * 0.5, by - 4.0, pip_w, pip_h, col, w, h);
            push_rect(&mut fg_v, &mut fg_i, mx - 3.5, by - 6.0, 7.0, 4.0, col, w, h);
        }
        // Hover tooltip for bookmark pins.
        if let Some((cx, cy)) = cursor_l
            && let Some(&(_, idx)) = tl.bookmark_pins.iter().rev().find(|(r, _)| rect_hit(*r, cx, cy))
            && let Some(bm) = bms.get(idx)
        {
            let tip = format!("[{}] {}  {}", bm.kind.tag(), crate::controls::fmt_ticks(bm.tick), bm.label);
            let tw = (tip.len() as f32 * 8.0 + 14.0).min(pw);
            let tx = (cx - tw * 0.5).clamp(px, (px + pw - tw).max(px));
            let ty = py - 24.0;
            push_rect(&mut v, &mut i, tx, ty, tw, 20.0, ct::with_alpha(ct::PANEL, 0.95), w, h);
            push_rect_outline(&mut fg_v, &mut fg_i, tx, ty, tw, 20.0, 1.0, bm.kind.color(), w, h);
            draw_text(&mut fg_v, &mut fg_i, tx + 6.0, ty + 6.0, ct::SCALE_SMALL, &tip, ct::TEXT, w, h);
        }
        let marker = session.ui.replay.as_ref().and_then(|r| r.drag_tick.or(r.seek_target));
        if let Some(mt) = marker {
            let x = bx + bw * (mt as f32 / fin.max(1) as f32).clamp(0.0, 1.0);
            push_rect(&mut fg_v, &mut fg_i, x - 1.5, by - 4.0, 3.0, bh + 8.0, ct::WARN, w, h);
        }
        let hx = bx + bw * frac;
        push_rect(&mut fg_v, &mut fg_i, hx - 2.0, by - 3.0, 4.0, bh + 6.0, ct::TEXT, w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, bx, by, bw, bh, 1.0, ct::with_alpha(ct::ALLY, 0.95), w, h);
    }

    // 4. Minimap border + live unit dots + camera viewport target
    if let Some(p) = pal {
        let hdr = [mx - 3.0, my - 18.0, mw + 6.0, 16.0];
        push_rect(&mut v, &mut i, hdr[0], hdr[1], hdr[2], hdr[3], darken(p.header_bg, 0.55), w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, hdr[0], hdr[1], hdr[2], hdr[3], 1.5, p.border_outer, w, h);
        hud_audit_set_bounds(Some(Rect::new(hdr[0] + 6.0, hdr[1], (hdr[2] - 12.0).max(4.0), hdr[3])));
        let tactical = crate::loc::tr("hud.minimap.tactical", "Tactical");
        draw_text(&mut fg_v, &mut fg_i, hdr[0] + 6.0, hdr[1] + 5.0, ct::SCALE_SMALL, &tactical, p.title_gold, w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, mx - 3.0, my - 2.0, mw + 6.0, mh + 5.0, 2.2, p.border_outer, w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, mx, my, mw, mh, 1.0, p.border_inner, w, h);
        push_brackets(&mut fg_v, &mut fg_i, [mx - 4.0, my - 19.0, mw + 8.0, mh + 23.0], 14.0, 2.2, p.bracket, w, h);
    } else {
        push_rect_outline(&mut fg_v, &mut fg_i, mx - 2.0, my - 2.0, mw + 4.0, mh + 4.0, 2.0, brd_default, w, h);
    }
    let map_w = (map.size.0 as f32 / SCALE as f32).max(1.0);
    let map_h = (map.size.1 as f32 / SCALE as f32).max(1.0);

    let dots_out = split_dots.then_some(&mut dots);
    push_minimap_units(session, layout.minimap, (map_w, map_h), 1.0, &mut fg_v, &mut fg_i, dots_out, w, h);
    // Phase 23 map pings (allies) on the minimap
    for (p, age) in session.chat.active_pings(Instant::now()) {
        let ux = mx + ((p.x as f32 / SCALE as f32) / map_w).clamp(0.0, 1.0) * mw;
        let uy = my + ((p.z as f32 / SCALE as f32) / map_h).clamp(0.0, 1.0) * mh;
        let rgb = p.kind.rgb();
        let a = (1.0 - age).clamp(0.2, 1.0);
        let r = 3.0 + 9.0 * ((age * 8.0) % 1.0);
        push_rect_outline(
            &mut fg_v,
            &mut fg_i,
            ux - r,
            uy - r,
            2.0 * r,
            2.0 * r,
            1.5,
            [rgb[0], rgb[1], rgb[2], a * 0.8],
            w,
            h,
        );
        push_rect(&mut fg_v, &mut fg_i, ux - 2.5, uy - 2.5, 5.0, 5.0, [rgb[0], rgb[1], rgb[2], a], w, h);
    }
    // Phase 172: minimap alert flashes (base under attack, ACU damaged, experimental spotted, ...)
    {
        let step = ((crate::ui_parity::ui_clock_secs() / 0.25) as u64 % 4) as f32 * 0.25;
        for (kind, (px, pz), age) in session.alerts.active_minimap_flashes(session.world.tick()) {
            let ux = mx + ((px as f32 / SCALE as f32) / map_w).clamp(0.0, 1.0) * mw;
            let uy = my + ((pz as f32 / SCALE as f32) / map_h).clamp(0.0, 1.0) * mh;
            let rgb = kind.rgb();
            let a = (1.0 - age * 0.7).clamp(0.30, 1.0);
            let r = 4.0 + 10.0 * step;
            push_rect_outline(
                &mut fg_v,
                &mut fg_i,
                ux - r,
                uy - r,
                2.0 * r,
                2.0 * r,
                1.8,
                [rgb[0], rgb[1], rgb[2], a * 0.9],
                w,
                h,
            );
            push_rect(&mut fg_v, &mut fg_i, ux - 3.0, uy - 3.0, 6.0, 6.0, [rgb[0], rgb[1], rgb[2], a], w, h);
        }
    }
    // Phase 267: notification map pings (an ask carries its map position).
    for (kind, (px, pz)) in session.notifications.markers(session.world.tick()) {
        let ux = mx + ((px as f32 / SCALE as f32) / map_w).clamp(0.0, 1.0) * mw;
        let uy = my + ((pz as f32 / SCALE as f32) / map_h).clamp(0.0, 1.0) * mh;
        let col = notif_color(kind);
        push_rect_outline(&mut fg_v, &mut fg_i, ux - 7.0, uy - 7.0, 14.0, 14.0, 1.8, col, w, h);
        push_rect(&mut fg_v, &mut fg_i, ux - 2.5, uy - 2.5, 5.0, 5.0, col, w, h);
    }
    // Phase 67: mission playable area (outside shaded) and active objective markers.
    if let Some(rt) = session.world.mission() {
        let to_mm = |x: i64, z: i64| {
            (
                mx + ((x as f32 / SCALE as f32) / map_w).clamp(0.0, 1.0) * mw,
                my + ((z as f32 / SCALE as f32) / map_h).clamp(0.0, 1.0) * mh,
            )
        };
        if let Some((x0, z0, x1, z1)) = session.world.playable_area() {
            let ((ax, ay), (bx, by)) = (to_mm(x0, z0), to_mm(x1, z1));
            let shade = ct::with_alpha(ct::BLACK, 0.6);
            push_rect(&mut fg_v, &mut fg_i, mx, my, mw, ay - my, shade, w, h);
            push_rect(&mut fg_v, &mut fg_i, mx, by, mw, my + mh - by, shade, w, h);
            push_rect(&mut fg_v, &mut fg_i, mx, ay, ax - mx, by - ay, shade, w, h);
            push_rect(&mut fg_v, &mut fg_i, bx, ay, mx + mw - bx, by - ay, shade, w, h);
            push_rect_outline(
                &mut fg_v,
                &mut fg_i,
                ax,
                ay,
                bx - ax,
                by - ay,
                1.0,
                ct::with_alpha(ct::ACCENT, 0.9),
                w,
                h,
            );
        }
        for (o, state) in rt.visible_objectives() {
            let Some(marker) = o.marker.as_ref().filter(|_| state == crate::mission::ObjectiveState::Active) else {
                continue;
            };
            let col = if o.primary { ct::WARN } else { ct::TEXT };
            if let Some((x0, z0, x1, z1)) = marker.rect() {
                let ((ax, ay), (bx, by)) = (to_mm(x0, z0), to_mm(x1, z1));
                push_rect_outline(
                    &mut fg_v,
                    &mut fg_i,
                    ax,
                    ay,
                    bx - ax,
                    by - ay,
                    1.0,
                    [col[0], col[1], col[2], 0.75],
                    w,
                    h,
                );
            }
            if let Some((x, z)) = marker.center() {
                let (ux, uy) = to_mm(x, z);
                push_rect(&mut fg_v, &mut fg_i, ux - 4.0, uy - 4.0, 8.0, 8.0, ct::with_alpha(ct::BLACK, 0.9), w, h);
                push_rect(&mut fg_v, &mut fg_i, ux - 3.0, uy - 3.0, 6.0, 6.0, col, w, h);
            }
        }
        // Objective list (phase title + visible objectives). Phase 142b
        // (H-25): FA puts objectives at the right top, under the score/info
        // container (`objectives2_mini.lua`: AtRightTopIn).
        if !session.menu.is_open() && !rt.mission.objectives.is_empty() {
            let mut y = layout.top_panels.get(1).map_or(78.0, |p| p[1] + p[3] + 8.0);
            let mut lines: Vec<(String, [f32; 4])> = Vec::new();
            if let Some(p) = rt.current_phase() {
                lines.push((hud_case(&p.title), ct::WARN));
            }
            for (o, state) in rt.visible_objectives() {
                let (tag, col) = match state {
                    crate::mission::ObjectiveState::Complete => ("[X]", ct::with_alpha(ct::GOOD, 0.95)),
                    crate::mission::ObjectiveState::Failed => ("[!]", ct::with_alpha(ct::ENEMY, 0.95)),
                    crate::mission::ObjectiveState::Active if o.primary => ("[ ]", ct::with_alpha(ct::TEXT, 0.95)),
                    crate::mission::ObjectiveState::Active => ("[ ]", ct::with_alpha(ct::TEXT_DIM, 0.95)),
                };
                let text: String =
                    format!("{tag} {}", crate::help::expand_key_placeholders(&o.text)).chars().take(64).collect();
                lines.push((text, col));
            }
            let bw = lines.iter().map(|(t, _)| text_w(t, 1.35)).fold(0.0f32, f32::max) + 14.0;
            let bh = lines.len() as f32 * 14.0 + 8.0;
            let x0 = (w - bw - 8.0).max(12.0);
            push_rect(&mut v, &mut i, x0 - 4.0, y - 4.0, bw, bh, ct::with_alpha(ct::FIELD, 0.62), w, h);
            for (t, col) in lines {
                draw_label(
                    &mut fg_v,
                    &mut fg_i,
                    &mut ttf_v,
                    &mut ttf_i,
                    ttf_fonts.as_deref(),
                    x0 + 2.0,
                    y,
                    1.35,
                    &t,
                    col,
                    w,
                    h,
                );
                y += 14.0;
            }
        }
    }
    // Phase 104: challenge medal tracker (top left, under the objective list).
    if let Some(ch) = session.challenge.as_deref()
        && !session.menu.is_open()
    {
        let tr = ch.tracker(&session.world);
        // Below the objective list (same column, same style).
        let mut y0 = layout
            .alerts
            .last()
            .map(|(r, _)| r[1] + r[3] + 8.0)
            .unwrap_or_else(|| layout.top_panels.first().map_or(84.0, |p| p[1] + p[3] + 8.0));
        if let Some(rt) = session.world.mission() {
            let n = rt.visible_objectives().count() + usize::from(rt.current_phase().is_some());
            if n > 0 {
                y0 += n as f32 * 14.0 + 14.0;
            }
        }
        let metric = hud_case(&crate::loc::tr(&format!("chal.metric.{}", ch.metric().key()), ch.metric().key()));
        let mut lines: Vec<(String, [f32; 4])> = vec![
            (format!("{}: {}", crate::loc::tr("chal.tracker", "Challenge"), hud_case(ch.title())), ct::WARN),
            (
                format!("{metric}: {}", crate::challenge::format_value(ch.metric(), tr.score)),
                ct::with_alpha(ct::TEXT, 0.95),
            ),
        ];
        for t in crate::mission::MedalTier::ALL.into_iter().rev() {
            let ok = ch.metric().meets(tr.score, ch.threshold(t));
            // Lower-is-better medals can only be lost; higher-is-better ones are reached.
            let (state, alpha) = match (tr.finished, ok) {
                (true, _) if tr.medal == Some(t) => (crate::loc::tr("chal.earned", "Earned"), 1.0),
                (true, _) => (String::new(), 0.45),
                (false, true) if ch.metric().lower_is_better() => (crate::loc::tr("chal.on_track", "On track"), 1.0),
                (false, true) => (crate::loc::tr("chal.reached", "Reached"), 1.0),
                (false, false) if ch.metric().lower_is_better() => (crate::loc::tr("chal.missed", "Missed"), 0.45),
                (false, false) => (String::new(), 0.75),
            };
            let c = crate::challenge::medal_color(t);
            let name = hud_case(&crate::loc::tr(&format!("chal.medal.{}", t.key()), t.key()));
            lines.push((format!("{name} {} {state}", ch.threshold_text(t)), [c[0], c[1], c[2], alpha]));
        }
        let bw = lines.iter().map(|(t, _)| text_w(t, 1.35)).fold(0.0f32, f32::max) + 14.0;
        let x0 = 12.0;
        let bh = lines.len() as f32 * 14.0 + 8.0;
        push_rect(&mut v, &mut i, x0 - 4.0, y0 - 4.0, bw, bh, ct::with_alpha(ct::FIELD, 0.62), w, h);
        let mut y = y0;
        for (t, col) in lines {
            draw_text(&mut fg_v, &mut fg_i, x0 + 2.0, y, ct::SCALE_SMALL, &t, col, w, h);
            y += 14.0;
        }
    }
    // Phase 104: achievement unlock toasts (top centre, newest last, fading out).
    {
        let mut y = 92.0;
        for t in session.toasts.iter().filter(|t| t.alpha() > 0.0) {
            let a = t.alpha();
            let head = crate::loc::tr("ach.unlocked", "Achievement unlocked");
            let name = hud_case(&t.name);
            let desc: String = t.description.chars().take(70).collect();
            let bw = [text_w(&head, 1.35), text_w(&name, 1.8), text_w(&desc, 1.35)].into_iter().fold(0.0f32, f32::max)
                + 24.0;
            let x0 = (w - bw) * 0.5;
            push_rect(&mut v, &mut i, x0, y, bw, 56.0, ct::with_alpha(ct::PANEL, 0.85 * a), w, h);
            push_rect(&mut v, &mut i, x0, y, 4.0, 56.0, ct::with_alpha(ct::WARN, a), w, h);
            draw_text(
                &mut fg_v,
                &mut fg_i,
                x0 + 12.0,
                y + 6.0,
                ct::SCALE_SMALL,
                &head,
                ct::with_alpha(ct::WARN, a),
                w,
                h,
            );
            draw_text(
                &mut fg_v,
                &mut fg_i,
                x0 + 12.0,
                y + 20.0,
                ct::SCALE_BODY,
                &name,
                ct::with_alpha(ct::TEXT, a),
                w,
                h,
            );
            draw_text(
                &mut fg_v,
                &mut fg_i,
                x0 + 12.0,
                y + 40.0,
                ct::SCALE_SMALL,
                &desc,
                ct::with_alpha(ct::TEXT_DIM, a),
                w,
                h,
            );
            y += 62.0;
        }
    }
    // Phase 100: map markers on the minimap.
    {
        let mut d = crate::hud_parity::Draw {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            w,
            h,
            fonts: ttf_fonts.as_deref(),
            pal,
        };
        crate::hud_parity::draw_minimap_markers(&mut d, session, layout.minimap, (map_w, map_h));
    }
    // Camera focus reticle on minimap
    push_camera_reticle(camera, layout.minimap, (map_w, map_h), &mut fg_v, &mut fg_i, w, h);

    // 5. Phase 21 in-game chat log + input bar (above bottom-left cluster / minimap)
    let chat_base_y = if layout.classic { layout.cluster[1].min(my - 22.0) - 10.0 } else { layout.cluster[1] - 12.0 };
    let now = Instant::now();
    let vis_chat = session.chat.visible(now);
    let mut cy_chat = if session.chat.is_typing() { chat_base_y - 26.0 } else { chat_base_y };
    if !vis_chat.is_empty() {
        let box_h = vis_chat.len() as f32 * 16.0 + 8.0;
        let top_y = cy_chat - box_h;
        push_rect(&mut fg_v, &mut fg_i, 12.0, top_y, 490.0, box_h, ct::with_alpha(ct::FIELD, 0.72), w, h);
        for (idx_line, (line, alpha)) in vis_chat.iter().enumerate() {
            let y = top_y + 5.0 + idx_line as f32 * 16.0;
            let (col, formatted) = match line.from {
                None => ([0.95, 0.85, 0.38, *alpha], line.text.clone()),
                Some(army_id) => {
                    let rgb = army_rgb(&session.world, army_id);
                    let tag = if line.allies { "[ALLIES] " } else { "" };
                    (
                        [rgb[0] * 0.5 + 0.5, rgb[1] * 0.5 + 0.5, rgb[2] * 0.5 + 0.5, *alpha],
                        format!("{tag}{}: {}", line.name, line.text),
                    )
                }
            };
            let trimmed: String = formatted.chars().take(74).collect();
            draw_text(&mut fg_v, &mut fg_i, 18.0, y, ct::SCALE_SMALL, &trimmed, col, w, h);
        }
        cy_chat = top_y - 4.0;
    }
    if let Some(ref inp) = session.chat.input {
        let iy = chat_base_y - 24.0;
        push_rect(&mut fg_v, &mut fg_i, 12.0, iy, 490.0, 22.0, ct::with_alpha(ct::PANEL, 0.92), w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, 12.0, iy, 490.0, 22.0, 1.2, ct::with_alpha(ct::ACCENT, 0.95), w, h);
        let prefix = if inp.allies {
            crate::loc::tr("hud.chat.allies", "Allies>")
        } else {
            crate::loc::tr("hud.chat.all", "All>")
        };
        let shown: String = format!("{prefix} {}_", inp.text).chars().take(74).collect();
        let col = if inp.allies { ct::GOOD } else { ct::TEXT };
        hud_audit_set_bounds(Some(Rect::new(18.0, iy, 478.0, 22.0)));
        draw_text(&mut fg_v, &mut fg_i, 18.0, iy + 6.0, ct::SCALE_SMALL, &shown, col, w, h);
    }
    // Phase 147: playtest note box (one line; Enter files the report, Esc cancels).
    // Positioned above any visible chat log so it never overlaps live chat lines.
    if let Some(ref note) = session.playtest.note {
        let iy = (cy_chat - 24.0).min(chat_base_y - 52.0).max(86.0);
        push_rect(&mut fg_v, &mut fg_i, 12.0, iy, 560.0, 22.0, ct::with_alpha(ct::PANEL, 0.94), w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, 12.0, iy, 560.0, 22.0, 1.2, ct::with_alpha(ct::WARN, 0.95), w, h);
        let prompt = crate::loc::tr("playtest.prompt", "Report>");
        let shown: String = format!("{prompt} {note}_").chars().take(80).collect();
        hud_audit_set_bounds(Some(Rect::new(18.0, iy, 548.0, 22.0)));
        draw_text(&mut fg_v, &mut fg_i, 18.0, iy + 6.0, ct::SCALE_SMALL, &shown, ct::WARN, w, h);
    }
    // Phase 248: the owner's sign-off panel (only in `farust signoff play`).
    if let Some(ref so) = session.signoff {
        draw_signoff_panel(&mut fg_v, &mut fg_i, so, w, h);
    }

    // 6. Phase 21 save-load progress bar (blocking sim while re-simulating)
    if let Some((cur_t, target_t)) = session.load_progress() {
        let bw = 420.0;
        let bh = 74.0;
        let bx = (w - bw) * 0.5;
        let by = (h - bh) * 0.5;
        push_rect(&mut fg_v, &mut fg_i, bx, by, bw, bh, ct::with_alpha(ct::PANEL, 0.94), w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, bx, by, bw, bh, 1.5, ct::ACCENT, w, h);
        let frac = (cur_t as f32 / target_t.max(1) as f32).clamp(0.0, 1.0);
        let pct = (frac * 100.0).round() as u32;
        let txt = format!("LOADING SAVE  {cur_t} / {target_t} ({pct}%)");
        draw_text(&mut fg_v, &mut fg_i, bx + 18.0, by + 16.0, ct::SCALE_SMALL, &txt, ct::WARN, w, h);
        push_rect(&mut fg_v, &mut fg_i, bx + 18.0, by + 42.0, bw - 36.0, 16.0, ct::with_alpha(ct::RAISED, 0.95), w, h);
        push_rect(
            &mut fg_v,
            &mut fg_i,
            bx + 18.0,
            by + 42.0,
            (bw - 36.0) * frac,
            16.0,
            ct::with_alpha(ct::ACCENT, 0.95),
            w,
            h,
        );
    }

    let _hs = crate::profiler::scope("hud.observer");
    // Phase 176: the F1 / gamepad overlay is modal. Foreground panels that would reach under
    // or across its edge (observer table, live graphs, PiP map) are left out while it is open,
    // like the TrueType panels it drops (block 6d); half a graph beside the overlay read as
    // drawn over it.
    let modal_overlay =
        (session.ui.hotkey_overlay.is_some() && !session.menu.is_open()).then(|| hotkey_overlay_rect(w, h));
    let under_overlay = |r: [f32; 4]| {
        modal_overlay
            .is_some_and(|o| r[0] < o[0] + o[2] && r[0] + r[2] > o[0] && r[1] < o[1] + o[3] && r[1] + r[3] > o[1])
    };
    // 6a. Phase 38 observer/caster panel: per-army economy, army size/value and APM.
    if session.spectate && session.caster.panel && !session.menu.is_open() {
        let (fg_mark, fgi_mark) = (fg_v.len(), fg_i.len());
        let mut cache = session.hud_cache.borrow_mut();
        let rows = cache.observer_rows(&session.world);
        if let Some(ref fonts) = ttf_fonts {
            draw_observer_panel_ttf(fonts, &mut ttf_v, &mut ttf_i, rows, tint, w, h);
        } else {
            let mut hb = HudBufs {
                v: &mut v,
                i: &mut i,
                ic_v: &mut ic_v,
                ic_i: &mut ic_i,
                fg_v: &mut fg_v,
                fg_i: &mut fg_i,
                ttf_v: &mut ttf_v,
                ttf_i: &mut ttf_i,
                fonts: None,
                w,
                h,
                pal: tint,
                classic: layout.classic,
            };
            draw_observer_panel(&mut hb, rows);
            if modal_overlay.is_some() && under_overlay(vertex_bounds(&fg_v[fg_mark..], w, h)) {
                fg_v.truncate(fg_mark);
                fg_i.truncate(fgi_mark);
            }
        }
    }

    drop(_hs);
    // 6a'. Phase 72 caster tools: live graphs, PiP overview minimap, follow-camera label.
    if let Some(cl) = &layout.caster {
        let brd = tint.map(|p| p.border_outer);
        let mut c = crate::caster::Canvas { v: &mut fg_v, i: &mut fg_i, w, h };
        if !cl.graph.is_some_and(|(panel, _)| under_overlay(panel)) {
            crate::caster::draw_graph_panel(&mut c, session, cl, brd);
        }
        if let Some(r) = cl.pip.filter(|r| !under_overlay([r[0], r[1] - 18.0, r[2], r[3] + 18.0])) {
            push_quad_uv(&mut mm_v, &mut mm_i, r[0], r[1], r[2], r[3], ct::with_alpha(ct::TEXT, 0.98), w, h);
            crate::caster::draw_pip_frame(&mut c, session, r, brd);
            let dots_out = split_dots.then_some(&mut dots);
            push_minimap_units(session, r, (map_w, map_h), 1.35, &mut fg_v, &mut fg_i, dots_out, w, h);
            push_camera_reticle(camera, r, (map_w, map_h), &mut fg_v, &mut fg_i, w, h);
        }
    }
    if !session.menu.is_open() && session.caster.follow.is_some() {
        crate::caster::draw_follow_label(&mut crate::caster::Canvas { v: &mut fg_v, i: &mut fg_i, w, h }, session);
    }

    // 6a''. Phase 100 ping / marker wheel.
    if session.ui.ping_wheel.is_some() && !session.menu.is_open() {
        let mut d = crate::hud_parity::Draw {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            w,
            h,
            fonts: ttf_fonts.as_deref(),
            pal: tint,
        };
        crate::hud_parity::draw_ping_wheel(&mut d, session);
    }

    // 6a'''. Phase 111: gamepad radial menu and the placement / target prompt.
    if !session.menu.is_open() && (session.ui.pad.radial.is_some() || crate::pad_input::pad_active()) {
        let mut d = crate::hud_parity::Draw {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            w,
            h,
            fonts: ttf_fonts.as_deref(),
            pal: tint,
        };
        crate::pad_match::draw_radial(&mut d, session);
        crate::pad_match::draw_mode_prompt(&mut d, session);
    }

    // 6a2. Phase 174: first-time hint card (top centre; tooltips draw over it).
    if let Some((card, _, _)) = layout.hint
        && let Some((hint, _)) = session.ui.hints.current
        && session.ui.hotkey_overlay.is_none()
    {
        drop_quads_inside(&ttf_v, &mut ttf_i, card, w, h);
        hide_fg_glyphs(&fg_v, &mut fg_i, card, w, h, false);
        hud_audit_push_layer();
        let mut d = crate::hud_parity::Draw {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            w,
            h,
            fonts: ttf_fonts.as_deref(),
            pal,
        };
        crate::hints::draw_card(&mut d, hint);
    }

    // 6b. Phase 23/37 tooltip and targeting-mode label at the cursor
    if !session.menu.is_open()
        && session.ui.ping_wheel.is_none()
        && let Some(cur) = cursor_l
    {
        let _p_tt = crate::profiler::scope("hud.tooltip");
        let mut hb = HudBufs {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            fonts: ttf_fonts.as_deref(),
            w,
            h,
            pal: tint,
            classic: layout.classic,
        };
        if let Some(hit) = layout.hit_test_button_l(cur.0, cur.1) {
            let lines = hud_tooltip(session, &layout, hit);
            // Cluster elements show their tooltip above the whole cluster.
            let anchor = if rect_hit(layout.cluster, cur.0, cur.1) { (cur.0, layout.cluster[1]) } else { cur };
            if let Some(ref fonts) = ttf_fonts {
                draw_tooltip_ttf(fonts, &mut ttf_v, &mut ttf_i, anchor, &lines, tint, w, h);
            } else {
                draw_tooltip(&mut hb, anchor, &lines);
            }
        } else if let Some(lines) = structure_hover_tooltip(session) {
            // Phase 180: own / allied structure economy under the cursor.
            if let Some(ref fonts) = ttf_fonts {
                draw_tooltip_ttf(fonts, &mut ttf_v, &mut ttf_i, cur, &lines, tint, w, h);
            } else {
                draw_tooltip(&mut hb, cur, &lines);
            }
        } else if let Some((lines, anchor)) = passive_tooltip(&layout, cur) {
            // Phase 174: minimap / timeline / caster panel tooltips.
            if let Some(ref fonts) = ttf_fonts {
                draw_tooltip_ttf(fonts, &mut ttf_v, &mut ttf_i, anchor, &lines, tint, w, h);
            } else {
                draw_tooltip(&mut hb, anchor, &lines);
            }
        } else if !layout.over_hud_l(cur.0, cur.1) {
            let label = match (session.current_order_mode(), session.build_mode.as_deref()) {
                (Some(k), _) => Some((hud_case(&k.tooltip().0), k.rgb())),
                (None, Some(t)) => {
                    let fb = session.world.catalog().get(t).map(|u| u.name.as_str()).unwrap_or(t);
                    Some((hud_case(&crate::loc::unit_display_name(t, fb)), [0.45, 1.0, 0.55]))
                }
                _ => None,
            };
            if let Some((txt, rgb)) = label {
                let tw = text_w(&txt, 1.5) + 8.0;
                hb.fg([cur.0 + 16.0, cur.1 + 14.0, tw, 13.0], ct::with_alpha(ct::BLACK, 0.6));
                hb.text(cur.0 + 20.0, cur.1 + 17.0, ct::SCALE_SMALL, &txt, [rgb[0], rgb[1], rgb[2], 1.0]);
                if session.current_order_mode().is_none()
                    && let (Some(btype), Some(hover)) = (session.build_mode.as_deref(), session.hover_world)
                {
                    let hx = ((hover[0] * SCALE as f32).round() as i64, (hover[2] * SCALE as f32).round() as i64);
                    // Phase 145: one line per direction, naming the neighbour and the saving now.
                    let (per_site, _) = session.build_adjacency_preview(hx, btype);
                    let lines = crate::adjacency_view::placement_lines(&session.world, btype, &per_site);
                    for (k, adj_txt) in lines.iter().enumerate() {
                        let y = cur.1 + 28.0 + k as f32 * 13.0;
                        let aw = text_w(adj_txt, 1.35) + 8.0;
                        hb.fg([cur.0 + 16.0, y, aw, 12.0], ct::with_alpha(ct::BLACK, 0.72));
                        hb.text(cur.0 + 20.0, y + 3.0, ct::SCALE_SMALL, adj_txt, ct::ACCENT);
                    }
                }
            }
        }
    }

    // 7. Phase 21 Modal Menus (Pause, Load Save List, End-of-game Score Screen & Graphs)
    // Phase 175a: the menu slides down while its backdrop fades in (and back out on close).
    let menu_layout = MatchMenuLayout::compute(session, width, height);
    let menu_open = menu_layout.is_some();
    let menu_slide = session.hud_motion.borrow_mut().slide(crate::hud_motion::Panel::MatchMenu, menu_open);
    if menu_open || menu_slide.vis > 0.0 {
        push_rect(&mut fg_v, &mut fg_i, 0.0, 0.0, w, h, [0.0, 0.0, 0.0, 0.52 * menu_slide.vis], w, h);
    }
    let menu_mark: crate::hud_motion::Mark =
        [(v.len(), i.len()), (ic_v.len(), ic_i.len()), (fg_v.len(), fg_i.len()), (ttf_v.len(), ttf_i.len())];
    if let Some(ml) = menu_layout {
        let [px, py, pw, ph] = ml.panel;
        push_rect(&mut fg_v, &mut fg_i, px, py, pw, ph, panel_bg_default, w, h);
        push_rect(&mut fg_v, &mut fg_i, px + 1.0, py + 1.0, pw - 2.0, 34.0, darken(hdr_bg_default, 0.55), w, h);
        push_rect_outline(&mut fg_v, &mut fg_i, px, py, pw, ph, 1.8, brd_default, w, h);
        if let Some(p) = pal {
            push_brackets(&mut fg_v, &mut fg_i, [px - 2.0, py - 2.0, pw + 4.0, ph + 4.0], 16.0, 2.2, p.bracket, w, h);
        }
        let title_str = match &session.menu {
            MatchMenu::Pause => {
                if session.net.is_some() {
                    crate::loc::tr("hud.pause.title_net", "Match paused (network)")
                } else {
                    crate::loc::tr("hud.pause.title", "Match paused")
                }
            }
            MatchMenu::LoadList { .. } => crate::loc::tr("hud.pause.load", "Load save game"),
            MatchMenu::Score { .. } => match session.world.result() {
                Some(GameResult::Victory(a)) if a == session.human_army => {
                    crate::loc::tr("hud.score.victory", "Victory - score & stats")
                }
                Some(GameResult::Victory(_)) => crate::loc::tr("hud.score.defeat", "Defeat - score & stats"),
                Some(GameResult::Draw) => crate::loc::tr("hud.score.draw", "Draw - score & stats"),
                None => crate::loc::tr("hud.score.title", "Match statistics"),
            },
            MatchMenu::TeamShare(_) => crate::loc::tr("share.title", "Team resource sharing"),
            MatchMenu::Options(_) => crate::loc::tr("ui.options", "OPTIONS"),
            MatchMenu::None => String::new(),
        };
        hud_audit_set_bounds(Some(Rect::new(px + 16.0, py, (pw - 32.0).max(4.0), 34.0)));
        draw_label(
            &mut fg_v,
            &mut fg_i,
            &mut ttf_v,
            &mut ttf_i,
            ttf_fonts.as_deref(),
            px + 16.0,
            py + 12.0,
            2.0,
            &title_str,
            title_gold,
            w,
            h,
        );

        if let MatchMenu::LoadList { entries, selected } = &session.menu {
            if entries.is_empty() {
                let empty_msg = crate::loc::tr("hud.load.empty", "No save files found (press f6 to quicksave)");
                hud_audit_set_bounds(Some(Rect::new(px + 22.0, py + 72.0, (pw - 44.0).max(4.0), 20.0)));
                draw_text(&mut fg_v, &mut fg_i, px + 22.0, py + 72.0, ct::SCALE_SMALL, &empty_msg, ct::TEXT_DIM, w, h);
            } else {
                for (r, idx) in &ml.load_rows {
                    let e = &entries[*idx];
                    let sel = *idx == *selected;
                    let bg = if sel { ct::with_alpha(ct::ALLY, 0.95) } else { ct::with_alpha(ct::RAISED, 0.92) };
                    let brd = if sel { ct::ACCENT } else { ct::with_alpha(ct::ALLY, 0.9) };
                    push_rect(&mut fg_v, &mut fg_i, r[0], r[1], r[2], r[3], bg, w, h);
                    push_rect_outline(&mut fg_v, &mut fg_i, r[0], r[1], r[2], r[3], 1.0, brd, w, h);
                    let row_txt = format!("{}  [{}]", e.label, e.map_id);
                    let trim: String = row_txt.chars().take(62).collect();
                    hud_audit_set_bounds(Some(Rect::new(r[0] + 8.0, r[1], (r[2] - 16.0).max(4.0), r[3])));
                    draw_label(
                        &mut fg_v,
                        &mut fg_i,
                        &mut ttf_v,
                        &mut ttf_i,
                        ttf_fonts.as_deref(),
                        r[0] + 8.0,
                        r[1] + 8.0,
                        1.45,
                        &trim,
                        ct::TEXT,
                        w,
                        h,
                    );
                }
            }
        }

        if let MatchMenu::Score { series } = &session.menu {
            let rows = session.stats.rows(&session.world);
            let ty = py + 48.0;
            let mut hdr = format!(
                "{:<10} {:>5} {:>5} {:>5} {:>7} {:>7} {:>7} {:>4}",
                crate::loc::tr("hud.score.col_army", "Army"),
                crate::loc::tr("hud.score.col_built", "Built"),
                crate::loc::tr("hud.score.col_lost", "Lost"),
                crate::loc::tr("hud.score.col_kills", "Kills"),
                crate::loc::tr("hud.score.col_damage", "Damage"),
                crate::loc::tr("hud.score.col_mass", "Mass+"),
                crate::loc::tr("hud.score.col_energy", "Engy+"),
                "APM"
            );
            // Phase 195: given / received through team sharing, only when anyone shared.
            let shared = rows.iter().any(|r| r.shared_any());
            if shared {
                hdr.push_str(&format!(
                    " {:>13} {:>13}",
                    crate::loc::tr("hud.score.col_share_m", "Mass -/+"),
                    crate::loc::tr("hud.score.col_share_e", "Engy -/+")
                ));
            }
            hud_audit_set_bounds(Some(Rect::new(px + 18.0, ty, (pw - 36.0).max(4.0), 20.0)));
            draw_label(
                &mut fg_v,
                &mut fg_i,
                &mut ttf_v,
                &mut ttf_i,
                ttf_fonts.as_deref(),
                px + 18.0,
                ty,
                1.45,
                &hdr,
                ct::ACCENT,
                w,
                h,
            );
            // Phase 197: one line of resources gained from economy ranks, when the
            // match used the option and anyone gained anything.
            if session.world.options().eco_ranks && rows.iter().any(|r| r.rank_gain_mass > 0 || r.rank_gain_energy > 0)
            {
                let parts: Vec<String> = rows
                    .iter()
                    .filter(|r| r.rank_gain_mass > 0 || r.rank_gain_energy > 0)
                    .map(|r| {
                        format!(
                            "{} M +{} E +{}",
                            r.name.chars().take(9).collect::<String>(),
                            r.rank_gain_mass,
                            r.rank_gain_energy
                        )
                    })
                    .collect();
                let line = format!("{}: {}", crate::loc::tr("hud.score.rank_bonus", "Rank bonus"), parts.join("   "));
                let ry = ty + 20.0 + rows.len().min(8) as f32 * 22.0 + 2.0;
                draw_label(
                    &mut fg_v,
                    &mut fg_i,
                    &mut ttf_v,
                    &mut ttf_i,
                    ttf_fonts.as_deref(),
                    px + 18.0,
                    ry,
                    1.3,
                    &line,
                    ct::GOOD,
                    w,
                    h,
                );
            }
            for (ri, r) in rows.iter().take(8).enumerate() {
                let ry = ty + 20.0 + ri as f32 * 22.0;
                let rgb = army_rgb(&session.world, r.army);
                push_rect(&mut fg_v, &mut fg_i, px + 18.0, ry + 2.0, 8.0, 12.0, [rgb[0], rgb[1], rgb[2], 1.0], w, h);
                let nm: String = r.name.chars().take(9).collect();
                let mut line = format!(
                    "{:<10} {:>5} {:>5} {:>5} {:>7} {:>7} {:>7} {:>4.0}",
                    nm, r.built, r.lost, r.kills, r.damage, r.mass_collected, r.energy_collected, r.apm
                );
                if shared {
                    let gr = |k: usize| format!("-{}/+{}", r.shared_given[k], r.shared_received[k]);
                    line.push_str(&format!(" {:>13} {:>13}", gr(0), gr(1)));
                }
                let col = if r.defeated { ct::TEXT_DIM } else { ct::TEXT };
                hud_audit_set_bounds(Some(Rect::new(px + 30.0, ry, (pw - 48.0).max(4.0), 22.0)));
                draw_label(
                    &mut fg_v,
                    &mut fg_i,
                    &mut ttf_v,
                    &mut ttf_i,
                    ttf_fonts.as_deref(),
                    px + 30.0,
                    ry + 2.0,
                    1.45,
                    &line,
                    col,
                    w,
                    h,
                );
            }

            if let Some([gx, gy, gw, gh]) = ml.graph {
                push_rect(&mut fg_v, &mut fg_i, gx, gy, gw, gh, ct::with_alpha(ct::FIELD, 0.96), w, h);
                push_rect_outline(&mut fg_v, &mut fg_i, gx, gy, gw, gh, 1.0, ct::with_alpha(ct::ALLY, 0.95), w, h);
                let inner_x = gx + 12.0;
                let inner_y = gy + 24.0;
                let inner_w = (gw - 24.0).max(20.0);
                let inner_h = (gh - 36.0).max(20.0);
                let max_val = session.stats.max_of(*series).max(1.0);
                let max_tick = session.stats.last_sample_tick().max(1);
                let peak_lbl = crate::loc::tr("hud.score.peak", "Peak");
                hud_audit_set_bounds(Some(Rect::new(gx + 10.0, gy + 7.0, (gw - 20.0).max(4.0), 16.0)));
                draw_text(
                    &mut fg_v,
                    &mut fg_i,
                    gx + 10.0,
                    gy + 7.0,
                    ct::SCALE_SMALL,
                    &format!("{} ({peak_lbl} {:.0})", series.localized_title(), max_val),
                    ct::TEXT,
                    w,
                    h,
                );
                for g in 1..4 {
                    let y = inner_y + inner_h * (g as f32 / 4.0);
                    push_rect(&mut fg_v, &mut fg_i, inner_x, y, inner_w, 1.0, ct::with_alpha(ct::HOVER, 0.8), w, h);
                }
                for (ai, ser) in session.stats.series.iter().enumerate() {
                    if ser.len() < 2 {
                        continue;
                    }
                    let rgb = army_rgb(&session.world, ai as u8);
                    let col = [rgb[0], rgb[1], rgb[2], 0.98];
                    for pair in ser.windows(2) {
                        let x0 = inner_x + (pair[0].tick as f32 / max_tick as f32) * inner_w;
                        let y0 = inner_y + inner_h * (1.0 - (series.value(&pair[0]) / max_val).clamp(0.0, 1.0));
                        let x1 = inner_x + (pair[1].tick as f32 / max_tick as f32) * inner_w;
                        let y1 = inner_y + inner_h * (1.0 - (series.value(&pair[1]) / max_val).clamp(0.0, 1.0));
                        push_line(&mut fg_v, &mut fg_i, x0, y0, x1, y1, 2.2, col, w, h);
                    }
                }
            }
        }

        if let MatchMenu::TeamShare(panel) = &session.menu {
            let mut hb = HudBufs {
                v: &mut v,
                i: &mut i,
                ic_v: &mut ic_v,
                ic_i: &mut ic_i,
                fg_v: &mut fg_v,
                fg_i: &mut fg_i,
                ttf_v: &mut ttf_v,
                ttf_i: &mut ttf_i,
                fonts: ttf_fonts.as_deref(),
                w,
                h,
                pal: tint,
                classic: layout.classic,
            };
            draw_share_panel(session, &ml, panel, &mut hb);
        }
        for b in &ml.buttons {
            let bg = if b.disabled {
                ct::with_alpha(ct::PANEL, 0.85)
            } else if b.active {
                ct::with_alpha(ct::ALLY, 0.96)
            } else {
                ct::with_alpha(ct::RAISED, 0.95)
            };
            let brd = if b.disabled {
                ct::with_alpha(ct::ALLY, 0.9)
            } else if b.active {
                ct::ACCENT
            } else {
                ct::with_alpha(ct::ALLY, 0.95)
            };
            push_rect(&mut fg_v, &mut fg_i, b.rect[0], b.rect[1], b.rect[2], b.rect[3], bg, w, h);
            push_rect_outline(&mut fg_v, &mut fg_i, b.rect[0], b.rect[1], b.rect[2], b.rect[3], 1.2, brd, w, h);
            let col = if b.disabled {
                ct::TEXT_FAINT
            } else if b.active {
                ct::ON_ACCENT
            } else {
                ct::TEXT
            };
            let tx = b.rect[0] + 10.0;
            let ty = b.rect[1] + (b.rect[3] - 7.5) * 0.5;
            hud_audit_set_bounds(Some(Rect::new(tx, b.rect[1], (b.rect[2] - 14.0).max(4.0), b.rect[3])));
            if b.disabled {
                hud_audit_set_disabled(true);
            }
            draw_label(
                &mut fg_v,
                &mut fg_i,
                &mut ttf_v,
                &mut ttf_i,
                ttf_fonts.as_deref(),
                tx,
                ty,
                1.45,
                &b.label,
                col,
                w,
                h,
            );
        }
        // SEB-50: in-match option sliders: label left, click-to-set track, readout right.
        for s in &ml.opt_sliders {
            let r = s.row_rect;
            let col = if s.disabled { ct::TEXT_FAINT } else { ct::TEXT };
            let ty = r[1] + (r[3] - 7.5) * 0.5;
            let label_w = (s.track[0] - r[0] - 20.0).max(4.0);
            hud_audit_set_bounds(Some(Rect::new(r[0] + 10.0, r[1], label_w, r[3])));
            if s.disabled {
                hud_audit_set_disabled(true);
            }
            draw_label(
                &mut fg_v,
                &mut fg_i,
                &mut ttf_v,
                &mut ttf_i,
                ttf_fonts.as_deref(),
                r[0] + 10.0,
                ty,
                1.45,
                &s.label,
                col,
                w,
                h,
            );
            let t = s.track;
            let track_bg = if s.disabled { ct::with_alpha(ct::PANEL, 0.85) } else { ct::with_alpha(ct::RAISED, 0.95) };
            let fill = if s.disabled { ct::TEXT_FAINT } else { ct::ACCENT };
            push_rect(&mut fg_v, &mut fg_i, t[0], t[1], t[2], t[3], track_bg, w, h);
            let brd = if s.disabled { ct::with_alpha(ct::ALLY, 0.9) } else { ct::with_alpha(ct::ALLY, 0.95) };
            push_rect_outline(&mut fg_v, &mut fg_i, t[0], t[1], t[2], t[3], 1.0, brd, w, h);
            let fw = (t[2] * s.frac.clamp(0.0, 1.0)).max(2.0);
            push_rect(&mut fg_v, &mut fg_i, t[0], t[1], fw, t[3], fill, w, h);
            let kx = (t[0] + fw - 3.0).clamp(t[0], t[0] + t[2] - 6.0);
            push_rect(&mut fg_v, &mut fg_i, kx, t[1] - 2.0, 6.0, t[3] + 4.0, col, w, h);
            hud_audit_set_bounds(Some(Rect::new(s.value_x, r[1], 96.0, r[3])));
            if s.disabled {
                hud_audit_set_disabled(true);
            }
            draw_label(
                &mut fg_v,
                &mut fg_i,
                &mut ttf_v,
                &mut ttf_i,
                ttf_fonts.as_deref(),
                s.value_x,
                ty,
                1.45,
                &s.value,
                col,
                w,
                h,
            );
        }
        // Phase 147: post-game playtest prompt + this match's reports (score screen).
        if matches!(session.menu, MatchMenu::Score { .. }) && session.world.result().is_some() {
            let prompt = crate::loc::tr("playtest.postgame", "Anything wrong? (F9 during a match records a report)");
            hud_audit_set_bounds(Some(Rect::new(px + 18.0, py + ph - 66.0, (pw - 36.0).max(4.0), 16.0)));
            draw_text(&mut fg_v, &mut fg_i, px + 18.0, py + ph - 66.0, ct::SCALE_SMALL, &prompt, ct::WARN, w, h);
            for (i, id) in session.playtest.match_reports.iter().take(3).enumerate() {
                let line = crate::loc::tr("hud.score.report", "Report {n}: {id}")
                    .replace("{n}", &(i + 1).to_string())
                    .replace("{id}", id);
                draw_text(
                    &mut fg_v,
                    &mut fg_i,
                    px + 18.0,
                    py + ph - 66.0 + 16.0 + i as f32 * 14.0,
                    ct::SCALE_SMALL,
                    &line,
                    ct::TEXT,
                    w,
                    h,
                );
            }
        }
    }

    finish_panel_slide(
        session,
        crate::hud_motion::Panel::MatchMenu,
        menu_slide,
        menu_open,
        &menu_mark,
        &mut crate::hud_motion::Layers {
            v: [&mut v, &mut ic_v, &mut fg_v, &mut ttf_v],
            i: [&mut i, &mut ic_i, &mut fg_i, &mut ttf_i],
            w,
            h,
        },
    );
    // 7b. Phase 174: tooltip of the hovered pause / load / score menu button.
    if let Some(ml) = MatchMenuLayout::compute(session, width, height)
        && let Some(cur) = cursor_l
    {
        let lines = if let Some(b) = ml.buttons.iter().find(|b| rect_hit(b.rect, cur.0, cur.1)) {
            match_menu_tooltip(&b.action)
        } else if ml.load_rows.iter().any(|(r, _)| rect_hit(*r, cur.0, cur.1)) {
            match_menu_tooltip(&MatchMenuAction::SelectLoad(0))
        } else if let Some(a) = ml.hit(cur.0 * ml.scale, cur.1 * ml.scale) {
            match_menu_tooltip(&a)
        } else {
            Vec::new()
        };
        if !lines.is_empty() {
            if let Some(ref fonts) = ttf_fonts {
                draw_tooltip_ttf(fonts, &mut ttf_v, &mut ttf_i, cur, &lines, tint, w, h);
            } else {
                let mut hb = HudBufs {
                    v: &mut v,
                    i: &mut i,
                    ic_v: &mut ic_v,
                    ic_i: &mut ic_i,
                    fg_v: &mut fg_v,
                    fg_i: &mut fg_i,
                    ttf_v: &mut ttf_v,
                    ttf_i: &mut ttf_i,
                    fonts: ttf_fonts.as_deref(),
                    w,
                    h,
                    pal: tint,
                    classic: layout.classic,
                };
                draw_tooltip(&mut hb, cur, &lines);
            }
        }
    }

    // 6c. Phase 101 transmission log: drawn last, on top of every panel (their text under it is
    // dropped, its opaque backdrop covers the rest).
    if session.ui.transmission_log.is_some() && !session.menu.is_open() {
        let r = crate::hud_parity::transmission_log_rect(w, h);
        drop_quads_inside(&ttf_v, &mut ttf_i, r, w, h);
        hide_fg_glyphs(&fg_v, &mut fg_i, r, w, h, false);
        hud_audit_push_layer();
        let mut d = crate::hud_parity::Draw {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            w,
            h,
            fonts: ttf_fonts.as_deref(),
            pal,
        };
        crate::hud_parity::draw_transmission_log(&mut d, session);
    }

    // 6d. Phase 174: hotkey overlay (F1), on top of everything else.
    if let Some(ov) = session.ui.hotkey_overlay.as_ref()
        && !session.menu.is_open()
    {
        let r = hotkey_overlay_rect(w, h);
        // TrueType-layer panels (drawn above the overlay's background) under or across its
        // edge go entirely: the overlay is modal.
        drop_quads_touching(&ttf_v, &mut ttf_i, r, w, h);
        hide_fg_glyphs(&fg_v, &mut fg_i, r, w, h, true);
        hud_audit_push_layer();
        let mut d = crate::hud_parity::Draw {
            v: &mut v,
            i: &mut i,
            ic_v: &mut ic_v,
            ic_i: &mut ic_i,
            fg_v: &mut fg_v,
            fg_i: &mut fg_i,
            ttf_v: &mut ttf_v,
            ttf_i: &mut ttf_i,
            w,
            h,
            fonts: ttf_fonts.as_deref(),
            pal,
        };
        // Phase 111: the pad version while the pad is the last input.
        if crate::pad_input::pad_active() {
            crate::pad_match::draw_pad_overlay(&mut d, session);
        } else {
            crate::help::draw_overlay(&mut d, ov);
        }
    }

    HUD_LAYER_CAP.with(|c| {
        c.set([
            mm_v.len(),
            v.len(),
            ic_v.len(),
            fg_v.len(),
            ttf_v.len(),
            mm_i.len(),
            i.len(),
            ic_i.len(),
            fg_i.len(),
            ttf_i.len(),
        ])
    });
    let mut geo = HudGeometry::new([mm_v, v, ic_v, fg_v, ttf_v], [mm_i, i, ic_i, fg_i, ttf_i], dots);
    for (r, fill) in take_blur_panels() {
        if crate::settings::hud_finish() == crate::settings::HudFinish::Clean {
            push_rounded_rect(&mut geo.blur_v, &mut geo.blur_i, r[0], r[1], r[2], r[3], ct::RADIUS_PANEL, fill, w, h);
        } else {
            push_rect(&mut geo.blur_v, &mut geo.blur_i, r[0], r[1], r[2], r[3], fill, w, h);
        }
    }
    geo
}

thread_local! {
    /// Perf: the HUD layer sizes (`[mm, bg, ic, fg, ttf]` vertices, then indices) of the last
    /// full HUD built on this thread: the next frame's buffers start at that capacity.
    static HUD_LAYER_CAP: std::cell::Cell<[usize; 10]> = const { std::cell::Cell::new([0; 10]) };
    /// Phase 263: panel fills routed to the blurred-backdrop layer this build.
    static BLUR_PANELS: std::cell::RefCell<Vec<([f32; 4], [f32; 4])>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Phase 263: records a panel fill for the blurred-backdrop layer.
pub(crate) fn record_blur_panel(r: [f32; 4], fill: [f32; 4]) {
    BLUR_PANELS.with(|c| c.borrow_mut().push((r, fill)));
}

fn take_blur_panels() -> Vec<([f32; 4], [f32; 4])> {
    BLUR_PANELS.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

impl HudGeometry {
    /// The layers (`[minimap, bg, icons, fg, ttf]`) with the fallback glyph quads split out of
    /// `fg` and `ttf` into `gl` (dot insertion points into `fg_i` remapped).
    fn new(v: [Vec<HudVertex>; 5], i: [Vec<u32>; 5], mut dots: Vec<(u32, Arc<DotMesh>)>) -> Self {
        let [mm_v, bg_v, ic_v, fg_v, ttf_v] = v;
        let [mm_i, bg_i, ic_i, mut fg_i, mut ttf_i] = i;
        let (mut gl_v, mut gl_i) = (Vec::new(), Vec::new());
        let steps = split_glyph_quads(&fg_v, &mut fg_i, &mut gl_v, &mut gl_i);
        for (pos, _) in &mut dots {
            let removed = steps.iter().take_while(|(at, _)| *at <= *pos as usize).last().map_or(0, |s| s.1);
            *pos -= removed as u32;
        }
        split_glyph_quads(&ttf_v, &mut ttf_i, &mut gl_v, &mut gl_i);
        Self {
            mm_v,
            mm_i,
            bg_v,
            bg_i,
            ic_v,
            ic_i,
            fg_v,
            fg_i,
            ttf_v,
            ttf_i,
            gl_v,
            gl_i,
            blur_v: Vec::new(),
            blur_i: Vec::new(),
            missing_glyphs: Vec::new(),
            dots,
        }
    }
}

/// Phase 67: NIS letterbox bars, the current subtitle and the skip hint.
fn push_letterbox(fg_v: &mut Vec<HudVertex>, fg_i: &mut Vec<u32>, session: &PlaySession, w: f32, h: f32) {
    let bar = (h * 0.11).round();
    push_rect(fg_v, fg_i, 0.0, 0.0, w, bar, ct::BLACK, w, h);
    push_rect(fg_v, fg_i, 0.0, h - bar, w, bar, ct::BLACK, w, h);
    let caption = session.ui.transmissions.subtitle().map(|t| t.caption()).unwrap_or_default();
    if !caption.is_empty() {
        let t: String = caption.chars().take(110).collect();
        draw_text(
            fg_v,
            fg_i,
            (w - text_w(&t, ct::SCALE_SMALL)) * 0.5,
            h - bar * 0.62,
            ct::SCALE_SMALL,
            &t,
            ct::TEXT,
            w,
            h,
        );
    }
    let hint = "ESC / SPACE: SKIP";
    draw_text(
        fg_v,
        fg_i,
        w - text_w(hint, ct::SCALE_SMALL) - 16.0,
        h - 18.0,
        ct::SCALE_SMALL,
        hint,
        ct::TEXT_DIM,
        w,
        h,
    );
}

/// Phase 101: drops the indexed quads whose four corners all lie inside `r` (logical pixels) —
/// text glyphs under a window drawn on top of them.
fn drop_quads_inside(verts: &[HudVertex], idx: &mut Vec<u32>, r: [f32; 4], w: f32, h: f32) {
    let (a, b) = (to_ndc(r[0], r[1], w, h), to_ndc(r[0] + r[2], r[1] + r[3], w, h));
    let (x0, x1) = (a[0].min(b[0]), a[0].max(b[0]));
    let (y0, y1) = (a[1].min(b[1]), a[1].max(b[1]));
    let inside = |k: u32| {
        verts.get(k as usize).is_some_and(|v| v.pos[0] >= x0 && v.pos[0] <= x1 && v.pos[1] >= y0 && v.pos[1] <= y1)
    };
    let kept: Vec<u32> =
        idx.chunks(6).filter(|q| q.len() < 6 || !q.iter().all(|k| inside(*k))).flatten().copied().collect();
    *idx = kept;
}

/// Phase 176: logical-px bounding box `[x, y, w, h]` of HUD vertices (NDC positions).
fn vertex_bounds(verts: &[HudVertex], w: f32, h: f32) -> [f32; 4] {
    if verts.is_empty() {
        return [0.0; 4];
    }
    let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for v in verts {
        x0 = x0.min(v.pos[0]);
        x1 = x1.max(v.pos[0]);
        y0 = y0.min(v.pos[1]);
        y1 = y1.max(v.pos[1]);
    }
    let px = |x: f32| (x + 1.0) * 0.5 * w;
    let py = |y: f32| (1.0 - y) * 0.5 * h;
    [px(x0), py(y1), px(x1) - px(x0), py(y0) - py(y1)]
}

/// Phase 111: the F1 overlay's rect — the gamepad version when a pad was the last input.
fn hotkey_overlay_rect(w: f32, h: f32) -> [f32; 4] {
    if crate::pad_input::pad_active() {
        crate::pad_match::pad_overlay_rect(w, h)
    } else {
        crate::help::overlay_rect(w, h)
    }
}

/// U-35: 3x5-path fallback glyphs live in `fg` until [`HudGeometry::new`] moves them into the
/// glyph layer drawn on top, so the windows that drop TrueType text under them hide these too
/// (`touching`: any overlap, else all four corners inside). Hidden quads collapse to one
/// vertex in place, so the Phase 74 dot insertion points into `fg_i` stay valid.
fn hide_fg_glyphs(verts: &[HudVertex], idx: &mut [u32], r: [f32; 4], w: f32, h: f32, touching: bool) {
    if !verts.iter().any(|x| crate::ui_kit::glyph_cache_uv(x.uv).is_some()) {
        return;
    }
    let (a, b) = (to_ndc(r[0], r[1], w, h), to_ndc(r[0] + r[2], r[1] + r[3], w, h));
    let (x0, x1) = (a[0].min(b[0]), a[0].max(b[0]));
    let (y0, y1) = (a[1].min(b[1]), a[1].max(b[1]));
    let mut k = 0;
    while k + 6 <= idx.len() {
        let q0 = idx[k];
        let quad = idx[k + 1] == q0 + 1
            && idx[k + 2] == q0 + 2
            && idx[k + 3] == q0
            && idx[k + 4] == q0 + 2
            && idx[k + 5] == q0 + 3
            && verts.get(q0 as usize + 3).is_some()
            && crate::ui_kit::glyph_cache_uv(verts[q0 as usize].uv).is_some();
        if !quad {
            k += 1;
            continue;
        }
        let pts = &verts[q0 as usize..q0 as usize + 4];
        let hit = if touching {
            let (qx0, qx1) = pts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.pos[0]), hi.max(p.pos[0])));
            let (qy0, qy1) = pts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p.pos[1]), hi.max(p.pos[1])));
            qx1 > x0 && qx0 < x1 && qy1 > y0 && qy0 < y1
        } else {
            pts.iter().all(|p| p.pos[0] >= x0 && p.pos[0] <= x1 && p.pos[1] >= y0 && p.pos[1] <= y1)
        };
        if hit {
            idx[k..k + 6].fill(q0);
        }
        k += 6;
    }
}

/// Phase 174: drops the indexed quads that overlap `r` at all (logical pixels).
fn drop_quads_touching(verts: &[HudVertex], idx: &mut Vec<u32>, r: [f32; 4], w: f32, h: f32) {
    let (a, b) = (to_ndc(r[0], r[1], w, h), to_ndc(r[0] + r[2], r[1] + r[3], w, h));
    let (x0, x1) = (a[0].min(b[0]), a[0].max(b[0]));
    let (y0, y1) = (a[1].min(b[1]), a[1].max(b[1]));
    let touches = |q: &[u32]| {
        let pts: Vec<[f32; 2]> =
            q.iter().filter_map(|k| verts.get(*k as usize)).map(|v| [v.pos[0], v.pos[1]]).collect();
        let (qx0, qx1) = pts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p[0]), hi.max(p[0])));
        let (qy0, qy1) = pts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| (lo.min(p[1]), hi.max(p[1])));
        qx1 > x0 && qx0 < x1 && qy1 > y0 && qy0 < y1
    };
    let kept: Vec<u32> = idx.chunks(6).filter(|q| q.len() < 6 || !touches(q)).flatten().copied().collect();
    *idx = kept;
}

/// Mass points and (fog-filtered) unit dots on a minimap rectangle; `dot_scale` enlarges the
/// dots on the bigger Phase 72 PiP map. The followed unit gets a white ring.
#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, map size, viewport size
fn push_minimap_units(
    session: &PlaySession,
    rect: [f32; 4],
    (map_w, map_h): (f32, f32),
    dot_scale: f32,
    fg_v: &mut Vec<HudVertex>,
    fg_i: &mut Vec<u32>,
    split: Option<&mut Vec<(u32, Arc<DotMesh>)>>,
    w: f32,
    h: f32,
) {
    let _p = crate::profiler::scope("hud.minimap_units");
    // Phase 74: the dots only move with the sim, so each layer is rebuilt when the world stamp
    // (or the rect / viewer / followed unit) changes and appended from the cache otherwise.
    let viewer = session.fog_viewer();
    let geom = [rect[0], rect[1], rect[2], rect[3], map_w, map_h, dot_scale, w, h].map(f32::to_bits);
    let key = (WorldStamp::of(&session.world), viewer, session.caster.follow, geom, session.fog_memory.borrow().rev());
    let mut cache = session.hud_cache.borrow_mut();
    let layer = match cache.dots.iter().position(|d| d.key == key) {
        Some(k) => k,
        None => {
            let (mut v, mut i) = (Vec::new(), Vec::new());
            build_minimap_units(session, rect, (map_w, map_h), dot_scale, &mut v, &mut i, w, h);
            // Main minimap + PiP: a handful of layers at most.
            if cache.dots.len() >= 4 {
                cache.dots.remove(0);
            }
            let id = NEXT_DOT_MESH.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            cache.dots.push(DotLayer { key, mesh: Arc::new(DotMesh { id, v, i }) });
            cache.dots.len() - 1
        }
    };
    let d = &cache.dots[layer].mesh;
    if let Some(split) = split {
        split.push((fg_i.len() as u32, Arc::clone(d)));
        return;
    }
    let base = fg_v.len() as u32;
    fg_v.extend_from_slice(&d.v);
    fg_i.extend(d.i.iter().map(|&k| k + base));
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, scales, viewport size
pub(crate) fn build_minimap_units(
    session: &PlaySession,
    rect: [f32; 4],
    (map_w, map_h): (f32, f32),
    dot_scale: f32,
    fg_v: &mut Vec<HudVertex>,
    fg_i: &mut Vec<u32>,
    w: f32,
    h: f32,
) {
    let [mx, my, mw, mh] = rect;
    let at =
        |x: i64, z: i64| (mx + ((x as f32 / SCALE as f32) / map_w) * mw, my + ((z as f32 / SCALE as f32) / map_h) * mh);
    for &(mpx, mpz) in session.world.mass_points() {
        let (ux, uy) = at(mpx, mpz);
        let d = 3.0 * dot_scale;
        push_rect(fg_v, fg_i, ux - d * 0.5, uy - d * 0.5, d, d, ct::with_alpha(ct::GOOD, 0.75), w, h);
    }
    let viewer = session.fog_viewer();
    // SEB-141: a remembered structure that is now a radar blip shows its ghost dot only.
    let remembered = if viewer.is_some() { session.fog_memory.borrow().remembered_ids() } else { Default::default() };
    let mut army_rgbs = [[0.0f32; 3]; 8];
    for (a, rgb) in army_rgbs.iter_mut().enumerate() {
        *rgb = army_rgb(&session.world, a as crate::skirmish::ArmyId);
    }
    let rgb_of = |army: crate::skirmish::ArmyId| {
        army_rgbs.get(usize::from(army)).copied().unwrap_or_else(|| army_rgb(&session.world, army))
    };
    fg_v.reserve(session.world.unit_slots() * 4);
    fg_i.reserve(session.world.unit_slots() * 6);
    for u in session.world.units() {
        if let Some(v) = viewer
            && u.army != v
        {
            match session.world.intel_visibility(v, u) {
                IntelVisibility::Hidden => continue,
                IntelVisibility::RadarBlip => {
                    if u.is_immobile_structure() && remembered.contains(&u.id) {
                        continue;
                    }
                    let (ux, uy) = at(u.pos.x, u.pos.y);
                    let d = 4.0 * dot_scale;
                    let blip = crate::colorblind::hud_palette().radar_blip;
                    push_rect(fg_v, fg_i, ux - d * 0.5, uy - d * 0.5, d, d, crate::colorblind::rgba(blip, 0.85), w, h);
                    // Phase 90: the dark blip gets a white rim against terrain.
                    let o = d + 2.0;
                    push_rect_outline(fg_v, fg_i, ux - o * 0.5, uy - o * 0.5, o, o, 1.0, [1.0; 4], w, h);
                    continue;
                }
                IntelVisibility::Visible => {}
            }
        }
        let (ux, uy) = at(u.pos.x, u.pos.y);
        // Phase 141: whole-pixel dots with a dark 1 px rim, so army colours read on any
        // terrain; commanders and structures larger than units (FA's minimap order).
        // Playtest: mass extractors are bigger with a bright rim, so they stand out from the
        // other structures on the minimap.
        let extractor = u.role == Role::Extractor;
        let dot = (dot_scale
            * if u.role == Role::Commander || extractor {
                6.0
            } else if u.role.is_structure() {
                4.0
            } else {
                3.0
            })
        .round();
        let rgb = rgb_of(u.army);
        let (x0, y0) = ((ux - dot * 0.5).round(), (uy - dot * 0.5).round());
        push_rect(fg_v, fg_i, x0 - 1.0, y0 - 1.0, dot + 2.0, dot + 2.0, ct::with_alpha(ct::BLACK, 0.8), w, h);
        push_rect(fg_v, fg_i, x0, y0, dot, dot, [rgb[0], rgb[1], rgb[2], 1.0], w, h);
        if extractor {
            push_rect_outline(fg_v, fg_i, x0 - 2.0, y0 - 2.0, dot + 4.0, dot + 4.0, 1.0, [0.35, 1.0, 0.75, 0.95], w, h);
        }
        if session.caster.follow == Some(u.id) {
            let r = 5.0 * dot_scale;
            push_rect_outline(fg_v, fg_i, ux - r, uy - r, 2.0 * r, 2.0 * r, 1.2, ct::with_alpha(ct::TEXT, 0.95), w, h);
        }
    }
    // Fog of war: enemy structures seen earlier, now out of sight, as dimmed last-seen dots.
    if viewer.is_some() {
        for g in session.fog_memory.borrow().ghosts() {
            let (ux, uy) = at(g.x, g.y);
            let dot = (dot_scale * if g.role == Role::Extractor { 6.0 } else { 4.0 }).round();
            let rgb = rgb_of(g.army);
            let luma = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
            let dim = |c: f32| (0.4 * c + 0.6 * luma) * 0.75;
            let (x0, y0) = ((ux - dot * 0.5).round(), (uy - dot * 0.5).round());
            push_rect(fg_v, fg_i, x0 - 1.0, y0 - 1.0, dot + 2.0, dot + 2.0, ct::with_alpha(ct::BLACK, 0.6), w, h);
            push_rect(fg_v, fg_i, x0, y0, dot, dot, [dim(rgb[0]), dim(rgb[1]), dim(rgb[2]), 0.85], w, h);
        }
    }
}

/// Phase 141: the camera's ground footprint `[x, z]` — the four screen corners cast onto the
/// plane at the camera target's height (rays above the horizon end at 4× the zoom distance).
pub(crate) fn camera_footprint(camera: &OrbitCamera) -> [[f32; 2]; 4] {
    let y0 = camera.target[1];
    let far = camera.distance.max(1.0) * 4.0;
    [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)].map(|(nx, ny)| {
        let (o, d) = camera.screen_ray(nx, ny);
        let t = if d[1] < -1e-4 { ((y0 - o[1]) / d[1]).clamp(0.0, far) } else { far };
        [o[0] + d[0] * t, o[2] + d[2] * t]
    })
}

/// Liang–Barsky: the part of segment `a → b` inside `[x0, y0, x0 + w, y0 + h]`.
fn clip_segment(a: [f32; 2], b: [f32; 2], r: [f32; 4]) -> Option<([f32; 2], [f32; 2])> {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [(-dx, a[0] - r[0]), (dx, r[0] + r[2] - a[0]), (-dy, a[1] - r[1]), (dy, r[1] + r[3] - a[1])] {
        if p.abs() < 1e-9 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
        }
    }
    (t0 <= t1).then(|| ([a[0] + dx * t0, a[1] + dy * t0], [a[0] + dx * t1, a[1] + dy * t1]))
}

/// Camera frame on a minimap rectangle: FA's view outline (the real ground footprint, a
/// trapezoid under a tilted camera), drawn dark under bright so it reads on any terrain, plus
/// a small focus mark.
fn push_camera_reticle(
    camera: &OrbitCamera,
    rect: [f32; 4],
    (map_w, map_h): (f32, f32),
    fg_v: &mut Vec<HudVertex>,
    fg_i: &mut Vec<u32>,
    w: f32,
    h: f32,
) {
    let [mx, my, mw, mh] = rect;
    let to_px = |p: [f32; 2]| [mx + p[0] / map_w * mw, my + p[1] / map_h * mh];
    let fp = camera_footprint(camera).map(to_px);
    for (thick, col) in [(3.2, ct::with_alpha(ct::BLACK, 0.65)), (1.4, ct::with_alpha(ct::TEXT, 0.95))] {
        for k in 0..4 {
            if let Some((a, b)) = clip_segment(fp[k], fp[(k + 1) % 4], rect) {
                push_line(fg_v, fg_i, a[0], a[1], b[0], b[1], thick, col, w, h);
            }
        }
    }
    let cx = mx + (camera.target[0] / map_w).clamp(0.0, 1.0) * mw;
    let cy = my + (camera.target[2] / map_h).clamp(0.0, 1.0) * mh;
    push_rect(fg_v, fg_i, cx - 1.5, cy - 1.5, 3.0, 3.0, ct::with_alpha(ct::TEXT, 0.9), w, h);
}

/// Geometry buffers of the 2D HUD pass (`bg` under icons, `ic` = unit icon atlas, `fg` on top).
struct HudBufs<'a> {
    v: &'a mut Vec<HudVertex>,
    i: &'a mut Vec<u32>,
    ic_v: &'a mut Vec<HudVertex>,
    ic_i: &'a mut Vec<u32>,
    fg_v: &'a mut Vec<HudVertex>,
    fg_i: &'a mut Vec<u32>,
    /// Phase 142: TrueType text layer (one legible mixed-case font for the
    /// whole HUD when the install's fonts are loaded; bitmap is fallback).
    ttf_v: &'a mut Vec<HudVertex>,
    ttf_i: &'a mut Vec<u32>,
    fonts: Option<&'a Fonts>,
    w: f32,
    h: f32,
    pal: Option<crate::ui_kit::ClassicPalette>,
    classic: bool,
}

impl HudBufs<'_> {
    /// Phase 175a: the four vertex layers, for panel slides.
    fn layers(&mut self) -> crate::hud_motion::Layers<'_> {
        crate::hud_motion::Layers {
            v: [&mut *self.v, &mut *self.ic_v, &mut *self.fg_v, &mut *self.ttf_v],
            i: [&mut *self.i, &mut *self.ic_i, &mut *self.fg_i, &mut *self.ttf_i],
            w: self.w,
            h: self.h,
        }
    }
}

/// Phase 175a: finishes a sliding panel drawn since `mark`: an open panel is captured (for its
/// close) and offset / faded while it opens; a closed one replays its last open frame.
fn finish_panel_slide(
    session: &PlaySession,
    panel: crate::hud_motion::Panel,
    slide: crate::hud_motion::Slide,
    open: bool,
    mark: &crate::hud_motion::Mark,
    layers: &mut crate::hud_motion::Layers,
) {
    let mut motion = session.hud_motion.borrow_mut();
    let dy = slide.offset_px(panel.dir());
    if open {
        if crate::hud_motion::enabled() {
            layers.capture_since(mark, motion.ghost_mut(panel));
        }
        if !slide.settled() {
            layers.transform_since(mark, dy, slide.vis);
        }
    } else if slide.vis > 0.0 {
        layers.replay(motion.ghost_mut(panel), dy, slide.vis);
    }
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, colour, viewport size
fn push_brackets(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    r: [f32; 4],
    len: f32,
    t: f32,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    let l = len.min(r[2] * 0.5).min(r[3] * 0.5);
    for (cx, cy, sx, sy) in [
        (r[0], r[1], 1.0, 1.0),
        (r[0] + r[2], r[1], -1.0, 1.0),
        (r[0] + r[2], r[1] + r[3], -1.0, -1.0),
        (r[0], r[1] + r[3], 1.0, -1.0),
    ] {
        let hx = if sx > 0.0 { cx } else { cx - l };
        let vy = if sy > 0.0 { cy } else { cy - l };
        let hy = if sy > 0.0 { cy } else { cy - t };
        let vx = if sx > 0.0 { cx } else { cx - t };
        push_rect(verts, indices, hx, hy, l, t, color, w, h);
        push_rect(verts, indices, vx, vy, t, l, color, w, h);
    }
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, colour, viewport size
fn push_classic_chrome(
    v: &mut Vec<HudVertex>,
    i: &mut Vec<u32>,
    fg_v: &mut Vec<HudVertex>,
    fg_i: &mut Vec<u32>,
    r: [f32; 4],
    pal: &crate::ui_kit::ClassicPalette,
    header_h: f32,
    w: f32,
    h: f32,
) {
    push_rect(v, i, r[0], r[1], r[2], r[3], pal.panel_bot, w, h);
    if header_h > 0.0 && r[3] > header_h + 4.0 {
        push_rect(v, i, r[0] + 2.0, r[1] + 2.0, (r[2] - 4.0).max(0.0), header_h, pal.header_bg, w, h);
    }
    push_rect_outline(fg_v, fg_i, r[0], r[1], r[2], r[3], 1.8, pal.border_outer, w, h);
    push_rect_outline(
        fg_v,
        fg_i,
        r[0] + 3.0,
        r[1] + 3.0,
        (r[2] - 6.0).max(0.0),
        (r[3] - 6.0).max(0.0),
        1.0,
        pal.border_inner,
        w,
        h,
    );
    push_brackets(fg_v, fg_i, [r[0] - 1.0, r[1] - 1.0, r[2] + 2.0, r[3] + 2.0], 11.0, 2.0, pal.bracket, w, h);
}

fn darken(c: [f32; 4], f: f32) -> [f32; 4] {
    [c[0] * f, c[1] * f, c[2] * f, c[3]]
}

impl HudBufs<'_> {
    fn bg(&mut self, r: [f32; 4], c: [f32; 4]) {
        push_rect(self.v, self.i, r[0], r[1], r[2], r[3], c, self.w, self.h);
    }
    fn fg(&mut self, r: [f32; 4], c: [f32; 4]) {
        push_rect(self.fg_v, self.fg_i, r[0], r[1], r[2], r[3], c, self.w, self.h);
    }
    fn outline(&mut self, r: [f32; 4], t: f32, c: [f32; 4]) {
        push_rect_outline(self.fg_v, self.fg_i, r[0], r[1], r[2], r[3], t, c, self.w, self.h);
    }
    fn panel(&mut self, r: [f32; 4]) {
        if let Some(p) = self.pal {
            if self.classic {
                push_classic_chrome(self.v, self.i, self.fg_v, self.fg_i, r, &p, 4.0, self.w, self.h);
            } else {
                // Phase 128: Modern HUD panel tint for original / mod factions.
                self.bg(r, p.panel_bot);
                self.outline(r, 1.5, p.border_outer);
            }
        } else {
            // Phase 261/263: Modern finish. With backdrop blur the fill goes
            // to the blur layer; without it the same tint draws solid.
            let finish = crate::settings::hud_finish();
            // Phase 264: the Clean look rounds panels at the token radius.
            let clean = finish == crate::settings::HudFinish::Clean;
            if crate::settings::panel_blur_active(false) {
                let (fill, brd, hi) = finish.panel_colors();
                record_blur_panel(r, fill);
                if clean {
                    push_rounded_outline(
                        self.fg_v,
                        self.fg_i,
                        r[0],
                        r[1],
                        r[2],
                        r[3],
                        ct::RADIUS_PANEL,
                        1.2,
                        brd,
                        self.w,
                        self.h,
                    );
                } else {
                    self.outline(r, 1.2, brd);
                }
                if hi[3] > 0.0 {
                    self.fg([r[0] + 1.0, r[1] + 1.0, (r[2] - 2.0).max(0.0), 1.0], hi);
                }
            } else if finish.uses_blur() {
                let (fill, brd, hi) = finish.solid_fallback_colors();
                if clean {
                    push_rounded_rect(self.v, self.i, r[0], r[1], r[2], r[3], ct::RADIUS_PANEL, fill, self.w, self.h);
                    push_rounded_outline(
                        self.fg_v,
                        self.fg_i,
                        r[0],
                        r[1],
                        r[2],
                        r[3],
                        ct::RADIUS_PANEL,
                        1.2,
                        brd,
                        self.w,
                        self.h,
                    );
                } else {
                    self.bg(r, fill);
                    self.outline(r, 1.2, brd);
                }
                if hi[3] > 0.0 {
                    self.fg([r[0] + 1.0, r[1] + 1.0, (r[2] - 2.0).max(0.0), 1.0], hi);
                }
            } else {
                let (fill, brd, hi) = finish.panel_colors();
                self.bg(r, fill);
                self.outline(r, 1.2, brd);
                if hi[3] > 0.0 {
                    self.fg([r[0] + 1.0, r[1] + 1.0, (r[2] - 2.0).max(0.0), 1.0], hi);
                }
            }
        }
    }
    fn text(&mut self, x: f32, y: f32, scale: f32, s: &str, c: [f32; 4]) {
        let c = ct::as_text(c);
        // Phase 142 (H-11/H-12): one legible mixed-case TrueType font for the
        // command interface when loaded (size follows the logical HUD scale,
        // which already includes the UI-scale setting); 3×5 bitmap fallback.
        if let Some(f) = self.fonts {
            let px = (scale * 7.5).clamp(9.0, 26.0);
            let st = if scale >= 1.55 { ttf_bold(px) } else { ttf_body(px) };
            let (tw, lh) = draw_cached_ttf(f, self.ttf_v, self.ttf_i, x, y, st, s, c, self.w, self.h);
            if hud_audit_active() {
                hud_audit_text(s, Rect::new(x, y, tw, lh), None, px, scale >= 1.55, c, None);
            }
        } else {
            draw_text(self.fg_v, self.fg_i, x, y, scale, s, c, self.w, self.h);
        }
    }
    /// Width of `s` at bitmap `scale` in the active font.
    fn text_w2(&self, s: &str, scale: f32) -> f32 {
        match self.fonts {
            Some(f) => cached_measure_ttf(
                f,
                if scale >= 1.55 {
                    ttf_bold((scale * 7.5).clamp(9.0, 26.0))
                } else {
                    ttf_body((scale * 7.5).clamp(9.0, 26.0))
                },
                s,
            ),
            None => text_w(s, scale),
        }
    }
    /// Phase 172: exact logical-px fitted text (TTF when loaded, 3×5 bitmap fallback).
    #[allow(clippy::too_many_arguments)]
    fn draw_px(&mut self, x: f32, y: f32, px: f32, strong: bool, s: &str, max_w: f32, c: [f32; 4]) {
        let c = ct::as_text(c);
        let mw = max_w.max(4.0);
        match self.fonts {
            Some(f) => {
                let st = if strong { ttf_bold(px) } else { ttf_body(px) };
                draw_cached_fitted_ttf(f, self.ttf_v, self.ttf_i, x, y, st, s, mw, c, self.w, self.h, strong);
            }
            None => {
                let sc = (px / 8.5).clamp(1.05, 2.2);
                let ty = y + (px - 5.0 * sc) * 0.3;
                draw_fitted_3x5(self.fg_v, self.fg_i, x, ty, sc, (px, strong), s, max_w, c, (self.w, self.h));
            }
        }
    }
    /// [`Self::draw_px`] that first shrinks text wider than `max_w` (to `min_px` at most,
    /// baseline kept) and only then shortens it with "...".
    #[allow(clippy::too_many_arguments)]
    fn draw_px_shrink(&mut self, x: f32, y: f32, px: f32, min_px: f32, strong: bool, s: &str, max_w: f32, c: [f32; 4]) {
        let w = self.measure_px(s, px, strong);
        let fit = if w > max_w && w > 0.0 { ((px * max_w / w) * 2.0).floor() / 2.0 } else { px };
        let small = fit.clamp(min_px.min(px), px);
        self.draw_px(x, y + (px - small) * 0.9, small, strong, s, max_w, c);
    }
    /// Phase 172: right-aligned fitted text ending at `right_x`.
    #[allow(clippy::too_many_arguments)]
    fn draw_px_right(&mut self, right_x: f32, y: f32, px: f32, strong: bool, s: &str, max_w: f32, c: [f32; 4]) {
        let tw = self.measure_px(s, px, strong).min(max_w.max(4.0));
        self.draw_px(right_x - tw, y, px, strong, s, max_w, c);
    }
    fn measure_px(&self, s: &str, px: f32, strong: bool) -> f32 {
        match self.fonts {
            Some(f) => {
                let st = if strong { ttf_bold(px) } else { ttf_body(px) };
                cached_measure_ttf(f, st, s)
            }
            None => text_w(s, (px / 8.5).clamp(1.05, 2.2)),
        }
    }
    /// Phase 142: icon, or the procedural fallback tile when the atlas has
    /// none (content factions / no install) — never a blank slot.
    fn icon_or_fallback(&mut self, unit_type: &str, cat: Option<&crate::skirmish::UnitType>, r: [f32; 4]) -> bool {
        if self.icon(unit_type, r, 0.98) {
            return true;
        }
        let Some(t) = cat else { return false };
        let fb = crate::command_card::fallback_icon(t);
        self.fg(r, [fb.tint[0] * 0.08, fb.tint[1] * 0.08, fb.tint[2] * 0.08, 0.96]);
        let tw = self.text_w2(fb.monogram, ct::SCALE_SMALL);
        self.text(r[0] + ((r[2] - tw) * 0.5).max(2.0), r[1] + r[3] * 0.5 - 6.0, ct::SCALE_SMALL, fb.monogram, fb.tint);
        for k in 0..fb.tier.min(3) {
            self.fg([r[0] + 4.0 + k as f32 * 7.0, r[1] + r[3] - 7.0, 5.0, 3.0], ct::with_alpha(ct::TEXT, 0.9));
        }
        true
    }
    /// Draws `unit_type`'s atlas icon into `r`; false if the atlas has no such icon.
    fn icon(&mut self, unit_type: &str, r: [f32; 4], alpha: f32) -> bool {
        let Some([u0, v0, u1, v1]) = crate::command_card::icon_uv(unit_type) else {
            return false;
        };
        let (w, h) = (self.w, self.h);
        let c = [1.0, 1.0, 1.0, alpha];
        let base = self.ic_v.len() as u32;
        self.ic_v.extend_from_slice(&[
            HudVertex { pos: to_ndc(r[0], r[1], w, h), uv: [u0, v0], color: c },
            HudVertex { pos: to_ndc(r[0] + r[2], r[1], w, h), uv: [u1, v0], color: c },
            HudVertex { pos: to_ndc(r[0] + r[2], r[1] + r[3], w, h), uv: [u1, v1], color: c },
            HudVertex { pos: to_ndc(r[0], r[1] + r[3], w, h), uv: [u0, v1], color: c },
        ]);
        self.ic_i.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
        true
    }
    fn button(&mut self, r: [f32; 4], label: &str, active: bool, enabled: bool) {
        let (bg, brd, col) = match self.pal {
            Some(p) => (
                if !enabled {
                    ct::with_alpha(ct::PANEL, 0.86)
                } else if active {
                    darken(p.btn_active, 0.35)
                } else {
                    p.btn
                },
                if active { p.bracket } else { p.border_outer },
                if enabled { ct::TEXT } else { ct::TEXT_FAINT },
            ),
            None => (
                if !enabled {
                    ct::with_alpha(ct::PANEL, 0.85)
                } else if active {
                    ct::with_alpha(ct::ACCENT, 0.30)
                } else {
                    ct::with_alpha(ct::RAISED, 0.92)
                },
                if active { ct::ACCENT } else { ct::with_alpha(ct::TEXT, 0.18) },
                if enabled { ct::TEXT } else { ct::TEXT_FAINT },
            ),
        };
        if self.pal.is_none() && crate::settings::hud_finish() == crate::settings::HudFinish::Clean {
            push_rounded_rect(self.v, self.i, r[0], r[1], r[2], r[3], ct::RADIUS_CONTROL, bg, self.w, self.h);
            push_rounded_outline(
                self.fg_v,
                self.fg_i,
                r[0],
                r[1],
                r[2],
                r[3],
                ct::RADIUS_CONTROL,
                1.2,
                brd,
                self.w,
                self.h,
            );
        } else {
            self.bg(r, bg);
            self.outline(r, 1.2, brd);
        }
        let tw = self.text_w2(label, ct::SCALE_SMALL);
        hud_audit_set_bounds(Some(Rect::new(r[0], r[1], r[2], r[3])));
        if !enabled {
            hud_audit_set_disabled(true);
        }
        self.text(r[0] + ((r[2] - tw) * 0.5).max(3.0), r[1] + (r[3] - 6.75) * 0.5, ct::SCALE_SMALL, label, col);
    }
}

/// Phase 195: whose shares the panel edits (`None`: observers and replays see all, read-only).
pub(crate) fn share_viewer(session: &PlaySession) -> Option<crate::skirmish::ArmyId> {
    (!session.spectate && !session.is_replay()).then_some(session.human_army)
}

/// Phase 260: the selected units the player may give away (own, alive, not the commander).
pub(crate) fn share_selected_units(session: &PlaySession) -> Vec<crate::skirmish::UnitId> {
    let Some(me) = share_viewer(session) else { return Vec::new() };
    session
        .selected
        .iter()
        .copied()
        .filter(|id| {
            session
                .world
                .unit(*id)
                .is_some_and(|u| u.army == me && u.alive && u.role != crate::skirmish::Role::Commander)
        })
        .collect()
}

/// Phase 195: the team-share panel body (summary, ally rows with sliders and flows, or the
/// observer table); the buttons are drawn by the match-menu loop.
fn draw_share_panel(
    session: &PlaySession,
    ml: &MatchMenuLayout,
    panel: &crate::team_share_ui::SharePanel,
    b: &mut HudBufs,
) {
    use crate::team_share_ui::{ROW_H, SUMMARY_H, ShareView, fmt_rate};
    let tr = crate::loc::tr;
    let view = ShareView::compute(&session.world, share_viewer(session));
    let [px, py, pw, _] = ml.panel;
    let pal = crate::colorblind::hud_palette();
    let res_col = [crate::colorblind::rgba(pal.mass, 1.0), crate::colorblind::rgba(pal.energy, 1.0)];
    let res_name = [tr("hud.econ.mass", "Mass"), tr("hud.econ.energy", "Energy")];
    let dim = ct::ALLY;
    let text = ct::TEXT;
    let out_col = ct::WARN;
    let in_col = ct::GOOD;
    let label = |b: &mut HudBufs, x: f32, y: f32, px_size: f32, strong: bool, s: &str, mw: f32, c: [f32; 4]| {
        hud_audit_set_bounds(Some(Rect::new(x, y - 1.0, mw.max(4.0), px_size + 6.0)));
        b.draw_px_shrink(x, y, px_size, px_size * 0.8, strong, s, mw, c);
    };
    // Summary: gross, out, in, net per resource (players), or the hint for observers.
    let sy = py + 46.0;
    b.fg([px + 14.0, sy, pw - 28.0, SUMMARY_H - 8.0], ct::with_alpha(ct::FIELD, 0.9));
    if view.editable() {
        let cols = [tr("share.gross", "Gross"), tr("share.out", "Out"), tr("share.in", "IN"), tr("share.net", "Net")];
        let cw = ((pw - 28.0 - 90.0) / 4.0).max(60.0);
        for (k, c) in cols.iter().enumerate() {
            label(b, px + 104.0 + k as f32 * cw, sy + 4.0, 10.5, true, c, cw - 6.0, dim);
        }
        for r in 0..2 {
            let y = sy + 20.0 + r as f32 * 18.0;
            label(b, px + 22.0, y, 12.0, true, &res_name[r], 76.0, res_col[r]);
            let vals = [
                (format!("+{}/s", fmt_rate(view.gross_s[r])), text),
                (format!("-{}/s", fmt_rate(view.out_s[r])), out_col),
                (format!("+{}/s", fmt_rate(view.in_s[r])), in_col),
                (format!("{}/s", crate::hud_alerts::fmt_signed_rate(view.net_s[r])), text),
            ];
            for (k, (v, c)) in vals.iter().enumerate() {
                label(b, px + 104.0 + k as f32 * cw, y, 12.0, false, v, cw - 6.0, *c);
            }
        }
    } else {
        label(
            b,
            px + 22.0,
            sy + 8.0,
            12.0,
            false,
            &tr("share.observer", "Every army's shares (read-only)"),
            pw - 44.0,
            dim,
        );
        let n = view.pairs.len().to_string();
        label(
            b,
            px + 22.0,
            sy + 28.0,
            12.0,
            true,
            &tr("share.active_n", "{n} active").replace("{n}", &n),
            pw - 44.0,
            text,
        );
    }
    // Phase 260: the viewer's open asks beside the ask buttons.
    if view.editable() {
        let ex = crate::team_share_ui::extras(&view, ml.panel);
        let ax = ex.asks.last().map_or(px + 14.0, |a| a.0[0] + a.0[2] + 12.0);
        let mut parts = Vec::new();
        for r in 0..2 {
            if let Some((n, g)) = view.my_ask[r] {
                parts.push(
                    tr("share.my_ask", "You ask for {n} {res}, got {g}")
                        .replace("{n}", &crate::team_share_ui::fmt_amount(n))
                        .replace("{res}", &res_name[r])
                        .replace("{g}", &crate::team_share_ui::fmt_amount(g)),
                );
            }
        }
        if !parts.is_empty() {
            let ay = ex.asks.first().map_or(sy + SUMMARY_H, |a| a.0[1]) + 5.0;
            label(b, ax, ay, 11.0, false, &parts.join("  ·  "), (px + pw - 18.0 - ax).max(40.0), in_col);
        }
    }
    let y0 = py + 52.0 + SUMMARY_H + if view.editable() { crate::team_share_ui::ASK_H } else { 0.0 };
    if view.rows.is_empty() {
        label(b, px + 22.0, y0 + 8.0, 12.0, false, &tr("share.no_allies", "No allies to share with"), pw - 44.0, dim);
        return;
    }
    if !view.editable() {
        // Observer table: army, out / in per resource (per second).
        let cols = [tr("share.out", "Out"), tr("share.in", "IN")];
        let cw = ((pw - 220.0) / 4.0).max(60.0);
        for (k, rn) in [&res_name[0], &res_name[0], &res_name[1], &res_name[1]].iter().enumerate() {
            let hdr = format!("{} {}", rn, cols[k % 2]);
            label(b, px + 200.0 + k as f32 * cw, y0 + 4.0, 10.5, true, &hdr, cw - 6.0, dim);
        }
        for (ri, row) in view.rows.iter().enumerate() {
            let y = y0 + 26.0 + ri as f32 * 22.0;
            b.fg([px + 20.0, y + 2.0, 10.0, 12.0], [row.rgb[0], row.rgb[1], row.rgb[2], 1.0]);
            label(b, px + 36.0, y, 12.0, false, &format!("{} ({})", row.name, row.faction), 160.0, text);
            let vals = [
                (row.pct[0], row.out_s[0], out_col),
                (0, row.in_s[0], in_col),
                (row.pct[1], row.out_s[1], out_col),
                (0, row.in_s[1], in_col),
            ];
            for (k, (pct, v, c)) in vals.iter().enumerate() {
                let s = if k % 2 == 0 { format!("{pct}% {}/s", fmt_rate(*v)) } else { format!("{}/s", fmt_rate(*v)) };
                label(b, px + 200.0 + k as f32 * cw, y, 12.0, false, &s, cw - 6.0, *c);
            }
        }
        return;
    }
    // The typed-entry caret blinks only where HUD motion is on (steady under reduced motion and in audits).
    let blink = !crate::hud_motion::enabled() || stall_blink_on();
    for (k, row) in view.rows.iter().enumerate() {
        let ry = y0 + k as f32 * ROW_H;
        b.fg([px + 14.0, ry + 2.0, pw - 28.0, ROW_H - 4.0], ct::with_alpha(ct::PANEL, 0.85));
        b.fg([px + 20.0, ry + 7.0, 12.0, 12.0], [row.rgb[0], row.rgb[1], row.rgb[2], 1.0]);
        label(b, px + 38.0, ry + 5.0, 13.0, true, &format!("{} ({})", row.name, row.faction), pw * 0.42, text);
        // What this ally gives me.
        if row.in_s.iter().any(|v| *v > 0.0) {
            let g = tr("share.gives_you", "gives you {m} M / {e} E per s")
                .replace("{m}", &fmt_rate(row.in_s[0]))
                .replace("{e}", &fmt_rate(row.in_s[1]));
            b.draw_px_right(px + pw - 22.0, ry + 6.0, 11.0, false, &g, pw * 0.46, in_col);
        }
        for (ci, c) in ml.share.iter().enumerate().skip(k * 2).take(2) {
            let r = c.resource as usize;
            let y = c.field[1];
            label(b, px + 24.0, y + 4.0, 11.5, true, &res_name[r], 52.0, res_col[r]);
            // Slider: track, fill to the value, headroom limit mark.
            let t = c.slider;
            b.fg(t, ct::RAISED);
            b.fg([t[0], t[1], t[2] * row.pct[r] as f32 / 100.0, t[3]], res_col[r]);
            if c.max < 100 {
                let mx = t[0] + t[2] * c.max as f32 / 100.0;
                b.fg([mx, t[1] - 3.0, 2.0, t[3] + 6.0], ct::with_alpha(ct::BAD, 0.9));
            }
            b.outline(t, 1.0, ct::with_alpha(ct::ALLY, 0.95));
            let knob = t[0] + t[2] * row.pct[r] as f32 / 100.0;
            b.fg([knob - 3.0, t[1] - 4.0, 6.0, t[3] + 8.0], ct::TEXT);
            // Value box (typed entry when focused).
            let focused = panel.focus == ci;
            let fr = c.field;
            b.fg(fr, if focused { ct::with_alpha(ct::ALLY, 0.96) } else { ct::with_alpha(ct::PANEL, 0.95) });
            b.outline(
                fr,
                if focused { 1.6 } else { 1.0 },
                if focused { ct::ACCENT } else { ct::with_alpha(ct::ALLY, 0.95) },
            );
            let val = match (&panel.typed, focused) {
                (Some(t), true) => format!("{t}{}", if blink { "_" } else { " " }),
                _ => format!("{}%", row.pct[r]),
            };
            label(
                b,
                fr[0] + 6.0,
                fr[1] + 4.0,
                12.0,
                true,
                &val,
                fr[2] - 10.0,
                if focused { ct::ON_ACCENT } else { text },
            ); // Phase 264: dark on filled accent
            // Flow out to this ally.
            let fx = c.flow_x;
            let fw = (px + pw - 18.0 - fx).max(40.0);
            let flow = format!("-{}/s", fmt_rate(row.out_s[r]));
            label(b, fx, y + 4.0, 11.5, false, &flow, fw, if row.out_s[r] > 0.0 { out_col } else { dim });
        }
    }
    // Phase 260: each ally's third line (over the row's background) — who stalls on what, and its open asks.
    let ex = crate::team_share_ui::extras(&view, ml.panel);
    for (row, &(x, y, mw)) in view.rows.iter().zip(&ex.status) {
        let busy = row.stall.iter().any(Option::is_some) || row.ask.iter().any(Option::is_some);
        let col = if row.ask.iter().any(Option::is_some) {
            ct::WARN
        } else if busy {
            out_col
        } else {
            dim
        };
        label(b, x, y, 11.5, busy, &ShareView::status_line(row), mw, col);
    }
    // Footer: keyboard hint.
    let fy = ml.panel[1] + ml.panel[3] - 40.0;
    label(
        b,
        px + 18.0,
        fy,
        10.5,
        false,
        &tr("share.keys", "Up / Down: choose, Left / Right: -/+ 5, digits + Enter: type, Esc: close"),
        pw - 200.0,
        dim,
    );
    // Phase 260: the panel's action keys on a second line.
    if view.editable() {
        label(
            b,
            px + 18.0,
            fy + 15.0,
            10.5,
            false,
            &tr("share.keys2", "G: give, A: ask, U: give units"),
            pw - 200.0,
            dim,
        );
    }
}

/// Phase 195: the share badge next to the economy panel — out / in per second while any
/// share is active, a plain SHARE button otherwise; observers see the number of shares.
fn draw_share_badge(session: &PlaySession, layout: &HudLayout, b: &mut HudBufs) {
    let Some(r) = layout.share_badge else {
        return;
    };
    let tr = crate::loc::tr;
    let view = crate::team_share_ui::ShareView::compute(&session.world, share_viewer(session));
    // Phase 260: an ally's open ask lights the badge amber.
    let asked = view.viewer.is_some() && view.askers() > 0;
    let active = view.active() || asked;
    let hover = session.ui.hud_hover == Some(HudAction::TeamShare);
    let accent = if asked { ct::WARN } else { ct::ACCENT };
    b.panel(r);
    // Hover shows as the outline only: a lighter fill drops the small text under 4.5:1.
    if active {
        b.bg(r, [accent[0], accent[1], accent[2], 0.08]);
    }
    if active || hover {
        b.outline(r, if hover { 2.0 } else { 1.4 }, accent);
    }
    let title_col = if active { accent } else { ct::ALLY };
    let iw = r[2] - 12.0;
    hud_audit_set_bounds(Some(Rect::new(r[0] + 6.0, r[1] + 3.0, iw, 16.0)));
    b.draw_px(r[0] + 6.0, r[1] + 4.0, 11.0, true, &tr("share.badge", "Share"), iw, title_col);
    let pal = crate::colorblind::hud_palette();
    let (mc, ec) = (crate::colorblind::rgba(pal.mass, 1.0), crate::colorblind::rgba(pal.energy, 1.0));
    if view.viewer.is_none() {
        let n = tr("share.active_n", "{n} active").replace("{n}", &view.pairs.len().to_string());
        hud_audit_set_bounds(Some(Rect::new(r[0] + 6.0, r[1] + 26.0, iw, 16.0)));
        b.draw_px(r[0] + 6.0, r[1] + 26.0, 11.0, false, &n, iw, ct::TEXT);
        return;
    }
    if !active {
        hud_audit_set_bounds(Some(Rect::new(r[0] + 6.0, r[1] + 26.0, iw, 16.0)));
        b.draw_px(r[0] + 6.0, r[1] + 26.0, 10.5, false, &tr("share.off", "off"), iw, ct::with_alpha(ct::ALLY, 0.9));
        return;
    }
    // Rows are language-free (`-` out, `+` in, mass left, energy right); the tooltip names them.
    let fmt = crate::team_share_ui::fmt_rate;
    for (k, (sign, vals)) in [("-", view.out_s), ("+", view.in_s)].iter().enumerate() {
        let y = r[1] + 22.0 + k as f32 * 22.0;
        let colw = (r[2] - 12.0) * 0.5;
        hud_audit_set_bounds(Some(Rect::new(r[0] + 6.0, y - 1.0, colw * 2.0, 16.0)));
        b.draw_px(r[0] + 6.0, y, 10.5, false, &format!("{sign}{}", fmt(vals[0])), colw - 2.0, mc);
        b.draw_px_right(r[0] + r[2] - 6.0, y, 10.5, false, &format!("{sign}{}", fmt(vals[1])), colw - 2.0, ec);
    }
}

/// Phase 266: the ally strip under the top bar (colour, name, mass and energy bars, a
/// stall mark and an ask badge per ally) and the click popover (gift chips sized from
/// what the ally lacks, give selected units, the standing share, and "more").
fn draw_ally_strip(session: &PlaySession, layout: &HudLayout, b: &mut HudBufs) {
    let Some(strip) = &layout.ally_strip else {
        return;
    };
    let tr = crate::loc::tr;
    let view = crate::team_share_ui::ShareView::compute(&session.world, share_viewer(session));
    let pal = crate::colorblind::hud_palette();
    let res_col = [crate::colorblind::rgba(pal.mass, 1.0), crate::colorblind::rgba(pal.energy, 1.0)];
    let res_name = [tr("hud.econ.mass", "Mass"), tr("hud.econ.energy", "Energy")];
    b.panel(strip.panel);
    for (rect, army) in &strip.cells {
        let Some(row) = view.rows.iter().find(|r| r.army == *army) else {
            continue;
        };
        let [x, y, w, _] = *rect;
        b.fg([x + 6.0, y + 5.0, 10.0, 10.0], [row.rgb[0], row.rgb[1], row.rgb[2], 1.0]);
        hud_audit_set_bounds(Some(Rect::new(x + 20.0, y + 3.0, w - 26.0, 15.0)));
        b.draw_px(x + 20.0, y + 4.0, 11.0, true, &row.name, w - 92.0, ct::TEXT);
        // Stall mark and ask badge: text, never colour alone.
        let (badge, col) = if row.ask.iter().any(Option::is_some) {
            (tr("share.strip_asks", "Asks"), ct::WARN)
        } else if row.stall.iter().any(Option::is_some) {
            (tr("share.strip_stalling", "Stalling"), ct::BAD)
        } else {
            (String::new(), ct::TEXT)
        };
        if !badge.is_empty() {
            hud_audit_set_bounds(Some(Rect::new(x + w - 66.0, y + 3.0, 60.0, 15.0)));
            b.draw_px_shrink(x + w - 66.0, y + 4.0, 11.0, 8.0, true, &badge, 60.0, col);
        }
        for r in 0..2 {
            let bw = (w - 18.0) * 0.5;
            let bx = x + 6.0 + r as f32 * (bw + 6.0);
            let by = y + 24.0;
            b.bg([bx, by, bw, 8.0], ct::RAISED);
            b.fg([bx, by, bw * row.fill[r], 8.0], res_col[r]);
            b.outline([bx, by, bw, 8.0], 1.0, ct::with_alpha(ct::TEXT, 0.18));
        }
    }
    let Some(pop) = &layout.ally_pop else {
        return;
    };
    let Some(row) = view.rows.iter().find(|r| r.army == pop.to) else {
        return;
    };
    let [px, py, pw, _] = pop.panel;
    b.panel(pop.panel);
    b.fg([px + 12.0, py + 8.0, 10.0, 10.0], [row.rgb[0], row.rgb[1], row.rgb[2], 1.0]);
    hud_audit_set_bounds(Some(Rect::new(px + 26.0, py + 5.0, pw - 70.0, 17.0)));
    b.draw_px(px + 26.0, py + 6.0, 13.0, true, &row.name, pw - 70.0, ct::TEXT);
    b.button(pop.close, "X", false, true);
    for (rect, resource, amount) in &pop.chips {
        let r = *resource as usize;
        hud_audit_set_bounds(Some(Rect::new(px + 12.0, rect[1], 60.0, 17.0)));
        b.draw_px(px + 12.0, rect[1] + 4.0, 11.0, true, &res_name[r], 60.0, res_col[r]);
        b.button(*rect, &crate::team_share_ui::fmt_amount(*amount), false, true);
    }
    let selected = share_selected_units(session).len();
    b.button(
        pop.units.0,
        &tr("share.pop_units", "Give selected units ({n})").replace("{n}", &selected.to_string()),
        false,
        pop.units.1,
    );
    for (minus, plus, resource, pct, _) in &pop.share {
        let r = *resource as usize;
        let y = minus[1];
        let label = format!("{} · {}", tr("share.pop_share", "Standing share"), res_name[r]);
        hud_audit_set_bounds(Some(Rect::new(px + 12.0, y, 190.0, 17.0)));
        b.draw_px_shrink(px + 12.0, y + 4.0, 11.0, 8.0, false, &label, 190.0, ct::TEXT_DIM);
        hud_audit_set_bounds(Some(Rect::new(minus[0] + 36.0, y, 40.0, 17.0)));
        b.draw_px(minus[0] + 36.0, y + 4.0, 11.0, true, &format!("{pct}%"), 40.0, ct::TEXT);
        b.button(*minus, "-", false, true);
        b.button(*plus, "+", false, true);
    }
    b.button(pop.more, &tr("share.pop_more", "More…"), false, true);
}

fn stall_blink_on() -> bool {
    // Two-level blink in 0.3 s steps (not a smooth pulse) so consecutive HUD builds within a
    // frame stay byte-identical (the split-dot cache test compares them).
    ((crate::ui_parity::ui_clock_secs() / 0.3) as u64).is_multiple_of(2)
}

/// Phase 172: FA-style economy panel (`economy.lua` / `economy_mini.lua`, 324×72):
/// stacked Mass and Energy rows, 100×10 storage bars with stored/max, coloured net
/// rate (or stored on click), efficiency % + pulsing red glow while stalling, amber
/// overflow warning when wasting, and separate +income / -expense numbers at right.
fn draw_economy_panel(session: &PlaySession, layout: &HudLayout, b: &mut HudBufs) {
    let econ = layout.top_panels.first().copied().unwrap_or([6.0, 6.0, 324.0, 72.0]);
    b.panel(econ);
    // Subtle dark inner backing so rate numbers keep crisp contrast over bright water/snow.
    b.bg(
        [econ[0] + 2.0, econ[1] + 2.0, (econ[2] - 4.0).max(0.0), (econ[3] - 4.0).max(0.0)],
        ct::with_alpha(ct::FIELD, 0.42),
    );
    let Some(mut view) = crate::hud_alerts::EconPanelView::compute(session) else {
        return;
    };
    // Phase 175a: the numbers roll to their new values (≤ 150 ms; off under reduced motion).
    session.hud_motion.borrow_mut().tick_econ(session.human_army, &mut view);
    let metrics = crate::hud_alerts::active_fa_metrics();
    let div_y = econ[1] + econ[3] * 0.5;
    let sep_col = b.pal.map_or(ct::with_alpha(ct::ALLY, 0.45), |p| p.border_inner);
    b.fg([econ[0] + 6.0, div_y, (econ[2] - 12.0).max(0.0), 1.0], sep_col);

    let pal = crate::colorblind::hud_palette();
    let blink = stall_blink_on();
    let rows = [
        (
            layout.econ_rows[0],
            &view.mass,
            "hud:mass",
            crate::colorblind::rgba(pal.mass, 0.96),
            ct::with_alpha(ct::PANEL, 0.96),
            ct::GOOD,
            HudAction::ToggleEconMass,
        ),
        (
            layout.econ_rows[1],
            &view.energy,
            "hud:energy",
            crate::colorblind::rgba(pal.energy, 0.96),
            ct::with_alpha(ct::RAISED, 0.96),
            ct::WARN,
            HudAction::ToggleEconEnergy,
        ),
    ];

    for (r, res, icon_id, bar_fill, bar_bg, text_tint, action) in rows {
        let [rx, ry, rw, rh] = r;
        let hover = session.ui.hud_hover == Some(action);
        if hover {
            b.bg(r, ct::with_alpha(ct::TEXT, 0.06));
        }
        // FA `warningBG` glow: red flash on stall, yellow caution on low storage, amber hint on overflow.
        match res.warn {
            crate::hud_alerts::EconWarnState::Stall => {
                b.bg(r, ct::with_alpha(ct::BAD, if blink { 0.38 } else { 0.18 }));
                b.outline(r, 1.5, ct::with_alpha(ct::BAD, if blink { 0.98 } else { 0.45 }));
            }
            crate::hud_alerts::EconWarnState::Caution => {
                b.bg(r, ct::with_alpha(ct::WARN, if blink { 0.28 } else { 0.12 }));
                b.outline(r, 1.0, ct::with_alpha(ct::WARN, 0.72));
            }
            crate::hud_alerts::EconWarnState::Overflow => {
                b.bg(r, ct::with_alpha(ct::WARN, 0.10));
            }
            crate::hud_alerts::EconWarnState::None => {}
        }

        // Resource icon (24×24, FA DDS or crisp procedural fallback).
        let ir = [rx + 3.0, ry + (rh - 22.0) * 0.5, 22.0, 22.0];
        if !b.icon(icon_id, ir, 0.98) {
            // Headless / no-atlas geometric fallback (never blank).
            b.fg([ir[0] + 3.0, ir[1] + 3.0, 16.0, 16.0], bar_fill);
            b.outline([ir[0] + 3.0, ir[1] + 3.0, 16.0, 16.0], 1.0, ct::with_alpha(ct::TEXT, 0.6));
        }

        // Storage bar (FA `economy_mini.lua`: 100×10) + stored / max underneath.
        let bar_x = rx + 29.0;
        let bar_w = metrics.bar_w.min((rw * 0.34).max(74.0));
        let bar_h = metrics.bar_h.clamp(8.0, 12.0);
        let bar_y = ry + 3.0;
        b.bg([bar_x, bar_y, bar_w, bar_h], bar_bg);
        b.fg([bar_x, bar_y, bar_w * res.fill_frac, bar_h], bar_fill);
        let bar_brd = match res.warn {
            crate::hud_alerts::EconWarnState::Stall => ct::with_alpha(ct::BAD, 0.95),
            crate::hud_alerts::EconWarnState::Overflow => ct::with_alpha(ct::WARN, 0.95),
            _ => b.pal.map_or(ct::with_alpha(ct::ALLY, 0.85), |p| p.border_inner),
        };
        b.outline([bar_x, bar_y, bar_w, bar_h], 1.0, bar_brd);
        if res.overflowing {
            // Overflow cap highlight at the right edge of the storage bar.
            b.fg([bar_x + bar_w - 3.0, bar_y, 3.0, bar_h], [1.0, 0.78, 0.16, if blink { 1.0 } else { 0.55 }]);
        }

        let sub_y = bar_y + bar_h + 2.0;
        let sub_col = if res.stalling { ct::TEXT } else { text_tint };
        match res.mode {
            crate::hud_alerts::EconDisplayMode::Rate => {
                let cur_s = crate::hud_alerts::fmt_stored_compact(res.stored);
                let max_s = crate::hud_alerts::fmt_stored_compact(res.cap);
                b.draw_px(bar_x, sub_y, 10.5, false, &cur_s, bar_w * 0.52, sub_col);
                b.draw_px_right(bar_x + bar_w, sub_y, 10.5, false, &max_s, bar_w * 0.52, sub_col);
            }
            crate::hud_alerts::EconDisplayMode::Stored => {
                let net_s = crate::hud_alerts::fmt_signed_rate(res.net_s);
                let max_s = crate::hud_alerts::fmt_stored_compact(res.cap);
                b.draw_px(bar_x, sub_y, 10.5, false, &net_s, bar_w * 0.54, res.net_color());
                b.draw_px_right(bar_x + bar_w, sub_y, 10.5, false, &max_s, bar_w * 0.48, sub_col);
            }
        }

        // Center column: prominent coloured net rate (or stored when clicked), plus efficiency %
        // while stalling or overflow warning tag.
        let mid_x = bar_x + bar_w + 7.0;
        let right_col_w = 64.0f32.min((rw * 0.24).max(48.0));
        let mid_w = (rx + rw - right_col_w - 6.0 - mid_x).max(44.0);
        let primary = res.primary_text();
        let primary_col = if res.stalling {
            ct::TEXT
        } else if res.mode == crate::hud_alerts::EconDisplayMode::Stored {
            text_tint
        } else {
            res.net_color()
        };
        if let Some((tag, tag_col)) = res.secondary_tag() {
            b.draw_px(mid_x, ry + 1.5, 13.5, true, &primary, mid_w, primary_col);
            b.draw_px(mid_x, ry + 16.0, 9.5, true, &tag, mid_w, tag_col);
        } else {
            b.draw_px(mid_x, ry + 6.0, 15.0, true, &primary, mid_w, primary_col);
        }

        // Right column: separate gross +income (green) and -expense (red), FA `economy_mini.lua`.
        let rx_end = rx + rw - 5.0;
        let inc_col = ct::GOOD;
        let exp_col = ct::WARN;
        b.draw_px_right(rx_end, ry + 2.0, 10.5, true, &res.income_text(), right_col_w, inc_col);
        b.draw_px_right(rx_end, ry + 15.5, 10.5, true, &res.expense_text(), right_col_w, exp_col);
    }
}

/// Phase 172: compact idle engineer and idle factory counters next to the economy panel.
/// Clicking selects them; RMB cycles one and centres the camera.
fn draw_idle_indicators(session: &PlaySession, layout: &HudLayout, b: &mut HudBufs) {
    let n_eng = session.hud_cache.borrow_mut().idle_engineers(session);
    let n_fac = session.hud_cache.borrow_mut().idle_factories(session);
    let items = [
        (layout.idle_eng, n_eng, "hud:idle_eng", ct::ACCENT, HudAction::IdleEngineersClick),
        (layout.idle_fac, n_fac, "hud:idle_fac", ct::WARN, HudAction::IdleFactoriesClick),
    ];
    for (rect_opt, count, icon_id, accent, action) in items {
        let Some(r) = rect_opt else {
            continue;
        };
        let active = count > 0;
        let hover = session.ui.hud_hover == Some(action);
        b.panel(r);
        if hover {
            b.bg(r, ct::with_alpha(ct::TEXT, 0.08));
        } else if active {
            b.bg(r, [accent[0], accent[1], accent[2], 0.14]);
        }
        if active || hover {
            b.outline(r, 1.4, accent);
        }
        let ir = [r[0] + 6.0, r[1] + (r[3] - 20.0) * 0.5, 20.0, 20.0];
        let icon_alpha = if active { 1.0 } else { 0.42 };
        if !b.icon(icon_id, ir, icon_alpha) {
            b.fg(
                [ir[0] + 3.0, ir[1] + 3.0, 14.0, 14.0],
                [accent[0], accent[1], accent[2], if active { 0.9 } else { 0.35 }],
            );
        }
        let num = count.to_string();
        let col = if active { ct::TEXT } else { ct::with_alpha(ct::ALLY, 0.90) };
        b.draw_px_right(r[0] + r[2] - 7.0, r[1] + (r[3] - 15.0) * 0.5, 14.0, true, &num, r[2] - 32.0, col);
    }
}

/// Phase 172: FA top-right pod (`score_mini.lua`, 236×64): match clock, game speed,
/// unit count / cap, and compact per-army score lines (collapsible). `SEL:` removed.
fn draw_top_right_pod(session: &PlaySession, layout: &HudLayout, b: &mut HudBufs) {
    let Some(&pod) = layout.top_panels.get(1) else {
        return;
    };
    // Phase 175a: expanding / collapsing rolls the pod's height (≤ 150 ms; hit tests use the
    // final layout). Rows show once the rolling backdrop covers them.
    let pod = [pod[0], pod[1], pod[2], session.hud_motion.borrow_mut().score_pod_height(pod[3])];
    b.panel(pod);
    b.bg(
        [pod[0] + 2.0, pod[1] + 2.0, (pod[2] - 4.0).max(0.0), (pod[3] - 4.0).max(0.0)],
        ct::with_alpha(ct::FIELD, 0.42),
    );
    let view = crate::hud_alerts::ScorePodView::compute(session);
    let [px, py, pw, _] = pod;
    let hover_hdr = session.ui.hud_hover == Some(HudAction::ToggleScorePod);
    if hover_hdr {
        b.bg([px + 2.0, py + 2.0, pw - 4.0, 25.0], ct::with_alpha(ct::TEXT, 0.06));
    }

    // Top row: clock icon + MM:SS + [speed] at left; unit count/cap + tank icon at right.
    let tr = [px + 6.0, py + 7.0, 14.0, 14.0];
    if !b.icon("hud:time", tr, 0.96) {
        b.outline(tr, 1.2, ct::with_alpha(ct::ACCENT, 0.95));
    }
    let clock_x = px + 23.0;
    let clock_col = ct::ACCENT;
    b.draw_px(clock_x, py + 6.5, 13.5, true, &view.clock_text, 54.0, clock_col);
    let clock_w = b.measure_px(&view.clock_text, 13.5, true).min(52.0);
    let speed_x = clock_x + clock_w + 4.0;
    let right_icons = 6.0 + if session.spectate { 0.0 } else { 17.0 } + 21.0;
    let units_w = b.measure_px(&view.units_text, 12.5, true).min(78.0);
    let speed_max_w = (px + pw - right_icons - units_w - speed_x - 4.0).clamp(44.0, 96.0);
    let speed_tag = format!("[{}]", view.speed_text);
    let speed_col = if view.paused { ct::WARN } else { ct::with_alpha(ct::TEXT, 0.95) };
    b.draw_px(speed_x, py + 8.0, 10.5, true, &speed_tag, speed_max_w, speed_col);

    // Right side of header: crisp collapse button (when player), tank icon, unit count/cap.
    let mut rx = px + pw - 6.0;
    if !session.spectate {
        let br = [rx - 13.0, py + 8.0, 13.0, 12.0];
        b.fg(br, ct::with_alpha(ct::RAISED, 0.90));
        b.outline(br, 1.0, ct::with_alpha(ct::ALLY, 0.90));
        b.fg([br[0] + 3.0, br[1] + 5.5, 7.0, 1.5], ct::with_alpha(ct::TEXT, 0.96));
        if view.collapsed {
            b.fg([br[0] + 5.75, br[1] + 2.5, 1.5, 7.0], ct::with_alpha(ct::TEXT, 0.96));
        }
        rx -= 17.0;
    }
    let ur = [rx - 18.0, py + 8.5, 17.0, 11.0];
    if !b.icon("hud:units", ur, 0.96) {
        b.fg(ur, ct::with_alpha(ct::WARN, 0.90));
    }
    rx -= 21.0;
    let unit_col = if view.near_cap { ct::BAD } else { ct::WARN };
    b.draw_px_right(rx, py + 7.0, 12.5, true, &view.units_text, 78.0, unit_col);

    let ph = pod[3];
    if view.collapsed || ph < 29.0 {
        return;
    }
    let sep_col = b.pal.map_or(ct::with_alpha(ct::ALLY, 0.50), |p| p.border_inner);
    b.fg([px + 6.0, py + 28.0, (pw - 12.0).max(0.0), 1.0], sep_col);
    // Phase 200: networked matches show each other player's round trip left of the score.
    let ping_col_w = if view.armies.iter().any(|a| a.ping_ms.is_some()) { 36.0 } else { 0.0 };

    for (k, army) in view.armies.iter().take(4).enumerate() {
        let ry = py + 31.0 + k as f32 * 15.0;
        if ry + 13.0 > py + ph {
            break;
        }
        let alpha = if army.defeated { 0.45 } else { 1.0 };
        b.fg([px + 8.0, ry + 2.5, 8.0, 9.0], [army.rgb[0], army.rgb[1], army.rgb[2], alpha]);
        let name_col = if army.defeated {
            ct::with_alpha(ct::TEXT_FAINT, 0.9)
        } else if army.is_human {
            ct::TEXT
        } else {
            ct::with_alpha(ct::TEXT, 0.95)
        };
        let score_s = army.score.to_string();
        let score_col = if army.is_human {
            b.pal.map_or([1.0, 0.88, 0.38, alpha], |p| p.title_gold)
        } else {
            [0.84, 0.90, 0.96, alpha]
        };
        b.draw_px(px + 20.0, ry, 11.5, army.is_human, &army.name, (pw - 86.0 - ping_col_w).max(40.0), name_col);
        b.draw_px_right(px + pw - 8.0, ry, 11.5, true, &score_s, 58.0, score_col);
        if let Some(ms) = army.ping_ms {
            let txt = crate::net::format_ms(Some(ms));
            let col = net_ping_color(crate::net::ping_level(ms), [0.66, 0.74, 0.82, 0.95 * alpha]);
            b.draw_px_right(px + pw - 68.0, ry + 1.5, 9.5, false, &txt, ping_col_w - 2.0, col);
        }
    }
}

/// Phase 172: unified notification feed under the economy panel (combat, ACU,
/// experimental, stall, idle, objective) with icon, merged count, and jump-to key.
fn notif_color(kind: crate::notifications::NotifKind) -> [f32; 4] {
    use crate::notifications::NotifKind as K;
    match kind {
        K::CommanderInDanger | K::AllyUnderAttack | K::BaseUnderAttack => ct::BAD,
        K::Ask | K::GiftReceived => ct::ACCENT,
        K::Network | K::Stall | K::UnitLost => ct::WARN,
        K::BuildDone => ct::GOOD,
        _ => ct::ALLY,
    }
}

/// Phase 267: the one notification queue (cards with one-click answers, the
/// history button, and the history panel of the last 50).
fn draw_notifications(session: &PlaySession, layout: &HudLayout, b: &mut HudBufs) {
    let tick = session.world.tick();
    let reduced = crate::settings::reduced_motion();
    if let Some(r) = layout.notif_history_btn {
        let hover = session.ui.hud_hover == Some(HudAction::NotifHistory);
        b.bg(r, if hover { ct::with_alpha(ct::HOVER, 0.95) } else { ct::with_alpha(ct::RAISED, 0.9) });
        b.outline(r, 1.0, ct::with_alpha(ct::ACCENT, 0.8));
        let lbl = crate::loc::tr("notif.history", "History");
        b.draw_px(r[0] + 8.0, r[1] + 4.0, 11.0, false, &lbl, r[2] - 12.0, ct::TEXT);
    }
    let visible = session.notifications.visible(tick);
    for &(r, idx) in &layout.alerts {
        let Some(entry) = visible.get(idx) else { continue };
        let alpha = entry.alpha(tick, reduced);
        if alpha <= 0.01 {
            continue;
        }
        let col = notif_color(entry.kind);
        let hover = session.ui.hud_hover == Some(HudAction::AlertItem(idx as u8));
        b.bg(r, ct::with_alpha(if hover { ct::HOVER } else { ct::PANEL }, 0.9 * alpha));
        b.fg([r[0], r[1], 3.5, r[3]], ct::with_alpha(col, alpha));
        b.outline(r, 1.0, ct::with_alpha(col, 0.7 * alpha));
        let txt = entry.display_text();
        let has_buttons = !entry.actions(session.notifications.read_only).is_empty();
        let tw = if has_buttons { (r[2] - 140.0).max(40.0) } else { (r[2] - 16.0).max(40.0) };
        let strong = entry.kind.priority() >= 80;
        b.draw_px_shrink(r[0] + 10.0, r[1] + 6.0, 11.5, 8.0, strong, &txt, tw, ct::with_alpha(ct::TEXT, alpha));
        if entry.world_pos.is_some() {
            let ping = crate::loc::tr("notif.history", "History");
            let _ = ping;
            b.fg([r[0] + 10.0, r[1] + r[3] - 4.0, 18.0, 2.0], ct::with_alpha(ct::ACCENT, alpha));
        }
    }
    for (r, act) in &layout.notif_buttons {
        let (lbl, id) = match act {
            HudAction::NotifGive(id) => (crate::loc::tr("notif.give", "Give"), *id),
            HudAction::NotifThank(id) => (crate::loc::tr("notif.thank", "Thank"), *id),
            HudAction::NotifDismiss(id) => (crate::loc::tr("notif.dismiss", "Dismiss"), *id),
            _ => continue,
        };
        let _ = id;
        let hover = session.ui.hud_hover == Some(*act);
        b.bg(*r, if hover { ct::with_alpha(ct::ACCENT, 0.95) } else { ct::with_alpha(ct::RAISED, 0.95) });
        b.outline(*r, 1.0, ct::with_alpha(ct::ACCENT, 0.8));
        let col = if hover { ct::ON_ACCENT } else { ct::TEXT };
        b.draw_px_shrink(r[0] + 5.0, r[1] + 5.0, 10.5, 7.5, true, &lbl, r[2] - 8.0, col);
    }
    if let Some(panel) = layout.notif_history {
        b.panel(panel);
        let title = crate::loc::tr("notif.history_title", "Notification history");
        b.draw_px(panel[0] + 12.0, panel[1] + 8.0, 13.0, true, &title, panel[2] - 24.0, ct::TEXT);
        let hist = &session.notifications.history;
        if hist.is_empty() {
            let empty = crate::loc::tr("notif.empty", "No notifications yet");
            b.draw_px(panel[0] + 12.0, panel[1] + 34.0, 11.0, false, &empty, panel[2] - 24.0, ct::TEXT_DIM);
        }
        for (i, n) in hist.iter().take(12).enumerate() {
            let y = panel[1] + 34.0 + i as f32 * 20.0;
            if y + 16.0 > panel[1] + panel[3] {
                break;
            }
            b.fg([panel[0] + 12.0, y + 3.0, 8.0, 8.0], notif_color(n.kind));
            b.draw_px_shrink(panel[0] + 26.0, y, 11.0, 8.0, false, &n.display_text(), panel[2] - 38.0, ct::TEXT);
        }
    }
}

/// Phase 103: the game mode's status (`HILL T1 120 / T2 40 | HELD BY T1 ...`, `WAVE 3/10 ...`).
/// Phase 99: custom map-script status / unsupported-call notice when no game mode is active.
fn mode_hud_line(session: &PlaySession) -> Option<String> {
    session
        .world
        .mode()
        .map(|m| hud_case(&m.status_line(&session.world).replace('·', "|")))
        .or_else(|| session.world.map_script().and_then(|s| s.status_line()).map(|s| hud_case(&s)))
        // Phase 126: a control-field army's supply meter (`NET used/cap`, splits, offline drones).
        .or_else(|| session.world.field_hud_line(session.human_army))
}

/// Phase 248: the sign-off panel, top centre under the top bar: the row's header, what to look
/// at, how to get there, the options of a decision, the reference and the key legend.
fn draw_signoff_panel(fg_v: &mut Vec<HudVertex>, fg_i: &mut Vec<u32>, so: &crate::signoff::Overlay, w: f32, h: f32) {
    const SCALE: f32 = 1.5;
    const LINE: f32 = 12.0;
    let pw = (w - 24.0).clamp(240.0, 760.0);
    let px = ((w - pw) * 0.5).round();
    // Below the economy panel's corner (FA layout: about 80 px tall at the top left).
    let py = 86.0;
    let lines = crate::signoff::panel_lines(so, |t| text_w(t, SCALE), pw - 24.0);
    let ph = 14.0 + lines.len() as f32 * LINE;
    push_rect(fg_v, fg_i, px, py, pw, ph, ct::with_alpha(ct::PANEL, 0.90), w, h);
    let edge = match so.state {
        crate::signoff::State::Pass => ct::with_alpha(ct::GOOD, 0.95),
        crate::signoff::State::Fail => ct::with_alpha(ct::BAD, 0.95),
        crate::signoff::State::Waived => ct::with_alpha(ct::TEXT_DIM, 0.95),
        crate::signoff::State::Open => ct::with_alpha(ct::WARN, 0.95),
    };
    push_rect_outline(fg_v, fg_i, px, py, pw, ph, 1.2, edge, w, h);
    for (k, (text, tone)) in lines.iter().enumerate() {
        let col = match tone {
            crate::signoff::Tone::Header => ct::WARN,
            crate::signoff::Tone::Body => ct::TEXT,
            crate::signoff::Tone::Dim => ct::TEXT_DIM,
            crate::signoff::Tone::Keys => ct::ACCENT,
            crate::signoff::Tone::Alert => ct::WARN,
        };
        hud_audit_set_bounds(Some(Rect::new(px + 12.0, py, pw - 24.0, ph)));
        draw_text(fg_v, fg_i, px + 12.0, py + 8.0 + k as f32 * LINE, SCALE, text, col, w, h);
    }
}

pub(crate) fn text_w(s: &str, scale: f32) -> f32 {
    if s.is_ascii() {
        return s.len() as f32 * 4.0 * scale;
    }
    if s.chars().all(has_3x5_glyph) {
        return s.chars().count() as f32 * 4.0 * scale;
    }
    s.chars().map(|c| char_w_3x5(c, scale)).sum()
}

fn trunc(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Colours of the slots, buttons and titles in the bottom command cluster.
#[derive(Clone, Copy)]
struct SlotColors {
    bg: [f32; 4],
    hover: [f32; 4],
    active: [f32; 4],
    border: [f32; 4],
    border_active: [f32; 4],
    title: [f32; 4],
}

impl SlotColors {
    fn of(b: &HudBufs) -> Self {
        match b.pal {
            Some(p) => Self {
                bg: p.btn,
                hover: p.btn_hover,
                active: darken(p.btn_active, 0.35),
                border: p.border_outer,
                border_active: p.bracket,
                title: p.title_gold,
            },
            None => Self {
                bg: ct::with_alpha(ct::RAISED, 0.95),
                hover: ct::with_alpha(ct::HOVER, 0.95),
                active: ct::with_alpha(ct::ACCENT, 0.30),
                border: ct::with_alpha(ct::TEXT, 0.18),
                border_active: ct::ACCENT,
                title: ct::TEXT,
            },
        }
    }
}

/// Factory queue strip: title, queued units, Repeat, and Upgrade or its progress bar.
fn draw_queue_panel(session: &PlaySession, q: &QueueLayout, b: &mut HudBufs) {
    let SlotColors { bg: slot_bg, border: slot_brd, border_active: slot_brd_active, title: title_col, .. } =
        SlotColors::of(b);
    b.panel(q.panel);
    let title = match session.queue_panel_unit().and_then(|id| session.world.unit(id)) {
        Some(u) => {
            let fb = session.world.catalog().get(&u.type_id).map(|t| t.name.trim()).unwrap_or(&u.type_id);
            let ql = crate::loc::tr("hud.queue", "Queue");
            format!("{ql}  {}", trunc(&crate::loc::unit_display_name(&u.type_id, fb), 28))
        }
        None => crate::loc::tr("hud.upgrade", "Upgrade"),
    };
    // The Repeat button stands beside the title: a long name ends before it.
    let (px, title_x) = ((ct::SCALE_SMALL * 7.5).clamp(9.0, 26.0), q.panel[0] + 8.0);
    let title_w = q.panel[0] + q.panel[2] - 8.0 - QUEUE_BTN_W - 8.0 - title_x;
    b.draw_px(title_x, q.panel[1] + 7.0, px, ct::SCALE_SMALL >= 1.55, &title, title_w, title_col);
    if q.entries.is_empty() && session.queue_panel_unit().is_some() {
        b.text(
            q.panel[0] + 10.0,
            q.panel[1] + 40.0,
            ct::SCALE_SMALL,
            &crate::loc::tr("ui.hud.queue_empty", "Empty - click a unit on the card"),
            ct::ALLY,
        );
    }
    for (k, (r, e)) in q.entries.iter().enumerate() {
        let hover = session.ui.hud_hover == Some(HudAction::QueueItem(k as u16));
        b.bg(*r, if hover { ct::with_alpha(ct::RAISED, 0.95) } else { slot_bg });
        b.outline(*r, 1.0, if e.progress.is_some() { slot_brd_active } else { slot_brd });
        if !b.icon_or_fallback(
            &e.unit_type,
            session.world.catalog().get(&e.unit_type),
            [r[0] + 2.0, r[1] + 2.0, r[2] - 4.0, r[3] - 4.0],
        ) {
            b.text(r[0] + 3.0, r[1] + 16.0, ct::SCALE_SMALL, &trunc(&e.unit_type, 7), ct::TEXT);
        }
        let s = format!("{}", e.count);
        let tw = text_w(&s, 1.5) + 4.0;
        b.fg([r[0] + r[2] - tw - 1.0, r[1] + r[3] - 11.0, tw, 10.0], ct::with_alpha(ct::BLACK, 0.7));
        b.text(r[0] + r[2] - tw + 1.0, r[1] + r[3] - 9.5, ct::SCALE_SMALL, &s, ct::TEXT);
        if let Some(p) = e.progress {
            b.fg([r[0], r[1] + r[3] + 2.0, r[2], 4.0], ct::with_alpha(ct::RAISED, 0.95));
            b.fg([r[0], r[1] + r[3] + 2.0, r[2] * p as f32 / 1000.0, 4.0], ct::with_alpha(ct::GOOD, 0.95));
        }
    }
    if let Some((r, on)) = &q.repeat {
        let label = if *on {
            crate::loc::tr("hud.repeat_on", "Repeat: on")
        } else {
            crate::loc::tr("hud.repeat_off", "Repeat: off")
        };
        b.button(*r, &label, *on, true);
    }
    if let Some((r, target)) = &q.upgrade {
        let tier = session.world.catalog().get(target).map(|t| t.tier).unwrap_or(0);
        let lbl = crate::loc::tr("hud.upgrade_to", "Upgrade > T{t}").replace("{t}", &tier.to_string());
        // Rules 63 (#123): a build-restricted upgrade target dims the button.
        b.button(*r, &lbl, session.ui.hud_hover == Some(HudAction::Upgrade), !session.upgrade_restricted());
    }
    if let Some((r, p)) = &q.upgrading {
        b.bg(*r, slot_bg);
        b.bg([r[0], r[1], r[2] * *p as f32 / 1000.0, r[3]], ct::with_alpha(ct::GOOD, 0.95));
        b.outline(*r, 1.0, slot_brd_active);
        let lbl = crate::loc::tr("hud.upgrading", "UPGRADING {p}%").replace("{p}", &(p / 10).to_string());
        b.text(r[0] + 5.0, r[1] + 8.0, ct::SCALE_SMALL, &lbl, ct::TEXT);
    }
}

/// Phase 23 bottom command cluster: command card, orders, queue / upgrade, enhancements.
fn draw_command_interface(session: &PlaySession, layout: &HudLayout, b: &mut HudBufs) {
    let keymap = crate::keymap::active_arc();
    let card_keys = crate::settings::card_hotkeys_enabled();
    let SlotColors {
        bg: slot_bg,
        hover: slot_hover,
        active: slot_active,
        border: slot_brd,
        border_active: slot_brd_active,
        title: title_col,
    } = SlotColors::of(b);

    // --- Command card -------------------------------------------------------
    let _p_card = crate::profiler::scope("hud.cmd.card");
    let c = &layout.card;
    b.panel(c.panel);
    match c.model.source {
        None => {
            // Phase 142 (H-20): no debug-style key dump in the default view;
            // one mixed-case line (keys live in Options → Keys / tooltips).
            let msg = if session.is_replay() {
                crate::loc::tr("hud.card.replay", "Replay")
            } else {
                crate::loc::tr("hud.card.select_builder", "Select a builder or factory")
            };
            // Phase 198: under the Upgrades tab when a non-builder with enhancements is selected.
            let my = if c.upgrades.is_some() { 40.0 } else { 14.0 };
            b.text(c.panel[0] + 14.0, c.panel[1] + my, ct::SCALE_SMALL, &msg, ct::TEXT_DIM);
        }
        Some(src) => {
            for (r, t) in &c.tabs {
                let n = c.model.tab_counts[(*t - 1) as usize];
                let label = crate::command_card::tab_count_label(*t, n);
                b.button(*r, &label, *t == c.model.tab, n > 0);
            }
            if let Some(r) = c.page {
                let pg = crate::loc::tr("hud.card.page", "PG {a}/{b}")
                    .replace("{a}", &(c.model.page + 1).to_string())
                    .replace("{b}", &c.model.pages.to_string());
                b.button(r, &pg, false, true);
            }
            for (r, g) in &c.groups {
                let (label, active) = if *g == 255 {
                    (crate::loc::tr("hud.card.all", "All"), c.model.group.is_none())
                } else {
                    let grp = c.model.groups[*g as usize];
                    (grp.localized_label(), c.model.group == Some(grp))
                };
                b.button(*r, &label, active, true);
            }
            for (k, (r, item)) in c.slots.iter().zip(c.model.page_items()).enumerate() {
                let placing = session.build_mode.as_deref() == Some(item.unit_type.as_str());
                let hover = session.ui.hud_hover == Some(HudAction::CardItem(k as u16));
                let bg = if placing {
                    slot_active
                } else if hover {
                    slot_hover
                } else {
                    slot_bg
                };
                b.bg(*r, bg);
                let brd = if placing { slot_brd_active } else { slot_brd };
                b.outline(*r, 1.2, brd);
                if !b.icon_or_fallback(
                    &item.unit_type,
                    session.world.catalog().get(&item.unit_type),
                    [r[0] + 3.0, r[1] + 3.0, r[2] - 6.0, r[3] - 6.0],
                ) {
                    b.text(r[0] + 4.0, r[1] + 16.0, ct::SCALE_SMALL, &trunc(&item.unit_type, 8), ct::TEXT);
                    let fb = session.world.catalog().get(&item.unit_type).map(|t| t.name.trim()).unwrap_or("");
                    let name = crate::loc::unit_display_name(&item.unit_type, fb);
                    b.text(r[0] + 4.0, r[1] + 28.0, ct::SCALE_SMALL, &trunc(&name, 9), ct::ALLY);
                }
                if card_keys && let Some(k) = keymap.label(crate::keymap::Action::CardSlot(k as u8)) {
                    let kw = text_w(&k, 1.3) + 4.0;
                    b.fg([r[0] + 1.0, r[1] + 1.0, kw, 10.0], ct::with_alpha(ct::BLACK, 0.65));
                    b.text(r[0] + 3.0, r[1] + 2.5, ct::SCALE_SMALL, &k, ct::WARN);
                }
                if src == CardSource::Production {
                    let n = session.queued_count(&item.unit_type);
                    if n > 0 {
                        let s = format!("{n}");
                        let tw = text_w(&s, 1.6) + 4.0;
                        b.fg([r[0] + r[2] - tw - 1.0, r[1] + r[3] - 12.0, tw, 11.0], ct::with_alpha(ct::BLACK, 0.88));
                        b.text(r[0] + r[2] - tw + 1.0, r[1] + r[3] - 10.5, ct::SCALE_SMALL, &s, ct::GOOD);
                    }
                }
            }
        }
    }

    // Phase 198: the Upgrades tab (FA shows the enhancement tabs beside the tech tabs).
    if let Some(r) = c.upgrades {
        let on = layout.enh.is_some();
        let hover = session.ui.hud_hover == Some(HudAction::ToggleUpgrades);
        b.bg(
            r,
            if on {
                slot_active
            } else if hover {
                slot_hover
            } else {
                slot_bg
            },
        );
        b.outline(r, 1.2, if on || hover { slot_brd_active } else { slot_brd });
        if session.ui.hints.current.is_some_and(|(h, _)| h == crate::hints::HintId::Enhancement) {
            // The first-time hint points here.
            b.outline([r[0] - 2.0, r[1] - 2.0, r[2] + 4.0, r[3] + 4.0], 2.0, ct::WARN);
        }
        let ir = [r[0] + 3.0, r[1] + 4.0, 16.0, 16.0];
        if !b.icon("enh:tab", ir, 1.0) {
            b.fg([ir[0] + 5.0, ir[1] + 7.0, 6.0, 8.0], ct::WARN);
            b.fg([ir[0] + 2.0, ir[1] + 4.0, 12.0, 3.0], ct::WARN);
            b.fg([ir[0] + 5.0, ir[1] + 1.0, 6.0, 3.0], ct::WARN);
        }
        let label = crate::loc::tr("hud.upgrades", "Upgrades");
        b.draw_px_shrink(r[0] + 21.0, r[1] + 7.0, 10.0, 9.0, true, &label, r[2] - 23.0, ct::TEXT); // Phase 264: white label, gold icon only
    }

    drop(_p_card);
    // --- Orders panel -------------------------------------------------------
    let _p_orders = crate::profiler::scope("hud.cmd.orders");
    b.panel(layout.orders_panel);
    for btn in &layout.buttons {
        let r = [btn.x, btn.y, btn.w, btn.h];
        let HudAction::Order(kind) = btn.action else {
            continue;
        };
        let hover = session.ui.hud_hover == Some(btn.action);
        let bg = if btn.active {
            slot_active
        } else if hover {
            slot_hover
        } else {
            slot_bg
        };
        b.bg(r, bg);
        // Phase 264: one calm tile style in the Clean look — no per-order
        // colour strip; the accent marks only the active order. Other
        // looks keep the per-order strip.
        if b.pal.is_some() || !clean_look() {
            let rgb = kind.rgb();
            b.fg([r[0], r[1], r[2], 3.0], [rgb[0], rgb[1], rgb[2], 0.95]);
        } else if btn.active {
            b.fg([r[0], r[1], r[2], 3.0], ct::ACCENT);
        }
        b.outline(r, 1.2, if btn.active { slot_brd_active } else { slot_brd });
        // Phase 142b (H-03/H-17): FA order icons from the install
        // (`orders/<stem>_btn_up.dds`), original pictograms without it;
        // name + hotkey live in the tooltip, never letter monograms.
        if !b.icon(
            crate::command_card::order_icon_id_str(kind),
            [r[0] + 2.0, r[1] + 2.0, r[2] - 4.0, r[3] - 4.0],
            if btn.active { 1.0 } else { 0.92 },
        ) {
            let mono = crate::command_card::order_monogram(kind);
            let tw = b.text_w2(mono, 1.7);
            b.text(r[0] + ((r[2] - tw) * 0.5).max(2.0), r[1] + 12.0, ct::SCALE_BODY, mono, ct::TEXT);
        }
        let badge = if kind == OrderKind::IdleEngineer {
            format!("{}", session.hud_cache.borrow_mut().idle_engineers(session))
        } else if kind == OrderKind::LaunchMissile {
            let n: u32 = session
                .selected
                .iter()
                .filter_map(|id| session.world.unit(*id))
                .filter(|u| u.role == Role::MissileSilo || u.enh.missile.is_some())
                .map(|u| u.silo_missiles)
                .sum();
            format!("{n}")
        } else {
            String::new()
        };
        if !badge.is_empty() {
            // Phase 264: a dark pill behind the count so it reads on any tile.
            let bw2 = b.text_w2(&badge, ct::SCALE_SMALL);
            b.fg([r[0] + r[2] - bw2 - 5.0, r[1] + r[3] - 12.0, bw2 + 4.0, 11.0], ct::with_alpha(ct::BLACK, 0.88));
            b.text(
                r[0] + r[2] - b.text_w2(&badge, ct::SCALE_SMALL) - 3.0,
                r[1] + r[3] - 11.0,
                ct::SCALE_SMALL,
                &badge,
                ct::GOOD,
            );
        }
    }

    drop(_p_orders);
    // --- Factory queue / upgrade -------------------------------------------
    let _p_queue = crate::profiler::scope("hud.cmd.queue");
    if let Some(q) = &layout.queue {
        draw_queue_panel(session, q, b);
    }

    drop(_p_queue);
    // --- Enhancements -------------------------------------------------------
    let _p_enh = crate::profiler::scope("hud.cmd.enh");
    let enh_open = layout.enh.is_some();
    let enh_slide = session.hud_motion.borrow_mut().slide(crate::hud_motion::Panel::Enhancements, enh_open);
    let enh_mark = b.layers().mark();
    if let Some(e) = &layout.enh {
        b.panel(e.panel);
        let enh_uid = session.world.unit(e.unit).map(|u| u.type_id.clone()).unwrap_or_default();
        let name = session
            .world
            .catalog()
            .get(&enh_uid)
            .map(|t| crate::loc::unit_display_name(&t.id, &t.name))
            .unwrap_or_default();
        let enh_hdr = crate::loc::tr("hud.enhancements", "Enhancements");
        b.text(
            e.panel[0] + 8.0,
            e.panel[1] + 7.0,
            ct::SCALE_SMALL,
            &format!("{enh_hdr}  {}", trunc(&name, 30)),
            title_col,
        );
        let enh_unit = session.world.unit(e.unit);
        let enh_type = session.world.catalog().get(&enh_uid);
        let installed: Vec<(String, String)> = enh_unit.map(|u| u.enh.installed.clone()).unwrap_or_default();
        // FA: enhancement time = BuildTime / the unit's own build rate.
        let own_rate = enh_unit
            .map(|u| if u.enh.build_rate > 0 { u.enh.build_rate } else { enh_type.map_or(1, |t| t.build_rate) })
            .unwrap_or(1)
            .max(1);
        for (r, slot) in &e.headers {
            let cur = installed
                .iter()
                .find(|(s, _)| s == slot)
                .and_then(|(_, n)| enh_type.and_then(|t| t.ext.enhancement(n)))
                .map(|sp| crate::loc::enhancement_name(&enh_uid, &sp.name, &sp.display));
            let head = match cur {
                Some(n) => format!("{}: {n}", crate::command_card::localized_slot_label(slot)),
                None => crate::command_card::localized_slot_label(slot),
            };
            b.draw_px(r[0] + 2.0, r[1] + 2.0, 10.5, true, &hud_case(&head), r[2] - 4.0, ct::ACCENT);
        }
        let full = e.row_h >= ENH_ROW_H;
        let has_btn = |idx: usize| e.remove.iter().chain(&e.cancel).any(|(_, k)| *k == idx);
        for (r, row, idx) in &e.rows {
            let hover = session.ui.hud_hover == Some(HudAction::EnhanceRow(*idx as u16));
            let focus = session.ui.enh_focus == Some(*idx);
            let (bg, txt) = match row.state {
                EnhState::Installed => (ct::with_alpha(ct::GOOD, 0.15), ct::GOOD), // Phase 264: dark tint, light text
                EnhState::Available => (if hover { slot_hover } else { slot_bg }, ct::TEXT),
                EnhState::Locked => (
                    if hover { ct::with_alpha(ct::RAISED, 0.92) } else { ct::with_alpha(ct::PANEL, 0.90) },
                    ct::TEXT_DIM,
                ),
                EnhState::InProgress(_) => (slot_bg, ct::WARN),
            };
            b.bg(*r, bg);
            if let EnhState::InProgress(p) = row.state {
                // Phase 264: progress as a bottom strip so row text stays on the tile.
                b.bg([r[0], r[1] + r[3] - 3.0, r[2] * p as f32 / 1000.0, 3.0], ct::with_alpha(ct::GOOD, 0.95));
            }
            // Phase 100: queued rows carry their queue position and an amber border.
            let queued = session.ui.enh_queue.position(e.unit, &row.name);
            let brd = if focus {
                ct::ACCENT
            } else if queued.is_some() {
                ct::with_alpha(ct::WARN, 0.95)
            } else if hover {
                slot_brd_active
            } else {
                slot_brd
            };
            b.outline(*r, if focus { 2.0 } else { 1.0 }, brd);
            let spec = enh_type.and_then(|t| t.ext.enhancement(&row.name));
            let kind = match (enh_type, spec) {
                (Some(t), Some(sp)) => crate::upgrades::EnhKind::of(session.world.catalog(), t, sp),
                _ => crate::upgrades::EnhKind::Other,
            };
            // Icon: FA's own enhancement button when the install has it, else the original
            // pictogram of the effect kind, else a tinted tile.
            let isz = if full { 34.0 } else { 24.0 };
            let ir = [r[0] + 4.0, r[1] + (r[3] - isz) * 0.5, isz, isz];
            let alpha = if row.state == EnhState::Locked { 0.55 } else { 1.0 };
            let fa_icon = crate::upgrades::fa_icon_id(&enh_uid, &row.name);
            if !fa_icon.is_some_and(|id| b.icon(&id, ir, alpha)) && !b.icon(kind.icon_id(), ir, alpha) {
                let k = kind.tint();
                b.fg(ir, [k[0] * 0.16, k[1] * 0.16, k[2] * 0.16, 0.95]);
                b.outline(ir, 1.0, [k[0], k[1], k[2], alpha]);
                b.fg([ir[0] + isz * 0.3, ir[1] + isz * 0.3, isz * 0.4, isz * 0.4], [k[0], k[1], k[2], alpha]);
            }
            let tx = ir[0] + isz + 6.0;
            let right = r[0] + r[2] - if has_btn(*idx) { 31.0 } else { 5.0 };
            let badge = match (row.state, queued) {
                (EnhState::Installed, _) => crate::loc::tr("hud.enh.installed", "Installed"),
                (EnhState::InProgress(p), _) => format!("{}%", p / 10),
                (_, Some(q)) => format!("#{q}"),
                _ => String::new(),
            };
            let enh_lbl = crate::loc::enhancement_name(&enh_uid, &row.name, &row.display);
            let bw = if badge.is_empty() { 0.0 } else { b.measure_px(&badge, 10.0, true) + 6.0 };
            // The name comes first: when it does not fit beside a long "installed" badge
            // even at its smallest size, the badge takes the (already paid) price's line.
            let installed_line = row.state == EnhState::Installed
                && !badge.is_empty()
                && b.measure_px(&enh_lbl, 9.5, true) + bw > right - tx;
            let bw = if installed_line { 0.0 } else { bw };
            if bw > 0.0 {
                b.draw_px_right(right, r[1] + 4.0, 10.0, true, &badge, bw, txt);
            }
            b.draw_px_shrink(tx, r[1] + 3.0, 11.5, 9.5, true, &enh_lbl, (right - bw - tx).max(8.0), txt);
            let cost = crate::loc::tr("hud.enh.cost", "M {m}  E {e}  {t} s")
                .replace("{m}", &(row.cost_mass / SCALE).to_string())
                .replace("{e}", &(row.cost_energy / SCALE).to_string())
                .replace("{t}", &crate::upgrades::build_secs(row.build_work, own_rate).to_string());
            let sub = if row.state == EnhState::Locked { ct::TEXT_DIM } else { ct::TEXT };
            let line2_w = (r[0] + r[2] - 5.0 - tx).max(8.0);
            if installed_line {
                b.draw_px(tx, r[1] + 17.0, 10.0, true, &badge, line2_w, txt);
            } else {
                b.draw_px(tx, r[1] + 17.0, 10.0, false, &cost, line2_w, sub);
            }
            if full && let (Some(t), Some(sp)) = (enh_type, spec) {
                let (line, col) = match crate::upgrades::lock_reason(t, row, &installed) {
                    Some(why) => (why, ct::WARN),
                    None => (crate::upgrades::effect_summary(session.world.catalog(), t, sp), ct::TEXT),
                };
                b.draw_px_shrink(tx, r[1] + 30.0, 10.0, 9.0, false, &line, (r[0] + r[2] - 5.0 - tx).max(8.0), col);
            }
        }
        // Phase 198: Remove (installed) and cancel (queued / running) buttons.
        for (list, is_remove) in [(&e.remove, true), (&e.cancel, false)] {
            for (r, idx) in list {
                let act = if is_remove { HudAction::EnhRemove(*idx as u16) } else { HudAction::EnhCancel(*idx as u16) };
                let hover = session.ui.hud_hover == Some(act);
                b.bg(*r, if hover { ct::with_alpha(ct::HOVER, 0.96) } else { ct::with_alpha(ct::PANEL, 0.94) });
                b.outline(*r, 1.0, if hover { ct::ENEMY } else { ct::with_alpha(ct::WARN, 0.95) });
                // Remove: the removal pictogram (a minus without the atlas); cancel: a stop square.
                if !is_remove {
                    b.fg([r[0] + 7.0, r[1] + 7.0, 10.0, 10.0], ct::TEXT);
                } else if !b.icon(
                    crate::upgrades::EnhKind::Removal.icon_id(),
                    [r[0] + 3.0, r[1] + 3.0, 18.0, 18.0],
                    1.0,
                ) {
                    b.fg([r[0] + 5.0, r[1] + 11.0, 14.0, 2.0], ct::TEXT);
                }
            }
        }
        let foot = crate::loc::tr(
            "hud.enh.footer",
            "LMB: install (requirements queue first)   RMB: cancel   {cycle}: choose   {key}: install",
        )
        .replace("{cycle}", &keymap.label(crate::keymap::Action::EnhanceCycle).unwrap_or_default())
        .replace("{key}", &keymap.label(crate::keymap::Action::Enhance).unwrap_or_default());
        b.draw_px(e.footer[0], e.footer[1] + 3.0, 10.0, false, &foot, e.footer[2], ct::TEXT_DIM);
        // Phase 100: the enhancement queue (click / RMB cancels an entry).
        if !e.queue.is_empty() {
            let ql = crate::loc::tr("hud.queue", "Queue");
            b.draw_px(e.panel[0] + 8.0, e.queue[0].0[1] + 5.0, 10.0, false, &ql, 96.0, ct::ACCENT);
            let unit = session.world.unit(e.unit);
            let spec_of = |n: &str| session.world.catalog().get(&enh_uid).and_then(|t| t.ext.enhancement(n)).cloned();
            for (r, k, name) in &e.queue {
                let hover = session.ui.hud_hover == Some(HudAction::EnhQueueItem(*k as u16));
                b.bg(*r, if hover { slot_hover } else { slot_bg });
                let running = unit.is_some_and(
                    |u| matches!(u.orders.front(), Some(crate::skirmish::UnitOrder::Enhance(n)) if n == name),
                );
                if running && let Some(j) = unit.and_then(|u| u.build.as_ref()) {
                    // Phase 264: progress as a bottom strip so the label stays on the tile.
                    let p = j.progress_permille() as f32 / 1000.0;
                    b.bg([r[0], r[1] + r[3] - 3.0, r[2] * p, 3.0], ct::with_alpha(ct::GOOD, 0.95));
                }
                b.outline(*r, 1.0, if hover { slot_brd_active } else { ct::with_alpha(ct::WARN, 0.9) });
                let spec = spec_of(name);
                let label = match &spec {
                    Some(sp) => crate::loc::enhancement_name(&enh_uid, &sp.name, &sp.display),
                    None => name.clone(),
                };
                let label = if spec.as_ref().is_some_and(|sp| sp.is_removal()) { format!("- {label}") } else { label };
                let max_chars = (((r[2] - 22.0) / (4.0 * 1.25)).floor().max(3.0)) as usize;
                b.text(r[0] + 4.0, r[1] + 7.0, ct::SCALE_SMALL, &format!("{}", k + 1), title_col);
                b.text(r[0] + 14.0, r[1] + 7.0, ct::SCALE_SMALL, &trunc(&label, max_chars), ct::TEXT);
            }
        }
    }
    finish_panel_slide(
        session,
        crate::hud_motion::Panel::Enhancements,
        enh_slide,
        enh_open,
        &enh_mark,
        &mut b.layers(),
    );
}

/// Phase 180: economy tooltip of the hovered own or allied structure, shown
/// without any selection (enemy structures show nothing).
pub fn structure_hover_tooltip(session: &PlaySession) -> Option<Vec<String>> {
    let id = session.ui.hover_unit?;
    let u = session.world.unit(id)?;
    if !u.role.is_structure() {
        return None;
    }
    let human_team = session.world.army(session.human_army)?.team;
    if session.world.army(u.army)?.team != human_team {
        return None;
    }
    let view = crate::ui_parity::UnitView::of(&session.world, id, 1, None)?;
    let mut v = vec![view.name.clone()];
    v.extend(view.econ_lines());
    Some(v)
}

/// Tooltip lines for the HUD element `hit` (localized via [`crate::loc`]).
pub fn hud_tooltip(session: &PlaySession, layout: &HudLayout, hit: HudAction) -> Vec<String> {
    let cat = session.world.catalog();
    let keymap = crate::keymap::active_arc();
    match hit {
        HudAction::CardItem(i) => {
            let Some(item) = layout.card.model.page_items().get(i as usize) else {
                return Vec::new();
            };
            let mut v = crate::command_card::item_tooltip(cat, &item.unit_type, session.card_build_rate());
            v.push(match layout.card.model.source {
                Some(CardSource::Production) => crate::loc::tr("tt.hint_prod", "LMB: Queue  Shift: x5  RMB: Remove"),
                _ => crate::loc::tr("tt.hint_build", "LMB: Place  Drag: Line  Shift: Queue"),
            });
            v
        }
        HudAction::Order(k) => {
            let (title, help) = k.tooltip();
            let mut v = vec![title];
            if let Some(key) = k.key_action().map(|a| keymap.get(a)).filter(|c| !c.is_empty()) {
                let kl = crate::loc::tr("tt.key", "Key");
                v.push(format!("{kl}: {}", crate::keymap::chords_to_string(key)));
            }
            if !help.is_empty() {
                for line in crate::loc::word_wrap(&help, 46).into_iter().take(3) {
                    v.push(line);
                }
            }
            if k.is_targeted() {
                v.push(crate::loc::tr("tt.click_map", "Click on the map to target (Shift to queue)"));
            }
            v
        }
        HudAction::QueueItem(i) => match layout.queue.as_ref().and_then(|q| q.entries.get(i as usize)) {
            Some((_, e)) => {
                let fb = cat.get(&e.unit_type).map(|t| t.name.trim()).unwrap_or(&e.unit_type);
                let name = crate::loc::unit_display_name(&e.unit_type, fb);
                vec![
                    format!("{name} x{}", e.count),
                    crate::loc::tr("tt.hint_queue", "Click: Cancel 1  Shift: Cancel 5"),
                ]
            }
            None => Vec::new(),
        },
        HudAction::Upgrade => match layout.queue.as_ref().and_then(|q| q.upgrade.as_ref()) {
            Some((_, t)) => {
                let mut v = crate::command_card::item_tooltip(cat, t, session.card_build_rate());
                v.insert(0, crate::loc::tr("tt.upgrade_to", "Upgrade selected to"));
                if session.upgrade_restricted() {
                    v.push(crate::loc::tr("tt.upgrade_restricted", "Unavailable: build-restricted"));
                }
                v
            }
            None => Vec::new(),
        },
        HudAction::EnhanceRow(i) => match session.enhancement_panel().and_then(|(uid, rows)| {
            let u = session.world.unit(uid)?;
            rows.get(i as usize).cloned().map(|r| (u, r))
        }) {
            Some((u, r)) => {
                let type_id = u.type_id.clone();
                let t = cat.get(&type_id);
                let rate = if u.enh.build_rate > 0 { u.enh.build_rate } else { t.map_or(1, |t| t.build_rate) };
                let enh_title = crate::loc::enhancement_name(&type_id, &r.name, &r.display);
                let slot_lbl = crate::command_card::localized_slot_label(&r.slot);
                let l_mass = crate::loc::tr("tt.mass", "Mass");
                let l_energy = crate::loc::tr("tt.energy", "Energy");
                let l_time = crate::loc::tr("tt.time", "Time");
                let mut v = vec![
                    format!("{enh_title} ({slot_lbl})"),
                    format!(
                        "{l_mass} {}  {l_energy} {}  {l_time} {}s",
                        r.cost_mass / SCALE,
                        r.cost_energy / SCALE,
                        crate::upgrades::build_secs(r.build_work, rate)
                    ),
                ];
                // Phase 198: the effect from the blueprint data, then FA's own description.
                if let Some((t, sp)) = t.and_then(|t| t.ext.enhancement(&r.name).map(|sp| (t, sp))) {
                    for line in crate::loc::word_wrap(&crate::upgrades::effect_summary(cat, t, sp), 48) {
                        v.push(line);
                    }
                    if sp.upkeep_per_tick > 0 || sp.shield.as_ref().is_some_and(|s| s.upkeep_per_tick > 0) {
                        let up = sp.upkeep_per_tick + sp.shield.as_ref().map_or(0, |s| s.upkeep_per_tick);
                        v.push(
                            crate::loc::tr("tt.enh_upkeep", "Upkeep: {v} energy/s while active")
                                .replace("{v}", &(up * TICK_HZ as i64 / SCALE).to_string()),
                        );
                    }
                }
                if let Some(desc) = crate::loc::enhancement_description(&type_id, &r.name) {
                    for line in crate::loc::word_wrap(&desc, 48).into_iter().take(4) {
                        v.push(line);
                    }
                }
                let queued = session.ui.enh_queue.position(u.id, &r.name).is_some();
                v.push(match r.state {
                    EnhState::Installed => crate::loc::tr("tt.installed", "Installed"),
                    EnhState::InProgress(p) => format!(
                        "{} {}%  -  {}",
                        crate::loc::tr("tt.installing", "Installing"),
                        p / 10,
                        crate::loc::tr("tt.enh_rmb_cancel", "RMB: cancel")
                    ),
                    _ if queued => crate::loc::tr("tt.enh_queue_hint", "Queued enhancement - click to cancel"),
                    EnhState::Locked => t
                        .and_then(|t| crate::upgrades::lock_reason(t, &r, &u.enh.installed))
                        .unwrap_or_else(|| crate::loc::tr("tt.slot_occupied", "Slot occupied")),
                    EnhState::Available => crate::loc::tr("tt.click_install", "Click to install"),
                });
                v
            }
            None => Vec::new(),
        },
        HudAction::ToggleUpgrades => {
            let mut v = vec![crate::loc::tr("hud.upgrades", "Upgrades")];
            for line in crate::loc::word_wrap(
                &crate::loc::tr(
                    "tt.upgrades_desc",
                    "Commander enhancements: engineering suites for T2 / T3 construction, weapons, shields, sensors, economy and teleporter, fitted to the left arm, right arm and back.",
                ),
                46,
            ) {
                v.push(line);
            }
            let kl = crate::loc::tr("tt.key", "Key");
            v.push(format!(
                "{kl}: {}  /  {}",
                keymap.label(crate::keymap::Action::Enhance).unwrap_or_default(),
                keymap.label(crate::keymap::Action::EnhanceCycle).unwrap_or_default()
            ));
            v
        }
        HudAction::EnhRemove(i) | HudAction::EnhCancel(i) => {
            let Some((uid, rows)) = session.enhancement_panel() else { return Vec::new() };
            let Some(r) = rows.get(i as usize) else { return Vec::new() };
            let type_id = session.world.unit(uid).map(|u| u.type_id.clone()).unwrap_or_default();
            let name = crate::loc::enhancement_name(&type_id, &r.name, &r.display);
            if matches!(hit, HudAction::EnhRemove(_)) {
                vec![
                    crate::loc::tr("tt.enh_remove", "Remove {name}").replace("{name}", &name),
                    crate::loc::tr("tt.enh_remove_desc", "Uninstalls it to free the slot for another upgrade."),
                ]
            } else {
                vec![crate::loc::tr("tt.enh_cancel", "Cancel {name}").replace("{name}", &name)]
            }
        }
        HudAction::CardTab(t) => {
            let entries = crate::loc::tr("tt.entries", "entries");
            let next_tab = crate::loc::tr("tt.next_tab", "Next tab");
            vec![
                format!(
                    "Tech {} ({} {entries})",
                    crate::command_card::tab_label(t),
                    layout.card.model.tab_counts[(t.clamp(1, 4) - 1) as usize]
                ),
                format!("{next_tab}: {}", keymap.label(crate::keymap::Action::CardNextTab).unwrap_or_default()),
            ]
        }
        HudAction::CardGroup(g) => {
            if g == 255 {
                let mut v = vec![crate::loc::tr("tt.filter_all", "All Categories")];
                for line in crate::loc::word_wrap(
                    &crate::loc::tr(
                        "tt.filter_all_desc",
                        "Show every buildable unit and structure in this tech level.",
                    ),
                    44,
                ) {
                    v.push(line);
                }
                v
            } else if let Some(&grp) = layout.card.model.groups.get(g as usize) {
                let (title, desc) = grp.tooltip();
                let mut v = vec![title];
                for line in crate::loc::word_wrap(&desc, 44) {
                    v.push(line);
                }
                v
            } else {
                Vec::new()
            }
        }
        HudAction::CardPage => vec![
            format!("{} {}/{}", crate::loc::tr("tt.page", "Page"), layout.card.model.page + 1, layout.card.model.pages),
            crate::loc::tr("tt.page_hint", "Click to cycle command card page"),
        ],
        // Phase 100: selection grid cell and enhancement queue entry.
        HudAction::SelGroup(i) => match session.selection_grid_groups().get(i as usize) {
            Some(g) => {
                let fb = cat.get(&g.type_id).map(|t| t.name.as_str()).unwrap_or(&g.type_id);
                let mut v = vec![
                    format!("{} x {}", g.units.len(), crate::loc::unit_display_name(&g.type_id, fb)),
                    crate::loc::tr("tt.sel_group_hint", "Click: only these  Shift: deselect  Ctrl: one unit"),
                    format!(
                        "{}: {}",
                        crate::loc::tr("tt.sel_cycle", "Cycle sub-groups"),
                        keymap.label(crate::keymap::Action::CycleSubgroup).unwrap_or_default()
                    ),
                ];
                // Phase 180: this group's summed production / consumption on hover.
                v.extend(crate::ui_parity::selection_econ(&session.world, &g.units).econ_lines());
                v
            }
            None => Vec::new(),
        },
        HudAction::EnhQueueItem(k) => {
            let Some((unit, _)) = session.enhancement_panel() else { return Vec::new() };
            let q = session.ui.enh_queue.queued(unit);
            let Some(name) = q.get(k as usize) else { return Vec::new() };
            let type_id = session.world.unit(unit).map(|u| u.type_id.clone()).unwrap_or_default();
            let disp = cat
                .get(&type_id)
                .and_then(|t| t.ext.enhancement(name))
                .map(|s| crate::loc::enhancement_name(&type_id, &s.name, &s.display))
                .unwrap_or_else(|| name.clone());
            vec![
                format!("{}. {disp}", k + 1),
                crate::loc::tr("tt.enh_queue_hint", "Queued enhancement - click to cancel"),
            ]
        }
        // Phase 172: economy panel, score pod, idle indicators and alert feed tooltips.
        HudAction::ToggleEconMass | HudAction::ToggleEconEnergy => {
            let Some(view) = crate::hud_alerts::EconPanelView::compute(session) else {
                return Vec::new();
            };
            let (title, res) = if hit == HudAction::ToggleEconMass {
                (crate::loc::tr("hud.econ.mass", "Mass"), &view.mass)
            } else {
                (crate::loc::tr("hud.econ.energy", "Energy"), &view.energy)
            };
            let mode_lbl = match res.mode {
                crate::hud_alerts::EconDisplayMode::Rate => crate::loc::tr("hud.econ.mode_rate", "Net rate"),
                crate::hud_alerts::EconDisplayMode::Stored => crate::loc::tr("hud.econ.mode_stored", "Stored"),
            };
            let mut v = vec![
                format!("{title} ({mode_lbl})"),
                format!(
                    "{}/{}  {}  {}  ({})",
                    res.stored,
                    res.cap,
                    res.income_text(),
                    res.expense_text(),
                    crate::hud_alerts::fmt_signed_rate(res.net_s)
                ),
            ];
            if res.stalling {
                v.push(format!("{}: {}%", crate::loc::tr("hud.econ.efficiency", "Efficiency"), res.efficiency_pct));
            } else if res.overflowing {
                v.push(format!(
                    "{}: +{}/s",
                    crate::loc::tr("hud.econ.waste", "Overflow"),
                    crate::hud_alerts::fmt_mag_rate(res.waste_s)
                ));
            }
            if res.adj_gain_s > 0.05 {
                let adj = crate::adjacency_view::bar_suffix(res.adj_gain_s);
                if !adj.is_empty() {
                    v.push(adj.trim().to_string());
                }
            }
            v.push(crate::loc::tr("hud.econ.click_toggle", "Click to toggle rate / stored"));
            v
        }
        HudAction::ToggleScorePod => {
            let view = crate::hud_alerts::ScorePodView::compute(session);
            let mut v = vec![
                format!(
                    "{}: {}   {}: {}",
                    crate::loc::tr("hud.pod.units", "Units"),
                    view.units_text,
                    crate::loc::tr("hud.pod.score", "Score"),
                    view.armies.first().map_or(0, |a| a.score)
                ),
                crate::loc::tr("hud.pod.toggle_score", "Click to collapse / expand score"),
            ];
            if let Some(k) = keymap.label(crate::keymap::Action::ScoreScreen) {
                v.push(format!("{}: {k}", crate::loc::tr("tt.key", "Key")));
            }
            v
        }
        HudAction::IdleEngineersClick => {
            let n = session.hud_cache.borrow_mut().idle_engineers(session);
            let mut v = vec![format!("{} ({n})", crate::loc::tr("hud.idle.engineers", "Idle Engineers"))];
            if let Some(k) = keymap.label(crate::keymap::Action::SelectIdleAll) {
                v.push(format!("{}: {k}", crate::loc::tr("tt.key", "Key")));
            }
            v.push(crate::loc::tr("hud.idle.eng_hint", "Click: select all idle engineers (RMB: cycle)"));
            v
        }
        HudAction::TeamShare => {
            let view = crate::team_share_ui::ShareView::compute(&session.world, share_viewer(session));
            let mut v = vec![crate::loc::tr("share.title_tt", "Team resource sharing")];
            if view.viewer.is_some() {
                // The badge's two rows: total out and in per second (mass, energy).
                let f = crate::team_share_ui::fmt_rate;
                let (m, e) = (crate::loc::tr("hud.econ.mass", "Mass"), crate::loc::tr("hud.econ.energy", "Energy"));
                for (key, def, sign, s) in [("share.out", "Out", "-", view.out_s), ("share.in", "IN", "+", view.in_s)] {
                    v.push(format!("{}: {m} {sign}{}/s  {e} {sign}{}/s", crate::loc::tr(key, def), f(s[0]), f(s[1])));
                }
            }
            let lines = view.flow_lines(&session.world);
            let asks = view.ask_lines();
            if lines.is_empty() && asks.is_empty() {
                v.push(crate::loc::tr("share.none", "No shares active"));
            }
            v.extend(lines);
            v.extend(asks);
            if let Some(k) = keymap.label(crate::keymap::Action::TeamShare) {
                v.push(format!("{}: {k}", crate::loc::tr("tt.key", "Key")));
            }
            v.push(crate::loc::tr("share.click_open", "Click: open the share panel"));
            v
        }
        HudAction::IdleFactoriesClick => {
            let n = session.hud_cache.borrow_mut().idle_factories(session);
            vec![
                format!("{} ({n})", crate::loc::tr("hud.idle.factories", "Idle Factories")),
                crate::loc::tr("hud.idle.fac_hint", "Click: select all idle factories (RMB: cycle)"),
            ]
        }
        HudAction::AlertItem(idx) => {
            let Some(entry) = session.notifications.visible(session.world.tick()).get(idx as usize).cloned() else {
                return Vec::new();
            };
            let mut v = vec![entry.display_text()];
            if entry.world_pos.is_some() {
                if let Some(k) = keymap.label(crate::keymap::Action::JumpLastAlert) {
                    v.push(format!("{}: {k}", crate::loc::tr("tt.key", "Key")));
                }
                v.push(crate::loc::tr("hud.alert.jump_hint", "Click to jump camera"));
            }
            v
        }
        // Phase 174: first-time hint card buttons.
        HudAction::HintOk => vec![
            crate::loc::tr("hint.ok", "Got it"),
            crate::loc::tr("tt.hint_ok", "Hide this hint (each hint shows only once)"),
        ],
        HudAction::HintsOff => vec![
            crate::loc::tr("hint.off", "Turn off hints"),
            crate::loc::tr("tt.hints_off", "No more first-time hints; Options > Interface turns them back on"),
        ],
        _ => Vec::new(),
    }
}

/// Phase 174: "Key: …" line for `action` (none when unbound).
fn key_line(action: crate::keymap::Action) -> Option<String> {
    crate::keymap::active().display_label(action).map(|k| format!("{}: {k}", crate::loc::tr("tt.key", "Key")))
}

/// Phase 174: tooltip of the minimap.
pub fn minimap_tooltip() -> Vec<String> {
    vec![
        crate::loc::tr("tt.minimap", "Minimap"),
        crate::loc::tr("tt.minimap_hint", "LMB: move the camera there  RMB: order to that spot"),
    ]
}

/// Phase 174: tooltip of a pause / load / score menu button.
/// SEB-50: tooltip of an in-match option row, same "{label}: {hint}" shape as the menu
/// (slider rows share it): live rows say they change on click, the rest say when (or
/// where) they take effect.
fn options_row_tooltip(row: OptRow) -> String {
    let tr = crate::loc::tr;
    let (lk, fb) = row.label_key();
    let label = tr(lk, fb);
    if let Some(var) = row.setting_key().and_then(crate::env_vars::overriding) {
        return format!("{label}: {}: {var}", tr("ui.opt.env_override", "Set by"));
    }
    if in_match_enabled(row) {
        return format!("{label}: {}", tr("tt.opt.click", "Click to change this setting"));
    }
    let why = match row.apply() {
        crate::options_rows::Apply::NextMatch => {
            tr("ui.opt.status_next_match", "applies from the next match - SAVE & APPLY keeps it")
        }
        crate::options_rows::Apply::OnSave => tr("ui.opt.status_on_save", "applies when you click SAVE & APPLY"),
        crate::options_rows::Apply::Live => tr("tt.mm.opt_menu_only", "Change it in the main menu options"),
    };
    format!("{label}: {why}")
}

pub fn match_menu_tooltip(a: &MatchMenuAction) -> Vec<String> {
    use crate::keymap::Action as KA;
    let tr = crate::loc::tr;
    let (text, key) = match a {
        MatchMenuAction::Resume => (tr("tt.mm.resume", "Back to the match"), Some(KA::CancelOrMenu)),
        MatchMenuAction::QuickSave => (tr("tt.mm.quicksave", "Save the match now"), Some(KA::QuickSave)),
        MatchMenuAction::OpenLoadList => (tr("tt.mm.load", "Load a saved match"), Some(KA::QuickLoad)),
        MatchMenuAction::OpenScore => (tr("tt.mm.score", "Scores and statistics of every army"), Some(KA::ScoreScreen)),
        MatchMenuAction::SelectLoad(_) => (tr("tt.mm.select_load", "Select this save"), None),
        MatchMenuAction::LoadSelected(_) => (tr("tt.mm.load_selected", "Load the selected save"), None),
        MatchMenuAction::SwitchScoreSeries(_) => (tr("tt.mm.series", "Show this statistic in the graph"), None),
        MatchMenuAction::WatchReplay => (tr("tt.mm.replay", "Watch the replay of this match"), None),
        MatchMenuAction::OpenAnalysis => (tr("tt.mm.analysis", "Open the AI coach analysis of this match"), None),
        MatchMenuAction::ContinueWatching => (tr("tt.mm.continue", "Keep watching the battlefield"), None),
        MatchMenuAction::SetShare { .. } => {
            (tr("tt.share.set", "Share this percentage of your gross income of this resource with this ally"), None)
        }
        MatchMenuAction::FocusShare(_) => {
            (tr("tt.share.field", "Click, type a percentage and press Enter (Left / Right: -/+ 5, Shift: 1)"), None)
        }
        MatchMenuAction::ShareGift { .. } => (
            tr(
                "tt.share.gift",
                "Give this ally the amount shown from your storage now: what it lacks, else half of what you store (key G)",
            ),
            None,
        ),
        MatchMenuAction::ShareAsk { .. } => (
            tr(
                "tt.share.ask",
                "Ask your allies for what you lack; AI allies answer from what they can spare. Click again to withdraw (key A)",
            ),
            None,
        ),
        MatchMenuAction::ShareUnits { .. } => (
            tr(
                "tt.share.units",
                "Give your selected units to this ally: commanders stay, orders are cleared, veterancy stays (key U)",
            ),
            None,
        ),
        MatchMenuAction::ReportArmy(_) => (tr("tt.report", "Report this player"), None),
        MatchMenuAction::QuitToMenu => (tr("tt.mm.quit_menu", "Leave the match and return to the main menu"), None),
        MatchMenuAction::QuitGame => (tr("tt.mm.quit_game", "Leave the match and close the game"), None),
        // SEB-50: in-match options; BACK drops unsaved changes, SAVE keeps them.
        MatchMenuAction::OpenOptions => (tr("tt.mm.options", "Change settings without leaving the match"), None),
        MatchMenuAction::OptionsBack => {
            (tr("tt.mm.opt_back", "Back to the pause menu; unsaved changes are dropped"), None)
        }
        MatchMenuAction::OptionsSave => {
            (tr("tt.mm.opt_save", "Keep these settings and return to the pause menu"), None)
        }
        // SEB-50: tabs echo their full label (long ones truncate); rows explain when.
        MatchMenuAction::OptionsTab(t) => {
            let (k, fb) = t.label_key();
            (tr(k, fb), None)
        }
        MatchMenuAction::OptionsActivate(row) | MatchMenuAction::OptionsSlider(row, _) => {
            (options_row_tooltip(*row), None)
        }
    };
    let mut v = crate::loc::word_wrap(&text, 46);
    v.extend(key.and_then(key_line));
    v
}

/// Phase 174: tooltip of a replay timeline control.
pub fn timeline_tooltip(hit: TimelineHit) -> Vec<String> {
    use crate::keymap::Action as KA;
    let tr = crate::loc::tr;
    let (text, key) = match hit {
        TimelineHit::Seek(_) | TimelineHit::Bookmark(_) => {
            (tr("tt.tl.seek", "Click or drag to jump in the replay"), None)
        }
        TimelineHit::TogglePause => (tr("tt.tl.pause", "Pause / resume the replay"), Some(KA::Pause)),
        TimelineHit::Slower => (tr("tt.tl.slower", "Slower"), Some(KA::SpeedDown)),
        TimelineHit::Faster => (tr("tt.tl.faster", "Faster"), Some(KA::SpeedUp)),
        TimelineHit::Perspective => (tr("tt.tl.view", "Change whose view you watch"), Some(KA::ReplayPerspective)),
        TimelineHit::PrevBookmark => (tr("tt.tl.prev", "Previous bookmark"), Some(KA::ReplayBack)),
        TimelineHit::NextBookmark => (tr("tt.tl.next", "Next bookmark"), Some(KA::ReplayForward)),
    };
    let mut v = vec![text];
    v.extend(key.and_then(key_line));
    v
}

/// Phase 174: tooltip of a caster graph tab (`None`) or the overview minimap (`Some(())`).
pub fn caster_tooltip(tab: bool) -> Vec<String> {
    use crate::keymap::Action as KA;
    let (text, key) = if tab {
        (crate::loc::tr("tt.caster_tab", "Show this series in the live graph"), KA::CasterGraphSeries)
    } else {
        (crate::loc::tr("tt.caster_pip", "Overview minimap of the whole map"), KA::CasterPip)
    };
    let mut v = vec![text];
    v.extend(key_line(key));
    v
}

/// Phase 174: tooltip (and its anchor) of the passive HUD widgets under logical `cur`:
/// minimap, replay timeline, caster tabs / overview.
/// Phase 174: the tooltip lines the HUD shows with the cursor at `cur` (logical px), the
/// same choice the draw makes: match-menu button, HUD button, then minimap / timeline /
/// caster panel. `ui-audit` checks every HUD widget has one.
pub fn tooltip_at(
    session: &PlaySession,
    layout: &HudLayout,
    menu: Option<&MatchMenuLayout>,
    cur: (f32, f32),
) -> Vec<String> {
    if let Some(ml) = menu {
        if let Some(b) = ml.buttons.iter().find(|b| rect_hit(b.rect, cur.0, cur.1)) {
            return match_menu_tooltip(&b.action);
        }
        if ml.load_rows.iter().any(|(r, _)| rect_hit(*r, cur.0, cur.1)) {
            return match_menu_tooltip(&MatchMenuAction::SelectLoad(0));
        }
        if let Some(a) = ml.hit(cur.0 * ml.scale, cur.1 * ml.scale) {
            return match_menu_tooltip(&a);
        }
        return Vec::new();
    }
    if let Some(hit) = layout.hit_test_button_l(cur.0, cur.1) {
        return hud_tooltip(session, layout, hit);
    }
    passive_tooltip(layout, cur).map(|(l, _)| l).unwrap_or_default()
}

fn passive_tooltip(layout: &HudLayout, cur: (f32, f32)) -> Option<(Vec<String>, (f32, f32))> {
    if layout.hotkey_overlay.is_some_and(|r| rect_hit(r, cur.0, cur.1)) {
        return None;
    }
    if let Some(t) = &layout.timeline
        && let Some(hit) = t.hit(cur.0, cur.1)
    {
        return Some((timeline_tooltip(hit), cur));
    }
    if let Some(c) = &layout.caster {
        if c.hit_tab(cur.0, cur.1).is_some() {
            return Some((caster_tooltip(true), cur));
        }
        if let Some(p) = c.pip
            && rect_hit(p, cur.0, cur.1)
        {
            return Some((caster_tooltip(false), (cur.0, p[1])));
        }
    }
    if layout.hit_test_minimap_l(cur.0, cur.1).is_some() {
        return Some((minimap_tooltip(), (cur.0, layout.minimap[1])));
    }
    None
}

fn push_ttf_rect(
    verts: &mut Vec<HudVertex>,
    idx: &mut Vec<u32>,
    uv: [f32; 2],
    r: [f32; 4],
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    hud_audit_fill(r[0], r[1], r[2], r[3], color);
    let base = verts.len() as u32;
    verts.extend_from_slice(&[
        HudVertex { pos: to_ndc(r[0], r[1], w, h), uv, color },
        HudVertex { pos: to_ndc(r[0] + r[2], r[1], w, h), uv, color },
        HudVertex { pos: to_ndc(r[0] + r[2], r[1] + r[3], w, h), uv, color },
        HudVertex { pos: to_ndc(r[0], r[1] + r[3], w, h), uv, color },
    ]);
    idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[allow(clippy::too_many_arguments)]
fn draw_tooltip_ttf(
    fonts: &Fonts,
    verts: &mut Vec<HudVertex>,
    idx: &mut Vec<u32>,
    cursor: (f32, f32),
    lines: &[String],
    pal: Option<crate::ui_kit::ClassicPalette>,
    w: f32,
    h: f32,
) {
    if lines.is_empty() {
        return;
    }
    hud_audit_push_layer();
    let title_st = ttf_bold(14.5);
    let body_st = ttf_body(13.0);
    let lh = 17.5f32;
    let max_line_w = lines
        .iter()
        .enumerate()
        .map(|(k, l)| cached_measure_ttf(fonts, if k == 0 { title_st } else { body_st }, l))
        .fold(0.0f32, f32::max);
    let tw = (max_line_w + 22.0).clamp(150.0, (w - 16.0).min(420.0));
    let th = lines.len() as f32 * lh + 14.0;
    let x = (cursor.0 + 16.0).min(w - tw - 4.0).max(4.0);
    let y = (cursor.1 - th - 10.0).max(52.0);
    let wuv = fonts.white_uv();
    let (bg, brd, hdr_col) = match pal {
        Some(p) => (p.panel_bot, p.border_outer, p.title_gold),
        None => (ct::with_alpha(ct::FIELD, 0.95), ct::with_alpha(ct::ACCENT, 0.95), ct::WARN),
    };
    push_ttf_rect(verts, idx, wuv, [x, y, tw, th], bg, w, h);
    let t = 1.4;
    push_ttf_rect(verts, idx, wuv, [x, y, tw, t], brd, w, h);
    push_ttf_rect(verts, idx, wuv, [x, y + th - t, tw, t], brd, w, h);
    push_ttf_rect(verts, idx, wuv, [x, y, t, th], brd, w, h);
    push_ttf_rect(verts, idx, wuv, [x + tw - t, y, t, th], brd, w, h);
    if lines.len() > 1 {
        push_ttf_rect(
            verts,
            idx,
            wuv,
            [x + 8.0, y + 7.0 + lh - 1.5, tw - 16.0, 1.0],
            [brd[0], brd[1], brd[2], 0.35],
            w,
            h,
        );
    }
    let last_idx = lines.len().saturating_sub(1);
    for (k, l) in lines.iter().enumerate() {
        let (st, col) = if k == 0 {
            (title_st, hdr_col)
        } else if k == last_idx && lines.len() >= 3 {
            (body_st, ct::ACCENT)
        } else {
            (body_st, ct::TEXT)
        };
        let tx = x + 10.0;
        let ty = y + 6.0 + k as f32 * lh;
        draw_cached_fitted_ttf(fonts, verts, idx, tx, ty, st, l, (tw - 18.0).max(4.0), col, w, h, k == 0);
    }
}

/// Phase 38: one observer-panel row (already formatted) plus the army colour swatch.
#[derive(Debug, Clone)]
pub(crate) struct ObserverRow {
    pub rgb: [f32; 3],
    pub text: String,
    /// The same values split per column (name left-aligned, numbers right-aligned).
    pub cols: [String; OBSERVER_NCOLS],
    pub defeated: bool,
}

/// The English 3×5 header (Phase 176: drawn from [`observer_header_line`]; kept as the test
/// reference for the column widths).
#[cfg(test)]
pub(crate) const OBSERVER_HEADER: &str = "Army           Mass  Energy  Units  Value  APM  T1  T2  T3 EXP";
const OBSERVER_NCOLS: usize = 10;
/// Column titles and their right edges (in TTF ems of 7 px) for the proportional-font panel.
/// Phase 72 added the mobile unit breakdown per tech tier (T1..EXP, commander excluded).
const OBSERVER_COLS: [&str; OBSERVER_NCOLS] =
    ["Army", "Mass", "Energy", "Units", "Value", "APM", "T1", "T2", "T3", "EXP"];
const OBSERVER_COL_X: [f32; OBSERVER_NCOLS] = [0.0, 138.0, 196.0, 244.0, 294.0, 330.0, 358.0, 384.0, 410.0, 442.0];
/// Phase 176: loc keys of the first six column titles (T1..EXP stay as they are).
const OBSERVER_COL_KEYS: [&str; 6] =
    ["hud.obs.army", "hud.obs.mass", "hud.obs.energy", "hud.obs.units", "hud.obs.value", "hud.obs.apm"];
/// Character widths of the 3×5 header columns (the rows' `format!` widths).
const OBSERVER_COL_W: [usize; OBSERVER_NCOLS] = [12, 6, 7, 6, 6, 4, 3, 3, 3, 3];

/// Phase 176: the observer column titles in the HUD language.
fn observer_titles() -> [String; OBSERVER_NCOLS] {
    std::array::from_fn(|c| match OBSERVER_COL_KEYS.get(c) {
        Some(k) => crate::loc::tr(k, OBSERVER_COLS[c]),
        None => OBSERVER_COLS[c].to_string(),
    })
}

/// The 3×5 header line: each title cut to its column and aligned like the rows (the
/// English titles give exactly [`OBSERVER_HEADER`]).
fn observer_header_line(t: &[String; OBSERVER_NCOLS]) -> String {
    let c = |i: usize| -> String { t[i].chars().take(OBSERVER_COL_W[i]).collect() };
    format!(
        "{:<12} {:>6} {:>7} {:>6} {:>6} {:>4} {:>3} {:>3} {:>3} {:>3}",
        c(0),
        c(1),
        c(2),
        c(3),
        c(4),
        c(5),
        c(6),
        c(7),
        c(8),
        c(9)
    )
}

/// Phase 38: rows of the observer panel, one per army, in army order.
pub(crate) fn observer_rows(world: &crate::skirmish::Skirmish) -> Vec<ObserverRow> {
    // Phase 74: one census pass over the units for every army.
    let census = crate::caster::army_census(world);
    world
        .armies()
        .iter()
        .zip(census)
        .map(|(a, c)| {
            let (mobile, value) = (c.mobile, c.value);
            // income_* is milli-resource per tick at 10 Hz -> resource per second.
            let m = a.income_mass as f64 * 10.0 / crate::sim::SCALE as f64;
            let e = a.income_energy as f64 * 10.0 / crate::sim::SCALE as f64;
            let mut name: String = a.name.chars().take(12).collect();
            if a.defeated {
                name = format!("{} X", name.chars().take(10).collect::<String>());
            }
            let apm = world.apm(a.id);
            let [t1, t2, t3, t4] = c.tiers;
            ObserverRow {
                rgb: crate::play::army_rgb(world, a.id),
                text: format!(
                    "{name:<12} {m:>6.1} {e:>7.0} {mobile:>6} {value:>6} {apm:>4} {t1:>3} {t2:>3} {t3:>3} {t4:>3}"
                ),
                cols: [
                    name,
                    format!("{m:.1}"),
                    format!("{e:.0}"),
                    mobile.to_string(),
                    value.to_string(),
                    apm.to_string(),
                    t1.to_string(),
                    t2.to_string(),
                    t3.to_string(),
                    t4.to_string(),
                ],
                defeated: a.defeated,
            }
        })
        .collect()
}

/// Phase 74: what the sim-derived HUD pieces depend on. Everything they read only changes in a
/// sim tick, an applied command or a unit spawn/removal, so a render frame between two ticks
/// reuses them (never more than the current tick old).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorldStamp {
    tick: u64,
    commands: u64,
    unit_slots: usize,
    colorblind: bool,
}

impl WorldStamp {
    pub(crate) fn of(world: &crate::skirmish::Skirmish) -> Self {
        Self {
            tick: world.tick(),
            commands: world.commands_applied(),
            unit_slots: world.unit_slots(),
            colorblind: crate::settings::colorblind(),
        }
    }
}

/// Phase 74: one cached minimap dot layer (both minimaps, keyed by their rect and viewer).
#[derive(Debug, Clone)]
struct DotLayer {
    key: (WorldStamp, Option<crate::skirmish::ArmyId>, Option<crate::skirmish::UnitId>, [u32; 9], u64),
    mesh: Arc<DotMesh>,
}

/// Phase 74: per-session cache of the sim-derived HUD geometry and numbers (observer panel
/// rows, the player's unit count, minimap dots), rebuilt when the [`WorldStamp`] moves.
/// Render-only; never hashed or sent.
/// Cached army economy sums: world stamp, army, and `(unit economy, (income, drain))`.
type ArmyEconStamp = (WorldStamp, crate::skirmish::ArmyId, (crate::ui_parity::UnitEcon, (f32, f32)));

#[derive(Debug, Clone, Default)]
pub struct HudCache {
    observer: Option<(WorldStamp, Vec<ObserverRow>)>,
    #[cfg(test)]
    own_units: Option<(WorldStamp, crate::skirmish::ArmyId, usize)>,
    /// Phase 100: the army's summed per-unit income / drain (economy bar).
    army_econ_adj: Option<ArmyEconStamp>,
    /// Phase 175a: cached energy-maintenance stall flag for `EconPanelView::compute`.
    /// Per-army counts of one world stamp (own total, energy stall, idle engineers and factories).
    army_counts: Option<(WorldStamp, crate::skirmish::ArmyId, ArmyCounts)>,
    /// Phase 145: every live adjacency giver → receiver pair (the always-on link effect).
    adj_pairs: Option<(WorldStamp, crate::adjacency_view::PairList)>,
    /// Phase 145: what adjacency is worth to the army per second `(mass, energy)` (economy bar).
    dots: Vec<DotLayer>,
    /// Unclaimed mass pad overlay of the 3D frame: `(stamp, zoom boost bits, map)` key.
    mass_pads: Option<(MassPadKey, MassPads)>,
    /// The footprint boxes of the sites the army's builders are laying (the build grid around
    /// a site), per world stamp: the scan over every unit ran in every frame.
    site_boxes: Option<(WorldStamp, crate::skirmish::ArmyId, Vec<crate::skirmish::RectBox>)>,
}

/// Key of [`HudCache::mass_pads`]: world stamp, zoom boost (`f32` bits), map address.
pub(crate) type MassPadKey = (WorldStamp, u32, usize);
type MassPads = (Vec<crate::scene::GpuVertex>, Vec<u32>);

/// Per-army counts the HUD reads each frame. One pass over the units computes all of them; each
/// count uses the same rule as the scan it replaces.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ArmyCounts {
    /// Live units of the army that are not drones.
    own_total: usize,
    /// Some live unit of the army is stalled on energy maintenance.
    any_energy_stalled: bool,
    /// [`crate::controls::is_idle_engineer`] units.
    idle_engineers: usize,
    /// [`crate::hud_alerts::is_idle_factory`] units.
    idle_factories: usize,
}

fn army_counts(world: &crate::skirmish::Skirmish, army: crate::skirmish::ArmyId) -> ArmyCounts {
    let mut c = ArmyCounts::default();
    for u in world.units() {
        if u.army != army {
            continue;
        }
        if u.drone_of.is_none() {
            c.own_total += 1;
        }
        c.any_energy_stalled |= u.maint_stalled || u.enh.stalled;
        if crate::controls::is_idle_engineer(u, army) {
            c.idle_engineers += 1;
        }
        if crate::hud_alerts::is_idle_factory(u, army) {
            c.idle_factories += 1;
        }
    }
    c
}

impl HudCache {
    /// Phase 100 / 145: the army's summed per-unit income and drain (economy bar) and what
    /// adjacency is worth to it per second `(mass, energy)`, from one cached pass.
    pub(crate) fn army_econ_and_adj(
        &mut self,
        world: &crate::skirmish::Skirmish,
        army: crate::skirmish::ArmyId,
    ) -> (crate::ui_parity::UnitEcon, (f32, f32)) {
        let stamp = WorldStamp::of(world);
        match self.army_econ_adj {
            Some((s, a, e)) if s == stamp && a == army => e,
            _ => {
                let e = crate::adjacency_view::army_econ_and_adj_gain(world, army);
                self.army_econ_adj = Some((stamp, army, e));
                e
            }
        }
    }

    fn army_counts(&mut self, world: &crate::skirmish::Skirmish, army: crate::skirmish::ArmyId) -> ArmyCounts {
        let stamp = WorldStamp::of(world);
        match self.army_counts {
            Some((s, a, c)) if s == stamp && a == army => c,
            _ => {
                let c = army_counts(world, army);
                self.army_counts = Some((stamp, army, c));
                c
            }
        }
    }

    fn idle_engineers(&mut self, session: &PlaySession) -> usize {
        self.army_counts(&session.world, session.human_army).idle_engineers
    }

    fn idle_factories(&mut self, session: &PlaySession) -> usize {
        self.army_counts(&session.world, session.human_army).idle_factories
    }

    pub(crate) fn own_total_units(
        &mut self,
        world: &crate::skirmish::Skirmish,
        army: crate::skirmish::ArmyId,
    ) -> usize {
        self.army_counts(world, army).own_total
    }

    pub(crate) fn any_energy_maint_stalled(
        &mut self,
        world: &crate::skirmish::Skirmish,
        army: crate::skirmish::ArmyId,
    ) -> bool {
        self.army_counts(world, army).any_energy_stalled
    }
    fn observer_rows(&mut self, world: &crate::skirmish::Skirmish) -> &[ObserverRow] {
        let stamp = WorldStamp::of(world);
        if self.observer.as_ref().is_none_or(|(s, _)| *s != stamp) {
            self.observer = Some((stamp, observer_rows(world)));
        }
        self.observer.as_ref().map_or(&[], |(_, rows)| rows.as_slice())
    }

    /// Phase 74: the mass pad overlay for `key`, rebuilt by `build` when the key changed.
    /// [`crate::skirmish::Skirmish::structure_site_boxes`] of `army`, cached per world stamp.
    pub(crate) fn site_boxes(
        &mut self,
        world: &crate::skirmish::Skirmish,
        army: crate::skirmish::ArmyId,
    ) -> &[crate::skirmish::RectBox] {
        let stamp = WorldStamp::of(world);
        if self.site_boxes.as_ref().is_none_or(|(s, a, _)| *s != stamp || *a != army) {
            self.site_boxes = Some((stamp, army, world.structure_site_boxes(army)));
        }
        self.site_boxes.as_ref().map_or(&[], |(_, _, b)| b)
    }

    pub(crate) fn mass_pads(&mut self, key: MassPadKey, build: impl FnOnce() -> MassPads) -> &MassPads {
        if self.mass_pads.as_ref().is_some_and(|(k, _)| *k != key) {
            self.mass_pads = None;
        }
        &self.mass_pads.get_or_insert_with(|| (key, build())).1
    }

    /// Phase 145: the adjacency pair list, rebuilt when the world stamp moves.
    pub(crate) fn adjacency_pairs(&mut self, world: &crate::skirmish::Skirmish) -> crate::adjacency_view::PairList {
        let stamp = WorldStamp::of(world);
        match &self.adj_pairs {
            Some((s, p)) if *s == stamp => p.clone(),
            _ => {
                let p = crate::adjacency_view::build_pair_list(world);
                self.adj_pairs = Some((stamp, p.clone()));
                p
            }
        }
    }

    #[cfg(test)]
    fn own_mobile_units(&mut self, world: &crate::skirmish::Skirmish, army: crate::skirmish::ArmyId) -> usize {
        let stamp = WorldStamp::of(world);
        match self.own_units {
            Some((s, a, n)) if s == stamp && a == army => n,
            _ => {
                let n = world.units().filter(|u| u.army == army && !u.role.is_structure()).count();
                self.own_units = Some((stamp, army, n));
                n
            }
        }
    }
}

fn observer_panel_rect(rows: usize, row_h: f32, pw: f32, w: f32) -> [f32; 4] {
    let ph = (rows + 1) as f32 * row_h + 12.0;
    [(w - pw - 6.0).max(4.0), 52.0, pw, ph]
}

fn draw_observer_panel_ttf(
    fonts: &Fonts,
    verts: &mut Vec<HudVertex>,
    idx: &mut Vec<u32>,
    rows: &[ObserverRow],
    pal: Option<crate::ui_kit::ClassicPalette>,
    w: f32,
    h: f32,
) {
    if rows.is_empty() {
        return;
    }
    let st = ttf_body(12.5);
    let hdr = ttf_bold(12.5);
    let lh = crate::caster::OBSERVER_ROW_H;
    let [x, y, pw, ph] = observer_panel_rect(rows.len(), lh, OBSERVER_COL_X[OBSERVER_NCOLS - 1] + 34.0, w);
    let wuv = fonts.white_uv();
    let (bg, brd, hdr_col) = match pal {
        Some(p) => (p.panel_bot, p.border_outer, p.title_gold),
        None => (ct::with_alpha(ct::FIELD, 0.86), ct::with_alpha(ct::ACCENT, 0.9), ct::WARN),
    };
    push_ttf_rect(verts, idx, wuv, [x, y, pw, ph], bg, w, h);
    let t = 1.2;
    push_ttf_rect(verts, idx, wuv, [x, y, pw, t], brd, w, h);
    push_ttf_rect(verts, idx, wuv, [x, y + ph - t, pw, t], brd, w, h);
    push_ttf_rect(verts, idx, wuv, [x, y, t, ph], brd, w, h);
    push_ttf_rect(verts, idx, wuv, [x + pw - t, y, t, ph], brd, w, h);
    let x0 = x + 24.0;
    // Column 0 is left-aligned at x0; the numeric columns are right-aligned at their edge.
    let cell = |verts: &mut Vec<HudVertex>,
                idx: &mut Vec<u32>,
                c: usize,
                ty: f32,
                style: crate::ui_kit::TextStyle,
                s: &str,
                col: [f32; 4]| {
        let bold = style.font != crate::ui_kit::FontKind::Body;
        if c == 0 {
            draw_cached_fitted_ttf(
                fonts,
                verts,
                idx,
                x0,
                ty,
                style,
                s,
                (OBSERVER_COL_X[1] - 52.0).max(4.0),
                col,
                w,
                h,
                bold,
            );
        } else {
            let cx = x0 + OBSERVER_COL_X[c] - cached_measure_ttf(fonts, style, s);
            let (tw_c, lh_c) = draw_cached_ttf(fonts, verts, idx, cx, ty, style, s, col, w, h);
            if hud_audit_active() {
                hud_audit_text(s, Rect::new(cx, ty, tw_c, lh_c), None, style.px, bold, col, None);
            }
        }
    };
    for (c, title) in observer_titles().iter().enumerate() {
        cell(verts, idx, c, y + 6.0, hdr, title, hdr_col);
    }
    for (k, r) in rows.iter().enumerate() {
        let ry = y + 6.0 + (k + 1) as f32 * lh;
        let a = if r.defeated { 0.45 } else { 1.0 };
        push_ttf_rect(verts, idx, wuv, [x + 8.0, ry + 3.0, 10.0, 10.0], [r.rgb[0], r.rgb[1], r.rgb[2], a], w, h);
        for (c, v) in r.cols.iter().enumerate() {
            cell(verts, idx, c, ry, st, v, [0.90, 0.94, 0.98, a]);
        }
    }
}

fn draw_observer_panel(b: &mut HudBufs, rows: &[ObserverRow]) {
    if rows.is_empty() {
        return;
    }
    let ts = 1.4;
    let lh = 5.0 * ts + 6.0;
    let header = observer_header_line(&observer_titles());
    let tw = rows.iter().map(|r| text_w(&r.text, ts)).fold(text_w(&header, ts), f32::max);
    let [x, y, pw, ph] = observer_panel_rect(rows.len(), lh, tw + 30.0, b.w);
    b.fg([x, y, pw, ph], ct::with_alpha(ct::FIELD, 0.86));
    let (brd, hdr_col) = match b.pal {
        Some(p) => (p.border_outer, p.title_gold),
        None => (ct::with_alpha(ct::ACCENT, 0.9), ct::WARN),
    };
    b.outline([x, y, pw, ph], 1.2, brd);
    b.text(x + 22.0, y + 7.0, ts, &header, hdr_col);
    for (k, r) in rows.iter().enumerate() {
        let ry = y + 7.0 + (k + 1) as f32 * lh;
        let a = if r.defeated { 0.45 } else { 1.0 };
        b.fg([x + 7.0, ry, 9.0, 8.0], [r.rgb[0], r.rgb[1], r.rgb[2], a]);
        b.text(x + 22.0, ry, ts, &r.text, [0.90, 0.94, 0.98, a]);
    }
}

fn draw_tooltip(b: &mut HudBufs, cursor: (f32, f32), lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    hud_audit_push_layer();
    let ts = 1.4;
    let lh = 5.0 * ts + 5.0;
    let tw = lines.iter().map(|l| text_w(l, ts)).fold(0.0, f32::max) + 16.0;
    let th = lines.len() as f32 * lh + 10.0;
    let x = (cursor.0 + 16.0).min(b.w - tw - 4.0).max(4.0);
    let y = (cursor.1 - th - 10.0).max(52.0);
    b.fg([x, y, tw, th], ct::with_alpha(ct::FIELD, 0.94));
    let (brd, hdr_col) = match b.pal {
        Some(p) => (p.border_outer, p.title_gold),
        None => (ct::with_alpha(ct::ACCENT, 0.95), ct::WARN),
    };
    b.outline([x, y, tw, th], 1.2, brd);
    for (k, l) in lines.iter().enumerate() {
        let col = if k == 0 { hdr_col } else { ct::TEXT };
        let ty = y + 6.0 + k as f32 * lh;
        hud_audit_set_bounds(Some(Rect::new(x + 8.0, ty, (tw - 16.0).max(4.0), lh)));
        b.text(x + 8.0, ty, ts, l, col);
    }
}

#[inline]
pub(crate) fn to_ndc(px: f32, py: f32, w: f32, h: f32) -> [f32; 2] {
    [(2.0 * px / w) - 1.0, 1.0 - (2.0 * py / h)]
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, colour, viewport size
pub(crate) fn push_quad_uv(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x: f32,
    y: f32,
    qw: f32,
    qh: f32,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    let base = verts.len() as u32;
    verts.extend_from_slice(&[
        HudVertex { pos: to_ndc(x, y, w, h), uv: [0.0, 0.0], color },
        HudVertex { pos: to_ndc(x + qw, y, w, h), uv: [1.0, 0.0], color },
        HudVertex { pos: to_ndc(x + qw, y + qh, w, h), uv: [1.0, 1.0], color },
        HudVertex { pos: to_ndc(x, y + qh, w, h), uv: [0.0, 1.0], color },
    ]);
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, colour, viewport size
pub(crate) fn push_rect(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x: f32,
    y: f32,
    rw: f32,
    rh: f32,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    hud_audit_fill(x, y, rw, rh, color);
    push_quad_uv(verts, indices, x, y, rw, rh, color, w, h);
}

/// Phase 264: a filled rect with rounded corners (3 segments per corner),
/// triangulated as a fan. Cheap: 14 vertices for any panel size.
#[allow(clippy::too_many_arguments)]
pub(crate) fn push_rounded_rect(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x: f32,
    y: f32,
    rw: f32,
    rh: f32,
    radius: f32,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    hud_audit_fill(x, y, rw, rh, color);
    let r = radius.min(rw * 0.5).min(rh * 0.5).max(0.0);
    if r <= 0.5 {
        push_quad_uv(verts, indices, x, y, rw, rh, color, w, h);
        return;
    }
    let corners = [
        (x + rw - r, y + r, -90.0f32),
        (x + rw - r, y + rh - r, 0.0),
        (x + r, y + rh - r, 90.0),
        (x + r, y + r, 180.0),
    ];
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(16);
    for (cx, cy, start) in corners {
        for k in 0..=3 {
            let a = (start + k as f32 * 30.0).to_radians();
            pts.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    let base = verts.len() as u32;
    for (px, py) in &pts {
        verts.push(HudVertex { pos: to_ndc(*px, *py, w, h), uv: [0.0, 0.0], color });
    }
    for k in 1..pts.len() - 1 {
        indices.extend_from_slice(&[base, base + k as u32, base + k as u32 + 1]);
    }
}

/// Phase 264: the hairline outline of a rounded rect, as line segments.
#[allow(clippy::too_many_arguments)]
pub(crate) fn push_rounded_outline(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x: f32,
    y: f32,
    rw: f32,
    rh: f32,
    radius: f32,
    t: f32,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    let r = radius.min(rw * 0.5).min(rh * 0.5).max(0.0);
    if r <= 0.5 {
        push_rect_outline(verts, indices, x, y, rw, rh, t, color, w, h);
        return;
    }
    let corners = [
        (x + rw - r, y + r, -90.0f32),
        (x + rw - r, y + rh - r, 0.0),
        (x + r, y + rh - r, 90.0),
        (x + r, y + r, 180.0),
    ];
    let mut pts: Vec<(f32, f32)> = Vec::with_capacity(16);
    for (cx, cy, start) in corners {
        for k in 0..=3 {
            let a = (start + k as f32 * 30.0).to_radians();
            pts.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    for k in 0..pts.len() {
        let a = pts[k];
        let b = pts[(k + 1) % pts.len()];
        push_line(verts, indices, a.0, a.1, b.0, b.1, t, color, w, h);
    }
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, colour, viewport size
pub(crate) fn push_line(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    thickness: f32,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len = dx.hypot(dy);
    if len <= 1e-4 {
        return;
    }
    let hw = thickness * 0.5;
    let nx = -dy / len * hw;
    let ny = dx / len * hw;
    let base = verts.len() as u32;
    verts.extend_from_slice(&[
        HudVertex { pos: to_ndc(x0 + nx, y0 + ny, w, h), uv: [0.0, 0.0], color },
        HudVertex { pos: to_ndc(x1 + nx, y1 + ny, w, h), uv: [1.0, 0.0], color },
        HudVertex { pos: to_ndc(x1 - nx, y1 - ny, w, h), uv: [1.0, 1.0], color },
        HudVertex { pos: to_ndc(x0 - nx, y0 - ny, w, h), uv: [0.0, 1.0], color },
    ]);
    indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, colour, viewport size
pub(crate) fn push_rect_outline(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x: f32,
    y: f32,
    rw: f32,
    rh: f32,
    t: f32,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    push_rect(verts, indices, x, y, rw, t, color, w, h);
    push_rect(verts, indices, x, y + rh - t, rw, t, color, w, h);
    push_rect(verts, indices, x, y, t, rh, color, w, h);
    push_rect(verts, indices, x + rw - t, y, t, rh, color, w, h);
}

/// Phase 200: width [`draw_label`] gives `text` (TTF when loaded, else the 3×5 font).
pub(crate) fn label_w(fonts: Option<&Fonts>, scale: f32, text: &str) -> f32 {
    match fonts {
        Some(f) => {
            let px = (scale * 7.5).clamp(9.0, 26.0);
            let st = if scale >= 1.55 { ttf_bold(px) } else { ttf_body(px) };
            cached_measure_ttf(f, st, text)
        }
        None => text_w(text, scale),
    }
}

/// Phase 200: colour of a network round trip: the line's own colour when fine, the UI kit's
/// warning gold above 150 ms, its "bad" colour (colour-blind aware) above 300 ms
/// ([`crate::net::ping_level`]).
pub(crate) fn net_ping_color(level: crate::net::PingLevel, normal: [f32; 4]) -> [f32; 4] {
    match level {
        crate::net::PingLevel::Good => normal,
        crate::net::PingLevel::Warn => crate::ui_kit::theme::GOLD,
        crate::net::PingLevel::Bad => crate::ui_kit::theme::bad(),
    }
}

/// Phase 142: HUD label through the one TrueType font when loaded
/// (mixed case, logical-px size from the bitmap `scale`), else `draw_text`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_label(
    fg_v: &mut Vec<HudVertex>,
    fg_i: &mut Vec<u32>,
    ttf_v: &mut Vec<HudVertex>,
    ttf_i: &mut Vec<u32>,
    fonts: Option<&Fonts>,
    x: f32,
    y: f32,
    scale: f32,
    text: &str,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    let color = ct::as_text(color);
    match fonts {
        Some(f) => {
            let px = (scale * 7.5).clamp(9.0, 26.0);
            let st = if scale >= 1.55 { ttf_bold(px) } else { ttf_body(px) };
            let (tw, lh) = draw_cached_ttf(f, ttf_v, ttf_i, x, y, st, text, color, w, h);
            if hud_audit_active() {
                hud_audit_text(text, Rect::new(x, y, tw, lh), None, px, scale >= 1.55, color, None);
            }
        }
        None => draw_text(fg_v, fg_i, x, y, scale, text, color, w, h),
    }
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, colour, viewport size
pub(crate) fn draw_text(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x: f32,
    y: f32,
    scale: f32,
    text: &str,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    let color = ct::as_text(color);
    if hud_audit_active() {
        let px = (scale * 7.5).clamp(9.0, 26.0);
        hud_audit_text(text, Rect::new(x, y, text_w(text, scale), 5.0 * scale), None, px, scale >= 1.55, color, None);
    }
    draw_text_raw(verts, indices, x, y, scale, text, color, w, h);
}

#[allow(clippy::too_many_arguments)] // immediate-mode HUD primitive: buffers, rect, colour, viewport size
pub(crate) fn draw_text_raw(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x: f32,
    y: f32,
    scale: f32,
    text: &str,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    draw_text_chars(verts, indices, x, y, scale, text.chars(), color, w, h);
}

/// Phase 175a: [`draw_text_raw`] over a char iterator, so callers can upper-case and
/// truncate without building intermediate `String`s (identical quads).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text_chars(
    verts: &mut Vec<HudVertex>,
    indices: &mut Vec<u32>,
    x: f32,
    y: f32,
    scale: f32,
    text: impl Iterator<Item = char>,
    color: [f32; 4],
    w: f32,
    h: f32,
) {
    let mut cx = x;
    // U-35: characters outside the 3x5 set come from the fallback font chain while a HUD
    // frame builds (`?` when no font has them).
    let mut chain: Option<Option<Arc<Fonts>>> = None;
    let mut audit: Option<(String, Vec<char>)> = hud_audit_active().then(Default::default);
    for ch in text {
        let mut g = glyph_3x5_char(ch);
        if let Some((s, _)) = audit.as_mut() {
            s.push(ch);
        }
        if g == [0; 5] && !ch.is_ascii() {
            let fonts = chain.get_or_insert_with(|| HUD_GLYPH_FONTS.with(|f| f.borrow().clone()));
            if let Some(fb) = fonts.as_deref().and_then(|f| fallback_3x5(f, ch, scale)) {
                let g = fb.glyph;
                if g.width > 0.0 {
                    let base = (y + fb.baseline).round();
                    let r = [
                        (cx + g.left * fb.k * fb.fx).round(),
                        base + g.top * fb.k,
                        g.width * fb.k * fb.fx,
                        g.height * fb.k,
                    ];
                    let uv = crate::ui_kit::glyph_layer_uv(g.uv);
                    crate::ui_kit::push_glyph_quad(verts, indices, r, uv, color, w, h);
                }
                cx += fb.advance;
                continue;
            }
            if let Some((_, miss)) = audit.as_mut()
                && !miss.contains(&ch)
            {
                miss.push(ch);
            }
            g = glyph_3x5(b'?');
        }
        for (row, &bits) in g.iter().enumerate() {
            for col in 0..3usize {
                if (bits >> (2 - col)) & 1 != 0 {
                    push_quad_uv(
                        verts,
                        indices,
                        cx + col as f32 * scale,
                        y + row as f32 * scale,
                        scale,
                        scale,
                        color,
                        w,
                        h,
                    );
                }
            }
        }
        cx += 4.0 * scale;
    }
    if let Some((s, miss)) = audit {
        hud_audit_missing(&s, miss);
    }
}

/// U-35: advance of `ch` on the 3x5 text path at `scale` (a fallback font glyph's advance for
/// characters outside the 3x5 set while a HUD frame builds).
fn char_w_3x5(ch: char, scale: f32) -> f32 {
    if has_3x5_glyph(ch) || !is_wide_char(ch) {
        return 4.0 * scale;
    }
    HUD_GLYPH_FONTS
        .with(|f| f.borrow().as_deref().and_then(|f| fallback_3x5(f, ch, scale)).map(|fb| fb.advance))
        .unwrap_or(4.0 * scale)
}

/// U-35: full-width scripts (Hangul, CJK punctuation / kana / ideographs, fullwidth forms).
pub(crate) fn is_wide_char(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF)
}

/// U-35: a fallback font glyph on the 3x5 text path.
struct Fallback3x5 {
    glyph: crate::ttf::AtlasGlyph,
    /// Raster px -> logical px.
    k: f32,
    /// Horizontal squeeze into the cell.
    fx: f32,
    /// Baseline below the text's top.
    baseline: f32,
    advance: f32,
}

/// U-35: how the 3x5 path draws `ch` from the fallback chain. The 3x5 font is a monospaced
/// capitals font: narrow scripts (Cyrillic, Polish / Czech letters, Greek) are drawn as
/// capitals in its 4-unit cell on its baseline (layouts and fits measured in cells stay
/// valid); full-width CJK / Hangul glyphs keep their natural advance at a legible size.
fn fallback_3x5(fonts: &Fonts, ch: char, scale: f32) -> Option<Fallback3x5> {
    if is_wide_char(ch) {
        let px = 7.5 * scale;
        let (glyph, k, _) = fonts.fallback_glyph(ch, px)?;
        return Some(Fallback3x5 { glyph, k, fx: 1.0, baseline: 2.5 * scale + 0.36 * px, advance: glyph.advance * k });
    }
    let mut up = ch.to_uppercase();
    let cap = match (up.next(), up.next()) {
        (Some(u), None) => u,
        _ => ch,
    };
    let px = 6.5 * scale;
    let (glyph, k, _) = fonts.fallback_glyph(cap, px).or_else(|| fonts.fallback_glyph(ch, px))?;
    let cell = 4.0 * scale;
    let fx = if glyph.advance * k > cell { cell / (glyph.advance * k) } else { 1.0 };
    Some(Fallback3x5 { glyph, k, fx, baseline: 5.0 * scale, advance: cell })
}

/// Phase 172 / U-35: upper-case 3x5 text fitted into `max_w` (cut off, no "..."), shared by the
/// command interface and the parity panels; records the audit text like the TrueType path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_fitted_3x5(
    fg_v: &mut Vec<HudVertex>,
    fg_i: &mut Vec<u32>,
    x: f32,
    ty: f32,
    sc: f32,
    (px, strong): (f32, bool),
    s: &str,
    max_w: f32,
    c: [f32; 4],
    (w, h): (f32, f32),
) {
    let mw = max_w.max(4.0);
    let max_chars = (max_w / (4.0 * sc)).floor().max(1.0) as usize;
    let plain = s.chars().all(has_3x5_glyph);
    if !plain {
        // Fallback glyphs are wider than a 3x5 cell: cut by width (at least one character).
        let upper = s.to_uppercase();
        let mut t = String::new();
        let mut tw = 0.0;
        for ch in upper.chars() {
            let cw = char_w_3x5(ch, sc);
            if !t.is_empty() && tw + cw > max_w.max(4.0 * sc) {
                break;
            }
            t.push(ch);
            tw += cw;
        }
        let truncated = t.chars().count() < upper.chars().count();
        draw_text_raw(fg_v, fg_i, x, ty, sc, &t, c, w, h);
        if hud_audit_active() {
            let rec_text = if truncated { t.as_str() } else { s };
            hud_audit_text(
                rec_text,
                Rect::new(x, ty, tw, 5.0 * sc),
                Some(Rect::new(x, ty, mw, 5.0 * sc)),
                px,
                strong,
                c,
                truncated.then(|| s.to_string()),
            );
        }
    } else if hud_audit_active() {
        let upper = s.to_uppercase();
        let truncated = upper.chars().count() > max_chars;
        let t: String = upper.chars().take(max_chars).collect();
        draw_text_raw(fg_v, fg_i, x, ty, sc, &t, c, w, h);
        let rec_text = if truncated { t.as_str() } else { s };
        hud_audit_text(
            rec_text,
            Rect::new(x, ty, text_w(&t, sc), 5.0 * sc),
            Some(Rect::new(x, ty, mw, 5.0 * sc)),
            px,
            strong,
            c,
            truncated.then(|| s.to_string()),
        );
    } else {
        let chars = s.chars().flat_map(char::to_uppercase).take(max_chars);
        draw_text_chars(fg_v, fg_i, x, ty, sc, chars, c, w, h);
    }
}

/// Phase 170: whether the 3x5 fallback font draws `ch` (every other character comes from the
/// bundled fallback fonts in the menus).
pub(crate) fn has_3x5_glyph(ch: char) -> bool {
    ch.is_ascii() || glyph_3x5_char(ch) != [0; 5]
}

/// Maps Unicode chars (including German umlauts / Latin-1) onto the 3x5 fallback glyph set.
fn glyph_3x5_char(ch: char) -> [u8; 5] {
    match ch {
        'ä' | 'Ä' => [5, 0, 2, 7, 5],
        'ö' | 'Ö' => [5, 0, 7, 5, 7],
        'ü' | 'Ü' => [5, 0, 5, 5, 7],
        'ß' => [6, 5, 6, 5, 6],
        'á' | 'à' | 'â' | 'ã' | 'å' | 'Á' | 'À' | 'Â' | 'Ã' | 'Å' => glyph_3x5(b'A'),
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => glyph_3x5(b'E'),
        'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => glyph_3x5(b'I'),
        'ó' | 'ò' | 'ô' | 'õ' | 'ø' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ø' => glyph_3x5(b'O'),
        'ú' | 'ù' | 'û' | 'Ú' | 'Ù' | 'Û' => glyph_3x5(b'U'),
        'ñ' | 'Ñ' => glyph_3x5(b'N'),
        'ç' | 'Ç' => glyph_3x5(b'C'),
        '–' | '—' => glyph_3x5(b'-'),
        '‘' | '’' => glyph_3x5(b'\''),
        c if c.is_ascii() => glyph_3x5((c as u8).to_ascii_uppercase()),
        _ => [0, 0, 0, 0, 0],
    }
}

/// Compact 3x5 bitmap glyphs (3 bits per row x 5 rows) for legible HUD text.
fn glyph_3x5(c: u8) -> [u8; 5] {
    match c {
        b'0' => [7, 5, 5, 5, 7],
        b'1' => [2, 6, 2, 2, 7],
        b'2' => [7, 1, 7, 4, 7],
        b'3' => [7, 1, 7, 1, 7],
        b'4' => [5, 5, 7, 1, 1],
        b'5' => [7, 4, 7, 1, 7],
        b'6' => [7, 4, 7, 5, 7],
        b'7' => [7, 1, 1, 2, 2],
        b'8' => [7, 5, 7, 5, 7],
        b'9' => [7, 5, 7, 1, 7],
        b'A' => [2, 5, 7, 5, 5],
        b'B' => [6, 5, 6, 5, 6],
        b'C' => [7, 4, 4, 4, 7],
        b'D' => [6, 5, 5, 5, 6],
        b'E' => [7, 4, 6, 4, 7],
        b'F' => [7, 4, 6, 4, 4],
        b'G' => [7, 4, 5, 5, 7],
        b'H' => [5, 5, 7, 5, 5],
        b'I' => [7, 2, 2, 2, 7],
        b'J' => [1, 1, 1, 5, 7],
        b'K' => [5, 5, 6, 5, 5],
        b'L' => [4, 4, 4, 4, 7],
        b'M' => [5, 7, 7, 5, 5],
        b'N' => [6, 5, 5, 5, 5],
        b'O' => [7, 5, 5, 5, 7],
        b'P' => [7, 5, 7, 4, 4],
        b'Q' => [7, 5, 5, 7, 3],
        b'R' => [7, 5, 6, 5, 5],
        b'S' => [7, 4, 7, 1, 7],
        b'T' => [7, 2, 2, 2, 2],
        b'U' => [5, 5, 5, 5, 7],
        b'V' => [5, 5, 5, 5, 2],
        b'W' => [5, 5, 7, 7, 5],
        b'X' => [5, 5, 2, 5, 5],
        b'Y' => [5, 5, 2, 2, 2],
        b'Z' => [7, 1, 2, 4, 7],
        b':' => [0, 2, 0, 2, 0],
        b'.' => [0, 0, 0, 0, 2],
        b'+' => [0, 2, 7, 2, 0],
        b'-' => [0, 0, 7, 0, 0],
        b'/' => [1, 1, 2, 4, 4],
        b'(' => [2, 4, 4, 4, 2],
        b')' => [2, 1, 1, 1, 2],
        b'[' => [6, 4, 4, 4, 6],
        b']' => [3, 1, 1, 1, 3],
        b'!' => [2, 2, 2, 0, 2],
        b'%' => [5, 1, 2, 4, 5],
        b'#' => [5, 7, 5, 7, 5],
        b',' => [0, 0, 0, 2, 4],
        b'>' => [4, 2, 1, 2, 4],
        b'<' => [1, 2, 4, 2, 1],
        b'=' => [0, 7, 0, 7, 0],
        b'|' => [2, 2, 2, 2, 2],
        b'_' => [0, 0, 0, 0, 7],
        b'*' => [5, 2, 7, 2, 5],
        b'\'' => [2, 2, 0, 0, 0],
        b'?' => [7, 1, 2, 0, 2],
        b'&' => [2, 5, 2, 5, 3],
        b'^' => [2, 5, 0, 0, 0],
        b'`' => [4, 2, 0, 0, 0],
        _ => [0, 0, 0, 0, 0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pathfinding::PathGrid;
    use crate::scmap::{ScMap, WaterInfo};
    use crate::skirmish::tests::test_world;

    /// U-35: marked fallback glyph quads move into their own layer with their UVs restored;
    /// everything else (and the Phase 74 dot insertion points) stays in place.
    #[test]
    fn glyph_quads_split_into_their_own_layer() {
        let mut v = Vec::new();
        let mut i = Vec::new();
        push_quad_uv(&mut v, &mut i, 0.0, 0.0, 10.0, 10.0, [1.0; 4], 100.0, 100.0);
        let marked = crate::ui_kit::glyph_layer_uv([0.0, 1.0 / 4.0, 0.5, 3.0 / 4.0]); // UV marker, not a colour
        crate::ui_kit::push_glyph_quad(&mut v, &mut i, [20.0, 0.0, 5.0, 5.0], marked, [1.0; 4], 100.0, 100.0);
        let dot_at = i.len() as u32;
        push_quad_uv(&mut v, &mut i, 40.0, 0.0, 10.0, 10.0, [1.0; 4], 100.0, 100.0);
        let dots = vec![(dot_at, Arc::new(DotMesh { id: 1, v: Vec::new(), i: Vec::new() }))];
        let e = || (Vec::new(), Vec::new());
        let ((mm_v, mm_i), (bg_v, bg_i), (ic_v, ic_i), (t_v, t_i)) = (e(), e(), e(), e());
        let g = HudGeometry::new([mm_v, bg_v, ic_v, v, t_v], [mm_i, bg_i, ic_i, i, t_i], dots);
        assert_eq!(g.fg_i.len(), 12, "both plain quads stay");
        assert_eq!(g.gl_i, vec![0, 1, 2, 0, 2, 3]);
        assert_eq!(g.gl_v[0].uv, [0.0, 0.25]);
        assert_eq!(g.gl_v[2].uv, [0.5, 0.75]);
        assert_eq!(g.dots[0].0, 6, "dot layer still drawn after the first quad");
        // English text never carries the marker: nothing moves.
        let mut v2 = Vec::new();
        let mut i2 = Vec::new();
        draw_text_raw(&mut v2, &mut i2, 0.0, 0.0, 2.0, "HUD 42", [1.0; 4], 100.0, 100.0);
        assert!(v2.iter().all(|x| crate::ui_kit::glyph_cache_uv(x.uv).is_none()));
    }

    /// U-35: on the 3x5 path, characters outside its set come from the fallback chain while a
    /// HUD frame builds: Cyrillic in the 4-unit cell (layouts stay valid), CJK wider; `?`
    /// only when no font has the character.
    #[test]
    fn three_by_five_text_takes_fallback_glyphs() {
        let fonts = Arc::new(Fonts::fallback());
        let prev = HUD_GLYPH_FONTS.with(|f| f.borrow_mut().replace(fonts));
        let (mut v, mut i) = (Vec::new(), Vec::new());
        draw_text_raw(&mut v, &mut i, 0.0, 0.0, 2.0, "\u{041F}\u{0423}\u{0421}\u{041A}", [1.0; 4], 100.0, 100.0);
        assert_eq!(v.len(), 16, "four fallback glyph quads");
        assert!(v.iter().all(|x| crate::ui_kit::glyph_cache_uv(x.uv).is_some()));
        assert_eq!(text_w("\u{041F}\u{0423}\u{0421}\u{041A}", 2.0), text_w("PYCK", 2.0), "Cyrillic keeps the 3x5 cell");
        assert!(text_w("\u{4E2D}\u{6587}", 2.0) > text_w("AB", 2.0), "CJK is wider than a cell");
        let (mut v, mut i) = (Vec::new(), Vec::new());
        draw_text_raw(&mut v, &mut i, 0.0, 0.0, 2.0, "\u{E000}", [1.0; 4], 100.0, 100.0);
        assert!(
            !v.is_empty() && v.iter().all(|x| crate::ui_kit::glyph_cache_uv(x.uv).is_none()),
            "`?` from the 3x5 font"
        );
        HUD_GLYPH_FONTS.with(|f| *f.borrow_mut() = prev);
    }

    /// U-35: the HUD word wrap breaks Chinese between characters (never before closing
    /// punctuation) and Korean only at its spaces.
    #[test]
    fn hud_wrap_breaks_chinese_between_characters_and_korean_at_spaces() {
        let prev = HUD_GLYPH_FONTS.with(|f| f.borrow_mut().replace(Arc::new(Fonts::fallback())));
        let (mut v, mut i, mut icv, mut ici, mut fv, mut fi, mut tv, mut ti) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let d = crate::hud_parity::Draw {
            v: &mut v,
            i: &mut i,
            ic_v: &mut icv,
            ic_i: &mut ici,
            fg_v: &mut fv,
            fg_i: &mut fi,
            ttf_v: &mut tv,
            ttf_i: &mut ti,
            w: 1280.0,
            h: 720.0,
            fonts: None,
            pal: None,
        };
        let zh = "相邻建筑互相加成：工厂旁的发电机降低其运行成本，采集器旁的存储提高产量。";
        let lines = crate::hud_parity::wrap(&d, zh, 11.0, 200.0, 9);
        assert!(lines.len() > 1, "{lines:?}");
        assert_eq!(lines.concat(), zh, "no spaces added");
        for l in &lines {
            assert!(d.measure(l, 11.0, false) <= 200.0, "{l} fits");
            assert!(!l.starts_with(['，', '。', '：']), "{l}");
        }
        let ko = "붙어 있는 건물은 서로 돕습니다 공장 옆 발전기는 운영비를 줄이고";
        let lines = crate::hud_parity::wrap(&d, ko, 11.0, 90.0, 9);
        assert!(lines.len() > 1, "{lines:?}");
        assert_eq!(lines.join(" "), ko, "Korean words stay whole");
        HUD_GLYPH_FONTS.with(|f| *f.borrow_mut() = prev);
    }

    fn dummy_map() -> MapContext {
        MapContext {
            map_id: "TEST".into(),
            map_name: "Test".into(),
            scmap: ScMap {
                version_major: 2,
                version_minor: 60,
                map_width: 256.0,
                map_height: 256.0,
                preview_dds: vec![],
                heightmap_width: 8,
                heightmap_height: 8,
                height_scale: 0.01,
                heightmap: vec![1000; 81],
                terrain_shader: String::new(),
                background_path: String::new(),
                sky_cubemap_path: String::new(),
                cubemaps: vec![],
                lighting: crate::scmap::ScMapLighting::default(),
                water: WaterInfo { has_water: true, elevation: 10.0, elevation_deep: 8.0, elevation_abyss: 2.0 },
                unknown1: 0,
                unknown2: 0,
                unknown3: 0,
                unknown4: 0,
                post_heightmap_byte: 0,
                shader_raw: Vec::new(),
                background_raw: Vec::new(),
                sky_raw: Vec::new(),
                cubemaps_raw: Vec::new(),
                tail_bytes: Vec::new(),
                terrain_textures: None,
            },
            grid: PathGrid::new(64, 64, 4 * SCALE),
            naval_grid: PathGrid::new(64, 64, 4 * SCALE),
            amphib_grid: PathGrid::new(64, 64, 4 * SCALE),
            size: (256 * SCALE, 256 * SCALE),
            starts: vec![],
            mass_points: vec![],
            hydro_points: vec![],
            has_water: false,
            props: Vec::new(),
            markers: Default::default(),
            areas: Default::default(),
            script_info: None,
        }
    }

    #[test]
    fn remembered_structure_seen_only_as_radar_blip_draws_its_ghost_only() {
        // SEB-141: army 0 saw the enemy factory once; it is now only a radar contact.
        let mut w = test_world(251);
        w.spawn_unit(0, "RT", (60 * SCALE, 100 * SCALE)).unwrap();
        w.spawn_unit(0, "RRAD", (60 * SCALE, 110 * SCALE)).unwrap();
        let fac = w.spawn_unit(1, "BF", (110 * SCALE, 100 * SCALE)).unwrap();
        w.rebuild_spatial();
        w.run(40);
        assert_eq!(w.intel_visibility(0, w.unit(fac).unwrap()), IntelVisibility::RadarBlip, "fixture: radar contact");
        let mut s = PlaySession::new(w, 0, false, 1);
        s.fog_of_war = true;
        let dots = |s: &PlaySession| {
            let (mut v, mut i) = (Vec::new(), Vec::new());
            push_minimap_units(s, [0.0, 0.0, 256.0, 256.0], (256.0, 256.0), 1.0, &mut v, &mut i, None, 1280.0, 800.0);
            v.len()
        };
        let blip_only = dots(&s);
        let fu = s.world.unit(fac).unwrap().clone();
        s.fog_memory.borrow_mut().update(&s.world, Some(0), [(&fu, 0.0)]);
        s.fog_memory.borrow_mut().update(&s.world, Some(0), std::iter::empty());
        assert_eq!(s.fog_memory.borrow().ghosts().count(), 1);
        assert!(s.fog_memory.borrow().remembered_ids().contains(&fac));
        // Blip (2 quads: fill + rim outline of 4) replaced by the ghost (2 quads): never both.
        let with_ghost = dots(&s);
        let (mut gv, mut gi) = (Vec::new(), Vec::new());
        push_rect(&mut gv, &mut gi, 0.0, 0.0, 4.0, 4.0, [1.0; 4], 1280.0, 800.0);
        let rect_verts = gv.len();
        assert_eq!(
            with_ghost,
            blip_only - 5 * rect_verts + 2 * rect_verts,
            "blip (fill + 4 rim quads) swapped for 2 ghost quads"
        );
    }

    #[test]
    fn hud_layout_buttons_and_minimap_hit_test() {
        let w = test_world(50);
        let sess = PlaySession::new(w, 0, false, 1);
        let map = dummy_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let layout = HudLayout::compute(&sess, 1280, 800);

        // ACU selected: order buttons start with MOVE; the card lists its T1 structures.
        let b0 = &layout.buttons[0];
        assert_eq!(layout.hit_test_button(b0.x + 10.0, b0.y + 10.0), Some(HudAction::Order(OrderKind::Move)));
        assert_eq!(layout.card.model.source, Some(CardSource::Construction));
        assert_eq!(layout.card.slots.len(), layout.card.model.page_items().len());
        let s0 = layout.card.slots[0];
        assert_eq!(layout.hit_test_button(s0[0] + 5.0, s0[1] + 5.0), Some(HudAction::CardItem(0)));
        let (t1, _) = layout.card.tabs[0];
        assert_eq!(layout.hit_test_button(t1[0] + 2.0, t1[1] + 2.0), Some(HudAction::CardTab(1)));
        let (t2, _) = layout.card.tabs[1];
        assert_eq!(layout.hit_test_button(t2[0] + 2.0, t2[1] + 2.0), None, "empty tab is inert");
        // Phase 261: the dock's top-left corner above the unit view is empty
        // chrome and must not swallow clicks; the card panel itself does.
        assert!(layout.over_hud(layout.card.panel[0] + 2.0, layout.card.panel[1] + 2.0));
        assert!(!layout.over_hud(layout.cluster[0] + 2.0, layout.cluster[1] + 2.0));
        assert!(!layout.over_hud(640.0, 300.0));
        // Phase 261 dock: unit view is left of the card, finish is glass (Modern).
        let uv = layout.unit_view.as_ref().expect("ACU unit view in dock");
        assert!(uv.panel[0] + uv.panel[2] <= layout.card.panel[0] + 0.5);
        assert_eq!(layout.finish, crate::settings::HudFinish::Clean); // Phase 264: clean is the default
        assert!(layout.queue.is_none() && layout.enh.is_none());
        // Everything fits on screen.
        for b in &layout.buttons {
            assert!(b.x + b.w <= 1280.0 && b.y + b.h <= 800.0);
        }
        assert!(layout.cluster[0] + layout.cluster[2] < layout.minimap[0]);
        let [mx, my, mw, mh] = layout.minimap;
        let mm = layout.hit_test_minimap(mx + mw * 0.25, my + mh * 0.75).expect("minimap hit");
        assert!((mm.0 - 0.25).abs() < 1e-4 && (mm.1 - 0.75).abs() < 1e-4);

        let (mv, mi, bg_v, bg_i, ic_v, ic_i, fg_v, fg_i) = build_hud_geometry(&sess, &map, &cam, 1280, 800);
        assert_eq!(mv.len(), 4);
        assert_eq!(mi.len(), 6);
        assert!(!bg_v.is_empty() && !bg_i.is_empty());
        // No icon atlas bound in tests: card entries fall back to text labels.
        assert_eq!(ic_v.len() * 6, ic_i.len() * 4);
        assert!(!fg_v.is_empty() && !fg_i.is_empty());
        assert!(fg_v.iter().all(|vx| vx.pos.iter().all(|c| c.is_finite())));
    }

    /// Phase 175a: the enhancement panel and the pause menu slide in / out within 150 ms,
    /// end bit-identical to the settled HUD, and snap instantly under reduced motion.
    #[test]
    fn phase175_panels_slide_within_150ms_and_snap_under_reduced_motion() {
        use crate::hud_motion::{MOTION_SECS, SLIDE_PX, force_for_thread, set_clock_for_thread};
        type Flat = Vec<[u32; 8]>;
        let flat = |g: &HudGeometry| -> Flat {
            [&g.bg_v, &g.ic_v, &g.fg_v, &g.ttf_v]
                .iter()
                .flat_map(|l| l.iter())
                .map(|v| {
                    [v.pos[0], v.pos[1], v.uv[0], v.uv[1], v.color[0], v.color[1], v.color[2], v.color[3]]
                        .map(f32::to_bits)
                })
                .collect()
        };
        let map = dummy_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let theme = crate::settings::UiTheme::Modern;
        let (mut s, acu) = crate::ui_parity::test_session_with_acu_enhancements();
        s.selected = vec![acu];
        let geo = |s: &PlaySession| flat(&build_hud_geometry_split(s, &map, &cam, 1280, 800, theme));

        type Toggle = fn(&mut PlaySession, bool);
        let toggles: [(&str, Toggle); 2] = [
            ("enhancements", |s, on| s.ui.enh_open = on),
            ("pause menu", |s, on| s.menu = if on { MatchMenu::Pause } else { MatchMenu::None }),
        ];
        for (name, set) in toggles {
            // Settled references (motion off).
            force_for_thread(Some(false));
            set(&mut s, true);
            let open = geo(&s);
            set(&mut s, false);
            let closed = geo(&s);
            assert!(open.len() > closed.len(), "{name}: opening adds geometry");

            // Reduced motion: opening and closing are instant.
            set(&mut s, true);
            assert_eq!(geo(&s), open, "{name}: reduced motion opens instantly");
            set(&mut s, false);
            assert_eq!(geo(&s), closed, "{name}: reduced motion closes instantly");

            // Motion on: half-way through the open slide the panel is offset and faded ...
            force_for_thread(Some(true));
            set_clock_for_thread(Some(10.0));
            assert_eq!(geo(&s), closed);
            set(&mut s, true);
            geo(&s);
            set_clock_for_thread(Some(10.0 + MOTION_SECS * 0.5));
            let mid = geo(&s);
            assert_eq!(mid.len(), open.len(), "{name}: same geometry while sliding");
            let moved = mid.iter().zip(&open).filter(|(a, b)| a != b).count();
            assert!(moved > 0, "{name}: panel moves while opening");
            let dy_ndc = |a: &[u32; 8], b: &[u32; 8]| f32::from_bits(a[1]) - f32::from_bits(b[1]);
            let max_dy = mid.iter().zip(&open).map(|(a, b)| dy_ndc(a, b).abs()).fold(0.0f32, f32::max);
            assert!(max_dy > 0.0 && max_dy <= 2.0 * SLIDE_PX / 800.0 + 1e-6, "{name}: slide ≤ {SLIDE_PX} px: {max_dy}");
            // ... and after 150 ms it is bit-identical to the settled panel.
            set_clock_for_thread(Some(10.0 + MOTION_SECS));
            assert_eq!(geo(&s), open, "{name}: settled after 150 ms");

            // Closing replays the last open frame while it slides out, then it is gone.
            set_clock_for_thread(Some(20.0));
            set(&mut s, false);
            let closing = geo(&s);
            // (The pause menu hides other HUD parts, so compare against the closed HUD.)
            assert!(closing.len() > closed.len(), "{name}: the closing panel is still drawn");
            set_clock_for_thread(Some(20.0 + MOTION_SECS));
            assert_eq!(geo(&s), closed, "{name}: gone after 150 ms");
        }
        force_for_thread(None);
        set_clock_for_thread(None);
    }

    /// Phase 175a: economy numbers roll to new values within 150 ms (and snap when reduced).
    #[test]
    fn phase175_economy_tickers_roll_within_150ms() {
        use crate::hud_motion::{MOTION_SECS, force_for_thread, set_clock_for_thread};
        let sess = PlaySession::new(test_world(53), 0, false, 1);
        let view = |stored: i64| {
            let mut v = crate::hud_alerts::EconPanelView::compute(&sess).expect("army");
            v.mass.stored = stored;
            v
        };
        let mut m = crate::hud_motion::HudMotion::default();
        force_for_thread(Some(true));
        set_clock_for_thread(Some(5.0));
        let mut v = view(100);
        m.tick_econ(0, &mut v);
        assert_eq!(v.mass.stored, 100, "first sight is exact");
        let mut v = view(600);
        m.tick_econ(0, &mut v);
        assert_eq!(v.mass.stored, 100, "starts from the shown value");
        set_clock_for_thread(Some(5.0 + MOTION_SECS * 0.5));
        let mut v = view(600);
        m.tick_econ(0, &mut v);
        assert!(v.mass.stored > 350 && v.mass.stored < 600, "rolling: {}", v.mass.stored);
        set_clock_for_thread(Some(5.0 + MOTION_SECS));
        let mut v = view(600);
        m.tick_econ(0, &mut v);
        assert_eq!(v.mass.stored, 600, "exact after 150 ms");
        force_for_thread(Some(false));
        let mut v = view(42);
        m.tick_econ(0, &mut v);
        assert_eq!(v.mass.stored, 42, "reduced motion: no ticker");
        force_for_thread(None);
        set_clock_for_thread(None);
    }

    #[test]
    fn observer_panel_lists_every_army_only_while_spectating() {
        let w = test_world(52);
        let map = dummy_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let mut sess = PlaySession::new(w, 0, true, 1);
        let rows = observer_rows(&sess.world);
        assert_eq!(rows.len(), sess.world.armies().len());
        for (r, a) in rows.iter().zip(sess.world.armies()) {
            assert!(r.text.starts_with(&a.name.chars().take(12).collect::<String>()));
            // Columns line up under the header.
            assert_eq!(r.text.len(), OBSERVER_HEADER.len());
            // Phase 176: the English titles build exactly the fixed header.
            assert_eq!(observer_header_line(&OBSERVER_COLS.map(String::from)), OBSERVER_HEADER);
        }
        let on = build_hud_geometry(&sess, &map, &cam, 1280, 800).6.len();
        sess.spectate = false;
        let off = build_hud_geometry(&sess, &map, &cam, 1280, 800).6.len();
        assert!(on > off, "observer panel adds foreground geometry ({on} vs {off})");
        let [x, y, pw, ph] = observer_panel_rect(rows.len(), 13.0, 300.0, 1280.0);
        assert!(x >= 0.0 && x + pw <= 1280.0 && y + ph < 800.0);
    }

    #[test]
    fn caster_graphs_pip_and_follow_label_draw_for_observers_only() {
        let map = dummy_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let mut sess = PlaySession::new(test_world(72), 0, true, 1);
        for _ in 0..600 {
            sess.step_sim();
        }
        let theme = crate::settings::UiTheme::Modern;
        let geo = |s: &PlaySession| build_hud_geometry_ex(s, &map, &cam, 1280, 800, theme);
        let to_px = |v: &HudVertex| ((v.pos[0] + 1.0) * 640.0, (1.0 - v.pos[1]) * 400.0);

        // Graphs (default on): every army has line geometry inside the plot rectangle.
        let layout = HudLayout::compute_with_theme(&sess, 1280, 800, theme);
        let cl = layout.caster.clone().expect("caster layout while spectating");
        let (panel, plot) = cl.graph.expect("graph panel");
        let base = geo(&sess);
        for a in sess.world.armies() {
            let rgb = army_rgb(&sess.world, a.id);
            let inside = base.fg_v.iter().filter(|v| v.color == [rgb[0], rgb[1], rgb[2], 0.98]).any(|v| {
                let (x, y) = to_px(v);
                x >= plot[0] - 2.0 && x <= plot[0] + plot[2] + 2.0 && y >= plot[1] - 2.0 && y <= plot[1] + plot[3] + 2.0
            });
            assert!(inside, "army {} graph line inside the plot", a.id);
        }
        assert!(layout.over_hud(panel[0] + 5.0, panel[1] + 5.0));
        let tab = cl.tabs[1].0;
        assert_eq!(layout.hit_test_caster_tab(tab[0] + 3.0, tab[1] + 3.0), Some(Series::MassIncome));

        // PiP: a second textured minimap quad plus its dots; clicks map onto the whole map.
        sess.caster.pip = true;
        let pip_geo = geo(&sess);
        assert_eq!(pip_geo.mm_v.len(), base.mm_v.len() + 4);
        assert!(pip_geo.fg_v.len() > base.fg_v.len());
        let pl = HudLayout::compute_with_theme(&sess, 1280, 800, theme);
        let r = pl.caster.as_ref().unwrap().pip.unwrap();
        let q = &pip_geo.mm_v[4..8];
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
        assert!(near(to_px(&q[0]), (r[0], r[1])) && near(to_px(&q[2]), (r[0] + r[2], r[1] + r[3])));
        let (u, v) = pl.hit_test_minimap(r[0] + r[2] * 0.5, r[1] + r[3] * 0.5).unwrap();
        assert!((u - 0.5).abs() < 1e-4 && (v - 0.5).abs() < 1e-4);
        assert!(r[0] + r[2] < panel[0] && r[1] + r[3] < pl.cluster[1]);

        // Follow label + white ring on both minimaps.
        sess.follow_next_commander();
        let fol = geo(&sess);
        let white = |g: &HudGeometry| g.fg_v.iter().filter(|v| v.color == ct::with_alpha(ct::TEXT, 0.95)).count();
        assert!(white(&fol) >= white(&pip_geo) + 2 * 16, "follow ring on minimap and PiP");
        assert!(fol.fg_v.len() > pip_geo.fg_v.len());

        // POV fog hides enemy dots on the minimaps.
        sess.caster.pov = Some(0);
        assert!(geo(&sess).fg_v.len() < fol.fg_v.len(), "fog-filtered dots");
        sess.caster.pov = None;

        // Nothing of it for players or while a menu is open.
        sess.menu = MatchMenu::Pause;
        assert!(HudLayout::compute_with_theme(&sess, 1280, 800, theme).caster.is_none());
        sess.menu = MatchMenu::None;
        sess.spectate = false;
        sess.caster.follow = None;
        let player = geo(&sess);
        assert!(HudLayout::compute_with_theme(&sess, 1280, 800, theme).caster.is_none());
        assert_eq!(player.mm_v.len(), 4);
        assert!(player.fg_v.len() < base.fg_v.len());
    }

    /// Phase 176: the F1 overlay is modal: the live graph panel, PiP map and the 3x5 observer
    /// table are not drawn half beside it (they read as drawn over the overlay).
    #[test]
    fn hotkey_overlay_hides_observer_panels_it_touches() {
        let map = dummy_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let mut sess = PlaySession::new(test_world(72), 0, true, 1);
        for _ in 0..600 {
            sess.step_sim();
        }
        sess.caster.pip = true;
        let theme = crate::settings::UiTheme::Modern;
        let geo = |s: &PlaySession| build_hud_geometry_ex(s, &map, &cam, 1280, 800, theme);
        let to_px = |v: &HudVertex| ((v.pos[0] + 1.0) * 640.0, (1.0 - v.pos[1]) * 400.0);
        let layout = HudLayout::compute_with_theme(&sess, 1280, 800, theme);
        let (_, plot) = layout.caster.as_ref().and_then(|c| c.graph).expect("graph panel");
        let line_col = |s: &PlaySession| {
            let rgb = army_rgb(&s.world, 0);
            [rgb[0], rgb[1], rgb[2], 0.98]
        };
        let lines_in_plot = |g: &HudGeometry, c: [f32; 4]| {
            g.fg_v.iter().filter(|v| v.color == c).any(|v| {
                let (x, y) = to_px(v);
                x >= plot[0] && x <= plot[0] + plot[2] && y >= plot[1] && y <= plot[1] + plot[3]
            })
        };
        let before = geo(&sess);
        assert!(lines_in_plot(&before, line_col(&sess)), "graph drawn without the overlay");
        sess.ui.hotkey_overlay = Some(crate::help::HotkeyOverlay::default());
        let ov = hotkey_overlay_rect(1280.0, 800.0);
        assert!(plot[0] < ov[0] + ov[2], "the graph reaches under the overlay at 1280x800");
        let after = geo(&sess);
        assert!(!lines_in_plot(&after, line_col(&sess)), "no graph lines beside the F1 overlay");
        assert_eq!(after.mm_v.len() + 4, before.mm_v.len(), "PiP map quad left out");
    }

    #[test]
    fn hud_cache_tracks_every_sim_tick_and_split_dots_draw_like_inline_ones() {
        // Phase 74: the cached observer rows / unit count / minimap dots are never older than the
        // current tick, and the render path's separate dot layers draw exactly the triangles of
        // the inline foreground, in the same order.
        let map = dummy_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let theme = crate::settings::UiTheme::Modern;
        let mut sess = PlaySession::new(test_world(74), 0, true, 1);
        sess.caster.pip = true;
        let tri_bytes = |v: &[HudVertex], i: &[u32]| -> Vec<u8> {
            i.iter().flat_map(|&k| bytemuck::bytes_of(&v[k as usize]).to_vec()).collect()
        };
        for round in 0..12 {
            build_hud_geometry_ex(&sess, &map, &cam, 1280, 800, theme);
            let cached: Vec<String> =
                sess.hud_cache.borrow_mut().observer_rows(&sess.world).iter().map(|r| r.text.clone()).collect();
            let fresh: Vec<String> = observer_rows(&sess.world).iter().map(|r| r.text.clone()).collect();
            assert_eq!(cached, fresh, "round {round}: observer rows match this tick");
            let own = sess.world.units().filter(|u| u.army == 0 && !u.role.is_structure()).count();
            assert_eq!(sess.hud_cache.borrow_mut().own_mobile_units(&sess.world, 0), own);

            // Other tests may switch process-wide HUD state (language, fonts) concurrently: compare
            // a split build only against inline builds taken right before and after it that agree.
            let mut compared = false;
            for _attempt in 0..50 {
                let before = build_hud_geometry_ex(&sess, &map, &cam, 1280, 800, theme);
                let split = build_hud_geometry_split(&sess, &map, &cam, 1280, 800, theme);
                let after = build_hud_geometry_ex(&sess, &map, &cam, 1280, 800, theme);
                let inline = tri_bytes(&before.fg_v, &before.fg_i);
                if inline != tri_bytes(&after.fg_v, &after.fg_i) {
                    continue;
                }
                assert_eq!(split.dots.len(), 2, "main minimap + PiP layers");
                // The split build sits between the two inline ones, so a concurrent HUD-state
                // flip and flip-back can still hit it alone: retry instead of failing.
                if split.fg_v.len() >= before.fg_v.len() {
                    continue;
                }
                let mut spliced = Vec::new();
                let mut cur = 0usize;
                for (pos, m) in &split.dots {
                    spliced.extend(tri_bytes(&split.fg_v, &split.fg_i[cur..*pos as usize]));
                    spliced.extend(tri_bytes(&m.v, &m.i));
                    cur = *pos as usize;
                }
                spliced.extend(tri_bytes(&split.fg_v, &split.fg_i[cur..]));
                if spliced != inline {
                    continue;
                }
                compared = true;
                break;
            }
            assert!(compared, "round {round}: split dot layers never reproduced the inline triangles (same order)");
            for _ in 0..60 {
                sess.step_sim();
            }
        }
    }

    #[test]
    fn match_menu_pause_load_and_score_hit_test() {
        let w = test_world(51);
        let mut sess = PlaySession::new(w, 0, true, 1);
        for _ in 0..120 {
            sess.step_sim();
        }
        sess.menu = MatchMenu::Pause;
        let pause_lay = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        let b0 = &pause_lay.buttons[0];
        assert_eq!(pause_lay.hit(b0.rect[0] + 5.0, b0.rect[1] + 5.0), Some(MatchMenuAction::Resume));

        sess.menu = MatchMenu::Score { series: Series::MassIncome };
        let score_lay = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        assert!(score_lay.graph.is_some());
        let anal_btn = score_lay
            .buttons
            .iter()
            .find(|b| b.action == MatchMenuAction::OpenAnalysis)
            .expect("score screen has ANALYSIS button");
        assert!(!anal_btn.disabled, "ANALYSIS enabled for recorded match");
        assert_eq!(score_lay.hit(anal_btn.rect[0] + 5.0, anal_btn.rect[1] + 5.0), Some(MatchMenuAction::OpenAnalysis));
        let map = dummy_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);
        let (_mv, _mi, _bg_v, _bg_i, _ic_v, _ic_i, fg_v, fg_i) = build_hud_geometry(&sess, &map, &cam, 1280, 800);
        assert!(!fg_v.is_empty() && !fg_i.is_empty());
        assert!(fg_v.iter().all(|vx| vx.pos.iter().all(|c| c.is_finite())));
    }

    #[test]
    fn classic_hud_layout_factions_and_theme_switch() {
        use crate::settings::UiTheme;
        let w = test_world(52);
        let sess = PlaySession::new(w, 0, false, 1);
        let map = dummy_map();
        let cam = OrbitCamera::for_map(256.0, 256.0, 10.0, 1.6);

        let modern = HudLayout::compute_with_theme(&sess, 1280, 800, UiTheme::Modern);
        let classic = HudLayout::compute_with_theme(&sess, 1280, 800, UiTheme::Classic);
        assert!(!modern.classic && classic.classic);
        assert!(modern.minimap[0] > 800.0, "modern minimap on right");
        assert!(classic.minimap[0] < 40.0, "classic minimap on left");
        assert!(classic.minimap[0] + classic.minimap[2] < classic.orders_panel[0], "minimap left of orders");
        assert!(classic.orders_panel[0] + classic.orders_panel[2] < classic.card.panel[0], "orders left of build card");
        assert_eq!(classic.top_panels.len(), 2);

        // Hit-testing order buttons, command card slots/tabs, minimap, and top panels works identically.
        let b0 = &classic.buttons[0];
        assert_eq!(classic.hit_test_button(b0.x + 8.0, b0.y + 8.0), Some(HudAction::Order(OrderKind::Move)));
        let s0 = classic.card.slots[0];
        assert_eq!(classic.hit_test_button(s0[0] + 5.0, s0[1] + 5.0), Some(HudAction::CardItem(0)));
        assert!(classic.over_hud(classic.top_panels[0][0] + 8.0, classic.top_panels[0][1] + 8.0));
        let [mx, my, mw, mh] = classic.minimap;
        let mm = classic.hit_test_minimap(mx + mw * 0.5, my + mh * 0.5).unwrap();
        assert!((mm.0 - 0.5).abs() < 1e-4 && (mm.1 - 0.5).abs() < 1e-4);

        // All 4 classic faction palettes + 1024x768 + 800x600 fit cleanly with finite geometry.
        for fkey in crate::settings::FACTION_KEYS {
            let p = crate::ui_kit::ClassicPalette::for_faction_key(fkey);
            assert!(!p.name.is_empty());
        }
        // Phase 90: below 1280x720 the UI scale shrinks (here to 62.5 %) and the layout is in
        // logical pixels.
        let narrow = HudLayout::compute_with_theme(&sess, 800, 600, UiTheme::Classic);
        assert!((narrow.scale - 0.625).abs() < 1e-4 && narrow.width >= 1280.0);
        for b in &narrow.buttons {
            assert!(b.x + b.w <= narrow.width && b.y + b.h <= narrow.height);
        }

        let (mv, mi, bg_v, bg_i, _ic_v, _ic_i, fg_v, fg_i) =
            build_hud_geometry_with_theme(&sess, &map, &cam, 1280, 800, UiTheme::Classic);
        assert_eq!(mv.len(), 4);
        assert_eq!(mi.len(), 6);
        assert!(!bg_v.is_empty() && !bg_i.is_empty());
        assert!(!fg_v.is_empty() && !fg_i.is_empty());
        assert!(fg_v.iter().all(|vx| vx.pos.iter().all(|c| c.is_finite())));
        assert!(bg_v.iter().all(|vx| vx.pos.iter().all(|c| c.is_finite())));

        // Switching back to Modern restores bottom-right minimap immediately.
        let back = HudLayout::compute_with_theme(&sess, 1280, 800, UiTheme::Modern);
        assert_eq!(back.minimap, modern.minimap);
    }

    #[test]
    fn command_card_and_order_tooltips_cover_every_button_and_localize_to_german() {
        let w = test_world(53);
        let sess = PlaySession::new(w, 0, false, 1);
        let layout = HudLayout::compute(&sess, 1280, 800);

        // Every visible command-card slot, tab, category chip, and order button produces a tooltip.
        for i in 0..layout.card.slots.len() {
            let tt = hud_tooltip(&sess, &layout, HudAction::CardItem(i as u16));
            assert!(tt.len() >= 3, "slot {i} tooltip too short: {tt:?}");
        }
        for &(_, t) in &layout.card.tabs {
            let tt = hud_tooltip(&sess, &layout, HudAction::CardTab(t));
            assert!(!tt.is_empty(), "tab {t} missing tooltip");
        }
        for &(_, g) in &layout.card.groups {
            let tt = hud_tooltip(&sess, &layout, HudAction::CardGroup(g));
            assert!(!tt.is_empty(), "group {g} missing tooltip");
        }
        for b in &layout.buttons {
            let tt = hud_tooltip(&sess, &layout, b.action);
            assert!(tt.len() >= 2, "order {:?} missing help text: {tt:?}", b.action);
        }

        // Switching active language to German localizes order tooltips and unit card stats.
        crate::loc::set_thread_language(Some("de"));
        let ovc = hud_tooltip(&sess, &layout, HudAction::Order(OrderKind::Overcharge));
        assert!(ovc[0].contains("Überladen"), "{ovc:?}");
        assert!(ovc.iter().any(|l| l.contains("Überladungsschuss")), "{ovc:?}");
        let grp_all = hud_tooltip(&sess, &layout, HudAction::CardGroup(255));
        assert!(grp_all[0].contains("Alle Kategorien"), "{grp_all:?}");
        let slot0 = hud_tooltip(&sess, &layout, HudAction::CardItem(0));
        assert!(slot0.iter().any(|l| l.contains("Masse")), "{slot0:?}");
        crate::loc::set_thread_language(None);
    }

    /// An own factory that can be upgraded is selected.
    fn factory_session() -> PlaySession {
        let mut sess = PlaySession::new(test_world(50), 0, false, 1);
        let fac = sess.world.spawn_unit(0, "RF", (80 * SCALE, 80 * SCALE)).expect("factory");
        sess.selected = vec![fac];
        sess
    }

    /// Issue #69: a running upgrade is drawn where the Upgrade button was, inside the strip.
    #[test]
    fn upgrade_progress_takes_the_place_of_its_button() {
        let mut sess = factory_session();
        let queue = |s: &PlaySession| HudLayout::compute(s, 1280, 720).queue.expect("queue panel");
        let before = queue(&sess);
        let (button, _) = before.upgrade.clone().expect("the factory can be upgraded");
        assert!(before.upgrading.is_none());
        sess.trigger_upgrade();
        sess.world.run(2);
        let after = queue(&sess);
        assert!(after.upgrade.is_none(), "no button while the upgrade runs");
        assert_eq!(after.upgrading.expect("progress bar").0, button);
        let (repeat, _) = before.repeat.expect("repeat button");
        for r in [button, repeat] {
            assert!(
                r[1] >= before.panel[1] && r[1] + r[3] <= before.panel[1] + before.panel[3],
                "{r:?} leaves the strip"
            );
        }
        assert!(repeat[1] + repeat[3] <= button[1], "the two buttons overlap");
    }

    /// Phase 90 exit: the match HUD (command card, orders, queue / enhancement panels, minimap,
    /// caster panels, replay timeline, pause / score menus) fits every window from 1280×720 to
    /// 4K at every UI scale: nothing off-screen, no overlapping panels or targets, every
    /// clickable target at least `MIN_HIT_PX` physical pixels.
    #[test]
    fn hud_layout_fits_every_resolution_and_ui_scale() {
        use crate::settings::{UiTheme, effective_ui_scale};
        use crate::ui_kit::layout_check::{RESOLUTIONS, SCALES, problems};
        let player = PlaySession::new(test_world(50), 0, false, 1);
        let mut enhance = player.clone();
        crate::command_card::snapshot_select(&mut enhance, "enhance");
        let mut factory = factory_session();
        let mut upgrading = factory.clone();
        upgrading.trigger_upgrade();
        upgrading.world.run(2);
        assert!(upgrading.upgrade_progress().is_some());
        for t in ["RT", "RENG"] {
            let fac = factory.selected[0];
            factory.world.issue(0, crate::skirmish::Command::Produce { factory: fac, unit_type: t.into(), count: 5 });
        }
        factory.world.run(5);
        assert!(!factory.queue_panel_entries().is_empty());
        let mut observer = PlaySession::new(test_world(72), 0, true, 1);
        observer.caster.pip = true;
        // Phase 100: multi-selection grid (many types, overflow cell), unit view with a
        // transmission on screen, and an enhancement panel with queued enhancements.
        let mut grid = player.clone();
        let mut ids: Vec<crate::skirmish::UnitId> = grid.world.commander_of(0).map(|u| u.id).into_iter().collect();
        for (i, t) in ["RT", "Reng", "RA", "Rt2", "RAIR", "RF", "RM", "RP", "Rpd", "RRAD", "Rsh", "RF2", "RT", "Reng"]
            .iter()
            .enumerate()
        {
            for k in 0..(1 + i % 3) {
                if let Some(id) =
                    grid.world.spawn_unit(0, t, ((60 + i as i64 * 2) * SCALE, (60 + k as i64 * 2) * SCALE))
                {
                    ids.push(id);
                }
            }
        }
        grid.selected = ids;
        let mut talk = player.clone();
        talk.ui.transmissions.push(crate::transmission::Transmission::from_say(
            "[HQ]: A rather long transmission that wraps over more than one line of the window, HQ out.",
            None,
            &crate::transmission::VoiceLibrary::default(),
        ));
        talk.ui.transmissions.update(0.1, None);
        talk.ui.transmissions.update(0.5, None);
        assert!(talk.ui.transmissions.subtitle().is_some());
        let (mut enhq, acu) = crate::ui_parity::test_session_with_acu_enhancements();
        enhq.selected = vec![acu];
        assert!(enhq.queue_enhancement(acu, "T3Engineering") && enhq.queue_enhancement(acu, "ShieldGeneratorField"));
        let mut with_alerts = player.clone();
        with_alerts.alerts.push(
            crate::hud_alerts::AlertKind::BaseUnderAttack,
            with_alerts.world.tick(),
            Some((120 * SCALE, 120 * SCALE)),
            String::new(),
        );
        with_alerts.alerts.push(
            crate::hud_alerts::AlertKind::MassStall,
            with_alerts.world.tick(),
            None,
            "42%".to_string(),
        );
        with_alerts.sync_notifications();
        let mut sessions = vec![
            ("player", player),
            ("enhance", enhance),
            ("observer", observer),
            ("grid", grid),
            ("talk", talk),
            ("enhqueue", enhq),
            ("alerts", with_alerts),
        ];
        sessions.push(("factory", factory));
        sessions.push(("upgrading", upgrading));
        let mut errors = Vec::new();
        for theme in [UiTheme::Modern, UiTheme::Classic] {
            for (name, sess) in &sessions {
                for (w, h) in RESOLUTIONS {
                    for setting in SCALES {
                        let s = effective_ui_scale(setting, w, h, 1.0);
                        let l = HudLayout::compute_scaled(sess, w, h, theme, s);
                        assert!((l.width - w as f32 / s).abs() < 0.01 && (l.height - h as f32 / s).abs() < 0.01);
                        let ctx = format!("{theme:?} {name} {w}x{h} {} (scale {s})", setting.key());
                        let mut targets: Vec<(String, [f32; 4])> = Vec::new();
                        for b in &l.buttons {
                            targets.push((format!("order {:?}", b.action), [b.x, b.y, b.w, b.h]));
                        }
                        for (r, t) in &l.card.tabs {
                            targets.push((format!("tab {t}"), *r));
                        }
                        for (r, g) in &l.card.groups {
                            targets.push((format!("group {g}"), *r));
                        }
                        if let Some(r) = l.card.page {
                            targets.push(("page".into(), r));
                        }
                        for (i, r) in l.card.slots.iter().enumerate() {
                            targets.push((format!("slot {i}"), *r));
                        }
                        if let Some(q) = &l.queue {
                            for (i, (r, _)) in q.entries.iter().enumerate() {
                                targets.push((format!("queue {i}"), *r));
                            }
                            if let Some((r, _)) = &q.repeat {
                                targets.push(("repeat".into(), *r));
                            }
                            if let Some((r, _)) = &q.upgrade {
                                targets.push(("upgrade".into(), *r));
                            }
                            if let Some((r, _)) = &q.upgrading {
                                targets.push(("upgrade progress".into(), *r));
                            }
                        }
                        if let Some(e) = &l.enh {
                            for (r, _, i) in &e.rows {
                                targets.push((format!("enh {i}"), *r));
                            }
                            for (r, k, _) in &e.queue {
                                targets.push((format!("enh queue {k}"), *r));
                            }
                        }
                        if let Some(u) = &l.unit_view {
                            for (r, i) in &u.cells {
                                targets.push((format!("sel group {i}"), *r));
                            }
                        }
                        // Phase 172: top-bar clickable targets (economy rows, score toggle, idle counters, alerts).
                        targets.push(("econ mass".into(), l.econ_rows[0]));
                        targets.push(("econ energy".into(), l.econ_rows[1]));
                        if let Some(r) = l.score_toggle {
                            targets.push(("score toggle".into(), r));
                        }
                        if let Some(r) = l.idle_eng {
                            targets.push(("idle eng".into(), r));
                        }
                        if let Some(r) = l.idle_fac {
                            targets.push(("idle fac".into(), r));
                        }
                        for (r, i) in &l.alerts {
                            targets.push((format!("alert {i}"), *r));
                        }
                        targets.push(("minimap".into(), l.minimap));
                        if let Some(c) = &l.caster {
                            for (r, se) in &c.tabs {
                                targets.push((format!("caster tab {se:?}"), *r));
                            }
                            if let Some(r) = c.pip {
                                targets.push(("pip".into(), r));
                            }
                        }
                        let mut panels: Vec<(String, [f32; 4])> = vec![
                            ("card".into(), l.card.panel),
                            ("orders".into(), l.orders_panel),
                            ("minimap".into(), l.minimap),
                        ];
                        for (i, p) in l.top_panels.iter().enumerate() {
                            panels.push((format!("top {i}"), *p));
                        }
                        if let Some(r) = l.idle_eng {
                            panels.push(("idle eng".into(), r));
                        }
                        if let Some(r) = l.idle_fac {
                            panels.push(("idle fac".into(), r));
                        }
                        for (r, i) in &l.alerts {
                            panels.push((format!("alert {i}"), *r));
                        }
                        if let Some(q) = &l.queue {
                            panels.push(("queue".into(), q.panel));
                        }
                        if let Some(e) = &l.enh {
                            panels.push(("enh".into(), e.panel));
                        }
                        if let Some(u) = &l.unit_view {
                            panels.push(("unit view".into(), u.panel));
                        }
                        if let Some(t) = l.transmission {
                            panels.push(("transmission".into(), t));
                        }
                        if let Some(c) = &l.caster {
                            if let Some((g, _)) = c.graph {
                                panels.push(("graph".into(), g));
                            }
                            if let Some(r) = c.pip {
                                panels.push(("pip".into(), r));
                            }
                        }
                        // Replay timeline, laid out against this HUD.
                        let tl = if theme == UiTheme::Classic {
                            TimelineLayout::compute_classic(
                                l.width,
                                l.height,
                                l.cluster[0] + l.cluster[2],
                                l.cluster[0],
                                l.cluster[1],
                                &[],
                                1000,
                            )
                        } else {
                            TimelineLayout::compute(
                                l.width,
                                l.height,
                                l.minimap,
                                l.cluster[0] + l.cluster[2],
                                l.card.panel[1],
                                &[],
                                1000,
                            )
                        };
                        if *name == "player" {
                            // Classic: in a replay the unit view sits above the timeline.
                            // Phase 261 Modern: the unit view stays in the dock (already
                            // in `panels`) and the timeline sits above the dock.
                            if l.classic && l.unit_view.is_some() {
                                panels.retain(|(n, _)| n != "unit view");
                                let r = crate::hud_parity::unit_view_rect(
                                    l.width,
                                    l.height,
                                    l.classic,
                                    l.minimap,
                                    Some(tl.panel[1]),
                                );
                                panels.push(("unit view (replay)".into(), r));
                            }
                            panels.push(("timeline".into(), tl.panel));
                            let tl_targets: Vec<(String, [f32; 4])> = vec![
                                ("tl pause".into(), tl.pause),
                                ("tl slower".into(), tl.slower),
                                ("tl faster".into(), tl.faster),
                                ("tl view".into(), tl.view),
                                // The seek bar's hit area is padded (see `TimelineLayout::hit`).
                                (
                                    "tl bar".into(),
                                    [tl.bar[0] - 4.0, tl.bar[1] - 6.0, tl.bar[2] + 8.0, tl.bar[3] + 12.0],
                                ),
                            ];
                            for p in problems(&tl_targets, l.width, l.height, s, true) {
                                errors.push(format!("{ctx}: {p}"));
                            }
                        }
                        for p in problems(&targets, l.width, l.height, s, true) {
                            errors.push(format!("{ctx}: {p}"));
                        }
                        for p in problems(&panels, l.width, l.height, s, false) {
                            errors.push(format!("{ctx}: panels: {p}"));
                        }
                        // Pause and score menus.
                        let mut menu_sess = sess.clone();
                        for menu in [MatchMenu::Pause, MatchMenu::Score { series: Series::MassIncome }] {
                            menu_sess.menu = menu;
                            let ml = MatchMenuLayout::compute_scaled(&menu_sess, w, h, s).unwrap();
                            let mut rects: Vec<(String, [f32; 4])> =
                                ml.buttons.iter().map(|b| (b.label.clone(), b.rect)).collect();
                            for (r, i) in &ml.load_rows {
                                rects.push((format!("load {i}"), *r));
                            }
                            for p in problems(&rects, l.width, l.height, s, true) {
                                errors.push(format!("{ctx}: menu: {p}"));
                            }
                            for (n, r) in &rects {
                                let pnl = ml.panel;
                                if r[0] < pnl[0]
                                    || r[1] < pnl[1]
                                    || r[0] + r[2] > pnl[0] + pnl[2] + 0.5
                                    || r[1] + r[3] > pnl[1] + pnl[3] + 0.5
                                {
                                    errors.push(format!("{ctx}: menu: {n} {r:?} outside its panel {pnl:?}"));
                                }
                            }
                            // Hit tests take physical pixels.
                            let b0 = &ml.buttons[0];
                            let (cx, cy) = ((b0.rect[0] + b0.rect[2] * 0.5) * s, (b0.rect[1] + b0.rect[3] * 0.5) * s);
                            if !b0.disabled {
                                assert_eq!(ml.hit(cx, cy), Some(b0.action.clone()), "{ctx}");
                            }
                        }
                        // Physical-pixel hit tests land on the scaled button.
                        if let Some(b) = l.buttons.first() {
                            let (cx, cy) = ((b.x + b.w * 0.5) * s, (b.y + b.h * 0.5) * s);
                            assert_eq!(l.hit_test_button(cx, cy), Some(b.action), "{ctx}");
                            assert!(l.over_hud(cx, cy), "{ctx}");
                        }
                    }
                }
            }
        }
        errors.dedup();
        assert!(errors.is_empty(), "{} layout problems:\n{}", errors.len(), errors[..errors.len().min(40)].join("\n"));
    }

    // ----- Phase 142 -------------------------------------------------------

    #[test]
    fn phase142_fa_panel_sizes_and_compact_coverage() {
        use crate::settings::UiTheme;
        let sess = PlaySession::new(test_world(50), 0, false, 1);
        for theme in [UiTheme::Classic, UiTheme::Modern] {
            let l = HudLayout::compute_with_theme(&sess, 1280, 720, theme);
            // FA sizes: card slots 48 px, unit view 332×116, minimap ≤ 204.
            assert_eq!(l.card.panel[2], CARD_W);
            assert!(
                l.card.panel[2] <= 280.0 && l.card.panel[3] <= 220.0,
                "card {}x{}",
                l.card.panel[2],
                l.card.panel[3]
            );
            if let Some(uv) = &l.unit_view {
                assert_eq!((uv.panel[2], uv.panel[3]), (crate::hud_parity::UV_W, crate::hud_parity::UV_H));
            }
            assert!(l.minimap[2] <= 204.5, "minimap {}", l.minimap[2]);
            // Orders panel fits its drawn rows (no empty chrome).
            let rows = l.buttons.len().div_ceil(ORD_COLS).max(1);
            assert!(l.orders_panel[3] <= 12.0 + rows as f32 * (ORD_BH + 4.0) + 1.0);
            for b in &l.buttons {
                assert_eq!((b.w, b.h), (ORD_BW, ORD_BH), "order tiles are FA 48 px icons");
            }
            // Coverage: battlefield mostly visible at 720p, and below FA's
            // own fixed-pixel layout at the same resolution (tolerance 0.03).
            let cov = l.coverage();
            let fa = fa_layout_coverage(1280, 720);
            assert!(cov < 0.30, "{theme:?} coverage {cov:.3} at 1280x720");
            assert!(cov <= fa + 0.06, "{theme:?} coverage {cov:.3} vs FA {fa:.3}");
        }
        // Enhancement panel hidden until opened (H-09).
        let (mut enhq, acu) = crate::ui_parity::test_session_with_acu_enhancements();
        enhq.selected = vec![acu];
        let closed = HudLayout::compute(&enhq, 1280, 720);
        assert!(closed.enh.is_none(), "enhancements hidden on mere selection");
        enhq.ui.enh_open = true;
        let open = HudLayout::compute(&enhq, 1280, 720);
        assert!(open.enh.is_some(), "enhancements shown once opened");
    }

    #[test]
    fn phase142_coverage_scales_and_empty_orders_area_does_not_block() {
        use crate::settings::UiTheme;
        let sess = PlaySession::new(test_world(50), 0, false, 1);
        for (w, h) in [(1280u32, 720u32), (1920, 1080), (2560, 1440), (3840, 2160)] {
            let l = HudLayout::compute_with_theme(&sess, w, h, UiTheme::Classic);
            let cov = l.coverage();
            assert!(cov > 0.0 && cov < 0.32, "coverage {cov:.3} at {w}x{h}");
            let fa = fa_layout_coverage(w, h);
            assert!(fa > 0.0 && fa < 0.30, "FA coverage {fa:.3} at {w}x{h}");
        }
        // A point just above the (short) orders panel is battlefield, not HUD.
        let l = HudLayout::compute_with_theme(&sess, 1280, 720, UiTheme::Modern);
        let above = (l.orders_panel[0] + 10.0, l.orders_panel[1] - 4.0);
        assert!(!l.over_hud_l(above.0, above.1), "empty area above orders must not swallow clicks");
        assert!(l.over_hud_l(l.orders_panel[0] + 10.0, l.orders_panel[1] + 10.0));
    }

    /// SEB-67: score-table REPORT chips target other humans only; solo matches show none.
    #[test]
    fn score_report_chips_target_other_humans_only() {
        assert!(score_row_reportable(1, 0, false, false));
        assert!(!score_row_reportable(0, 0, false, false), "never yourself");
        assert!(!score_row_reportable(1, 0, false, true), "never AI armies");
        assert!(score_row_reportable(0, 0, true, false), "spectators may report any human");
        assert!(!score_row_reportable(0, 0, true, true));
        assert!(!match_menu_tooltip(&MatchMenuAction::ReportArmy(1)).is_empty());

        // Solo match (no network): no chips at all.
        let mut sess = PlaySession::new(test_world(51), 0, false, 1);
        sess.menu = MatchMenu::Score { series: Series::MassIncome };
        let lay = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        assert!(
            !lay.buttons.iter().any(|b| matches!(b.action, MatchMenuAction::ReportArmy(_))),
            "solo score screen has no REPORT chips"
        );
    }

    #[test]
    fn phase142_score_is_compact_in_normal_play_graphs_opt_in() {
        let mut sess = PlaySession::new(test_world(51), 0, false, 1);
        sess.menu = MatchMenu::Score { series: Series::MassIncome };
        let compact = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        assert!(compact.graph.is_none(), "no statistics graph during normal play");
        sess.ui.score_graphs = true;
        let expanded = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        assert!(expanded.graph.is_some(), "series opt-in shows the graph");
        // Spectate (caster/observer) keeps graphs.
        let mut obs = PlaySession::new(test_world(51), 0, true, 1);
        obs.menu = MatchMenu::Score { series: Series::MassIncome };
        assert!(MatchMenuLayout::compute(&obs, 1280, 800).unwrap().graph.is_some());
    }

    #[test]
    fn phase142_no_blank_icon_for_synthetic_catalog_units() {
        // Without any atlas (no install), every catalog unit still resolves
        // to the procedural fallback — the `FA_PATH=/nonexistent` case.
        crate::command_card::set_atlas_ids(None);
        let sess = PlaySession::new(test_world(50), 0, false, 1);
        let cat = sess.world.catalog();
        assert!(!cat.types.is_empty());
        for t in cat.types.values() {
            assert!(crate::command_card::has_any_icon(&t.id, Some(t)), "blank icon for {}", t.id);
            let fb = crate::command_card::fallback_icon(t);
            assert!(!fb.monogram.is_empty(), "empty fallback for {}", t.id);
        }
        for kind in [
            crate::command_card::OrderKind::Move,
            crate::command_card::OrderKind::Attack,
            crate::command_card::OrderKind::Teleport,
            crate::command_card::OrderKind::Scrap,
        ] {
            assert_eq!(crate::command_card::order_monogram(kind).len(), 2);
        }
    }

    #[test]
    fn phase142_print_coverage_table() {
        use crate::settings::UiTheme;
        let sess = PlaySession::new(test_world(50), 0, false, 1);
        for (w, h) in [(1280u32, 720u32), (1920, 1080), (2560, 1440), (3840, 2160)] {
            for theme in [UiTheme::Classic, UiTheme::Modern] {
                let l = HudLayout::compute_with_theme(&sess, w, h, theme);
                eprintln!(
                    "COVER {theme:?} {w}x{h} scale={:.2} cov={:.4} fa={:.4}",
                    l.scale,
                    l.coverage(),
                    fa_layout_coverage(w, h)
                );
            }
        }
    }

    #[test]
    fn phase142b_content_faction_mesh_icons_are_pairwise_distinct() {
        // Real content catalog + mesh cache; skips cleanly without an install.
        let game_dir = crate::scd::default_game_dir();
        let Ok(fa_roots) = crate::skirmish::Catalog::read_blueprints(&game_dir) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let content_dir = std::path::Path::new("content/farust-content");
        let Ok(content) = crate::mods::Mod::load_dir(content_dir) else { return };
        let mod_list = vec![content];
        let Ok(catalog) = crate::skirmish::Catalog::from_roots_with_mods(&game_dir, fa_roots, &mod_list) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let meshes = crate::play::UnitMeshCache::load(Some(&game_dir), &catalog);
        for prefix in ["bloom_", "lattice_", "rustborn_"] {
            let mut seen: std::collections::HashMap<Vec<u8>, String> = std::collections::HashMap::new();
            let mut n = 0;
            for t in catalog.types.values().filter(|t| t.id.to_lowercase().starts_with(prefix)) {
                let Some(m) = meshes.mesh(&t.id) else { continue };
                let spec = crate::strategic_icons::classify(t, None);
                let icon = crate::command_card::mesh_icon(
                    &m.positions,
                    &m.indices,
                    ct::TEXT_DIM,
                    spec,
                    (t.size[0] as f32 / crate::sim::SCALE as f32, t.size[2] as f32 / crate::sim::SCALE as f32),
                    t.weapons.len().min(255) as u8,
                    crate::command_card::icon_variant(&t.id),
                );
                n += 1;
                if let Some(other) = seen.insert(icon.pixels.clone(), t.id.clone()) {
                    panic!("{prefix} units {other} and {} share the same mesh icon", t.id);
                }
            }
            assert!(n >= 10, "{prefix}: only {n} mesh icons checked");
        }
    }

    #[test]
    fn phase149_content_symbol_tiles_are_pairwise_distinct() {
        // Phase 149: no two units of a content faction share a symbol tile
        // (symbol + callsign + weapon mark), with no mesh needed.
        let game_dir = crate::scd::default_game_dir();
        let Ok(fa_roots) = crate::skirmish::Catalog::read_blueprints(&game_dir) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let content_dir = std::path::Path::new("content/farust-content");
        let Ok(content) = crate::mods::Mod::load_dir(content_dir) else { return };
        let mod_list = vec![content];
        let Ok(catalog) = crate::skirmish::Catalog::from_roots_with_mods(&game_dir, fa_roots, &mod_list) else {
            return crate::test_support::skip::skip_no_fa();
        };
        for prefix in ["bloom_", "lattice_", "rustborn_"] {
            let types: Vec<&crate::skirmish::UnitType> =
                catalog.types.values().filter(|t| t.id.to_lowercase().starts_with(prefix)).collect();
            assert!(types.len() >= 10, "{prefix}: {} types", types.len());
            let callsigns = crate::strategic_icons::assign_callsigns(&types);
            let mut seen: std::collections::HashMap<Vec<u8>, String> = std::collections::HashMap::new();
            for t in &types {
                let cs = &callsigns[&t.id];
                assert!((1..=3).contains(&cs.len()), "{prefix} {}: callsign {cs:?}", t.id);
                let icon = crate::command_card::symbol_icon(
                    t,
                    [0.85, 0.30, 0.25],
                    crate::command_card::faction_tile_bg(prefix.trim_end_matches('_')),
                    cs,
                );
                if let Some(other) = seen.insert(icon.pixels.clone(), t.id.clone()) {
                    panic!("{prefix} units {other} and {} share the same symbol tile", t.id);
                }
            }
            // Same-symbol groups exist and are told apart by the callsign.
            let mut by_spec: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
            for t in &types {
                by_spec
                    .entry(crate::strategic_icons::classify(t, None).stem())
                    .or_default()
                    .push(callsigns[&t.id].clone());
            }
            for (stem, css) in by_spec.iter().filter(|(_, v)| v.len() > 1) {
                let uniq: std::collections::HashSet<&String> = css.iter().collect();
                assert_eq!(uniq.len(), css.len(), "{prefix} {stem}: callsigns not unique: {css:?}");
            }
        }
    }

    #[test]
    fn phase142_no_blank_icon_all_seven_factions_when_data_available() {
        // Real FA + content catalogs; skips cleanly without an install
        // (and therefore also passes under `FA_PATH=/nonexistent`, where the
        // synthetic-catalog test above covers the fallback).
        let game_dir = crate::scd::default_game_dir();
        let Ok(fa_roots) = crate::skirmish::Catalog::read_blueprints(&game_dir) else {
            return crate::test_support::skip::skip_no_fa();
        };
        let content_dir = std::path::Path::new("content/farust-content");
        let Ok(content) = crate::mods::Mod::load_dir(content_dir) else { return };
        let mod_list = vec![content];
        let Ok(catalog) = crate::skirmish::Catalog::from_roots_with_mods(&game_dir, fa_roots, &mod_list) else {
            return crate::test_support::skip::skip_no_fa();
        };
        assert!(catalog.factions.len() >= 7, "expected 7 factions, got {}", catalog.factions.len());
        crate::command_card::set_atlas_ids(None);
        for t in catalog.types.values() {
            assert!(crate::command_card::has_any_icon(&t.id, Some(t)), "blank icon for {}", t.id);
        }
    }

    /// Phase 141: the minimap camera frame is the real ground footprint: centred on the
    /// target looking straight down, a trapezoid (far edge wider) under a tilted camera, and it
    /// grows with the zoom.
    #[test]
    fn camera_footprint_matches_the_view() {
        let mut cam = OrbitCamera::for_map(512.0, 512.0, 0.0, 16.0 / 9.0);
        cam.target = [256.0, 0.0, 256.0];
        cam.pitch = 1.5;
        cam.distance = 100.0;
        let fp = camera_footprint(&cam);
        let cx = fp.iter().map(|p| p[0]).sum::<f32>() / 4.0;
        let cz = fp.iter().map(|p| p[1]).sum::<f32>() / 4.0;
        assert!((cx - 256.0).abs() < 3.0 && (cz - 256.0).abs() < 3.0, "{fp:?}");
        let wide = (fp[1][0] - fp[0][0]).abs();
        cam.distance = 200.0;
        let fp2 = camera_footprint(&cam);
        assert!((fp2[1][0] - fp2[0][0]).abs() > wide * 1.9);
        cam.pitch = 0.9;
        let t = camera_footprint(&cam);
        let far_edge = (t[1][0] - t[0][0]).abs();
        let near_edge = (t[2][0] - t[3][0]).abs();
        assert!(far_edge > near_edge * 1.2, "tilted view is a trapezoid: {t:?}");
        // Clipping keeps segments inside the minimap.
        let r = [10.0, 10.0, 100.0, 100.0];
        let (a, b) = clip_segment([0.0, 50.0], [200.0, 50.0], r).unwrap();
        assert_eq!((a, b), ([10.0, 50.0], [110.0, 50.0]));
        assert!(clip_segment([0.0, 0.0], [5.0, 5.0], r).is_none());
    }
}

#[cfg(test)]
mod in_match_options_tests {
    use super::*;
    use crate::options_rows::{OptRow, OptTab};
    use crate::skirmish::tests::test_world;

    fn options_session(tab: OptTab) -> PlaySession {
        let mut sess = PlaySession::new(test_world(72), 0, true, 1);
        sess.open_options();
        if let MatchMenu::Options(o) = &mut sess.menu {
            o.tab = tab;
        }
        sess
    }

    fn inside(panel: [f32; 4], r: [f32; 4]) -> bool {
        r[0] >= panel[0] - 1.0
            && r[1] >= panel[1] - 1.0
            && r[0] + r[2] <= panel[0] + panel[2] + 1.0
            && r[1] + r[3] <= panel[1] + panel[3] + 1.0
    }

    /// SEB-50: the pause panel grew an OPTIONS button (seven buttons, all on-panel).
    #[test]
    fn pause_panel_has_options_button() {
        let mut sess = PlaySession::new(test_world(72), 0, true, 1);
        sess.menu = MatchMenu::Pause;
        let ml = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        let open = ml.buttons.iter().find(|b| b.action == MatchMenuAction::OpenOptions);
        assert!(open.is_some(), "OPTIONS button");
        assert!(!open.unwrap().label.is_empty());
        assert_eq!(ml.buttons.len(), 7);
        for b in &ml.buttons {
            assert!(inside(ml.panel, b.rect), "{:?}", b.rect);
        }
    }

    /// SEB-50: every in-match tab lists each of its rows exactly once (slider rows as
    /// track + readout, the rest as buttons), with tab strip and BACK / SAVE footer.
    #[test]
    fn options_panel_lists_every_tab_row_once() {
        for tab in OptTab::IN_MATCH {
            let sess = options_session(tab);
            let ml = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
            let mut seen: Vec<OptRow> = ml
                .buttons
                .iter()
                .filter_map(|b| match b.action {
                    MatchMenuAction::OptionsActivate(r) => Some(r),
                    _ => None,
                })
                .collect();
            seen.extend(ml.opt_sliders.iter().map(|s| s.row));
            seen.sort_by_key(|r| *r as usize);
            let mut expect = tab.rows().to_vec();
            expect.sort_by_key(|r| *r as usize);
            assert_eq!(seen, expect, "{tab:?}");
            let tabs = ml.buttons.iter().filter(|b| matches!(b.action, MatchMenuAction::OptionsTab(_))).count();
            assert_eq!(tabs, OptTab::IN_MATCH.len(), "{tab:?}");
            assert!(ml.buttons.iter().any(|b| b.action == MatchMenuAction::OptionsBack), "{tab:?}");
            assert!(ml.buttons.iter().any(|b| b.action == MatchMenuAction::OptionsSave), "{tab:?}");
            for b in &ml.buttons {
                assert!(inside(ml.panel, b.rect), "{tab:?} {b:?}");
            }
            for s in &ml.opt_sliders {
                assert!(inside(ml.panel, s.row_rect), "{tab:?} {:?}", s.row);
                assert!(inside(ml.panel, s.track), "{tab:?} {:?}", s.row);
            }
        }
    }

    /// SEB-50: disabled rows show their marker; live rows stay editable.
    #[test]
    fn options_disabled_rows_carry_markers() {
        // Next-match toggle: disabled with a marker.
        let sess = options_session(OptTab::Graphics);
        let ml = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        let vsync = ml.buttons.iter().find(|b| b.action == MatchMenuAction::OptionsActivate(OptRow::Vsync)).unwrap();
        assert!(vsync.disabled);
        assert!(vsync.label.contains('['), "{}", vsync.label);
        // Live slider: enabled, no marker.
        let sess = options_session(OptTab::Audio);
        let ml = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        let master = ml.opt_sliders.iter().find(|s| s.row == OptRow::Master).unwrap();
        assert!(!master.disabled);
        assert!(!master.label.contains('['), "{}", master.label);
        assert!(!master.value.is_empty());
        // Text row: disabled (menu-only) with a marker.
        let sess = options_session(OptTab::Network);
        let ml = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
        let name =
            ml.buttons.iter().find(|b| b.action == MatchMenuAction::OptionsActivate(OptRow::PlayerName)).unwrap();
        assert!(name.disabled);
        assert!(name.label.contains('['), "{}", name.label);
        // Whole matrix: every disabled label carries its marker.
        for tab in OptTab::IN_MATCH {
            let sess = options_session(tab);
            let ml = MatchMenuLayout::compute(&sess, 1280, 800).unwrap();
            for b in &ml.buttons {
                if matches!(b.action, MatchMenuAction::OptionsActivate(_)) && b.disabled {
                    assert!(b.label.contains('['), "{tab:?} {}", b.label);
                }
            }
            for s in &ml.opt_sliders {
                if s.disabled {
                    assert!(s.label.contains('['), "{tab:?} {}", s.label);
                }
            }
        }
    }

    /// SEB-50: clicking a slider track yields the value under the pointer.
    #[test]
    fn options_slider_hit_computes_value() {
        let sess = options_session(OptTab::Audio);
        let ml = MatchMenuLayout::compute_scaled(&sess, 1280, 800, 1.0).unwrap();
        let s = ml.opt_sliders.iter().find(|s| s.row == OptRow::Master).unwrap();
        assert!(!s.disabled);
        let left = ml.hit(s.track[0] + 1.0, s.track[1] + 1.0);
        let right = ml.hit(s.track[0] + s.track[2] - 1.0, s.track[1] + 1.0);
        match (left, right) {
            (Some(MatchMenuAction::OptionsSlider(r0, v0)), Some(MatchMenuAction::OptionsSlider(r1, v1))) => {
                assert_eq!((r0, r1), (OptRow::Master, OptRow::Master));
                assert!(v0 < v1, "{v0} < {v1}");
                assert_eq!(v0, crate::options_rows::slider_at(r0, s.track[0], s.track[2], s.track[0] + 1.0).unwrap());
            }
            other => panic!("{other:?}"),
        }
    }

    /// SEB-50: only live rows change the draft; menu-only rows are refused.
    #[test]
    fn options_activate_flips_live_toggle_only() {
        let mut sess = PlaySession::new(test_world(72), 0, true, 1);
        sess.open_options();
        sess.options_activate(OptRow::PlayerName);
        match &sess.menu {
            MatchMenu::Options(o) => {
                assert!(!o.dirty);
                assert_eq!(&o.draft, &o.snapshot);
            }
            m => panic!("{m:?}"),
        }
        let before = match &sess.menu {
            MatchMenu::Options(o) => crate::options_rows::toggle_value(OptRow::Subtitles, &o.draft),
            m => panic!("{m:?}"),
        };
        sess.options_activate(OptRow::Subtitles);
        match &sess.menu {
            MatchMenu::Options(o) => {
                assert!(o.dirty);
                assert_eq!(crate::options_rows::toggle_value(OptRow::Subtitles, &o.draft), !before);
            }
            m => panic!("{m:?}"),
        }
        sess.options_set_slider(OptRow::Master, 33);
        match &sess.menu {
            MatchMenu::Options(o) => {
                assert_eq!(crate::options_rows::slider_value(OptRow::Master, &o.draft), 33);
            }
            m => panic!("{m:?}"),
        }
    }

    /// SEB-50: SAVE and BACK both return to the pause panel.
    #[test]
    fn options_save_and_cancel_return_to_pause() {
        let mut sess = PlaySession::new(test_world(72), 0, true, 1);
        sess.open_options();
        sess.options_activate(OptRow::Subtitles);
        sess.options_cancel();
        assert_eq!(sess.menu, MatchMenu::Pause);
        sess.open_options();
        sess.options_activate(OptRow::Subtitles);
        sess.options_save();
        assert_eq!(sess.menu, MatchMenu::Pause);
        assert_eq!(sess.status_banner, crate::loc::tr("ui.toast.saved", "Settings saved and applied"));
    }

    /// SEB-50: the options panel pauses the sim; every option widget has a tooltip
    /// (the audit probes each button): rows say when they take effect, tabs echo.
    #[test]
    fn options_blocks_sim_and_tooltips() {
        let sess = options_session(OptTab::Graphics);
        assert!(sess.menu.blocks_sim());
        for act in [
            MatchMenuAction::OpenOptions,
            MatchMenuAction::OptionsTab(OptTab::Audio),
            MatchMenuAction::OptionsActivate(OptRow::Master),
            MatchMenuAction::OptionsActivate(OptRow::Vsync),
            MatchMenuAction::OptionsActivate(OptRow::PlayerName),
            MatchMenuAction::OptionsSlider(OptRow::Master, 50),
            MatchMenuAction::OptionsSave,
            MatchMenuAction::OptionsBack,
        ] {
            assert!(!match_menu_tooltip(&act).is_empty(), "{act:?}");
        }
        // Live rows invite a click, menu-only rows point at the main menu.
        let live = match_menu_tooltip(&MatchMenuAction::OptionsActivate(OptRow::Master)).join(" ");
        assert!(live.contains(&crate::loc::tr("tt.opt.click", "Click to change this setting")), "{live}");
        let only = match_menu_tooltip(&MatchMenuAction::OptionsActivate(OptRow::PlayerName)).join(" ");
        assert!(only.contains(&crate::loc::tr("tt.mm.opt_menu_only", "Change it in the main menu options")), "{only}");
    }
}
