//! Phase 263: backdrop-blur maths for in-match HUD panels (pure, no GPU).
//!
//! The GPU pass in `viewer.rs` downsamples the tonemapped scene to quarter
//! resolution, runs a separable 9-tap Gaussian there, and the HUD panel
//! shader tints that blurred backdrop. This module owns the decisions and
//! the numbers: when blur may run, the fallback, and the contrast proof.
//! Fallback (LOW/MIN preset, Classic, `solid`, or an adapter whose
//! `Rgba8Unorm` target is not filterable) draws the same tint at alpha 1.

/// Design blur radius at full resolution (`data/ui/clean.toml`: 18 px).
#[allow(dead_code)] // design token; the GPU kernel encodes it as sigma below
pub const BLUR_RADIUS_PX: f32 = 18.0;
/// The blur chain runs at this divisor of the target size.
pub const DOWNSAMPLE_DIVISOR: u32 = 4;

/// Why blur is off; `None` from [`fallback_reason`] means blur runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlurFallback {
    /// The finish does not ask for blur (`solid`, or Classic's forced solid).
    SolidFinish,
    /// LOW or MINIMUM graphics preset.
    LowPreset,
    /// The adapter cannot filter the LDR target format.
    UnsupportedAdapter,
}

/// Decides the fallback. `preset` is the preset the current settings match
/// exactly (`GraphicsPreset::matching`); custom settings are not LOW.
pub fn fallback_reason(
    finish: crate::settings::HudFinish,
    classic: bool,
    preset: Option<crate::first_run::GraphicsPreset>,
    adapter_filterable: bool,
) -> Option<BlurFallback> {
    use crate::first_run::GraphicsPreset;
    if classic || !finish.uses_blur() {
        return Some(BlurFallback::SolidFinish);
    }
    if matches!(preset, Some(GraphicsPreset::Low | GraphicsPreset::Min)) {
        return Some(BlurFallback::LowPreset);
    }
    if !adapter_filterable {
        return Some(BlurFallback::UnsupportedAdapter);
    }
    None
}

/// Whether blur runs for these inputs.
pub fn blur_active(
    finish: crate::settings::HudFinish,
    classic: bool,
    preset: Option<crate::first_run::GraphicsPreset>,
    adapter_filterable: bool,
) -> bool {
    fallback_reason(finish, classic, preset, adapter_filterable).is_none()
}

/// Blur-chain size for a target of `w` x `h` (never zero).
pub fn chain_size(w: u32, h: u32) -> (u32, u32) {
    ((w / DOWNSAMPLE_DIVISOR).max(1), (h / DOWNSAMPLE_DIVISOR).max(1))
}

/// Gaussian sigma (in chain pixels) for the design radius.
#[allow(dead_code)] // measured by the tests and the Phase 263 contrast check
pub fn sigma_chain_px() -> f32 {
    BLUR_RADIUS_PX / DOWNSAMPLE_DIVISOR as f32 / 2.0
}

/// sRGB channel (0..=1) to relative luminance contribution space.
fn linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

/// WCAG relative luminance of an sRGB colour.
#[allow(dead_code)] // measured by the tests and the Phase 263 contrast check
pub fn luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

/// WCAG contrast ratio (1..=21) between two sRGB colours.
#[allow(dead_code)] // measured by the tests and the Phase 263 contrast check
pub fn contrast_ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// A tint at `alpha` composited over a backdrop colour (sRGB space, as the
/// panel shader mixes).
#[allow(dead_code)] // measured by the tests and the Phase 263 contrast check
pub fn composite(tint: [f32; 3], alpha: f32, backdrop: [f32; 3]) -> [f32; 3] {
    let a = alpha.clamp(0.0, 1.0);
    [
        tint[0] * a + backdrop[0] * (1.0 - a),
        tint[1] * a + backdrop[1] * (1.0 - a),
        tint[2] * a + backdrop[2] * (1.0 - a),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::first_run::GraphicsPreset;
    use crate::settings::HudFinish;

    #[test]
    fn clean_text_contrast_holds_over_black_and_white_backdrops() {
        // Clean tokens: text #F2F3F5 on tint #17191C at panel_alpha 0.78.
        let text = [0xF2 as f32 / 255.0, 0xF3 as f32 / 255.0, 0xF5 as f32 / 255.0];
        let (fill, _, _) = HudFinish::Clean.panel_colors();
        for backdrop in [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0]] {
            let panel = composite([fill[0], fill[1], fill[2]], fill[3], backdrop);
            let ratio = contrast_ratio(text, panel);
            assert!(ratio >= 4.5, "backdrop {backdrop:?}: ratio {ratio:.2}");
        }
    }

    #[test]
    fn fallback_matrix() {
        assert_eq!(fallback_reason(HudFinish::Clean, false, None, true), None);
        assert_eq!(fallback_reason(HudFinish::Clean, true, None, true), Some(BlurFallback::SolidFinish));
        assert_eq!(fallback_reason(HudFinish::Solid, false, None, true), Some(BlurFallback::SolidFinish));
        assert_eq!(
            fallback_reason(HudFinish::Clean, false, Some(GraphicsPreset::Low), true),
            Some(BlurFallback::LowPreset)
        );
        assert_eq!(
            fallback_reason(HudFinish::Clean, false, Some(GraphicsPreset::Min), true),
            Some(BlurFallback::LowPreset)
        );
        assert_eq!(fallback_reason(HudFinish::Clean, false, Some(GraphicsPreset::High), true), None);
        assert_eq!(fallback_reason(HudFinish::Clean, false, None, false), Some(BlurFallback::UnsupportedAdapter));
    }

    #[test]
    fn chain_size_and_sigma() {
        assert_eq!(chain_size(1920, 1080), (480, 270));
        assert_eq!(chain_size(3, 3), (1, 1));
        assert!((sigma_chain_px() - 2.25).abs() < 1e-6);
    }
}
