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
        return;
    }
    let (Ok(cat), Ok(map)) = (Catalog::load(&game_dir), MapContext::load(&game_dir, "SCMP_001")) else {
        return;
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
        return;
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

/// Phase 159: links are fine wires (FA beam thickness 0.015–0.05 m), not the old 0.26–1.15 m
/// bars: the core stays under 0.12 m wide at every zoom and emphasis, and the drawn geometry
/// of a 4 m link spans no more than a node's width across the link.
#[test]
fn links_are_fine_wires() {
    for f in LinkFaction::ALL {
        for zb in [1.0, 2.0, 3.2] {
            let w = link_half_width(f.fallback_thickness(), zb, 1.0);
            assert!(w * 2.0 <= 0.12 && w > 0.0, "{f:?} zb {zb}: core {}", w * 2.0);
            assert!(link_half_width(f.fallback_thickness(), zb, 1.5) * 2.0 <= 0.18);
        }
    }
    let scmap = crate::ground_audit::synthetic_scmap(0.0);
    let (mut v, mut i) = (Vec::new(), Vec::new());
    append_link(&mut v, &mut i, &scmap, (100.0, 100.0), (104.0, 100.0), [0.2, 0.2, 1.0, 0.8], 0.015, 3.2, 1.5);
    let zs: Vec<f32> = v.iter().map(|p| p.position[2]).collect();
    let across = zs.iter().cloned().fold(f32::MIN, f32::max) - zs.iter().cloned().fold(f32::MAX, f32::min);
    assert!(across <= 0.7, "link footprint across the wire: {across} m");
}
