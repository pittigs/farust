//! Phase 145 tests: flush snapping, link hubs, placement / unit-view text and the scripted
//! reproduction through the interactive session (synthetic catalog always; FA data gated).

use super::*;
use crate::pathfinding::PathGrid;
use crate::skirmish::{ArmySetup, Catalog, Command, MapContext};

/// Test catalog with FA-like categories: `RF` land factory (SIZE16, 8×8), `RP` T1 power
/// generator (SIZE4, 2×2, T1 pgen buffs), `RM` extractor (2×2), `RMS` mass storage (2×2).
fn catalog() -> Catalog {
    let mut cat = crate::skirmish::tests::test_catalog();
    for (id, size) in [("RF", "SIZE16"), ("RP", "SIZE4"), ("RM", "SIZE4")] {
        let t = cat.types.get_mut(id).unwrap();
        t.ext.categories.extend(["STRUCTURE".to_string(), size.to_string(), "UEF".to_string()]);
    }
    {
        let f = cat.types.get_mut("RF").unwrap();
        f.footprint_cells = (5, 5);
        f.skirt_cells = (8, 8);
        f.size = [5 * SCALE, 3 * SCALE, 5 * SCALE];
        f.ext.has_buildable_category = true;
    }
    for id in ["RP", "RM"] {
        let t = cat.types.get_mut(id).unwrap();
        t.footprint_cells = (1, 1);
        t.skirt_cells = (2, 2);
        t.size = [SCALE, SCALE, SCALE];
    }
    cat.types.get_mut("RP").unwrap().ext.adjacency = Some("T1PowerGeneratorAdjacencyBuffs".into());
    let mut ms = cat.get("RP").unwrap().clone();
    ms.id = "RMS".into();
    ms.role = Role::MassStorage;
    ms.energy_per_tick = 0;
    ms.storage_mass = 500 * SCALE;
    ms.ext.adjacency = Some("T1MassStorageAdjacencyBuffs".into());
    cat.types.insert("RMS".into(), ms);
    cat.factions[0].mass_storage = "RMS".into();
    cat
}

fn world(mass_points: Vec<(i64, i64)>) -> Skirmish {
    Skirmish::new(
        catalog(),
        PathGrid::new(64, 64, 4 * SCALE),
        (256 * SCALE, 256 * SCALE),
        mass_points,
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (90 * SCALE, 100 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (230 * SCALE, 230 * SCALE), team: 1 },
        ],
        145,
    )
    .unwrap()
}

#[test]
fn hand_placement_next_to_a_factory_snaps_flush_and_gets_the_bonus() {
    let mut w = world(vec![]);
    let fac_pos = (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2);
    let fac = w.spawn_unit(0, "RF", fac_pos).unwrap();
    w.step();
    let s = PlaySession::new(w, 0, false, 1);
    let fb = s.world.unit(fac).unwrap().footprint_box();
    // Without Phase 145 the plain grid leaves gaps / blocks for most of a ±1 m aim.
    let grid = sweep_flush(&s, "RP", fb, false);
    assert!(grid.1 > 0 && grid.0 < 21, "plain grid snap leaves gaps: {grid:?}");
    // The session snap (ghost + click) is flush for every cursor within ±1 m.
    assert_eq!(sweep_flush(&s, "RP", fb, true), (21, 0, 0));
    // A cursor 1.4 m beyond the flush spot still snaps flush; 3 m out is left alone.
    let near = s.snap_single_build_pos("RP", (fb.x1 + SCALE + 1_400, fb.z0 + 2_300));
    assert!(RectBox::from_center(near.0, near.1, (SCALE, SCALE)).touches_edge(&fb), "{near:?}");
    let far = s.snap_single_build_pos("RP", (fb.x1 + SCALE + 3_000, fb.z0 + 2_300));
    assert!(!RectBox::from_center(far.0, far.1, (SCALE, SCALE)).touches_edge(&fb), "{far:?}");
    // Something that exchanges nothing with a factory (a mass storage) is not magnetised.
    let st = s.snap_single_build_pos("RMS", (fb.x1 + SCALE + 700, fb.z0 + 2_300));
    assert_eq!(st, s.world.snap_build_pos("RMS", fb.x1 + SCALE + 700, fb.z0 + 2_300));
    // North side, along-edge clamped so the shared edge stays positive (no corner contact).
    let corner = s.snap_single_build_pos("RP", (fb.x1 + 600, fb.z0 - SCALE - 500));
    let cb = RectBox::from_center(corner.0, corner.1, (SCALE, SCALE));
    assert!(cb.touches_edge(&fb), "corner aim snaps onto an edge: {corner:?}");
}

/// The scripted reproduction on the synthetic catalog: everything through
/// `issue_left_click_action` + `step_sim`, numbers as the economy bar shows them.
#[test]
fn scripted_session_shows_factory_saving_in_the_economy_bar_and_removes_it() {
    let mex_pos = (80 * SCALE + SCALE / 2, 110 * SCALE + SCALE / 2);
    let w = world(vec![mex_pos]);
    let r = repro_faction(w, "test").unwrap();
    assert!(r.pgen_touches, "hand-placed pgen touches the factory: {}", render_repro(&r));
    assert!(r.storage_touches, "hand-placed storage touches the extractor: {}", render_repro(&r));
    let busy = r.step("factory producing").unwrap();
    let with = r.step("T1 pgen placed").unwrap();
    let gone = r.step("pgen destroyed").unwrap();
    assert!(busy.bar.energy_out > 0.0, "{}", render_repro(&r));
    assert_eq!(with.adj_ppm, 984_375, "-1.5625 % E build on a SIZE16 factory");
    let expect = busy.receiver.3 * 0.984_375;
    assert!((with.receiver.3 - expect).abs() < 0.02, "factory drain {} vs {expect}", with.receiver.3);
    assert!(with.bar.energy_out < busy.bar.energy_out, "bar drain drops: {}", render_repro(&r));
    assert!(with.bar_adj.1.ends_with("+3.9"), "bar shows the saving: {:?}", with.bar_adj);
    assert_eq!(gone.adj_ppm, crate::skirmish::ADJ_PPM);
    assert!((gone.receiver.3 - busy.receiver.3).abs() < 1e-3, "drain back after the pgen died: {}", render_repro(&r));
    let mex = r.step("T1 extractor built").unwrap();
    let mex_st = r.step("mass storage placed").unwrap();
    let mex_gone = r.step("storage destroyed").unwrap();
    assert_eq!(mex_st.adj_ppm, 1_125_000, "+12.5 % M output");
    assert!(mex_st.receiver.0 > mex.receiver.0 * 1.12, "{}", render_repro(&r));
    assert!(mex_st.bar.mass_in > mex.bar.mass_in);
    assert!((mex_gone.receiver.0 - mex.receiver.0).abs() < 1e-3);
    // Ghost text names the receiver and the saving now; unit view lists both sides.
    assert!(r.pgen_ghost.iter().any(|l| l.contains("-1.56% ") && l.contains("(+3.91 E/s ")), "{:?}", r.pgen_ghost);
    assert!(r.storage_ghost.iter().any(|l| l.contains("+12.5% ") && l.contains(" M/s ")), "{:?}", r.storage_ghost);
    assert!(r.factory_view.iter().any(|l| l.contains(": -1.56% ")), "{:?}", r.factory_view);
    assert!(r.factory_view.iter().any(|l| l.contains(": +") && l.ends_with(" E/s")), "{:?}", r.factory_view);
    assert!(r.extractor_view.iter().any(|l| l.contains(": +12.5% ")), "{:?}", r.extractor_view);
}

#[test]
fn link_hubs_sit_on_the_mesh_edges_facing_each_other() {
    // 8×8 factory box with a 5×5 mesh; 2×2 pgen flush east of it, 1×1 mesh.
    let fac = RectBox::from_center(100_500, 100_500, (4_000, 4_000));
    let pg = RectBox::from_center(105_500, 98_500, (1_000, 1_000));
    let (a, b) = link_hubs(fac, (2_500, 2_500), pg, (500, 500)).unwrap();
    assert_eq!(a, (103_000, 98_500), "factory hub on its mesh edge, middle of the shared edge");
    assert_eq!(b, (105_000, 98_500), "pgen hub on its mesh edge facing the factory");
    // Reverse order mirrors it; north contact uses z.
    assert_eq!(link_hubs(pg, (500, 500), fac, (2_500, 2_500)).unwrap(), (b, a));
    let north = RectBox::from_center(100_500, 95_500, (1_000, 1_000));
    let (n, f) = link_hubs(north, (500, 500), fac, (2_500, 2_500)).unwrap();
    assert_eq!((n, f), ((100_500, 96_000), (100_500, 98_000)));
    // Corner or gap: no link.
    assert!(
        link_hubs(fac, (2_500, 2_500), RectBox::from_center(105_500, 105_500, (1_000, 1_000)), (500, 500)).is_none()
    );
    assert!(
        link_hubs(fac, (2_500, 2_500), RectBox::from_center(106_500, 100_500, (1_000, 1_000)), (500, 500)).is_none()
    );
}

#[test]
fn pairs_follow_the_sim_contact_rule_and_the_fa_table() {
    let mut w = world(vec![]);
    let fac = w.spawn_unit(0, "RF", (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2)).unwrap();
    let fb = w.unit(fac).unwrap().footprint_box();
    let pg = w.spawn_unit(0, "RP", (fb.x1 + SCALE, fb.z0 + SCALE)).unwrap();
    // Diagonal corner: no pair. Gap of 1 m: no pair. Enemy structure flush: no pair.
    w.spawn_unit(0, "RP", (fb.x0 - SCALE, fb.z0 - SCALE)).unwrap();
    w.spawn_unit(0, "RP", (fb.x0 - 2 * SCALE, fb.z0 + 3 * SCALE)).unwrap();
    w.spawn_unit(1, "BP", (fb.x0 + 3 * SCALE, fb.z1 + SCALE)).unwrap();
    // A storage next to the pgen gives it nothing it can use (no E output buff from mass storage).
    w.step();
    let pairs = crate::skirmish::adjacency::adjacency_pairs(&w);
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!((pairs[0].giver, pairs[0].receiver), (pg, fac));
    assert_eq!(pairs[0].effects, vec![AdjPairEffect { affect: AdjAffect::EnergyActive, delta_ppm: -15_625 }]);
    // The sim agrees.
    assert_eq!(w.unit(fac).unwrap().adj.energy_build_ppm, 984_375);
    assert!(pair_hubs(&w, pg, fac).is_some());
}

#[test]
fn economy_bar_suffix_and_army_gain() {
    assert_eq!(bar_suffix(0.0), "");
    assert_eq!(bar_suffix(0.01), "");
    assert!(bar_suffix(0.31).ends_with("+0.3"));
    assert!(bar_suffix(250.0).ends_with("+250"));
    assert!(bar_suffix(-2.0).ends_with("-2.0"));
    assert_eq!(fmt_gain(0.0, 0.3125), "+0.31 E/s");
    assert_eq!(fmt_gain(1.25, -12.0), "+1.25 M/s -12 E/s");
    let mut w = world(vec![]);
    let fac = w.spawn_unit(0, "RF", (100 * SCALE + SCALE / 2, 100 * SCALE + SCALE / 2)).unwrap();
    let fb = w.unit(fac).unwrap().footprint_box();
    for k in 0..4 {
        w.spawn_unit(0, "RP", (fb.x1 + SCALE, fb.z0 + SCALE + 2 * k * SCALE)).unwrap();
    }
    w.issue(0, Command::Produce { factory: fac, unit_type: "RT".into(), count: 5 });
    w.bench_set_resources(0, 1_000 * SCALE, 10_000 * SCALE);
    for _ in 0..3 {
        w.step();
    }
    let (_, ge) = army_adj_gain(&w, 0);
    let drain = crate::ui_parity::unit_econ_with(&w, w.unit(fac).unwrap(), &AdjState::NEUTRAL).energy_out;
    assert!(drain > 0.0);
    assert!((ge - drain * 0.0625).abs() < 0.02, "4 pgens save 6.25 % of {drain}: {ge}");
}

/// FA data: the reproduction for all four factions on SCMP_001 (skips without an install).
#[test]
fn fa_factions_scripted_reproduction() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("units.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let (Ok(cat), Ok(map)) = (Catalog::load(&game_dir), MapContext::load(&game_dir, "SCMP_001")) else {
        return crate::test_support::skip::skip_no_fa();
    };
    for key in ["uef", "cybran", "aeon", "seraphim"] {
        let fi = cat.faction_index(key).unwrap();
        let w = Skirmish::on_map(cat.clone(), &map, &[(0, fi), (1, fi)], 7).unwrap();
        let r = repro_faction(w, key).unwrap();
        let txt = render_repro(&r);
        assert!(r.pgen_touches && r.storage_touches, "{txt}");
        assert_eq!(r.sweep_session, (21, 0, 0), "{txt}");
        let busy = r.step("factory producing").unwrap();
        let with = r.step("T1 pgen placed").unwrap();
        let gone = r.step("pgen destroyed").unwrap();
        assert_eq!(with.adj_ppm, 984_375, "{txt}");
        assert!(with.bar.energy_out < busy.bar.energy_out - 0.2, "{txt}");
        assert!((gone.receiver.3 - busy.receiver.3).abs() < 1e-3, "{txt}");
        let mex = r.step("T1 extractor built").unwrap();
        let st = r.step("mass storage placed").unwrap();
        // The bar drain goes back up by exactly the saving when the pgen dies.
        let saving = busy.receiver.3 - with.receiver.3;
        assert!((gone.bar.energy_out - st.bar.energy_out - saving).abs() < 1e-3, "{txt}");
        assert_eq!(st.adj_ppm, 1_125_000, "{txt}");
        assert!(st.bar.mass_in > mex.bar.mass_in, "{txt}");
        assert!(!r.pgen_ghost.is_empty() && !r.factory_view.is_empty() && !r.extractor_view.is_empty(), "{txt}");
    }
}

/// FA data: the link colours and wire thickness come from the install's beam blueprints.
#[test]
fn fa_link_colours_from_install() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("effects.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let t = load_link_style(&game_dir);
    // adjacency_uef_beam_01: (0.2, 0.2, 1); cybran: (1, 0.2, 0.2); aeon: (0.2, 0.5, 0.8).
    assert_eq!(t[0].rgb, [0.2, 0.2, 1.0]);
    assert_eq!(t[1].rgb, [1.0, 0.2, 0.2]);
    let a = t[2].rgb;
    assert!((a[0] - 0.25).abs() < 1e-5 && (a[1] - 0.625).abs() < 1e-5 && (a[2] - 1.0).abs() < 1e-6);
    // Phase 159: `Thickness` 0.015 / 0.025 / 0.05 (the fallbacks are the same stock values).
    for f in [LinkFaction::Uef, LinkFaction::Cybran, LinkFaction::Aeon] {
        let i = LinkFaction::ALL.iter().position(|x| *x == f).unwrap();
        assert!((t[i].thickness - f.fallback_thickness()).abs() < 1e-6, "{f:?}: {}", t[i].thickness);
    }
}

/// Phase 159 / 162: links are fine wires, not bars, and never vanish: the core is FA's beam
/// thickness (capped at 0.12 m full width) or ~1.3 screen pixels, whichever is wider, at every
/// zoom from a close-up to beyond FA's default play distance.
#[test]
fn links_are_fine_wires() {
    for f in LinkFaction::ALL {
        for px_m in [0.002, 0.01, 0.05, 0.17, 0.3] {
            let view = LinkView { px_m, fade: 1.0 };
            let w = link_half_width(f.fallback_thickness(), view, 1.0);
            assert!(w >= LINK_MIN_HALF_PX * px_m - 1e-7, "{f:?} px_m {px_m}: core {w} m is sub-pixel");
            assert!(w <= LINK_MAX_HALF_M.max(LINK_MIN_HALF_PX * px_m) + 1e-7, "{f:?} px_m {px_m}: core {w} m");
            // Thicker than the FA beam only where the beam would drop under the pixel floor.
            if px_m <= 0.002 {
                assert!((w - f.fallback_thickness() * 0.5).abs() < 1e-7, "{f:?}: FA thickness at close range");
            }
        }
    }
    // A 4 m link's drawn geometry stays a narrow corridor: nothing strays further from the hub
    // line than FA's route bend plus a terminal and its glow.
    let scmap = crate::ground_audit::synthetic_scmap(0.0);
    let view = LinkView { px_m: 0.01, fade: 1.0 };
    for f in LinkFaction::ALL {
        let (mut v, mut i) = (Vec::new(), Vec::new());
        let mut draw = test_draw(view);
        append_link(
            &mut v,
            &mut i,
            &mut draw,
            &scmap,
            (100.0, 100.0),
            (104.0, 100.0),
            fallback_look(f, 0.8),
            view,
            1.5,
        );
        let across = |zs: Vec<f32>| zs.iter().map(|z| (z - 100.0).abs()).fold(0.0f32, f32::max);
        let solid = across(v.iter().map(|p| p.position[2]).collect());
        let glow = across(draw.fx_verts.iter().map(|p| p.position[2]).collect());
        // Aeon / Seraphim bow by 0.1365 × 4 m = 0.55 m mid-link.
        assert!(solid <= 0.75 && glow <= 0.8, "{f:?}: footprint across the link {solid} / {glow} m");
        assert!(!v.is_empty() && !draw.fx_verts.is_empty(), "{f:?}: solid and glow parts drawn");
    }
}

fn fallback_look(f: LinkFaction, alpha: f32) -> LinkLook {
    let style =
        LinkStyle { rgb: f.fallback_rgb(), thickness: f.fallback_thickness(), node_half: f.fallback_node_half() };
    LinkLook { faction: f, style, alpha }
}

/// A camera straight above the test links (right = +x, up = -z on screen).
fn test_draw(view: LinkView) -> LinkDraw {
    LinkDraw::new(view, [102.0, 60.0, 100.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0])
}

fn dist2(a: (f32, f32), b: (f32, f32)) -> f32 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Phase 162: FA's per-faction routes (`CreateAdjacencyBeams` midpoint layout): UEF a straight
/// trace stepping across the middle, Cybran a skewed crossing, Aeon / Seraphim an arc.
#[test]
fn link_routes_follow_fa_node_layouts() {
    let (g, r) = ((10.0, 20.0), (13.0, 20.0)); // 3 m along +x
    for seed in [0u64, 1] {
        // UEF: 4 points, all spans axis-aligned, a 2 × 0.1225 m step across at the midpoint.
        let u = link_route(LinkFaction::Uef, g, r, seed);
        assert_eq!(u.len(), 4);
        assert!((u[0].0 - g.0).abs() < 1e-5 && (u[3].0 - r.0).abs() < 1e-5);
        assert!((u[0].1 - g.1).abs() - UEF_JOG < 1e-5 && (u[3].1 - r.1).abs() - UEF_JOG < 1e-5);
        assert!((u[1].0 - 11.5).abs() < 1e-5 && (u[2].0 - 11.5).abs() < 1e-5);
        assert!((dist2(u[1], u[2]) - 2.0 * UEF_JOG).abs() < 1e-5, "UEF step {:?}", u);
        assert!((u[0].1 - u[1].1).abs() < 1e-6 && (u[2].1 - u[3].1).abs() < 1e-6, "UEF spans are straight traces");
        // Ends sit on opposite sides of the hub line.
        assert!((u[0].1 - g.1) * (u[3].1 - g.1) < 0.0);

        // Cybran: nodes 0.35 m .. 0.48 × length in from each hub, offsets 0.2–0.35 × that.
        let c = link_route(LinkFaction::Cybran, g, r, seed);
        assert_eq!(c.len(), 4);
        let along = c[1].0 - c[0].0;
        assert!((0.35 - 1e-5..=3.0 * 0.48 + 1e-5).contains(&along), "Cybran node {along} m in");
        let off = (c[0].1 - g.1).abs();
        assert!(off >= along * 0.2 - 1e-5 && off <= along * 0.35 + 1e-5, "Cybran offset {off} for {along}");
        assert!((c[1].1 - g.1) * (c[2].1 - g.1) < 0.0, "Cybran's middle span crosses the hub line");

        // Aeon: 3 nodes at the quarter points, bowed 0.27 / 0.39 / 0.27 × 0.35 × length.
        let a = link_route(LinkFaction::Aeon, g, r, seed);
        assert_eq!(a.len(), 5);
        assert_eq!((a[0], a[4]), (g, r), "Aeon / Seraphim keep the hubs");
        for (k, mul) in [(1, 0.27f32), (2, 0.39), (3, 0.27)] {
            assert!((a[k].0 - (g.0 + 0.75 * k as f32)).abs() < 1e-4);
            assert!(((a[k].1 - g.1).abs() - mul * 0.35 * 3.0).abs() < 1e-4, "Aeon bow at node {k}: {:?}", a[k]);
        }
        assert!(a[1..4].iter().all(|p| (p.1 - g.1).signum() == (a[2].1 - g.1).signum()), "one-sided arc");

        // Seraphim: one node under 2.5 m, three from there.
        assert_eq!(link_route(LinkFaction::Seraphim, g, (12.0, 20.0), seed).len(), 3);
        assert_eq!(link_route(LinkFaction::Seraphim, g, r, seed).len(), 5);
    }
    // The side comes from the seed; the seed from the hubs (stable frame to frame).
    let s = link_seed(g, r);
    assert_eq!(s, link_seed(g, r));
    assert_eq!(link_route(LinkFaction::Uef, g, r, s), link_route(LinkFaction::Uef, g, r, s));
    assert_ne!(link_route(LinkFaction::Uef, g, r, 0)[0], link_route(LinkFaction::Uef, g, r, 1)[0]);
    // Short links keep the UEF step inside the link; degenerate links are a straight pair.
    let short = link_route(LinkFaction::Uef, g, (10.3, 20.0), 0);
    assert!(dist2(short[1], short[2]) <= 0.3 * 0.5 + 1e-5);
    assert_eq!(link_route(LinkFaction::Aeon, g, (10.01, 20.0), 0).len(), 2);
    // Any direction: a north-south link steps along x.
    let ns = link_route(LinkFaction::Uef, g, (10.0, 24.0), 0);
    assert!((ns[1].1 - 22.0).abs() < 1e-5 && (dist2(ns[1], ns[2]) - 2.0 * UEF_JOG).abs() < 1e-5);
}

/// Phase 162: the cable hangs slightly between its posts (hubs and nodes) and is sampled finely
/// enough to follow the ground; the Aeon / Seraphim curve passes through FA's nodes.
#[test]
fn cable_sags_between_posts_and_passes_through_nodes() {
    let route = link_route(LinkFaction::Aeon, (0.0, 0.0), (4.0, 0.0), 3);
    for smooth in [false, true] {
        let st = cable_stations(&route, smooth);
        assert_eq!((st[0][0], st[0][2]), route[0]);
        let last = st[st.len() - 1];
        assert!((last[0] - 4.0).abs() < 1e-5 && last[2].abs() < 1e-5);
        for w in st.windows(2) {
            let d = ((w[1][0] - w[0][0]).powi(2) + (w[1][2] - w[0][2]).powi(2)).sqrt();
            assert!(d <= 0.4 && d > 1e-5, "station spacing {d}");
        }
        assert!(st.iter().all(|s| (0.0..=LINK_MAX_SAG + 1e-6).contains(&s[1])), "sag within bounds");
        // Every route point is a station with zero sag (the cable is held at the posts).
        for p in &route {
            assert!(
                st.iter().any(|s| (s[0] - p.0).abs() < 1e-4 && (s[2] - p.1).abs() < 1e-4 && s[1].abs() < 1e-6),
                "smooth {smooth}: post {p:?} not on the cable"
            );
        }
    }
    // A 1.4 m span sags 0.03 m/m at its middle; long spans stop at the cap.
    let st = cable_stations(&[(0.0, 0.0), (1.4, 0.0)], false);
    let deepest = st.iter().map(|s| s[1]).fold(0.0f32, f32::max);
    assert!((deepest - 1.4 * LINK_SAG_PER_M).abs() < 1e-4, "mid-span sag {deepest}");
    let st = cable_stations(&[(0.0, 0.0), (6.0, 0.0)], false);
    assert!((st.iter().map(|s| s[1]).fold(0.0f32, f32::max) - LINK_MAX_SAG).abs() < 1e-5);
}

/// Phase 162: one drawn link — a cable over the ground at post height minus the sag, the
/// receiver's terminal larger than the giver's, glow in the additive VFX pass (procedural
/// glow mode, FA hue), and nothing at strategic zoom.
#[test]
fn drawn_link_geometry() {
    let scmap = crate::ground_audit::synthetic_scmap(0.0);
    let ground = crate::play::sample_terrain_y(&scmap, 100.0, 100.0);
    let view = LinkView { px_m: 0.05, fade: 1.0 };
    let look = fallback_look(LinkFaction::Uef, 0.8);
    let g = link_geom((100.0, 100.0), (103.0, 100.0), &look, view, 1.0, |_, _| ground);
    assert!(
        g.cable.iter().all(|p| {
            p[1] <= ground + LINK_POST_LIFT + 1e-5 && p[1] >= ground + LINK_POST_LIFT - LINK_MAX_SAG - 1e-5
        })
    );
    assert!(g.receiver_r > g.giver_r && g.giver_r >= g.core * 2.2 - 1e-6 && g.node_r >= g.core * 1.7 - 1e-6);
    assert!((g.glow - g.core * LINK_HALO).abs() < 1e-6);
    assert_eq!(g.route.len(), 4);

    let (mut v, mut i) = (Vec::new(), Vec::new());
    let mut draw = test_draw(view);
    append_link(&mut v, &mut i, &mut draw, &scmap, (100.0, 100.0), (103.0, 100.0), look, view, 1.0);
    assert!(i.len() % 3 == 0 && i.iter().all(|&k| (k as usize) < v.len()));
    assert!(
        draw.fx_indices.len().is_multiple_of(3) && draw.fx_indices.iter().all(|&k| (k as usize) < draw.fx_verts.len())
    );
    assert!(v.iter().all(|p| p.position.iter().all(|c| c.is_finite())));
    // Glow: procedural additive (mode 0) in the UEF beam's hue (blue dominant).
    assert!(draw.fx_verts.iter().all(|p| p.mode == 0.0 && p.color[2] >= p.color[0] && p.color[3] > 0.0));
    // Strategic zoom: the always-on links are gone.
    let (mut v2, mut i2) = (Vec::new(), Vec::new());
    let mut far = test_draw(LinkView { px_m: 0.3, fade: 0.0 });
    let fv = far.view;
    append_link(&mut v2, &mut i2, &mut far, &scmap, (100.0, 100.0), (103.0, 100.0), look, fv, 1.0);
    assert!(v2.is_empty() && far.fx_verts.is_empty());
}

/// FA data: the node pegs take their size from the install's adjacency node meshes.
#[test]
fn fa_node_sizes_from_install() {
    let game_dir = crate::scd::default_game_dir();
    if !crate::scd::gamedata_dir(&game_dir).join("effects.scd").is_file() {
        return crate::test_support::skip::skip_no_fa();
    }
    let t = load_link_style(&game_dir);
    for f in LinkFaction::ALL {
        let i = LinkFaction::ALL.iter().position(|x| *x == f).unwrap();
        assert!((t[i].node_half - f.fallback_node_half()).abs() < 1e-3, "{f:?}: {}", t[i].node_half);
    }
}

/// SEB-117: `load_link_style` against a synthetic `effects.scd` (no FA data needed): parsed
/// beam hues/thickness win, entries match case-insensitively, and anything missing,
/// unparsable or corrupt falls back without panicking.
#[test]
fn seb117_link_style_from_synthetic_effects_scd() {
    use std::io::Write;
    let dir = std::env::temp_dir().join(format!("farust-seb117-{}", std::process::id()));
    let gamedata = dir.join("gamedata");
    std::fs::create_dir_all(&gamedata).unwrap();
    let scd_path = gamedata.join("effects.scd");
    let idx = |f: LinkFaction| LinkFaction::ALL.iter().position(|x| *x == f).unwrap();
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-5);
    let assert_fallback = |t: &[LinkStyle; 5], f: LinkFaction| {
        let s = &t[idx(f)];
        assert!(close(s.rgb, f.fallback_rgb()), "{f:?}: {:?}", s.rgb);
        assert!((s.thickness - f.fallback_thickness()).abs() < 1e-6, "{f:?}: {}", s.thickness);
        assert!((s.node_half - f.fallback_node_half()).abs() < 1e-6, "{f:?}: {}", s.node_half);
    };

    // Missing archive: every faction falls back.
    let t = load_link_style(&dir);
    for f in LinkFaction::ALL {
        assert_fallback(&t, f);
    }

    // Synthetic archive: a UEF beam (exact case, non-default values), a Cybran beam in
    // shouting case (case-insensitive match), an unparsable UEF node mesh, and no Aeon
    // beam at all.
    let beam = |id: &str, thick: f32, r: f32, g: f32, b: f32| {
        format!(
            "BeamBlueprint {{\n    BlueprintId = '{id}',\n    Thickness = {thick},\n    StartColor = {{x={r}, y={g}, z={b}, w=0.4}},\n}}\n"
        )
    };
    {
        let f = std::fs::File::create(&scd_path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opt = zip::write::SimpleFileOptions::default();
        z.start_file("effects/emitters/adjacency_uef_beam_01_emit.bp", opt).unwrap();
        z.write_all(beam("uef", 0.123, 0.2, 0.4, 0.8).as_bytes()).unwrap();
        z.start_file("EFFECTS/EMITTERS/ADJACENCY_CYBRAN_BEAM_01_EMIT.BP", opt).unwrap();
        z.write_all(beam("cybran", 0.5, 1.0, 0.5, 0.25).as_bytes()).unwrap();
        z.start_file("effects/Entities/UEFAdjacencyNode/UEFAdjacencyNode_lod0.scm", opt).unwrap();
        z.write_all(b"not a mesh").unwrap();
        z.finish().unwrap();
    }
    let t = load_link_style(&dir);
    // Parsed hues are normalised to full brightness, like the FA-gated test above.
    assert!(close(t[idx(LinkFaction::Uef)].rgb, [0.25, 0.5, 1.0]), "{:?}", t[idx(LinkFaction::Uef)].rgb);
    assert!((t[idx(LinkFaction::Uef)].thickness - 0.123).abs() < 1e-6);
    assert!(close(t[idx(LinkFaction::Cybran)].rgb, [1.0, 0.5, 0.25]), "{:?}", t[idx(LinkFaction::Cybran)].rgb);
    assert!((t[idx(LinkFaction::Cybran)].thickness - 0.5).abs() < 1e-6);
    // The broken UEF mesh keeps its fallback size; Aeon/Seraphim/Other are all fallbacks.
    assert!((t[idx(LinkFaction::Uef)].node_half - LinkFaction::Uef.fallback_node_half()).abs() < 1e-6);
    for f in [LinkFaction::Aeon, LinkFaction::Seraphim, LinkFaction::Other] {
        assert_fallback(&t, f);
    }

    // Corrupt archive: every faction falls back, no panic.
    std::fs::write(&scd_path, b"definitely not a zip").unwrap();
    let t = load_link_style(&dir);
    for f in LinkFaction::ALL {
        assert_fallback(&t, f);
    }
    std::fs::remove_dir_all(&dir).ok();
}
