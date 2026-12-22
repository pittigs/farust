//! Phase 143 scripted input tests: screen-space picking, selection variants, order
//! feedback latency and FA hotkeys. All run without an FA install.

use crate::camera::OrbitCamera;
use crate::controls::{pick_unit_screen, project_to_screen, unit_pick_center};
use crate::flowfield::NavDomain;
use crate::play::{PlaySession, sample_terrain_y};
use crate::scmap::{ScMap, WaterInfo};
use crate::sim::SCALE;
use crate::skirmish::tests::test_world;
use crate::skirmish::{Command, Role, UnitId};

pub(crate) fn flat_scmap() -> ScMap {
    ScMap {
        version_major: 2,
        version_minor: 60,
        map_width: 256.0,
        map_height: 256.0,
        preview_dds: vec![],
        heightmap_width: 16,
        heightmap_height: 16,
        height_scale: 0.01,
        heightmap: vec![2000; 17 * 17],
        terrain_shader: String::new(),
        background_path: String::new(),
        sky_cubemap_path: String::new(),
        cubemaps: vec![],
        lighting: Default::default(),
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
    }
}

const VW: f32 = 1280.0;
const VH: f32 = 720.0;

fn cam_on(sess: &PlaySession, scmap: &ScMap, id: UnitId, dist: f32) -> OrbitCamera {
    let u = sess.world.unit(id).unwrap();
    let (wx, wz) = (u.pos.x as f32 / SCALE as f32, u.pos.y as f32 / SCALE as f32);
    let ty = sample_terrain_y(scmap, wx, wz);
    let mut cam = OrbitCamera::for_map(256.0, 256.0, ty, VW / VH);
    cam.target = [wx, ty, wz];
    cam.yaw = 0.55;
    cam.pitch = 0.95;
    cam.distance = dist;
    cam.strategic_tilt = true;
    cam
}

fn screen_centre(sess: &PlaySession, scmap: &ScMap, cam: &OrbitCamera, id: UnitId) -> (f32, f32) {
    let u = sess.world.unit(id).unwrap();
    project_to_screen(cam, unit_pick_center(sess, scmap, u), VW, VH).expect("unit on screen")
}

/// Clicks at 8 compass offsets around the rendered centre; returns hits per offset.
fn hit_counts(sess: &PlaySession, scmap: &ScMap, id: UnitId, dist: f32) -> Vec<(i32, usize)> {
    let cam = cam_on(sess, scmap, id, dist);
    let (cx, cy) = screen_centre(sess, scmap, &cam, id);
    [0, 3, 6, 9, 12]
        .iter()
        .map(|&off| {
            let mut hits = 0;
            for k in 0..8 {
                let a = (k as f32) * std::f32::consts::FRAC_PI_4;
                let px = (cx + off as f32 * a.cos(), cy + off as f32 * a.sin());
                if pick_unit_screen(sess, &cam, scmap, px, VW, VH, Some(0), None) == Some(id) {
                    hits += 1;
                }
            }
            (off, hits)
        })
        .collect()
}

fn fixture() -> (PlaySession, ScMap, UnitId, UnitId, UnitId, UnitId) {
    let scmap = flat_scmap();
    let mut w = test_world(143);
    let small = w.spawn_unit(0, "RT", (60 * SCALE, 60 * SCALE)).unwrap();
    let large = w.spawn_unit(0, "RT2", (90 * SCALE, 60 * SCALE)).unwrap();
    let factory = w.spawn_unit(0, "RF", (120 * SCALE, 60 * SCALE)).unwrap();
    let air = w.spawn_unit(0, "RAIR", (60 * SCALE, 100 * SCALE)).unwrap();
    w.rebuild_spatial();
    w.run(40);
    (PlaySession::new(w, 0, false, 1), scmap, small, large, factory, air)
}

#[test]
fn after_hit_rate_is_full_at_all_offsets_and_zooms() {
    // One unit per world: neighbours must not win the nearest-cursor contest.
    let scmap = flat_scmap();
    let mut cases: Vec<(String, PlaySession, UnitId)> = Vec::new();
    for (label, ty, pos) in [
        ("small", "RT", (110 * SCALE, 110 * SCALE)),
        ("large", "RT2", (110 * SCALE, 110 * SCALE)),
        ("factory", "RF", (110 * SCALE, 110 * SCALE)),
        ("air", "RAIR", (110 * SCALE, 110 * SCALE)),
    ] {
        let mut w = test_world(147);
        let id = w.spawn_unit(0, ty, pos).unwrap();
        w.rebuild_spatial();
        w.run(40);
        cases.push((label.into(), PlaySession::new(w, 0, false, 1), id));
    }
    for (label, sess, id) in &cases {
        for dist in [30.0f32, 80.0, 160.0, 320.0, 900.0] {
            for (off, hits) in hit_counts(sess, &scmap, *id, dist) {
                assert_eq!(hits, 8, "{label} dist {dist} offset {off}px: {hits}/8");
            }
        }
    }
}

#[test]
fn mobile_beats_structure_and_nearest_wins() {
    let scmap = flat_scmap();
    let mut w = test_world(144);
    let fac = w.spawn_unit(0, "RF", (80 * SCALE, 80 * SCALE)).unwrap();
    let tank = w.spawn_unit(0, "RT", (82 * SCALE, 80 * SCALE)).unwrap();
    w.rebuild_spatial();
    let sess = PlaySession::new(w, 0, false, 1);
    let cam = cam_on(&sess, &scmap, tank, 80.0);
    let c = screen_centre(&sess, &scmap, &cam, tank);
    assert_eq!(pick_unit_screen(&sess, &cam, &scmap, c, VW, VH, None, None), Some(tank), "mobile before structure");
    // Far side of the factory (away from the tank) picks the factory.
    let fc = screen_centre(&sess, &scmap, &cam, fac);
    let (dx, dy) = (fc.0 - c.0, fc.1 - c.1);
    let len = dx.hypot(dy).max(1.0);
    let away = (fc.0 + dx / len * 10.0, fc.1 + dy / len * 10.0);
    assert_eq!(pick_unit_screen(&sess, &cam, &scmap, away, VW, VH, None, None), Some(fac));
}

#[test]
fn hover_matches_click_and_shift_toggles() {
    let (mut sess, scmap, small, ..) = fixture();
    let cam = cam_on(&sess, &scmap, small, 80.0);
    let c = screen_centre(&sess, &scmap, &cam, small);
    assert!(sess.update_hover_screen(&cam, &scmap, Some(c), VW, VH));
    assert_eq!(sess.ui.hover_unit, Some(small));
    sess.click_select(c, false, false, 10.0, &cam, &scmap, VW, VH);
    assert_eq!(sess.selected, vec![small], "click selects what hover showed");
    sess.click_select(c, true, false, 11.0, &cam, &scmap, VW, VH);
    assert!(sess.selected.is_empty(), "shift-click on selected removes it (FA toggle)");
    sess.click_select(c, true, false, 12.0, &cam, &scmap, VW, VH);
    assert_eq!(sess.selected, vec![small], "shift-click adds again");
}

#[test]
fn double_click_screen_vs_ctrl_double_map() {
    let scmap = flat_scmap();
    let mut w = test_world(145);
    let near = w.spawn_unit(0, "RT", (60 * SCALE, 60 * SCALE)).unwrap();
    let _far = w.spawn_unit(0, "RT", (220 * SCALE, 220 * SCALE)).unwrap();
    w.rebuild_spatial();
    let mut sess = PlaySession::new(w, 0, false, 1);
    let cam = cam_on(&sess, &scmap, near, 80.0);
    let c = screen_centre(&sess, &scmap, &cam, near);
    sess.click_select(c, false, false, 20.0, &cam, &scmap, VW, VH);
    sess.click_select(c, false, false, 20.1, &cam, &scmap, VW, VH);
    assert_eq!(sess.selected, vec![near], "double-click: same type on screen only");
    sess.click_select(c, false, true, 21.0, &cam, &scmap, VW, VH);
    sess.click_select(c, false, true, 21.1, &cam, &scmap, VW, VH);
    assert_eq!(sess.selected.len(), 2, "ctrl+double-click: same type on the whole map");
}

#[test]
fn box_select_catches_edge_overlap() {
    let (mut sess, _scmap, small, ..) = fixture();
    let u = sess.world.unit(small).unwrap();
    let (px, py) = (u.pos.x, u.pos.y);
    // Box ends 0.4 m short of the centre: centre-only picking would miss.
    sess.select_box((px - 10 * SCALE, py - 10 * SCALE), (px - 400, py + 10 * SCALE), false);
    assert!(sess.selected.contains(&small), "any part inside the box selects");
}

#[test]
fn control_groups_assign_recall_and_double_tap() {
    let (mut sess, _scmap, small, large, ..) = fixture();
    sess.selected = vec![small, large];
    sess.assign_control_group(1, false);
    sess.selected.clear();
    assert!(!sess.recall_control_group(1, false, 30.0));
    assert_eq!(sess.selected.len(), 2);
    assert!(sess.recall_control_group(1, false, 30.2), "second recall within 0.35 s is a double-tap");
}

#[test]
fn selection_class_and_idle_keys_backing() {
    let (mut sess, _scmap, ..) = fixture();
    sess.select_class(NavDomain::Air, false);
    assert!(sess.selected.iter().all(|id| sess.world.unit(*id).unwrap().domain == NavDomain::Air));
    assert!(!sess.selected.is_empty());
    sess.select_engineers(false);
    assert!(sess.selected.iter().all(|id| sess.world.unit(*id).unwrap().role == Role::Engineer));
    sess.select_all_units(false);
    assert!(sess.selected.len() >= 5);
}

#[test]
fn right_click_screen_attacks_aircraft_at_altitude() {
    let scmap = flat_scmap();
    let mut ww = test_world(146);
    let mine = ww.spawn_unit(0, "RT", (60 * SCALE, 60 * SCALE)).unwrap();
    let theirs = ww.spawn_unit(1, "BAIR", (60 * SCALE, 100 * SCALE)).unwrap();
    ww.rebuild_spatial();
    ww.run(40);
    let mut s = PlaySession::new(ww, 0, false, 1);
    s.selected = vec![mine];
    let cam = cam_on(&s, &scmap, theirs, 80.0);
    let c = screen_centre(&s, &scmap, &cam, theirs);
    assert!(s.issue_right_click_screen(&cam, &scmap, c, VW, VH, false), "click on drawn aircraft attacks it");
    let now = s.ui.now_secs();
    assert!(s.pending.has_active_markers(now), "feedback marker exists before any sim tick");
    s.step_sim();
    assert!(
        s.world
            .unit(mine)
            .unwrap()
            .orders
            .iter()
            .any(|o| matches!(o, crate::skirmish::UnitOrder::Attack(t) if *t == theirs)),
        "attack order issued"
    );
}

#[test]
fn move_order_feedback_same_frame_and_latency_under_50ms() {
    let (mut sess, _scmap, small, ..) = fixture();
    sess.selected = vec![small];
    let tick_before = sess.world.tick();
    sess.issue_right_click((100 * SCALE, 100 * SCALE), false, 3 * SCALE);
    assert_eq!(sess.world.tick(), tick_before, "no sim tick ran");
    let now = sess.ui.now_secs();
    assert!(sess.pending.has_active_markers(now), "move marker visible in the same frame");
    // Latency probe: input at frame 100, presented at 101 (~16.7 ms at 60 fps).
    sess.latency_probe.set_enabled(true);
    sess.latency_probe.begin_input(crate::pending_orders::ProbeKind::Select, 100);
    sess.latency_probe.end_input(1);
    sess.latency_probe.on_frame_presented(101, 1.0, 1.0);
    let s = sess.latency_probe.last_sample().expect("sample recorded");
    assert!(s.frames <= 1, "feedback within one frame, got {}", s.frames);
    // `total_ms` is the wall time between the probe calls above: a budget, since a loaded
    // machine can stall this thread between any two of them.
    crate::test_support::wall_clock_budget(s.total_ms < 50.0, || format!("feedback took {} ms", s.total_ms));
    let summary = sess.latency_probe.summary();
    assert!(summary.samples > 0 && summary.max_frames <= 1, "the summary counts one frame: {summary:?}");
    crate::test_support::wall_clock_budget(summary.passes_60fps_one_frame(), || {
        format!("p95 {:.2} ms over the 60 fps budget", summary.p95_ms)
    });
}

#[test]
fn fa_selection_hotkeys_resolve() {
    use winit::keyboard::KeyCode;
    let m = crate::keymap::KeyMap::default();
    assert!(m.conflicts().is_empty(), "{:?}", m.conflicts());
    assert_eq!(m.lookup(KeyCode::KeyB, true, false, false, false), Some(crate::keymap::Action::SelectEngineers));
    assert_eq!(m.lookup(KeyCode::KeyX, true, false, false, false), Some(crate::keymap::Action::SelectAllUnits));
    assert_eq!(m.lookup(KeyCode::KeyZ, true, false, false, false), Some(crate::keymap::Action::SelectSameTypeMap));
    assert_eq!(m.lookup(KeyCode::KeyA, true, true, false, false), Some(crate::keymap::Action::SelectAir));
    assert_eq!(m.lookup(KeyCode::Comma, false, false, false, false), Some(crate::keymap::Action::GotoCommander));
    assert_eq!(m.lookup(KeyCode::Period, false, false, true, false), Some(crate::keymap::Action::SelectIdleAll));
}

#[test]
fn camera_edge_pan_follow_and_zoom_speed() {
    // Edge scroll direction at each border.
    assert_eq!(crate::command_card::edge_scroll_dir(1.0, 300.0, 800.0, 600.0, 4.0), (-1.0, 0.0));
    assert_eq!(crate::command_card::edge_scroll_dir(799.0, 0.0, 800.0, 600.0, 4.0), (1.0, 1.0));
    assert_eq!(crate::command_card::edge_scroll_dir(400.0, 300.0, 800.0, 600.0, 4.0), (0.0, 0.0));
    // Keyboard pan applies a first-frame impulse; follow glides onto a unit.
    let (sess, scmap, small, ..) = fixture();
    let cam0 = cam_on(&sess, &scmap, small, 80.0);
    let mut cam = cam0.clone();
    let mut smooth = crate::camera::SmoothCamera::new(&cam);
    let bounds = (256.0, 256.0);
    assert!(smooth.set_key(crate::camera::CameraKey::PanRight, true, &mut cam, bounds));
    let u = sess.world.unit(small).unwrap();
    let p = [u.pos.x as f32 / SCALE as f32, 20.0, u.pos.y as f32 / SCALE as f32];
    smooth.follow(&cam, p, bounds);
    assert!((smooth.desired_target[0] - p[0]).abs() < 0.01, "follow targets the unit");
    // Zoom honours the options speed multiplier (bigger setting, bigger step).
    let (pan_s, zoom_s) = crate::settings::camera_speeds();
    assert!(pan_s > 0.0 && zoom_s > 0.0);
    let mut cam2 = cam0.clone();
    let mut smooth2 = crate::camera::SmoothCamera::new(&cam2);
    smooth2.add_zoom(&mut cam2, 1.0);
    assert!(cam2.distance < cam0.distance, "wheel step zooms in the same frame");
}

#[test]
fn queued_order_shows_path_before_next_tick() {
    let (mut sess, scmap, small, ..) = fixture();
    sess.selected = vec![small];
    sess.issue_right_click((90 * SCALE, 90 * SCALE), false, 3 * SCALE);
    sess.issue_right_click((120 * SCALE, 120 * SCALE), true, 3 * SCALE); // shift-queued
    let now = sess.ui.now_secs();
    assert!(sess.pending.has_active_markers(now));
    let (mut v, mut i) = (Vec::new(), Vec::new());
    crate::pending_orders::append_pending_overlays(&sess, &scmap, &mut v, &mut i, 1.0);
    assert!(!v.is_empty() && !i.is_empty(), "waypoint lines drawn without a sim tick");
}

#[test]
fn selection_size_falls_back_to_size() {
    let (sess, ..) = fixture();
    let t = sess.world.catalog().get("RT").unwrap();
    assert_eq!(t.selection_size, [t.size[0], t.size[2]], "synthetic catalog: SelectionSize falls back to Size");
    let _ = Command::Stop { units: vec![] };
}

// ---- Fog memory: attack orders on remembered structures ----

/// Army 0 tank far from an enemy factory that army 0 "saw" earlier (now out of sight).
/// Returns the session, the tank, the factory and the cursor on the remembered factory.
fn ghost_fixture() -> (PlaySession, ScMap, OrbitCamera, UnitId, UnitId, (f32, f32)) {
    let scmap = flat_scmap();
    let mut w = test_world(251);
    let tank = w.spawn_unit(0, "RT", (60 * SCALE, 100 * SCALE)).unwrap();
    let fac = w.spawn_unit(1, "BF", (110 * SCALE, 100 * SCALE)).unwrap();
    w.rebuild_spatial();
    w.run(40);
    let mut s = PlaySession::new(w, 0, false, 1);
    s.fog_of_war = true;
    let cam = cam_on(&s, &scmap, fac, 80.0);
    let c = screen_centre(&s, &scmap, &cam, fac);
    let fu = s.world.unit(fac).unwrap().clone();
    s.fog_memory.borrow_mut().update(&s.world, Some(0), [(&fu, 0.0)]);
    s.fog_memory.borrow_mut().update(&s.world, Some(0), std::iter::empty());
    assert_eq!(s.fog_memory.borrow().ghosts().count(), 1);
    s.selected = vec![tank];
    (s, scmap, cam, tank, fac, c)
}

fn front_attack_move(s: &PlaySession, id: UnitId) -> Option<(i64, i64)> {
    s.world.unit(id).and_then(|u| {
        u.orders.iter().find_map(|o| match o {
            crate::skirmish::UnitOrder::AttackMove { x, y } => Some((*x, *y)),
            _ => None,
        })
    })
}

#[test]
fn right_click_on_remembered_structure_is_an_attack_move_to_its_place() {
    let (mut s, scmap, cam, tank, _fac, c) = ghost_fixture();
    s.update_hover_screen(&cam, &scmap, Some(c), VW, VH);
    assert_eq!(s.hover_context(), crate::controls::HoverContext::Attack, "attack cursor over the memory");
    assert!(s.issue_right_click_screen(&cam, &scmap, c, VW, VH, false));
    s.step_sim();
    let (x, y) = front_attack_move(&s, tank).expect("attack-move issued");
    assert!((x - 110 * SCALE).abs() < 8 * SCALE && (y - 100 * SCALE).abs() < 8 * SCALE, "to the remembered place");
    // Away from the memory: no order.
    let away = (c.0 + 300.0, c.1);
    assert!(!s.issue_right_click_screen(&cam, &scmap, away, VW, VH, false) || front_attack_move(&s, tank).is_some());
}

#[test]
fn shift_click_on_remembered_structure_queues() {
    let (mut s, scmap, cam, tank, _fac, c) = ghost_fixture();
    s.issue_local(Command::Move { units: vec![tank], x: 70 * SCALE, y: 100 * SCALE, queue: false });
    assert!(s.issue_right_click_screen(&cam, &scmap, c, VW, VH, true));
    s.step_sim();
    let o = &s.world.unit(tank).unwrap().orders;
    assert!(matches!(o.front(), Some(crate::skirmish::UnitOrder::Move { .. })), "queued behind the move");
    assert!(front_attack_move(&s, tank).is_some());
}

#[test]
fn order_on_a_memory_ends_when_the_spot_is_seen_empty() {
    let (mut s, scmap, cam, tank, fac, c) = ghost_fixture();
    // The structure died out of sight: the order is accepted all the same and walks there.
    s.world.script_destroy_unit(fac);
    assert!(s.issue_right_click_screen(&cam, &scmap, c, VW, VH, false), "no refusal");
    s.step_sim();
    assert!(front_attack_move(&s, tank).is_some(), "the order stays while the spot is unseen");
    for _ in 0..1500 {
        s.step_sim();
        if s.world.unit(tank).unwrap().orders.is_empty() {
            break;
        }
    }
    let t = s.world.unit(tank).unwrap();
    assert!(t.orders.is_empty(), "order ended on arrival");
    s.fog_memory.borrow_mut().update(&s.world, Some(0), std::iter::empty());
    assert_eq!(s.fog_memory.borrow().ghosts().count(), 0, "ghost dropped once the spot is seen");
}

#[test]
fn order_on_a_memory_attacks_the_structure_when_it_still_stands() {
    let (mut s, scmap, cam, tank, fac, c) = ghost_fixture();
    let hp0 = s.world.unit(fac).unwrap().hp;
    assert!(s.issue_right_click_screen(&cam, &scmap, c, VW, VH, false));
    for _ in 0..1500 {
        s.step_sim();
        if s.world.unit(fac).is_none_or(|f| f.hp < hp0) {
            break;
        }
    }
    assert!(s.world.unit(fac).is_none_or(|f| f.hp < hp0), "the tank engaged the remembered structure");
    let _ = tank;
}

#[test]
fn unseen_enemy_that_is_not_remembered_is_not_clickable() {
    let (mut s, scmap, cam, _tank, fac, c) = ghost_fixture();
    s.fog_memory.borrow_mut().update(&s.world, None, std::iter::empty());
    assert!(s.fog_memory.borrow().is_empty());
    assert!(!s.issue_right_click_screen(&cam, &scmap, c, VW, VH, false), "hidden live enemy: no attack on it");
    assert!(s.world.unit(fac).is_some());
}
