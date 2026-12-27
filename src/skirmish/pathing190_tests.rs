//! Phase 190 (rules 35): commander pathing and units inside construction sites.
//!
//! The synthetic tests pin the fixes without FA data; the `#[ignore]`d probes reproduce the
//! owner's report on the real install (SCMP_009, all seven factions with
//! `FARUST_MODS=$PWD/content/farust-content`) and print the violation counts PLAN.md quotes.

use super::tests::{test_catalog, test_world};
use super::*;

/// Per-unit movement health counters, sampled once per tick after [`Skirmish::step`].
#[derive(Debug, Clone, Default)]
pub(super) struct MoveProbe {
    pub ticks: u64,
    /// Centre strictly inside a live immobile structure's FA `Footprint` box.
    pub inside_footprint: u64,
    /// Centre strictly inside a live immobile structure's skirt box.
    pub inside_skirt: u64,
    /// Centre strictly inside an active construction site (a builder's job box; immobile
    /// structures only: a mobile factory such as Rustborn's land crawler is a unit, not a site).
    pub inside_site: u64,
    /// ... of which the site is this unit's own job.
    pub inside_own_site: u64,
    /// Centre on a blocked cell of its layer grid.
    pub on_blocked: u64,
    pub moving: u64,
    /// Moving, yet the position did not change.
    pub stalled: u64,
    /// Path re-plans (the A* goal changed or was re-set after a drop).
    pub replans: u64,
    /// Ticks whose step reverses the previous step's direction (jitter).
    pub reversals: u64,
    /// Distance travelled (milli).
    pub travelled: i64,
    /// Finished approach legs (order head changed or the unit stopped): `(travelled, straight)`.
    pub legs: Vec<(i64, i64)>,
    last_pos: Option<(i64, i64)>,
    last_step: (i64, i64),
    last_goal: Option<(i64, i64)>,
    leg: Option<((i64, i64), i64, Option<UnitOrder>)>,
    last_inside: Option<String>,
    pub trace: bool,
}

/// FA `Footprint` box of a structure (`footprint_cells` around its centre).
pub(super) fn fa_footprint_box(w: &Skirmish, u: &Unit) -> RectBox {
    let fp = w.catalog().get(&u.type_id).map(|t| t.footprint_cells).unwrap_or((1, 1));
    RectBox::from_center(u.pos.x, u.pos.y, (fp.0 as i64 * SCALE / 2, fp.1 as i64 * SCALE / 2))
}

fn strictly_inside(b: &RectBox, p: (i64, i64)) -> bool {
    p.0 > b.x0 && p.0 < b.x1 && p.1 > b.z0 && p.1 < b.z1
}

impl MoveProbe {
    pub fn observe(&mut self, w: &Skirmish, id: UnitId) {
        let Some(u) = w.unit(id).filter(|u| u.alive && u.carried_by.is_none()) else {
            return;
        };
        let p = (u.pos.x, u.pos.y);
        self.ticks += 1;
        let structs = || w.units().filter(|s| s.alive && s.id != id && s.is_immobile_structure());
        let inside_fp = structs().find(|s| strictly_inside(&fa_footprint_box(w, s), p));
        if inside_fp.is_some() {
            self.inside_footprint += 1;
        }
        if self.trace {
            let now = inside_fp.map(|s| format!("{} #{} at ({}, {})", s.type_id, s.id, s.pos.x, s.pos.y));
            if now != self.last_inside {
                println!(
                    "    t{} unit {id} at ({}, {}) inside {:?} (order {:?})",
                    w.tick(),
                    p.0,
                    p.1,
                    now,
                    u.orders.front()
                );
                self.last_inside = now;
            }
        }
        if structs().any(|s| strictly_inside(&s.footprint_box(), p)) {
            self.inside_skirt += 1;
        }
        let mut in_site = false;
        let mut in_own = false;
        for b in w.units().filter(|b| b.alive) {
            if matches!(b.orders.front(), Some(UnitOrder::Upgrade(_) | UnitOrder::Enhance(_))) {
                continue;
            }
            let Some(j) = b.build.as_ref() else { continue };
            let Some(t) = w.catalog().get(&j.unit_type).filter(|t| t.role.is_structure() && t.speed_per_tick == 0)
            else {
                continue;
            };
            if b.role.is_factory() {
                continue;
            }
            let fp = RectBox::from_center(
                j.x,
                j.y,
                (t.footprint_cells.0 as i64 * SCALE / 2, t.footprint_cells.1 as i64 * SCALE / 2),
            );
            if strictly_inside(&fp, p) {
                in_site = true;
                in_own |= b.id == id;
            }
        }
        self.inside_site += u64::from(in_site);
        self.inside_own_site += u64::from(in_own);
        if let Some(l) = Skirmish::unit_layer(u) {
            let g = w.layer_grid(l);
            let c = g.world_to_cell(p.0, p.1);
            self.on_blocked += u64::from(g.is_blocked(c.0, c.1));
        }
        if self.trace
            && std::env::var("PHASE190_FOLLOW").ok().and_then(|s| s.parse::<UnitId>().ok()) == Some(id)
            && w.tick().is_multiple_of(5)
        {
            println!(
                "    FOLLOW t{} at {p:?} moving {} spd {} goal {:?} snap {:?} path {:?} order {:?} build {:?}",
                w.tick(),
                u.moving,
                u.cur_speed,
                u.path_goal,
                u.path_snap,
                u.path.iter().take(5).collect::<Vec<_>>(),
                u.orders.front(),
                u.build.as_ref().map(|j| (&j.unit_type, j.x, j.y))
            );
        }
        let step = self.last_pos.map_or((0, 0), |q| (p.0 - q.0, p.1 - q.1));
        if u.moving {
            self.moving += 1;
            if step == (0, 0) {
                self.stalled += 1;
                if self.trace && self.stalled % 500 == 1 {
                    let l = Skirmish::unit_layer(u);
                    let blocked = l.map(|l| {
                        let g = w.layer_grid(l);
                        let c = g.world_to_cell(p.0, p.1);
                        (c, g.is_blocked(c.0, c.1))
                    });
                    println!(
                        "    STALL t{} unit {id} {} at {p:?} r{} {:?} cell {:?} goal {:?} path {:?} order {:?} obst {:?}",
                        w.tick(),
                        u.type_id,
                        u.radius,
                        l,
                        blocked,
                        u.path_goal,
                        u.path.iter().take(4).collect::<Vec<_>>(),
                        u.orders.front(),
                        w.obstacles
                            .iter()
                            .zip(&w.obstacle_owner)
                            .filter(|(b, _)| b.expanded(6 * SCALE).strictly_contains(p.0, p.1))
                            .map(|(b, o)| (*b, *o, w.unit(*o).map(|x| x.type_id.clone())))
                            .collect::<Vec<_>>()
                    );
                }
            }
        }
        if (step.0 as i128) * (self.last_step.0 as i128) + (step.1 as i128) * (self.last_step.1 as i128) < 0 {
            self.reversals += 1;
        }
        let d = isqrt((step.0 as i128).pow(2) + (step.1 as i128).pow(2));
        self.travelled += d;
        // A leg is one order's continuous movement: it ends when the unit stops or its front
        // order changes; ratio = distance travelled / straight line from start to end.
        let order = u.orders.front().cloned();
        if let Some((from, t, o)) = self.leg.take() {
            if u.moving && o == order {
                self.leg = Some((from, t + d, o));
            } else {
                let travelled = t + d;
                let straight = isqrt(dist_sq(from, p));
                if straight > 4 * SCALE {
                    self.legs.push((travelled, straight));
                    if self.trace && travelled * 4 > straight * 5 {
                        println!(
                            "    t{} unit {id} leg {from:?} -> {p:?} travelled {travelled} straight {straight} order {o:?}",
                            w.tick()
                        );
                    }
                }
            }
        }
        if self.leg.is_none() && u.moving {
            self.leg = Some((p, 0, order));
        }
        if u.path_goal.is_some() && u.path_goal != self.last_goal {
            self.replans += 1;
        }
        self.last_goal = u.path_goal;
        if step != (0, 0) {
            self.last_step = step;
        }
        self.last_pos = Some(p);
    }

    pub fn add(&mut self, o: &MoveProbe) {
        self.ticks += o.ticks;
        self.inside_footprint += o.inside_footprint;
        self.inside_skirt += o.inside_skirt;
        self.inside_site += o.inside_site;
        self.inside_own_site += o.inside_own_site;
        self.on_blocked += o.on_blocked;
        self.moving += o.moving;
        self.stalled += o.stalled;
        self.replans += o.replans;
        self.reversals += o.reversals;
        self.travelled += o.travelled;
        self.legs.extend_from_slice(&o.legs);
    }

    /// `(legs, worst travelled / straight in percent, total travelled / total straight)`.
    pub fn leg_stats(&self) -> (usize, i64, i64) {
        let worst = self.legs.iter().map(|&(t, s)| t * 100 / s.max(1)).max().unwrap_or(100);
        let (t, s) = self.legs.iter().fold((0, 0), |a, &(t, s)| (a.0 + t, a.1 + s));
        (self.legs.len(), worst, t * 100 / s.max(1))
    }

    pub fn row(&self) -> String {
        format!(
            "ticks {:>5} | in-footprint {:>4} in-skirt {:>4} in-site {:>4} (own {:>4}) on-blocked {:>4} | moving {:>5} stalled {:>4} reversals {:>4} replans {:>4} | travelled {:>5} m | legs {} worst {}% mean {}%",
            self.ticks,
            self.inside_footprint,
            self.inside_skirt,
            self.inside_site,
            self.inside_own_site,
            self.on_blocked,
            self.moving,
            self.stalled,
            self.reversals,
            self.replans,
            self.travelled / SCALE,
            self.leg_stats().0,
            self.leg_stats().1,
            self.leg_stats().2
        )
    }
}

fn fa_dir() -> Option<std::path::PathBuf> {
    let d = crate::scd::default_game_dir();
    crate::scd::gamedata_dir(&d).join("units.scd").is_file().then_some(d)
}

/// Reproduction: 8 AI armies on SCMP_009, factions round-robin over every loaded faction,
/// commander counters per faction over the first 10 minutes.
/// `FARUST_MODS=$PWD/content/farust-content cargo test --release -- --ignored --nocapture phase190_probe_scmp009`
#[test]
#[ignore = "probe: Phase 190 reproduction on FA data + content"]
fn phase190_probe_scmp009_ai_commanders() {
    let Some(game_dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, "SCMP_009").unwrap();
    let nf = cat.factions.len();
    let ticks: u64 = std::env::var("PHASE190_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(6_000);
    let seeds: Vec<u64> = std::env::var("PHASE190_SEEDS")
        .ok()
        .map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect())
        .unwrap_or_else(|| vec![1]);
    let mut per_faction: BTreeMap<String, MoveProbe> = BTreeMap::new();
    let mut total = MoveProbe::default();
    for &seed in &seeds {
        let armies: Vec<(usize, usize)> = (0..8).map(|i| (i, (i + seed as usize) % nf)).collect();
        let setups = Skirmish::on_map_setups(&map, &armies).unwrap();
        let mut w =
            crate::game_mode::build_world(cat.clone(), &map, setups, seed, GameOptions::default(), None).unwrap();
        let mut ais: Vec<crate::skirmish_ai::ScriptedAi> = (0..8)
            .map(|a| crate::skirmish_ai::ScriptedAi::with_difficulty(a as ArmyId, crate::skirmish_ai::Difficulty::Hard))
            .collect();
        let acus: Vec<(UnitId, String)> = (0..8)
            .filter_map(|a| w.commander_of(a).map(|c| (c.id, cat.factions[w.armies()[a as usize].faction].key.clone())))
            .collect();
        let trace = std::env::var("PHASE190_TRACE").is_ok();
        let mut probes: Vec<MoveProbe> = vec![MoveProbe { trace, ..MoveProbe::default() }; acus.len()];
        let solved0 = w.paths_solved();
        while w.tick() < ticks && w.result().is_none() {
            for ai in &mut ais {
                for cmd in ai.decide(&w) {
                    w.issue(ai.army, cmd);
                }
            }
            w.step();
            for (k, (id, _)) in acus.iter().enumerate() {
                probes[k].observe(&w, *id);
            }
        }
        println!("seed {seed}: {} ticks, {} paths solved, hash {}", w.tick(), w.paths_solved() - solved0, w.hash_hex());
        for (k, (_, key)) in acus.iter().enumerate() {
            println!("  army {k} {key:<10} {}", probes[k].row());
            per_faction.entry(key.clone()).or_default().add(&probes[k]);
            total.add(&probes[k]);
        }
    }
    println!("per faction:");
    for (k, p) in &per_faction {
        println!("  {k:<10} {}", p.row());
    }
    println!("  {:<10} {}", "TOTAL", total.row());
}

/// Per-type jitter counters: a unit "shakes" on a tick when it moved or turned although its
/// net displacement over the last [`JITTER_WINDOW`] ticks stays under 1 m.
#[derive(Debug, Clone, Default)]
pub(super) struct JitterProbe {
    pub unit_ticks: u64,
    /// Moved (position changed) while the window's net displacement < 1 m.
    pub shake_ticks: u64,
    /// Heading changed while the window's net displacement < 1 m.
    pub turn_ticks: u64,
    /// Sum of |step| over shake ticks (milli).
    pub shake_dist: i64,
    /// The front order changed (new order / re-issued with a new target).
    pub order_changes: u64,
}

pub(super) const JITTER_WINDOW: usize = 30;

type JitterHist = (VecDeque<(i64, i64)>, i64, Option<UnitOrder>);

#[derive(Default)]
pub(super) struct JitterTracker {
    /// Per unit: recent positions, last heading, last front order.
    hist: BTreeMap<UnitId, JitterHist>,
    pub by_type: BTreeMap<String, JitterProbe>,
    /// Shake ticks per unit, and the first and last tick it shook (trace).
    pub per_unit: BTreeMap<UnitId, (u64, u64, u64)>,
}

impl JitterTracker {
    pub fn observe(&mut self, w: &Skirmish, filter: impl Fn(&Unit) -> bool) {
        let live: BTreeSet<UnitId> = w.units().filter(|u| u.alive).map(|u| u.id).collect();
        self.hist.retain(|id, _| live.contains(id));
        for u in w.units().filter(|u| u.alive && u.carried_by.is_none() && u.speed > 0 && filter(u)) {
            let p = (u.pos.x, u.pos.y);
            let e =
                self.hist.entry(u.id).or_insert_with(|| (VecDeque::new(), u.heading_mrad, u.orders.front().cloned()));
            let pr = self.by_type.entry(u.type_id.clone()).or_default();
            pr.unit_ticks += 1;
            let last = e.0.back().copied();
            e.0.push_back(p);
            if e.0.len() > JITTER_WINDOW {
                e.0.pop_front();
            }
            let still = e.0.len() == JITTER_WINDOW && dist_sq(*e.0.front().unwrap(), p) < (SCALE as i128).pow(2);
            if let Some(q) = last
                && q != p
                && still
            {
                pr.shake_ticks += 1;
                pr.shake_dist += isqrt(dist_sq(q, p));
                let c = self.per_unit.entry(u.id).or_insert((0, w.tick(), 0));
                c.0 += 1;
                c.2 = w.tick();
                if std::env::var("PHASE190_FOLLOW").ok().and_then(|s| s.parse::<UnitId>().ok()) == Some(u.id) {
                    println!(
                        "    SHAKE t{} unit {} {} at {p:?} from {q:?} moving {} spd {} hd {} order {:?} path {:?}",
                        w.tick(),
                        u.id,
                        u.type_id,
                        u.moving,
                        u.cur_speed,
                        u.heading_mrad,
                        u.orders.front(),
                        u.path.iter().take(3).collect::<Vec<_>>()
                    );
                }
            }
            if still && u.heading_mrad != e.1 {
                pr.turn_ticks += 1;
            }
            e.1 = u.heading_mrad;
            let o = u.orders.front().cloned();
            if o != e.2 {
                pr.order_changes += 1;
                e.2 = o;
            }
        }
    }
}

/// Reproduction of the shaking hover block: per-type jitter of every hover unit (all factions)
/// in an 8-army AI game on SCMP_009, tanks as a control.
/// `FARUST_MODS=$PWD/content/farust-content cargo test --release -- --ignored --nocapture phase190_probe_hover`
#[test]
#[ignore = "probe: Phase 190 reproduction on FA data + content"]
fn phase190_probe_hover_jitter_scmp009() {
    let Some(game_dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, "SCMP_009").unwrap();
    let nf = cat.factions.len();
    let ticks: u64 = std::env::var("PHASE190_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(12_000);
    let seed: u64 = std::env::var("PHASE190_SEEDS").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let armies: Vec<(usize, usize)> = (0..8).map(|i| (i, (i + seed as usize) % nf)).collect();
    let setups = Skirmish::on_map_setups(&map, &armies).unwrap();
    let mut w = crate::game_mode::build_world(cat.clone(), &map, setups, seed, GameOptions::default(), None).unwrap();
    let mut ais: Vec<crate::skirmish_ai::ScriptedAi> = (0..8)
        .map(|a| crate::skirmish_ai::ScriptedAi::with_difficulty(a as ArmyId, crate::skirmish_ai::Difficulty::Hard))
        .collect();
    let mut jt = JitterTracker::default();
    while w.tick() < ticks && w.result().is_none() {
        for ai in &mut ais {
            for cmd in ai.decide(&w) {
                w.issue(ai.army, cmd);
            }
        }
        w.step();
        jt.observe(&w, |u| u.domain != NavDomain::Air && u.domain != NavDomain::Naval && !u.role.is_structure());
    }
    println!("{} ticks, hash {}", w.tick(), w.hash_hex());
    if std::env::var("PHASE190_TRACE").is_ok() {
        if let Some(at) = std::env::var("PHASE190_AT").ok().and_then(|s| {
            let v: Vec<i64> = s.split(',').filter_map(|x| x.parse().ok()).collect();
            (v.len() == 2).then(|| (v[0], v[1]))
        }) {
            for (b, o) in w.obstacles.iter().zip(&w.obstacle_owner) {
                if b.expanded(15 * SCALE).strictly_contains(at.0, at.1) {
                    println!("  obstacle {b:?} owner {o} {:?}", w.unit(*o).map(|u| (u.type_id.clone(), u.army)));
                }
            }
            let near =
                w.units().filter(|u| u.alive && dist_sq((u.pos.x, u.pos.y), at) < (10 * SCALE as i128).pow(2)).count();
            println!("  units within 10 m of {at:?}: {near}");
            for u in w.units().filter(|u| u.alive && dist_sq((u.pos.x, u.pos.y), at) < (6 * SCALE as i128).pow(2)) {
                println!(
                    "    {} {} a{} at ({}, {}) r {} moving {} order {:?} formation {}",
                    u.id,
                    u.type_id,
                    u.army,
                    u.pos.x,
                    u.pos.y,
                    u.radius,
                    u.moving,
                    u.orders.front(),
                    u.formation
                );
            }
        }
        let mut top: Vec<_> = jt.per_unit.iter().collect();
        top.sort_by_key(|(id, c)| (std::cmp::Reverse(c.0), **id));
        for (id, c) in top.into_iter().take(8) {
            let t = w.unit(*id).map(|u| u.type_id.clone());
            println!("  top shaker {id} {t:?}: {} ticks, t{}..t{}", c.0, c.1, c.2);
        }
    }
    for (t, p) in &jt.by_type {
        if p.unit_ticks < 600 {
            continue;
        }
        let hover = cat.get(t).is_some_and(|t| t.motion.motion_kind == MotionKind::Hover);
        println!(
            "  {t:<24} {:<5} unit-ticks {:>6} | shake {:>5} ({:>5.1}%) {:>5} m | turn-in-place {:>5} ({:>5.1}%) | order changes {:>5} ({:.2}/unit-min)",
            if hover { "hover" } else { "" },
            p.unit_ticks,
            p.shake_ticks,
            100.0 * p.shake_ticks as f64 / p.unit_ticks as f64,
            p.shake_dist / SCALE,
            p.turn_ticks,
            100.0 * p.turn_ticks as f64 / p.unit_ticks as f64,
            p.order_changes,
            p.order_changes as f64 * 600.0 / p.unit_ticks as f64
        );
    }
}

/// Per-tick motion of a standing block: `(moved unit-ticks, total |step| milli, heading-change
/// unit-ticks, max |step| milli)` of `ids` over `ticks` ticks.
pub(super) fn block_motion(
    w: &mut Skirmish,
    ids: &[UnitId],
    ticks: u64,
    reissue: Option<(u64, (i64, i64))>,
) -> (u64, i64, u64, i64) {
    let mut last: BTreeMap<UnitId, ((i64, i64), i64)> =
        ids.iter().filter_map(|&id| w.unit(id).map(|u| (id, ((u.pos.x, u.pos.y), u.heading_mrad)))).collect();
    let (mut moved, mut dist, mut turned, mut max_step) = (0u64, 0i64, 0u64, 0i64);
    for t in 0..ticks {
        if let Some((every, p)) = reissue
            && t % every == 0
        {
            w.issue(0, Command::Move { units: ids.to_vec(), x: p.0, y: p.1, queue: false });
        }
        w.step();
        for &id in ids {
            let Some(u) = w.unit(id) else { continue };
            let now = ((u.pos.x, u.pos.y), u.heading_mrad);
            if let Some(prev) = last.insert(id, now) {
                let d = isqrt(dist_sq(prev.0, now.0));
                if d > 0 {
                    moved += 1;
                    dist += d;
                    max_step = max_step.max(d);
                }
                if prev.1 != now.1 {
                    turned += 1;
                }
            }
        }
    }
    (moved, dist, turned, max_step)
}

/// Scripted hover-block scenario on SCMP_009 open ground (FA data + content):
/// `FARUST_MODS=$PWD/content/farust-content cargo test --release -- --ignored --nocapture phase190_probe_hover_block`
#[test]
#[ignore = "probe: Phase 190 reproduction on FA data + content"]
fn phase190_probe_hover_block() {
    let Some(game_dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, "SCMP_009").unwrap();
    let types: Vec<String> = cat
        .types
        .values()
        .filter(|t| t.motion.motion_kind == MotionKind::Hover && !t.role.is_structure() && t.speed_per_tick > 0)
        .map(|t| t.id.clone())
        .chain(["UEL0201".to_string(), "URL0107".to_string()])
        .collect();
    for ty in &types {
        let t = cat.get(ty).unwrap();
        let fac = cat.factions.iter().position(|f| f.can_build(ty) || f.can_produce(ty)).unwrap_or(0);
        let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, fac), (1, fac)], 3).unwrap();
        w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
        let s = w.armies()[0].start;
        let base = (s.0 + 30 * SCALE, s.1);
        let ids: Vec<UnitId> = (0..11)
            .filter_map(|i| w.spawn_unit(0, ty, (base.0 + (i % 4) * 4 * SCALE, base.1 + (i / 4) * 4 * SCALE)))
            .collect();
        let dest = (base.0 + 40 * SCALE, base.1 + 20 * SCALE);
        w.issue(0, Command::Move { units: ids.clone(), x: dest.0, y: dest.1, queue: false });
        let arrive = block_motion(&mut w, &ids, 400, None);
        let idle = block_motion(&mut w, &ids, 300, None);
        let reissued = block_motion(&mut w, &ids, 600, Some((60, dest)));
        let busy = ids.iter().filter(|&&id| w.unit(id).is_some_and(|u| !u.orders.is_empty())).count();
        println!(
            "{ty:<24} r {:>4} | arrive moved {:>4} | idle moved {:>4} dist {:>5} turned {:>4} max {:>4} | reissue/6s moved {:>4} dist {:>6} turned {:>4} max {:>4} busy {busy}",
            t.radius, arrive.0, idle.0, idle.1, idle.2, idle.3, reissued.0, reissued.1, reissued.2, reissued.3
        );
    }
}

/// One scripted FA-data scenario: drives `w` for at most `max` ticks after `setup`, watching
/// `watch` with a [`MoveProbe`] until `done` holds.
fn scenario(w: &mut Skirmish, watch: UnitId, max: u64, done: impl Fn(&Skirmish) -> bool) -> (u64, MoveProbe) {
    let mut probe = MoveProbe::default();
    let t0 = w.tick();
    while w.tick() - t0 < max {
        w.step();
        probe.observe(w, watch);
        if done(w) {
            break;
        }
    }
    (w.tick() - t0, probe)
}

/// Reproduction: scripted scenarios on SCMP_009 with FA's UEF units (no AI):
/// 1. the commander walks 80 m through the map's densest prop field;
/// 2. the commander builds a queue of four T1 power generators and a land factory on and next
///    to the spot it stands on; 3. an engineer builds four generators the same way;
/// 4. a tank crosses a land factory site an engineer has started.
///
/// `cargo test --release -- --ignored --nocapture phase190_probe_scripted`
#[test]
#[ignore = "probe: Phase 190 scripted scenarios on FA data"]
fn phase190_probe_scripted_scenarios_scmp009() {
    let Some(game_dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, "SCMP_009").unwrap();
    let uef = cat.faction_index("uef").unwrap();
    let mk = || {
        let setups = Skirmish::on_map_setups(&map, &[(0, uef), (1, uef)]).unwrap();
        let mut w = crate::game_mode::build_world(cat.clone(), &map, setups, 1, GameOptions::default(), None).unwrap();
        w.armies[0].mass = 100_000 * SCALE;
        w.armies[0].energy = 1_000_000 * SCALE;
        w
    };
    let row = |name: &str, ticks: u64, p: &MoveProbe, extra: String| {
        println!("  {name:<28} ticks {ticks:>5} | {} | {extra}", p.row());
    };

    // 1. Densest 32 m prop square (props counted on a 32 m lattice), crossed west -> east.
    {
        let mut w = mk();
        let mut count: BTreeMap<(i64, i64), u32> = BTreeMap::new();
        for p in w.props() {
            *count.entry((p.pos.0 / (32 * SCALE), p.pos.1 / (32 * SCALE))).or_default() += 1;
        }
        let (&(cx, cz), &n) = count.iter().max_by_key(|(k, n)| (**n, std::cmp::Reverse(**k))).unwrap();
        let mid = (cx * 32 * SCALE + 16 * SCALE, cz * 32 * SCALE + 16 * SCALE);
        let (a, b) = ((mid.0 - 40 * SCALE, mid.1), (mid.0 + 40 * SCALE, mid.1));
        let acu = w.commander_of(0).unwrap().id;
        w.units.get_mut(&acu).unwrap().pos = Vec2 { x: a.0, y: a.1 };
        w.issue(0, Command::Move { units: vec![acu], x: b.0, y: b.1, queue: false });
        let (ticks, p) = scenario(&mut w, acu, 2_000, |w| w.unit(acu).is_some_and(|u| u.orders.is_empty()));
        let end = w.unit(acu).map(|u| (u.pos.x, u.pos.y)).unwrap();
        row("acu through prop field", ticks, &p, format!("{n} props in the square, ideal 80 m, end {end:?}"));
    }

    // 2./3. Build queues on and next to the builder.
    for (name, builder) in [("acu build queue", None), ("engineer build queue", Some("UEL0105"))] {
        let mut w = mk();
        let acu = w.commander_of(0).unwrap().id;
        let id = match builder {
            Some(t) => {
                let at = w.unit(acu).map(|u| (u.pos.x + 20 * SCALE, u.pos.y)).unwrap();
                w.spawn_unit(0, t, at).unwrap()
            }
            None => acu,
        };
        w.step();
        let p0 = w.unit(id).map(|u| (u.pos.x, u.pos.y)).unwrap();
        // Snap to the 1 m build grid (FA: odd footprints centre on +0.5 m).
        let snap = |v: i64| v.div_euclid(SCALE) * SCALE + SCALE / 2;
        let mut queue = vec![("UEB1101", 0, 0), ("UEB1101", 2, 0), ("UEB1101", -2, 0), ("UEB1101", 0, 2)];
        if builder.is_none() {
            queue.push(("UEB0101", 0, -6));
        }
        for (k, (t, dx, dz)) in queue.iter().enumerate() {
            w.issue(
                0,
                Command::Build {
                    builder: id,
                    unit_type: (*t).into(),
                    x: snap(p0.0 + dx * SCALE),
                    y: snap(p0.1 + dz * SCALE),
                    queue: k > 0,
                },
            );
        }
        let (ticks, p) =
            scenario(&mut w, id, 6_000, |w| w.unit(id).is_some_and(|u| u.orders.is_empty() && u.build.is_none()));
        let built = w.units().filter(|u| u.alive && u.army == 0 && u.is_immobile_structure()).count();
        row(name, ticks, &p, format!("{built} structures standing"));
    }

    // 4. A tank crosses a started land factory site.
    {
        let mut w = mk();
        let acu = w.commander_of(0).unwrap().id;
        let base = w.unit(acu).map(|u| (u.pos.x, u.pos.y + 30 * SCALE)).unwrap();
        let site = (base.0.div_euclid(SCALE) * SCALE + SCALE / 2, base.1.div_euclid(SCALE) * SCALE + SCALE / 2);
        let eng = w.spawn_unit(0, "UEL0105", (site.0 + 8 * SCALE, site.1)).unwrap();
        w.step();
        w.issue(0, Command::Build { builder: eng, unit_type: "UEB0101".into(), x: site.0, y: site.1, queue: false });
        for _ in 0..300 {
            w.step();
            if w.unit(eng).is_some_and(|u| u.build.is_some()) {
                break;
            }
        }
        let tank = w.spawn_unit(0, "UEL0201", (site.0 - 20 * SCALE, site.1)).unwrap();
        w.issue(0, Command::Move { units: vec![tank], x: site.0 + 20 * SCALE, y: site.1, queue: false });
        let b = fa_footprint_box(
            &w,
            &w.unit(eng)
                .cloned()
                .map(|mut u| {
                    u.type_id = "UEB0101".into();
                    u.pos = Vec2 { x: site.0, y: site.1 };
                    u
                })
                .unwrap(),
        );
        let mut inside = 0u32;
        let mut probe = MoveProbe::default();
        let t0 = w.tick();
        while w.tick() - t0 < 1_000 {
            w.step();
            probe.observe(&w, tank);
            let u = w.unit(tank).unwrap();
            inside += u32::from(strictly_inside(&b, (u.pos.x, u.pos.y)));
            if u.orders.is_empty() {
                break;
            }
        }
        row(
            "tank across factory site",
            w.tick() - t0,
            &probe,
            format!("{inside} ticks inside the site footprint, ideal 40 m"),
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Synthetic pins (no FA data). `test_catalog` uses FA's footprints: generator 1 x 1, factory
// 5 x 5; commander build range 10 m, engineer 6 m; mobile radius 0.5 m.
// ---------------------------------------------------------------------------------------------

fn rich(w: &mut Skirmish) {
    for a in 0..2 {
        w.armies[a].mass = 100_000 * SCALE;
        w.armies[a].energy = 1_000_000 * SCALE;
    }
}

/// Footprint box of `type_id` centred on `p` (FA `Footprint`, no clearance).
fn fp_box(w: &Skirmish, type_id: &str, p: (i64, i64)) -> RectBox {
    let fp = w.catalog().get(type_id).unwrap().footprint_cells;
    RectBox::from_center(p.0, p.1, (fp.0 as i64 * SCALE / 2, fp.1 as i64 * SCALE / 2))
}

/// Runs until `builder` has finished every order (or `max` ticks) and returns, per tick of an
/// active build job, whether the builder's centre was strictly inside that job's footprint.
fn build_and_watch(w: &mut Skirmish, builder: UnitId, max: u32) -> (u32, u32, u32) {
    let (mut ticks, mut building, mut inside) = (0u32, 0u32, 0u32);
    while ticks < max {
        w.step();
        ticks += 1;
        let u = w.unit(builder).unwrap();
        if let Some(j) = u.build.as_ref() {
            building += 1;
            if strictly_inside(&fp_box(w, &j.unit_type.clone(), (j.x, j.y)), (u.pos.x, u.pos.y)) {
                inside += 1;
            }
        }
        if u.orders.is_empty() && u.build.is_none() {
            break;
        }
    }
    (ticks, building, inside)
}

/// Phase 190: a builder ordered to build on the spot it stands on steps off the site before it
/// starts (FA: the builder moves off the footprint first), for a 1 x 1 under an engineer and a
/// 5 x 5 factory under a commander; both structures get built.
#[test]
fn phase190_builders_walk_off_their_site_before_starting() {
    for (builder_type, target, at) in
        [("RENG", "RP", (120 * SCALE + 500, 120 * SCALE + 500)), ("RC", "RF", (140 * SCALE, 140 * SCALE))]
    {
        let mut w = test_world(190);
        rich(&mut w);
        let b = w.spawn_unit(0, builder_type, at).unwrap();
        w.step();
        w.issue(0, Command::Build { builder: b, unit_type: target.into(), x: at.0, y: at.1, queue: false });
        let (ticks, building, inside) = build_and_watch(&mut w, b, 3_000);
        assert!(building > 0, "{builder_type} built {target}");
        assert_eq!(inside, 0, "{builder_type} stood inside its {target} site for {inside} of {building} build ticks");
        assert!(
            w.units().any(|u| u.alive && u.type_id == target && (u.pos.x, u.pos.y) == at),
            "{target} finished at the ordered spot within {ticks} ticks"
        );
    }
}

/// Phase 190: once construction starts the site blocks: a unit standing on it is pushed off,
/// and a unit ordered straight across it walks around (its centre never inside the footprint).
#[test]
fn phase190_started_sites_push_units_off_and_are_walked_around() {
    let mut w = test_world(191);
    rich(&mut w);
    let site = (128 * SCALE, 128 * SCALE);
    let eng = w.spawn_unit(0, "RENG", (136 * SCALE, 128 * SCALE)).unwrap();
    let squatter = w.spawn_unit(0, "RT", (128 * SCALE + 300, 128 * SCALE - 200)).unwrap();
    w.step();
    w.issue(0, Command::Build { builder: eng, unit_type: "RF".into(), x: site.0, y: site.1, queue: false });
    let b = fp_box(&w, "RF", site);
    let mut started = None;
    for t in 0..200 {
        w.step();
        if w.unit(eng).unwrap().build.is_some() {
            started = Some(t);
            break;
        }
    }
    assert!(started.is_some(), "the engineer started the factory");
    w.step();
    let s = w.unit(squatter).unwrap();
    assert!(!strictly_inside(&b, (s.pos.x, s.pos.y)), "squatter pushed off the started site: {:?}", s.pos);

    let walker = w.spawn_unit(0, "RT", (104 * SCALE, 128 * SCALE + 500)).unwrap();
    w.issue(0, Command::Move { units: vec![walker], x: 152 * SCALE, y: 128 * SCALE + 500, queue: false });
    let mut arrived = None;
    for t in 0..600 {
        w.step();
        let u = w.unit(walker).unwrap();
        assert!(!strictly_inside(&b, (u.pos.x, u.pos.y)), "walker crossed the site at {:?} (tick {t})", u.pos);
        if u.orders.is_empty() {
            arrived = Some(t);
            break;
        }
    }
    assert!(arrived.is_some(), "walker went around the site and arrived");
}

/// Phase 190: a 5 x 5 factory blocks the 4 m cells whose centre its footprint (+ 0.5 m) or
/// skirt covers, and units moving past a tight column of 1 x 1 generators (3 m apart, like the AI
/// packs them; they block no cell) neither clip a footprint nor stall.
#[test]
fn phase190_small_buildings_block_and_columns_are_passed_without_stalls() {
    let mut w = test_world(192);
    let f = (102 * SCALE + 500, 102 * SCALE + 500);
    w.spawn_unit(0, "RF", f).unwrap();
    w.step();
    let grid = w.layer_grid(NavLayer::Land);
    // Cells are [4k, 4k + 4); the one centred on (102, 102) is covered, (110, 110) is not.
    for (x, z, blocked) in [(102, 102, true), (110, 110, false)] {
        let c = grid.world_to_cell(x * SCALE, z * SCALE);
        assert_eq!(grid.is_blocked(c.0, c.1), blocked, "cell centred on ({x}, {z})");
    }

    let mut w = test_world(193);
    let col: Vec<(i64, i64)> = (0..4).map(|k| (130 * SCALE + 500, (120 + 3 * k) * SCALE + 500)).collect();
    for &p in &col {
        w.spawn_unit(0, "RP", p).unwrap();
    }
    w.step();
    let start = (124 * SCALE, 125 * SCALE + 500);
    let goal = (140 * SCALE, 125 * SCALE + 500);
    let t = w.spawn_unit(0, "RT", start).unwrap();
    w.issue(0, Command::Move { units: vec![t], x: goal.0, y: goal.1, queue: false });
    let (mut ticks, mut stalled, mut last) = (0u32, 0u32, (start, 0));
    while ticks < 600 {
        w.step();
        ticks += 1;
        let u = w.unit(t).unwrap();
        let p = (u.pos.x, u.pos.y);
        for &q in &col {
            assert!(!strictly_inside(&fp_box(&w, "RP", q), p), "clipped the generator at {q:?}: {p:?}");
        }
        // Stalled: told to move, yet neither moved nor turned (pivoting on the spot is fine).
        if u.moving && (p, u.heading_mrad) == last {
            stalled += 1;
        }
        last = (p, u.heading_mrad);
        if u.orders.is_empty() {
            break;
        }
    }
    assert!(w.unit(t).unwrap().orders.is_empty(), "arrived past the column ({ticks} ticks, {stalled} stalled)");
    assert!(stalled <= 5, "{stalled} stalled ticks");
    assert!(ticks <= 120, "16 m past the column took {ticks} ticks");
}

/// Phase 190: re-issuing a group's move to where the block already stands neither turns nor
/// shuffles the block (the owner's "shaking" hover tanks: the AI re-issues such orders).
#[test]
fn phase190_reissued_group_move_keeps_the_block_still() {
    let mut w = test_world(194);
    let ids: Vec<UnitId> = (0..11)
        .map(|k| w.spawn_unit(0, "RT", ((100 + 3 * (k % 4)) * SCALE, (100 + 3 * (k / 4)) * SCALE)).unwrap())
        .collect();
    let dest = (140 * SCALE, 120 * SCALE);
    w.issue(0, Command::Move { units: ids.clone(), x: dest.0, y: dest.1, queue: false });
    w.run(400);
    assert!(ids.iter().all(|id| w.unit(*id).unwrap().orders.is_empty()), "block arrived");
    let snap = |w: &Skirmish| {
        ids.iter()
            .map(|id| {
                let u = w.unit(*id).unwrap();
                (u.pos.x, u.pos.y, u.heading_mrad)
            })
            .collect::<Vec<_>>()
    };
    let before = snap(&w);
    let (mut moved, mut turned) = (0i64, 0i64);
    let mut last = before.clone();
    for k in 0..600 {
        if k % 60 == 0 {
            w.issue(0, Command::Move { units: ids.clone(), x: dest.0, y: dest.1, queue: false });
        }
        w.step();
        let now = snap(&w);
        for (a, b) in last.iter().zip(&now) {
            moved += isqrt(dist_sq((a.0, a.1), (b.0, b.1)));
            turned += crate::combat::wrap_mrad(b.2 - a.2).abs();
        }
        last = now;
    }
    // Rules 34: 542 m shuffled and 285 rad turned in total; rules 35: 3.3 m and 3.8 rad.
    assert!(moved <= 5 * SCALE, "block shuffled {moved} mm over 10 re-issues");
    assert!(turned <= 6_283, "block turned {turned} mrad over 10 re-issues");
}

/// Phase 190: `Physics.Elevation` of a hover blueprint reaches the (render-only) motion spec.
#[test]
fn phase190_hover_elevation_comes_from_the_blueprint() {
    let src = |mt: &str| {
        format!(
            "UnitBlueprint {{ Categories = {{'MOBILE','LAND'}}, Defense = {{ MaxHealth = 100 }}, \
             Physics = {{ MotionType = '{mt}', Elevation = 0.25, MaxSpeed = 3 }} }}"
        )
    };
    let hover =
        UnitType::from_blueprint("H", Role::Mobile, &crate::blueprint::parse_blueprint(&src("RULEUMT_Hover")).unwrap());
    assert_eq!(hover.motion.motion_kind, MotionKind::Hover);
    assert_eq!(hover.motion.hover_elevation, SCALE / 4);
    let land =
        UnitType::from_blueprint("L", Role::Mobile, &crate::blueprint::parse_blueprint(&src("RULEUMT_Land")).unwrap());
    assert_eq!(land.motion.hover_elevation, 0);
}

/// Phase 190: a factory whose exit lies in a pocket that blocked cells seal off from the rest
/// of the map (dense AI bases at the map edge: skirts block 4 m cells) rolls its units off onto
/// the nearest open cell connected to the map instead, so they can leave. Rules 34 and 35
/// before the fix: the tank was born in the pocket and never left it (FA-vs-FA SCMP_012 seed 1,
/// UEF vs Seraphim: 828 UEF land units sealed in by 55:00 and a draw).
#[test]
fn phase190_factory_output_never_rolls_off_into_a_sealed_pocket() {
    let mut g = PathGrid::new(64, 64, 4 * SCALE);
    for x in 27..=37 {
        g.set_blocked(x, 59, true);
    }
    for z in 59..64 {
        g.set_blocked(27, z, true);
        g.set_blocked(37, z, true);
    }
    let mut w = Skirmish::new(
        test_catalog(),
        g.clone(),
        (256 * SCALE, 256 * SCALE),
        Vec::new(),
        &[
            ArmySetup { name: "A".into(), faction: 0, start: (10 * SCALE, 10 * SCALE), team: 0 },
            ArmySetup { name: "B".into(), faction: 1, start: (246 * SCALE, 10 * SCALE), team: 1 },
        ],
        7,
    )
    .unwrap();
    w.set_domain_grids(g.clone(), g, Vec::new());
    w.set_options(GameOptions { victory: VictoryCondition::Sandbox, ..GameOptions::default() });
    rich(&mut w);
    let f = w.spawn_unit(0, "RF", (128 * SCALE, 238 * SCALE)).unwrap();
    w.step();
    let hz = w.unit(f).unwrap().half_extents.1;
    let grid = w.layer_grid(NavLayer::Land);
    let exit = grid.world_to_cell(128 * SCALE, 238 * SCALE + hz + 2 * SCALE);
    assert!((28..=36).contains(&exit.0) && exit.1 >= 60, "the exit {exit:?} lies in the pocket");
    w.issue(0, Command::Produce { factory: f, unit_type: "RT".into(), count: 1 });
    let mut tank = None;
    for _ in 0..3000 {
        w.step();
        tank = w.units().find(|u| u.alive && u.type_id == "RT").map(|u| u.id);
        if tank.is_some() {
            break;
        }
    }
    let tank = tank.expect("the factory built the tank");
    let p = w.unit(tank).map(|u| (u.pos.x, u.pos.y)).unwrap();
    let c = w.layer_grid(NavLayer::Land).world_to_cell(p.0, p.1);
    assert!(!((28..=36).contains(&c.0) && c.1 >= 60), "the tank rolled off into the pocket at {p:?}");
    w.issue(0, Command::Move { units: vec![tank], x: 128 * SCALE, y: 128 * SCALE, queue: false });
    for _ in 0..1200 {
        w.step();
    }
    let u = w.unit(tank).unwrap();
    assert!(
        dist_sq((u.pos.x, u.pos.y), (128 * SCALE, 128 * SCALE)) < (4 * SCALE as i128).pow(2),
        "the tank left the base: {:?}",
        u.pos
    );
}

/// Phase 190: 24 tanks rallying on a factory face while the AI re-issues their AttackMove every
/// 6 s stand still once arrived. Slots that fall on the factory are moved to stand-in cells
/// that avoid the other slots, and a re-issue keeps every member on the slot it already holds.
/// Rules 34: 280 shake ticks (moved but stayed within 1 m over 3 s) and 1,308 m shuffled over
/// 800 ticks; rules 35 before the slot fix: 1,174 and 197 m; rules 35: 0 and 0.
#[test]
fn phase190_rally_crowd_next_to_a_factory_stays_still() {
    let mut w = test_world(197);
    w.spawn_unit(0, "RF", (128 * SCALE, 128 * SCALE)).unwrap();
    let ids: Vec<UnitId> = (0..24i64)
        .map(|k| w.spawn_unit(0, "RT", ((100 + 2 * (k % 6)) * SCALE, (120 + 3 * (k / 6)) * SCALE)).unwrap())
        .collect();
    w.step();
    let goal = (124 * SCALE, 128 * SCALE);
    let (mut shake, mut dist) = (0u32, 0i64);
    let mut hist: BTreeMap<UnitId, VecDeque<(i64, i64)>> = BTreeMap::new();
    for t in 0..1200u32 {
        if t % 60 == 0 {
            w.issue(0, Command::AttackMove { units: ids.clone(), x: goal.0, y: goal.1, queue: false });
        }
        w.step();
        for &id in &ids {
            let u = w.unit(id).unwrap();
            let p = (u.pos.x, u.pos.y);
            let h = hist.entry(id).or_default();
            let q = h.back().copied().unwrap_or(p);
            h.push_back(p);
            if h.len() > 30 {
                h.pop_front();
            }
            if t >= 400 && p != q {
                dist += isqrt(dist_sq(p, q));
                if dist_sq(*h.front().unwrap(), p) < (SCALE as i128).pow(2) {
                    shake += 1;
                }
            }
        }
    }
    assert!(shake <= 20 && dist <= 5 * SCALE, "rally crowd shook {shake} ticks, moved {dist} mm once arrived");
}

/// Probe: one FA-vs-FA hard-AI game (`PHASE190_GAME=MAP,faction0,faction1,seed`) to its end;
/// every 6000 ticks, per army: mobiles, structures and "stuck" units (holding a non-build order
/// yet moved < 2 m over 60 s), with their order kinds and where they cluster.
#[test]
#[ignore = "probe: Phase 190 stuck units in one FA game"]
fn phase190_probe_fa_game_stuck_units() {
    let Some(game_dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let spec = std::env::var("PHASE190_GAME").unwrap_or_else(|_| "SCMP_012,uef,seraphim,1".into());
    let v: Vec<&str> = spec.split(',').collect();
    let cat = Catalog::load(&game_dir).unwrap();
    let map = MapContext::load(&game_dir, v[0]).unwrap();
    let (f0, f1) = (cat.faction_index(v[1]).unwrap(), cat.faction_index(v[2]).unwrap());
    let seed: u64 = v[3].parse().unwrap();
    let mut w = Skirmish::on_map(cat, &map, &[(0, f0), (1, f1)], seed).unwrap();
    let mut ais = [
        crate::skirmish_ai::ScriptedAi::with_difficulty(0, crate::skirmish_ai::Difficulty::Hard),
        crate::skirmish_ai::ScriptedAi::with_difficulty(1, crate::skirmish_ai::Difficulty::Hard),
    ];
    let mut then: BTreeMap<UnitId, (i64, i64)> = BTreeMap::new();
    let mut stuck_ticks = [0u64; 2];
    let follow: Option<UnitId> = std::env::var("PHASE190_FOLLOW").ok().and_then(|s| s.parse().ok());
    let mut last_o = None;
    let stop: u64 = std::env::var("PHASE190_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(36_000);
    while w.tick() < stop && w.result().is_none() {
        for ai in &mut ais {
            ai.think(&mut w);
        }
        w.step();
        if let Some(u) = follow.and_then(|f| w.unit(f)) {
            let o = (u.orders.front().cloned(), u.formation);
            if Some(&o) != last_o.as_ref() {
                println!(
                    "FOLLOW t{} at ({}, {}) order {:?} formation {} moving {}",
                    w.tick(),
                    u.pos.x,
                    u.pos.y,
                    o.0,
                    o.1,
                    u.moving
                );
                last_o = Some(o);
            }
        }
        if !w.tick().is_multiple_of(600) {
            continue;
        }
        let mut stuck: Vec<(u8, String, (i64, i64), String)> = Vec::new();
        for u in w.units().filter(|u| u.alive && u.speed > 0 && u.domain != NavDomain::Air && u.carried_by.is_none()) {
            let p = (u.pos.x, u.pos.y);
            let busy = match u.orders.front() {
                None
                | Some(UnitOrder::Build { .. })
                | Some(UnitOrder::Guard(_))
                | Some(UnitOrder::Assist(_))
                | Some(UnitOrder::Attack(_)) => false,
                _ => u.moving || !u.path.is_empty(),
            };
            if busy
                && u.build.is_none()
                && let Some(q) = then.get(&u.id)
                && dist_sq(*q, p) < (2 * SCALE as i128).pow(2)
            {
                let o = format!("{:?}", u.orders.front()).chars().take(12).collect::<String>();
                stuck.push((u.army, u.type_id.clone(), p, o));
            }
            then.insert(u.id, p);
        }
        for s in &stuck {
            stuck_ticks[s.0 as usize % 2] += 600;
        }
        if w.tick().is_multiple_of(6000) {
            for a in 0..2u8 {
                let mob = w.units().filter(|u| u.alive && u.army == a && u.speed > 0).count();
                let st = w.units().filter(|u| u.alive && u.army == a && u.speed == 0).count();
                let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
                let mut cells: BTreeMap<(i64, i64), usize> = BTreeMap::new();
                for s in stuck.iter().filter(|s| s.0 == a) {
                    *kinds.entry(s.3.clone()).or_default() += 1;
                    *cells.entry((s.2.0 / 20_000 * 20, s.2.1 / 20_000 * 20)).or_default() += 1;
                }
                let mut top: Vec<_> = cells.into_iter().collect();
                top.sort_by_key(|c| std::cmp::Reverse(c.1));
                top.truncate(4);
                println!(
                    "t{} a{a} mobiles {mob} structures {st} stuck {} {:?} at {:?}",
                    w.tick(),
                    stuck.iter().filter(|s| s.0 == a).count(),
                    kinds,
                    top
                );
            }
        }
    }
    for a in 0..2u8 {
        let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
        let mut cells: BTreeMap<(i64, i64), usize> = BTreeMap::new();
        for u in w.units().filter(|u| u.alive && u.army == a && u.speed > 0) {
            let o = format!("{:?}", u.orders.front()).chars().take(22).collect::<String>();
            *kinds.entry(format!("{o} moving={}", u.moving)).or_default() += 1;
            *cells.entry((u.pos.x / 20_000 * 20, u.pos.y / 20_000 * 20)).or_default() += 1;
        }
        let mut top: Vec<_> = cells.into_iter().collect();
        top.sort_by_key(|c| std::cmp::Reverse(c.1));
        top.truncate(6);
        println!("end a{a} orders {kinds:?}");
        for u in w
            .units()
            .filter(|u| {
                u.alive && u.army == a && !u.moving && matches!(u.orders.front(), Some(UnitOrder::AttackMove { .. }))
            })
            .take(6)
        {
            let g = match u.orders.front() {
                Some(UnitOrder::AttackMove { x, y }) => Some((*x, *y)),
                _ => None,
            };
            let inside: Vec<usize> = g.map(|g| w.obstacles_at(g, 0).collect()).unwrap_or_default();
            println!(
                "  sample {} {} at ({}, {}) order {:?} path {:?} goal-in-obstacle {:?} formation {} cd {:?}",
                u.id,
                u.type_id,
                u.pos.x,
                u.pos.y,
                u.orders.front(),
                u.path.len(),
                inside.iter().map(|&i| w.obstacles[i]).collect::<Vec<_>>(),
                u.formation,
                u.weapons.iter().map(|x| x.cooldown).collect::<Vec<_>>()
            );
        }
        println!("end a{a} cells {top:?} start {:?}", w.armies()[a as usize].start);
    }
    if let Some(at) = std::env::var("PHASE190_AT").ok().and_then(|s| {
        let v: Vec<i64> = s.split(',').filter_map(|x| x.parse().ok()).collect();
        (v.len() == 2).then(|| (v[0], v[1]))
    }) {
        let hier = w.hierarchy(NavLayer::Land);
        let g = Arc::clone(w.layer_grid(NavLayer::Land));
        let (cx, cz) = g.world_to_cell(at.0, at.1);
        let main = hier.component_at(g.world_to_cell(128 * SCALE, 128 * SCALE));
        let mut count: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for u in w.units().filter(|u| u.alive && u.speed > 0 && u.domain == NavDomain::Land) {
            *count.entry(g.world_to_cell(u.pos.x, u.pos.y)).or_default() += 1;
        }
        for z in cz.saturating_sub(10)..(cz + 6).min(g.height) {
            let row: String = (cx.saturating_sub(4)..(cx + 12).min(g.width))
                .map(|x| {
                    let b = g.is_blocked(x, z);
                    let base = w.base_layer_grid(NavLayer::Land).is_blocked(x, z);
                    let n = count.get(&(x, z)).copied().unwrap_or(0);
                    let c = match (b, base) {
                        (true, true) => '#',
                        (true, false) => 'S',
                        _ if hier.component_at((x, z)) != main => 'p',
                        _ => '.',
                    };
                    let d = if n == 0 {
                        ' '
                    } else if n < 10 {
                        char::from(b'0' + n as u8)
                    } else {
                        '+'
                    };
                    format!("{c}{d}")
                })
                .collect();
            println!("  grid z{z:3} {row}");
        }
        let mut seen = BTreeSet::new();
        for z in cz.saturating_sub(10)..(cz + 6).min(g.height) {
            for x in cx.saturating_sub(4)..(cx + 12).min(g.width) {
                if !g.is_blocked(x, z) || w.base_layer_grid(NavLayer::Land).is_blocked(x, z) {
                    continue;
                }
                let c = g.cell_to_world(x, z);
                for u in w.units().filter(|u| u.alive && u.is_immobile_structure()) {
                    let t = w.catalog().get(&u.type_id).unwrap();
                    let fp = Skirmish::fa_footprint_half(t);
                    let sk = u.half_extents;
                    let in_fp = (c.0 - u.pos.x).abs() <= fp.0 + FOOTPRINT_CLEARANCE
                        && (c.1 - u.pos.y).abs() <= fp.1 + FOOTPRINT_CLEARANCE;
                    let in_sk = (c.0 - u.pos.x).abs() <= sk.0 && (c.1 - u.pos.y).abs() <= sk.1;
                    if (in_fp || in_sk) && seen.insert((u.type_id.clone(), in_fp, in_sk)) {
                        println!("  blocker {} fp {:?} skirt {:?} by-fp {in_fp} by-skirt {in_sk}", u.type_id, fp, sk);
                    }
                }
            }
        }
        for (b, o) in w.obstacles.iter().zip(&w.obstacle_owner) {
            if b.expanded(20 * SCALE).strictly_contains(at.0, at.1) {
                println!("  obstacle {b:?} {:?}", w.unit(*o).map(|u| u.type_id.clone()));
            }
        }
    }
    for (fid, f) in &w.formations {
        println!(
            "  formation {fid} a{} members {} anchor {:?} goal {:?} done {} path {} dirty {} speed {} pace {}",
            f.army,
            f.members.len(),
            f.anchor,
            f.anchor_goal,
            f.done,
            f.path.len(),
            f.path_dirty,
            f.speed,
            f.pace
        );
    }
    println!(
        "result {:?} at tick {}, stuck unit-ticks {:?}, hash {:016x}",
        w.result(),
        w.tick(),
        stuck_ticks,
        w.state_hash()
    );
}

#[test]
#[ignore = "probe: Phase 190 duplicate formation slots"]
fn phase190_probe_duplicate_slots() {
    for (label, n, dest, fac) in [
        ("corner-150", 150i64, (10 * SCALE, 246 * SCALE), true),
        ("corner-150-nofac", 150, (10 * SCALE, 246 * SCALE), false),
        ("open-150-fac", 150, (128 * SCALE, 128 * SCALE), true),
        ("corner-400", 400, (10 * SCALE, 246 * SCALE), true),
    ] {
        let mut w = test_world(199);
        if fac {
            for (x, z) in [(20, 236), (30, 236), (20, 246), (128, 118), (118, 128), (138, 128), (128, 138)] {
                w.spawn_unit(0, "RF", (x * SCALE, z * SCALE)).unwrap();
            }
        }
        let ids: Vec<UnitId> = (0..n)
            .map(|k| w.spawn_unit(0, "RT", ((60 + 2 * (k % 20)) * SCALE, (150 + 2 * (k / 20)) * SCALE)).unwrap())
            .collect();
        w.step();
        w.issue(0, Command::AttackMove { units: ids.clone(), x: dest.0, y: dest.1, queue: false });
        w.step();
        let goals: BTreeSet<(i64, i64)> = ids
            .iter()
            .filter_map(|id| match w.unit(*id).unwrap().orders.front() {
                Some(UnitOrder::AttackMove { x, y }) => Some((*x, *y)),
                _ => None,
            })
            .collect();
        let mut cnt: BTreeMap<(i64, i64), usize> = BTreeMap::new();
        for id in &ids {
            if let Some(UnitOrder::AttackMove { x, y }) = w.unit(*id).unwrap().orders.front() {
                *cnt.entry((*x, *y)).or_default() += 1;
            }
        }
        let maxdup = cnt.values().max().copied().unwrap_or(0);
        for _ in 0..1500 {
            w.step();
        }
        let holding = ids.iter().filter(|id| w.unit(**id).is_some_and(|u| !u.orders.is_empty())).count();
        println!(
            "DUP {label}: {n} units, {} distinct goals, max {maxdup} on one goal, {holding} still holding the order after 150 s",
            goals.len()
        );
    }
}

/// Probe: FA-vs-FA hard-AI games (`PHASE190_GAMES=MAP:f0:f1:seed;...`); every 3000 ticks the
/// land units per army that stand on an open cell cut off from the enemy start's component
/// ("pocketed"), and the result.
#[test]
#[ignore = "probe: Phase 190 pocketed units"]
fn phase190_probe_pockets() {
    let Some(game_dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let spec = std::env::var("PHASE190_GAMES").unwrap_or_else(|_| "SCMP_012:uef:seraphim:1".into());
    let stop: u64 = std::env::var("PHASE190_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(36_000);
    let mut total = [0u64; 2];
    for g in spec.split(';') {
        let v: Vec<&str> = g.split(':').collect();
        let map = MapContext::load(&game_dir, v[0]).unwrap();
        let (f0, f1) = (cat.faction_index(v[1]).unwrap(), cat.faction_index(v[2]).unwrap());
        let seed: u64 = v[3].parse().unwrap();
        let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, f0), (1, f1)], seed).unwrap();
        let mut ais = [
            crate::skirmish_ai::ScriptedAi::with_difficulty(0, crate::skirmish_ai::Difficulty::Hard),
            crate::skirmish_ai::ScriptedAi::with_difficulty(1, crate::skirmish_ai::Difficulty::Hard),
        ];
        let mut line = String::new();
        let mut peak = [0usize; 2];
        while w.tick() < stop && w.result().is_none() {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
            let every: u64 = std::env::var("PHASE190_EVERY").ok().and_then(|s| s.parse().ok()).unwrap_or(3000);
            if !w.tick().is_multiple_of(every) {
                continue;
            }
            let hier = w.hierarchy(NavLayer::Land);
            let grid = std::sync::Arc::clone(w.layer_grid(NavLayer::Land));
            let mut size: BTreeMap<u32, u64> = BTreeMap::new();
            for r in &hier.regions {
                *size.entry(r.component).or_default() += u64::from(r.cells);
            }
            let main = size.iter().max_by_key(|&(c, n)| (*n, std::cmp::Reverse(*c))).map_or(0, |(c, _)| *c);
            let mut n = [0usize; 2];
            for u in
                w.units().filter(|u| u.alive && u.speed > 0 && u.domain == NavDomain::Land && (u.army as usize) < 2)
            {
                let c = grid.world_to_cell(u.pos.x, u.pos.y);
                if !grid.is_blocked(c.0, c.1) && hier.component_at(c) != main {
                    n[u.army as usize] += 1;
                    if std::env::var("PHASE190_LIST").is_ok() {
                        println!(
                            "  pocketed t{} a{} {} {} at ({}, {}) order {:?} build {}",
                            w.tick(),
                            u.army,
                            u.id,
                            u.type_id,
                            u.pos.x,
                            u.pos.y,
                            u.orders.front(),
                            u.build.is_some()
                        );
                    }
                }
            }
            peak = [peak[0].max(n[0]), peak[1].max(n[1])];
            total[0] += n[0] as u64;
            total[1] += n[1] as u64;
            let ub = |a: usize| w.armies()[a].units_built;
            let st = |a: u8| w.units().filter(|u| u.alive && u.army == a && u.speed == 0).count();
            line += &format!(" {}:{}/{} b{}/{} s{}/{}", w.tick() / 600, n[0], n[1], ub(0), ub(1), st(0), st(1));
        }
        println!("POCKET {g}: result {:?} at {} | peak {peak:?} | per minute a0/a1:{line}", w.result(), w.tick());
    }
    println!("POCKET total pocketed unit-samples {total:?}");
}

/// Builder activity per army: Build-order ticks working / walking / standing, and how many
/// distinct build orders ever started.
#[test]
#[ignore = "probe: Phase 190 builder activity"]
fn phase190_probe_builders() {
    let Some(game_dir) = fa_dir() else {
        return crate::test_support::skip::skip_no_fa();
    };
    let cat = Catalog::load(&game_dir).unwrap();
    let spec = std::env::var("PHASE190_GAMES").unwrap_or_else(|_| "SCMP_016:aeon:uef:1".into());
    let stop: u64 = std::env::var("PHASE190_TICKS").ok().and_then(|s| s.parse().ok()).unwrap_or(3_000);
    for g in spec.split(';') {
        let v: Vec<&str> = g.split(':').collect();
        let map = MapContext::load(&game_dir, v[0]).unwrap();
        let (f0, f1) = (cat.faction_index(v[1]).unwrap(), cat.faction_index(v[2]).unwrap());
        let seed: u64 = v[3].parse().unwrap();
        let mut w = Skirmish::on_map(cat.clone(), &map, &[(0, f0), (1, f1)], seed).unwrap();
        let mut ais = [
            crate::skirmish_ai::ScriptedAi::with_difficulty(0, crate::skirmish_ai::Difficulty::Hard),
            crate::skirmish_ai::ScriptedAi::with_difficulty(1, crate::skirmish_ai::Difficulty::Hard),
        ];
        // [army] = (working, walking, standing, orders seen, orders started)
        let mut st = [[0u64; 5]; 2];
        let mut seen: BTreeMap<(UnitId, i64, i64), bool> = BTreeMap::new();
        let mut last: BTreeMap<UnitId, (i64, i64)> = BTreeMap::new();
        let mut stand: BTreeMap<(UnitId, i64, i64), u64> = BTreeMap::new();
        let mut walkoff: BTreeMap<String, u64> = BTreeMap::new();
        while w.tick() < stop && w.result().is_none() {
            for ai in &mut ais {
                ai.think(&mut w);
            }
            w.step();
            if std::env::var("PHASE190_ECO").is_ok() && w.tick().is_multiple_of(300) {
                let ar = &w.armies()[1];
                println!(
                    "   ECO t{} a1 m{} e{} inc m{} e{} req m{} e{} eff {} {}",
                    w.tick(),
                    ar.mass,
                    ar.energy,
                    ar.income_mass,
                    ar.income_energy,
                    ar.req_mass,
                    ar.req_energy,
                    ar.eff_mass_ppm,
                    ar.eff_energy_ppm
                );
            }
            for u in w.units().filter(|u| u.alive && u.speed > 0 && (u.army as usize) < 2) {
                let a = u.army as usize;
                let p = (u.pos.x, u.pos.y);
                let moved = last.insert(u.id, p).is_some_and(|q| q != p);
                if std::env::var("PHASE190_FOLLOW").ok().and_then(|s| s.parse::<UnitId>().ok()) == Some(u.id)
                    && w.tick().is_multiple_of(10)
                {
                    println!(
                        "   FOLLOW t{} {} at ({}, {}) orders {:?} build {:?} moving {} path {}",
                        w.tick(),
                        u.id,
                        p.0,
                        p.1,
                        u.orders.iter().take(2).collect::<Vec<_>>(),
                        u.build.as_ref().map(|b| (b.unit_type.clone(), b.progress_permille())),
                        u.moving,
                        u.path.len()
                    );
                }
                if std::env::var("PHASE190_LIST").is_ok()
                    && u.army == 1
                    && u.speed == 0
                    && u.hp * 2 < u.max_hp
                    && w.tick().is_multiple_of(50)
                {
                    println!("   HURT t{} {} {} hp {}/{}", w.tick(), u.id, u.type_id, u.hp, u.max_hp);
                }
                if let Some(UnitOrder::Build { x, y, unit_type }) = u.orders.front() {
                    let k = (u.id, *x, *y);
                    let started = u.build.is_some();
                    if std::env::var("PHASE190_LIST").is_ok() && u.army == 1 {
                        if !seen.contains_key(&k) {
                            println!(
                                "   ORD t{} a{} {} {} {unit_type} at ({}, {}) from ({}, {})",
                                w.tick(),
                                u.army,
                                u.id,
                                u.type_id,
                                x / 1000,
                                y / 1000,
                                p.0 / 1000,
                                p.1 / 1000
                            );
                        }
                        if started && seen.get(&k) == Some(&false) {
                            println!(
                                "   GO  t{} a{} {} {unit_type} at ({}, {})",
                                w.tick(),
                                u.army,
                                u.id,
                                x / 1000,
                                y / 1000
                            );
                        }
                    }
                    let e = seen.entry(k).or_insert(false);
                    *e |= started;
                    let reach = {
                        let c = w.catalog();
                        c.get(unit_type).map_or(0, |t| t.radius)
                            + c.get(&u.type_id).map_or(0, |t| t.build_range)
                            + u.radius
                    };
                    if !started && dist_sq(p, (*x, *y)) <= (reach as i128).pow(2) {
                        *walkoff.entry(u.type_id.clone()).or_default() += 1;
                    }
                    if started {
                        st[a][0] += 1;
                    } else if moved {
                        st[a][1] += 1;
                    } else {
                        st[a][2] += 1;
                        *stand.entry(k).or_default() += 1;
                    }
                }
            }
        }
        for (k, s) in &seen {
            let a = w.unit(k.0).map_or(2, |u| u.army as usize);
            if a < 2 {
                st[a][3] += 1;
                st[a][4] += u64::from(*s);
            }
        }
        println!("   WALKOFF in reach, not started: {walkoff:?}");
        let mut worst: Vec<_> = stand.iter().filter(|(_, n)| **n >= 50).collect();
        worst.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
        println!(
            "BUILDERS {g}: {} ticks | a0 work/walk/stand {}/{}/{} orders {}/{} | a1 {}/{}/{} orders {}/{} | built {}/{}",
            w.tick(),
            st[0][0],
            st[0][1],
            st[0][2],
            st[0][4],
            st[0][3],
            st[1][0],
            st[1][1],
            st[1][2],
            st[1][4],
            st[1][3],
            w.armies()[0].units_built,
            w.armies()[1].units_built
        );
        for a in 0..2u8 {
            let mut h: BTreeMap<String, u32> = BTreeMap::new();
            for u in w.units().filter(|u| u.alive && u.army == a) {
                *h.entry(u.type_id.clone()).or_default() += 1;
            }
            let ar = &w.armies()[a as usize];
            println!(
                "   a{a} lost {} income m{} e{} stored m{} e{} fromInc {} reclaim {} | {:?}",
                ar.units_lost,
                ar.income_mass,
                ar.income_energy,
                ar.mass,
                ar.energy,
                ar.mass_from_income,
                ar.mass_from_reclaim,
                h
            );
        }
        for ((id, x, y), n) in worst.iter().take(8) {
            let u = w.unit(*id);
            println!(
                "   stood {n} ticks: unit {id} {} a{} order at ({x}, {y}) now at {:?}",
                u.map_or("-".into(), |u| u.type_id.clone()),
                u.map_or(9, |u| u.army),
                u.map(|u| (u.pos.x, u.pos.y))
            );
        }
    }
}

/// #90: what `move-soak` counts. Inside a footprint, on closed terrain or on a wall is a fault;
/// a cell that a structure closes for path planning is fine outside the footprint.
#[test]
fn standing_tells_faults_from_units_beside_a_structure() {
    let mut w = test_world(190);
    let f = (102 * SCALE + 500, 102 * SCALE + 500);
    w.spawn_unit(0, "RF", f).unwrap();
    let id = w.spawn_unit(0, "RT", (140 * SCALE, 140 * SCALE)).unwrap();
    w.step();
    let b = fp_box(&w, "RF", f);
    let at = |w: &Skirmish, p: (i64, i64)| {
        let mut u = w.unit(id).unwrap().clone();
        u.pos = Vec2 { x: p.0, y: p.1 };
        w.standing(&u)
    };
    assert_eq!(at(&w, (140 * SCALE, 140 * SCALE)), None);
    assert_eq!(at(&w, f), Some(Standing::Footprint));

    let grid = Arc::clone(w.layer_grid(NavLayer::Land));
    let beside = (90..116)
        .flat_map(|x| (90..116).map(move |z| (x * SCALE + 250, z * SCALE + 250)))
        .find(|&p| {
            let c = grid.world_to_cell(p.0, p.1);
            grid.is_blocked(c.0, c.1) && !strictly_inside(&b, p)
        })
        .expect("the factory closes more than its footprint");
    assert_eq!(at(&w, beside), Some(Standing::BesideStructure));

    let (cx, cz) = grid.world_to_cell(beside.0, beside.1);
    w.wall_flags[(cz * grid.width + cx) as usize] = true;
    assert_eq!(at(&w, beside), Some(Standing::Wall));

    Arc::make_mut(&mut w.base_grid).set_blocked(cx, cz, true);
    assert_eq!(at(&w, beside), Some(Standing::Terrain));

    let faults = [Standing::Terrain, Standing::Footprint, Standing::Wall];
    assert!(faults.into_iter().all(Standing::is_fault));
    assert!(!Standing::OwnSite.is_fault() && !Standing::BesideStructure.is_fault());
}

/// #90: a unit pushed into a building whose four sides all have a neighbour gets out at the
/// nearest corner. Before rules 59 only the straight ways out were tried, and it stayed inside.
#[test]
fn a_unit_between_adjoining_buildings_leaves_at_a_corner() {
    let mut w = test_world(90);
    let c = (128 * SCALE, 128 * SCALE);
    let b = fp_box(&w, "RP", c);
    let (sx, sz) = (b.x1 - b.x0, b.z1 - b.z0);
    for (dx, dz) in [(0, 0), (sx, 0), (-sx, 0), (0, sz), (0, -sz)] {
        w.spawn_unit(0, "RP", (c.0 + dx, c.1 + dz)).unwrap();
    }
    w.sync_walls();
    let at = (b.x1 - 300, b.z1 - 200);
    let id = w.spawn_unit(0, "RT", at).unwrap();
    w.units.get_mut(&id).unwrap().pos = Vec2 { x: at.0, y: at.1 };
    let r = w.unit(id).unwrap().radius.min(FOOTPRINT_CLEARANCE);
    assert!(w.obstacles_at(at, r).next().is_some());
    assert_eq!(w.footprint_exit(at, b, r, Some(NavLayer::Land)), None, "every straight way ends in a neighbour");
    w.resolve_footprints();
    let p = w.unit(id).unwrap().pos;
    assert!(w.obstacles_at((p.x, p.y), r).next().is_none(), "still inside at ({}, {})", p.x, p.y);
    // Onto a cell the buildings leave open, as `footprint_exit` prefers, and no further than that.
    let g = w.layer_grid(NavLayer::Land);
    let cell = g.world_to_cell(p.x, p.y);
    assert!(!g.is_blocked(cell.0, cell.1) && dist_sq((p.x, p.y), at) < (3 * SCALE as i128).pow(2));
}

/// #90: a unit in the notch of two buildings gets out. The 4 m grid shows open cells straight to
/// the goal, sliding along the first building ends at the second, and the unit stood there for
/// good: the engineer on SCMP_007 (seed 12, tick 11900) with its goal in a yard between buildings.
#[test]
fn a_unit_in_the_notch_of_two_buildings_finds_the_way_round() {
    let mut w = test_world(90);
    w.catalog.types.get_mut("RP").unwrap().footprint_cells = (2, 2);
    for p in [(78_000, 88_000), (81_000, 90_000), (80_000, 88_000), (81_000, 85_000), (74_000, 88_500)] {
        let id = w.spawn_unit(0, "RP", p).unwrap();
        w.units.get_mut(&id).unwrap().pos = Vec2 { x: p.0, y: p.1 };
    }
    w.rebuild_spatial();
    w.sync_walls();
    let (start, goal) = ((79_500, 89_500), (78_000, 86_000));
    let id = w.spawn_unit(0, "RT", start).unwrap();
    w.units.get_mut(&id).unwrap().pos = Vec2 { x: start.0, y: start.1 };
    w.issue(0, Command::Move { units: vec![id], x: goal.0, y: goal.1, queue: false });
    let done = (0..600).any(|_| {
        w.step();
        w.unit(id).unwrap().orders.is_empty()
    });
    let p = w.unit(id).unwrap().pos;
    assert!(done && dist_sq((p.x, p.y), goal) < (SCALE as i128).pow(2), "at {p:?}, {}", w.path_debug(id));
}

/// #90: only a search that ran and found nothing says there is no way (the unit then counts as
/// arrived up to 6 m short). In a gap that no raster line of the search passes it cannot start.
#[test]
fn a_detour_that_cannot_start_does_not_say_there_is_no_way() {
    let w = test_world(90);
    let detour = |boxes: &[RectBox]| {
        let all: Vec<u32> = (0..boxes.len() as u32).collect();
        let cells = (0..w.base_grid.width * w.base_grid.height).map(|k| (k, all.clone())).collect();
        let obs = ObstacleView { boxes, cells: &cells, grid: &w.base_grid, size: w.size };
        obs.detour(&w.base_grid, &w.base_grid, (80_200, 80_200), (80_200, 85_000), 500)
    };
    let rect = |x0, z0, x1, z1| RectBox { x0, z0, x1, z1 };
    // Grown by 0.5 m the two leave a lane from x = 80.1 m to 80.3 m.
    let lane = [rect(76_000, 78_000, 79_600, 84_000), rect(80_800, 78_000, 84_000, 84_000)];
    assert_eq!(detour(&lane), Some(vec![]));
    // A closed yard around the unit.
    let yard = [
        rect(76_000, 76_000, 78_000, 84_000),
        rect(82_000, 76_000, 84_000, 84_000),
        rect(76_000, 76_000, 84_000, 78_000),
        rect(76_000, 82_000, 84_000, 84_000),
    ];
    assert_eq!(detour(&yard), None);
    assert!(detour(&yard[..3]).is_some_and(|way| !way.is_empty()), "open to one side");
}

/// #90: a unit on a cell that a building closes does not get from there onto closed terrain, be it
/// coasting, driving or pushed: the assisting hover engineer on SCMP_007 (seed 57, tick 9593).
#[test]
fn a_unit_beside_a_building_stays_off_closed_terrain() {
    for how in ["coasting", "driving", "pushed"] {
        let mut w = test_world(90);
        // Cell 30 is closed by a building only, cell 31 by the terrain.
        for x in [30, 31] {
            Arc::make_mut(&mut w.grid).set_blocked(x, 30, true);
        }
        Arc::make_mut(&mut w.base_grid).set_blocked(31, 30, true);
        let (at, goal) = ((123_900, 122_000), (130_000, 122_000));
        let spawn = |w: &mut Skirmish, p: (i64, i64)| {
            let id = w.spawn_unit(0, "RT", p).unwrap();
            w.units.get_mut(&id).unwrap().pos = Vec2 { x: p.0, y: p.1 };
            id
        };
        let id = spawn(&mut w, at);
        if how == "pushed" {
            spawn(&mut w, (at.0 - 300, at.1));
            w.rebuild_spatial();
        }
        for _ in 0..20 {
            let u = w.units.get_mut(&id).unwrap();
            if how != "pushed" {
                u.cur_speed = u.speed;
                u.heading_init = true;
                u.heading_mrad = combat::TWO_PI_MRAD / 4;
            }
            if how == "driving" {
                u.path = [goal].into();
                u.path_goal = Some(goal);
                let cap = u.speed;
                w.advance_along_path(id, goal, cap, GoalExit::Stop);
            } else {
                w.step();
            }
            let u = w.unit(id).unwrap();
            assert_ne!(w.standing(u), Some(Standing::Terrain), "{how}: at {:?}", u.pos);
        }
    }
}
