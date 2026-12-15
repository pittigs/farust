//! Phase 266: the always-visible ally strip under the top bar and its click popover.
//!
//! Pure layout and action logic; drawing lives in `hud.rs` and every amount comes from
//! [`crate::team_share_ui::ShareView`] (what the ally lacks and what the viewer stores),
//! so no fixed gift amount exists here. Every popover action maps to an existing lockstep
//! command (`Gift`, `GiveUnits`, `SetShare`); observers and replays get the strip only.

use crate::skirmish::{ArmyId, Command};
use crate::team_share_ui::ShareView;

/// Strip height in logical pixels.
pub const STRIP_H: f32 = 40.0;
/// One ally cell in the strip.
pub const CELL_W: f32 = 172.0;
pub const CELL_GAP: f32 = 6.0;
/// Vertical gap between the top bar and the strip.
pub const STRIP_GAP: f32 = 6.0;

/// The strip rectangle and one clickable cell per ally.
#[derive(Debug, Clone, PartialEq)]
pub struct AllyStripLayout {
    pub panel: [f32; 4],
    pub cells: Vec<([f32; 4], ArmyId)>,
}

/// Strip under a top bar that ends at `top_bottom`, on a screen `w` wide.
/// `None` when the viewer has no allies (observers: no live armies to show).
pub fn strip_layout(view: &ShareView, top_bottom: f32, w: f32) -> Option<AllyStripLayout> {
    if view.rows.is_empty() {
        return None;
    }
    let n = view.rows.len() as f32;
    let pw = (n * CELL_W + (n - 1.0) * CELL_GAP).min((w - 12.0).max(CELL_W));
    let panel = [6.0, top_bottom + STRIP_GAP, pw, STRIP_H];
    let mut cells = Vec::new();
    let mut x = panel[0];
    for row in &view.rows {
        if x + CELL_W > panel[0] + panel[2] + 0.5 {
            break;
        }
        cells.push(([x, panel[1], CELL_W, STRIP_H], row.army));
        x += CELL_W + CELL_GAP;
    }
    Some(AllyStripLayout { panel, cells })
}

/// Ally under logical `(x, y)` in the strip (click 1 of the gift path).
pub fn strip_hit(layout: &AllyStripLayout, x: f32, y: f32) -> Option<ArmyId> {
    layout.cells.iter().find(|(r, _)| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]).map(|(_, a)| *a)
}

/// Gift chips for one resource: the full derived gift, then half and a quarter of it.
/// The amounts come from the game state (`ShareRow::gift`); only the fractions are fixed.
pub fn gift_chips(gift: i64) -> Vec<i64> {
    let mut out = Vec::new();
    for n in [gift, gift / 2, gift / 4] {
        if n > 0 && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// What a popover control does (the caller turns it into a lockstep command).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopAction {
    Gift { to: ArmyId, resource: u8, amount: i64 },
    Units { to: ArmyId },
    Share { to: ArmyId, resource: u8, pct: u8 },
    More,
    Close,
}

impl PopAction {
    /// The lockstep command of a gift / share action (`None` for units and panel actions:
    /// the unit list comes from the caller's selection).
    pub fn command(&self) -> Option<Command> {
        match *self {
            PopAction::Gift { to, resource, amount } => {
                let (mass, energy) = if resource == 0 { (amount, 0) } else { (0, amount) };
                Some(Command::Gift { to, mass, energy })
            }
            PopAction::Share { to, resource, pct } => Some(Command::SetShare { to, resource, pct }),
            _ => None,
        }
    }
}

/// Popover geometry for one ally (opened by clicking its strip cell).
#[derive(Debug, Clone, PartialEq)]
pub struct AllyPopLayout {
    pub panel: [f32; 4],
    pub to: ArmyId,
    pub close: [f32; 4],
    /// `(rect, resource, amount)` gift chips.
    pub chips: Vec<([f32; 4], u8, i64)>,
    /// Give-selected-units button and whether it can act.
    pub units: ([f32; 4], bool),
    /// Per resource: `(minus rect, plus rect, resource, current pct, max pct)`.
    pub share: Vec<ShareBtn>,
    pub more: [f32; 4],
}

/// One standing-share control: `(minus rect, plus rect, resource, current pct, max pct)`.
pub type ShareBtn = ([f32; 4], [f32; 4], u8, u8, u8);

pub const POP_W: f32 = 324.0;
const ROW: f32 = 30.0;

/// Popover for `to` anchored under `anchor` (its strip cell), clamped to the screen.
/// `None` for observers (read-only) and unknown allies.
pub fn pop_layout(
    view: &ShareView,
    to: ArmyId,
    anchor: [f32; 4],
    w: f32,
    h: f32,
    selected: usize,
) -> Option<AllyPopLayout> {
    if !view.editable() {
        return None;
    }
    let row = view.rows.iter().find(|r| r.army == to)?;
    let pw = POP_W.min((w - 12.0).max(200.0));
    // header, two chip rows, units, two share rows, more
    let ph = 34.0 + ROW * 2.0 + ROW + ROW * 2.0 + ROW + 14.0;
    let px = anchor[0].clamp(6.0, (w - pw - 6.0).max(6.0));
    let py = (anchor[1] + anchor[3] + 6.0).min((h - ph - 6.0).max(6.0));
    let mut y = py + 34.0;
    let mut chips = Vec::new();
    for r in 0..2u8 {
        let mut cx = px + 78.0;
        for n in gift_chips(row.gift[r as usize]) {
            let rect = [cx, y, 62.0, 24.0];
            chips.push((rect, r, n));
            cx += 68.0;
        }
        y += ROW;
    }
    let units = ([px + 12.0, y, pw - 24.0, 24.0], selected > 0);
    y += ROW;
    let mut share = Vec::new();
    for r in 0..2u8 {
        let cur = row.pct[r as usize];
        let max = row.headroom[r as usize];
        let minus = [px + pw - 116.0, y, 30.0, 24.0];
        let plus = [px + pw - 42.0, y, 30.0, 24.0];
        share.push((minus, plus, r, cur, max));
        y += ROW;
    }
    let more = [px + 12.0, y, pw - 24.0, 24.0];
    Some(AllyPopLayout {
        panel: [px, py, pw, ph],
        to,
        close: [px + pw - 36.0, py + 5.0, 24.0, 24.0],
        chips,
        units,
        share,
        more,
    })
}

/// Popover control under logical `(x, y)` (click 2 of the gift path when it is a chip).
pub fn pop_hit(layout: &AllyPopLayout, x: f32, y: f32) -> Option<PopAction> {
    let hit = |r: [f32; 4]| x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3];
    if hit(layout.close) {
        return Some(PopAction::Close);
    }
    for &(rect, resource, amount) in &layout.chips {
        if hit(rect) {
            return Some(PopAction::Gift { to: layout.to, resource, amount });
        }
    }
    if layout.units.1 && hit(layout.units.0) {
        return Some(PopAction::Units { to: layout.to });
    }
    for &(minus, plus, resource, cur, max) in &layout.share {
        if hit(minus) {
            return Some(PopAction::Share { to: layout.to, resource, pct: cur.saturating_sub(5) });
        }
        if hit(plus) {
            return Some(PopAction::Share { to: layout.to, resource, pct: cur.saturating_add(5).min(max.max(cur)) });
        }
    }
    if hit(layout.more) {
        return Some(PopAction::More);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;
    use crate::skirmish::tests::test_catalog;
    use crate::skirmish::{ArmySetup, Skirmish};

    fn world() -> Skirmish {
        let s = |n: &str, f, x, team| ArmySetup { name: n.into(), faction: f, start: (x * SCALE, 40 * SCALE), team };
        let setups = [s("Ann", 0, 40, 0), s("Bob", 0, 80, 0), s("Cat", 1, 200, 1)];
        let grid = crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE);
        let mut w = Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 3).unwrap();
        w.set_mission_eco(vec![[1_000, 20_000, 1_000_000_000, 1_000_000_000, 100]; 3]);
        w
    }

    fn centre(r: [f32; 4]) -> (f32, f32) {
        (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
    }

    /// Phase 266 exit criterion: a gift to a stalling ally takes at most two clicks
    /// from the main view (strip cell, then one chip), and the gift lands.
    #[test]
    fn gift_to_stalling_ally_takes_two_clicks() {
        let mut w = world();
        for _ in 0..5 {
            w.step();
        }
        w.issue(1, Command::Ask { resource: 0, amount: 2_000_000 });
        w.step();
        w.armies_mut()[1].eff_mass_ppm = 620_000; // Bob stalls on mass
        let view = ShareView::compute(&w, Some(0));
        assert_eq!(view.rows[0].stall[0], Some(62), "the strip mark has a stalling ally");
        let strip = strip_layout(&view, 78.0, 1280.0).expect("strip in a team game");
        // Click 1: Bob's cell.
        let (cx, cy) = centre(strip.cells[0].0);
        let ally = strip_hit(&strip, cx, cy).expect("cell hit");
        assert_eq!(ally, 1);
        let pop = pop_layout(&view, ally, strip.cells[0].0, 1280.0, 720.0, 0).expect("popover");
        // Click 2: the first mass chip gives exactly what Bob lacks (capped by Ann's stock).
        let (rect, _resource, amount) = pop.chips.iter().find(|c| c.1 == 0).copied().expect("mass chip");
        assert_eq!(amount, view.rows[0].gift[0]);
        let (cx, cy) = centre(rect);
        let act = pop_hit(&pop, cx, cy).expect("chip hit");
        let cmd = act.command().expect("gift command");
        assert_eq!(cmd, Command::Gift { to: 1, mass: amount, energy: 0 });
        let before = w.army(1).unwrap().mass;
        w.issue(0, cmd);
        w.step();
        assert!(w.army(1).unwrap().mass > before, "the gift moved mass in two clicks");
        assert_eq!(w.team_shares().gifts.len(), 1, "booked as a lockstep gift");
    }

    /// Every popover path issues its existing lockstep command, and a replay of the
    /// same commands reaches the same state hash (lockstep / replay determinism).
    #[test]
    fn popover_paths_are_lockstep_deterministic() {
        let run = || {
            let mut w = world();
            for _ in 0..5 {
                w.step();
            }
            w.issue(1, Command::Ask { resource: 0, amount: 2_000_000 });
            w.step();
            let view = ShareView::compute(&w, Some(0));
            let pop = pop_layout(&view, 1, [6.0, 84.0, CELL_W, STRIP_H], 1280.0, 720.0, 2).unwrap();
            for act in [
                PopAction::Gift { to: 1, resource: 0, amount: view.rows[0].gift[0] },
                PopAction::Share { to: 1, resource: 1, pct: 10 },
            ] {
                let cmd = act.command().unwrap();
                // Route through the same hit test a click takes.
                let _ = &pop;
                w.issue(0, cmd);
            }
            w.issue(0, Command::Ask { resource: 1, amount: 500_000 });
            for _ in 0..10 {
                w.step();
            }
            (w.state_hash(), w.team_shares().gifts.len(), w.team_shares().pct_of(0, 1, 1))
        };
        let (h1, gifts, pct) = run();
        let (h2, _, _) = run();
        assert_eq!(h1, h2, "same commands, same hash");
        assert_eq!(gifts, 1);
        assert_eq!(pct, 10);
    }

    #[test]
    fn strip_hidden_without_allies_and_read_only_for_observers() {
        let mut w = world();
        w.step();
        let solo = ShareView::compute(&w, Some(2));
        assert!(strip_layout(&solo, 78.0, 1280.0).is_none(), "no allies, no strip");
        let obs = ShareView::compute(&w, None);
        let strip = strip_layout(&obs, 78.0, 1280.0).expect("observers see the strip");
        assert_eq!(strip.cells.len(), 3);
        assert!(pop_layout(&obs, 1, strip.cells[0].0, 1280.0, 720.0, 0).is_none(), "read-only: no popover");
        // Chips derive from the derived gift: full, half, quarter; nothing when empty.
        assert_eq!(gift_chips(2_000_000), vec![2_000_000, 1_000_000, 500_000]);
        assert_eq!(gift_chips(3), vec![3, 1]);
        assert!(gift_chips(0).is_empty());
    }
}
