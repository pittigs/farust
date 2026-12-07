//! Phase 153: the map's sky dome and horizon, as FA draws them (`effects/sky.fx`).
//!
//! FA does not show the environment cubemap as the sky: the cubemap only feeds reflections
//! (water, unit specular). What the player sees above and around the map is the `.scmap`
//! `SkyBox` dome ([`crate::scmap::ScMapSkyBox`]): FA's `AtmospherePS` colours it from
//! `HorizonColor` at `HorizonHeight` to `ZenithColor` at `ZenithHeight` through the engine's
//! `horizonLookup` ramp, and `CirrusPS` lays four cirrus layers (one channel of the cirrus
//! texture each, multiplied) in `CirrusColor` on top. This module turns the parsed section
//! into the sky shader's uniform ([`SkyDomeUniform`]) and mirrors the shader on the CPU
//! ([`dome_colour`]) for tests. Render only; the sim never sees any of it.
//!
//! Where the dome reaches below the horizon height (looking past the map edge) the lookup
//! clamps to the horizon colour, so the space around the map is the map's own horizon colour
//! instead of the fog colour or a cubemap's ground half.

use std::path::Path;

use bytemuck::{Pod, Zeroable};

use crate::dds_decode::RgbaImage;
use crate::scmap::{ScMap, ScMapSkyBox};

/// FA's `horizonLookup.dds` (128 × 4 A8), row 3: the vertical ramp `AtmospherePS` reads
/// with `tv` = how far between horizon and zenith height a dome point lies. The theta row
/// (row 1) is all 255 in the stock file, so only the vertical ramp matters.
pub const HORIZON_LOOKUP_PATH: &str = "textures/environment/horizonLookup.dds";
/// Entries of the lookup ramp.
pub const LOOKUP_N: usize = 128;

/// The analytic stand-in for the lookup ramp when the install's texture cannot be read:
/// half linear, half smoothstep fall from 1 to 0 (max error 0.009 against the stock file).
pub fn lookup_fallback(tv: f32) -> f32 {
    let t = tv.clamp(0.0, 1.0);
    let lin = 1.0 - t;
    let soft = 1.0 - t * t * (3.0 - 2.0 * t);
    (lin * 0.5 + soft * 0.5).clamp(0.0, 1.0)
}

/// Sky shader uniform (`@group(1) @binding(2)` of the sky pipeline). Colours are FA's gamma
/// values; the shader converts them like the terrain does (`pow 2.2`, then exposure / ACES).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable, PartialEq)]
pub struct SkyDomeUniform {
    /// rgb = `HorizonColor`, w = 1 when the dome is on (0: the pre-153 cubemap sky).
    pub horizon: [f32; 4],
    /// rgb = `ZenithColor`, w = `CirrusMultiplier` (0 = no cirrus texture).
    pub zenith: [f32; 4],
    /// Dome centre xyz (`Position`), w = radius (`Scale`).
    pub dome: [f32; 4],
    /// `HorizonHeight`, `ZenithHeight`, cirrus time scale (ticks per second), 0.
    pub bands: [f32; 4],
    /// rgb = `CirrusColor`, w = 0.
    pub cirrus_color: [f32; 4],
    /// Per layer: (frequency x, frequency y, speed, 0).
    pub cirrus_freq: [[f32; 4]; 4],
    /// Per layer: (normalised direction x, y, 0, 0).
    pub cirrus_dir: [[f32; 4]; 4],
    /// The 128-entry lookup ramp packed four per vec4.
    pub lookup: [[f32; 4]; LOOKUP_N / 4],
}

impl SkyDomeUniform {
    /// The "dome off" uniform: the sky shader keeps the pre-Phase-153 cubemap + fog sky.
    pub fn disabled() -> Self {
        Self::zeroed()
    }

    pub fn enabled(&self) -> bool {
        self.horizon[3] > 0.5
    }

    /// Builds the uniform from a parsed sky box and the lookup ramp (`None` = fallback curve).
    pub fn from_skybox(sky: &ScMapSkyBox, lookup: Option<&[f32; LOOKUP_N]>, has_cirrus_texture: bool) -> Self {
        if !sky.colours_valid() {
            return Self::disabled();
        }
        let c3 = |c: [f32; 3]| c.map(|v| if v.is_finite() { v.clamp(0.0, 4.0) } else { 0.0 });
        let h = c3(sky.horizon_color);
        let z = c3(sky.zenith_color);
        let cc = c3(sky.cirrus_color);
        let radius = if sky.scale.is_finite() && sky.scale > 1.0 { sky.scale } else { 2000.0 };
        let (hb, mut he) = (sky.horizon_height, sky.zenith_height);
        if !he.is_finite() || !hb.is_finite() || he <= hb + 1.0 {
            he = hb + 200.0;
        }
        let mut freq = [[0.0; 4]; 4];
        let mut dir = [[0.0; 4]; 4];
        for (i, l) in sky.cirrus_layers.iter().take(4).enumerate() {
            let len = l.direction[0].hypot(l.direction[1]);
            let d = if len > 1e-5 { [l.direction[0] / len, l.direction[1] / len] } else { [1.0, 0.0] };
            let f = |v: f32| if v.is_finite() { v } else { 0.0 };
            freq[i] = [f(l.frequency[0]), f(l.frequency[1]), f(l.speed), 0.0];
            dir[i] = [d[0], d[1], 0.0, 0.0];
        }
        let mult = if has_cirrus_texture && sky.cirrus_layers.len() >= 4 && sky.cirrus_multiplier.is_finite() {
            sky.cirrus_multiplier.clamp(0.0, 8.0)
        } else {
            0.0
        };
        let mut lk = [[0.0f32; 4]; LOOKUP_N / 4];
        for i in 0..LOOKUP_N {
            let v = lookup.map_or_else(|| lookup_fallback(i as f32 / (LOOKUP_N - 1) as f32), |l| l[i]);
            lk[i / 4][i % 4] = v;
        }
        Self {
            horizon: [h[0], h[1], h[2], 1.0],
            zenith: [z[0], z[1], z[2], mult],
            dome: [sky.position[0], sky.position[1], sky.position[2], radius],
            bands: [hb, he, crate::sim::TICK_HZ as f32, 0.0],
            cirrus_color: [cc[0], cc[1], cc[2], 0.0],
            cirrus_freq: freq,
            cirrus_dir: dir,
            lookup: lk,
        }
    }

    #[cfg(test)]
    fn lookup_at(&self, tv: f32) -> f32 {
        // Linear filtering between entries (FA samples POINT; the difference is < 1/128).
        let x = tv.clamp(0.0, 1.0) * (LOOKUP_N - 1) as f32;
        let i = (x.floor() as usize).min(LOOKUP_N - 1);
        let j = (i + 1).min(LOOKUP_N - 1);
        let f = x - i as f32;
        let a = self.lookup[i / 4][i % 4];
        let b = self.lookup[j / 4][j % 4];
        a + (b - a) * f
    }
}

/// Elevation of the dome point the view ray from `eye` along `dir` hits (the dome is the
/// sphere of radius `dome.w` around `dome.xyz`; the eye is inside it on every stock map).
#[cfg(test)]
pub fn dome_hit_elevation(u: &SkyDomeUniform, eye: [f32; 3], dir: [f32; 3]) -> f32 {
    let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt().max(1e-6);
    let d = dir.map(|v| v / len);
    let oc = [eye[0] - u.dome[0], eye[1] - u.dome[1], eye[2] - u.dome[2]];
    let b = oc[0] * d[0] + oc[1] * d[1] + oc[2] * d[2];
    let c = oc[0] * oc[0] + oc[1] * oc[1] + oc[2] * oc[2] - u.dome[3] * u.dome[3];
    let disc = (b * b - c).max(0.0);
    let t = (-b + disc.sqrt()).max(0.0);
    eye[1] + d[1] * t
}

/// CPU mirror of the sky shader's dome colour (gamma space, no cirrus): FA's
/// `lerp(horizonColor, skyColor, 1 - lookup(tv))`.
#[cfg(test)]
pub fn dome_colour(u: &SkyDomeUniform, eye: [f32; 3], dir: [f32; 3]) -> [f32; 3] {
    let elev = dome_hit_elevation(u, eye, dir);
    let tv = ((elev - u.bands[0]) / (u.bands[1] - u.bands[0]).max(1e-3)).clamp(0.0, 1.0);
    let t = u.lookup_at(tv);
    std::array::from_fn(|i| u.horizon[i] + (u.zenith[i] - u.horizon[i]) * (1.0 - t))
}

/// Phase 153: everything the sky pipeline needs for one map.
#[derive(Debug, Clone)]
pub struct SkyDomeData {
    pub uniform: SkyDomeUniform,
    /// FA's cirrus texture (RGBA, one layer per channel).
    pub cirrus: Option<RgbaImage>,
}

/// Decodes the lookup ramp from `horizonLookup.dds` (A8 or any format the decoder reads; the
/// value is the alpha of the bottom row).
pub fn lookup_from_image(img: &RgbaImage) -> Option<[f32; LOOKUP_N]> {
    if img.width < 2 || img.height < 1 {
        return None;
    }
    let row = img.height - 1;
    let mut out = [0.0f32; LOOKUP_N];
    for (i, v) in out.iter_mut().enumerate() {
        let x = ((i as f32 / (LOOKUP_N - 1) as f32) * (img.width - 1) as f32).round() as u32;
        let px = ((row * img.width + x) * 4 + 3) as usize;
        *v = f32::from(*img.pixels.get(px)?) / 255.0;
    }
    // A decoder that drops alpha would hand back all-255: no ramp at all, use the fallback.
    (out[0] > out[LOOKUP_N - 1] + 0.5).then_some(out)
}

/// Loads the map's sky dome (`None` when the map has no readable `SkyBox` section; the
/// renderer then keeps the cubemap sky). Textures come from the install's `textures.scd`.
pub fn load_sky_dome(game_dir: Option<&Path>, scmap: &ScMap) -> Option<SkyDomeData> {
    let sky = scmap.terrain_textures.as_ref()?.skybox.as_ref()?;
    if !sky.colours_valid() {
        return None;
    }
    let gamedata = game_dir.map(crate::scd::gamedata_dir);
    let lookup = gamedata.as_ref().and_then(|g| {
        crate::scene::decode_first_dds(g, &["textures.scd"], &[HORIZON_LOOKUP_PATH.to_string()])
            .and_then(|img| lookup_from_image(&img))
    });
    let cirrus_path = sky.cirrus_texture.trim().trim_start_matches('/').replace('\\', "/");
    let cirrus = gamedata.as_ref().filter(|_| !cirrus_path.is_empty()).and_then(|g| {
        crate::scene::decode_first_dds(g, &["textures.scd", "env.scd"], std::slice::from_ref(&cirrus_path))
    });
    Some(SkyDomeData { uniform: SkyDomeUniform::from_skybox(sky, lookup.as_ref(), cirrus.is_some()), cirrus })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scmap::ScMapCirrusLayer;

    fn sky() -> ScMapSkyBox {
        // SCMP_009 (Seton's Clutch) as parsed from the install.
        ScMapSkyBox {
            position: [512.0, 0.0, 512.0],
            horizon_height: -42.5,
            scale: 2343.1628,
            sub_height: 1.256637,
            subdiv_axis: 16,
            subdiv_height: 6,
            zenith_height: 293.50708,
            horizon_color: [0.6485937, 0.8204687, 0.84],
            zenith_color: [0.21999997, 0.40999997, 0.71999997],
            decal_glow_multiplier: 0.1,
            albedo: String::new(),
            glow: String::new(),
            planet_count: 0,
            mid_rgb: [0; 3],
            cirrus_multiplier: 1.8,
            cirrus_color: [1.16, 1.16, 1.23],
            cirrus_texture: "/textures/environment/cirrus000.dds".into(),
            cirrus_layers: vec![ScMapCirrusLayer { frequency: [0.001, 0.001], speed: 0.5, direction: [2.0, 0.0] }; 4],
        }
    }

    #[test]
    fn uniform_is_std140_sized_and_carries_the_map_values() {
        assert_eq!(std::mem::size_of::<SkyDomeUniform>() % 16, 0);
        let u = SkyDomeUniform::from_skybox(&sky(), None, true);
        assert!(u.enabled());
        assert_eq!(u.horizon[..3], [0.6485937, 0.8204687, 0.84]);
        assert_eq!(u.zenith, [0.21999997, 0.40999997, 0.71999997, 1.8]);
        assert_eq!(u.dome, [512.0, 0.0, 512.0, 2343.1628]);
        assert_eq!(u.cirrus_dir[0], [1.0, 0.0, 0.0, 0.0], "directions are normalised");
        // No cirrus texture: no cirrus.
        assert_eq!(SkyDomeUniform::from_skybox(&sky(), None, false).zenith[3], 0.0);
        // Zeroed section (hand-made maps): the dome stays off.
        let mut z = sky();
        z.horizon_color = [0.0; 3];
        z.zenith_color = [0.0; 3];
        assert!(!SkyDomeUniform::from_skybox(&z, None, true).enabled());
    }

    #[test]
    fn dome_runs_from_horizon_colour_to_zenith_colour() {
        let u = SkyDomeUniform::from_skybox(&sky(), None, false);
        let eye = [512.0, 120.0, 400.0];
        // Straight up: the dome top lies far above the zenith height → zenith colour.
        let up = dome_colour(&u, eye, [0.0, 1.0, 0.0]);
        for (a, b) in up.iter().zip(u.zenith.iter()) {
            assert!((a - b).abs() < 0.02, "up {up:?}");
        }
        // Below the horizon (past the map edge): horizon colour. (Level views still meet the
        // far dome above `HorizonHeight`, so they already blend a little towards the zenith.)
        for d in [[1.0, -0.2, 0.0], [0.0, -0.1, 1.0]] {
            let c = dome_colour(&u, eye, d);
            for (a, b) in c.iter().zip(u.horizon.iter()) {
                assert!((a - b).abs() < 0.02, "{d:?} → {c:?}");
            }
        }
        // In between: the zenith share never falls as the view rises.
        let mut last = -1.0;
        for k in 0..20 {
            let c = dome_colour(&u, eye, [1.0, k as f32 * 0.01, 0.0]);
            let z_share = (c[0] - u.horizon[0]) / (u.zenith[0] - u.horizon[0]);
            assert!(z_share >= last - 1e-4, "zenith share must not fall with elevation");
            last = z_share;
        }
        assert!(last > 0.5, "the gradient reaches the zenith colour a few degrees up ({last})");
    }

    #[test]
    fn fallback_ramp_tracks_the_stock_lookup_shape() {
        // A few points of the stock file's row 3 (bytes / 255).
        for (i, want) in [(0usize, 1.0f32), (32, 0.796), (64, 0.502), (96, 0.204), (127, 0.004)] {
            let got = lookup_fallback(i as f32 / 127.0);
            assert!((got - want).abs() < 0.015, "{i}: {got} vs {want}");
        }
        let img = RgbaImage {
            width: 4,
            height: 2,
            pixels: [[0, 0, 0, 255]; 4]
                .into_iter()
                .chain([[0, 0, 0, 255], [0, 0, 0, 170], [0, 0, 0, 85], [0, 0, 0, 0]])
                .flatten()
                .collect(),
        };
        let l = lookup_from_image(&img).expect("ramp");
        assert_eq!(l[0], 1.0);
        assert_eq!(l[LOOKUP_N - 1], 0.0);
        let flat = RgbaImage { width: 4, height: 1, pixels: [255u8; 16].to_vec() };
        assert!(lookup_from_image(&flat).is_none(), "an alpha-less decode is no ramp");
    }

    /// The install's ramp decodes and every stock map gets a dome (skipped without an install).
    #[test]
    fn stock_install_ramp_and_domes() {
        let game = crate::scd::default_game_dir();
        let gamedata = crate::scd::gamedata_dir(&game);
        let Some(img) = crate::scene::decode_first_dds(&gamedata, &["textures.scd"], &[HORIZON_LOOKUP_PATH.into()])
        else {
            eprintln!("skip: no install");
            return;
        };
        let l = lookup_from_image(&img).expect("stock ramp");
        for (i, v) in l.iter().enumerate() {
            assert!((v - lookup_fallback(i as f32 / 127.0)).abs() < 0.015, "fallback off at {i}: {v}");
        }
        let map = crate::scmap::ScMap::parse_file(&crate::scd::maps_dir(&game).join("SCMP_009/SCMP_009.scmap"))
            .expect("SCMP_009");
        let d = load_sky_dome(Some(&game), &map).expect("dome");
        assert!(d.uniform.enabled() && d.cirrus.is_some() && d.uniform.zenith[3] > 0.0);
    }
}
