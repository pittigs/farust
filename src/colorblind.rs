//! Phase 90 colour-blind audit.
//!
//! Simulates protanopia, deuteranopia and tritanopia with the Machado, Oliveira & Fernandes
//! (2009) matrices at full severity (applied in linear sRGB), converts to CIELAB (D65) and
//! measures pairwise CIEDE2000 distances. [`audit`] checks every colour set the player has
//! to tell apart by colour alone (team colours, HUD states) against a minimum distance;
//! `farust colorblind-audit` prints the table.
//!
//! The colour-blind HUD palette ([`hud_palette`]) is what the HUD uses when the `colorblind`
//! setting is on: Okabe–Ito team colours, blue / orange / vermillion health states, sky-blue
//! mass vs yellow energy and a dark mauve radar blip with a white rim (the standard palette's
//! green / yellow / red states and its red blip collapse under red-green deficiencies).

/// Colour vision deficiency to simulate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cvd {
    Normal,
    Protanopia,
    Deuteranopia,
    Tritanopia,
}

impl Cvd {
    pub const ALL: [Cvd; 4] = [Cvd::Normal, Cvd::Protanopia, Cvd::Deuteranopia, Cvd::Tritanopia];

    pub fn name(self) -> &'static str {
        match self {
            Cvd::Normal => "normal",
            Cvd::Protanopia => "protanopia",
            Cvd::Deuteranopia => "deuteranopia",
            Cvd::Tritanopia => "tritanopia",
        }
    }

    /// Machado et al. 2009, severity 1.0, linear RGB.
    fn matrix(self) -> [[f32; 3]; 3] {
        match self {
            Cvd::Normal => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            Cvd::Protanopia => [
                [0.152_286, 1.052_583, -0.204_868],
                [0.114_503, 0.786_281, 0.099_216],
                [-0.003_882, -0.048_116, 1.051_998],
            ],
            Cvd::Deuteranopia => [
                [0.367_322, 0.860_646, -0.227_968],
                [0.280_085, 0.672_501, 0.047_413],
                [-0.011_820, 0.042_940, 0.968_881],
            ],
            Cvd::Tritanopia => [
                [1.255_528, -0.076_749, -0.178_779],
                [-0.078_411, 0.930_809, 0.147_602],
                [0.004_733, 0.691_367, 0.303_900],
            ],
        }
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

/// sRGB colour as seen with `cvd` (sRGB in, sRGB out).
pub fn simulate(rgb: [f32; 3], cvd: Cvd) -> [f32; 3] {
    let lin = rgb.map(srgb_to_linear);
    let m = cvd.matrix();
    let out = [0, 1, 2].map(|r| m[r][0] * lin[0] + m[r][1] * lin[1] + m[r][2] * lin[2]);
    out.map(linear_to_srgb)
}

/// sRGB → CIELAB (D65).
pub fn lab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|c| f64::from(srgb_to_linear(c.clamp(0.0, 1.0))));
    let x = (0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b) / 0.950_47;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175 * b;
    let z = (0.019_333_9 * r + 0.119_192 * g + 0.950_304_1 * b) / 1.088_83;
    let f = |t: f64| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [(116.0 * fy - 16.0) as f32, (500.0 * (fx - fy)) as f32, (200.0 * (fy - fz)) as f32]
}

/// CIEDE2000 colour difference.
pub fn delta_e2000(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (l1, a1, b1) = (f64::from(a[0]), f64::from(a[1]), f64::from(a[2]));
    let (l2, a2, b2) = (f64::from(b[0]), f64::from(b[1]), f64::from(b[2]));
    let c1 = a1.hypot(b1);
    let c2 = a2.hypot(b2);
    let cm = (c1 + c2) / 2.0;
    let g = 0.5 * (1.0 - (cm.powi(7) / (cm.powi(7) + 25f64.powi(7))).sqrt());
    let a1p = a1 * (1.0 + g);
    let a2p = a2 * (1.0 + g);
    let c1p = a1p.hypot(b1);
    let c2p = a2p.hypot(b2);
    let hue = |bp: f64, ap: f64| {
        if bp == 0.0 && ap == 0.0 {
            0.0
        } else {
            let h = bp.atan2(ap).to_degrees();
            if h < 0.0 { h + 360.0 } else { h }
        }
    };
    let h1p = hue(b1, a1p);
    let h2p = hue(b2, a2p);
    let dlp = l2 - l1;
    let dcp = c2p - c1p;
    let dhp = if c1p * c2p == 0.0 {
        0.0
    } else if (h2p - h1p).abs() <= 180.0 {
        h2p - h1p
    } else if h2p - h1p > 180.0 {
        h2p - h1p - 360.0
    } else {
        h2p - h1p + 360.0
    };
    let dhp_big = 2.0 * (c1p * c2p).sqrt() * (dhp.to_radians() / 2.0).sin();
    let lpm = (l1 + l2) / 2.0;
    let cpm = (c1p + c2p) / 2.0;
    let hpm = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };
    let t = 1.0 - 0.17 * (hpm - 30.0).to_radians().cos()
        + 0.24 * (2.0 * hpm).to_radians().cos()
        + 0.32 * (3.0 * hpm + 6.0).to_radians().cos()
        - 0.20 * (4.0 * hpm - 63.0).to_radians().cos();
    let d_theta = 30.0 * (-((hpm - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * (cpm.powi(7) / (cpm.powi(7) + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (lpm - 50.0).powi(2) / (20.0 + (lpm - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * cpm;
    let sh = 1.0 + 0.015 * cpm * t;
    let rt = -(2.0 * d_theta).to_radians().sin() * rc;
    let (x, y, z) = (dlp / sl, dcp / sc, dhp_big / sh);
    (x * x + y * y + z * z + rt * y * z).sqrt() as f32
}

/// CIEDE2000 distance between two sRGB colours as seen with `cvd`.
pub fn distance(a: [f32; 3], b: [f32; 3], cvd: Cvd) -> f32 {
    delta_e2000(lab(simulate(a, cvd)), lab(simulate(b, cvd)))
}

/// Minimum CIEDE2000 distance for colours told apart by colour alone (team colours).
pub const MIN_TEAM_DE: f32 = 10.0;
/// Minimum distance for HUD state colours (also carried by position, length or text).
pub const MIN_STATE_DE: f32 = 12.0;

/// HUD / team colours in effect for one accessibility mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HudPalette {
    pub teams: [[f32; 3]; 8],
    /// Health bar: high (> 55 %), mid, low (< 25 %).
    pub hp: [[f32; 3]; 3],
    pub mass: [f32; 3],
    pub energy: [f32; 3],
    /// Minimap radar blip of an unidentified contact.
    pub radar_blip: [f32; 3],
    /// Status text "good" / "bad" (also spelled out in the text itself).
    pub good: [f32; 3],
    pub bad: [f32; 3],
}

/// Okabe–Ito team colours (Phase 39). Phase 90 audit: slot 8 was Okabe–Ito grey
/// (`0.60, 0.60, 0.60`), which collapses with slot 4 (reddish purple) under deuteranopia
/// (CIEDE2000 5.9); a cool near-white keeps every pair ≥ 10.8 under all simulations.
pub const COLORBLIND_TEAMS: [[f32; 3]; 8] = [
    [0.00, 0.45, 0.70],
    [0.90, 0.62, 0.00],
    [0.00, 0.62, 0.45],
    [0.80, 0.47, 0.65],
    [0.34, 0.71, 0.91],
    [0.95, 0.90, 0.25],
    [0.84, 0.37, 0.00],
    [0.90, 0.95, 0.95],
];

/// The standard (faction / slot) palette.
pub const STANDARD: HudPalette = HudPalette {
    teams: [
        [0.22, 0.56, 0.98],
        [0.94, 0.24, 0.22],
        [0.20, 0.84, 0.44],
        [0.96, 0.80, 0.22],
        [0.80, 0.40, 0.95],
        [0.98, 0.55, 0.15],
        [0.30, 0.90, 0.92],
        [0.90, 0.90, 0.90],
    ],
    hp: [[0.22, 0.92, 0.35], [0.95, 0.78, 0.18], [0.95, 0.22, 0.20]],
    mass: [0.24, 0.86, 0.44],
    energy: [0.96, 0.80, 0.22],
    // Phase 90 audit: the old red blip (0.96, 0.30, 0.25) was CIEDE2000 2.9 from the red team
    // colour even with normal vision; both palettes now use the rimmed dark blip.
    radar_blip: [0.40, 0.30, 0.35],
    good: [0.42, 0.86, 0.42],
    bad: [0.95, 0.38, 0.30],
};

/// The colour-blind safe palette (`colorblind=true`).
pub const COLORBLIND: HudPalette = HudPalette {
    teams: COLORBLIND_TEAMS,
    hp: [[0.34, 0.71, 0.91], [0.95, 0.90, 0.25], [0.84, 0.37, 0.00]],
    mass: [0.34, 0.71, 0.91],
    energy: [0.95, 0.90, 0.25],
    radar_blip: [0.40, 0.30, 0.35],
    good: [0.34, 0.71, 0.91],
    bad: [0.90, 0.62, 0.00],
};

/// The palette for the active `colorblind` setting.
pub fn hud_palette() -> &'static HudPalette {
    if crate::settings::colorblind() { &COLORBLIND } else { &STANDARD }
}

pub fn rgba(c: [f32; 3], a: f32) -> [f32; 4] {
    [c[0], c[1], c[2], a]
}

/// One audited pair.
#[derive(Debug, Clone, PartialEq)]
pub struct PairResult {
    pub set: &'static str,
    pub a: String,
    pub b: String,
    pub cvd: Cvd,
    pub de: f32,
    pub min: f32,
}

impl PairResult {
    pub fn ok(&self) -> bool {
        self.de >= self.min
    }
}

fn pairs(out: &mut Vec<PairResult>, set: &'static str, items: &[(String, [f32; 3])], min: f32, cvds: &[Cvd]) {
    for (i, (na, ca)) in items.iter().enumerate() {
        for (nb, cb) in &items[i + 1..] {
            for &cvd in cvds {
                out.push(PairResult { set, a: na.clone(), b: nb.clone(), cvd, de: distance(*ca, *cb, cvd), min });
            }
        }
    }
}

/// Every pair of `pal` the player has to tell apart, under every simulated vision type.
pub fn audit(pal: &HudPalette) -> Vec<PairResult> {
    let mut out = Vec::new();
    let teams: Vec<(String, [f32; 3])> =
        pal.teams.iter().enumerate().map(|(i, c)| (format!("team{}", i + 1), *c)).collect();
    pairs(&mut out, "teams", &teams, MIN_TEAM_DE, &Cvd::ALL);
    let hp =
        vec![("hp_high".to_string(), pal.hp[0]), ("hp_mid".to_string(), pal.hp[1]), ("hp_low".to_string(), pal.hp[2])];
    pairs(&mut out, "health", &hp, MIN_STATE_DE, &Cvd::ALL);
    pairs(&mut out, "economy", &[("mass".into(), pal.mass), ("energy".into(), pal.energy)], MIN_STATE_DE, &Cvd::ALL);
    pairs(&mut out, "status", &[("good".into(), pal.good), ("bad".into(), pal.bad)], MIN_STATE_DE, &Cvd::ALL);
    // The radar blip has to stand out from every team colour on the minimap.
    for (name, c) in &teams {
        for cvd in Cvd::ALL {
            out.push(PairResult {
                set: "radar",
                a: "radar_blip".into(),
                b: name.clone(),
                cvd,
                de: distance(pal.radar_blip, *c, cvd),
                min: MIN_STATE_DE,
            });
        }
    }
    out
}

/// `farust colorblind-audit [--json]`.
pub fn cmd_colorblind_audit(args: &[String]) -> Result<(), String> {
    let json = args.iter().any(|a| a == "--json");
    let mut failed_cb = 0;
    let mut json_out = String::from("{\"format\":\"farust-colorblind-audit-1\",\"palettes\":[");
    for (pi, (name, pal)) in [("standard", &STANDARD), ("colorblind", &COLORBLIND)].into_iter().enumerate() {
        let res = audit(pal);
        if json {
            if pi > 0 {
                json_out.push(',');
            }
            json_out.push_str(&format!("{{\"palette\":\"{name}\",\"pairs\":["));
            for (i, r) in res.iter().enumerate() {
                if i > 0 {
                    json_out.push(',');
                }
                json_out.push_str(&format!(
                    "{{\"set\":\"{}\",\"a\":\"{}\",\"b\":\"{}\",\"cvd\":\"{}\",\"de\":{:.2},\"min\":{:.1},\"ok\":{}}}",
                    r.set,
                    r.a,
                    r.b,
                    r.cvd.name(),
                    r.de,
                    r.min,
                    r.ok()
                ));
            }
            json_out.push_str("]}");
            if name == "colorblind" {
                failed_cb = res.iter().filter(|r| !r.ok()).count();
            }
            continue;
        }
        println!("palette: {name}");
        for set in ["teams", "health", "economy", "status", "radar"] {
            for cvd in Cvd::ALL {
                let rs: Vec<&PairResult> = res.iter().filter(|r| r.set == set && r.cvd == cvd).collect();
                let Some(worst) = rs.iter().min_by(|a, b| a.de.total_cmp(&b.de)) else {
                    continue;
                };
                let fails = rs.iter().filter(|r| !r.ok()).count();
                println!(
                    "  {set:<8} {:<13} min dE00 {:>5.1} ({} vs {}) need {:>4.1}  {}",
                    cvd.name(),
                    worst.de,
                    worst.a,
                    worst.b,
                    worst.min,
                    if fails == 0 { "OK".to_string() } else { format!("{fails} pair(s) below") }
                );
            }
        }
        if name == "colorblind" {
            failed_cb = res.iter().filter(|r| !r.ok()).count();
        }
    }
    if json {
        json_out.push_str("]}");
        println!("{json_out}");
    } else {
        println!(
            "colour-blind palette: {}",
            if failed_cb == 0 {
                "all pairs distinguishable".to_string()
            } else {
                format!("{failed_cb} failing pair(s)")
            }
        );
    }
    if failed_cb > 0 {
        Err(format!("{failed_cb} colour-blind palette pair(s) below the minimum distance"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciede2000_matches_published_reference_pairs() {
        // Sharma, Wu & Dalal (2005) test data, pairs 1, 7 and 17.
        let d = delta_e2000([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485]);
        assert!((d - 2.0425).abs() < 1e-3, "{d}");
        let d = delta_e2000([50.0, 0.0, 0.0], [50.0, -1.0, 2.0]);
        assert!((d - 2.3669).abs() < 1e-3, "{d}");
        let d = delta_e2000([50.0, 2.5, 0.0], [73.0, 25.0, -18.0]);
        assert!((d - 27.1492).abs() < 1e-3, "{d}");
    }

    #[test]
    fn simulation_collapses_red_green_but_keeps_greys() {
        let grey = [0.5, 0.5, 0.5];
        for cvd in Cvd::ALL {
            let s = simulate(grey, cvd);
            assert!(s.iter().all(|c| (c - 0.5).abs() < 0.02), "{cvd:?} {s:?}");
        }
        let (red, green) = ([0.80, 0.25, 0.20], [0.40, 0.55, 0.20]);
        let normal = distance(red, green, Cvd::Normal);
        let deutan = distance(red, green, Cvd::Deuteranopia);
        assert!(normal > 30.0 && deutan < normal * 0.5, "normal {normal} deutan {deutan}");
    }

    #[test]
    fn colorblind_palette_passes_every_pair_under_every_simulation() {
        let fails: Vec<_> = audit(&COLORBLIND).into_iter().filter(|r| !r.ok()).collect();
        assert!(fails.is_empty(), "{fails:#?}");
        // The standard palette is the reason the mode exists: its states collapse.
        assert!(audit(&STANDARD).iter().any(|r| !r.ok() && r.cvd != Cvd::Normal));
        // Normal vision: the standard palette is fine.
        let normal_fails: Vec<_> = audit(&STANDARD).into_iter().filter(|r| !r.ok() && r.cvd == Cvd::Normal).collect();
        assert!(normal_fails.is_empty(), "{normal_fails:#?}");
    }

    #[test]
    fn hud_palette_follows_the_setting_and_team_colours_match_the_renderer() {
        // Phase 140: the renderer's colour-blind army colours are this palette, slot by slot.
        assert_eq!(COLORBLIND.teams, crate::readability::assign_army_colours(&[(0, None), (1, None)], true));
        assert_eq!(hud_palette(), &STANDARD, "tests run with default settings");
    }
}
