//! Phase 195: the team-share panel (Modern and Classic HUD) and the economy-bar share badge.
//!
//! The panel is a non-blocking match menu ([`crate::hud::MatchMenu::TeamShare`]), opened
//! from the share badge next to the economy panel or with the `team_share` key action
//! (default `Ctrl+Shift+T`). For each ally it shows name, faction and colour plus a mass and
//! an energy slider in percent (click / drag position, typed entry, quick buttons 0 / 10 /
//! 25 / 50, `−` / `+` 5) with the resulting flow per second; a summary shows gross income,
//! what goes out and comes in, and net income. Observers and replays see every army's
//! shares read-only. Every change is a lockstep [`Command::SetShare`].

use crate::skirmish::team_share::{SHARE_ENERGY, SHARE_MASS};
use crate::skirmish::{ArmyId, Command, Skirmish};

/// Ticks per second of the sim (flows are milli-units per tick).
const TICKS_PER_S: f32 = 10.0;

/// Quick percentage buttons.
pub const QUICK: [u8; 4] = [0, 10, 25, 50];
/// Step of the `−` / `+` buttons and the arrow keys (Shift: 1).
pub const STEP: u8 = 5;

/// Open-panel state: the focused cell (`row * 2 + resource`) and a typed value, if any.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharePanel {
    pub focus: usize,
    pub typed: Option<String>,
}

/// Milli per tick → units per second.
pub fn per_s(milli_per_tick: i64) -> f32 {
    milli_per_tick as f32 * TICKS_PER_S / 1000.0
}

/// `"12.5"`-style rate (one decimal below 100, whole above).
pub fn fmt_rate(v: f32) -> String {
    if v.abs() >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") }
}

/// One ally (or, for observers, one army) in the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareRow {
    pub army: ArmyId,
    pub name: String,
    pub faction: String,
    pub rgb: [f32; 3],
    /// The viewer's share to this army `[mass, energy]` (observers: this army's total out).
    pub pct: [u8; 2],
    /// Most the viewer may set for this ally (100 minus its other shares).
    pub headroom: [u8; 2],
    /// Last tick's flows per second: viewer → this army, this army → viewer.
    pub out_s: [f32; 2],
    pub in_s: [f32; 2],
}

/// Everything the panel and the badge show.
#[derive(Debug, Clone, PartialEq)]
pub struct ShareView {
    /// `None` for observers / replays (read-only, every army).
    pub viewer: Option<ArmyId>,
    pub gross_s: [f32; 2],
    pub out_s: [f32; 2],
    pub in_s: [f32; 2],
    pub net_s: [f32; 2],
    pub rows: Vec<ShareRow>,
    /// Every active share `(from, to, [mass %, energy %], [mass/s, energy/s])` (observers).
    pub pairs: Vec<(ArmyId, ArmyId, [u8; 2], [f32; 2])>,
}

fn faction_name(w: &Skirmish, army: ArmyId) -> String {
    w.faction(army).map_or_else(String::new, |f| {
        f.def.as_ref().map(|d| d.name.clone()).unwrap_or_else(|| match f.key.as_str() {
            "uef" => "UEF".to_string(),
            k => {
                let mut c = k.chars();
                c.next().map(|h| h.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            }
        })
    })
}

impl ShareView {
    /// The view for `viewer` (`None` = observer / replay).
    pub fn compute(w: &Skirmish, viewer: Option<ArmyId>) -> Self {
        let ts = w.team_shares();
        let res = |f: &dyn Fn(u8) -> f32| [f(SHARE_MASS), f(SHARE_ENERGY)];
        let pairs =
            ts.pct.iter().map(|(&(f, t), &p)| (f, t, p, res(&|r| per_s(ts.flow_of(f, t, r))))).collect::<Vec<_>>();
        let row = |a: &crate::skirmish::Army| {
            let (pct, headroom, out_s, in_s) = match viewer {
                Some(me) => (
                    [ts.pct_of(me, a.id, 0), ts.pct_of(me, a.id, SHARE_ENERGY)],
                    [w.share_headroom(me, a.id, 0), w.share_headroom(me, a.id, SHARE_ENERGY)],
                    res(&|r| per_s(ts.flow_of(me, a.id, r))),
                    res(&|r| per_s(ts.flow_of(a.id, me, r))),
                ),
                None => (
                    [ts.total_out(a.id, 0).min(100) as u8, ts.total_out(a.id, SHARE_ENERGY).min(100) as u8],
                    [0, 0],
                    res(&|r| per_s(ts.flow_out_in(a.id, r).0)),
                    res(&|r| per_s(ts.flow_out_in(a.id, r).1)),
                ),
            };
            ShareRow {
                army: a.id,
                name: a.name.clone(),
                faction: faction_name(w, a.id),
                rgb: crate::play::army_rgb(w, a.id),
                pct,
                headroom,
                out_s,
                in_s,
            }
        };
        let rows: Vec<ShareRow> = match viewer {
            Some(me) => w.armies().iter().filter(|a| w.may_share_with(me, a.id)).map(row).collect(),
            None => w.armies().iter().filter(|a| !a.defeated && !w.is_scripted_army(a.id)).map(row).collect(),
        };
        let (gross_s, out_s, in_s, net_s) = match viewer.and_then(|me| w.army(me)) {
            Some(a) => (
                res(&|r| per_s(ts.gross_of(a.id, r))),
                res(&|r| per_s(ts.flow_out_in(a.id, r).0)),
                res(&|r| per_s(ts.flow_out_in(a.id, r).1)),
                [per_s(a.income_mass), per_s(a.income_energy)],
            ),
            None => ([0.0; 2], [0.0; 2], [0.0; 2], [0.0; 2]),
        };
        Self { viewer, gross_s, out_s, in_s, net_s, rows, pairs }
    }

    pub fn editable(&self) -> bool {
        self.viewer.is_some()
    }

    /// Whether the viewer gives or receives anything (observers: whether any share is set).
    pub fn active(&self) -> bool {
        match self.viewer {
            Some(me) => self.pairs.iter().any(|&(f, t, _, _)| f == me || t == me),
            None => !self.pairs.is_empty(),
        }
    }

    /// Tooltip / summary lines listing the flows (`to` and `from` whom).
    pub fn flow_lines(&self, w: &Skirmish) -> Vec<String> {
        let name = |a: ArmyId| w.army(a).map_or_else(|| format!("#{a}"), |x| x.name.clone());
        let tr = crate::loc::tr;
        let line = |label: String, pct: [u8; 2], s: [f32; 2]| {
            format!(
                "{label}: {} {}% ({}/s)  {} {}% ({}/s)",
                tr("hud.econ.mass", "Mass"),
                pct[0],
                fmt_rate(s[0]),
                tr("hud.econ.energy", "Energy"),
                pct[1],
                fmt_rate(s[1])
            )
        };
        let mut v = Vec::new();
        for &(f, t, p, s) in &self.pairs {
            match self.viewer {
                Some(me) if f == me => v.push(line(tr("share.to", "To {name}").replace("{name}", &name(t)), p, s)),
                Some(me) if t == me => v.push(line(tr("share.from", "From {name}").replace("{name}", &name(f)), p, s)),
                Some(_) => {}
                None => v.push(line(format!("{} -> {}", name(f), name(t)), p, s)),
            }
        }
        v
    }
}

/// Panel geometry in logical pixels (see [`crate::hud::MatchMenuLayout`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ShareCellLayout {
    pub to: ArmyId,
    pub resource: u8,
    /// Slider track (click sets the value from the x position).
    pub slider: [f32; 4],
    /// Typed-entry value box.
    pub field: [f32; 4],
    /// Quick buttons, then `−` and `+`: `(rect, percent)`.
    pub buttons: Vec<([f32; 4], u8)>,
    /// Where the flow text goes.
    pub flow_x: f32,
    /// Most the viewer may set here (100 minus its shares of this resource to other allies).
    pub max: u8,
}

impl ShareCellLayout {
    /// The slider's click area: the drawn track widened by 4 px each side, as tall as the value box.
    pub fn slider_hit(&self) -> [f32; 4] {
        [self.slider[0] - 4.0, self.field[1], self.slider[2] + 8.0, self.field[3]]
    }
}

/// Rows: header line (name, faction) then one line per resource.
pub const ROW_H: f32 = 76.0;
pub const SUMMARY_H: f32 = 64.0;
/// Room kept for the `-out/s +in/s` flow text after the buttons.
pub const FLOW_W: f32 = 104.0;

/// Panel rectangle and the cells of `view` for a `w`×`h` logical screen.
pub fn layout(view: &ShareView, w: f32, h: f32) -> ([f32; 4], Vec<ShareCellLayout>) {
    let rows = view.rows.len().max(1);
    let pw = (w - 40.0).min(760.0);
    let body = if view.editable() { rows as f32 * ROW_H } else { 26.0 + rows as f32 * 22.0 + 28.0 };
    let ph = (52.0 + SUMMARY_H + body + 56.0).min(h - 40.0);
    let (px, py) = ((w - pw) * 0.5, (h - ph) * 0.5);
    let mut cells = Vec::new();
    if !view.editable() {
        return ([px, py, pw, ph], cells);
    }
    let y0 = py + 52.0 + SUMMARY_H;
    for (k, row) in view.rows.iter().enumerate() {
        for r in 0..2u8 {
            let y = y0 + k as f32 * ROW_H + 22.0 + r as f32 * 27.0;
            let x = px + 80.0;
            // The slider takes what the value box, buttons and flow text leave (40..180 px).
            let slider_w = (pw - 80.0 - 318.0).clamp(40.0, 180.0);
            let slider = [x, y + 7.0, slider_w, 10.0];
            let field = [x + slider_w + 8.0, y, 46.0, 24.0];
            let mut bx = field[0] + field[2] + 8.0;
            let mut buttons = Vec::new();
            for q in QUICK {
                buttons.push(([bx, y, 30.0, 24.0], q));
                bx += 34.0;
            }
            // `−` / `+` only where the flow text still fits (keys step the value anyway).
            if bx + 60.0 + FLOW_W <= px + pw - 12.0 {
                let cur = row.pct[r as usize];
                buttons.push(([bx, y, 24.0, 24.0], cur.saturating_sub(STEP)));
                bx += 28.0;
                buttons.push(([bx, y, 24.0, 24.0], cur.saturating_add(STEP).min(100)));
                bx += 32.0;
            } else {
                bx += 4.0;
            }
            cells.push(ShareCellLayout {
                to: row.army,
                resource: r,
                slider,
                field,
                buttons,
                flow_x: bx,
                max: row.headroom[r as usize],
            });
        }
    }
    ([px, py, pw, ph], cells)
}

/// Slider value at logical x (rounded to whole percent).
pub fn slider_pct(track: [f32; 4], x: f32) -> u8 {
    (((x - track[0]) / track[2].max(1.0)).clamp(0.0, 1.0) * 100.0).round() as u8
}

/// A key pressed while the panel is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShareKey {
    Up,
    Down,
    /// Left / Right (`fine` = Shift: 1 instead of 5).
    Step {
        up: bool,
        fine: bool,
    },
    Digit(u8),
    Backspace,
    Enter,
}

/// Applies `key` to the open panel; returns the command to issue, if any.
pub fn on_key(panel: &mut SharePanel, view: &ShareView, key: ShareKey) -> Option<Command> {
    let cells = view.rows.len() * 2;
    if cells == 0 || !view.editable() {
        return None;
    }
    panel.focus = panel.focus.min(cells - 1);
    let row = &view.rows[panel.focus / 2];
    let r = (panel.focus % 2) as u8;
    let cur = row.pct[r as usize];
    let set = |pct: u8| Some(Command::SetShare { to: row.army, resource: r, pct: pct.min(100) });
    match key {
        ShareKey::Up => {
            panel.typed = None;
            panel.focus = (panel.focus + cells - 1) % cells;
            None
        }
        ShareKey::Down => {
            panel.typed = None;
            panel.focus = (panel.focus + 1) % cells;
            None
        }
        ShareKey::Step { up, fine } => {
            panel.typed = None;
            let d = if fine { 1 } else { STEP };
            set(if up { cur.saturating_add(d) } else { cur.saturating_sub(d) })
        }
        ShareKey::Digit(d) => {
            let t = panel.typed.get_or_insert_with(String::new);
            if t.len() < 3 {
                t.push((b'0' + d.min(9)) as char);
            }
            None
        }
        ShareKey::Backspace => {
            if let Some(t) = panel.typed.as_mut() {
                t.pop();
            }
            None
        }
        ShareKey::Enter => {
            let v = panel.typed.take()?.parse::<u32>().ok()?;
            set(v.min(100) as u8)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SCALE;
    use crate::skirmish::ArmySetup;
    use crate::skirmish::tests::test_catalog;

    fn world() -> Skirmish {
        let s = |n: &str, f, x, team| ArmySetup { name: n.into(), faction: f, start: (x * SCALE, 40 * SCALE), team };
        let setups = [s("Ann", 0, 40, 0), s("Bob", 0, 80, 0), s("Cat", 1, 200, 1)];
        let grid = crate::pathfinding::PathGrid::new(64, 64, 4 * SCALE);
        let mut w = Skirmish::new(test_catalog(), grid, (256 * SCALE, 256 * SCALE), vec![], &setups, 3).unwrap();
        w.set_mission_eco(vec![[1_000, 20_000, 1_000_000_000, 1_000_000_000, 100]; 3]);
        w
    }

    #[test]
    fn view_lists_allies_flows_and_observers_see_everything() {
        let mut w = world();
        w.issue(0, Command::SetShare { to: 1, resource: 0, pct: 30 });
        w.issue(1, Command::SetShare { to: 0, resource: 1, pct: 10 });
        w.step();
        let v = ShareView::compute(&w, Some(0));
        assert_eq!(v.rows.iter().map(|r| r.army).collect::<Vec<_>>(), vec![1], "allies only");
        assert_eq!(v.rows[0].pct, [30, 0]);
        assert_eq!(v.rows[0].headroom, [100, 100]);
        assert!(v.out_s[0] > 0.0 && v.in_s[1] > 0.0);
        assert!((v.net_s[0] - (v.gross_s[0] - v.out_s[0])).abs() < 0.2, "{v:?}");
        assert!(v.active());
        let lines = v.flow_lines(&w);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("Bob") && lines[0].contains("30%"));
        // Receiver sees who gives what.
        let vb = ShareView::compute(&w, Some(1));
        assert_eq!(vb.rows[0].in_s[0], v.rows[0].out_s[0]);
        // Observer: every army, every pair.
        let o = ShareView::compute(&w, None);
        assert_eq!(o.rows.len(), 3);
        assert_eq!(o.pairs.len(), 2);
        assert!(!o.editable());
        // The enemy has no ally to share with.
        assert!(ShareView::compute(&w, Some(2)).rows.is_empty());
    }

    #[test]
    fn keys_move_focus_step_and_type_values() {
        let mut w = world();
        w.step();
        let v = ShareView::compute(&w, Some(0));
        let mut p = SharePanel::default();
        assert_eq!(
            on_key(&mut p, &v, ShareKey::Step { up: true, fine: false }),
            Some(Command::SetShare { to: 1, resource: 0, pct: 5 })
        );
        assert_eq!(on_key(&mut p, &v, ShareKey::Down), None);
        assert_eq!(p.focus, 1);
        for d in [4, 2] {
            on_key(&mut p, &v, ShareKey::Digit(d));
        }
        on_key(&mut p, &v, ShareKey::Backspace);
        on_key(&mut p, &v, ShareKey::Digit(5));
        assert_eq!(on_key(&mut p, &v, ShareKey::Enter), Some(Command::SetShare { to: 1, resource: 1, pct: 45 }));
        for d in [9, 9, 9] {
            on_key(&mut p, &v, ShareKey::Digit(d));
        }
        assert_eq!(on_key(&mut p, &v, ShareKey::Enter), Some(Command::SetShare { to: 1, resource: 1, pct: 100 }));
        assert_eq!(on_key(&mut p, &v, ShareKey::Down), None);
        assert_eq!(p.focus, 0, "wraps");
        assert_eq!(slider_pct([10.0, 0.0, 100.0, 10.0], 35.4), 25);
        assert_eq!(slider_pct([10.0, 0.0, 100.0, 10.0], -5.0), 0);
        for (lw, lh, minus_plus) in [(1280.0, 720.0, true), (640.0, 360.0, false), (480.0, 360.0, false)] {
            let (panel, cells) = layout(&v, lw, lh);
            assert_eq!(cells.len(), 2);
            for c in &cells {
                assert!(c.flow_x + FLOW_W <= panel[0] + panel[2] - 8.0, "{lw}: {panel:?} {c:?}");
                assert_eq!(c.buttons.len() == 6, minus_plus, "{lw}");
            }
        }
    }
}
